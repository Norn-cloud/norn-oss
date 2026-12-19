use std::collections::BTreeSet;
use std::path::Path;

use syn::visit::{self, Visit};

use crate::{Violation, violation};

const CHECK: &str = "assurance-production-wiring";

fn parse(root: &Path, path: &str) -> Result<syn::File, String> {
    let source =
        std::fs::read_to_string(root.join(path)).map_err(|error| format!("{path}: {error}"))?;
    syn::parse_file(&source).map_err(|error| format!("{path}: {error}"))
}

struct Function<'ast> {
    name: &'static str,
    found: Vec<&'ast syn::Block>,
}

impl<'ast> Visit<'ast> for Function<'ast> {
    fn visit_item_fn(&mut self, node: &'ast syn::ItemFn) {
        if node.sig.ident == self.name {
            self.found.push(&node.block);
        }
        visit::visit_item_fn(self, node);
    }

    fn visit_impl_item_fn(&mut self, node: &'ast syn::ImplItemFn) {
        if node.sig.ident == self.name {
            self.found.push(&node.block);
        }
        visit::visit_impl_item_fn(self, node);
    }
}

fn body<'ast>(file: &'ast syn::File, name: &'static str) -> Option<&'ast syn::Block> {
    let mut visitor = Function {
        name,
        found: Vec::new(),
    };
    visitor.visit_file(file);
    if visitor.found.len() == 1 {
        visitor.found.first().copied()
    } else {
        None
    }
}

fn call_name(expr: &syn::ExprCall) -> Option<String> {
    let syn::Expr::Path(path) = expr.func.as_ref() else {
        return None;
    };
    path.path
        .segments
        .last()
        .map(|segment| segment.ident.to_string())
}

struct Calls<'a> {
    wanted: &'a str,
    found: usize,
}

impl<'ast> Visit<'ast> for Calls<'_> {
    fn visit_expr_call(&mut self, node: &'ast syn::ExprCall) {
        if call_name(node).as_deref() == Some(self.wanted) {
            self.found = self.found.saturating_add(1);
        }
        visit::visit_expr_call(self, node);
    }

    fn visit_expr_method_call(&mut self, node: &'ast syn::ExprMethodCall) {
        if node.method == self.wanted {
            self.found = self.found.saturating_add(1);
        }
        visit::visit_expr_method_call(self, node);
    }
}

fn has_call(block: &syn::Block, name: &str) -> bool {
    let mut calls = Calls {
        wanted: name,
        found: 0,
    };
    calls.visit_block(block);
    calls.found > 0
}

struct ReturnedCall {
    wanted: &'static str,
    found: bool,
}

impl<'ast> Visit<'ast> for ReturnedCall {
    fn visit_expr_return(&mut self, node: &'ast syn::ExprReturn) {
        if node.expr.as_ref().is_some_and(|expr| {
            let mut calls = Calls {
                wanted: self.wanted,
                found: 0,
            };
            calls.visit_expr(expr);
            calls.found > 0
        }) {
            self.found = true;
        }
        visit::visit_expr_return(self, node);
    }
}

fn is_ident(expr: &syn::Expr, expected: &str) -> bool {
    matches!(expr, syn::Expr::Path(path) if path.path.segments.len() == 1 && path.path.segments.last().is_some_and(|segment| segment.ident == expected))
}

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

fn last_name_is_field(expr: &syn::Expr, field: &str) -> bool {
    matches!(expr, syn::Expr::Field(node) if matches!(&node.member, syn::Member::Named(name) if name == field))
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

fn pattern_ends_in(pattern: &syn::Pat, expected: &str) -> bool {
    if let syn::Pat::Path(path) = pattern {
        return path
            .path
            .segments
            .last()
            .is_some_and(|item| item.ident == expected);
    }
    if let syn::Pat::TupleStruct(path) = pattern {
        return path
            .path
            .segments
            .last()
            .is_some_and(|item| item.ident == expected);
    }
    false
}

fn is_grant_input(expr: &syn::Expr) -> bool {
    let syn::Expr::Call(grant) = expr else {
        return false;
    };
    call_name(grant).as_deref() == Some("grant")
        && grant.args.len() == 2
        && grant
            .args
            .first()
            .is_some_and(|arg| is_ident(arg, "occurrence"))
        && grant
            .args
            .iter()
            .nth(1)
            .is_some_and(|arg| is_ident(arg, "values"))
}

fn decision_match(node: &syn::ExprMatch) -> bool {
    let syn::Expr::Call(decide) = node.expr.as_ref() else {
        return false;
    };
    if call_name(decide).as_deref() != Some("decide")
        || decide.args.len() != 3
        || !decide.args.first().is_some_and(is_grant_input)
        || !decide
            .args
            .iter()
            .nth(1)
            .is_some_and(|arg| method_on(arg, "is_some", "marks"))
        || !decide
            .args
            .iter()
            .nth(2)
            .is_some_and(|arg| is_ident(arg, "held"))
    {
        return false;
    }
    let has_arm = |expected: &str| {
        node.arms
            .iter()
            .any(|arm| pattern_ends_in(&arm.pat, expected))
    };
    let omits = node.arms.iter().any(|arm| {
        pattern_ends_in(&arm.pat, "Omit")
            && matches!(arm.body.as_ref(), syn::Expr::Path(path)
                if path.path.segments.last().is_some_and(|segment| segment.ident == "None"))
    });
    omits
        && ["CountQuarantine", "Withhold", "Project"]
            .iter()
            .all(|expected| has_arm(expected))
}

struct AuthorizationMatch {
    found: bool,
}

impl<'ast> Visit<'ast> for AuthorizationMatch {
    fn visit_expr_method_call(&mut self, node: &'ast syn::ExprMethodCall) {
        if node.method == "filter_map"
            && let Some(syn::Expr::Closure(closure)) = node.args.first()
            && let syn::Expr::Block(block) = closure.body.as_ref()
            && let Some(syn::Stmt::Expr(syn::Expr::Match(decision), None)) =
                block.block.stmts.last()
        {
            self.found |= decision_match(decision);
        }
        visit::visit_expr_method_call(self, node);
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

fn field_path(expr: &syn::Expr, head: &str, field: &str) -> bool {
    matches!(expr, syn::Expr::Field(node)
        if matches!(&node.base.as_ref(), syn::Expr::Path(path)
            if path.path.segments.len() == 1 && path.path.segments.last().is_some_and(|segment| segment.ident == head))
            && matches!(&node.member, syn::Member::Named(name) if name == field))
}

fn method_on(expr: &syn::Expr, method: &str, receiver: &str) -> bool {
    matches!(expr, syn::Expr::MethodCall(call)
        if call.method == method && is_ident(call.receiver.as_ref(), receiver))
}

fn matches_current_field(check: &syn::ExprMethodCall) -> bool {
    let lookup = matches!(check.receiver.as_ref(), syn::Expr::MethodCall(get)
        if get.method == "get"
            && is_ident(get.receiver.as_ref(), "values")
            && get.args.len() == 1
            && get.args.first().is_some_and(|arg| is_ident(arg, "key")));
    if check.method != "is_some_and" || !lookup {
        return false;
    }
    let Some(syn::Expr::Closure(closure)) = check.args.first() else {
        return false;
    };
    let pair = closure.inputs.len() == 1
        && matches!(closure.inputs.first(), Some(syn::Pat::Ident(current)) if current.ident == "current");
    if !pair {
        return false;
    }
    let syn::Expr::Binary(equal) = closure.body.as_ref() else {
        return false;
    };
    if !matches!(equal.op, syn::BinOp::Eq(_)) {
        return false;
    }
    let left = method_on(equal.left.as_ref(), "as_str", "current");
    let syn::Expr::Call(some) = equal.right.as_ref() else {
        return false;
    };
    let present = matches!(some.func.as_ref(), syn::Expr::Path(path)
        if path.path.segments.last().is_some_and(|segment| segment.ident == "Some"));
    present
        && some
            .args
            .first()
            .is_some_and(|value| method_on(value, "as_str", "value"))
        && left
}

struct CurrentFieldComparison {
    found: bool,
}

impl<'ast> Visit<'ast> for CurrentFieldComparison {
    fn visit_expr_method_call(&mut self, node: &'ast syn::ExprMethodCall) {
        self.found |= node.method == "is_some_and" && matches_current_field(node);
        visit::visit_expr_method_call(self, node);
    }
}

fn current_version_equality(expr: &syn::Expr) -> bool {
    let syn::Expr::Binary(binary) = expr else {
        return false;
    };
    if !matches!(binary.op, syn::BinOp::Eq(_))
        || !field_path(binary.left.as_ref(), "row", "version")
    {
        return false;
    }
    let syn::Expr::Call(some) = binary.right.as_ref() else {
        return false;
    };
    matches!(some.func.as_ref(), syn::Expr::Path(path)
        if path.path.segments.last().is_some_and(|segment| segment.ident == "Some"))
        && some.args.len() == 1
        && some
            .args
            .first()
            .is_some_and(|arg| field_path(arg, "live", "version"))
}

fn iterates_field(expr: &syn::Expr, field: &str) -> bool {
    matches!(expr, syn::Expr::MethodCall(iter)
        if iter.method == "iter" && last_name_is_field(iter.receiver.as_ref(), field))
}

fn reference_to_field(expr: &syn::Expr, field: &str) -> bool {
    matches!(expr, syn::Expr::Reference(reference)
        if last_name_is_field(reference.expr.as_ref(), field))
}

fn field_values_match(expr: &syn::Expr) -> bool {
    let syn::Expr::MethodCall(all) = expr else {
        return false;
    };
    if all.method != "all" {
        return false;
    }
    let syn::Expr::MethodCall(chain) = all.receiver.as_ref() else {
        return false;
    };
    if chain.method != "chain"
        || !iterates_field(chain.receiver.as_ref(), "text_fields")
        || !chain
            .args
            .first()
            .is_some_and(|arg| reference_to_field(arg, "filter_fields"))
    {
        return false;
    }
    let Some(syn::Expr::Closure(each)) = all.args.first() else {
        return false;
    };
    let pair = each.inputs.len() == 1
        && matches!(each.inputs.first(), Some(syn::Pat::Tuple(tuple))
            if tuple.elems.len() == 2
                && matches!(tuple.elems.first(), Some(syn::Pat::Ident(key)) if key.ident == "key")
                && matches!(tuple.elems.iter().nth(1), Some(syn::Pat::Ident(value)) if value.ident == "value"));
    if !pair {
        return false;
    }
    let mut current_values = CurrentFieldComparison { found: false };
    current_values.visit_expr(each.body.as_ref());
    current_values.found
}

fn only_visibility_insert(block: &syn::Block) -> bool {
    matches!(block.stmts.as_slice(), [syn::Stmt::Expr(syn::Expr::MethodCall(call), Some(_))]
        if call.method == "allow_doc" && is_ident(call.receiver.as_ref(), "visibility"))
}

struct CurrentSnapshotGrant {
    found: bool,
}

impl<'ast> Visit<'ast> for CurrentSnapshotGrant {
    fn visit_expr_if(&mut self, node: &'ast syn::ExprIf) {
        let exact_condition = matches!(node.cond.as_ref(), syn::Expr::Binary(and)
            if matches!(and.op, syn::BinOp::And(_))
                && current_version_equality(and.left.as_ref())
                && field_values_match(and.right.as_ref()));
        self.found |= exact_condition
            && node.else_branch.is_none()
            && only_visibility_insert(&node.then_branch);
        visit::visit_expr_if(self, node);
    }
}

struct LatestVisibilityCalls {
    count: usize,
}

impl<'ast> Visit<'ast> for LatestVisibilityCalls {
    fn visit_expr_method_call(&mut self, node: &'ast syn::ExprMethodCall) {
        if node.method == "allow_doc" && is_ident(node.receiver.as_ref(), "visibility") {
            self.count = self.count.saturating_add(1);
        }
        visit::visit_expr_method_call(self, node);
    }
}

struct SomeBinding {
    wanted: &'static str,
    found: bool,
}

impl<'ast> Visit<'ast> for SomeBinding {
    fn visit_pat_tuple_struct(&mut self, node: &'ast syn::PatTupleStruct) {
        if node
            .path
            .segments
            .last()
            .is_some_and(|segment| segment.ident == "Some")
            && node
                .elems
                .iter()
                .any(|pat| matches!(pat, syn::Pat::Ident(ident) if ident.ident == self.wanted))
        {
            self.found = true;
        }
        visit::visit_pat_tuple_struct(self, node);
    }
}

struct AuthorizedRowBindings {
    row: bool,
    values: bool,
}

impl<'ast> Visit<'ast> for AuthorizedRowBindings {
    fn visit_local(&mut self, node: &'ast syn::Local) {
        if let Some(init) = &node.init {
            let mut row = SomeBinding {
                wanted: "row",
                found: false,
            };
            row.visit_pat(&node.pat);
            let mut reads_row = Calls {
                wanted: "read_object",
                found: 0,
            };
            reads_row.visit_expr(&init.expr);
            self.row |= row.found && reads_row.found == 1;
            let mut values = SomeBinding {
                wanted: "values",
                found: false,
            };
            values.visit_pat(&node.pat);
            self.values |= values.found && field_path(init.expr.as_ref(), "row", "values");
        }
        visit::visit_local(self, node);
    }
}

struct LatestAuthorizedGrant {
    found: bool,
}

impl<'ast> Visit<'ast> for LatestAuthorizedGrant {
    fn visit_expr_for_loop(&mut self, node: &'ast syn::ExprForLoop) {
        if is_ident(node.expr.as_ref(), "latest") {
            let mut authorization = CurrentSnapshotGrant { found: false };
            authorization.visit_block(&node.body);
            let mut binding = AuthorizedRowBindings {
                row: false,
                values: false,
            };
            binding.visit_block(&node.body);
            let mut visible = LatestVisibilityCalls { count: 0 };
            visible.visit_block(&node.body);
            self.found |=
                authorization.found && binding.row && binding.values && visible.count == 1;
        }
        visit::visit_expr_for_loop(self, node);
    }
}

fn fail(findings: &mut Vec<Violation>, component: &str, message: &str) {
    findings.push(violation(CHECK, format!("{component}: {message}")));
}

fn check_persisted_evidence(root: &Path, findings: &mut Vec<Violation>) -> Result<(), String> {
    let objects = parse(root, "crates/norn-cell/src/read/objects.rs")?;
    let mut returned = ReturnedCall {
        wanted: "legacy_sparse_allowed",
        found: false,
    };
    if let Some(legacy) = body(&objects, "unmarked_fact_exists") {
        returned.visit_block(legacy);
    }
    if !returned.found {
        fail(
            findings,
            "stored marking evidence",
            "the persisted-row admission return must use the proved sparse evidence predicate",
        );
    }
    Ok(())
}

fn check_row_disclosure(root: &Path, findings: &mut Vec<Violation>) -> Result<(), String> {
    let routes = parse(root, "crates/norn-api/src/object_routes.rs")?;
    let mut decisions = AuthorizationMatch { found: false };
    if let Some(disclosures) = body(&routes, "held_marked_disclosed") {
        decisions.visit_block(disclosures);
    }
    if !decisions.found {
        fail(
            findings,
            "row disclosure",
            "the row decision must handle omit, quarantine, withhold and project outcomes",
        );
    }
    Ok(())
}

fn check_corpus(root: &Path, findings: &mut Vec<Violation>) -> Result<(), String> {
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
    }
    for path in [
        "crates/norn-cell/src/search/store.rs",
        "crates/norn-cell-rivet/src/search_actor.rs",
    ] {
        let file = parse(root, path)?;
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

fn check_actor_governance(root: &Path, findings: &mut Vec<Violation>) -> Result<(), String> {
    let actor = parse(root, "crates/norn-cell-rivet/src/search_actor.rs")?;
    let governed = body(&actor, "governed_query");
    let mut grants = LatestAuthorizedGrant { found: false };
    let mut visibility_calls = LatestVisibilityCalls { count: 0 };
    if let Some(governed) = governed {
        grants.visit_block(governed);
        visibility_calls.visit_block(governed);
    }
    if !grants.found
        || visibility_calls.count != 1
        || governed.is_none_or(|governed| !has_call(governed, "query_against_manifest"))
    {
        fail(
            findings,
            "actor governed search",
            "only a successful current authorized row and matching indexed fields may add a document to search visibility",
        );
    }
    Ok(())
}

pub(super) fn check(root: &Path, findings: &mut Vec<Violation>) -> Result<(), String> {
    check_persisted_evidence(root, findings)?;
    check_row_disclosure(root, findings)?;
    check_corpus(root, findings)?;
    check_actor_governance(root, findings)
}

#[cfg(test)]
mod tests {
    use super::{
        AuthorizationMatch, CorpusFilterLoop, CorpusResolution, CurrentSnapshotGrant,
        LatestAuthorizedGrant, LatestVisibilityCalls, ReturnedCall, Visit, body,
    };

    fn parsed(source: &str) -> syn::File {
        syn::parse_file(source).expect("valid fixture")
    }

    fn rejected(source: &str) -> bool {
        let file = parsed(source);
        let mut visitor = CorpusFilterLoop { found: false };
        visitor.visit_file(&file);
        visitor.found
    }

    #[test]
    fn persisted_evidence_must_flow_to_the_admission_return() {
        let admitted = parsed(
            "fn f() { return Ok(crate::marking_evidence::legacy_sparse_allowed(seq, cutoff, now, slots)); }",
        );
        let mut returned = ReturnedCall {
            wanted: "legacy_sparse_allowed",
            found: false,
        };
        if let Some(body) = body(&admitted, "f") {
            returned.visit_block(body);
        }
        assert!(returned.found);
        let discarded = parsed(
            "fn f() { let _ = crate::marking_evidence::legacy_sparse_allowed(seq, cutoff, now, slots); return Ok(true); }",
        );
        let mut returned = ReturnedCall {
            wanted: "legacy_sparse_allowed",
            found: false,
        };
        if let Some(body) = body(&discarded, "f") {
            returned.visit_block(body);
        }
        assert!(!returned.found);
    }

    #[test]
    fn visibility_decision_must_reject_before_continue() {
        let source = include_str!("../../../../../crates/norn-cell/src/search/scoring.rs");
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
    fn row_disclosure_handles_each_decision() {
        let source = include_str!("../../../../../crates/norn-api/src/object_routes.rs");
        let file = parsed(source);
        let mut visitor = AuthorizationMatch { found: false };
        if let Some(disclosures) = body(&file, "held_marked_disclosed") {
            visitor.visit_block(disclosures);
        }
        assert!(visitor.found);
        let file = parsed(
            "fn f() { rows.into_iter().filter_map(|row| { match decide(grant(a, b), evidence, held) { Presentation::Project => Some(row) } }); }",
        );
        let mut visitor = AuthorizationMatch { found: false };
        visitor.visit_file(&file);
        assert!(!visitor.found);
        let discarded = parsed(
            "fn f() { rows.into_iter().filter_map(|row| { let _ = match decide(grant(a, b), evidence, held) { Presentation::Omit => None, Presentation::CountQuarantine => Some(row), Presentation::Withhold => Some(row), Presentation::Project => Some(row) }; Some(row) }); }",
        );
        let mut visitor = AuthorizationMatch { found: false };
        visitor.visit_file(&discarded);
        assert!(!visitor.found);
    }

    #[test]
    fn actor_grant_must_follow_current_row_and_index_agreement() {
        let source = include_str!("../../../../../crates/norn-cell-rivet/src/search_actor.rs");
        let file = parsed(source);
        let mut visitor = CurrentSnapshotGrant { found: false };
        if let Some(governed) = body(&file, "governed_query") {
            visitor.visit_block(governed);
        }
        assert!(visitor.found);
        let stale = parsed(
            "fn f() { if row.version == Some(live.version) || fields.text_fields.iter().chain(&fields.filter_fields).all(|(key,value)| true) { visibility.allow_doc(ty,id); } }",
        );
        let mut visitor = CurrentSnapshotGrant { found: false };
        visitor.visit_file(&stale);
        assert!(!visitor.found);
    }

    #[test]
    fn actor_grant_is_inside_the_current_latest_row_gate() {
        let source = include_str!("../../../../../crates/norn-cell-rivet/src/search_actor.rs");
        let valid = parsed(source);
        let mut grant = LatestAuthorizedGrant { found: false };
        let mut calls = LatestVisibilityCalls { count: 0 };
        if let Some(governed) = body(&valid, "governed_query") {
            grant.visit_block(governed);
            calls.visit_block(governed);
        }
        assert!(grant.found);
        assert_eq!(calls.count, 1);
        let mutation = "fn f() { for ((ty,id),live) in latest { let Some(row) = read_object(ty,id) else { continue; }; let Some(values) = row.values else { continue; }; if row.version == Some(live.version) && fields.text_fields.iter().chain(&fields.filter_fields).all(|(key,value)| values.get(key).is_some_and(|current| current.as_str() == Some(value.as_str()))) { visibility.allow_doc(ty,id); } } }";
        let disjunction = parsed(&mutation.replace(
            "row.version == Some(live.version) &&",
            "row.version == Some(live.version) ||",
        ));
        let mut grant = LatestAuthorizedGrant { found: false };
        if let Some(function) = body(&disjunction, "f") {
            grant.visit_block(function);
        }
        assert!(!grant.found);
        let duplicate = parsed(&mutation.replace(
            "visibility.allow_doc(ty,id);",
            "visibility.allow_doc(ty,id); visibility.allow_doc(ty,id);",
        ));
        let mut grant = LatestAuthorizedGrant { found: false };
        let mut calls = LatestVisibilityCalls { count: 0 };
        if let Some(function) = body(&duplicate, "f") {
            grant.visit_block(function);
            calls.visit_block(function);
        }
        assert!(!grant.found);
        assert_eq!(calls.count, 2);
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
