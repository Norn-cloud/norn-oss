#![doc = " v2 durable-claim obligation checks over [`ActionContractV2`] bindings."]
#![doc = ""]
#![doc = " Pure and deterministic over the effective consumption and lifecycles of"]
#![doc = " [`super::ConsumptionIndex`]; inheritance monotonicity and terminal"]
#![doc = " non-resurrection stay `super`'s checks, and these build on them."]
#![doc = ""]
#![doc = " 1. **Claim-bearing types (`consumption.claim.unknown_type`,"]
#![doc = "    `consumption.claim.unrestricted_binding`)**: every bound type exists and is"]
#![doc = "    effectively `affine` or `linear`; an unrestricted object carries no claim."]
#![doc = " 2. **No static aliasing (`consumption.claim.aliased_binding`)**: a binding name"]
#![doc = "    is bound once per contract, unless every use of it pins the same type."]
#![doc = " 3. **Consumes end the claim; pins do not (`consumption.claim.non_terminal_consume`,"]
#![doc = "    `consumption.claim.pin_ends_claim`)**: every `Consume` binding must be backed"]
#![doc = "    by a `FireTransition` into a terminal state of the bound type (never merely a"]
#![doc = "    declared `writes` entry), and at most one `Consume` binding per lineage may be"]
#![doc = "    backed by a single `FireTransition`; a `Pin` binding must not terminate or"]
#![doc = "    delete the bound claim."]
#![doc = " 4. **Append-only compensation (`consumption.claim.compensation_resurrects`,"]
#![doc = "    `consumption.claim.compensation_not_append_only`)**: a compensation never"]
#![doc = "    fires a transition out of a terminal state, never mutates/consumes/pins any"]
#![doc = "    lineage overlapping a consumed type (only `CreateOnly` upserts are allowed),"]
#![doc = "    and must produce at least one fresh claim-bearing replacement key."]
#![doc = " 5. **Linear discharge (`consumption.claim.linear_*`)**: every lifecycle of a"]
#![doc = "    bound `linear` type must have terminal states and, from every reachable"]
#![doc = "    non-terminal state, a path to a terminal state"]
#![doc = "    ([`DischargeProofKind::StructuralReachability`]), an event-triggered or"]
#![doc = "    policy-permitted path (joining `action.access` and `generic_rules`, excluding"]
#![doc = "    unsatisfiable empty role clauses; a timer transition never counts here), and"]
#![doc = "    an acyclic timer-only path to a terminal state"]
#![doc = "    ([`DischargeProofKind::BoundedLiveness`])."]
#![doc = ""]
#![doc = " Every finding carries a [`DiagnosticWitness::ClaimViolation`]."]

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

#[doc = " Stable `consumption.claim.*` diagnostic codes."]
pub mod codes {
    #[doc = " A binding names an object type the index does not define."]
    pub const UNKNOWN_TYPE: &str = "consumption.claim.unknown_type";
    #[doc = " A binding names an effectively `unrestricted` object type."]
    pub const UNRESTRICTED_BINDING: &str = "consumption.claim.unrestricted_binding";
    #[doc = " A binding name is bound twice in one contract, not only as same-type pins."]
    pub const ALIASED_BINDING: &str = "consumption.claim.aliased_binding";
    #[doc = " A consuming action leaves its bound object in a non-terminal state."]
    pub const NON_TERMINAL_CONSUME: &str = "consumption.claim.non_terminal_consume";
    #[doc = " A pinning action terminates or deletes its bound claim."]
    pub const PIN_ENDS_CLAIM: &str = "consumption.claim.pin_ends_claim";
    #[doc = " A compensation leaves a terminal state or re-spends/mutates a consumed lineage."]
    pub const COMPENSATION_RESURRECTS: &str = "consumption.claim.compensation_resurrects";
    #[doc = " A compensation produces no fresh claim-bearing replacement key."]
    pub const COMPENSATION_NOT_APPEND_ONLY: &str = "consumption.claim.compensation_not_append_only";
    #[doc = " A reachable non-terminal state (or terminal-less linear type) has no path to a terminal state."]
    pub const LINEAR_UNDISCHARGEABLE: &str = "consumption.claim.linear_undischargeable";
    #[doc = " A reachable non-terminal state of a `linear` type has no event-triggered or role-invocable"]
    #[doc = " path to a terminal state; timer escalation never counts as discharge by a role."]
    pub const LINEAR_NO_ROLE_DISCHARGE: &str = "consumption.claim.linear_no_role_discharge";
    #[doc = " A reachable non-terminal state of a `linear` type has no timer-only path to a terminal state."]
    pub const LINEAR_NO_ESCALATION: &str = "consumption.claim.linear_no_escalation";
}

#[doc = " What the v2 claim checks read."]
pub struct ClaimContracts<'a> {
    #[doc = " Effective consumption and lifecycles of every object type."]
    pub index: &'a ConsumptionIndex,
    #[doc = " The scope the lifecycles are resolved from."]
    pub scope: &'a ScopeRef,
    #[doc = " The v2 claim contracts to check."]
    pub contracts: &'a [ActionContractV2],
    #[doc = " Every action, keyed by `actionId`: effects, writes and compensations."]
    pub actions: &'a [ActionRoot],
    #[doc = " Access policies whose rules make an action role-invocable."]
    pub access: &'a [AccessIr],
}

#[doc = " One v2 claim finding."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaimFinding {
    #[doc = " One of [`codes`]."]
    pub code: &'static str,
    #[doc = " The action whose contract the finding is about."]
    pub action_id: String,
    #[doc = " What is wrong, for people."]
    pub message: String,
    #[doc = " The discharge argument a `linear` finding refutes."]
    pub proof: Option<DischargeProofKind>,
    #[doc = " Always a [`DiagnosticWitness::ClaimViolation`]."]
    pub witness: DiagnosticWitness,
}

impl ClaimFinding {
    #[doc = " The finding as an error [`Diagnostic`]. Note: v1 [`Diagnostic`] omits"]
    #[doc = " `self.proof` and v2 [`DiagnosticWitness`]."]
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

#[doc = " Check every v2 claim contract against the effective consumption,"]
#[doc = " lifecycles, actions and access policies of `input`."]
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

#[doc = " Structural progress of one linear object along maximal action sequences."]
#[doc = " No scheduling, authorization, elapsed-time or commit guarantee is implied."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClaimProgress {
    #[doc = " Every maximal path consumes the claim."]
    AlwaysDischarged,
    #[doc = " A shortest trace ends at a dead end or repeats a live state."]
    CanRemainLive {
        #[doc = " Some initial state also has a path to consumption."]
        exit_possible: bool,
        #[doc = " Starting state, including for a zero-step dead end."]
        initial: String,
        #[doc = " Action id and lifecycle transition identity in execution order."]
        steps: Vec<(String, String)>,
    },
    #[doc = " A missing or opaque edge prevents classification."]
    Unknown(String),
}

#[doc = " Analyze one linear lifecycle. The caller supplies the complete admitted"]
#[doc = " action set. Every binding, target, write or link referencing the object"]
#[doc = " or its ancestors must be accounted for by a modeled transition."]
#[doc = " Each step targets the same object, pins it while live and consumes it on"]
#[doc = " entry to a terminal state. All declared choices are treated as available."]
#[doc = " Check access and timer coverage separately with [`check_claim_contracts`]."]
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

#[doc = " Multi-source BFS. Retain one predecessor per state and reconstruct"]
#[doc = " only the shortest path to the target. An edge must be taken even if"]
#[doc = " the target itself is a start, so this also finds shortest cycles."]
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

#[doc = " The actions firing each `(objectKind, lifecycle, transition)`."]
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

    #[doc = " Inventory independently of transition wiring. A binding can pin a claim"]
    #[doc = " even when the action targets another object or has no effect program."]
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

    #[doc = " The graph models only one unconditional transition on the bound target."]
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

    #[doc = " Whether `action` fires a transition of `type_name` that `(leaves, enters)` a terminal state."]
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

#[doc = " The refusal for a name bound as `first` and again as `second`: only two"]
#[doc = " pins share a name."]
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

#[doc = " Whether a declared lifecycle event, not the cell clock, fires `transition`."]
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

    use serde_json::{from_value, json};

    use super::*;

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

    #[test]
    fn three_state_progress_table() {
        fn subset<T>(values: &[T], mask: usize) -> Vec<&T> {
            values
                .iter()
                .enumerate()
                .filter(|(i, _)| mask & (1 << i) != 0)
                .map(|(_, value)| value)
                .collect()
        }
        let live = ["a", "b", "c"];
        let mut candidates = Vec::new();
        for from in live {
            for to in ["a", "b", "c", "done"] {
                if from != to {
                    candidates.push(json!({"id":format!("{from}_{to}"),"from":[from],"to":to}));
                }
            }
        }
        norn_testkit::finite::check_property(0..512, |mask| {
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
        });
    }
}
