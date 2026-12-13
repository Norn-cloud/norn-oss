//! Flags hardcoded empty slices/sets (`&[]`, `&BTreeSet::new()`) or hardcoded
//! `*::Unknown` passed into verification, grading, or policy boundary calls in
//! checker/WASM/CLI/API crates unless explicitly annotated with
//! `// norn-guard: allow-stub-boundary-arg`.

use proc_macro2::Span;
use syn::visit::{self, Visit};
use syn::{Expr, ExprCall, ExprMethodCall, ExprReference};

use crate::production_ast::{production_members, production_node};
use crate::source_guards::{Allowance, Allowances, Occurrences, Rule, occurrence};

pub(crate) const GUARD: &str = "no-stub-boundary-args";

const TARGET_CRATES: [&str; 4] = ["norn-checker-wasm", "norn-cli", "norn-api", "norn-checker"];

const BOUNDARY_PREFIXES: [&str; 13] = [
    "grade_rules",
    "grades_sidecar",
    "rule_grades",
    "classify_law",
    "law_honesty",
    "prove_",
    "verify_",
    "analyze_obligations",
    "check_lifecycles",
    "check_values",
    "rules_with_pin_findings",
    "rules_with_base",
    "evaluate_policy",
];

pub(crate) fn scans(krate: &str) -> bool {
    TARGET_CRATES.contains(&krate)
}

fn is_boundary_callee(ident: &str) -> bool {
    BOUNDARY_PREFIXES
        .iter()
        .any(|prefix| ident.starts_with(prefix))
}

fn stub_arg_label(expr: &Expr) -> Option<(&'static str, Span)> {
    if let Expr::Reference(ExprReference {
        and_token,
        expr: inner,
        ..
    }) = expr
    {
        if let Expr::Array(array) = inner.as_ref()
            && array.elems.is_empty()
        {
            return Some(("&[]", and_token.span));
        }
        if let Expr::Call(call) = inner.as_ref() {
            return empty_collection_label(call, true).map(|label| (label, and_token.span));
        }
        if let Expr::Index(index) = inner.as_ref()
            && let Expr::Array(array) = index.expr.as_ref()
            && array.elems.is_empty()
        {
            return Some(("&[][..]", and_token.span));
        }
        return None;
    }
    if let Expr::Call(call) = expr {
        return empty_collection_label(call, false)
            .map(|label| (label, call.paren_token.span.open()));
    }
    if let Expr::Path(path) = expr
        && path.qself.is_none()
    {
        let mut segments = path.path.segments.iter();
        let first = segments.next()?;
        let last = segments.next_back()?;
        if last.ident == "Unknown" && first.ident != "Unknown" {
            return Some(("*::Unknown", last.ident.span()));
        }
    }
    None
}

fn empty_collection_label(call: &ExprCall, borrowed: bool) -> Option<&'static str> {
    if !call.args.is_empty() {
        return None;
    }
    let Expr::Path(path) = call.func.as_ref() else {
        return None;
    };
    let mut segs = path.path.segments.iter().rev();
    let method = segs.next()?;
    let ty = segs.next()?;
    if method.ident != "new" {
        return None;
    }
    match (ty.ident.to_string().as_str(), borrowed) {
        ("BTreeSet", true) => Some("&BTreeSet::new()"),
        ("BTreeSet", false) => Some("BTreeSet::new()"),
        ("BTreeMap", true) => Some("&BTreeMap::new()"),
        ("BTreeMap", false) => Some("BTreeMap::new()"),
        ("HashSet", true) => Some("&HashSet::new()"),
        ("HashSet", false) => Some("HashSet::new()"),
        ("HashMap", true) => Some("&HashMap::new()"),
        ("HashMap", false) => Some("HashMap::new()"),
        _ => None,
    }
}

pub(crate) struct Scan<'a> {
    pub(crate) findings: &'a mut Occurrences,
    pub(crate) allowances: &'a Allowances,
}

impl Scan<'_> {
    fn check_args<'a>(&mut self, callee: &str, args: impl Iterator<Item = &'a Expr>) {
        for arg in args {
            let Some((label, span)) = stub_arg_label(arg) else {
                continue;
            };
            let line = span.start().line;
            if !self.allowances.allows(Allowance::StubBoundary, line) {
                self.findings.push(occurrence(
                    span,
                    Rule::StubBoundary,
                    format!("hardcoded stub argument `{label}` passed to `{callee}`"),
                ));
            }
        }
    }
}

impl<'ast> Visit<'ast> for Scan<'_> {
    production_members!();
    production_node!(visit_item, Item);
    production_node!(visit_expr, Expr);

    fn visit_expr_call(&mut self, call: &'ast ExprCall) {
        if let Expr::Path(path) = call.func.as_ref()
            && let Some(segment) = path.path.segments.last()
        {
            let ident = segment.ident.to_string();
            if is_boundary_callee(&ident) {
                self.check_args(&ident, call.args.iter());
            }
        }
        visit::visit_expr_call(self, call);
    }

    fn visit_expr_method_call(&mut self, call: &'ast ExprMethodCall) {
        let ident = call.method.to_string();
        if is_boundary_callee(&ident) {
            self.check_args(&ident, call.args.iter());
        }
        visit::visit_expr_method_call(self, call);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::source_guards::Allowances;
    use hegel::{Database, HealthCheck, Hegel, Settings, generators as gs};

    #[test]
    fn flags_stub_boundary_args_and_honors_allowance() {
        Hegel::new(|tc| {
            let (boundary, as_method) = tc.draw(hegel::tuples!(gs::booleans(), gs::booleans()));
            let allowed = tc.draw(gs::booleans());
            let idx = tc
                .draw(gs::integers::<usize>().max_value(BOUNDARY_PREFIXES.len().saturating_sub(1)));
            let suffix = tc.draw(gs::from_regex("[a-z_]{0,4}"));
            let args = tc.draw(gs::vecs(gs::integers::<u8>().max_value(4)).max_size(4));
            let callee = if boundary {
                format!("{}{suffix}", BOUNDARY_PREFIXES[idx])
            } else {
                format!("normal_{suffix}")
            };
            let forms = [
                "&[]",
                "&BTreeSet::new()",
                "BTreeMap::new()",
                "Status::Unknown",
                "live",
            ];
            let arg_list = args
                .iter()
                .map(|&k| forms[usize::from(k)])
                .collect::<Vec<_>>()
                .join(", ");
            let note = if allowed {
                "// norn-guard: allow-stub-boundary-arg\n"
            } else {
                ""
            };
            let recv = if as_method { "x." } else { "" };
            let src = format!("fn f() {{\n{note}{recv}{callee}({arg_list});\n}}");
            let (allowances, mut findings) = (Allowances::scan_for_test(&src), Vec::new());
            Scan {
                findings: &mut findings,
                allowances: &allowances,
            }
            .visit_file(&syn::parse_file(&src).unwrap());
            let stubs = args.iter().filter(|&&k| k < 4).count();
            assert_eq!(findings.len(), if boundary && !allowed { stubs } else { 0 });
        })
        .settings(
            Settings::new()
                .test_cases(16)
                .database(Database::Disabled)
                .suppress_health_check([HealthCheck::TooSlow]),
        )
        .run();
    }
}
