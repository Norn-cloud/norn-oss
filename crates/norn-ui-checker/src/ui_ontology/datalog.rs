//! Shared declarative `norn-datalog` evaluator and UI traversal utilities.

use std::collections::{BTreeMap, BTreeSet};

use norn_checker::{Diagnostic, DiagnosticCode, DiagnosticRemediation, DiagnosticSeverity, Span};
use norn_datalog::{
    Atom, Budget, Evaluation, ExecBudget, Facts, Literal, Mode, Predicate, Program, RelationKind,
    Rule, Term, Tuple, Value, Version, evaluate,
};
use norn_ir::WidgetNode;

/// Collected string-valued input facts keyed by predicate name.
#[derive(Default)]
pub(crate) struct FactBag(BTreeMap<&'static str, BTreeSet<Vec<String>>>);

impl FactBag {
    /// Insert one ground tuple into `predicate`.
    pub(crate) fn add<const N: usize>(&mut self, predicate: &'static str, row: [&str; N]) {
        self.0
            .entry(predicate)
            .or_default()
            .insert(row.iter().map(|v| (*v).to_owned()).collect());
    }

    /// Insert one ground tuple when `cond` is true.
    pub(crate) fn add_if<const N: usize>(
        &mut self,
        cond: bool,
        predicate: &'static str,
        row: [&str; N],
    ) {
        if cond {
            self.add(predicate, row);
        }
    }
}

/// Parsed Datalog program together with its declared input predicate names.
pub(crate) struct CompiledProgram {
    program: Program,
    inputs: BTreeSet<String>,
}

/// Evaluated Datalog model paired with its string interner for decoding output tuples.
pub(crate) struct EvalResult {
    evaluation: Evaluation,
    interner: Interner,
}

impl EvalResult {
    /// Raw tuples for derived `predicate`.
    #[must_use]
    pub(crate) fn tuples(&self, predicate: &str) -> &[Tuple] {
        self.evaluation.tuples(predicate)
    }

    /// Decode one interned [`Value`] back into its original string.
    #[must_use]
    pub(crate) fn text(&self, value: &Value) -> String {
        self.interner.text(value)
    }

    /// Decode a unary derived relation into a set of strings.
    #[must_use]
    pub(crate) fn set1(&self, predicate: &str) -> BTreeSet<String> {
        self.tuples(predicate)
            .iter()
            .filter_map(|t| t.first().map(|v| self.text(v)))
            .collect()
    }

    /// Decode a binary derived relation into a key -> value-set map.
    #[must_use]
    pub(crate) fn map2(&self, predicate: &str) -> BTreeMap<String, BTreeSet<String>> {
        let mut out: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for t in self.tuples(predicate) {
            if let [a, b] = t.as_slice() {
                out.entry(self.text(a)).or_default().insert(self.text(b));
            }
        }
        out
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
                .and_then(|s| s.parse::<usize>().ok())
                .and_then(|i| self.texts.get(i))
                .unwrap_or(t)
                .clone(),
            Value::Bool(b) => b.to_string(),
            Value::Scope(_) => String::new(),
        }
    }
}

fn parse_term(text: &str) -> Term {
    let text = text.trim();
    match text.strip_prefix('\'').and_then(|r| r.strip_suffix('\'')) {
        Some(c) => Term::Constant(Value::Text(c.to_owned())),
        None => Term::Variable(text.to_owned()),
    }
}

fn parse_atom(text: &str) -> Option<Atom> {
    let (pred, rest) = text.trim().split_once('(')?;
    let terms = rest.strip_suffix(')')?.split(',').map(parse_term).collect();
    Some(Atom {
        predicate: pred.trim().to_owned(),
        terms,
    })
}

fn parse_literals(body: &str) -> Option<Vec<Literal>> {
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
            let p = part.trim().trim_end_matches('.');
            match p.strip_prefix('!') {
                Some(neg) => parse_atom(neg).map(Literal::Negative),
                None => parse_atom(p).map(Literal::Positive),
            }
        })
        .collect()
}

/// Parse newline-delimited Datalog rules into a reusable [`CompiledProgram`].
#[must_use]
pub(crate) fn parse_program(rules_src: &str) -> Option<CompiledProgram> {
    let mut rules = Vec::new();
    let mut arities: BTreeMap<String, (usize, RelationKind)> = BTreeMap::new();
    for (idx, line) in rules_src
        .lines()
        .filter(|l| !l.trim().is_empty())
        .enumerate()
    {
        let (head, body) = line.split_once(":-")?;
        let head = parse_atom(head)?;
        let body = parse_literals(body)?;
        arities.insert(
            head.predicate.clone(),
            (head.terms.len(), RelationKind::Derived),
        );
        for lit in &body {
            let atom = lit.atom();
            arities
                .entry(atom.predicate.clone())
                .or_insert((atom.terms.len(), RelationKind::Input));
        }
        rules.push(Rule {
            id: format!("{}.{idx}", head.predicate),
            mode: Mode::Entailment,
            head,
            body,
        });
    }
    let inputs = arities
        .iter()
        .filter(|(_, (_, k))| *k == RelationKind::Input)
        .map(|(n, _)| n.clone())
        .collect();
    let predicates = arities
        .into_iter()
        .map(|(name, (arity, kind))| Predicate { name, arity, kind })
        .collect();
    Some(CompiledProgram {
        program: Program {
            version: Version::V1,
            predicates,
            rules,
        },
        inputs,
    })
}

/// Evaluate `compiled` over `facts` using default Datalog budgets.
pub(crate) fn eval(
    compiled: &CompiledProgram,
    facts: &FactBag,
) -> Result<EvalResult, norn_datalog::Diagnostic> {
    let mut interner = Interner::default();
    let input: Facts = facts
        .0
        .iter()
        .filter(|(p, _)| BTreeSet::contains(&compiled.inputs, **p))
        .map(|(p, rows)| {
            let tuples = rows
                .iter()
                .map(|r| r.iter().map(|v| interner.value(v)).collect())
                .collect();
            ((*p).to_owned(), tuples)
        })
        .collect();
    let evaluation = evaluate(
        &compiled.program,
        &input,
        Budget::default(),
        ExecBudget::default(),
    )?;
    Ok(EvalResult {
        evaluation,
        interner,
    })
}

/// Depth-first pre-order traversal of a [`WidgetNode`] subtree.
pub(crate) fn walk_nodes<'a>(root: &'a WidgetNode, visit: &mut impl FnMut(&'a WidgetNode)) {
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        visit(node);
        for child in node.children.iter().rev() {
            stack.push(child);
        }
    }
}

/// Helper for membership checks outside loop syntax.
#[must_use]
pub(crate) fn in_slice(haystack: &[&str], needle: &str) -> bool {
    haystack.contains(&needle)
}

/// Helper for `BTreeSet<String>` membership outside loop syntax.
#[must_use]
pub(crate) fn has_str(set: &BTreeSet<String>, value: &str) -> bool {
    set.contains(value)
}

/// Helper for `BTreeSet<&str>` membership outside loop syntax.
#[must_use]
pub(crate) fn has_ref(set: &BTreeSet<&str>, value: &str) -> bool {
    set.contains(value)
}

/// Build a standard `FixDefinition` [`Diagnostic`] at a JSON pointer.
#[must_use]
pub(crate) fn pointer_diag(
    artifact_id: Option<String>,
    severity: DiagnosticSeverity,
    code: &str,
    pointer: &str,
    message: String,
) -> Diagnostic {
    Diagnostic {
        witness: None,
        code: DiagnosticCode::new(code),
        severity,
        message,
        span: Some(Span::pointer(pointer)),
        artifact_id,
        remediation: norn_checker::RemediationHint::Suggested(DiagnosticRemediation::FixDefinition),
    }
}
