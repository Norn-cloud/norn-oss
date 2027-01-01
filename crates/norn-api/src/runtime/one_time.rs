use std::collections::BTreeMap;

use hegel::generators as gs;
use norn_cell::day_in;
use norn_cell::engine::NativeEngine;
use norn_kernel::{CellCommit, CellHost as _, FactKey, FactMutation, FactWrite};
use serde_json::{Value, json};

use super::{CellRuntime, DEFAULT_LOCAL_CLOCK_MS, HttpRequest, LocalCellPacks};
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
    Read,
}

fn put(runtime: &Workspace, of: &str, id: &str, fields: &[(&str, &str)]) -> Result<(), String> {
    let mut cell = runtime.host.cell().map_err(|error| error.explanation)?;
    cell.advance_to(runtime.clock.present());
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

fn opened() -> Result<Workspace, Failure> {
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
    let engine = NativeEngine::open_in_memory()?;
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
    put(&runtime, MEMBER, "kept", &keeper)?;
    put(&runtime, MEMBER, "leaver", &leaver)?;
    put(&runtime, MEMBER, "joiner", &joiner)?;
    put(&runtime, CARD, "c1", &[("label", "label-0")])?;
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

fn read_while_others_save(steps: &[Step], path: &str) -> Result<(), Failure> {
    let runtime = opened()?;
    let one_time = runtime.clock.hold();
    let (mut passed, mut moved, mut label) = (false, false, 0_usize);
    for step in steps {
        match step {
            Step::DayPasses => {
                let _now = runtime.advance_clock(DAY_MS);
                passed = true;
            }
            Step::Saved => {
                label = label.saturating_add(1);
                let text = format!("label-{label}");
                let saved = std::thread::scope(|threads| {
                    let save = || put(&runtime, CARD, "c1", &[("label", &text)]);
                    threads.spawn(save).join()
                });
                saved.map_err(|_panic| "the save panicked")??;
                moved = passed;
            }
            Step::Read => {
                let leaver = label_seen(&runtime, "leaver", path)?;
                let joiner = label_seen(&runtime, "joiner", path)?;
                let wanted = if moved {
                    (None, Some(label))
                } else {
                    (Some(label), None)
                };
                assert_eq!((leaver, joiner), wanted, "{steps:?} {path}");
            }
        }
    }
    drop(one_time);
    let leaver = label_seen(&runtime, "leaver", path)?;
    assert_eq!(leaver.is_none(), passed, "{steps:?} {path}");
    Ok(())
}

#[hegel::test(crate::hegel_cases(40))]
fn nothing_saved_after_access_ended_is_read_with_the_time_before(tc: hegel::TestCase) {
    let paths = ["/v1/objects/sample.Card", "/v1/objects/sample.Card/c1"];
    let path = tc.draw(gs::sampled_from(paths.to_vec()));
    let step = || gs::sampled_from(vec![Step::DayPasses, Step::Saved, Step::Read]);
    let mut steps: Vec<Step> = (0..tc.draw(crate::ints(0, 7_usize)))
        .map(|_| tc.draw(step()))
        .collect();
    steps.push(Step::Read);
    let told = read_while_others_save(&steps, path).map_err(|error| error.to_string());
    assert_eq!(told, Ok(()), "{steps:?} {path}");
}
