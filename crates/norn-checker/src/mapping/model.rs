//! Target entity model (`MappingModel`) and pre-indexed `SourceSchemaIr` view (`SourceIndex`).

use std::collections::{BTreeMap, BTreeSet};

use norn_expr::{Type, ZenTypeEnv};
use norn_ir::source_schema::{ConstraintKind, NormalizedType, Origin, SourceField, SourceSchemaIr};
use norn_ir::{EntityRoot, InterfaceName, MarkingId, ObjectTypeName};

use super::err;
use crate::entity_artifacts::{Decoded, decode_v2};
use crate::entity_scopes::ScopedView;
use crate::receipt::codes::ENVIRONMENT_UNDERIVABLE;
use crate::{Diagnostic, Span};

/// The `EntityIR` v2 definitions a mapping's targets are checked against.
#[derive(Debug, Clone)]
pub struct MappingModel {
    env: ZenTypeEnv,
    pub(super) types: BTreeMap<String, ModelType>,
    pub(super) object_types: BTreeMap<String, ObjectTypeName>,
    interfaces: BTreeMap<String, InterfaceName>,
}

#[derive(Debug, Clone, Default)]
pub(super) struct ModelType {
    artifact: (String, String),
    pub(super) lineage: Vec<ObjectTypeName>,
    interfaces: Vec<InterfaceName>,
    markings: BTreeMap<String, Vec<MarkingId>>,
    lifecycles: BTreeMap<String, ModelLifecycle>,
}

#[derive(Debug, Clone, Default)]
struct ModelLifecycle {
    states: Vec<String>,
    terminal: Vec<String>,
    transitions: Vec<String>,
    transition_destinations: BTreeMap<String, String>,
}

impl MappingModel {
    /// The model of the entity definitions `view`'s consumer sees.
    ///
    /// # Errors
    /// Environment derivation errors as `artifact_set.expression.environment_underivable`.
    pub fn of(view: &ScopedView<'_>) -> Result<Self, Vec<Diagnostic>> {
        let env = view.limited_env().map_err(|errs| {
            errs.into_iter()
                .map(|r| {
                    err(
                        ENVIRONMENT_UNDERIVABLE,
                        format!("the mapping model's type environment cannot be derived: {r}"),
                        Span::pointer(""),
                    )
                })
                .collect::<Vec<_>>()
        })?;
        let (mut types, mut object_types, mut interfaces) =
            (BTreeMap::new(), BTreeMap::new(), BTreeMap::new());
        for a in view.pool() {
            if let Some(Ok(obj)) = view.catalog().object_type(&a.artifact_id) {
                let lifecycles = obj
                    .lifecycles
                    .iter()
                    .map(|eff| {
                        let lc = &eff.lifecycle;
                        let transitions = lc
                            .transitions
                            .iter()
                            .map(|t| t.id.as_str().to_owned())
                            .collect();
                        let dests = lc
                            .transitions
                            .iter()
                            .map(|t| (t.id.as_str().to_owned(), t.to.clone()))
                            .collect();
                        (
                            lc.property.as_str().to_owned(),
                            ModelLifecycle {
                                states: eff.states.clone(),
                                terminal: lc.terminal.clone(),
                                transitions,
                                transition_destinations: dests,
                            },
                        )
                    })
                    .collect();
                types.insert(
                    obj.name.as_str().to_owned(),
                    ModelType {
                        artifact: (a.artifact_id.clone(), a.version.clone()),
                        lineage: obj.lineage.clone(),
                        interfaces: obj.interfaces.clone(),
                        markings: obj
                            .properties
                            .iter()
                            .map(|p| (p.id.as_str().to_owned(), p.markings.clone()))
                            .collect(),
                        lifecycles,
                    },
                );
            }
            if let Decoded::Root(root) = decode_v2(a) {
                match *root {
                    EntityRoot::V2(r) => {
                        object_types.insert(a.artifact_id.clone(), r.object_type.name);
                    }
                    EntityRoot::V2Interface(r) => {
                        interfaces.insert(a.artifact_id.clone(), r.interface.name);
                    }
                    EntityRoot::V2Extension(_)
                    | EntityRoot::V2PropertyTypes(_)
                    | EntityRoot::V2Markings(_)
                    | EntityRoot::V1(_) => {}
                }
            }
        }
        Ok(Self {
            env,
            types,
            object_types,
            interfaces,
        })
    }

    fn lc(&self, ty: &str, prop: &str) -> Option<&ModelLifecycle> {
        self.types.get(ty)?.lifecycles.get(prop)
    }

    /// The object type the `entity` artifact `artifact_id` defines.
    #[must_use]
    pub fn object_type_of(&self, artifact_id: &str) -> Option<&ObjectTypeName> {
        self.object_types.get(artifact_id)
    }

    /// The interface the `entity` artifact `artifact_id` defines.
    #[must_use]
    pub fn interface_of(&self, artifact_id: &str) -> Option<&InterfaceName> {
        self.interfaces.get(artifact_id)
    }

    /// The id and version of the `entity` artifact defining `object_type`.
    #[must_use]
    pub fn entity_artifact(&self, object_type: &str) -> Option<(&str, &str)> {
        self.types
            .get(object_type)
            .map(|m| (m.artifact.0.as_str(), m.artifact.1.as_str()))
    }

    /// Effective markings of a property on an available object type.
    #[must_use]
    pub fn property_markings(&self, object_type: &str, property: &str) -> Option<&[MarkingId]> {
        self.types
            .get(object_type)?
            .markings
            .get(property)
            .map(Vec::as_slice)
    }

    /// The model's ZEN Expression type environment (no `input` bound).
    #[must_use]
    pub const fn env(&self) -> &ZenTypeEnv {
        &self.env
    }

    /// The transition ids of the lifecycle of `property` on `object_type`.
    #[must_use]
    pub fn transitions(&self, object_type: &str, property: &str) -> Option<&[String]> {
        Some(self.lc(object_type, property)?.transitions.as_slice())
    }

    pub(crate) fn lifecycle_terminal(&self, ty: &str, prop: &str) -> Option<&[String]> {
        Some(self.lc(ty, prop)?.terminal.as_slice())
    }

    #[must_use]
    pub(crate) fn lifecycle_states(&self, ty: &str, prop: &str) -> Option<&[String]> {
        Some(self.lc(ty, prop)?.states.as_slice())
    }

    #[must_use]
    pub(crate) fn transition_destination(&self, ty: &str, prop: &str, tr: &str) -> Option<&str> {
        self.lc(ty, prop)?
            .transition_destinations
            .get(tr)
            .map(String::as_str)
    }

    /// Whether an object of type `produced` may be the target of a link targeting `target`.
    #[must_use]
    pub fn admits(&self, target: &str, produced: &str) -> bool {
        produced == target
            || self.types.get(produced).is_some_and(|m| {
                m.lineage.iter().any(|n| n.as_str() == target)
                    || m.interfaces.iter().any(|n| n.as_str() == target)
            })
    }

    pub(super) fn implements(&self, object_type: &str, interface: &InterfaceName) -> bool {
        self.types
            .get(object_type)
            .is_some_and(|m| m.interfaces.contains(interface))
    }
}

pub(super) struct SourceIndex<'a> {
    datasets: BTreeSet<&'a str>,
    fields_by_ds: BTreeMap<&'a str, Vec<&'a SourceField>>,
    fields_by_key: BTreeMap<(&'a str, &'a str), &'a SourceField>,
    code_sets: BTreeMap<(&'a str, &'a str), Vec<String>>,
    children_by_parent: BTreeMap<&'a str, Vec<(&'a str, &'a str)>>,
    parent_child_set: BTreeSet<(&'a str, &'a str, &'a str)>,
}

impl<'a> SourceIndex<'a> {
    pub(super) fn new(source: &'a SourceSchemaIr) -> Self {
        let datasets = source.datasets.iter().map(|d| d.id.as_str()).collect();
        let (mut fields_by_ds, mut fields_by_key) =
            (BTreeMap::<&str, Vec<_>>::new(), BTreeMap::new());
        for f in &source.fields {
            fields_by_ds.entry(f.dataset.as_str()).or_default().push(f);
            fields_by_key
                .entry((f.dataset.as_str(), f.name.as_str()))
                .or_insert(f);
        }
        let mut code_sets: BTreeMap<(&str, &str), Vec<String>> = BTreeMap::new();
        for cs in &source.code_sets {
            if cs.origin == Origin::Declared {
                code_sets
                    .entry((cs.dataset.as_str(), cs.field.as_str()))
                    .or_insert_with(|| cs.values.iter().map(|v| v.value.clone()).collect());
            }
        }
        let (mut children_by_parent, mut parent_child_set) =
            (BTreeMap::<&str, Vec<_>>::new(), BTreeSet::new());
        for con in &source.constraints {
            if con.kind == ConstraintKind::ParentChild
                && let (Some(col), Some(t)) = (con.collection.as_deref(), con.target.as_ref())
            {
                children_by_parent
                    .entry(t.dataset.as_str())
                    .or_default()
                    .push((col, con.dataset.as_str()));
                parent_child_set.insert((con.dataset.as_str(), t.dataset.as_str(), col));
            }
        }
        Self {
            datasets,
            fields_by_ds,
            fields_by_key,
            code_sets,
            children_by_parent,
            parent_child_set,
        }
    }

    pub(super) fn has_dataset(&self, ds: &str) -> bool {
        self.datasets.contains(ds)
    }

    pub(super) fn field(&self, ds: &str, name: &str) -> Option<&'a SourceField> {
        self.fields_by_key.get(&(ds, name)).copied()
    }

    pub(super) fn fields_of(&self, ds: &str) -> &[&'a SourceField] {
        self.fields_by_ds.get(ds).map_or(&[], Vec::as_slice)
    }

    pub(super) fn has_parent_child(&self, child: &str, parent: &str, col: &str) -> bool {
        self.parent_child_set.contains(&(child, parent, col))
    }

    pub(super) fn field_type(&self, ds: &str, name: &str) -> Option<Type> {
        self.has_dataset(ds)
            .then(|| self.field(ds, name).map(|f| self.type_of(f)))
            .flatten()
    }

    fn type_of(&self, f: &SourceField) -> Type {
        let base = match self.code_sets.get(&(f.dataset.as_str(), f.name.as_str())) {
            Some(vals) => Type::enumeration(vals.iter().cloned()),
            None => match f.type_candidate.normalized {
                NormalizedType::String
                | NormalizedType::Text
                | NormalizedType::Reference
                | NormalizedType::Datetime
                | NormalizedType::Time => Type::text(),
                NormalizedType::Integer => Type::Integer,
                NormalizedType::Decimal => Type::Number,
                NormalizedType::Boolean => Type::Bool,
                NormalizedType::Date => Type::Date,
                NormalizedType::Duration => Type::Duration,
                NormalizedType::Json | NormalizedType::Binary | NormalizedType::Unknown => {
                    Type::Json
                }
            },
        };
        if f.required == Some(true) {
            base
        } else {
            base.optional()
        }
    }

    pub(super) fn input_fields(&self, ds: &str) -> Option<BTreeMap<String, Type>> {
        self.has_dataset(ds).then(|| {
            self.fields_of(ds)
                .iter()
                .map(|f| (f.name.clone(), self.type_of(f)))
                .collect()
        })
    }

    pub(super) fn input_child_records(&self, ds: &str) -> BTreeMap<String, BTreeMap<String, Type>> {
        self.children_by_parent
            .get(ds)
            .into_iter()
            .flatten()
            .filter_map(|&(_, ch)| Some((ch.to_owned(), self.input_fields(ch)?)))
            .collect()
    }

    pub(super) fn input_fields_with_children(&self, ds: &str) -> Option<BTreeMap<String, Type>> {
        let mut fields = self.input_fields(ds)?;
        for &(col, ch) in self.children_by_parent.get(ds).into_iter().flatten() {
            if self.has_dataset(ch)
                && let Some(ty) = fields.get_mut(col)
            {
                let rows = Type::List(Box::new(Type::Record(ch.to_owned())));
                *ty = if matches!(ty, Type::Optional(_)) {
                    rows.optional()
                } else {
                    rows
                };
            }
        }
        Some(fields)
    }
}

/// The `input` record type of `dataset`: one field per source field.
#[must_use]
pub fn input_fields(source: &SourceSchemaIr, dataset: &str) -> Option<BTreeMap<String, Type>> {
    SourceIndex::new(source).input_fields(dataset)
}

/// The closed records an object map's `input` may read through its declared child tables.
#[must_use]
pub fn input_child_records(
    source: &SourceSchemaIr,
    dataset: &str,
) -> BTreeMap<String, BTreeMap<String, Type>> {
    SourceIndex::new(source).input_child_records(dataset)
}

/// [`input_fields`] for an object map's transforms with typed child-table collections.
#[must_use]
pub fn input_fields_with_children(
    source: &SourceSchemaIr,
    dataset: &str,
) -> Option<BTreeMap<String, Type>> {
    SourceIndex::new(source).input_fields_with_children(dataset)
}
