use std::collections::{BTreeMap, BTreeSet};

use norn_checker::carried_markings::MarkingContracts;
use norn_ir::v2::core::RulePayloadV3;
use norn_ir::{
    ArtifactEnvelope, ArtifactKind, InterfaceDef, InterfaceName, JsonValue, MarkingId,
    ObjectTypeName,
};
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
    interface: Option<InterfaceDef>,
    #[serde(default)]
    extensions: BTreeMap<String, JsonValue>,
}

#[derive(Deserialize)]
struct Named {
    name: ObjectTypeName,
    #[serde(default)]
    extends: Option<ObjectTypeName>,
    #[serde(default)]
    implements: Vec<InterfaceName>,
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
    #[serde(default)]
    implements: Option<JsonValue>,
}

type Parents = BTreeMap<ObjectTypeName, ObjectTypeName>;
type LawsByType = BTreeMap<ObjectTypeName, Vec<RulePayloadV3>>;

#[derive(Default)]
struct Hierarchy {
    parents: Parents,
    inheritable: LawsByType,
    implements: BTreeMap<ObjectTypeName, Vec<InterfaceName>>,
    interfaces: BTreeMap<InterfaceName, InterfaceDef>,
}

impl Hierarchy {
    fn interface_laws(&self) -> Result<LawsByType, String> {
        let mut laws = LawsByType::new();
        for name in self.implements.keys() {
            let mut lineage = ancestor_chain(&self.parents, name);
            lineage.insert(0, name);
            let owners = InterfaceDef::required_owners(
                lineage
                    .into_iter()
                    .filter_map(|ty| self.implements.get(ty))
                    .flatten(),
                |interface| self.interfaces.get(interface),
            )
            .map_err(|interface| {
                format!(
                    "{}: interface {} is missing",
                    name.as_str(),
                    interface.as_str()
                )
            })?;
            for owner in owners {
                let laws_of = owner.invariants.iter();
                for invariant in laws_of.filter(|law| law.governs(owner.name.as_str())) {
                    let rule = invariant
                        .integrity_on(owner.name.as_str(), name)
                        .map_err(|e| format!("{}: {e}", owner.name.as_str()))?;
                    if let Some(rule) = rule {
                        laws.entry(name.clone()).or_default().push(rule);
                    }
                }
            }
        }
        Ok(laws)
    }

    fn interfaces_of_each(&self) -> BTreeMap<String, BTreeSet<InterfaceName>> {
        let lookup = |name: &InterfaceName| self.interfaces.get(name);
        self.implements
            .keys()
            .map(|name| {
                let lineage = ancestor_chain(&self.parents, name)
                    .into_iter()
                    .chain([name]);
                let owners = lineage
                    .filter_map(|ty| self.implements.get(ty))
                    .flatten()
                    .filter_map(lookup)
                    .flat_map(|interface| interface.contract_owners(lookup))
                    .map(|owner| owner.name.clone());
                (name.as_str().to_owned(), owners.collect())
            })
            .collect()
    }
}

pub(super) fn interfaces_of_each(
    artifacts: &[ArtifactEnvelope],
) -> Result<BTreeMap<String, BTreeSet<InterfaceName>>, String> {
    Ok(parse_hierarchy(artifacts)?.interfaces_of_each())
}

pub(super) fn interface_laws(artifacts: &[ArtifactEnvelope]) -> Result<LawsByType, String> {
    parse_hierarchy(artifacts)?.interface_laws()
}

pub(super) fn resolve(
    mut policy: V2Policy,
    artifacts: &[ArtifactEnvelope],
) -> Result<V2Policy, String> {
    carry_markings(&mut policy, artifacts)?;
    let hierarchy = parse_hierarchy(artifacts)?;
    if !hierarchy.parents.is_empty() {
        let own = policy.clone();
        for child in hierarchy.parents.keys() {
            let chain = ancestor_chain(&hierarchy.parents, child);
            inherit_rules(&mut policy, &own, &hierarchy.inheritable, child, &chain);
            inherit_metadata(&mut policy, &own, child, &chain);
        }
    }
    for (name, laws) in hierarchy.interface_laws()? {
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

fn names_in(value: &JsonValue, found: &mut BTreeSet<InterfaceName>) {
    match value {
        JsonValue::String(text) => {
            found.insert(InterfaceName(text.clone()));
        }
        JsonValue::Array(items) => items.iter().for_each(|item| names_in(item, found)),
        JsonValue::Object(fields) => {
            for (name, item) in fields {
                found.insert(InterfaceName(name.clone()));
                names_in(item, found);
            }
        }
        JsonValue::Null | JsonValue::Bool(_) | JsonValue::Number(_) => {}
    }
}

pub(super) fn stated_interfaces(
    value: &JsonValue,
    known: impl Fn(&InterfaceName) -> bool,
) -> Vec<InterfaceName> {
    let named: Vec<InterfaceName> = decode(value.clone()).unwrap_or_else(|_| {
        let mut found = BTreeSet::new();
        names_in(value, &mut found);
        found.into_iter().collect()
    });
    named.into_iter().filter(known).collect()
}

fn parse_hierarchy(artifacts: &[ArtifactEnvelope]) -> Result<Hierarchy, String> {
    let mut hierarchy = Hierarchy::default();
    let mut stated = Vec::new();
    for artifact in artifacts
        .iter()
        .filter(|a| a.kind() == ArtifactKind::Entity)
    {
        let entity: EntityWire = decode(artifact.payload.to_json_value())
            .map_err(|e| format!("{}: {e}", artifact.artifact_id))?;
        if let Some(interface) = entity.interface {
            let name = interface.name.clone();
            if hierarchy
                .interfaces
                .insert(name.clone(), interface)
                .is_some()
            {
                return Err(format!(
                    "{}: interface {} is declared more than once",
                    artifact.artifact_id,
                    name.as_str()
                ));
            }
        }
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
            if let Some(declared) = ext.object {
                extends = extends.or(declared.extends);
                stated.extend(
                    declared
                        .implements
                        .map(|value| (object.name.clone(), value)),
                );
            }
            let laws: Vec<RulePayloadV3> = ext
                .laws
                .into_iter()
                .chain(ext.ledgers.into_iter().filter_map(|ledger| ledger.law))
                .collect();
            if !laws.is_empty() {
                hierarchy
                    .inheritable
                    .entry(object.name.clone())
                    .or_default()
                    .extend(laws);
            }
        }
        hierarchy
            .implements
            .entry(object.name.clone())
            .or_default()
            .extend(object.implements);
        if let Some(parent) = extends {
            hierarchy.parents.insert(object.name, parent);
        }
    }
    for (name, value) in stated {
        let interfaces = stated_interfaces(&value, |interface| {
            hierarchy.interfaces.contains_key(interface)
        });
        hierarchy
            .implements
            .entry(name)
            .or_default()
            .extend(interfaces);
    }
    Ok(hierarchy)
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
    inheritable: &LawsByType,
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
