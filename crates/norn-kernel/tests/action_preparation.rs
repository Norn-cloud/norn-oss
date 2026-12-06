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
