#![doc = " Canonical states and the step semantics: enabledness, firing, laws and"]
#![doc = " obligations. Guards, effects and invariants run through `norn-core`."]

use std::collections::{BTreeMap, BTreeSet};

use norn_core::{AdmittedCore, EvalExit, ValidatedInputs, Value, eval};
use norn_ir::v2::claims::{ClaimRef, ClaimState};
use norn_ir::v2::core::ReadPath;
use norn_ir::{ObjectTypeName, PropertyId};
use serde::{Deserialize, Serialize};

use crate::model::{
    ActionModel, FieldDomain, FieldValue, LawSpec, LifecycleModel, McError, McModel, McProgram,
    TransitionModel, Update, binding, holds,
};
use crate::trace::{ClaimFault, Property};

#[doc = " The durable state of one object's claim."]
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

#[doc = " One object: its claim, its clock in the current lifecycle state, and its"]
#[doc = " fields."]
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Instance {
    pub claim: ClaimStatus,
    pub clock: u32,
    pub fields: BTreeMap<PropertyId, FieldValue>,
}

#[doc = " A canonical state: objects keyed by type then id, so equal states have"]
#[doc = " one representation and one order."]
#[derive(Debug, Clone, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct McState {
    pub objects: BTreeMap<ObjectTypeName, BTreeMap<String, Instance>>,
}

impl McState {
    #[doc = " The object `object`, if present."]
    #[must_use]
    pub fn instance(&self, object: &ClaimRef) -> Option<&Instance> {
        self.objects
            .get(&object.object_type)?
            .get(&object.object_id)
    }

    #[doc = " One field of `object`, if present."]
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

#[doc = " Pre-resolved core program over fixed alias bindings."]
#[derive(Debug)]
pub(crate) struct CompiledProgram<'m> {
    core: &'m AdmittedCore,
    reads: Vec<(&'m ReadPath, Result<&'m ClaimRef, &'m str>)>,
}

impl<'m> CompiledProgram<'m> {
    pub(crate) fn new(program: &'m McProgram, aliases: &'m BTreeMap<String, ClaimRef>) -> Self {
        let reads = program
            .reads
            .iter()
            .map(|path| {
                let target = aliases.get(&path.alias).ok_or(path.alias.as_str());
                (path, target)
            })
            .collect();
        Self {
            core: &program.core,
            reads,
        }
    }
}

#[doc = " Pre-resolved store-gate role of one action binding."]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StoreBindingKind {
    Produce,
    RequireNoLifecycle,
    RequireLifecycleConsume,
    RequireLifecycleUse,
}

#[derive(Debug)]
pub(crate) struct StoreBinding<'m> {
    object: &'m ClaimRef,
    kind: StoreBindingKind,
}

#[derive(Debug)]
pub(crate) struct CompiledTransition<'m> {
    object: &'m ClaimRef,
    lifecycle: &'m LifecycleModel,
    transition: &'m TransitionModel,
}

#[derive(Debug)]
pub(crate) enum CompiledUpdate<'m> {
    Set(&'m FieldValue),
    Add(i64),
    Core(CompiledProgram<'m>),
}

#[derive(Debug)]
pub(crate) struct CompiledWrite<'m> {
    object: &'m ClaimRef,
    property: &'m PropertyId,
    domain: &'m FieldDomain,
    update: CompiledUpdate<'m>,
}

#[doc = " Pre-resolved action avoiding repeated binding, lifecycle and domain lookups."]
#[derive(Debug)]
pub(crate) struct CompiledAction<'m> {
    pub(crate) action: &'m ActionModel,
    store_bindings: Option<Vec<StoreBinding<'m>>>,
    transition: Option<CompiledTransition<'m>>,
    guard: Option<CompiledProgram<'m>>,
    refusals: Vec<CompiledProgram<'m>>,
    produce: Vec<(&'m ClaimRef, Instance)>,
    consume: Vec<&'m ClaimRef>,
    pin: Vec<&'m ClaimRef>,
    release: Vec<&'m ClaimRef>,
    writes: Vec<CompiledWrite<'m>>,
}

impl<'m> CompiledAction<'m> {
    pub(crate) fn new(model: &'m McModel, action: &'m ActionModel) -> Result<Self, McError> {
        let store_bindings = action.store_gated.then(|| {
            action
                .bindings
                .iter()
                .map(|(slot, object)| {
                    let kind = if holds(&action.claims.produce, slot) {
                        StoreBindingKind::Produce
                    } else if model.lifecycle_of(object).is_none() {
                        StoreBindingKind::RequireNoLifecycle
                    } else if holds(&action.claims.consume, slot) {
                        StoreBindingKind::RequireLifecycleConsume
                    } else {
                        StoreBindingKind::RequireLifecycleUse
                    };
                    StoreBinding { object, kind }
                })
                .collect()
        });
        let transition = match &action.transition {
            Some((slot, id)) => {
                let object = binding(action, slot)?;
                let lifecycle = model
                    .lifecycle_of(object)
                    .ok_or_else(|| McError::Invalid(format!("{slot} has no lifecycle")))?;
                let transition = lifecycle
                    .transition(id)
                    .ok_or_else(|| McError::Invalid(id.0.clone()))?;
                Some(CompiledTransition {
                    object,
                    lifecycle,
                    transition,
                })
            }
            None => None,
        };
        let guard = action
            .guard
            .as_ref()
            .map(|program| CompiledProgram::new(program, &action.bindings));
        let refusals = action
            .refusals
            .iter()
            .map(|program| CompiledProgram::new(program, &action.bindings))
            .collect();
        let produce = action
            .claims
            .produce
            .iter()
            .map(|slot| {
                let claim = binding(action, slot)?;
                Ok((claim, fresh(model, claim, None)?))
            })
            .collect::<Result<Vec<_>, McError>>()?;
        let resolve_slots = |slots: &BTreeSet<String>| -> Result<Vec<&'m ClaimRef>, McError> {
            slots.iter().map(|slot| binding(action, slot)).collect()
        };
        let consume = resolve_slots(&action.claims.consume)?;
        let pin = resolve_slots(&action.claims.pin)?;
        let release = resolve_slots(&action.claims.release)?;
        let writes = action
            .writes
            .iter()
            .map(|write| {
                let object = binding(action, &write.target.alias)?;
                let property = &write.target.property;
                let domain = model.domain(object, property)?;
                let update = match &write.update {
                    Update::Set(value) => CompiledUpdate::Set(value),
                    Update::Add(delta) => CompiledUpdate::Add(*delta),
                    Update::Core(program) => {
                        CompiledUpdate::Core(CompiledProgram::new(program, &action.bindings))
                    }
                };
                Ok(CompiledWrite {
                    object,
                    property,
                    domain,
                    update,
                })
            })
            .collect::<Result<Vec<_>, McError>>()?;
        Ok(Self {
            action,
            store_bindings,
            transition,
            guard,
            refusals,
            produce,
            consume,
            pin,
            release,
            writes,
        })
    }
}

#[doc = " Pre-resolved tick step with per-state timer upper bounds."]
#[derive(Debug)]
pub(crate) struct CompiledTick<'m> {
    pub(crate) object: ClaimRef,
    lifecycle: &'m LifecycleModel,
    max_timer_by_state: BTreeMap<&'m str, u32>,
}

impl<'m> CompiledTick<'m> {
    pub(crate) fn new(object: ClaimRef, lifecycle: &'m LifecycleModel) -> Self {
        let mut max_timer_by_state: BTreeMap<&'m str, u32> = BTreeMap::new();
        for transition in &lifecycle.transitions {
            let Some(limit) = transition.timer_ticks else {
                continue;
            };
            for state in &transition.from {
                max_timer_by_state
                    .entry(state.as_str())
                    .and_modify(|existing| *existing = (*existing).max(limit))
                    .or_insert(limit);
            }
        }
        Self {
            object,
            lifecycle,
            max_timer_by_state,
        }
    }
}

#[doc = " Pre-resolved timer step with direct lifecycle and threshold references."]
#[derive(Debug)]
pub(crate) struct CompiledTimer<'m> {
    pub(crate) object: ClaimRef,
    lifecycle: &'m LifecycleModel,
    pub(crate) transition: &'m TransitionModel,
    ticks: u32,
}

impl<'m> CompiledTimer<'m> {
    pub(crate) const fn new(
        object: ClaimRef,
        lifecycle: &'m LifecycleModel,
        transition: &'m TransitionModel,
        ticks: u32,
    ) -> Self {
        Self {
            object,
            lifecycle,
            transition,
            ticks,
        }
    }
}

#[doc = " Pre-resolved global law."]
#[derive(Debug)]
pub(crate) enum CompiledLaw<'m> {
    Invariant {
        name: &'m str,
        program: CompiledProgram<'m>,
    },
    WhilePresent {
        name: &'m str,
        required: Vec<&'m ClaimRef>,
        program: CompiledProgram<'m>,
    },
    Conservation {
        name: &'m str,
        terms: &'m [(ClaimRef, PropertyId)],
        total: i128,
    },
}

impl<'m> CompiledLaw<'m> {
    pub(crate) fn new(law: &'m LawSpec) -> Self {
        match law {
            LawSpec::Invariant {
                name,
                aliases,
                program,
            } => Self::Invariant {
                name: name.as_str(),
                program: CompiledProgram::new(program, aliases),
            },
            LawSpec::WhilePresent {
                name,
                aliases,
                program,
            } => Self::WhilePresent {
                name: name.as_str(),
                required: aliases.values().collect(),
                program: CompiledProgram::new(program, aliases),
            },
            LawSpec::Conservation { name, terms, total } => Self::Conservation {
                name: name.as_str(),
                terms: terms.as_slice(),
                total: i128::from(*total),
            },
        }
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

#[doc = " Evaluate pre-resolved `program` against `state`; absent objects contribute"]
#[doc = " no reads."]
fn run_compiled(program: &CompiledProgram<'_>, state: &McState) -> Result<FieldValue, Property> {
    let fault = |detail: String| Property::Eval { detail };
    let mut reads = BTreeMap::new();
    for &(path, target) in &program.reads {
        let object = target.map_err(|alias| fault(format!("unbound alias {alias}")))?;
        if let Some(value) = state.field(object, &path.property) {
            reads.insert(path.clone(), to_value(value));
        }
    }
    let inputs = ValidatedInputs::new(program.core, Vec::new(), reads)
        .map_err(|error| fault(error.to_string()))?;
    let report = eval(program.core, &inputs).map_err(|error| fault(error.to_string()))?;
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

#[doc = " Whether the claim store lets a `store_gated` `action` reach its guard in"]
#[doc = " `state`, with the bound consumed object of a lifecycle type it would fault on."]
fn store_open<'a>(
    bindings: &'a [StoreBinding<'a>],
    state: &McState,
) -> (bool, Option<(StoreBindingKind, &'a ClaimRef)>) {
    let mut spent = None;
    for entry in bindings {
        match (entry.kind, status(state, entry.object)) {
            (StoreBindingKind::Produce, None)
            | (
                StoreBindingKind::RequireNoLifecycle
                | StoreBindingKind::RequireLifecycleConsume
                | StoreBindingKind::RequireLifecycleUse,
                Some(ClaimStatus::Live | ClaimStatus::Pinned),
            ) => {}
            (
                StoreBindingKind::RequireLifecycleConsume | StoreBindingKind::RequireLifecycleUse,
                Some(ClaimStatus::Consumed),
            ) => {
                spent.get_or_insert((entry.kind, entry.object));
            }
            (StoreBindingKind::Produce, Some(_))
            | (StoreBindingKind::RequireNoLifecycle, None | Some(ClaimStatus::Consumed))
            | (
                StoreBindingKind::RequireLifecycleConsume | StoreBindingKind::RequireLifecycleUse,
                None,
            ) => return (false, None),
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

#[doc = " Whether `action`'s claim gate, transition source state, guard and"]
#[doc = " refusals let it fire in `state`."]
pub(crate) fn action_enabled(
    action: &CompiledAction<'_>,
    state: &McState,
) -> Result<bool, Property> {
    let mut spent = None;
    if let Some(bindings) = &action.store_bindings {
        let (open, consumed) = store_open(bindings, state);
        if !open {
            return Ok(false);
        }
        spent = consumed;
    }
    if let Some(tr) = &action.transition {
        let Some(instance) = state.instance(tr.object) else {
            return Ok(false);
        };
        if !current(instance, tr.lifecycle).is_some_and(|at| holds(&tr.transition.from, at)) {
            return Ok(false);
        }
    }
    if let Some(guard) = &action.guard
        && !boolean(action.action, &run_compiled(guard, state)?)?
    {
        return Ok(false);
    }
    for refusal in &action.refusals {
        if boolean(action.action, &run_compiled(refusal, state)?)? {
            return Ok(false);
        }
    }
    match spent {
        Some((StoreBindingKind::RequireLifecycleConsume, claim)) => {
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

#[doc = " The claim checks of `action` against `state`, before any effect."]
fn check_claims(action: &CompiledAction<'_>, state: &McState) -> Result<(), Property> {
    for &(claim, _) in &action.produce {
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
            action.consume.as_slice(),
            (ClaimStatus::Live, ClaimStatus::Live),
            ClaimFault::DoubleConsume,
        ),
        (
            action.pin.as_slice(),
            (ClaimStatus::Live, ClaimStatus::Pinned),
            ClaimFault::UseAfterConsume,
        ),
        (
            action.release.as_slice(),
            (ClaimStatus::Pinned, ClaimStatus::Pinned),
            ClaimFault::UseAfterConsume,
        ),
    ];
    for (claims, allowed, after_consume) in rows {
        for &claim in claims {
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

#[doc = " `object` exists in `next` and was not consumed before the step."]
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
    write: &CompiledWrite<'_>,
    state: &McState,
) -> Result<FieldValue, Property> {
    match &write.update {
        CompiledUpdate::Set(value) => Ok((*value).clone()),
        CompiledUpdate::Add(delta) => match state.field(write.object, write.property) {
            Some(FieldValue::Int(number)) => number
                .checked_add(*delta)
                .map(FieldValue::Int)
                .ok_or_else(|| Property::Domain {
                    object: write.object.clone(),
                    property: write.property.clone(),
                }),
            Some(FieldValue::Bool(_) | FieldValue::Enum(_)) | None => Err(Property::Eval {
                detail: format!("{} adds to a missing integer", action.name),
            }),
        },
        CompiledUpdate::Core(program) => run_compiled(program, state),
    }
}

#[doc = " Fire `action` on `state`: create produced objects, compute every write on"]
#[doc = " that state, take the transition, apply the writes, then end, pin and"]
#[doc = " release claims."]
pub(crate) fn fire_action(
    action: &CompiledAction<'_>,
    state: &McState,
    values: &mut Vec<FieldValue>,
) -> Result<McState, Property> {
    check_claims(action, state)?;
    let mut next = state.clone();
    for (claim, template) in &action.produce {
        next.insert(claim, template.clone());
    }
    values.clear();
    for write in &action.writes {
        writable(state, &next, write.object)?;
        values.push(compute(action.action, write, &next)?);
    }
    if let Some(tr) = &action.transition {
        writable(state, &next, tr.object)?;
        move_to(&mut next, tr.object, tr.lifecycle, tr.transition);
    }
    for (write, value) in action.writes.iter().zip(values.drain(..)) {
        match next.instance_mut(write.object) {
            Some(instance) if write.domain.admits(&value) => {
                if let Some(slot) = instance.fields.get_mut(write.property) {
                    *slot = value;
                } else {
                    instance.fields.insert(write.property.clone(), value);
                }
            }
            Some(_) | None => {
                return Err(Property::Domain {
                    object: write.object.clone(),
                    property: write.property.clone(),
                });
            }
        }
    }
    let ends = [
        (action.consume.as_slice(), ClaimStatus::Consumed),
        (action.pin.as_slice(), ClaimStatus::Pinned),
        (action.release.as_slice(), ClaimStatus::Live),
    ];
    for (claims, to) in ends {
        for &claim in claims {
            if let Some(instance) = next.instance_mut(claim) {
                instance.claim = to;
            }
        }
    }
    Ok(next)
}

fn move_to(
    next: &mut McState,
    object: &ClaimRef,
    lifecycle: &LifecycleModel,
    transition: &TransitionModel,
) {
    if let Some(instance) = next.instance_mut(object) {
        if let Some(slot) = instance.fields.get_mut(&lifecycle.property) {
            *slot = FieldValue::Enum(transition.to.clone());
        } else {
            instance.fields.insert(
                lifecycle.property.clone(),
                FieldValue::Enum(transition.to.clone()),
            );
        }
        instance.clock = 0;
    }
}

#[doc = " Whether `tick.object`'s clock may advance: a timer leaves its state and has"]
#[doc = " not yet fired."]
pub(crate) fn tick_enabled(tick: &CompiledTick<'_>, state: &McState) -> bool {
    let Some(instance) = state.instance(&tick.object) else {
        return false;
    };
    if instance.claim == ClaimStatus::Consumed {
        return false;
    }
    current(instance, tick.lifecycle)
        .and_then(|at| tick.max_timer_by_state.get(at))
        .is_some_and(|&limit| instance.clock < limit)
}

pub(crate) fn timer_enabled(timer: &CompiledTimer<'_>, state: &McState) -> bool {
    let Some(instance) = state.instance(&timer.object) else {
        return false;
    };
    instance.claim != ClaimStatus::Consumed
        && instance.clock >= timer.ticks
        && current(instance, timer.lifecycle).is_some_and(|at| holds(&timer.transition.from, at))
}

pub(crate) fn fire_tick(state: &McState, object: &ClaimRef) -> McState {
    let mut next = state.clone();
    if let Some(instance) = next.instance_mut(object) {
        instance.clock = instance.clock.saturating_add(1);
    }
    next
}

pub(crate) fn fire_timer(state: &McState, timer: &CompiledTimer<'_>) -> McState {
    let mut next = state.clone();
    move_to(&mut next, &timer.object, timer.lifecycle, timer.transition);
    next
}

fn all_present(state: &McState, required: &[&ClaimRef]) -> bool {
    required
        .iter()
        .all(|object| state.instance(object).is_some())
}

#[doc = " Check one compiled law against `state`."]
fn check_one_law(law: &CompiledLaw<'_>, state: &McState) -> Option<Property> {
    match law {
        CompiledLaw::WhilePresent { required, .. } if !all_present(state, required) => None,
        CompiledLaw::Invariant { name, program }
        | CompiledLaw::WhilePresent { name, program, .. } => match run_compiled(program, state) {
            Ok(FieldValue::Bool(true)) => None,
            Ok(FieldValue::Bool(false) | FieldValue::Int(_) | FieldValue::Enum(_)) => {
                Some(Property::Law {
                    name: (*name).to_owned(),
                })
            }
            Err(fault) => Some(fault),
        },
        CompiledLaw::Conservation { name, terms, total } => {
            let sum = terms.iter().try_fold(0_i128, |sum, (object, property)| {
                match state.field(object, property) {
                    Some(FieldValue::Int(number)) => sum.checked_add(i128::from(*number)),
                    None => Some(sum),
                    Some(FieldValue::Bool(_) | FieldValue::Enum(_)) => None,
                }
            });
            if sum == Some(*total) {
                None
            } else {
                Some(Property::Law {
                    name: (*name).to_owned(),
                })
            }
        }
    }
}

#[doc = " The first law `state` violates."]
pub(crate) fn law_violation(laws: &[CompiledLaw<'_>], state: &McState) -> Option<Property> {
    for law in laws {
        if let Some(violation) = check_one_law(law, state) {
            return Some(violation);
        }
    }
    None
}

#[doc = " The first law among `subset` that `state` violates (used for write-frame-filtered checks)."]
pub(crate) fn law_violation_subset(
    laws: &[CompiledLaw<'_>],
    subset: &[usize],
    state: &McState,
) -> Option<Property> {
    for &idx in subset {
        if let Some(law) = laws.get(idx)
            && let Some(violation) = check_one_law(law, state)
        {
            return Some(violation);
        }
    }
    None
}

#[doc = " Whether `claim` exists and has not been consumed."]
pub(crate) fn undischarged(state: &McState, claim: &ClaimRef) -> bool {
    status(state, claim).is_some_and(|found| found != ClaimStatus::Consumed)
}

#[doc = " Whether every unconsumed object with a lifecycle rests in a terminal state."]
pub(crate) fn settled(model: &McModel, state: &McState) -> bool {
    state.objects.iter().all(|(name, instances)| {
        let Some(lifecycle) = model.types.get(name).and_then(|ty| ty.lifecycle.as_ref()) else {
            return true;
        };
        instances.values().all(|instance| {
            instance.claim == ClaimStatus::Consumed
                || current(instance, lifecycle).is_some_and(|at| holds(&lifecycle.terminal, at))
        })
    })
}
