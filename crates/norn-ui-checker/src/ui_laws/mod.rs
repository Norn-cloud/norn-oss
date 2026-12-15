//! Unified declarative `norn-datalog` UI law engine (`ui.*`, `widget.interaction.*`,
//! `widget.layer.*`, `widget.catalog.invalid_prop`, and declarative `widget.machine.*` rules).

pub(crate) mod extract;

use std::collections::{BTreeMap, BTreeSet};

use norn_checker::{
    Diagnostic, DiagnosticCode, DiagnosticRemediation, DiagnosticSeverity, DiagnosticWitness, Span,
};
use norn_datalog::{
    Atom, Budget, ExecBudget, Facts, Literal, Mode, Predicate, Program, RelationKind, Rule, Term,
    Value, Version, evaluate,
};
use norn_ir::{ArtifactEnvelope, WidgetUx};

/// Deepest dialog nesting modeled by the renderer interaction statechart.
pub const VERIFIED_MODAL_DEPTH: usize = 3;

const WITNESS_LAWS: [&str; 10] = [
    "ui.ifc.unmasked_secret",
    "ui.authz.raw_cell_fetch",
    "ui.action.unwired",
    "ui.action.missing_refusal_surface",
    "ui.claim.unconfirmed_consume",
    "ui.copy.no_raw_ids",
    "ui.dup.fact",
    "ui.chrome.nested_cards",
    "ui.empty.missing_state",
    "ui.tier.custom_contract",
];

const ALL_LAWS: [&str; 29] = [
    "ui.ifc.unmasked_secret",
    "ui.authz.raw_cell_fetch",
    "ui.action.unwired",
    "ui.action.missing_refusal_surface",
    "ui.claim.unconfirmed_consume",
    "ui.copy.no_raw_ids",
    "ui.dup.fact",
    "ui.chrome.nested_cards",
    "ui.empty.missing_state",
    "ui.tier.custom_contract",
    "widget.interaction.nullable_without_clear",
    "widget.interaction.unnamed_control",
    "widget.interaction.dialog_no_keyboard_close",
    "widget.interaction.dialog_no_restore_target",
    "widget.interaction.dialog_depth_exceeds_verified_bound",
    "widget.interaction.unreachable_page",
    "widget.interaction.control_missing_for_transition",
    "widget.interaction.control_without_legal_transition",
    "widget.interaction.keyboard_unreachable_control",
    "widget.layer.dismissal_refused_without_cause",
    "widget.layer.notification_intrusive",
    "widget.catalog.invalid_prop",
    "widget.machine.initial_not_idle",
    "widget.machine.terminal_has_transition",
    "widget.machine.pending_without_await",
    "widget.machine.pending_without_deadline",
    "widget.machine.await_outside_pending",
    "widget.machine.outcome_outside_pending",
    "widget.machine.pending_abandoned",
];

const RULES: &str = "
ui.ifc.unmasked_secret(S, P, E) :- marked_render(S, P, E), !handles_masked(E).
ui.authz.raw_cell_fetch(S, O, K) :- call(S, 'operation', O), host_route(O, K).
ui.authz.raw_cell_fetch(S, B, 'action') :- call(S, 'action', B), !action_binding(B).
ui.authz.raw_cell_fetch(S, B, 'read') :- call(S, 'read', B), !data_binding(B).
ui.action.unwired(S, P, 'placement') :- action_node(S, P), !placement(P).
ui.action.unwired(S, B, 'binding') :- placement_binding(S, P, B), !action_binding(B).
quiet(G, T) :- state_role(G, T, 'idle'), !held(G, T).
hosted(M) :- hosts(M, P).
instance(M, P) :- hosts(M, P).
instance(M, M) :- machine(M), !hosted(M).
refuses(B, C) :- refusal_code(B, C).
refuses(B, C) :- awaits_command(M, F, B), standard_refusal(C).
surfaced(M, P, B) :- instance(M, P), surface_any(P, B).
surfaced(M, P, B) :- instance(M, P), awaits_command(M, F, B), surface_any(P, '*').
surfaced(M, P, B) :- instance(M, P), awaits_command(M, F, B), shell_surface('shell').
shown(M, P, B, C) :- instance(M, P), surface(P, B, C).
shown(M, P, B, C) :- instance(M, P), awaits_command(M, F, B), surface(P, '*', C).
shown(M, P, B, C) :- instance(M, P), surface_all(P, '*'), refuses(B, C).
shown(M, P, B, C) :- instance(M, P), surface_all(P, B), refuses(B, C).
shown(M, P, B, C) :- instance(M, P), awaits_command(M, F, B), shell_code(C).
unshown(M, P, B) :- instance(M, P), awaits_command(M, F, B), refuses(B, C), !shown(M, P, B, C).
covered(M, P, B) :- surfaced(M, P, B), !unshown(M, P, B).
refused_edge(G, F, T, S) :- edge(G, E, F, T, S), refusal_event(G, E).
ui.action.missing_refusal_surface(S, T, B) :- refused_edge(M, F, T, S), awaits_command(M, F, B), quiet(M, T), instance(M, P), !covered(M, P, B).
ui.claim.unconfirmed_consume(S, V, R) :- confirmation(S, V, R), too_weak(R, V).
ui.claim.unconfirmed_consume(S, A, E) :- unconfirmed_effect(S, A, E).
ui.copy.no_raw_ids(S, T, 'identifier') :- identifier_text(S, T).
ui.copy.no_raw_ids(S, T, 'key') :- kebab_text(S, T), ir_key(T).
ui.dup.fact(T, P, S) :- presents(G, K, P, T), opens(G, K, S), !opens(G, K, T).
ui.chrome.nested_cards(S, K, P) :- nested(S, P, K), nested(P, Q, K).
ui.empty.missing_state(S, B, X) :- list_view(G, B, S), reads(G, B), list_state_kind(X), !list_state(S, X).
ui.tier.custom_contract(S, E, 'density') :- custom_entry(S, E), renders_data(E), !has_density(E).
ui.tier.custom_contract(S, E, 'island') :- island_entry(S, E), renders_data(E).
ancestor(N, A) :- parent(N, A).
ancestor(N, A) :- parent(N, P), ancestor(P, A).
dialog_nest(D, A) :- ancestor(D, A), dialog(D), dialog(A).
widget.interaction.dialog_depth_exceeds_verified_bound(S, D, 'depth') :- dialog_nest(D, A), dialog_nest(A, B), dialog_nest(B, C), node_site(D, S).
widget.interaction.unnamed_control(S, N, 'missing') :- interactive(N), !labelled(N), node_site(N, S).
widget.interaction.unnamed_control(S, N, 'blank') :- interactive(N), bad_label(N), node_site(N, S).
restore(D) :- action_id(N), ancestor(N, D), dialog(D).
restore(D) :- dialog(D), ancestor(D, A), named_container(A).
restore(D) :- dialog(D), ancestor(D, A), named_scope(A).
restore(D) :- dialog(D), in_page(D, P), named_page(P).
widget.interaction.dialog_no_restore_target(S, D, 'restore') :- dialog(D), !restore(D), node_site(D, S).
pointer_only(D) :- dialog(D), dismissible(D), !key_close(D).
widget.interaction.dialog_no_keyboard_close(S, D, 'keyboard') :- pointer_only(D), node_site(D, S).
trapped(N) :- interactive(N), ancestor(N, D), pointer_only(D).
nav_edge(P, Q) :- nav_link(N, I), in_page(N, P), nav_dest(I, Q), !hidden_item(I).
page_reach(P) :- entry_page(P).
page_reach(P) :- routed_page(P).
page_reach(P) :- shell_item(I), nav_dest(I, P), !hidden_item(I).
page_reach(Q) :- page_reach(P), nav_edge(P, Q).
stranded_page(P) :- app_page(P), !page_reach(P).
widget.interaction.unreachable_page(S, P, 'unreachable') :- stranded_page(P), page_site(P, S).
widget.interaction.keyboard_unreachable_control(S, N, 'stranded') :- interactive(N), in_page(N, P), stranded_page(P), node_site(N, S).
widget.interaction.keyboard_unreachable_control(S, N, 'trapped') :- trapped(N), node_site(N, S).
rendered_item(I) :- nav_link(N, I), !hidden_item(I).
rendered_item(I) :- shell_item(I), !hidden_item(I).
widget.interaction.control_missing_for_transition(S, I, 'nav') :- declared_item(I), !rendered_item(I), item_site(I, S).
widget.interaction.control_missing_for_transition(S, B, 'action') :- declared_action_binding(B), !used_action_binding(B), binding_site(B, S).
outside_app(I) :- app_present('yes'), nav_dest(I, P), !app_page(P).
widget.interaction.control_without_legal_transition(S, N, I) :- nav_link(N, I), outside_app(I), node_site(N, S).
widget.interaction.control_without_legal_transition(S, I, 'shell') :- shell_item(I), outside_app(I), item_site(I, S).
widget.interaction.nullable_without_clear(S, N, 'missing') :- nullable_field(N), !clear_capable(N), node_site(N, S).
widget.interaction.nullable_without_clear(S, N, 'required') :- nullable_field(N), always_required(N), node_site(N, S).
layer_way_out(L, X, F) :- layer_step(L, X, F, T), !layer_held(L, T).
layer_way_out(L, X, F) :- layer_step(L, X, F, T), layer_held(L, T), layer_way_out(L, X, T).
layer_missing_escape(L, F) :- layer_req_mode(L, F, X), !layer_way_out(L, X, F).
widget.layer.dismissal_refused_without_cause(S, L, K) :- layer_direct_fault(S, L, K).
widget.layer.dismissal_refused_without_cause(S, L, K) :- layer_held_site(L, F, S, K), layer_missing_escape(L, F).
widget.layer.notification_intrusive(S, N, M) :- notification_fault(S, N, M).
widget.catalog.invalid_prop(S, C, M) :- invalid_prop_fact(S, C, M).
widget.machine.initial_not_idle(S, T, 'initial') :- initial_state(M, T, S), state_role(M, T, R), !state_role(M, T, 'idle').
widget.machine.terminal_has_transition(S, F, 'terminal') :- edge(M, E, F, T, S), state_role(M, F, 'terminal').
widget.machine.pending_without_await(S, F, 'await') :- state_site(M, F, S), state_role(M, F, 'pending'), !has_await(M, F).
widget.machine.pending_without_deadline(S, F, 'deadline') :- state_site(M, F, S), state_role(M, F, 'pending'), !has_deadline(M, F).
widget.machine.await_outside_pending(S, F, 'await') :- state_site(M, F, S), has_await(M, F), !state_role(M, F, 'pending').
widget.machine.await_outside_pending(S, F, 'deadline') :- state_site(M, F, S), has_deadline(M, F), !state_role(M, F, 'pending').
widget.machine.outcome_outside_pending(S, E, F) :- edge(M, E, F, T, S), outcome_event(M, E), state_role(M, F, R), !state_role(M, F, 'pending').
widget.machine.pending_abandoned(S, F, E) :- edge_diff(M, E, F, T, S), state_role(M, F, 'pending'), !outcome_event(M, E).
";

/// Base EDB facts fed to the unified `norn-datalog` UI law program.
#[derive(Default)]
pub(crate) struct LawFacts(BTreeMap<&'static str, BTreeSet<Vec<String>>>);

impl LawFacts {
    pub(crate) fn add<const N: usize>(&mut self, predicate: &'static str, row: [&str; N]) {
        self.0
            .entry(predicate)
            .or_default()
            .insert(row.iter().map(|v| (*v).to_owned()).collect());
    }
}

#[derive(Default)]
struct Interner {
    index: BTreeMap<String, usize>,
    texts: Vec<String>,
}

impl Interner {
    fn value(&mut self, text: &str) -> Value {
        if text.is_ascii() && !text.starts_with('#') {
            return Value::Text(text.to_owned());
        }
        let next = self.texts.len();
        let idx = *self.index.entry(text.to_owned()).or_insert(next);
        if idx == next {
            self.texts.push(text.to_owned());
        }
        Value::Text(format!("#{idx}"))
    }
    fn text(&self, value: &Value) -> String {
        match value {
            Value::Text(t) => t
                .strip_prefix('#')
                .and_then(|i| i.parse::<usize>().ok())
                .and_then(|i| self.texts.get(i))
                .unwrap_or(t)
                .clone(),
            Value::Bool(f) => f.to_string(),
            Value::Scope(_) => String::new(),
        }
    }
}

fn atom(text: &str) -> Option<Atom> {
    let (predicate, rest) = text.trim().split_once('(')?;
    let terms = rest
        .strip_suffix(')')?
        .split(',')
        .map(|raw| {
            let t = raw.trim();
            match t.strip_prefix('\'').and_then(|r| r.strip_suffix('\'')) {
                Some(c) => Term::Constant(Value::Text(c.to_owned())),
                None => Term::Variable(t.to_owned()),
            }
        })
        .collect();
    Some(Atom {
        predicate: predicate.trim().to_owned(),
        terms,
    })
}

fn literals(body: &str) -> Option<Vec<Literal>> {
    let (mut out, mut depth, mut start) = (Vec::new(), 0_usize, 0_usize);
    for (idx, ch) in body.char_indices() {
        match ch {
            '(' => depth = depth.saturating_add(1),
            ')' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                out.push(body.get(start..idx)?);
                start = idx.saturating_add(1);
            }
            _ => {}
        }
    }
    out.push(body.get(start..)?);
    out.into_iter()
        .map(|part| {
            let part = part.trim().trim_end_matches('.');
            match part.strip_prefix('!') {
                Some(neg) => atom(neg).map(Literal::Negative),
                None => atom(part).map(Literal::Positive),
            }
        })
        .collect()
}

/// Compile a Datalog rules string into a [`norn_datalog::Program`].
pub(crate) fn compile_program(rules_src: &str) -> Option<Program> {
    let mut rules = Vec::new();
    let mut arities: BTreeMap<String, (usize, RelationKind)> = BTreeMap::new();
    for (idx, line) in rules_src
        .lines()
        .filter(|l| !l.trim().is_empty())
        .enumerate()
    {
        let (head, body) = line.split_once(":-")?;
        let (head, body) = (atom(head)?, literals(body)?);
        arities.insert(
            head.predicate.clone(),
            (head.terms.len(), RelationKind::Derived),
        );
        for lit in &body {
            let a = lit.atom();
            arities
                .entry(a.predicate.clone())
                .or_insert((a.terms.len(), RelationKind::Input));
        }
        rules.push(Rule {
            id: format!("{}.{idx}", head.predicate),
            mode: Mode::Entailment,
            head,
            body,
        });
    }
    Some(Program {
        version: Version::V1,
        predicates: arities
            .into_iter()
            .map(|(name, (arity, kind))| Predicate { name, arity, kind })
            .collect(),
        rules,
    })
}

fn finding(
    owner: &ArtifactEnvelope,
    code: &str,
    site: String,
    subject: &str,
    detail: &str,
    witness: bool,
) -> Diagnostic {
    Diagnostic {
        witness: witness.then(|| DiagnosticWitness::law_site(code, site.clone(), subject)),
        code: DiagnosticCode::new(code),
        severity: DiagnosticSeverity::Error,
        message: format!("{code}: `{subject}` ({detail})"),
        span: Some(Span::pointer(site)),
        artifact_id: Some(owner.artifact_id.clone()),
        remediation: norn_checker::RemediationHint::Suggested(DiagnosticRemediation::FixDefinition),
    }
}

pub(crate) fn check(
    owner: &ArtifactEnvelope,
    ux: &WidgetUx,
    nullable_inputs: &BTreeSet<(String, String)>,
    mut facts: LawFacts,
) -> Vec<Diagnostic> {
    extract::collect(ux, nullable_inputs, &mut facts);
    let mut names = Interner::default();
    let input: Facts = facts
        .0
        .into_iter()
        .map(|(pred, rows)| {
            (
                pred.to_owned(),
                rows.iter()
                    .map(|r| r.iter().map(|v| names.value(v)).collect())
                    .collect(),
            )
        })
        .collect();
    let eval = match compile_program(RULES)
        .ok_or(None)
        .and_then(|p| evaluate(&p, &input, Budget::default(), ExecBudget::default()).map_err(Some))
    {
        Ok(eval) => eval,
        Err(refusal) => {
            return vec![finding(
                owner,
                "verification.analysis.refused",
                "/payload/ux".to_owned(),
                "ui_laws",
                &format!("{refusal:?}"),
                false,
            )];
        }
    };
    let witness_set: BTreeSet<&str> = WITNESS_LAWS.into_iter().collect();
    let (mut seen, mut out) = (BTreeSet::new(), Vec::new());
    for law in ALL_LAWS {
        let with_witness = BTreeSet::contains(&witness_set, law);
        for tuple in eval.tuples(law) {
            let [site, subject, detail] = tuple.as_slice() else {
                continue;
            };
            let site = names.text(site);
            if !seen.insert((law, site.clone())) {
                continue;
            }
            out.push(finding(
                owner,
                law,
                site,
                &names.text(subject),
                &names.text(detail),
                with_witness,
            ));
        }
    }
    out
}
