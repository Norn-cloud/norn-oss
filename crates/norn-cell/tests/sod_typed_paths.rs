#![doc = " Live `SqliteCell` / `norn-kernel` runtime parity tests for typed"]
#![doc = " separation-of-duties (`SoD`) packs (`AC1`–`AC2`)."]

use std::collections::BTreeMap;
use std::error::Error;

use norn_cell::{Model, SqliteCell, kernel_record_types_recording_claim_deltas};
use norn_checker::decode_artifact_json;
use norn_ir::{ActionRoot, ArtifactEnvelope, ObjectTypeDef};
use norn_kernel::action_commit::v2_exec::V2Policy;
use norn_kernel::cell_host::JsonObject;
use norn_kernel::{
    ActionAuthorizer, ActionAuthzRequest, ActionCall, ActionDenial, ActionOutcome,
    ActionReadAuthzRequest, ActionReadTypeAuthzRequest, DecisionTurn, FactEvent, LogicalTime,
    TypeCatalog, World, commit_action,
};
use serde_json::Value;

type TestResult = Result<(), Box<dyn Error>>;
type Cell = SqliteCell<FactEvent, JsonObject, JsonObject>;
type Step = (String, String, String, Value, bool);

const SCOPE: &str = "org_demo/dev";
const NOW_MS: u64 = 10_000;
const PAYMENT_FIX: &str = include_str!("../../norn-checker/tests/fixtures/sod/payment_base.json");
const TWO_OBJECT_FIX: &str =
    include_str!("../../norn-checker/tests/fixtures/sod/two_object_base.json");
const STEPS_FIX: &str = include_str!("../../norn-checker/tests/fixtures/sod/runtime_steps.json");

struct AllowV2<'a>(&'a V2Policy);

impl ActionAuthorizer for AllowV2<'_> {
    fn v2_policy(&self) -> Option<&V2Policy> {
        Some(self.0)
    }

    fn authorize(&self, _: &ActionAuthzRequest<'_>) -> Result<(), ActionDenial> {
        Ok(())
    }

    fn authorize_read(&self, _: &ActionReadAuthzRequest<'_>) -> Result<(), ActionDenial> {
        Ok(())
    }

    fn authorize_read_type(&self, _: &ActionReadTypeAuthzRequest<'_>) -> Result<(), ActionDenial> {
        Ok(())
    }
}

fn run_steps(fixture: &str, steps: &[Step]) -> TestResult {
    let raw: Vec<Value> = serde_json::from_str(fixture)?;
    let artifacts: Vec<ArtifactEnvelope> = raw
        .iter()
        .map(|item| decode_artifact_json(item).map_err(|d| format!("{d:?}").into()))
        .collect::<Result<_, Box<dyn Error>>>()?;
    let mut defs = kernel_record_types_recording_claim_deltas();
    let mut actions = BTreeMap::new();
    for item in &raw {
        match item.get("kind").and_then(Value::as_str) {
            Some("entity") => {
                if let Some(obj) = item.pointer("/payload/objectType") {
                    defs.push(serde_json::from_value::<ObjectTypeDef>(obj.clone())?);
                }
            }
            Some("action") => {
                if let Some(payload) = item.get("payload") {
                    let act: ActionRoot = serde_json::from_value(payload.clone())?;
                    actions.insert(act.action_id.clone(), act);
                }
            }
            Some(_) | None => {}
        }
    }
    let model = Model::from_definitions(&defs, &[])?;
    let types = TypeCatalog::new(model.object_types());
    let mut cell: Cell = SqliteCell::open_in_memory(model.clone(), SCOPE, |_| JsonObject::new())?;
    cell.advance_to(LogicalTime::from_millis(NOW_MS));
    let policy = V2Policy::from_artifacts(&artifacts)?;
    for (action_name, actor, key, body, want_ok) in steps {
        let action = actions.get(action_name).ok_or("missing action")?;
        let input: JsonObject = serde_json::from_value(body.clone())?;
        let request = ActionCall {
            action,
            action_artifact_id: &format!("{action_name}.action"),
            action_version: "1.0.0",
            scope: BTreeMap::from([
                ("orgId".to_owned(), "org_demo".to_owned()),
                ("environmentId".to_owned(), "dev".to_owned()),
            ]),
            actor: actor.clone(),
            approved_intent: None,
            input,
            idempotency_key: key.clone(),
            object_type: None,
            trace: None,
            turn: DecisionTurn {
                id: format!("turn-{key}"),
                now: LogicalTime::from_millis(NOW_MS),
                world: World::Main,
                consumes: None,
            },
        };
        let res: Result<ActionOutcome, _> =
            commit_action(&mut cell, &types, &request, &AllowV2(&policy));
        assert_eq!(
            res.is_ok(),
            *want_ok,
            "{action_name}/{actor}/{key}: {res:?}"
        );
    }
    Ok(())
}

#[test]
fn typed_sod_runtime_matches_single_and_two_object_prior_approval() {
    crate::hegel_support::assert_hegel(1, |tc| {
        let _seed = crate::hegel_support::draw(&tc, 0u8..2);
        let run = || -> TestResult {
            let steps_by_group: BTreeMap<String, Vec<Step>> = serde_json::from_str(STEPS_FIX)?;
            for (group, fixture) in [("payment", PAYMENT_FIX), ("two_object", TWO_OBJECT_FIX)] {
                let steps = steps_by_group
                    .get(group)
                    .filter(|s| !s.is_empty())
                    .ok_or("missing steps")?;
                run_steps(fixture, steps)?;
            }
            Ok(())
        };
        let outcome = run();
        assert!(outcome.is_ok(), "{outcome:?}");
    });
}
