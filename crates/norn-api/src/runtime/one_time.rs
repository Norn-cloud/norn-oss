use std::collections::BTreeMap;
use std::path::Path;

use hegel::generators as gs;
use norn_cell::engine::NativeEngine;
use norn_cell::{HostStore, JournalMode, StoreOptions, day_in};
use norn_ir::RuntimeObject;
use norn_kernel::{CellCommit, CellHost as _, FactKey, FactMutation, FactWrite, LogicalTime};
use serde_json::{Value, json};

use super::{CellRuntime, DEFAULT_LOCAL_CLOCK_MS, HttpRequest, LocalCellPacks};
use crate::host::ActionCell;
use crate::policy::LocalActor;
use crate::scope::demo_scope;

type Failure = Box<dyn std::error::Error>;
type Workspace = CellRuntime<NativeEngine>;

const DAY_MS: u64 = 86_400_000;
const ZONE: &str = "Africa/Cairo";
const CARD: &str = "sample.Card";
const MEMBER: &str = "sample.Member";

#[derive(Debug, Clone, Copy)]
enum Step {
    DayPasses,
    Saved,
    SavedElsewhere,
    OnlyTimeMoves,
    SavedByTheRead,
    Read,
}

fn put(
    cell: &mut ActionCell<NativeEngine>,
    at: LogicalTime,
    (of, id): (&str, &str),
    fields: &[(&str, &str)],
) -> Result<(), String> {
    cell.advance_to(at);
    let key = FactKey::new(of, id);
    let expected = cell.load(&key).map_err(|error| error.to_string())?.version;
    let values = fields
        .iter()
        .map(|(name, text)| ((*name).to_owned(), (*text).into()))
        .collect();
    let commit = CellCommit {
        writes: vec![FactWrite {
            key,
            expected,
            mutation: FactMutation::Put { values },
        }],
        ..CellCommit::empty()
    };
    cell.commit(commit)
        .map(drop)
        .map_err(|error| format!("{error:?}"))
}

fn relabel(
    runtime: &Workspace,
    (stored, options): (&Path, StoreOptions),
    step: Step,
    label: usize,
) -> Result<(), Failure> {
    let at = runtime.clock.present();
    let text = format!("label-{label}");
    let fields = [("label", text.as_str())];
    if matches!(step, Step::SavedElsewhere) {
        let engine = NativeEngine::open_unsynced(stored, options)?;
        let active = HostStore::read_active_definitions(&engine)?.ok_or("no definitions")?;
        let retained = crate::kernel_set::retained_artifacts(&active.canonical_set)?;
        let model = crate::kernel_set::serving_model_installed(&retained, &active.model_hash)?;
        let store = HostStore::from_engine(engine, model)?;
        let mut cell = ActionCell::new(store, demo_scope().key(), |_| RuntimeObject::new())?;
        return Ok(put(&mut cell, at, (CARD, "c1"), &fields)?);
    }
    let mut cell = runtime.host.cell().map_err(|error| error.explanation)?;
    if matches!(step, Step::OnlyTimeMoves) {
        cell.advance_to(at);
        return Ok(());
    }
    Ok(put(&mut cell, at, (CARD, "c1"), &fields)?)
}

fn opened(stored: &Path, options: StoreOptions) -> Result<Workspace, Failure> {
    let mut documents: Vec<Value> =
        serde_json::from_str(include_str!("../../tests/fixtures/members.json"))?;
    documents.push(json!({
        "irVersion": "0.1", "artifactId": "sample.members.membership", "kind": "membership",
        "namespace": "sample", "name": "members", "version": "1.0.0", "lifecycle": "draft",
        "dependencies": [], "scope": {"orgId": "org_demo", "environmentId": "dev"},
        "provenance": {"source": "authoring_sdk"},
        "payload": {
            "membershipVersion": "0.1", "objectType": MEMBER, "subject": "person",
            "status": "status", "active": ["active"], "from": "starts", "until": "ends",
            "timezone": ZONE, "keepers": {"property": "role", "anyOf": ["keeper"]},
            "withoutRecord": []
        }
    }));
    let app_artifacts = documents
        .iter()
        .map(serde_json::value::to_raw_value)
        .collect::<Result<Vec<_>, _>>()?;
    let packs = LocalCellPacks {
        app_artifacts: &app_artifacts,
        ..LocalCellPacks::default()
    };
    let engine = NativeEngine::open_unsynced(stored, options)?;
    let runtime =
        Workspace::open_engine(engine, demo_scope(), DEFAULT_LOCAL_CLOCK_MS, &packs, None)
            .map_err(|error| error.explanation)?;
    let today = day_in(DEFAULT_LOCAL_CLOCK_MS, ZONE)?;
    let tomorrow = day_in(DEFAULT_LOCAL_CLOCK_MS.saturating_add(DAY_MS), ZONE)?;
    let active = ("status", "active");
    let keeper = [("person", "user:kept"), ("role", "keeper"), active];
    let leaves = ("ends", today.as_str());
    let leaver = [("person", "user:leaver"), ("role", "clerk"), active, leaves];
    let starts = ("starts", tomorrow.as_str());
    let joiner = [("person", "user:joiner"), ("role", "clerk"), active, starts];
    let at = runtime.clock.present();
    let mut cell = runtime.host.cell().map_err(|error| error.explanation)?;
    put(&mut cell, at, (MEMBER, "kept"), &keeper)?;
    put(&mut cell, at, (MEMBER, "leaver"), &leaver)?;
    put(&mut cell, at, (MEMBER, "joiner"), &joiner)?;
    put(&mut cell, at, (CARD, "c1"), &[("label", "label-0")])?;
    drop(cell);
    let _entry = runtime
        .open_in_emergency("user:helper", "operator", "locked out")
        .map_err(|error| error.explanation)?;
    Ok(runtime)
}

fn label_seen(runtime: &Workspace, name: &str, path: &str) -> Result<Option<usize>, String> {
    let roles = vec!["clerk".to_owned(), "owner".to_owned()];
    let reader = LocalActor::new(format!("user:{name}"), roles).attested();
    let request = HttpRequest {
        method: "GET".to_owned(),
        path: path.to_owned(),
        query: "orgId=org_demo&environmentId=dev".to_owned(),
        headers: BTreeMap::new(),
        body: String::new(),
    };
    let answer = runtime.dispatch(&request, Some(&reader));
    if answer.status == 403 && answer.body.contains("authz.no_active_access") {
        return Ok(None);
    }
    let found = answer.body.split_once("label-").map(|(_before, rest)| {
        rest.chars()
            .take_while(char::is_ascii_digit)
            .collect::<String>()
    });
    found
        .and_then(|digits| digits.parse().ok())
        .map(Some)
        .ok_or_else(|| format!("{} {}", answer.status, answer.body))
}

fn read_while_others_save(
    steps: &[Step],
    path: &str,
    options: StoreOptions,
) -> Result<(), Failure> {
    let directory = tempfile::tempdir()?;
    let stored = directory.path().join("sample.sqlite");
    let runtime = opened(&stored, options)?;
    let one_time = runtime.clock.hold();
    let (mut passed, mut moved, mut label) = (false, false, 0_usize);
    for step in steps {
        match step {
            Step::DayPasses => {
                let _now = runtime.advance_clock(DAY_MS);
                passed = true;
            }
            Step::Saved | Step::SavedElsewhere | Step::OnlyTimeMoves => {
                let saves = !matches!(step, Step::OnlyTimeMoves);
                label = label.saturating_add(usize::from(saves));
                let done = std::thread::scope(|threads| {
                    let change = || {
                        relabel(&runtime, (&stored, options), *step, label)
                            .map_err(|error| error.to_string())
                    };
                    threads.spawn(change).join()
                });
                done.map_err(|_panic| "the save panicked")??;
                moved = moved || (saves && passed);
            }
            Step::SavedByTheRead => {
                let told = relabel(&runtime, (&stored, options), *step, label.saturating_add(1));
                let told = told.map_err(|error| error.to_string());
                assert!(
                    matches!(&told, Err(why) if why.contains("a read may not save")),
                    "{steps:?} {told:?}"
                );
            }
            Step::Read => {
                let leaver = label_seen(&runtime, "leaver", path)?;
                let joiner = label_seen(&runtime, "joiner", path)?;
                let helper = label_seen(&runtime, "helper", path)?;
                let wanted = if moved {
                    (None, None, Some(label))
                } else {
                    (Some(label), Some(label), None)
                };
                assert_eq!((leaver, helper, joiner), wanted, "{steps:?} {path}");
            }
        }
    }
    drop(one_time);
    let leaver = label_seen(&runtime, "leaver", path)?;
    let helper = label_seen(&runtime, "helper", path)?;
    assert_eq!(
        (leaver.is_none(), helper.is_none()),
        (passed, passed),
        "{steps:?} {path}"
    );
    relabel(
        &runtime,
        (&stored, options),
        Step::Saved,
        label.saturating_add(1),
    )?;
    Ok(())
}

#[hegel::test(crate::hegel_cases(60))]
fn nothing_saved_after_access_ended_is_read_with_the_time_before(tc: hegel::TestCase) {
    let paths = ["/v1/objects/sample.Card", "/v1/objects/sample.Card/c1"];
    let path = tc.draw(gs::sampled_from(paths.to_vec()));
    let moves = || gs::sampled_from(vec![Step::Saved, Step::SavedElsewhere, Step::OnlyTimeMoves]);
    let any = || {
        gs::sampled_from(vec![
            Step::DayPasses,
            Step::Saved,
            Step::SavedElsewhere,
            Step::OnlyTimeMoves,
            Step::SavedByTheRead,
            Step::Read,
        ])
    };
    let drawn = if tc.draw(gs::booleans()) { 6_usize } else { 0 };
    let mut steps: Vec<Step> = (0..tc.draw(crate::ints(0, drawn)))
        .map(|_| tc.draw(any()))
        .collect();
    steps.push(Step::Read);
    if tc.draw(gs::booleans()) {
        steps.extend([Step::DayPasses, tc.draw(moves()), Step::Read]);
    }
    let beside = tc.draw(gs::booleans());
    let options = StoreOptions {
        journal_mode: if beside {
            JournalMode::Wal
        } else {
            JournalMode::Delete
        },
        ..StoreOptions::default()
    };
    let told = read_while_others_save(&steps, path, options).map_err(|error| error.to_string());
    assert_eq!(told, Ok(()), "{steps:?} {path} {beside}");
}
