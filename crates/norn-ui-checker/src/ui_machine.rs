//! Compact statechart reachability, outcome coverage, determinism, Core v2
//! transition expression checking, and backend lifecycle composition pass.

use std::collections::{BTreeMap, BTreeSet};

use norn_checker::entity_instance::EffectiveCatalog;
use norn_checker::lifecycle_soundness;
use norn_checker::lifecycles::Machine;
use norn_checker::soundness::compose::{self, Sync};
use norn_checker::soundness::{self, Completion, Ending, Net, NetEdge};
use norn_checker::{Diagnostic, DiagnosticCode, DiagnosticRemediation, DiagnosticSeverity, Span};
use norn_expr::{EnvOptions, Type, ZenTypeEnv};
use norn_ir::{
    ArtifactEnvelope, TimezonePolicy, WidgetCallOutcome, WidgetComponent, WidgetMachine,
    WidgetMachineCall, WidgetMachineEffect, WidgetMachineEvent, WidgetMachineEventSource,
    WidgetMachineLifecycle, WidgetMachineState, WidgetNode, WidgetPage, WidgetRefusalCategory,
    WidgetStateRole, WidgetUx, WidgetValueType,
};

mod c {
    pub(super) const UNKNOWN_REF: &str = "widget.machine.unknown_reference";
    pub(super) const COMP_GUARD: &str = "widget.machine.component_guard_outside_catalog";
    pub(super) const INVALID_EV: &str = "widget.machine.invalid_event";
    pub(super) const IMPOSSIBLE: &str = "widget.machine.outcome_impossible";
    pub(super) const UNDECLARED_CODE: &str = "widget.machine.outcome_code_undeclared";
    pub(super) const NO_START: &str = "widget.machine.pending_entered_without_start";
    pub(super) const NO_PENDING: &str = "widget.machine.start_without_pending";
    pub(super) const BAD_CANCEL: &str = "widget.machine.cancel_outside_pending";
    pub(super) const NONDET: &str = "widget.machine.nondeterministic";
    pub(super) const UNCOVERED: &str = "widget.machine.pending_outcome_uncovered";
    pub(super) const UNREACHABLE: &str = "widget.machine.unreachable_state";
    pub(super) const FREE_CYCLE: &str = "widget.machine.input_free_cycle";
    pub(super) const ABSORBING: &str = "widget.machine.absorbing_state";
    pub(super) const TRAP: &str = "widget.machine.trap_region";
    pub(super) const COMP_UNK: &str = "widget.machine.completion_unknown";
    pub(super) const NO_RECOVER: &str = "widget.machine.error_without_recovery";
    pub(super) const FAIL_NO_RETRY: &str = "widget.machine.failure_without_retry_or_close";
    pub(super) const BAD_EXPR: &str = "widget.machine.invalid_expression";
    pub(super) const LC_UNKNOWN: &str = "widget.lifecycle.unknown_lifecycle";
    pub(super) const LC_REF: &str = "widget.lifecycle.unknown_reference";
    pub(super) const LC_SYNC: &str = "widget.lifecycle.sync_not_accepted";
    pub(super) const LC_ASSUME: &str = "widget.lifecycle.assumption_violated";
    pub(super) const LC_STUCK: &str = "widget.lifecycle.stuck";
    pub(super) const LC_UNK: &str = "widget.lifecycle.completion_unknown";
    pub(super) const LC_UNCOV: &str = "widget.lifecycle.uncovered_transition";
}

const REFUSAL_CATEGORIES: [WidgetRefusalCategory; 7] = [
    WidgetRefusalCategory::Visibility,
    WidgetRefusalCategory::Permission,
    WidgetRefusalCategory::Precondition,
    WidgetRefusalCategory::Conflict,
    WidgetRefusalCategory::Invalid,
    WidgetRefusalCategory::Limit,
    WidgetRefusalCategory::Internal,
];

/// Action binding id to the refusal codes declared by its v2 action contract.
pub(crate) type DeclaredCodes = BTreeMap<String, BTreeSet<String>>;
type OutcomeValue = (WidgetCallOutcome, Option<WidgetRefusalCategory>);
type EdgeIndex<'m> = BTreeMap<(&'m str, &'m str), Vec<usize>>;
type OutcomeCoverage<'m> = BTreeMap<&'m str, BTreeMap<OutcomeValue, Vec<(usize, bool)>>>;

#[derive(Default)]
struct Out(Vec<(&'static str, String, String, bool)>);

impl Out {
    fn err(&mut self, code: &'static str, ptr: impl Into<String>, msg: impl Into<String>) {
        self.0.push((code, ptr.into(), msg.into(), false));
    }
    fn sub(&mut self, code: &'static str, base: &str, suf: &str, msg: impl Into<String>) {
        self.err(code, format!("{base}/{suf}"), msg);
    }
    fn info(&mut self, code: &'static str, ptr: impl Into<String>, msg: impl Into<String>) {
        self.0.push((code, ptr.into(), msg.into(), true));
    }
    fn finish(self, owner: &ArtifactEnvelope) -> Vec<Diagnostic> {
        self.0
            .into_iter()
            .map(|(code, ptr, message, info)| Diagnostic {
                witness: None,
                code: DiagnosticCode::new(code),
                severity: if info {
                    DiagnosticSeverity::Info
                } else {
                    DiagnosticSeverity::Error
                },
                message,
                span: Some(Span::pointer(ptr)),
                artifact_id: Some(owner.artifact_id.clone()),
                remediation: norn_checker::RemediationHint::Suggested(
                    DiagnosticRemediation::FixDefinition,
                ),
            })
            .collect()
    }
}

/// Check every page and catalog statechart of `ux`.
#[must_use]
pub(crate) fn check(
    owner: &ArtifactEnvelope,
    ux: &WidgetUx,
    declared_codes: &DeclaredCodes,
    catalog: &EffectiveCatalog,
) -> Vec<Diagnostic> {
    let mut out = Out::default();
    let nav_items: BTreeSet<&str> = ux
        .navigation_items
        .iter()
        .map(|it| it.item_id.as_str())
        .collect();
    for (ix, page) in ux.pages.iter().enumerate() {
        let Some(mach) = &page.machine else { continue };
        let base = format!("/payload/ux/pages/{ix}/machine");
        let mut held = BTreeMap::new();
        collect_held(&page.root, &[], &mut held);
        check_machine(
            &nav_items,
            declared_codes,
            false,
            mach,
            Some(page),
            &held,
            &base,
            &mut out,
        );
        if let Some(lc) = &mach.lifecycle {
            check_lifecycle(mach, lc, catalog, &format!("{base}/lifecycle"), &mut out);
        }
    }
    for (ix, entry) in ux.catalog.iter().enumerate() {
        if let Some(mach) = &entry.machine {
            let base = format!("/payload/ux/catalog/{ix}/machine");
            check_machine(
                &nav_items,
                declared_codes,
                true,
                mach,
                None,
                &BTreeMap::new(),
                &base,
                &mut out,
            );
        }
    }
    out.finish(owner)
}

#[expect(
    clippy::too_many_arguments,
    clippy::too_many_lines,
    reason = "single-pass statechart reachability & coverage"
)]
fn check_machine<'m>(
    nav_items: &BTreeSet<&str>,
    declared_codes: &DeclaredCodes,
    in_catalog: bool,
    mach: &'m WidgetMachine,
    page: Option<&'m WidgetPage>,
    held: &BTreeMap<&'m str, Vec<&'m [String]>>,
    base: &str,
    out: &mut Out,
) {
    let states: BTreeMap<&'m str, &'m WidgetMachineState> = mach
        .states
        .iter()
        .map(|st| (st.state_id.as_str(), st))
        .collect();
    let events: BTreeMap<&'m str, &'m WidgetMachineEvent> = mach
        .events
        .iter()
        .map(|ev| (ev.event_id.as_str(), ev))
        .collect();
    let subscribed: BTreeSet<&'m str> = mach
        .events
        .iter()
        .filter_map(|ev| {
            if let WidgetMachineEventSource::Subscription { binding_id } = &ev.source {
                Some(binding_id.as_str())
            } else {
                None
            }
        })
        .collect();
    if !states.contains_key(mach.initial_state_id.as_str()) {
        out.sub(
            c::UNKNOWN_REF,
            base,
            "initialStateId",
            "initial state not declared",
        );
    }
    let mut nodes = BTreeSet::new();
    if let Some(pg) = page {
        collect_node_ids(&pg.root, &mut nodes);
    }
    for (ix, ev) in mach.events.iter().enumerate() {
        if let WidgetMachineEventSource::User { node_id, .. } = &ev.source
            && page.is_some()
            && !BTreeSet::contains(&nodes, node_id.as_str())
        {
            out.err(
                c::UNKNOWN_REF,
                format!("{base}/events/{ix}/source/nodeId"),
                "unknown page node",
            );
        }
    }
    let field_types: BTreeMap<String, Type> = mach
        .fields
        .iter()
        .map(|fl| (fl.field_id.clone(), value_type(fl.value_type, fl.required)))
        .collect();
    let (mut recovers, mut held_out, mut cancellable) =
        (BTreeSet::new(), BTreeSet::new(), BTreeSet::new());
    let (mut failures, mut cancelled_trs) = (BTreeMap::new(), Vec::new());
    let (mut unguarded, mut code_trs): (EdgeIndex<'m>, EdgeIndex<'m>) =
        (BTreeMap::new(), BTreeMap::new());
    let mut covered: OutcomeCoverage<'m> = BTreeMap::new();

    for (ix, tr) in mach.transitions.iter().enumerate() {
        let ptr = format!("{base}/transitions/{ix}");
        let (fs, ts, ev) = (
            states.get(tr.from.as_str()).copied(),
            states.get(tr.target.as_str()).copied(),
            events.get(tr.on.as_str()).copied(),
        );
        for (miss, fld) in [
            (fs.is_none(), "from"),
            (ts.is_none(), "target"),
            (ev.is_none(), "on"),
        ] {
            if miss {
                out.sub(c::UNKNOWN_REF, &ptr, fld, "undeclared reference");
            }
        }
        if tr.component_guard.is_some() && !in_catalog {
            out.sub(
                c::COMP_GUARD,
                &ptr,
                "componentGuard",
                "component guard outside catalog",
            );
        }
        check_tr_exprs(tr, ev, &field_types, nav_items, &ptr, out);
        let (Some(fs), Some(ts), Some(ev)) = (fs, ts, ev) else {
            continue;
        };
        if fs.role == WidgetStateRole::Terminal {
            continue;
        }
        let (from, target) = (fs.state_id.as_str(), ts.state_id.as_str());
        let plain = tr.guard.is_none() && tr.component_guard.is_none();
        let outcome = if let WidgetMachineEventSource::Outcome {
            outcome, category, ..
        } = &ev.source
        {
            Some((*outcome, *category))
        } else {
            None
        };
        if let WidgetMachineEventSource::User { node_id, .. } = &ev.source {
            if node_held_out(held, node_id, from) {
                held_out.insert(ix);
                out.sub(c::INVALID_EV, &ptr, "from", "event node not drawn in state");
            } else if plain && from != target && ts.role != WidgetStateRole::Error {
                recovers.insert(from);
            }
        }
        if let Some((ok, cat)) = outcome {
            if is_failure(ok) && ts.role != WidgetStateRole::Pending {
                failures.entry(target).or_insert(ix);
            }
            if fs.role == WidgetStateRole::Pending
                && let Some(call) = &fs.awaits
            {
                if ok == WidgetCallOutcome::Cancelled {
                    cancelled_trs.push((ix, from));
                }
                let possible = possible_outcomes(call, true, is_subscribed(&subscribed, call));
                let matched = matched_outcomes(ok, cat);
                let code = if let WidgetMachineEventSource::Outcome { code, .. } = &ev.source {
                    code.as_deref()
                } else {
                    None
                };
                if !any_possible(&matched, &possible) {
                    out.sub(c::IMPOSSIBLE, &ptr, "on", "impossible call outcome");
                } else if let Some(cd) = code {
                    let ok_cd = matches!(call, WidgetMachineCall::Action { binding_id } if declared_codes.get(binding_id).is_some_and(|set| BTreeSet::contains(set, cd)));
                    if !ok_cd {
                        out.sub(
                            c::UNDECLARED_CODE,
                            &ptr,
                            "on",
                            format!("undeclared refusal `{cd}`"),
                        );
                    }
                    if plain {
                        code_trs.entry((from, cd)).or_default().push(ix);
                    }
                } else if plain {
                    let slot = covered.entry(from).or_default();
                    for val in matched {
                        slot.entry(val).or_default().push((ix, cat.is_some()));
                    }
                }
            }
        } else if plain {
            unguarded
                .entry((from, ev.event_id.as_str()))
                .or_default()
                .push(ix);
        }
        let starts = collect_starts(&tr.effects);
        let enters = ts.role == WidgetStateRole::Pending && (from != target || outcome.is_some());
        if enters && !matches!((starts.as_slice(), &ts.awaits), ([st], Some(aw)) if *st == aw) {
            out.sub(
                c::NO_START,
                &ptr,
                "effects",
                "entering pending must start awaited call",
            );
        } else if !enters && !starts.is_empty() {
            out.sub(
                c::NO_PENDING,
                &ptr,
                "effects",
                "started call must enter pending state",
            );
        }
        if has_cancel(&tr.effects) {
            if fs.role == WidgetStateRole::Pending && from == target && outcome.is_none() {
                cancellable.insert(from);
            } else {
                out.sub(
                    c::BAD_CANCEL,
                    &ptr,
                    "effects",
                    "cancel must stay in pending state",
                );
            }
        }
    }

    for idxs in unguarded.values().chain(code_trs.values()) {
        if let Some(sec) = idxs.get(1) {
            out.err(
                c::NONDET,
                format!("{base}/transitions/{sec}"),
                "duplicate unguarded transition",
            );
        }
    }
    for entries in covered.values().flat_map(BTreeMap::values) {
        if let Some(sec) = duplicate_outcome_index(entries) {
            out.err(
                c::NONDET,
                format!("{base}/transitions/{sec}"),
                "duplicate unguarded outcome",
            );
        }
    }
    for &(ix, from) in &cancelled_trs {
        if !BTreeSet::contains(&cancellable, from) {
            out.err(
                c::IMPOSSIBLE,
                format!("{base}/transitions/{ix}/on"),
                "call cannot end cancelled",
            );
        }
    }
    for (ix, st) in mach.states.iter().enumerate() {
        let (WidgetStateRole::Pending, Some(call)) = (st.role, &st.awaits) else {
            continue;
        };
        let sid = st.state_id.as_str();
        let have = covered.get(sid);
        let missing: Vec<String> = possible_outcomes(
            call,
            BTreeSet::contains(&cancellable, sid),
            is_subscribed(&subscribed, call),
        )
        .iter()
        .filter(|val| have.is_none_or(|hd| !hd.contains_key(*val)))
        .map(|val| format!("{val:?}"))
        .collect();
        if !missing.is_empty() {
            let msg = format!("pending `{sid}` misses: {}", missing.join(", "));
            out.err(c::UNCOVERED, format!("{base}/states/{ix}"), msg);
        }
    }

    let net = page_net(mach, &held_out);
    let verdict = soundness::analyse(&net);
    let cycles = soundness::input_free_cycles(&net);
    for (ix, st) in mach.states.iter().enumerate() {
        let (sid, ptr) = (st.state_id.as_str(), format!("{base}/states/{ix}"));
        let Some(found) = verdict.states.get(ix) else {
            continue;
        };
        if !net.initial.is_empty() && !found.is_reachable() {
            out.err(
                c::UNREACHABLE,
                ptr.clone(),
                format!("state `{sid}` is unreachable"),
            );
        }
        if cycles.get(ix).copied().unwrap_or(false) {
            out.err(
                c::FREE_CYCLE,
                ptr.clone(),
                format!("state `{sid}` is on a timer-only cycle"),
            );
        }
        if st.role == WidgetStateRole::Terminal {
            continue;
        }
        if found.is_deadlock() {
            out.err(
                c::ABSORBING,
                ptr,
                format!("non-terminal `{sid}` has no exit"),
            );
            continue;
        }
        match found.completion {
            Completion::None => out.err(
                c::TRAP,
                ptr.clone(),
                format!("no ending reachable from `{sid}`"),
            ),
            Completion::Unknown => out.info(
                c::COMP_UNK,
                ptr.clone(),
                format!("completion from `{sid}` depends on guards"),
            ),
            Completion::Must => {}
        }
        if st.role == WidgetStateRole::Error && !BTreeSet::contains(&recovers, sid) {
            out.err(
                c::NO_RECOVER,
                ptr,
                format!("error state `{sid}` lacks recovery"),
            );
        }
    }
    for (target, ix) in &failures {
        if states
            .get(*target)
            .is_some_and(|st| st.role != WidgetStateRole::Error)
            && !BTreeSet::contains(&recovers, *target)
        {
            out.err(
                c::FAIL_NO_RETRY,
                format!("{base}/transitions/{ix}"),
                format!("failure target `{target}` lacks recovery"),
            );
        }
    }
}

#[expect(
    clippy::too_many_lines,
    reason = "single-pass page-to-backend lifecycle composition"
)]
fn check_lifecycle(
    mach: &WidgetMachine,
    lc: &WidgetMachineLifecycle,
    catalog: &EffectiveCatalog,
    base: &str,
    out: &mut Out,
) {
    let Some(Ok(object)) = catalog.object_type_named(&lc.object_type) else {
        out.sub(c::LC_UNKNOWN, base, "objectType", "undeclared object type");
        return;
    };
    let Some(eff) = object.lifecycle(&lc.property) else {
        out.sub(c::LC_UNKNOWN, base, "property", "undeclared lifecycle");
        return;
    };
    let lc_m = Machine::declared(
        &eff.lifecycle,
        eff.states.iter().map(String::as_str).collect(),
    );
    let lc_net = lifecycle_soundness::net(&lc_m);
    let lc_states: BTreeMap<&str, usize> = lc_m
        .states
        .iter()
        .enumerate()
        .map(|(ix, st)| (*st, ix))
        .collect();
    let lc_trs: BTreeMap<&str, usize> = eff
        .lifecycle
        .transitions
        .iter()
        .enumerate()
        .map(|(ix, tr)| (tr.id.as_str(), ix))
        .collect();
    let ui_states: BTreeMap<&str, usize> = mach
        .states
        .iter()
        .enumerate()
        .map(|(ix, st)| (st.state_id.as_str(), ix))
        .collect();
    let ui_events: BTreeMap<&str, &WidgetMachineEvent> = mach
        .events
        .iter()
        .map(|ev| (ev.event_id.as_str(), ev))
        .collect();
    let ui_trs: BTreeMap<&str, (usize, &norn_ir::WidgetMachineTransition)> = mach
        .transitions
        .iter()
        .enumerate()
        .map(|(ix, tr)| (tr.transition_id.as_str(), (ix, tr)))
        .collect();

    let (mut syncs, mut bad) = (Vec::new(), false);
    for (ix, sync) in lc.syncs.iter().enumerate() {
        let ptr = format!("{base}/syncs/{ix}");
        let (Some(&(ui, ui_tr)), Some(&backend)) = (
            ui_trs.get(sync.transition_id.as_str()),
            lc_trs.get(sync.lifecycle_transition.as_str()),
        ) else {
            out.err(c::LC_REF, ptr, "undeclared sync transition");
            bad = true;
            continue;
        };
        let accepted = ui_events.get(ui_tr.on.as_str()).is_some_and(|ev| {
            matches!(
                ev.source,
                WidgetMachineEventSource::Outcome {
                    outcome: WidgetCallOutcome::Accepted,
                    ..
                }
            )
        });
        if !accepted {
            out.err(
                c::LC_SYNC,
                ptr,
                "synced transition must be accepted outcome",
            );
            bad = true;
            continue;
        }
        syncs.push(Sync::Together { ui, backend });
    }
    let mut assumes: BTreeMap<usize, BTreeSet<usize>> = BTreeMap::new();
    for (ix, asm) in lc.assumes.iter().enumerate() {
        let Some(&ui_idx) = ui_states.get(asm.state_id.as_str()) else {
            out.err(
                c::LC_REF,
                format!("{base}/assumes/{ix}/stateId"),
                "undeclared page state",
            );
            bad = true;
            continue;
        };
        let mut set = BTreeSet::new();
        for ls in &asm.lifecycle_states {
            if let Some(&li) = lc_states.get(ls.as_str()) {
                set.insert(li);
            } else {
                out.err(
                    c::LC_REF,
                    format!("{base}/assumes/{ix}/lifecycleStates"),
                    "undeclared lifecycle state",
                );
                bad = true;
            }
        }
        assumes.insert(ui_idx, set);
    }
    if bad {
        return;
    }
    let product = match compose::compose(&page_net(mach, &BTreeSet::new()), &lc_net, &syncs) {
        Ok(prod) => prod,
        Err(err) => {
            out.err(
                err.code(),
                base,
                format!("lifecycle composition failed: {err:?}"),
            );
            return;
        }
    };
    for _ in product.assumption_violations(|ui_s, lc_s| {
        assumes
            .get(&ui_s)
            .is_none_or(|set| BTreeSet::contains(set, &lc_s))
    }) {
        out.sub(
            c::LC_ASSUME,
            base,
            "assumes",
            "lifecycle assumption violated",
        );
    }
    for sv in soundness::analyse(product.net())
        .states
        .iter()
        .filter(|st| st.is_reachable())
    {
        match sv.completion {
            Completion::None => out.err(
                c::LC_STUCK,
                base,
                "composed page and lifecycle can get stuck",
            ),
            Completion::Unknown => out.info(c::LC_UNK, base, "joint completion depends on guards"),
            Completion::Must => {}
        }
    }
    let covered = product.backend_labels(&lc_net);
    for sync in &syncs {
        if let Sync::Together { backend, .. } = *sync
            && !BTreeSet::contains(&covered, &backend)
        {
            out.info(
                c::LC_UNCOV,
                format!("{base}/syncs"),
                "synced lifecycle transition unreachable",
            );
        }
    }
}

fn page_net(mach: &WidgetMachine, held_out: &BTreeSet<usize>) -> Net {
    let s_idx: BTreeMap<&str, usize> = mach
        .states
        .iter()
        .enumerate()
        .map(|(ix, st)| (st.state_id.as_str(), ix))
        .collect();
    let e_idx: BTreeMap<&str, &WidgetMachineEvent> = mach
        .events
        .iter()
        .map(|ev| (ev.event_id.as_str(), ev))
        .collect();
    let edges = mach
        .transitions
        .iter()
        .enumerate()
        .filter_map(|(label, tr)| {
            if BTreeSet::contains(held_out, &label) {
                return None;
            }
            let (from, to, ev) = (
                *s_idx.get(tr.from.as_str())?,
                *s_idx.get(tr.target.as_str())?,
                *e_idx.get(tr.on.as_str())?,
            );
            if mach.states.get(from)?.role == WidgetStateRole::Terminal {
                return None;
            }
            let input = !matches!(ev.source, WidgetMachineEventSource::Timer { .. });
            let guarded = tr.guard.is_some()
                || tr.component_guard.is_some()
                || matches!(
                    &ev.source,
                    WidgetMachineEventSource::Outcome { code: Some(_), .. }
                );
            Some(if guarded {
                NetEdge::guarded(from, to, label, input)
            } else {
                NetEdge::unguarded(from, to, label, input)
            })
        })
        .collect();
    Net {
        states: mach.states.len(),
        initial: s_idx
            .get(mach.initial_state_id.as_str())
            .copied()
            .into_iter()
            .collect(),
        endings: mach
            .states
            .iter()
            .map(|st| match st.role {
                WidgetStateRole::Idle => Some(Ending::Resting),
                WidgetStateRole::Terminal => Some(Ending::Good),
                WidgetStateRole::Pending | WidgetStateRole::Error => None,
            })
            .collect(),
        edges,
    }
}

fn check_tr_exprs(
    tr: &norn_ir::WidgetMachineTransition,
    ev: Option<&WidgetMachineEvent>,
    field_types: &BTreeMap<String, Type>,
    nav_items: &BTreeSet<&str>,
    ptr: &str,
    out: &mut Out,
) {
    let env =
        (tr.guard.is_some() || !tr.assign.is_empty() || has_start_input(&tr.effects)).then(|| {
            ZenTypeEnv::input_only_with_records(
                BTreeMap::from([
                    ("machine.fields".to_owned(), field_types.clone()),
                    ("machine.event".to_owned(), ev.map_or_default(event_payload)),
                ]),
                BTreeMap::from([
                    (
                        "fields".to_owned(),
                        Type::Record("machine.fields".to_owned()),
                    ),
                    ("event".to_owned(), Type::Record("machine.event".to_owned())),
                ]),
                EnvOptions::default(),
            )
            .map_err(|err| format!("{err:?}"))
        });
    let check_one = |out: &mut Out, prog, exp, at: String| match &env {
        Some(Ok(env)) => {
            if let Err(err) = crate::widget_ux::check_core_program(prog, env, exp) {
                out.err(c::BAD_EXPR, at, format!("expression failed: {err}"));
            }
        }
        Some(Err(err)) => out.err(c::BAD_EXPR, at, format!("invalid env: {err}")),
        None => {}
    };
    if let Some(guard) = &tr.guard {
        check_one(out, guard, &Type::Bool, format!("{ptr}/guard"));
    }
    for (field, expr) in &tr.assign {
        match field_types.get(field) {
            None => out.err(
                c::UNKNOWN_REF,
                format!("{ptr}/assign/{field}"),
                "undeclared field",
            ),
            Some(exp) => check_one(out, expr, exp, format!("{ptr}/assign/{field}")),
        }
    }
    for (ix, eff) in tr.effects.iter().enumerate() {
        let at = format!("{ptr}/effects/{ix}");
        match eff {
            WidgetMachineEffect::Start { call, input } => {
                if !input.is_empty() && matches!(call, WidgetMachineCall::Action { .. }) {
                    out.sub(
                        c::BAD_EXPR,
                        &at,
                        "input",
                        "action binding maps its own inputs",
                    );
                }
                for (mem, expr) in input {
                    check_one(out, expr, &Type::Json, format!("{at}/input/{mem}"));
                }
            }
            WidgetMachineEffect::Navigate { item_id }
                if !BTreeSet::contains(nav_items, item_id.as_str()) =>
            {
                out.sub(c::UNKNOWN_REF, &at, "itemId", "undeclared navigation item");
            }
            WidgetMachineEffect::Cancel | WidgetMachineEffect::Navigate { .. } => {}
        }
    }
}

fn node_held_out(held: &BTreeMap<&str, Vec<&[String]>>, node_id: &str, from: &str) -> bool {
    held.get(node_id)
        .is_some_and(|lists| lists.iter().any(|st| !st.iter().any(|it| it == from)))
}
fn any_possible(matched: &[OutcomeValue], possible: &BTreeSet<OutcomeValue>) -> bool {
    matched.iter().any(|val| BTreeSet::contains(possible, val))
}
fn collect_starts(effects: &[WidgetMachineEffect]) -> Vec<&WidgetMachineCall> {
    effects
        .iter()
        .filter_map(|ef| {
            if let WidgetMachineEffect::Start { call, .. } = ef {
                Some(call)
            } else {
                None
            }
        })
        .collect()
}
fn has_cancel(effects: &[WidgetMachineEffect]) -> bool {
    effects
        .iter()
        .any(|ef| matches!(ef, WidgetMachineEffect::Cancel))
}
fn has_start_input(effects: &[WidgetMachineEffect]) -> bool {
    effects
        .iter()
        .any(|ef| matches!(ef, WidgetMachineEffect::Start { input, .. } if !input.is_empty()))
}
fn duplicate_outcome_index(entries: &[(usize, bool)]) -> Option<usize> {
    let spec = entries.iter().any(|(_, sp)| *sp);
    entries
        .iter()
        .filter(|(_, sp)| *sp == spec)
        .map(|(ix, _)| *ix)
        .nth(1)
}
fn is_subscribed(subscribed: &BTreeSet<&str>, call: &WidgetMachineCall) -> bool {
    matches!(call, WidgetMachineCall::Read { binding_id } if BTreeSet::contains(subscribed, binding_id.as_str()))
}

fn possible_outcomes(call: &WidgetMachineCall, cancel: bool, live: bool) -> BTreeSet<OutcomeValue> {
    let mut vals: BTreeSet<OutcomeValue> = [
        (WidgetCallOutcome::Accepted, None),
        (WidgetCallOutcome::NetworkFailure, None),
        (WidgetCallOutcome::NotServed, None),
        (WidgetCallOutcome::Timeout, None),
    ]
    .into_iter()
    .chain(
        REFUSAL_CATEGORIES
            .iter()
            .map(|cat| (WidgetCallOutcome::Refused, Some(*cat))),
    )
    .collect();
    match call {
        WidgetMachineCall::Action { .. } | WidgetMachineCall::Operation { .. } => {
            vals.insert((WidgetCallOutcome::PendingApproval, None));
        }
        WidgetMachineCall::Read { .. } => {
            vals.insert((WidgetCallOutcome::AnswerMoved, None));
            if live {
                vals.insert((WidgetCallOutcome::Stale, None));
                vals.insert((WidgetCallOutcome::SubscriptionRefused, None));
            }
        }
    }
    if cancel {
        vals.insert((WidgetCallOutcome::Cancelled, None));
    }
    vals
}

const fn is_failure(out: WidgetCallOutcome) -> bool {
    matches!(
        out,
        WidgetCallOutcome::Refused
            | WidgetCallOutcome::NetworkFailure
            | WidgetCallOutcome::NotServed
            | WidgetCallOutcome::Timeout
            | WidgetCallOutcome::SubscriptionRefused
    )
}
fn matched_outcomes(
    out: WidgetCallOutcome,
    cat: Option<WidgetRefusalCategory>,
) -> Vec<OutcomeValue> {
    match (out, cat) {
        (WidgetCallOutcome::Refused, None) => REFUSAL_CATEGORIES
            .iter()
            .map(|rc| (WidgetCallOutcome::Refused, Some(*rc)))
            .collect(),
        (out, cat) => vec![(out, cat.filter(|_| out == WidgetCallOutcome::Refused))],
    }
}

fn event_payload(ev: &WidgetMachineEvent) -> BTreeMap<String, Type> {
    match &ev.source {
        WidgetMachineEventSource::Outcome {
            outcome: WidgetCallOutcome::Refused,
            ..
        } => BTreeMap::from([
            ("code".to_owned(), Type::text()),
            ("retryable".to_owned(), Type::Bool),
        ]),
        WidgetMachineEventSource::Outcome {
            outcome: WidgetCallOutcome::SubscriptionRefused | WidgetCallOutcome::AnswerMoved,
            ..
        } => BTreeMap::from([("code".to_owned(), Type::text())]),
        WidgetMachineEventSource::Outcome {
            outcome: WidgetCallOutcome::PendingApproval,
            ..
        } => BTreeMap::from([("decisionId".to_owned(), Type::text())]),
        WidgetMachineEventSource::Outcome { .. } => BTreeMap::new(),
        WidgetMachineEventSource::PageOpened
        | WidgetMachineEventSource::User { .. }
        | WidgetMachineEventSource::Subscription { .. }
        | WidgetMachineEventSource::Timer { .. } => ev
            .payload
            .iter()
            .map(|mem| {
                (
                    mem.field_id.clone(),
                    value_type(mem.value_type, mem.required),
                )
            })
            .collect(),
    }
}

pub(crate) fn value_type(vt: WidgetValueType, required: bool) -> Type {
    let base = match vt {
        WidgetValueType::Text | WidgetValueType::Date | WidgetValueType::Duration => Type::text(),
        WidgetValueType::Integer | WidgetValueType::Number => Type::Number,
        WidgetValueType::Boolean => Type::Bool,
        WidgetValueType::Timestamp => Type::Timestamp {
            timezone: TimezonePolicy::Utc,
        },
        WidgetValueType::Json => Type::Json,
    };
    if required {
        base
    } else {
        Type::Optional(Box::new(base))
    }
}

fn collect_held<'n>(
    node: &'n WidgetNode,
    above: &[&'n [String]],
    out: &mut BTreeMap<&'n str, Vec<&'n [String]>>,
) {
    let mut lists = above.to_vec();
    if let WidgetComponent::Catalog { held_in, .. } = &node.component
        && (!held_in.is_empty()
            || crate::ui_sdk::primitive_of(node)
                .is_some_and(|(_, prim)| !prim.dismiss_attempts.is_empty()))
    {
        lists.push(held_in);
    }
    for child in &node.children {
        collect_held(child, &lists, out);
    }
    out.insert(node.node_id.as_str(), lists);
}

fn collect_node_ids<'n>(node: &'n WidgetNode, out: &mut BTreeSet<&'n str>) {
    out.insert(node.node_id.as_str());
    for child in &node.children {
        collect_node_ids(child, out);
    }
}
