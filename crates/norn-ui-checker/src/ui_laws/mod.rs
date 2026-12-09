mod facts;

use std::collections::{BTreeMap, BTreeSet};

use norn_checker::{
    Diagnostic, DiagnosticCode, DiagnosticRemediation, DiagnosticSeverity, DiagnosticWitness, Span,
};
use norn_datalog::{
    Atom, Budget, ExecBudget, Facts, Literal, Mode, Predicate, Program, RelationKind, Rule, Term,
    Value, Version, evaluate,
};
use norn_ir::{ArtifactEnvelope, WidgetUx};

pub(crate) use facts::confirmation;

pub(crate) const UNMASKED_SECRET: &str = "ui.ifc.unmasked_secret";
pub(crate) const RAW_CELL_FETCH: &str = "ui.authz.raw_cell_fetch";
pub(crate) const UNWIRED: &str = "ui.action.unwired";
pub(crate) const MISSING_REFUSAL_SURFACE: &str = "ui.action.missing_refusal_surface";
pub(crate) const UNCONFIRMED_CONSUME: &str = "ui.claim.unconfirmed_consume";
pub(crate) const NO_RAW_IDS: &str = "ui.copy.no_raw_ids";
pub(crate) const DUP_FACT: &str = "ui.dup.fact";
pub(crate) const NESTED_CARDS: &str = "ui.chrome.nested_cards";
pub(crate) const MISSING_STATE: &str = "ui.empty.missing_state";
pub(crate) const CUSTOM_CONTRACT: &str = "ui.tier.custom_contract";

const LAWS: [&str; 10] = [
    UNMASKED_SECRET,
    RAW_CELL_FETCH,
    UNWIRED,
    MISSING_REFUSAL_SURFACE,
    UNCONFIRMED_CONSUME,
    NO_RAW_IDS,
    DUP_FACT,
    NESTED_CARDS,
    MISSING_STATE,
    CUSTOM_CONTRACT,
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
";

#[derive(Default)]
pub(crate) struct LawFacts(BTreeMap<&'static str, BTreeSet<Vec<String>>>);

impl LawFacts {
    pub(crate) fn add<const N: usize>(&mut self, predicate: &'static str, row: [&str; N]) {
        self.0
            .entry(predicate)
            .or_default()
            .insert(row.iter().map(|value| (*value).to_owned()).collect());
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
        let index = *self.index.entry(text.to_owned()).or_insert(next);
        if index == next {
            self.texts.push(text.to_owned());
        }
        Value::Text(format!("#{index}"))
    }

    fn text(&self, value: &Value) -> String {
        match value {
            Value::Text(text) => text
                .strip_prefix('#')
                .and_then(|index| index.parse::<usize>().ok())
                .and_then(|index| self.texts.get(index))
                .unwrap_or(text)
                .clone(),
            Value::Bool(flag) => flag.to_string(),
            Value::Scope(_) => String::new(),
        }
    }
}

fn term(text: &str) -> Term {
    let text = text.trim();
    match text
        .strip_prefix('\'')
        .and_then(|rest| rest.strip_suffix('\''))
    {
        Some(constant) => Term::Constant(Value::Text(constant.to_owned())),
        None => Term::Variable(text.to_owned()),
    }
}

fn atom(text: &str) -> Option<Atom> {
    let (predicate, rest) = text.trim().split_once('(')?;
    let terms = rest.strip_suffix(')')?.split(',').map(term).collect();
    Some(Atom {
        predicate: predicate.trim().to_owned(),
        terms,
    })
}

fn literals(body: &str) -> Option<Vec<Literal>> {
    let mut out = Vec::new();
    let mut depth = 0_usize;
    let mut start = 0_usize;
    for (index, character) in body.char_indices() {
        match character {
            '(' => depth = depth.saturating_add(1),
            ')' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                out.push(body.get(start..index)?);
                start = index.saturating_add(1);
            }
            _ => {}
        }
    }
    out.push(body.get(start..)?);
    out.into_iter()
        .map(|part| {
            let part = part.trim().trim_end_matches('.');
            match part.strip_prefix('!') {
                Some(negated) => atom(negated).map(Literal::Negative),
                None => atom(part).map(Literal::Positive),
            }
        })
        .collect()
}

fn program() -> Option<Program> {
    let mut rules = Vec::new();
    let mut arities: BTreeMap<String, (usize, RelationKind)> = BTreeMap::new();
    for (index, line) in RULES
        .lines()
        .filter(|line| !line.trim().is_empty())
        .enumerate()
    {
        let (head, body) = line.split_once(":-")?;
        let head = atom(head)?;
        let body = literals(body)?;
        arities.insert(
            head.predicate.clone(),
            (head.terms.len(), RelationKind::Derived),
        );
        for literal in &body {
            let atom = literal.atom();
            arities
                .entry(atom.predicate.clone())
                .or_insert((atom.terms.len(), RelationKind::Input));
        }
        rules.push(Rule {
            id: format!("{}.{index}", head.predicate),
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

fn message(code: &str, subject: &str, detail: &str) -> String {
    match (code, detail) {
        (UNMASKED_SECRET, _) => format!(
            "property `{subject}` is marked, so its value may arrive masked or withheld, but its renderer `{detail}` does not declare `handles: [\"masked\"]`"
        ),
        (RAW_CELL_FETCH, "commit-operation") => format!(
            "operation `{subject}` commits to the cell outside a binding: declare an action binding and start `{{\"kind\": \"action\"}}`"
        ),
        (RAW_CELL_FETCH, "read-operation") => format!(
            "operation `{subject}` reads cell objects outside a data binding: declare a data binding and start `{{\"kind\": \"read\"}}`"
        ),
        (RAW_CELL_FETCH, _) => {
            format!("the machine's `{detail}` call names `{subject}`, which no binding declares")
        }
        (UNWIRED, "placement") => {
            format!("action component names unknown placement `{subject}`")
        }
        (UNWIRED, _) => format!("action placement names unknown action binding `{subject}`"),
        (MISSING_REFUSAL_SURFACE, _) => format!(
            "a refusal of `{detail}` returns to idle state `{subject}`, where no surface on this page shows every refusal code it declares and the standard denials"
        ),
        (UNCONFIRMED_CONSUME, "none" | "click") => format!(
            "a `{subject}` action with `{detail}` confirmation: confirm and destructive actions need click confirmation; irreversible actions need typed confirmation"
        ),
        (UNCONFIRMED_CONSUME, _) => format!(
            "action {subject:?} is {detail} and its invocation lacks the confirmation that needs"
        ),
        (NO_RAW_IDS, "key") => {
            format!("text `{subject}` is a key of this contract, not localized text")
        }
        (NO_RAW_IDS, _) => format!("text `{subject}` is a raw identifier, not localized text"),
        (DUP_FACT, _) => {
            format!("property `{subject}` is already presented on this page at {detail}")
        }
        (NESTED_CARDS, _) => format!(
            "a {subject} inside a {subject} inside a {subject} (at {detail}): at most one well level"
        ),
        (MISSING_STATE, _) => format!(
            "the list of binding `{subject}` is read by its page machine but declares no `{detail}` state"
        ),
        (CUSTOM_CONTRACT, "island") => {
            format!("opaque island `{subject}` renders or handles field values")
        }
        _ => format!("custom entry `{subject}` renders field values without a declared density"),
    }
}

fn finding(
    owner: &ArtifactEnvelope,
    code: &str,
    site: String,
    subject: &str,
    message: String,
) -> Diagnostic {
    Diagnostic {
        witness: Some(DiagnosticWitness::law_site(code, site.clone(), subject)),
        code: DiagnosticCode::new(code),
        severity: DiagnosticSeverity::Error,
        message,
        span: Some(Span::pointer(site)),
        artifact_id: Some(owner.artifact_id.clone()),
        remediation: norn_checker::RemediationHint::Suggested(DiagnosticRemediation::FixDefinition),
    }
}

pub(crate) fn check(
    owner: &ArtifactEnvelope,
    ux: &WidgetUx,
    mut facts: LawFacts,
) -> Vec<Diagnostic> {
    facts::collect(ux, &mut facts);
    let mut names = Interner::default();
    let input: Facts = facts
        .0
        .into_iter()
        .map(|(predicate, rows)| {
            let rows = rows
                .iter()
                .map(|row| row.iter().map(|value| names.value(value)).collect())
                .collect();
            (predicate.to_owned(), rows)
        })
        .collect();
    let evaluation = program().ok_or(None).and_then(|program| {
        evaluate(&program, &input, Budget::default(), ExecBudget::default()).map_err(Some)
    });
    let evaluation = match evaluation {
        Ok(evaluation) => evaluation,
        Err(refusal) => {
            let mut diagnostic = finding(
                owner,
                "verification.analysis.refused",
                "/payload/ux".to_owned(),
                "",
                format!("the UI laws could not be evaluated: {refusal:?}"),
            );
            diagnostic.witness = None;
            return vec![diagnostic];
        }
    };
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for law in LAWS {
        for tuple in evaluation.tuples(law) {
            let [site, subject, detail] = tuple.as_slice() else {
                continue;
            };
            let site = names.text(site);
            if !seen.insert((law, site.clone())) {
                continue;
            }
            let (subject, detail) = (names.text(subject), names.text(detail));
            out.push(finding(
                owner,
                law,
                site,
                &subject,
                message(law, &subject, &detail),
            ));
        }
    }
    out
}
