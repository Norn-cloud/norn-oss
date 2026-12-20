use norn_checker_wasm::analyze_obligations_json;
use serde_json::{Value, json};

use super::{
    DIRECT_LAW, LEFT, LEFT_ARTIFACT, LOCAL_ARTIFACT, LOCAL_IFACE, LOCAL_LAW, QUALITY_LAW, RIGHT,
    RIGHT_ARTIFACT, RIGHT_LAW, ROOT, ROOT_ARTIFACT, ROOT_LAW, Result, analyze,
    assert_inherited_proved, assert_no_interface_registration, bool_prop, check_with_red_team,
    compile_workflow, context, context_with, diamond_base, eq_rule, find, fixture_envelopes,
    gate_source, implies_rule, inherited_map, interface_artifact, invariant, is_proven_status, s,
    task_source,
};

const INTENT_BINDING: &str = "law.model.unknown_binding";
const INTENT_UNPROVED: &str = "law.model.closure_refused";
const INTENTS_POINTER: &str = "/payload/extensions/norn.v2~11.0.0/intents";

struct ExpectedRecord<'a> {
    id: &'a str,
    law: &'a str,
    on: &'a str,
    inherited_from: &'a str,
    source_artifact_id: &'a str,
    status: &'a str,
}

fn with_goal_and_constraints(base: &str, constraints: &str) -> String {
    format!(
        r#"{base}
export const keepSafe = Norn.goal(flow, {{
  id: "keep_safe",
  name: "Keep workflow safe",
  priorityTier: "strategic_mission",
  scopeOwner: "ops",
}})
{constraints}"#
    )
}

fn inherited_constraint(export_name: &str, id: &str, on_binding: &str, law_id: &str) -> String {
    format!(
        r#"export const {export_name} = Norn.constraint(flow, {{
  id: "{id}",
  name: "Enforce {id}",
  goal: keepSafe,
  priorityTier: "legal_normative",
  law: {{ on: {on_binding}, inherited: "{law_id}" }},
  rationale: "Every implementing row must preserve the shared interface rule.",
}})"#
    )
}

fn direct_constraint(export_name: &str, id: &str, law_binding: &str) -> String {
    format!(
        r#"export const {export_name} = Norn.constraint(flow, {{
  id: "{id}",
  name: "Enforce {id}",
  goal: keepSafe,
  priorityTier: "legal_normative",
  law: {law_binding},
  rationale: "Every row must preserve the direct row law.",
}})"#
    )
}

fn with_second_object(base: &str, other_implements: &[&str], break_other: bool) -> Result<String> {
    let list = other_implements
        .iter()
        .map(|name| format!(r#""{name}""#))
        .collect::<Vec<_>>()
        .join(", ");
    let (extra_action, extra_grants) = if break_other {
        (
            r#"
export const breakOther = Norn.action(flow, {
  id: "break_other",
  pins: { other: Other },
  decide: (ctx) => ({
    write: { other: { armed: true } },
  }),
})
"#,
            ", createOther, syncOther, breakOther",
        )
    } else {
        ("", ", createOther, syncOther")
    };
    let other_decls = format!(
        r#"export const Other = Norn.object(flow, {{
  name: "Other",
  implements: [{list}],
  properties: {{
    approved: T.bool(),
    armed: T.bool(),
  }},
}})
export const createOther = Norn.action(flow, {{
  id: "create_other",
  produces: {{ other: Other }},
  decide: (ctx) => ({{
    write: {{ other: {{ approved: false, armed: false }} }},
  }}),
}})
export const syncOther = Norn.action(flow, {{
  id: "sync_other",
  pins: {{ other: Other }},
  input: {{ flag: Other.properties.approved }},
  decide: (ctx) => ({{
    write: {{ other: {{ approved: ctx.input.flag, armed: ctx.input.flag }} }},
  }}),
}})
{extra_action}
"#
    );
    let access_marker = "export const access = Norn.access(flow, {";
    let (head, tail) = base
        .split_once(access_marker)
        .ok_or("missing access declaration")?;
    let grant_marker = "grants: { editor: [create, approve, arm, seal] }";
    let (before_grant, after_grant) = tail
        .split_once(grant_marker)
        .ok_or("missing editor grants")?;
    Ok(format!(
        "{head}{other_decls}{access_marker}{before_grant}grants: {{ editor: [create, approve, arm, seal{extra_grants}] }}{after_grant}"
    ))
}

fn find_policy_intent<'a>(artifacts: &'a [Value], id: &str) -> Result<&'a Value> {
    let policy = artifacts
        .iter()
        .find(|item| item.pointer(INTENTS_POINTER).is_some())
        .ok_or("missing policy intents")?;
    assert_eq!(s(policy, "/kind"), Some("policy"), "{policy}");
    find(policy, INTENTS_POINTER, "/id", id)
}

fn find_policy_intent_mut<'a>(artifacts: &'a mut [Value], id: &str) -> Result<&'a mut Value> {
    artifacts
        .iter_mut()
        .find_map(|item| item.pointer_mut(INTENTS_POINTER))
        .and_then(Value::as_array_mut)
        .and_then(|items| items.iter_mut().find(|item| s(item, "/id") == Some(id)))
        .ok_or_else(|| format!("missing mutable intent {id}").into())
}

fn assert_refused(artifacts: &[Value], ctx: &str, code: &str) -> Result<(String, Value)> {
    let raw = serde_json::to_string(artifacts)?;
    let (report_raw, admitted) = check_with_red_team(&raw, ctx)?;
    let report: Value = serde_json::from_str(&report_raw)?;
    let items = report
        .pointer("/diagnostics/diagnostics")
        .and_then(Value::as_array)
        .ok_or("missing diagnostics")?;
    assert!(
        !admitted && items.iter().any(|item| s(item, "/code") == Some(code)),
        "{code}: {items:?}"
    );
    Ok((raw, report))
}

fn assert_inherited_record(obligations: &Value, expected: &ExpectedRecord<'_>) -> Result<()> {
    let record = find(obligations, "/intent/records", "/values/id", expected.id)?;
    assert_eq!(
        s(record, "/objectType"),
        Some("goals.Constraint"),
        "{record}"
    );
    assert_eq!(s(record, "/law"), Some(expected.law), "{record}");
    assert_eq!(s(record, "/on"), Some(expected.on), "{record}");
    assert_eq!(
        s(record, "/inheritedFrom"),
        Some(expected.inherited_from),
        "{record}"
    );
    assert_eq!(
        s(record, "/values/source_artifact_id"),
        Some(expected.source_artifact_id),
        "{record}"
    );
    assert_eq!(
        s(record, "/values/predicate_expr"),
        Some(expected.law),
        "{record}"
    );
    assert_eq!(s(record, "/links/goal"), Some("flow.keep_safe"), "{record}");
    assert_eq!(s(record, "/status"), Some(expected.status), "{record}");
    assert_eq!(
        record.get("checkedOntologyLaws"),
        Some(&json!(["goals.Constraint.safety_non_compensatory"])),
        "{record}"
    );
    Ok(())
}

fn inherited_root_digest(obligations: &Value, object_type: &str) -> Result<String> {
    let row = find(obligations, "/intent/objects", "/objectType", object_type)?;
    assert_inherited_proved(inherited_map(row)?, ROOT_LAW, ROOT, ROOT_ARTIFACT)
}

fn pinned_root_context(rule: Value, message: &str) -> Result<String> {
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
    context_with(&[root])
}

#[test]
fn inherited_constraint_compiles_and_proves_transitive_diamond_law() -> Result<()> {
    let constraints = format!(
        "{}\n{}",
        inherited_constraint("requireRoot", "require_root", "Task", ROOT_LAW),
        inherited_constraint("requireRight", "require_right", "Task", RIGHT_LAW),
    );
    let source =
        with_goal_and_constraints(&task_source(&[LEFT, RIGHT], false, false), &constraints);
    let artifacts = compile_workflow(&source)?;

    let raw_root = find_policy_intent(&artifacts, "flow.require_root")?;
    assert_eq!(s(raw_root, "/kind"), Some("goals.Constraint"), "{raw_root}");
    assert_eq!(s(raw_root, "/law"), Some(ROOT_LAW), "{raw_root}");
    assert_eq!(s(raw_root, "/inheritedOn"), Some("flow.Task"), "{raw_root}");

    let raw_right = find_policy_intent(&artifacts, "flow.require_right")?;
    assert_eq!(s(raw_right, "/law"), Some(RIGHT_LAW), "{raw_right}");
    assert_eq!(
        s(raw_right, "/inheritedOn"),
        Some("flow.Task"),
        "{raw_right}"
    );

    let ctx = context_with(&diamond_base())?;
    let (raw, obligations) = analyze(&artifacts, &ctx, true)?;

    let goal = find(
        &obligations,
        "/intent/records",
        "/values/id",
        "flow.keep_safe",
    )?;
    assert_eq!(s(goal, "/objectType"), Some("goals.Goal"), "{goal}");
    assert_eq!(s(goal, "/status"), Some("linked"), "{goal}");

    assert_inherited_record(
        &obligations,
        &ExpectedRecord {
            id: "flow.require_root",
            law: ROOT_LAW,
            on: "flow.Task",
            inherited_from: ROOT_ARTIFACT,
            source_artifact_id: "flow.Task.entity",
            status: "exhaustive-finite",
        },
    )?;
    assert_inherited_record(
        &obligations,
        &ExpectedRecord {
            id: "flow.require_right",
            law: RIGHT_LAW,
            on: "flow.Task",
            inherited_from: RIGHT_ARTIFACT,
            source_artifact_id: "flow.Task.entity",
            status: "exhaustive-finite",
        },
    )?;

    let row = find(&obligations, "/intent/objects", "/objectType", "flow.Task")?;
    assert_eq!(s(row, "/status"), Some("exhaustive-finite"), "{row}");
    assert_eq!(row.get("laws"), Some(&json!([])));
    let inherited = inherited_map(row)?;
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
fn bad_writer_on_inherited_constraint_refuses_intent_unproved() -> Result<()> {
    let ctx = context_with(&diamond_base())?;
    for (law, owner_artifact, expected_status) in [
        (ROOT_LAW, ROOT_ARTIFACT, "counterexample"),
        (RIGHT_LAW, RIGHT_ARTIFACT, "blocked_by_joint_laws"),
    ] {
        let constraint = inherited_constraint("requireRule", "require_rule", "Task", law);
        let source =
            with_goal_and_constraints(&task_source(&[LEFT, RIGHT], false, true), &constraint);
        let artifacts = compile_workflow(&source)?;
        let raw_intent = find_policy_intent(&artifacts, "flow.require_rule")?;
        assert_eq!(s(raw_intent, "/law"), Some(law), "{raw_intent}");
        assert_eq!(
            s(raw_intent, "/inheritedOn"),
            Some("flow.Task"),
            "{raw_intent}"
        );

        let (raw, report) = assert_refused(&artifacts, &ctx, INTENT_UNPROVED)?;
        let items = report
            .pointer("/diagnostics/diagnostics")
            .and_then(Value::as_array)
            .ok_or("missing diagnostics")?;
        assert!(
            items
                .iter()
                .all(|item| s(item, "/code") != Some(INTENT_BINDING)),
            "{law}: {items:?}"
        );

        let obligations: Value = serde_json::from_str(&analyze_obligations_json(&raw, &ctx)?)?;
        let row = find(&obligations, "/intent/objects", "/objectType", "flow.Task")?;
        assert_eq!(s(row, "/status"), Some("counterexample"), "{row}");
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
        assert_inherited_record(
            &obligations,
            &ExpectedRecord {
                id: "flow.require_rule",
                law,
                on: "flow.Task",
                inherited_from: owner_artifact,
                source_artifact_id: "flow.Task.entity",
                status: expected_status,
            },
        )?;
        let record = find(
            &obligations,
            "/intent/records",
            "/values/id",
            "flow.require_rule",
        )?;
        assert!(!is_proven_status(s(record, "/status")), "{record}");
    }
    Ok(())
}

#[test]
fn wrong_implementing_record_unknown_or_quality_law_refuses_intent_binding() -> Result<()> {
    let ctx = context_with(&diamond_base())?;
    let single_cases = [
        task_source(&[LEFT], false, false),
        task_source(&[LEFT, RIGHT], false, false),
        task_source(&[LEFT, RIGHT], false, false),
        task_source(&[LEFT, RIGHT], true, false),
    ];
    let single_laws = [
        RIGHT_LAW,
        "found.root.does_not_exist",
        QUALITY_LAW,
        DIRECT_LAW,
    ];
    for (base, law) in single_cases.into_iter().zip(single_laws) {
        let constraint = inherited_constraint("requireRule", "require_rule", "Task", law);
        let source = with_goal_and_constraints(&base, &constraint);
        let artifacts = compile_workflow(&source)?;
        let _ = assert_refused(&artifacts, &ctx, INTENT_BINDING)?;
    }

    for (other_implements, target_law) in [
        ([LEFT].as_slice(), RIGHT_LAW),
        (["core.Process"].as_slice(), ROOT_LAW),
    ] {
        let base = with_second_object(
            &task_source(&[LEFT, RIGHT], false, false),
            other_implements,
            false,
        )?;
        let constraint = inherited_constraint("requireRule", "require_rule", "Other", target_law);
        let source = with_goal_and_constraints(&base, &constraint);
        let artifacts = compile_workflow(&source)?;
        let raw_intent = find_policy_intent(&artifacts, "flow.require_rule")?;
        assert_eq!(s(raw_intent, "/inheritedOn"), Some("flow.Other"));
        let _ = assert_refused(&artifacts, &ctx, INTENT_BINDING)?;
    }

    let valid_source = with_goal_and_constraints(
        &task_source(&[LEFT, RIGHT], true, false),
        &inherited_constraint("requireRule", "require_rule", "Task", ROOT_LAW),
    );
    let valid_artifacts = compile_workflow(&valid_source)?;

    for mutation in [
        "drop_inherited_on",
        "interface_target",
        "unknown_object",
        "unexpected_inherited_from",
    ] {
        let mut forged = valid_artifacts.clone();
        let entry = find_policy_intent_mut(&mut forged, "flow.require_rule")?
            .as_object_mut()
            .ok_or("expected constraint object")?;
        match mutation {
            "drop_inherited_on" => {
                assert!(entry.remove("inheritedOn").is_some());
            }
            "interface_target" => {
                entry.insert("inheritedOn".to_owned(), json!(ROOT));
            }
            "unknown_object" => {
                entry.insert("inheritedOn".to_owned(), json!("flow.Ghost"));
            }
            _ => {
                entry.insert("inheritedFrom".to_owned(), json!(ROOT_ARTIFACT));
            }
        }
        let _ = assert_refused(&forged, &ctx, INTENT_BINDING)?;
    }
    Ok(())
}

#[test]
fn authoring_rejects_raw_string_on_and_spoofed_inherited_bindings() -> Result<()> {
    let base = format!(
        "{}\nconst spoofedTarget = \"flow.Task\"\n",
        task_source(&[LEFT, RIGHT], true, false)
    );
    let make_source = |law_expr: &str| {
        with_goal_and_constraints(
            &base,
            &format!(
                r#"export const requireRule = Norn.constraint(flow, {{
  id: "require_rule",
  name: "Enforce shared rule",
  goal: keepSafe,
  priorityTier: "legal_normative",
  law: {law_expr},
  rationale: "Every row must preserve the shared rule.",
}})"#
            ),
        )
    };

    let valid = compile_workflow(&make_source(
        r#"{ on: Task, inherited: "found.root.armed_needs_approval" }"#,
    ))?;
    let raw_intent = find_policy_intent(&valid, "flow.require_rule")?;
    assert_eq!(s(raw_intent, "/law"), Some(ROOT_LAW));
    assert_eq!(s(raw_intent, "/inheritedOn"), Some("flow.Task"));

    for bad_law in [
        r#"{ on: "flow.Task", inherited: "found.root.armed_needs_approval" }"#,
        r#"{ on: "Task", inherited: "found.root.armed_needs_approval" }"#,
        r#""found.root.armed_needs_approval""#,
        r#"{ on: spoofedTarget, inherited: "found.root.armed_needs_approval" }"#,
        r#"{ on: keepSafe, inherited: "found.root.armed_needs_approval" }"#,
        r#"{ on: arm, inherited: "found.root.armed_needs_approval" }"#,
        r#"{ on: directOk, inherited: "found.root.armed_needs_approval" }"#,
        r#"{ on: flow, inherited: "found.root.armed_needs_approval" }"#,
        r#"{ on: MissingObject, inherited: "found.root.armed_needs_approval" }"#,
        r#"{ inherited: "found.root.armed_needs_approval" }"#,
        r"{ on: Task }",
        r#"{ on: Task, inherited: "" }"#,
        r#"{ on: Task, inherited: "found.root.armed_needs_approval", inheritedFrom: "found.Root.interface" }"#,
        r"{ on: Task, inherited: directOk }",
    ] {
        let source = make_source(bad_law);
        assert!(
            fixture_envelopes("flow.ts", &source).is_err(),
            "expected authoring error for {bad_law}"
        );
    }
    Ok(())
}

#[test]
fn direct_and_inherited_constraints_coexist_with_distinct_records() -> Result<()> {
    let ctx = context_with(&diamond_base())?;
    let mixed_constraints = format!(
        "{}\n{}",
        direct_constraint("requireDirect", "require_direct", "directOk"),
        inherited_constraint("requireRoot", "require_root", "Task", ROOT_LAW),
    );
    let source = with_goal_and_constraints(
        &task_source(&[LEFT, RIGHT], true, false),
        &mixed_constraints,
    );
    let artifacts = compile_workflow(&source)?;

    let raw_direct = find_policy_intent(&artifacts, "flow.require_direct")?;
    assert_eq!(s(raw_direct, "/law"), Some(DIRECT_LAW));
    assert!(raw_direct.get("inheritedOn").is_none(), "{raw_direct}");
    let raw_inherited = find_policy_intent(&artifacts, "flow.require_root")?;
    assert_eq!(s(raw_inherited, "/law"), Some(ROOT_LAW));
    assert_eq!(s(raw_inherited, "/inheritedOn"), Some("flow.Task"));

    let (raw, obligations) = analyze(&artifacts, &ctx, true)?;
    let direct_rec = find(
        &obligations,
        "/intent/records",
        "/values/id",
        "flow.require_direct",
    )?;
    assert_eq!(s(direct_rec, "/law"), Some(DIRECT_LAW), "{direct_rec}");
    assert_eq!(s(direct_rec, "/on"), Some("flow.Task"), "{direct_rec}");
    assert!(direct_rec.get("inheritedFrom").is_none(), "{direct_rec}");
    assert_eq!(
        s(direct_rec, "/values/source_artifact_id"),
        Some("flow.Task.entity"),
        "{direct_rec}"
    );
    assert_eq!(
        s(direct_rec, "/status"),
        Some("exhaustive-finite"),
        "{direct_rec}"
    );
    assert_inherited_record(
        &obligations,
        &ExpectedRecord {
            id: "flow.require_root",
            law: ROOT_LAW,
            on: "flow.Task",
            inherited_from: ROOT_ARTIFACT,
            source_artifact_id: "flow.Task.entity",
            status: "exhaustive-finite",
        },
    )?;
    assert_no_interface_registration(
        &raw,
        &ctx,
        &[ROOT_ARTIFACT, LEFT_ARTIFACT, RIGHT_ARTIFACT],
        &[ROOT_LAW, RIGHT_LAW, QUALITY_LAW],
    )
}

#[test]
fn multiple_implementers_of_shared_interface_stay_isolated() -> Result<()> {
    let ctx = context_with(&diamond_base())?;
    let two_valid_base = with_second_object(&task_source(&[ROOT], false, false), &[ROOT], false)?;
    let two_constraints = format!(
        "{}\n{}",
        inherited_constraint("requireTask", "require_task", "Task", ROOT_LAW),
        inherited_constraint("requireOther", "require_other", "Other", ROOT_LAW),
    );
    let two_valid = compile_workflow(&with_goal_and_constraints(
        &two_valid_base,
        &two_constraints,
    ))?;
    let (_, two_obs) = analyze(&two_valid, &ctx, true)?;
    assert_inherited_record(
        &two_obs,
        &ExpectedRecord {
            id: "flow.require_task",
            law: ROOT_LAW,
            on: "flow.Task",
            inherited_from: ROOT_ARTIFACT,
            source_artifact_id: "flow.Task.entity",
            status: "exhaustive-finite",
        },
    )?;
    assert_inherited_record(
        &two_obs,
        &ExpectedRecord {
            id: "flow.require_other",
            law: ROOT_LAW,
            on: "flow.Other",
            inherited_from: ROOT_ARTIFACT,
            source_artifact_id: "flow.Other.entity",
            status: "exhaustive-finite",
        },
    )?;
    let task_digest = inherited_root_digest(&two_obs, "flow.Task")?;
    let other_digest = inherited_root_digest(&two_obs, "flow.Other")?;
    assert_ne!(task_digest, other_digest);

    let broken_other_base = with_second_object(&task_source(&[ROOT], false, false), &[ROOT], true)?;
    let task_only = compile_workflow(&with_goal_and_constraints(
        &broken_other_base,
        &inherited_constraint("requireTask", "require_task", "Task", ROOT_LAW),
    ))?;
    let (_, isolated_obs) = analyze(&task_only, &ctx, true)?;
    assert_inherited_record(
        &isolated_obs,
        &ExpectedRecord {
            id: "flow.require_task",
            law: ROOT_LAW,
            on: "flow.Task",
            inherited_from: ROOT_ARTIFACT,
            source_artifact_id: "flow.Task.entity",
            status: "exhaustive-finite",
        },
    )?;
    let broken_other_row = find(
        &isolated_obs,
        "/intent/objects",
        "/objectType",
        "flow.Other",
    )?;
    assert_eq!(
        s(broken_other_row, "/status"),
        Some("counterexample"),
        "{broken_other_row}"
    );

    let other_only = compile_workflow(&with_goal_and_constraints(
        &broken_other_base,
        &inherited_constraint("requireOther", "require_other", "Other", ROOT_LAW),
    ))?;
    let _ = assert_refused(&other_only, &ctx, INTENT_UNPROVED)?;
    Ok(())
}

#[test]
fn inherited_constraint_tracks_immutable_pinned_base_interface() -> Result<()> {
    let task_constraint = inherited_constraint("requireRoot", "require_root", "Task", ROOT_LAW);
    let artifacts = compile_workflow(&with_goal_and_constraints(
        &task_source(&[ROOT], false, false),
        &task_constraint,
    ))?;

    let ctx_a = pinned_root_context(
        implies_rule("armed_needs_approval", ROOT, "armed", "approved"),
        "armed requires approved",
    )?;
    let ctx_b = pinned_root_context(
        implies_rule("armed_needs_approval", ROOT, "armed", "approved"),
        "armed must be approved",
    )?;
    let ctx_c = pinned_root_context(
        eq_rule("armed_needs_approval", ROOT, "armed", "approved"),
        "armed requires approved",
    )?;

    let (_, obs_a) = analyze(&artifacts, &ctx_a, true)?;
    let (_, obs_b) = analyze(&artifacts, &ctx_b, true)?;
    for obs in [&obs_a, &obs_b] {
        assert_inherited_record(
            obs,
            &ExpectedRecord {
                id: "flow.require_root",
                law: ROOT_LAW,
                on: "flow.Task",
                inherited_from: ROOT_ARTIFACT,
                source_artifact_id: "flow.Task.entity",
                status: "exhaustive-finite",
            },
        )?;
    }

    let set_sha_a = s(&obs_a, "/intent/artifactSetSha256").ok_or("missing artifactSetSha256 A")?;
    let set_sha_b = s(&obs_b, "/intent/artifactSetSha256").ok_or("missing artifactSetSha256 B")?;
    let challenge_a = s(&obs_a, "/challengeSha256").ok_or("missing challengeSha256 A")?;
    let challenge_b = s(&obs_b, "/challengeSha256").ok_or("missing challengeSha256 B")?;
    let digest_a = inherited_root_digest(&obs_a, "flow.Task")?;
    let digest_b = inherited_root_digest(&obs_b, "flow.Task")?;
    assert_ne!(set_sha_a, set_sha_b);
    assert_ne!(challenge_a, challenge_b);
    assert_ne!(digest_a, digest_b);

    let (raw_c, _) = assert_refused(&artifacts, &ctx_c, INTENT_UNPROVED)?;
    let obs_c: Value = serde_json::from_str(&analyze_obligations_json(&raw_c, &ctx_c)?)?;
    let row_c = find(&obs_c, "/intent/objects", "/objectType", "flow.Task")?;
    assert_eq!(s(row_c, "/status"), Some("counterexample"), "{row_c}");
    assert_eq!(
        s(row_c, "/analysis/witness/action"),
        Some("flow.approve"),
        "{row_c}"
    );
    assert_eq!(
        row_c.pointer("/analysis/witness/violatedLaws"),
        Some(&json!([ROOT_LAW])),
        "{row_c}"
    );
    assert_inherited_record(
        &obs_c,
        &ExpectedRecord {
            id: "flow.require_root",
            law: ROOT_LAW,
            on: "flow.Task",
            inherited_from: ROOT_ARTIFACT,
            source_artifact_id: "flow.Task.entity",
            status: "counterexample",
        },
    )
}

#[test]
fn candidate_local_interface_constraint_proves_without_interface_registration() -> Result<()> {
    let local_source = with_goal_and_constraints(
        &gate_source(&[LOCAL_IFACE]),
        &inherited_constraint("requireLocal", "require_local", "Gate", LOCAL_LAW),
    );
    let mut local_artifacts = compile_workflow(&local_source)?;
    let raw_intent = find_policy_intent(&local_artifacts, "flow.require_local")?;
    assert_eq!(s(raw_intent, "/law"), Some(LOCAL_LAW));
    assert_eq!(s(raw_intent, "/inheritedOn"), Some("flow.Gate"));
    local_artifacts.push(interface_artifact(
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
    let local_ctx = context();
    let (local_raw, local_obs) = analyze(&local_artifacts, &local_ctx, true)?;
    assert_inherited_record(
        &local_obs,
        &ExpectedRecord {
            id: "flow.require_local",
            law: LOCAL_LAW,
            on: "flow.Gate",
            inherited_from: LOCAL_ARTIFACT,
            source_artifact_id: "flow.Gate.entity",
            status: "exhaustive-finite",
        },
    )?;
    assert_no_interface_registration(&local_raw, &local_ctx, &[LOCAL_ARTIFACT], &[LOCAL_LAW])
}
