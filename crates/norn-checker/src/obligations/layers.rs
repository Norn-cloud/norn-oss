//! Multi-layer base stratification, tenant-aware challenge helpers, and law-scoped
//! read-only induction for `obligations`.

use std::collections::{BTreeMap, BTreeSet};

use norn_datalog::graph::Budget;
use norn_ir::{
    ArtifactEnvelope, ArtifactKind, DiagnosticSeverity, EntityRoot, PropertyTypeName,
    ResourceLimitProfile,
};
use serde_json::{Value, json};

use crate::entity_artifacts::{Decoded, decode_v2};
use crate::{EntityArtifactSetContext, TenantLayer, check_artifact_set_with_receipt};

use super::{
    ApprovedContract, Challenge, ChallengeError, DefinitionSource, GENERATOR_PROFILE,
    RetainedLayer, RetainedLayers, admit_with_authority, exact_artifact_digest, finish_challenge,
    induction, preflight_goal_bytes, translation,
};

/// Maximum goal budget for read-only law-scoped explanations.
const EXPLAIN_GOAL_BUDGET: usize = 65_536;

/// Returns `true` when `artifact` is an `EntityIR` v2 object-type extension.
fn is_v2_extension(artifact: &ArtifactEnvelope) -> bool {
    artifact.kind() == ArtifactKind::Entity
        && matches!(decode_v2(artifact), Decoded::Root(root) if matches!(*root, EntityRoot::V2Extension(_)))
}

fn depends_on_any(artifact: &ArtifactEnvelope, ids: &BTreeSet<&str>) -> bool {
    artifact
        .dependencies
        .iter()
        .any(|dep| ids.contains(dep.artifact_id.as_str()))
}

fn is_blocked_owned(
    artifact: &ArtifactEnvelope,
    pending_ids: &BTreeSet<String>,
    admitted: &BTreeSet<String>,
) -> bool {
    artifact
        .dependencies
        .iter()
        .any(|dep| pending_ids.contains(&dep.artifact_id) && !admitted.contains(&dep.artifact_id))
}

fn has_error_diagnostic(diagnostics: &[crate::Diagnostic]) -> bool {
    diagnostics
        .iter()
        .any(|diag| diag.severity == DiagnosticSeverity::Error)
}

fn matches_law_filter(artifact: &ArtifactEnvelope, only_laws: Option<&BTreeSet<String>>) -> bool {
    artifact.kind() == ArtifactKind::Law
        && only_laws.is_none_or(|allowed| allowed.contains(&artifact.artifact_id))
}

/// Partition `base` into ordered strata where stratum 0 holds non-extension
/// definitions and later strata hold `V2Extension` artifacts (plus any dependent
/// artifacts) ordered cleanly by dependencies.
fn partition_by_dependencies(base: &[ArtifactEnvelope]) -> Vec<Vec<ArtifactEnvelope>> {
    let ext_ids: BTreeSet<&str> = base
        .iter()
        .filter(|artifact| is_v2_extension(artifact))
        .map(|artifact| artifact.artifact_id.as_str())
        .collect();
    if ext_ids.is_empty() {
        return if base.is_empty() {
            Vec::new()
        } else {
            vec![base.to_vec()]
        };
    }

    let mut stratum0 = Vec::new();
    let mut pending: Vec<&ArtifactEnvelope> = Vec::new();
    for artifact in base {
        if is_v2_extension(artifact) || depends_on_any(artifact, &ext_ids) {
            pending.push(artifact);
        } else {
            stratum0.push(artifact.clone());
        }
    }

    let mut strata = Vec::new();
    let mut admitted_ids: BTreeSet<String> = stratum0
        .iter()
        .map(|artifact| artifact.artifact_id.clone())
        .collect();
    if !stratum0.is_empty() {
        strata.push(stratum0);
    }

    let pending_ids: BTreeSet<String> = pending
        .iter()
        .map(|artifact| artifact.artifact_id.clone())
        .collect();
    while !pending.is_empty() {
        let mut ready = Vec::new();
        let mut rest = Vec::new();
        for artifact in pending {
            if is_blocked_owned(artifact, &pending_ids, &admitted_ids) {
                rest.push(artifact);
            } else {
                ready.push(artifact);
            }
        }
        if ready.is_empty() {
            ready = rest;
            rest = Vec::new();
        }
        for artifact in &ready {
            admitted_ids.insert(artifact.artifact_id.clone());
        }
        strata.push(ready.into_iter().cloned().collect());
        pending = rest;
    }
    strata
}

/// Fallback stratification for bases where non-extension laws/actions/rules read
/// properties introduced by a `V2Extension` without listing that extension as an
/// explicit dependency: stratum 0 = entity/pack/setting roots, middle strata =
/// `V2Extension`s ordered by dependencies, final stratum = behavioral artifacts.
fn partition_by_kind_strata(base: &[ArtifactEnvelope]) -> Vec<Vec<ArtifactEnvelope>> {
    let mut base_entities = Vec::new();
    let mut extensions = Vec::new();
    let mut behavioral = Vec::new();
    for artifact in base {
        if is_v2_extension(artifact) {
            extensions.push(artifact.clone());
        } else if matches!(
            artifact.kind(),
            ArtifactKind::Entity | ArtifactKind::BusinessPack | ArtifactKind::Setting
        ) {
            base_entities.push(artifact.clone());
        } else {
            behavioral.push(artifact.clone());
        }
    }
    let mut strata = Vec::new();
    if !base_entities.is_empty() {
        strata.push(base_entities);
    }
    if !extensions.is_empty() {
        let mut pending: Vec<ArtifactEnvelope> = extensions;
        let mut admitted: BTreeSet<String> = strata
            .iter()
            .flatten()
            .map(|artifact| artifact.artifact_id.clone())
            .collect();
        let all_pending_ids: BTreeSet<String> = pending
            .iter()
            .map(|artifact| artifact.artifact_id.clone())
            .collect();
        while !pending.is_empty() {
            let mut ready = Vec::new();
            let mut rest = Vec::new();
            for artifact in pending {
                if is_blocked_owned(&artifact, &all_pending_ids, &admitted) {
                    rest.push(artifact);
                } else {
                    ready.push(artifact);
                }
            }
            if ready.is_empty() {
                ready = rest;
                rest = Vec::new();
            }
            for artifact in &ready {
                admitted.insert(artifact.artifact_id.clone());
            }
            strata.push(ready);
            pending = rest;
        }
    }
    if !behavioral.is_empty() {
        strata.push(behavioral);
    }
    strata
}

/// Admit each ordered stratum in `strata` and verify the full retained stack via
/// [`RetainedLayers::verify`].
fn verify_strata(
    strata: &[Vec<ArtifactEnvelope>],
    registry: &BTreeSet<PropertyTypeName>,
) -> Result<RetainedLayers, ChallengeError> {
    if strata.is_empty() || strata.len() > 64 {
        return Err(ChallengeError::Limit);
    }
    let limits = ResourceLimitProfile::norn_limits_v1();
    let mut accumulated: Vec<ArtifactEnvelope> = Vec::new();
    let mut built: Vec<(DefinitionSource, String, String)> = Vec::with_capacity(strata.len());

    for stratum in strata {
        let stratum_json =
            serde_json::to_string(stratum).map_err(|_error| ChallengeError::Closure)?;
        let base_json =
            serde_json::to_string(&accumulated).map_err(|_error| ChallengeError::Closure)?;
        let source = DefinitionSource::parse(&stratum_json, &base_json)?;
        let receipt_sources =
            crate::receipt::ReceiptSources::new(&source.receipt_sources, &source.base_sources)
                .map_err(|_error| ChallengeError::NotAdmitted)?;
        let context = EntityArtifactSetContext {
            registry,
            base: &accumulated,
            tenant: None,
        };
        let checked = check_artifact_set_with_receipt(&receipt_sources, &context, &limits)
            .map_err(|_error| ChallengeError::NotAdmitted)?;
        if !checked.receipt.admitted || has_error_diagnostic(&checked.diagnostics) {
            return Err(ChallengeError::NotAdmitted);
        }
        let receipt_bytes = checked
            .receipt
            .canonical_json()
            .map_err(|_error| ChallengeError::Closure)?;
        let receipt_json =
            String::from_utf8(receipt_bytes).map_err(|_error| ChallengeError::Closure)?;
        let receipt_sha256 = checked
            .receipt
            .content_sha256()
            .map_err(|_error| ChallengeError::Closure)?;
        accumulated.extend(stratum.iter().cloned());
        built.push((source, receipt_json, receipt_sha256));
    }

    let retained_refs: Vec<RetainedLayer<'_>> = built
        .iter()
        .map(|(source, receipt, receipt_sha256)| RetainedLayer {
            source,
            source_sha256: source.exact_digest(),
            receipt: receipt.as_str(),
            receipt_sha256: receipt_sha256.as_str(),
        })
        .collect();
    RetainedLayers::verify(&retained_refs, registry)
}

/// Stratify a flat multi-layer `base` containing `V2Extension` artifacts into
/// ordered layers and verify them via [`RetainedLayers::verify`].
///
/// # Errors
/// Returns [`ChallengeError`] if any stratum fails admission or exceeds bounds.
pub fn verify_stratified_base(
    base: &[ArtifactEnvelope],
    registry: &BTreeSet<PropertyTypeName>,
) -> Result<RetainedLayers, ChallengeError> {
    let primary = partition_by_dependencies(base);
    match verify_strata(&primary, registry) {
        Ok(retained) => Ok(retained),
        Err(ChallengeError::NotAdmitted) => {
            let fallback = partition_by_kind_strata(base);
            if fallback.len() == primary.len() && fallback == primary {
                Err(ChallengeError::NotAdmitted)
            } else {
                verify_strata(&fallback, registry)
            }
        }
        Err(error) => Err(error),
    }
}

/// Approve and reconstruct the [`Challenge`] for `source` under `registry` and
/// optional `tenant`, automatically stratifying multi-layer flat bases into
/// verified [`RetainedLayers`] when needed.
///
/// # Errors
/// Returns [`ChallengeError`] if admission, stratification, closure, or goal
/// budgets fail.
pub fn build_challenge_for_context(
    source: &DefinitionSource,
    registry: &BTreeSet<PropertyTypeName>,
    tenant: Option<TenantLayer<'_>>,
    semantics: Value,
    assumptions: Value,
    assurance: Value,
) -> Result<Challenge, ChallengeError> {
    match ApprovedContract::approve_checked(
        source,
        registry,
        None,
        tenant,
        semantics.clone(),
        assumptions.clone(),
        assurance.clone(),
    ) {
        Ok(contract) => contract.challenge_checked(source, registry, None, tenant),
        Err(ChallengeError::MultiLayerBaseRequiresRetainedInput) => {
            let retained = verify_stratified_base(&source.base, registry)?;
            let contract = ApprovedContract::approve_checked(
                source,
                retained.registry(),
                Some(&retained),
                tenant,
                semantics,
                assumptions,
                assurance,
            )?;
            contract.challenge_checked(source, retained.registry(), Some(&retained), tenant)
        }
        Err(error) => Err(error),
    }
}

fn admit_summary_context(
    source: &DefinitionSource,
    registry: &BTreeSet<PropertyTypeName>,
    tenant: Option<TenantLayer<'_>>,
) -> Result<(String, Option<String>, BTreeSet<PropertyTypeName>), ChallengeError> {
    let context = EntityArtifactSetContext {
        registry,
        base: &source.base,
        tenant,
    };
    match admit_with_authority(source, &context, None) {
        Ok(receipt) => Ok((receipt, None, registry.clone())),
        Err(ChallengeError::MultiLayerBaseRequiresRetainedInput) => {
            let retained = verify_stratified_base(&source.base, registry)?;
            let retained_ctx = EntityArtifactSetContext {
                registry: retained.registry(),
                base: &source.base,
                tenant,
            };
            let receipt = admit_with_authority(source, &retained_ctx, Some(&retained))?;
            Ok((
                receipt,
                Some(retained.exact_digest().to_owned()),
                retained.registry().clone(),
            ))
        }
        Err(error) => Err(error),
    }
}

/// Reconstruct a read-only candidate-scoped obligation [`Challenge`] for
/// `source`, emitting goals for candidate laws, any base-layer laws whose
/// subject/lineage is written by a candidate writer (action, mapping, rule,
/// connector, or transition), and candidate entity lifecycles.
///
/// # Errors
/// Returns [`ChallengeError`] if admission, stratification, closure, or goal
/// budgets fail.
pub fn build_summary_challenge_for_context(
    source: &DefinitionSource,
    registry: &BTreeSet<PropertyTypeName>,
    tenant: Option<TenantLayer<'_>>,
    semantics: &Value,
    assumptions: &Value,
    assurance: &Value,
) -> Result<Challenge, ChallengeError> {
    let (receipt, retained_digest, effective_registry) =
        admit_summary_context(source, registry, tenant)?;
    let mut scoped_laws: BTreeMap<String, String> = source
        .artifacts
        .iter()
        .filter(|artifact| artifact.kind() == ArtifactKind::Law)
        .map(|law| exact_artifact_digest(law).map(|digest| (law.artifact_id.clone(), digest)))
        .collect::<Result<_, _>>()?;
    let candidate_types = candidate_object_types(&source.artifacts);
    let pool: Vec<_> = source
        .base
        .iter()
        .chain(&source.artifacts)
        .cloned()
        .collect();
    let catalog = crate::EffectiveCatalog::from_artifacts_with_registry(&pool, &effective_registry);
    let inventory = super::writers::WriterInventory::build(&pool, &catalog);
    for base_law in source
        .base
        .iter()
        .filter(|artifact| artifact.kind() == ArtifactKind::Law)
    {
        if scoped_laws.contains_key(&base_law.artifact_id) {
            continue;
        }
        let affected = match base_law.payload.to_json_value().decode::<norn_ir::LawIR>() {
            Ok(law) => inventory.candidate_affects_law(&source.artifacts, &law),
            Err(_) => true,
        };
        if affected {
            scoped_laws.insert(
                base_law.artifact_id.clone(),
                exact_artifact_digest(base_law)?,
            );
        }
    }
    let seed_law = scoped_laws
        .keys()
        .next()
        .and_then(|id| pool.iter().find(|artifact| artifact.artifact_id == *id));
    let closure = seed_law
        .map(|law| {
            crate::verification::conservative_closure(
                law,
                &pool,
                &effective_registry,
                Budget {
                    max_nodes: 16_384,
                    max_edges: 131_072,
                    max_steps: 1_048_576,
                },
            )
            .map_err(|_error| ChallengeError::Closure)
        })
        .transpose()?;
    let writers = closure.as_ref().map_or_default(|c| c.writers.clone());
    let boundaries = closure
        .as_ref()
        .map_or_default(|c| c.open_boundaries.clone());
    let induction = induction::build_summary(
        &pool,
        &scoped_laws,
        &writers,
        &boundaries,
        &effective_registry,
        &candidate_types,
    )?;
    let body = json!({
        "generator": GENERATOR_PROFILE,
        "admissionReceipt": receipt,
        "retainedLayers": retained_digest,
        "exactSourceDigest": source.exact_digest(),
        "closure": closure.as_ref().map(|c| &c.content_digests),
        "writers": writers.iter().map(crate::verification::LawWriter::to_json).collect::<Vec<_>>(),
        "openBoundaries": boundaries,
        "semantics": semantics,
        "assumptions": assumptions,
        "assurance": assurance,
        "inductionRules": induction::rules(),
        "lawStatements": induction.laws,
        "writerStatements": induction.writers,
        "obligations": induction.goals,
    });
    finish_challenge(body, writers)
}

fn candidate_object_types(artifacts: &[ArtifactEnvelope]) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    for artifact in artifacts {
        if artifact.kind() != ArtifactKind::Entity {
            continue;
        }
        if let Decoded::Root(root) = decode_v2(artifact) {
            match *root {
                EntityRoot::V2(v2) => {
                    names.insert(v2.object_type.name.as_str().to_owned());
                }
                EntityRoot::V2Extension(ext) => {
                    names.insert(ext.object_type_extension.target.as_str().to_owned());
                }
                EntityRoot::V2Interface(_)
                | EntityRoot::V2PropertyTypes(_)
                | EntityRoot::V2Markings(_)
                | EntityRoot::V1(_) => {}
            }
        }
    }
    names
}

/// Reconstruct and lower the admitted translation [`translation::Batch`] for
/// `source`, supporting multi-layer bases and optional tenant layers.
///
/// # Errors
/// Returns [`ChallengeError`] when admission or translation lowering fails.
pub fn translation_for_context(
    source: &DefinitionSource,
    registry: &BTreeSet<PropertyTypeName>,
    tenant: Option<TenantLayer<'_>>,
    semantics: Value,
    assumptions: Value,
    assurance: Value,
) -> Result<translation::Batch, ChallengeError> {
    let challenge =
        build_challenge_for_context(source, registry, tenant, semantics, assumptions, assurance)?;
    translation::from_challenge(challenge, source, registry)
}

fn remap_goal_law_index(goal: &mut Value, index_map: &[usize]) {
    let remap = |value: &mut Value| {
        if let Some(local) = value.as_u64().and_then(|n| usize::try_from(n).ok())
            && let Some(&canonical) = index_map.get(local)
        {
            *value = Value::from(canonical);
        }
    };
    if let Some(object) = goal.as_object_mut() {
        if let Some(field) = object.get_mut("law") {
            remap(field);
        }
        if let Some(statement) = object.get_mut("statement").and_then(Value::as_object_mut)
            && let Some(field) = statement.get_mut("law")
        {
            remap(field);
        }
    }
}

/// Law-scoped read-only induction for `norn explain`.
///
/// When `only_laws` is `Some`, only laws whose `artifact_id` is in `only_laws`
/// are expanded into induction goals so explaining a single law on a large
/// multi-pack graph never multiplies by every unrelated law in the base packs,
/// while preserving each law's canonical sorted index across the whole pool.
///
/// # Errors
/// Refuses incomplete or oversized writer relations.
pub(crate) fn explain_induction_scoped(
    pool: &[ArtifactEnvelope],
    only_laws: Option<&BTreeSet<String>>,
    writers: &BTreeSet<crate::verification::LawWriter>,
    boundaries: &BTreeSet<String>,
    registry: &BTreeSet<PropertyTypeName>,
) -> Result<(Vec<String>, Vec<Value>), ChallengeError> {
    let all_law_ids: Vec<String> = pool
        .iter()
        .filter(|artifact| artifact.kind() == ArtifactKind::Law)
        .map(|artifact| artifact.artifact_id.clone())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let matching_laws: Vec<&ArtifactEnvelope> = pool
        .iter()
        .filter(|artifact| matches_law_filter(artifact, only_laws))
        .collect();
    if matching_laws.len().saturating_mul(
        writers
            .len()
            .saturating_add(boundaries.len())
            .saturating_add(3),
    ) > EXPLAIN_GOAL_BUDGET
    {
        return Err(ChallengeError::Limit);
    }
    let laws = matching_laws
        .into_iter()
        .map(|artifact| {
            exact_artifact_digest(artifact).map(|digest| (artifact.artifact_id.clone(), digest))
        })
        .collect::<Result<BTreeMap<_, _>, _>>()?;
    preflight_goal_bytes(&laws, writers, boundaries)?;
    let mut goals =
        induction::build_law_goals_only(pool, &laws, writers, boundaries, registry)?.goals;
    if laws.len() < all_law_ids.len() {
        let index_map: Vec<usize> = laws
            .keys()
            .map(|id| {
                all_law_ids
                    .binary_search(id)
                    .map_err(|_missing| ChallengeError::Closure)
            })
            .collect::<Result<_, _>>()?;
        for goal in &mut goals {
            remap_goal_law_index(goal, &index_map);
        }
    }
    Ok((all_law_ids, goals))
}

#[rustfmt::skip]
#[cfg(test)]
#[allow(clippy::expect_used, reason = "compact action-only summary invalidation test")]
mod tests {
    use super::*;

    #[test]
    fn action_only_candidate_invalidates_affected_base_law_in_summary() {
        let base = json!([
            {"irVersion":"0.1","artifactId":"test.Order.entity","kind":"entity","namespace":"test","name":"Order","version":"1.0.0","lifecycle":"draft","scope":{"orgId":"org_demo","environmentId":"dev"},"dependencies":[],"provenance":{"source":"authoring_sdk","sourcePath":"base.star"},"payload":{"entityVersion":"2.0","objectType":{"name":"test.Order","properties":[{"id":"id","type":{"kind":"text"}},{"id":"amount","type":{"kind":"integer"}}]}}},
            {"irVersion":"0.1","artifactId":"test.SubOrder.entity","kind":"entity","namespace":"test","name":"SubOrder","version":"1.0.0","lifecycle":"draft","scope":{"orgId":"org_demo","environmentId":"dev"},"dependencies":[{"artifactId":"test.Order.entity","kind":"entity","required":true,"version":"1.0.0"}],"provenance":{"source":"authoring_sdk","sourcePath":"base.star"},"payload":{"entityVersion":"2.0","objectType":{"name":"test.SubOrder","extends":"test.Order","properties":[]}}},
            {"irVersion":"0.1","artifactId":"test.Order.pos.law","kind":"law","namespace":"test","name":"OrderPos","version":"1.0.0","lifecycle":"draft","scope":{"orgId":"org_demo","environmentId":"dev"},"dependencies":[{"artifactId":"test.Order.entity","kind":"entity","required":true,"version":"1.0.0"}],"provenance":{"source":"authoring_sdk","sourcePath":"base.star"},"payload":{"lawVersion":"0.1","id":"test.order_pos","owner":"test","severity":"error","rationale":"pos","provenance":{"source":"authoring_sdk","sourcePath":"base.star"},"scope":{"root":{"kind":"entity","id":"test.Order"},"objectTypes":["test.Order"]},"subject":"test.Order","modality":{"kind":"always"},"response":{"kind":"predicate","expression":{"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"int","lo":"-9223372036854775808","hi":"9223372036854775807"},"op":{"kind":"read","path":{"alias":"self","property":"amount"}}},{"id":1,"ty":{"kind":"int","lo":0,"hi":0},"op":{"kind":"const","value":{"kind":"int","value":0}}},{"id":2,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"gt","lhs":0,"rhs":1}}],"result":2}}}}}
        ]);
        for (aid, act_id, kind, ent_id) in [("test.Order.upsert.action", "test.order.upsert", "test.Order", "test.Order.entity"), ("test.SubOrder.upsert.action", "test.sub_order.upsert", "test.SubOrder", "test.SubOrder.entity")] {
            let cand = json!([{"irVersion":"0.1","artifactId":aid,"kind":"action","namespace":"test","name":"Up","version":"1.0.0","lifecycle":"draft","scope":{"orgId":"org_demo","environmentId":"dev"},"dependencies":[{"artifactId":ent_id,"kind":"entity","required":true,"version":"1.0.0"}],"provenance":{"source":"authoring_sdk","sourcePath":"cand.star"},"payload":{"actionId":act_id,"idempotent":true,"ledgered":true,"scopeRequired":["orgId","environmentId"],"inputSchema":{"type":"object","additionalProperties":false,"properties":{"id":{"type":"string"},"amount":{"type":"integer"}},"required":["id","amount"]},"outputSchema":{"type":"object","additionalProperties":false,"properties":{}},"writes":[{"entityKind":kind,"change":"created"},{"entityKind":kind,"change":"modified"}],"effectProgram":{"kind":"upsert_input_object","objectIdField":"id","objectKind":kind,"entityArtifactId":ent_id,"entityArtifactVersion":"1.0.0"}}}]);
            let src = DefinitionSource::parse(&cand.to_string(), &base.to_string()).expect("src");
            let ch = build_summary_challenge_for_context(&src, &BTreeSet::new(), None, &json!({"exprProfile":"norn-zen/6"}), &json!({"mode":"summary"}), &json!({"status":"generated_unproved"})).expect("ch");
            assert!(ch.body().get("lawStatements").and_then(Value::as_array).expect("laws").iter().any(|e| e.get("artifactId").and_then(Value::as_str) == Some("test.Order.pos.law")));
            assert!(ch.body().get("obligations").and_then(Value::as_array).expect("goals").iter().any(|g| g.pointer("/goal/kind").and_then(Value::as_str) == Some("preservation") && g.get("assessment").and_then(Value::as_str) == Some("unknown")));
        }
    }
}
