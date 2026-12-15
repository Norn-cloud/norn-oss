//! Declarative `norn-datalog` + soundness laws for page and catalog statecharts (UI-MACHINE-1).

mod support;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::OnceLock;

use norn_checker::soundness::{self, Completion, Ending, Net, NetEdge};
use norn_checker::{Diagnostic, DiagnosticSeverity};
use norn_expr::Type;
use norn_ir::{
    ArtifactEnvelope, WidgetCallOutcome, WidgetComponent, WidgetControlInput, WidgetMachine,
    WidgetMachineCall, WidgetMachineEffect, WidgetMachineEvent, WidgetMachineEventSource,
    WidgetMachineState, WidgetMachineTransition, WidgetNode, WidgetPage, WidgetRefusalCategory,
    WidgetStateRole, WidgetUx, WidgetValueType,
};

use support::{
    check_call, check_fields, check_transition_exprs, check_unique, is_failure,
    is_outcome_possible, matched_outcomes, outcome_name, show_outcome, subscribed,
};
pub(crate) use support::{field_type, machine_env};

use crate::ui_ontology::datalog::{
    CompiledProgram, FactBag, eval, has_str, parse_program, pointer_diag,
};

const DUPLICATE_ID: &str = "widget.machine.duplicate_id";
const UNKNOWN_REFERENCE: &str = "widget.machine.unknown_reference";
const INVALID_EVENT: &str = "widget.machine.invalid_event";
const INVALID_FIELD: &str = "widget.machine.invalid_field";
const INVALID_EXPRESSION: &str = "widget.machine.invalid_expression";
const INITIAL_NOT_IDLE: &str = "widget.machine.initial_not_idle";
const UNREACHABLE_STATE: &str = "widget.machine.unreachable_state";
const ABSORBING_STATE: &str = "widget.machine.absorbing_state";
const TRAP_REGION: &str = "widget.machine.trap_region";
const COMPLETION_UNKNOWN: &str = "widget.machine.completion_unknown";
const TERMINAL_HAS_TRANSITION: &str = "widget.machine.terminal_has_transition";
const PENDING_WITHOUT_AWAIT: &str = "widget.machine.pending_without_await";
const PENDING_WITHOUT_DEADLINE: &str = "widget.machine.pending_without_deadline";
const AWAIT_OUTSIDE_PENDING: &str = "widget.machine.await_outside_pending";
const OUTCOME_OUTSIDE_PENDING: &str = "widget.machine.outcome_outside_pending";
const OUTCOME_IMPOSSIBLE: &str = "widget.machine.outcome_impossible";
const PENDING_OUTCOME_UNCOVERED: &str = "widget.machine.pending_outcome_uncovered";
const PENDING_ABANDONED: &str = "widget.machine.pending_abandoned";
const START_WITHOUT_PENDING: &str = "widget.machine.start_without_pending";
const PENDING_ENTERED_WITHOUT_START: &str = "widget.machine.pending_entered_without_start";
const CANCEL_OUTSIDE_PENDING: &str = "widget.machine.cancel_outside_pending";
const ERROR_WITHOUT_RECOVERY: &str = "widget.machine.error_without_recovery";
const INPUT_FREE_CYCLE: &str = "widget.machine.input_free_cycle";
const NONDETERMINISTIC: &str = "widget.machine.nondeterministic";
const CONTROL_WITHOUT_EVENT: &str = "widget.machine.control_without_event";
const COMPONENT_GUARD_OUTSIDE_CATALOG: &str = "widget.machine.component_guard_outside_catalog";
const OUTCOME_CODE_UNDECLARED: &str = "widget.machine.outcome_code_undeclared";
const FAILURE_WITHOUT_RETRY_OR_CLOSE: &str = "widget.machine.failure_without_retry_or_close";

/// Every code these laws can emit.
pub const CODES: [&str; 28] = [
    DUPLICATE_ID,
    UNKNOWN_REFERENCE,
    INVALID_EVENT,
    INVALID_FIELD,
    INVALID_EXPRESSION,
    INITIAL_NOT_IDLE,
    UNREACHABLE_STATE,
    ABSORBING_STATE,
    TRAP_REGION,
    COMPLETION_UNKNOWN,
    TERMINAL_HAS_TRANSITION,
    PENDING_WITHOUT_AWAIT,
    PENDING_WITHOUT_DEADLINE,
    AWAIT_OUTSIDE_PENDING,
    OUTCOME_OUTSIDE_PENDING,
    OUTCOME_IMPOSSIBLE,
    PENDING_OUTCOME_UNCOVERED,
    PENDING_ABANDONED,
    START_WITHOUT_PENDING,
    PENDING_ENTERED_WITHOUT_START,
    CANCEL_OUTSIDE_PENDING,
    ERROR_WITHOUT_RECOVERY,
    INPUT_FREE_CYCLE,
    NONDETERMINISTIC,
    CONTROL_WITHOUT_EVENT,
    COMPONENT_GUARD_OUTSIDE_CATALOG,
    OUTCOME_CODE_UNDECLARED,
    FAILURE_WITHOUT_RETRY_OR_CLOSE,
];

const ALL_OUTCOMES: [&str; 16] = [
    "accepted",
    "refused:visibility",
    "refused:permission",
    "refused:precondition",
    "refused:conflict",
    "refused:invalid",
    "refused:limit",
    "refused:internal",
    "pending_approval",
    "answer_moved",
    "network_failure",
    "not_served",
    "stale",
    "subscription_refused",
    "timeout",
    "cancelled",
];

const BASE_OUTCOMES: [&str; 11] = [
    "accepted",
    "refused:visibility",
    "refused:permission",
    "refused:precondition",
    "refused:conflict",
    "refused:invalid",
    "refused:limit",
    "refused:internal",
    "network_failure",
    "not_served",
    "timeout",
];

const RULES: &str = "
err_control_no_event(N) :- control_node(N), !user_event_node(N).
err_cancelled_impossible(I, S) :- cancelled_tr(I, S), !cancellable(S).
pending_requires(S, O) :- pending_state(S), base_outcome(O).
pending_requires(S, 'pending_approval') :- pending_kind(S, 'call').
pending_requires(S, 'answer_moved') :- pending_kind(S, 'read').
pending_requires(S, 'stale') :- pending_live(S).
pending_requires(S, 'subscription_refused') :- pending_live(S).
pending_requires(S, 'cancelled') :- cancellable(S).
err_uncovered(S, O) :- pending_requires(S, O), !state_covers(S, O).
err_error_no_recovery(S) :- error_completes(S), !recovers(S).
err_failure_no_recovery(S, I) :- failure_target(S, I), !error_or_terminal(S), !recovers(S).
";

fn compiled_program() -> Option<&'static CompiledProgram> {
    static PROGRAM: OnceLock<Option<CompiledProgram>> = OnceLock::new();
    PROGRAM.get_or_init(|| parse_program(RULES)).as_ref()
}

/// Action binding id to the error codes its action declares (`ActionUiEffect::Error`).
pub(crate) type DeclaredCodes = BTreeMap<String, BTreeSet<String>>;

/// The field record and the event payload an expression sees.
pub(crate) type Env<'e> = (&'e BTreeMap<String, Type>, &'e BTreeMap<String, Type>);

type OutcomeValue = (WidgetCallOutcome, Option<WidgetRefusalCategory>);
type CoveredMap<'m> = BTreeMap<&'m str, BTreeMap<OutcomeValue, Vec<(usize, bool)>>>;
type HeldMap<'m> = BTreeMap<&'m str, Vec<&'m [String]>>;
type Finding = (&'static str, String, String);

enum MachineScope<'m> {
    Page(&'m WidgetPage, HeldMap<'m>),
    Catalog,
}

struct CheckCtx<'m> {
    ux: &'m WidgetUx,
    codes: Option<&'m DeclaredCodes>,
    is_catalog: bool,
    machine: &'m WidgetMachine,
    held: HeldMap<'m>,
    base: &'m str,
    page: Option<&'m WidgetPage>,
    binding_owner: Option<&'m WidgetUx>,
    states: BTreeMap<&'m str, &'m WidgetMachineState>,
    events: BTreeMap<&'m str, &'m WidgetMachineEvent>,
    facts: FactBag,
    findings: Vec<Finding>,
}

/// Check the declared machine of every page and catalog entry in one widget's UX contract.
#[must_use]
pub(crate) fn check_with_codes(
    owner: &ArtifactEnvelope,
    ux: &WidgetUx,
    codes: Option<&DeclaredCodes>,
) -> Vec<Diagnostic> {
    let mut findings = Vec::new();
    for (i, page) in ux.pages.iter().enumerate() {
        if let Some(m) = &page.machine {
            let mut held = BTreeMap::new();
            collect_held(&page.root, &[], &mut held);
            let base = format!("/payload/ux/pages/{i}/machine");
            findings.extend(
                CheckCtx::new(ux, codes, MachineScope::Page(page, held), m, &base, None).run(),
            );
        }
    }
    for (i, entry) in ux.catalog.iter().enumerate() {
        if let Some(m) = &entry.machine {
            let base = format!("/payload/ux/catalog/{i}/machine");
            findings.extend(CheckCtx::new(ux, codes, MachineScope::Catalog, m, &base, None).run());
        }
    }
    to_diagnostics(owner, findings)
}

/// Check only the declared machines of catalog entries in `entry_ids`.
#[must_use]
pub(crate) fn check_catalog_entries(
    owner: &ArtifactEnvelope,
    ux: &WidgetUx,
    entry_ids: &BTreeSet<String>,
) -> Vec<Diagnostic> {
    let mut findings = Vec::new();
    for (i, entry) in ux.catalog.iter().enumerate() {
        if has_str(entry_ids, &entry.entry_id)
            && let Some(m) = &entry.machine
        {
            let base = format!("/payload/ux/catalog/{i}/machine");
            findings
                .extend(CheckCtx::new(ux, None, MachineScope::Catalog, m, &base, Some(ux)).run());
        }
    }
    to_diagnostics(owner, findings)
}

fn to_diagnostics(owner: &ArtifactEnvelope, findings: Vec<Finding>) -> Vec<Diagnostic> {
    findings
        .into_iter()
        .map(|(code, ptr, msg)| {
            let sev = if code == COMPLETION_UNKNOWN {
                DiagnosticSeverity::Info
            } else {
                DiagnosticSeverity::Error
            };
            pointer_diag(Some(owner.artifact_id.clone()), sev, code, &ptr, msg)
        })
        .collect()
}

/// Lower a page machine to a soundness [`Net`].
pub(crate) fn page_net(machine: &WidgetMachine) -> Net {
    let mut sidx = BTreeMap::new();
    for (i, s) in machine.states.iter().enumerate() {
        sidx.entry(s.state_id.as_str()).or_insert(i);
    }
    let mut eidx = BTreeMap::new();
    for e in &machine.events {
        eidx.entry(e.event_id.as_str()).or_insert(e);
    }
    let edges = machine
        .transitions
        .iter()
        .enumerate()
        .filter_map(|(label, tr)| {
            let from = *sidx.get(tr.from.as_str())?;
            let to = *sidx.get(tr.target.as_str())?;
            let ev = *eidx.get(tr.on.as_str())?;
            if machine.states.get(from)?.role == WidgetStateRole::Terminal {
                return None;
            }
            let input = !matches!(ev.source, WidgetMachineEventSource::Timer { .. });
            let coded = matches!(
                &ev.source,
                WidgetMachineEventSource::Outcome { code: Some(_), .. }
            );
            Some(
                if tr.guard.is_some() || tr.component_guard.is_some() || coded {
                    NetEdge::guarded(from, to, label, input)
                } else {
                    NetEdge::unguarded(from, to, label, input)
                },
            )
        })
        .collect();
    Net {
        states: machine.states.len(),
        initial: sidx
            .get(machine.initial_state_id.as_str())
            .copied()
            .into_iter()
            .collect(),
        endings: machine
            .states
            .iter()
            .map(|s| match s.role {
                WidgetStateRole::Idle => Some(Ending::Resting),
                WidgetStateRole::Terminal => Some(Ending::Good),
                WidgetStateRole::Pending | WidgetStateRole::Error => None,
            })
            .collect(),
        edges,
    }
}

fn collect_held<'n>(node: &'n WidgetNode, above: &[&'n [String]], out: &mut HeldMap<'n>) {
    let mut lists = above.to_vec();
    if let WidgetComponent::Catalog { held_in, .. } = &node.component
        && (!held_in.is_empty()
            || crate::ui_sdk::primitive_of(node)
                .is_some_and(|(_, p)| !p.dismiss_attempts.is_empty()))
    {
        lists.push(held_in);
    }
    for child in &node.children {
        collect_held(child, &lists, out);
    }
    out.insert(node.node_id.as_str(), lists);
}

fn collect_nodes<'n>(node: &'n WidgetNode, out: &mut BTreeMap<&'n str, &'n WidgetComponent>) {
    out.insert(node.node_id.as_str(), &node.component);
    for child in &node.children {
        collect_nodes(child, out);
    }
}

struct TransAccum<'m> {
    held_out: BTreeSet<usize>,
    unguarded: BTreeMap<(&'m str, &'m str), Vec<usize>>,
    refusal_coded: BTreeMap<(&'m str, &'m str), Vec<usize>>,
    covered: CoveredMap<'m>,
    failures: BTreeMap<&'m str, usize>,
}

impl<'m> CheckCtx<'m> {
    fn new(
        ux: &'m WidgetUx,
        codes: Option<&'m DeclaredCodes>,
        scope: MachineScope<'m>,
        machine: &'m WidgetMachine,
        base: &'m str,
        binding_owner: Option<&'m WidgetUx>,
    ) -> Self {
        let (is_catalog, page, held) = match scope {
            MachineScope::Page(p, h) => (false, Some(p), h),
            MachineScope::Catalog => (true, None, BTreeMap::new()),
        };
        let mut states = BTreeMap::new();
        for s in &machine.states {
            states.entry(s.state_id.as_str()).or_insert(s);
        }
        let mut events = BTreeMap::new();
        for e in &machine.events {
            events.entry(e.event_id.as_str()).or_insert(e);
        }
        let mut facts = FactBag::default();
        for o in BASE_OUTCOMES {
            facts.add("base_outcome", [o]);
        }
        Self {
            ux,
            codes,
            is_catalog,
            machine,
            held,
            base,
            page,
            binding_owner,
            states,
            events,
            facts,
            findings: Vec::new(),
        }
    }

    fn run(mut self) -> Vec<Finding> {
        self.check_decls();
        self.check_events();
        self.check_states();
        let acc = self.check_transitions();
        self.check_nondet(&acc);
        let state_pos = self.check_soundness(&acc.held_out);
        self.eval_rules(&state_pos);
        self.findings
    }

    fn check_decls(&mut self) {
        let m = self.machine;
        check_unique(
            m.fields.iter().map(|f| f.field_id.as_str()),
            self.base,
            "fields",
            "fieldId",
            &mut self.findings,
        );
        check_unique(
            m.events.iter().map(|e| e.event_id.as_str()),
            self.base,
            "events",
            "eventId",
            &mut self.findings,
        );
        check_unique(
            m.states.iter().map(|s| s.state_id.as_str()),
            self.base,
            "states",
            "stateId",
            &mut self.findings,
        );
        check_unique(
            m.transitions.iter().map(|t| t.transition_id.as_str()),
            self.base,
            "transitions",
            "transitionId",
            &mut self.findings,
        );
        check_fields(&m.fields, self.base, "fields", false, &mut self.findings);
        match self.states.get(m.initial_state_id.as_str()) {
            None => self.findings.push((
                UNKNOWN_REFERENCE,
                format!("{}/initialStateId", self.base),
                format!("initial state `{}` is not declared", m.initial_state_id),
            )),
            Some(s) if s.role != WidgetStateRole::Idle => self.findings.push((
                INITIAL_NOT_IDLE,
                format!("{}/initialStateId", self.base),
                format!(
                    "initial state `{}` must have the idle role",
                    m.initial_state_id
                ),
            )),
            Some(_) => {}
        }
    }

    fn check_events(&mut self) {
        let mut nodes = BTreeMap::new();
        if let Some(p) = self.page {
            collect_nodes(&p.root, &mut nodes);
            for (nid, comp) in &nodes {
                self.facts.add_if(
                    matches!(comp, WidgetComponent::Control { .. }),
                    "control_node",
                    [*nid],
                );
            }
        }
        for (i, ev) in self.machine.events.iter().enumerate() {
            let ptr = format!("{}/events/{i}", self.base);
            let carries = self.check_event_source(ev, &nodes, &ptr);
            if !carries && !ev.payload.is_empty() {
                self.findings.push((
                    INVALID_EVENT,
                    format!("{ptr}/payload"),
                    "only user and subscription events declare a payload".to_owned(),
                ));
            }
            check_fields(
                &ev.payload,
                self.base,
                &format!("events/{i}/payload"),
                true,
                &mut self.findings,
            );
        }
    }

    fn check_event_source(
        &mut self,
        ev: &WidgetMachineEvent,
        nodes: &BTreeMap<&str, &WidgetComponent>,
        ptr: &str,
    ) -> bool {
        match &ev.source {
            WidgetMachineEventSource::User { node_id, .. } => {
                match nodes.get(node_id.as_str()) {
                    None if self.page.is_none() => {}
                    None => self.findings.push((
                        UNKNOWN_REFERENCE,
                        format!("{ptr}/source/nodeId"),
                        format!("node `{node_id}` is not in this page's tree"),
                    )),
                    Some(WidgetComponent::Control { input, .. }) => {
                        self.facts.add("user_event_node", [node_id.as_str()]);
                        let has_val = ev.payload.iter().any(|m| {
                            m.field_id == "value"
                                && m.value_type == WidgetValueType::Text
                                && m.required
                        });
                        if *input != WidgetControlInput::Trigger && !has_val {
                            self.findings.push((
                                INVALID_EVENT,
                                format!("{ptr}/payload"),
                                format!("an event from the choice or text control `{node_id}` declares the required text payload member `value`"),
                            ));
                        }
                    }
                    Some(_) => {}
                }
                true
            }
            WidgetMachineEventSource::Subscription { binding_id } => {
                if !self
                    .ux
                    .data_bindings
                    .iter()
                    .any(|b| &b.binding_id == binding_id)
                {
                    self.findings.push((
                        UNKNOWN_REFERENCE,
                        format!("{ptr}/source/bindingId"),
                        format!("data binding `{binding_id}` is not declared"),
                    ));
                }
                true
            }
            WidgetMachineEventSource::Timer { after_ms } => {
                if after_ms.0 == 0 {
                    self.findings.push((
                        INVALID_EVENT,
                        format!("{ptr}/source/afterMs"),
                        "a timer must wait a positive number of milliseconds".to_owned(),
                    ));
                }
                false
            }
            WidgetMachineEventSource::Outcome {
                outcome,
                category,
                code,
            } => {
                for (member, present) in
                    [("category", category.is_some()), ("code", code.is_some())]
                {
                    if present && *outcome != WidgetCallOutcome::Refused {
                        self.findings.push((
                            INVALID_EVENT,
                            format!("{ptr}/source/{member}"),
                            format!("only a refused outcome has a {member}"),
                        ));
                    }
                }
                false
            }
            WidgetMachineEventSource::PageOpened => false,
        }
    }

    fn check_states(&mut self) {
        for (i, st) in self.machine.states.iter().enumerate() {
            let ptr = format!("{}/states/{i}", self.base);
            self.facts.add_if(
                matches!(st.role, WidgetStateRole::Error | WidgetStateRole::Terminal),
                "error_or_terminal",
                [st.state_id.as_str()],
            );
            if st.role == WidgetStateRole::Pending {
                match &st.awaits {
                    None => self.findings.push((
                        PENDING_WITHOUT_AWAIT,
                        ptr.clone(),
                        format!(
                            "pending state `{}` does not name the call it awaits",
                            st.state_id
                        ),
                    )),
                    Some(call) => {
                        check_call(
                            self.binding_owner,
                            call,
                            &format!("{ptr}/awaits"),
                            &mut self.findings,
                        );
                        self.facts.add("pending_state", [st.state_id.as_str()]);
                        let ck = match call {
                            WidgetMachineCall::Action { .. }
                            | WidgetMachineCall::Operation { .. } => "call",
                            WidgetMachineCall::Read { .. } => "read",
                        };
                        self.facts.add("pending_kind", [st.state_id.as_str(), ck]);
                        self.facts.add_if(
                            subscribed(self.machine, call),
                            "pending_live",
                            [st.state_id.as_str()],
                        );
                    }
                }
                if st.deadline_ms.is_none_or(|d| d.0 == 0) {
                    self.findings.push((
                        PENDING_WITHOUT_DEADLINE,
                        ptr,
                        format!("pending state `{}` needs a positive deadline", st.state_id),
                    ));
                }
            } else if st.awaits.is_some() || st.deadline_ms.is_some() {
                self.findings.push((
                    AWAIT_OUTSIDE_PENDING,
                    ptr,
                    format!(
                        "only a pending state awaits a call; `{}` is not pending",
                        st.state_id
                    ),
                ));
            }
        }
    }

    fn check_transitions(&mut self) -> TransAccum<'m> {
        let field_types: BTreeMap<String, Type> = self
            .machine
            .fields
            .iter()
            .map(|f| (f.field_id.clone(), field_type(f)))
            .collect();
        let mut acc = TransAccum {
            held_out: BTreeSet::new(),
            unguarded: BTreeMap::new(),
            refusal_coded: BTreeMap::new(),
            covered: BTreeMap::new(),
            failures: BTreeMap::new(),
        };
        for (i, tr) in self.machine.transitions.iter().enumerate() {
            self.check_one_transition(i, tr, &field_types, &mut acc);
        }
        for (state, idx) in &acc.failures {
            let s = idx.to_string();
            self.facts.add("failure_target", [*state, s.as_str()]);
        }
        acc
    }

    fn check_one_transition(
        &mut self,
        index: usize,
        tr: &'m WidgetMachineTransition,
        field_types: &BTreeMap<String, Type>,
        acc: &mut TransAccum<'m>,
    ) {
        let ptr = format!("{}/transitions/{index}", self.base);
        let (fs, ts, ev) = (
            self.states.get(tr.from.as_str()).copied(),
            self.states.get(tr.target.as_str()).copied(),
            self.events.get(tr.on.as_str()).copied(),
        );
        for (member, id, known) in [
            ("from", &tr.from, fs.is_some()),
            ("target", &tr.target, ts.is_some()),
            ("on", &tr.on, ev.is_some()),
        ] {
            if !known {
                self.findings.push((
                    UNKNOWN_REFERENCE,
                    format!("{ptr}/{member}"),
                    format!("`{id}` is not declared"),
                ));
            }
        }
        if tr.component_guard.is_some() && !self.is_catalog {
            self.findings.push((
                COMPONENT_GUARD_OUTSIDE_CATALOG,
                format!("{ptr}/componentGuard"),
                "a page machine's guards are ZEN expressions; only a catalog entry's machine leaves a guard to its component".to_owned(),
            ));
        }
        check_transition_exprs(
            self.ux,
            self.binding_owner,
            tr,
            ev,
            field_types,
            &ptr,
            &mut self.findings,
        );
        let (Some(fs), Some(ts), Some(ev)) = (fs, ts, ev) else {
            return;
        };
        let (from, target) = (fs.state_id.as_str(), ts.state_id.as_str());
        if fs.role == WidgetStateRole::Terminal {
            self.findings.push((
                TERMINAL_HAS_TRANSITION,
                format!("{ptr}/from"),
                format!("terminal state `{from}` cannot be left"),
            ));
            return;
        }
        let unguarded = tr.guard.is_none() && tr.component_guard.is_none();
        if let WidgetMachineEventSource::User { node_id, .. } = &ev.source {
            if self
                .held
                .get(node_id.as_str())
                .is_some_and(|lists| lists.iter().any(|st| !st.iter().any(|s| s == from)))
            {
                acc.held_out.insert(index);
                self.findings.push((
                    INVALID_EVENT,
                    format!("{ptr}/from"),
                    format!("`{}` comes from node `{node_id}`, which is not drawn in `{from}` (it or a node above it is held in other states): no person can raise it there", ev.event_id),
                ));
            } else if unguarded && from != target && ts.role != WidgetStateRole::Error {
                self.facts.add("recovers", [from]);
            }
        } else if matches!(ev.source, WidgetMachineEventSource::PageOpened)
            && from != self.machine.initial_state_id
        {
            self.findings.push((
                INVALID_EVENT,
                format!("{ptr}/on"),
                "page_opened fires once, in the initial state".to_owned(),
            ));
        }
        let is_outcome = self.check_transition_outcome(index, &ptr, (fs, ts, ev), unguarded, acc);
        self.check_transition_effects(&ptr, tr, (fs, ts, ev), is_outcome);
    }

    fn check_transition_outcome(
        &mut self,
        index: usize,
        ptr: &str,
        (fs, ts, ev): (
            &'m WidgetMachineState,
            &'m WidgetMachineState,
            &'m WidgetMachineEvent,
        ),
        unguarded: bool,
        acc: &mut TransAccum<'m>,
    ) -> bool {
        let (from, target) = (fs.state_id.as_str(), ts.state_id.as_str());
        let WidgetMachineEventSource::Outcome {
            outcome,
            category,
            code,
        } = &ev.source
        else {
            if unguarded {
                acc.unguarded
                    .entry((from, ev.event_id.as_str()))
                    .or_default()
                    .push(index);
            }
            return false;
        };
        if is_failure(*outcome) && ts.role != WidgetStateRole::Pending {
            acc.failures.entry(target).or_insert(index);
        }
        match (fs.role, &fs.awaits) {
            (WidgetStateRole::Pending, Some(call)) => {
                if *outcome == WidgetCallOutcome::Cancelled {
                    let s = index.to_string();
                    self.facts.add("cancelled_tr", [s.as_str(), from]);
                }
                let matched = matched_outcomes(*outcome, *category);
                if matched
                    .iter()
                    .all(|v| !is_outcome_possible(self.machine, call, *v))
                {
                    self.findings.push((
                        OUTCOME_IMPOSSIBLE,
                        format!("{ptr}/on"),
                        format!(
                            "the call `{from}` awaits cannot end `{}`",
                            outcome_name(*outcome)
                        ),
                    ));
                } else if let Some(code) = code.as_deref() {
                    if let Some(declared) = self.codes {
                        let ok = matches!(call, WidgetMachineCall::Action { binding_id } if declared.get(binding_id).is_some_and(|s| has_str(s, code)));
                        if !ok {
                            self.findings.push((OUTCOME_CODE_UNDECLARED, format!("{ptr}/on"), format!("the call `{from}` awaits cannot refuse with `{code}`: handle a code only when the bound action declares it")));
                        }
                    }
                    if unguarded {
                        acc.refusal_coded
                            .entry((from, code))
                            .or_default()
                            .push(index);
                    }
                } else if unguarded {
                    let slot = acc.covered.entry(from).or_default();
                    for val in matched {
                        self.facts
                            .add("state_covers", [from, show_outcome(val).as_str()]);
                        slot.entry(val)
                            .or_default()
                            .push((index, category.is_some()));
                    }
                }
            }
            (WidgetStateRole::Pending, None) => {}
            (WidgetStateRole::Idle | WidgetStateRole::Error | WidgetStateRole::Terminal, _) => {
                self.findings.push((OUTCOME_OUTSIDE_PENDING, format!("{ptr}/on"), format!("outcome event `{}` can only fire in a pending state; `{from}` is not pending", ev.event_id)));
            }
        }
        true
    }

    fn check_transition_effects(
        &mut self,
        ptr: &str,
        tr: &WidgetMachineTransition,
        (fs, ts, ev): (
            &WidgetMachineState,
            &WidgetMachineState,
            &WidgetMachineEvent,
        ),
        is_outcome: bool,
    ) {
        let (from, target) = (fs.state_id.as_str(), ts.state_id.as_str());
        if fs.role == WidgetStateRole::Pending && !is_outcome && from != target {
            self.findings.push((PENDING_ABANDONED, ptr.to_owned(), format!("leaving pending state `{from}` on `{}` abandons the call in flight; cancel it and handle the outcome", ev.event_id)));
        }
        let starts: Vec<&WidgetMachineCall> = tr
            .effects
            .iter()
            .filter_map(|e| match e {
                WidgetMachineEffect::Start { call, .. } => Some(call),
                WidgetMachineEffect::Cancel | WidgetMachineEffect::Navigate { .. } => None,
            })
            .collect();
        if ts.role == WidgetStateRole::Pending && (from != target || is_outcome) {
            if !matches!((starts.as_slice(), &ts.awaits), ([s], Some(a)) if *s == a) {
                self.findings.push((
                    PENDING_ENTERED_WITHOUT_START,
                    format!("{ptr}/effects"),
                    format!(
                        "entering pending state `{target}` must start exactly the call it awaits"
                    ),
                ));
            }
        } else if !starts.is_empty() {
            let msg = if ts.role == WidgetStateRole::Pending {
                format!("pending state `{target}` already has its call in flight")
            } else {
                format!("a started call must be awaited, but `{target}` is not pending")
            };
            self.findings
                .push((START_WITHOUT_PENDING, format!("{ptr}/effects"), msg));
        }
        if tr
            .effects
            .iter()
            .any(|e| matches!(e, WidgetMachineEffect::Cancel))
        {
            if fs.role == WidgetStateRole::Pending && from == target && !is_outcome {
                self.facts.add("cancellable", [from]);
            } else {
                self.findings.push((CANCEL_OUTSIDE_PENDING, format!("{ptr}/effects"), "cancel requests the end of the call in flight: it fires in a pending state, stays there, and the outcome follows".to_owned()));
            }
        }
    }

    fn check_nondet(&mut self, acc: &TransAccum<'m>) {
        for ((from, ev), idxs) in &acc.unguarded {
            if let Some(s) = idxs.get(1) {
                self.findings.push((
                    NONDETERMINISTIC,
                    format!("{}/transitions/{s}", self.base),
                    format!(
                        "state `{from}` has {} unguarded transitions on `{ev}`",
                        idxs.len()
                    ),
                ));
            }
        }
        for ((from, code), idxs) in &acc.refusal_coded {
            if let Some(s) = idxs.get(1) {
                self.findings.push((
                    NONDETERMINISTIC,
                    format!("{}/transitions/{s}", self.base),
                    format!(
                        "state `{from}` has {} unguarded transitions on refusal code `{code}`",
                        idxs.len()
                    ),
                ));
            }
        }
        for (from, values) in &acc.covered {
            for (val, entries) in values {
                let spec = entries.iter().any(|(_, s)| *s);
                let idxs: Vec<usize> = entries
                    .iter()
                    .filter(|(_, s)| *s == spec)
                    .map(|(i, _)| *i)
                    .collect();
                if let Some(s) = idxs.get(1) {
                    self.findings.push((
                        NONDETERMINISTIC,
                        format!("{}/transitions/{s}", self.base),
                        format!(
                            "state `{from}` has {} unguarded transitions on outcome `{}`",
                            idxs.len(),
                            show_outcome(*val)
                        ),
                    ));
                }
            }
        }
    }

    fn check_soundness(&mut self, held_out: &BTreeSet<usize>) -> BTreeMap<&'m str, usize> {
        let mut net = page_net(self.machine);
        net.edges
            .retain(|e| !BTreeSet::contains(held_out, &e.label));
        let verdict = soundness::analyse(&net);
        let seeded = !net.initial.is_empty();
        let cycles = soundness::input_free_cycles(&net);
        let mut pos = BTreeMap::new();
        for (i, st) in self.machine.states.iter().enumerate() {
            let id = st.state_id.as_str();
            pos.entry(id).or_insert(i);
            let ptr = format!("{}/states/{i}", self.base);
            let Some(found) = verdict.states.get(i) else {
                continue;
            };
            if seeded && !found.is_reachable() {
                self.findings.push((
                    UNREACHABLE_STATE,
                    ptr.clone(),
                    format!("state `{id}` is unreachable from the initial state"),
                ));
            }
            if cycles.get(i).copied().unwrap_or(false) {
                self.findings.push((
                    INPUT_FREE_CYCLE,
                    ptr.clone(),
                    format!("state `{id}` is on a cycle that runs on timers alone"),
                ));
            }
            if st.role == WidgetStateRole::Terminal {
                continue;
            }
            if found.is_deadlock() {
                self.findings.push((
                    ABSORBING_STATE,
                    ptr,
                    format!("non-terminal state `{id}` has no exit"),
                ));
                continue;
            }
            match found.completion {
                Completion::None => self.findings.push((TRAP_REGION, ptr, format!("no idle or terminal state is reachable from `{id}`"))),
                Completion::Unknown => self.findings.push((COMPLETION_UNKNOWN, ptr, format!("an idle or terminal state is reachable from `{id}` only through guarded transitions"))),
                Completion::Must if st.role == WidgetStateRole::Error => self.facts.add("error_completes", [id]),
                Completion::Must => {}
            }
        }
        pos
    }

    fn eval_rules(&mut self, state_pos: &BTreeMap<&str, usize>) {
        let Some(res) = compiled_program().and_then(|p| eval(p, &self.facts).ok()) else {
            return;
        };
        for row in res.tuples("err_control_no_event") {
            if let [node] = row.as_slice() {
                self.findings.push((
                    CONTROL_WITHOUT_EVENT,
                    format!("{}/events", self.base),
                    format!(
                        "control `{}` raises no event of this page's machine",
                        res.text(node)
                    ),
                ));
            }
        }
        for row in res.tuples("err_cancelled_impossible") {
            if let [idx, from] = row.as_slice() {
                self.findings.push((
                    OUTCOME_IMPOSSIBLE,
                    format!("{}/transitions/{}/on", self.base, res.text(idx)),
                    format!(
                        "the call `{}` awaits cannot end `cancelled`",
                        res.text(from)
                    ),
                ));
            }
        }
        let uncovered = res.map2("err_uncovered");
        for (i, st) in self.machine.states.iter().enumerate() {
            if let Some(mset) = uncovered.get(st.state_id.as_str()) {
                let missing: Vec<&str> = ALL_OUTCOMES
                    .into_iter()
                    .filter(|o| has_str(mset, o))
                    .collect();
                if !missing.is_empty() {
                    self.findings.push((
                        PENDING_OUTCOME_UNCOVERED,
                        format!("{}/states/{i}", self.base),
                        format!(
                            "pending state `{}` has no unguarded transition for: {}",
                            st.state_id,
                            missing.join(", ")
                        ),
                    ));
                }
            }
        }
        for row in res.tuples("err_error_no_recovery") {
            if let [st] = row.as_slice() {
                let id = res.text(st);
                if let Some(&i) = state_pos.get(id.as_str()) {
                    self.findings.push((ERROR_WITHOUT_RECOVERY, format!("{}/states/{i}", self.base), format!("error state `{id}` offers no Retry or Close: no unguarded transition a person drives (a timer alone is no recovery)")));
                }
            }
        }
        for row in res.tuples("err_failure_no_recovery") {
            if let [st, idx] = row.as_slice() {
                self.findings.push((FAILURE_WITHOUT_RETRY_OR_CLOSE, format!("{}/transitions/{}/target", self.base, res.text(idx)), format!("state `{}` follows a failed call but offers no Retry or Close: give it an unguarded transition a person drives", res.text(st))));
            }
        }
    }
}
