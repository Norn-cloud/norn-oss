use std::collections::{BTreeMap, BTreeSet};

use norn_ir::{ArtifactEnvelope, ArtifactKind, InterfaceDef, InterfaceLink, ObjectTypeName};
use serde_json::Value;

use super::{Site, array, at, payload_json};
use crate::Diagnostic;
use crate::inherited_rules::RuleContracts;
use crate::interfaces::codes::DISJOINT_VIOLATION;
use crate::object_types::codes::{
    INTERFACE_LINK_TARGET_MISMATCH, INTERFACE_LINK_WIDENS_CARDINALITY, MISSING_INTERFACE_LINK,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Link<'a> {
    id: &'a str,
    target: &'a str,
    ends: Ends,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Ends {
    to_one: bool,
    from_one: bool,
    required: bool,
}

impl Ends {
    const fn within(self, asked: Self) -> bool {
        (self.to_one || !asked.to_one)
            && (self.from_one || !asked.from_one)
            && (self.required || !asked.required)
    }
}

impl<'a> Link<'a> {
    fn stated(link: &'a Value) -> Option<Self> {
        let one = |end: &str| at(link, end).as_str() == Some("one");
        Some(Self {
            id: at(link, "/id").as_str()?,
            target: at(link, "/target").as_str()?,
            ends: Ends {
                to_one: one("/cardinality/to"),
                from_one: one("/cardinality/from"),
                required: at(link, "/cardinality/required") == &Value::Bool(true),
            },
        })
    }

    fn asked(link: &'a InterfaceLink) -> Self {
        let one = |end| end == norn_ir::Multiplicity::One;
        Self {
            id: link.id.as_str(),
            target: link.target.as_str(),
            ends: Ends {
                to_one: one(link.cardinality.to),
                from_one: one(link.cardinality.from),
                required: link.cardinality.required,
            },
        }
    }
}

struct Holder<'a> {
    artifact: &'a str,
    name: &'a str,
    form: &'static str,
}

#[derive(Default)]
struct Declared<'a> {
    holders: Vec<Holder<'a>>,
    links: BTreeMap<&'a str, Vec<Link<'a>>>,
    stated_by: BTreeMap<&'a str, BTreeSet<&'a str>>,
}

impl<'a> Declared<'a> {
    fn of(entities: &'a [(&'a ArtifactEnvelope, Value)]) -> Self {
        let mut found = Self::default();
        for (artifact, payload) in entities {
            let artifact = artifact.artifact_id.as_str();
            for (form, named) in [
                ("objectType", "name"),
                ("objectTypeExtension", "target"),
                ("interface", "name"),
            ] {
                let stated = at(payload, &format!("/{form}"));
                let Some(name) = stated.get(named).and_then(Value::as_str) else {
                    continue;
                };
                found.stated_by.entry(name).or_default().insert(artifact);
                if form != "objectTypeExtension" {
                    found.holders.push(Holder {
                        artifact,
                        name,
                        form,
                    });
                }
                let links = array(at(stated, "/links"));
                let links = links.iter().filter_map(Link::stated);
                found.links.entry(name).or_default().extend(links);
            }
        }
        found
    }

    fn link(&self, rules: &RuleContracts, holder: &Holder<'_>, id: &str) -> Option<Link<'a>> {
        let name = ObjectTypeName(holder.name.to_owned());
        let mut owners = vec![&name];
        owners.extend(rules.ancestors(&name));
        owners.into_iter().find_map(|owner| {
            let mut links = self.links.get(owner.as_str()).into_iter().flatten();
            links.find(|link| link.id == id).copied()
        })
    }
}

fn leads_to(rules: &RuleContracts, target: &str, asked: &str) -> bool {
    let name = ObjectTypeName(target.to_owned());
    target == asked
        || rules
            .ancestors(&name)
            .into_iter()
            .any(|above| above.as_str() == asked)
        || rules
            .contracts_of(target)
            .into_iter()
            .any(|contract| contract.name.as_str() == asked)
}

fn broken_links(
    site: &mut Site<'_>,
    (declared, rules): (&Declared<'_>, &RuleContracts),
    holder: &Holder<'_>,
    contract: &InterfaceDef,
) {
    let (name, asks) = (holder.name, contract.name.as_str());
    let place = format!("/payload/{}", holder.form);
    for asked in contract.links.iter().map(Link::asked) {
        let id = asked.id;
        let Some(link) = declared.link(rules, holder, id) else {
            if asked.ends.required && holder.form == "objectType" {
                site.push(
                    MISSING_INTERFACE_LINK,
                    &place,
                    format!(
                        "interface {asks} requires link {id}, which {name} neither declares nor inherits"
                    ),
                );
            }
            continue;
        };
        if !leads_to(rules, link.target, asked.target) {
            site.push(
                INTERFACE_LINK_TARGET_MISMATCH,
                &place,
                format!(
                    "link {id} of {name} targets {}. Interface {asks} requires {} or a narrowing of it",
                    link.target, asked.target
                ),
            );
        }
        if !link.ends.within(asked.ends) {
            site.push(
                INTERFACE_LINK_WIDENS_CARDINALITY,
                &place,
                format!(
                    "link {id} of {name} has a wider cardinality than interface {asks} requires"
                ),
            );
        }
    }
}

fn clashes(
    site: &mut Site<'_>,
    rules: &RuleContracts,
    holder: &Holder<'_>,
    contracts: &BTreeMap<&str, &InterfaceDef>,
) {
    let name = holder.name;
    let place = format!("/payload/{}", holder.form);
    let mut told = BTreeSet::new();
    for (one, contract) in contracts {
        for other in &contract.disjoint_with {
            let other = other.as_str();
            let pair = BTreeSet::from([*one, other]);
            if contracts.contains_key(other) && told.insert(pair) {
                site.push(
                    DISJOINT_VIOLATION,
                    &place,
                    format!("{name} has both {one} and {other}, which are disjoint"),
                );
            }
        }
    }
    if holder.form != "interface" {
        return;
    }
    let Some(own) = contracts.get(name) else {
        return;
    };
    for (index, other) in own.disjoint_with.iter().enumerate() {
        if !rules.is_interface(other.as_str()) {
            site.push(
                DISJOINT_VIOLATION,
                &format!("{place}/disjointWith/{index}"),
                format!(
                    "disjointWith of {name} names no interface: {}",
                    other.as_str()
                ),
            );
        }
    }
}

pub(crate) fn check(artifacts: &[ArtifactEnvelope], base: &[ArtifactEnvelope]) -> Vec<Diagnostic> {
    let is_entity = |artifact: &&ArtifactEnvelope| artifact.kind() == ArtifactKind::Entity;
    let submitted: BTreeSet<&str> = artifacts
        .iter()
        .filter(is_entity)
        .map(|artifact| artifact.artifact_id.as_str())
        .collect();
    let mut out = Vec::new();
    if submitted.is_empty() {
        return out;
    }
    let kept = base
        .iter()
        .filter(is_entity)
        .filter(|artifact| !submitted.contains(artifact.artifact_id.as_str()));
    let entities: Vec<_> = kept
        .chain(artifacts.iter().filter(is_entity))
        .map(|artifact| (artifact, payload_json(artifact)))
        .collect();
    let rules = RuleContracts::readable(entities.iter().map(|(artifact, _)| *artifact));
    let declared = Declared::of(&entities);
    for holder in &declared.holders {
        let contracts: BTreeMap<&str, &InterfaceDef> = rules
            .contracts_of(holder.name)
            .into_iter()
            .map(|contract| (contract.name.as_str(), contract))
            .collect();
        let name = ObjectTypeName(holder.name.to_owned());
        let above = rules.ancestors(&name);
        let above = above.into_iter().map(ObjectTypeName::as_str);
        let concerns = above.chain([holder.name]).chain(contracts.keys().copied());
        let mut changed = concerns
            .filter_map(|owner| declared.stated_by.get(owner))
            .flatten()
            .filter(|artifact| submitted.contains(**artifact));
        let Some(first) = changed.next() else {
            continue;
        };
        let artifact = if submitted.contains(holder.artifact) {
            holder.artifact
        } else {
            *first
        };
        let mut site = Site {
            artifact,
            out: &mut out,
        };
        clashes(&mut site, &rules, holder, &contracts);
        let asked = contracts.values();
        for contract in asked.filter(|contract| contract.name.as_str() != holder.name) {
            broken_links(&mut site, (&declared, &rules), holder, contract);
        }
    }
    out
}
