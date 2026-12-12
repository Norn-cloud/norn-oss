//! v2 durable-claim obligation checks over [`ActionContractV2`] bindings.
//!
//! Pure and deterministic over the effective consumption and lifecycles of
//! [`super::ConsumptionIndex`]; inheritance monotonicity and terminal
//! non-resurrection stay `super`'s checks, and these build on them.
//!
//! 1. **Claim-bearing types (`consumption.claim.unknown_type`,
//!    `consumption.claim.unrestricted_binding`)**: every bound type exists and is
//!    effectively `affine` or `linear`; an unrestricted object carries no claim.
//! 2. **No static aliasing (`consumption.claim.aliased_binding`)**: a binding name
//!    is bound once per contract, unless every use of it pins the same type.
//! 3. **Consumes end the claim; pins do not (`consumption.claim.non_terminal_consume`,
//!    `consumption.claim.pin_ends_claim`)**: every `Consume` binding must be backed
//!    by a `FireTransition` into a terminal state of the bound type (never merely a
//!    declared `writes` entry), and at most one `Consume` binding per lineage may be
//!    backed by a single `FireTransition`; a `Pin` binding must not terminate or
//!    delete the bound claim.
//! 4. **Append-only compensation (`consumption.claim.compensation_resurrects`,
//!    `consumption.claim.compensation_not_append_only`)**: a compensation never
//!    fires a transition out of a terminal state, never mutates/consumes/pins any
//!    lineage overlapping a consumed type (only `CreateOnly` upserts are allowed),
//!    and must produce at least one fresh claim-bearing replacement key.
//! 5. **Linear discharge (`consumption.claim.linear_*`)**: every lifecycle of a
//!    bound `linear` type must have terminal states and, from every reachable
//!    non-terminal state, a path to a terminal state
//!    ([`DischargeProofKind::StructuralReachability`]), an event-triggered or
//!    policy-permitted path (joining `action.access` and `generic_rules`, excluding
//!    unsatisfiable empty role clauses; a timer transition never counts here), and
//!    an acyclic timer-only path to a terminal state
//!    ([`DischargeProofKind::BoundedLiveness`]).
//!
//! Every finding carries a [`DiagnosticWitness::ClaimViolation`].

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use norn_ir::access::{AccessCondition, GenericActionSelector, GenericTargetSelector};
use norn_ir::{
    AccessIr, ActionEffectProgram, ActionRoot, ConsumptionMode, DiagnosticRemediation,
    DiagnosticSeverity, Lifecycle, ObjectTypeName, ScopeRef, Transition, TransitionTrigger,
    UpsertWriteMode, WriteChange,
};

use super::{ConsumptionIndex, reachable_states, reverse_reachable_states as reverse_reachable};
use crate::{Diagnostic, DiagnosticCode};

pub use norn_ir::v2::claims::{
    ActionContractV2, BindingMode, ClaimDelta, ClaimRef, ClaimRefusal, ClaimState, ClaimView,
    DischargeProofKind, ResourceBinding,
};
pub use norn_ir::v2::proof::DiagnosticWitness;

/// Stable `consumption.claim.*` diagnostic codes.
pub mod codes {
    /// A binding names an object type the index does not define.
    pub const UNKNOWN_TYPE: &str = "consumption.claim.unknown_type";
    /// A binding names an effectively `unrestricted` object type.
    pub const UNRESTRICTED_BINDING: &str = "consumption.claim.unrestricted_binding";
    /// A binding name is bound twice in one contract, not only as same-type pins.
    pub const ALIASED_BINDING: &str = "consumption.claim.aliased_binding";
    /// A consuming action leaves its bound object in a non-terminal state.
    pub const NON_TERMINAL_CONSUME: &str = "consumption.claim.non_terminal_consume";
    /// A pinning action terminates or deletes its bound claim.
    pub const PIN_ENDS_CLAIM: &str = "consumption.claim.pin_ends_claim";
    /// A compensation leaves a terminal state or re-spends/mutates a consumed lineage.
    pub const COMPENSATION_RESURRECTS: &str = "consumption.claim.compensation_resurrects";
    /// A compensation produces no fresh claim-bearing replacement key.
    pub const COMPENSATION_NOT_APPEND_ONLY: &str = "consumption.claim.compensation_not_append_only";
    /// A reachable non-terminal state (or terminal-less linear type) has no path to a terminal state.
    pub const LINEAR_UNDISCHARGEABLE: &str = "consumption.claim.linear_undischargeable";
    /// A reachable non-terminal state of a `linear` type has no event-triggered or role-invocable
    /// path to a terminal state; timer escalation never counts as discharge by a role.
    pub const LINEAR_NO_ROLE_DISCHARGE: &str = "consumption.claim.linear_no_role_discharge";
    /// A reachable non-terminal state of a `linear` type has no timer-only path to a terminal state.
    pub const LINEAR_NO_ESCALATION: &str = "consumption.claim.linear_no_escalation";
}

/// What the v2 claim checks read.
pub struct ClaimContracts<'a> {
    /// Effective consumption and lifecycles of every object type.
    pub index: &'a ConsumptionIndex,
    /// The scope the lifecycles are resolved from.
    pub scope: &'a ScopeRef,
    /// The v2 claim contracts to check.
    pub contracts: &'a [ActionContractV2],
    /// Every action, keyed by `actionId`: effects, writes and compensations.
    pub actions: &'a [ActionRoot],
    /// Access policies whose rules make an action role-invocable.
    pub access: &'a [AccessIr],
}

/// One v2 claim finding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaimFinding {
    /// One of [`codes`].
    pub code: &'static str,
    /// The action whose contract the finding is about.
    pub action_id: String,
    /// What is wrong, for people.
    pub message: String,
    /// The discharge argument a `linear` finding refutes.
    pub proof: Option<DischargeProofKind>,
    /// Always a [`DiagnosticWitness::ClaimViolation`].
    pub witness: DiagnosticWitness,
}

impl ClaimFinding {
    /// The finding as an error [`Diagnostic`]. Note: v1 [`Diagnostic`] omits
    /// `self.proof` and v2 [`DiagnosticWitness`].
    #[must_use]
    pub fn diagnostic(&self) -> Diagnostic {
        Diagnostic {
            code: DiagnosticCode::new(self.code),
            severity: DiagnosticSeverity::Error,
            message: self.message.clone(),
            span: None,
            artifact_id: None,
            remediation: crate::RemediationHint::Suggested(DiagnosticRemediation::FixDefinition),
            witness: None,
        }
    }
}

/// Check every v2 claim contract against the effective consumption,
/// lifecycles, actions and access policies of `input`.
#[must_use]
pub fn check_claim_contracts(input: &ClaimContracts<'_>) -> Vec<ClaimFinding> {
    let checks = Checks::new(input);
    let mut findings = Vec::new();
    let mut linear: BTreeMap<&str, &ActionContractV2> = BTreeMap::new();
    for contract in input.contracts {
        checks.contract(contract, &mut linear, &mut findings);
    }
    for action in input.actions {
        checks.compensation(action, &mut findings);
    }
    for (type_name, contract) in linear {
        checks.linear(type_name, contract, &mut findings);
    }
    findings
}

/// Structural progress of one linear object along maximal action sequences.
/// No scheduling, authorization, elapsed-time or commit guarantee is implied.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClaimProgress {
    /// Every maximal path consumes the claim.
    AlwaysDischarged,
    /// A shortest trace ends at a dead end or repeats a live state.
    CanRemainLive {
        /// Some initial state also has a path to consumption.
        exit_possible: bool,
        /// Starting state, including for a zero-step dead end.
        initial: String,
        /// Action id and lifecycle transition identity in execution order.
        steps: Vec<(String, String)>,
    },
    /// A missing or opaque edge prevents classification.
    Unknown(String),
}

/// Analyze one linear lifecycle. The caller supplies the complete admitted
/// action set. Every binding, target, write or link referencing the object
/// or its ancestors must be accounted for by a modeled transition.
/// Each step targets the same object, pins it while live and consumes it on
/// entry to a terminal state. All declared choices are treated as available.
/// Check access and timer coverage separately with [`check_claim_contracts`].
#[must_use]
pub fn claim_progress(input: &ClaimContracts<'_>, kind: &str, property: &str) -> ClaimProgress {
    let checks = Checks::new(input);
    let lifecycles = input.index.effective_lifecycles(kind, input.scope);
    let Some(lc) = lifecycles.get(&norn_ir::PropertyId(property.to_owned())) else {
        return ClaimProgress::Unknown(format!("missing lifecycle {kind}.{property}"));
    };
    if checks.mode(kind) != ConsumptionMode::Linear
        || lc.initial.is_empty()
        || checks.actions.len() != input.actions.len()
        || checks.contracts.len() != input.contracts.len()
    {
        return ClaimProgress::Unknown("expected a linear lifecycle and unique action ids".into());
    }
    let terminals: BTreeSet<_> = lc.terminal.iter().map(String::as_str).collect();
    let is_terminal = |state: &str| terminals.contains(state);
    if lc.initial.iter().any(|state| is_terminal(state)) {
        return ClaimProgress::Unknown("initial state already terminal".into());
    }
    let mut remaining = checks.claim_actions(kind);
    let mut edges = Edges::new();
    for tr in &lc.transitions {
        let id = tr.id.as_str();
        let opaque = || {
            ClaimProgress::Unknown(format!(
                "unresolved claim effect for {kind}.{property}.{id}"
            ))
        };
        let Some(actions) = checks.fired_by.get(&(kind, property, id)) else {
            return opaque();
        };
        if !tr.guards.is_empty() || tr.trigger.is_some() {
            return opaque();
        }
        let expected = if is_terminal(&tr.to) {
            BindingMode::Consume
        } else {
            BindingMode::Pin
        };
        for action in actions {
            if !remaining.remove(action) || !checks.direct_step(action, kind, expected) {
                return opaque();
            }
            for from in &tr.from {
                if is_terminal(from) {
                    return opaque();
                }
                edges.entry(from).or_default().insert(action, tr);
            }
        }
    }
    if let Some(action) = remaining.first() {
        return ClaimProgress::Unknown(format!(
            "unmodeled action {action:?} for {kind}.{property}"
        ));
    }
    progress(lc, &edges, &terminals)
}

type Edges<'a> = BTreeMap<&'a str, BTreeMap<&'a str, &'a Transition>>;
type Step<'a> = (&'a str, &'a Transition);

/// Multi-source BFS. Retain one predecessor per state and reconstruct
/// only the shortest path to the target. An edge must be taken even if
/// the target itself is a start, so this also finds shortest cycles.
fn shortest_path<'a>(
    starts: impl IntoIterator<Item = &'a str>,
    target: &str,
    edges: &Edges<'a>,
) -> Option<(&'a str, Vec<Step<'a>>)> {
    let mut queue: VecDeque<_> = starts.into_iter().collect();
    let mut parents: BTreeMap<_, Option<(&str, Step<'_>)>> =
        queue.iter().map(|&s| (s, None)).collect();
    while let Some(state) = queue.pop_front() {
        for (&action, &tr) in edges.get(state).into_iter().flatten() {
            let to = tr.to.as_str();
            if to == target {
                let mut path = vec![(action, tr)];
                let mut start = state;
                while let Some(&Some((parent, step))) = parents.get(start) {
                    path.push(step);
                    start = parent;
                }
                path.reverse();
                return Some((start, path));
            }
            if let std::collections::btree_map::Entry::Vacant(entry) = parents.entry(to) {
                entry.insert(Some((state, (action, tr))));
                queue.push_back(to);
            }
        }
    }
    None
}

fn progress<'a>(
    lc: &'a Lifecycle,
    edges: &Edges<'a>,
    terminals: &BTreeSet<&'a str>,
) -> ClaimProgress {
    let exits = reverse_reachable(lc, terminals, |_| true);
    let starts: BTreeSet<_> = lc.initial.iter().map(String::as_str).collect();
    let mut shortest = None;
    for state in reachable_states(lc).difference(terminals).copied() {
        let cycle = if edges.contains_key(state) {
            let Some((_, cycle)) = shortest_path([state], state, edges) else {
                continue;
            };
            cycle
        } else {
            Vec::new()
        };
        let (initial, mut prefix) = if let Some(&start) = starts.get(state) {
            (start, Vec::new())
        } else {
            let Some(path) = shortest_path(starts.iter().copied(), state, edges) else {
                return ClaimProgress::Unknown(format!("unresolved path to {state}"));
            };
            path
        };
        prefix.extend(cycle);
        let steps: Vec<_> = prefix
            .into_iter()
            .map(|(action, tr)| {
                (
                    action.to_owned(),
                    format!("{}:{}->{}", tr.id.as_str(), tr.from.join("|"), tr.to),
                )
            })
            .collect();
        let candidate = (steps.len(), initial, steps);
        if shortest.as_ref().is_none_or(|old| &candidate < old) {
            shortest = Some(candidate);
        }
    }
    match shortest {
        None => ClaimProgress::AlwaysDischarged,
        Some((_, initial, steps)) => ClaimProgress::CanRemainLive {
            exit_possible: lc.initial.iter().any(|s| exits.contains(s.as_str())),
            initial: initial.to_owned(),
            steps,
        },
    }
}

/// The actions firing each `(objectKind, lifecycle, transition)`.
type FiredBy<'a> = BTreeMap<(&'a str, &'a str, &'a str), BTreeSet<&'a str>>;

struct Checks<'a> {
    input: &'a ClaimContracts<'a>,
    actions: BTreeMap<&'a str, &'a ActionRoot>,
    contracts: BTreeMap<&'a str, &'a ActionContractV2>,
    fired_by: FiredBy<'a>,
}

impl<'a> Checks<'a> {
    fn new(input: &'a ClaimContracts<'a>) -> Self {
        let mut fired_by = FiredBy::new();
        for action in input.actions {
            if let Some(ActionEffectProgram::FireTransition {
                object_kind,
                lifecycle,
                transition,
                ..
            }) = &action.effect_program
            {
                let key = (
                    object_kind.as_str(),
                    lifecycle.as_str(),
                    transition.as_str(),
                );
                fired_by
                    .entry(key)
                    .or_default()
                    .insert(action.action_id.as_str());
            }
        }
        Self {
            input,
            actions: input
                .actions
                .iter()
                .map(|action| (action.action_id.as_str(), action))
                .collect(),
            contracts: input
                .contracts
                .iter()
                .map(|contract| (contract.action_id.as_str(), contract))
                .collect(),
            fired_by,
        }
    }

    /// Inventory independently of transition wiring. A binding can pin a claim
    /// even when the action targets another object or has no effect program.
    fn claim_actions(&self, kind: &str) -> BTreeSet<&'a str> {
        let lineage: BTreeSet<_> = self
            .input
            .index
            .object_lineage_names(kind)
            .into_iter()
            .collect();
        let mut ids = BTreeSet::new();
        let mut record = |id: &'a str, ty: &str| {
            if lineage.contains(ty) {
                ids.insert(id);
            }
        };
        for contract in self.input.contracts {
            for binding in &contract.bindings {
                record(&contract.action_id, binding.object_type.as_str());
            }
        }
        for action in self.input.actions {
            let id = action.action_id.as_str();
            if let Some(program) = &action.effect_program {
                record(id, program.target().object_kind);
            }
            for write in &action.writes {
                record(id, &write.entity_kind);
            }
            for link in &action.create_links {
                record(id, &link.target_type);
                if let Some(source) = &link.source {
                    record(id, &source.object_type);
                }
            }
        }
        ids
    }

    /// The graph models only one unconditional transition on the bound target.
    fn direct_step(&self, action: &str, kind: &str, expected: BindingMode) -> bool {
        let (Some(root), Some(contract)) = (self.actions.get(action), self.contracts.get(action))
        else {
            return false;
        };
        let Some(ActionEffectProgram::FireTransition {
            object_id_field,
            accept_receipt: None,
            set_fields,
            ..
        }) = &root.effect_program
        else {
            return false;
        };
        let [binding] = contract.bindings.as_slice() else {
            return false;
        };
        binding.object_type.as_str() == kind
            && binding.mode == expected
            && binding
                .object_id_field
                .as_ref()
                .is_none_or(|field| field == object_id_field)
            // A derivation can redirect the next step to a different object
            // even when the binding and effect name the same input field.
            && !root.derive.iter().any(|d| d.field == *object_id_field)
            && set_fields.is_empty()
            && root.preconditions.is_empty()
            && root.synchronous_rule.is_none()
            && root.quantity_effect.is_none()
            && root.create_links.is_empty()
            && root.commands.is_empty()
            && root.compensation.is_none()
            && root
                .writes
                .iter()
                .all(|w| w.entity_kind == kind && w.change == WriteChange::Modified)
    }

    fn mode(&self, type_name: &str) -> ConsumptionMode {
        self.input.index.effective_object_consumption(type_name)
    }

    fn lineages_overlap(&self, lhs: &str, rhs: &str) -> bool {
        let left = self.input.index.object_lineage_names(lhs);
        let right = self.input.index.object_lineage_names(rhs);
        left.iter().any(|ancestor| right.contains(ancestor))
    }

    fn contract(
        &self,
        contract: &'a ActionContractV2,
        linear: &mut BTreeMap<&'a str, &'a ActionContractV2>,
        findings: &mut Vec<ClaimFinding>,
    ) {
        let action_id = contract.action_id.as_str();
        let action = self.actions.get(action_id).copied();
        let mut names: BTreeMap<&str, (&str, BindingMode)> = BTreeMap::new();
        let mut consumed_transition_claimed = false;
        for binding in &contract.bindings {
            let type_name = binding.object_type.as_str();
            let claim = || binding_claim(binding);
            if let Some((first_type, first_mode)) =
                names.insert(binding.name.as_str(), (type_name, binding.mode))
            {
                let refusal = if first_type == type_name {
                    alias(first_mode, binding.mode, claim())
                } else {
                    Some(ClaimRefusal::AlreadyConsumed { claim: claim() })
                };
                if let Some(refusal) = refusal {
                    findings.push(finding(
                        codes::ALIASED_BINDING,
                        action_id,
                        format!("action {action_id:?} binds {:?} twice", binding.name),
                        None,
                        refusal,
                    ));
                }
            }
            if self.input.index.object(type_name).is_none() {
                findings.push(finding(
                    codes::UNKNOWN_TYPE,
                    action_id,
                    format!("action {action_id:?} binds unknown object type {type_name:?}"),
                    None,
                    ClaimRefusal::Missing { claim: claim() },
                ));
                continue;
            }
            match self.mode(type_name) {
                ConsumptionMode::Unrestricted => {
                    findings.push(finding(
                        codes::UNRESTRICTED_BINDING,
                        action_id,
                        format!(
                            "action {action_id:?} binds {:?} of unrestricted object type {type_name:?}, which carries no claim",
                            binding.name,
                        ),
                        None,
                        ClaimRefusal::Missing { claim: claim() },
                    ));
                    continue;
                }
                ConsumptionMode::Linear => {
                    linear.entry(type_name).or_insert(contract);
                }
                ConsumptionMode::Affine => {}
            }
            match binding.mode {
                BindingMode::Consume => {
                    let fires_terminal =
                        action.is_some_and(|root| self.fired(root, type_name).is_some_and(|f| f.1));
                    let can_claim = fires_terminal && !consumed_transition_claimed;
                    if can_claim {
                        consumed_transition_claimed = true;
                    } else {
                        findings.push(finding(
                            codes::NON_TERMINAL_CONSUME,
                            action_id,
                            format!(
                                "action {action_id:?} consumes {:?} of {type_name:?} without a dedicated terminal FireTransition",
                                binding.name,
                            ),
                            None,
                            ClaimRefusal::AlreadyConsumed { claim: claim() },
                        ));
                    }
                }
                BindingMode::Pin => {
                    let ends =
                        action.is_some_and(|root| self.terminates_or_deletes(root, type_name));
                    if ends {
                        findings.push(finding(
                            codes::PIN_ENDS_CLAIM,
                            action_id,
                            format!(
                                "action {action_id:?} pins {:?} of {type_name:?} while terminating or deleting it",
                                binding.name,
                            ),
                            None,
                            ClaimRefusal::PinnedElsewhere { claim: claim() },
                        ));
                    }
                }
                BindingMode::Produce => {}
            }
        }
    }

    fn compensation(&self, action: &ActionRoot, findings: &mut Vec<ClaimFinding>) {
        let Some(compensation) = &action.compensation else {
            return;
        };
        let comp_id = compensation.action_id.as_str();
        let comp_root = self.actions.get(comp_id).copied();
        if let Some(root) = comp_root
            && let Some(ActionEffectProgram::FireTransition { object_kind, .. }) =
                &root.effect_program
            && !self.mode(object_kind).is_unrestricted()
            && self.fired(root, object_kind).is_some_and(|fired| fired.0)
        {
            let claim = ClaimRef {
                object_type: ObjectTypeName(object_kind.clone()),
                object_id: comp_id.to_owned(),
            };
            findings.push(finding(
                codes::COMPENSATION_RESURRECTS,
                comp_id,
                format!(
                    "compensation {comp_id:?} of {:?} fires a transition out of a terminal state of {object_kind:?}",
                    action.action_id,
                ),
                None,
                ClaimRefusal::AlreadyConsumed { claim },
            ));
        }
        let Some(original) = self.contracts.get(action.action_id.as_str()) else {
            return;
        };
        let comp_bindings = self
            .contracts
            .get(comp_id)
            .map_or(&[][..], |contract| contract.bindings.as_slice());
        let produces_claim = comp_bindings.iter().any(|binding| {
            binding.mode == BindingMode::Produce
                && !self.mode(binding.object_type.as_str()).is_unrestricted()
        });
        for consumed in &original.bindings {
            let type_name = consumed.object_type.as_str();
            if consumed.mode != BindingMode::Consume || self.mode(type_name).is_unrestricted() {
                continue;
            }
            if let Some(root) = comp_root
                && self.mutates_existing_lineage(root, type_name)
            {
                findings.push(finding(
                    codes::COMPENSATION_RESURRECTS,
                    comp_id,
                    format!(
                        "compensation {comp_id:?} of {:?} mutates existing {type_name:?} lineage instead of append-only create",
                        action.action_id,
                    ),
                    None,
                    ClaimRefusal::AlreadyConsumed {
                        claim: binding_claim(consumed),
                    },
                ));
            }
            for binding in comp_bindings {
                if matches!(binding.mode, BindingMode::Consume | BindingMode::Pin)
                    && self.lineages_overlap(type_name, binding.object_type.as_str())
                {
                    findings.push(finding(
                        codes::COMPENSATION_RESURRECTS,
                        comp_id,
                        format!(
                            "compensation {comp_id:?} {} {:?} of {:?}, overlapping consumed {type_name:?}",
                            if binding.mode == BindingMode::Consume { "consumes" } else { "pins" },
                            binding.name,
                            binding.object_type.as_str(),
                        ),
                        None,
                        ClaimRefusal::AlreadyConsumed {
                            claim: binding_claim(consumed),
                        },
                    ));
                }
            }
            if !produces_claim {
                findings.push(finding(
                    codes::COMPENSATION_NOT_APPEND_ONLY,
                    comp_id,
                    format!(
                        "compensation {comp_id:?} of {:?} produces no fresh claim-bearing replacement key for consumed {:?}",
                        action.action_id, consumed.name,
                    ),
                    None,
                    ClaimRefusal::AlreadyConsumed {
                        claim: binding_claim(consumed),
                    },
                ));
            }
        }
    }

    fn linear(
        &self,
        type_name: &str,
        contract: &ActionContractV2,
        findings: &mut Vec<ClaimFinding>,
    ) {
        let action_id = contract.action_id.as_str();
        let lineage = self.input.index.object_lineage_names(type_name);
        let lifecycles = self
            .input
            .index
            .effective_lifecycles(type_name, self.input.scope);
        if lifecycles.is_empty() {
            let claim = ClaimRef {
                object_type: ObjectTypeName(type_name.to_owned()),
                object_id: "<no-lifecycle>".to_owned(),
            };
            findings.push(finding(
                codes::LINEAR_UNDISCHARGEABLE,
                action_id,
                format!(
                    "linear object type {type_name:?} declares no lifecycle with a terminal state"
                ),
                Some(DischargeProofKind::StructuralReachability),
                ClaimRefusal::Missing { claim },
            ));
            return;
        }
        for (property, lc) in &lifecycles {
            let terminals: BTreeSet<&str> = lc.terminal.iter().map(String::as_str).collect();
            let any = reverse_reachable(lc, &terminals, |_| true);
            let invocable = reverse_reachable(lc, &terminals, |transition| {
                event_triggered(transition)
                    || self.role_invocable(&lineage, property.as_str(), transition)
            });
            let timed = reverse_reachable(lc, &terminals, |transition| {
                matches!(transition.trigger, Some(TransitionTrigger::Timer { .. }))
            });
            let claim = ClaimRef {
                object_type: ObjectTypeName(type_name.to_owned()),
                object_id: property.as_str().to_owned(),
            };
            let mut report = |code, proof, why: &str, state: &str| {
                findings.push(finding(
                    code,
                    action_id,
                    format!(
                        "linear object type {type_name:?} lifecycle {:?} state {state:?} {why}",
                        property.as_str(),
                    ),
                    Some(proof),
                    ClaimRefusal::Missing {
                        claim: claim.clone(),
                    },
                ));
            };
            let pending: BTreeSet<&str> = reachable_states(lc)
                .difference(&terminals)
                .copied()
                .collect();
            let discharged: BTreeSet<&str> = pending.intersection(&any).copied().collect();
            let gaps = [
                (
                    codes::LINEAR_UNDISCHARGEABLE,
                    DischargeProofKind::StructuralReachability,
                    "has no path to a terminal state",
                    pending.difference(&any).copied().collect::<Vec<_>>(),
                ),
                (
                    codes::LINEAR_NO_ROLE_DISCHARGE,
                    DischargeProofKind::StructuralReachability,
                    "has no event or role-invocable path to a terminal state",
                    discharged.difference(&invocable).copied().collect(),
                ),
            ];
            for (code, proof, why, states) in gaps {
                for state in states {
                    report(code, proof, why, state);
                }
            }
            if !pending.is_subset(&timed) {
                let outcome = match claim_progress(self.input, type_name, property.as_str()) {
                    ClaimProgress::AlwaysDischarged => "every path consumes the claim".to_owned(),
                    ClaimProgress::Unknown(reason) => format!("unknown ({reason})"),
                    ClaimProgress::CanRemainLive {
                        exit_possible,
                        initial,
                        steps,
                    } => format!(
                        "claim can remain live from {initial:?} via {steps:?} (exit possible: {exit_possible}). Break the cycle or wire a consuming exit at the dead end"
                    ),
                };
                let gap = "has no timer path to a terminal state";
                let message = format!(
                    "{gap}. Structural analysis of maximal action paths for this lifecycle: {outcome}"
                );
                for (index, state) in pending.difference(&timed).enumerate() {
                    report(
                        codes::LINEAR_NO_ESCALATION,
                        DischargeProofKind::BoundedLiveness,
                        if index == 0 { &message } else { gap },
                        state,
                    );
                }
            }
        }
    }

    fn role_invocable(&self, lineage: &[String], lifecycle: &str, transition: &Transition) -> bool {
        lineage.iter().any(|kind| {
            self.fired_by
                .get(&(kind.as_str(), lifecycle, transition.id.as_str()))
                .is_some_and(|actions| {
                    actions
                        .iter()
                        .any(|action_id| self.action_permitted(action_id, lineage))
                })
        })
    }

    fn action_permitted(&self, action_id: &str, lineage: &[String]) -> bool {
        let required_policy = self
            .actions
            .get(action_id)
            .and_then(|action| action.access.as_ref())
            .map(|access| access.artifact_id.as_str());
        self.input.access.iter().any(|policy| {
            if let Some(expected) = required_policy
                && policy.policy_id != expected
            {
                return false;
            }
            let explicit = policy.rules.iter().any(|rule| {
                rule_satisfiable(&rule.all_of)
                    && rule.actions.iter().any(|a| a == action_id)
                    && lineage
                        .iter()
                        .any(|kind| kind.as_str() == rule.resource_type.as_str())
            });
            let generic = policy.generic_rules.iter().any(|rule| {
                rule_satisfiable(&rule.all_of)
                    && rule.target == GenericTargetSelector::AllAdmittedObjectTypes
                    && rule.actions == GenericActionSelector::AllAdmittedActions
            });
            explicit || generic
        })
    }

    /// Whether `action` fires a transition of `type_name` that `(leaves, enters)` a terminal state.
    fn fired(&self, action: &ActionRoot, type_name: &str) -> Option<(bool, bool)> {
        let Some(ActionEffectProgram::FireTransition {
            object_kind,
            lifecycle,
            transition,
            ..
        }) = &action.effect_program
        else {
            return None;
        };
        if !self
            .input
            .index
            .object_lineage_names(type_name)
            .contains(object_kind)
        {
            return None;
        }
        let lifecycles = self
            .input
            .index
            .effective_lifecycles(type_name, self.input.scope);
        let lc = lifecycles.get(lifecycle)?;
        let fired = lc
            .transitions
            .iter()
            .find(|candidate| candidate.id == *transition)?;
        Some((
            fired.from.iter().any(|from| lc.terminal.contains(from)),
            lc.terminal.contains(&fired.to),
        ))
    }

    fn terminates_or_deletes(&self, action: &ActionRoot, type_name: &str) -> bool {
        let lineage = self.input.index.object_lineage_names(type_name);
        action.writes.iter().any(|write| {
            write.change == WriteChange::Deleted && lineage.contains(&write.entity_kind)
        }) || self.fired(action, type_name).is_some_and(|fired| fired.1)
    }

    fn mutates_existing_lineage(&self, action: &ActionRoot, type_name: &str) -> bool {
        match &action.effect_program {
            Some(ActionEffectProgram::UpsertInputObject {
                object_kind,
                write_mode,
                ..
            }) => {
                !matches!(write_mode, UpsertWriteMode::CreateOnly)
                    && self.lineages_overlap(type_name, object_kind)
            }
            Some(ActionEffectProgram::MutateParentWithRows { object_kind, .. }) => {
                self.lineages_overlap(type_name, object_kind)
            }
            Some(ActionEffectProgram::FireTransition { .. }) | None => false,
        }
    }
}

fn rule_satisfiable(all_of: &[AccessCondition]) -> bool {
    all_of.iter().all(
        |condition| !matches!(condition, AccessCondition::Role(role) if role.any_of.is_empty()),
    )
}

fn binding_claim(binding: &ResourceBinding) -> ClaimRef {
    ClaimRef {
        object_type: binding.object_type.clone(),
        object_id: binding.name.clone(),
    }
}

/// The refusal for a name bound as `first` and again as `second`: only two
/// pins share a name.
fn alias(first: BindingMode, second: BindingMode, claim: ClaimRef) -> Option<ClaimRefusal> {
    match (first, second) {
        (BindingMode::Pin, BindingMode::Pin) => None,
        (BindingMode::Consume, BindingMode::Consume) => {
            Some(ClaimRefusal::AlreadyConsumed { claim })
        }
        (BindingMode::Consume, BindingMode::Pin) | (BindingMode::Pin, BindingMode::Consume) => {
            Some(ClaimRefusal::PinnedElsewhere { claim })
        }
        (BindingMode::Produce, BindingMode::Produce | BindingMode::Consume | BindingMode::Pin)
        | (BindingMode::Consume | BindingMode::Pin, BindingMode::Produce) => {
            Some(ClaimRefusal::AlreadyProduced { claim })
        }
    }
}

/// Whether a declared lifecycle event, not the cell clock, fires `transition`.
fn event_triggered(transition: &Transition) -> bool {
    match &transition.trigger {
        Some(TransitionTrigger::Event { .. }) => true,
        Some(TransitionTrigger::Timer { .. }) | None => false,
    }
}

fn finding(
    code: &'static str,
    action_id: &str,
    message: String,
    proof: Option<DischargeProofKind>,
    refusal: ClaimRefusal,
) -> ClaimFinding {
    ClaimFinding {
        code,
        action_id: action_id.to_owned(),
        message,
        proof,
        witness: DiagnosticWitness::ClaimViolation { refusal },
    }
}

#[cfg(test)]
mod tests {
    use norn_ir::ArtifactEnvelope;
    use serde_json::{Value, from_str, from_value, json};

    use super::*;
    use crate::action_set::codes::UNDECLARED_EFFECT_WRITE;

    fn ent(name: &str, mode: &str, ext: Option<&str>, lc: &Value) -> ArtifactEnvelope {
        let mut o = json!({"name": name, "consumption": mode, "properties": [{"id": "state", "type": {"kind": "enum", "values": [{"value": "open"}, {"value": "wait"}, {"value": "done"}]}}], "lifecycles": lc});
        if let Some(p) = ext {
            o["extends"] = json!(p);
        }
        from_value(json!({"irVersion":"0.1","artifactId":format!("{name}.entity"),"kind":"entity","namespace":"acme","name":name,"version":"0.1.0","lifecycle":"draft","scope":{"orgId":"o","environmentId":"dev"},"dependencies":[],"provenance":{"source":"authoring_sdk","sourcePath":"t.ts"},"payload":{"entityVersion":"2.0","objectType":o}})).expect("e")
    }

    /// Graph-only oracle, including graphs that lifecycle admission would reject.
    /// Enumerate simple traces until the first repeat, dead end or consumption.
    /// With three live states every trace stops within three steps.
    fn trace_oracle(lc: &Lifecycle) -> ClaimProgress {
        let mut work: Vec<_> = lc
            .initial
            .iter()
            .map(|s| (vec![s.as_str()], Vec::new()))
            .collect();
        let mut failures = Vec::new();
        let mut exit_possible = false;
        while let Some((states, steps)) = work.pop() {
            let (&state, prior) = states.split_last().expect("initial");
            if state == "done" {
                exit_possible = true;
                continue;
            }
            let mut stuck = true;
            if !prior.contains(&state) {
                for tr in &lc.transitions {
                    if tr.from[0] == state {
                        stuck = false;
                        let mut next = states.clone();
                        next.push(tr.to.as_str());
                        let mut trace = steps.clone();
                        trace.push((
                            tr.id.as_str().to_owned(),
                            format!("{}:{state}->{}", tr.id.as_str(), tr.to),
                        ));
                        work.push((next, trace));
                    }
                }
            }
            if stuck {
                failures.push((steps.len(), states[0].to_owned(), steps));
            }
        }
        match failures.into_iter().min() {
            Some((_, initial, steps)) => ClaimProgress::CanRemainLive {
                exit_possible,
                initial,
                steps,
            },
            None => ClaimProgress::AlwaysDischarged,
        }
    }

    /// All 512 directed graphs without self edges and all seven nonempty
    /// initial sets include competing traces and cycles behind a prefix.
    #[test]
    fn three_state_progress_table() {
        let live = ["a", "b", "c"];
        let mut candidates = Vec::new();
        for from in live {
            for to in ["a", "b", "c", "done"] {
                if from != to {
                    candidates.push(json!({"id":format!("{from}_{to}"),"from":[from],"to":to}));
                }
            }
        }
        fn subset<T>(values: &[T], mask: usize) -> Vec<&T> {
            values
                .iter()
                .enumerate()
                .filter(|(i, _)| mask & (1 << i) != 0)
                .map(|(_, value)| value)
                .collect()
        }
        for mask in 0..512 {
            let transitions = subset(&candidates, mask);
            for starts in 1..8 {
                let initial = subset(&live, starts);
                let lc: Lifecycle = from_value(json!({"property":"state","initial":initial,"terminal":["done"],"transitions":transitions})).expect("graph");
                let mut edges = Edges::new();
                for tr in &lc.transitions {
                    edges
                        .entry(&tr.from[0])
                        .or_default()
                        .insert(tr.id.as_str(), tr);
                }
                assert_eq!(
                    progress(&lc, &edges, &BTreeSet::from(["done"])),
                    trace_oracle(&lc),
                    "{mask}/{starts}"
                );
            }
        }
    }

    /// Independent truth table over all four edges on two live states and one terminal.
    #[test]
    fn linear_progress_table() {
        let fx: Value =
            from_str(include_str!("../../../fixtures/consumption/v2_claims.json")).expect("fx");
        let scope = from_value(json!({"orgId":"o","environmentId":"dev"})).expect("scope");
        let kind = "acme.Lease";
        let action_for = |id: &str, kind: &str| {
            let schema = json!({"type":"object","properties":{"id":{"type":"string"}},"required":["id"],"additionalProperties":false});
            from_value::<ActionRoot>(json!({
                "actionId":format!("{kind}.{id}"),"scopeRequired":["orgId","environmentId"],"idempotent":false,"ledgered":true,"ledgerCategory":"lease",
                "inputSchema":schema,"outputSchema":schema,"writes":[{"entityKind":kind,"change":"modified"}],
                "effectProgram":{"kind":"fire_transition","objectIdField":"id","objectKind":kind,"entityArtifactId":format!("{kind}.entity"),"entityArtifactVersion":"0.1.0","lifecycle":"state","transition":id}
            })).expect("action")
        };
        for mask in 0..16 {
            let has = |bit| mask & bit != 0;
            let (mut transitions, mut actions, mut contracts) =
                (Vec::new(), Vec::new(), Vec::new());
            for (bit, id, from, to) in [
                (1, "pause", "open", "wait"),
                (2, "resume", "wait", "open"),
                (4, "close", "open", "done"),
                (8, "release", "wait", "done"),
            ] {
                if !has(bit) {
                    continue;
                }
                transitions.push(json!({"id":id,"from":[from],"to":to}));
                let action = action_for(id, kind);
                let mode = if to == "done" { "consume" } else { "pin" };
                contracts.push(from_value(json!({"actionId":action.action_id,"actionVersion":"2","bindings":[{"name":"lease","objectType":kind,"mode":mode}]})).expect("contract"));
                actions.push(action);
            }
            let lc = json!([{"property":"state","initial":["open"],"terminal":["done"],"transitions":transitions}]);
            let entities = [ent(kind, "linear", None, &lc)];
            if matches!(mask, 9 | 15) {
                let context = crate::entity_artifacts::EntityArtifactSetContext {
                    registry: &BTreeSet::new(),
                    base: &[],
                    tenant: None,
                };
                let admit = |actions: &[ActionRoot]| {
                    let mut pool = entities.to_vec();
                    pool.extend(actions.iter().map(|action| from_value::<ArtifactEnvelope>(json!({
                        "irVersion":"0.1","artifactId":format!("{}.action",action.action_id),"kind":"action","namespace":"acme","name":action.action_id,
                        "version":"0.1.0","lifecycle":"draft","scope":scope,"dependencies":[],"provenance":{"source":"authoring_sdk","sourcePath":"t.ts"},"payload":action
                    })).expect("action envelope")));
                    crate::check_artifact_set(&pool, &context)
                };
                let findings = admit(&actions);
                assert!(!findings.iter().any(Diagnostic::is_error), "{findings:?}");
                let mut missing = actions.clone();
                missing[0].writes.clear();
                let errors = admit(&missing);
                assert!(errors.iter().any(|f| f.code == UNDECLARED_EFFECT_WRITE));
            }
            let index = ConsumptionIndex::from_artifacts(&entities);
            let analyze = |actions: &[ActionRoot], contracts: &[ActionContractV2]| {
                let input = ClaimContracts {
                    index: &index,
                    scope: &scope,
                    contracts,
                    actions,
                    access: &[],
                };
                if mask == 15 && contracts[0].bindings[0].object_id_field.is_none() {
                    let findings = check_claim_contracts(&input);
                    for code in [codes::LINEAR_NO_ESCALATION, codes::LINEAR_NO_ROLE_DISCHARGE] {
                        assert_eq!(findings.iter().filter(|f| f.code == code).count(), 2);
                    }
                    let messages: Vec<_> =
                        findings.iter().map(|f| f.diagnostic().message).collect();
                    for text in [
                        "maximal action paths",
                        "pause:open->wait",
                        "resume:wait->open",
                    ] {
                        assert_eq!(messages.iter().filter(|m| m.contains(text)).count(), 1);
                    }
                }
                claim_progress(&input, kind, "state")
            };
            let expected = if !has(1) && has(4) || has(1) && !has(2) && has(8) {
                ClaimProgress::AlwaysDischarged
            } else {
                let mut steps = Vec::new();
                if has(1) {
                    steps.push(("acme.Lease.pause".into(), "pause:open->wait".into()));
                    if has(2) {
                        steps.push(("acme.Lease.resume".into(), "resume:wait->open".into()));
                    }
                }
                ClaimProgress::CanRemainLive {
                    exit_possible: has(4) || has(1) && has(8),
                    initial: "open".into(),
                    steps,
                }
            };
            assert_eq!(analyze(&actions, &contracts), expected, "mask {mask}");
            if mask == 9 {
                // pause pins the caller's lease, but release always targets another id.
                let mut redirected = actions.clone();
                redirected[1].derive.push(norn_ir::ActionInputDerivation {
                    field: "id".into(),
                    expression: norn_ir::ZenExpression("'other-lease'".into()),
                    input_required: true,
                });
                assert!(matches!(
                    analyze(&redirected, &contracts),
                    ClaimProgress::Unknown(_)
                ));
            }
            actions.push(action_for("pause", "acme.Coupon"));
            assert_eq!(analyze(&actions, &contracts), expected, "unrelated {mask}");
            if mask == 9 {
                for (target, pin, write, unknown) in [
                    (kind, true, false, true),
                    (kind, false, false, true),
                    ("acme.Coupon", true, false, true),
                    ("acme.Coupon", false, true, true),
                    ("acme.Coupon", false, false, false),
                ] {
                    let mut extra = fx["actions"][1].clone();
                    extra["effectProgram"] = json!({"kind":"upsert_input_object","objectKind":target,"objectIdField":"id","entityArtifactId":format!("{target}.entity"),"entityArtifactVersion":"0.1.0"});
                    if write {
                        extra["writes"] = json!([{"entityKind":kind,"change":"modified"}]);
                    }
                    let mut roots = actions.clone();
                    roots.push(from_value(extra).expect("upsert"));
                    let mut bindings = contracts.clone();
                    if pin {
                        bindings.push(from_value(json!({"actionId":"comp_ok","actionVersion":"2","bindings":[{"name":"lease","objectType":kind,"mode":"pin"}]})).expect("pin"));
                    }
                    let input = ClaimContracts {
                        index: &index,
                        scope: &scope,
                        contracts: &bindings,
                        actions: &roots,
                        access: &[],
                    };
                    let result = claim_progress(&input, kind, "state");
                    if unknown {
                        assert!(matches!(result, ClaimProgress::Unknown(_)));
                        assert!(
                            check_claim_contracts(&input)
                                .iter()
                                .any(|f| f.message.contains("unknown (unmodeled action"))
                        );
                    } else {
                        assert_eq!(result, ClaimProgress::AlwaysDischarged);
                    }
                }
            }
            if let Some(first) = contracts.first_mut() {
                first.bindings[0].object_id_field = Some("other".into());
                let mismatch = analyze(&actions, &contracts);
                assert!(matches!(mismatch, ClaimProgress::Unknown(_)));
            }
        }
    }

    #[test]
    fn claim_contract_obligations_table() {
        let fx: Value =
            from_str(include_str!("../../../fixtures/consumption/v2_claims.json")).expect("fx");
        let (base, lp, nt) = (&fx["base_lc"], &fx["loop_lc"], &fx["noterm_lc"]);
        let mut envs = Vec::new();
        for (n, m, e, lc) in [
            ("acme.Free", "unrestricted", None, &json!([])),
            ("acme.Coupon", "affine", None, base),
            ("acme.VipCoupon", "affine", Some("acme.Coupon"), base),
            ("acme.Refund", "affine", None, base),
            ("acme.LinOk", "linear", None, &fx["ok_lc"]),
            ("acme.LinTimer", "linear", None, base),
            ("acme.LinLoop", "linear", None, lp),
            ("acme.LinNoTerm", "linear", None, nt),
        ] {
            envs.push(ent(n, m, e, lc));
        }
        let index = ConsumptionIndex::from_artifacts(&envs);
        let access: Vec<AccessIr> = from_value(fx["access"].clone()).expect("acc");
        let actions: Vec<ActionRoot> = from_value(fx["actions"].clone()).expect("act");
        for row in fx["cases"].as_array().expect("cases") {
            let contracts: Vec<ActionContractV2> = from_value(row["contracts"].clone()).expect("c");
            let want: Vec<String> = from_value(row["want"].clone()).expect("w");
            let case_actions: Vec<ActionRoot> = actions
                .iter()
                .filter(|a| contracts.iter().any(|c| c.action_id == a.action_id))
                .cloned()
                .collect();
            let input = ClaimContracts {
                index: &index,
                scope: &envs[0].scope,
                contracts: &contracts,
                actions: &case_actions,
                access: &access,
            };
            let got: BTreeSet<&str> = check_claim_contracts(&input)
                .into_iter()
                .map(|f| f.code)
                .collect();
            assert_eq!(want.is_empty(), got.is_empty(), "{}", row["name"]);
            for code in want {
                assert!(got.contains(code.as_str()), "{}: {got:?}", row["name"]);
            }
        }
    }
}
