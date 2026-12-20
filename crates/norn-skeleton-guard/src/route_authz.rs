use std::collections::{BTreeMap, BTreeSet};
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
    matches!(krate, "norn-api" | "norn-cell-rivet")
}

pub(crate) type Routes = BTreeMap<(String, String), (String, String)>;

fn at(rule: &'static str, file: &Path, line: usize, msg: &str) -> Violation {
    violation(rule, format!("{}:{line}: {msg}", file.display()))
}

#[expect(clippy::wildcard_enum_match_arm, reason = "limited syntax form")]
fn string(expr: &Expr) -> Option<&LitStr> {
    match expr {
        Expr::Lit(l) => {
            if let Lit::Str(v) = &l.lit {
                Some(v)
            } else {
                None
            }
        }
        Expr::Paren(p) => string(&p.expr),
        _ => None,
    }
}

#[expect(clippy::wildcard_enum_match_arm, reason = "limited syntax form")]
fn table_entries(file: &syn::File) -> Option<&syn::ExprArray> {
    let expr = file.items.iter().find_map(|item| match item {
        syn::Item::Const(i) if i.ident == "ROUTE_TABLE" && production(&i.attrs) => {
            Some(i.expr.as_ref())
        }
        syn::Item::Static(i) if i.ident == "ROUTE_TABLE" && production(&i.attrs) => {
            Some(i.expr.as_ref())
        }
        _ => None,
    })?;
    match expr {
        Expr::Reference(r) => {
            if let Expr::Array(a) = r.expr.as_ref() {
                Some(a)
            } else {
                None
            }
        }
        Expr::Array(a) => Some(a),
        _ => None,
    }
}

fn variant<'a>(expr: &'a Expr, kind: &str) -> Option<&'a syn::Ident> {
    let Expr::Path(e) = expr else { return None };
    if e.qself.is_some() || e.path.segments.len() != 2 {
        return None;
    }
    let mut s = e.path.segments.iter();
    let (owner, var) = (s.next()?, s.next()?);
    (owner.ident == kind && owner.arguments.is_empty() && var.arguments.is_empty())
        .then_some(&var.ident)
}

pub(crate) fn validate_table(file: &syn::File, out: &mut Vec<Violation>) -> Routes {
    let mut routes = Routes::new();
    let Some(entries) = table_entries(file).filter(|a| !a.elems.is_empty()) else {
        out.push(at(
            "route-table-invalid",
            Path::new(TABLE),
            1,
            "ROUTE_TABLE empty",
        ));
        return routes;
    };
    for entry in &entries.elems {
        let Expr::Struct(meta) = entry else {
            let ln = entries.bracket_token.span.open().start().line;
            out.push(at(
                "route-table-invalid",
                Path::new(TABLE),
                ln,
                "expected RouteMeta",
            ));
            continue;
        };
        let ln = meta
            .path
            .segments
            .first()
            .map_or(1, |s| s.ident.span().start().line);
        let diag = |r, m| at(r, Path::new(TABLE), ln, m);
        if !meta.path.is_ident("RouteMeta") || !production(&meta.attrs) {
            out.push(diag("route-table-invalid", "expected production RouteMeta"));
            continue;
        }
        let field = |name| {
            meta.fields.iter().find_map(|f| match &f.member {
                syn::Member::Named(id) if id == name && f.attrs.is_empty() => Some(&f.expr),
                syn::Member::Named(_) | syn::Member::Unnamed(_) => None,
            })
        };
        let method = field("method").and_then(string).map(LitStr::value);
        let tpl = field("template").and_then(string).map(LitStr::value);
        let effect = field("effect").and_then(|e| variant(e, "RouteEffect"));
        if !effect.is_some_and(|e| e == "Reads" || e == "Commits") {
            out.push(diag(
                "route-effect-invalid",
                "RouteMeta needs RouteEffect::Reads|Commits",
            ));
        }
        let authz = field("authz").and_then(|e| variant(e, "AuthzPolicy"));
        match authz {
            Some(p) if p == "CellAuthz" => {}
            Some(p) if p == "PublicHealth" => {
                if method.as_deref() != Some("GET")
                    || !matches!(tpl.as_deref(), Some("/healthz" | "/readyz"))
                {
                    out.push(diag(
                        "route-public-unapproved",
                        "PublicHealth only for GET /healthz or /readyz",
                    ));
                }
            }
            _ => out.push(diag(
                "route-authz-invalid",
                "RouteMeta needs explicit AuthzPolicy",
            )),
        }
        match (method, tpl) {
            (Some(m), Some(t)) if METHODS.contains(&m.as_str()) && t.starts_with('/') => {
                let policy = (
                    authz.map_or_default(ToString::to_string),
                    effect.map_or_default(ToString::to_string),
                );
                if routes.insert((m.clone(), t.clone()), policy).is_some() {
                    out.push(diag("route-table-invalid", &format!("duplicate {m} {t}")));
                }
            }
            _ => out.push(diag("route-table-invalid", "invalid method or template")),
        }
    }
    routes
}

pub(crate) fn template_matches(template: &str, path: &str) -> bool {
    let (mut ts, mut ps) = (template.split('/'), path.split('/'));
    loop {
        match (ts.next(), ps.next()) {
            (Some("*"), Some(a)) => return !a.is_empty() || ps.next().is_some(),
            (Some(t), Some(a)) if t == a => {}
            (Some(t), Some(a)) if !a.is_empty() => {
                let bad = t
                    .strip_prefix('{')
                    .and_then(|r| r.split_once('}'))
                    .is_none_or(|(_, s)| a.strip_suffix(s).is_none_or(str::is_empty));
                if bad {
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
    pub(crate) line: usize,
    pub(crate) method: Option<String>,
    pub(crate) path: String,
}

#[derive(Default)]
struct Dispatches {
    found: BTreeSet<Dispatch>,
    method: Option<String>,
    err: Option<syn::Error>,
}

#[expect(clippy::wildcard_enum_match_arm, reason = "limited syntax form")]
fn component(expr: &Expr, name: &str) -> bool {
    match expr {
        Expr::Path(p) => p.path.is_ident(name),
        Expr::Field(f) => matches!(&f.member, syn::Member::Named(id) if id == name),
        Expr::MethodCall(c) if c.method == "as_str" || c.method == "as_ref" => {
            component(&c.receiver, name)
        }
        Expr::MethodCall(c) if c.method == "path" && name == "path" => ["uri", "request", "req"]
            .iter()
            .any(|n| component(&c.receiver, n)),
        Expr::MethodCall(c) => c.method == name && name != "path" && name != "pathname",
        Expr::Paren(p) => component(&p.expr, name),
        Expr::Reference(r) => component(&r.expr, name),
        _ => false,
    }
}

#[expect(clippy::wildcard_enum_match_arm, reason = "limited syntax form")]
fn alternatives(pat: &Pat, visit: &mut impl FnMut(&Pat)) {
    match pat {
        Pat::Or(p) => {
            for c in &p.cases {
                alternatives(c, visit);
            }
        }
        Pat::Paren(p) => alternatives(&p.pat, visit),
        Pat::Reference(p) => alternatives(&p.pat, visit),
        _ => visit(pat),
    }
}

fn verb(name: &str) -> Option<String> {
    let m = name.to_ascii_uppercase();
    METHODS.contains(&m.as_str()).then_some(m)
}

#[expect(clippy::wildcard_enum_match_arm, reason = "limited syntax form")]
fn method_pattern(pat: &Pat) -> Option<String> {
    match pat {
        Pat::Lit(l) => {
            if let Lit::Str(m) = &l.lit {
                verb(&m.value())
            } else {
                None
            }
        }
        Pat::Path(p) => {
            let mut s = p.path.segments.iter().rev();
            let m = s.next()?;
            (s.next()?.ident == "Method").then(|| verb(&m.ident.to_string()))?
        }
        _ => None,
    }
}

fn compared_method(expr: &Expr) -> Option<String> {
    let Expr::Binary(eq) = expr else { return None };
    if !matches!(eq.op, syn::BinOp::Eq(_)) {
        return None;
    }
    [(&eq.left, &eq.right), (&eq.right, &eq.left)]
        .into_iter()
        .find_map(|(inp, val)| {
            if !component(inp, "method") {
                return None;
            }
            if let Expr::Path(p) = val.as_ref() {
                let mut s = p.path.segments.iter().rev();
                let m = s.next()?;
                if s.next()?.ident == "Method" {
                    return verb(&m.ident.to_string());
                }
            }
            string(val).and_then(|l| verb(&l.value()))
        })
}

#[expect(clippy::wildcard_enum_match_arm, reason = "limited syntax form")]
fn builder_methods(expr: &Expr, methods: &mut BTreeSet<String>) {
    match expr {
        Expr::Call(c) => {
            if let Expr::Path(p) = c.func.as_ref()
                && let Some(seg) = p.path.segments.last()
                && let Some(m) = verb(&seg.ident.to_string())
            {
                methods.insert(m);
            }
        }
        Expr::MethodCall(c) => {
            if let Some(m) = verb(&c.method.to_string()) {
                methods.insert(m);
            }
            builder_methods(&c.receiver, methods);
        }
        Expr::Paren(p) => builder_methods(&p.expr, methods),
        _ => {}
    }
}

impl Dispatches {
    fn push(&mut self, method: Option<String>, lit: &LitStr) {
        let path = lit.value();
        if path.starts_with('/') {
            self.found.insert(Dispatch {
                line: lit.span().start().line,
                method: method.or_else(|| self.method.clone()),
                path,
            });
        }
    }

    fn paths(&mut self, pat: &Pat, method: Option<&str>) {
        alternatives(pat, &mut |p| {
            if let Pat::Lit(l) = p
                && let Lit::Str(s) = &l.lit
            {
                self.push(method.map(str::to_owned), s);
            }
        });
    }

    fn pattern(&mut self, input: &Expr, pat: &Pat) {
        if component(input, "path") || component(input, "pathname") {
            self.paths(pat, None);
        }
        alternatives(pat, &mut |p| {
            if let Pat::Tuple(t) = p
                && t.elems.len() == 2
                && let (Some(l), Some(r)) = (t.elems.first(), t.elems.last())
            {
                for (m, path) in [(l, r), (r, l)] {
                    alternatives(m, &mut |mp| self.paths(path, method_pattern(mp).as_deref()));
                }
            }
        });
    }
}

struct RouteDecl {
    attrs: Vec<syn::Attribute>,
    method: LitStr,
    path: LitStr,
}
impl Parse for RouteDecl {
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
            return Err(tuple.error("expected (method, path)"));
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
        for arm in expr.arms.iter().filter(|a| production(&a.attrs)) {
            self.method = arm
                .guard
                .as_ref()
                .and_then(|(_, g)| compared_method(g))
                .or_else(|| method_pattern(&arm.pat))
                .or_else(|| outer.clone());
            self.pattern(&expr.expr, &arm.pat);
            if let Some((_, g)) = &arm.guard {
                self.visit_expr(g);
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
            for (inp, lit) in [(&expr.left, &expr.right), (&expr.right, &expr.left)] {
                if (component(inp, "path") || component(inp, "pathname"))
                    && let Some(l) = string(lit)
                {
                    self.push(None, l);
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
            for m in methods {
                self.push(Some(m), path);
            }
        }
        visit::visit_expr_method_call(self, call);
    }

    fn visit_macro(&mut self, mac: &'ast syn::Macro) {
        if mac.path.is_ident("routes") {
            let res = mac.parse_body_with(
                syn::punctuated::Punctuated::<RouteDecl, Token![,]>::parse_terminated,
            );
            match res {
                Ok(ds) => {
                    for r in ds.iter().filter(|r| production(&r.attrs)) {
                        self.push(Some(r.method.value()), &r.path);
                    }
                }
                Err(e) => self.err = Some(e),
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
    let mut d = Dispatches::default();
    if text.contains("\"/") {
        d.visit_file(file);
    }
    d.err.map_or_else(|| Ok(d.found.into_iter().collect()), Err)
}

pub(crate) fn declared_routes(root: &Path, out: &mut Vec<Violation>) -> Result<Routes, String> {
    let file = syn::parse_file(&read(&root.join(TABLE))?).map_err(|error| error.to_string())?;
    Ok(validate_table(&file, out))
}

pub(crate) fn check(root: &Path, graph: &ModuleGraph<'_>) -> Vec<Violation> {
    let mut out = Vec::new();
    let routes = match declared_routes(root, &mut out) {
        Ok(routes) => routes,
        Err(e) => return vec![at("route-table-invalid", Path::new(TABLE), 1, &e)],
    };
    for path in graph.production_files().keys().copied() {
        let skip = !source_crate(path).is_some_and(scans)
            || path == Path::new(TABLE)
            || path == Path::new("crates/norn-cell-rivet/src/conformance.rs")
            || path.starts_with("crates/norn-cell-rivet/src/conformance");
        if skip {
            continue;
        }
        let Some(file) = graph.file(path) else {
            continue;
        };
        for d in &file.facts.route_dispatches {
            let covered = routes.keys().any(|(m, t)| {
                d.method.as_ref().is_none_or(|n| n == m) && template_matches(t, &d.path)
            });
            if !covered {
                let m = d.method.as_deref().unwrap_or("route");
                out.push(at(
                    "route-dispatch-uncovered",
                    path,
                    d.line,
                    &format!("{m} {} uncovered", d.path),
                ));
            }
        }
    }
    out
}
