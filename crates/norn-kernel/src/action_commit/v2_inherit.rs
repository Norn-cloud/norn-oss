use std::collections::{BTreeMap, BTreeSet};

use norn_checker::carried_markings::MarkingContracts;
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

type Parents = BTreeMap<ObjectTypeName, ObjectTypeName>;
type InheritableLaws = BTreeMap<ObjectTypeName, Vec<RulePayloadV3>>;

pub(super) fn resolve(
    mut policy: V2Policy,
    artifacts: &[ArtifactEnvelope],
) -> Result<V2Policy, String> {
    carry_markings(&mut policy, artifacts)?;
    let (parents, inheritable) = parse_hierarchy(artifacts)?;
    if parents.is_empty() {
        return Ok(policy);
    }
    let own = policy.clone();
    for child in parents.keys() {
        let chain = ancestor_chain(&parents, child);
        inherit_rules(&mut policy, &own, &inheritable, child, &chain);
        inherit_metadata(&mut policy, &own, child, &chain);
    }
    Ok(policy)
}

fn carry_markings(policy: &mut V2Policy, artifacts: &[ArtifactEnvelope]) -> Result<(), String> {
    let contracts = MarkingContracts::of_artifacts(artifacts)?;
    for (name, held) in &mut policy.objects {
        let carried = contracts.carried_by(name.as_str());
        union(held, &carried.whole);
        for (property, markings) in &carried.properties {
            union(
                policy
                    .properties
                    .entry((name.clone(), property.clone()))
                    .or_default(),
                markings,
            );
        }
    }
    Ok(())
}

fn parse_hierarchy(artifacts: &[ArtifactEnvelope]) -> Result<(Parents, InheritableLaws), String> {
    let mut parents = BTreeMap::new();
    let mut inheritable: InheritableLaws = BTreeMap::new();
    for artifact in artifacts
        .iter()
        .filter(|a| a.kind() == ArtifactKind::Entity)
    {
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
            extends = extends.or_else(|| ext.object.and_then(|declared| declared.extends));
            let laws: Vec<RulePayloadV3> = ext
                .laws
                .into_iter()
                .chain(ext.ledgers.into_iter().filter_map(|ledger| ledger.law))
                .collect();
            if !laws.is_empty() {
                inheritable
                    .entry(object.name.clone())
                    .or_default()
                    .extend(laws);
            }
        }
        if let Some(parent) = extends {
            parents.insert(object.name, parent);
        }
    }
    Ok((parents, inheritable))
}

fn ancestor_chain<'a>(parents: &'a Parents, child: &'a ObjectTypeName) -> Vec<&'a ObjectTypeName> {
    let mut chain = Vec::new();
    let mut seen = BTreeSet::from([child]);
    let mut at = child;
    while let Some(parent) = parents.get(at).filter(|parent| seen.insert(*parent)) {
        chain.push(parent);
        at = parent;
    }
    chain
}

fn inherit_rules(
    policy: &mut V2Policy,
    own: &V2Policy,
    inheritable: &InheritableLaws,
    child: &ObjectTypeName,
    chain: &[&ObjectTypeName],
) {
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
    let (mut by_ancestor_laws, mut by_ancestor_overlaps) = (Vec::new(), Vec::new());
    for ancestor in chain {
        let kept_laws: Vec<_> = inheritable
            .get(*ancestor)
            .into_iter()
            .flatten()
            .filter(|law| law_ids.insert(law.rule_id.clone()))
            .cloned()
            .collect();
        by_ancestor_laws.push(kept_laws);
        let kept_overlaps: Vec<_> = own
            .no_overlap
            .get(*ancestor)
            .into_iter()
            .flatten()
            .filter(|law| overlap_ids.insert(law.id.clone()))
            .cloned()
            .collect();
        by_ancestor_overlaps.push(kept_overlaps);
    }
    let mut laws: Vec<_> = by_ancestor_laws.into_iter().rev().flatten().collect();
    if !laws.is_empty() {
        let held = policy.laws.entry(child.clone()).or_default();
        laws.append(held);
        *held = laws;
    }
    let mut overlaps: Vec<_> = by_ancestor_overlaps.into_iter().rev().flatten().collect();
    if !overlaps.is_empty() {
        let held = policy.no_overlap.entry(child.clone()).or_default();
        overlaps.append(held);
        *held = overlaps;
    }
}

fn inherit_metadata(
    policy: &mut V2Policy,
    own: &V2Policy,
    child: &ObjectTypeName,
    chain: &[&ObjectTypeName],
) {
    for &ancestor in chain {
        let start = (ancestor.clone(), String::new());
        for ((_, link), target) in own
            .links
            .range(start..)
            .take_while(|((owner, _), _)| owner == ancestor)
        {
            policy
                .links
                .entry((child.clone(), link.clone()))
                .or_insert_with(|| target.clone());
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

fn union(held: &mut Vec<MarkingId>, inherited: &BTreeSet<MarkingId>) {
    let mut seen: BTreeSet<MarkingId> = held.iter().cloned().collect();
    held.extend(
        inherited
            .iter()
            .filter(|marking| seen.insert((*marking).clone()))
            .cloned(),
    );
}
