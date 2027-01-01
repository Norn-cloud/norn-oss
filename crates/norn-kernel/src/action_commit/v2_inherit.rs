use std::collections::{BTreeMap, BTreeSet};

use norn_checker::carried_markings::MarkingContracts;
use norn_checker::inherited_rules::{RuleContracts, RulesByType};
use norn_ir::{ArtifactEnvelope, InterfaceName, MarkingId, ObjectTypeName};

use super::rules::V2Policy;

pub(super) fn interfaces_of_each(
    artifacts: &[ArtifactEnvelope],
) -> Result<BTreeMap<String, BTreeSet<InterfaceName>>, String> {
    Ok(RuleContracts::of_artifacts(artifacts)?.interfaces_of_each())
}

pub(super) fn interface_laws(artifacts: &[ArtifactEnvelope]) -> Result<RulesByType, String> {
    RuleContracts::of_artifacts(artifacts)?.interface_laws()
}

pub(super) fn resolve(
    mut policy: V2Policy,
    artifacts: &[ArtifactEnvelope],
) -> Result<V2Policy, String> {
    carry_markings(&mut policy, artifacts)?;
    let contracts = RuleContracts::of_artifacts(artifacts)?;
    policy.types = contracts.types_by_kind();
    if !contracts.parents().is_empty() {
        let own = policy.clone();
        for child in contracts.parents().keys() {
            let chain = contracts.ancestors(child);
            let mut laws = contracts.forms_above(child);
            if !laws.is_empty() {
                let held = policy.laws.entry(child.clone()).or_default();
                laws.append(held);
                *held = laws;
            }
            inherit_overlaps(&mut policy, &own, child, &chain);
            inherit_metadata(&mut policy, &own, child, &chain);
        }
    }
    let inherited = contracts.parent_invariants()?.into_iter();
    for (name, laws) in inherited.chain(contracts.interface_laws()?) {
        policy.laws.entry(name).or_default().extend(laws);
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

fn inherit_overlaps(
    policy: &mut V2Policy,
    own: &V2Policy,
    child: &ObjectTypeName,
    chain: &[&ObjectTypeName],
) {
    let mut ids: BTreeSet<String> = own
        .no_overlap
        .get(child)
        .into_iter()
        .flatten()
        .map(|law| law.id.clone())
        .collect();
    let mut by_ancestor = Vec::new();
    for ancestor in chain {
        let kept: Vec<_> = own
            .no_overlap
            .get(*ancestor)
            .into_iter()
            .flatten()
            .filter(|law| ids.insert(law.id.clone()))
            .cloned()
            .collect();
        by_ancestor.push(kept);
    }
    let mut overlaps: Vec<_> = by_ancestor.into_iter().rev().flatten().collect();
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
    for (at, &ancestor) in chain.iter().enumerate() {
        let start = (ancestor.clone(), String::new());
        for ((_, link), target) in own
            .links
            .range(start..)
            .take_while(|((owner, _), _)| owner == ancestor)
        {
            let named = (child.clone(), link.clone());
            let mut restated = own.links.contains_key(&named);
            for &below in chain.get(..=at).unwrap_or_default() {
                let held = (below.clone(), link.clone());
                let states = own.links.contains_key(&held);
                if restated {
                    let restating = policy.restated_links.entry(held).or_default();
                    restating.insert(child.clone());
                }
                restated |= states;
            }
            let optional = own
                .optional_links
                .contains(&(ancestor.clone(), link.clone()));
            if !optional {
                policy.optional_links.remove(&named);
            } else if !policy.links.contains_key(&named) {
                policy.optional_links.insert(named.clone());
            }
            policy.links.entry(named).or_insert_with(|| target.clone());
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
