#![doc = " A lifecycle declares the allowed transitions for an object type's status"]
#![doc = " property. The checker ensures rules write that property only through those"]
#![doc = " transitions, making the lifecycle the single owner of the state machine."]
#![doc = ""]
#![doc = " A [`Lifecycle`] is the business state machine of one `enum` property of an"]
#![doc = " object type (its *lifecycle property*, such as `status`). It is unrelated"]
#![doc = " to the definition's [`super::status::ResourceStatus`], which is the"]
#![doc = " maturity of the *definition*, not a state of its objects."]
#![doc = ""]
#![doc = " Rules that shape the wire:"]
#![doc = ""]
#![doc = " - **The states are the property's enum values.** A lifecycle does not"]
#![doc = "   restate them: every value the property admits is a state, in the enum's"]
#![doc = "   presentation order, so the enum and the state machine cannot disagree."]
#![doc = "   A subtype that narrows the enum narrows the state set with it."]
#![doc = " - **One lifecycle per property.** A type may declare several (an order's"]
#![doc = "   `fulfillment_status` and `payment_status` are orthogonal machines), each"]
#![doc = "   over a different property."]
#![doc = " - **A transition is named and may leave several states.** `cancel` from"]
#![doc = "   `draft` and `submitted` is one transition: its [`TransitionId`] is the"]
#![doc = "   stable name used by actions and transition events. The lifecycle does not"]
#![doc = "   name the action that fires it: the action refers to the transition, so"]
#![doc = "   the lifecycle stays the single owner of the machine."]
#![doc = " - **Inheritance only narrows.** A subtype inherits its supertype's"]
#![doc = "   lifecycles. Redeclaring one (same property) may only drop transitions,"]
#![doc = "   drop source states of a transition, drop initial states, and append"]
#![doc = "   guards (every inherited guard is restated; guards conjoin). Immutable"]
#![doc = "   states are inherited monotonically: a subtype may add restrictions but"]
#![doc = "   cannot remove an inherited one."]
#![doc = "   Tenants extend through subtypes under the same rule and never widen a"]
#![doc = "   base lifecycle; an [`super::extension::ObjectTypeExtension`] cannot"]
#![doc = "   carry a lifecycle at all."]
#![doc = " - Optional lifecycle members may be omitted; explicit `null` values are"]
#![doc = "   rejected."]
#![doc = ""]
#![doc = " Every consistency rule (the property is a non-nullable, stored, local"]
#![doc = " `enum`; states are enum values; reachability from an initial state; no"]
#![doc = " dead ends outside the terminal states; narrowing) is a `norn-checker`"]
#![doc = " `lifecycle.validation.*` diagnostic, not a decode error."]

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use std::collections::{BTreeMap, BTreeSet};

use super::extension::ObjectTypeExtension;
use super::interface::{InterfaceDef, InterfaceName};
use super::lifecycle_meet::{
    InterfaceLifecycleCache, apply_declared_lifecycles, inline_enum_values,
    interface_effective_lifecycles, merge_inherited_lifecycles,
};
use super::object::{MEMBER_ID_PATTERN, ObjectTypeDef, PropertyId};
use crate::v2::core::{CoreProgram, ReadPath};

#[doc = " Id of a [`Transition`], unique within its lifecycle. Same grammar as a"]
#[doc = " property id ([`MEMBER_ID_PATTERN`])."]
#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(transparent)]
pub struct TransitionId(#[schemars(regex(pattern = MEMBER_ID_PATTERN))] pub String);

impl TransitionId {
    #[doc = " The id as a string slice."]
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

crate::members::ir_types! {
    #[doc = " The declared state machine of one `enum` property of an object type."]
    #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    pub struct Lifecycle {
        #[doc = " The lifecycle property: a stored, non-nullable `enum` property of the"]
        #[doc = " type (declared, inherited, or added by an extension). Its values are"]
        #[doc = " the states."]
        pub property: PropertyId,
        opt pub description: String,
        #[doc = " The states a new object may be created in; non-empty. The property's"]
        #[doc = " default, if any, must be one of them."]
        pub initial: Vec<String>,
        #[doc = " Absorbing states: no transition leaves them. Every other state has at"]
        #[doc = " least one outgoing transition. Omitted when empty."]
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        pub terminal: Vec<String>,
        #[doc = " States in which non-lifecycle properties cannot be written. Declared"]
        #[doc = " transitions may still leave these states. Omitted when empty."]
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        pub immutable: Vec<String>,
        #[doc = " The allowed transitions, in presentation order. A write that changes"]
        #[doc = " the property from `a` to `b` is allowed exactly when a transition has"]
        #[doc = " `a` in `from` and `to == b`. Omitted when empty."]
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        pub transitions: Vec<Transition>,
        #[doc = " Structural ordering laws, checked over every declared transition path."]
        #[doc = " Guards can remove paths but cannot introduce a path that avoids `via`."]
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        pub path_properties: Vec<LifecyclePathProperty>,
        #[doc = " LIFE-SOUND-1: the declared endings and their outcomes. A run is sound"]
        #[doc = " when it can always reach one. A non-`resting` ending is a terminal"]
        #[doc = " state; a `resting` ending is a non-terminal state a perpetual object"]
        #[doc = " may stay in (an account, an item). A terminal state with no entry here"]
        #[doc = " is an unclassified ending. Omitted when empty."]
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        pub endings: Vec<LifecycleEnding>,
        #[doc = " LIFE-SOUND-6: the external event kinds an object of this lifecycle can"]
        #[doc = " receive (connector observations, provider results, counterparty"]
        #[doc = " cancellations). Every reachable non-terminal state handles each one by"]
        #[doc = " an event-triggered transition or an explicit `ignoredIn` entry."]
        #[doc = " Omitted when empty."]
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        pub events: Vec<LifecycleEvent>,
    }
}

#[doc = " How a lifecycle run ended."]
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum LifecycleOutcome {
    #[doc = " The run did what it was for."]
    Completed,
    #[doc = " The run was undone and every dispatched effect was compensated."]
    Compensated,
    #[doc = " The run was abandoned before any uncompensated effect."]
    Cancelled,
    #[doc = " An obligation was breached and the breach is visible (a remedy owed)."]
    BreachedVisible,
    #[doc = " A non-terminal state a perpetual object may rest in indefinitely."]
    Resting,
}

impl LifecycleOutcome {
    #[doc = " Whether an ending with this outcome must be a terminal state."]
    #[must_use]
    pub const fn is_final(self) -> bool {
        !matches!(self, Self::Resting)
    }
}

#[doc = " One declared ending of a lifecycle."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LifecycleEnding {
    #[doc = " The state; listed once."]
    pub state: String,
    #[doc = " What ending in it means."]
    pub outcome: LifecycleOutcome,
}

#[doc = " An external event kind a lifecycle receives."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LifecycleEvent {
    #[doc = " The event id, same grammar as a transition id; unique per lifecycle."]
    pub id: String,
    #[doc = " States in which the event is deliberately ignored, each with a reason."]
    #[doc = " Omitted when empty."]
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ignored_in: Vec<LifecycleIgnore>,
}

#[doc = " States in which an external event is ignored on purpose."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LifecycleIgnore {
    #[doc = " The states; non-empty."]
    pub states: Vec<String>,
    #[doc = " Why ignoring it there is correct; non-blank."]
    pub reason: String,
}

#[doc = " What fires a transition. Omitted: an action fires it."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum TransitionTrigger {
    #[doc = " The cell clock: the transition fires once the object has been in a"]
    #[doc = " source state for `millis`. A deadline; always a fact."]
    Timer {
        #[doc = " Positive canonical unsigned milliseconds, bounded by u64."]
        millis: String,
    },
    #[doc = " A declared external event of the lifecycle. Always a fact."]
    Event {
        #[doc = " The [`LifecycleEvent`] id."]
        event: String,
    },
}

#[doc = " Whether a transition records a fact or asks for a change."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TransitionMode {
    #[doc = " A request: laws and guards may refuse it. The default."]
    Request,
    #[doc = " A fact (an observation, an offline sale, a count, a provider result):"]
    #[doc = " never refused. It commits, commits with a variance or shortfall, or is"]
    #[doc = " quarantined. A fact transition carries no guard."]
    Fact,
}

#[doc = " Every path from an initial state to `target` must visit `via`, including"]
#[doc = " the initial and target states. An unreachable target satisfies this law"]
#[doc = " vacuously, but is independently rejected by the reachability check."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LifecyclePathProperty {
    #[doc = " Destination state."]
    pub target: String,
    #[doc = " Required state on every path to the destination."]
    pub via: String,
}

#[doc = " Stable codes of lifecycle refusals shared by `norn-checker` (static"]
#[doc = " findings) and `norn-kernel` (commit-time refusals), so both report the"]
#[doc = " same code for the same violation."]
pub mod codes {
    #[doc = " A write of the lifecycle property that no declared transition (or, on"]
    #[doc = " create, no initial state) allows; also firing a transition from a"]
    #[doc = " state it does not leave, including its own target state."]
    pub const UNDECLARED_WRITE: &str = "lifecycle.validation.undeclared_write";
    #[doc = " A direct (non-transition) write of a lifecycle property."]
    pub const DIRECT_WRITE: &str = "artifact_set.lifecycle.direct_write";
    #[doc = " A transition of a property that has no declared lifecycle."]
    pub const NOT_A_LIFECYCLE: &str = "artifact_set.lifecycle.not_a_lifecycle";
    #[doc = " A transition id the lifecycle does not declare."]
    pub const UNKNOWN_TRANSITION: &str = "artifact_set.lifecycle.unknown_transition";
    #[doc = " A non-lifecycle property write while the object is in an immutable"]
    #[doc = " state."]
    pub const IMMUTABLE_STATE_WRITE: &str = "lifecycle.validation.immutable_state_write";
}

#[doc = " Why firing a transition is refused ([`Lifecycle::fire`])."]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FiringRefusal {
    #[doc = " The lifecycle declares no transition with that id"]
    #[doc = " ([`codes::UNKNOWN_TRANSITION`])."]
    UnknownTransition,
    #[doc = " The current state (or its absence) is not a source state of the"]
    #[doc = " transition ([`codes::UNDECLARED_WRITE`])."]
    NotFromState,
}

impl FiringRefusal {
    #[doc = " The stable code of the refusal."]
    #[must_use]
    pub const fn code(self) -> &'static str {
        match self {
            Self::UnknownTransition => codes::UNKNOWN_TRANSITION,
            Self::NotFromState => codes::UNDECLARED_WRITE,
        }
    }
}

impl Lifecycle {
    #[doc = " The per-call semantics of firing `transition` on an object whose"]
    #[doc = " lifecycle property holds `current`: allowed exactly when"]
    #[doc = " the object holds a state, the lifecycle declares the transition, and"]
    #[doc = " `current` is one of its source states. An object with no state is"]
    #[doc = " refused as [`FiringRefusal::NotFromState`] before the transition id is"]
    #[doc = " looked up (the precedence of `norn-checker`'s `check_action_firing`). A transition never leaves its own target, so a repeat"]
    #[doc = " firing once the object is in the target state is refused too. Guards"]
    #[doc = " are not evaluated here (they read the object; the kernel evaluates"]
    #[doc = " them at commit). Pass the effective lifecycle of the object's own type."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = ""]
    #[doc = " The [`FiringRefusal`]."]
    pub fn fire(
        &self,
        transition: &str,
        current: Option<&str>,
    ) -> Result<&Transition, FiringRefusal> {
        let current = current.ok_or(FiringRefusal::NotFromState)?;
        let declared = self
            .transitions
            .iter()
            .find(|declared| declared.id.as_str() == transition)
            .ok_or(FiringRefusal::UnknownTransition)?;
        if declared.from.iter().any(|from| from == current) {
            Ok(declared)
        } else {
            Err(FiringRefusal::NotFromState)
        }
    }

    #[doc = " This lifecycle restricted to `states` (a subtype's narrowed enum, in"]
    #[doc = " presentation order): initial, terminal, and source states outside it"]
    #[doc = " are dropped, as are transitions into an excluded state or left with no"]
    #[doc = " source. Descriptions are dropped."]
    #[must_use]
    pub fn restricted(&self, states: &[String]) -> Self {
        let ordered = |list: &[String]| -> Vec<String> {
            states
                .iter()
                .filter(|state| list.contains(state))
                .cloned()
                .collect()
        };
        Self {
            property: self.property.clone(),
            description: None,
            initial: ordered(&self.initial),
            terminal: ordered(&self.terminal),
            immutable: ordered(&self.immutable),
            path_properties: self.path_properties.clone(),
            endings: self
                .endings
                .iter()
                .filter(|ending| states.contains(&ending.state))
                .cloned()
                .collect(),
            events: self
                .events
                .iter()
                .map(|event| LifecycleEvent {
                    id: event.id.clone(),
                    ignored_in: event
                        .ignored_in
                        .iter()
                        .map(|ignore| LifecycleIgnore {
                            states: ordered(&ignore.states),
                            reason: ignore.reason.clone(),
                        })
                        .filter(|ignore| !ignore.states.is_empty())
                        .collect(),
                })
                .collect(),
            transitions: self
                .transitions
                .iter()
                .filter(|transition| states.contains(&transition.to))
                .map(|transition| Transition {
                    id: transition.id.clone(),
                    description: None,
                    from: ordered(&transition.from),
                    to: transition.to.clone(),
                    guards: transition.guards.clone(),
                    guard_refusal_code: transition.guard_refusal_code.clone(),
                    trigger: transition.trigger.clone(),
                    mode: transition.mode,
                    compensated_by: transition.compensated_by.clone(),
                })
                .filter(|transition| !transition.from.is_empty())
                .collect(),
        }
    }

    #[doc = " Whether a declared transition moves the property from `from` to `to`."]
    #[must_use]
    pub fn allows(&self, from: &str, to: &str) -> bool {
        self.transitions
            .iter()
            .any(|transition| transition.to == to && transition.from.iter().any(|f| f == from))
    }
}

crate::members::ir_types! {
    #[doc = " One named, allowed change of the lifecycle property."]
    #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    pub struct Transition {
        #[doc = " Unique id within the lifecycle (`submit`, `cancel`)."]
        pub id: TransitionId,
        opt pub description: String,
        #[doc = " The source states, non-empty and distinct; none is `to`."]
        pub from: Vec<String>,
        #[doc = " The target state."]
        pub to: String,
        #[doc = " Typed Boolean Core programs over the object's pre-transition state;"]
        #[doc = " every program must return true for the transition to be taken. A"]
        #[doc = " program reads the object through the `self` snapshot alias. A subtype"]
        #[doc = " that redeclares a transition restates every inherited guard program"]
        #[doc = " structurally and may append its own, so this is the full effective"]
        #[doc = " guard set; dropping or replacing an inherited guard is a checker"]
        #[doc = " error. Omitted when empty."]
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        pub guards: Vec<CoreProgram>,
        #[doc = " GUARD-DIAGNOSTIC-1: registered T6 error code for guard refusals."]
        #[doc = " Omission inherits a parent's diagnostic; guard evidence is retained."]
        opt pub guard_refusal_code: String,
        #[doc = " LIFE-SOUND-3: a timer or external event that fires this transition."]
        #[doc = " Omitted: an action fires it."]
        opt pub trigger: TransitionTrigger,
        #[doc = " LIFE-SOUND-5: fact or request. Omitted: a request, unless a trigger"]
        #[doc = " makes it a fact."]
        opt pub mode: TransitionMode,
        #[doc = " LIFE-SOUND-8: this transition dispatches an irreversible external"]
        #[doc = " effect, and the named transition compensates it. A run that dispatched"]
        #[doc = " it may end `cancelled`, `compensated` or `breached_visible` only after"]
        #[doc = " the compensating transition. Omitted when the transition dispatches none."]
        #[schemars(with = "String")]
        opt pub compensated_by: TransitionId,
    }
}

impl Transition {
    #[doc = " The typed state paths named by this transition's guards."]
    #[doc = ""]
    #[doc = " This deliberately reports paths rather than rendering or reparsing a"]
    #[doc = " source expression. Consumers can use it for admission, IFC labels and"]
    #[doc = " change-impact analysis while preserving the original typed programs."]
    #[must_use]
    pub fn guard_reads(&self) -> BTreeSet<ReadPath> {
        let mut out = BTreeSet::new();
        for program in &self.guards {
            out.extend(program.read_paths());
        }
        out
    }
}

impl Transition {
    #[doc = " Whether the transition records a fact: a timer or event trigger, or"]
    #[doc = " `mode: fact`."]
    #[must_use]
    pub fn is_fact(&self) -> bool {
        self.trigger.is_some() || self.mode == Some(TransitionMode::Fact)
    }
}

#[doc = " The effective lifecycles of object type `name`, by lifecycle property:"]
#[doc = " the supertype's, restricted to the states (local `enum` values) the type"]
#[doc = " keeps, replaced by the type's own declarations restricted the same way,"]
#[doc = " with guards conjoined (inherited first, then the redeclaration's own)."]
#[doc = ""]
#[doc = " This is the effective state machine `norn-checker` validates against"]
#[doc = " (its `EffectiveLifecycle`; `norn-checker/tests/shared_lifecycle_semantics.rs`"]
#[doc = " pins the two equal), exposed here so `norn-kernel` enforces the same"]
#[doc = " machine at commit. A property's states come from its nearest declaration"]
#[doc = " along the lineage, or from an `extensions` member added to the type or a"]
#[doc = " supertype. A lifecycle whose property does not resolve to an inline"]
#[doc = " `enum` that way has no machine (the checker rejects or resolves it"]
#[doc = " through a shared property type); callers that enforce must fail closed on"]
#[doc = " such a lifecycle (see [`declared_lifecycle_properties`])."]
#[doc = " `lookup` resolves an object type by name; a cyclic `extends` chain (also"]
#[doc = " a checker error) is cut."]
#[must_use]
pub fn effective_lifecycles<'a>(
    lookup: &dyn Fn(&str) -> Option<&'a ObjectTypeDef>,
    extensions: &[&ObjectTypeExtension],
    name: &str,
) -> BTreeMap<PropertyId, Lifecycle> {
    let no_interfaces = |_name: &str| -> Option<&'a InterfaceDef> { None };
    effective_lifecycles_with_interfaces(lookup, &no_interfaces, extensions, name)
}

#[doc = " Like [`effective_lifecycles`], also inheriting lifecycles declared on"]
#[doc = " implemented interfaces (directly, through supertype `implements`, and"]
#[doc = " transitively through interface `extends`, `INTERFACE-LIFECYCLE-1`)."]
#[doc = ""]
#[doc = " When multiple inherited interfaces or a supertype and an implemented"]
#[doc = " interface govern the same property, their machines combine by"]
#[doc = " non-weakening meet (intersection of initial states and transitions, union"]
#[doc = " of terminal and immutable states, conjunction of guards and path"]
#[doc = " properties). Conflicting definitions (different targets, fact/request"]
#[doc = " modes, triggers, compensations, guard diagnostics, ending outcomes, or"]
#[doc = " empty initial state intersection) omit the property so enforcers fail"]
#[doc = " closed via [`declared_lifecycle_properties_with_interfaces`]."]
#[must_use]
pub fn effective_lifecycles_with_interfaces<'a>(
    lookup: &dyn Fn(&str) -> Option<&'a ObjectTypeDef>,
    interfaces: &dyn Fn(&str) -> Option<&'a InterfaceDef>,
    extensions: &[&ObjectTypeExtension],
    name: &str,
) -> BTreeMap<PropertyId, Lifecycle> {
    let chain = lineage(lookup, name);
    let mut machines: BTreeMap<PropertyId, Option<Lifecycle>> = BTreeMap::new();
    let mut seen_interfaces: BTreeSet<&'a str> = BTreeSet::new();
    let mut interface_cache: InterfaceLifecycleCache<'a> = BTreeMap::new();
    for depth in (0..chain.len()).rev() {
        let visible = chain.get(depth..).unwrap_or(&[]);
        let Some(def) = visible.first() else {
            continue;
        };
        let states = |property: &PropertyId| -> Option<Vec<String>> {
            visible_enum_states(visible, extensions, property)
        };
        let previous = std::mem::take(&mut machines);
        let mut inherited = restrict_inherited(previous, &states);
        fold_level_interfaces(
            interfaces,
            def,
            &states,
            &mut seen_interfaces,
            &mut interface_cache,
            &mut inherited,
        );
        machines.clone_from(&inherited);
        apply_declared_lifecycles(&def.lifecycles, &states, &inherited, &mut machines);
    }
    machines
        .into_iter()
        .filter_map(|(property, lifecycle)| lifecycle.map(|lc| (property, lc)))
        .collect()
}

fn visible_enum_states(
    visible: &[&ObjectTypeDef],
    extensions: &[&ObjectTypeExtension],
    property: &PropertyId,
) -> Option<Vec<String>> {
    visible
        .iter()
        .find_map(|def| def.properties.iter().find(|member| member.id == *property))
        .or_else(|| {
            extensions
                .iter()
                .filter(|extension| visible.iter().any(|def| def.name == extension.target))
                .find_map(|extension| {
                    extension
                        .properties
                        .iter()
                        .find(|member| member.id == *property)
                })
        })
        .filter(|member| !member.is_read_only())
        .and_then(|member| inline_enum_values(&member.property_type))
}

fn restrict_inherited(
    previous: BTreeMap<PropertyId, Option<Lifecycle>>,
    states: &dyn Fn(&PropertyId) -> Option<Vec<String>>,
) -> BTreeMap<PropertyId, Option<Lifecycle>> {
    let mut inherited = BTreeMap::new();
    for (property, lifecycle) in previous {
        match lifecycle {
            None => {
                inherited.insert(property, None);
            }
            Some(lifecycle) => {
                if let Some(prop_states) = states(&property) {
                    inherited.insert(property, Some(lifecycle.restricted(&prop_states)));
                }
            }
        }
    }
    inherited
}

fn fold_level_interfaces<'a>(
    interfaces: &dyn Fn(&str) -> Option<&'a InterfaceDef>,
    def: &'a ObjectTypeDef,
    states: &dyn Fn(&PropertyId) -> Option<Vec<String>>,
    seen_interfaces: &mut BTreeSet<&'a str>,
    cache: &mut InterfaceLifecycleCache<'a>,
    inherited: &mut BTreeMap<PropertyId, Option<Lifecycle>>,
) {
    let mut level_interfaces: BTreeSet<&'a str> = BTreeSet::new();
    let mut level_owners: Vec<&'a str> = Vec::new();
    for iface_name in &def.implements {
        if seen_interfaces.contains(iface_name.as_str()) {
            continue;
        }
        let Some(iface_def) = interfaces(iface_name.as_str()) else {
            continue;
        };
        if !level_interfaces.insert(iface_def.name.as_str()) {
            continue;
        }
        let owners = iface_def.contract_owners(|n: &InterfaceName| interfaces(n.as_str()));
        if owners.iter().any(|owner| !owner.lifecycles.is_empty()) {
            let (iface_machines, iface_conflicts) =
                interface_effective_lifecycles(interfaces, &owners, iface_def, cache);
            merge_inherited_lifecycles(iface_machines, iface_conflicts, states, inherited);
        }
        for owner in owners {
            level_owners.push(owner.name.as_str());
        }
    }
    seen_interfaces.extend(level_owners);
}

#[doc = " `name` and then its supertypes, nearest first; a cycle is cut."]
fn lineage<'a>(
    lookup: &dyn Fn(&str) -> Option<&'a ObjectTypeDef>,
    name: &str,
) -> Vec<&'a ObjectTypeDef> {
    let mut chain: Vec<&'a ObjectTypeDef> = Vec::new();
    let mut next = lookup(name);
    while let Some(def) = next {
        if chain.iter().any(|seen| seen.name == def.name) {
            break;
        }
        chain.push(def);
        next = def
            .extends
            .as_ref()
            .and_then(|parent| lookup(parent.as_str()));
    }
    chain
}

#[doc = " Every property a lifecycle is declared over anywhere along `name`'s"]
#[doc = " lineage, whether or not it resolves to an effective machine. An enforcer"]
#[doc = " treats each as a lifecycle property: never written directly, and a"]
#[doc = " transition or create over one without an effective machine is refused"]
#[doc = " (fail closed)."]
#[must_use]
pub fn declared_lifecycle_properties<'a>(
    lookup: &dyn Fn(&str) -> Option<&'a ObjectTypeDef>,
    name: &str,
) -> BTreeSet<PropertyId> {
    let no_interfaces = |_name: &str| -> Option<&'a InterfaceDef> { None };
    declared_lifecycle_properties_with_interfaces(lookup, &no_interfaces, name)
}

#[doc = " Like [`declared_lifecycle_properties`], also including lifecycle properties"]
#[doc = " declared on implemented interfaces (directly, through supertypes, and"]
#[doc = " transitively through interface `extends`, `INTERFACE-LIFECYCLE-1`)."]
#[must_use]
pub fn declared_lifecycle_properties_with_interfaces<'a>(
    lookup: &dyn Fn(&str) -> Option<&'a ObjectTypeDef>,
    interfaces: &dyn Fn(&str) -> Option<&'a InterfaceDef>,
    name: &str,
) -> BTreeSet<PropertyId> {
    let chain = lineage(lookup, name);
    let mut properties: BTreeSet<PropertyId> = chain
        .iter()
        .flat_map(|def| {
            def.lifecycles
                .iter()
                .map(|lifecycle| lifecycle.property.clone())
        })
        .collect();
    let mut seen_interfaces: BTreeSet<&'a str> = BTreeSet::new();
    for def in &chain {
        for iface_name in &def.implements {
            let Some(iface_def) = interfaces(iface_name.as_str()) else {
                continue;
            };
            for owner in iface_def.contract_owners(|n: &InterfaceName| interfaces(n.as_str())) {
                if seen_interfaces.insert(owner.name.as_str()) {
                    properties.extend(
                        owner
                            .lifecycles
                            .iter()
                            .map(|lifecycle| lifecycle.property.clone()),
                    );
                }
            }
        }
    }
    properties
}
