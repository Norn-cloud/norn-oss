use std::error::Error;

use serde_json::{Value, json};

use super::{CATALOG_TS, TempWorkspace, call, get, run_catalog, seed_steps};
use crate::{CheckArgs, run_check_args};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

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

fn evidence(source: &str) -> Result<Value> {
    let ws = TempWorkspace::new("catalog-evidence")?;
    let mut args = CheckArgs::default();
    args.output.format = crate::check_render::CheckFormat::Json;
    args.source_input.source = Some(ws.write("catalog.ts", source)?);
    args.artifact_input.foundation.foundation = true;
    args.scope.org = Some("org_demo".into());
    args.scope.env = Some("dev".into());
    let out = run_check_args(&args);
    assert_eq!(out.exit_code, 0, "{} {}", out.stdout, out.stderr);
    let report: Value = serde_json::from_str(&out.stdout)?;
    let entries = report
        .pointer("/obligations/intent/objects")
        .and_then(Value::as_array)
        .ok_or("no intent report")?;
    let row = entries
        .iter()
        .find(|r| r.get("objectType") == Some(&json!("catalog.CatalogEntry")))
        .ok_or("missing catalog row")?;
    assert_eq!(row.get("status"), Some(&json!("unknown")));
    assert_eq!(row.get("modelDigests"), Some(&json!({})));
    Ok(row
        .get("preservation")
        .ok_or("no preservation analysis")?
        .clone())
}

fn digest<'a>(rules: &'a Value, rule: &str, count: usize) -> Result<&'a str> {
    let entry = rules
        .get(format!("catalog.catalog_entry.{rule}"))
        .ok_or_else(|| format!("no {rule} in {rules}"))?;
    assert_eq!(
        entry.get("status"),
        Some(&json!("checked-implication")),
        "{entry}"
    );
    assert_eq!(entry.get("reachability"), Some(&json!("unknown")));
    let certificates = entry
        .get("writerCertificates")
        .and_then(Value::as_object)
        .ok_or("certificates")?;
    assert_eq!(certificates.len(), count);
    assert!(certificates.contains_key("catalog.create_entry"));
    assert!(certificates.contains_key("catalog.activate_entry"));
    if count == 3 {
        assert!(certificates.contains_key("catalog.schedule"));
    }
    entry
        .get("digest")
        .and_then(Value::as_str)
        .ok_or_else(|| "no evidence digest".into())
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
