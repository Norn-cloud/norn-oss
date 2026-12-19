use super::{Calls, SomeBinding, body, fail, has_call, is_ident, method_on, parse};
use crate::Violation;
use std::path::Path;
use syn::visit::{self, Visit};

fn last_name_is_field(expr: &syn::Expr, field: &str) -> bool {
    matches!(expr, syn::Expr::Field(node) if matches!(&node.member, syn::Member::Named(name) if name == field))
}

fn field_path(expr: &syn::Expr, head: &str, field: &str) -> bool {
    matches!(expr, syn::Expr::Field(node)
        if matches!(&node.base.as_ref(), syn::Expr::Path(path)
            if path.path.segments.len() == 1 && path.path.segments.last().is_some_and(|segment| segment.ident == head))
            && matches!(&node.member, syn::Member::Named(name) if name == field))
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
    let body = if let syn::Expr::Block(block) = each.body.as_ref() {
        let [syn::Stmt::Expr(expr, None)] = block.block.stmts.as_slice() else {
            return false;
        };
        expr
    } else {
        each.body.as_ref()
    };
    matches!(body, syn::Expr::MethodCall(check) if matches_current_field(check))
}

fn only_visibility_insert(block: &syn::Block) -> bool {
    matches!(block.stmts.as_slice(), [syn::Stmt::Expr(syn::Expr::MethodCall(call), Some(_))]
        if call.method == "allow_doc" && is_ident(call.receiver.as_ref(), "visibility")
           && call.args.len() == 2 && call.args.first().is_some_and(|x| is_ident(x, "ty"))
           && call.args.last().is_some_and(|x| is_ident(x, "id")))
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

pub(super) fn check(root: &Path, findings: &mut Vec<Violation>) -> Result<(), String> {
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

#[cfg(test)]
mod tests {
    use super::super::parsed;
    use super::{CurrentSnapshotGrant, LatestAuthorizedGrant, LatestVisibilityCalls, Visit, body};

    #[test]
    fn actor_grant_must_follow_current_row_and_index_agreement() {
        let source = include_str!("../../../../../../crates/norn-cell-rivet/src/search_actor.rs");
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
        let source = include_str!("../../../../../../crates/norn-cell-rivet/src/search_actor.rs");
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
        for fault in [
            mutation.replace(
                "== Some(value.as_str())))",
                "== Some(value.as_str())) || true)",
            ),
            mutation.replace("allow_doc(ty,id)", "allow_doc(ty,other_id)"),
        ] {
            assert_ne!(fault, mutation);
            let mut gate = LatestAuthorizedGrant { found: false };
            gate.visit_file(&parsed(&fault));
            assert!(!gate.found);
        }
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
}
