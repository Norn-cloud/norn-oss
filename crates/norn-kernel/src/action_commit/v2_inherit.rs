use std::collections::{BTreeMap, BTreeSet};

use norn_ir::{InterfaceDef, InterfaceName, Invariant, MarkingId, ObjectTypeName};

use super::rules::V2Policy;

#[derive(Default)]
pub(super) struct Hierarchy {
    objects: BTreeMap<String, Declaration>,
    interfaces: BTreeMap<InterfaceName, InterfaceDef>,
}

struct Declaration {
    name: ObjectTypeName,
    parent: Option<ObjectTypeName>,
    implements: Vec<InterfaceName>,
    invariants: Vec<Invariant>,
}

impl Hierarchy {
    pub(super) fn interface(&mut self, interface: InterfaceDef) -> Result<(), String> {
        let name = interface.name.clone();
        if self.interfaces.insert(name.clone(), interface).is_some() {
            return Err(format!("duplicate interface {}", name.as_str()));
        }
        Ok(())
    }

    pub(super) fn object(
        &mut self,
        name: ObjectTypeName,
        parent: Option<ObjectTypeName>,
        implements: Vec<InterfaceName>,
        invariants: Vec<Invariant>,
    ) -> Result<(), String> {
        let key = name.as_str().to_owned();
        let declaration = Declaration {
            name,
            parent,
            implements,
            invariants,
        };
        if self.objects.insert(key.clone(), declaration).is_some() {
            return Err(format!("duplicate object type {key}"));
        }
        Ok(())
    }

    fn ancestry(&self, leaf: &ObjectTypeName) -> Result<Vec<&Declaration>, String> {
        crate::counter_identity::walk_ancestry(leaf.as_str(), self.objects.len(), |name| {
            self.objects.get(name).map(|object| {
                (
                    object,
                    (
                        object.name.as_str(),
                        object.parent.as_ref().map(ObjectTypeName::as_str),
                    ),
                )
            })
        })
        .ok_or_else(|| format!("{} has incomplete or cyclic type ancestry", leaf.as_str()))
    }

    pub(super) fn resolve(&self, mut policy: V2Policy) -> Result<V2Policy, String> {
        let own = self
            .objects
            .values()
            .any(|o| o.parent.is_some())
            .then(|| policy.clone());
        for object in self.objects.values() {
            let child = &object.name;
            let types = self.ancestry(child)?;
            if let Some(original) = &own
                && object.parent.is_some()
            {
                let parents = types.iter().skip(1).map(|o| &o.name).collect::<Vec<_>>();
                inherit_rules(&mut policy, original, child, &parents);
                inherit_metadata(&mut policy, original, child, &parents);
            }
            let interfaces =
                InterfaceDef::required_owners(types.iter().flat_map(|o| &o.implements), |name| {
                    self.interfaces.get(name)
                })
                .map_err(|name| {
                    format!(
                        "{} has missing or cyclic interface {}",
                        child.as_str(),
                        name.as_str()
                    )
                })?;
            let owners = types
                .into_iter()
                .map(|o| (o.name.as_str(), &o.invariants))
                .chain(
                    interfaces
                        .into_iter()
                        .map(|i| (i.name.as_str(), &i.invariants)),
                );
            for (name, invariants) in owners {
                for invariant in invariants {
                    if let Some(rule) = invariant.integrity_on(name, child)? {
                        policy.laws.entry(child.clone()).or_default().push(rule);
                    }
                }
            }
        }
        policy.laws.retain(|_, laws| !laws.is_empty());
        for (target, laws) in &policy.laws {
            let mut seen = BTreeSet::new();
            for rule in laws {
                if !seen.insert(&rule.rule_id) {
                    return Err(format!(
                        "duplicate law {} on {}",
                        rule.rule_id,
                        target.as_str()
                    ));
                }
            }
        }
        Ok(policy)
    }
}

fn inherit_rules(
    policy: &mut V2Policy,
    own: &V2Policy,
    child: &ObjectTypeName,
    chain: &[&ObjectTypeName],
) {
    let mut overlap_ids: BTreeSet<String> = own
        .no_overlap
        .get(child)
        .into_iter()
        .flatten()
        .map(|law| law.id.clone())
        .collect();
    let mut by_ancestor_overlaps = Vec::new();
    for ancestor in chain {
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
    let mut laws: Vec<_> = chain
        .iter()
        .rev()
        .filter_map(|ancestor| own.laws.get(*ancestor))
        .flatten()
        .cloned()
        .collect();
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
        if let Some(inherited) = own.objects.get(ancestor).filter(|m| !m.is_empty()) {
            union(policy.objects.entry(child.clone()).or_default(), inherited);
        }
        let start = (ancestor.clone(), String::new());
        for ((_, property), inherited) in own
            .properties
            .range(start.clone()..)
            .take_while(|((owner, _), _)| owner == ancestor)
        {
            if !inherited.is_empty() {
                let key = (child.clone(), property.clone());
                union(policy.properties.entry(key).or_default(), inherited);
            }
        }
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

fn union(held: &mut Vec<MarkingId>, inherited: &[MarkingId]) {
    let mut seen: BTreeSet<MarkingId> = held.iter().cloned().collect();
    held.extend(
        inherited
            .iter()
            .filter(|marking| seen.insert((*marking).clone()))
            .cloned(),
    );
}
