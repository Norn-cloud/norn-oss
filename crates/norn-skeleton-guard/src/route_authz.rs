//! Check explicit authorization markers against the cell route dispatch.

use std::collections::BTreeSet;
use std::path::Path;

use serde::{Deserialize, Serialize};
use syn::parse::{Parse, ParseStream};
use syn::visit::{self, Visit};
use syn::{Expr, Lit, LitStr, Pat, Token};

use crate::production_ast::{ModuleGraph, node_is_production, production, source_crate};
use crate::workspace_policy::read;
use crate::{Violation, violation};

pub(crate) const TABLE: &str = "crates/norn-api/src/route_table.rs";
const METHODS: [&str; 7] = ["GET", "POST", "PUT", "DELETE", "PATCH", "HEAD", "OPTIONS"];

pub(crate) fn scans(krate: &str) -> bool {
    matches!(krate, "norn-api" | "norn-cell-do" | "norn-cell-rivet")
}

type Routes = BTreeSet<(String, String)>;

fn at(rule: &'static str, file: &Path, line: usize, message: &str) -> Violation {
    violation(rule, format!("{}:{line}: {message}", file.display()))
}

#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "recognizes a limited Rust syntax form"
)]
fn string(expr: &Expr) -> Option<&LitStr> {
    match expr {
        Expr::Lit(literal) => match &literal.lit {
            Lit::Str(value) => Some(value),
            _ => None,
        },
        Expr::Paren(paren) => string(&paren.expr),
        _ => None,
    }
}

#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "recognizes a limited Rust syntax form"
)]
fn table_entries(file: &syn::File) -> Option<&syn::ExprArray> {
    let expr = file.items.iter().find_map(|item| match item {
        syn::Item::Const(item) if item.ident == "ROUTE_TABLE" && production(&item.attrs) => {
            Some(item.expr.as_ref())
        }
        syn::Item::Static(item) if item.ident == "ROUTE_TABLE" && production(&item.attrs) => {
            Some(item.expr.as_ref())
        }
        _ => None,
    })?;
    match expr {
        Expr::Reference(reference) => match reference.expr.as_ref() {
            Expr::Array(array) => Some(array),
            _ => None,
        },
        Expr::Array(array) => Some(array),
        _ => None,
    }
}

#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "recognizes a limited Rust syntax form"
)]
fn variant<'a>(expr: &'a Expr, kind: &str) -> Option<&'a syn::Ident> {
    match expr {
        Expr::Path(expr) if expr.qself.is_none() && expr.path.segments.len() == 2 => {
            let mut segments = expr.path.segments.iter();
            let owner = segments.next()?;
            let variant = segments.next()?;
            (owner.ident == kind && owner.arguments.is_empty() && variant.arguments.is_empty())
                .then_some(&variant.ident)
        }
        _ => None,
    }
}

fn validate_table(file: &syn::File, findings: &mut Vec<Violation>) -> Routes {
    let mut routes = Routes::new();
    let Some(entries) = table_entries(file).filter(|array| !array.elems.is_empty()) else {
        findings.push(at(
            "route-table-invalid",
            Path::new(TABLE),
            1,
            "ROUTE_TABLE must declare a non-empty literal array",
        ));
        return routes;
    };

    for entry in &entries.elems {
        let Expr::Struct(meta) = entry else {
            findings.push(at(
                "route-table-invalid",
                Path::new(TABLE),
                entries.bracket_token.span.open().start().line,
                "expected a RouteMeta literal",
            ));
            continue;
        };
        let line = meta
            .path
            .segments
            .first()
            .map_or(1, |segment| segment.ident.span().start().line);
        let diagnostic = |rule, message| at(rule, Path::new(TABLE), line, message);
        if !meta.path.is_ident("RouteMeta") || !production(&meta.attrs) {
            findings.push(diagnostic(
                "route-table-invalid",
                "expected a production RouteMeta literal",
            ));
            continue;
        }
        let field = |name| {
            meta.fields.iter().find_map(|field| match &field.member {
                syn::Member::Named(ident) if ident == name && field.attrs.is_empty() => {
                    Some(&field.expr)
                }
                syn::Member::Named(_) | syn::Member::Unnamed(_) => None,
            })
        };
        let method = field("method").and_then(string).map(LitStr::value);
        let template = field("template").and_then(string).map(LitStr::value);
        let policy = field("authz").and_then(|expr| variant(expr, "AuthzPolicy"));
        if !field("effect")
            .and_then(|expr| variant(expr, "RouteEffect"))
            .is_some_and(|effect| effect == "Reads" || effect == "Commits")
        {
            findings.push(diagnostic(
                "route-effect-invalid",
                "RouteMeta requires explicit RouteEffect::Reads or RouteEffect::Commits",
            ));
        }
        match policy {
            Some(policy) if policy == "CellAuthz" => {}
            Some(policy) if policy == "PublicHealth" => {
                if method.as_deref() != Some("GET") || template.as_deref() != Some("/healthz") {
                    findings.push(diagnostic(
                        "route-public-unapproved",
                        "PublicHealth is permitted only for GET /healthz",
                    ));
                }
            }
            _ => findings.push(diagnostic(
                "route-authz-invalid",
                "RouteMeta requires explicit AuthzPolicy::CellAuthz or AuthzPolicy::PublicHealth",
            )),
        }
        match (method, template) {
            (Some(method), Some(template))
                if METHODS.contains(&method.as_str()) && template.starts_with('/') =>
            {
                if !routes.insert((method.clone(), template.clone())) {
                    findings.push(diagnostic(
                        "route-table-invalid",
                        &format!("duplicate route {method} {template}"),
                    ));
                }
            }
            _ => findings.push(diagnostic(
                "route-table-invalid",
                "RouteMeta requires an uppercase HTTP method and a /-prefixed template",
            )),
        }
    }
    routes
}

/// Match the segments exactly as the runtime's `route_table::template_matches` does.
fn template_matches(template: &str, path: &str) -> bool {
    let mut templates = template.split('/');
    let mut actuals = path.split('/');
    loop {
        match (templates.next(), actuals.next()) {
            (Some("*"), Some(actual)) => return !actual.is_empty() || actuals.next().is_some(),
            (Some(template), Some(actual)) if template == actual => {}
            (Some(template), Some(actual)) if !actual.is_empty() => {
                let suffix = template
                    .strip_prefix('{')
                    .and_then(|rest| rest.split_once('}'));
                if !suffix.is_some_and(|(_, suffix)| {
                    actual
                        .strip_suffix(suffix)
                        .is_some_and(|prefix| !prefix.is_empty())
                }) {
                    return false;
                }
            }
            (None, None) => return true,
            (Some(_) | None, Some(_) | None) => return false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize)]
pub(crate) struct Dispatch {
    line: usize,
    method: Option<String>,
    path: String,
}

#[derive(Default)]
struct Dispatches {
    found: BTreeSet<Dispatch>,
    method: Option<String>,
    route_declaration_error: Option<syn::Error>,
}

#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "recognizes a limited Rust syntax form"
)]
fn component(expr: &Expr, name: &str) -> bool {
    match expr {
        Expr::Path(path) => path.path.is_ident(name),
        Expr::Field(field) => matches!(&field.member, syn::Member::Named(ident) if ident == name),
        Expr::MethodCall(call) if call.method == "as_str" || call.method == "as_ref" => {
            component(&call.receiver, name)
        }
        Expr::MethodCall(call) if call.method == "path" && name == "path" => {
            ["uri", "request", "req"]
                .iter()
                .any(|name| component(&call.receiver, name))
        }
        Expr::MethodCall(call) => call.method == name && name != "path" && name != "pathname",
        Expr::Paren(paren) => component(&paren.expr, name),
        Expr::Reference(reference) => component(&reference.expr, name),
        _ => false,
    }
}

fn path_expr(expr: &Expr) -> bool {
    component(expr, "path") || component(expr, "pathname")
}

#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "recognizes a limited Rust syntax form"
)]
fn alternatives(pattern: &Pat, visit: &mut impl FnMut(&Pat)) {
    match pattern {
        Pat::Or(pattern) => {
            for case in &pattern.cases {
                alternatives(case, visit);
            }
        }
        Pat::Paren(pattern) => alternatives(&pattern.pat, visit),
        Pat::Reference(pattern) => alternatives(&pattern.pat, visit),
        _ => visit(pattern),
    }
}

fn verb(name: &str) -> Option<String> {
    let method = name.to_ascii_uppercase();
    METHODS.contains(&method.as_str()).then_some(method)
}

#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "recognizes a limited Rust syntax form"
)]
fn method_pattern(pattern: &Pat) -> Option<String> {
    match pattern {
        Pat::Lit(literal) => match &literal.lit {
            Lit::Str(method) => verb(&method.value()),
            _ => None,
        },
        Pat::Path(path) => {
            let mut segments = path.path.segments.iter().rev();
            let method = segments.next()?;
            (segments.next()?.ident == "Method").then(|| verb(&method.ident.to_string()))?
        }
        _ => None,
    }
}

fn compared_method(expr: &Expr) -> Option<String> {
    let Expr::Binary(eq) = expr else {
        return None;
    };
    if !matches!(eq.op, syn::BinOp::Eq(_)) {
        return None;
    }
    [&eq.left, &eq.right]
        .into_iter()
        .zip([&eq.right, &eq.left])
        .find_map(|(input, value)| {
            if !component(input, "method") {
                return None;
            }
            if let Expr::Path(path) = value.as_ref() {
                let mut segments = path.path.segments.iter().rev();
                let method = segments.next()?;
                if segments.next()?.ident == "Method" {
                    return verb(&method.ident.to_string());
                }
            }
            string(value).and_then(|literal| verb(&literal.value()))
        })
}

#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "recognizes a limited Rust syntax form"
)]
fn builder_methods(expr: &Expr, methods: &mut BTreeSet<String>) {
    match expr {
        Expr::Call(call) => {
            if let Expr::Path(path) = call.func.as_ref()
                && let Some(segment) = path.path.segments.last()
                && let Some(method) = verb(&segment.ident.to_string())
            {
                methods.insert(method);
            }
        }
        Expr::MethodCall(call) => {
            if let Some(method) = verb(&call.method.to_string()) {
                methods.insert(method);
            }
            builder_methods(&call.receiver, methods);
        }
        Expr::Paren(paren) => builder_methods(&paren.expr, methods),
        _ => {}
    }
}

impl Dispatches {
    fn push(&mut self, method: Option<String>, literal: &LitStr) {
        let path = literal.value();
        if path.starts_with('/') {
            self.found.insert(Dispatch {
                line: literal.span().start().line,
                method: method.or_else(|| self.method.clone()),
                path,
            });
        }
    }

    fn paths(&mut self, pattern: &Pat, method: Option<&str>) {
        alternatives(pattern, &mut |pat| {
            if let Pat::Lit(literal) = pat
                && let Lit::Str(path) = &literal.lit
            {
                self.push(method.map(str::to_owned), path);
            }
        });
    }

    fn pattern(&mut self, input: &Expr, pattern: &Pat) {
        if path_expr(input) {
            self.paths(pattern, None);
        }
        alternatives(pattern, &mut |pat| {
            if let Pat::Tuple(tuple) = pat
                && tuple.elems.len() == 2
                && let (Some(left), Some(right)) = (tuple.elems.first(), tuple.elems.last())
            {
                for (method, path) in [(left, right), (right, left)] {
                    alternatives(method, &mut |method| {
                        self.paths(path, method_pattern(method).as_deref());
                    });
                }
            }
        });
    }
}

struct RouteDeclaration {
    attrs: Vec<syn::Attribute>,
    method: LitStr,
    path: LitStr,
}

impl Parse for RouteDeclaration {
    fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
        let attrs = input.call(syn::Attribute::parse_outer)?;
        input.parse::<syn::Ident>()?;
        input.parse::<Token![=>]>()?;
        let tuple;
        syn::parenthesized!(tuple in input);
        let method = tuple.parse()?;
        tuple.parse::<Token![,]>()?;
        let path = tuple.parse()?;
        if !tuple.is_empty() {
            return Err(tuple.error("expected a (method, path) pair"));
        }
        Ok(Self {
            attrs,
            method,
            path,
        })
    }
}

impl<'ast> Visit<'ast> for Dispatches {
    crate::production_ast::production_node!(visit_item, Item);
    crate::production_ast::production_attr_node!(visit_stmt_macro, StmtMacro);
    crate::production_ast::production_members!();

    fn visit_expr(&mut self, expr: &'ast Expr) {
        if node_is_production(expr) {
            visit::visit_expr(self, expr);
        }
    }

    fn visit_expr_match(&mut self, expr: &'ast syn::ExprMatch) {
        self.visit_expr(&expr.expr);
        let outer = self.method.take();
        for arm in expr.arms.iter().filter(|arm| production(&arm.attrs)) {
            self.method = arm
                .guard
                .as_ref()
                .and_then(|(_, guard)| compared_method(guard))
                .or_else(|| method_pattern(&arm.pat))
                .or_else(|| outer.clone());
            self.pattern(&expr.expr, &arm.pat);
            if let Some((_, guard)) = &arm.guard {
                self.visit_expr(guard);
            }
            self.visit_expr(&arm.body);
        }
        self.method = outer;
    }

    fn visit_expr_binary(&mut self, expr: &'ast syn::ExprBinary) {
        if matches!(expr.op, syn::BinOp::And(_)) {
            let outer = self.method.take();
            self.method = compared_method(&expr.right).or_else(|| outer.clone());
            self.visit_expr(&expr.left);
            self.method = compared_method(&expr.left).or_else(|| outer.clone());
            self.visit_expr(&expr.right);
            self.method = outer;
            return;
        }
        if matches!(expr.op, syn::BinOp::Eq(_)) {
            for (input, literal) in [(&expr.left, &expr.right), (&expr.right, &expr.left)] {
                if path_expr(input)
                    && let Some(literal) = string(literal)
                {
                    self.push(None, literal);
                }
            }
        }
        visit::visit_expr_binary(self, expr);
    }

    fn visit_expr_method_call(&mut self, call: &'ast syn::ExprMethodCall) {
        if call.method == "route"
            && let Some(path) = call.args.first().and_then(string)
        {
            let mut methods = BTreeSet::new();
            if let Some(router) = call.args.iter().nth(1) {
                builder_methods(router, &mut methods);
            }
            if methods.is_empty() {
                self.push(None, path);
            }
            for method in methods {
                self.push(Some(method), path);
            }
        }
        visit::visit_expr_method_call(self, call);
    }

    fn visit_macro(&mut self, mac: &'ast syn::Macro) {
        if mac.path.is_ident("routes") {
            let declarations = mac.parse_body_with(
                syn::punctuated::Punctuated::<RouteDeclaration, Token![,]>::parse_terminated,
            );
            match declarations {
                Ok(declarations) => {
                    for route in declarations.iter().filter(|route| production(&route.attrs)) {
                        self.push(Some(route.method.value()), &route.path);
                    }
                }
                Err(err) => self.route_declaration_error = Some(err),
            }
        } else if mac.path.is_ident("matches") {
            let _parsed = mac.parse_body_with(|input: ParseStream<'_>| {
                let expr = input.parse()?;
                input.parse::<Token![,]>()?;
                let pat = Pat::parse_multi_with_leading_vert(input)?;
                self.pattern(&expr, &pat);
                input.parse::<proc_macro2::TokenStream>()
            });
        }
        visit::visit_macro(self, mac);
    }
}

pub(crate) fn summarize(text: &str, file: &syn::File) -> syn::Result<Vec<Dispatch>> {
    let mut dispatches = Dispatches::default();
    if text.contains("\"/") {
        dispatches.visit_file(file);
    }
    match dispatches.route_declaration_error {
        Some(err) => Err(err),
        None => Ok(dispatches.found.into_iter().collect()),
    }
}

/// The conformance crate feature enables a synthetic test stage.
fn conformance(path: &Path) -> bool {
    path == Path::new("crates/norn-cell-rivet/src/conformance.rs")
        || path.starts_with("crates/norn-cell-rivet/src/conformance")
}

pub(crate) fn check(root: &Path, graph: &ModuleGraph<'_>) -> Vec<Violation> {
    let mut findings = Vec::new();
    let file = match read(&root.join(TABLE))
        .and_then(|source| syn::parse_file(&source).map_err(|err| err.to_string()))
    {
        Ok(file) => file,
        Err(err) => return vec![at("route-table-invalid", Path::new(TABLE), 1, &err)],
    };
    let routes = validate_table(&file, &mut findings);
    for path in graph.production_files().keys().copied() {
        if !source_crate(path).is_some_and(scans) || path == Path::new(TABLE) || conformance(path) {
            continue;
        }
        if let Some(file) = graph.file(path) {
            for dispatch in &file.facts.route_dispatches {
                if !routes.iter().any(|(method, template)| {
                    dispatch.method.as_ref().is_none_or(|name| name == method)
                        && template_matches(template, &dispatch.path)
                }) {
                    let method = dispatch.method.as_deref().unwrap_or("route");
                    findings.push(at(
                        "route-dispatch-uncovered",
                        path,
                        dispatch.line,
                        &format!("{method} {} has no ROUTE_TABLE entry", dispatch.path),
                    ));
                }
            }
        }
    }
    findings
}

#[cfg(test)]
mod tests {
    use super::*;
    use hegel::{Database, HealthCheck, Hegel, Settings, generators as gs};

    #[test]
    fn validates_route_table_and_collects_production_dispatches() {
        Hegel::new(|tc| {
            let method =
                ["GET", "POST", "DELETE"][usize::from(tc.draw(gs::integers::<u8>().max_value(2)))];
            let (healthz, public) = tc.draw(hegel::tuples!(gs::booleans(), gs::booleans()));
            let (good_effect, dup) = tc.draw(hegel::tuples!(gs::booleans(), gs::booleans()));
            let guarded = tc.draw(gs::booleans());
            let seg = tc.draw(gs::from_regex("[a-z]{1,4}"));
            let tpl = if healthz { "/healthz" } else { "/items" };
            let authz = if public { "PublicHealth" } else { "CellAuthz" };
            let effect = if good_effect { "Reads" } else { "Bad" };
            let extra = if dup {
                format!(", RouteMeta {{ method: \"{method}\", template: \"{tpl}\", authz: AuthzPolicy::CellAuthz, effect: RouteEffect::Reads }}")
            } else {
                String::new()
            };
            let table = format!(
                "const ROUTE_TABLE: &[RouteMeta] = &[RouteMeta {{ method: \"{method}\", template: \"{tpl}\", authz: AuthzPolicy::{authz}, effect: RouteEffect::{effect} }}{extra}];"
            );
            let mut found = Vec::new();
            assert_eq!(validate_table(&syn::parse_file(&table).unwrap(), &mut found).len(), 1);
            let want: Vec<&str> = [
                (!good_effect).then_some("route-effect-invalid"),
                (public && (method != "GET" || !healthz)).then_some("route-public-unapproved"),
                dup.then_some("route-table-invalid"),
            ]
            .into_iter()
            .flatten()
            .collect();
            assert_eq!(found.iter().map(|v| v.rule).collect::<Vec<_>>(), want);
            let live = if guarded {
                format!("if method == Method::{method} && path == \"/{seg}\" {{}}")
            } else {
                String::new()
            };
            let src = format!("fn d() {{ {live} }} #[cfg(test)] fn t() {{ if path == \"/x\" {{}} }}");
            let dispatches = summarize(&src, &syn::parse_file(&src).unwrap()).unwrap();
            assert_eq!(dispatches.len(), usize::from(guarded));
            if let Some(hit) = dispatches.first() {
                assert_eq!(hit.method.as_deref(), Some(method));
                assert_eq!(hit.path, format!("/{seg}"));
            }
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
