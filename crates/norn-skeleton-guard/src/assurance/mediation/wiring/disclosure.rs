use super::{body, call_name, fail, is_ident, method_on, parse};
use crate::Violation;
use std::path::Path;
use syn::visit::{self, Visit};

fn variant(path: &syn::Path, scope: &str, name: &str) -> bool {
    path.segments.iter().map(|s| &s.ident).eq([scope, name])
}

fn some(expr: &syn::Expr) -> Option<&syn::Expr> {
    let syn::Expr::Call(call) = expr else {
        return None;
    };
    (is_ident(&call.func, "Some") && call.args.len() == 1)
        .then(|| call.args.first())
        .flatten()
}

fn listed(expr: &syn::Expr, markings: &str) -> bool {
    let Some(syn::Expr::Struct(record)) = some(expr) else {
        return false;
    };
    let field = |key: &str, expected: &str| {
        record.fields.iter().any(|f| {
            matches!(&f.member, syn::Member::Named(name) if name == key)
                && is_ident(&f.expr, expected)
        })
    };
    variant(&record.path, "ObservedRow", "Listed")
        && record.fields.len() == 2
        && record.rest.is_none()
        && field("row", "row")
        && field("markings", markings)
}

fn withheld(expr: &syn::Expr) -> bool {
    let syn::Expr::Block(block) = expr else {
        return false;
    };
    let [
        syn::Stmt::Expr(syn::Expr::MethodCall(clear), Some(_)),
        syn::Stmt::Expr(result, None),
    ] = block.block.stmts.as_slice()
    else {
        return false;
    };
    clear.method == "clear"
        && clear.args.is_empty()
        && matches!(clear.receiver.as_ref(), syn::Expr::Field(field) if is_ident(&field.base, "row")
            && matches!(&field.member, syn::Member::Named(name) if name == "values"))
        && listed(result, "None")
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
    let arm = |name| {
        node.arms.iter().find_map(|arm| {
            let syn::Pat::Path(path) = &arm.pat else {
                return None;
            };
            (variant(&path.path, "Presentation", name) && arm.guard.is_none())
                .then_some(arm.body.as_ref())
        })
    };
    node.arms.len() == 4
        && arm("Omit").is_some_and(|expr| is_ident(expr, "None"))
        && matches!(arm("CountQuarantine").and_then(some), Some(syn::Expr::Path(p))
            if variant(&p.path,"ObservedRow", "Quarantined"))
        && arm("Withhold").is_some_and(withheld)
        && arm("Project").is_some_and(|expr| listed(expr, "marks"))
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

pub(super) fn check(root: &Path, findings: &mut Vec<Violation>) -> Result<(), String> {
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

#[cfg(test)]
mod tests {
    use super::super::parsed;
    use super::{AuthorizationMatch, Visit, body};

    #[test]
    fn row_disclosure_handles_each_decision() {
        let source = include_str!("../../../../../../crates/norn-api/src/object_routes.rs");
        let file = parsed(source);
        let mut visitor = AuthorizationMatch { found: false };
        if let Some(disclosures) = body(&file, "held_marked_disclosed") {
            visitor.visit_block(disclosures);
        }
        assert!(visitor.found);
        for (old, new) in [
            ("row.values.clear();", ""),
            ("markings: marks,", "markings: None,"),
            ("Some(ObservedRow::Quarantined)", "None"),
            ("grant(occurrence, values)", "grant(values, occurrence)"),
        ] {
            let mutant = source.replace(old, new);
            assert_ne!(mutant, source);
            let mut gate = AuthorizationMatch { found: false };
            gate.visit_block(body(&parsed(&mutant), "held_marked_disclosed").unwrap());
            assert!(!gate.found);
        }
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
}
