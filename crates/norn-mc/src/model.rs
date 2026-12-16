#![doc = " The bounded domain model: object types, lifecycles, ground actions with"]
#![doc = " their derived frames, global laws and the exploration bounds."]

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use norn_core::{AdmittedCore, CheckError, CoreEnv, admit_core};
use norn_ir::v2::claims::ClaimRef;
use norn_ir::v2::core::{CoreProgram, ReadPath, ReadSource};
use norn_ir::{
    ConsumptionMode, Lifecycle, ObjectTypeName, PropertyId, TransitionId, TransitionTrigger,
};
use serde::{Deserialize, Serialize};

#[doc = " The fuel every guard, effect and invariant program may spend."]
pub const CORE_FUEL: u64 = 100_000;

#[doc = " A stored field value."]
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "kebab-case")]
pub enum FieldValue {
    Bool(bool),
    Int(i64),
    Enum(String),
}

#[doc = " The finite domain of a field."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FieldDomain {
    Bool,
    Int { lo: i64, hi: i64 },
    Enum(BTreeSet<String>),
}

impl FieldDomain {
    #[doc = " Whether `value` lies in this domain."]
    #[must_use]
    pub fn admits(&self, value: &FieldValue) -> bool {
        match (self, value) {
            (Self::Bool, FieldValue::Bool(_)) => true,
            (Self::Int { lo, hi }, FieldValue::Int(n)) => (*lo..=*hi).contains(n),
            (Self::Enum(values), FieldValue::Enum(text)) => values.contains(text),
            _ => false,
        }
    }
}

#[doc = " A field's domain and the value a new instance starts with."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldSpec {
    pub domain: FieldDomain,
    pub initial: FieldValue,
}

#[doc = " One lifecycle transition; `timer_ticks` marks a cell-clock transition."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransitionModel {
    pub id: TransitionId,
    pub from: BTreeSet<String>,
    pub to: String,
    pub timer_ticks: Option<u32>,
}

#[doc = " The state machine of one enum property, derived from a [`Lifecycle`]."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LifecycleModel {
    pub property: PropertyId,
    pub initial: BTreeSet<String>,
    pub terminal: BTreeSet<String>,
    pub transitions: Vec<TransitionModel>,
}

impl LifecycleModel {
    #[doc = " Derive the model of `lifecycle`, rounding each timer up to whole"]
    #[doc = " ticks of `millis_per_tick`. Guards and event triggers fail closed."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = ""]
    #[doc = " [`McError::Unsupported`] for a guarded or event-triggered transition,"]
    #[doc = " [`McError::Invalid`] for a malformed timer or a zero tick."]
    pub fn from_ir(lifecycle: &Lifecycle, millis_per_tick: u64) -> Result<Self, McError> {
        let mut transitions = Vec::new();
        for transition in &lifecycle.transitions {
            if !transition.guards.is_empty() {
                return Err(McError::Unsupported(format!(
                    "guarded transition {}",
                    transition.id.as_str()
                )));
            }
            let timer_ticks = match &transition.trigger {
                None => None,
                Some(TransitionTrigger::Timer { millis }) => Some(ticks(millis, millis_per_tick)?),
                Some(TransitionTrigger::Event { event }) => {
                    return Err(McError::Unsupported(format!("event trigger {event}")));
                }
            };
            transitions.push(TransitionModel {
                id: transition.id.clone(),
                from: transition.from.iter().cloned().collect(),
                to: transition.to.clone(),
                timer_ticks,
            });
        }
        Ok(Self {
            property: lifecycle.property.clone(),
            initial: lifecycle.initial.iter().cloned().collect(),
            terminal: lifecycle.terminal.iter().cloned().collect(),
            transitions,
        })
    }

    #[doc = " The transition with `id`."]
    #[must_use]
    pub fn transition(&self, id: &TransitionId) -> Option<&TransitionModel> {
        self.transitions
            .iter()
            .find(|transition| &transition.id == id)
    }
}

fn ticks(millis: &str, millis_per_tick: u64) -> Result<u32, McError> {
    let invalid = || McError::Invalid(format!("timer of {millis} ms"));
    let millis: u64 = millis.parse().map_err(|_error| invalid())?;
    let whole = millis
        .checked_div(millis_per_tick)
        .ok_or_else(|| McError::Invalid("zero tick".into()))?;
    let rest = millis.checked_rem(millis_per_tick).unwrap_or_default();
    let whole = if rest == 0 {
        whole
    } else {
        whole.saturating_add(1)
    };
    u32::try_from(whole.max(1)).map_err(|_error| invalid())
}

#[doc = " An object type: its consumption discipline, lifecycle and fields."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObjectTypeModel {
    pub consumption: ConsumptionMode,
    pub lifecycle: Option<LifecycleModel>,
    pub fields: BTreeMap<PropertyId, FieldSpec>,
}

#[doc = " A core program admitted over snapshot aliases, with the exact paths it"]
#[doc = " may read."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McProgram {
    pub(crate) core: AdmittedCore,
    pub(crate) reads: BTreeSet<ReadPath>,
}

impl McProgram {
    #[doc = " Admit a parameterless `program` whose reads name `aliases`."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = ""]
    #[doc = " [`McError::Admission`] when `norn-core` refuses the program, or"]
    #[doc = " [`McError::Unsupported`] for parameters, link hops or whole-alias reads."]
    pub fn admit(program: CoreProgram, aliases: &[&str]) -> Result<Self, McError> {
        if !program.params.is_empty() {
            return Err(McError::Unsupported("program parameters".into()));
        }
        let env = CoreEnv {
            aliases: aliases
                .iter()
                .map(|alias| ((*alias).to_owned(), ReadSource::Snapshot))
                .collect(),
            budget: CORE_FUEL,
        };
        let core = admit_core(program, &env).map_err(McError::Admission)?;
        let prefetch = &core.footprints().prefetch;
        if !prefetch.whole_aliases.is_empty() || !prefetch.link_hops.is_empty() {
            return Err(McError::Unsupported("undeclared alias or link hop".into()));
        }
        let reads = prefetch
            .by_source
            .values()
            .flat_map(|footprint| footprint.reads.iter().chain(&footprint.exists))
            .cloned()
            .collect();
        Ok(Self { core, reads })
    }

    #[doc = " Every path the program may read or test for presence."]
    #[must_use]
    pub const fn reads(&self) -> &BTreeSet<ReadPath> {
        &self.reads
    }
}

#[doc = " How a write computes its new value from the pre-state."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Update {
    Set(FieldValue),
    #[doc = " Checked integer increment."]
    Add(i64),
    #[doc = " A program over the action's binding slots, evaluated by `norn-core`."]
    Core(Box<McProgram>),
}

#[doc = " One field write; `target.alias` names a binding slot."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Write {
    pub target: ReadPath,
    pub update: Update,
}

#[doc = " The binding slots an action consumes, produces, pins and releases; only"]
#[doc = " a produced slot may name an object of an unrestricted type."]
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ClaimFrame {
    pub consume: BTreeSet<String>,
    pub produce: BTreeSet<String>,
    pub pin: BTreeSet<String>,
    pub release: BTreeSet<String>,
}

impl ClaimFrame {
    pub(crate) fn slots(&self) -> impl Iterator<Item = &String> {
        self.consume
            .iter()
            .chain(&self.produce)
            .chain(&self.pin)
            .chain(&self.release)
    }
}

#[doc = " A ground action: slots bound to concrete objects, an optional lifecycle"]
#[doc = " transition, an optional guard, refusal conditions, simultaneous writes"]
#[doc = " and a claim frame."]
#[doc = ""]
#[doc = " A `store_gated` action is answered by the claim store the way a v2"]
#[doc = " commit is: it is disabled while an object it produces exists, an object"]
#[doc = " it binds otherwise is missing, or such an object is consumed and its type"]
#[doc = " has no lifecycle. A consumed object whose type has a lifecycle keeps its"]
#[doc = " discipline in that lifecycle, so a step the lifecycle, guard and refusals"]
#[doc = " still admit on it is a claim fault."]
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ActionModel {
    pub name: String,
    pub bindings: BTreeMap<String, ClaimRef>,
    pub transition: Option<(String, TransitionId)>,
    pub guard: Option<McProgram>,
    #[doc = " Boolean programs that each disable the step while they hold."]
    pub refusals: Vec<McProgram>,
    pub writes: Vec<Write>,
    pub claims: ClaimFrame,
    pub store_gated: bool,
}

#[doc = " The frame an action is derived to touch, over its binding slots."]
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ActionFrame {
    pub read_frame: BTreeSet<ReadPath>,
    pub write_frame: BTreeSet<ReadPath>,
    pub claim_frame: ClaimFrame,
}

#[doc = " A global law checked in every reachable state."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LawSpec {
    #[doc = " A boolean program over `aliases`, which must hold."]
    Invariant {
        name: String,
        aliases: BTreeMap<String, ClaimRef>,
        program: Box<McProgram>,
    },
    #[doc = " A boolean program over `aliases`, which must hold while every"]
    #[doc = " aliased object exists."]
    WhilePresent {
        name: String,
        aliases: BTreeMap<String, ClaimRef>,
        program: Box<McProgram>,
    },
    #[doc = " The integer fields named sum to `total`; an absent object adds zero."]
    Conservation {
        name: String,
        terms: Vec<(ClaimRef, PropertyId)>,
        total: i64,
    },
}

impl LawSpec {
    #[doc = " The law's name."]
    #[must_use]
    pub fn name(&self) -> &str {
        match self {
            Self::Invariant { name, .. }
            | Self::WhilePresent { name, .. }
            | Self::Conservation { name, .. } => name,
        }
    }
}

#[doc = " Which infinite runs count when looking for an undischarged obligation."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum FairnessMode {
    #[doc = " Every cycle counts."]
    None,
    #[doc = " A step enabled in every state of a cycle must be taken on it."]
    WeakFairness,
    #[doc = " A step enabled anywhere on a cycle must be taken on it."]
    StrongFairness,
}

#[doc = " Explicit exploration bounds."]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct McConfig {
    pub max_depth: usize,
    pub max_states: usize,
    pub enable_por: bool,
    pub fairness: FairnessMode,
}

#[doc = " A bounded domain model."]
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct McModel {
    pub types: BTreeMap<ObjectTypeName, ObjectTypeModel>,
    #[doc = " Objects present in the initial state, with field overrides."]
    pub initial: BTreeMap<ClaimRef, BTreeMap<PropertyId, FieldValue>>,
    pub actions: Vec<ActionModel>,
    pub laws: Vec<LawSpec>,
}

impl McModel {
    pub(crate) fn type_of(&self, object: &ClaimRef) -> Result<&ObjectTypeModel, McError> {
        self.types
            .get(&object.object_type)
            .ok_or_else(|| McError::Invalid(format!("unknown type {}", object.object_type.0)))
    }

    pub(crate) fn lifecycle_of(&self, object: &ClaimRef) -> Option<&LifecycleModel> {
        self.types
            .get(&object.object_type)
            .and_then(|ty| ty.lifecycle.as_ref())
    }

    pub(crate) fn domain(
        &self,
        object: &ClaimRef,
        property: &PropertyId,
    ) -> Result<&FieldDomain, McError> {
        self.type_of(object)?
            .fields
            .get(property)
            .map(|spec| &spec.domain)
            .ok_or_else(|| McError::Invalid(format!("unknown field {}", property.0)))
    }

    #[doc = " The action named `name`."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = ""]
    #[doc = " [`McError::Invalid`] when no action has that name."]
    pub fn action(&self, name: &str) -> Result<&ActionModel, McError> {
        self.actions
            .iter()
            .find(|action| action.name == name)
            .ok_or_else(|| McError::Invalid(format!("unknown action {name}")))
    }

    #[doc = " The derived read, write and claim frame of `action`."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = ""]
    #[doc = " [`McError::Invalid`] when the transition slot is unbound or its type"]
    #[doc = " has no lifecycle."]
    pub fn frame(&self, action: &ActionModel) -> Result<ActionFrame, McError> {
        let mut frame = ActionFrame {
            claim_frame: action.claims.clone(),
            ..ActionFrame::default()
        };
        if let Some((slot, _)) = &action.transition {
            let object = binding(action, slot)?;
            let lifecycle = self
                .lifecycle_of(object)
                .ok_or_else(|| McError::Invalid(format!("{slot} has no lifecycle")))?;
            let path = ReadPath {
                alias: slot.clone(),
                hops: Vec::new(),
                property: lifecycle.property.clone(),
            };
            frame.read_frame.insert(path.clone());
            frame.write_frame.insert(path);
        }
        for program in action.guard.iter().chain(&action.refusals) {
            frame.read_frame.extend(program.reads.iter().cloned());
        }
        for write in &action.writes {
            frame.write_frame.insert(write.target.clone());
            match &write.update {
                Update::Set(_) => {}
                Update::Add(_) => {
                    frame.read_frame.insert(write.target.clone());
                }
                Update::Core(program) => frame.read_frame.extend(program.reads.iter().cloned()),
            }
        }
        Ok(frame)
    }

    #[doc = " Check every reference the explorer relies on."]
    pub(crate) fn validate(&self) -> Result<(), McError> {
        for (object, overrides) in &self.initial {
            for (property, value) in overrides {
                if !self.domain(object, property)?.admits(value) {
                    return Err(McError::Invalid(format!("initial {}", property.0)));
                }
            }
        }
        for (name, ty) in &self.types {
            if ty
                .fields
                .values()
                .any(|spec| !spec.domain.admits(&spec.initial))
            {
                return Err(McError::Invalid(format!("initial field of {}", name.0)));
            }
        }
        let mut names = BTreeSet::new();
        for action in &self.actions {
            if !names.insert(action.name.as_str()) {
                return Err(McError::Invalid(format!(
                    "duplicate action {}",
                    action.name
                )));
            }
            self.validate_action(action)?;
        }
        for law in &self.laws {
            if let LawSpec::Conservation { terms, .. } = law {
                for (object, property) in terms {
                    let FieldDomain::Int { .. } = self.domain(object, property)? else {
                        return Err(McError::Invalid(format!("{} is not an int", property.0)));
                    };
                }
            }
        }
        Ok(())
    }

    fn validate_action(&self, action: &ActionModel) -> Result<(), McError> {
        let frame = self.frame(action)?;
        for path in frame.read_frame.iter().chain(&frame.write_frame) {
            self.domain(binding(action, &path.alias)?, &path.property)?;
        }
        let mut roles = BTreeSet::new();
        for slot in action.claims.slots() {
            let object = binding(action, slot)?;
            let unclaimed = self.type_of(object)?.consumption.is_unrestricted()
                && !holds(&action.claims.produce, slot);
            if unclaimed || !roles.insert(object) {
                return Err(McError::Invalid(format!(
                    "claim slot {slot} of {}",
                    action.name
                )));
            }
        }
        if let Some((slot, id)) = &action.transition {
            let object = binding(action, slot)?;
            let timer = self
                .lifecycle_of(object)
                .and_then(|lifecycle| lifecycle.transition(id))
                .map(|transition| transition.timer_ticks);
            if timer != Some(None) {
                return Err(McError::Invalid(format!("transition {}", id.as_str())));
            }
        }
        for write in &action.writes {
            let target_object = binding(action, &write.target.alias)?;
            if self
                .lifecycle_of(target_object)
                .is_some_and(|lifecycle| lifecycle.property == write.target.property)
            {
                return Err(McError::Invalid("direct lifecycle write".into()));
            }
            if let (Update::Add(_), FieldDomain::Bool | FieldDomain::Enum(_)) = (
                &write.update,
                self.domain(target_object, &write.target.property)?,
            ) {
                return Err(McError::Invalid(format!(
                    "add to {}",
                    write.target.property.0
                )));
            }
        }
        Ok(())
    }
}

#[doc = " Set membership: a logarithmic lookup."]
pub(crate) fn holds<T, Q>(set: &BTreeSet<T>, item: &Q) -> bool
where
    T: Ord + std::borrow::Borrow<Q>,
    Q: Ord + ?Sized,
{
    set.contains(item)
}

pub(crate) fn binding<'a>(action: &'a ActionModel, slot: &str) -> Result<&'a ClaimRef, McError> {
    action
        .bindings
        .get(slot)
        .ok_or_else(|| McError::Invalid(format!("unbound slot {slot} of {}", action.name)))
}

#[doc = " Why a model cannot be checked."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum McError {
    Admission(CheckError),
    Unsupported(String),
    Invalid(String),
}

impl fmt::Display for McError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Admission(error) => write!(formatter, "program refused: {error}"),
            Self::Unsupported(what) => write!(formatter, "unsupported: {what}"),
            Self::Invalid(what) => write!(formatter, "invalid model: {what}"),
        }
    }
}

impl std::error::Error for McError {}
