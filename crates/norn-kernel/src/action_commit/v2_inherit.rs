//! Supertype inheritance of a [`V2Policy`]: each subtype named by an entity's
//! `extends` (on its object type or in its v2 extension) inherits its
//! ancestor chain's write laws, `noOverlap` laws, object and property
//! markings, links, lifecycles and timezone.
//!
//! The compiler already rebinds inherited invariants to the subtype, so only
//! declared `Norn.law` and ledger laws are inherited here. A subtype's own
//! law or `noOverlap` id, link, lifecycle property or timezone wins over an
//! ancestor's, the nearest ancestor wins over farther ones, and a cyclic
//! `extends` stops at the first repeated type.

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::v2::core::RulePayloadV3;
use norn_ir::{ArtifactEnvelope, ArtifactKind, JsonValue, MarkingId, ObjectTypeName};
use serde::Deserialize;

use super::V2_EXTENSION;
use super::rules::V2Policy;
use super::values::decode;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct EntityWire {
    #[serde(default)]
    object_type: Option<Named>,
    #[serde(default)]
    extensions: BTreeMap<String, JsonValue>,
}

#[derive(Deserialize)]
struct Named {
    name: ObjectTypeName,
    #[serde(default)]
    extends: Option<ObjectTypeName>,
}

#[derive(Deserialize)]
struct ExtWire {
    #[serde(default)]
    laws: Vec<RulePayloadV3>,
    #[serde(default)]
    ledgers: Vec<LedgerWire>,
    #[serde(default)]
    object: Option<ObjectWire>,
}

#[derive(Deserialize)]
struct LedgerWire {
    #[serde(default)]
    law: Option<RulePayloadV3>,
}

#[derive(Deserialize)]
struct ObjectWire {
    #[serde(default)]
    extends: Option<ObjectTypeName>,
}

/// `policy` with every subtype's inherited metadata resolved.
///
/// # Errors
/// An entity whose object type or v2 extension does not decode.
pub(super) fn resolve(
    mut policy: V2Policy,
    artifacts: &[ArtifactEnvelope],
) -> Result<V2Policy, String> {
    let mut parents = BTreeMap::new();
    let mut inheritable: BTreeMap<ObjectTypeName, Vec<RulePayloadV3>> = BTreeMap::new();
    for artifact in artifacts.iter().filter(|a| a.kind() == ArtifactKind::Entity) {
        let entity: EntityWire = decode(artifact.payload.to_json_value())
            .map_err(|e| format!("{}: {e}", artifact.artifact_id))?;
        let Some(object) = entity.object_type else {
            continue;
        };
        let ext = match entity.extensions.get(V2_EXTENSION) {
            Some(ext) => Some(
                decode::<ExtWire>(ext.clone())
                    .map_err(|e| format!("{}: {e}", artifact.artifact_id))?,
            ),
            None => None,
        };
        let mut extends = object.extends;
        if let Some(ext) = ext {
            extends = extends.or(ext.object.and_then(|declared| declared.extends));
            let laws: Vec<RulePayloadV3> = ext
                .laws
                .into_iter()
                .chain(ext.ledgers.into_iter().filter_map(|ledger| ledger.law))
                .collect();
            if !laws.is_empty() {
                inheritable.insert(object.name.clone(), laws);
            }
        }
        if let Some(parent) = extends {
            parents.insert(object.name, parent);
        }
    }
    if parents.is_empty() {
        return Ok(policy);
    }
    let own = policy.clone();
    for child in parents.keys() {
        let mut chain = Vec::new();
        let mut seen = BTreeSet::from([child]);
        let mut at = child;
        while let Some(parent) = parents.get(at).filter(|parent| seen.insert(*parent)) {
            chain.push(parent);
            at = parent;
        }
        let mut law_ids: BTreeSet<String> = own
            .laws
            .get(child)
            .into_iter()
            .flatten()
            .map(|law| law.rule_id.clone())
            .collect();
        let mut overlap_ids: BTreeSet<String> = own
            .no_overlap
            .get(child)
            .into_iter()
            .flatten()
            .map(|law| law.id.clone())
            .collect();
        let (mut laws, mut overlaps) = (Vec::new(), Vec::new());
        for ancestor in chain.iter().rev() {
            laws.extend(
                inheritable
                    .get(*ancestor)
                    .into_iter()
                    .flatten()
                    .filter(|law| law_ids.insert(law.rule_id.clone()))
                    .cloned(),
            );
            overlaps.extend(
                own.no_overlap
                    .get(*ancestor)
                    .into_iter()
                    .flatten()
                    .filter(|law| overlap_ids.insert(law.id.clone()))
                    .cloned(),
            );
        }
        if !laws.is_empty() {
            let held = policy.laws.entry(child.clone()).or_default();
            laws.append(held);
            *held = laws;
        }
        if !overlaps.is_empty() {
            let held = policy.no_overlap.entry(child.clone()).or_default();
            overlaps.append(held);
            *held = overlaps;
        }
        for ancestor in chain {
            if let Some(inherited) = own.objects.get(ancestor) {
                union(policy.objects.entry(child.clone()).or_default(), inherited);
            }
            for ((owner, property), inherited) in &own.properties {
                if owner == ancestor {
                    let key = (child.clone(), property.clone());
                    union(policy.properties.entry(key).or_default(), inherited);
                }
            }
            for ((owner, link), target) in &own.links {
                if owner == ancestor {
                    policy
                        .links
                        .entry((child.clone(), link.clone()))
                        .or_insert_with(|| target.clone());
                }
            }
            if let Some(inherited) = own.lifecycles.get(ancestor) {
                let held = policy.lifecycles.entry(child.clone()).or_default();
                let mut properties: BTreeSet<String> =
                    held.iter().map(|kept| kept.property.clone()).collect();
                held.extend(
                    inherited
                        .iter()
                        .filter(|lifecycle| properties.insert(lifecycle.property.clone()))
                        .cloned(),
                );
            }
            if let Some(tz) = own.timezones.get(ancestor) {
                policy
                    .timezones
                    .entry(child.clone())
                    .or_insert_with(|| tz.clone());
            }
        }
    }
    Ok(policy)
}

/// Appends to `held` each of `inherited` it does not hold yet, in order.
fn union(held: &mut Vec<MarkingId>, inherited: &[MarkingId]) {
    let mut seen: BTreeSet<MarkingId> = held.iter().cloned().collect();
    held.extend(
        inherited
            .iter()
            .filter(|marking| seen.insert((*marking).clone()))
            .cloned(),
    );
}
