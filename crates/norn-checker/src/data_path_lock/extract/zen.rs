//! Identifiers a body-only ZEN rule reads, resolved against the rule scope.

use std::collections::BTreeSet;

use norn_ir::v2::core::CoreProgram;

use super::{Facts, Scope, input_source};

enum Reference {
    Source(String),
    Opaque(String),
    Ignored,
}

pub(super) fn core_facts(scope: &Scope<'_>, program: &CoreProgram, facts: &mut Facts) {
    for param in program.params.iter() {
        record_reference(scope, &param.name, facts);
    }
    for path in program.read_paths() {
        let mut segments = Vec::with_capacity(path.hops.len().saturating_add(2));
        segments.push(path.alias.as_str());
        for hop in &path.hops {
            segments.push(hop.as_str());
        }
        segments.push(path.property.as_str());
        let joined = segments.join(".");
        record_reference(scope, &joined, facts);
    }
}

pub(super) fn zen_facts(scope: &Scope<'_>, text: &str, facts: &mut Facts) {
    for name in zen_identifiers(text) {
        record_reference(scope, &name, facts);
    }
}

fn record_reference(scope: &Scope<'_>, name: &str, facts: &mut Facts) {
    match resolve_reference(scope, name) {
        Reference::Source(source) => {
            facts.sources.insert(source);
        }
        Reference::Opaque(edge) => {
            facts.opaque.insert(edge);
        }
        Reference::Ignored => {}
    }
}

fn resolve_reference(scope: &Scope<'_>, name: &str) -> Reference {
    let segments: Vec<&str> = name.split('.').collect();
    let (head, rest) = match segments.as_slice() {
        ["input", field, ..] => return Reference::Source(input_source(field)),
        ["slice", alias, rest @ ..] => (*alias, rest),
        [head, rest @ ..] => (*head, rest),
        [] => return Reference::Ignored,
    };
    if let Some(ty) = scope.aliases.get(head) {
        let property = if rest.is_empty() {
            "*".to_owned()
        } else {
            rest.join(".")
        };
        return Reference::Source(format!("{ty}.{property}"));
    }
    if !rest.is_empty() {
        return Reference::Opaque(format!("unresolved reference `{name}`"));
    }
    if BTreeSet::contains(&scope.inputs, head) {
        Reference::Source(input_source(head))
    } else {
        Reference::Ignored
    }
}

fn zen_identifiers(text: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let mut current = String::new();
    let mut quote = None;
    for ch in text.chars() {
        if let Some(open) = quote {
            if ch == open {
                quote = None;
            }
            continue;
        }
        if ch.is_ascii_alphanumeric() || ch == '_' || ch == '.' {
            current.push(ch);
            continue;
        }
        take_identifier(&mut current, &mut out);
        if ch == '"' || ch == '\'' {
            quote = Some(ch);
        }
    }
    take_identifier(&mut current, &mut out);
    out
}

fn take_identifier(current: &mut String, out: &mut BTreeSet<String>) {
    let word = std::mem::take(current);
    let trimmed = word.trim_matches('.');
    if trimmed.starts_with(|ch: char| ch.is_ascii_alphabetic() || ch == '_') {
        out.insert(trimmed.to_owned());
    }
}
