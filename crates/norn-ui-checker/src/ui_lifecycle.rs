//! A page machine composed with the backend lifecycle it acts on (UI-LIFECYCLE-1).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::OnceLock;

use norn_checker::action_set::Model;
use norn_checker::entity_instance::EffectiveLifecycle;
use norn_checker::lifecycle_writes::{FactSchema, fact_decisions};
use norn_checker::lifecycles::Machine;
use norn_checker::soundness::compose::{self, Product, Sync};
use norn_checker::soundness::{self, Completion, Net};
use norn_checker::{
    Diagnostic, DiagnosticSeverity, DiagnosticWitness, WitnessMove, WitnessSide, WitnessStep,
};
use norn_ir::{
    ArtifactEnvelope, ArtifactPayload, JsonValue, WidgetCallOutcome, WidgetMachine,
    WidgetMachineCall, WidgetMachineEventSource, WidgetMachineLifecycle, WidgetUx,
};

use crate::ui_ontology::datalog::{
    CompiledProgram, EvalResult, FactBag, eval, has_str, parse_program, pointer_diag,
};

const UNKNOWN_LIFECYCLE: &str = "widget.lifecycle.unknown_lifecycle";
const UNKNOWN_REFERENCE: &str = "widget.lifecycle.unknown_reference";
const SYNC_NOT_ACCEPTED: &str = "widget.lifecycle.sync_not_accepted";
const SYNC_UNFIRED: &str = "widget.lifecycle.sync_unfired";
const STUCK: &str = "widget.lifecycle.stuck";
const COMPLETION_UNKNOWN: &str = "widget.lifecycle.completion_unknown";
const ASSUMPTION_VIOLATED: &str = "widget.lifecycle.assumption_violated";
const UNCOVERED_TRANSITION: &str = "widget.lifecycle.uncovered_transition";

/// Every code these laws emit besides the composition's own refusals.
pub const CODES: [&str; 8] = [
    UNKNOWN_LIFECYCLE,
    UNKNOWN_REFERENCE,
    SYNC_NOT_ACCEPTED,
    SYNC_UNFIRED,
    STUCK,
    COMPLETION_UNKNOWN,
    ASSUMPTION_VIOLATED,
    UNCOVERED_TRANSITION,
];

const RULES: &str = "
err_sync_no_page(I) :- sync_entry(I, T, L), !page_tr(T).
err_sync_no_lc(I) :- sync_entry(I, T, L), page_tr(T), !lc_tr(L).
err_sync_not_accepted(I) :- sync_entry(I, T, L), page_tr(T), lc_tr(L), !accepted_action_tr(T).
err_assume_no_state(I) :- assume_entry(I, S), !page_state(S).
err_assume_no_lc(I, P, L) :- assume_lc(I, P, L), !lc_state(L).
err_uncovered(I) :- sync_entry(I, T, L), lc_tr(L), !taken_lc(L).
";

fn compiled_program() -> Option<&'static CompiledProgram> {
    static PROGRAM: OnceLock<Option<CompiledProgram>> = OnceLock::new();
    PROGRAM.get_or_init(|| parse_program(RULES)).as_ref()
}

struct Finding {
    code: &'static str,
    pointer: String,
    message: String,
    witness: Option<DiagnosticWitness>,
}

/// Compose every page machine of one widget that names a lifecycle with that lifecycle.
pub(crate) fn check(
    owner: &ArtifactEnvelope,
    ux: &WidgetUx,
    combined: &[&ArtifactEnvelope],
    model: &Model<'_>,
) -> Vec<Diagnostic> {
    let mut findings = Vec::new();
    for (index, page) in ux.pages.iter().enumerate() {
        if let Some(machine) = &page.machine
            && let Some(lifecycle) = &machine.lifecycle
        {
            let base = format!("/payload/ux/pages/{index}/machine/lifecycle");
            check_page(
                ux,
                machine,
                lifecycle,
                &base,
                combined,
                model,
                &mut findings,
            );
        }
    }
    findings
        .into_iter()
        .map(|f| {
            let sev = if matches!(f.code, COMPLETION_UNKNOWN | UNCOVERED_TRANSITION) {
                DiagnosticSeverity::Info
            } else {
                DiagnosticSeverity::Error
            };
            let mut d = pointer_diag(
                Some(owner.artifact_id.clone()),
                sev,
                f.code,
                &f.pointer,
                f.message,
            );
            d.witness = f.witness;
            d
        })
        .collect()
}

fn push(findings: &mut Vec<Finding>, code: &'static str, pointer: String, message: String) {
    findings.push(Finding {
        code,
        pointer,
        message,
        witness: None,
    });
}

fn resolve_effective<'m>(
    lifecycle: &WidgetMachineLifecycle,
    base: &str,
    model: &'m Model<'_>,
    findings: &mut Vec<Finding>,
) -> Option<&'m EffectiveLifecycle> {
    let (kind, prop) = (lifecycle.object_type.as_str(), lifecycle.property.as_str());
    let Some(lifecycles) = model.object_type_lifecycles(kind) else {
        push(
            findings,
            UNKNOWN_LIFECYCLE,
            format!("{base}/objectType"),
            format!("{kind:?} is not an object type of the artifact set or the installed base"),
        );
        return None;
    };
    match lifecycles {
        Err(reason) => {
            push(
                findings,
                UNKNOWN_LIFECYCLE,
                format!("{base}/objectType"),
                format!("the lifecycles of {kind:?} cannot be resolved ({reason})"),
            );
            None
        }
        Ok(list) => {
            let found = list.iter().find(|e| e.lifecycle.property.as_str() == prop);
            if found.is_none() {
                push(
                    findings,
                    UNKNOWN_LIFECYCLE,
                    format!("{base}/property"),
                    format!("{kind:?} declares no lifecycle on {prop:?}"),
                );
            }
            found
        }
    }
}

struct PageIndices<'a> {
    page_state: BTreeMap<&'a str, usize>,
    page_tr: BTreeMap<&'a str, usize>,
    lc_state: BTreeMap<&'a str, usize>,
    lc_tr: BTreeMap<&'a str, usize>,
}

fn extract_facts<'a>(
    machine: &'a WidgetMachine,
    backend_machine: &Machine<'a>,
    lifecycle: &'a WidgetMachineLifecycle,
) -> (PageIndices<'a>, FactBag) {
    let idx = PageIndices {
        page_state: machine
            .states
            .iter()
            .enumerate()
            .map(|(i, s)| (s.state_id.as_str(), i))
            .collect(),
        page_tr: machine
            .transitions
            .iter()
            .enumerate()
            .map(|(i, t)| (t.transition_id.as_str(), i))
            .collect(),
        lc_state: backend_machine
            .states
            .iter()
            .enumerate()
            .map(|(i, s)| (*s, i))
            .collect(),
        lc_tr: backend_machine
            .transitions
            .iter()
            .enumerate()
            .map(|(i, t)| (t.id.as_str(), i))
            .collect(),
    };
    let mut facts = FactBag::default();
    for s in idx.page_state.keys() {
        facts.add("page_state", [*s]);
    }
    for (tr_id, &i) in &idx.page_tr {
        facts.add("page_tr", [*tr_id]);
        facts.add_if(
            fired_action(machine, i).is_some(),
            "accepted_action_tr",
            [*tr_id],
        );
    }
    for s in idx.lc_state.keys() {
        facts.add("lc_state", [*s]);
    }
    for t in idx.lc_tr.keys() {
        facts.add("lc_tr", [*t]);
    }
    for (i, e) in lifecycle.syncs.iter().enumerate() {
        let is = i.to_string();
        facts.add(
            "sync_entry",
            [
                is.as_str(),
                e.transition_id.as_str(),
                e.lifecycle_transition.as_str(),
            ],
        );
    }
    for (i, e) in lifecycle.assumes.iter().enumerate() {
        let is = i.to_string();
        facts.add("assume_entry", [is.as_str(), e.state_id.as_str()]);
        for (p, name) in e.lifecycle_states.iter().enumerate() {
            let ps = p.to_string();
            facts.add("assume_lc", [is.as_str(), ps.as_str(), name.as_str()]);
        }
    }
    (idx, facts)
}

fn check_page(
    ux: &WidgetUx,
    machine: &WidgetMachine,
    lifecycle: &WidgetMachineLifecycle,
    base: &str,
    combined: &[&ArtifactEnvelope],
    model: &Model<'_>,
    findings: &mut Vec<Finding>,
) {
    let Some(effective) = resolve_effective(lifecycle, base, model, findings) else {
        return;
    };
    let backend_machine = Machine::declared(
        &effective.lifecycle,
        effective.states.iter().map(String::as_str).collect(),
    );
    let backend_net_base = norn_checker::lifecycle_soundness::net(&backend_machine);
    let (idx, mut facts) = extract_facts(machine, &backend_machine, lifecycle);
    let Some(program) = compiled_program() else {
        return;
    };
    let Ok(ref_res) = eval(program, &facts) else {
        return;
    };
    let Some(syncs) = check_syncs(
        ux,
        machine,
        lifecycle,
        base,
        combined,
        (&idx, &ref_res),
        findings,
    ) else {
        return;
    };
    let Some(assumed) = check_assumes(lifecycle, base, &idx, &ref_res, findings) else {
        return;
    };
    check_product(
        machine,
        lifecycle,
        base,
        (&backend_machine, &backend_net_base),
        (&syncs, &assumed),
        (&mut facts, program),
        findings,
    );
}

fn check_syncs(
    ux: &WidgetUx,
    machine: &WidgetMachine,
    lifecycle: &WidgetMachineLifecycle,
    base: &str,
    combined: &[&ArtifactEnvelope],
    (idx, ref_res): (&PageIndices<'_>, &EvalResult),
    findings: &mut Vec<Finding>,
) -> Option<Vec<Sync>> {
    let (no_page, no_lc, not_acc) = (
        ref_res.set1("err_sync_no_page"),
        ref_res.set1("err_sync_no_lc"),
        ref_res.set1("err_sync_not_accepted"),
    );
    let (mut syncs, mut usable) = (Vec::new(), true);
    for (i, e) in lifecycle.syncs.iter().enumerate() {
        let (is, ptr) = (i.to_string(), format!("{base}/syncs/{i}"));
        if has_str(&no_page, &is) || has_str(&no_lc, &is) {
            let why = if has_str(&no_page, &is) {
                "the page declares no such transition"
            } else {
                "the lifecycle declares no such transition"
            };
            push(
                findings,
                UNKNOWN_REFERENCE,
                ptr,
                format!(
                    "the sync names page transition `{}` and lifecycle transition `{}`; {why}",
                    e.transition_id, e.lifecycle_transition
                ),
            );
            usable = false;
            continue;
        }
        let (Some(&page_tr), Some(&lc_tr)) = (
            idx.page_tr.get(e.transition_id.as_str()),
            idx.lc_tr.get(e.lifecycle_transition.as_str()),
        ) else {
            usable = false;
            continue;
        };
        if has_str(&not_acc, &is) {
            push(
                findings,
                SYNC_NOT_ACCEPTED,
                format!("{ptr}/transitionId"),
                format!(
                    "`{}` is not the accepted outcome of an action call, so it fires no lifecycle transition",
                    e.transition_id
                ),
            );
            usable = false;
        } else if let Some(binding) = fired_action(machine, page_tr)
            && let Err(reason) = emits(ux, combined, lifecycle, binding, &e.lifecycle_transition)
        {
            push(
                findings,
                SYNC_UNFIRED,
                format!("{ptr}/lifecycleTransition"),
                format!(
                    "the action behind `{}` cannot fire `{}`: {reason}",
                    e.transition_id, e.lifecycle_transition
                ),
            );
        }
        syncs.push(Sync::Together {
            ui: page_tr,
            backend: lc_tr,
        });
    }
    usable.then_some(syncs)
}

fn check_assumes(
    lifecycle: &WidgetMachineLifecycle,
    base: &str,
    idx: &PageIndices<'_>,
    ref_res: &EvalResult,
    findings: &mut Vec<Finding>,
) -> Option<BTreeMap<usize, BTreeSet<usize>>> {
    let no_state = ref_res.set1("err_assume_no_state");
    let mut bad_lc: BTreeMap<String, BTreeSet<(usize, String)>> = BTreeMap::new();
    for row in ref_res.tuples("err_assume_no_lc") {
        if let [i, p, l] = row.as_slice()
            && let Ok(pos) = ref_res.text(p).parse::<usize>()
        {
            bad_lc
                .entry(ref_res.text(i))
                .or_default()
                .insert((pos, ref_res.text(l)));
        }
    }
    let (mut assumed, mut usable) = (BTreeMap::new(), true);
    for (i, e) in lifecycle.assumes.iter().enumerate() {
        let (is, ptr) = (i.to_string(), format!("{base}/assumes/{i}"));
        if has_str(&no_state, &is) {
            push(
                findings,
                UNKNOWN_REFERENCE,
                format!("{ptr}/stateId"),
                format!("the page declares no state `{}`", e.state_id),
            );
            usable = false;
            continue;
        }
        let Some(&state) = idx.page_state.get(e.state_id.as_str()) else {
            usable = false;
            continue;
        };
        if assumed.contains_key(&state) {
            push(
                findings,
                UNKNOWN_REFERENCE,
                format!("{ptr}/stateId"),
                format!(
                    "page state `{}` declares duplicate lifecycle assumptions",
                    e.state_id
                ),
            );
            usable = false;
            continue;
        }
        if e.lifecycle_states.is_empty() {
            push(
                findings,
                UNKNOWN_REFERENCE,
                format!("{ptr}/lifecycleStates"),
                format!(
                    "assumption for page state `{}` must list at least one lifecycle state",
                    e.state_id
                ),
            );
            usable = false;
            continue;
        }
        let states: BTreeSet<usize> = e
            .lifecycle_states
            .iter()
            .filter_map(|n| idx.lc_state.get(n.as_str()).copied())
            .collect();
        if let Some(bad) = bad_lc.get(&is) {
            for (pos, name) in bad {
                push(
                    findings,
                    UNKNOWN_REFERENCE,
                    format!("{ptr}/lifecycleStates/{pos}"),
                    format!("the lifecycle declares no state `{name}`"),
                );
                usable = false;
            }
        }
        assumed.insert(state, states);
    }
    usable.then_some(assumed)
}

fn check_product(
    machine: &WidgetMachine,
    lifecycle: &WidgetMachineLifecycle,
    base: &str,
    (backend_machine, backend_net_base): (&Machine<'_>, &Net),
    (syncs, assumed): (&[Sync], &BTreeMap<usize, BTreeSet<usize>>),
    (facts, program): (&mut FactBag, &CompiledProgram),
    findings: &mut Vec<Finding>,
) {
    let ui = crate::ui_machine::page_net(machine);
    let opening = ui.initial.first().copied();
    let backend_verdict = soundness::analyse(backend_net_base);
    let allowed = opening.and_then(|s| assumed.get(&s));
    let mut backend_net = backend_net_base.clone();
    backend_net.initial = (0..backend_net.states)
        .filter(|s| {
            backend_verdict
                .states
                .get(*s)
                .is_some_and(|f| f.is_reachable())
                && allowed.is_none_or(|set| BTreeSet::contains(set, s))
        })
        .collect();
    if backend_net.initial.is_empty() {
        push(
            findings,
            ASSUMPTION_VIOLATED,
            opening.map_or_else(
                || base.to_owned(),
                |s| assumption_pointer(machine, lifecycle, base, s),
            ),
            "opening page state assumes no reachable lifecycle state".to_owned(),
        );
        return;
    }
    let product = match compose::compose(&ui, &backend_net, syncs) {
        Ok(p) => p,
        Err(err) => {
            push(
                findings,
                err.code(),
                base.to_owned(),
                format!(
                    "the page and the {:?} lifecycle cannot be composed ({err:?})",
                    lifecycle.property
                ),
            );
            return;
        }
    };
    emit_product_findings(
        machine,
        lifecycle,
        base,
        (&ui, backend_machine, backend_net_base, &backend_net),
        (&product, assumed),
        (facts, program),
        findings,
    );
}

fn emit_product_findings(
    machine: &WidgetMachine,
    lifecycle: &WidgetMachineLifecycle,
    base: &str,
    (ui, backend_machine, backend_net_base, backend_net): (&Net, &Machine<'_>, &Net, &Net),
    (product, assumed): (&Product, &BTreeMap<usize, BTreeSet<usize>>),
    (facts, program): (&mut FactBag, &CompiledProgram),
    findings: &mut Vec<Finding>,
) {
    let verdict = soundness::analyse(product.net());
    for (state, found) in verdict.states.iter().enumerate() {
        let Some((ui_s, be_s)) = product.pairs.get(state).copied() else {
            continue;
        };
        let (code, what) = if found.stuck() {
            (STUCK, "no ending of both is reachable")
        } else if found.is_reachable() && found.completion == Completion::Unknown {
            (
                COMPLETION_UNKNOWN,
                "an ending of both is reachable only through guarded transitions",
            )
        } else {
            continue;
        };
        let obj = backend_machine
            .states
            .get(be_s)
            .copied()
            .unwrap_or_default();
        let run = soundness::witness(product.net(), state).unwrap_or_default();
        let (run_text, witness) = format_witness(
            machine,
            ui,
            backend_machine,
            backend_net_base,
            product,
            &run,
        );
        findings.push(Finding {
            code,
            pointer: format!("{}/states/{ui_s}", base.trim_end_matches("/lifecycle")),
            message: format!(
                "page state `{}` with the object `{obj}`: {what}{run_text}",
                ui_state_name(machine, ui_s)
            ),
            witness: Some(witness),
        });
    }
    let allows = |ui_s: usize, be_s: usize| {
        assumed
            .get(&ui_s)
            .is_none_or(|st| BTreeSet::contains(st, &be_s))
    };
    for (state, run) in product.assumption_violations(allows) {
        if let Some((ui_s, be_s)) = product.pairs.get(state).copied() {
            let obj = backend_machine
                .states
                .get(be_s)
                .copied()
                .unwrap_or_default();
            let (run_text, witness) = format_witness(
                machine,
                ui,
                backend_machine,
                backend_net_base,
                product,
                &run,
            );
            findings.push(Finding {
                code: ASSUMPTION_VIOLATED,
                pointer: assumption_pointer(machine, lifecycle, base, ui_s),
                message: format!("page state `{}` is shown while the object is `{obj}`, which it does not assume{run_text}", ui_state_name(machine, ui_s)),
                witness: Some(witness),
            });
        }
    }
    for label in product.backend_labels(backend_net) {
        if let Some(tr) = backend_machine.transitions.get(label) {
            facts.add("taken_lc", [tr.id.as_str()]);
        }
    }
    if let Ok(cov_res) = eval(program, facts) {
        for row in cov_res.tuples("err_uncovered") {
            if let [i] = row.as_slice()
                && let Ok(idx) = cov_res.text(i).parse::<usize>()
                && let Some(entry) = lifecycle.syncs.get(idx)
            {
                push(
                    findings,
                    UNCOVERED_TRANSITION,
                    format!("{base}/syncs/{idx}"),
                    format!(
                        "no run of the page takes `{}`: the page never fires it",
                        entry.lifecycle_transition
                    ),
                );
            }
        }
    }
}

fn ui_state_name(machine: &WidgetMachine, index: usize) -> &str {
    machine
        .states
        .get(index)
        .map_or("", |s| s.state_id.as_str())
}

fn assumption_pointer(
    machine: &WidgetMachine,
    lifecycle: &WidgetMachineLifecycle,
    base: &str,
    ui_state: usize,
) -> String {
    let id = ui_state_name(machine, ui_state);
    lifecycle
        .assumes
        .iter()
        .position(|e| e.state_id == id)
        .map_or_else(
            || format!("{}/states/{ui_state}", base.trim_end_matches("/lifecycle")),
            |i| format!("{base}/assumes/{i}"),
        )
}

fn fired_action(machine: &WidgetMachine, index: usize) -> Option<&str> {
    let tr = machine.transitions.get(index)?;
    let event = machine.events.iter().find(|e| e.event_id == tr.on)?;
    if !matches!(
        &event.source,
        WidgetMachineEventSource::Outcome {
            outcome: WidgetCallOutcome::Accepted,
            ..
        }
    ) {
        return None;
    }
    let from = machine.states.iter().find(|s| s.state_id == tr.from)?;
    match from.awaits.as_ref()? {
        WidgetMachineCall::Action { binding_id } => Some(binding_id.as_str()),
        WidgetMachineCall::Read { .. } | WidgetMachineCall::Operation { .. } => None,
    }
}

fn emits(
    ux: &WidgetUx,
    combined: &[&ArtifactEnvelope],
    lifecycle: &WidgetMachineLifecycle,
    binding: &str,
    id: &str,
) -> Result<(), String> {
    let bound = ux
        .action_bindings
        .iter()
        .find(|c| c.binding_id == binding)
        .ok_or_else(|| format!("the contract declares no action binding `{binding}`"))?;
    let action = combined
        .iter()
        .find(|a| {
            a.artifact_id == bound.action.id
                && a.version == bound.action.version
                && matches!(a.payload, ArtifactPayload::Action(_))
        })
        .ok_or_else(|| format!("action `{}` is not in the artifact set", bound.action.id))?;
    let payload = action.payload.to_json_value();
    let rule = payload
        .as_object()
        .and_then(|o| o.get("synchronousRule"))
        .and_then(JsonValue::as_object)
        .ok_or_else(|| "the action runs no synchronous decision".to_owned())?;
    let (Some(rule_id), Some(rule_ver)) = (
        rule.get("artifactId").and_then(JsonValue::as_string),
        rule.get("version").and_then(JsonValue::as_string),
    ) else {
        return Err("the action's synchronous rule reference is malformed".to_owned());
    };
    let decision = combined
        .iter()
        .find(|a| a.artifact_id == rule_id && a.version == rule_ver)
        .ok_or_else(|| format!("decision `{rule_id}` is not in the artifact set"))?;
    let decisions = fact_decisions([*decision]);
    let Some(schema) = decisions.first().and_then(|(_, out)| FactSchema::of(out)) else {
        return Err(format!("decision `{rule_id}` emits no fact changes"));
    };
    let names = |m: &str| schema.values(m).unwrap_or_default();
    if !names("lifecycle").contains(&lifecycle.property.as_str()) {
        return Err(format!(
            "decision `{rule_id}` transitions no {:?} lifecycle",
            lifecycle.property
        ));
    }
    if !names("transition").contains(&id) {
        return Err(format!(
            "decision `{rule_id}`'s fact schema does not name transition `{id}`"
        ));
    }
    Ok(())
}

fn format_witness(
    machine: &WidgetMachine,
    ui: &Net,
    backend_machine: &Machine<'_>,
    backend_net: &Net,
    product: &Product,
    run: &[usize],
) -> (String, DiagnosticWitness) {
    let (mut step_texts, mut steps) = (Vec::new(), Vec::new());
    for &edge in run {
        let Some(origin) = product
            .net()
            .edges
            .get(edge)
            .and_then(|s| product.origins.get(s.label))
        else {
            continue;
        };
        let page = origin
            .ui
            .and_then(|i| ui.edges.get(i))
            .and_then(|s| machine.transitions.get(s.label))
            .map(|t| t.transition_id.as_str());
        let object = origin
            .backend
            .and_then(|i| backend_net.edges.get(i))
            .and_then(|s| backend_machine.transitions.get(s.label))
            .map(|t| t.id.as_str());
        step_texts.push(match (page, object) {
            (Some(p), Some(o)) => format!("page {p} with object {o}"),
            (Some(p), None) => format!("page {p}"),
            (None, Some(o)) => format!("object {o}"),
            (None, None) => String::new(),
        });
        let moves = page
            .map(|l| WitnessMove {
                side: WitnessSide::Ui,
                label: l.to_owned(),
            })
            .into_iter()
            .chain(object.map(|l| WitnessMove {
                side: WitnessSide::Backend,
                label: l.to_owned(),
            }))
            .collect();
        steps.push(WitnessStep { edge, moves });
    }
    let text = if step_texts.is_empty() {
        String::new()
    } else {
        format!("; shortest run: {}", step_texts.join(", "))
    };
    (
        text,
        DiagnosticWitness {
            steps,
            counterexample: None,
        },
    )
}
