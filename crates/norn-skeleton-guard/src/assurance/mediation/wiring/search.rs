use super::{Calls, body, call_name, fail, has_call, is_ident, parse};
use crate::Violation;
use std::path::Path;
use syn::visit::{self, Visit};

use std::collections::BTreeSet;
fn is_trigram_check(expr: &syn::Expr) -> bool {
    let syn::Expr::Binary(binary) = expr else {
        return false;
    };
    if !matches!(binary.op, syn::BinOp::Eq(_)) {
        return false;
    }
    let syn::Expr::Path(path) = binary.right.as_ref() else {
        return false;
    };
    path.path.segments.len() == 2
        && path
            .path
            .segments
            .first()
            .is_some_and(|segment| segment.ident == "SearchMode")
        && path
            .path
            .segments
            .last()
            .is_some_and(|segment| segment.ident == "Trigram")
}

fn guarded_decision(expr: &syn::Expr) -> bool {
    let syn::Expr::Call(call) = expr else {
        return false;
    };
    call_name(call).as_deref() == Some("include_document")
        && call.args.len() == 3
        && call.args.first().is_some_and(|arg| is_ident(arg, "access"))
        && call
            .args
            .iter()
            .nth(1)
            .is_some_and(|arg| is_ident(arg, "predicate_visible"))
        && call.args.iter().nth(2).is_some_and(is_trigram_check)
}

struct AllowedFields {
    found: bool,
}

impl<'ast> Visit<'ast> for AllowedFields {
    fn visit_expr_field(&mut self, node: &'ast syn::ExprField) {
        self.found |= matches!(&node.member, syn::Member::Named(name) if name == "allowed_fields");
        visit::visit_expr_field(self, node);
    }
}

fn direct_continue(block: &syn::Block) -> bool {
    matches!(
        block.stmts.as_slice(),
        [syn::Stmt::Expr(syn::Expr::Continue(_), _)]
    )
}

fn direct_rejection(expr: &syn::Expr) -> bool {
    matches!(expr, syn::Expr::Unary(unary)
        if matches!(unary.op, syn::UnOp::Not(_)) && guarded_decision(unary.expr.as_ref()))
}

fn stmt_contains_call(stmt: &syn::Stmt, name: &str) -> bool {
    let mut calls = Calls {
        wanted: name,
        found: 0,
    };
    calls.visit_stmt(stmt);
    calls.found > 0
}

fn stmt_contains_ident(stmt: &syn::Stmt, expected: &str) -> bool {
    let mut identifiers = BTreeSet::new();
    Identifiers {
        found: &mut identifiers,
    }
    .visit_stmt(stmt);
    identifiers.contains(expected)
}

fn is_search_doc_loop(node: &syn::ExprForLoop) -> bool {
    let documents = matches!(node.expr.as_ref(), syn::Expr::Reference(reference)
        if matches!(reference.expr.as_ref(), syn::Expr::Field(field)
            if matches!(&field.member, syn::Member::Named(name) if name == "docs")
                && is_ident(field.base.as_ref(), "meta")));
    let entry = matches!(node.pat.as_ref(), syn::Pat::Ident(ident) if ident.ident == "entry");
    documents && entry
}

struct LatestWrite {
    found: bool,
}

impl<'ast> Visit<'ast> for LatestWrite {
    fn visit_expr_method_call(&mut self, call: &'ast syn::ExprMethodCall) {
        if call.method == "insert" && is_ident(call.receiver.as_ref(), "latest") {
            self.found = true;
        }
        visit::visit_expr_method_call(self, call);
    }
}

struct CorpusFilterLoop {
    found: bool,
}

impl<'ast> Visit<'ast> for CorpusFilterLoop {
    fn visit_expr_for_loop(&mut self, node: &'ast syn::ExprForLoop) {
        if is_search_doc_loop(node) {
            let guard = node
                .body
                .stmts
                .iter()
                .enumerate()
                .find_map(|(index, stmt)| {
                    let syn::Stmt::Expr(syn::Expr::If(condition), None) = stmt else {
                        return None;
                    };
                    (direct_rejection(condition.cond.as_ref())
                        && condition.else_branch.is_none()
                        && direct_continue(&condition.then_branch))
                    .then_some(index)
                });
            if let Some(guard) = guard {
                let later = node.body.stmts.iter().skip(guard.saturating_add(1));
                let candidate = later
                    .clone()
                    .any(|stmt| stmt_contains_ident(stmt, "candidate"));
                let insert = later.clone().any(|stmt| {
                    let mut writes_latest = LatestWrite { found: false };
                    writes_latest.visit_stmt(stmt);
                    writes_latest.found
                });
                let prior_insert = node
                    .body
                    .stmts
                    .iter()
                    .take(guard)
                    .any(|stmt| stmt_contains_call(stmt, "insert"));
                self.found |= candidate && insert && !prior_insert;
            }
        }
        visit::visit_expr_for_loop(self, node);
    }
}

struct Identifiers<'a> {
    found: &'a mut BTreeSet<String>,
}

impl<'ast> Visit<'ast> for Identifiers<'_> {
    fn visit_expr_path(&mut self, node: &'ast syn::ExprPath) {
        if node.path.segments.len() == 1
            && let Some(segment) = node.path.segments.first()
        {
            self.found.insert(segment.ident.to_string());
        }
        visit::visit_expr_path(self, node);
    }
}

struct CorpusResolution {
    found: bool,
}

impl<'ast> Visit<'ast> for CorpusResolution {
    fn visit_expr_call(&mut self, node: &'ast syn::ExprCall) {
        let qualified = if let syn::Expr::Path(path) = node.func.as_ref() {
            let names = path
                .path
                .segments
                .iter()
                .map(|segment| segment.ident.to_string())
                .collect::<Vec<_>>();
            names.ends_with(&["AuthorizedCorpus".to_owned(), "resolve".to_owned()])
        } else {
            false
        };
        if qualified && node.args.len() == 5 {
            let mut names = BTreeSet::new();
            for arg in &node.args {
                Identifiers { found: &mut names }.visit_expr(arg);
            }
            self.found |= names.contains("visibility") && names.contains("query");
        }
        visit::visit_expr_call(self, node);
    }
}

pub(super) fn check(root: &Path, findings: &mut Vec<Violation>) -> Result<(), String> {
    let scoring = parse(root, "crates/norn-cell/src/search/scoring.rs")?;
    let mut rejection = CorpusFilterLoop { found: false };
    let mut key_grant = Calls {
        wanted: "permits_key",
        found: 0,
    };
    let mut allowed_fields = AllowedFields { found: false };
    if let Some(resolve) = body(&scoring, "resolve_latest_authorized") {
        rejection.visit_block(resolve);
        key_grant.visit_block(resolve);
        allowed_fields.visit_block(resolve);
    }
    if !rejection.found || key_grant.found == 0 || !allowed_fields.found {
        fail(
            findings,
            "search corpus",
            "every document must be filtered by the shared visibility decision before it enters the corpus",
        );
    }
    for (path, entry) in [
        ("crates/norn-cell/src/search/store.rs", "query_hybrid"),
        (
            "crates/norn-cell-rivet/src/search_actor.rs",
            "query_against_manifest",
        ),
    ] {
        let file = parse(root, path)?;
        if body(&file, entry).is_none_or(|query| !has_call(query, "build_corpus")) {
            fail(
                findings,
                entry,
                "search queries must pass through the governed corpus builder",
            );
        }
        let mut resolution = CorpusResolution { found: false };
        if let Some(builder) = body(&file, "build_corpus") {
            resolution.visit_block(builder);
        }
        if !resolution.found {
            fail(
                findings,
                path,
                "both local and actor search must use the shared visibility and query aware corpus resolution",
            );
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::parsed;
    use super::{CorpusFilterLoop, CorpusResolution, Visit, body};

    fn rejected(source: &str) -> bool {
        let file = parsed(source);
        let mut visitor = CorpusFilterLoop { found: false };
        visitor.visit_file(&file);
        visitor.found
    }

    #[test]
    fn visibility_decision_must_reject_before_continue() {
        let source = include_str!("../../../../../../crates/norn-cell/src/search/scoring.rs");
        let file = parsed(source);
        let mut visitor = CorpusFilterLoop { found: false };
        if let Some(resolve) = body(&file, "resolve_latest_authorized") {
            visitor.visit_block(resolve);
        }
        assert!(visitor.found);
        assert!(!rejected(
            "fn f() { for entry in &meta.docs { if !include_document(access, predicate_visible, query.mode == SearchMode::Trigram) { save(); } let candidate = entry; latest.insert(key, candidate); } }"
        ));
        assert!(!rejected(
            "fn f() { for entry in &meta.docs { if !include_document(access, true, query.mode == SearchMode::Trigram) { continue; } let candidate = entry; latest.insert(key, candidate); } }"
        ));
        assert!(!rejected(
            "fn f() { for entry in &meta.docs { latest.insert(key, old); if !include_document(access, predicate_visible, query.mode == SearchMode::Trigram) { continue; } let candidate = entry; latest.insert(key, candidate); } }"
        ));
        assert!(!rejected(
            "fn f() { for entry in &meta.docs { let candidate = entry; latest.insert(key, candidate); if !include_document(access, predicate_visible, query.mode == SearchMode::Trigram) { continue; } } }"
        ));
    }
    #[test]
    fn shared_corpus_requires_authorization_inputs() {
        let valid = parsed(
            "fn f() { AuthorizedCorpus::resolve(&metas, &filters, tombstones, visibility, query); }",
        );
        let mut visitor = CorpusResolution { found: false };
        visitor.visit_file(&valid);
        assert!(visitor.found);
        let skipped = parsed(
            "fn f() { AuthorizedCorpus::resolve(&metas, &filters, tombstones, defaults, query); }",
        );
        let mut visitor = CorpusResolution { found: false };
        visitor.visit_file(&skipped);
        assert!(!visitor.found);
    }
}
