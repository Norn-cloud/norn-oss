#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "focused action preparation regression"
)]

//! Prepared derivations are opaque, single-use tokens bound to one call.

use crate::support::{demo_scope, main_turn};
use std::convert::Infallible;

use norn_ir::{ActionRoot, ObjectTypeDef, ZenExpression};
use norn_kernel::cell_host::JsonObject;
use norn_kernel::{
    ActionAuthzRequest, ActionCall, ActionDenial, ActionInputPreparation, ActionOutcome, CellHost,
    FactEvent, FactKey, TypeCatalog, commit_action, commit_action_with_preparation,
    prepare_action_input, prepare_action_input_for_call,
};
use norn_testkit::cell_host::MemoryCell;
use norn_testkit::proptest;
use serde_json::json;

type Cell = MemoryCell<FactEvent, JsonObject, JsonObject>;

struct Allow;

impl norn_kernel::ActionAuthorizer for Allow {
    fn authorize(&self, _request: &ActionAuthzRequest<'_>) -> Result<(), ActionDenial> {
        Ok(())
    }
}

fn action() -> ActionRoot {
    serde_json::from_value(json!({
        "actionId": "test.target.create",
        "scopeRequired": ["orgId", "environmentId"],
        "idempotent": true,
        "ledgered": true,
        "inputSchema": {
            "type": "object",
            "additionalProperties": false,
            "properties": {"code": {"type": "string"}},
            "required": ["code"]
        },
        "outputSchema": {
            "type": "object",
            "additionalProperties": false,
            "properties": {}
        },
        "derive": [{"field": "code", "expression": "upper(trim(input.code))"}],
        "writes": [{"entityKind": "test.Target", "change": "created"}],
        "effectProgram": {
            "kind": "upsert_input_object",
            "objectKind": "test.Target",
            "objectIdField": "code",
            "entityArtifactId": "test.Target.entity",
            "entityArtifactVersion": "1.0.0",
            "writeMode": {"kind": "create_only"}
        }
    }))
    .unwrap()
}

fn types() -> Vec<ObjectTypeDef> {
    serde_json::from_value(json!([{
        "name": "test.Target",
        "properties": [{"id": "code", "type": {"kind": "text"}}]
    }]))
    .unwrap()
}

fn input(code: &str) -> JsonObject {
    serde_json::from_value(json!({"code": code})).unwrap()
}

fn call<'a>(action: &'a ActionRoot, input: JsonObject, action_version: &'a str) -> ActionCall<'a> {
    ActionCall {
        action,
        action_artifact_id: "test.target.create.action",
        action_version,
        scope: demo_scope(),
        actor: "test:caller".to_owned(),
        approved_intent: None,
        input,
        idempotency_key: "prepared-token".to_owned(),
        object_type: None,
        turn: main_turn("prepared-token-turn".to_owned(), 1_000),
        trace: None,
    }
}

fn cell() -> Cell {
    MemoryCell::new(|_| JsonObject::new()).with_types(types())
}

fn assert_rejected_preparation(
    label: &str,
    preparation: ActionInputPreparation<'_>,
    call: &ActionCall<'_>,
    catalog: &TypeCatalog<'_>,
) {
    let mut storage = cell();
    let refusal = commit_action_with_preparation(&mut storage, catalog, call, &Allow, preparation)
        .unwrap_err();
    assert_eq!(refusal.code(), "action.invalid_input", "{label}");
    assert!(
        !storage
            .load(&FactKey::new("test.Target", "C26"))
            .unwrap()
            .exists(),
        "{label}"
    );
}

#[test]
fn action_actor_preparation_cannot_be_reused_under_a_different_principal() {
    let action = action();
    let raw = input(" c26 ");
    let definitions = types();
    let catalog = TypeCatalog::new(&definitions);
    let preparation = prepare_action_input_for_call::<Infallible>(
        &action,
        &raw,
        "test.target.create.action",
        "1.0.0",
        "test:caller",
    )
    .unwrap();
    let mut other = call(&action, raw.clone(), "1.0.0");
    other.actor = "person:other".into();
    assert_rejected_preparation("different principal", preparation, &other, &catalog);
    assert!(
        prepare_action_input_for_call::<Infallible>(
            &action,
            &raw,
            "test.target.create.action",
            "1.0.0",
            ""
        )
        .is_err()
    );
}

struct PrincipalOnly<'a>(&'a str);
impl norn_kernel::ActionAuthorizer for PrincipalOnly<'_> {
    fn authorize(&self, request: &ActionAuthzRequest<'_>) -> Result<(), ActionDenial> {
        if request.actor == self.0 {
            Ok(())
        } else {
            Err(ActionDenial::Forbidden {
                reason: "wrong principal".into(),
            })
        }
    }
}

/// a field the action derives from the actor refuses when the
/// caller sends it at all, `null` included.
#[test]
fn a_caller_null_in_an_actor_derived_field_refuses() {
    let mut action = action();
    action.derive = vec![norn_ir::ActionInputDerivation {
        field: "code".into(),
        expression: ZenExpression("actor.subjectId".into()),
        input_required: false,
    }];
    let raw: JsonObject = serde_json::from_value(json!({ "code": null })).unwrap();
    let error = prepare_action_input_for_call::<Infallible>(
        &action,
        &raw,
        "test.target.create.action",
        "1.0.0",
        "person:authenticated",
    )
    .unwrap_err();
    assert!(
        matches!(error, norn_kernel::ActionRefusal::InvalidInput { ref field } if field == "code"),
        "{error:?}"
    );
}

proptest::proptest! {
    #[test]
    fn action_actor_is_identical_in_derivation_pdp_and_retained_receipt(principal in "person:[a-z0-9é\u{301}]{1,24}") {
        let mut action = action();
        action.derive = vec![norn_ir::ActionInputDerivation {field:"code".into(),expression:ZenExpression("actor.subjectId".into()),input_required:false}];
        let mut invocation = call(&action,JsonObject::new(),"1.0.0"); invocation.actor = principal.clone();
        let definitions = types(); let catalog = TypeCatalog::new(&definitions); let mut storage = cell();
        let outcome = commit_action(&mut storage,&catalog,&invocation,&PrincipalOnly(&principal));
        if norn_ir::canonical::nfc(&principal) != principal {
            proptest::prop_assert!(matches!(outcome,Err(norn_kernel::ActionRefusal::InvalidInput {..})), "identity outside the expression profile must refuse");
            proptest::prop_assert!(storage.ledger().is_empty());
            return Ok(());
        }
        let outcome = outcome.unwrap();
        let ActionOutcome::Committed {record,..} = outcome else { proptest::prop_assert!(false,"fresh call must commit"); return Ok(()); };
        proptest::prop_assert_eq!(&record.actor,&principal);
        let expected = norn_ir::RuntimeValue::String(principal.clone());
        proptest::prop_assert_eq!(record.derived_values.first().map(|d| &d.value),Some(&expected));
        let retained = storage.load(&FactKey::new("test.Target",principal.as_str())).unwrap();
        proptest::prop_assert_eq!(retained.values.as_ref().and_then(|v| v.get("code")).and_then(norn_ir::RuntimeValue::as_str),Some(principal.as_str()));
    }

    #[test]
    fn action_actor_and_approval_spoofs_refuse_at_every_input_depth(actor_field in proptest::bool::ANY, depth in 0usize..6, forgery in "[a-zA-Z0-9]{0,24}") {
        let action = action(); let field = if actor_field {"actor"} else {"approved"};
        let mut payload = json!({field:forgery});
        for _ in 0..depth { payload = json!({"nested":[payload]}); }
        let raw: JsonObject = serde_json::from_value(payload).unwrap();
        let error = prepare_action_input_for_call::<Infallible>(&action,&raw,"test.target.create.action","1.0.0","person:authenticated").unwrap_err();
        proptest::prop_assert!(matches!(error,norn_kernel::ActionRefusal::InvalidInput {field: ref rejected} if rejected == field), "caller authority field must refuse");
        let mut invocation = call(&action,raw,"1.0.0"); invocation.actor = "person:authenticated".into();
        let definitions = types(); let catalog = TypeCatalog::new(&definitions); let mut storage = cell();
        let error = commit_action(&mut storage,&catalog,&invocation,&Allow).unwrap_err();
        proptest::prop_assert!(matches!(error,norn_kernel::ActionRefusal::InvalidInput {field: ref rejected} if rejected == field), "governed call must refuse the spoof");
        proptest::prop_assert!(storage.ledger().is_empty());
        proptest::prop_assert!(!storage.load(&FactKey::new("test.Target","C26")).unwrap().exists());
    }
}

#[test]
fn prepared_input_token_rejects_any_changed_call_binding() {
    let action = action();
    let mut changed_action = action.clone();
    changed_action
        .derive
        .first_mut()
        .expect("fixture has a derivation")
        .expression = ZenExpression("lower(trim(input.code))".to_owned());
    let types = types();
    let catalog = TypeCatalog::new(&types);
    let raw = input(" c26 ");
    let wrong_input = call(&action, input("different"), "1.0.0");
    let wrong_version = call(&action, raw.clone(), "2.0.0");
    let mut wrong_artifact = call(&action, raw.clone(), "1.0.0");
    wrong_artifact.action_artifact_id = "test.other.action";
    let wrong_action = call(&changed_action, raw.clone(), "1.0.0");
    for (label, wrong_call) in [
        ("raw input", &wrong_input),
        ("action version", &wrong_version),
        ("action artifact", &wrong_artifact),
        ("action definition", &wrong_action),
    ] {
        let preparation = prepare_action_input_for_call::<Infallible>(
            &action,
            &raw,
            "test.target.create.action",
            "1.0.0",
            "test:caller",
        )
        .unwrap();
        assert_rejected_preparation(label, preparation, wrong_call, &catalog);
    }
}

#[test]
fn unbound_input_preparation_cannot_be_committed() {
    let action = action();
    let types = types();
    let catalog = TypeCatalog::new(&types);
    let raw = input(" c26 ");
    let preparation = prepare_action_input::<Infallible>(&action, &raw).unwrap();
    let call = call(&action, raw.clone(), "1.0.0");
    assert_rejected_preparation("unbound preparation", preparation, &call, &catalog);
}

#[test]
fn oversized_raw_input_is_refused_by_its_bound_before_normalization() {
    let action = action();
    let max = usize::try_from(
        norn_kernel::ResourceLimitProfile::norn_limits_v1()
            .slice
            .max_canonical_bytes,
    )
    .unwrap();
    let raw: JsonObject =
        serde_json::from_value(json!({"code": "x".repeat(max + 1), "extra": 1})).unwrap();
    let refusal = prepare_action_input::<Infallible>(&action, &raw).unwrap_err();
    assert_eq!(refusal.code(), "action.input_bound_exceeded");
    let within: JsonObject = serde_json::from_value(json!({"code": "x", "extra": 1})).unwrap();
    assert_eq!(
        prepare_action_input::<Infallible>(&action, &within)
            .unwrap_err()
            .code(),
        "action.invalid_input"
    );
}

const PAYOUT: &str = "test.Payout";

fn payout_actions() -> (Vec<ObjectTypeDef>, [ActionRoot; 4]) {
    use crate::support::{j, jv, scalar_schema};
    let types: Vec<ObjectTypeDef> = j(r#"[
        {"name":"test.Payout","properties":[
            {"id":"id","type":{"kind":"text"}},
            {"id":"payslip","type":{"kind":"text"},"immutableAfterCreate":true},
            {"id":"generation","type":{"kind":"integer"},"default":"1"},
            {"id":"stamped_at","type":{"kind":"timestamp","timezone":"utc"},"origin":"clock"},
            {"id":"state","type":{"kind":"enum","values":[{"value":"requested"},{"value":"failed"}]},"default":"requested"}
        ],"lifecycles":[{"property":"state","initial":["requested"],"transitions":[
            {"id":"fail","from":["requested"],"to":"failed"},{"id":"retry","from":["failed"],"to":"requested"}
        ]}]}
    ]"#);
    let build = |name: &str,
                 change,
                 fields: &[(&str, &str)],
                 kind,
                 specifics: serde_json::Value| {
        let mut effect = json!({"kind":kind,"objectKind":PAYOUT,"objectIdField":"id",
            "entityArtifactId":"test.Payout.entity","entityArtifactVersion":"1.0.0"});
        effect
            .as_object_mut()
            .unwrap()
            .extend(specifics.as_object().unwrap().clone());
        jv::<ActionRoot>(json!({
            "actionId":format!("test.payout.{name}"),"scopeRequired":["orgId","environmentId"],
            "idempotent":true,"ledgered":true,"inputSchema":scalar_schema(fields),"outputSchema":scalar_schema(&[]),
            "writes":[{"entityKind":PAYOUT,"change":change}],"effectProgram":effect
        }))
    };
    let mut create = build(
        "create",
        "created",
        &[
            ("id", "string"),
            ("payslip", "string"),
            ("stamped_at", "string"),
        ],
        "upsert_input_object",
        json!({"writeMode":{"kind":"create_only"}}),
    );
    create.derive =
        jv(json!([{"field":"stamped_at","expression":"clock.nowIso","inputRequired":false}]));
    let fail = build(
        "fail",
        "modified",
        &[("id", "string")],
        "fire_transition",
        json!({"lifecycle":"state","transition":"fail"}),
    );
    let mut retry = build(
        "retry",
        "modified",
        &[("id", "string"), ("next_generation", "integer")],
        "fire_transition",
        json!({"lifecycle":"state","transition":"retry","setFields":{"generation":"next_generation"}}),
    );
    retry.slice = jv(
        json!([{"name":"old","objectType":PAYOUT,"key":{"property":{"from":"input","property":"id"}}}]),
    );
    retry.derive = jv(
        json!([{"field":"next_generation","expression":"slice.old.generation + 1","inputRequired":false}]),
    );
    retry.preconditions = vec![ZenExpression("input.next_generation == 2".into())];
    let tamper = build(
        "tamper",
        "modified",
        &[("id", "string"), ("payslip", "string")],
        "upsert_input_object",
        json!({"writeMode":{"kind":"update_only"}}),
    );
    (types, [create, fail, retry, tamper])
}

#[test]
fn clock_and_slice_derivations_are_owned_by_the_action_turn() {
    use crate::support::{AllowAll, fact_value, fk, new_cell, rec};
    use norn_kernel::{ActionOutcome as AO, ActionRefusal as AR, Prepared, prepare_action_intent};

    let (types, [create, fail, retry, tamper]) = payout_actions();
    let req = |action, id: &str, input| ActionCall {
        idempotency_key: id.into(),
        turn: main_turn(id, 1_764_115_200_000),
        ..call(action, rec(input), "1.0.0")
    };
    let catalog = TypeCatalog::new(&types).with_transition_guards(&[]);
    let mut host = new_cell();
    let mut create_call = req(&create, "create", json!({"id":"p","payslip":"s"}));
    let key = fk(PAYOUT, "p");
    let Prepared::Commit(intent) =
        prepare_action_intent(&host, &catalog, &create_call, &AllowAll).unwrap()
    else {
        panic!("clock action prepares its writes")
    };
    assert!(intent.writes.iter().any(|write| write.key == key));
    create_call.approved_intent = Some(intent.digest);
    assert!(matches!(
        commit_action(&mut host, &catalog, &create_call, &AllowAll),
        Err(AR::UnsupportedEffect { .. })
    ));
    create_call.approved_intent = None;
    let spoof = req(
        &create,
        "spoof",
        json!({"id":"p","payslip":"s","stamped_at":"2020-01-01T00:00:00Z"}),
    );
    assert!(
        matches!(commit_action(&mut host,&catalog,&spoof,&AllowAll),Err(AR::InvalidInput { field }) if field == "stamped_at")
    );
    assert_eq!(host.ledger(), []);
    assert!(matches!(
        commit_action(&mut host, &catalog, &create_call, &AllowAll).unwrap(),
        AO::Committed { .. }
    ));
    assert_eq!(
        fact_value(&host, &key, "stamped_at"),
        Some("2025-11-26T00:00:00Z".into())
    );
    assert_eq!(fact_value(&host, &key, "generation"), Some(1_i64.into()));

    let change = req(&tamper, "tamper", json!({"id":"p","payslip":"other"}));
    assert!(
        format!(
            "{:?}",
            commit_action(&mut host, &catalog, &change, &AllowAll).unwrap_err()
        )
        .contains("immutableAfterCreate")
    );
    let invalid = rec(json!({"id":"p","extra":"unrecognized"}));
    assert!(matches!(
        prepare_action_input_for_call::<std::convert::Infallible>(
            &retry,
            &invalid,
            "test.payout.retry.action",
            "1.0.0",
            "user"
        ),
        Err(AR::InvalidInput { .. })
    ));
    let forged = req(&retry, "forged", json!({"id":"p","next_generation":99}));
    assert!(
        matches!(commit_action(&mut host,&catalog,&forged,&AllowAll),Err(AR::InvalidInput { field }) if field == "next_generation")
    );
    assert_eq!(host.ledger().len(), 1);

    for (action, id, expected, generation) in [
        (&fail, "fail", "failed", 1_i64),
        (&retry, "retry", "requested", 2),
    ] {
        let call = req(action, id, json!({"id":"p"}));
        assert!(matches!(
            commit_action(&mut host, &catalog, &call, &AllowAll).unwrap(),
            AO::Committed { .. }
        ));
        assert_eq!(fact_value(&host, &key, "state"), Some(expected.into()));
        assert_eq!(
            fact_value(&host, &key, "generation"),
            Some(generation.into())
        );
    }
    assert_eq!(host.ledger().len(), 3);
}
