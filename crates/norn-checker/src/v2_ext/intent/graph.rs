mod lineage;

use std::collections::{BTreeMap, BTreeSet};

use crate::entity_instance::{EffectiveCatalog, EffectiveKind};
use crate::entity_scopes::ScopedViews;
use norn_ir::v2::intent::{Intent, currency_metric, numeric_metric};
use norn_ir::v2::view::ViewIrV2;
use norn_ir::{ArtifactEnvelope, ArtifactKind};
use serde_json::Value;

use super::{Subject, Writer};
use crate::v2_ext::{EXT, SLOT, array, at, law_flow, laws};

pub(super) struct Declaration<'a> {
    pub owner: &'a str,
    pub pointer: String,
    pub intent: Intent,
}

pub(super) struct Invalid<'a> {
    pub owner: &'a str,
    pub pointer: String,
    pub reason: String,
}

pub(super) struct Measure<'a> {
    owner: &'a ArtifactEnvelope,
    pub raw: &'a Value,
    parsed: std::cell::OnceCell<Option<ViewIrV2>>,
}

impl Measure<'_> {
    pub(super) fn matches(&self, column: &str, unit: &str, scopes: &ScopedViews<'_>) -> bool {
        let Some(view) = self
            .parsed
            .get_or_init(|| serde_json::from_value(self.raw.clone()).ok())
        else {
            return false;
        };
        numeric_metric(view, column, unit, |field| {
            let catalog = scopes.known(self.owner).catalog();
            matches_unit(catalog, view, field, unit)
        })
    }
}

fn matches_unit(
    catalog: &EffectiveCatalog,
    view: &ViewIrV2,
    id: &norn_ir::PropertyId,
    unit: &str,
) -> bool {
    let root = view.from.as_str();
    let Some(field) = catalog
        .object_type_named(root)
        .and_then(Result::ok)
        .and_then(|object| object.property(id.as_str()))
        .filter(|property| !property.is_computed())
    else {
        return false;
    };
    let EffectiveKind::Base(norn_ir::PropertyType::Decimal {
        currency_source: Some(source),
        ..
    }) = &field.kind
    else {
        return true;
    };
    let Some(currency) = crate::metric_interchange::currency_source(catalog, root, source) else {
        return false;
    };
    if let EffectiveKind::Base(norn_ir::PropertyType::Enum { values }) = &currency.kind {
        currency_metric(
            view,
            source,
            values.iter().map(|value| value.value.as_str()),
            unit,
        )
    } else {
        currency_metric(view, source, norn_ir::ISO_4217.iter().copied(), unit)
    }
}

#[derive(Default)]
pub(super) struct Graph<'a> {
    pub subjects: BTreeMap<&'a str, Subject<'a>>,
    pub declarations: BTreeMap<String, Declaration<'a>>,
    pub invalid: Vec<Invalid<'a>>,
    pub catalog: super::registry::Registry<'a>,
    pub registry: BTreeMap<&'a str, Option<&'a Value>>,
    pub laws: BTreeMap<String, Option<&'a str>>,
    pub views: BTreeMap<&'a str, Option<Measure<'a>>>,
}

fn string<'a>(value: &'a Value, path: &str) -> Option<&'a str> {
    at(value, path).as_str()
}

impl<'a> Graph<'a> {
    pub(super) fn build(pool: &'a [(&'a ArtifactEnvelope, Value)], start: usize) -> Self {
        let mut graph = Self::default();
        let mut definitions = lineage::Definitions::default();
        for (index, (artifact, payload)) in pool.iter().enumerate() {
            let ext = at(payload, EXT);
            graph.catalog.include(artifact, payload, index < start);
            if artifact.kind() == ArtifactKind::Entity {
                definitions.include(&artifact.artifact_id, &artifact.scope, payload);
            }
            if let Some(raw) = ext.get("intents") {
                graph.declarations(artifact, raw);
            }
            if artifact.kind() == ArtifactKind::Entity
                && let Some(name) = string(payload, "/objectType/name")
            {
                if index < start && name.starts_with("goals.") {
                    graph
                        .registry
                        .entry(name)
                        .and_modify(|slot| *slot = None)
                        .or_insert(Some(payload));
                }
                let stored = at(payload, "/objectType");
                if ext.get("object").is_some()
                    || stored.get("extends").is_some()
                    || ["invariants", "implements"].into_iter().any(|key| {
                        stored
                            .get(key)
                            .is_some_and(|items| !items.as_array().is_some_and(Vec::is_empty))
                    })
                    || !laws(payload).is_empty()
                {
                    graph.entity(name, artifact, payload, index >= start);
                }
            }
        }
        let mut unresolved = None;
        for (index, (artifact, payload)) in pool.iter().enumerate() {
            if artifact.kind() == ArtifactKind::Action {
                graph.action(artifact, payload, index >= start, &mut definitions);
                if !at(payload, "/synchronousRule").is_null()
                    || string(payload, "/effectProgram/kind") == Some("mutate_parent_with_rows")
                {
                    let id = artifact.artifact_id.as_str();
                    unresolved = Some(unresolved.map_or(id, |previous: &str| previous.min(id)));
                }
            }
            for parent in crate::v2_ext::inheritance::object_parents(payload) {
                if let Some(subject) = graph.subjects.get_mut(parent) {
                    subject
                        .boundaries
                        .insert(format!("inherited writes through {}", artifact.artifact_id));
                }
            }
            if artifact.kind() == ArtifactKind::Connector {
                for mapping in array(at(payload, "/mappings")) {
                    if let Some(kind) = string(mapping, "/targetObjectKind") {
                        definitions.record_external_writer(kind, &artifact.artifact_id);
                        if let Some(subject) = graph.subjects.get_mut(kind) {
                            subject
                                .boundaries
                                .insert(format!("connector {}", artifact.artifact_id));
                        }
                    }
                }
            }
        }
        for subject in graph.subjects.values_mut() {
            definitions.attach(subject);
            if let Some(id) = unresolved {
                subject
                    .boundaries
                    .insert(format!("unresolved write targets for {id}"));
            }
        }
        graph
    }

    fn declarations(&mut self, artifact: &'a ArtifactEnvelope, raw: &Value) {
        let owner = artifact.artifact_id.as_str();
        let pointer = format!("{SLOT}/intents");
        if artifact.kind() != ArtifactKind::Policy || !raw.is_array() {
            self.invalid.push(Invalid {
                owner,
                pointer,
                reason: "intents must be an array on the domain policy".to_owned(),
            });
            return;
        }
        if self.declarations.len().saturating_add(array(raw).len()) > super::MAX_DECLARATIONS {
            self.invalid.push(Invalid {
                owner,
                pointer,
                reason: format!(
                    "more than {} goal, constraint and objective declarations",
                    super::MAX_DECLARATIONS
                ),
            });
            return;
        }
        for (index, item) in array(raw).iter().enumerate() {
            let pointer = format!("{pointer}/{index}");
            match serde_json::from_value::<Intent>(item.clone()) {
                Ok(intent) if !self.declarations.contains_key(intent.id()) => {
                    self.declarations.insert(
                        intent.id().to_owned(),
                        Declaration {
                            owner,
                            pointer,
                            intent,
                        },
                    );
                }
                Ok(intent) => self.invalid.push(Invalid {
                    owner,
                    pointer,
                    reason: format!("ambiguous intent {}", intent.id()),
                }),
                Err(why) => self.invalid.push(Invalid {
                    owner,
                    pointer,
                    reason: why.to_string(),
                }),
            }
        }
    }

    fn entity(
        &mut self,
        name: &'a str,
        artifact: &'a ArtifactEnvelope,
        payload: &'a Value,
        candidate: bool,
    ) {
        let mut subject = Subject {
            name,
            artifact: &artifact.artifact_id,
            payload,
            ancestors: Vec::new(),
            candidate,
            laws: BTreeMap::new(),
            inherited: BTreeMap::new(),
            writers: BTreeMap::new(),
            reads: BTreeSet::new(),
            boundaries: BTreeSet::new(),
        };
        if self.subjects.contains_key(name) {
            subject
                .boundaries
                .insert(format!("ambiguous version of {name}"));
        }
        for (_, rule) in laws(payload) {
            if let Some(id) = string(&rule, "/ruleId")
                && string(&rule, "/slice/0/objectType") == Some(name)
            {
                self.laws
                    .entry(id.to_owned())
                    .and_modify(|slot| *slot = None)
                    .or_insert(Some(name));
                let key = id.to_owned();
                if subject.laws.insert(key.clone(), rule).is_some() {
                    subject.boundaries.insert(format!("duplicate law {key}"));
                }
            } else {
                subject
                    .boundaries
                    .insert("unresolved law trigger".to_owned());
            }
        }
        for view in array(at(at(payload, EXT), "/views")) {
            if let Some(id) = string(view, "/viewId")
                && string(view, "/from") == Some(name)
            {
                self.views
                    .entry(id)
                    .and_modify(|slot| *slot = None)
                    .or_insert_with(|| {
                        Some(Measure {
                            owner: artifact,
                            raw: view,
                            parsed: std::cell::OnceCell::new(),
                        })
                    });
            }
        }
        self.subjects.insert(name, subject);
    }

    fn action(
        &mut self,
        artifact: &'a ArtifactEnvelope,
        payload: &'a Value,
        candidate: bool,
        definitions: &mut lineage::Definitions<'a>,
    ) {
        let extension = at(payload, EXT);
        let action = at(extension, "/action");
        let id = string(action, "/contract/actionId")
            .or_else(|| string(payload, "/actionId"))
            .unwrap_or(&artifact.artifact_id);
        let written = law_flow::written(action);
        let consistent = law_flow::consistent_write_bindings(action);
        let mut targets = BTreeSet::new();
        for binding in array(at(action, "/contract/bindings")) {
            if let (Some(alias), Some(object)) =
                (string(binding, "/name"), string(binding, "/objectType"))
            {
                if written.contains(&(alias, object)) {
                    targets.insert(object);
                } else if let Some(subject) = self.subjects.get_mut(object) {
                    subject.reads.insert(id);
                }
            }
        }
        targets.extend(written.iter().map(|(_, kind)| *kind));
        targets.extend(
            array(at(action, "/ownedRows"))
                .iter()
                .filter_map(|row| string(row, "/childType")),
        );
        targets.extend(
            array(at(payload, "/writes"))
                .iter()
                .filter_map(|write| string(write, "/entityKind")),
        );
        targets.extend(
            array(at(payload, "/createLinks"))
                .iter()
                .filter_map(|link| string(link, "/source/objectType")),
        );
        targets.extend(string(payload, "/effectProgram/objectKind"));
        let external = action.is_null()
            || string(payload, "/actionId") != Some(id)
            || !at(payload, "/effectProgram").is_null()
            || !at(payload, "/synchronousRule").is_null();
        for target in targets {
            if external || !consistent {
                definitions.record_external_writer(target, id);
            }
            if let Some(subject) = self.subjects.get_mut(target) {
                subject.candidate |= candidate;
                let mut creates = array(at(action, "/ownedRows"))
                    .iter()
                    .any(|row| string(row, "/childType") == Some(target));
                let mut updates = false;
                for binding in array(at(action, "/contract/bindings")) {
                    if let Some(alias) = string(binding, "/name")
                        && written.contains(&(alias, target))
                        && string(binding, "/objectType") == Some(target)
                    {
                        if string(binding, "/mode") == Some("produce") {
                            creates = true;
                        } else {
                            updates = true;
                        }
                    }
                }
                let writer = Writer {
                    extension,
                    artifact: &artifact.artifact_id,
                    creates,
                    updates: updates || !creates,
                };
                if subject.writers.insert(id, writer).is_some() {
                    subject.boundaries.insert(format!("ambiguous writer {id}"));
                }
                if !consistent {
                    subject
                        .boundaries
                        .insert(format!("inconsistent write targets on {id}"));
                }
                if external {
                    subject.boundaries.insert(format!("external writer {id}"));
                }
            }
        }
    }
}
