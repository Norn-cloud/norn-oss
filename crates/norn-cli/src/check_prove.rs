//! Ring-1 proof discharge orchestration for `norn check` and `norn check --prove`.
//!
//! Runs Ring-0 pure-Rust proof discharge by default (via the context-aware
//! checker ABI), and when `--prove` is passed and `z3` is available on `PATH`,
//! also runs SMT translation-preservation proofs and Z3-driven agreement to
//! upgrade laws to `CheckedProof` / `Grade::Proved` without ever mutating
//! `CheckReceipt` or `receiptSha256`.

use std::collections::{BTreeMap, BTreeSet};

use norn_api::kernel_set::proof;
use norn_ir::verification::translation::TranslationStatus;
use norn_ir::{ArtifactEnvelope, ExtensionNamespace, PropertyTypeName};
use serde::Deserialize;
use serde_json::Value;

use crate::explain_support::LawHonestyEntry;

struct Z3AgreementSolver;

impl proof::Solver for Z3AgreementSolver {
    fn run(&mut self, script: &str) -> Result<String, String> {
        crate::verify::z3_script(script)
    }
}

const Z3_UNAVAILABLE_NOTE: &str = "z3 not found on PATH; ran Ring-0 pure-Rust proof discharge only";

fn attach_z3_status(grades: &mut Option<Value>, available: bool) {
    if let Some(Value::Object(map)) = grades {
        map.insert("z3Available".to_owned(), Value::Bool(available));
        if !available {
            map.insert(
                "z3Note".to_owned(),
                Value::String(Z3_UNAVAILABLE_NOTE.to_owned()),
            );
        }
    }
}

/// Whether the caller needs `LAW-HONESTY-1` output alongside `GRADE-1`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HonestyOutput {
    Include,
    Skip,
}

/// Load the `GRADE-1` sidecar and `LAW-HONESTY-1` entries for a `norn check`
/// report, applying full context (`base`, `registry`, `tenant`), Ring-0 proof
/// discharge, and optional external Z3 `--prove` upgrades.
pub(crate) fn load_grades_and_honesty(
    artifacts_json: &str,
    context_json: &str,
    report_json: &str,
    prove: bool,
    honesty_output: HonestyOutput,
) -> (Option<Value>, Option<Vec<LawHonestyEntry>>) {
    let need_honesty = honesty_output == HonestyOutput::Include;
    let has_z3 = prove && crate::verify::z3_available();
    let load_honesty = || {
        need_honesty
            .then(|| {
                crate::explain_support::load_candidate_law_honesty_with_context(
                    artifacts_json,
                    context_json,
                )
            })
            .flatten()
    };
    if !has_z3 {
        let mut grades =
            crate::check_grades::load_with_context(artifacts_json, context_json, report_json);
        if prove {
            attach_z3_status(&mut grades, false);
        }
        return (grades, load_honesty());
    }

    if let Some((mut grades, honesty)) =
        load_with_z3(artifacts_json, context_json, report_json, need_honesty)
    {
        attach_z3_status(&mut grades, true);
        return (grades, honesty);
    }
    let grades = crate::check_grades::load_with_context(artifacts_json, context_json, report_json);
    (grades, load_honesty())
}

fn load_with_z3(
    artifacts_json: &str,
    context_json: &str,
    report_json: &str,
    need_honesty: bool,
) -> Option<(Option<Value>, Option<Vec<LawHonestyEntry>>)> {
    let report: Value = serde_json::from_str(report_json).ok()?;
    let admitted = report.get("admitted").and_then(Value::as_bool) == Some(true);
    let envelopes: Vec<ArtifactEnvelope> = serde_json::from_str(artifacts_json).ok()?;
    let parsed = parse_context_parts(context_json)?;
    let tenant = parsed.tenant.as_ref().map(|layer| proof::TenantLayer {
        tenant_id: &layer.tenant_id,
        namespace: &layer.namespace,
    });

    let mut solver = Z3AgreementSolver;
    let mut proof_report = if admitted {
        proof::prove_artifact_set_with_tenant(
            &envelopes,
            &parsed.base,
            &parsed.registry,
            tenant,
            Some(&mut solver),
        )
    } else {
        proof::ProofReport::default()
    };

    let mut conditional_notes: BTreeMap<(String, String), String> = BTreeMap::new();
    if admitted {
        upgrade_translation_proofs_with_z3(
            artifacts_json,
            &parsed.base_json,
            &parsed.registry,
            tenant,
            &envelopes,
            &mut proof_report,
            &mut conditional_notes,
        );
    }

    let honesty_entries = need_honesty.then(|| {
        proof::classify_law_honesty_with_evidence(&envelopes, &proof_report.laws)
            .into_iter()
            .map(|entry| {
                let note =
                    conditional_notes.remove(&(entry.artifact_id.clone(), entry.law_id.clone()));
                let reason = match (entry.reason, note) {
                    (Some(existing), Some(extra)) => Some(format!("{existing}; {extra}")),
                    (Some(existing), None) => Some(existing),
                    (None, Some(extra)) => Some(extra),
                    (None, None) => None,
                };
                LawHonestyEntry {
                    artifact_id: entry.artifact_id,
                    law_id: entry.law_id,
                    enforcement: entry.enforcement.as_str().to_owned(),
                    proof: entry.proof.as_str().to_owned(),
                    evidence_digest: entry.evidence_digest,
                    reason,
                    grade: None,
                }
            })
            .collect()
    });

    let grades_sidecar = build_sidecar_with_solver(
        &report,
        &envelopes,
        &parsed.base,
        &parsed.registry,
        &proof_report.evidence,
        admitted,
        &mut solver,
    );

    Some((grades_sidecar, honesty_entries))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct OwnedTenantLayer {
    tenant_id: String,
    namespace: ExtensionNamespace,
}

struct ParsedContext {
    base: Vec<ArtifactEnvelope>,
    base_json: String,
    registry: BTreeSet<PropertyTypeName>,
    tenant: Option<OwnedTenantLayer>,
}

fn parse_context_parts(context_json: &str) -> Option<ParsedContext> {
    let context: Value = serde_json::from_str(context_json).ok()?;
    let base_value = context
        .get("base")
        .cloned()
        .unwrap_or_else(|| Value::Array(Vec::new()));
    let base_json = serde_json::to_string(&base_value).ok()?;
    let base: Vec<ArtifactEnvelope> = serde_json::from_value(base_value).ok()?;
    let registry: BTreeSet<PropertyTypeName> = context
        .get("registry")
        .cloned()
        .and_then(|value| serde_json::from_value(value).ok())
        .unwrap_or_default();
    let tenant = match context.get("tenant") {
        None | Some(Value::Null) => None,
        Some(value) => Some(serde_json::from_value::<OwnedTenantLayer>(value.clone()).ok()?),
    };
    Some(ParsedContext {
        base,
        base_json,
        registry,
        tenant,
    })
}

fn upgrade_translation_proofs_with_z3(
    artifacts_json: &str,
    base_json: &str,
    registry: &BTreeSet<PropertyTypeName>,
    tenant: Option<proof::TenantLayer<'_>>,
    envelopes: &[ArtifactEnvelope],
    proof_report: &mut proof::ProofReport,
    conditional_notes: &mut BTreeMap<(String, String), String>,
) {
    let Ok(batch) =
        proof::translation_with_tenant_diagnostics(artifacts_json, base_json, registry, tenant)
    else {
        return;
    };
    let challenge_sha = batch.challenge.sha256().to_owned();
    for (law_artifact_id, goal) in batch.goals {
        let Ok(queries) = goal else {
            continue;
        };
        let status = proof::classify(
            crate::verify::answer_smt(&queries.preservation),
            crate::verify::answer_smt(&queries.non_vacuity),
        );
        if let TranslationStatus::ProvedUnderAssumptions { assumptions, .. } = status
            && let Some(law_id) = law_id_for_artifact(envelopes, &law_artifact_id)
        {
            if assumptions.is_empty() {
                proof_report.record_law_proof(
                    &law_artifact_id,
                    &law_id,
                    proof::LawProofStatus::CheckedProof,
                    Some(challenge_sha.clone()),
                );
            } else {
                conditional_notes.insert(
                    (law_artifact_id, law_id),
                    format!(
                        "translation goal discharged conditionally under {} unverified assumption(s) (challenge {challenge_sha}); not promoted to unconditional CheckedProof",
                        assumptions.len(),
                    ),
                );
            }
        }
    }
}

fn law_id_for_artifact(envelopes: &[ArtifactEnvelope], artifact_id: &str) -> Option<String> {
    let artifact = envelopes
        .iter()
        .find(|item| item.artifact_id == artifact_id)?;
    let value = serde_json::to_value(artifact.payload.to_json_value()).ok()?;
    value.get("id").and_then(Value::as_str).map(str::to_owned)
}

fn build_sidecar_with_solver(
    report: &Value,
    envelopes: &[ArtifactEnvelope],
    base: &[ArtifactEnvelope],
    registry: &BTreeSet<PropertyTypeName>,
    evidence: &[proof::Evidence],
    admitted: bool,
    solver: &mut dyn proof::Solver,
) -> Option<Value> {
    let receipt = report.get("receiptSha256").and_then(Value::as_str)?;
    let raw_pins = report
        .pointer("/receipt/artifactSet/artifacts")
        .and_then(Value::as_array)?;
    let mut pins = Vec::with_capacity(raw_pins.len());
    for entry in raw_pins {
        let field = |key: &str| entry.get(key).and_then(Value::as_str).map(str::to_owned);
        pins.push(proof::ArtifactRef {
            artifact_id: field("artifactId")?,
            version: field("version")?,
            sha256: field("sha256")?,
        });
    }
    let grading =
        proof::grade_rules_with_solver(envelopes, base, registry, evidence, admitted, Some(solver));
    proof::sidecar(&grading, receipt, &pins).ok()
}

#[cfg(test)]
#[allow(clippy::expect_used, reason = "context parser unit test")]
mod tests {
    use norn_testkit::hegel::generators as gs;
    #[test]
    fn parse_context_parts_preserves_tenant_and_rejects_malformed() {
        crate::test_support::assert_hegel(32, |tc| {
            let tid = tc.draw(gs::from_regex("t_[a-z0-9]{1,12}").fullmatch(true));
            let ns = tc.draw(gs::from_regex("[a-z]{1,12}").fullmatch(true));
            let bad = tc.draw(gs::integers::<u16>());
            let valid = serde_json::json!({"base":[],"registry":[],"tenant":{"tenantId":tid,"namespace":ns}}).to_string();
            let got = super::parse_context_parts(&valid)
                .map(|c| c.tenant.map(|t| (t.tenant_id, t.namespace.0)));
            assert_eq!(got, Some(Some((tid, ns))));
            assert_eq!(
                super::parse_context_parts("null").map(|c| c.tenant.is_none()),
                Some(true)
            );
            assert!(super::parse_context_parts(&format!(r#"{{"tenant":{bad}}}"#)).is_none());
            assert!(
                super::parse_context_parts(&format!(r#"{{"tenant":{{"tenantId":"{bad}"}}}}"#))
                    .is_none()
            );
            Ok(())
        });
    }
}
