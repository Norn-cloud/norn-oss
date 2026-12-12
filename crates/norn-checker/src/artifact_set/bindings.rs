//! Reconcile reviewed import aliases against exact, same-scope provider instances.

use std::collections::BTreeMap;

use norn_ir::business_pack::{EffectContract, PackBindings};
use norn_ir::{ArtifactEnvelope, ArtifactPayload, JsonValue, PackInstance};

use super::finding;
use crate::Diagnostic;
use crate::entity_scopes::scope_key;

/// Admission metadata only. The checker reads the declaration from a pinned
/// composition envelope. No runtime operation or permission is produced.
const BINDINGS_SLOT: &str = "norn.bindings/1.0.0";
const MAX_PROPOSALS: usize = 8;

fn proposal(id: &str, instance: &PackInstance) -> String {
    format!(
        "{id:?}={:?}@{}#{}",
        instance.pack.artifact_id, instance.pack.version, instance.pack.sha256
    )
}

fn complete(effect: &EffectContract) -> bool {
    [
        &effect.capability,
        &effect.subject_type,
        &effect.unit,
        &effect.effective_date,
        &effect.authority,
        &effect.retry_key,
        &effect.compensation,
    ]
    .iter()
    .all(|field| !field.is_empty() && field.trim() == field.as_str())
}

fn decode(payload: &norn_ir::BusinessPackPayload, raw: &JsonValue) -> Option<PackBindings> {
    let contract: PackBindings = serde_json::from_value(serde_json::to_value(raw).ok()?).ok()?;
    let provided = payload
        .provides
        .as_value()
        .and_then(JsonValue::as_array)
        .unwrap_or_default();
    if payload
        .pack_kind
        .as_value()
        .is_some_and(|kind| kind.as_string() != Some("composition"))
        || contract.requires.iter().any(|(alias, effect)| {
            alias.trim().is_empty() || alias.trim() != alias || !complete(effect)
        })
        || contract.offers.iter().any(|(name, effect)| {
            name != &effect.capability
                || !complete(effect)
                || !provided
                    .iter()
                    .any(|item| item.as_string() == Some(name.as_str()))
        })
    {
        return None;
    }
    Some(contract)
}

fn pinned_contracts(
    pool: &[&ArtifactEnvelope],
    findings: &mut Vec<Diagnostic>,
) -> BTreeMap<String, PackBindings> {
    let mut contracts = BTreeMap::new();
    for &artifact in pool {
        let ArtifactPayload::BusinessPack(payload) = &artifact.payload else {
            continue;
        };
        let Some(slots) = &payload.extensions else {
            continue;
        };
        if slots
            .keys()
            .any(|key| key.starts_with("norn.bindings/") && key != BINDINGS_SLOT)
        {
            findings.push(finding(
                "core.composition.invalid_contract",
                "unsupported binding contract version".into(),
                artifact,
                "/payload/extensions",
            ));
            continue;
        }
        let Some(raw) = slots.get(BINDINGS_SLOT) else {
            continue;
        };
        if let Some(contract) = decode(payload, raw) {
            if let Ok(pin) = crate::receipt::ArtifactRef::of(artifact) {
                contracts.insert(pin.sha256, contract);
            } else {
                findings.push(finding(
                    "core.composition.invalid_contract",
                    "effect contract cannot be pinned".into(),
                    artifact,
                    "/payload/extensions/norn.bindings~11.0.0",
                ));
            }
        } else {
            findings.push(finding(
                "core.composition.invalid_contract",
                "expected complete effect identities and offers declared in provides".into(),
                artifact,
                "/payload/extensions/norn.bindings~11.0.0",
            ));
        }
    }
    contracts
}

/// The enclosing graph check establishes exact pin equality and cycle freedom.
pub(super) fn check(
    pool: &[&ArtifactEnvelope],
    declarations: &[(&ArtifactEnvelope, String, PackInstance)],
) -> Vec<Diagnostic> {
    let mut findings = Vec::new();
    let contracts = pinned_contracts(pool, &mut findings);
    if contracts.is_empty() {
        return findings;
    }
    let contract_for = |instance: &PackInstance| contracts.get(&instance.pack.sha256);
    let mut providers = BTreeMap::new();
    for (_, _, instance) in declarations {
        if let Some(contract) = contract_for(instance) {
            for (name, offer) in &contract.offers {
                providers
                    .entry((scope_key(&instance.scope), name.as_str()))
                    .or_insert_with(BTreeMap::new)
                    .insert(instance.instance_id.as_str(), (offer, instance));
            }
        }
    }
    for (owner, pointer, consumer) in declarations {
        let Some(contract) = contract_for(consumer) else {
            for (alias, target) in &consumer.imports {
                if contracts.contains_key(&target.pack.sha256) {
                    findings.push(finding(
                        "core.composition.review_binding",
                        format!(
                            "import {alias:?} has no reviewed effect requirement in this artifact set"
                        ),
                        owner,
                        pointer,
                    ));
                }
            }
            continue;
        };
        for alias in consumer
            .imports
            .keys()
            .filter(|alias| !contract.requires.contains_key(*alias))
        {
            findings.push(finding(
                "core.composition.incompatible_binding",
                format!("import {alias:?} is absent from the pinned requirements"),
                owner,
                pointer,
            ));
        }
        for (alias, expected) in &contract.requires {
            let candidates =
                providers.get(&(scope_key(&consumer.scope), expected.capability.as_str()));
            let (code, reason) = if let Some(selected) = consumer.imports.get(alias) {
                if candidates
                    .and_then(|offers| offers.get(selected.instance_id.as_str()))
                    .map(|(offer, _)| *offer)
                    == Some(expected)
                {
                    continue;
                }
                (
                    "core.composition.incompatible_binding",
                    "selected provider does not offer the exact effect contract".to_owned(),
                )
            } else {
                let mut matches = candidates
                    .into_iter()
                    .flat_map(|offers| offers.iter())
                    .map(|(id, (offer, instance))| (*id, *offer, *instance))
                    .filter(|(id, offer, _)| {
                        *id != consumer.instance_id.as_str() && *offer == expected
                    });
                let descriptions = matches
                    .by_ref()
                    .take(MAX_PROPOSALS)
                    .map(|(id, _, instance)| proposal(id, instance))
                    .collect::<Vec<_>>();
                let count = descriptions.len().saturating_add(matches.count());
                let candidates = if count == descriptions.len() {
                    descriptions.join(", ")
                } else {
                    format!(
                        "{} (showing first {MAX_PROPOSALS} of {count} compatible candidates)",
                        descriptions.join(", ")
                    )
                };
                match count {
                    0 => (
                        "core.composition.missing_provider",
                        "no compatible provider".to_owned(),
                    ),
                    1 => (
                        "core.composition.review_binding",
                        format!("review and pin the proposed instance: {candidates}"),
                    ),
                    _ => (
                        "core.composition.ambiguous_provider",
                        format!(
                            "multiple compatible providers require explicit selection: {candidates}"
                        ),
                    ),
                }
            };
            findings.push(finding(
                code,
                format!("import {alias:?} for {:?}: {reason}", expected.capability),
                owner,
                pointer,
            ));
        }
    }
    findings
}
