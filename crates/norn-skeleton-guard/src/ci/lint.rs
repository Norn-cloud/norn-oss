//! Cargo-free syntactic lint and configuration checks.

use std::path::{Path, PathBuf};

use proc_macro2::{Delimiter, Span, TokenStream, TokenTree};
use ra_ap_rustc_lexer::{Cursor, FrontmatterAllowed, TokenKind};
use serde::{Deserialize, Serialize};
use syn::punctuated::Punctuated;
use syn::visit::{self, Visit};
use syn::{Expr, Meta, Token};

use crate::ci::cache::lint_summaries;
use crate::production_ast::{production_members, production_node};
use crate::{Violation, violation};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum Rule {
    SimilarBinding,
    AssertEmpty,
    GateFunctionLength,
    AllowWithoutReason,
    UnsafeCode,
    BareDocUrl,
    FormatPushString,
    UncheckedCountSum,
    StringIndexWrite,
    DiscardedError,
    VerusAdmitOrAssumeFalse,
}

impl Rule {
    const fn label(self) -> &'static str {
        match self {
            Self::SimilarBinding => "similar-binding",
            Self::AssertEmpty => "assert-empty",
            Self::GateFunctionLength => "guard-function-length",
            Self::AllowWithoutReason => "allow-without-reason",
            Self::UnsafeCode => "unsafe-code",
            Self::BareDocUrl => "bare-doc-url",
            Self::FormatPushString => "format-push-string",
            Self::UncheckedCountSum => "unchecked-count-sum",
            Self::StringIndexWrite => "string-index-write",
            Self::DiscardedError => "discarded-error",
            Self::VerusAdmitOrAssumeFalse => "verus-admit-or-assume-false",
        }
    }

    const fn detail(self) -> &'static str {
        match self {
            Self::AssertEmpty => {
                "compare with the empty value using assert_eq! or assert_ne! when possible to show the actual value"
            }
            Self::SimilarBinding => {
                "local name differs from a parameter by one letter. Check clippy::similar_names"
            }
            Self::GateFunctionLength => {
                "guard function exceeds 100 nonblank body lines excluding line comments"
            }
            Self::AllowWithoutReason => "add a reason to the allow attribute",
            Self::UnsafeCode => "unsafe Rust syntax",
            Self::BareDocUrl => "wrap the URL in angle brackets or use a Markdown link",
            Self::FormatPushString => "write formatted text directly to the string",
            Self::DiscardedError => {
                "map_err discards the source when constructing a replacement error"
            }
            Self::StringIndexWrite => {
                "use checked mutation such as as_object_mut()?.insert(...) instead of string indexing (clippy::indexing_slicing)"
            }
            Self::UncheckedCountSum => {
                "adding a length and iterator count requires explicit overflow handling"
            }
            Self::VerusAdmitOrAssumeFalse => "replace the Verus proof escape with a proof",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Hit(Rule, usize, usize);

impl Hit {
    fn new(rule: Rule, span: Span) -> Self {
        let start = span.start();
        Self(rule, start.line, start.column.saturating_add(1))
    }

    pub(crate) fn violation(&self, file: &Path) -> Violation {
        let Self(rule, line, column) = self;
        violation(
            rule.label(),
            format!("{}:{line}:{column}: {}", file.display(), rule.detail()),
        )
    }
}

#[derive(Default)]
struct Lints<'a> {
    gate_lines: Option<Vec<&'a str>>,
    hits: Vec<Hit>,
    in_fence: bool,
}

impl Lints<'_> {
    fn check_function(&mut self, signature: &syn::Signature, body: &syn::Block) {
        let parameters: Vec<_> = signature
            .inputs
            .iter()
            .filter_map(|arg| {
                let syn::FnArg::Typed(arg) = arg else {
                    return None;
                };
                let syn::Pat::Ident(id) = arg.pat.as_ref() else {
                    return None;
                };
                Some(id.ident.to_string())
            })
            .collect();
        for statement in &body.stmts {
            let syn::Stmt::Local(local) = statement else {
                continue;
            };
            let syn::Pat::Ident(id) = &local.pat else {
                continue;
            };
            let name = id.ident.to_string();
            if name.len() >= 5
                && name.is_ascii()
                && parameters.iter().any(|arg| {
                    arg.len() == name.len()
                        && arg
                            .bytes()
                            .zip(name.bytes())
                            .filter(|(a, b)| a != b)
                            .take(2)
                            .count()
                            == 1
                })
            {
                self.hits
                    .push(Hit::new(Rule::SimilarBinding, id.ident.span()));
            }
        }
        let Some(lines) = &self.gate_lines else {
            return;
        };
        let braces = body.brace_token.span;
        let start = braces.open().start().line;
        let end = braces.close().start().line.saturating_sub(1);
        if end.saturating_sub(start) > 100
            && let Some(interior) = lines.get(start..end)
            && interior
                .iter()
                .filter(|line| {
                    let text = line.trim();
                    !text.is_empty() && !text.starts_with("//")
                })
                .nth(100)
                .is_some()
        {
            self.hits
                .push(Hit::new(Rule::GateFunctionLength, signature.ident.span()));
        }
    }

    fn attribute(&mut self, meta: &Meta) {
        if let Meta::List(list) = meta {
            let path = &list.path;
            if path.is_ident("allow") {
                let reason = list.parse_args_with(Punctuated::<Meta, Token![,]>::parse_terminated)
                    .is_ok_and(|args| args.iter().any(|arg| matches!(arg,
                        Meta::NameValue(pair) if pair.path.is_ident("reason")
                            && matches!(&pair.value, Expr::Lit(lit)
                                if matches!(&lit.lit, syn::Lit::Str(reason) if !reason.value().trim().is_empty())))));
                if !reason {
                    self.hits.push(Hit::new(
                        Rule::AllowWithoutReason,
                        list.delimiter.span().open(),
                    ));
                }
            } else if path.is_ident("cfg_attr")
                && let Ok(args) = crate::ratchet::parse_cfg_attr_metas(list)
            {
                for arg in &args {
                    self.attribute(arg);
                }
            }
        }
        if let Meta::NameValue(pair) = meta
            && pair.path.is_ident("doc")
            && let Expr::Lit(lit) = &pair.value
            && let syn::Lit::Str(doc) = &lit.lit
        {
            for line in doc.value().lines() {
                let line = line.trim_start();
                if line.starts_with("```") || line.starts_with("~~~") {
                    self.in_fence = !self.in_fence;
                } else if !self.in_fence && bare_url(line) {
                    self.hits.push(Hit::new(Rule::BareDocUrl, doc.span()));
                }
            }
        }
    }
}

fn bare_url(line: &str) -> bool {
    if line.starts_with('[') && line.contains("]:") {
        return false;
    }
    let mut code = false;
    let mut bracket = 0_usize;
    let mut destination = false;
    let mut angle = false;
    let mut previous = ' ';
    for (offset, ch) in line.char_indices() {
        match ch {
            '`' => code = !code,
            '[' if !code => bracket = bracket.saturating_add(1),
            ']' if !code => bracket = bracket.saturating_sub(1),
            '(' if previous == ']' && !code => destination = true,
            ')' if !code => destination = false,
            '<' if !code => angle = true,
            '>' if !code => angle = false,
            'h' if !code
                && bracket == 0
                && !destination
                && !angle
                && line.get(offset..).is_some_and(|tail| {
                    tail.starts_with("https://") || tail.starts_with("http://")
                }) =>
            {
                return true;
            }
            _ => {}
        }
        previous = ch;
    }
    false
}

#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "only macro expressions and transparent wrappers can match"
)]
fn borrowed_format(expr: &Expr) -> bool {
    match expr {
        Expr::Reference(value) => borrowed_format(&value.expr),
        Expr::Paren(value) => borrowed_format(&value.expr),
        Expr::Group(value) => borrowed_format(&value.expr),
        Expr::Macro(value) => value
            .mac
            .path
            .segments
            .last()
            .is_some_and(|part| part.ident == "format"),
        _ => false,
    }
}

impl<'ast> Visit<'ast> for Lints<'_> {
    fn visit_item_fn(&mut self, item: &'ast syn::ItemFn) {
        self.check_function(&item.sig, &item.block);
        visit::visit_item_fn(self, item);
    }

    fn visit_impl_item_fn(&mut self, item: &'ast syn::ImplItemFn) {
        self.check_function(&item.sig, &item.block);
        visit::visit_impl_item_fn(self, item);
    }

    fn visit_attribute(&mut self, attr: &'ast syn::Attribute) {
        self.attribute(&attr.meta);
    }

    fn visit_item(&mut self, item: &'ast syn::Item) {
        self.in_fence = false;
        visit::visit_item(self, item);
        self.in_fence = false;
    }

    fn visit_macro(&mut self, mac: &'ast syn::Macro) {
        if mac.path.is_ident("assert")
            && mac
                .tokens
                .clone()
                .into_iter()
                .any(|token| matches!(token, TokenTree::Ident(id) if id == "is_empty"))
            && let Ok(args) = mac.parse_body_with(Punctuated::<Expr, Token![,]>::parse_terminated)
            && args.len() == 1
            && let Some(condition) = args.first()
            && let Expr::MethodCall(call) = (if let Expr::Unary(syn::ExprUnary {
                op: syn::UnOp::Not(_),
                expr,
                ..
            }) = condition
            {
                expr.as_ref()
            } else {
                condition
            })
            && call.method == "is_empty"
            && call.args.is_empty()
            && call.turbofish.is_none()
        {
            self.hits
                .push(Hit::new(Rule::AssertEmpty, call.method.span()));
        }
        let mut proof = ProductionLints::default();
        proof.visit_macro(mac);
        self.hits.append(&mut proof.escapes);
    }

    fn visit_expr_method_call(&mut self, call: &'ast syn::ExprMethodCall) {
        if call.method == "push_str" && call.args.first().is_some_and(borrowed_format) {
            self.hits
                .push(Hit::new(Rule::FormatPushString, call.method.span()));
        }
        if call.method == "map_err"
            && let Some(Expr::Closure(handler)) = call.args.first()
            && matches!(handler.inputs.first(), Some(syn::Pat::Wild(_)))
        {
            self.hits
                .push(Hit::new(Rule::DiscardedError, call.method.span()));
        }
        visit::visit_expr_method_call(self, call);
    }

    fn visit_expr_binary(&mut self, expr: &'ast syn::ExprBinary) {
        if let syn::BinOp::Add(token) = &expr.op
            && let (Expr::MethodCall(left), Expr::MethodCall(right)) = (&*expr.left, &*expr.right)
            && left.args.is_empty()
            && right.args.is_empty()
            && ((left.method == "len" && right.method == "count")
                || (left.method == "count" && right.method == "len"))
        {
            let [span] = token.spans;
            self.hits.push(Hit::new(Rule::UncheckedCountSum, span));
        }
        if let syn::BinOp::AddAssign(token) = &expr.op
            && borrowed_format(&expr.right)
        {
            self.hits.push(Hit::new(
                Rule::FormatPushString,
                token.spans.first().copied().unwrap_or_else(Span::call_site),
            ));
        }
        visit::visit_expr_binary(self, expr);
    }
}

#[derive(Default)]
pub(crate) struct ProductionLints {
    pub(crate) escapes: Vec<Hit>,
    pub(crate) writes: Vec<Hit>,
}

impl ProductionLints {
    fn tokens(&mut self, tokens: TokenStream) {
        let mut tokens = tokens.into_iter().peekable();
        while let Some(token) = tokens.next() {
            match token {
                TokenTree::Group(group) => self.tokens(group.stream()),
                TokenTree::Ident(ident) if ident == "admit" || ident == "assume" => {
                    if let Some(TokenTree::Group(group)) = tokens.peek()
                        && group.delimiter() == Delimiter::Parenthesis
                    {
                        let mut args = group.stream().into_iter();
                        let escape = if ident == "admit" {
                            args.next().is_none()
                        } else {
                            matches!(args.next(), Some(TokenTree::Ident(value)) if value == "false")
                                && match args.next() {
                                    None => true,
                                    Some(TokenTree::Punct(comma)) if comma.as_char() == ',' => {
                                        args.next().is_none()
                                    }
                                    Some(_) => false,
                                }
                        };
                        if escape {
                            self.escapes
                                .push(Hit::new(Rule::VerusAdmitOrAssumeFalse, ident.span()));
                        }
                    }
                }
                TokenTree::Ident(_) | TokenTree::Punct(_) | TokenTree::Literal(_) => {}
            }
        }
    }
}

impl<'ast> Visit<'ast> for ProductionLints {
    production_node!(visit_item, Item);
    production_node!(visit_expr, Expr);
    production_members!();

    fn visit_expr_assign(&mut self, assign: &'ast syn::ExprAssign) {
        if let Expr::Index(place) = &*assign.left
            && let Expr::Lit(key) = &*place.index
            && matches!(key.lit, syn::Lit::Str(_))
        {
            self.writes.push(Hit::new(
                Rule::StringIndexWrite,
                place.bracket_token.span.open(),
            ));
        }
        visit::visit_expr_assign(self, assign);
    }

    fn visit_macro(&mut self, mac: &'ast syn::Macro) {
        if mac
            .path
            .segments
            .last()
            .is_some_and(|segment| segment.ident == "verus")
        {
            self.tokens(mac.tokens.clone());
        }
    }
}

pub(crate) fn gate_lengths(files: &crate::ci::cache::Summaries) -> Vec<Violation> {
    files
        .iter()
        .flat_map(|(file, summary)| {
            summary
                .facts
                .lint
                .iter()
                .filter(|hit| matches!(hit.0, Rule::GateFunctionLength))
                .map(|hit| hit.violation(file))
        })
        .collect()
}

pub(crate) fn summarize(source: &str, syntax: &syn::File, gate: bool) -> Vec<Hit> {
    let mut lints = Lints {
        gate_lines: gate.then(|| source.lines().collect()),
        ..Lints::default()
    };
    lints.visit_file(syntax);
    if source.contains("unsafe") {
        let mut cursor = Cursor::new(source, FrontmatterAllowed::Yes);
        let mut previous = source;
        let mut line = 1_usize;
        let mut column = 1_usize;
        loop {
            let tail = cursor.as_str();
            let token = cursor.advance_token();
            if token.kind == TokenKind::Eof {
                break;
            }
            if token.kind == TokenKind::Ident
                && tail.get(..usize::try_from(token.len).unwrap_or_default()) == Some("unsafe")
            {
                let between = previous
                    .get(..previous.len().saturating_sub(tail.len()))
                    .unwrap_or_default();
                if let Some((_, last)) = between.rsplit_once('\n') {
                    line =
                        line.saturating_add(between.bytes().filter(|byte| *byte == b'\n').count());
                    column = last.chars().count().saturating_add(1);
                } else {
                    column = column.saturating_add(between.chars().count());
                }
                previous = tail;
                lints.hits.push(Hit(Rule::UnsafeCode, line, column));
            }
        }
    }
    lints.hits
}

/// Syntax alone cannot establish these Clippy findings. Keep them advisory in both modes.
#[must_use]
pub fn is_advisory(hit: &Violation) -> bool {
    matches!(hit.rule, "similar-binding" | "assert-empty")
}

/// Check the cached syntactic lints for the provided workspace-relative Rust paths.
pub fn rust(
    root: &Path,
    paths: &[PathBuf],
    cache: Option<&Path>,
    jobs: Option<usize>,
) -> Result<Vec<Violation>, String> {
    let summaries = lint_summaries(root, paths, cache, jobs).map_err(|err| err.to_string())?;
    let mut findings: Vec<_> = summaries
        .iter()
        .flat_map(|(file, summary)| summary.facts.lint.iter().map(|hit| hit.violation(file)))
        .collect();
    findings.sort();
    findings.dedup();
    Ok(findings)
}

/// Check JSON, TOML and YAML syntax for the provided workspace-relative paths.
pub fn config(root: &Path, paths: &[PathBuf]) -> Result<Vec<Violation>, String> {
    let mut findings = Vec::new();
    for path in paths {
        let kind = path.extension().and_then(std::ffi::OsStr::to_str);
        if !matches!(kind, Some("json" | "toml" | "yml" | "yaml")) {
            continue;
        }
        let source = crate::workspace_policy::read(&root.join(path))?;
        let result = match kind {
            Some("json") => serde_json::from_str::<serde_json::Value>(&source)
                .map(|_| ())
                .map_err(|err| err.to_string()),
            Some("toml") => toml::from_str::<toml::Table>(&source)
                .map(|_| ())
                .map_err(|err| err.to_string()),
            _ => yaml_rust2::YamlLoader::load_from_str(&source)
                .map(|_| ())
                .map_err(|err| err.to_string()),
        };
        if let Err(err) = result {
            findings.push(violation(
                "invalid-config",
                format!("{}: {err}", path.display()),
            ));
        }
    }
    Ok(findings)
}
