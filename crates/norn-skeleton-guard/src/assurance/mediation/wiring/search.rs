use super::{Calls, body, call_name, fail, has_call, is_ident, parse};
use crate::Violation;
use std::collections::BTreeSet;
use std::path::Path;
use syn::visit::{self, Visit};

fn is_trigram_check(expr: &syn::Expr) -> bool {
    let syn::Expr::Binary(binary) = expr else {
        return false;
    };
    if !matches!(binary.op, syn::BinOp::Eq(_)) {
        return false;
    }
    let syn::Expr::Field(mode) = binary.left.as_ref() else {
        return false;
    };
    let query_mode = matches!(&mode.member, syn::Member::Named(name) if name == "mode");
    let query = matches!(mode.base.as_ref(), syn::Expr::Path(path)
        if path.path.is_ident("query"));
    if !query_mode || !query {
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

fn latest_write(stmt: &syn::Stmt) -> bool {
    let mut writes_latest = LatestWrite { found: false };
    writes_latest.visit_stmt(stmt);
    writes_latest.found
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
                let insert = later.clone().any(latest_write);
                let early_access = node
                    .body
                    .stmts
                    .iter()
                    .take(guard)
                    .any(|stmt| stmt_contains_ident(stmt, "latest"));
                self.found |= candidate && insert && !early_access;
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

fn is_authorized_resolve(expr: &syn::Expr) -> bool {
    let syn::Expr::Call(call) = expr else {
        return false;
    };
    let qualified = matches!(call.func.as_ref(), syn::Expr::Path(path)
        if path.path.segments.len() >= 2
            && path.path.segments.iter().nth_back(1).is_some_and(|segment| segment.ident == "AuthorizedCorpus")
            && path.path.segments.last().is_some_and(|segment| segment.ident == "resolve"));
    qualified
        && call.args.len() == 5
        && call
            .args
            .iter()
            .nth(3)
            .is_some_and(|arg| is_ident(arg, "visibility"))
        && call
            .args
            .iter()
            .nth(4)
            .is_some_and(|arg| is_ident(arg, "query"))
}

struct CorpusResolution {
    found: bool,
}

impl<'ast> Visit<'ast> for CorpusResolution {
    fn visit_item_fn(&mut self, node: &'ast syn::ItemFn) {
        if node.sig.ident == "build_corpus" {
            self.found |= match node.block.stmts.last() {
                Some(syn::Stmt::Expr(syn::Expr::Return(result), _)) => {
                    result.expr.as_deref().is_some_and(is_authorized_resolve)
                }
                Some(syn::Stmt::Expr(expr, None)) => is_authorized_resolve(expr),
                _ => false,
            };
        }
        visit::visit_item_fn(self, node);
    }
}

struct CorpusFlow {
    found: bool,
}

struct ScoringCall {
    found: bool,
}

impl<'ast> Visit<'ast> for ScoringCall {
    fn visit_expr_method_call(&mut self, call: &'ast syn::ExprMethodCall) {
        if call.method == "dispatch_query_mode"
            && call.args.len() >= 3
            && call.args.iter().nth(2).is_some_and(|arg| {
                matches!(arg, syn::Expr::Reference(reference) if is_ident(&reference.expr, "corpus"))
            })
        {
            self.found = true;
        }
        visit::visit_expr_method_call(self, call);
    }
}

impl<'ast> Visit<'ast> for CorpusFlow {
    fn visit_item_fn(&mut self, node: &'ast syn::ItemFn) {
        check_corpus_flow(&node.sig.ident, &node.block, &mut self.found);
        visit::visit_item_fn(self, node);
    }

    fn visit_impl_item_fn(&mut self, node: &'ast syn::ImplItemFn) {
        check_corpus_flow(&node.sig.ident, &node.block, &mut self.found);
        visit::visit_impl_item_fn(self, node);
    }
}

fn check_corpus_flow(name: &syn::Ident, block: &syn::Block, found: &mut bool) {
    if matches!(
        name.to_string().as_str(),
        "query_hybrid" | "query_against_manifest"
    ) {
        let corpus_binding = block.stmts.iter().any(|stmt| {
                matches!(stmt, syn::Stmt::Local(local)
                    if matches!(&local.pat, syn::Pat::Ident(pat) if pat.ident == "corpus")
                        && matches!(local.init.as_ref(), Some(init)
                            if matches!(init.expr.as_ref(), syn::Expr::Call(call)
                                if matches!(call.func.as_ref(), syn::Expr::Path(path) if path.path.is_ident("build_corpus"))
                                    && call.args.len() == 5
                                    && call.args.iter().nth(3).is_some_and(|arg| is_ident(arg, "visibility"))
                                    && call.args.iter().nth(4).is_some_and(|arg| is_ident(arg, "query")))))
            });
        let mut scorer = ScoringCall { found: false };
        scorer.visit_block(block);
        *found |= corpus_binding && scorer.found;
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
        resolution.visit_file(&file);
        if !resolution.found {
            fail(
                findings,
                path,
                "both local and actor search must use the shared visibility and query aware corpus resolution",
            );
        }
        let mut flow = CorpusFlow { found: false };
        flow.visit_file(&file);
        if !flow.found {
            fail(
                findings,
                entry,
                "the resolved corpus must flow from build_corpus into query scoring",
            );
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::parsed;
    use super::{CorpusFilterLoop, CorpusFlow, CorpusResolution, Visit, body, is_trigram_check};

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
            "fn f() { for entry in &meta.docs { let borrowed = &mut latest; borrowed.insert(key, old); if !include_document(access, predicate_visible, query.mode == SearchMode::Trigram) { continue; } let candidate = entry; latest.insert(key, candidate); } }"
        ));
        assert!(rejected(
            "fn f() { for entry in &meta.docs { metrics.insert(key, value); if !include_document(access, predicate_visible, query.mode == SearchMode::Trigram) { continue; } let candidate = entry; latest.insert(key, candidate); } }"
        ));
        assert!(!rejected(
            "fn f() { for entry in &meta.docs { let candidate = entry; latest.insert(key, candidate); if !include_document(access, predicate_visible, query.mode == SearchMode::Trigram) { continue; } } }"
        ));
    }

    #[test]
    fn field_access_requires_the_query_trigram_mode() {
        assert!(is_trigram_check(
            &syn::parse_str::<syn::Expr>("query.mode == SearchMode::Trigram").unwrap()
        ));
        for expression in [
            "other.mode == SearchMode::Trigram",
            "query.mode != SearchMode::Trigram",
            "query.mode == SearchMode::Bm25Wand",
        ] {
            let expr = syn::parse_str::<syn::Expr>(expression).unwrap();
            assert!(!is_trigram_check(&expr), "{expression}");
        }
    }
    #[test]
    fn shared_corpus_requires_authorization_inputs() {
        let valid = parsed(
            "fn build_corpus() -> AuthorizedCorpus { AuthorizedCorpus::resolve(&metas, &filters, tombstones, visibility, query) } fn query_hybrid() { let corpus = build_corpus(&segments, &filters, tombstones, visibility, query); self.dispatch_query_mode(manifest, &segments, &corpus, visibility, query); }",
        );
        let mut visitor = CorpusResolution { found: false };
        visitor.visit_file(&valid);
        assert!(visitor.found);
        let mut flow = CorpusFlow { found: false };
        flow.visit_file(&valid);
        assert!(flow.found);
        for (tail, expected) in [
            (
                "return AuthorizedCorpus::resolve(&metas, &filters, tombstones, visibility, query);",
                true,
            ),
            (
                "return AuthorizedCorpus::resolve(&metas, &filters, tombstones, query, visibility);",
                false,
            ),
            (
                "AuthorizedCorpus::resolve(&metas, &filters, tombstones, visibility, query); return fallback;",
                false,
            ),
        ] {
            let mut explicit = CorpusResolution { found: false };
            explicit.visit_file(&parsed(&format!(
                "fn build_corpus() -> AuthorizedCorpus {{ {tail} }}"
            )));
            assert_eq!(explicit.found, expected);
        }
        let swapped = parsed(
            "fn build_corpus() -> AuthorizedCorpus { AuthorizedCorpus::resolve(&metas, &filters, tombstones, query, visibility) } fn query_hybrid() { let corpus = build_corpus(&segments, &filters, tombstones, visibility, query); self.dispatch_query_mode(manifest, &segments, &corpus, visibility, query); }",
        );
        let mut visitor = CorpusResolution { found: false };
        visitor.visit_file(&swapped);
        assert!(!visitor.found);
        let bypassed = parsed(
            "fn build_corpus() -> AuthorizedCorpus { AuthorizedCorpus::resolve(&metas, &filters, tombstones, visibility, query) } fn query_hybrid() { let corpus = build_corpus(&segments, &filters, tombstones, visibility, query); self.dispatch_query_mode(manifest, &segments, &defaults, visibility, query); }",
        );
        let mut flow = CorpusFlow { found: false };
        flow.visit_file(&bypassed);
        assert!(!flow.found);
    }
}
