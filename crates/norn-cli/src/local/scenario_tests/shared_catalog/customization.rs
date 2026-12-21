use std::error::Error;

use serde_json::{Value, json};

use super::catalog_proof::{ENTRY_LAWS, assert_catalog_entry_partial, assert_catalog_entry_proved};
use super::classification::assert_classification_proved;
use super::{CATALOG_TS, TempWorkspace, call, get, run_catalog, seed_steps};
use crate::red_team::intent_tests::check_entry;
use crate::{CheckArgs, run_check_args_with_boundary};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

pub(super) const CLASSIFICATION: &str = "catalog.Classification";
pub(super) const CATALOG_ENTRY: &str = "catalog.CatalogEntry";
pub(super) const IDENTITY_PRESENT: &str = "catalog.classification.identity_present";
pub(super) const CODE_PRESENT: &str = "catalog.catalog_entry.code_present";
pub(super) const INVENTORY_MATCHES_KIND: &str = "catalog.catalog_entry.inventory_matches_kind";
const DIGITAL_DELIVERY: &str = "catalog.catalog_entry.digital_delivery";
const ENTRY_LAWS_WITH_DELIVERY: [&str; 3] =
    [CODE_PRESENT, DIGITAL_DELIVERY, INVENTORY_MATCHES_KIND];
pub(super) const CLASSIFICATION_WRITERS: [&str; 2] =
    ["catalog.create_category", "catalog.set_category_active"];
pub(super) const ENTRY_WRITERS: [&str; 2] = ["catalog.activate_entry", "catalog.create_entry"];
const ENTRY_WRITERS_WITH_SCHEDULE: [&str; 3] = [
    "catalog.activate_entry",
    "catalog.create_entry",
    "catalog.schedule",
];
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
    check_modules(&[("catalog.ts", source)])
}

pub(super) fn check_modules(files: &[(&str, &str)]) -> Result<Value> {
    check_outcome(files, 0)
}

pub(super) fn check_outcome(files: &[(&str, &str)], expected_exit: u8) -> Result<Value> {
    let ws = TempWorkspace::new("catalog-evidence")?;
    let source = if let [(name, text)] = files {
        ws.write(name, text)?
    } else {
        for &(name, text) in files {
            ws.write(name, text)?;
        }
        ws.path().to_path_buf()
    };
    let mut args = CheckArgs::default();
    args.output.format = crate::check_render::CheckFormat::Json;
    args.source_input.source = Some(source);
    args.artifact_input.foundation.foundation = true;
    args.scope.org = Some("org_demo".into());
    args.scope.env = Some("dev".into());
    let out = run_check_args_with_boundary(&args, None, Some(args.output_format())).output;
    assert_eq!(
        out.exit_code, expected_exit,
        "{} {}",
        out.stdout, out.stderr
    );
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
    if category_ok {
        assert_classification_proved(&report, &CLASSIFICATION_WRITERS)?;
    } else {
        let rules = object_preservation(&report, CLASSIFICATION)?;
        let entry = rules
            .get(IDENTITY_PRESENT)
            .ok_or_else(|| format!("no {IDENTITY_PRESENT} in {rules}"))?;
        assert!(check_entry(entry, &CLASSIFICATION_WRITERS, false)?.is_none());
        assert_not_full_grade(&report, IDENTITY_PRESENT)?;
    }
    if category_ok && code_ok {
        assert_catalog_entry_proved(&report, writers, &ENTRY_LAWS)?;
    } else {
        assert_catalog_entry_partial(
            &report,
            writers,
            &[(CODE_PRESENT, code_ok), (INVENTORY_MATCHES_KIND, true)],
        )?;
    }
    Ok(())
}

const GUARDED: &str = r#"ctx.entry.entry_kind === "digital" ? 0 : ctx.input.days"#;
const UNGUARDED: &str = "ctx.input.days";

#[test]
fn editable_catalog_rechecks_every_writer_when_a_local_workflow_changes() -> Result<()> {
    let original = check_report(CATALOG_TS)?;
    assert_classification_proved(&original, &CLASSIFICATION_WRITERS)?;
    let baseline = assert_catalog_entry_proved(&original, &ENTRY_WRITERS, &ENTRY_LAWS)?;

    let changed = check_report(&with_delivery(GUARDED))?;
    assert_classification_proved(&changed, &CLASSIFICATION_WRITERS)?;
    let guarded = assert_catalog_entry_proved(
        &changed,
        &ENTRY_WRITERS_WITH_SCHEDULE,
        &ENTRY_LAWS_WITH_DELIVERY,
    )?;
    for law in ENTRY_LAWS {
        assert_ne!(
            guarded.model_digests.get(law),
            baseline.model_digests.get(law),
            "{law}"
        );
    }

    let broken = check_report(&with_delivery(UNGUARDED))?;
    assert_classification_proved(&broken, &CLASSIFICATION_WRITERS)?;
    assert_catalog_entry_partial(
        &broken,
        &ENTRY_WRITERS_WITH_SCHEDULE,
        &[
            (CODE_PRESENT, true),
            (DIGITAL_DELIVERY, false),
            (INVENTORY_MATCHES_KIND, true),
        ],
    )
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
fn inherited_identity_checks_prove_classification_and_entry_writers() -> Result<()> {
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
