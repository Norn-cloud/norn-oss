use std::collections::BTreeMap;
use std::path::Path;

use crate::{Violation, violation};

const BACKLOG: &str = "crates/norn-skeleton-guard/src/typescript/backlog.rs";

type Rows = BTreeMap<String, BTreeMap<String, usize>>;

fn literal(expr: &syn::Expr) -> Option<&syn::Lit> {
    if let syn::Expr::Lit(syn::ExprLit { lit, .. }) = expr {
        Some(lit)
    } else {
        None
    }
}

fn row(expr: &syn::Expr) -> Option<(String, usize)> {
    if let syn::Expr::Tuple(tuple) = expr {
        let mut key = Vec::new();
        let mut count = 0;
        for item in &tuple.elems {
            let lit = literal(item)?;
            if let syn::Lit::Str(text) = lit {
                key.push(text.value());
            } else if let syn::Lit::Int(int) = lit {
                count = int.base10_parse().ok()?;
            } else {
                return None;
            }
        }
        return Some((key.join(" "), count));
    }
    if let Some(syn::Lit::Str(text)) = literal(expr) {
        return Some((text.value(), 0));
    }
    None
}

pub(super) fn rows(text: &str) -> Result<Rows, String> {
    let file = syn::parse_file(text).map_err(|err| format!("{BACKLOG}: {err}"))?;
    let mut rows = Rows::new();
    for item in &file.items {
        let syn::Item::Const(item) = item else {
            continue;
        };
        let mut expr = &*item.expr;
        if let syn::Expr::Reference(reference) = expr {
            expr = &reference.expr;
        }
        let syn::Expr::Array(array) = expr else {
            return Err(format!(
                "{BACKLOG}: {} must be an array literal",
                item.ident
            ));
        };
        let entries = rows.entry(item.ident.to_string()).or_default();
        for element in &array.elems {
            let (key, count) = row(element)
                .ok_or_else(|| format!("{BACKLOG}: {} holds a non-literal row", item.ident))?;
            entries.insert(key, count);
        }
    }
    Ok(rows)
}

pub(super) fn growth(old: &Rows, current: &Rows) -> Vec<Violation> {
    let mut findings = Vec::new();
    for (name, entries) in current {
        for (key, count) in entries {
            let prior = old.get(name).and_then(|rows| rows.get(key));
            if prior.is_none_or(|prior| count > prior) {
                findings.push(violation(
                    super::GUARD,
                    format!("{BACKLOG}: {name} may only shrink, found {key} {count}"),
                ));
            }
        }
    }
    findings
}

pub(super) fn check(root: &Path, base: Option<&str>) -> Result<Vec<Violation>, String> {
    let current = rows(&crate::workspace_policy::read(&root.join(BACKLOG))?)?;
    let Some(base) = base else {
        return Ok(Vec::new());
    };
    if crate::baseline_shrink::git(root, &["ls-tree", base, "--", BACKLOG])?.is_empty() {
        return Ok(Vec::new());
    }
    let old = rows(&crate::baseline_shrink::git(
        root,
        &["show", &format!("{base}:{BACKLOG}")],
    )?)?;
    Ok(growth(&old, &current))
}
