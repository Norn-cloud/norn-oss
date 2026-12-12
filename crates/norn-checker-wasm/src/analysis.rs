//! JSON ABI entry points for `LAW-HONESTY-1` and `RED-TEAM-1`.

use std::collections::BTreeSet;

use crate::checker::{AbiError, TenantInput, envelopes_or_invalid, parse_array};
use norn_checker::TenantLayer;
use norn_ir::PropertyTypeName;

/// Serde maps otherwise retain only the last occurrence of a business key.
fn decode_evidence<T: serde::de::DeserializeOwned>(input: &str) -> Result<T, String> {
    norn_ir::canonical::parse_json(input).map_err(|error| error.to_string())?;
    serde_json::from_str(input).map_err(|error| error.to_string())
}

/// Compare a reviewed probe without reading a cell or granting access.
///
/// # Errors
/// Returns an error for malformed probes or ambiguous identities.
pub fn compare_completeness_json(probe_json: &str) -> Result<String, String> {
    let probe = decode_evidence(probe_json)?;
    let report = norn_checker::completeness::compare(&probe)?;
    serde_json::to_string(&report).map_err(|error| error.to_string())
}

/// Compare all client surfaces with one independently recomputed reference.
///
/// # Errors
/// Reject malformed probes, duplicate client surfaces and invalid evidence.
pub fn compare_clients_json(input: &str) -> Result<String, String> {
    let comparison = decode_evidence(input)?;
    let result = norn_checker::completeness::compare_clients(&comparison)?;
    serde_json::to_string(&result).map_err(|error| error.to_string())
}

/// Compare one client report or a denied/untested surface against a reviewed reference.
///
/// # Errors
/// Returns an error if either input is malformed or the comparison cannot be encoded.
pub fn compare_client_json(reference_json: &str, exercise_json: &str) -> Result<String, AbiError> {
    let reference = decode_evidence(reference_json).map_err(|detail| AbiError::InvalidInput {
        argument: "reference",
        detail,
    })?;
    let exercise = decode_evidence(exercise_json).map_err(|detail| AbiError::InvalidInput {
        argument: "exercise",
        detail,
    })?;
    let result = norn_checker::completeness::compare_client(&reference, &exercise);
    serde_json::to_string(&result).map_err(|error| AbiError::Receipt(error.to_string()))
}

#[derive(Default, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ProofContextInput {
    #[serde(default)]
    pub(crate) base: Vec<serde_json::Value>,
    #[serde(default)]
    pub(crate) registry: BTreeSet<PropertyTypeName>,
    #[serde(default)]
    pub(crate) tenant: Option<TenantInput>,
}

pub(crate) fn parse_proof_context(context_json: &str) -> Result<ProofContextInput, AbiError> {
    serde_json::from_str::<Option<ProofContextInput>>(context_json)
        .map_err(|error| AbiError::InvalidInput {
            argument: "context",
            detail: error.to_string(),
        })
        .map(Option::unwrap_or_default)
}

/// LAW-HONESTY-1: classify every law artifact in `artifacts_json` with honest
/// runtime enforcement (`enforced` vs `declared-only`) and Ring-0 proof status.
///
/// # Errors
///
/// Invalid JSON or undecodable artifact envelopes.
pub fn law_honesty_json(artifacts_json: &str) -> Result<String, AbiError> {
    law_honesty_with_context_json(artifacts_json, "null")
}

/// LAW-HONESTY-1 with full checker context (`base`, `registry`, `tenant`) and
/// Ring-0 proof discharge (`prove_artifact_set_with_tenant`).
///
/// # Errors
///
/// Invalid JSON or undecodable artifact envelopes.
pub fn law_honesty_with_context_json(
    artifacts_json: &str,
    context_json: &str,
) -> Result<String, AbiError> {
    let artifacts = parse_array("artifacts", artifacts_json)?;
    let envelopes = envelopes_or_invalid("artifacts", &artifacts)?;
    let context = parse_proof_context(context_json)?;
    let base = envelopes_or_invalid("context.base", &context.base)?;
    let tenant = context.tenant.as_ref().map(|tenant| TenantLayer {
        tenant_id: &tenant.tenant_id,
        namespace: &tenant.namespace,
    });
    let proof = norn_checker::obligations::prove::prove_artifact_set_with_tenant(
        &envelopes,
        &base,
        &context.registry,
        tenant,
        None,
    );
    let statuses: Vec<serde_json::Value> =
        norn_checker::law_honesty::classify_law_honesty_with_evidence(&envelopes, &proof.laws)
            .iter()
            .map(norn_checker::law_honesty::LawReceiptEntry::to_json_value)
            .collect();
    serde_json::to_string(&statuses).map_err(|error| AbiError::Receipt(error.to_string()))
}

/// RED-TEAM-1: execute terminating `norn-datalog` scope-confinement, external
/// settlement receipt-binding, recursive lifecycle `SoD`, unconstrained-write,
/// and rogue blast-radius checks over `artifacts_json`.
///
/// # Errors
///
/// Invalid JSON or undecodable artifact envelopes.
pub fn analyze_red_team_json(artifacts_json: &str) -> Result<String, AbiError> {
    analyze_red_team_with_context_json(artifacts_json, "null")
}

/// RED-TEAM-1: execute terminating `norn-datalog` red-team analysis over the
/// effective pool (`context.base` + `artifacts_json`, with candidates shadowing
/// installed base artifacts of the same `artifactId`).
///
/// # Errors
///
/// Invalid JSON or undecodable artifact envelopes.
pub fn analyze_red_team_with_context_json(
    artifacts_json: &str,
    context_json: &str,
) -> Result<String, AbiError> {
    let pool = effective_pool(artifacts_json, context_json)?;
    let report = norn_checker::red_team::analyze_red_team(&pool).to_json_value();
    serde_json::to_string(&report).map_err(|error| AbiError::Receipt(error.to_string()))
}

/// `context.base` plus `artifacts_json`, with candidates shadowing installed
/// base artifacts of the same `artifactId`.
fn effective_pool(
    artifacts_json: &str,
    context_json: &str,
) -> Result<Vec<norn_ir::ArtifactEnvelope>, AbiError> {
    let artifacts = parse_array("artifacts", artifacts_json)?;
    let envelopes = envelopes_or_invalid("artifacts", &artifacts)?;
    let base_envelopes = parse_context_base(context_json)?;
    let mut pool: Vec<_> = {
        let candidate_ids: BTreeSet<&str> = envelopes
            .iter()
            .map(|artifact| artifact.artifact_id.as_str())
            .collect();
        base_envelopes
            .into_iter()
            .filter(|artifact| !BTreeSet::contains(&candidate_ids, artifact.artifact_id.as_str()))
            .collect()
    };
    pool.extend(envelopes);
    Ok(pool)
}

/// `#409`: the canonical `norn.data_path_lock/1` lockfile of the effective
/// pool (`context.base` + `artifacts_json`), pretty-printed with its digest.
///
/// # Errors
///
/// Invalid JSON, undecodable artifact envelopes, or a lockfile without a
/// canonical digest.
pub fn data_path_lock_json(artifacts_json: &str, context_json: &str) -> Result<String, AbiError> {
    let pool = effective_pool(artifacts_json, context_json)?;
    let lockfile = norn_checker::derive_data_path_lockfile(&pool)
        .to_json_value()
        .map_err(AbiError::Receipt)?;
    serde_json::to_string_pretty(&lockfile).map_err(|error| AbiError::Receipt(error.to_string()))
}

/// `#409`: compare a candidate lockfile against an independently approved
/// baseline lockfile; `requiresReview` is `true` on any widening, weakening or
/// undecided change.
///
/// # Errors
///
/// Either argument is not a well-formed, untampered `norn.data_path_lock/1`
/// lockfile.
pub fn data_path_delta_json(baseline_json: &str, candidate_json: &str) -> Result<String, AbiError> {
    let baseline = parse_lockfile("baseline", baseline_json)?;
    let candidate = parse_lockfile("candidate", candidate_json)?;
    let delta = norn_checker::diff_data_path_lockfiles(&baseline, &candidate).to_json_value();
    serde_json::to_string(&delta).map_err(|error| AbiError::Receipt(error.to_string()))
}

fn parse_lockfile(
    argument: &'static str,
    text: &str,
) -> Result<norn_checker::DataPathLockfile, AbiError> {
    let value: serde_json::Value =
        serde_json::from_str(text).map_err(|error| AbiError::InvalidInput {
            argument,
            detail: error.to_string(),
        })?;
    norn_checker::DataPathLockfile::from_json_value(&value)
        .map_err(|detail| AbiError::InvalidInput { argument, detail })
}

/// STRUCT-FP-1 / `#46`: run the unified 4-primitive structural checking engine
/// (`CanonicalNormalizer`, WL+Aroma `StructuralIndex`, `BoundaryProbe`, `RelationProver`)
/// across all artifact IR surfaces in `artifacts_json`.
///
/// # Errors
///
/// Invalid JSON or undecodable artifact envelopes.
pub fn analyze_structural_json(artifacts_json: &str) -> Result<String, AbiError> {
    analyze_structural_with_context_json(artifacts_json, "null")
}

/// Run structural analysis with the optional `base` array from the checker context.
///
/// # Errors
///
/// Invalid JSON or undecodable artifact envelopes.
pub fn analyze_structural_with_context_json(
    artifacts_json: &str,
    context_json: &str,
) -> Result<String, AbiError> {
    let artifacts = parse_array("artifacts", artifacts_json)?;
    let envelopes = envelopes_or_invalid("artifacts", &artifacts)?;
    let context = serde_json::from_str::<Option<StructuralContext>>(context_json)
        .map_err(|error| AbiError::InvalidInput {
            argument: "context",
            detail: error.to_string(),
        })?
        .unwrap_or_default();
    let base = envelopes_or_invalid("context.base", &context.base)?;
    let report =
        norn_checker::structural::analyze_structural_with_base(&envelopes, &base).to_json_value();
    serde_json::to_string(&report).map_err(|error| AbiError::Receipt(error.to_string()))
}

#[derive(Default, serde::Deserialize)]
struct StructuralContext {
    #[serde(default)]
    base: Vec<serde_json::Value>,
}

/// ONTOLOGY-LINT-1: run deterministic ontology lint and modeling-gap checks
/// (`NORN-GAP-001`..`NORN-GAP-003`, naming, duplicates, provenance, smells)
/// over `artifacts_json` against the optional `base` array in `context_json`.
///
/// # Errors
///
/// Invalid JSON or undecodable artifact envelopes.
pub fn analyze_ontology_lint_json(
    artifacts_json: &str,
    context_json: &str,
) -> Result<String, AbiError> {
    let artifacts = parse_array("artifacts", artifacts_json)?;
    let envelopes = envelopes_or_invalid("artifacts", &artifacts)?;
    let base_envelopes = parse_context_base(context_json)?;
    let coverage = norn_checker::mapping::collect_mapping_coverage(&envelopes, &base_envelopes);
    let findings = norn_checker::lint::lint_artifact_set(&norn_checker::lint::LintInput {
        artifacts: &envelopes,
        base: &base_envelopes,
        coverage: &coverage,
    });
    let diagnostics: Vec<serde_json::Value> = findings
        .iter()
        .map(norn_checker::Diagnostic::to_json)
        .collect();
    let report = serde_json::json!({
        "format": "norn-checker/ontology-lint@1",
        "count": findings.len(),
        "findings": diagnostics,
    });
    serde_json::to_string(&report).map_err(|error| AbiError::Receipt(error.to_string()))
}

/// Run deterministic Ring-0 capability-gated L1/L2 admission and strict domain
/// anchoring checks (`anchoring.*`) over `artifacts_json` against the optional
/// `base` array in `context_json`.
///
/// # Errors
///
/// Invalid JSON or undecodable artifact envelopes.
pub fn analyze_anchoring_json(
    artifacts_json: &str,
    context_json: &str,
) -> Result<String, AbiError> {
    let artifacts = parse_array("artifacts", artifacts_json)?;
    let envelopes = envelopes_or_invalid("artifacts", &artifacts)?;
    let base_envelopes = parse_context_base(context_json)?;
    let report =
        norn_checker::anchoring::analyze_anchoring(&envelopes, &base_envelopes).to_json_value();
    serde_json::to_string(&report).map_err(|error| AbiError::Receipt(error.to_string()))
}

#[derive(Default, serde::Deserialize)]
struct CardinalityContextInput {
    #[serde(default)]
    base: Vec<serde_json::Value>,
    #[serde(default)]
    seeds: Vec<SeedInput>,
    #[serde(default)]
    desired: Vec<RowInput>,
    #[serde(default)]
    live: Vec<RowInput>,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RowInput {
    object_type: String,
    key: String,
    fields: serde_json::Map<String, serde_json::Value>,
}

fn seed_values(rows: Vec<RowInput>) -> Vec<norn_checker::cardinality::SeedValues> {
    rows.into_iter()
        .map(|row| norn_checker::cardinality::SeedValues {
            object_type: row.object_type,
            key: row.key,
            fields: row.fields,
        })
        .collect()
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SeedInput {
    source: String,
    pointer: String,
    object_type: String,
}

/// Infer the operational tier (`config`, `master` or `transactional`) of every
/// object type in `artifacts_json` and the optional `base` array in
/// `context_json`, and check the optional `seeds` declarations there
/// (`{source, pointer, objectType}`) against those tiers (`cardinality.*`).
/// Optional `desired` and `live` rows (`{objectType,key,fields}`) also produce
/// `valueRefusal` with a desired row index and reason on a value conflict.
///
/// # Errors
///
/// Invalid JSON, undecodable artifact envelopes, or malformed seed declarations.
pub fn analyze_cardinality_json(
    artifacts_json: &str,
    context_json: &str,
) -> Result<String, AbiError> {
    use norn_checker::cardinality::{SeedDeclaration, analyze_cardinality_with_base};
    let context = serde_json::from_str::<Option<CardinalityContextInput>>(context_json)
        .map_err(|error| AbiError::InvalidInput {
            argument: "context",
            detail: error.to_string(),
        })?
        .unwrap_or_default();
    let artifacts = parse_array("artifacts", artifacts_json)?;
    let base_envelopes = envelopes_or_invalid("context.base", &context.base)?;
    let candidate_envelopes = envelopes_or_invalid("artifacts", &artifacts)?;
    let seeds: Vec<SeedDeclaration> = context
        .seeds
        .into_iter()
        .map(|seed| SeedDeclaration {
            source: seed.source,
            pointer: seed.pointer,
            object_type: seed.object_type,
        })
        .collect();
    let (cardinality, found) =
        analyze_cardinality_with_base(&candidate_envelopes, &base_envelopes, &seeds);
    let diagnostics: Vec<serde_json::Value> = found
        .iter()
        .map(norn_checker::Diagnostic::to_json)
        .collect();
    let mut report = serde_json::json!({
        "cardinality": cardinality.to_json_value(),
        "diagnostics": diagnostics,
    });
    if !context.desired.is_empty() {
        let mut pool = base_envelopes;
        pool.extend(candidate_envelopes);
        if let Err((index, reason)) = norn_checker::cardinality::check_seed_values(
            &pool,
            &seed_values(context.desired),
            &seed_values(context.live),
        ) && let Some(fields) = report.as_object_mut()
        {
            fields.insert(
                "valueRefusal".to_owned(),
                serde_json::json!({"index": index, "reason": reason}),
            );
        }
    }
    serde_json::to_string(&report).map_err(|error| AbiError::Receipt(error.to_string()))
}

fn parse_context_base(context_json: &str) -> Result<Vec<norn_ir::ArtifactEnvelope>, AbiError> {
    let value: serde_json::Value =
        serde_json::from_str(context_json).map_err(|error| AbiError::InvalidInput {
            argument: "context",
            detail: error.to_string(),
        })?;
    let Some(base) = value
        .as_object()
        .and_then(|map| map.get("base"))
        .and_then(serde_json::Value::as_array)
    else {
        return Ok(Vec::new());
    };
    envelopes_or_invalid("context.base", base)
}

/// Compute exact transitive ripple effects between `before_json` and `after_json`
/// for the root `changed_ids_json` array using `norn_checker::ripple`.
///
/// # Errors
///
/// Invalid JSON, non-array inputs, or undecodable artifact envelopes.
pub fn ripple_effects_json(
    before_json: &str,
    after_json: &str,
    changed_ids_json: &str,
) -> Result<String, AbiError> {
    let before_values = parse_array("before", before_json)?;
    let before = envelopes_or_invalid("before", &before_values)?;
    let after_values = parse_array("after", after_json)?;
    let after = envelopes_or_invalid("after", &after_values)?;
    let changed_ids: Vec<String> =
        serde_json::from_str(changed_ids_json).map_err(|error| AbiError::InvalidInput {
            argument: "changedIds",
            detail: error.to_string(),
        })?;
    let report =
        norn_checker::ripple::compute_ripple_effects(&before, &after, &changed_ids).to_json_value();
    serde_json::to_string(&report).map_err(|error| AbiError::Receipt(error.to_string()))
}

/// Look up a registered checker diagnostic code and return its metadata
/// (`code`, `tier`, `severity`, `message`, `since`, `fix`, `no_fix`) as JSON.
#[must_use]
pub fn explain_code_json(code: &str) -> String {
    let document = match norn_checker::codes::lookup(code) {
        Some(entry) => serde_json::json!({
            "format": "norn/explain-diagnostic@1",
            "found": true,
            "code": entry.code,
            "tier": entry.tier.as_str(),
            "severity": norn_checker::codes::severity_str(&entry.severity),
            "message": entry.message,
            "since": entry.since,
            "fix": entry.fix,
            "no_fix": entry.no_fix,
        }),
        None => serde_json::json!({
            "format": "norn/explain-diagnostic@1",
            "found": false,
            "code": code,
            "error": format!("unknown diagnostic code `{code}`"),
        }),
    };
    document.to_string()
}
