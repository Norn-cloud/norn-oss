use crate::hegel_support::{TestCase, cases, draw};
use norn_cell::{CellError, HostStore, InstalledDefinitionInput, Model, SqliteCell};
use norn_ir::RuntimeValue;
use serde_json::{Value, from_value, json};

use crate::builders::{install_input, put_row, writes_batch};
use crate::governed::GovernedCommit as _;

#[hegel::test(cases(6))]
fn an_install_adding_a_v2_law_a_live_row_breaks_is_refused(tc: TestCase) {
    let bin_id = draw(&tc, "bin-[a-z]{1,16}");
    let run = || -> Result<(), Box<dyn std::error::Error>> {
        let text = include_str!("../../norn-checker/tests/fixtures/v2/stock.json");
        let mut entities: Vec<Value> = serde_json::from_str(text)?;
        entities.retain(|doc| doc["kind"] == "entity");
        for doc in &mut entities {
            doc["scope"] = json!({});
        }
        let [bin, location] = entities.as_mut_slice() else {
            return Err("expected stock.Bin and inventory.Location".into());
        };
        let mut rule = bin["payload"]["objectType"]["invariants"][0]["rule"].take();
        bin["payload"]["objectType"]["invariants"] = json!([]);
        rule["ruleId"] = json!("stock.bin.reserved_within_on_hand");
        let mut defs = norn_cell::kernel_record_types_recording_claim_deltas();
        defs.push(from_value(bin["payload"]["objectType"].clone())?);
        let interface = from_value(location["payload"]["interface"].clone())?;
        let model = Model::from_definitions_with_interfaces(&defs, &[], &[interface])?;
        let mut store = HostStore::open_in_memory(model.clone())?;
        let laws = json!([rule]);
        let mut set = |rules: &Value, at: u64| {
            bin["payload"]["extensions"]["norn.v2/1.0.0"]["laws"] = rules.clone();
            let canonical = String::from_utf8(
                RuntimeValue::from_json(json!([bin, location]))?.canonical_json()?,
            )?;
            Ok::<_, Box<dyn std::error::Error>>(install_input(
                canonical,
                format!("v2-laws-{at}"),
                json!({}),
                at,
            ))
        };
        store.install_definitions(model.clone(), set(&json!([]), 1)?, Some(0), "example/dev")?;
        for (at, on_hand, reserved, refused) in [(2, 1, 5, Some(bin_id.as_str())), (4, 5, 1, None)]
        {
            let row =
                from_value(json!({"on_hand": on_hand, "reserved": reserved, "blocked": false}))?;
            store.commit(&writes_batch(
                "example/dev",
                at,
                vec![put_row("stock.Bin", bin_id.as_str(), row)],
            ))?;
            let outcome = store.install_definitions(
                model.clone(),
                set(&laws, at.saturating_add(1))?,
                Some(1),
                "example/dev",
            );
            match (outcome, refused) {
                (
                    Err(CellError::DefinitionLawRefused {
                        findings,
                        checked: 1,
                    }),
                    Some(id),
                ) => {
                    let named: Vec<_> = findings
                        .iter()
                        .map(|f| (f.id.as_str(), f.law.as_deref(), f.unchecked))
                        .collect();
                    assert_eq!(
                        named,
                        [(id, Some("stock.bin.reserved_within_on_hand"), false)]
                    );
                }
                (Ok(_), None) => {}
                (outcome, _) => {
                    return Err(format!("row ({on_hand}, {reserved}): {outcome:?}").into());
                }
            }
        }
        assert_review_fence(store, model, &set(&laws, 7)?, &bin_id)
    };
    let result = run();
    result.unwrap_or_else(|error| panic!("{error}"));
}

fn assert_review_fence(
    mut store: HostStore,
    model: Model,
    change: &InstalledDefinitionInput,
    id: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    let scope = "example/dev";
    let expected = Some(2);
    store.receipt_handle_key(|bytes| {
        bytes.fill(1);
        Ok(())
    })?;
    let pin = store.definition_snapshot("review")?;
    store.check_definitions_in_scope(&model, change, expected, scope)?;
    assert_eq!(store.definition_snapshot("review")?, pin);
    let row = from_value(json!({"on_hand": 5, "reserved": 1, "blocked": true}))?;
    store.commit(&writes_batch(scope, 6, vec![put_row("stock.Bin", id, row)]))?;
    let mut cell = SqliteCell::<(), (), ()>::new(store, scope, |_| ())?;
    let current = cell.owner().definition_snapshot("review")?;
    assert_ne!(current, pin);
    assert!(matches!(
        cell.install_reviewed_definitions(model.clone(), change, expected, &pin),
        Err(CellError::DefinitionSnapshotConflict)
    ));
    assert_eq!(cell.owner().definition_snapshot("review")?, current);
    let installed = cell.install_reviewed_definitions(model, change, expected, &current)?;
    assert_eq!(installed.version, 3);
    Ok(())
}

#[cfg(feature = "native")]
#[test]
fn failed_install_commit_leaves_law_checked_and_in_memory_state_unchanged()
-> Result<(), Box<dyn std::error::Error>> {
    use norn_cell::engine::{EngineFault, EngineFaultKind, FaultEngine, FaultSwitch, NativeEngine};
    use norn_kernel::{
        CellCommit, CellHost as _, FactKey, FactMutation, FactVersion, FactWrite, LogicalTime,
    };

    let text = include_str!("../../norn-checker/tests/fixtures/v2/stock.json");
    let mut entities: Vec<Value> = serde_json::from_str(text)?;
    entities.retain(|doc| doc["kind"] == "entity");
    for doc in &mut entities {
        doc["scope"] = json!({});
    }
    let [bin, location] = entities.as_mut_slice() else {
        return Err("expected stock.Bin and inventory.Location".into());
    };
    let mut rule = bin["payload"]["objectType"]["invariants"][0]["rule"].take();
    bin["payload"]["objectType"]["invariants"] = json!([]);
    rule["ruleId"] = json!("stock.bin.reserved_within_on_hand");
    let mut defs = norn_cell::kernel_record_types_recording_claim_deltas();
    defs.push(from_value(bin["payload"]["objectType"].clone())?);
    let interface = from_value(location["payload"]["interface"].clone())?;
    let model = Model::from_definitions_with_interfaces(&defs, &[], &[interface])?;
    let laws = json!([rule]);
    let mut set = |rules: &Value, at: u64| {
        bin["payload"]["extensions"]["norn.v2/1.0.0"]["laws"] = rules.clone();
        let canonical =
            String::from_utf8(RuntimeValue::from_json(json!([bin, location]))?.canonical_json()?)?;
        Ok::<_, Box<dyn std::error::Error>>(install_input(
            canonical,
            format!("v2-laws-rb-{at}"),
            json!({}),
            at,
        ))
    };
    let switch = FaultSwitch::default();
    let engine = FaultEngine::new(NativeEngine::open_in_memory()?, switch.clone());
    let mut store = HostStore::from_engine(engine, model.clone())?;
    store.install_definitions(model.clone(), set(&json!([]), 1)?, Some(0), "example/dev")?;
    let row = from_value(json!({"on_hand": 5, "reserved": 1, "blocked": false}))?;
    let mut cell = SqliteCell::<Value, (), (), _>::new(store, "example/dev", |_| ())?;
    cell.advance_to(LogicalTime::from_millis(5));
    let attached_event = RuntimeValue::from_json(json!({"type": "test.attached"}))?;
    let stale_write = FactWrite {
        key: FactKey::new("stock.Bin", "bin-rb"),
        expected: FactVersion(1),
        mutation: FactMutation::Put { values: row },
    };
    let fresh_write = FactWrite {
        expected: FactVersion::ABSENT,
        ..stale_write.clone()
    };
    cell.attributed(vec![attached_event], |c| {
        assert!(
            c.commit(CellCommit {
                writes: vec![stale_write],
                ..CellCommit::empty()
            })
            .is_err()
        );
        c.commit(CellCommit {
            writes: vec![fresh_write],
            ..CellCommit::empty()
        })
    })?;
    let mut store = cell.into_store();
    let ledger = store.read().ledger(0)?;
    assert!(ledger.iter().any(
        |entry| entry.event.get("type").and_then(RuntimeValue::as_str) == Some("test.attached")
    ));
    let before_head = store.verified_head()?;
    assert_eq!(store.live_law_checked(), 0);

    let clock_regressed =
        store.install_definitions(model.clone(), set(&laws, 2)?, Some(1), "example/dev");
    assert!(matches!(clock_regressed, Err(CellError::Quantity(_))));
    assert_eq!(store.live_law_checked(), 0);
    assert_eq!(store.verified_head()?, before_head);
    assert_eq!(
        store.read().installed_definitions(None)?.map(|d| d.version),
        Some(1)
    );

    switch.arm(EngineFault {
        kind: EngineFaultKind::Io,
        transaction: 0,
        at_statement: u32::MAX,
    });
    let faulted = store.install_definitions(model.clone(), set(&laws, 6)?, Some(1), "example/dev");
    assert!(faulted.is_err());
    assert!(switch.disarm());
    assert_eq!(store.live_law_checked(), 0);
    assert_eq!(store.verified_head()?, before_head);
    assert_eq!(
        store.read().installed_definitions(None)?.map(|d| d.version),
        Some(1)
    );

    let installed = store.install_definitions(model, set(&laws, 6)?, Some(1), "example/dev")?;
    assert_eq!(installed.version, 2);
    assert_eq!(store.live_law_checked(), 1);
    Ok(())
}

#[hegel::test(cases(24))]
fn an_install_keeps_an_action_for_every_type_that_holds_records(tc: TestCase) {
    let flag = || draw(&tc, 0u64..2) == 1;
    let (before, after) = ([flag(), flag()], [flag(), flag()]);
    let result = check_reach(before, after, flag());
    result.unwrap_or_else(|error| panic!("{error}"));
}

fn check_reach(
    before: [bool; 2],
    after: [bool; 2],
    stored: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    let text = include_str!("../../norn-checker/tests/fixtures/v2/stock.json");
    let documents: Vec<Value> = serde_json::from_str(text)?;
    let of_kind = |kind: &str| -> Vec<Value> {
        let mut found = documents.clone();
        found.retain(|doc| doc.get("kind").and_then(Value::as_str) == Some(kind));
        for scope in found.iter_mut().filter_map(|doc| doc.get_mut("scope")) {
            *scope = json!({});
        }
        found
    };
    let part = |doc: &Value, at: &str| doc.pointer(at).cloned().ok_or_else(|| at.to_owned());
    let mut entities = of_kind("entity");
    let [bin, location] = entities.as_mut_slice() else {
        return Err("expected stock.Bin and inventory.Location".into());
    };
    *bin.pointer_mut("/payload/objectType/invariants")
        .ok_or("no invariants")? = json!([]);
    let action = of_kind("action").pop().ok_or("no action")?;
    let mut defs = norn_cell::kernel_record_types_recording_claim_deltas();
    defs.push(from_value(part(bin, "/payload/objectType")?)?);
    let interface = from_value(part(location, "/payload/interface")?)?;
    let model = Model::from_definitions_with_interfaces(&defs, &[], &[interface])?;
    let set = |writes: [bool; 2], at: u64| {
        let declared: Vec<Value> = ["created", "modified"]
            .iter()
            .zip(writes)
            .filter(|(_, declared)| *declared)
            .map(|(change, _)| json!({"entityKind": "stock.Bin", "change": change}))
            .collect();
        let mut action = action.clone();
        action
            .get_mut("payload")
            .and_then(Value::as_object_mut)
            .ok_or("no payload")?
            .insert("writes".to_owned(), json!(declared));
        let set = RuntimeValue::from_json(json!([bin, location, action]))?;
        Ok::<_, Box<dyn std::error::Error>>(install_input(
            String::from_utf8(set.canonical_json()?)?,
            format!("reach-{at}"),
            json!({}),
            at,
        ))
    };
    let scope = "example/dev";
    let mut store = HostStore::open_in_memory(model.clone())?;
    store.install_definitions(model.clone(), set(before, 1)?, Some(0), scope)?;
    if stored {
        let row = from_value(json!({"on_hand": 5, "reserved": 1, "blocked": false}))?;
        store.commit(&writes_batch(
            scope,
            2,
            vec![put_row("stock.Bin", "b", row)],
        ))?;
    }
    let [created, modified] = before;
    let [_, still_modified] = after;
    let lost = (modified && !still_modified) || ((created || modified) && after == [false, false]);
    let head = store.verified_head()?;
    match store.install_definitions(model, set(after, 3)?, Some(1), scope) {
        Ok(installed) => assert_eq!((stored && lost, installed.version), (false, 2)),
        Err(CellError::DefinitionMigrationRefused(reason)) => {
            assert!(stored && lost, "{reason}");
            assert!(reason.contains("`stock.Bin`"));
            assert_eq!(store.verified_head()?, head);
        }
        Err(error) => return Err(error.into()),
    }
    Ok(())
}
