//! A lifecycle declares the allowed transitions for an object type's status
//! property. The checker ensures rules write that property only through those
//! transitions, making the lifecycle the single owner of the state machine.
//!
//! A [`Lifecycle`] is the business state machine of one `enum` property of an
//! object type (its *lifecycle property*, such as `status`). It is unrelated
//! to the definition's [`super::status::ResourceStatus`], which is the
//! maturity of the *definition*, not a state of its objects.
//!
//! Rules that shape the wire:
//!
//! - **The states are the property's enum values.** A lifecycle does not
//!   restate them: every value the property admits is a state, in the enum's
//!   presentation order, so the enum and the state machine cannot disagree.
//!   A subtype that narrows the enum narrows the state set with it.
//! - **One lifecycle per property.** A type may declare several (an order's
//!   `fulfillment_status` and `payment_status` are orthogonal machines), each
//!   over a different property.
//! - **A transition is named and may leave several states.** `cancel` from
//!   `draft` and `submitted` is one transition: its [`TransitionId`] is the
//!   stable name used by actions and transition events. The lifecycle does not
//!   name the action that fires it: the action refers to the transition, so
//!   the lifecycle stays the single owner of the machine.
//! - **Inheritance only narrows.** A subtype inherits its supertype's
//!   lifecycles. Redeclaring one (same property) may only drop transitions,
//!   drop source states of a transition, drop initial states, and append
//!   guards (every inherited guard is restated; guards conjoin). Immutable
//!   states are inherited monotonically: a subtype may add restrictions but
//!   cannot remove an inherited one.
//!   Tenants extend through subtypes under the same rule and never widen a
//!   base lifecycle; an [`super::extension::ObjectTypeExtension`] cannot
//!   carry a lifecycle at all.
//! - Optional lifecycle members may be omitted; explicit `null` values are
//!   rejected.
//!
//! Every consistency rule (the property is a non-nullable, stored, local
//! `enum`; states are enum values; reachability from an initial state; no
//! dead ends outside the terminal states; narrowing) is a `norn-checker`
//! `lifecycle.validation.*` diagnostic, not a decode error.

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
use crate::members::present_non_null;
use crate::v2::core::{CoreProgram, ReadPath};

/// Id of a [`Transition`], unique within its lifecycle. Same grammar as a
/// property id ([`MEMBER_ID_PATTERN`]).
#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(transparent)]
pub struct TransitionId(#[schemars(regex(pattern = MEMBER_ID_PATTERN))] pub String);

impl TransitionId {
    /// The id as a string slice.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// The declared state machine of one `enum` property of an object type.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Lifecycle {
    /// The lifecycle property: a stored, non-nullable `enum` property of the
    /// type (declared, inherited, or added by an extension). Its values are
    /// the states.
    pub property: PropertyId,
    #[serde(
        default,
        deserialize_with = "present_non_null",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "String")]
    pub description: Option<String>,
    /// The states a new object may be created in; non-empty. The property's
    /// default, if any, must be one of them.
    pub initial: Vec<String>,
    /// Absorbing states: no transition leaves them. Every other state has at
    /// least one outgoing transition. Omitted when empty.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub terminal: Vec<String>,
    /// States in which non-lifecycle properties cannot be written. Declared
    /// transitions may still leave these states. Omitted when empty.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub immutable: Vec<String>,
    /// The allowed transitions, in presentation order. A write that changes
    /// the property from `a` to `b` is allowed exactly when a transition has
    /// `a` in `from` and `to == b`. Omitted when empty.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub transitions: Vec<Transition>,
    /// Structural ordering laws, checked over every declared transition path.
    /// Guards can remove paths but cannot introduce a path that avoids `via`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub path_properties: Vec<LifecyclePathProperty>,
    /// LIFE-SOUND-1: the declared endings and their outcomes. A run is sound
    /// when it can always reach one. A non-`resting` ending is a terminal
    /// state; a `resting` ending is a non-terminal state a perpetual object
    /// may stay in (an account, an item). A terminal state with no entry here
    /// is an unclassified ending. Omitted when empty.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub endings: Vec<LifecycleEnding>,
    /// LIFE-SOUND-6: the external event kinds an object of this lifecycle can
    /// receive (connector observations, provider results, counterparty
    /// cancellations). Every reachable non-terminal state handles each one by
    /// an event-triggered transition or an explicit `ignoredIn` entry.
    /// Omitted when empty.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub events: Vec<LifecycleEvent>,
}

/// How a lifecycle run ended.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum LifecycleOutcome {
    /// The run did what it was for.
    Completed,
    /// The run was undone and every dispatched effect was compensated.
    Compensated,
    /// The run was abandoned before any uncompensated effect.
    Cancelled,
    /// An obligation was breached and the breach is visible (a remedy owed).
    BreachedVisible,
    /// A non-terminal state a perpetual object may rest in indefinitely.
    Resting,
}

impl LifecycleOutcome {
    /// Whether an ending with this outcome must be a terminal state.
    #[must_use]
    pub const fn is_final(self) -> bool {
        !matches!(self, Self::Resting)
    }
}

/// One declared ending of a lifecycle.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LifecycleEnding {
    /// The state; listed once.
    pub state: String,
    /// What ending in it means.
    pub outcome: LifecycleOutcome,
}

/// An external event kind a lifecycle receives.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LifecycleEvent {
    /// The event id, same grammar as a transition id; unique per lifecycle.
    pub id: String,
    /// States in which the event is deliberately ignored, each with a reason.
    /// Omitted when empty.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ignored_in: Vec<LifecycleIgnore>,
}

/// States in which an external event is ignored on purpose.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LifecycleIgnore {
    /// The states; non-empty.
    pub states: Vec<String>,
    /// Why ignoring it there is correct; non-blank.
    pub reason: String,
}

/// What fires a transition. Omitted: an action fires it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum TransitionTrigger {
    /// The cell clock: the transition fires once the object has been in a
    /// source state for `millis`. A deadline; always a fact.
    Timer {
        /// Positive canonical unsigned milliseconds, bounded by u64.
        millis: String,
    },
    /// A declared external event of the lifecycle. Always a fact.
    Event {
        /// The [`LifecycleEvent`] id.
        event: String,
    },
}

/// Whether a transition records a fact or asks for a change.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TransitionMode {
    /// A request: laws and guards may refuse it. The default.
    Request,
    /// A fact (an observation, an offline sale, a count, a provider result):
    /// never refused. It commits, commits with a variance or shortfall, or is
    /// quarantined. A fact transition carries no guard.
    Fact,
}

/// Every path from an initial state to `target` must visit `via`, including
/// the initial and target states. An unreachable target satisfies this law
/// vacuously, but is independently rejected by the reachability check.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LifecyclePathProperty {
    /// Destination state.
    pub target: String,
    /// Required state on every path to the destination.
    pub via: String,
}

/// Stable codes of lifecycle refusals shared by `norn-checker` (static
/// findings) and `norn-kernel` (commit-time refusals), so both report the
/// same code for the same violation.
pub mod codes {
    /// A write of the lifecycle property that no declared transition (or, on
    /// create, no initial state) allows; also firing a transition from a
    /// state it does not leave, including its own target state.
    pub const UNDECLARED_WRITE: &str = "lifecycle.validation.undeclared_write";
    /// A direct (non-transition) write of a lifecycle property.
    pub const DIRECT_WRITE: &str = "artifact_set.lifecycle.direct_write";
    /// A transition of a property that has no declared lifecycle.
    pub const NOT_A_LIFECYCLE: &str = "artifact_set.lifecycle.not_a_lifecycle";
    /// A transition id the lifecycle does not declare.
    pub const UNKNOWN_TRANSITION: &str = "artifact_set.lifecycle.unknown_transition";
    /// A non-lifecycle property write while the object is in an immutable
    /// state.
    pub const IMMUTABLE_STATE_WRITE: &str = "lifecycle.validation.immutable_state_write";
}

/// Why firing a transition is refused ([`Lifecycle::fire`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FiringRefusal {
    /// The lifecycle declares no transition with that id
    /// ([`codes::UNKNOWN_TRANSITION`]).
    UnknownTransition,
    /// The current state (or its absence) is not a source state of the
    /// transition ([`codes::UNDECLARED_WRITE`]).
    NotFromState,
}

impl FiringRefusal {
    /// The stable code of the refusal.
    #[must_use]
    pub const fn code(self) -> &'static str {
        match self {
            Self::UnknownTransition => codes::UNKNOWN_TRANSITION,
            Self::NotFromState => codes::UNDECLARED_WRITE,
        }
    }
}

impl Lifecycle {
    /// The per-call semantics of firing `transition` on an object whose
    /// lifecycle property holds `current`: allowed exactly when
    /// the object holds a state, the lifecycle declares the transition, and
    /// `current` is one of its source states. An object with no state is
    /// refused as [`FiringRefusal::NotFromState`] before the transition id is
    /// looked up (the precedence of `norn-checker`'s `check_action_firing`). A transition never leaves its own target, so a repeat
    /// firing once the object is in the target state is refused too. Guards
    /// are not evaluated here (they read the object; the kernel evaluates
    /// them at commit). Pass the effective lifecycle of the object's own type.
    ///
    /// # Errors
    ///
    /// The [`FiringRefusal`].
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

    /// This lifecycle restricted to `states` (a subtype's narrowed enum, in
    /// presentation order): initial, terminal, and source states outside it
    /// are dropped, as are transitions into an excluded state or left with no
    /// source. Descriptions are dropped.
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

    /// Whether a declared transition moves the property from `from` to `to`.
    #[must_use]
    pub fn allows(&self, from: &str, to: &str) -> bool {
        self.transitions
            .iter()
            .any(|transition| transition.to == to && transition.from.iter().any(|f| f == from))
    }
}

/// One named, allowed change of the lifecycle property.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Transition {
    /// Unique id within the lifecycle (`submit`, `cancel`).
    pub id: TransitionId,
    #[serde(
        default,
        deserialize_with = "present_non_null",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "String")]
    pub description: Option<String>,
    /// The source states, non-empty and distinct; none is `to`.
    pub from: Vec<String>,
    /// The target state.
    pub to: String,
    /// Typed Boolean Core programs over the object's pre-transition state;
    /// every program must return true for the transition to be taken. A
    /// program reads the object through the `self` snapshot alias. A subtype
    /// that redeclares a transition restates every inherited guard program
    /// structurally and may append its own, so this is the full effective
    /// guard set; dropping or replacing an inherited guard is a checker
    /// error. Omitted when empty.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub guards: Vec<CoreProgram>,
    /// GUARD-DIAGNOSTIC-1: registered T6 error code for guard refusals.
    /// Omission inherits a parent's diagnostic; guard evidence is retained.
    #[serde(
        default,
        deserialize_with = "present_non_null",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "String")]
    pub guard_refusal_code: Option<String>,
    /// LIFE-SOUND-3: a timer or external event that fires this transition.
    /// Omitted: an action fires it.
    #[serde(
        default,
        deserialize_with = "present_non_null",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "TransitionTrigger")]
    pub trigger: Option<TransitionTrigger>,
    /// LIFE-SOUND-5: fact or request. Omitted: a request, unless a trigger
    /// makes it a fact.
    #[serde(
        default,
        deserialize_with = "present_non_null",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "TransitionMode")]
    pub mode: Option<TransitionMode>,
    /// LIFE-SOUND-8: this transition dispatches an irreversible external
    /// effect, and the named transition compensates it. A run that dispatched
    /// it may end `cancelled`, `compensated` or `breached_visible` only after
    /// the compensating transition. Omitted when the transition dispatches none.
    #[serde(
        default,
        deserialize_with = "present_non_null",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "String")]
    pub compensated_by: Option<TransitionId>,
}

impl Transition {
    /// The typed state paths named by this transition's guards.
    ///
    /// This deliberately reports paths rather than rendering or reparsing a
    /// source expression. Consumers can use it for admission, IFC labels and
    /// change-impact analysis while preserving the original typed programs.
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
    /// Whether the transition records a fact: a timer or event trigger, or
    /// `mode: fact`.
    #[must_use]
    pub fn is_fact(&self) -> bool {
        self.trigger.is_some() || self.mode == Some(TransitionMode::Fact)
    }
}

/// The effective lifecycles of object type `name`, by lifecycle property:
/// the supertype's, restricted to the states (local `enum` values) the type
/// keeps, replaced by the type's own declarations restricted the same way,
/// with guards conjoined (inherited first, then the redeclaration's own).
///
/// This is the effective state machine `norn-checker` validates against
/// (its `EffectiveLifecycle`; `norn-checker/tests/shared_lifecycle_semantics.rs`
/// pins the two equal), exposed here so `norn-kernel` enforces the same
/// machine at commit. A property's states come from its nearest declaration
/// along the lineage, or from an `extensions` member added to the type or a
/// supertype. A lifecycle whose property does not resolve to an inline
/// `enum` that way has no machine (the checker rejects or resolves it
/// through a shared property type); callers that enforce must fail closed on
/// such a lifecycle (see [`declared_lifecycle_properties`]).
/// `lookup` resolves an object type by name; a cyclic `extends` chain (also
/// a checker error) is cut.
#[must_use]
pub fn effective_lifecycles<'a>(
    lookup: &dyn Fn(&str) -> Option<&'a ObjectTypeDef>,
    extensions: &[&ObjectTypeExtension],
    name: &str,
) -> BTreeMap<PropertyId, Lifecycle> {
    let no_interfaces = |_name: &str| -> Option<&'a InterfaceDef> { None };
    effective_lifecycles_with_interfaces(lookup, &no_interfaces, extensions, name)
}

/// Like [`effective_lifecycles`], also inheriting lifecycles declared on
/// implemented interfaces (directly, through supertype `implements`, and
/// transitively through interface `extends`, `INTERFACE-LIFECYCLE-1`).
///
/// When multiple inherited interfaces or a supertype and an implemented
/// interface govern the same property, their machines combine by
/// non-weakening meet (intersection of initial states and transitions, union
/// of terminal and immutable states, conjunction of guards and path
/// properties). Conflicting definitions (different targets, fact/request
/// modes, triggers, compensations, guard diagnostics, ending outcomes, or
/// empty initial state intersection) omit the property so enforcers fail
/// closed via [`declared_lifecycle_properties_with_interfaces`].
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

/// `name` and then its supertypes, nearest first; a cycle is cut.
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

/// Every property a lifecycle is declared over anywhere along `name`'s
/// lineage, whether or not it resolves to an effective machine. An enforcer
/// treats each as a lifecycle property: never written directly, and a
/// transition or create over one without an effective machine is refused
/// (fail closed).
#[must_use]
pub fn declared_lifecycle_properties<'a>(
    lookup: &dyn Fn(&str) -> Option<&'a ObjectTypeDef>,
    name: &str,
) -> BTreeSet<PropertyId> {
    let no_interfaces = |_name: &str| -> Option<&'a InterfaceDef> { None };
    declared_lifecycle_properties_with_interfaces(lookup, &no_interfaces, name)
}

/// Like [`declared_lifecycle_properties`], also including lifecycle properties
/// declared on implemented interfaces (directly, through supertypes, and
/// transitively through interface `extends`, `INTERFACE-LIFECYCLE-1`).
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
