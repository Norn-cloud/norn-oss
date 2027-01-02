use std::collections::{BTreeMap, BTreeSet};

use norn_ir::v2::core::RulePayloadV3;
use norn_ir::{
    ArtifactEnvelope, ArtifactKind, InterfaceDef, InterfaceName, Invariant, JsonValue,
    ObjectTypeName,
};

use crate::v2_ext::EXTENSION_KEY;

pub type Parents = BTreeMap<ObjectTypeName, ObjectTypeName>;
type StatedLinks = Vec<(String, String)>;
pub type RulesByType = BTreeMap<ObjectTypeName, Vec<RulePayloadV3>>;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct UnreadRule {
    pub owner: String,
    pub place: String,
    pub reason: String,
}

impl std::fmt::Display for UnreadRule {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.owner, self.reason)
    }
}

#[derive(Debug, Clone, Default)]
pub struct AddedRules {
    pub rules: Vec<RulePayloadV3>,
    pub unread: Vec<UnreadRule>,
    pub repeated: Vec<UnreadRule>,
    pub missing: Vec<UnreadRule>,
}

impl AddedRules {
    #[must_use]
    pub const fn is_complete(&self) -> bool {
        self.unread.is_empty() && self.repeated.is_empty() && self.missing.is_empty()
    }

    fn hold(&mut self, owner: &str, invariant: &Invariant, target: &ObjectTypeName) {
        match invariant.integrity_on(owner, target) {
            Ok(rule) => self.rules.extend(rule),
            Err(reason) => self.unread.push(UnreadRule {
                owner: owner.to_owned(),
                place: format!("invariants/{}", invariant.id.as_str()),
                reason,
            }),
        }
    }

    fn complete(self) -> Result<Vec<RulePayloadV3>, String> {
        match self.unread.first().or_else(|| self.missing.first()) {
            Some(unread) => Err(unread.to_string()),
            None => Ok(self.rules),
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct RuleContracts {
    parents: Parents,
    forms: RulesByType,
    invariants: BTreeMap<ObjectTypeName, Vec<Invariant>>,
    implements: BTreeMap<ObjectTypeName, Vec<InterfaceName>>,
    interfaces: BTreeMap<InterfaceName, InterfaceDef>,
    links: BTreeMap<ObjectTypeName, Option<StatedLinks>>,
    sealed_links: BTreeSet<(ObjectTypeName, String)>,
    repeated: BTreeMap<String, Vec<UnreadRule>>,
    unread: BTreeMap<String, Vec<UnreadRule>>,
}

struct Reading<'a> {
    artifact: &'a str,
    owner: String,
    unread: Vec<UnreadRule>,
}

pub(crate) fn member<'a>(value: &'a JsonValue, name: &str) -> Option<&'a JsonValue> {
    match value {
        JsonValue::Object(fields) => fields
            .get(name)
            .filter(|held| !matches!(held, JsonValue::Null)),
        JsonValue::Null
        | JsonValue::Bool(_)
        | JsonValue::Number(_)
        | JsonValue::String(_)
        | JsonValue::Array(_) => None,
    }
}

impl Reading<'_> {
    fn miss(&mut self, place: &str, reason: &str) {
        self.unread.push(UnreadRule {
            owner: self.artifact.to_owned(),
            place: format!("{}/{place}", self.owner),
            reason: reason.to_owned(),
        });
    }

    fn one<T>(&mut self, place: &str, read: Result<T, String>) -> Option<T> {
        match read {
            Ok(read) => Some(read),
            Err(error) => {
                self.miss(place, &error);
                None
            }
        }
    }

    fn each<T>(
        &mut self,
        place: &str,
        value: Option<&JsonValue>,
        read: impl Fn(&JsonValue) -> Result<T, String>,
    ) -> Vec<T> {
        let Some(value) = value else {
            return Vec::new();
        };
        let JsonValue::Array(items) = value else {
            self.miss(place, "expected a list");
            return Vec::new();
        };
        items
            .iter()
            .enumerate()
            .filter_map(|(index, item)| self.one(&format!("{place}/{index}"), read(item)))
            .collect()
    }
}

fn stated_links(value: &JsonValue) -> Option<StatedLinks> {
    let JsonValue::Array(links) = value else {
        return None;
    };
    let text = |link: &JsonValue, name: &str| member(link, name)?.decode::<String>().ok();
    let read = links
        .iter()
        .map(|link| Some((text(link, "id")?, text(link, "target")?)));
    read.collect()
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

pub fn stated_interfaces(
    value: &JsonValue,
    known: impl Fn(&InterfaceName) -> bool,
) -> Vec<InterfaceName> {
    let named: Vec<InterfaceName> = value.decode().unwrap_or_else(|_| {
        let mut found = BTreeSet::new();
        names_in(value, &mut found);
        found.into_iter().collect()
    });
    named.into_iter().filter(known).collect()
}

fn complete<'a>(
    names: impl Iterator<Item = &'a ObjectTypeName>,
    added: impl Fn(&ObjectTypeName) -> AddedRules,
) -> Result<RulesByType, String> {
    let mut rules = RulesByType::new();
    for name in names {
        let found = added(name).complete()?;
        if !found.is_empty() {
            rules.insert(name.clone(), found);
        }
    }
    Ok(rules)
}

impl RuleContracts {
    pub fn of_artifacts(artifacts: &[ArtifactEnvelope]) -> Result<Self, String> {
        let contracts = Self::readable(artifacts);
        let unread = contracts.repeated.values().chain(contracts.unread.values());
        match unread.flatten().next() {
            Some(unread) => Err(unread.to_string()),
            None => Ok(contracts),
        }
    }

    pub fn readable<'a>(artifacts: impl IntoIterator<Item = &'a ArtifactEnvelope>) -> Self {
        let mut contracts = Self::default();
        let mut stated = Vec::new();
        for artifact in artifacts {
            if artifact.kind() == ArtifactKind::Entity {
                contracts.entity(artifact, &mut stated);
            }
        }
        for (name, value) in stated {
            let known = |interface: &InterfaceName| {
                contracts.interfaces.contains_key(interface)
                    || contracts.unread.contains_key(interface.as_str())
            };
            let interfaces = stated_interfaces(&value, known);
            contracts
                .implements
                .entry(name)
                .or_default()
                .extend(interfaces);
        }
        contracts
    }

    fn entity(
        &mut self,
        artifact: &ArtifactEnvelope,
        stated: &mut Vec<(ObjectTypeName, JsonValue)>,
    ) {
        let payload = artifact.payload.as_object_map();
        let field = |name: &str| {
            payload
                .get(name)
                .filter(|held| !matches!(held, JsonValue::Null))
        };
        if let Some(value) = field("interface") {
            self.interface(&artifact.artifact_id, value);
        }
        let Some(object) = field("objectType") else {
            return;
        };
        let mut reading = Reading {
            artifact: &artifact.artifact_id,
            owner: String::new(),
            unread: Vec::new(),
        };
        let Some(name) = member(object, "name")
            .and_then(|name| reading.one::<ObjectTypeName>("name", name.decode()))
        else {
            reading.miss("name", "the object type has no readable name");
            self.unread
                .entry(String::new())
                .or_default()
                .append(&mut reading.unread);
            return;
        };
        name.as_str().clone_into(&mut reading.owner);
        let mut extends: Option<ObjectTypeName> =
            member(object, "extends").and_then(|parent| reading.one("extends", parent.decode()));
        let implements: Vec<InterfaceName> = reading.each(
            "implements",
            member(object, "implements"),
            JsonValue::decode,
        );
        let invariants: Vec<Invariant> = reading.each(
            "invariants",
            member(object, "invariants"),
            JsonValue::decode,
        );
        let mut parent_unread = extends.is_none() && member(object, "extends").is_some();
        let form = field("extensions").and_then(|held| member(held, EXTENSION_KEY));
        if let Some(form) = form {
            let mut rules: Vec<RulePayloadV3> =
                reading.each("laws", member(form, "laws"), JsonValue::decode);
            let ledgers: Vec<JsonValue> =
                reading.each("ledgers", member(form, "ledgers"), JsonValue::decode);
            for (index, ledger) in ledgers.iter().enumerate() {
                let law = member(ledger, "law");
                let place = format!("ledgers/{index}/law");
                rules
                    .extend(law.and_then(|law| reading.one::<RulePayloadV3>(&place, law.decode())));
            }
            if !rules.is_empty() {
                self.forms.entry(name.clone()).or_default().extend(rules);
            }
            if let Some(declared) = member(form, "object") {
                let parent = member(declared, "extends");
                let parent =
                    parent.and_then(|parent| reading.one("object/extends", parent.decode()));
                parent_unread |= parent.is_none() && member(declared, "extends").is_some();
                extends = extends.or(parent);
                let interfaces = member(declared, "implements").cloned();
                stated.extend(interfaces.map(|value| (name.clone(), value)));
            }
            self.record_reversal_sealed_links(form);
        }
        let links = member(object, "links").map_or_else(|| Some(Vec::new()), stated_links);
        let held = self
            .links
            .entry(name.clone())
            .or_insert_with(|| Some(Vec::new()));
        *held = held
            .take()
            .zip(links.filter(|_| !parent_unread))
            .map(|(held, links)| held.into_iter().chain(links).collect());
        self.implements
            .entry(name.clone())
            .or_default()
            .extend(implements);
        self.invariants
            .entry(name.clone())
            .or_default()
            .extend(invariants);
        if !reading.unread.is_empty() {
            self.unread
                .entry(name.as_str().to_owned())
                .or_default()
                .append(&mut reading.unread);
        }
        if let Some(parent) = extends {
            self.parents.insert(name, parent);
        }
    }

    fn record_reversal_sealed_links(&mut self, form: &JsonValue) {
        if let Some(rev) = member(form, "reversal")
            && let Ok(spec) = rev.decode::<norn_ir::v2::ReversalSpec>()
        {
            self.sealed_links
                .insert((spec.event.clone(), spec.link.as_str().to_owned()));
            if let Some(chain) = spec.chain {
                self.sealed_links
                    .insert((spec.event, chain.previous_link.as_str().to_owned()));
                self.sealed_links
                    .insert((chain.parent, chain.latest_link.as_str().to_owned()));
            }
        }
    }

    fn interface(&mut self, artifact: &str, value: &JsonValue) {
        let named = member(value, "name").and_then(|name| name.decode::<InterfaceName>().ok());
        let owner = named.map_or_else(String::new, |name| name.as_str().to_owned());
        let mut reading = Reading {
            artifact,
            owner: owner.clone(),
            unread: Vec::new(),
        };
        let Some(interface) = reading.one::<InterfaceDef>("interface", value.decode()) else {
            self.unread
                .entry(owner)
                .or_default()
                .append(&mut reading.unread);
            return;
        };
        if self
            .interfaces
            .insert(interface.name.clone(), interface)
            .is_some()
        {
            let reason = format!("interface {owner} is declared more than once");
            let repeated = self.repeated.entry(owner.clone()).or_default();
            repeated.push(UnreadRule {
                owner: artifact.to_owned(),
                place: owner,
                reason,
            });
        }
    }

    #[must_use]
    pub const fn parents(&self) -> &Parents {
        &self.parents
    }

    #[must_use]
    pub fn ancestors<'a>(&'a self, child: &'a ObjectTypeName) -> Vec<&'a ObjectTypeName> {
        let mut chain = Vec::new();
        let mut seen = BTreeSet::from([child]);
        let mut at = child;
        while let Some(parent) = self.parents.get(at).filter(|parent| seen.insert(*parent)) {
            chain.push(parent);
            at = parent;
        }
        chain
    }

    #[must_use]
    pub fn link_target(&self, name: &ObjectTypeName, link: &str) -> Option<&str> {
        for owner in [name].into_iter().chain(self.ancestors(name)) {
            let links = self.links.get(owner)?.as_ref()?;
            if let Some((_, target)) = links.iter().find(|(held, _)| held.as_str() == link) {
                return Some(target.as_str());
            }
        }
        None
    }

    #[must_use]
    pub fn is_sealed_link(&self, name: &ObjectTypeName, link: &str) -> bool {
        self.ancestors(name).into_iter().chain([name]).any(|owner| {
            self.sealed_links
                .contains(&(owner.clone(), link.to_owned()))
        })
    }

    #[must_use]
    pub fn links_in_lineage(&self, name: &ObjectTypeName) -> Option<Vec<(&str, &str)>> {
        let mut found = Vec::new();
        for owner in self.ancestors(name).into_iter().chain([name]) {
            let links = self.links.get(owner)?.as_ref()?;
            found.extend(
                links
                    .iter()
                    .filter(|(link, _)| !self.sealed_links.contains(&(owner.clone(), link.clone())))
                    .map(|(link, target)| (link.as_str(), target.as_str())),
            );
        }
        Some(found)
    }

    #[must_use]
    pub fn forms_above(&self, child: &ObjectTypeName) -> Vec<RulePayloadV3> {
        let own = self.forms.get(child).into_iter().flatten();
        let invariants = self.invariants.get(child).into_iter().flatten();
        let integrity = invariants.filter(|held| held.classification.is_integrity());
        let mut ids: BTreeSet<String> = own
            .map(|rule| rule.rule_id.clone())
            .chain(integrity.map(|held| Invariant::law_id(child.as_str(), held.id.as_str())))
            .collect();
        let mut by_ancestor = Vec::new();
        for ancestor in self.ancestors(child) {
            let held = self.forms.get(ancestor).into_iter().flatten();
            let kept: Vec<_> = held
                .filter(|rule| ids.insert(rule.rule_id.clone()))
                .cloned()
                .collect();
            by_ancestor.push(kept);
        }
        by_ancestor.into_iter().rev().flatten().collect()
    }

    #[must_use]
    pub fn unread_of(&self, name: &ObjectTypeName) -> Vec<UnreadRule> {
        let mut own = AddedRules::default();
        for invariant in self.invariants.get(name).into_iter().flatten() {
            own.hold(name.as_str(), invariant, name);
        }
        own.unread
    }

    #[must_use]
    pub fn invariants_above(&self, child: &ObjectTypeName) -> AddedRules {
        let mut added = AddedRules::default();
        for ancestor in self.ancestors(child).into_iter().rev() {
            for invariant in self.invariants.get(ancestor).into_iter().flatten() {
                added.hold(ancestor.as_str(), invariant, child);
            }
        }
        added
    }

    fn stated_by_lineage(&self, name: &ObjectTypeName) -> Vec<&InterfaceName> {
        let mut found = Vec::new();
        found.extend(self.implements.get(name).into_iter().flatten());
        for ancestor in self.ancestors(name) {
            found.extend(self.implements.get(ancestor).into_iter().flatten());
        }
        found
    }

    #[must_use]
    pub fn inherits_lifecycle(&self, name: &ObjectTypeName, property: &str) -> bool {
        let lookup = |name: &InterfaceName| self.interfaces.get(name);
        self.stated_by_lineage(name)
            .into_iter()
            .filter_map(lookup)
            .flat_map(|interface| interface.contract_owners(lookup))
            .flat_map(|owner| &owner.lifecycles)
            .any(|lifecycle| lifecycle.property.as_str() == property)
    }

    #[must_use]
    pub fn interface_rules(&self, name: &ObjectTypeName) -> AddedRules {
        let mut added = AddedRules::default();
        let (known, missing): (Vec<_>, Vec<_>) = self
            .stated_by_lineage(name)
            .into_iter()
            .partition(|interface| self.interfaces.contains_key(*interface));
        for interface in missing {
            added.missing.push(UnreadRule {
                owner: name.as_str().to_owned(),
                place: format!("implements/{}", interface.as_str()),
                reason: format!("interface {} is missing", interface.as_str()),
            });
        }
        let lookup = |interface: &InterfaceName| self.interfaces.get(interface);
        for owner in InterfaceDef::required_owners(known, lookup).unwrap_or_default() {
            let governing = |held: &&Invariant| held.governs(owner.name.as_str());
            for invariant in owner.invariants.iter().filter(governing) {
                added.hold(owner.name.as_str(), invariant, name);
            }
        }
        added
    }

    pub fn parent_invariants(&self) -> Result<RulesByType, String> {
        complete(self.parents.keys(), |child| self.invariants_above(child))
    }

    pub fn interface_laws(&self) -> Result<RulesByType, String> {
        complete(self.implements.keys(), |name| self.interface_rules(name))
    }

    #[must_use]
    pub fn added_to(&self, name: &ObjectTypeName) -> AddedRules {
        let mut added = AddedRules {
            rules: self.forms_above(name),
            ..AddedRules::default()
        };
        for found in [self.invariants_above(name), self.interface_rules(name)] {
            added.rules.extend(found.rules);
            added.unread.extend(found.unread);
            added.missing.extend(found.missing);
        }
        let lookup = |interface: &InterfaceName| self.interfaces.get(interface);
        let stated = self.stated_by_lineage(name);
        let extended: BTreeSet<&InterfaceName> = stated
            .iter()
            .filter_map(|interface| lookup(interface))
            .flat_map(|interface| interface.contract_owners(lookup))
            .flat_map(|interface| &interface.extends)
            .collect();
        for interface in &extended {
            let known = self.interfaces.contains_key(*interface)
                || self.unread.contains_key(interface.as_str())
                || stated.contains(interface);
            if !known {
                added.missing.push(UnreadRule {
                    owner: name.as_str().to_owned(),
                    place: format!("extends/{}", interface.as_str()),
                    reason: format!("interface {} is missing", interface.as_str()),
                });
            }
        }
        let interfaces = extended
            .into_iter()
            .chain(stated)
            .map(InterfaceName::as_str);
        let owners: BTreeSet<&str> = self
            .ancestors(name)
            .into_iter()
            .chain([name])
            .map(ObjectTypeName::as_str)
            .chain(interfaces)
            .collect();
        for owner in owners {
            let unread = self.unread.get(owner).into_iter().flatten();
            added.unread.extend(unread.cloned());
            let repeated = self.repeated.get(owner).into_iter().flatten();
            added.repeated.extend(repeated.cloned());
        }
        added
    }

    #[must_use]
    pub fn interfaces_of_each(&self) -> BTreeMap<String, BTreeSet<InterfaceName>> {
        let lookup = |name: &InterfaceName| self.interfaces.get(name);
        self.implements
            .keys()
            .map(|name| {
                let owners = self
                    .stated_by_lineage(name)
                    .into_iter()
                    .filter_map(lookup)
                    .flat_map(|interface| interface.contract_owners(lookup))
                    .map(|owner| owner.name.clone());
                (name.as_str().to_owned(), owners.collect())
            })
            .collect()
    }
}
