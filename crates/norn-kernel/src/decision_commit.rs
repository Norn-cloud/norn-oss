use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, OnceLock};

use norn_checker::entity_instance::{InstanceError, holds_json};
use norn_checker::entity_model::{EntityContext, EntityModel};
use norn_checker::property_codec::{self, PropertyCodecError};
use norn_checker::{
    ComputedInputs, EffectiveKind, EffectiveObjectType, EffectiveProperty, effective_object_types,
};
use norn_ir::{
    DataQualityOutcome, InterfaceDef, InterfaceName, InvariantId, InvariantOwner, JsonValue,
    ObjectTypeDef, ObjectTypeExtension, ObjectTypeName, PropertyId, PropertyKind, PropertyTypeDef,
    RuntimeValue, RuntimeValueError, TransitionId, lifecycle_codes,
};
use serde::{Deserialize, Serialize};

use crate::cell_host::{CommitError, Consumed, FactKey, FactVersion, JsonObject};
use crate::commit::{ChangeRules, ChangeRulesUnavailable};
use crate::effect::{Command, Effect, Timer};
use crate::observations::{LogicalTime, World};

pub(crate) fn widen_effect<C: From<JsonObject>, T: From<JsonObject>>(
    effect: Effect<JsonObject, JsonObject>,
) -> Effect<C, T> {
    match effect {
        Effect::Perform(command) => Effect::Perform(Command {
            id: command.id,
            generation: command.generation,
            idempotency_key: command.idempotency_key,
            freshness: command.freshness,
            deadline: command.deadline,
            payload: command.payload.into(),
        }),
        Effect::Schedule(timer) => Effect::Schedule(Timer {
            id: timer.id,
            due: timer.due,
            payload: timer.payload.into(),
        }),
        Effect::CancelTimer(id) => Effect::CancelTimer(id),
    }
}

mod object_index;

use object_index::ObjectTypeIndex;

#[derive(Debug, Clone, Default)]
pub struct TypeCatalog<'a> {
    pub(crate) law_artifacts: &'a [norn_ir::ArtifactEnvelope],
    pub(crate) setting_artifacts: &'a [norn_ir::ArtifactEnvelope],
    pub(crate) derived_aggregates: &'a [norn_ir::v2::DerivedAggregate],
    pub(crate) reversals: &'a [norn_ir::v2::ReversalSpec],
    types: ObjectTypeIndex<'a>,
    interfaces: BTreeMap<&'a str, &'a InterfaceDef>,
    stated_interfaces: Option<&'a BTreeMap<String, BTreeSet<InterfaceName>>>,
    extensions: Vec<&'a ObjectTypeExtension>,
    property_types: &'a [PropertyTypeDef],
    work: Arc<DefinitionWork>,
}

#[derive(Debug, Default)]
pub struct DefinitionWork {
    effective_model: OnceLock<Result<EffectiveModel, norn_checker::EffectiveViewRefused>>,
    interface_holders: OnceLock<Result<BTreeMap<String, Vec<ObjectTypeName>>, InterfaceName>>,
}

#[derive(Debug, Clone, Default)]
struct EffectiveModel {
    change_rules: BTreeMap<ObjectTypeName, Result<ChangeRules, ChangeRulesUnavailable>>,
    links: BTreeMap<ObjectTypeName, Vec<norn_checker::EffectiveLink>>,
    object_types: BTreeMap<ObjectTypeName, EffectiveObjectType>,
    within: BTreeMap<String, Vec<ObjectTypeName>>,
}

impl<'a> TypeCatalog<'a> {
    #[must_use]
    pub fn new(types: impl IntoIterator<Item = &'a ObjectTypeDef>) -> Self {
        Self {
            types: ObjectTypeIndex::Built(
                types
                    .into_iter()
                    .map(|object_type| (object_type.name.as_str(), object_type))
                    .collect(),
            ),
            law_artifacts: &[],
            setting_artifacts: &[],
            derived_aggregates: &[],
            reversals: &[],
            interfaces: BTreeMap::new(),
            stated_interfaces: None,
            extensions: Vec::new(),
            property_types: &[],
            work: Arc::default(),
        }
    }

    #[must_use]
    pub fn from_indexed_types(types: &'a BTreeMap<String, ObjectTypeDef>) -> Self {
        Self {
            types: ObjectTypeIndex::Borrowed(types),
            ..Self::default()
        }
    }

    #[must_use]
    pub fn definition_work(&self) -> Arc<DefinitionWork> {
        Arc::clone(&self.work)
    }

    #[must_use]
    pub fn with_definition_work(mut self, work: Arc<DefinitionWork>) -> Self {
        self.work = work;
        self
    }

    #[must_use]
    pub fn with_governing_laws(mut self, artifacts: &'a [norn_ir::ArtifactEnvelope]) -> Self {
        self.law_artifacts = artifacts;
        self
    }

    #[must_use]
    pub fn with_settings(mut self, artifacts: &'a [norn_ir::ArtifactEnvelope]) -> Self {
        self.setting_artifacts = artifacts;
        self
    }

    #[must_use]
    pub fn with_derived_aggregates(
        mut self,
        aggregates: &'a [norn_ir::v2::DerivedAggregate],
    ) -> Self {
        self.derived_aggregates = aggregates;
        self
    }

    #[must_use]
    pub fn with_reversals(mut self, reversals: &'a [norn_ir::v2::ReversalSpec]) -> Self {
        self.reversals = reversals;
        self
    }

    #[must_use]
    pub fn derived_aggregates(&self) -> &'a [norn_ir::v2::DerivedAggregate] {
        self.derived_aggregates
    }

    #[must_use]
    pub fn reversals(&self) -> &'a [norn_ir::v2::ReversalSpec] {
        self.reversals
    }

    #[must_use]
    pub fn derived_aggregates_for_parent(
        &self,
        parent_type: &ObjectTypeName,
    ) -> Vec<&'a norn_ir::v2::DerivedAggregate> {
        let lineage: BTreeSet<&ObjectTypeName> = self
            .ancestry(parent_type)
            .into_iter()
            .map(|def| &def.name)
            .collect();
        self.derived_aggregates
            .iter()
            .filter(|agg| &agg.parent == parent_type || lineage.contains(&agg.parent))
            .collect()
    }

    #[must_use]
    pub fn derived_aggregates_for_child(
        &self,
        child_type: &ObjectTypeName,
    ) -> Vec<&'a norn_ir::v2::DerivedAggregate> {
        let lineage: BTreeSet<&ObjectTypeName> = self
            .ancestry(child_type)
            .into_iter()
            .map(|def| &def.name)
            .collect();
        self.derived_aggregates
            .iter()
            .filter(|agg| &agg.from == child_type || lineage.contains(&agg.from))
            .collect()
    }

    #[must_use]
    pub fn reversals_for_event(
        &self,
        event_type: &ObjectTypeName,
    ) -> Vec<&'a norn_ir::v2::ReversalSpec> {
        let lineage: BTreeSet<&ObjectTypeName> = self
            .ancestry(event_type)
            .into_iter()
            .map(|def| &def.name)
            .collect();
        self.reversals
            .iter()
            .filter(|spec| &spec.event == event_type || lineage.contains(&spec.event))
            .collect()
    }

    #[must_use]
    pub fn reversals_for_parent(
        &self,
        parent_type: &ObjectTypeName,
    ) -> Vec<&'a norn_ir::v2::ReversalSpec> {
        let lineage: BTreeSet<&ObjectTypeName> = self
            .ancestry(parent_type)
            .into_iter()
            .map(|def| &def.name)
            .collect();
        self.reversals
            .iter()
            .filter(|spec| {
                spec.chain.as_ref().is_some_and(|chain| {
                    &chain.parent == parent_type || lineage.contains(&chain.parent)
                })
            })
            .collect()
    }

    #[must_use]
    pub fn is_sealed_reversal_link(&self, owner: &ObjectTypeName, link: &str) -> bool {
        self.reversals_for_event(owner).iter().any(|spec| {
            spec.link.as_str() == link
                || spec
                    .chain
                    .as_ref()
                    .is_some_and(|chain| chain.previous_link.as_str() == link)
        }) || self.reversals_for_parent(owner).iter().any(|spec| {
            spec.chain
                .as_ref()
                .is_some_and(|chain| chain.latest_link.as_str() == link)
        })
    }

    #[must_use]
    pub fn is_kernel_active_type(&self, object_type: &ObjectTypeName) -> bool {
        !self.derived_aggregates_for_child(object_type).is_empty()
            || !self.derived_aggregates_for_parent(object_type).is_empty()
            || !self.reversals_for_event(object_type).is_empty()
            || !self.reversals_for_parent(object_type).is_empty()
    }

    #[must_use]
    pub fn with_interfaces(
        mut self,
        interfaces: impl IntoIterator<Item = &'a InterfaceDef>,
    ) -> Self {
        self.interfaces.extend(
            interfaces
                .into_iter()
                .map(|interface| (interface.name.as_str(), interface)),
        );
        self.work = Arc::default();
        self
    }

    #[must_use]
    pub fn with_stated_interfaces(
        mut self,
        stated: &'a BTreeMap<String, BTreeSet<InterfaceName>>,
    ) -> Self {
        self.stated_interfaces = Some(stated);
        self.work = Arc::default();
        self
    }

    #[must_use]
    pub fn with_extensions(
        mut self,
        extensions: impl IntoIterator<Item = &'a ObjectTypeExtension>,
    ) -> Self {
        self.extensions.extend(extensions);
        self.work = Arc::default();
        self
    }

    #[must_use]
    pub fn with_property_types(mut self, property_types: &'a [PropertyTypeDef]) -> Self {
        self.property_types = property_types;
        self.work = Arc::default();
        self
    }

    pub(crate) fn effective_type(
        &self,
        object_type: &ObjectTypeName,
    ) -> Option<&EffectiveObjectType> {
        self.effective_model().ok()?.object_types.get(object_type)
    }

    pub fn change_rules(
        &self,
        object_type: &ObjectTypeName,
    ) -> Result<Option<&ChangeRules>, ChangeRulesUnavailable> {
        if self.types.get(object_type.as_str()).is_none() {
            return Ok(None);
        }
        self.effective_model()?
            .change_rules
            .get(object_type)
            .ok_or_else(|| ChangeRulesUnavailable::Type(object_type.clone()))?
            .as_ref()
            .map(Some)
            .map_err(Clone::clone)
    }

    pub(crate) fn default_state(
        &self,
        object_type: &ObjectTypeName,
        property: &str,
    ) -> Option<String> {
        let property = self.effective_type(object_type)?.property(property)?;
        let value = property
            .runtime_default_literal(&property.default()?.0)
            .ok()?;
        if let RuntimeValue::String(state) = value {
            Some(state)
        } else {
            None
        }
    }

    pub(crate) fn is_computed(&self, object_type: &ObjectTypeName, property: &str) -> bool {
        self.effective_type(object_type)
            .and_then(|object| object.property(property))
            .is_some_and(EffectiveProperty::is_computed)
    }

    pub(crate) fn types_within(&self, name: &ObjectTypeName) -> Option<Vec<&EffectiveObjectType>> {
        let model = self.effective_model().ok()?;
        let within = model.within.get(name.as_str())?.iter();
        within.map(|held| model.object_types.get(held)).collect()
    }

    pub(crate) fn stored_inputs(
        &self,
        object_type: &ObjectTypeName,
        read: impl IntoIterator<Item = PropertyId>,
    ) -> BTreeSet<PropertyId> {
        let effective = self.effective_type(object_type);
        let mut pending: Vec<_> = read.into_iter().collect();
        let mut seen = BTreeSet::new();
        while let Some(property) = pending.pop() {
            if seen.insert(property.clone())
                && let Some(ComputedInputs::Named(inputs)) = effective
                    .and_then(|object| object.property(property.as_str()))
                    .and_then(EffectiveProperty::computed_inputs)
            {
                pending.extend(inputs.iter().cloned());
            }
        }
        seen
    }

    pub(crate) fn effective_links(
        &self,
        ty: &ObjectTypeName,
    ) -> Option<&[norn_checker::EffectiveLink]> {
        self.effective_model()
            .ok()?
            .links
            .get(ty)
            .map(Vec::as_slice)
    }

    fn effective_model(&self) -> Result<&EffectiveModel, norn_checker::EffectiveViewRefused> {
        self.work
            .effective_model
            .get_or_init(|| self.derive_effective_model())
            .as_ref()
            .map_err(|refusal| *refusal)
    }

    fn derive_effective_model(&self) -> Result<EffectiveModel, norn_checker::EffectiveViewRefused> {
        let object_types: Vec<_> = self.types.values().cloned().collect();
        let interfaces: Vec<_> = self
            .interfaces
            .values()
            .map(|interface| (**interface).clone())
            .collect();
        let extensions: Vec<_> = self
            .extensions
            .iter()
            .map(|extension| (**extension).clone())
            .collect();
        let property_types = self.property_types.to_vec();
        let registry = BTreeSet::new();
        let model = EntityModel {
            interfaces: &interfaces,
            object_types: &object_types,
            extensions: &extensions,
        };
        let context = EntityContext {
            catalog: &property_types,
            registry: &registry,
            base: EntityModel::EMPTY,
            tenant: None,
        };
        let mut effective_model = EffectiveModel::default();
        for (_, (object_type, links)) in effective_object_types(&model, &context)? {
            for owner in object_type.owners() {
                let within = effective_model.within.entry(owner.to_owned());
                let within = within.or_default();
                if within.last() != Some(&object_type.name) {
                    within.push(object_type.name.clone());
                }
            }
            effective_model
                .change_rules
                .insert(object_type.name.clone(), ChangeRules::of(&object_type));
            effective_model
                .links
                .insert(object_type.name.clone(), links);
            effective_model
                .object_types
                .insert(object_type.name.clone(), object_type);
        }
        Ok(effective_model)
    }

    fn project_ancestry<T>(
        &self,
        object_type: &ObjectTypeName,
        project: impl Fn(&'a ObjectTypeDef) -> T,
    ) -> Option<Vec<T>> {
        crate::counter_identity::walk_ancestry(object_type.as_str(), self.types.len(), |name| {
            self.types.get(name).map(|def| {
                (
                    project(def),
                    (
                        def.name.as_str(),
                        def.extends.as_ref().map(ObjectTypeName::as_str),
                    ),
                )
            })
        })
    }

    pub(crate) fn ancestry(&self, object_type: &ObjectTypeName) -> Vec<&'a ObjectTypeDef> {
        self.project_ancestry(object_type, |def| def)
            .unwrap_or_default()
    }

    #[must_use]
    pub fn object_parents(&self) -> BTreeMap<ObjectTypeName, Option<ObjectTypeName>> {
        self.types
            .values()
            .map(|def| (def.name.clone(), def.extends.clone()))
            .collect()
    }

    pub(crate) fn checked_counter_path(
        &self,
        object_type: &ObjectTypeName,
    ) -> Option<Vec<crate::counter_identity::Level<'a>>> {
        self.project_ancestry(object_type, |def| {
            (
                def.name.as_str(),
                def.extends.as_ref().map(ObjectTypeName::as_str),
            )
        })
    }

    pub(crate) fn counter_path(
        &self,
        object_type: &ObjectTypeName,
    ) -> Vec<crate::counter_identity::Level<'a>> {
        self.checked_counter_path(object_type).unwrap_or_default()
    }

    #[must_use]
    pub fn storage_chain(&self, object_type: &ObjectTypeName) -> Option<Vec<String>> {
        crate::counter_identity::rooted_chain(object_type.as_str(), &self.counter_path(object_type))
    }

    #[must_use]
    pub fn storage_family(&self, object_type: &ObjectTypeName) -> Vec<ObjectTypeName> {
        let root_of = |ty: &ObjectTypeName| {
            let path = self.counter_path(ty);
            let (root, _) = crate::counter_identity::canonical_fact(ty.as_str(), "", &path);
            root.to_owned()
        };
        let canonical = ObjectTypeName(root_of(object_type));
        let mut seen = BTreeSet::new();
        let mut family = Vec::new();
        if seen.insert(canonical.clone()) {
            family.push(canonical.clone());
        }
        if seen.insert(object_type.clone()) {
            family.push(object_type.clone());
        }
        for def in self.types.values() {
            if root_of(&def.name) == canonical.as_str() && seen.insert(def.name.clone()) {
                family.push(def.name.clone());
            }
        }
        family
    }

    #[must_use]
    pub fn contains(&self, object_type: &ObjectTypeName) -> bool {
        self.types.get(object_type.as_str()).is_some()
    }

    #[must_use]
    pub fn lineage(&self, object_type: &ObjectTypeName) -> Vec<ObjectTypeName> {
        self.ancestry(object_type)
            .into_iter()
            .map(|def| def.name.clone())
            .collect()
    }

    pub(crate) fn owned_collections(
        &self,
        object_type: &ObjectTypeName,
    ) -> Vec<&'a norn_ir::OwnedChildCollection> {
        let mut seen = BTreeSet::new();
        self.ancestry(object_type)
            .into_iter()
            .flat_map(|definition| &definition.owned_collections)
            .filter(|collection| seen.insert(collection.id.as_str().to_owned()))
            .collect()
    }

    pub fn field_markings(
        &self,
        object_type: &ObjectTypeName,
        property: &str,
    ) -> impl Iterator<Item = &norn_ir::MarkingId> {
        let object = self.effective_type(object_type);
        let field = object.and_then(|ty| ty.property(property));
        object
            .into_iter()
            .flat_map(|ty| &ty.markings)
            .chain(field.into_iter().flat_map(|p| &p.markings))
    }

    #[must_use]
    pub fn fields_in_range<'t>(
        &self,
        object_type: &ObjectTypeName,
        (submitted, kept): (&JsonObject, &dyn Fn(&str) -> bool),
        expected: Option<&BTreeMap<String, norn_ir::PropertyTypeName>>,
        refinement: Option<&impl Fn(&str) -> Option<&'t norn_ir::v2::ty::CoreType>>,
    ) -> bool {
        let Ok(model) = self.effective_model() else {
            return false;
        };
        let Some(object) = model.object_types.get(object_type) else {
            return expected.is_none_or(BTreeMap::is_empty);
        };
        if let Some(names) = expected {
            let mut declared = object.properties.iter().filter_map(|field| {
                field
                    .named_type
                    .as_ref()
                    .map(|name| (field.id.as_str(), name))
            });
            if names.len() != declared.clone().count()
                || declared.any(|(id, name)| names.get(id) != Some(name))
            {
                return false;
            }
        }
        let value_limits = norn_ir::ResourceLimitProfile::norn_limits_v1().value_limits();
        object
            .properties
            .iter()
            .filter(|field| !field.is_computed() && !kept(field.id.as_str()))
            .all(|field| {
                let id = field.id.as_str();
                let is_named = field.named_type.is_some();
                let Ok(value) = effective_value(field, submitted.get(id), &value_limits) else {
                    return false;
                };
                if !is_named && value.is_null() {
                    return true;
                }
                let is_within = match field.check_runtime_value(&value) {
                    Ok(()) => true,
                    Err(InstanceError::Unsupported(_)) => !is_named,
                    Err(_) => false,
                };
                is_within
                    && refinement.is_none_or(|lookup| {
                        lookup(id).map_or(!is_named, |ty| {
                            !is_named && holds_json(ty) || fits_form(ty, &value)
                        })
                    })
            })
    }

    pub fn effective_object_values(
        &self,
        object_type: &ObjectTypeName,
        submitted: &JsonObject,
    ) -> Result<JsonObject, EffectiveValuesError> {
        self.object_values_with(object_type, submitted, |_, error| Err(error))
    }

    pub fn normalized_object_values(
        &self,
        object_type: &ObjectTypeName,
        submitted: &JsonObject,
    ) -> Result<(JsonObject, BTreeMap<String, EffectiveValuesError>), EffectiveValuesError> {
        let mut beyond = BTreeMap::new();
        let values = self.object_values_with(object_type, submitted, |name, error| {
            beyond.insert(name.to_owned(), error);
            Ok(())
        })?;
        Ok((values, beyond))
    }

    fn object_values_with(
        &self,
        object_type: &ObjectTypeName,
        submitted: &JsonObject,
        mut beyond: impl FnMut(&str, EffectiveValuesError) -> Result<(), EffectiveValuesError>,
    ) -> Result<JsonObject, EffectiveValuesError> {
        let mut values = submitted.clone();
        let Some(effective) = self.effective_model()?.object_types.get(object_type) else {
            return Ok(values);
        };
        let value_limits = norn_ir::ResourceLimitProfile::norn_limits_v1().value_limits();
        for property in &effective.properties {
            if property.is_computed() {
                continue;
            }
            let name = property.id.as_str();
            let (value, own) = normalized_value(property, submitted.get(name), &value_limits)?;
            if let Some(error) = own {
                beyond(name, error)?;
            }
            values.insert(name.to_owned(), value);
        }
        Ok(values)
    }

    pub fn check_written_values(
        &self,
        object_type: &ObjectTypeName,
        values: &JsonObject,
        written: impl Fn(&str) -> bool,
    ) -> Result<(), EffectiveValuesError> {
        let Some(effective) = self.effective_model()?.object_types.get(object_type) else {
            return Ok(());
        };
        let value_limits = norn_ir::ResourceLimitProfile::norn_limits_v1().value_limits();
        for property in &effective.properties {
            let name = property.id.as_str();
            if property.is_computed() || !written(name) {
                continue;
            }
            let value = effective_value(property, values.get(name), &value_limits)?;
            if value.is_null() && self.needs_value(object_type, name) {
                return Err(EffectiveValuesError::Required {
                    property: name.to_owned(),
                });
            }
        }
        Ok(())
    }

    fn needs_value(&self, object_type: &ObjectTypeName, property: &str) -> bool {
        self.lineage(object_type)
            .iter()
            .rev()
            .find_map(|owner| self.effective_type(owner)?.property(property))
            .is_some_and(|field| !field.nullable)
    }

    pub(crate) fn is_owned_child_type(&self, object_type: &ObjectTypeName) -> bool {
        self.row_holders(object_type).next().is_some()
    }

    pub(crate) fn row_holders(
        &self,
        object_type: &ObjectTypeName,
    ) -> impl Iterator<Item = (&'a ObjectTypeName, &'a norn_ir::OwnedChildCollection)> {
        let lineage: BTreeSet<&ObjectTypeName> = self
            .ancestry(object_type)
            .into_iter()
            .map(|definition| &definition.name)
            .collect();
        let held = self.types.values().flat_map(|holder| {
            let collections = holder.owned_collections.iter();
            collections.map(|collection| (&holder.name, collection))
        });
        held.filter(move |(_, collection)| lineage.contains(&collection.child_type))
    }

    pub(crate) fn is_reversal_mark(&self, object_type: &ObjectTypeName, property: &str) -> bool {
        self.reversals_for_event(object_type)
            .iter()
            .any(|spec| spec.reversed_property.as_str() == property)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DecisionTurn {
    pub id: String,
    pub now: LogicalTime,
    pub world: World,
    pub consumes: Option<Consumed>,
}

macro_rules! fact_events {
    ($($variant:ident { $($field:ident: $ty:ty,)+ },)+) => {
        #[derive(Debug, Clone, PartialEq, Serialize)]
        #[serde(tag = "op", rename_all = "snake_case", rename_all_fields = "camelCase")]
        pub enum FactEvent {
            $($variant { $($field: $ty,)+ },)+
        }

        impl<'de> Deserialize<'de> for FactEvent {
            fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                use serde::de::Error as _;

                #[derive(Deserialize)]
                #[serde(rename_all = "snake_case", rename_all_fields = "camelCase", deny_unknown_fields)]
                enum Payload {
                    $($variant { $($field: $ty,)+ },)+
                }

                let RuntimeValue::Object(mut fields) = RuntimeValue::deserialize(deserializer)? else {
                    return Err(D::Error::custom("expected a fact event object"));
                };
                let Some(RuntimeValue::String(op)) = fields.remove("op") else {
                    return Err(D::Error::custom("expected a fact event operation"));
                };
                let tagged = RuntimeValue::Object(BTreeMap::from([(op, RuntimeValue::Object(fields))]));
                match norn_ir::runtime::decode::<Payload>(&tagged).map_err(D::Error::custom)? {
                    $(Payload::$variant { $($field,)+ } => Ok(Self::$variant { $($field,)+ }),)+
                }
            }
        }
    };
}

fact_events! {
    CommandEnqueued {
        command_id: String,
        generation: u64,
        idempotency_key: String,
        action_call: String,
        payload: JsonObject,
    },
    NamingSeriesAllocated {
        key: FactKey,
        counter: FactKey,
        pattern: String,
        timezone: String,
        epoch_millis: u64,
        tzdb_version: String,
        scope: BTreeMap<PropertyId, String>,
        period: String,
        value: u64,
        reset_policy: norn_ir::NamingResetPolicy,
        gap_policy: norn_ir::NamingGapPolicy,
    },
    NamingSeriesCounterSeeded {
        counter: FactKey,
        object_type: ObjectTypeName,
        key_name: String,
        scope: RuntimeValue,
        period: String,
        current: u64,
    },
    Created {
        key: FactKey,
        values: JsonObject,
    },
    Set {
        key: FactKey,
        property: PropertyId,
        value: JsonValue,
    },
    Modified {
        key: FactKey,
        before_version: FactVersion,
        after_version: FactVersion,
        before: JsonObject,
        after: JsonObject,
        changed_properties: Vec<PropertyId>,
    },
    Deleted {
        key: FactKey,
    },
    Transitioned {
        key: FactKey,
        lifecycle: PropertyId,
        transition: TransitionId,
        from: String,
        to: String,
    },
    InvariantRefused {
        key: FactKey,
        owner: InvariantOwner,
        id: InvariantId,
        message: String,
        outcome: DataQualityOutcome,
        attempt_id: String,
    },
}

#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum DecisionRefusal<X> {
    #[error("{message}", message = norn_checker::IDENTITY_REUSE_MESSAGE)]
    IdentityReuse,
    #[error("link mutation requires unclassified decision inputs")]
    ClassifiedLinkMutation,
    #[error("{code}: normalized key {owner}/{key} collides", code = norn_checker::IDENTITY_COLLISION)]
    IdentityCollision { owner: String, key: String },
    #[error("core.txn.atomic_boundary: dependency {key} is outside the local profile")]
    AtomicBoundary { key: FactKey },
    #[error("core.txn.atomic_boundary: consumed delivery {consumed} is outside the local profile")]
    AtomicDeliveryBoundary { consumed: Consumed },
    #[error("the turn targets a historical, read-only world; nothing can be committed there")]
    ReadOnlyWorld,
    #[error("only the main world may perform; this fork emitted {count} command(s)")]
    PerformOutsideMain { count: usize },
    #[error("decision emitted {actual} {kind}, limit is {limit}")]
    EnvelopeExceeded {
        kind: crate::decider::EnvelopeKind,
        limit: u32,
        actual: usize,
    },
    #[error("{field} is {actual_bytes} bytes; the limit is {max_bytes} bytes")]
    IdentifierTooLong {
        field: &'static str,
        actual_bytes: usize,
        max_bytes: usize,
    },
    #[error("turn would emit {actual} {kind}, limit is {limit}")]
    TurnEnvelopeExceeded {
        kind: crate::decider::EnvelopeKind,
        limit: u64,
        actual: u64,
    },
    #[error("object type {object_type} is not declared in this cell")]
    UnknownType { object_type: String },
    #[error("{key} does not exist")]
    ObjectMissing { key: FactKey },
    #[error("{key} already exists")]
    ObjectExists { key: FactKey },
    #[error(
        "{key}: {property} is a lifecycle property and changes only through a declared transition"
    )]
    LifecyclePropertySet { key: FactKey, property: String },
    #[error("{key} is immutable")]
    ImmutableObject { key: FactKey },
    #[error("{key} is in an immutable state; only a declared transition can change it")]
    ImmutableStateWrite { key: FactKey },
    #[error("{key}: {property} is set at creation and cannot change")]
    CreateOnlyField { key: FactKey, property: String },
    #[error("invalid decision output: {reason}")]
    InvalidOutput { reason: String },
    #[error("{key} changed before commit (expected {expected}, current {current})")]
    Stale {
        key: FactKey,
        expected: FactVersion,
        current: FactVersion,
    },
    #[error("{reason}")]
    Conflict { code: &'static str, reason: String },
    #[error("delivery {consumed} is no longer pending")]
    NotPending { consumed: Consumed },
    #[error("{key}: {}", reason.code())]
    AccountingPosting {
        key: FactKey,
        reason: norn_ir::posting::AccountingError,
    },
    #[error("{key}: invariant {} on {:?} was refused: {message}", id.as_str(), owner)]
    InvariantViolation {
        key: Box<FactKey>,
        owner: InvariantOwner,
        version: String,
        id: InvariantId,
        message: String,
        outcome: Box<DataQualityOutcome>,
    },
    #[error("invariant evaluation for {key} exceeded the {limit}-unit commit budget")]
    InvariantBudgetExceeded { key: FactKey, limit: u64 },
    #[error("commit traversal at {key} exceeded limit: {reason}")]
    TraversalLimitExceeded { key: FactKey, reason: String },
    #[error("fact version or ledger sequence overflow")]
    Overflow,
    #[error("cell host failure")]
    Host(#[source] X),
}

impl<X> DecisionRefusal<X> {
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::AtomicBoundary { .. } | Self::AtomicDeliveryBoundary { .. } => {
                norn_checker::execution_profile::ATOMIC_BOUNDARY_CODE
            }
            Self::ReadOnlyWorld => "decision.read_only_world",
            Self::PerformOutsideMain { .. } => "decision.perform_outside_main",
            Self::EnvelopeExceeded { .. } => "decision.envelope_exceeded",
            Self::IdentifierTooLong { .. } => "commit.identifier_too_long",
            Self::TurnEnvelopeExceeded { .. } => "decision.turn_envelope_exceeded",
            Self::UnknownType { .. } => "decision.unknown_type",
            Self::ObjectMissing { .. } => "decision.object_missing",
            Self::ObjectExists { .. } => "decision.object_exists",
            Self::ClassifiedLinkMutation => "commit.classified_link_mutation",
            Self::IdentityReuse => norn_checker::IDENTITY_REUSE,
            Self::IdentityCollision { .. } => norn_checker::IDENTITY_COLLISION,
            Self::LifecyclePropertySet { .. } => lifecycle_codes::DIRECT_WRITE,
            Self::ImmutableObject { .. } => crate::refusal::IMMUTABLE_OBJECT,
            Self::ImmutableStateWrite { .. } => lifecycle_codes::IMMUTABLE_STATE_WRITE,
            Self::CreateOnlyField { .. } => crate::refusal::CREATE_ONLY_FIELD,
            Self::InvalidOutput { .. } => "decision.invalid_output",
            Self::Stale { .. } => "decision.stale_state",
            Self::Conflict { code, .. } => code,
            Self::NotPending { .. } => "decision.not_pending",
            Self::AccountingPosting { reason, .. } => reason.code(),
            Self::InvariantViolation { .. } => "decision.invariant_violation",
            Self::InvariantBudgetExceeded { .. } => "decision.invariant_budget_exceeded",
            Self::TraversalLimitExceeded { .. } => "commit.traversal_limit_exceeded",
            Self::Overflow => "decision.overflow",
            Self::Host(_) => "decision.host",
        }
    }

    #[must_use]
    pub fn diagnostic_subject(&self) -> Option<&FactKey> {
        match self {
            Self::ObjectMissing { key }
            | Self::ObjectExists { key }
            | Self::LifecyclePropertySet { key, .. }
            | Self::ImmutableObject { key }
            | Self::ImmutableStateWrite { key }
            | Self::CreateOnlyField { key, .. }
            | Self::Stale { key, .. }
            | Self::AccountingPosting { key, .. }
            | Self::InvariantBudgetExceeded { key, .. }
            | Self::TraversalLimitExceeded { key, .. }
            | Self::AtomicBoundary { key } => Some(key),
            Self::InvariantViolation { key, .. } => Some(key.as_ref()),
            Self::ClassifiedLinkMutation
            | Self::IdentityReuse
            | Self::IdentityCollision { .. }
            | Self::AtomicDeliveryBoundary { .. }
            | Self::ReadOnlyWorld
            | Self::PerformOutsideMain { .. }
            | Self::EnvelopeExceeded { .. }
            | Self::IdentifierTooLong { .. }
            | Self::TurnEnvelopeExceeded { .. }
            | Self::UnknownType { .. }
            | Self::InvalidOutput { .. }
            | Self::Conflict { .. }
            | Self::NotPending { .. }
            | Self::Overflow
            | Self::Host(_) => None,
        }
    }

    fn changed(error: &CommitError<X>) -> Self {
        Self::Conflict {
            code: error.code(),
            reason: error.to_string(),
        }
    }

    pub(crate) fn from_commit(error: CommitError<X>) -> Self {
        match error {
            CommitError::ClassifiedLinkMutation => Self::ClassifiedLinkMutation,
            CommitError::IdentityReuse => Self::IdentityReuse,
            CommitError::AtomicBoundary { key } => Self::AtomicBoundary { key },
            CommitError::AtomicDeliveryBoundary { consumed } => {
                Self::AtomicDeliveryBoundary { consumed }
            }
            CommitError::IdentityCollision { owner, key, .. } => {
                Self::IdentityCollision { owner, key }
            }
            CommitError::DuplicateKey { key } => Self::InvalidOutput {
                reason: format!("{key} appears twice in one commit"),
            },
            CommitError::OwnedRowsProtected { key } => Self::InvalidOutput {
                reason: format!("{key} belongs to a protected owned-row transaction"),
            },
            CommitError::DerivedAggregateViolation { key, reason } => Self::InvalidOutput {
                reason: format!("{key} violates derived aggregate consistency: {reason}"),
            },
            CommitError::ReversalViolation { key, reason } => Self::InvalidOutput {
                reason: format!("{key} violates reversal discipline: {reason}"),
            },
            CommitError::IdentifierTooLong {
                field,
                actual_bytes,
                max_bytes,
            } => Self::IdentifierTooLong {
                field,
                actual_bytes,
                max_bytes,
            },
            CommitError::ImmutableObject { key } => Self::ImmutableObject { key },
            CommitError::ImmutableStateWrite { key } => Self::ImmutableStateWrite { key },
            CommitError::CreateOnlyField { key, property } => {
                Self::CreateOnlyField { key, property }
            }
            CommitError::NotPending { consumed } | CommitError::ReceiptNotAccepted { consumed } => {
                Self::NotPending { consumed }
            }
            CommitError::Conflict {
                key,
                expected,
                current,
            } => Self::Stale {
                key,
                expected,
                current,
            },
            changed @ (CommitError::LinkConflict { .. }
            | CommitError::LinkReadConflict { .. }
            | CommitError::PredicateReadConflict { .. }) => Self::changed(&changed),
            read_set @ (CommitError::DuplicateLink { .. }
            | CommitError::UnsupportedLinkRead { .. }
            | CommitError::DuplicateLinkRead { .. }
            | CommitError::LinkReadTooLarge { .. }
            | CommitError::InvalidLinkRead { .. }
            | CommitError::UnsupportedPredicateRead { .. }
            | CommitError::InvalidPredicateRead { .. }
            | CommitError::DanglingLink { .. }
            | CommitError::LinkTarget { .. }
            | CommitError::TypeMismatch { .. }
            | CommitError::LinkCardinality { .. }
            | CommitError::LinkRequired { .. }) => Self::InvalidOutput {
                reason: read_set.to_string(),
            },
            CommitError::AccountingPosting { key, reason } => {
                Self::AccountingPosting { key, reason }
            }
            CommitError::InvariantViolation {
                key,
                owner,
                version,
                id,
                message,
                outcome,
            } => Self::InvariantViolation {
                key,
                owner,
                version,
                id,
                message,
                outcome,
            },
            CommitError::InvariantBudgetExceeded { key, limit } => {
                Self::InvariantBudgetExceeded { key, limit }
            }
            CommitError::TraversalLimitExceeded { key, reason } => {
                Self::TraversalLimitExceeded { key, reason }
            }
            CommitError::EffectiveValues { key, reason } => Self::InvalidOutput {
                reason: format!("{key}: {reason}"),
            },
            CommitError::InvariantModel { key, interface } => Self::InvalidOutput {
                reason: format!("{key}: invariant model is missing interface {interface}"),
            },
            CommitError::ObservationAuthorization => Self::InvalidOutput {
                reason: "observation authorization did not match its prepared commit".to_owned(),
            },
            CommitError::EventLimitExceeded { limit, actual } => Self::EnvelopeExceeded {
                kind: crate::decider::EnvelopeKind::Events,
                limit,
                actual,
            },
            CommitError::Overflow => Self::Overflow,
            CommitError::Host(error) => Self::Host(error),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum EffectiveValuesError {
    #[error("unsupported effective property `{property}`: {feature}")]
    Unsupported { property: String, feature: String },
    #[error(transparent)]
    Runtime(#[from] RuntimeValueError),
    #[error("effective property `{property}` expects {expected}")]
    ValueType {
        property: String,
        expected: &'static str,
    },
    #[error("effective property `{property}` exceeds bound: {reason}")]
    ValueBound { property: String, reason: String },
    #[error("effective property `{property}` needs a value")]
    Required { property: String },
    #[error(transparent)]
    ViewRefused(#[from] norn_checker::EffectiveViewRefused),
}

fn effective_property_kind(property: &EffectiveProperty) -> PropertyKind {
    match &property.kind {
        EffectiveKind::Base(property_type) => property_type.kind(),
        EffectiveKind::Registry(_) | EffectiveKind::Unresolved => PropertyKind::Ref,
    }
}

fn fits_form(form: &norn_ir::v2::ty::CoreType, value: &RuntimeValue) -> bool {
    norn_core::persisted::core(form, value)
        .is_some_and(|value| norn_core::Abs::of(form).is_ok_and(|bounds| bounds.contains(&value)))
}

fn effective_value(
    property: &EffectiveProperty,
    submitted: Option<&RuntimeValue>,
    limits: &norn_ir::ValueLimits,
) -> Result<RuntimeValue, EffectiveValuesError> {
    let (value, beyond) = normalized_value(property, submitted, limits)?;
    beyond.map_or(Ok(value), Err)
}

fn normalized_value(
    property: &EffectiveProperty,
    submitted: Option<&RuntimeValue>,
    limits: &norn_ir::ValueLimits,
) -> Result<(RuntimeValue, Option<EffectiveValuesError>), EffectiveValuesError> {
    let name = property.id.as_str();
    let value = match submitted {
        Some(value) => value.clone(),
        None => property
            .default()
            .map(|default| property.runtime_default_literal(&default.0))
            .transpose()?
            .unwrap_or(RuntimeValue::Null),
    };
    let kind = effective_property_kind(property);
    let encoded =
        property_codec::encode(kind, &value).map_err(|error| property_codec_error(name, error))?;
    let value = property_codec::decode(kind, &encoded)
        .map_err(|error| property_codec_error(name, error))?;
    let value = property.canonical_runtime_value(&value);
    let Err(violation) = property.check_value_bounds(&value, limits) else {
        return Ok((value, None));
    };
    let error = EffectiveValuesError::ValueBound {
        property: name.to_owned(),
        reason: violation.to_string(),
    };
    if property.check_general_bounds(&value, limits).is_err() {
        return Err(error);
    }
    Ok((value, Some(error)))
}

fn property_codec_error(property: &str, error: PropertyCodecError) -> EffectiveValuesError {
    match error {
        PropertyCodecError::Runtime(error) => EffectiveValuesError::Runtime(error),
        PropertyCodecError::ValueType(expected) => EffectiveValuesError::ValueType {
            property: property.to_owned(),
            expected,
        },
        PropertyCodecError::Corrupt => {
            EffectiveValuesError::Runtime(RuntimeValueError::InvalidJson {
                message: format!(
                    "effective property {property:?} did not round-trip through storage"
                ),
            })
        }
    }
}

#[cfg(test)]
mod event_tests {
    use super::{FactEvent, RuntimeValue};
    use norn_ir::runtime::{decode, encode};

    #[test]
    fn exact_event_objects_decode_independently_of_operation_order() -> Result<(), String> {
        for source in [
            r#"{"key":{"objectType":"test.Case","key":"k"},"values":{"amount":9007199254740993.00000000001,"note":null},"op":"created"}"#,
            r#"{"op":"modified","key":{"objectType":"test.Case","key":"k"},"beforeVersion":1,"afterVersion":2,"before":{"amount":9007199254740993.00000000001},"after":{"amount":9007199254740993.00000000002},"changedProperties":["amount"]}"#,
            r#"{"op":"command_enqueued","commandId":"c","generation":0,"idempotencyKey":"cmd","actionCall":"a","payload":{"args":[{"n":9007199254740993.00000000001}]}}"#,
            r#"{"op":"deleted","key":{"objectType":"test.Case","key":"k"}}"#,
        ] {
            let original = RuntimeValue::from_json_text(source).map_err(|e| e.to_string())?;
            let event = decode::<FactEvent>(&original)?;
            assert_eq!(encode(&event)?, original);
        }
        Ok(())
    }

    #[test]
    fn fact_events_reject_unknown_mixed_and_duplicate_fields() {
        for source in [
            r#"{"op":"other","key":{"objectType":"test.Case","key":"k"}}"#,
            r#"{"op":"deleted","key":{"objectType":"test.Case","key":"k"},"values":{}}"#,
            r#"{"op":"created","key":{"objectType":"test.Case","key":"k"}}"#,
            r#"{"op":"deleted","key":{"objectType":"test.Case","key":"k"},"op":"deleted"}"#,
            r#"{"op":"created","key":{"objectType":"test.Case","key":"k"},"values":{"n":1,"n":2}}"#,
        ] {
            assert!(
                serde_json::from_str::<FactEvent>(source).is_err(),
                "{source}"
            );
        }
    }
}
