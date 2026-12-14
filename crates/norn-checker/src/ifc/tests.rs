use super::{DECLASSIFICATION_SLOT, check};
use crate::entity_scopes::ScopedViews;
use norn_ir::v2::core::{BinOp, CoreProgram, Op};
use norn_ir::v2::ty::CoreType;
use norn_ir::{ArtifactEnvelope, PropertyId};
use norn_testkit::core_program::Program;
use norn_testkit::hegel::generators as gs;
use serde_json::{Value, json};
use std::collections::BTreeSet;
const DOSSIER: &str = include_str!(
    "../../../../fixtures/packs/compartmented-ifc/artifacts/intel.Dossier.entity.json"
);
const DISPATCH: &str = include_str!(
    "../../../../fixtures/packs/compartmented-ifc/artifacts/intel.Dispatch.entity.json"
);
const MARKINGS: &str = include_str!(
    "../../../../fixtures/packs/compartmented-ifc/artifacts/intel.compartment.markings.entity.json"
);
const ACTION: &str = include_str!(
    "../../../../fixtures/packs/compartmented-ifc/artifacts/intel.dispatch.create_alpha_influenced.action.json"
);
const UNMARKED_ACTION: &str = include_str!(
    "../../../../fixtures/packs/compartmented-ifc/artifacts/intel.dispatch.create_unmarked.action.json"
);
const TEXT: CoreType = CoreType::Text { max_bytes: 65_536 };
fn compiled_dossier_precondition(property: &str) -> Value {
    let unmarked: Value = serde_json::from_str(UNMARKED_ACTION).expect("fixture");
    let raw = unmarked
        .pointer("/payload/preconditions/0")
        .expect("compiled precondition")
        .clone();
    let mut program: CoreProgram = serde_json::from_value(raw).expect("core program");
    for binding in &mut program.body.lets {
        if let Op::Read { path } = &mut binding.op {
            path.property = PropertyId(property.to_owned());
        }
    }
    json!([serde_json::to_value(program).expect("core program")])
}
fn findings(raw: Value, base: impl IntoIterator<Item = Value>) -> Vec<String> {
    let candidate = [serde_json::from_value::<ArtifactEnvelope>(raw).expect("candidate")];
    let base: Vec<ArtifactEnvelope> = base
        .into_iter()
        .map(|json| serde_json::from_value(json).expect("base"))
        .collect();
    let views = ScopedViews::new(&candidate, &base, &BTreeSet::new());
    check(&candidate, &base, &views)
        .into_iter()
        .map(|finding| finding.span.expect("location").pointer)
        .collect()
}
fn run_with(raw: Value, policies: &[Value]) -> Vec<String> {
    let base =
        [DOSSIER, DISPATCH, MARKINGS].map(|json| serde_json::from_str(json).expect("fixture"));
    findings(raw, base.into_iter().chain(policies.iter().cloned()))
}
fn run(raw: Value) -> Vec<String> {
    run_with(raw, &[])
}
fn object<'a>(value: &'a mut Value, pointer: &str) -> &'a mut serde_json::Map<String, Value> {
    value
        .pointer_mut(pointer)
        .and_then(Value::as_object_mut)
        .expect("object")
}
enum ClearedSinkVariant {
    UpsertOnly,
    DeriveLeak,
    Command,
    UpdateLink,
    QuantityEffect,
}
fn build_cleared_action(
    call_policy_id: &str,
    with_access: bool,
    variant: &ClearedSinkVariant,
) -> Value {
    let mut action: Value = serde_json::from_str(ACTION).expect("fixture");
    let payload = object(&mut action, "/payload");
    payload.insert(
        "effectProgram".into(),
        json!({
            "kind": "upsert_input_object", "objectIdField": "dispatch_id",
            "objectKind": "intel.Dispatch", "entityArtifactId": "intel.Dispatch.entity",
            "entityArtifactVersion": "1.0.0", "writeMode": {"kind": "update_only"}
        }),
    );
    if !matches!(variant, ClearedSinkVariant::UpdateLink) {
        payload.remove("createLinks");
    }
    if with_access {
        payload.insert(
            "access".into(),
            json!({"artifactId": call_policy_id, "version": "1.0.0"}),
        );
    }
    match variant {
        ClearedSinkVariant::UpsertOnly | ClearedSinkVariant::UpdateLink => {}
        ClearedSinkVariant::DeriveLeak => {
            payload.insert(
                "derive".into(),
                json!([{"field": "summary", "expression": Program::build(|p| p.read(TEXT, "slice", &["dossier"], "alpha_brief"))}]),
            );
        }
        ClearedSinkVariant::Command => {
            payload.insert(
                "commands".into(),
                json!([{"connector": "ex", "operation": "create", "doctype": "Dispatch", "fields": {"name": Program::build(|p| p.text("x"))}}]),
            );
        }
        ClearedSinkVariant::QuantityEffect => {
            payload.insert(
                "quantityEffect".into(),
                json!({
                    "ledgerId": "intel.ledger",
                    "operation": {
                        "kind": "post_reservation",
                        "reservationIdField": "dispatch_id",
                        "postingIdField": "summary"
                    }
                }),
            );
        }
    }
    action
}
#[test]
fn caller_clearance_cannot_waive_data_flows() {
    crate::hegel(256, |tc| {
        let role = tc.draw(gs::from_regex("[a-z]{1,12}"));
        let grant = tc.draw(gs::booleans());
        let access = tc.draw(gs::booleans());
        let policy = |id: &str, rules: Value| {
            json!({
                "artifactId": id, "version": "1.0.0", "irVersion": "0.1", "scope": {},
                "lifecycle": "draft", "kind": "policy", "namespace": "intel", "name": id,
                "dependencies": [], "provenance": {"source": "system"},
                "payload": {"accessVersion": "0.1", "policyId": id, "rules": rules}
            })
        };
        let call_policy_id = ["intel", "call", "policy"].join(".");
        let reveal_policy_id = ["intel", "reveal", "policy"].join(".");
        let action_id = ["intel", "dispatch", "create_alpha_influenced"].join(".");
        let reveal_rule = |roles: &[&str]| {
            json!({
                "ruleId": "reveal_alpha", "actions": ["norn.reveal"], "resourceType": "norn.Marking",
                "scope": {"dimensions": ["org"]},
                "allOf": [{"role": {"anyOf": roles}}, {"marking": {"anyOf": ["compartment.alpha"]}}]
            })
        };
        let action_rule = |roles: &[&str]| {
            json!({
                "ruleId": "call", "actions": [&action_id],
                "resourceType": "intel.Dispatch", "scope": {"dimensions": ["org"]},
                "allOf": [{"role": {"anyOf": roles}}]
            })
        };
        let call = vec![role.as_str()];
        let reveal = if grant {
            call.clone()
        } else {
            vec!["other_role"]
        };
        let policies = vec![
            policy(&call_policy_id, json!([action_rule(&call)])),
            policy(&reveal_policy_id, json!([reveal_rule(&reveal)])),
        ];
        for variant in [
            ClearedSinkVariant::UpsertOnly,
            ClearedSinkVariant::UpdateLink,
            ClearedSinkVariant::QuantityEffect,
            ClearedSinkVariant::DeriveLeak,
            ClearedSinkVariant::Command,
        ] {
            let can_clear = !matches!(
                variant,
                ClearedSinkVariant::DeriveLeak | ClearedSinkVariant::Command
            );
            let action = build_cleared_action(&call_policy_id, access, &variant);
            assert_eq!(
                run_with(action, &policies).is_empty(),
                can_clear && grant && access
            );
        }
    });
}
#[test]
fn explicit_declassification_requires_audit_scope_and_never_waives_pc() {
    crate::hegel(256, |tc| {
        let audited = tc.draw(gs::booleans());
        let residual = tc.draw(gs::booleans());
        let reason = tc.draw(gs::from_regex("[a-z]{1,18}"));
        let mut action: Value = serde_json::from_str(ACTION).expect("fixture");
        let payload = object(&mut action, "/payload");
        payload.insert(
            "preconditions".into(),
            compiled_dossier_precondition("code"),
        );
        payload.insert("ledgerCategory".into(), json!("ifc.declassification"));
        payload.insert(
            "derive".into(),
            json!([
                {"field": "alpha_note", "expression": Program::build(|p| p.read(TEXT, "slice", &["dossier"], "alpha_brief"))},
                {"field": "summary", "expression": Program::build(|p| p.read(TEXT, "input", &[], "alpha_note"))}
            ]),
        );
        let contract = json!({
            "justification": reason,
            "rules": [{"sink": "/payload/derive/1", "fromMarkings": ["compartment.alpha"]}]
        });
        payload.insert(
            "extensions".into(),
            json!({ DECLASSIFICATION_SLOT: contract }),
        );
        let mut edited = action.clone();
        if !audited {
            object(&mut edited, "/payload").remove("ledgerCategory");
        }
        if residual {
            let mut p = Program::default();
            let a = p.read(TEXT, "input", &[], "alpha_note");
            let b = p.read(TEXT, "slice", &["dossier"], "beta_brief");
            let sum = p.binary(CoreType::Text { max_bytes: 131_072 }, BinOp::Add, a, b);
            object(&mut edited, "/payload/derive/1")
                .insert("expression".into(), json!(p.finish(sum)));
        }
        assert_eq!(run(edited).is_empty(), audited && !residual);
        let mut implicit_pc = action;
        let pc_payload = object(&mut implicit_pc, "/payload");
        pc_payload.insert(
            "preconditions".into(),
            compiled_dossier_precondition("alpha_brief"),
        );
        pc_payload.insert(
            "commands".into(),
            json!([{
                "connector": "example",
                "operation": "create",
                "doctype": "Dispatch",
                "fields": {"name": Program::build(|p| p.text("ok"))}
            }]),
        );
        pc_payload.insert(
            "extensions".into(),
            json!({
                DECLASSIFICATION_SLOT: {
                    "justification": "Attempted pc waiver",
                    "rules": [
                        {"sink": "/payload/derive/1", "fromMarkings": ["compartment.alpha"]},
                        {"sink": "/payload/commands/0", "fromMarkings": ["compartment.alpha"]}
                    ]
                }
            }),
        );
        assert_eq!(run(implicit_pc), ["/payload/commands/0"]);
    });
}
