use std::error::Error;

use serde_json::{Value, json};

use super::classification::{assert_sha256, object_row, str_at};
use super::customization::{
    assert_not_full_grade, check_report, object_preservation, replace_once,
};
use crate::red_team::intent_tests::{check_entry, compiled_input};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

const CASH_DESK_TS: &str =
    include_str!("../../../../../../apps/studio/packs/app-cash-count/src/cash-desk.norn.ts");
const COUNT_VARIANCE: &str = "treasury.CountVariance";
const CASH_CONSERVED: &str = "treasury.count_variance.cash_conserved";
const RECONCILE: &str = "treasury.reconcile_count";
const WRITERS: [&str; 1] = [RECONCILE];
const FIELDS: [&str; 3] = [
    "counted_amount",
    "expected_amount_snapshot",
    "variance_amount",
];
const PEERS: [[&str; 2]; 2] = [["account", "expected_balance"], ["count", "counted_amount"]];
const FORBIDDEN: [&str; 6] = [
    "witness",
    "fuelWitness",
    "samples",
    "scenario",
    "linkedFields",
    "pinnedRecord",
];
const HIDDEN: [&str; 4] = [
    "blind_count",
    "model_witness",
    "fuelWitness",
    "count_outcome_release",
];

fn assert_no_witness_or_sensitive(row: &Value, analysis: &Value, entry: &Value) {
    for value in [analysis, entry] {
        assert!(FORBIDDEN.iter().all(|k| value.get(*k).is_none()), "{value}");
    }
    for key in ["suggestion", "witnessedWriters", "writerCertificates"] {
        assert!(analysis.get(key).is_none(), "{key} in {analysis}");
    }
    let rendered = row.to_string();
    assert!(HIDDEN.iter().all(|h| !rendered.contains(*h)), "{rendered}");
    assert!(
        !rendered.to_ascii_lowercase().contains("sample"),
        "{rendered}"
    );
}

fn check_variance(report: &Value, proved: bool) -> Result<()> {
    assert_eq!(
        report.pointer("/obligations/intent/records"),
        Some(&json!([]))
    );
    let coverage = report
        .pointer("/obligations/intent/coverage/applications")
        .ok_or("coverage")?;
    let unproved = coverage
        .get("unproved")
        .and_then(Value::as_u64)
        .ok_or("unproved count")?;
    let conditional = coverage
        .get("conditionalPreservation")
        .and_then(Value::as_u64)
        .ok_or("conditional count")?;
    assert!(unproved > 0 && conditional <= unproved, "{coverage}");
    if proved {
        assert!(conditional > 0, "{coverage}");
    }
    let row = object_row(report, COUNT_VARIANCE)?;
    assert_eq!(row.get("laws"), Some(&json!([CASH_CONSERVED])), "{row}");
    assert_eq!(row.get("writers"), Some(&json!(WRITERS)), "{row}");
    assert_eq!(row.get("boundaries"), Some(&json!([])), "{row}");
    assert_eq!(row.get("inheritedLaws"), Some(&json!({})), "{row}");
    let analysis = row
        .get("analysis")
        .ok_or("missing CountVariance analysis")?;
    assert!(
        str_at(analysis, "/reason").is_some_and(|why| !why.is_empty()),
        "{analysis}"
    );
    let preservation = object_preservation(report, COUNT_VARIANCE)?
        .as_object()
        .ok_or("missing CountVariance preservation map")?;
    assert_eq!(preservation.len(), 1, "{preservation:?}");
    let entry = preservation.get(CASH_CONSERVED).ok_or(CASH_CONSERVED)?;
    assert_eq!(str_at(entry, "/reachability"), Some("unknown"), "{entry}");
    assert_no_witness_or_sensitive(row, analysis, entry);
    let digest = check_entry(entry, &WRITERS, proved)?;
    if proved {
        assert_sha256(&digest.ok_or("missing preservation digest")?);
        let cert = entry
            .pointer("/writerCertificates/treasury.reconcile_count")
            .ok_or("missing reconcile_count certificate")?;
        assert_sha256(str_at(cert, "/certificate").ok_or("missing writer certificate")?);
        assert!(cert.get("aliasCases").is_none(), "{cert}");
        assert_eq!(cert.get("checkedFields"), Some(&json!(FIELDS)), "{cert}");
        assert_eq!(cert.get("bindings"), Some(&json!(["variance"])), "{cert}");
        assert_eq!(cert.get("peerReads"), Some(&json!(PEERS)), "{cert}");
    } else {
        assert!(digest.is_none(), "{entry}");
        let reason = str_at(entry, "/reason").ok_or("missing preservation failure reason")?;
        assert!(
            reason.starts_with(RECONCILE)
                && reason.contains(CASH_CONSERVED)
                && reason.contains("does not hold on every input and prior row"),
            "{reason}"
        );
    }
    Ok(())
}

#[test]
fn cash_count_variance_proves_conditional_preservation_without_full_grade() -> Result<()> {
    let report = check_report(CASH_DESK_TS)?;
    assert_eq!(report.get("admitted"), Some(&json!(true)), "{report}");
    check_variance(&report, true)?;
    assert_not_full_grade(&report, CASH_CONSERVED)
}

#[test]
fn reversed_cash_variance_fails_both_confidentiality_and_preservation() -> Result<()> {
    let mutated = replace_once(
        CASH_DESK_TS,
        "variance_amount: variance,",
        "variance_amount: E.sub(ctx.account.expected_balance, ctx.count.counted_amount),",
    );
    let (candidates, ctx) = compiled_input(&mutated)?;
    let report: Value = serde_json::from_str(
        &norn_checker_wasm::check_artifact_set_with_obligations_json(&candidates, &ctx)?,
    )?;
    assert_eq!(report.get("admitted"), Some(&json!(false)), "{report}");
    let diagnostics = report
        .pointer("/diagnostics/diagnostics")
        .and_then(Value::as_array)
        .ok_or("missing confidentiality refusal")?;
    assert!(
        diagnostics.iter().any(|d| str_at(d, "/artifactId")
            == Some("treasury.reconcile_count.action")
            && str_at(d, "/code") == Some("v2.ifc.flow")
            && str_at(d, "/message").is_some_and(|msg| msg.contains(CASH_CONSERVED))),
        "{diagnostics:?}"
    );
    let obligations: Value = serde_json::from_str(&norn_checker_wasm::analyze_obligations_json(
        &candidates,
        &ctx,
    )?)?;
    check_variance(&json!({"obligations":obligations}), false)
}
