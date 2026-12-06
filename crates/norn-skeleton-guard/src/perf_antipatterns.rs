//! Finds repeated scans, allocations and SQL calls in production loops.

use syn::visit::{self, Visit};
use syn::{Expr, ExprCall, ExprMethodCall, Item, Lit};

use crate::production_ast::{node_is_production, production_members, production_node};
use crate::source_guards::{Allowance, Allowances, Occurrences};

pub(crate) const GUARD: &str = "perf-antipatterns";
pub(crate) const BASELINE: &str = "crates/norn-skeleton-guard/perf-antipattern-baseline.json";

pub(crate) struct Scan<'a, 'source> {
    findings: &'a mut Occurrences<'source>,
    allowances: &'a Allowances,
    repeated: bool,
}

impl<'a, 'source> Scan<'a, 'source> {
    pub(crate) fn new(findings: &'a mut Occurrences<'source>, allowances: &'a Allowances) -> Self {
        Self {
            findings,
            allowances,
            repeated: false,
        }
    }

    fn repeat(&mut self, visit: impl FnOnce(&mut Self)) {
        let outside = std::mem::replace(&mut self.repeated, true);
        visit(self);
        self.repeated = outside;
    }

    fn record(&mut self, span: proc_macro2::Span, rule: &'static str, call: &str) {
        let line = span.start().line;
        if !self.allowances.allows(Allowance::Perf, line)
            && (rule != "loop-sql" || !self.allowances.allows(Allowance::Sql, line))
        {
            self.findings
                .record(span, rule, &format!("{call} is repeated inside a loop"));
        }
    }
}

#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "only grouping and borrowing wrap a receiver"
)]
fn peel(expr: &Expr) -> &Expr {
    match expr {
        Expr::Paren(expr) => peel(&expr.expr),
        Expr::Group(expr) => peel(&expr.expr),
        Expr::Reference(expr) => peel(&expr.expr),
        _ => expr,
    }
}

fn string_literal(expr: &Expr) -> bool {
    matches!(peel(expr), Expr::Lit(expr) if matches!(expr.lit, Lit::Char(_) | Lit::Str(_)))
}

fn path_suffix(path: &syn::Path, parent: &str, leaf: &str) -> bool {
    let mut segments = path.segments.iter().rev();
    segments.next().is_some_and(|segment| segment.ident == leaf)
        && segments
            .next()
            .is_some_and(|segment| segment.ident == parent)
}

fn known_contains_receiver(expr: &Expr) -> bool {
    let expr = peel(expr);
    if let Expr::Lit(expr) = expr {
        return matches!(expr.lit, Lit::Str(_));
    }
    let Expr::Call(call) = expr else { return false };
    let Expr::Path(path) = peel(&call.func) else {
        return false;
    };
    path.path
        .segments
        .iter()
        .rev()
        .nth(1)
        .is_some_and(|parent| {
            matches!(
                parent.ident.to_string().as_str(),
                "HashSet" | "BTreeSet" | "HashMap" | "BTreeMap" | "String" | "str"
            )
        })
}

fn method_rule(call: &ExprMethodCall, method: &str) -> Option<&'static str> {
    match method {
        "query_row" | "query_map" | "prepare" | "execute" => Some("loop-sql"),
        "sort"
        | "sort_by"
        | "sort_by_key"
        | "sort_unstable"
        | "sort_unstable_by"
        | "sort_unstable_by_key" => Some("loop-heavy-work"),
        "find" | "position" | "any" if matches!(peel(&call.receiver), Expr::MethodCall(iter) if iter.method == "iter") => {
            Some("loop-linear-scan")
        }
        "retain" => Some("loop-linear-scan"),
        "contains"
            if !known_contains_receiver(&call.receiver)
                && !call.args.first().is_some_and(string_literal) =>
        {
            Some("loop-linear-scan")
        }
        "remove"
            if matches!(call.args.first().map(peel),
            Some(Expr::Lit(expr)) if matches!(&expr.lit, Lit::Int(index) if index.base10_parse::<u64>().is_ok_and(|value| value == 0))) =>
        {
            Some("loop-linear-scan")
        }
        _ => None,
    }
}

impl<'ast> Visit<'ast> for Scan<'_, '_> {
    production_members!();
    production_node!(visit_expr, Expr);

    fn visit_item(&mut self, item: &'ast Item) {
        if node_is_production(item) {
            let outside = std::mem::replace(&mut self.repeated, false);
            visit::visit_item(self, item);
            self.repeated = outside;
        }
    }

    fn visit_expr_for_loop(&mut self, node: &'ast syn::ExprForLoop) {
        self.visit_expr(&node.expr);
        self.repeat(|this| {
            this.visit_pat(&node.pat);
            this.visit_block(&node.body);
        });
    }

    fn visit_expr_while(&mut self, node: &'ast syn::ExprWhile) {
        self.repeat(|this| visit::visit_expr_while(this, node));
    }

    fn visit_expr_loop(&mut self, node: &'ast syn::ExprLoop) {
        self.repeat(|this| visit::visit_expr_loop(this, node));
    }

    fn visit_expr_call(&mut self, call: &'ast ExprCall) {
        if self.repeated
            && let Expr::Path(path) = peel(&call.func)
        {
            let heavy = if path_suffix(&path.path, "Regex", "new") {
                Some("Regex::new")
            } else if path_suffix(&path.path, "serde_json", "to_value") {
                Some("serde_json::to_value")
            } else {
                None
            };
            if let Some(heavy) = heavy
                && let Some(segment) = path.path.segments.first()
            {
                self.record(segment.ident.span(), "loop-heavy-work", heavy);
            }
        }
        visit::visit_expr_call(self, call);
    }

    fn visit_expr_method_call(&mut self, call: &'ast ExprMethodCall) {
        let method = call.method.to_string();
        if self.repeated
            && let Some(rule) = method_rule(call, &method)
        {
            self.record(call.method.span(), rule, &method);
        }
        if matches!(
            method.as_str(),
            "map" | "filter" | "for_each" | "flat_map" | "filter_map"
        ) {
            self.visit_expr(&call.receiver);
            for arg in &call.args {
                if matches!(peel(arg), Expr::Closure(_)) {
                    self.repeat(|this| this.visit_expr(arg));
                } else {
                    self.visit_expr(arg);
                }
            }
        } else {
            visit::visit_expr_method_call(self, call);
        }
    }
}
