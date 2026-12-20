use super::{body, call_name, fail, has_call, is_ident, parse};
use crate::Violation;
use crate::production_ast::imports;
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

fn unwrap_expr(mut expr: &syn::Expr) -> &syn::Expr {
    loop {
        if let syn::Expr::Group(group) = expr {
            expr = &group.expr;
        } else if let syn::Expr::Paren(paren) = expr {
            expr = &paren.expr;
        } else if let syn::Expr::Block(block) = expr
            && block.attrs.is_empty()
            && block.label.is_none()
            && let [syn::Stmt::Expr(inner, None)] = block.block.stmts.as_slice()
        {
            expr = inner;
        } else {
            return expr;
        }
    }
}

fn is_path_suffix(path: &syn::Path, parts: &[&str]) -> bool {
    path.segments.len() >= parts.len()
        && path
            .segments
            .iter()
            .skip(path.segments.len().saturating_sub(parts.len()))
            .zip(parts)
            .all(|(segment, expected)| segment.ident == *expected)
}

fn is_field(expr: &syn::Expr, base: &str, field: &str) -> bool {
    let syn::Expr::Field(access) = unwrap_expr(expr) else {
        return false;
    };
    matches!(&access.member, syn::Member::Named(name) if name == field)
        && is_ident(unwrap_expr(&access.base), base)
}

fn is_ref_ident(expr: &syn::Expr, expected: &str) -> bool {
    let syn::Expr::Reference(reference) = unwrap_expr(expr) else {
        return false;
    };
    reference.mutability.is_none() && is_ident(unwrap_expr(&reference.expr), expected)
}

fn pat_ident(pat: &syn::Pat) -> Option<&syn::Ident> {
    if let syn::Pat::Ident(ident) = pat
        && ident.subpat.is_none()
    {
        return Some(&ident.ident);
    }
    if let syn::Pat::Type(typed) = pat {
        return pat_ident(&typed.pat);
    }
    None
}

fn local_binding(stmt: &syn::Stmt) -> Option<(&syn::Ident, &syn::Expr)> {
    let syn::Stmt::Local(local) = stmt else {
        return None;
    };
    let init = local.init.as_ref()?;
    if init.diverge.is_some() {
        return None;
    }
    Some((pat_ident(&local.pat)?, unwrap_expr(&init.expr)))
}

fn tuple_pair_idents(pat: &syn::Pat) -> Option<(&syn::Ident, &syn::Ident)> {
    let syn::Pat::Tuple(tuple) = pat else {
        return None;
    };
    if tuple.elems.len() != 2 {
        return None;
    }
    Some((
        pat_ident(tuple.elems.first()?)?,
        pat_ident(tuple.elems.iter().nth(1)?)?,
    ))
}

fn is_empty_map_init(expr: &syn::Expr) -> bool {
    let syn::Expr::Call(call) = unwrap_expr(expr) else {
        return false;
    };
    let syn::Expr::Path(path) = unwrap_expr(&call.func) else {
        return false;
    };
    call.args.is_empty()
        && (is_path_suffix(&path.path, &["BTreeMap", "new"])
            || is_path_suffix(&path.path, &["Default", "default"]))
}

fn is_method_on<'ast>(
    expr: &'ast syn::Expr,
    receiver: &str,
    method: &str,
) -> Option<&'ast syn::ExprMethodCall> {
    let syn::Expr::MethodCall(call) = unwrap_expr(expr) else {
        return None;
    };
    (call.method == method && is_ident(unwrap_expr(&call.receiver), receiver)).then_some(call)
}

fn single_closure_param(closure: &syn::ExprClosure) -> Option<&syn::Ident> {
    if closure.inputs.len() != 1 {
        return None;
    }
    pat_ident(closure.inputs.first()?)
}

fn direct_continue(block: &syn::Block) -> bool {
    matches!(
        block.stmts.as_slice(),
        [syn::Stmt::Expr(syn::Expr::Continue(cont), _)] if cont.label.is_none()
    )
}

fn stmt_contains_ident(stmt: &syn::Stmt, expected: &str) -> bool {
    let mut identifiers = BTreeSet::new();
    Identifiers {
        found: &mut identifiers,
    }
    .visit_stmt(stmt);
    identifiers.contains(expected)
}

fn block_contains_ident(block: &syn::Block, expected: &str) -> bool {
    let mut identifiers = BTreeSet::new();
    Identifiers {
        found: &mut identifiers,
    }
    .visit_block(block);
    identifiers.contains(expected)
}

fn expr_contains_ident(expr: &syn::Expr, expected: &str) -> bool {
    let mut identifiers = BTreeSet::new();
    Identifiers {
        found: &mut identifiers,
    }
    .visit_expr(expr);
    identifiers.contains(expected)
}

struct PatContains<'a> {
    target: &'a str,
    found: bool,
}

impl<'ast> Visit<'ast> for PatContains<'_> {
    fn visit_pat_ident(&mut self, node: &'ast syn::PatIdent) {
        self.found |= node.ident == self.target;
        visit::visit_pat_ident(self, node);
    }
}

struct RebindOrMutate<'a> {
    target: &'a str,
    found: bool,
}

impl<'ast> Visit<'ast> for RebindOrMutate<'_> {
    fn visit_local(&mut self, node: &'ast syn::Local) {
        let mut pat = PatContains {
            target: self.target,
            found: false,
        };
        pat.visit_pat(&node.pat);
        self.found |= pat.found;
        visit::visit_local(self, node);
    }

    fn visit_expr_assign(&mut self, node: &'ast syn::ExprAssign) {
        self.found |= expr_contains_ident(&node.left, self.target);
        visit::visit_expr_assign(self, node);
    }

    fn visit_expr_reference(&mut self, node: &'ast syn::ExprReference) {
        if node.mutability.is_some() {
            self.found |= expr_contains_ident(&node.expr, self.target);
        }
        visit::visit_expr_reference(self, node);
    }
}

fn stmt_rebinds_or_mutates(stmt: &syn::Stmt, target: &str) -> bool {
    let mut audit = RebindOrMutate {
        target,
        found: false,
    };
    audit.visit_stmt(stmt);
    audit.found
}

fn slice_rebinds_or_mutates(stmts: &[syn::Stmt], start: usize, end: usize, target: &str) -> bool {
    stmts
        .iter()
        .enumerate()
        .filter(|(idx, _)| *idx >= start && *idx < end)
        .any(|(_, stmt)| stmt_rebinds_or_mutates(stmt, target))
}

struct EarlyExit {
    found: bool,
}

impl<'ast> Visit<'ast> for EarlyExit {
    fn visit_expr_continue(&mut self, _node: &'ast syn::ExprContinue) {
        self.found = true;
    }

    fn visit_expr_break(&mut self, _node: &'ast syn::ExprBreak) {
        self.found = true;
    }

    fn visit_expr_return(&mut self, _node: &'ast syn::ExprReturn) {
        self.found = true;
    }
}

fn stmt_has_early_exit(stmt: &syn::Stmt) -> bool {
    let mut visitor = EarlyExit { found: false };
    visitor.visit_stmt(stmt);
    visitor.found
}

struct HasReturn {
    found: bool,
}

impl<'ast> Visit<'ast> for HasReturn {
    fn visit_expr_return(&mut self, _node: &'ast syn::ExprReturn) {
        self.found = true;
    }
}

fn stmt_has_return(stmt: &syn::Stmt) -> bool {
    let mut visitor = HasReturn { found: false };
    visitor.visit_stmt(stmt);
    visitor.found
}

struct ForbiddenPhaseOneCalls {
    found: bool,
}

impl<'ast> Visit<'ast> for ForbiddenPhaseOneCalls {
    fn visit_expr_call(&mut self, node: &'ast syn::ExprCall) {
        if matches!(
            call_name(node).as_deref(),
            Some(
                "include_bound_document"
                    | "include_document"
                    | "matches_document_binding"
                    | "bound_document"
            )
        ) {
            self.found = true;
        }
        visit::visit_expr_call(self, node);
    }

    fn visit_expr_method_call(&mut self, node: &'ast syn::ExprMethodCall) {
        if node.method == "bound_document"
            || node.method == "include_bound_document"
            || node.method == "include_document"
            || node.method == "matches_document_binding"
        {
            self.found = true;
        }
        visit::visit_expr_method_call(self, node);
    }
}

fn has_forbidden_phase_one_calls(block: &syn::Block) -> bool {
    let mut visitor = ForbiddenPhaseOneCalls { found: false };
    visitor.visit_block(block);
    visitor.found
}

fn is_map_insert_pair(expr: &syn::Expr, map: &str, key: &str, value: &str) -> bool {
    let Some(call) = is_method_on(expr, map, "insert") else {
        return false;
    };
    call.args.len() == 2
        && call
            .args
            .first()
            .is_some_and(|arg| is_ident(unwrap_expr(arg), key))
        && call
            .args
            .iter()
            .nth(1)
            .is_some_and(|arg| is_ident(unwrap_expr(arg), value))
}

struct InsertAudit<'a> {
    map: &'a str,
    key: &'a str,
    value: &'a str,
    total: usize,
    matching: usize,
}

impl<'ast> Visit<'ast> for InsertAudit<'_> {
    fn visit_expr_method_call(&mut self, call: &'ast syn::ExprMethodCall) {
        if call.method == "insert" && is_ident(unwrap_expr(&call.receiver), self.map) {
            self.total = self.total.saturating_add(1);
            let exact = call.args.len() == 2
                && call
                    .args
                    .first()
                    .is_some_and(|arg| is_ident(unwrap_expr(arg), self.key))
                && call
                    .args
                    .iter()
                    .nth(1)
                    .is_some_and(|arg| is_ident(unwrap_expr(arg), self.value));
            if exact {
                self.matching = self.matching.saturating_add(1);
            }
        }
        visit::visit_expr_method_call(self, call);
    }
}

fn is_entry_field_or_clone(expr: &syn::Expr, entry: &str, field: &str) -> bool {
    if is_field(expr, entry, field) {
        return true;
    }
    let syn::Expr::MethodCall(call) = unwrap_expr(expr) else {
        return false;
    };
    (call.method == "clone" || call.method == "to_owned")
        && call.args.is_empty()
        && is_field(&call.receiver, entry, field)
}

fn is_key_binding(stmt: &syn::Stmt, entry: &str) -> Option<String> {
    let (ident, expr) = local_binding(stmt)?;
    let syn::Expr::Tuple(tuple) = expr else {
        return None;
    };
    if tuple.elems.len() != 2 {
        return None;
    }
    let ok = tuple
        .elems
        .first()
        .is_some_and(|arg| is_entry_field_or_clone(arg, entry, "object_type"))
        && tuple
            .elems
            .iter()
            .nth(1)
            .is_some_and(|arg| is_entry_field_or_clone(arg, entry, "object_id"));
    ok.then(|| ident.to_string())
}

fn is_permits_key_call(expr: &syn::Expr, key: &str) -> bool {
    let Some(call) = is_method_on(expr, "visibility", "permits_key") else {
        return false;
    };
    call.args.len() == 1 && call.args.first().is_some_and(|arg| is_ref_ident(arg, key))
}

fn is_key_permission_rejection(stmt: &syn::Stmt, key: &str) -> bool {
    let syn::Stmt::Expr(syn::Expr::If(branch), _) = stmt else {
        return false;
    };
    if branch.else_branch.is_some() || !direct_continue(&branch.then_branch) {
        return false;
    }
    matches!(unwrap_expr(&branch.cond), syn::Expr::Unary(unary)
        if matches!(unary.op, syn::UnOp::Not(_)) && is_permits_key_call(&unary.expr, key))
}

fn is_live_doc_ref_struct(expr: &syn::Expr, seg: Option<&str>, base: &str) -> bool {
    let syn::Expr::Struct(record) = unwrap_expr(expr) else {
        return false;
    };
    if !is_path_suffix(&record.path, &["LiveDocRef"])
        || record.rest.is_some()
        || record.fields.len() != 4
    {
        return false;
    }
    let mut matched = BTreeSet::new();
    for field in &record.fields {
        let syn::Member::Named(name) = &field.member else {
            return false;
        };
        let key = if name == "segment_idx"
            && seg.map_or_else(
                || is_field(&field.expr, base, "segment_idx"),
                |seg_name| is_ident(unwrap_expr(&field.expr), seg_name),
            ) {
            "segment_idx"
        } else if name == "doc_id" && is_field(&field.expr, base, "doc_id") {
            "doc_id"
        } else if name == "version" && is_field(&field.expr, base, "version") {
            "version"
        } else if name == "commit_seq" && is_field(&field.expr, base, "commit_seq") {
            "commit_seq"
        } else {
            return false;
        };
        matched.insert(key);
    }
    matched.len() == 4
}

fn is_prior_live_ref_expr(expr: &syn::Expr, live: &str, key: &str) -> bool {
    let syn::Expr::MethodCall(map) = unwrap_expr(expr) else {
        return false;
    };
    if map.method != "map" || map.args.len() != 1 {
        return false;
    }
    let Some(get) = is_method_on(&map.receiver, live, "get") else {
        return false;
    };
    if get.args.len() != 1 || !get.args.first().is_some_and(|arg| is_ref_ident(arg, key)) {
        return false;
    }
    let Some(syn::Expr::Closure(closure)) = map.args.first().map(unwrap_expr) else {
        return false;
    };
    let Some(old_param) = single_closure_param(closure) else {
        return false;
    };
    let old_name = old_param.to_string();
    is_live_doc_ref_struct(&closure.body, None, &old_name)
}

fn is_tombstone_lookup(expr: &syn::Expr, key: &str) -> bool {
    let syn::Expr::MethodCall(copied) = unwrap_expr(expr) else {
        return false;
    };
    if copied.method != "copied" || !copied.args.is_empty() {
        return false;
    }
    let Some(get) = is_method_on(&copied.receiver, "tombstones", "get") else {
        return false;
    };
    get.args.len() == 1 && get.args.first().is_some_and(|arg| is_ref_ident(arg, key))
}

struct LiveSelectionVars<'a> {
    live: &'a str,
    seg: &'a str,
    entry: &'a str,
    key: &'a str,
    reference: Option<&'a str>,
    prior: Option<&'a str>,
}

fn is_live_revision_rejection(stmt: &syn::Stmt, vars: &LiveSelectionVars<'_>) -> bool {
    let syn::Stmt::Expr(syn::Expr::If(branch), _) = stmt else {
        return false;
    };
    if branch.else_branch.is_some() || !direct_continue(&branch.then_branch) {
        return false;
    }
    let syn::Expr::Unary(unary) = unwrap_expr(&branch.cond) else {
        return false;
    };
    if !matches!(unary.op, syn::UnOp::Not(_)) {
        return false;
    }
    let syn::Expr::Call(call) = unwrap_expr(&unary.expr) else {
        return false;
    };
    call_name(call).as_deref() == Some("selects_live_revision")
        && call.args.len() == 3
        && call.args.first().is_some_and(|arg| {
            is_live_doc_ref_struct(arg, Some(vars.seg), vars.entry)
                || vars
                    .reference
                    .is_some_and(|name| is_ident(unwrap_expr(arg), name))
        })
        && call.args.iter().nth(1).is_some_and(|arg| {
            is_prior_live_ref_expr(arg, vars.live, vars.key)
                || vars
                    .prior
                    .is_some_and(|name| is_ident(unwrap_expr(arg), name))
        })
        && call
            .args
            .iter()
            .nth(2)
            .is_some_and(|arg| is_tombstone_lookup(arg, vars.key))
}

fn is_candidate_binding(stmt: &syn::Stmt, seg: &str, entry: &str) -> Option<String> {
    let (ident, expr) = local_binding(stmt)?;
    let syn::Expr::Struct(record) = expr else {
        return None;
    };
    if !is_path_suffix(&record.path, &["AuthorizedDoc"]) || record.rest.is_some() {
        return None;
    }
    let mut matched = BTreeSet::new();
    for field in &record.fields {
        let syn::Member::Named(name) = &field.member else {
            return None;
        };
        let key = if name == "segment_idx" {
            if !is_ident(unwrap_expr(&field.expr), seg) {
                return None;
            }
            "segment_idx"
        } else if name == "doc_id" {
            if !is_field(&field.expr, entry, "doc_id") {
                return None;
            }
            "doc_id"
        } else if name == "version" {
            if !is_field(&field.expr, entry, "version") {
                return None;
            }
            "version"
        } else if name == "commit_seq" {
            if !is_field(&field.expr, entry, "commit_seq") {
                return None;
            }
            "commit_seq"
        } else if name == "object_type" {
            if !is_entry_field_or_clone(&field.expr, entry, "object_type") {
                return None;
            }
            "object_type"
        } else if name == "object_id" {
            if !is_entry_field_or_clone(&field.expr, entry, "object_id") {
                return None;
            }
            "object_id"
        } else {
            continue;
        };
        matched.insert(key);
    }
    (matched.len() == 6).then(|| ident.to_string())
}

fn segment_loop_header(node: &syn::ExprForLoop) -> Option<(String, String)> {
    let (seg, meta) = tuple_pair_idents(&node.pat)?;
    if seg == meta {
        return None;
    }
    let syn::Expr::MethodCall(enumerate) = unwrap_expr(&node.expr) else {
        return None;
    };
    if enumerate.method != "enumerate" || !enumerate.args.is_empty() {
        return None;
    }
    let iter = is_method_on(&enumerate.receiver, "segment_metas", "iter")?;
    iter.args
        .is_empty()
        .then(|| (seg.to_string(), meta.to_string()))
}

fn doc_loop_entry(node: &syn::ExprForLoop, meta: &str) -> Option<String> {
    let syn::Expr::Reference(reference) = unwrap_expr(&node.expr) else {
        return None;
    };
    if reference.mutability.is_some() || !is_field(&reference.expr, meta, "docs") {
        return None;
    }
    pat_ident(&node.pat).map(ToString::to_string)
}

fn is_live_selection_body(stmts: &[syn::Stmt], live: &str, seg: &str, entry: &str) -> bool {
    let Some((key_idx, key)) = stmts
        .iter()
        .enumerate()
        .find_map(|(idx, stmt)| is_key_binding(stmt, entry).map(|name| (idx, name)))
    else {
        return false;
    };
    let ref_binding = stmts.iter().enumerate().find_map(|(idx, stmt)| {
        let (ident, expr) = local_binding(stmt)?;
        is_live_doc_ref_struct(expr, Some(seg), entry).then(|| (idx, ident.to_string()))
    });
    let prior_binding = stmts.iter().enumerate().find_map(|(idx, stmt)| {
        let (ident, expr) = local_binding(stmt)?;
        is_prior_live_ref_expr(expr, live, &key).then(|| (idx, ident.to_string()))
    });
    let vars = LiveSelectionVars {
        live,
        seg,
        entry,
        key: &key,
        reference: ref_binding.as_ref().map(|(_, name)| name.as_str()),
        prior: prior_binding.as_ref().map(|(_, name)| name.as_str()),
    };
    let Some(gate_idx) = stmts
        .iter()
        .enumerate()
        .find_map(|(idx, stmt)| is_live_revision_rejection(stmt, &vars).then_some(idx))
    else {
        return false;
    };
    let Some((cand_idx, candidate)) = stmts
        .iter()
        .enumerate()
        .find_map(|(idx, stmt)| is_candidate_binding(stmt, seg, entry).map(|name| (idx, name)))
    else {
        return false;
    };
    let Some(insert_idx) = stmts.iter().enumerate().find_map(|(idx, stmt)| {
        matches!(stmt, syn::Stmt::Expr(expr, _) if is_map_insert_pair(expr, live, &key, &candidate))
            .then_some(idx)
    }) else {
        return false;
    };
    let prior_idx = prior_binding.as_ref().map(|(idx, _)| *idx);
    let ordered = key_idx < gate_idx
        && gate_idx < insert_idx
        && cand_idx < insert_idx
        && ref_binding.as_ref().is_none_or(|(idx, _)| *idx < gate_idx)
        && prior_idx.is_none_or(|idx| key_idx < idx && idx < gate_idx);
    if !ordered {
        return false;
    }
    let clean_exits = stmts.iter().enumerate().all(|(idx, stmt)| {
        idx == gate_idx || is_key_permission_rejection(stmt, &key) || !stmt_has_early_exit(stmt)
    });
    let clean_live = stmts.iter().enumerate().all(|(idx, stmt)| {
        Some(idx) == prior_idx
            || (prior_idx.is_none() && idx == gate_idx)
            || idx == insert_idx
            || !stmt_contains_ident(stmt, live)
    });
    let stable_vars = !slice_rebinds_or_mutates(stmts, 0, insert_idx, seg)
        && !slice_rebinds_or_mutates(stmts, 0, cand_idx.max(gate_idx).saturating_add(1), entry)
        && !slice_rebinds_or_mutates(stmts, key_idx.saturating_add(1), insert_idx, &key)
        && !slice_rebinds_or_mutates(stmts, cand_idx.saturating_add(1), insert_idx, &candidate)
        && ref_binding.as_ref().is_none_or(|(idx, name)| {
            !slice_rebinds_or_mutates(stmts, idx.saturating_add(1), gate_idx, name)
        })
        && prior_binding.as_ref().is_none_or(|(idx, name)| {
            !slice_rebinds_or_mutates(stmts, idx.saturating_add(1), gate_idx, name)
        });
    clean_exits && clean_live && stable_vars
}

fn is_live_selection_loop(stmt: &syn::Stmt, live: &str, latest: &str) -> bool {
    let syn::Stmt::Expr(syn::Expr::ForLoop(outer), _) = stmt else {
        return false;
    };
    let Some((seg, meta)) = segment_loop_header(outer) else {
        return false;
    };
    if block_contains_ident(&outer.body, latest) || has_forbidden_phase_one_calls(&outer.body) {
        return false;
    }
    let mut inner_match = None;
    for (idx, inner_stmt) in outer.body.stmts.iter().enumerate() {
        if let syn::Stmt::Expr(syn::Expr::ForLoop(inner), _) = inner_stmt
            && let Some(entry) = doc_loop_entry(inner, &meta)
        {
            if inner_match.is_some() {
                return false;
            }
            inner_match = Some((idx, inner, entry));
        }
    }
    let Some((inner_idx, inner, entry)) = inner_match else {
        return false;
    };
    let outer_clean = outer.body.stmts.iter().enumerate().all(|(idx, s)| {
        idx == inner_idx || (!stmt_has_early_exit(s) && !stmt_contains_ident(s, live))
    });
    if !outer_clean || !is_live_selection_body(&inner.body.stmts, live, &seg, &entry) {
        return false;
    }
    let Some(key) = inner
        .body
        .stmts
        .iter()
        .find_map(|s| is_key_binding(s, &entry))
    else {
        return false;
    };
    let Some(candidate) = inner
        .body
        .stmts
        .iter()
        .find_map(|s| is_candidate_binding(s, &seg, &entry))
    else {
        return false;
    };
    let mut inserts = InsertAudit {
        map: live,
        key: &key,
        value: &candidate,
        total: 0,
        matching: 0,
    };
    inserts.visit_block(&outer.body);
    inserts.total == 1 && inserts.matching == 1
}

fn is_fields_binding(stmt: &syn::Stmt, key: &str) -> Option<String> {
    let (ident, expr) = local_binding(stmt)?;
    let syn::Expr::MethodCall(call) = expr else {
        return None;
    };
    let receiver_ok = is_field(&call.receiver, "visibility", "allowed_fields");
    let arg_ok = call.method == "get"
        && call.args.len() == 1
        && call.args.first().is_some_and(|arg| is_ref_ident(arg, key));
    (receiver_ok && arg_ok).then(|| ident.to_string())
}

fn is_bool_pat(pat: &syn::Pat, expected: bool) -> bool {
    matches!(
        pat,
        syn::Pat::Lit(syn::ExprLit {
            lit: syn::Lit::Bool(lit),
            ..
        }) if lit.value == expected
    )
}

fn is_wild_or_ident(pat: &syn::Pat) -> bool {
    matches!(pat, syn::Pat::Wild(_))
        || matches!(pat, syn::Pat::Ident(ident) if ident.subpat.is_none() && ident.ident != "None")
}

fn is_some_pat(pat: &syn::Pat) -> bool {
    let syn::Pat::TupleStruct(tuple) = pat else {
        return false;
    };
    is_path_suffix(&tuple.path, &["Some"])
        && tuple.elems.len() == 1
        && tuple.elems.first().is_some_and(is_wild_or_ident)
}

fn is_none_pat(pat: &syn::Pat) -> bool {
    if let syn::Pat::Ident(ident) = pat {
        return ident.by_ref.is_none()
            && ident.mutability.is_none()
            && ident.subpat.is_none()
            && ident.ident == "None";
    }
    if let syn::Pat::Path(path) = pat {
        return is_path_suffix(&path.path, &["None"]);
    }
    false
}

fn is_access_variant(expr: &syn::Expr, variant: &str) -> bool {
    matches!(unwrap_expr(expr), syn::Expr::Path(path)
        if is_path_suffix(&path.path, &["Access", variant]))
}

fn is_access_binding(stmt: &syn::Stmt, key: &str, fields: &str) -> Option<String> {
    let (ident, expr) = local_binding(stmt)?;
    let syn::Expr::Match(match_expr) = expr else {
        return None;
    };
    let syn::Expr::Tuple(scrutinee) = unwrap_expr(&match_expr.expr) else {
        return None;
    };
    if scrutinee.elems.len() != 2
        || !scrutinee
            .elems
            .first()
            .is_some_and(|arg| is_permits_key_call(arg, key))
        || !scrutinee
            .elems
            .iter()
            .nth(1)
            .is_some_and(|arg| is_ident(unwrap_expr(arg), fields))
        || match_expr.arms.len() != 3
    {
        return None;
    }
    let mut denied = false;
    let mut limited = false;
    let mut full = false;
    for arm in &match_expr.arms {
        if arm.guard.is_some() {
            return None;
        }
        let syn::Pat::Tuple(pat) = &arm.pat else {
            return None;
        };
        if pat.elems.len() != 2 {
            return None;
        }
        let first = pat.elems.first()?;
        let second = pat.elems.iter().nth(1)?;
        if is_bool_pat(first, false)
            && is_wild_or_ident(second)
            && is_access_variant(&arm.body, "Denied")
        {
            denied = true;
        } else if is_bool_pat(first, true)
            && is_some_pat(second)
            && is_access_variant(&arm.body, "Limited")
        {
            limited = true;
        } else if is_bool_pat(first, true)
            && is_none_pat(second)
            && is_access_variant(&arm.body, "Full")
        {
            full = true;
        } else {
            return None;
        }
    }
    (denied && limited && full).then(|| ident.to_string())
}

fn is_predicate_visible_binding(stmt: &syn::Stmt, fields: &str) -> Option<String> {
    let (ident, expr) = local_binding(stmt)?;
    let outer_call = is_method_on(expr, fields, "is_none_or")?;
    if outer_call.args.len() != 1 {
        return None;
    }
    let syn::Expr::Closure(outer_closure) = unwrap_expr(outer_call.args.first()?) else {
        return None;
    };
    let allowed = single_closure_param(outer_closure)?.to_string();
    let syn::Expr::MethodCall(all_call) = unwrap_expr(&outer_closure.body) else {
        return None;
    };
    if all_call.method != "all" || all_call.args.len() != 1 {
        return None;
    }
    let syn::Expr::MethodCall(iter_call) = unwrap_expr(&all_call.receiver) else {
        return None;
    };
    if iter_call.method != "iter"
        || !iter_call.args.is_empty()
        || !is_field(&iter_call.receiver, "query", "filters")
    {
        return None;
    }
    let syn::Expr::Closure(inner_closure) = unwrap_expr(all_call.args.first()?) else {
        return None;
    };
    let filter = single_closure_param(inner_closure)?.to_string();
    let contains_call = is_method_on(&inner_closure.body, &allowed, "contains")?;
    if contains_call.args.len() != 1 {
        return None;
    }
    let field_call = is_method_on(contains_call.args.first()?, &filter, "field")?;
    field_call.args.is_empty().then(|| ident.to_string())
}

fn is_document_binding_expr(expr: &syn::Expr, candidate: &str) -> bool {
    let syn::Expr::Struct(record) = unwrap_expr(expr) else {
        return false;
    };
    if !is_path_suffix(&record.path, &["DocumentBinding"])
        || record.rest.is_some()
        || record.fields.len() != 3
    {
        return false;
    }
    let mut matched = BTreeSet::new();
    for field in &record.fields {
        let syn::Member::Named(name) = &field.member else {
            return false;
        };
        let key = if name == "segment_idx" && is_field(&field.expr, candidate, "segment_idx") {
            "segment_idx"
        } else if name == "doc_id" && is_field(&field.expr, candidate, "doc_id") {
            "doc_id"
        } else if name == "version" && is_field(&field.expr, candidate, "version") {
            "version"
        } else {
            return false;
        };
        matched.insert(key);
    }
    matched.len() == 3
}

fn is_bound_document_call(expr: &syn::Expr, key: &str) -> bool {
    let Some(call) = is_method_on(expr, "visibility", "bound_document") else {
        return false;
    };
    call.args.len() == 1 && call.args.first().is_some_and(|arg| is_ref_ident(arg, key))
}

struct BoundDecisionVars<'a> {
    key: &'a str,
    candidate: &'a str,
    access: &'a str,
    predicate: &'a str,
    actual: Option<&'a str>,
}

fn is_bound_decision_rejection(stmt: &syn::Stmt, vars: &BoundDecisionVars<'_>) -> bool {
    let syn::Stmt::Expr(syn::Expr::If(condition), _) = stmt else {
        return false;
    };
    if condition.else_branch.is_some() || !direct_continue(&condition.then_branch) {
        return false;
    }
    let syn::Expr::Unary(unary) = unwrap_expr(&condition.cond) else {
        return false;
    };
    if !matches!(unary.op, syn::UnOp::Not(_)) {
        return false;
    }
    let syn::Expr::Call(call) = unwrap_expr(&unary.expr) else {
        return false;
    };
    call_name(call).as_deref() == Some("include_bound_document")
        && call.args.len() == 5
        && call
            .args
            .first()
            .is_some_and(|arg| is_ident(unwrap_expr(arg), vars.access))
        && call
            .args
            .iter()
            .nth(1)
            .is_some_and(|arg| is_ident(unwrap_expr(arg), vars.predicate))
        && call
            .args
            .iter()
            .nth(2)
            .is_some_and(|arg| is_trigram_check(unwrap_expr(arg)))
        && call
            .args
            .iter()
            .nth(3)
            .is_some_and(|arg| is_bound_document_call(arg, vars.key))
        && call.args.iter().nth(4).is_some_and(|arg| {
            is_document_binding_expr(arg, vars.candidate)
                || vars
                    .actual
                    .is_some_and(|name| is_ident(unwrap_expr(arg), name))
        })
}

fn is_authorization_filter_loop(stmt: &syn::Stmt, live: &str, latest: &str) -> bool {
    let syn::Stmt::Expr(syn::Expr::ForLoop(node), _) = stmt else {
        return false;
    };
    let Some((key_ident, candidate_ident)) = tuple_pair_idents(&node.pat) else {
        return false;
    };
    if key_ident == candidate_ident || !is_ident(unwrap_expr(&node.expr), live) {
        return false;
    }
    let key = key_ident.to_string();
    let candidate = candidate_ident.to_string();
    let stmts = &node.body.stmts;
    let Some((fields_idx, fields)) = stmts
        .iter()
        .enumerate()
        .find_map(|(idx, s)| is_fields_binding(s, &key).map(|name| (idx, name)))
    else {
        return false;
    };
    let Some((access_idx, access)) = stmts
        .iter()
        .enumerate()
        .find_map(|(idx, s)| is_access_binding(s, &key, &fields).map(|name| (idx, name)))
    else {
        return false;
    };
    let Some((pred_idx, predicate)) = stmts
        .iter()
        .enumerate()
        .find_map(|(idx, s)| is_predicate_visible_binding(s, &fields).map(|name| (idx, name)))
    else {
        return false;
    };
    let actual_binding = stmts.iter().enumerate().find_map(|(idx, s)| {
        let (ident, expr) = local_binding(s)?;
        is_document_binding_expr(expr, &candidate).then(|| (idx, ident.to_string()))
    });
    let vars = BoundDecisionVars {
        key: &key,
        candidate: &candidate,
        access: &access,
        predicate: &predicate,
        actual: actual_binding.as_ref().map(|(_, name)| name.as_str()),
    };
    let Some(guard_idx) = stmts
        .iter()
        .enumerate()
        .find_map(|(idx, s)| is_bound_decision_rejection(s, &vars).then_some(idx))
    else {
        return false;
    };
    let ordered = fields_idx < access_idx
        && fields_idx < pred_idx
        && access_idx < guard_idx
        && pred_idx < guard_idx
        && actual_binding
            .as_ref()
            .is_none_or(|(idx, _)| *idx < guard_idx);
    if !ordered {
        return false;
    }
    let early_latest = stmts
        .iter()
        .take(guard_idx)
        .any(|s| stmt_contains_ident(s, latest));
    let stable_vars = !slice_rebinds_or_mutates(stmts, 0, stmts.len(), &key)
        && !slice_rebinds_or_mutates(stmts, 0, stmts.len(), &candidate)
        && !slice_rebinds_or_mutates(stmts, fields_idx.saturating_add(1), guard_idx, &fields)
        && !slice_rebinds_or_mutates(stmts, access_idx.saturating_add(1), guard_idx, &access)
        && !slice_rebinds_or_mutates(stmts, pred_idx.saturating_add(1), guard_idx, &predicate)
        && actual_binding.as_ref().is_none_or(|(idx, name)| {
            !slice_rebinds_or_mutates(stmts, idx.saturating_add(1), guard_idx, name)
        });
    if early_latest || !stable_vars {
        return false;
    }
    let mut inserts = InsertAudit {
        map: latest,
        key: &key,
        value: &candidate,
        total: 0,
        matching: 0,
    };
    for later in stmts.iter().skip(guard_idx.saturating_add(1)) {
        inserts.visit_stmt(later);
    }
    inserts.total > 0 && inserts.total == inserts.matching
}

fn returns_ident(stmt: &syn::Stmt, expected: &str) -> bool {
    if let syn::Stmt::Expr(syn::Expr::Return(result), _) = stmt {
        return result
            .expr
            .as_deref()
            .is_some_and(|expr| is_ident(unwrap_expr(expr), expected));
    }
    if let syn::Stmt::Expr(expr, None) = stmt {
        return is_ident(unwrap_expr(expr), expected);
    }
    false
}

fn item_fn<'ast>(file: &'ast syn::File, name: &str) -> Option<&'ast syn::ItemFn> {
    let mut found = None;
    for item in &file.items {
        if let syn::Item::Fn(func) = item
            && func.sig.ident == name
        {
            if found.is_some() {
                return None;
            }
            found = Some(func);
        }
    }
    found
}

fn fn_param_names(sig: &syn::Signature) -> Option<Vec<String>> {
    let mut names = Vec::with_capacity(sig.inputs.len());
    for arg in &sig.inputs {
        let syn::FnArg::Typed(typed) = arg else {
            return None;
        };
        names.push(pat_ident(&typed.pat)?.to_string());
    }
    Some(names)
}

fn single_tail_expr(block: &syn::Block) -> Option<&syn::Expr> {
    if let [syn::Stmt::Expr(syn::Expr::Return(result), _)] = block.stmts.as_slice() {
        return result.expr.as_deref().map(unwrap_expr);
    }
    if let [syn::Stmt::Expr(expr, None)] = block.stmts.as_slice() {
        return Some(unwrap_expr(expr));
    }
    None
}

fn path_eq(path: &[String], expected: &[&str]) -> bool {
    path.len() == expected.len()
        && path
            .iter()
            .zip(expected)
            .all(|(actual, want)| actual == want)
}

fn imports_shared_cores(file: &syn::File) -> bool {
    if body(file, "include_bound_document").is_some()
        || body(file, "matches_document_binding").is_some()
        || body(file, "selects_live_revision").is_some()
    {
        return false;
    }
    let mut has_gate = false;
    let mut has_binding = false;
    let mut has_select = false;
    let mut has_live_ref = false;
    for item in &file.items {
        let syn::Item::Use(use_item) = item else {
            continue;
        };
        let mut prefix = Vec::new();
        imports(&use_item.tree, &mut prefix, &mut |path, alias| {
            if path_eq(
                path,
                &["super", "visibility_core", "include_bound_document"],
            ) && alias == "include_bound_document"
            {
                has_gate = true;
            }
            if path_eq(path, &["super", "visibility_core", "DocumentBinding"])
                && alias == "DocumentBinding"
            {
                has_binding = true;
            }
            if path_eq(path, &["super", "visibility_core", "*"]) {
                has_gate = true;
                has_binding = true;
            }
            if path_eq(path, &["super", "revision_core", "selects_live_revision"])
                && alias == "selects_live_revision"
            {
                has_select = true;
            }
            if path_eq(path, &["super", "revision_core", "LiveDocRef"]) && alias == "LiveDocRef" {
                has_live_ref = true;
            }
            if path_eq(path, &["super", "revision_core", "*"]) {
                has_select = true;
                has_live_ref = true;
            }
        });
    }
    has_gate && has_binding && has_select && has_live_ref
}

fn resolves_latest_authorized_block(block: &syn::Block) -> bool {
    let Some(last_idx) = block.stmts.len().checked_sub(1) else {
        return false;
    };
    if block.stmts.iter().take(last_idx).any(stmt_has_return) {
        return false;
    }
    let mut empty_maps = Vec::new();
    for (idx, stmt) in block.stmts.iter().enumerate() {
        if let Some((ident, expr)) = local_binding(stmt)
            && is_empty_map_init(expr)
        {
            empty_maps.push((idx, ident.to_string()));
        }
    }
    for (live_init_idx, live) in &empty_maps {
        for (latest_init_idx, latest) in &empty_maps {
            if live == latest {
                continue;
            }
            let Some(phase1_idx) = block
                .stmts
                .iter()
                .enumerate()
                .skip(live_init_idx.saturating_add(1))
                .find_map(|(idx, stmt)| is_live_selection_loop(stmt, live, latest).then_some(idx))
            else {
                continue;
            };
            let phase2_start = phase1_idx.max(*latest_init_idx).saturating_add(1);
            let Some(phase2_idx) =
                block
                    .stmts
                    .iter()
                    .enumerate()
                    .skip(phase2_start)
                    .find_map(|(idx, stmt)| {
                        is_authorization_filter_loop(stmt, live, latest).then_some(idx)
                    })
            else {
                continue;
            };
            if phase2_idx >= last_idx
                || !block
                    .stmts
                    .last()
                    .is_some_and(|stmt| returns_ident(stmt, latest))
            {
                continue;
            }
            let live_isolated = block.stmts.iter().enumerate().all(|(idx, stmt)| {
                idx == *live_init_idx
                    || idx == phase1_idx
                    || idx == phase2_idx
                    || !stmt_contains_ident(stmt, live)
            });
            let latest_isolated = block.stmts.iter().enumerate().all(|(idx, stmt)| {
                idx == *latest_init_idx
                    || idx == phase2_idx
                    || idx == last_idx
                    || !stmt_contains_ident(stmt, latest)
            });
            if live_isolated && latest_isolated {
                return true;
            }
        }
    }
    false
}

fn resolves_latest_authorized(file: &syn::File) -> bool {
    imports_shared_cores(file)
        && body(file, "resolve_latest_authorized").is_some_and(resolves_latest_authorized_block)
}

fn is_tombstone_match_arm(arm: &syn::Arm, candidate: &str) -> bool {
    let syn::Pat::TupleStruct(tuple) = &arm.pat else {
        return false;
    };
    if !is_path_suffix(&tuple.path, &["Some"]) || tuple.elems.len() != 1 {
        return false;
    }
    let Some(deleted_ident) = tuple.elems.first().and_then(pat_ident) else {
        return false;
    };
    let Some((_, guard)) = &arm.guard else {
        return false;
    };
    let deleted = deleted_ident.to_string();
    let syn::Expr::Binary(compare) = unwrap_expr(guard) else {
        return false;
    };
    let guard_ok = (matches!(compare.op, syn::BinOp::Le(_))
        && is_field(&compare.left, candidate, "version")
        && is_ident(unwrap_expr(&compare.right), &deleted))
        || (matches!(compare.op, syn::BinOp::Ge(_))
            && is_ident(unwrap_expr(&compare.left), &deleted)
            && is_field(&compare.right, candidate, "version"));
    let returns_false = matches!(
        unwrap_expr(&arm.body),
        syn::Expr::Return(ret)
            if matches!(
                ret.expr.as_deref().map(unwrap_expr),
                Some(syn::Expr::Lit(syn::ExprLit {
                    lit: syn::Lit::Bool(lit),
                    ..
                })) if !lit.value
            )
    );
    guard_ok && returns_false
}

fn is_binary_field_gt(compare: &syn::ExprBinary, lhs: &str, rhs: &str, field: &str) -> bool {
    (matches!(compare.op, syn::BinOp::Gt(_))
        && is_field(&compare.left, lhs, field)
        && is_field(&compare.right, rhs, field))
        || (matches!(compare.op, syn::BinOp::Lt(_))
            && is_field(&compare.left, rhs, field)
            && is_field(&compare.right, lhs, field))
}

struct FieldOrderChecks<'a> {
    lhs: &'a str,
    rhs: &'a str,
    fields: BTreeSet<&'static str>,
}

impl<'ast> Visit<'ast> for FieldOrderChecks<'_> {
    fn visit_expr_binary(&mut self, node: &'ast syn::ExprBinary) {
        for field in ["version", "commit_seq", "segment_idx", "doc_id"] {
            if is_binary_field_gt(node, self.lhs, self.rhs, field) {
                self.fields.insert(field);
            }
        }
        visit::visit_expr_binary(self, node);
    }
}

fn enforces_live_revision(file: &syn::File) -> bool {
    let Some(func) = item_fn(file, "selects_live_revision") else {
        return false;
    };
    let Some(params) = fn_param_names(&func.sig) else {
        return false;
    };
    let [candidate, prior, tombstone] = params.as_slice() else {
        return false;
    };
    let tombstone_checked = func.block.stmts.iter().any(|stmt| {
        let syn::Stmt::Expr(syn::Expr::Match(match_expr), _) = stmt else {
            return false;
        };
        is_ident(unwrap_expr(&match_expr.expr), tombstone)
            && match_expr
                .arms
                .iter()
                .any(|arm| is_tombstone_match_arm(arm, candidate))
    });
    let prior_ident = func.block.stmts.iter().find_map(|stmt| {
        let syn::Stmt::Local(local) = stmt else {
            return None;
        };
        let init = local.init.as_ref()?;
        if !is_ident(unwrap_expr(&init.expr), prior) {
            return None;
        }
        let (_, diverge) = init.diverge.as_ref()?;
        let syn::Expr::Block(diverge_block) = diverge.as_ref() else {
            return None;
        };
        if !matches!(
            single_tail_expr(&diverge_block.block),
            Some(syn::Expr::Lit(syn::ExprLit {
                lit: syn::Lit::Bool(lit),
                ..
            })) if lit.value
        ) {
            return None;
        }
        let syn::Pat::TupleStruct(tuple) = &local.pat else {
            return None;
        };
        if !is_path_suffix(&tuple.path, &["Some"]) || tuple.elems.len() != 1 {
            return None;
        }
        tuple
            .elems
            .first()
            .and_then(pat_ident)
            .map(ToString::to_string)
    });
    let Some(old) = prior_ident else {
        return false;
    };
    let mut checks = FieldOrderChecks {
        lhs: candidate,
        rhs: &old,
        fields: BTreeSet::new(),
    };
    checks.visit_block(&func.block);
    tombstone_checked && checks.fields.len() == 4
}

fn collect_and_terms<'ast>(expr: &'ast syn::Expr, out: &mut Vec<&'ast syn::Expr>) {
    let expr = unwrap_expr(expr);
    if let syn::Expr::Binary(binary) = expr
        && matches!(binary.op, syn::BinOp::And(_))
    {
        collect_and_terms(&binary.left, out);
        collect_and_terms(&binary.right, out);
    } else {
        out.push(expr);
    }
}

fn is_field_eq(expr: &syn::Expr, lhs: &str, rhs: &str, field: &str) -> bool {
    let syn::Expr::Binary(compare) = unwrap_expr(expr) else {
        return false;
    };
    matches!(compare.op, syn::BinOp::Eq(_))
        && ((is_field(&compare.left, lhs, field) && is_field(&compare.right, rhs, field))
            || (is_field(&compare.left, rhs, field) && is_field(&compare.right, lhs, field)))
}

fn valid_matches_document_binding(file: &syn::File) -> bool {
    let Some(func) = item_fn(file, "matches_document_binding") else {
        return false;
    };
    let Some(params) = fn_param_names(&func.sig) else {
        return false;
    };
    let [expected, actual] = params.as_slice() else {
        return false;
    };
    let Some(syn::Expr::Match(match_expr)) = single_tail_expr(&func.block) else {
        return false;
    };
    if !is_ident(unwrap_expr(&match_expr.expr), expected) || match_expr.arms.len() != 2 {
        return false;
    }
    let mut some_checked = false;
    let mut none_checked = false;
    for arm in &match_expr.arms {
        if arm.guard.is_some() {
            return false;
        }
        if let syn::Pat::TupleStruct(tuple) = &arm.pat
            && is_path_suffix(&tuple.path, &["Some"])
            && tuple.elems.len() == 1
            && let Some(bound_ident) = tuple.elems.first().and_then(pat_ident)
        {
            let bound = bound_ident.to_string();
            let mut terms = Vec::new();
            collect_and_terms(&arm.body, &mut terms);
            if terms.len() != 3 {
                return false;
            }
            let seg = terms
                .iter()
                .any(|term| is_field_eq(term, &bound, actual, "segment_idx"));
            let doc = terms
                .iter()
                .any(|term| is_field_eq(term, &bound, actual, "doc_id"));
            let ver = terms
                .iter()
                .any(|term| is_field_eq(term, &bound, actual, "version"));
            if !(seg && doc && ver) {
                return false;
            }
            some_checked = true;
        } else if is_none_pat(&arm.pat)
            && matches!(
                unwrap_expr(&arm.body),
                syn::Expr::Lit(syn::ExprLit {
                    lit: syn::Lit::Bool(lit),
                    ..
                }) if !lit.value
            )
        {
            none_checked = true;
        } else {
            return false;
        }
    }
    some_checked && none_checked
}

fn valid_include_bound_document(file: &syn::File) -> bool {
    let Some(func) = item_fn(file, "include_bound_document") else {
        return false;
    };
    let Some(params) = fn_param_names(&func.sig) else {
        return false;
    };
    let [access, predicate_visible, fieldwise, expected, actual] = params.as_slice() else {
        return false;
    };
    let Some(body_expr) = single_tail_expr(&func.block) else {
        return false;
    };
    let mut terms = Vec::new();
    collect_and_terms(body_expr, &mut terms);
    if terms.len() != 2 {
        return false;
    }
    let has_doc = terms.iter().any(|term| {
        let syn::Expr::Call(call) = unwrap_expr(term) else {
            return false;
        };
        call_name(call).as_deref() == Some("include_document")
            && call.args.len() == 3
            && call
                .args
                .first()
                .is_some_and(|arg| is_ident(unwrap_expr(arg), access))
            && call
                .args
                .iter()
                .nth(1)
                .is_some_and(|arg| is_ident(unwrap_expr(arg), predicate_visible))
            && call
                .args
                .iter()
                .nth(2)
                .is_some_and(|arg| is_ident(unwrap_expr(arg), fieldwise))
    });
    let has_binding = terms.iter().any(|term| {
        let syn::Expr::Call(call) = unwrap_expr(term) else {
            return false;
        };
        call_name(call).as_deref() == Some("matches_document_binding")
            && call.args.len() == 2
            && call
                .args
                .first()
                .is_some_and(|arg| is_ident(unwrap_expr(arg), expected))
            && call
                .args
                .iter()
                .nth(1)
                .is_some_and(|arg| is_ident(unwrap_expr(arg), actual))
    });
    has_doc && has_binding
}

fn enforces_bound_visibility(file: &syn::File) -> bool {
    valid_matches_document_binding(file) && valid_include_bound_document(file)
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

const STORE_MODULES: &[&[&str]] = &[&["super", "scoring"], &["crate", "search", "scoring"]];
const ACTOR_MODULES: &[&[&str]] = &[&["norn_cell", "search", "scoring"]];

fn is_ref_field(expr: &syn::Expr, base: &str, field: &str) -> bool {
    let syn::Expr::Reference(reference) = unwrap_expr(expr) else {
        return false;
    };
    reference.mutability.is_none() && is_field(&reference.expr, base, field)
}

fn immutable_pat_ident(pat: &syn::Pat) -> Option<&syn::Ident> {
    if let syn::Pat::Ident(ident) = pat
        && ident.mutability.is_none()
        && ident.subpat.is_none()
    {
        return Some(&ident.ident);
    }
    if let syn::Pat::Type(typed) = pat {
        return immutable_pat_ident(&typed.pat);
    }
    None
}

fn immutable_local_binding(stmt: &syn::Stmt) -> Option<(&syn::Ident, &syn::Expr)> {
    let syn::Stmt::Local(local) = stmt else {
        return None;
    };
    let init = local.init.as_ref()?;
    if init.diverge.is_some() {
        return None;
    }
    Some((immutable_pat_ident(&local.pat)?, unwrap_expr(&init.expr)))
}

fn expr_has_return(expr: &syn::Expr) -> bool {
    let mut visitor = HasReturn { found: false };
    visitor.visit_expr(expr);
    visitor.found
}

fn is_assign_op(op: &syn::BinOp) -> bool {
    matches!(
        op,
        syn::BinOp::AddAssign(_)
            | syn::BinOp::SubAssign(_)
            | syn::BinOp::MulAssign(_)
            | syn::BinOp::DivAssign(_)
            | syn::BinOp::RemAssign(_)
            | syn::BinOp::BitXorAssign(_)
            | syn::BinOp::BitAndAssign(_)
            | syn::BinOp::BitOrAssign(_)
            | syn::BinOp::ShlAssign(_)
            | syn::BinOp::ShrAssign(_)
    )
}

fn expr_root_is_ident(mut expr: &syn::Expr, expected: &str) -> bool {
    loop {
        expr = unwrap_expr(expr);
        if let syn::Expr::Field(field) = expr {
            expr = &field.base;
        } else if let syn::Expr::Index(index) = expr {
            expr = &index.expr;
        } else if let syn::Expr::Reference(reference) = expr {
            expr = &reference.expr;
        } else if let syn::Expr::Unary(unary) = expr
            && matches!(unary.op, syn::UnOp::Deref(_))
        {
            expr = &unary.expr;
        } else {
            return is_ident(expr, expected);
        }
    }
}

struct BindingMutation<'a> {
    target: &'a str,
    check_methods: bool,
    found: bool,
}

impl<'ast> Visit<'ast> for BindingMutation<'_> {
    fn visit_pat_ident(&mut self, node: &'ast syn::PatIdent) {
        self.found |= node.ident == self.target;
        visit::visit_pat_ident(self, node);
    }

    fn visit_expr_assign(&mut self, node: &'ast syn::ExprAssign) {
        self.found |= expr_contains_ident(&node.left, self.target);
        visit::visit_expr_assign(self, node);
    }

    fn visit_expr_binary(&mut self, node: &'ast syn::ExprBinary) {
        if is_assign_op(&node.op) {
            self.found |= expr_contains_ident(&node.left, self.target);
        }
        visit::visit_expr_binary(self, node);
    }

    fn visit_expr_reference(&mut self, node: &'ast syn::ExprReference) {
        if node.mutability.is_some() {
            self.found |= expr_contains_ident(&node.expr, self.target);
        }
        visit::visit_expr_reference(self, node);
    }

    fn visit_expr_method_call(&mut self, node: &'ast syn::ExprMethodCall) {
        if self.check_methods
            && expr_root_is_ident(&node.receiver, self.target)
            && !((node.method == "is_empty" || node.method == "len") && node.args.is_empty())
        {
            self.found = true;
        }
        visit::visit_expr_method_call(self, node);
    }
}

fn slice_mutates_binding(stmts: &[syn::Stmt], start: usize, end: usize, target: &str) -> bool {
    stmts
        .iter()
        .enumerate()
        .filter(|(idx, _)| *idx >= start && *idx < end)
        .any(|(_, stmt)| {
            let mut audit = BindingMutation {
                target,
                check_methods: false,
                found: false,
            };
            audit.visit_stmt(stmt);
            audit.found
        })
}

fn slice_mutates_corpus(stmts: &[syn::Stmt], start: usize, end: usize, target: &str) -> bool {
    stmts
        .iter()
        .enumerate()
        .filter(|(idx, _)| *idx >= start && *idx < end)
        .any(|(_, stmt)| {
            let mut audit = BindingMutation {
                target,
                check_methods: true,
                found: false,
            };
            audit.visit_stmt(stmt);
            audit.found
        })
}

fn item_ident(item: &syn::Item) -> Option<&syn::Ident> {
    if let syn::Item::Const(node) = item {
        Some(&node.ident)
    } else if let syn::Item::Enum(node) = item {
        Some(&node.ident)
    } else if let syn::Item::Fn(node) = item {
        Some(&node.sig.ident)
    } else if let syn::Item::Mod(node) = item {
        Some(&node.ident)
    } else if let syn::Item::Static(node) = item {
        Some(&node.ident)
    } else if let syn::Item::Struct(node) = item {
        Some(&node.ident)
    } else if let syn::Item::Trait(node) = item {
        Some(&node.ident)
    } else if let syn::Item::TraitAlias(node) = item {
        Some(&node.ident)
    } else if let syn::Item::Type(node) = item {
        Some(&node.ident)
    } else if let syn::Item::Union(node) = item {
        Some(&node.ident)
    } else {
        None
    }
}

struct ItemShadow<'a> {
    target: &'a str,
    found: bool,
}

impl<'ast> Visit<'ast> for ItemShadow<'_> {
    fn visit_item(&mut self, node: &'ast syn::Item) {
        if let syn::Item::Use(use_item) = node {
            let mut prefix = Vec::new();
            imports(&use_item.tree, &mut prefix, &mut |path, alias| {
                if alias == self.target || path.last().is_some_and(|last| last == "*") {
                    self.found = true;
                }
            });
        } else if item_ident(node).is_some_and(|ident| ident == self.target) {
            self.found = true;
        }
        visit::visit_item(self, node);
    }
}

fn block_shadows_item(block: &syn::Block, target: &str) -> bool {
    let mut shadow = ItemShadow {
        target,
        found: false,
    };
    shadow.visit_block(block);
    shadow.found
}

fn path_in_modules(path: &[String], allowed_modules: &[&[&str]], leaf: &str) -> bool {
    allowed_modules.iter().any(|module| {
        path.len() == module.len().saturating_add(1)
            && path
                .iter()
                .zip(*module)
                .all(|(actual, expected)| actual == expected)
            && path.last().is_some_and(|last| last == leaf)
    })
}

fn imports_authorized_corpus(file: &syn::File, allowed_modules: &[&[&str]]) -> bool {
    let mut matched = false;
    for item in &file.items {
        if let syn::Item::Use(use_item) = item {
            let mut prefix = Vec::new();
            let mut invalid = false;
            imports(&use_item.tree, &mut prefix, &mut |path, alias| {
                if alias == "AuthorizedCorpus" {
                    if path_in_modules(path, allowed_modules, "AuthorizedCorpus") {
                        matched = true;
                    } else {
                        invalid = true;
                    }
                } else if path_in_modules(path, allowed_modules, "*") {
                    matched = true;
                }
            });
            if invalid {
                return false;
            }
        } else if item_ident(item).is_some_and(|ident| ident == "AuthorizedCorpus") {
            return false;
        }
    }
    matched
}

fn path_segments_eq(path: &syn::Path, module: &[&str], tail: &[&str]) -> bool {
    path.leading_colon.is_none()
        && path.segments.len() == module.len().saturating_add(tail.len())
        && path
            .segments
            .iter()
            .zip(module.iter().chain(tail.iter()))
            .all(|(segment, expected)| segment.ident == *expected)
}

struct ResolveTargets<'a> {
    imported: bool,
    allowed_modules: &'a [&'a [&'a str]],
    tombstones: &'a str,
    visibility: &'a str,
    query: &'a str,
}

fn is_authorized_resolve(expr: &syn::Expr, targets: &ResolveTargets<'_>) -> bool {
    let syn::Expr::Call(call) = unwrap_expr(expr) else {
        return false;
    };
    let syn::Expr::Path(path) = unwrap_expr(&call.func) else {
        return false;
    };
    if path.qself.is_some() {
        return false;
    }
    let target_ok =
        (targets.imported && path_segments_eq(&path.path, &[], &["AuthorizedCorpus", "resolve"]))
            || targets.allowed_modules.iter().any(|module| {
                path_segments_eq(&path.path, module, &["AuthorizedCorpus", "resolve"])
            });
    target_ok
        && !expr_has_return(expr)
        && call.args.len() == 5
        && call
            .args
            .iter()
            .nth(2)
            .is_some_and(|arg| is_ident(unwrap_expr(arg), targets.tombstones))
        && call
            .args
            .iter()
            .nth(3)
            .is_some_and(|arg| is_ident(unwrap_expr(arg), targets.visibility))
        && call
            .args
            .iter()
            .nth(4)
            .is_some_and(|arg| is_ident(unwrap_expr(arg), targets.query))
}

fn resolves_shared_corpus(file: &syn::File, allowed_modules: &[&[&str]]) -> bool {
    let Some(func) = item_fn(file, "build_corpus") else {
        return false;
    };
    if body(file, "build_corpus").is_none() || block_shadows_item(&func.block, "AuthorizedCorpus") {
        return false;
    }
    let Some(params) = fn_param_names(&func.sig) else {
        return false;
    };
    let [_segments, _filters, tombstones, visibility, query] = params.as_slice() else {
        return false;
    };
    if tombstones == visibility || tombstones == query || visibility == query {
        return false;
    }
    let stmts = &func.block.stmts;
    let Some(last_idx) = stmts.len().checked_sub(1) else {
        return false;
    };
    if stmts.iter().take(last_idx).any(stmt_has_return) {
        return false;
    }
    let targets = ResolveTargets {
        imported: imports_authorized_corpus(file, allowed_modules),
        allowed_modules,
        tombstones,
        visibility,
        query,
    };
    let direct_expr = if let Some(syn::Stmt::Expr(syn::Expr::Return(result), _)) = stmts.last() {
        result.expr.as_deref()
    } else if let Some(syn::Stmt::Expr(expr, None)) = stmts.last() {
        Some(expr)
    } else {
        None
    };
    if let Some(expr) = direct_expr
        && is_authorized_resolve(expr, &targets)
    {
        return !slice_mutates_corpus(stmts, 0, stmts.len(), tombstones)
            && !slice_mutates_corpus(stmts, 0, stmts.len(), visibility)
            && !slice_mutates_corpus(stmts, 0, stmts.len(), query);
    }
    let Some(returned) = direct_expr.and_then(|expr| {
        if let syn::Expr::Path(path) = unwrap_expr(expr) {
            path.path.get_ident().map(ToString::to_string)
        } else {
            None
        }
    }) else {
        return false;
    };
    let mut resolve_idx = None;
    for (idx, stmt) in stmts.iter().enumerate().take(last_idx) {
        if let Some((ident, expr)) = immutable_local_binding(stmt)
            && ident == returned.as_str()
            && is_authorized_resolve(expr, &targets)
        {
            if resolve_idx.is_some() {
                return false;
            }
            resolve_idx = Some(idx);
        }
    }
    let Some(bind_idx) = resolve_idx else {
        return false;
    };
    !slice_mutates_corpus(stmts, 0, bind_idx.saturating_add(1), tombstones)
        && !slice_mutates_corpus(stmts, 0, bind_idx.saturating_add(1), visibility)
        && !slice_mutates_corpus(stmts, 0, bind_idx.saturating_add(1), query)
        && !slice_mutates_corpus(stmts, bind_idx.saturating_add(1), last_idx, &returned)
}

fn method_param_names(sig: &syn::Signature) -> Option<Vec<String>> {
    let mut inputs = sig.inputs.iter();
    if !matches!(inputs.next(), Some(syn::FnArg::Receiver(_))) {
        return None;
    }
    let mut names = Vec::with_capacity(sig.inputs.len().saturating_sub(1));
    for arg in inputs {
        let syn::FnArg::Typed(typed) = arg else {
            return None;
        };
        names.push(pat_ident(&typed.pat)?.to_string());
    }
    Some(names)
}

fn inherent_method<'ast>(
    file: &'ast syn::File,
    owner: &str,
    name: &'static str,
) -> Option<&'ast syn::ImplItemFn> {
    body(file, name)?;
    let mut found = None;
    for item in &file.items {
        let syn::Item::Impl(block) = item else {
            continue;
        };
        if block.trait_.is_some()
            || !matches!(&*block.self_ty, syn::Type::Path(ty)
                if ty.qself.is_none() && ty.path.is_ident(owner))
        {
            continue;
        }
        for member in &block.items {
            if let syn::ImplItem::Fn(func) = member
                && func.sig.ident == name
            {
                if found.is_some() {
                    return None;
                }
                found = Some(func);
            }
        }
    }
    found
}

struct MethodOrFnCalls<'a> {
    wanted: &'a str,
    count: usize,
}

impl<'ast> Visit<'ast> for MethodOrFnCalls<'_> {
    fn visit_expr_call(&mut self, node: &'ast syn::ExprCall) {
        if call_name(node).as_deref() == Some(self.wanted) {
            self.count = self.count.saturating_add(1);
        }
        visit::visit_expr_call(self, node);
    }

    fn visit_expr_method_call(&mut self, node: &'ast syn::ExprMethodCall) {
        if node.method == self.wanted {
            self.count = self.count.saturating_add(1);
        }
        visit::visit_expr_method_call(self, node);
    }
}

fn stmt_call_count(stmt: &syn::Stmt, wanted: &str) -> usize {
    let mut calls = MethodOrFnCalls { wanted, count: 0 };
    calls.visit_stmt(stmt);
    calls.count
}

fn unwrap_await_try(mut expr: &syn::Expr) -> &syn::Expr {
    loop {
        expr = unwrap_expr(expr);
        if let syn::Expr::Try(try_expr) = expr {
            expr = &try_expr.expr;
        } else if let syn::Expr::Await(await_expr) = expr {
            expr = &await_expr.base;
        } else {
            return expr;
        }
    }
}

struct DispatchTargets<'a> {
    manifest: &'a str,
    corpus: &'a str,
    visibility: &'a str,
    query: &'a str,
}

fn is_dispatch_query_mode_call(expr: &syn::Expr, targets: &DispatchTargets<'_>) -> bool {
    let Some(call) = is_method_on(unwrap_await_try(expr), "self", "dispatch_query_mode") else {
        return false;
    };
    call.args.len() == 5
        && call
            .args
            .first()
            .is_some_and(|arg| is_ident(unwrap_expr(arg), targets.manifest))
        && call
            .args
            .iter()
            .nth(2)
            .is_some_and(|arg| is_ref_ident(arg, targets.corpus))
        && call
            .args
            .iter()
            .nth(3)
            .is_some_and(|arg| is_ident(unwrap_expr(arg), targets.visibility))
        && call
            .args
            .iter()
            .nth(4)
            .is_some_and(|arg| is_ident(unwrap_expr(arg), targets.query))
}

fn is_ok_ident(expr: &syn::Expr, expected: &str) -> bool {
    if is_ident(unwrap_expr(expr), expected) {
        return true;
    }
    let syn::Expr::Call(call) = unwrap_expr(expr) else {
        return false;
    };
    let syn::Expr::Path(path) = unwrap_expr(&call.func) else {
        return false;
    };
    path.qself.is_none()
        && (path.path.is_ident("Ok") || is_path_suffix(&path.path, &["Result", "Ok"]))
        && call.args.len() == 1
        && call
            .args
            .first()
            .is_some_and(|arg| is_ident(unwrap_expr(arg), expected))
}

fn returns_ok_or_ident(stmt: &syn::Stmt, expected: &str) -> bool {
    if let syn::Stmt::Expr(syn::Expr::Return(result), _) = stmt {
        return result
            .expr
            .as_deref()
            .is_some_and(|expr| is_ok_ident(expr, expected));
    }
    if let syn::Stmt::Expr(expr, None) = stmt {
        return is_ok_ident(expr, expected);
    }
    false
}

struct ResponseOverwrite<'a> {
    target: &'a str,
    found: bool,
}

impl<'ast> Visit<'ast> for ResponseOverwrite<'_> {
    fn visit_pat_ident(&mut self, node: &'ast syn::PatIdent) {
        self.found |= node.ident == self.target;
        visit::visit_pat_ident(self, node);
    }

    fn visit_expr_assign(&mut self, node: &'ast syn::ExprAssign) {
        self.found |= is_ident(unwrap_expr(&node.left), self.target);
        visit::visit_expr_assign(self, node);
    }
}

fn slice_overwrites_response(stmts: &[syn::Stmt], start: usize, end: usize, target: &str) -> bool {
    stmts
        .iter()
        .enumerate()
        .filter(|(idx, _)| *idx >= start && *idx < end)
        .any(|(_, stmt)| {
            let mut audit = ResponseOverwrite {
                target,
                found: false,
            };
            audit.visit_stmt(stmt);
            audit.found
        })
}

struct SnippetAudit<'a> {
    corpus: &'a str,
    visibility: &'a str,
    query: &'a str,
    invalid: bool,
}

impl<'ast> Visit<'ast> for SnippetAudit<'_> {
    fn visit_expr_method_call(&mut self, call: &'ast syn::ExprMethodCall) {
        if call.method == "attach_snippets" {
            let valid = is_ident(unwrap_expr(&call.receiver), "self")
                && call.args.len() == 5
                && call
                    .args
                    .iter()
                    .nth(1)
                    .is_some_and(|arg| is_ref_ident(arg, self.corpus))
                && call
                    .args
                    .iter()
                    .nth(2)
                    .is_some_and(|arg| is_ident(unwrap_expr(arg), self.visibility))
                && call
                    .args
                    .iter()
                    .nth(3)
                    .is_some_and(|arg| is_ident(unwrap_expr(arg), self.query));
            if !valid {
                self.invalid = true;
            }
        }
        visit::visit_expr_method_call(self, call);
    }

    fn visit_expr_call(&mut self, call: &'ast syn::ExprCall) {
        if call_name(call).as_deref() == Some("attach_snippets") {
            self.invalid = true;
        }
        visit::visit_expr_call(self, call);
    }
}

fn valid_snippets_after(stmts: &[syn::Stmt], start: usize, targets: &DispatchTargets<'_>) -> bool {
    let mut audit = SnippetAudit {
        corpus: targets.corpus,
        visibility: targets.visibility,
        query: targets.query,
        invalid: false,
    };
    for stmt in stmts.iter().skip(start) {
        audit.visit_stmt(stmt);
    }
    !audit.invalid
}

fn is_tombstones_arg(
    stmts: &[syn::Stmt],
    call_idx: usize,
    manifest: &str,
    arg: &syn::Expr,
) -> bool {
    if is_ref_field(arg, manifest, "tombstones") {
        return true;
    }
    let syn::Expr::Path(path) = unwrap_expr(arg) else {
        return false;
    };
    let Some(alias) = path.path.get_ident() else {
        return false;
    };
    let alias_name = alias.to_string();
    stmts.iter().enumerate().take(call_idx).any(|(idx, stmt)| {
        immutable_local_binding(stmt).is_some_and(|(ident, expr)| {
            ident == alias_name.as_str()
                && is_ref_field(expr, manifest, "tombstones")
                && !slice_mutates_corpus(
                    stmts,
                    idx.saturating_add(1),
                    call_idx.saturating_add(1),
                    &alias_name,
                )
        })
    })
}

fn build_corpus_binding(
    stmts: &[syn::Stmt],
    limit: usize,
    manifest: &str,
    visibility: &str,
    query: &str,
) -> Option<(usize, String)> {
    let mut found = None;
    for (idx, stmt) in stmts.iter().enumerate().take(limit) {
        let Some((ident, expr)) = immutable_local_binding(stmt) else {
            continue;
        };
        let syn::Expr::Call(call) = expr else {
            continue;
        };
        let syn::Expr::Path(path) = unwrap_expr(&call.func) else {
            continue;
        };
        if path.qself.is_some()
            || !path.path.is_ident("build_corpus")
            || expr_has_return(expr)
            || call.args.len() != 5
        {
            continue;
        }
        let args_ok = call
            .args
            .iter()
            .nth(2)
            .is_some_and(|arg| is_tombstones_arg(stmts, idx, manifest, arg))
            && call
                .args
                .iter()
                .nth(3)
                .is_some_and(|arg| is_ident(unwrap_expr(arg), visibility))
            && call
                .args
                .iter()
                .nth(4)
                .is_some_and(|arg| is_ident(unwrap_expr(arg), query));
        if args_ok {
            if found.is_some() {
                return None;
            }
            found = Some((idx, ident.to_string()));
        }
    }
    found
}

fn valid_dispatch_tail(
    stmts: &[syn::Stmt],
    dispatch_idx: usize,
    targets: &DispatchTargets<'_>,
) -> bool {
    let Some(last_idx) = stmts.len().checked_sub(1) else {
        return false;
    };
    let Some(stmt) = stmts.get(dispatch_idx) else {
        return false;
    };
    if let Some((response, expr)) = local_binding(stmt)
        && is_dispatch_query_mode_call(expr, targets)
    {
        let resp_name = response.to_string();
        return dispatch_idx < last_idx
            && !stmts
                .iter()
                .enumerate()
                .filter(|(idx, _)| *idx > dispatch_idx && *idx < last_idx)
                .any(|(_, s)| stmt_has_return(s))
            && !slice_overwrites_response(
                stmts,
                dispatch_idx.saturating_add(1),
                last_idx,
                &resp_name,
            )
            && stmts
                .last()
                .is_some_and(|last| returns_ok_or_ident(last, &resp_name));
    }
    if dispatch_idx != last_idx {
        return false;
    }
    if let syn::Stmt::Expr(syn::Expr::Return(result), _) = stmt {
        return result
            .expr
            .as_deref()
            .is_some_and(|expr| is_dispatch_query_mode_call(expr, targets));
    }
    if let syn::Stmt::Expr(expr, _) = stmt {
        return is_dispatch_query_mode_call(expr, targets);
    }
    false
}

fn flows_governed_corpus(file: &syn::File, owner: &str, entry: &'static str) -> bool {
    let Some(func) = inherent_method(file, owner, entry) else {
        return false;
    };
    if block_shadows_item(&func.block, "build_corpus") {
        return false;
    }
    let Some(params) = method_param_names(&func.sig) else {
        return false;
    };
    let [manifest, visibility, query] = params.as_slice() else {
        return false;
    };
    if manifest == visibility || manifest == query || visibility == query {
        return false;
    }
    let stmts = &func.block.stmts;
    let mut dispatch_total = 0usize;
    let mut dispatch_idx = None;
    for (idx, stmt) in stmts.iter().enumerate() {
        let count = stmt_call_count(stmt, "dispatch_query_mode");
        if count > 0 {
            dispatch_total = dispatch_total.saturating_add(count);
            dispatch_idx = Some(idx);
        }
    }
    if dispatch_total != 1 {
        return false;
    }
    let Some(dispatch_idx) = dispatch_idx else {
        return false;
    };
    let Some((bind_idx, corpus)) =
        build_corpus_binding(stmts, dispatch_idx, manifest, visibility, query)
    else {
        return false;
    };
    if corpus == *manifest || corpus == *visibility || corpus == *query {
        return false;
    }
    let no_early_snippets = stmts
        .iter()
        .take(bind_idx.saturating_add(1))
        .all(|stmt| stmt_call_count(stmt, "attach_snippets") == 0);
    let stable_inputs = !slice_mutates_binding(stmts, 0, stmts.len(), manifest)
        && !slice_mutates_binding(stmts, 0, stmts.len(), visibility)
        && !slice_mutates_binding(stmts, 0, stmts.len(), query);
    let stable_corpus =
        !slice_mutates_corpus(stmts, bind_idx.saturating_add(1), stmts.len(), &corpus);
    let targets = DispatchTargets {
        manifest,
        corpus: &corpus,
        visibility,
        query,
    };
    no_early_snippets
        && stable_inputs
        && stable_corpus
        && valid_dispatch_tail(stmts, dispatch_idx, &targets)
        && valid_snippets_after(stmts, bind_idx.saturating_add(1), &targets)
}

pub(super) fn check(root: &Path, findings: &mut Vec<Violation>) -> Result<(), String> {
    let scoring = parse(root, "crates/norn-cell/src/search/scoring.rs")?;
    let revision_core = parse(root, "crates/norn-cell/src/search/revision_core.rs")?;
    let visibility_core = parse(root, "crates/norn-cell/src/search/visibility_core.rs")?;
    if !resolves_latest_authorized(&scoring)
        || !enforces_live_revision(&revision_core)
        || !enforces_bound_visibility(&visibility_core)
    {
        fail(
            findings,
            "search corpus",
            "every document must select the latest non-tombstoned live revision before filtering by the bound visibility decision",
        );
    }
    for (path, allowed_modules, owner, entry) in [
        (
            "crates/norn-cell/src/search/store.rs",
            STORE_MODULES,
            "DisaggregatedSearchStore",
            "query_hybrid",
        ),
        (
            "crates/norn-cell-rivet/src/search_actor.rs",
            ACTOR_MODULES,
            "SearchActorService",
            "query_against_manifest",
        ),
    ] {
        let file = parse(root, path)?;
        if inherent_method(&file, owner, entry)
            .is_none_or(|query| !has_call(&query.block, "build_corpus"))
        {
            fail(
                findings,
                entry,
                "search queries must pass through the governed corpus builder",
            );
        }
        if !resolves_shared_corpus(&file, allowed_modules) {
            fail(
                findings,
                path,
                "both local and actor search must use the shared visibility and query aware corpus resolution",
            );
        }
        if !flows_governed_corpus(&file, owner, entry) {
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
    use super::{
        ACTOR_MODULES, STORE_MODULES, enforces_bound_visibility, enforces_live_revision,
        flows_governed_corpus, is_trigram_check, resolves_latest_authorized,
        resolves_shared_corpus,
    };

    fn rejects(source: &str, check: fn(&syn::File) -> bool, changes: &[(&str, &str)]) {
        assert!(check(&parsed(source)));
        for &(from, to) in changes {
            let mutant = source.replacen(from, to, 1);
            assert_ne!(source, mutant, "missing mutation site {from}");
            assert!(!check(&parsed(&mutant)), "accepted substitution {from}");
        }
    }

    fn accepts(source: &str, check: fn(&syn::File) -> bool, changes: &[(&str, &str)]) {
        assert!(check(&parsed(source)));
        for &(from, to) in changes {
            let mutant = source.replacen(from, to, 1);
            assert_ne!(source, mutant, "missing refactor site {from}");
            assert!(check(&parsed(&mutant)), "rejected benign refactor {from}");
        }
    }

    #[test]
    fn visibility_decision_must_reject_before_continue() {
        let source = include_str!("../../../../../../crates/norn-cell/src/search/scoring.rs");
        rejects(
            source,
            resolves_latest_authorized,
            &[
                (
                    "use super::visibility_core::{Access, DocumentBinding, include_bound_document};",
                    "use super::visibility_core::{Access, DocumentBinding, include_document as include_bound_document};",
                ),
                (
                    "use super::revision_core::{LiveDocRef, selects_live_revision};",
                    "use super::revision_core::LiveDocRef;",
                ),
                (
                    "let reference = LiveDocRef {\n                segment_idx,",
                    "let reference = LiveDocRef {\n                segment_idx: 0,",
                ),
                (
                    "let prior = live.get(&key).map(|old| LiveDocRef {\n                segment_idx: old.segment_idx,",
                    "let prior = live.get(&key).map(|old| LiveDocRef {\n                segment_idx: 0,",
                ),
                (
                    "if !selects_live_revision(reference, prior, tombstones.get(&key).copied()) {",
                    "if !selects_live_revision(reference, None, tombstones.get(&key).copied()) {",
                ),
                (
                    "if !selects_live_revision(reference, prior, tombstones.get(&key).copied()) {",
                    "if !selects_live_revision(reference, prior, None) {",
                ),
                (
                    "if !selects_live_revision(reference, prior, tombstones.get(&key).copied()) {\n                continue;\n            }",
                    "",
                ),
                (
                    "let candidate = AuthorizedDoc {\n                segment_idx,",
                    "let candidate = AuthorizedDoc {\n                segment_idx: 0,",
                ),
                (
                    "if !visibility.permits_key(&key) {\n                continue;\n            }",
                    "if visibility.bound_document(&key).is_some() {\n                continue;\n            }",
                ),
                (
                    "live.insert(key, candidate);",
                    "latest.insert(key, candidate);",
                ),
                (
                    "(true, Some(_)) => Access::Limited,",
                    "(true, Some(_)) => Access::Full,",
                ),
                (
                    ".all(|filter| allowed.contains(filter.field()))",
                    ".any(|filter| allowed.contains(filter.field()))",
                ),
                (
                    "predicate_visible,\n            query.mode == SearchMode::Trigram,",
                    "true,\n            query.mode == SearchMode::Trigram,",
                ),
                ("query.mode == SearchMode::Trigram,", "true,"),
                ("segment_idx: candidate.segment_idx,", "segment_idx: 0,"),
                ("doc_id: candidate.doc_id,", "doc_id: 0,"),
                (
                    "doc_id: candidate.doc_id,\n            version: candidate.version,",
                    "doc_id: candidate.doc_id,\n            version: 0,",
                ),
                ("visibility.bound_document(&key),", "None,"),
                (
                    "visibility.bound_document(&key),",
                    "visibility.bound_document(&other),",
                ),
                (
                    "if !include_bound_document(\n            access,\n            predicate_visible,\n            query.mode == SearchMode::Trigram,\n            visibility.bound_document(&key),\n            actual,\n        ) {\n            continue;\n        }",
                    "if !include_bound_document(\n            access,\n            predicate_visible,\n            query.mode == SearchMode::Trigram,\n            visibility.bound_document(&key),\n            actual,\n        ) {\n            save();\n        }",
                ),
                (
                    "if !include_bound_document(",
                    "latest.insert(key.clone(), candidate.clone());\n        if !include_bound_document(",
                ),
                (
                    "if !include_bound_document(",
                    "let borrowed = &mut latest;\n        borrowed.insert(key.clone(), candidate.clone());\n        if !include_bound_document(",
                ),
                (
                    "if !include_bound_document(\n            access,\n            predicate_visible,\n            query.mode == SearchMode::Trigram,\n            visibility.bound_document(&key),\n            actual,\n        ) {\n            continue;\n        }\n        latest.insert(key, candidate);",
                    "latest.insert(key, candidate);\n        if !include_bound_document(\n            access,\n            predicate_visible,\n            query.mode == SearchMode::Trigram,\n            visibility.bound_document(&key),\n            actual,\n        ) {\n            continue;\n        }",
                ),
                (
                    "latest.insert(key, candidate);",
                    "latest.insert(key, fallback);",
                ),
                ("    latest\n}", "    live\n}"),
            ],
        );
    }

    #[test]
    fn unrelated_work_and_inline_evidence_do_not_change_selection() {
        let source = include_str!("../../../../../../crates/norn-cell/src/search/scoring.rs");
        accepts(
            source,
            resolves_latest_authorized,
            &[
                (
                    "if !include_bound_document(",
                    "metrics.insert(key.clone(), value);\n        if !include_bound_document(",
                ),
                (
                    "let actual = DocumentBinding {\n            segment_idx: candidate.segment_idx,\n            doc_id: candidate.doc_id,\n            version: candidate.version,\n        };\n        if !include_bound_document(\n            access,\n            predicate_visible,\n            query.mode == SearchMode::Trigram,\n            visibility.bound_document(&key),\n            actual,\n        )",
                    "if !include_bound_document(\n            access,\n            predicate_visible,\n            query.mode == SearchMode::Trigram,\n            visibility.bound_document(&key),\n            DocumentBinding {\n                segment_idx: candidate.segment_idx,\n                doc_id: candidate.doc_id,\n                version: candidate.version,\n            },\n        )",
                ),
                (
                    "let reference = LiveDocRef {\n                segment_idx,\n                doc_id: entry.doc_id,\n                version: entry.version,\n                commit_seq: entry.commit_seq,\n            };\n            let prior = live.get(&key).map(|old| LiveDocRef {\n                segment_idx: old.segment_idx,\n                doc_id: old.doc_id,\n                version: old.version,\n                commit_seq: old.commit_seq,\n            });\n            if !selects_live_revision(reference, prior, tombstones.get(&key).copied()) {",
                    "if !selects_live_revision(\n                LiveDocRef {\n                    segment_idx,\n                    doc_id: entry.doc_id,\n                    version: entry.version,\n                    commit_seq: entry.commit_seq,\n                },\n                live.get(&key).map(|old| LiveDocRef {\n                    segment_idx: old.segment_idx,\n                    doc_id: old.doc_id,\n                    version: old.version,\n                    commit_seq: old.commit_seq,\n                }),\n                tombstones.get(&key).copied(),\n            ) {",
                ),
            ],
        );
    }

    #[test]
    fn live_revision_core_requires_tombstone_and_total_order() {
        let source = include_str!("../../../../../../crates/norn-cell/src/search/revision_core.rs");
        rejects(
            source,
            enforces_live_revision,
            &[
                (
                    "Some(deleted) if candidate.version <= deleted => return false,",
                    "Some(deleted) if candidate.version < deleted => return false,",
                ),
                ("return true;", "return false;"),
                (
                    "return candidate.version > old.version;",
                    "return candidate.version < old.version;",
                ),
                (
                    "return candidate.commit_seq > old.commit_seq;",
                    "return candidate.commit_seq < old.commit_seq;",
                ),
                (
                    "return candidate.segment_idx > old.segment_idx;",
                    "return candidate.segment_idx < old.segment_idx;",
                ),
                (
                    "candidate.doc_id > old.doc_id",
                    "candidate.doc_id < old.doc_id",
                ),
            ],
        );
    }

    #[test]
    fn bound_visibility_core_requires_exact_location_and_version() {
        let source =
            include_str!("../../../../../../crates/norn-cell/src/search/visibility_core.rs");
        rejects(
            source,
            enforces_bound_visibility,
            &[
                ("&& matches_document_binding(expected, actual)", ""),
                (
                    "include_document(access, predicate_visible, fieldwise)",
                    "true",
                ),
                (
                    "Some(bound) => {\n            bound.segment_idx == actual.segment_idx",
                    "Some(bound) => {\n            true",
                ),
                (
                    "bound.segment_idx == actual.segment_idx\n                && bound.doc_id == actual.doc_id",
                    "bound.segment_idx == actual.segment_idx\n                && true",
                ),
                (
                    "bound.doc_id == actual.doc_id\n                && bound.version == actual.version\n        }",
                    "bound.doc_id == actual.doc_id\n                && true\n        }",
                ),
                (
                    "        }\n        None => false,",
                    "        }\n        None => true,",
                ),
            ],
        );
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
    fn valid_store_corpus_caller(file: &syn::File) -> bool {
        resolves_shared_corpus(file, STORE_MODULES)
            && flows_governed_corpus(file, "DisaggregatedSearchStore", "query_hybrid")
    }

    fn valid_actor_corpus_caller(file: &syn::File) -> bool {
        resolves_shared_corpus(file, ACTOR_MODULES)
            && flows_governed_corpus(file, "SearchActorService", "query_against_manifest")
    }

    #[test]
    fn shared_corpus_requires_authorization_inputs() {
        let valid = parsed(
            "use super::scoring::AuthorizedCorpus; fn build_corpus(segments: &S, filters: &F, tombstones: &T, visibility: &V, query: &Q) -> AuthorizedCorpus { AuthorizedCorpus::resolve(&metas, &filters, tombstones, visibility, query) } impl DisaggregatedSearchStore { fn query_hybrid(&self, manifest: &M, visibility: &V, query: &Q) { let corpus = build_corpus(&segments, &filters, &manifest.tombstones, visibility, query); self.dispatch_query_mode(manifest, &segments, &corpus, visibility, query); } }",
        );
        assert!(resolves_shared_corpus(&valid, STORE_MODULES));
        assert!(flows_governed_corpus(
            &valid,
            "DisaggregatedSearchStore",
            "query_hybrid"
        ));
        for (tail, expected) in [
            (
                "return AuthorizedCorpus::resolve(&metas, &filters, tombstones, visibility, query);",
                true,
            ),
            (
                "let out = AuthorizedCorpus::resolve(&metas, &filters, tombstones, visibility, query); out",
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
            (
                "if bypass { return fallback; } AuthorizedCorpus::resolve(&metas, &filters, tombstones, visibility, query)",
                false,
            ),
            (
                "AuthorizedCorpus::resolve(&metas, &filters, &empty, visibility, query)",
                false,
            ),
            (
                "let visibility = &all; AuthorizedCorpus::resolve(&metas, &filters, tombstones, visibility, query)",
                false,
            ),
        ] {
            let file = parsed(&format!(
                "use super::scoring::AuthorizedCorpus; fn build_corpus(segments: &S, filters: &F, tombstones: &T, visibility: &V, query: &Q) -> AuthorizedCorpus {{ {tail} }}"
            ));
            assert_eq!(
                resolves_shared_corpus(&file, STORE_MODULES),
                expected,
                "{tail}"
            );
        }
        for bad_builder in [
            "use super::scoring::AuthorizedCorpus; fn build_corpus(s: &S, f: &F, tombstones: &T, visibility: &V, query: &Q) -> AuthorizedCorpus { AuthorizedCorpus::resolve(&metas, &filters, tombstones, query, visibility) }",
            "use super::scoring::AuthorizedCorpus; fn decoy() { fn build_corpus(s: &S, f: &F, tombstones: &T, visibility: &V, query: &Q) -> AuthorizedCorpus { AuthorizedCorpus::resolve(&metas, &filters, tombstones, visibility, query) } }",
            "use super::scoring::AuthorizedCorpus; fn build_corpus(s: &S, f: &F, tombstones: &T, visibility: &V, query: &Q) -> AuthorizedCorpus { AuthorizedCorpus::resolve(&metas, &filters, tombstones, visibility, query) } fn build_corpus(s: &S, f: &F, tombstones: &T, visibility: &V, query: &Q) -> AuthorizedCorpus { fallback }",
        ] {
            assert!(!resolves_shared_corpus(&parsed(bad_builder), STORE_MODULES));
        }
        for bad_flow in [
            "impl DisaggregatedSearchStore { fn query_hybrid(&self, manifest: &M, visibility: &V, query: &Q) { let corpus = build_corpus(&segments, &filters, &manifest.tombstones, visibility, query); self.dispatch_query_mode(manifest, &segments, &defaults, visibility, query); } }",
            "impl DisaggregatedSearchStore { fn query_hybrid(&self, manifest: &M, visibility: &V, query: &Q) { self.dispatch_query_mode(manifest, &segments, &corpus, visibility, query); let corpus = build_corpus(&segments, &filters, &manifest.tombstones, visibility, query); } }",
            "impl DisaggregatedSearchStore { fn query_hybrid(&self, manifest: &M, visibility: &V, query: &Q) { let corpus = stale; if cond { let corpus = build_corpus(&segments, &filters, &manifest.tombstones, visibility, query); } self.dispatch_query_mode(manifest, &segments, &corpus, visibility, query); } }",
            "impl DisaggregatedSearchStore { fn query_hybrid(&self, manifest: &M, visibility: &V, query: &Q) { let corpus = build_corpus(&segments, &filters, &manifest.tombstones, visibility, query); let corpus = forged; self.dispatch_query_mode(manifest, &segments, &corpus, visibility, query); } }",
            "impl DisaggregatedSearchStore { fn query_hybrid(&self, manifest: &M, visibility: &V, query: &Q) { let corpus = build_corpus(&segments, &filters, &manifest.tombstones, visibility, query); mutate(&mut corpus); self.dispatch_query_mode(manifest, &segments, &corpus, visibility, query); } }",
            "fn query_hybrid(manifest: &M, visibility: &V, query: &Q) { let corpus = build_corpus(&segments, &filters, &manifest.tombstones, visibility, query); self.dispatch_query_mode(manifest, &segments, &corpus, visibility, query); }",
            "impl DisaggregatedSearchStore { fn query_against_manifest(&self, manifest: &M, visibility: &V, query: &Q) { let corpus = build_corpus(&segments, &filters, &manifest.tombstones, visibility, query); self.dispatch_query_mode(manifest, &segments, &corpus, visibility, query); } }",
        ] {
            assert!(!flows_governed_corpus(
                &parsed(bad_flow),
                "DisaggregatedSearchStore",
                "query_hybrid"
            ));
        }
    }

    #[test]
    fn local_store_corpus_caller_rejects_bypasses() {
        let source = include_str!("../../../../../../crates/norn-cell/src/search/store.rs");
        rejects(
            source,
            valid_store_corpus_caller,
            &[
                (
                    "AuthorizedCorpus, Bm25Outcome,",
                    "Bm25Outcome as AuthorizedCorpus, Bm25Outcome,",
                ),
                (
                    "fn build_corpus(\n    segments: &[LoadedSegmentHeader],",
                    "fn build_corpus(_segments: &[LoadedSegmentHeader], _filter_blocks: &[BTreeMap<String, FilterColBlock>], _tombstones: &BTreeMap<(String, String), u64>, _visibility: &VisibilitySet, _query: &SearchQuery) -> AuthorizedCorpus { AuthorizedCorpus::default() }\nfn build_corpus(\n    segments: &[LoadedSegmentHeader],",
                ),
                (
                    "let corpus = build_corpus(",
                    "fn build_corpus(_s: &[LoadedSegmentHeader], _f: &[BTreeMap<String, FilterColBlock>], _t: &BTreeMap<(String, String), u64>, _v: &VisibilitySet, _q: &SearchQuery) -> AuthorizedCorpus { AuthorizedCorpus::default() }\n        let corpus = build_corpus(",
                ),
                (
                    "AuthorizedCorpus::resolve(&metas, &filter_refs, tombstones, visibility, query)",
                    "if tombstones.is_empty() { return AuthorizedCorpus::default(); }\n    AuthorizedCorpus::resolve(&metas, &filter_refs, tombstones, visibility, query)",
                ),
                (
                    "AuthorizedCorpus::resolve(&metas, &filter_refs, tombstones, visibility, query)",
                    "AuthorizedCorpus::resolve(&metas, &filter_refs, tombstones, query, visibility)",
                ),
                (
                    "AuthorizedCorpus::resolve(&metas, &filter_refs, tombstones, visibility, query)",
                    "AuthorizedCorpus::resolve(&metas, &filter_refs, &BTreeMap::new(), visibility, query)",
                ),
                (
                    "AuthorizedCorpus::resolve(&metas, &filter_refs, tombstones, visibility, query)",
                    "let visibility = &VisibilitySet::empty();\n    AuthorizedCorpus::resolve(&metas, &filter_refs, tombstones, visibility, query)",
                ),
                (
                    "AuthorizedCorpus::resolve(&metas, &filter_refs, tombstones, visibility, query)",
                    "let tombstones = &BTreeMap::new();\n    AuthorizedCorpus::resolve(&metas, &filter_refs, tombstones, visibility, query)",
                ),
                (
                    "&manifest.tombstones,\n            visibility,\n            query,",
                    "&BTreeMap::new(),\n            visibility,\n            query,",
                ),
                (
                    "&manifest.tombstones,\n            visibility,\n            query,",
                    "&manifest.tombstones,\n            query,\n            visibility,",
                ),
                (
                    "if corpus.is_empty() {",
                    "let corpus = AuthorizedCorpus::default();\n        if corpus.is_empty() {",
                ),
                (
                    "let corpus = build_corpus(",
                    "let mut corpus = build_corpus(",
                ),
                (
                    "if corpus.is_empty() {",
                    "corpus.by_location.clear();\n        if corpus.is_empty() {",
                ),
                (
                    ".dispatch_query_mode(manifest, &segments, &corpus, visibility, query)",
                    ".dispatch_query_mode(manifest, &segments, &AuthorizedCorpus::default(), visibility, query)",
                ),
                (
                    "let corpus = build_corpus(",
                    "let _early = self.dispatch_query_mode(manifest, &segments, &AuthorizedCorpus::default(), visibility, query).await?;\n        let corpus = build_corpus(",
                ),
                (
                    "if query.include_snippets && !response.hits.is_empty() {",
                    "let _extra = self.dispatch_query_mode(manifest, &segments, &corpus, visibility, query).await?;\n        if query.include_snippets && !response.hits.is_empty() {",
                ),
                (
                    "self.attach_snippets(&segments, &corpus, visibility, query, &mut response.hits)",
                    "self.attach_snippets(&segments, &AuthorizedCorpus::default(), visibility, query, &mut response.hits)",
                ),
                (
                    "        Ok(response)\n    }",
                    "        Ok(SearchResponse { hits: Vec::new(), total_hits: 0 })\n    }",
                ),
                (
                    ".dispatch_query_mode(manifest, &segments, &corpus, visibility, query)\n            .await?;\n\n        if query.include_snippets && !response.hits.is_empty() {\n            self.attach_snippets(&segments, &corpus, visibility, query, &mut response.hits)\n                .await?;\n        }\n        Ok(response)\n    }",
                    ".dispatch_query_mode(manifest, &segments, &forged, visibility, query)\n            .await?;\n        Ok(response)\n    }\n    async fn query_against_manifest(&self, manifest: &SearchManifest, visibility: &VisibilitySet, query: &SearchQuery) -> Result<SearchResponse, SearchError> {\n        let segments = self.load_segment_headers(manifest).await?;\n        let filter_blocks = self.load_requested_filters(&segments, &query.filters).await?;\n        let corpus = build_corpus(&segments, &filter_blocks, &manifest.tombstones, visibility, query);\n        self.dispatch_query_mode(manifest, &segments, &corpus, visibility, query).await\n    }",
                ),
            ],
        );
    }

    #[test]
    fn local_store_corpus_caller_allows_refactors() {
        let source = include_str!("../../../../../../crates/norn-cell/src/search/store.rs");
        accepts(
            source,
            valid_store_corpus_caller,
            &[
                (
                    "AuthorizedCorpus::resolve(&metas, &filter_refs, tombstones, visibility, query)",
                    "return AuthorizedCorpus::resolve(&metas, &filter_refs, tombstones, visibility, query);",
                ),
                (
                    "AuthorizedCorpus::resolve(&metas, &filter_refs, tombstones, visibility, query)",
                    "let resolved = AuthorizedCorpus::resolve(&metas, &filter_refs, tombstones, visibility, query);\n    resolved",
                ),
                (
                    "let corpus = build_corpus(\n            &segments,\n            &filter_blocks,\n            &manifest.tombstones,\n            visibility,\n            query,\n        );",
                    "let tombstones = &manifest.tombstones;\n        let corpus = build_corpus(\n            &segments,\n            &filter_blocks,\n            tombstones,\n            visibility,\n            query,\n        );",
                ),
                (
                    "if corpus.is_empty() {",
                    "let _docs = corpus.by_location.len();\n        if corpus.is_empty() {",
                ),
            ],
        );
    }

    #[test]
    fn actor_search_corpus_caller_rejects_bypasses_and_allows_refactors() {
        let source = include_str!("../../../../../../crates/norn-cell-rivet/src/search_actor.rs");
        rejects(
            source,
            valid_actor_corpus_caller,
            &[
                (
                    "AuthorizedCorpus, Bm25Outcome,",
                    "Bm25Outcome as AuthorizedCorpus, Bm25Outcome,",
                ),
                (
                    "fn build_corpus(\n    segments: &[LoadedSegmentHeader],",
                    "fn build_corpus(_segments: &[LoadedSegmentHeader], _filter_blocks: &[BTreeMap<String, FilterColBlock>], _tombstones: &BTreeMap<(String, String), u64>, _visibility: &VisibilitySet, _query: &SearchQuery) -> AuthorizedCorpus { AuthorizedCorpus::default() }\nfn build_corpus(\n    segments: &[LoadedSegmentHeader],",
                ),
                (
                    "AuthorizedCorpus::resolve(&metas, &filter_refs, tombstones, visibility, query)",
                    "if tombstones.is_empty() { return AuthorizedCorpus::default(); }\n    AuthorizedCorpus::resolve(&metas, &filter_refs, tombstones, visibility, query)",
                ),
                (
                    "AuthorizedCorpus::resolve(&metas, &filter_refs, tombstones, visibility, query)",
                    "AuthorizedCorpus::resolve(&metas, &filter_refs, &BTreeMap::new(), visibility, query)",
                ),
                (
                    "AuthorizedCorpus::resolve(&metas, &filter_refs, tombstones, visibility, query)",
                    "let query = &SearchQuery::default();\n    AuthorizedCorpus::resolve(&metas, &filter_refs, tombstones, visibility, query)",
                ),
                (
                    "&manifest.tombstones,\n            visibility,\n            query,",
                    "&BTreeMap::new(),\n            visibility,\n            query,",
                ),
                (
                    "if corpus.is_empty() {",
                    "let corpus = AuthorizedCorpus::default();\n        if corpus.is_empty() {",
                ),
                (
                    "let corpus = build_corpus(",
                    "let mut corpus = build_corpus(",
                ),
                (
                    "if corpus.is_empty() {",
                    "corpus.by_location.clear();\n        if corpus.is_empty() {",
                ),
                (
                    ".dispatch_query_mode(manifest, &segments, &corpus, visibility, query)",
                    ".dispatch_query_mode(manifest, &segments, &AuthorizedCorpus::default(), visibility, query)",
                ),
                (
                    "let corpus = build_corpus(",
                    "let _early = self.dispatch_query_mode(manifest, &segments, &AuthorizedCorpus::default(), visibility, query).await?;\n        let corpus = build_corpus(",
                ),
                (
                    "if query.include_snippets && !response.hits.is_empty() {",
                    "let _extra = self.dispatch_query_mode(manifest, &segments, &corpus, visibility, query).await?;\n        if query.include_snippets && !response.hits.is_empty() {",
                ),
                (
                    "self.attach_snippets(&segments, &corpus, visibility, query, &mut response.hits)",
                    "self.attach_snippets(&segments, &AuthorizedCorpus::default(), visibility, query, &mut response.hits)",
                ),
                (
                    ".dispatch_query_mode(manifest, &segments, &corpus, visibility, query)\n            .await?;\n\n        if query.include_snippets && !response.hits.is_empty() {\n            self.attach_snippets(&segments, &corpus, visibility, query, &mut response.hits)\n                .await?;\n        }\n        Ok(response)\n    }",
                    ".dispatch_query_mode(manifest, &segments, &forged, visibility, query)\n            .await?;\n        Ok(response)\n    }\n    async fn query_hybrid(&self, manifest: &SearchManifest, visibility: &VisibilitySet, query: &SearchQuery) -> Result<SearchResponse, SearchError> {\n        let segments = self.load_segment_headers(manifest).await?;\n        let filter_blocks = self.load_requested_filters(&segments, &query.filters).await?;\n        let corpus = build_corpus(&segments, &filter_blocks, &manifest.tombstones, visibility, query);\n        self.dispatch_query_mode(manifest, &segments, &corpus, visibility, query).await\n    }",
                ),
            ],
        );
        accepts(
            source,
            valid_actor_corpus_caller,
            &[
                (
                    "AuthorizedCorpus::resolve(&metas, &filter_refs, tombstones, visibility, query)",
                    "return AuthorizedCorpus::resolve(&metas, &filter_refs, tombstones, visibility, query);",
                ),
                (
                    "let corpus = build_corpus(\n            &segments,\n            &filter_blocks,\n            &manifest.tombstones,\n            visibility,\n            query,\n        );",
                    "let tombstones = &manifest.tombstones;\n        let corpus = build_corpus(\n            &segments,\n            &filter_blocks,\n            tombstones,\n            visibility,\n            query,\n        );",
                ),
                (
                    "if corpus.is_empty() {",
                    "let _docs = corpus.by_location.len();\n        if corpus.is_empty() {",
                ),
            ],
        );
    }
}
