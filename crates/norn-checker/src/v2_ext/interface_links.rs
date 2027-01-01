use std::collections::{BTreeMap, BTreeSet};

use norn_ir::{
    ArtifactEnvelope, ArtifactKind, InterfaceDef, InterfaceLink, ObjectTypeName, ScopeRef,
};
use serde_json::Value;

use super::{Site, array, at, payload_json};
use crate::Diagnostic;
use crate::entity_scopes::scope_visible;
use crate::inherited_rules::RuleContracts;
use crate::interfaces::codes::DISJOINT_VIOLATION;
use crate::object_types::codes::{
    INTERFACE_LINK_TARGET_MISMATCH, INTERFACE_LINK_WIDENS_CARDINALITY, MISSING_INTERFACE_LINK,
};

const FORMS: [(&str, &str); 3] = [
    ("objectType", "name"),
    ("objectTypeExtension", "target"),
    ("interface", "name"),
];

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
    fn wider_than(self, asked: Self) -> Vec<&'static str> {
        let wider = [
            (
                asked.to_one && !self.to_one,
                "can lead to several records instead of one",
            ),
            (
                asked.from_one && !self.from_one,
                "can come from several records instead of one",
            ),
            (
                asked.required && !self.required,
                "is optional instead of required",
            ),
        ];
        let told = wider.into_iter().filter(|(holds, _)| *holds);
        told.map(|(_, text)| text).collect()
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
    artifact: &'a ArtifactEnvelope,
    name: &'a str,
    form: &'static str,
}

#[derive(Default)]
struct Declared<'a> {
    holders: Vec<Holder<'a>>,
    links: BTreeMap<&'a str, Vec<(&'a ScopeRef, Link<'a>)>>,
}

impl<'a> Declared<'a> {
    fn of(entities: &[(&'a ArtifactEnvelope, &'a Value)]) -> Self {
        let mut found = Self::default();
        for &(artifact, payload) in entities {
            for (form, named) in FORMS {
                let stated = at(payload, &format!("/{form}"));
                let Some(name) = stated.get(named).and_then(Value::as_str) else {
                    continue;
                };
                if form != "objectTypeExtension" {
                    found.holders.push(Holder {
                        artifact,
                        name,
                        form,
                    });
                }
                let links = array(at(stated, "/links"));
                let links = links.iter().filter_map(Link::stated);
                let links = links.map(|link| (&artifact.scope, link));
                let held = found.links.entry(name).or_default();
                if form == "objectTypeExtension" {
                    held.splice(0..0, links);
                } else {
                    held.extend(links);
                }
            }
        }
        found
    }

    fn link(&self, rules: &RuleContracts, holder: &Holder<'_>, id: &str) -> Option<Link<'a>> {
        let name = ObjectTypeName(holder.name.to_owned());
        let mut owners = vec![&name];
        owners.extend(rules.ancestors(&name));
        owners.into_iter().find_map(|owner| {
            let links = self.links.get(owner.as_str()).into_iter().flatten();
            links
                .filter(|(scope, _)| scope_visible(&holder.artifact.scope, scope))
                .map(|(_, link)| *link)
                .find(|link| link.id == id)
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
        for wider in link.ends.wider_than(asked.ends) {
            site.push(
                INTERFACE_LINK_WIDENS_CARDINALITY,
                &place,
                format!("link {id} of {name} {wider}, which interface {asks} requires"),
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
            let (first, second) = ((*one).min(other), (*one).max(other));
            if contracts.contains_key(other) && told.insert((first, second)) {
                site.push(
                    DISJOINT_VIOLATION,
                    &place,
                    format!("{name} has both {first} and {second}, which are disjoint"),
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

fn judge(entities: &[(&ArtifactEnvelope, &Value)]) -> Vec<Diagnostic> {
    let rules = RuleContracts::readable(entities.iter().map(|(artifact, _)| *artifact));
    let declared = Declared::of(entities);
    let mut out = Vec::new();
    for holder in &declared.holders {
        let contracts: BTreeMap<&str, &InterfaceDef> = rules
            .contracts_of(holder.name)
            .into_iter()
            .map(|contract| (contract.name.as_str(), contract))
            .collect();
        let mut site = Site {
            artifact: &holder.artifact.artifact_id,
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

fn shapes(artifacts: &[ArtifactEnvelope]) -> Vec<(&ArtifactEnvelope, Value)> {
    artifacts
        .iter()
        .filter(|artifact| artifact.kind() == ArtifactKind::Entity)
        .filter(|artifact| {
            let payload = artifact.payload.as_object_map();
            FORMS.iter().any(|(form, _)| payload.contains_key(*form))
        })
        .map(|artifact| (artifact, payload_json(artifact)))
        .collect()
}

fn pairs<'a>(
    shapes: &'a [(&'a ArtifactEnvelope, Value)],
) -> impl Iterator<Item = (&'a ArtifactEnvelope, &'a Value)> {
    shapes
        .iter()
        .map(|(artifact, payload)| (*artifact, payload))
}

pub(crate) fn check(artifacts: &[ArtifactEnvelope], base: &[ArtifactEnvelope]) -> Vec<Diagnostic> {
    let own = shapes(artifacts);
    if own.is_empty() {
        return Vec::new();
    }
    let submitted: BTreeSet<&str> = artifacts
        .iter()
        .map(|artifact| artifact.artifact_id.as_str())
        .collect();
    let below = shapes(base);
    let kept =
        pairs(&below).filter(|(artifact, _)| !submitted.contains(artifact.artifact_id.as_str()));
    let entities: Vec<_> = kept.chain(pairs(&own)).collect();
    let mut found = judge(&entities);
    let by_these = |finding: &Diagnostic| {
        let named = finding.artifact_id.as_deref();
        named.is_some_and(|named| submitted.contains(named))
    };
    if found.iter().all(by_these) {
        return found;
    }
    let before = judge(&pairs(&below).collect::<Vec<_>>());
    found.retain(|finding| by_these(finding) || !before.contains(finding));
    found
}
