use norn_checker_wasm::{
    analyze_obligations_json, law_honesty_with_context_json, rule_grades_with_context_json,
};
use serde_json::{Map, Value, json};

use super::super::check_with_red_team;
use super::super::journal::{find, s};
use super::{Result, context, fixture_envelopes};

mod constraints;

const ROOT: &str = "found.Root";
const LEFT: &str = "found.Left";
const RIGHT: &str = "found.Right";
const ROOT_ARTIFACT: &str = "found.Root.interface";
const LEFT_ARTIFACT: &str = "found.Left.interface";
const RIGHT_ARTIFACT: &str = "found.Right.interface";
const ROOT_LAW: &str = "found.root.armed_needs_approval";
const RIGHT_LAW: &str = "found.right.sealed_needs_armed";
const QUALITY_LAW: &str = "found.root.prefer_approved";
const LOCAL_IFACE: &str = "flow.LocalContract";
const LOCAL_ARTIFACT: &str = "flow.LocalContract.interface";
const LOCAL_LAW: &str = "flow.local_contract.armed_needs_approval";
const DIRECT_LAW: &str = "flow.direct_ok";

fn bool_prop(id: &str) -> Value {
    json!({ "id": id, "type": { "kind": "boolean" } })
}

fn implies_rule(id: &str, owner: &str, lhs: &str, rhs: &str) -> Value {
    json!({
        "ruleId": id,
        "ruleVersion": "3",
        "params": {},
        "output": { "kind": "bool" },
        "slice": [{ "key": "triggerObject", "name": "self", "objectType": owner }],
        "program": {
            "params": [],
            "body": {
                "lets": [
                    { "id": 0, "op": { "kind": "read", "path": { "alias": "self", "property": lhs } }, "ty": { "kind": "bool" } },
                    { "id": 1, "op": { "kind": "un", "fun": "not", "arg": 0 }, "ty": { "kind": "bool" } },
                    { "id": 2, "op": { "kind": "read", "path": { "alias": "self", "property": rhs } }, "ty": { "kind": "bool" } },
                    { "id": 3, "op": { "kind": "bin", "fun": "or", "lhs": 1, "rhs": 2 }, "ty": { "kind": "bool" } }
                ],
                "result": 3
            }
        }
    })
}

fn eq_rule(id: &str, owner: &str, lhs: &str, rhs: &str) -> Value {
    json!({
        "ruleId": id,
        "ruleVersion": "3",
        "params": {},
        "output": { "kind": "bool" },
        "slice": [{ "key": "triggerObject", "name": "self", "objectType": owner }],
        "program": {
            "params": [],
            "body": {
                "lets": [
                    { "id": 0, "op": { "kind": "read", "path": { "alias": "self", "property": lhs } }, "ty": { "kind": "bool" } },
                    { "id": 1, "op": { "kind": "read", "path": { "alias": "self", "property": rhs } }, "ty": { "kind": "bool" } },
                    { "id": 2, "op": { "kind": "bin", "fun": "eq", "lhs": 0, "rhs": 1 }, "ty": { "kind": "bool" } }
                ],
                "result": 2
            }
        }
    })
}

fn flag_rule(id: &str, owner: &str, prop: &str) -> Value {
    json!({
        "ruleId": id,
        "ruleVersion": "3",
        "params": {},
        "output": { "kind": "bool" },
        "slice": [{ "key": "triggerObject", "name": "self", "objectType": owner }],
        "program": {
            "params": [],
            "body": {
                "lets": [
                    { "id": 0, "op": { "kind": "read", "path": { "alias": "self", "property": prop } }, "ty": { "kind": "bool" } }
                ],
                "result": 0
            }
        }
    })
}

fn invariant(id: &str, class: &str, rule: Value, message: &str) -> Value {
    let mut entry = json!({
        "id": id,
        "classification": class,
        "message": message,
    });
    entry["rule"] = rule;
    entry
}

fn interface_artifact(
    namespace: &str,
    short: &str,
    role: Option<&str>,
    extends: &[&str],
    properties: Vec<Value>,
    invariants: Vec<Value>,
    candidate: bool,
) -> Value {
    let full = format!("{namespace}.{short}");
    let mut iface = Map::new();
    iface.insert("name".to_owned(), json!(full));
    if let Some(kind) = role {
        iface.insert("role".to_owned(), json!(kind));
    }
    if !extends.is_empty() {
        iface.insert("extends".to_owned(), json!(extends));
    }
    if !properties.is_empty() {
        iface.insert("properties".to_owned(), Value::Array(properties));
    }
    if !invariants.is_empty() {
        iface.insert("invariants".to_owned(), Value::Array(invariants));
    }
    let scope = if candidate {
        json!({ "orgId": "org_demo", "environmentId": "dev" })
    } else {
        json!({})
    };
    json!({
        "irVersion": "0.1",
        "artifactId": format!("{full}.interface"),
        "kind": "entity",
        "namespace": namespace,
        "name": short,
        "version": "1.0.0",
        "lifecycle": if candidate { "draft" } else { "active" },
        "scope": scope,
        "dependencies": [],
        "provenance": { "source": "authoring_sdk" },
        "payload": {
            "entityVersion": "2.0",
            "interface": Value::Object(iface),
        },
    })
}

fn diamond_base() -> Vec<Value> {
    let root = interface_artifact(
        "found",
        "Root",
        Some("happening"),
        &[],
        vec![bool_prop("approved"), bool_prop("armed")],
        vec![
            invariant(
                "armed_needs_approval",
                "integrity",
                implies_rule("armed_needs_approval", ROOT, "armed", "approved"),
                "armed requires approved",
            ),
            invariant(
                "prefer_approved",
                "quality",
                flag_rule("prefer_approved", ROOT, "approved"),
                "prefer approved rows",
            ),
        ],
        false,
    );
    let left = interface_artifact(
        "found",
        "Left",
        None,
        &[ROOT],
        Vec::new(),
        Vec::new(),
        false,
    );
    let right = interface_artifact(
        "found",
        "Right",
        None,
        &[ROOT],
        vec![bool_prop("sealed")],
        vec![invariant(
            "sealed_needs_armed",
            "integrity",
            implies_rule("sealed_needs_armed", RIGHT, "sealed", "armed"),
            "sealed requires armed",
        )],
        false,
    );
    vec![root, left, right]
}

fn task_source(implements: &[&str], direct_law: bool, force_arm: bool) -> String {
    let list = implements
        .iter()
        .map(|name| format!(r#""{name}""#))
        .collect::<Vec<_>>()
        .join(", ");
    let law = if direct_law {
        r#"
export const directOk = Norn.law(flow, {
  id: "direct_ok",
  on: Task,
  invariant: (t) => !t.sealed || t.armed,
})
"#
    } else {
        ""
    };
    let (extra_action, grants) = if force_arm {
        (
            r#"
export const forceArm = Norn.action(flow, {
  id: "force_arm",
  pins: { task: Task },
  decide: (ctx) => ({
    write: { task: { armed: true } },
  }),
})
"#,
            "create, approve, arm, seal, forceArm",
        )
    } else {
        ("", "create, approve, arm, seal")
    };
    format!(
        r#"import {{ Norn, T }} from "@norn/authoring/v2"
export const flow = Norn.domain({{
  namespace: "flow",
  version: "1.0.0",
  timezone: "UTC",
  scope: ["org", "environment"],
  access: "flow.access",
}})
export const Task = Norn.object(flow, {{
  name: "Task",
  implements: [{list}],
  properties: {{
    approved: T.bool(),
    armed: T.bool(),
    sealed: T.bool(),
  }},
}})
{law}
export const notReady = Norn.refusal(flow, {{ code: "not_ready", status: "precondition" }})
export const create = Norn.action(flow, {{
  id: "create",
  produces: {{ task: Task }},
  decide: (ctx) => ({{
    write: {{ task: {{ approved: false, armed: false, sealed: false }} }},
  }}),
}})
export const approve = Norn.action(flow, {{
  id: "approve",
  pins: {{ task: Task }},
  decide: (ctx) => ({{
    write: {{ task: {{ approved: true }} }},
  }}),
}})
export const arm = Norn.action(flow, {{
  id: "arm",
  pins: {{ task: Task }},
  refusal: [notReady],
  decide: (ctx) => ({{
    refuse: [Norn.refuseIf(!ctx.task.approved, notReady)],
    write: {{ task: {{ armed: true }} }},
  }}),
}})
export const seal = Norn.action(flow, {{
  id: "seal",
  pins: {{ task: Task }},
  refusal: [notReady],
  decide: (ctx) => ({{
    refuse: [Norn.refuseIf(!ctx.task.armed, notReady)],
    write: {{ task: {{ sealed: true }} }},
  }}),
}})
{extra_action}
export const access = Norn.access(flow, {{
  id: "access",
  roles: ["editor"],
  grants: {{ editor: [{grants}] }},
}})"#
    )
}

fn gate_source(implements: &[&str]) -> String {
    let list = implements
        .iter()
        .map(|name| format!(r#""{name}""#))
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        r#"import {{ Norn, T }} from "@norn/authoring/v2"
export const flow = Norn.domain({{
  namespace: "flow",
  version: "1.0.0",
  timezone: "UTC",
  scope: ["org", "environment"],
  access: "flow.access",
}})
export const Gate = Norn.object(flow, {{
  name: "Gate",
  implements: [{list}],
  properties: {{
    approved: T.bool(),
    armed: T.bool(),
  }},
}})
export const create = Norn.action(flow, {{
  id: "create",
  produces: {{ gate: Gate }},
  decide: (ctx) => ({{
    write: {{ gate: {{ approved: false, armed: false }} }},
  }}),
}})
export const sync = Norn.action(flow, {{
  id: "sync",
  pins: {{ gate: Gate }},
  input: {{ flag: Gate.properties.approved }},
  decide: (ctx) => ({{
    write: {{ gate: {{ approved: ctx.input.flag, armed: ctx.input.flag }} }},
  }}),
}})
export const access = Norn.access(flow, {{
  id: "access",
  roles: ["editor"],
  grants: {{ editor: [create, sync] }},
}})"#
    )
}

fn compile_workflow(source: &str) -> Result<Vec<Value>> {
    let raw = fixture_envelopes("flow.ts", source)?;
    let mut artifacts: Vec<Value> = serde_json::from_str(&raw)?;
    artifacts.retain(|item| {
        item.pointer("/payload/extensions/norn.v2~11.0.0/synthesizedStub") != Some(&json!(true))
    });
    Ok(artifacts)
}

fn context_with(extra_base: &[Value]) -> Result<String> {
    let mut ctx: Value = serde_json::from_str(&context())?;
    ctx.get_mut("base")
        .and_then(Value::as_array_mut)
        .ok_or("missing base")?
        .extend(extra_base.iter().cloned());
    Ok(ctx.to_string())
}

fn analyze(artifacts: &[Value], ctx: &str, expected: bool) -> Result<(String, Value)> {
    let raw = serde_json::to_string(artifacts)?;
    let (report_raw, admitted) = check_with_red_team(&raw, ctx)?;
    let report: Value = serde_json::from_str(&report_raw)?;
    assert_eq!(admitted, expected, "{}", report["diagnostics"]);
    let obligations = if let Some(existing) = report.get("obligations") {
        existing.clone()
    } else {
        serde_json::from_str(&analyze_obligations_json(&raw, ctx)?)?
    };
    Ok((raw, obligations))
}

fn inherited_map(row: &Value) -> Result<&Map<String, Value>> {
    row.get("inheritedLaws")
        .and_then(Value::as_object)
        .ok_or_else(|| "missing inheritedLaws".into())
}

fn assert_inherited_proved(
    map: &Map<String, Value>,
    law: &str,
    owner: &str,
    artifact_id: &str,
) -> Result<String> {
    let entry = map.get(law).ok_or(law)?;
    assert_eq!(s(entry, "/owner"), Some(owner), "{entry}");
    assert_eq!(s(entry, "/artifactId"), Some(artifact_id), "{entry}");
    assert_eq!(s(entry, "/origin"), Some("interface"), "{entry}");
    assert_eq!(s(entry, "/status"), Some("exhaustive-finite"), "{entry}");
    let digest = s(entry, "/modelDigest").ok_or("missing modelDigest")?;
    assert!(digest.starts_with("sha256:"), "{digest}");
    Ok(digest.to_owned())
}

fn assert_no_interface_registration(
    raw: &str,
    ctx: &str,
    interface_artifacts: &[&str],
    inherited_laws: &[&str],
) -> Result<()> {
    let proofs: Vec<Value> = serde_json::from_str(&law_honesty_with_context_json(raw, ctx)?)?;
    for entry in &proofs {
        let artifact = s(entry, "/artifactId").unwrap_or_default();
        let law = s(entry, "/lawId").unwrap_or_default();
        assert!(!interface_artifacts.contains(&artifact), "{entry}");
        assert!(!inherited_laws.contains(&law), "{entry}");
    }
    let grading: Value = serde_json::from_str(&rule_grades_with_context_json(raw, ctx)?)?;
    let grades = grading
        .get("grades")
        .and_then(Value::as_array)
        .ok_or("missing grades")?;
    for entry in grades {
        let artifact = s(entry, "/artifactId").unwrap_or_default();
        let member = s(entry, "/member").unwrap_or_default();
        assert!(!interface_artifacts.contains(&artifact), "{entry}");
        assert!(!inherited_laws.contains(&member), "{entry}");
    }
    Ok(())
}

fn is_proven_status(status: Option<&str>) -> bool {
    matches!(status, Some("exhaustive-finite" | "checked-proof"))
}

#[test]
fn transitive_diamond_interface_integrity_laws_prove_and_exclude_quality() -> Result<()> {
    let artifacts = compile_workflow(&task_source(&[LEFT, RIGHT], false, false))?;
    let ctx = context_with(&diamond_base())?;
    let (raw, obligations) = analyze(&artifacts, &ctx, true)?;
    let row = find(&obligations, "/intent/objects", "/objectType", "flow.Task")?;
    assert_eq!(s(row, "/status"), Some("exhaustive-finite"), "{row}");
    assert_eq!(row.get("laws"), Some(&json!([])));
    assert_eq!(
        row.get("writers"),
        Some(&json!([
            "flow.approve",
            "flow.arm",
            "flow.create",
            "flow.seal"
        ]))
    );
    assert_eq!(row.get("modelDigests"), Some(&json!({})));
    let inherited = inherited_map(row)?;
    assert_eq!(s(&obligations, "/status"), Some("analyzed"));
    assert_eq!(obligations.get("totalGoals"), Some(&json!(10)));
    assert_eq!(
        obligations.pointer("/intent/coverage"),
        Some(&json!({
            "records":{"total":1,"complete":1,"withoutLaws":0},
            "applications":{"total":2,"checkedProof":0,"exhaustiveFinite":2,
                "unproved":0,"conditionalPreservation":0}
        }))
    );
    let goal = find(
        &obligations,
        "/goals",
        "/subject",
        &format!("{ROOT_LAW} on flow.Task"),
    )?;
    assert_eq!(s(goal, "/assessment"), Some("exhaustive-finite"));
    assert_eq!(inherited.len(), 2, "{inherited:?}");
    assert!(!inherited.contains_key(QUALITY_LAW));
    let root_digest = assert_inherited_proved(inherited, ROOT_LAW, ROOT, ROOT_ARTIFACT)?;
    let right_digest = assert_inherited_proved(inherited, RIGHT_LAW, RIGHT, RIGHT_ARTIFACT)?;
    assert_ne!(root_digest, right_digest);
    assert_no_interface_registration(
        &raw,
        &ctx,
        &[ROOT_ARTIFACT, LEFT_ARTIFACT, RIGHT_ARTIFACT],
        &[ROOT_LAW, RIGHT_LAW, QUALITY_LAW],
    )
}

#[test]
fn candidate_declared_interface_does_not_register_direct_proof_on_interface() -> Result<()> {
    let mut artifacts = compile_workflow(&gate_source(&[LOCAL_IFACE]))?;
    artifacts.push(interface_artifact(
        "flow",
        "LocalContract",
        Some("happening"),
        &[],
        vec![bool_prop("approved"), bool_prop("armed")],
        vec![invariant(
            "armed_needs_approval",
            "integrity",
            implies_rule("armed_needs_approval", LOCAL_IFACE, "armed", "approved"),
            "armed requires approved",
        )],
        true,
    ));
    let ctx = context();
    let (raw, obligations) = analyze(&artifacts, &ctx, true)?;
    let row = find(&obligations, "/intent/objects", "/objectType", "flow.Gate")?;
    assert_eq!(s(row, "/status"), Some("exhaustive-finite"), "{row}");
    assert_eq!(row.get("laws"), Some(&json!([])));
    assert_eq!(row.get("modelDigests"), Some(&json!({})));
    let inherited = inherited_map(row)?;
    assert_eq!(inherited.len(), 1, "{inherited:?}");
    let _ = assert_inherited_proved(inherited, LOCAL_LAW, LOCAL_IFACE, LOCAL_ARTIFACT)?;
    assert_no_interface_registration(&raw, &ctx, &[LOCAL_ARTIFACT], &[LOCAL_LAW])
}

#[test]
fn quality_only_inherited_interface_rule_is_excluded_from_proof_credit() -> Result<()> {
    let advisory = interface_artifact(
        "found",
        "Advisory",
        Some("happening"),
        &[],
        vec![bool_prop("approved"), bool_prop("armed")],
        vec![invariant(
            "prefer_approved",
            "quality",
            flag_rule("prefer_approved", "found.Advisory", "approved"),
            "prefer approved rows",
        )],
        false,
    );
    let artifacts = compile_workflow(&gate_source(&["found.Advisory"]))?;
    let ctx = context_with(&[advisory])?;
    let (raw, obligations) = analyze(&artifacts, &ctx, true)?;
    let row = find(&obligations, "/intent/objects", "/objectType", "flow.Gate")?;
    assert!(!is_proven_status(s(row, "/status")), "{row}");
    assert_eq!(row.get("laws"), Some(&json!([])));
    assert_eq!(row.get("modelDigests"), Some(&json!({})));
    if let Some(inherited) = row.get("inheritedLaws").and_then(Value::as_object) {
        assert!(inherited.is_empty(), "{inherited:?}");
    }
    assert_no_interface_registration(
        &raw,
        &ctx,
        &["found.Advisory.interface"],
        &["found.advisory.prefer_approved"],
    )
}

#[test]
fn contradictory_custom_writer_prevents_credit_and_attributes_inherited_violation() -> Result<()> {
    let artifacts = compile_workflow(&task_source(&[LEFT, RIGHT], false, true))?;
    let ctx = context_with(&diamond_base())?;
    let (raw, obligations) = analyze(&artifacts, &ctx, true)?;
    let row = find(&obligations, "/intent/objects", "/objectType", "flow.Task")?;
    assert_eq!(s(row, "/status"), Some("counterexample"), "{row}");
    assert_eq!(row.get("laws"), Some(&json!([])));
    assert_eq!(row.get("modelDigests"), Some(&json!({})));
    assert_eq!(
        s(row, "/analysis/witness/action"),
        Some("flow.force_arm"),
        "{row}"
    );
    assert_eq!(
        row.pointer("/analysis/witness/violatedLaws"),
        Some(&json!([ROOT_LAW])),
        "{row}"
    );
    let inherited = inherited_map(row)?;
    assert_eq!(inherited.len(), 2, "{inherited:?}");
    let root_entry = inherited.get(ROOT_LAW).ok_or("missing root entry")?;
    assert_eq!(s(root_entry, "/owner"), Some(ROOT));
    assert_eq!(s(root_entry, "/artifactId"), Some(ROOT_ARTIFACT));
    assert_eq!(s(root_entry, "/origin"), Some("interface"));
    assert_eq!(s(root_entry, "/status"), Some("counterexample"));
    assert!(root_entry.get("modelDigest").is_none_or(Value::is_null));
    let right_entry = inherited.get(RIGHT_LAW).ok_or("missing right entry")?;
    assert_eq!(s(right_entry, "/owner"), Some(RIGHT));
    assert_eq!(s(right_entry, "/artifactId"), Some(RIGHT_ARTIFACT));
    assert_eq!(s(right_entry, "/origin"), Some("interface"));
    assert!(
        !is_proven_status(s(right_entry, "/status")),
        "{right_entry}"
    );
    assert!(right_entry.get("modelDigest").is_none_or(Value::is_null));
    assert_no_interface_registration(
        &raw,
        &ctx,
        &[ROOT_ARTIFACT, LEFT_ARTIFACT, RIGHT_ARTIFACT],
        &[ROOT_LAW, RIGHT_LAW],
    )
}

#[test]
fn mixed_direct_law_and_inherited_violation_refuses_vacuous_grade() -> Result<()> {
    let root_only = vec![interface_artifact(
        "found",
        "Root",
        Some("happening"),
        &[],
        vec![bool_prop("approved"), bool_prop("armed")],
        vec![invariant(
            "armed_needs_approval",
            "integrity",
            implies_rule("armed_needs_approval", ROOT, "armed", "approved"),
            "armed requires approved",
        )],
        false,
    )];
    let ctx = context_with(&root_only)?;

    let valid = compile_workflow(&task_source(&[ROOT], true, false))?;
    let (valid_raw, valid_obs) = analyze(&valid, &ctx, true)?;
    let valid_row = find(&valid_obs, "/intent/objects", "/objectType", "flow.Task")?;
    assert_eq!(s(valid_row, "/status"), Some("exhaustive-finite"));
    assert_eq!(valid_row.get("laws"), Some(&json!([DIRECT_LAW])));
    let direct_digest = s(valid_row, "/modelDigests/flow.direct_ok").ok_or("direct digest")?;
    assert!(direct_digest.starts_with("sha256:"));
    let valid_inherited = inherited_map(valid_row)?;
    let inherited_digest = assert_inherited_proved(valid_inherited, ROOT_LAW, ROOT, ROOT_ARTIFACT)?;
    assert_ne!(direct_digest, inherited_digest);
    let valid_grades: Value =
        serde_json::from_str(&rule_grades_with_context_json(&valid_raw, &ctx)?)?;
    let direct_grade = find(&valid_grades, "/grades", "/member", DIRECT_LAW)?;
    assert_eq!(s(direct_grade, "/grade"), Some("local"));
    assert_eq!(s(direct_grade, "/evidenceKind"), Some("exhaustive-finite"));
    assert_eq!(s(direct_grade, "/modelDigest"), Some(direct_digest));
    assert_no_interface_registration(&valid_raw, &ctx, &[ROOT_ARTIFACT], &[ROOT_LAW])?;

    let broken = compile_workflow(&task_source(&[ROOT], true, true))?;
    let (broken_raw, broken_obs) = analyze(&broken, &ctx, true)?;
    let broken_row = find(&broken_obs, "/intent/objects", "/objectType", "flow.Task")?;
    assert_eq!(s(broken_row, "/status"), Some("counterexample"));
    assert_eq!(broken_row.get("laws"), Some(&json!([DIRECT_LAW])));
    assert_eq!(broken_row.get("modelDigests"), Some(&json!({})));
    assert_eq!(
        s(broken_row, "/analysis/witness/action"),
        Some("flow.force_arm")
    );
    assert_eq!(
        broken_row.pointer("/analysis/witness/violatedLaws"),
        Some(&json!([ROOT_LAW]))
    );
    let broken_inherited = inherited_map(broken_row)?;
    let root_entry = broken_inherited.get(ROOT_LAW).ok_or("missing root entry")?;
    assert_eq!(s(root_entry, "/status"), Some("counterexample"));
    assert!(root_entry.get("modelDigest").is_none_or(Value::is_null));

    let proofs: Vec<Value> =
        serde_json::from_str(&law_honesty_with_context_json(&broken_raw, &ctx)?)?;
    let [proof] = proofs.as_slice() else {
        return Err("expected one direct law".into());
    };
    assert_eq!(s(proof, "/lawId"), Some(DIRECT_LAW));
    assert!(proof.get("evidenceDigest").is_none(), "{proof}");
    let grading: Value = serde_json::from_str(&rule_grades_with_context_json(&broken_raw, &ctx)?)?;
    let grades = grading
        .get("grades")
        .and_then(Value::as_array)
        .ok_or("missing grades")?;
    let [grade] = grades.as_slice() else {
        return Err("expected one direct grade".into());
    };
    assert_eq!(s(grade, "/member"), Some(DIRECT_LAW));
    assert_eq!(s(grade, "/grade"), Some("unknown"), "{grade}");
    assert_eq!(s(grade, "/evidenceKind"), Some("unknown"), "{grade}");
    assert!(grade["evidenceDigest"].is_null(), "{grade}");
    assert!(grade.get("modelDigest").is_none(), "{grade}");
    Ok(())
}

#[test]
fn missing_and_cyclic_interfaces_prevent_proof_credit() -> Result<()> {
    let missing_parent = vec![interface_artifact(
        "found",
        "Left",
        Some("happening"),
        &["found.MissingParent"],
        vec![bool_prop("approved"), bool_prop("armed")],
        vec![invariant(
            "left_ok",
            "integrity",
            implies_rule("left_ok", LEFT, "armed", "approved"),
            "armed requires approved",
        )],
        false,
    )];
    let cyclic = vec![
        interface_artifact(
            "found",
            "CycleA",
            Some("happening"),
            &["found.CycleB"],
            vec![bool_prop("approved"), bool_prop("armed")],
            vec![invariant(
                "cycle_ok",
                "integrity",
                implies_rule("cycle_ok", "found.CycleA", "armed", "approved"),
                "armed requires approved",
            )],
            false,
        ),
        interface_artifact(
            "found",
            "CycleB",
            None,
            &["found.CycleA"],
            Vec::new(),
            Vec::new(),
            false,
        ),
    ];
    for (label, target, extra_base) in [
        ("missing_direct", "found.Missing", Vec::new()),
        ("missing_parent", LEFT, missing_parent),
        ("cyclic", "found.CycleA", cyclic),
    ] {
        let artifacts = compile_workflow(&gate_source(&[target]))?;
        let ctx = context_with(&extra_base)?;
        let (raw, obligations) = analyze(&artifacts, &ctx, false)?;
        let row = find(&obligations, "/intent/objects", "/objectType", "flow.Gate")?;
        assert_eq!(s(row, "/status"), Some("unknown"), "{label}: {row}");
        let goals = obligations
            .get("goals")
            .and_then(Value::as_array)
            .ok_or("missing boundary goals")?;
        assert!(
            goals
                .iter()
                .any(|goal| s(goal, "/subject") == Some("flow.Gate")
                    && s(goal, "/kind") == Some("open_boundary")
                    && s(goal, "/assessment") == Some("unknown")),
            "{label}: {goals:?}"
        );
        assert_eq!(row.get("modelDigests"), Some(&json!({})), "{label}");
        if let Some(inherited) = row.get("inheritedLaws").and_then(Value::as_object) {
            for entry in inherited.values() {
                assert!(!is_proven_status(s(entry, "/status")), "{label}: {entry}");
                assert!(
                    entry.get("modelDigest").is_none_or(Value::is_null),
                    "{label}: {entry}"
                );
            }
        }
        let proofs: Vec<Value> = serde_json::from_str(&law_honesty_with_context_json(&raw, &ctx)?)?;
        assert!(
            proofs
                .iter()
                .all(|entry| !is_proven_status(s(entry, "/proof"))),
            "{label}: {proofs:?}"
        );
        let grading: Value = serde_json::from_str(&rule_grades_with_context_json(&raw, &ctx)?)?;
        let grades = grading
            .get("grades")
            .and_then(Value::as_array)
            .ok_or("missing grades")?;
        assert!(
            grades
                .iter()
                .all(|entry| s(entry, "/grade") != Some("local")
                    && entry.get("modelDigest").is_none()),
            "{label}: {grades:?}"
        );
    }
    Ok(())
}

#[test]
fn shared_contracts_survive_absent_metadata_but_reject_foreign_snapshots() -> Result<()> {
    let artifacts = compile_workflow(&gate_source(&[ROOT]))?;
    let ctx = context_with(&diamond_base())?;
    for strip in [true, false] {
        let mut entries = artifacts.clone();
        let payload = entries
            .iter_mut()
            .find(|a| s(a, "/artifactId") == Some("flow.Gate.entity"))
            .and_then(|a| a.get_mut("payload"))
            .and_then(Value::as_object_mut)
            .ok_or("gate payload")?;
        if strip {
            assert!(payload.remove("extensions").is_some());
        } else {
            let rule = implies_rule("foreign", "flow.Gate", "armed", "approved");
            payload
                .get_mut("objectType")
                .and_then(Value::as_object_mut)
                .ok_or("gate object")?
                .insert(
                    "invariants".into(),
                    json!([invariant("local", "integrity", rule, "invalid binding")]),
                );
        }
        let raw = serde_json::to_string(&entries)?;
        let summary: Value = serde_json::from_str(&analyze_obligations_json(&raw, &ctx)?)?;
        let row = find(&summary, "/intent/objects", "/objectType", "flow.Gate")?;
        assert_eq!(s(row, "/status"), Some("unknown"), "{row}");
        assert_eq!(row.get("modelDigests"), Some(&json!({})));
        if strip {
            let inherited = inherited_map(row)?;
            let rule = inherited.get(ROOT_LAW).ok_or("missing shared rule")?;
            assert_eq!(s(rule, "/status"), Some("unknown"));
            assert!(rule.get("modelDigest").is_none());
            assert_eq!(summary.get("totalGoals"), Some(&json!(3)));
        } else {
            let boundaries = row
                .get("boundaries")
                .and_then(Value::as_array)
                .ok_or("boundaries")?;
            assert!(
                boundaries.iter().any(|b| b
                    .as_str()
                    .is_some_and(|s| s.contains("invalid snapshot binding"))),
                "{boundaries:?}"
            );
        }
    }
    Ok(())
}

#[test]
fn altered_owner_interface_rule_binds_changed_model_digest() -> Result<()> {
    let artifacts = compile_workflow(&gate_source(&[ROOT]))?;
    let run = |rule: Value, message: &str| -> Result<String> {
        let root = interface_artifact(
            "found",
            "Root",
            Some("happening"),
            &[],
            vec![bool_prop("approved"), bool_prop("armed")],
            vec![invariant(
                "armed_needs_approval",
                "integrity",
                rule,
                message,
            )],
            false,
        );
        let ctx = context_with(&[root])?;
        let (_, obligations) = analyze(&artifacts, &ctx, true)?;
        let row = find(&obligations, "/intent/objects", "/objectType", "flow.Gate")?;
        assert_eq!(s(row, "/status"), Some("exhaustive-finite"), "{row}");
        assert_eq!(row.get("laws"), Some(&json!([])));
        let inherited = inherited_map(row)?;
        assert_eq!(inherited.len(), 1);
        assert_inherited_proved(inherited, ROOT_LAW, ROOT, ROOT_ARTIFACT)
    };
    let implies_digest = run(
        implies_rule("armed_needs_approval", ROOT, "armed", "approved"),
        "armed requires approved",
    )?;
    let message_digest = run(
        implies_rule("armed_needs_approval", ROOT, "armed", "approved"),
        "armed must be approved",
    )?;
    let eq_digest = run(
        eq_rule("armed_needs_approval", ROOT, "armed", "approved"),
        "armed requires approved",
    )?;
    assert_ne!(implies_digest, message_digest);
    assert_ne!(implies_digest, eq_digest);
    assert_ne!(message_digest, eq_digest);
    Ok(())
}
