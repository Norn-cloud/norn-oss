use std::collections::{BTreeMap, BTreeSet};

use norn_ir::{
    ArtifactEnvelope, ArtifactKind, InterfaceDef, InterfaceLink, Multiplicity, ObjectTypeName,
    ScopeRef,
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
        Some(Self {
            id: at(link, "/id").as_str()?,
            target: at(link, "/target").as_str()?,
            ends: Ends {
                to_one: at(link, "/cardinality/to").as_str() == Some("one"),
                from_one: at(link, "/cardinality/from").as_str() == Some("one"),
                required: at(link, "/cardinality/required") == &Value::Bool(true),
            },
        })
    }

    fn asked(link: &'a InterfaceLink) -> Self {
        Self {
            id: link.id.as_str(),
            target: link.target.as_str(),
            ends: Ends {
                to_one: link.cardinality.to == Multiplicity::One,
                from_one: link.cardinality.from == Multiplicity::One,
                required: link.cardinality.required,
            },
        }
    }
}

struct Role<'a> {
    scope: &'a ScopeRef,
    source: &'a str,
    link: Link<'a>,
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
    roles: BTreeMap<String, Vec<Role<'a>>>,
}

impl<'a> Declared<'a> {
    fn of(entities: &[(&'a ArtifactEnvelope, &'a Value)], rules: &RuleContracts) -> Self {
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
                if form != "interface" {
                    for link in links {
                        let Some(role) = at(link, "/inverse").as_str() else {
                            continue;
                        };
                        let every = found.roles.entry(role.to_owned()).or_default();
                        every.extend(Link::stated(link).map(|link| Role {
                            scope: &artifact.scope,
                            source: name,
                            link,
                        }));
                    }
                }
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
        found.add_inherited_roles(rules);
        found
    }

    fn add_inherited_roles(&mut self, rules: &RuleContracts) {
        let mut named = Vec::new();
        for holder in self.holders.iter().filter(|held| held.form == "objectType") {
            let name = ObjectTypeName(holder.name.to_owned());
            for (_, role) in rules.roles_of(&name) {
                let link = self.link(rules, holder, &role.id);
                named.extend(role.inverse.zip(link).map(|(inverse, link)| {
                    let (scope, source) = (&holder.artifact.scope, holder.name);
                    let role = Role {
                        scope,
                        source,
                        link,
                    };
                    (inverse, role)
                }));
            }
        }
        for (inverse, role) in named {
            self.roles.entry(inverse).or_default().push(role);
        }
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

    fn role_misfits(&self, rules: &RuleContracts, holder: &Holder<'_>, asked: &Link<'_>) -> bool {
        let inverses = self.roles.get(asked.id).into_iter().flatten();
        let mut inverses = inverses.filter(|role| {
            scope_visible(&holder.artifact.scope, role.scope)
                && leads_to(rules, holder.name, role.link.target)
        });
        !inverses.all(|role| {
            leads_to(rules, role.source, asked.target)
                && (!asked.ends.to_one || role.link.ends.from_one)
                && (!asked.ends.from_one || role.link.ends.to_one)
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
            } else if holder.form == "objectType" && declared.role_misfits(rules, holder, &asked) {
                site.push(
                    MISSING_INTERFACE_LINK,
                    &place,
                    format!(
                        "interface {asks} requires link {id}. On {name} that name is the inverse of a link that does not fit it"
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
    let declared = Declared::of(entities, &rules);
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
