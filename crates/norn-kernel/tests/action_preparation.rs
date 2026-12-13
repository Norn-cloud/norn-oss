#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "focused action preparation regression"
)]
//! Prepared derivations are opaque, single-use tokens bound to one call.
use crate::support::{demo_scope, main_turn};
use norn_ir::{ActionRoot, ObjectTypeDef, ZenExpression};
use norn_kernel::cell_host::JsonObject;
use norn_kernel::{
    ActionAuthzRequest, ActionCall, ActionDenial, ActionInputPreparation, ActionOutcome, CellHost,
    FactEvent, FactKey, TypeCatalog, commit_action, commit_action_with_preparation,
    prepare_action_input, prepare_action_input_for_call,
};
use norn_testkit::cell_host::MemoryCell;
use norn_testkit::hegel::{Hegel, Settings, TestCase, generators as gs};
use serde_json::json;
use std::convert::Infallible;
type Cell = MemoryCell<FactEvent, JsonObject, JsonObject>;
struct Allow;
impl norn_kernel::ActionAuthorizer for Allow {
    fn authorize(&self, _request: &ActionAuthzRequest<'_>) -> Result<(), ActionDenial> {
        Ok(())
    }
}
fn action() -> ActionRoot {
    serde_json::from_str(r#"{"actionId":"test.target.create","scopeRequired":["orgId","environmentId"],"idempotent":true,"ledgered":true,"inputSchema":{"type":"object","additionalProperties":false,"properties":{"code":{"type":"string"}},"required":["code"]},"outputSchema":{"type":"object","additionalProperties":false,"properties":{}},"derive":[{"field":"code","expression":"upper(trim(input.code))"}],"writes":[{"entityKind":"test.Target","change":"created"}],"effectProgram":{"kind":"upsert_input_object","objectKind":"test.Target","objectIdField":"code","entityArtifactId":"test.Target.entity","entityArtifactVersion":"1.0.0","writeMode":{"kind":"create_only"}}}"#).unwrap()
}
fn types() -> Vec<ObjectTypeDef> {
    serde_json::from_str(
        r#"[{"name":"test.Target","properties":[{"id":"code","type":{"kind":"text"}}]}]"#,
    )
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
fn prepare<'a>(
    act: &'a ActionRoot,
    raw: &'a JsonObject,
    actor: &str,
) -> Result<ActionInputPreparation<'a>, Box<norn_kernel::ActionRefusal<Infallible>>> {
    prepare_action_input_for_call(act, raw, "test.target.create.action", "1.0.0", actor)
        .map_err(Box::new)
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
    let target = storage.load(&FactKey::new("test.Target", "C26")).unwrap();
    assert!(!target.exists(), "{label}");
}
#[test]
fn actor_preparation_binding_and_null_derivation_refuse() {
    norn_testkit::finite::check_property(["a", "actor-42", "tenant:other", "é"], |impostor| {
        let act = action();
        let raw = input(" c26 ");
        let definitions = types();
        let catalog = TypeCatalog::new(&definitions);
        let prep = prepare(&act, &raw, "test:caller").unwrap();
        let mut other = call(&act, raw.clone(), "1.0.0");
        other.actor = impostor.into();
        assert_rejected_preparation("different principal", prep, &other, &catalog);
        assert!(prepare(&act, &raw, "").is_err());
        let mut derived = act;
        derived.derive = vec![norn_ir::ActionInputDerivation {
            field: "code".into(),
            expression: ZenExpression("actor.subjectId".into()),
            input_required: false,
        }];
        let null_in: JsonObject = serde_json::from_value(json!({ "code": null })).unwrap();
        let err = prepare(&derived, &null_in, "person:authenticated").unwrap_err();
        assert!(
            matches!(*err, norn_kernel::ActionRefusal::InvalidInput { ref field } if field == "code"),
            "{err:?}"
        );
    });
}
struct PrincipalOnly<'a>(&'a str);
impl norn_kernel::ActionAuthorizer for PrincipalOnly<'_> {
    fn authorize(&self, r: &ActionAuthzRequest<'_>) -> Result<(), ActionDenial> {
        if r.actor == self.0 {
            Ok(())
        } else {
            Err(ActionDenial::Forbidden {
                reason: "wrong principal".into(),
            })
        }
    }
}
fn hegel(test: impl FnMut(TestCase)) {
    Hegel::new(test)
        .settings(Settings::new().test_cases(256).database(None))
        .run();
}
#[test]
fn action_actor_is_identical_in_derivation_pdp_and_retained_receipt() {
    hegel(|tc| {
        let principal = tc.draw(gs::from_regex("person:[a-z0-9é\u{301}]{1,24}"));
        let mut action = action();
        action.derive = vec![norn_ir::ActionInputDerivation {
            field: "code".into(),
            expression: ZenExpression("actor.subjectId".into()),
            input_required: false,
        }];
        let mut invocation = call(&action, JsonObject::new(), "1.0.0");
        invocation.actor = principal.clone();
        let definitions = types();
        let catalog = TypeCatalog::new(&definitions);
        let mut storage = cell();
        let outcome = commit_action(
            &mut storage,
            &catalog,
            &invocation,
            &PrincipalOnly(&principal),
        );
        if norn_ir::canonical::nfc(&principal) != principal {
            assert!(
                matches!(
                    outcome,
                    Err(norn_kernel::ActionRefusal::InvalidInput { .. })
                ),
                "identity outside the expression profile must refuse"
            );
            assert!(storage.ledger().is_empty());
            return;
        }
        let outcome = outcome.unwrap();
        let ActionOutcome::Committed { record, .. } = outcome else {
            panic!("fresh call must commit");
        };
        assert_eq!(&record.actor, &principal);
        let expected = norn_ir::RuntimeValue::String(principal.clone());
        assert_eq!(
            record.derived_values.first().map(|d| &d.value),
            Some(&expected)
        );
        let retained = storage
            .load(&FactKey::new("test.Target", principal.as_str()))
            .unwrap();
        assert_eq!(
            retained
                .values
                .as_ref()
                .and_then(|v| v.get("code"))
                .and_then(norn_ir::RuntimeValue::as_str),
            Some(principal.as_str())
        );
    });
}
#[test]
fn action_actor_and_approval_spoofs_refuse_at_every_input_depth() {
    hegel(|tc| {
        let actor_field = tc.draw(gs::booleans());
        let depth = tc.draw(gs::integers::<usize>().max_value(5));
        let forgery = tc.draw(gs::from_regex("[a-zA-Z0-9]{0,24}"));
        let action = action();
        let field = if actor_field { "actor" } else { "approved" };
        let mut payload = json!({field:forgery});
        for _ in 0..depth {
            payload = json!({"nested":[payload]});
        }
        let raw: JsonObject = serde_json::from_value(payload).unwrap();
        let error = prepare(&action, &raw, "person:authenticated").unwrap_err();
        assert!(
            matches!(*error,norn_kernel::ActionRefusal::InvalidInput {field: ref rejected} if rejected == field),
            "caller authority field must refuse"
        );
        let mut invocation = call(&action, raw, "1.0.0");
        invocation.actor = "person:authenticated".into();
        let definitions = types();
        let catalog = TypeCatalog::new(&definitions);
        let mut storage = cell();
        let error = commit_action(&mut storage, &catalog, &invocation, &Allow).unwrap_err();
        assert!(
            matches!(error,norn_kernel::ActionRefusal::InvalidInput {field: ref rejected} if rejected == field),
            "governed call must refuse the spoof"
        );
        assert!(storage.ledger().is_empty());
        assert!(
            !storage
                .load(&FactKey::new("test.Target", "C26"))
                .unwrap()
                .exists()
        );
    });
}
#[test]
fn prepared_input_token_binding_unbound_and_size_bounds_refuse() {
    norn_testkit::finite::check_property(
        ["test.other.action", "test.a.action", "test.b.action"],
        |foreign| {
            let act = action();
            let mut changed = act.clone();
            changed.derive[0].expression = ZenExpression("lower(trim(input.code))".into());
            let defs = types();
            let catalog = TypeCatalog::new(&defs);
            let raw = input(" c26 ");
            let mut wrong_art = call(&act, raw.clone(), "1.0.0");
            wrong_art.action_artifact_id = foreign;
            let base_call = call(&act, raw.clone(), "1.0.0");
            let unbound = prepare_action_input::<Infallible>(&act, &raw).unwrap();
            assert_rejected_preparation("unbound", unbound, &base_call, &catalog);
            for (label, wrong) in [
                ("raw input", call(&act, input("different"), "1.0.0")),
                ("action version", call(&act, raw.clone(), "2.0.0")),
                ("action artifact", wrong_art),
                ("action definition", call(&changed, raw.clone(), "1.0.0")),
            ] {
                let p = prepare(&act, &raw, "test:caller").unwrap();
                assert_rejected_preparation(label, p, &wrong, &catalog);
            }
            let limits = norn_kernel::ResourceLimitProfile::norn_limits_v1();
            let max = usize::try_from(limits.slice.max_canonical_bytes).unwrap();
            for (len, code) in [
                (max + 1, "action.input_bound_exceeded"),
                (1, "action.invalid_input"),
            ] {
                let obj: JsonObject =
                    serde_json::from_value(json!({"code": "x".repeat(len), "extra": 1})).unwrap();
                let refusal = prepare_action_input::<Infallible>(&act, &obj).unwrap_err();
                assert_eq!(refusal.code(), code);
            }
        },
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
    let build = |name, change, fields: &[(&str, &str)], kind, spec: serde_json::Value| {
        let mut eff = json!({"kind":kind,"objectKind":PAYOUT,"objectIdField":"id","entityArtifactId":"test.Payout.entity","entityArtifactVersion":"1.0.0"});
        eff.as_object_mut()
            .unwrap()
            .extend(spec.as_object().unwrap().clone());
        jv::<ActionRoot>(
            json!({"actionId":format!("test.payout.{name}"),"scopeRequired":["orgId","environmentId"],"idempotent":true,"ledgered":true,"inputSchema":scalar_schema(fields),"outputSchema":scalar_schema(&[]),"writes":[{"entityKind":PAYOUT,"change":change}],"effectProgram":eff}),
        )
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
    norn_testkit::finite::check_property(2..=10, |forged_generation| {
        use crate::support::{AllowAll, fact_value, fk, new_cell, rec};
        use norn_kernel::{ActionOutcome as AO, ActionRefusal as AR};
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
        let writes = crate::support::grant(&host, &catalog, &mut create_call, &AllowAll);
        assert!(writes.iter().any(|write| write.key == key));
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
            matches!(commit_action(&mut host, &catalog, &spoof, &AllowAll), Err(AR::InvalidInput { field }) if field == "stamped_at")
        );
        assert!(matches!(host.ledger(), []));
        assert!(matches!(
            commit_action(&mut host, &catalog, &create_call, &AllowAll),
            Ok(AO::Committed { .. })
        ));
        let value = |h: &Cell, field: &str| fact_value(h, &key, field);
        assert_eq!(
            value(&host, "stamped_at"),
            Some("2025-11-26T00:00:00Z".into())
        );
        assert_eq!(value(&host, "generation"), Some(1_i64.into()));
        let change = req(&tamper, "tamper", json!({"id":"p","payslip":"other"}));
        let err = commit_action(&mut host, &catalog, &change, &AllowAll).unwrap_err();
        assert!(format!("{err:?}").contains("immutableAfterCreate"));
        let invalid = rec(json!({"id":"p","extra":"unrecognized"}));
        let prepare = prepare_action_input_for_call::<Infallible>;
        let id = "test.payout.retry.action";
        let result = prepare(&retry, &invalid, id, "1.0.0", "user");
        assert!(matches!(result, Err(AR::InvalidInput { .. })));
        let forged = req(
            &retry,
            "forged",
            json!({"id":"p","next_generation":forged_generation}),
        );
        assert!(
            matches!(commit_action(&mut host, &catalog, &forged, &AllowAll), Err(AR::InvalidInput { field }) if field == "next_generation")
        );
        assert_eq!(host.ledger().len(), 1);
        for (action, id, expected, generation) in [
            (&fail, "fail", "failed", 1_i64),
            (&retry, "retry", "requested", 2),
        ] {
            let next = req(action, id, json!({"id":"p"}));
            assert!(matches!(
                commit_action(&mut host, &catalog, &next, &AllowAll),
                Ok(AO::Committed { .. })
            ));
            assert_eq!(value(&host, "state"), Some(expected.into()));
            assert_eq!(value(&host, "generation"), Some(generation.into()));
        }
        assert_eq!(host.ledger().len(), 3);
    });
}
