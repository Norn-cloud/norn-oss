use super::{body, fail, has_call, is_ident, method_on, parse};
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

fn current_row_gate(expr: &syn::Expr) -> bool {
    matches!(expr, syn::Expr::Binary(and)
        if matches!(and.op, syn::BinOp::And(_))
            && current_version_equality(and.left.as_ref())
            && field_values_match(and.right.as_ref()))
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

fn is_query_vector_rejection(stmt: &syn::Stmt) -> bool {
    let syn::Stmt::Expr(syn::Expr::If(branch), None) = stmt else {
        return false;
    };
    let syn::Expr::Binary(condition) = branch.cond.as_ref() else {
        return false;
    };
    if !matches!(condition.op, syn::BinOp::And(_)) {
        return false;
    }
    let matches_query_mode = matches!(condition.left.as_ref(), syn::Expr::Macro(macro_call)
        if macro_call.mac.path.is_ident("matches")
            && macro_call.mac.tokens.to_string().replace(' ', "")
                == "query.mode,SearchMode::Vector|SearchMode::HybridRrf");
    let vector_present = matches!(condition.right.as_ref(), syn::Expr::MethodCall(check)
        if check.method == "is_some" && check.args.is_empty()
            && matches!(check.receiver.as_ref(), syn::Expr::Field(field)
                if matches!(field.base.as_ref(), syn::Expr::Path(path) if path.path.is_ident("query"))
                    && matches!(&field.member, syn::Member::Named(name) if name == "vector")));
    let refusal = matches!(branch.then_branch.stmts.as_slice(), [syn::Stmt::Expr(
        syn::Expr::Return(result), _)]
        if matches!(result.expr.as_deref(), Some(syn::Expr::Call(error))
            if matches!(error.func.as_ref(), syn::Expr::Path(path)
                if path.path.segments.last().is_some_and(|segment| segment.ident == "Err"))
                && error.args.len() == 1
                && matches!(error.args.first(), Some(syn::Expr::Call(mismatch))
                    if mismatch.args.len() == 1
                        && matches!(mismatch.func.as_ref(), syn::Expr::Path(path)
                            if path.path.segments.iter().map(|segment| &segment.ident)
                                .eq(["SearchError", "PinMismatch"])))))
        && branch.else_branch.is_none();
    matches_query_mode && vector_present && refusal
}

struct ManifestLoads {
    count: usize,
}

impl<'ast> Visit<'ast> for ManifestLoads {
    fn visit_expr_method_call(&mut self, node: &'ast syn::ExprMethodCall) {
        if node.method == "load_manifest" && node.args.is_empty() {
            self.count = self.count.saturating_add(1);
        }
        visit::visit_expr_method_call(self, node);
    }
}

fn query_vector_refusal_precedes_manifest(block: &syn::Block) -> bool {
    let mut loads = ManifestLoads { count: 0 };
    let mut refusal = None;
    for (index, stmt) in block.stmts.iter().enumerate() {
        loads.visit_stmt(stmt);
        if is_query_vector_rejection(stmt) {
            refusal = Some(index);
        }
        if loads.count > 0 {
            return refusal.is_some_and(|position| position < index);
        }
    }
    false
}

fn simple_some_binding(local: &syn::Local, wanted: &str) -> bool {
    matches!(&local.pat, syn::Pat::TupleStruct(pattern)
        if pattern.path.segments.last().is_some_and(|segment| segment.ident == "Some")
            && pattern.elems.len() == 1
            && matches!(pattern.elems.first(), Some(syn::Pat::Ident(binding)) if binding.ident == wanted))
}

fn ref_ident(expr: &syn::Expr, wanted: &str) -> bool {
    matches!(expr, syn::Expr::Reference(reference) if is_ident(&reference.expr, wanted))
}

fn ref_self_field(expr: &syn::Expr, wanted: &str) -> bool {
    matches!(expr, syn::Expr::Reference(reference)
        if matches!(reference.expr.as_ref(), syn::Expr::Field(field)
            if matches!(field.base.as_ref(), syn::Expr::Path(path) if path.path.is_ident("self"))
                && matches!(&field.member, syn::Member::Named(name) if name == wanted)))
}

fn authorized_read_value(expr: &syn::Expr) -> bool {
    let syn::Expr::Try(attempt) = expr else {
        return false;
    };
    let syn::Expr::MethodCall(mapping) = attempt.expr.as_ref() else {
        return false;
    };
    let syn::Expr::Await(loaded) = mapping.receiver.as_ref() else {
        return false;
    };
    let syn::Expr::Call(call) = loaded.base.as_ref() else {
        return false;
    };
    mapping.method == "map_err"
        && mapping.args.len() == 1
        && matches!(call.func.as_ref(), syn::Expr::Path(path)
            if path.path.segments.iter().map(|s| &s.ident).eq(["crate", "access", "read_object"]))
        && call.args.len() == 4
        && call
            .args
            .first()
            .is_some_and(|arg| ref_self_field(arg, "scope"))
        && call
            .args
            .iter()
            .nth(1)
            .is_some_and(|arg| is_ident(arg, "headers"))
        && call
            .args
            .iter()
            .nth(2)
            .is_some_and(|arg| ref_ident(arg, "ty"))
        && call.args.last().is_some_and(|arg| ref_ident(arg, "id"))
}

fn authorized_row(local: &syn::Local) -> bool {
    let Some(init) = &local.init else {
        return false;
    };
    if !simple_some_binding(local, "row") {
        return false;
    }
    authorized_read_value(&init.expr)
}

fn row_values(local: &syn::Local) -> bool {
    simple_some_binding(local, "values")
        && local
            .init
            .as_ref()
            .is_some_and(|init| field_path(init.expr.as_ref(), "row", "values"))
}

fn loop_binds_latest_row(node: &syn::ExprForLoop) -> bool {
    let syn::Pat::Tuple(outer) = node.pat.as_ref() else {
        return false;
    };
    if outer.elems.len() != 2
        || !matches!(outer.elems.iter().nth(1), Some(syn::Pat::Ident(live)) if live.ident == "live")
    {
        return false;
    }
    matches!(outer.elems.first(), Some(syn::Pat::Tuple(pair))
        if pair.elems.len() == 2
            && matches!(pair.elems.first(), Some(syn::Pat::Ident(ty)) if ty.ident == "ty")
            && matches!(pair.elems.iter().nth(1), Some(syn::Pat::Ident(id)) if id.ident == "id"))
}

fn latest_row_gate(stmts: &[syn::Stmt]) -> bool {
    stmts.windows(3).any(|window| {
        let [
            syn::Stmt::Local(row),
            syn::Stmt::Local(values),
            syn::Stmt::Expr(gate, None),
        ] = window
        else {
            return false;
        };
        let syn::Expr::If(gate) = gate else {
            return false;
        };
        authorized_row(row)
            && row_values(values)
            && current_row_gate(gate.cond.as_ref())
            && gate.else_branch.is_none()
            && only_visibility_insert(&gate.then_branch)
    })
}

struct LatestAuthorizedGrant {
    found: bool,
}

impl<'ast> Visit<'ast> for LatestAuthorizedGrant {
    fn visit_expr_for_loop(&mut self, node: &'ast syn::ExprForLoop) {
        if is_ident(node.expr.as_ref(), "latest") && loop_binds_latest_row(node) {
            let mut visible = LatestVisibilityCalls { count: 0 };
            visible.visit_block(&node.body);
            self.found |= latest_row_gate(&node.body.stmts) && visible.count == 1;
        }
        visit::visit_expr_for_loop(self, node);
    }
}

fn binds_disclosed_record(file: &syn::File) -> bool {
    let Some(block) = body(file, "read_object") else {
        return false;
    };
    let expected = syn::parse_str::<syn::Expr>(
        "Ok((row.object_type == ty && row.id == id && row.scope == scope.key() && row.version.is_some() && !row.withheld && row.withheld_properties.is_empty() && row.masked.is_empty()).then_some(row))",
    );
    expected.is_ok_and(|expected| {
        matches!(block.stmts.last(), Some(syn::Stmt::Expr(actual, None)) if *actual == expected)
    })
}

pub(super) fn check(root: &Path, findings: &mut Vec<Violation>) -> Result<(), String> {
    let access = parse(root, "crates/norn-cell-rivet/src/access.rs")?;
    if !binds_disclosed_record(&access) {
        fail(
            findings,
            "actor authorized record",
            "a governed search row must match its requested identity, scope and version and contain no withheld or masked fields",
        );
    }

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
        || governed.is_none_or(|governed| {
            !has_call(governed, "query_against_manifest")
                || !query_vector_refusal_precedes_manifest(governed)
        })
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
    use super::{
        LatestAuthorizedGrant, LatestVisibilityCalls, Visit, binds_disclosed_record, body,
        query_vector_refusal_precedes_manifest,
    };

    #[test]
    fn governed_reads_require_the_exact_unmasked_record() {
        let source = include_str!("../../../../../../crates/norn-cell-rivet/src/access.rs");
        let accepts = |text: &str| binds_disclosed_record(&parsed(text));
        assert!(accepts(source));
        for (old, new) in [
            ("row.object_type == ty", "row.object_type != ty"),
            ("row.id == id", "row.id != id"),
            ("row.scope == scope.key()", "row.scope != scope.key()"),
            ("row.version.is_some()", "row.version.is_none()"),
            ("!row.withheld", "row.withheld"),
            ("row.withheld_properties.is_empty()", "true"),
            ("row.masked.is_empty()", "true"),
        ] {
            let mutant = source.replace(old, new);
            assert_ne!(source, mutant, "the mutation site must exist");
            assert!(!accepts(&mutant), "accepted row disclosure fault: {old}");
        }
        let substituted = source.replace("row.id == id", "row.id == other");
        assert_ne!(source, substituted);
        assert!(!accepts(&substituted));
    }

    #[test]
    fn actor_grant_must_follow_current_row_and_index_agreement() {
        let source = include_str!("../../../../../../crates/norn-cell-rivet/src/search_actor.rs");
        let accepted = |text: &str| {
            let file = parsed(text);
            let mut gate = LatestAuthorizedGrant { found: false };
            let mut calls = LatestVisibilityCalls { count: 0 };
            let query = body(&file, "governed_query").expect("governed_query");
            gate.visit_block(query);
            calls.visit_block(query);
            gate.found && calls.count == 1
        };
        assert!(accepted(source));
        let file = parsed(source);
        let query = body(&file, "governed_query").expect("governed_query");
        assert!(query_vector_refusal_precedes_manifest(query));
        let mutation = source.replace(
            "        if matches!(query.mode, SearchMode::Vector | SearchMode::HybridRrf)",
            "        let Some(loaded) = self.load_manifest().await? else { return Ok(SearchResponse { hits: Vec::new(), total_hits: 0 }); };\n        if matches!(query.mode, SearchMode::Vector | SearchMode::HybridRrf)",
        );
        assert_ne!(source, mutation);
        let file = parsed(&mutation);
        let query = body(&file, "governed_query").expect("governed_query");
        assert!(!query_vector_refusal_precedes_manifest(query));
        for mutation in [
            source.replace(
                "SearchMode::Vector | SearchMode::HybridRrf",
                "SearchMode::Vector",
            ),
            source.replace(
                "SearchMode::Vector | SearchMode::HybridRrf",
                "SearchMode::HybridRrf",
            ),
            source.replace("&& query.vector.is_some()", "&& true"),
        ] {
            assert_ne!(source, mutation);
            let file = parsed(&mutation);
            let query = body(&file, "governed_query").expect("governed_query");
            assert!(!query_vector_refusal_precedes_manifest(query));
        }
        for (from, to) in [
            (
                "row.version == Some(live.version)\n                &&",
                "row.version == Some(live.version) ||",
            ),
            (
                "current.as_str() == Some(value.as_str())",
                "current.as_str() == Some(value.as_str()) || true",
            ),
            (
                "visibility.allow_doc(ty, id);",
                "visibility.allow_doc(ty, other);",
            ),
            (
                "visibility.allow_doc(ty, id);",
                "visibility.allow_doc(ty, id); visibility.allow_doc(ty, id);",
            ),
            (
                "let Some(values) = row.values",
                "let row = other; let Some(values) = row.values",
            ),
            (
                "if row.version == Some(live.version)",
                "let row = other; if row.version == Some(live.version)",
            ),
            (
                "&self.scope, headers, &ty, &id",
                "&self.scope, headers, &ty, &other",
            ),
            ("crate::access::read_object(", "cache::read_object("),
        ] {
            let fault = source.replace(from, to);
            assert_ne!(source, fault, "{from}");
            assert!(!accepted(&fault), "{from}");
        }
    }
}
