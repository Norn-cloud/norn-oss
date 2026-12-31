#![cfg(all(feature = "native", not(target_arch = "wasm32")))]

use std::collections::BTreeSet;
use std::path::Path;
use std::sync::Barrier;
use std::time::Duration;

use hegel::generators as gs;
use norn_api::actions::{ActionAnswer, ActionQuery};
use norn_api::local_cell::{DEFAULT_LOCAL_CLOCK_MS, LocalActor, LocalCell, LocalCellPacks};
use norn_api::object_routes::get_queried_object;
use norn_api::policy::{PolicyObjectAccess, with_actor};
use norn_cell::engine::{NativeEngine, SqlEngine as _};
use norn_cell::{CellError, StoreOptions};
use serde_json::{Value, json, value::RawValue};

use crate::cell_fixture::{demo_query, demo_scope};

type Failure = Box<dyn std::error::Error>;

const APP: &str = include_str!("fixtures/prepared_actions.json");
const INPUT: &str = "b";

#[derive(Debug, Clone, Copy)]
enum Step {
    Save,
    Publish,
    PublishBetweenSaves,
    RefusedAsOutdated,
    RefusedAsInvalid,
    Restart,
}

fn write_of<'a>(artifacts: &'a mut [Value], property: &str) -> Result<&'a mut Value, Failure> {
    artifacts
        .iter_mut()
        .filter_map(|artifact| {
            artifact.pointer_mut("/payload/extensions/norn.v2~11.0.0/action/writes")
        })
        .filter_map(Value::as_array_mut)
        .flatten()
        .find(|write| write.get("property").and_then(Value::as_str) == Some(property))
        .ok_or_else(|| format!("{property} is not written").into())
}

fn write_constant(
    artifacts: &mut [Value],
    property: &str,
    value: &Value,
    ty: &Value,
) -> Result<(), Failure> {
    let rule = write_of(artifacts, property)?
        .pointer_mut("/rule/program/body/lets/0")
        .ok_or("the write has no rule")?;
    *rule = json!({"id": 0, "op": {"kind": "const", "value": value}, "ty": ty});
    Ok(())
}

fn body_of(count: u64) -> String {
    if count == 0 {
        INPUT.to_owned()
    } else {
        format!("v{count}")
    }
}

fn writing(count: u64) -> Result<Vec<Value>, Failure> {
    let (mut artifacts, body): (Vec<Value>, _) = (serde_json::from_str(APP)?, body_of(count));
    write_constant(
        &mut artifacts,
        "count",
        &json!({"kind": "int", "value": count}),
        &json!({"kind": "int", "lo": count, "hi": count}),
    )?;
    write_constant(
        &mut artifacts,
        "body",
        &json!({"kind": "text", "value": body}),
        &json!({"kind": "text", "maxBytes": body.len()}),
    )?;
    Ok(artifacts)
}

fn writing_an_unknown_type(count: u64) -> Result<Vec<Value>, Failure> {
    let mut artifacts = writing(count)?;
    let object_type = write_of(&mut artifacts, "count")?
        .pointer_mut("/objectType")
        .filter(|named| named.is_string())
        .ok_or("the write names no type")?;
    *object_type = json!("desk.Missing");
    Ok(artifacts)
}

fn open(folder: &Path, app: &[Box<RawValue>]) -> Result<LocalCell, Failure> {
    let packs = LocalCellPacks {
        app_artifacts: app,
        ..LocalCellPacks::default()
    };
    LocalCell::open_wal_file(
        &folder.join("cell.db"),
        demo_scope(),
        DEFAULT_LOCAL_CLOCK_MS,
        &packs,
    )
    .map_err(|refusal| format!("{refusal:?}").into())
}

fn publish(cell: &LocalCell, artifacts: &[Value], version: Option<u64>) -> bool {
    let owner = LocalActor::new("owner-1", vec!["owner".to_owned(), "admin".to_owned()]);
    let body = json!({"artifacts": artifacts, "expectedVersion": version}).to_string();
    cell.apply_definitions(&demo_query(), Some(&owner), &body)
        .is_ok()
}

fn active(cell: &LocalCell) -> Result<Option<u64>, String> {
    cell.active_definitions_version()
        .map_err(|refusal| format!("{refusal:?}"))
}

fn call_of(id: usize) -> (LocalActor, String) {
    let keeper = LocalActor::new("keeper-1", vec!["keeper".to_owned()]);
    let body = json!({"ids": {"note": format!("n{id}")}, "input": {"body": INPUT}, "idempotencyKey": format!("k{id}")});
    (keeper, body.to_string())
}

fn save(cell: &LocalCell, id: usize) {
    let (keeper, body) = call_of(id);
    let answer = cell.serve_v2_action(Some(&keeper), "POST", "/v2/actions/desk.write", &body);
    assert!(
        answer
            .as_ref()
            .is_some_and(|(status, _)| status.is_success()),
        "{answer:?}"
    );
}

fn version_of_save(cell: &LocalCell, id: usize) -> Result<u64, String> {
    let (keeper, body) = call_of(id);
    let (scope, action) = (demo_query(), "desk.write");
    let query = ActionQuery {
        org_id: scope.org_id,
        environment_id: scope.environment_id,
        version: None,
    };
    match cell.call_action(&query, Some(&keeper), action, &body) {
        Ok(ActionAnswer::Receipt(answer)) => Ok(answer.receipt.definitions_version),
        other => Err(format!("{other:?}")),
    }
}

fn saved(cell: &LocalCell, id: usize) -> Result<u64, Failure> {
    let reader = LocalActor::new("reader-1", vec!["reader".to_owned()]);
    let record = with_actor(Some(&reader), || {
        get_queried_object(
            cell.host(),
            &demo_query(),
            Some("reader-1"),
            "desk.Note",
            &format!("n{id}"),
            &PolicyObjectAccess,
        )
    })
    .map_err(|refusal| format!("{refusal:?}"))?;
    let body = norn_api::runtime::HttpResponse::disclosed(&record).body;
    let body: Value = serde_json::from_str(&body)?;
    let value = |property: &str| {
        let value = body.pointer(&format!("/values/{property}"))?;
        Some(value.get("value").unwrap_or(value).clone())
    };
    let count = value("count")
        .and_then(|count| count.as_u64())
        .ok_or_else(|| format!("no count in {body}"))?;
    assert_eq!(
        value("body"),
        Some(json!(body_of(count))),
        "both fields of one version"
    );
    Ok(count)
}

#[hegel::test(crate::hegel_cases(24))]
fn every_save_runs_the_installed_action(tc: hegel::TestCase) {
    let steps = tc.draw(
        gs::vecs(norn_testkit::hegel::tuples!(
            gs::sampled_from(vec![
                Step::Save,
                Step::Publish,
                Step::PublishBetweenSaves,
                Step::RefusedAsOutdated,
                Step::RefusedAsInvalid,
                Step::Restart,
            ]),
            crate::ints::<u64>(1, 1_000)
        ))
        .min_size(6)
        .max_size(16),
    );
    each_save_after(steps).unwrap();
}

fn each_save_after(steps: Vec<(Step, u64)>) -> Result<(), Failure> {
    let folder = tempfile::tempdir()?;
    let app: Vec<Box<RawValue>> = serde_json::from_str(APP)?;
    let mut cell = open(folder.path(), &app)?;
    let (mut installed, mut next) = (0, 0_usize);
    let mut check =
        |cell: &LocalCell, before: (Option<u64>, u64), after: u64| -> Result<u64, Failure> {
            let id = next;
            next = next.saturating_add(1);
            let used = version_of_save(cell, id)?;
            let expected = if Some(used) == before.0 {
                before.1
            } else {
                after
            };
            assert_eq!(saved(cell, id)?, expected, "saved under version {used}");
            Ok(used)
        };
    let version = active(&cell)?;
    assert_eq!(
        Some(check(&cell, (version, installed), installed)?),
        version
    );
    for (step, count) in steps {
        let version = active(&cell)?;
        match step {
            Step::Save => {}
            Step::Publish => {
                assert!(publish(&cell, &writing(count)?, version));
                installed = count;
            }
            Step::PublishBetweenSaves => {
                let next_version = writing(count)?;
                let mut used = BTreeSet::new();
                std::thread::scope(|scope| -> Result<(), Failure> {
                    let publishing = scope.spawn(|| publish(&cell, &next_version, version));
                    while !publishing.is_finished() {
                        used.insert(Some(check(&cell, (version, installed), count)?));
                    }
                    assert!(publishing.join().is_ok_and(|published| published));
                    Ok(())
                })?;
                assert!(used.is_subset(&BTreeSet::from([version, active(&cell)?])));
                installed = count;
            }
            Step::RefusedAsOutdated => {
                let outdated = version.map(|version| version.saturating_sub(1));
                assert!(!publish(&cell, &writing(count)?, outdated));
            }
            Step::RefusedAsInvalid => {
                assert!(!publish(&cell, &writing_an_unknown_type(count)?, version));
            }
            Step::Restart => {
                drop(cell);
                cell = open(folder.path(), &[])?;
            }
        }
        let version = active(&cell)?;
        for _ in 0..2 {
            assert_eq!(
                Some(check(&cell, (version, installed), installed)?),
                version
            );
        }
    }
    Ok(())
}

#[hegel::test(crate::hegel_cases(3))]
fn a_version_published_during_a_save_waits_for_it(tc: hegel::TestCase) {
    publish_during_a_save(tc.draw(crate::ints::<u64>(1, 1_000))).unwrap();
}

fn publish_during_a_save(count: u64) -> Result<(), Failure> {
    let folder = tempfile::tempdir()?;
    let app: Vec<Box<RawValue>> = serde_json::from_str(APP)?;
    let cell = open(folder.path(), &app)?;
    save(&cell, 0);
    let version = active(&cell)?;
    let other = NativeEngine::open(&folder.path().join("cell.db"), StoreOptions::default())?;
    let next_version = writing(count)?;
    let (save_begins, publish_begins) = (Barrier::new(2), Barrier::new(2));
    std::thread::scope(|scope| -> Result<(), Failure> {
        let (saving, publishing) = other.transaction(|| {
            let saving = scope.spawn(|| {
                save_begins.wait();
                version_of_save(&cell, 1)
            });
            save_begins.wait();
            std::thread::sleep(Duration::from_millis(200));
            let publishing = scope.spawn(|| {
                publish_begins.wait();
                publish(&cell, &next_version, version)
            });
            publish_begins.wait();
            std::thread::sleep(Duration::from_millis(200));
            assert!(!saving.is_finished(), "the save was not held");
            assert!(!publishing.is_finished(), "published during the save");
            Ok::<_, CellError>((saving, publishing))
        })?;
        let Ok(used) = saving.join() else {
            return Err("the save stopped".into());
        };
        assert_eq!(Some(used?), version);
        assert!(publishing.join().is_ok_and(|published| published));
        Ok(())
    })?;
    assert_eq!(saved(&cell, 1)?, 0, "stored by the held save");
    let used = version_of_save(&cell, 2)?;
    let now = active(&cell)?;
    assert!(now > version);
    assert_eq!(Some(used), now);
    assert_eq!(saved(&cell, 2)?, count);
    Ok(())
}
