#![doc = " JSON ABI entry points for `LAW-HONESTY-1` and `RED-TEAM-1`."]

use std::collections::{BTreeMap, BTreeSet};

use crate::checker::{AbiError, TenantInput, envelopes_or_invalid, parse_array};
use norn_checker::TenantLayer;
use norn_ir::PropertyTypeName;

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

#[doc = " LAW-HONESTY-1: classify every law artifact in `artifacts_json` with honest"]
#[doc = " runtime enforcement (`enforced` vs `declared-only`) and Ring-0 proof status."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = ""]
#[doc = " Invalid JSON or undecodable artifact envelopes."]
pub fn law_honesty_json(artifacts_json: &str) -> Result<String, AbiError> {
    law_honesty_with_context_json(artifacts_json, "null")
}

#[doc = " LAW-HONESTY-1 with full checker context (`base`, `registry`, `tenant`) and"]
#[doc = " Ring-0 proof discharge (`prove_artifact_set_with_tenant`)."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = ""]
#[doc = " Invalid JSON or undecodable artifact envelopes."]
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

#[doc = " RED-TEAM-1: execute terminating `norn-datalog` scope-confinement, external"]
#[doc = " settlement receipt-binding, recursive lifecycle `SoD`, unconstrained-write,"]
#[doc = " and rogue blast-radius checks over `artifacts_json`."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = ""]
#[doc = " Invalid JSON or undecodable artifact envelopes."]
pub fn analyze_red_team_json(artifacts_json: &str) -> Result<String, AbiError> {
    analyze_red_team_with_context_json(artifacts_json, "null")
}

#[doc = " RED-TEAM-1: execute terminating `norn-datalog` red-team analysis over the"]
#[doc = " effective pool (`context.base` + `artifacts_json`, with candidates shadowing"]
#[doc = " installed base artifacts of the same `artifactId`)."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = ""]
#[doc = " Invalid JSON or undecodable artifact envelopes."]
pub fn analyze_red_team_with_context_json(
    artifacts_json: &str,
    context_json: &str,
) -> Result<String, AbiError> {
    let pool = effective_pool(artifacts_json, context_json)?;
    let report = norn_checker::red_team::analyze_red_team(&pool).to_json_value();
    Ok(crate::abi_json(report))
}

#[doc = " `context.base` plus `artifacts_json`, with candidates shadowing installed"]
#[doc = " base artifacts of the same `artifactId`."]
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

#[doc = " Infer the operational tier (`config`, `master` or `transactional`) of every"]
#[doc = " object type in `artifacts_json` and the optional `base` array in"]
#[doc = " `context_json`, and check the optional `seeds` declarations there"]
#[doc = " (`{source, pointer, objectType}`) against those tiers (`cardinality.*`)."]
#[doc = " Optional `desired` and `live` rows (`{objectType,key,fields}`) also produce"]
#[doc = " `valueRefusal` with a desired row index and reason on a value conflict."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = ""]
#[doc = " Invalid JSON, undecodable artifact envelopes, or malformed seed declarations."]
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
    Ok(crate::abi_json(report))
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

#[doc = " Compute exact transitive ripple effects between `before_json` and `after_json`"]
#[doc = " for the root `changed_ids_json` array using `norn_checker::ripple`."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = ""]
#[doc = " Invalid JSON, non-array inputs, or undecodable artifact envelopes."]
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
    Ok(crate::abi_json(report))
}

#[doc = " Look up a registered checker diagnostic code and return its metadata"]
#[doc = " (`code`, `tier`, `severity`, `message`, `since`, `fix`, `no_fix`) as JSON."]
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
    crate::abi_json(document)
}

const fn default_require_closed_world() -> bool {
    true
}

#[derive(Default, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct AnswerableWireRequest {
    #[serde(default)]
    object_types: Vec<String>,
    #[serde(default)]
    metrics: Vec<String>,
    #[serde(default)]
    dimensions: Vec<String>,
    #[serde(default)]
    equality_filters: Vec<String>,
    #[serde(default)]
    filter_dimensions: Vec<String>,
    #[serde(default = "default_require_closed_world")]
    require_closed_world: bool,
}

#[derive(Default, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct AnswerableContextInput {
    #[serde(default)]
    base: Vec<serde_json::Value>,
    #[serde(default)]
    registry: BTreeSet<PropertyTypeName>,
    #[serde(default)]
    scope: Option<norn_ir::ScopeRef>,
    #[serde(default)]
    tenant: Option<TenantInput>,
    #[serde(default)]
    metrics: Vec<norn_ir::MetricDefinition>,
    #[serde(default)]
    lcwa: norn_ir::v2::closure::LcwaPolicySpec,
    #[serde(default)]
    owa: Option<norn_ir::v2::owa::OwaClaimGraph>,
    #[doc = " Server-filled `PRIVACY-4` marking clearance from the authenticated"]
    #[doc = " session principal (never accepted from untrusted caller request input)."]
    #[serde(default)]
    caller_clearance: BTreeSet<String>,
    #[doc = " Optional server-supplied evaluation timestamp (epoch milliseconds) for"]
    #[doc = " connector watermark freshness checks."]
    #[serde(default)]
    now_ms: Option<u64>,
    #[doc = " Optional observed connector/slice watermarks (epoch milliseconds), keyed"]
    #[doc = " by `connector_id` first and falling back to `object_type`."]
    #[serde(default)]
    observed_watermarks_ms: BTreeMap<String, u64>,
}

fn resolve_explicit_answerable_scope(
    scope: Option<&norn_ir::ScopeRef>,
    tenant: Option<&TenantInput>,
) -> Result<Option<norn_ir::ScopeRef>, AbiError> {
    match (scope, tenant) {
        (Some(explicit), Some(tenant)) => {
            if explicit
                .tenant_id
                .as_deref()
                .is_some_and(|id| id != tenant.tenant_id)
            {
                return Err(AbiError::InvalidInput {
                    argument: "context",
                    detail: "context.scope.tenantId conflicts with context.tenant.tenantId"
                        .to_owned(),
                });
            }
            let mut merged = explicit.clone();
            if merged.tenant_id.is_none() {
                merged.tenant_id = Some(tenant.tenant_id.clone());
            }
            Ok(Some(merged))
        }
        (Some(explicit), None) => Ok(Some(explicit.clone())),
        (None, Some(tenant)) => Ok(Some(norn_ir::ScopeRef {
            tenant_id: Some(tenant.tenant_id.clone()),
            ..norn_ir::ScopeRef::default()
        })),
        (None, None) => Ok(None),
    }
}

fn merge_scope_dimension(
    slot: &mut Option<String>,
    incoming: Option<&str>,
    argument: &'static str,
    dimension: &str,
) -> Result<(), AbiError> {
    if let Some(value) = incoming {
        match slot {
            Some(existing) if existing != value => {
                return Err(AbiError::InvalidInput {
                    argument,
                    detail: format!(
                        "artifacts span incompatible {dimension} scopes ({existing:?} vs {value:?}); supply an explicit context.scope or context.tenant"
                    ),
                });
            }
            Some(_) => {}
            None => *slot = Some(value.to_owned()),
        }
    }
    Ok(())
}

fn resolve_dominating_scope(
    argument: &'static str,
    artifacts: &[norn_ir::ArtifactEnvelope],
) -> Result<norn_ir::ScopeRef, AbiError> {
    if artifacts.is_empty() {
        return Ok(norn_ir::ScopeRef::default());
    }
    let mut joined = norn_ir::ScopeRef::default();
    for artifact in artifacts {
        merge_scope_dimension(
            &mut joined.org_id,
            artifact.scope.org_id.as_deref(),
            argument,
            "orgId",
        )?;
        merge_scope_dimension(
            &mut joined.tenant_id,
            artifact.scope.tenant_id.as_deref(),
            argument,
            "tenantId",
        )?;
        merge_scope_dimension(
            &mut joined.workspace_id,
            artifact.scope.workspace_id.as_deref(),
            argument,
            "workspaceId",
        )?;
        merge_scope_dimension(
            &mut joined.environment_id,
            artifact.scope.environment_id.as_deref(),
            argument,
            "environmentId",
        )?;
        merge_scope_dimension(
            &mut joined.business_unit_id,
            artifact.scope.business_unit_id.as_deref(),
            argument,
            "businessUnitId",
        )?;
    }
    if artifacts.iter().any(|artifact| artifact.scope == joined) {
        Ok(joined)
    } else {
        Err(AbiError::InvalidInput {
            argument,
            detail: "artifacts span ambiguous scopes without a single consumer scope; supply an explicit context.scope or context.tenant"
                .to_owned(),
        })
    }
}

#[doc = " Pre-flight epistemic answerability grader (`norn_check_answerable`) over"]
#[doc = " `artifacts_json`, an untrusted caller `request_json` (without clearance),"]
#[doc = " and trusted server-side `context_json` (carrying `callerClearance`, LCWA,"]
#[doc = " OWA, registry, and metrics)."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = ""]
#[doc = " Invalid JSON, unknown request fields (including caller-supplied clearance),"]
#[doc = " undecodable artifact envelopes, or ambiguous/incompatible artifact scopes"]
#[doc = " without an explicit `context.scope` or `context.tenant`."]
pub fn check_answerable_json(
    artifacts_json: &str,
    request_json: &str,
    context_json: &str,
) -> Result<String, AbiError> {
    let wire_req: AnswerableWireRequest =
        serde_json::from_str(request_json).map_err(|error| AbiError::InvalidInput {
            argument: "request",
            detail: error.to_string(),
        })?;
    let context: AnswerableContextInput =
        serde_json::from_str::<Option<AnswerableContextInput>>(context_json)
            .map_err(|error| AbiError::InvalidInput {
                argument: "context",
                detail: error.to_string(),
            })?
            .unwrap_or_default();

    let artifacts = parse_array("artifacts", artifacts_json)?;
    let envelopes = envelopes_or_invalid("artifacts", &artifacts)?;
    let base_envelopes = envelopes_or_invalid("context.base", &context.base)?;
    let candidate_ids: BTreeSet<&str> = envelopes
        .iter()
        .map(|artifact| artifact.artifact_id.as_str())
        .collect();
    let filtered_base: Vec<_> = base_envelopes
        .into_iter()
        .filter(|artifact| !candidate_ids.contains(artifact.artifact_id.as_str()))
        .collect();

    let consumer_scope =
        match resolve_explicit_answerable_scope(context.scope.as_ref(), context.tenant.as_ref())? {
            Some(scope) => scope,
            None if !envelopes.is_empty() => resolve_dominating_scope("artifacts", &envelopes)?,
            None => resolve_dominating_scope("context.base", &filtered_base)?,
        };

    let catalog = norn_checker::entity_scopes::ScopedView::bound(
        &consumer_scope,
        &envelopes,
        &filtered_base,
        &context.registry,
    )
    .into_catalog();
    let req = norn_checker::AnswerabilityRequest {
        object_types: wire_req.object_types,
        metrics: wire_req.metrics,
        dimensions: wire_req.dimensions,
        equality_filters: wire_req.equality_filters,
        filter_dimensions: wire_req.filter_dimensions,
        require_closed_world: wire_req.require_closed_world,
        caller_clearance: context.caller_clearance,
    };
    let ctx = norn_checker::AnswerabilityContext {
        catalog: &catalog,
        metrics: &context.metrics,
        lcwa: &context.lcwa,
        owa: context.owa.as_ref(),
        now_ms: context.now_ms,
        observed_watermarks_ms: context.observed_watermarks_ms,
    };
    let report = norn_checker::check_answerable(&req, &ctx);
    Ok(crate::abi_json(report.to_json_value()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn scoped_entity(artifact_id: &str, scope: &Value, payload: &Value) -> Value {
        json!({
            "irVersion": "0.1",
            "artifactId": artifact_id,
            "kind": "entity",
            "namespace": "commerce",
            "name": artifact_id,
            "version": "0.1.0",
            "lifecycle": "draft",
            "scope": scope,
            "dependencies": [],
            "provenance": { "source": "authoring_sdk" },
            "payload": payload
        })
    }

    fn tenant_order_artifact(artifact_id: &str, tenant_id: &str) -> Value {
        scoped_entity(
            artifact_id,
            &json!({ "tenantId": tenant_id }),
            &json!({
                "entityVersion": "2.0",
                "objectType": {
                    "name": "commerce.Order",
                    "properties": [
                        { "id": "order_id", "type": { "kind": "text" } },
                        { "id": "customer_email", "type": { "kind": "text" }, "markings": ["pii.contact"] }
                    ]
                }
            }),
        )
    }

    #[test]
    fn check_answerable_resolves_tenant_candidate_over_unscoped_base() {
        let base_markings = scoped_entity(
            "commerce.markings.v2",
            &json!({}),
            &json!({
                "entityVersion": "2.0",
                "markings": [{
                    "id": "pii.contact", "label": "Contact PII", "severity": "high",
                    "category": "pii", "mask": { "kind": "redacted" }
                }]
            }),
        );
        let tenant_order = tenant_order_artifact("commerce.Order.tenant_a.v2", "tenant-a");

        let artifacts_json = json!([tenant_order]).to_string();
        let request_json = json!({
            "objectTypes": ["commerce.Order"],
            "dimensions": ["customer_email"],
            "requireClosedWorld": true
        })
        .to_string();
        let context_json = json!({
            "base": [base_markings]
        })
        .to_string();

        let raw = check_answerable_json(&artifacts_json, &request_json, &context_json)
            .expect("tenant candidate with unscoped base must resolve");
        let report: Value = serde_json::from_str(&raw).expect("valid report JSON");
        assert_eq!(report["answerable"], json!(false));
        let blockers = report["blockers"].as_array().expect("blockers array");
        assert!(
            blockers
                .iter()
                .all(|blocker| blocker["kind"] != json!("missing_object_type")),
            "tenant-scoped Order must not silently vanish: {blockers:?}"
        );
        assert!(
            blockers
                .iter()
                .any(|blocker| blocker["kind"] == json!("policy_marked_field")),
            "base markings must remain visible to tenant candidate: {blockers:?}"
        );
    }

    #[test]
    fn check_answerable_rejects_ambiguous_multi_tenant_candidates_without_explicit_scope() {
        let alpha_order = tenant_order_artifact("commerce.Order.alpha.v2", "tenant-alpha");
        let beta_order = tenant_order_artifact("commerce.Order.beta.v2", "tenant-beta");

        let artifacts_json = json!([alpha_order, beta_order]).to_string();
        let request_json = json!({
            "objectTypes": ["commerce.Order"],
            "requireClosedWorld": true
        })
        .to_string();

        let err = check_answerable_json(&artifacts_json, &request_json, "{}")
            .expect_err("incompatible tenant candidates must fail closed");
        assert!(matches!(
            err,
            AbiError::InvalidInput {
                argument: "artifacts",
                ..
            }
        ));

        let explicit_context = json!({
            "scope": { "tenantId": "tenant-alpha" }
        })
        .to_string();
        let raw = check_answerable_json(&artifacts_json, &request_json, &explicit_context)
            .expect("explicit scope disambiguates multi-tenant pool");
        let report: Value = serde_json::from_str(&raw).expect("valid report JSON");
        assert_eq!(report["answerable"], json!(true));
    }
}
