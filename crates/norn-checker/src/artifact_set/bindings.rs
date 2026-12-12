//! Reconcile reviewed import aliases against exact, same-scope provider instances.

use std::collections::BTreeMap;

use norn_ir::{ArtifactEnvelope, ArtifactPayload, JsonValue, PackInstance};

use super::finding;
use crate::Diagnostic;
use crate::entity_scopes::scope_key;

/// Admission metadata only. The checker reads the declaration from a pinned
/// composition envelope. No runtime operation or permission is produced.
const BINDINGS_SLOT: &str = "norn.bindings/1.0.0";

/// Keys of requirements are import aliases. Keys of offers are provided capabilities.
#[derive(PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PackBindings {
    requires: BTreeMap<String, EffectContract>,
    offers: BTreeMap<String, EffectContract>,
}

/// Exact semantic identities. Compatibility never grants execution authority.
#[derive(PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct EffectContract {
    capability: String,
    subject_type: String,
    unit: String,
    effective_date: String,
    authority: String,
    retry_key: String,
    compensation: String,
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

/// The enclosing graph check establishes exact pin equality and cycle freedom.
pub(super) fn check(
    pool: &[&ArtifactEnvelope],
    declarations: &[(&ArtifactEnvelope, String, PackInstance)],
) -> Vec<Diagnostic> {
    let mut contracts = BTreeMap::new();
    let mut findings = Vec::new();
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
                    .insert(instance.instance_id.as_str(), offer);
            }
        }
    }
    for (owner, pointer, consumer) in declarations {
        let Some(contract) = contract_for(consumer) else {
            continue;
        };
        for (alias, expected) in &contract.requires {
            let candidates =
                providers.get(&(scope_key(&consumer.scope), expected.capability.as_str()));
            let (code, reason) = if let Some(selected) = consumer.imports.get(alias) {
                if candidates
                    .and_then(|offers| offers.get(selected.instance_id.as_str()))
                    .copied()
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
                    .filter(|(id, offer)| {
                        **id != consumer.instance_id.as_str() && **offer == expected
                    });
                match (matches.next(), matches.next()) {
                    (None, _) => (
                        "core.composition.missing_provider",
                        "no compatible provider".to_owned(),
                    ),
                    (Some((id, _)), None) => (
                        "core.composition.review_binding",
                        format!("review and pin instance {id:?}"),
                    ),
                    _ => (
                        "core.composition.ambiguous_provider",
                        "multiple compatible providers require explicit selection".to_owned(),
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
