//! Native SQLite evidence for the committed query-slice invalidation registry.
//!
//! This exercises the shipped invalidation and evaluation APIs. Push transport
//! and its in-flight frame state are outside this module's runtime boundary.

use super::Run;
use norn_cell::reactive::{Change, ReactiveLimits, Registry, SliceQuery, evaluate};
use norn_cell::{MAIN_WORLD, Model};
use norn_ir::{ObjectTypeDef, ResourceLimitProfile, RuntimeValue};
use norn_kernel::{CellCommit, FactWrite};
use norn_kernel::{CellHost, FactKey, FactMutation, FactVersion};
use serde_json::{Value, json};
use std::collections::BTreeMap;

const ITEM: &str = "protocol.Item";

fn query(bucket: u8) -> SliceQuery {
    SliceQuery {
        object_type: ITEM.to_owned(),
        filter: BTreeMap::from([("bucket".to_owned(), RuntimeValue::from(i64::from(bucket)))]),
        limit: 8,
        binding: None,
    }
}

fn record_result(
    registry: &mut Registry,
    key: &norn_cell::reactive::QueryKey,
    cell: &super::Cell,
    bucket: u8,
) -> Run<()> {
    let result = evaluate(
        &cell.owner().read(),
        MAIN_WORLD,
        &query(bucket),
        registry.limits(),
        cell.owner().verified_head()?.commits,
    )?;
    assert!(result.complete, "bounded query unexpectedly incomplete");
    assert_eq!(registry.record(key, result).len(), 1);
    Ok(())
}

fn write(cell: &mut super::Cell, key: u8, bucket: u8) -> Run<()> {
    let key_text = format!("k{key}");
    let expected = cell.owner().read().version(MAIN_WORLD, ITEM, &key_text)?;
    let values = BTreeMap::from([
        ("bucket".to_owned(), RuntimeValue::from(i64::from(bucket))),
        ("value".to_owned(), RuntimeValue::from(i64::from(key))),
    ]);
    cell.commit(CellCommit {
        writes: vec![FactWrite {
            key: FactKey::new(ITEM, key_text),
            expected: FactVersion(expected),
            mutation: FactMutation::Put { values },
        }],
        events: vec![json!({"key":key,"bucket":bucket})],
        ..CellCommit::empty()
    })?;
    Ok(())
}

/// One registration for a single bucket. A key enters and then leaves
/// the slice. An unrelated commit between these must leave its cursor intact.
pub(super) fn capture(seed: u8) -> Run<Vec<Value>> {
    let object: ObjectTypeDef = serde_json::from_value(json!({"name":ITEM,"properties":[
        {"id":"bucket","type":{"kind":"integer"}},
        {"id":"value","type":{"kind":"integer"}}
    ]}))?;
    let model = Model::from_definitions(&[object], &[])?;
    let mut cell = super::open(norn_cell::HostStore::open_in_memory(model.clone())?)?;
    let limits = ReactiveLimits::from_profile(&ResourceLimitProfile::norn_limits_v1());
    let mut registry = Registry::new(limits);
    let (watched, other) = if seed == 1 { (0, 1) } else { (1, 0) };
    let mut history = Vec::new();
    let mut journal = Vec::new();
    let empty = json!({"epoch":0,"active":false,"footprint":[],"since":0,
        "seen":0,"dirty":0,"inflight":null,"frame":null});
    let mut sub = empty.clone();
    let mut emit = |actor: &str,
                    action: &str,
                    args: &Value,
                    outcome: &str,
                    log: &[u8],
                    state: &Value| {
        history.push(json!({"actor":actor,"action":action,"args":args,"outcome":outcome,"after":{"journal":log,"subs":[state,empty]}}));
    };
    emit("cell", "init", &json!([]), "Ready", &journal, &sub);
    let (id, key) = registry
        .subscribe(&model, query(watched))?
        .map_err(|e| format!("subscription failed: {e:?}"))?;
    record_result(&mut registry, &key, &cell, watched)?;
    assert_eq!(registry.subscribers(&key), vec![id]);
    sub = json!({"epoch":1,"active":true,"footprint":[watched],"since":0,
        "seen":-1,"dirty":0,"inflight":null,"frame":null});
    emit(
        "subscriber",
        "subscribe",
        &json!([0, [watched]]),
        "Subscribed",
        &journal,
        &sub,
    );
    for (row, bucket, count) in [
        (watched, watched, 1),
        (other, other, 1),
        (watched, other, 0),
    ] {
        write(&mut cell, row, bucket)?;
        let records = super::rows(&cell)?;
        assert_eq!(records.last(), Some(&json!({"key":row,"bucket":bucket})));
        journal.push(row);
        assert_eq!(records.len(), journal.len());
        let changes = [Change {
            object_type: ITEM.to_owned(),
            key: format!("k{row}"),
            after: Some(BTreeMap::from([
                ("bucket".to_owned(), RuntimeValue::from(i64::from(bucket))),
                ("value".to_owned(), RuntimeValue::from(i64::from(row))),
            ])),
        }];
        let plan = registry.plan(registry.invalidated(&model, &changes));
        assert_eq!(plan.stale, Vec::<norn_cell::reactive::QueryKey>::new());
        if !plan.evaluate.is_empty() {
            assert_eq!(plan.evaluate, vec![key.clone()]);
            record_result(&mut registry, &key, &cell, watched)?;
        }
        let cached = registry.last(&key).ok_or("missing cached slice")?;
        assert_eq!(cached.items.len(), count);
        *sub.get_mut("dirty").ok_or("missing cursor")? = json!(cached.commit_seq);
        emit(
            "writer",
            "commit",
            &json!([row]),
            "Committed",
            &journal,
            &sub,
        );
    }
    registry.unsubscribe(id);
    assert_eq!(
        registry.subscribers(&key),
        Vec::<norn_cell::reactive::SubscriptionId>::new()
    );
    *sub.get_mut("active").ok_or("missing subscription")? = json!(false);
    emit(
        "subscriber",
        "unsubscribe",
        &json!([0]),
        "Unsubscribed",
        &journal,
        &sub,
    );
    Ok(history)
}
