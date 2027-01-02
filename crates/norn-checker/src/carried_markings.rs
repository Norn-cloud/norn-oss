use std::collections::{BTreeMap, BTreeSet, btree_map::Entry};

use norn_ir::Keyed as _;
use norn_ir::marking_wire::{EntityMarkings, Members, NamedWire, SharedWire};
use norn_ir::{
    ArtifactEnvelope, ArtifactKind, InterfaceDef, MarkingId, ObjectTypeDef, ObjectTypeExtension,
    Property, PropertyType,
};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CarriedMarkings {
    pub whole: BTreeSet<MarkingId>,
    pub properties: BTreeMap<String, BTreeSet<MarkingId>>,
}

impl CarriedMarkings {
    fn hold(&mut self, statement: &Statement) {
        let place = match &statement.property {
            None => &mut self.whole,
            Some(property) => self.properties.entry(property.clone()).or_default(),
        };
        place.insert(statement.marking.clone());
    }

    pub fn property(&self, property: &str) -> impl Iterator<Item = &MarkingId> {
        self.properties.get(property).into_iter().flatten()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum StatedIn {
    ObjectType,
    ObjectForm,
    SharedType(String),
    Extension,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct StatedElsewhere {
    pub owner: String,
    pub stated: StatedIn,
    pub property: Option<String>,
    pub marking: MarkingId,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Statement {
    property: Option<String>,
    marking: MarkingId,
    stated: StatedIn,
}

type Statements = BTreeSet<Statement>;

#[derive(Debug, Clone, Default)]
struct Contract {
    interface: bool,
    forms: BTreeSet<StatedIn>,
    parents: Members<String>,
    own: Members<Statement>,
}

impl Contract {
    fn is_own(&self, statement: &Statement) -> bool {
        self.own.stated.contains(statement) || self.own.guessed.contains(statement)
    }
}

#[derive(Debug, Clone, Default)]
pub struct MarkingContracts {
    declared: BTreeMap<String, Contract>,
    added: BTreeMap<String, Statements>,
}

fn stated<T: Ord>(found: impl IntoIterator<Item = T>) -> Members<T> {
    Members {
        stated: found.into_iter().collect(),
        ..Members::default()
    }
}

fn direct<'a>(
    stated: &StatedIn,
    property: Option<&str>,
    markings: impl IntoIterator<Item = &'a MarkingId>,
) -> Statements {
    markings
        .into_iter()
        .map(|marking| Statement {
            property: property.map(str::to_owned),
            marking: marking.clone(),
            stated: stated.clone(),
        })
        .collect()
}

#[derive(Default)]
pub(crate) struct SharedTypes<'a>(BTreeMap<&'a str, Vec<&'a SharedWire>>);

impl<'a> SharedTypes<'a> {
    pub(crate) fn of(payloads: impl IntoIterator<Item = &'a EntityMarkings>) -> Self {
        let mut shared = Self::default();
        let payloads = payloads.into_iter();
        for definition in payloads.flat_map(|payload| &payload.property_types) {
            let same = shared.0.entry(definition.name.as_str()).or_default();
            same.push(definition);
        }
        shared
    }

    fn reached<'b>(
        &'b self,
        uses: impl IntoIterator<Item = &'b str>,
    ) -> Vec<(&'b str, &'b SharedWire)> {
        let mut found = Vec::new();
        let mut seen = BTreeSet::new();
        let mut pending: Vec<&str> = uses.into_iter().collect();
        while let Some(name) = pending.pop() {
            if seen.insert(name) {
                for definition in self.0.get(name).into_iter().flatten() {
                    found.push((name, *definition));
                    pending.extend(definition.shape.shared_types());
                }
            }
        }
        found
    }

    pub(crate) fn marked<'b>(
        &'b self,
        uses: impl IntoIterator<Item = &'b str>,
    ) -> BTreeSet<(&'b str, &'b MarkingId)> {
        self.reached(uses)
            .into_iter()
            .flat_map(|(name, definition)| {
                let markings = definition.markings.iter();
                markings.map(move |marking| (name, marking))
            })
            .collect()
    }

    fn used<'b>(&'b self, property: &str, uses: impl IntoIterator<Item = &'b str>) -> Statements {
        self.reached(uses)
            .into_iter()
            .flat_map(|(name, definition)| {
                let stated = StatedIn::SharedType(name.to_owned());
                direct(&stated, Some(property), &definition.markings)
            })
            .collect()
    }

    fn named(&self, stated: &StatedIn, properties: &[NamedWire]) -> Statements {
        properties
            .iter()
            .flat_map(|property| {
                let mut found = direct(stated, Some(&property.id), &property.markings);
                found.extend(self.used(&property.id, property.shape.shared_types()));
                found
            })
            .collect()
    }
}

fn defined(
    properties: &[Property],
    shared: impl Fn(&PropertyType) -> BTreeSet<MarkingId>,
) -> Statements {
    properties
        .iter()
        .flat_map(|property| {
            let held = shared(&property.property_type);
            let markings = held.iter().chain(&property.markings);
            direct(&StatedIn::ObjectType, Some(property.id.as_str()), markings)
        })
        .collect()
}

impl MarkingContracts {
    pub fn of_artifacts<'a>(
        artifacts: impl IntoIterator<Item = &'a ArtifactEnvelope>,
    ) -> Result<Self, String> {
        artifacts
            .into_iter()
            .filter(|artifact| artifact.kind() == ArtifactKind::Entity)
            .map(|artifact| {
                serde_json::from_value::<EntityMarkings>(crate::ir_json::object_to_serde(
                    artifact.payload.as_object_map(),
                ))
                .map_err(|error| format!("{}: {error}", artifact.artifact_id))
            })
            .collect::<Result<Vec<_>, _>>()
            .map(Self::of_payloads)
    }

    #[must_use]
    pub fn of_payloads(payloads: impl IntoIterator<Item = EntityMarkings>) -> Self {
        let payloads: Vec<EntityMarkings> = payloads.into_iter().collect();
        let shared = SharedTypes::of(&payloads);
        let mut contracts = Self::default();
        for payload in &payloads {
            contracts.entity(payload, &shared);
        }
        contracts
    }

    fn entity(&mut self, payload: &EntityMarkings, shared: &SharedTypes<'_>) {
        let mut contract = Contract::default();
        let mut names = BTreeSet::new();
        if let Some(object) = &payload.object_type {
            names.insert(object.name.clone());
            contract.forms.insert(StatedIn::ObjectType);
            contract
                .parents
                .stated
                .extend(object.extends.iter().chain(&object.implements).cloned());
            contract
                .own
                .stated
                .extend(direct(&StatedIn::ObjectType, None, &object.markings));
            contract
                .own
                .stated
                .extend(shared.named(&StatedIn::ObjectType, &object.properties));
        }
        if let Some(object) = payload.object_form() {
            names.extend(object.name);
            contract.forms.insert(StatedIn::ObjectForm);
            contract.parents.add(object.parents);
            let form = StatedIn::ObjectForm;
            contract.own.add(Members {
                stated: direct(&form, None, &object.markings.stated),
                guessed: direct(&form, None, &object.markings.guessed),
            });
            for (id, property) in &object.properties {
                let of = |markings: &BTreeSet<MarkingId>, uses: &BTreeSet<String>| {
                    let mut own = direct(&form, Some(id), markings);
                    own.extend(shared.used(id, uses.iter().map(String::as_str)));
                    own
                };
                contract.own.add(Members {
                    stated: of(&property.markings.stated, &property.shared.stated),
                    guessed: of(&property.markings.guessed, &property.shared.guessed),
                });
            }
        }
        for name in names {
            self.declare(name, contract.clone());
        }
        if let Some(interface) = &payload.interface {
            let mut own = direct(&StatedIn::ObjectType, None, &interface.markings);
            own.extend(shared.named(&StatedIn::ObjectType, &interface.properties));
            self.declare(
                interface.name.clone(),
                Contract {
                    interface: true,
                    forms: BTreeSet::from([StatedIn::ObjectType]),
                    parents: stated(interface.extends.iter().cloned()),
                    own: stated(own),
                },
            );
        }
        if let Some(extension) = &payload.object_type_extension {
            let own = shared.named(&StatedIn::Extension, &extension.properties);
            self.add(&extension.target, own);
        }
    }

    fn declare(&mut self, name: String, contract: Contract) {
        match self.declared.entry(name) {
            Entry::Vacant(place) => {
                place.insert(contract);
            }
            Entry::Occupied(mut held) => {
                let held = held.get_mut();
                held.interface &= contract.interface;
                held.forms.extend(contract.forms);
                held.parents.add(contract.parents);
                held.own.add(contract.own);
            }
        }
    }

    fn add(&mut self, target: &str, own: Statements) {
        self.added.entry(target.to_owned()).or_default().extend(own);
    }

    pub(crate) fn object_type(
        &mut self,
        def: &ObjectTypeDef,
        shared: impl Fn(&PropertyType) -> BTreeSet<MarkingId>,
    ) {
        let parents = def.extends.iter().map(|name| name.as_str().to_owned());
        let interfaces = def.implements.iter().map(|name| name.as_str().to_owned());
        let mut own = direct(&StatedIn::ObjectType, None, &def.markings);
        own.extend(defined(&def.properties, shared));
        self.declare(
            def.name.as_str().to_owned(),
            Contract {
                interface: false,
                forms: BTreeSet::from([StatedIn::ObjectType]),
                parents: stated(parents.chain(interfaces)),
                own: stated(own),
            },
        );
    }

    pub(crate) fn interface(
        &mut self,
        def: &InterfaceDef,
        shared: impl Fn(&PropertyType) -> BTreeSet<MarkingId>,
    ) {
        let mut own = direct(&StatedIn::ObjectType, None, &def.markings);
        for property in &def.properties {
            let held = shared(&property.property_type);
            own.extend(direct(
                &StatedIn::ObjectType,
                Some(property.id.as_str()),
                held.iter().chain(&property.markings),
            ));
        }
        self.declare(
            def.name.as_str().to_owned(),
            Contract {
                interface: true,
                forms: BTreeSet::from([StatedIn::ObjectType]),
                parents: stated(def.extends.iter().map(|name| name.as_str().to_owned())),
                own: stated(own),
            },
        );
    }

    pub(crate) fn extension(
        &mut self,
        def: &ObjectTypeExtension,
        shared: impl Fn(&PropertyType) -> BTreeSet<MarkingId>,
    ) {
        self.add(def.target.as_str(), defined(&def.properties, shared));
    }

    #[must_use]
    pub fn carried_by(&self, name: &str) -> CarriedMarkings {
        let mut carried = CarriedMarkings::default();
        for (_, own) in self.sources(name) {
            for statement in own {
                carried.hold(statement);
            }
        }
        carried
    }

    #[must_use]
    pub fn proven(&self, declared: &BTreeSet<MarkingId>) -> Self {
        let known = |statement: &Statement| declared.contains(&statement.marking);
        let mut proven = self.clone();
        for contract in proven.declared.values_mut() {
            contract.parents.guessed.clear();
            contract.own.guessed.clear();
            contract.own.stated.retain(known);
        }
        for added in proven.added.values_mut() {
            added.retain(known);
        }
        proven
    }

    #[must_use]
    pub fn carried_by_each(&self) -> BTreeMap<String, CarriedMarkings> {
        self.declared
            .keys()
            .chain(self.added.keys())
            .map(|name| (name.clone(), self.carried_by(name)))
            .keyed()
    }

    pub fn object_types(&self) -> impl Iterator<Item = &str> {
        self.declared
            .iter()
            .filter(|(_, contract)| !contract.interface)
            .map(|(name, _)| name.as_str())
    }

    #[must_use]
    pub fn kinds(&self, name: &str) -> BTreeSet<&str> {
        self.sources(name)
            .into_iter()
            .map(|(source, _)| source)
            .collect()
    }

    fn stated_by(&self, name: &str) -> CarriedMarkings {
        let mut stated = CarriedMarkings::default();
        if let Some(contract) = self.declared.get(name) {
            for statement in contract.own.stated.iter().chain(&contract.own.guessed) {
                let in_each_form = contract.forms.iter().all(|form| {
                    contract.is_own(&Statement {
                        stated: form.clone(),
                        ..statement.clone()
                    })
                });
                if in_each_form {
                    stated.hold(statement);
                }
            }
        }
        stated
    }

    #[must_use]
    pub fn stated_elsewhere(&self, name: &str) -> BTreeSet<StatedElsewhere> {
        let stated = self.stated_by(name);
        self.sources(name)
            .into_iter()
            .flat_map(|(owner, own)| own.iter().map(move |statement| (owner, statement)))
            .filter(|(_, statement)| {
                let known = |id: &str| stated.property(id).any(|own| *own == statement.marking);
                !stated.whole.contains(&statement.marking)
                    && !statement.property.as_deref().is_some_and(known)
            })
            .map(|(owner, statement)| StatedElsewhere {
                owner: owner.to_owned(),
                stated: statement.stated.clone(),
                property: statement.property.clone(),
                marking: statement.marking.clone(),
            })
            .collect()
    }

    fn sources(&self, name: &str) -> Vec<(&str, &Statements)> {
        let mut seen = BTreeSet::new();
        let mut pending: Vec<&str> = self
            .declared
            .get_key_value(name)
            .map(|(name, _)| name.as_str())
            .or_else(|| {
                self.added
                    .get_key_value(name)
                    .map(|(name, _)| name.as_str())
            })
            .into_iter()
            .collect();
        let mut sources = Vec::new();
        while let Some(next) = pending.pop() {
            if !seen.insert(next) {
                continue;
            }
            if let Some(contract) = self.declared.get(next) {
                sources.push((next, &contract.own.stated));
                sources.push((next, &contract.own.guessed));
                let parents = contract.parents.stated.iter();
                pending.extend(parents.chain(&contract.parents.guessed).map(String::as_str));
            }
            sources.extend(self.added.get(next).map(|added| (next, added)));
        }
        sources
    }
}
