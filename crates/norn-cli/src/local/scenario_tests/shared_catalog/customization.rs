use std::error::Error;

use serde_json::{Value, json};

use super::{CATALOG_TS, TempWorkspace, call, get, run_catalog, seed_steps};
use crate::red_team::intent_tests::check_entry;
use crate::{CheckArgs, run_check_args_with_boundary};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

pub(super) const CLASSIFICATION: &str = "catalog.Classification";
pub(super) const CATALOG_ENTRY: &str = "catalog.CatalogEntry";
pub(super) const IDENTITY_PRESENT: &str = "catalog.classification.identity_present";
pub(super) const CODE_PRESENT: &str = "catalog.catalog_entry.code_present";
pub(super) const INVENTORY_MATCHES_KIND: &str = "catalog.catalog_entry.inventory_matches_kind";
pub(super) const CLASSIFICATION_WRITERS: [&str; 2] =
    ["catalog.create_category", "catalog.set_category_active"];
pub(super) const ENTRY_WRITERS: [&str; 2] = ["catalog.activate_entry", "catalog.create_entry"];
const ENTRY_WRITERS_WITH_CLEAR: [&str; 3] = [
    "catalog.activate_entry",
    "catalog.clear_code",
    "catalog.create_entry",
];
const CATEGORY_GUARD: &str =
    "E.len(E.trim(ctx.input.code)) === 0 || E.len(E.trim(ctx.input.scheme)) === 0";
const ENTRY_GUARD: &str =
    "E.len(E.trim(ctx.input.code)) === 0 || E.len(E.trim(ctx.input.unit_code)) === 0";

fn with_delivery(assignment: &str) -> String {
    let workflow = format!(
        r#"
export const schedule = Norn.action(catalog, {{
  id: "schedule",
  pins: {{ entry: CatalogEntry }},
  input: {{ days: CatalogEntry.properties.handling_days }},
  refusal: [NotDraft],
  decide: (ctx) => ({{
    refuse: [Norn.refuseIf(ctx.entry.status !== "draft", NotDraft)],
    write: {{ entry: {{ handling_days: {assignment} }} }},
  }}),
}})
export const editor = "#
    );
    CATALOG_TS
        .replace("track_inventory: T.bool(),", "track_inventory: T.bool(), handling_days: T.int({ lo: 0, hi: 365 }),")
        .replace("inventory_matches_kind:", r#"digital_delivery: (entry) => entry.entry_kind !== "digital" || entry.handling_days === 0, inventory_matches_kind:"#)
        .replace("status: \"draft\",", "handling_days: 0, status: \"draft\",")
        .replace("export const editor = ", &workflow)
        .replace(", activateEntry]", ", activateEntry, schedule]")
}

pub(super) fn check_report(source: &str) -> Result<Value> {
    let ws = TempWorkspace::new("catalog-evidence")?;
    let mut args = CheckArgs::default();
    args.output.format = crate::check_render::CheckFormat::Json;
    args.source_input.source = Some(ws.write("catalog.ts", source)?);
    args.artifact_input.foundation.foundation = true;
    args.scope.org = Some("org_demo".into());
    args.scope.env = Some("dev".into());
    let out = run_check_args_with_boundary(&args, None, Some(args.output_format())).output;
    assert_eq!(out.exit_code, 0, "{} {}", out.stdout, out.stderr);
    Ok(serde_json::from_str(&out.stdout)?)
}

pub(super) fn object_preservation<'a>(report: &'a Value, object_type: &str) -> Result<&'a Value> {
    let entries = report
        .pointer("/obligations/intent/objects")
        .and_then(Value::as_array)
        .ok_or("no intent report")?;
    let row = entries
        .iter()
        .find(|r| r.get("objectType") == Some(&json!(object_type)))
        .ok_or_else(|| format!("missing {object_type} row"))?;
    assert_eq!(row.get("status"), Some(&json!("unknown")));
    assert_eq!(row.get("modelDigests"), Some(&json!({})));
    row.get("preservation")
        .ok_or_else(|| format!("no preservation analysis for {object_type}").into())
}

fn evidence(source: &str) -> Result<Value> {
    let report = check_report(source)?;
    Ok(object_preservation(&report, CATALOG_ENTRY)?.clone())
}

pub(super) fn replace_once(source: &str, from: &str, to: &str) -> String {
    assert_eq!(source.matches(from).count(), 1, "expected one {from:?}");
    source.replacen(from, to, 1)
}

fn with_blank_code() -> String {
    let action = r#"
export const clearCode = Norn.action(catalog, {
  id: "clear_code",
  pins: { entry: CatalogEntry },
  decide: (ctx) => ({
    write: { entry: { code: "  " } },
  }),
})
export const editor = "#;
    let added = replace_once(CATALOG_TS, "export const editor = ", action);
    replace_once(&added, ", activateEntry]", ", activateEntry, clearCode]")
}

pub(super) fn assert_not_full_grade(report: &Value, law: &str) -> Result<()> {
    let goals = report
        .pointer("/obligations/goals")
        .and_then(Value::as_array)
        .ok_or("missing obligation goals")?;
    let law_goals: Vec<&Value> = goals
        .iter()
        .filter(|g| g.get("subject").and_then(Value::as_str) == Some(law))
        .collect();
    assert!(!law_goals.is_empty(), "missing goals for {law}");
    assert!(
        law_goals
            .iter()
            .all(|g| g.get("assessment").and_then(Value::as_str) == Some("unknown")),
        "unexpected goal assessment for {law}: {law_goals:?}"
    );
    let grades = report
        .pointer("/grades/grades")
        .and_then(Value::as_array)
        .ok_or("missing rule grades")?;
    let grade = grades
        .iter()
        .find(|g| g.get("member").and_then(Value::as_str) == Some(law))
        .ok_or_else(|| format!("missing grade for {law}"))?;
    assert_eq!(grade.get("grade"), Some(&json!("unknown")), "{grade}");
    assert_eq!(
        grade.get("evidenceKind"),
        Some(&json!("unknown")),
        "{grade}"
    );
    assert!(
        grade.get("evidenceDigest").is_some_and(Value::is_null),
        "{grade}"
    );
    assert!(grade.get("modelDigest").is_none(), "{grade}");
    assert_eq!(
        grade.get("meetsProofPolicy"),
        Some(&json!(false)),
        "{grade}"
    );
    Ok(())
}

fn identities(source: &str, writers: &[&str], category_ok: bool, code_ok: bool) -> Result<()> {
    let report = check_report(source)?;
    for (row, law, actions, proved) in [
        (
            CLASSIFICATION,
            IDENTITY_PRESENT,
            CLASSIFICATION_WRITERS.as_slice(),
            category_ok,
        ),
        (CATALOG_ENTRY, CODE_PRESENT, writers, code_ok),
        (CATALOG_ENTRY, INVENTORY_MATCHES_KIND, writers, true),
    ] {
        if row == CLASSIFICATION && proved {
            super::classification::assert_classification_proved(&report, actions)?;
            continue;
        }
        let rules = object_preservation(&report, row)?;
        let entry = rules
            .get(law)
            .ok_or_else(|| format!("no {law} in {rules}"))?;
        check_entry(entry, actions, proved)?;
        assert_not_full_grade(&report, law)?;
    }
    Ok(())
}

fn digest(rules: &Value, rule: &str, count: usize) -> Result<String> {
    let entry = rules
        .get(format!("catalog.catalog_entry.{rule}"))
        .ok_or_else(|| format!("no {rule} in {rules}"))?;
    let mut writers = ENTRY_WRITERS.to_vec();
    if count == 3 {
        writers.push("catalog.schedule");
    }
    assert_eq!(writers.len(), count);
    check_entry(entry, &writers, true)?.ok_or_else(|| "no evidence digest".into())
}

const GUARDED: &str = r#"ctx.entry.entry_kind === "digital" ? 0 : ctx.input.days"#;
const UNGUARDED: &str = "ctx.input.days";

#[test]
fn editable_catalog_rechecks_every_writer_when_a_local_workflow_changes() -> Result<()> {
    let original = evidence(CATALOG_TS)?;
    let baseline = digest(&original, "inventory_matches_kind", 2)?;
    let changed = evidence(&with_delivery(GUARDED))?;
    assert_ne!(baseline, digest(&changed, "inventory_matches_kind", 3)?);
    digest(&changed, "digital_delivery", 3)?;
    let broken = evidence(&with_delivery(UNGUARDED))?;
    digest(&broken, "inventory_matches_kind", 3)?;
    let failed = broken
        .get("catalog.catalog_entry.digital_delivery")
        .ok_or("delivery rule")?;
    assert_eq!(failed.get("status"), Some(&json!("unknown")));
    assert!(failed.get("digest").is_none());
    assert!(failed.get("writerCertificates").is_none());
    Ok(())
}

#[test]
fn delivery_changes_share_catalog_identity_and_refuse_invalid_proposals() -> Result<()> {
    let clerk = json!({"userId":"c1","roles":["catalog_editor"]});
    let viewer = json!({"userId":"v1","roles":["viewer"]});
    for (assignment, guarded) in [(GUARDED, true), (UNGUARDED, false)] {
        let mut steps = seed_steps(&clerk);
        let revise = |actor: &Value, id: &str, key: &str, expect: Value| {
            call(
                actor,
                "schedule",
                key,
                &json!({"entry":id}),
                &json!({"days":4}),
                &expect,
            )
        };
        let delivery = if guarded {
            json!({"assertReceipt":true})
        } else {
            json!({"refusalCode":"catalog.catalog_entry.digital_delivery"})
        };
        steps.extend([
            revise(
                &viewer,
                "item-service",
                "unauthorized",
                json!({"refusalCode":"action.permission_denied"}),
            ),
            revise(
                &clerk,
                "item-service",
                "revise-service",
                json!({"assertReceipt":true}),
            ),
            revise(
                &clerk,
                "item-service",
                "revise-service",
                json!({"replayed":true}),
            ),
            get(
                &clerk,
                "CatalogEntry",
                "item-service",
                &json!({"version":2,"fields":{"handling_days":4,"code":"SVC-01"}}),
            ),
            revise(&clerk, "item-download", "revise-download", delivery),
            get(
                &clerk,
                "CatalogEntry",
                "item-download",
                &json!({"fields":{"handling_days":0,"code":"DL-01"}}),
            ),
        ]);
        run_catalog(&with_delivery(assignment), &steps)?;
    }
    Ok(())
}

#[test]
fn inherited_identity_checks_distinguish_complete_and_conditional_writers() -> Result<()> {
    identities(CATALOG_TS, &ENTRY_WRITERS, true, true)
}

#[test]
fn removing_identity_guards_invalidates_only_affected_preservation_proof() -> Result<()> {
    for (from, to, identity_ok, code_ok) in [
        (
            CATEGORY_GUARD,
            "E.len(E.trim(ctx.input.scheme)) === 0",
            false,
            true,
        ),
        (
            CATEGORY_GUARD,
            "E.len(E.trim(ctx.input.code)) === 0",
            false,
            true,
        ),
        (
            ENTRY_GUARD,
            "E.len(E.trim(ctx.input.unit_code)) === 0",
            true,
            false,
        ),
    ] {
        let mutated = replace_once(CATALOG_TS, from, to);
        identities(&mutated, &ENTRY_WRITERS, identity_ok, code_ok)?;
    }
    Ok(())
}

#[test]
fn local_action_writing_blank_code_invalidates_only_code_present_proof() -> Result<()> {
    identities(&with_blank_code(), &ENTRY_WRITERS_WITH_CLEAR, true, false)
}
