//! Stratified interaction rules on one extracted widget document.
use super::Facts;
use norn_checker::formal::datalog::{
    self, Atom, Literal, Mode, Predicate, Program, RelationKind, Rule, Term, Value, Version,
};
use std::collections::{BTreeMap, BTreeSet};

macro_rules! atom {
    ($name:ident($($var:ident),+)) => {
        Atom { predicate: stringify!($name).into(), terms: vec![$(Term::Variable(stringify!($var).into())),+] }
    };
}

macro_rules! rule {
    ($head:ident($($h:ident),+), [$($pos:ident($($p:ident),+)),+], [$($neg:ident($($n:ident),+)),*]) => {
        Rule {id: String::new(), mode:Mode::Entailment, head:atom!($head($($h),+)),
            body:vec![$(Literal::Positive(atom!($pos($($p),+)))),+ $(,Literal::Negative(atom!($neg($($n),+))))*]}
    };
}

fn program() -> Program {
    let mut rules = vec![
        rule!(ancestor(n, a), [parent(n, a)], []),
        rule!(ancestor(n, a), [parent(n, p), ancestor(p, a)], []),
        rule!(nest(d, a), [ancestor(d, a), dialog(d), dialog(a)], []),
        rule!(unnamed(n), [interactive(n)], [labelled(n)]),
        rule!(unnamed(n), [interactive(n), bad_label(n)], []),
        rule!(restore(d), [action(n), ancestor(n, d), dialog(d)], []),
        rule!(
            restore(d),
            [dialog(d), ancestor(d, a), named_container(a)],
            []
        ),
        rule!(restore(d), [dialog(d), ancestor(d, a), named_scope(a)], []),
        rule!(restore(d), [dialog(d), in_page(d, p), named_page(p)], []),
        rule!(no_restore(d), [dialog(d)], [restore(d)]),
        rule!(pointer_only(d), [dialog(d), dismissible(d)], [key_close(d)]),
        rule!(
            trapped(n),
            [interactive(n), ancestor(n, d), pointer_only(d)],
            []
        ),
        rule!(
            edge(p, q),
            [nav(n, i), in_page(n, p), destination(i, q)],
            [hidden(i)]
        ),
        rule!(reach(p), [entry(p)], []),
        rule!(reach(p), [routed(p)], []),
        rule!(reach(p), [shell(i), destination(i, p)], [hidden(i)]),
        rule!(reach(q), [reach(p), edge(p, q)], []),
        rule!(stranded_page(p), [app_page(p)], [reach(p)]),
        rule!(
            keyboard_unreachable(n),
            [interactive(n), in_page(n, p), stranded_page(p)],
            []
        ),
        rule!(keyboard_unreachable(n), [trapped(n)], []),
        rule!(rendered(i), [nav(n, i)], [hidden(i)]),
        rule!(rendered(i), [shell(i)], [hidden(i)]),
        rule!(missing_control(i), [item(i)], [rendered(i)]),
        rule!(unused_binding(b), [binding(b)], [used(b)]),
        rule!(outside(i), [destination(i, p)], [app_page(p)]),
        rule!(illegal_control(n), [nav(n, i), outside(i)], []),
        rule!(illegal_shell(i), [shell(i), outside(i)], []),
        rule!(no_clear(n), [nullable(n)], [clear(n)]),
        rule!(no_clear(n), [nullable(n), required(n)], []),
    ];
    let mut predicates = BTreeMap::new();
    for (i, rule) in rules.iter_mut().enumerate() {
        rule.id = format!("{}.{i}", rule.head.predicate);
        for term in &rule.body {
            let a = term.atom();
            predicates
                .entry(a.predicate.clone())
                .or_insert((a.terms.len(), RelationKind::Input));
        }
        predicates.insert(
            rule.head.predicate.clone(),
            (rule.head.terms.len(), RelationKind::Derived),
        );
    }
    Program {
        version: Version::V1,
        rules,
        predicates: predicates
            .into_iter()
            .map(|(name, (arity, kind))| Predicate { name, arity, kind })
            .collect(),
    }
}

fn dialog_parents(f: &Facts) -> BTreeMap<String, String> {
    let mut parents = BTreeMap::new();
    if !f.dialog.is_empty() {
        for node in f
            .dialog
            .iter()
            .chain(&f.action_node)
            .chain(&f.interactive)
            .chain(&f.named_scope)
            .chain(&f.named_container)
        {
            let mut visited = BTreeSet::from([node]);
            let mut ancestor = f.parent.get(node);
            while let Some(parent) = ancestor {
                if !visited.insert(parent) {
                    break;
                }
                if f.dialog.contains(parent)
                    || f.named_scope.contains(parent)
                    || f.named_container.contains(parent)
                {
                    parents.insert(node.clone(), parent.clone());
                    break;
                }
                ancestor = f.parent.get(parent);
            }
        }
    }
    parents
}

fn inputs(f: &Facts) -> datalog::Facts {
    let mut facts = datalog::Facts::new();
    for (name, ids) in [
        ("interactive", &f.interactive),
        ("labelled", &f.has_label),
        ("action", &f.action_node),
        ("dialog", &f.dialog),
        ("named_scope", &f.named_scope),
        ("named_container", &f.named_container),
        ("named_page", &f.page_named),
        ("hidden", &f.hidden_item),
        ("entry", &f.entry),
        ("routed", &f.routed_page),
        ("shell", &f.shell_item),
        ("app_page", &f.app_page),
        ("item", &f.declared_item),
        ("binding", &f.action_binding),
        ("used", &f.uses),
        ("nullable", &f.nullable_field),
        ("clear", &f.clear_capable),
        ("required", &f.always_required),
    ] {
        facts.insert(
            name.into(),
            ids.iter().map(|id| vec![Value::Text(id.clone())]).collect(),
        );
    }
    for (n, _, valid) in &f.label {
        if !valid {
            facts
                .entry("bad_label".into())
                .or_default()
                .push(vec![Value::Text(n.clone())]);
        }
    }
    for (n, method) in &f.dismissal {
        facts
            .entry("dismissible".into())
            .or_default()
            .push(vec![Value::Text(n.clone())]);
        if matches!(method.as_str(), "escape" | "visible_close") {
            facts
                .entry("key_close".into())
                .or_default()
                .push(vec![Value::Text(n.clone())]);
        }
    }
    let parents = dialog_parents(f);
    let in_page = f
        .dialog
        .iter()
        .chain(&f.interactive)
        .chain(f.nav_node.iter().map(|(node, _)| node))
        .filter_map(|node| Some((node.clone(), f.in_page.get(node)?.clone())))
        .collect();
    for (name, pairs) in [
        ("parent", &parents),
        ("destination", &f.item_page),
        ("in_page", &in_page),
    ] {
        facts.insert(
            name.into(),
            pairs
                .iter()
                .map(|(a, b)| vec![Value::Text(a.clone()), Value::Text(b.clone())])
                .collect(),
        );
    }
    facts.insert(
        "nav".into(),
        f.nav_node
            .iter()
            .map(|(a, b)| vec![Value::Text(a.clone()), Value::Text(b.clone())])
            .collect(),
    );
    facts
}

#[derive(Default)]
pub(super) struct ResultSets {
    ids: BTreeMap<String, BTreeSet<String>>,
    depth: BTreeMap<String, usize>,
}

impl ResultSets {
    pub(super) fn ids(&self, relation: &str) -> impl Iterator<Item = &str> {
        self.ids
            .get(relation)
            .into_iter()
            .flatten()
            .map(String::as_str)
    }
    pub(super) fn contains(&self, relation: &str, id: &str) -> bool {
        self.ids.get(relation).is_some_and(|ids| ids.contains(id))
    }
    pub(super) fn nesting(&self, id: &str) -> usize {
        self.depth.get(id).copied().unwrap_or_default()
    }
}

pub(super) fn derive(facts: &Facts) -> Result<ResultSets, datalog::Diagnostic> {
    let result = datalog::evaluate(
        &program(),
        &inputs(facts),
        datalog::Budget::default(),
        datalog::ExecBudget::default(),
    )?;
    let mut output = ResultSets::default();
    for relation in [
        "unnamed",
        "pointer_only",
        "no_restore",
        "no_clear",
        "stranded_page",
        "missing_control",
        "unused_binding",
        "illegal_control",
        "illegal_shell",
        "keyboard_unreachable",
        "trapped",
    ] {
        let ids = result
            .tuples(relation)
            .iter()
            .filter_map(|row| match row.as_slice() {
                [Value::Text(id)] => Some(id.clone()),
                _ => None,
            })
            .collect();
        output.ids.insert(relation.into(), ids);
    }
    for row in result.tuples("nest") {
        if let [Value::Text(d), _] = row.as_slice() {
            let n = output.depth.entry(d.clone()).or_default();
            *n = n.saturating_add(1);
        }
    }
    Ok(output)
}
