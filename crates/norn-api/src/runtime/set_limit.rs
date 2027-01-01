use super::{CellRuntime, HttpRequest, LocalCellPacks};
use crate::cell_definitions::{APPLY_PATH, PLAN_PATH, codes::SET_TOO_LARGE};
use crate::cell_restore::{ExportSights, backup_cell, restore_cell, restore_export};
use crate::change_lock::ChangeLock;
use crate::object_query::ObjectQueryParams;
use crate::policy::LocalActor;
use crate::refusal::Refusal;
use crate::scope::demo_scope;
use norn_cell::{HostStore, StoreOptions, engine::NativeEngine};
use serde_json::{Value, json, value::RawValue};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

type Cell = CellRuntime<NativeEngine>;
type Test<T = ()> = Result<T, Box<dyn std::error::Error>>;

const UNITS: &str = include_str!("../../../../registry/core/artifacts/core.units.json");

fn said<T>(outcome: Result<T, Refusal>) -> Test<T> {
    outcome.map_err(|refusal| format!("{refusal:?}").into())
}

fn artifact(name: &str, kind: &str, padding: usize, payload: &Value) -> Value {
    json!({
        "irVersion": "0.1", "artifactId": format!("demo.{name}.{kind}"), "kind": kind,
        "name": name, "namespace": "demo", "version": "1.0.0", "lifecycle": "draft",
        "scope": {"orgId": "org_demo", "environmentId": "dev"}, "dependencies": [],
        "provenance": {"source": "authoring_sdk", "sourcePath": "x".repeat(padding.saturating_add(1))},
        "payload": payload,
    })
}

fn entity(name: &str, padding: usize) -> Value {
    artifact(
        name,
        "entity",
        padding,
        &json!({"entityVersion": "2.0", "objectType": {
            "name": format!("demo.{name}"),
            "properties": [{"id": "label", "type": {"kind": "text"}}],
        }}),
    )
}

fn own(padding: usize) -> Vec<Value> {
    let policy = json!({"accessVersion": "0.1", "policyId": "demo.desk", "rules": [{
        "ruleId": "item", "actions": ["norn.read"], "resourceType": "demo.Item",
        "scope": {"dimensions": ["org", "environment"]},
        "allOf": [{"role": {"anyOf": ["owner"]}}],
    }]});
    vec![
        entity("Item", padding),
        artifact("desk", "policy", 0, &policy),
    ]
}

fn raw(artifacts: &[Value]) -> Test<Vec<Box<RawValue>>> {
    artifacts
        .iter()
        .map(|artifact| Ok(serde_json::value::to_raw_value(artifact)?))
        .collect()
}

fn started(path: &Path, artifacts: &[Value], changes: ChangeLock) -> Test<Result<Cell, Refusal>> {
    let packs = LocalCellPacks {
        base_artifacts: &[RawValue::from_string(UNITS.to_owned())?],
        app_artifacts: &raw(artifacts)?,
    };
    let engine = NativeEngine::open(path, StoreOptions::default())?;
    let scope = demo_scope();
    Ok(Cell::open_with(changes, engine, scope, 1_000, &packs, None))
}

fn opened(path: &Path, artifacts: &[Value]) -> Test<Cell> {
    said(started(path, artifacts, ChangeLock::default())?)
}

fn limited(path: &Path, limit: usize) -> Test<Cell> {
    said(started(path, &[], ChangeLock::at_most(limit))?)
}

fn installed(cell: &Cell) -> Test<(u64, String)> {
    let active = said(cell.host.active_definitions())?.ok_or("no definitions")?;
    Ok((active.version, active.canonical_set))
}

fn sent(cell: &Cell, path: &str, artifacts: &[Value]) -> Test<(u16, Value)> {
    let member = LocalActor::new("kim", vec!["member".to_owned()]).attested();
    assert_eq!(sent_by(&member, cell, path, artifacts)?.0, 403);
    sent_by(
        &LocalActor::owner("casey").attested(),
        cell,
        path,
        artifacts,
    )
}

fn sent_by(actor: &LocalActor, cell: &Cell, path: &str, artifacts: &[Value]) -> Test<(u16, Value)> {
    let body = json!({"artifacts": artifacts, "expectedVersion": installed(cell)?.0});
    let request = HttpRequest {
        method: "POST".to_owned(),
        path: path.to_owned(),
        query: "orgId=org_demo&environmentId=dev".to_owned(),
        headers: BTreeMap::new(),
        body: body.to_string(),
    };
    let answer = cell.dispatch(&request, Some(actor));
    let told: Value = serde_json::from_str(&answer.body)?;
    Ok((answer.status, told.get("code").cloned().unwrap_or_default()))
}

fn a_change(padding: usize, change: &[Value], limit: impl FnOnce(usize, usize) -> usize) -> Test {
    let directory = tempfile::tempdir()?;
    let [path, twin] = ["cell.db", "twin.db"].map(|name| directory.path().join(name));
    let mut before = 0;
    for stored in [&path, &twin] {
        let cell = opened(stored, &own(padding))?;
        before = installed(&cell)?.1.len();
    }
    let free = opened(&twin, &[])?;
    assert_eq!(sent(&free, APPLY_PATH, change)?, (200, Value::Null));
    let free = installed(&free)?;
    let after = free.1.len();
    let limit = limit(before, after);
    let cell = limited(&path, limit)?;
    let start = installed(&cell)?;
    let fits = after <= limit || after <= before;
    let expected = if fits {
        (200, Value::Null)
    } else {
        (413, json!(SET_TOO_LARGE))
    };
    let label = format!("{before} to {after} at {limit}");
    assert_eq!(sent(&cell, PLAN_PATH, change)?, expected, "{label}");
    assert_eq!(installed(&cell)?, start, "{label}");
    assert_eq!(sent(&cell, APPLY_PATH, change)?, expected, "{label}");
    assert_eq!(
        installed(&cell)?,
        if fits { free } else { start },
        "{label}"
    );
    Ok(())
}

#[hegel::test(crate::hegel_cases(24))]
fn a_change_is_accepted_when_the_set_fits_or_does_not_grow(tc: hegel::TestCase) {
    let padding = tc.draw(crate::ints(0_usize, 400));
    let next = tc.draw(crate::ints(0_usize, 400));
    let change = match tc.draw(crate::ints(0_u8, 4)) {
        0 => vec![entity("Item", padding)],
        1 => vec![entity("Note", next)],
        2 => vec![entity("Item", padding.saturating_add(1))],
        _ => vec![entity("Item", next)],
    };
    let place = tc.draw(crate::ints(0_u8, 7));
    let drawn = tc.draw(crate::ints(1_usize, 20_000));
    let outcome = a_change(padding, &change, |before, after| match place {
        0 => 1,
        1 => before.saturating_sub(1),
        2 => before,
        3 => after.saturating_sub(1),
        4 => after,
        5 => after.saturating_add(1),
        _ => drawn,
    });
    assert!(outcome.is_ok(), "{outcome:?}");
}

fn a_first_start(padding: usize, limit: impl FnOnce(usize, usize) -> usize) -> Test {
    let directory = tempfile::tempdir()?;
    let [base, twin, path] = ["base.db", "twin.db", "cell.db"].map(|n| directory.path().join(n));
    let pack = own(padding);
    let base = installed(&opened(&base, &[])?)?.1.len();
    let free = installed(&opened(&twin, &pack)?)?;
    let limit = limit(base, free.1.len());
    match started(&path, &pack, ChangeLock::at_most(limit))? {
        Ok(cell) => {
            assert!(free.1.len() <= limit, "{} at {limit}", free.1.len());
            assert_eq!(installed(&cell)?, free);
        }
        Err(refused) => {
            assert!(free.1.len() > limit, "{} at {limit}", free.1.len());
            assert_eq!((refused.status, refused.code), (413, SET_TOO_LARGE.into()));
            let engine = NativeEngine::open(&path, StoreOptions::default())?;
            let left = HostStore::read_active_definitions(&engine)?;
            assert!(left.is_none(), "{left:?}");
            drop(engine);
            assert_eq!(installed(&opened(&path, &pack)?)?, free);
        }
    }
    Ok(())
}

#[hegel::test(crate::hegel_cases(16))]
fn a_first_start_is_accepted_exactly_when_its_set_fits(tc: hegel::TestCase) {
    let padding = tc.draw(crate::ints(0_usize, 400));
    let place = tc.draw(crate::ints(0_u8, 5));
    let outcome = a_first_start(padding, |base, whole| match place {
        0 => 1,
        1 => base.saturating_sub(1),
        2 => base,
        3 => whole.saturating_sub(1),
        4 => whole,
        _ => whole.saturating_add(1),
    });
    assert!(outcome.is_ok(), "{outcome:?}");
}

fn copies(path: &Path) -> Test<[PathBuf; 3]> {
    let beside = |name: &str| path.with_file_name(name);
    let [cell, export] = ["restored.db", "exported.db"].map(beside);
    let _cell = restore_cell(path, &cell, &beside("staging"), None, false)?;
    let _backup = backup_cell(path, &beside("backup"), None, None)?;
    let _export = restore_export(&beside("backup"), &export, None, ExportSights::Without)?;
    Ok([path.to_owned(), cell, export])
}

fn above_the_limit(padding: usize, limit: impl FnOnce(usize) -> usize) -> Test {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("cell.db");
    let source = own(padding);
    let start = installed(&opened(&path, &source)?)?;
    let limit = limit(start.1.len());
    for stored in copies(&path)? {
        let cell = limited(&stored, limit)?;
        assert_eq!(installed(&cell)?, start, "{}", stored.display());
        assert_eq!(cell.marked_parts(), [""; 0], "{}", stored.display());
        let (owner, scope) = cell.startup_owner();
        let query = ObjectQueryParams::default();
        said(cell.query_objects(&scope, Some(&owner), "demo.Item", &query))?;
        let cell = said(cell.apply_startup_pack(&raw(&source)?))?;
        assert_eq!(installed(&cell)?, start, "{}", stored.display());
        let more = [source.clone(), vec![entity("Note", 0)]].concat();
        let refused = cell
            .apply_startup_pack(&raw(&more)?)
            .err()
            .ok_or("the added type was accepted")?;
        assert_eq!(refused.code, SET_TOO_LARGE, "{}", stored.display());
        assert!(refused.explanation.contains("still work"), "{refused:?}");
        let cell = limited(&stored, limit)?;
        assert_eq!(installed(&cell)?, start, "{}", stored.display());
        let larger = [entity("Item", padding.saturating_add(1))];
        let too_large = (413, json!(SET_TOO_LARGE));
        assert_eq!(sent(&cell, APPLY_PATH, &larger)?, too_large);
        let smaller = [entity("Item", padding.saturating_sub(1))];
        assert_eq!(sent(&cell, APPLY_PATH, &smaller)?, (200, Value::Null));
        let shrunk = installed(&cell)?.1.len();
        assert_eq!(
            shrunk.saturating_add(1),
            start.1.len(),
            "{}",
            stored.display()
        );
    }
    Ok(())
}

#[hegel::test(crate::hegel_cases(6))]
fn a_store_above_the_limit_opens_starts_and_can_shrink(tc: hegel::TestCase) {
    let padding = tc.draw(crate::ints(1_usize, 400));
    let below = tc.draw(crate::ints(1_usize, 400));
    let lowest = above_the_limit(padding, |_| 1);
    assert!(lowest.is_ok(), "{lowest:?}");
    let outcome = above_the_limit(padding, |bytes| bytes.saturating_sub(below));
    assert!(outcome.is_ok(), "{outcome:?}");
}
