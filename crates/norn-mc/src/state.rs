//! Canonical states and the step semantics: enabledness, firing, laws and
//! obligations. Guards, effects and invariants run through `norn-core`.

use std::collections::BTreeMap;

use norn_core::{EvalExit, ValidatedInputs, Value, eval};
use norn_ir::v2::claims::{ClaimRef, ClaimState};
use norn_ir::{ObjectTypeName, PropertyId};
use serde::{Deserialize, Serialize};

use crate::model::{
    ActionModel, FieldValue, LawSpec, LifecycleModel, McError, McModel, McProgram, TransitionModel,
    Update, binding, holds,
};
use crate::trace::{ClaimFault, Property};

/// The durable state of one object's claim.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ClaimStatus {
    Live,
    Pinned,
    Consumed,
}

impl From<ClaimStatus> for ClaimState {
    fn from(status: ClaimStatus) -> Self {
        match status {
            ClaimStatus::Live => Self::Live,
            ClaimStatus::Pinned => Self::Pinned,
            ClaimStatus::Consumed => Self::Consumed,
        }
    }
}

/// One object: its claim, its clock in the current lifecycle state, and its
/// fields.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Instance {
    pub claim: ClaimStatus,
    pub clock: u32,
    pub fields: BTreeMap<PropertyId, FieldValue>,
}

/// A canonical state: objects keyed by type then id, so equal states have
/// one representation and one order.
#[derive(Debug, Clone, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct McState {
    pub objects: BTreeMap<ObjectTypeName, BTreeMap<String, Instance>>,
}

impl McState {
    /// The object `object`, if present.
    #[must_use]
    pub fn instance(&self, object: &ClaimRef) -> Option<&Instance> {
        self.objects
            .get(&object.object_type)?
            .get(&object.object_id)
    }

    /// One field of `object`, if present.
    #[must_use]
    pub fn field(&self, object: &ClaimRef, property: &PropertyId) -> Option<&FieldValue> {
        self.instance(object)?.fields.get(property)
    }

    fn instance_mut(&mut self, object: &ClaimRef) -> Option<&mut Instance> {
        self.objects
            .get_mut(&object.object_type)?
            .get_mut(&object.object_id)
    }

    pub(crate) fn insert(&mut self, object: &ClaimRef, instance: Instance) {
        self.objects
            .entry(object.object_type.clone())
            .or_default()
            .insert(object.object_id.clone(), instance);
    }
}

pub(crate) fn fresh(
    model: &McModel,
    object: &ClaimRef,
    overrides: Option<&BTreeMap<PropertyId, FieldValue>>,
) -> Result<Instance, McError> {
    let mut fields: BTreeMap<PropertyId, FieldValue> = model
        .type_of(object)?
        .fields
        .iter()
        .map(|(property, spec)| (property.clone(), spec.initial.clone()))
        .collect();
    if let Some(overrides) = overrides {
        fields.extend(
            overrides
                .iter()
                .map(|(key, value)| (key.clone(), value.clone())),
        );
    }
    Ok(Instance {
        claim: ClaimStatus::Live,
        clock: 0,
        fields,
    })
}

fn internal(error: &McError) -> Property {
    Property::Eval {
        detail: error.to_string(),
    }
}

fn to_value(value: &FieldValue) -> Value {
    match value {
        FieldValue::Bool(flag) => Value::Bool(*flag),
        FieldValue::Int(number) => Value::Int(*number),
        FieldValue::Enum(text) => Value::Text(text.clone()),
    }
}

fn from_value(value: Value) -> Result<FieldValue, Property> {
    match value {
        Value::Bool(flag) => Ok(FieldValue::Bool(flag)),
        Value::Int(number) => Ok(FieldValue::Int(number)),
        Value::Text(text) => Ok(FieldValue::Enum(text)),
        Value::Dec(_)
        | Value::Date(_)
        | Value::Instant(_)
        | Value::Duration(_)
        | Value::None
        | Value::Some(_)
        | Value::List(_)
        | Value::Record(_)
        | Value::Json(_) => Err(Property::Eval {
            detail: "result outside the field domains".into(),
        }),
    }
}

/// Evaluate `program` with each alias read from `state`; absent objects
/// contribute no reads.
pub(crate) fn run(
    program: &McProgram,
    aliases: &BTreeMap<String, ClaimRef>,
    state: &McState,
) -> Result<FieldValue, Property> {
    let fault = |detail: String| Property::Eval { detail };
    let mut reads = BTreeMap::new();
    for path in &program.reads {
        let object = aliases
            .get(&path.alias)
            .ok_or_else(|| fault(format!("unbound alias {}", path.alias)))?;
        if let Some(value) = state.field(object, &path.property) {
            reads.insert(path.clone(), to_value(value));
        }
    }
    let inputs = ValidatedInputs::new(&program.core, Vec::new(), reads)
        .map_err(|error| fault(error.to_string()))?;
    let report = eval(&program.core, &inputs).map_err(|error| fault(error.to_string()))?;
    match report.exit {
        EvalExit::Value(value) => from_value(value),
        EvalExit::Trap(site) => Err(fault(format!("{:?} trap", site.kind))),
        EvalExit::OutOfFuel => Err(fault("out of fuel".into())),
    }
}

fn current<'s>(instance: &'s Instance, lifecycle: &LifecycleModel) -> Option<&'s str> {
    match instance.fields.get(&lifecycle.property) {
        Some(FieldValue::Enum(state)) => Some(state),
        Some(FieldValue::Bool(_) | FieldValue::Int(_)) | None => None,
    }
}

/// Whether the claim store lets a `store_gated` `action` reach its guard in
/// `state`, with the bound consumed object of a lifecycle type it would fault on.
fn store_open<'a>(
    model: &McModel,
    action: &'a ActionModel,
    state: &McState,
) -> (bool, Option<(&'a String, &'a ClaimRef)>) {
    let mut spent = None;
    for (slot, object) in &action.bindings {
        match (holds(&action.claims.produce, slot), status(state, object)) {
            (true, None) | (false, Some(ClaimStatus::Live | ClaimStatus::Pinned)) => {}
            (false, Some(ClaimStatus::Consumed)) if model.lifecycle_of(object).is_some() => {
                spent.get_or_insert((slot, object));
            }
            (true, Some(_)) | (false, None | Some(ClaimStatus::Consumed)) => return (false, None),
        }
    }
    (true, spent)
}

fn boolean(action: &ActionModel, value: &FieldValue) -> Result<bool, Property> {
    match value {
        FieldValue::Bool(holds) => Ok(*holds),
        FieldValue::Int(_) | FieldValue::Enum(_) => Err(Property::Eval {
            detail: format!("guard of {} is not boolean", action.name),
        }),
    }
}

/// Whether `action`'s claim gate, transition source state, guard and
/// refusals let it fire in `state`.
pub(crate) fn action_enabled(
    model: &McModel,
    action: &ActionModel,
    state: &McState,
) -> Result<bool, Property> {
    let mut spent = None;
    if action.store_gated {
        let (open, consumed) = store_open(model, action, state);
        if !open {
            return Ok(false);
        }
        spent = consumed;
    }
    if let Some((slot, id)) = &action.transition {
        let object = binding(action, slot).map_err(|error| internal(&error))?;
        let Some(instance) = state.instance(object) else {
            return Ok(false);
        };
        let lifecycle = model.lifecycle_of(object);
        let transition = lifecycle.and_then(|lifecycle| lifecycle.transition(id));
        let at = lifecycle.and_then(|lifecycle| current(instance, lifecycle));
        if !matches!((transition, at), (Some(transition), Some(at)) if transition.from.contains(at))
        {
            return Ok(false);
        }
    }
    if let Some(guard) = &action.guard
        && !boolean(action, &run(guard, &action.bindings, state)?)?
    {
        return Ok(false);
    }
    for refusal in &action.refusals {
        if boolean(action, &run(refusal, &action.bindings, state)?)? {
            return Ok(false);
        }
    }
    match spent {
        Some((slot, claim)) if holds(&action.claims.consume, slot) => {
            Err(claim_fault(ClaimFault::DoubleConsume, claim))
        }
        Some((_, claim)) => Err(claim_fault(ClaimFault::UseAfterConsume, claim)),
        None => Ok(true),
    }
}

fn claim_fault(fault: ClaimFault, claim: &ClaimRef) -> Property {
    Property::Claim {
        fault,
        claim: claim.clone(),
    }
}

fn status(state: &McState, claim: &ClaimRef) -> Option<ClaimStatus> {
    state.instance(claim).map(|instance| instance.claim)
}

/// The claim checks of `action` against `state`, before any effect.
fn check_claims(action: &ActionModel, state: &McState) -> Result<(), Property> {
    let object = |slot: &String| binding(action, slot).map_err(|error| internal(&error));
    for slot in &action.claims.produce {
        let claim = object(slot)?;
        match status(state, claim) {
            None => {}
            Some(ClaimStatus::Consumed) => {
                return Err(claim_fault(ClaimFault::Resurrection, claim));
            }
            Some(ClaimStatus::Live | ClaimStatus::Pinned) => {
                return Err(claim_fault(ClaimFault::AlreadyProduced, claim));
            }
        }
    }
    let rows = [
        (
            &action.claims.consume,
            (ClaimStatus::Live, ClaimStatus::Live),
            ClaimFault::DoubleConsume,
        ),
        (
            &action.claims.pin,
            (ClaimStatus::Live, ClaimStatus::Pinned),
            ClaimFault::UseAfterConsume,
        ),
        (
            &action.claims.release,
            (ClaimStatus::Pinned, ClaimStatus::Pinned),
            ClaimFault::UseAfterConsume,
        ),
    ];
    for (slots, allowed, after_consume) in rows {
        for slot in slots {
            let claim = object(slot)?;
            let fault = match status(state, claim) {
                Some(found) if found == allowed.0 || found == allowed.1 => continue,
                None => ClaimFault::Missing,
                Some(ClaimStatus::Consumed) => after_consume,
                Some(ClaimStatus::Pinned) => ClaimFault::ConsumePinned,
                Some(ClaimStatus::Live) => ClaimFault::ReleaseUnpinned,
            };
            return Err(claim_fault(fault, claim));
        }
    }
    Ok(())
}

/// `object` exists in `next` and was not consumed before the step.
fn writable(before: &McState, next: &McState, object: &ClaimRef) -> Result<(), Property> {
    if next.instance(object).is_none() {
        return Err(claim_fault(ClaimFault::Missing, object));
    }
    if status(before, object) == Some(ClaimStatus::Consumed) {
        return Err(claim_fault(ClaimFault::UseAfterConsume, object));
    }
    Ok(())
}

fn compute(
    action: &ActionModel,
    update: &Update,
    object: &ClaimRef,
    property: &PropertyId,
    state: &McState,
) -> Result<FieldValue, Property> {
    match update {
        Update::Set(value) => Ok(value.clone()),
        Update::Add(delta) => match state.field(object, property) {
            Some(FieldValue::Int(number)) => number
                .checked_add(*delta)
                .map(FieldValue::Int)
                .ok_or_else(|| Property::Domain {
                    object: object.clone(),
                    property: property.clone(),
                }),
            Some(FieldValue::Bool(_) | FieldValue::Enum(_)) | None => Err(Property::Eval {
                detail: format!("{} adds to a missing integer", action.name),
            }),
        },
        Update::Core(program) => run(program, &action.bindings, state),
    }
}

/// Fire `action` on `state`: create produced objects, compute every write on
/// that state, take the transition, apply the writes, then end, pin and
/// release claims.
pub(crate) fn fire_action(
    model: &McModel,
    action: &ActionModel,
    state: &McState,
) -> Result<McState, Property> {
    check_claims(action, state)?;
    let object = |slot: &String| binding(action, slot).map_err(|error| internal(&error));
    let mut next = state.clone();
    for slot in &action.claims.produce {
        let claim = object(slot)?;
        next.insert(
            claim,
            fresh(model, claim, None).map_err(|error| internal(&error))?,
        );
    }
    let mut values = Vec::with_capacity(action.writes.len());
    for write in &action.writes {
        let claim = object(&write.target.alias)?;
        writable(state, &next, claim)?;
        let property = &write.target.property;
        values.push((
            claim,
            property,
            compute(action, &write.update, claim, property, &next)?,
        ));
    }
    if let Some((slot, id)) = &action.transition {
        let claim = object(slot)?;
        writable(state, &next, claim)?;
        let transition = model
            .lifecycle_of(claim)
            .and_then(|lifecycle| lifecycle.transition(id))
            .ok_or_else(|| internal(&McError::Invalid(id.0.clone())))?;
        move_to(model, &mut next, claim, transition);
    }
    for (claim, property, value) in values {
        let domain = model
            .domain(claim, property)
            .map_err(|error| internal(&error))?;
        let target = next.instance_mut(claim);
        match target {
            Some(instance) if domain.admits(&value) => {
                instance.fields.insert(property.clone(), value);
            }
            Some(_) | None => {
                return Err(Property::Domain {
                    object: claim.clone(),
                    property: property.clone(),
                });
            }
        }
    }
    let ends = [
        (&action.claims.consume, ClaimStatus::Consumed),
        (&action.claims.pin, ClaimStatus::Pinned),
        (&action.claims.release, ClaimStatus::Live),
    ];
    for (slots, to) in ends {
        for slot in slots {
            if let Some(instance) = next.instance_mut(object(slot)?) {
                instance.claim = to;
            }
        }
    }
    Ok(next)
}

fn move_to(model: &McModel, next: &mut McState, object: &ClaimRef, transition: &TransitionModel) {
    let property = model
        .lifecycle_of(object)
        .map(|lifecycle| lifecycle.property.clone());
    if let (Some(property), Some(instance)) = (property, next.instance_mut(object)) {
        instance
            .fields
            .insert(property, FieldValue::Enum(transition.to.clone()));
        instance.clock = 0;
    }
}

fn timed<'m>(
    model: &'m McModel,
    state: &McState,
    object: &ClaimRef,
) -> Option<(&'m LifecycleModel, u32, String)> {
    let instance = state.instance(object)?;
    if instance.claim == ClaimStatus::Consumed {
        return None;
    }
    let lifecycle = model.lifecycle_of(object)?;
    let at = current(instance, lifecycle)?.to_owned();
    Some((lifecycle, instance.clock, at))
}

/// Whether `object`'s clock may advance: a timer leaves its state and has
/// not yet fired.
pub(crate) fn tick_enabled(model: &McModel, state: &McState, object: &ClaimRef) -> bool {
    timed(model, state, object).is_some_and(|(lifecycle, clock, at)| {
        lifecycle
            .transitions
            .iter()
            .filter(|transition| holds(&transition.from, &at))
            .filter_map(|transition| transition.timer_ticks)
            .max()
            .is_some_and(|limit| clock < limit)
    })
}

pub(crate) fn timer_enabled(
    model: &McModel,
    state: &McState,
    object: &ClaimRef,
    transition: &TransitionModel,
) -> bool {
    timed(model, state, object).is_some_and(|(_, clock, at)| {
        transition.from.contains(&at) && transition.timer_ticks.is_some_and(|ticks| clock >= ticks)
    })
}

pub(crate) fn fire_tick(state: &McState, object: &ClaimRef) -> McState {
    let mut next = state.clone();
    if let Some(instance) = next.instance_mut(object) {
        instance.clock = instance.clock.saturating_add(1);
    }
    next
}

pub(crate) fn fire_timer(
    model: &McModel,
    state: &McState,
    object: &ClaimRef,
    transition: &TransitionModel,
) -> McState {
    let mut next = state.clone();
    move_to(model, &mut next, object, transition);
    next
}

/// The first law `state` violates.
pub(crate) fn law_violation(model: &McModel, state: &McState) -> Option<Property> {
    for law in &model.laws {
        match law {
            LawSpec::WhilePresent { aliases, .. }
                if aliases
                    .values()
                    .any(|object| state.instance(object).is_none()) => {}
            LawSpec::Invariant {
                name,
                aliases,
                program,
            }
            | LawSpec::WhilePresent {
                name,
                aliases,
                program,
            } => match run(program, aliases, state) {
                Ok(FieldValue::Bool(true)) => {}
                Ok(FieldValue::Bool(false) | FieldValue::Int(_) | FieldValue::Enum(_)) => {
                    return Some(Property::Law { name: name.clone() });
                }
                Err(fault) => return Some(fault),
            },
            LawSpec::Conservation { name, terms, total } => {
                let sum = terms.iter().try_fold(0_i128, |sum, (object, property)| {
                    match state.field(object, property) {
                        Some(FieldValue::Int(number)) => sum.checked_add(i128::from(*number)),
                        None => Some(sum),
                        Some(FieldValue::Bool(_) | FieldValue::Enum(_)) => None,
                    }
                });
                if sum != Some(i128::from(*total)) {
                    return Some(Property::Law { name: name.clone() });
                }
            }
        }
    }
    None
}

/// Whether `claim` exists and has not been consumed.
pub(crate) fn undischarged(state: &McState, claim: &ClaimRef) -> bool {
    status(state, claim).is_some_and(|found| found != ClaimStatus::Consumed)
}

/// Whether every unconsumed object with a lifecycle rests in a terminal state.
pub(crate) fn settled(model: &McModel, state: &McState) -> bool {
    state.objects.iter().all(|(name, instances)| {
        let Some(lifecycle) = model.types.get(name).and_then(|ty| ty.lifecycle.as_ref()) else {
            return true;
        };
        instances.values().all(|instance| {
            instance.claim == ClaimStatus::Consumed
                || current(instance, lifecycle).is_some_and(|at| lifecycle.terminal.contains(at))
        })
    })
}
