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

fn authorized_sources(block: &syn::Block) -> bool {
    let contract = "{
        rows.into_iter()
            .filter_map(|(row, sources)| {
                let (pop, vals) = cache.decide(host, access, actor, &row);
                if !pop { return None; }
                let source_pop = question_sources_permitted(host, access, actor, &sources, Population);
                if !source_pop { return None; }
                let source_values =
                    vals && question_sources_permitted(host, access, actor, &sources, Values);
                match compose(grant(pop, vals), grant(source_pop, source_values)) {
                    Grant::Hidden => None,
                    Grant::Population => Some((false, row)),
                    Grant::Values => Some((true, row)),
                }
            })
            .collect()
    }";
    syn::parse_str::<syn::Block>(contract).is_ok_and(|expected| block == &expected)
}

fn checked_rows(expr: &syn::Expr) -> bool {
    let syn::Expr::MethodCall(collect) = expr else {
        return false;
    };
    if collect.method != "collect" || !collect.args.is_empty() {
        return false;
    }
    let syn::Expr::MethodCall(filter) = collect.receiver.as_ref() else {
        return false;
    };
    if filter.method != "filter_map" || filter.args.len() != 1 {
        return false;
    }
    let Some(syn::Expr::Closure(closure)) = filter.args.first() else {
        return false;
    };
    let syn::Expr::Block(block) = closure.body.as_ref() else {
        return false;
    };
    matches!(block.block.stmts.last(), Some(syn::Stmt::Expr(syn::Expr::Match(decision), None))
        if decision_match(decision))
}

fn returned_rows(expr: &syn::Expr) -> bool {
    let syn::Expr::Call(call) = expr else {
        return false;
    };
    if call_name(call).as_deref() != Some("Ok") || call.args.len() != 1 {
        return false;
    }
    let Some(syn::Expr::Struct(record)) = call.args.first() else {
        return false;
    };
    let row_field = record.fields.iter().any(|field| {
        matches!(&field.member, syn::Member::Named(name) if name == "rows")
            && is_ident(&field.expr, "rows")
    });
    let catalog_field = record.fields.iter().any(|field| {
        matches!(&field.member, syn::Member::Named(name) if name == "catalog")
            && is_ident(&field.expr, "catalog")
    });
    record
        .path
        .segments
        .last()
        .is_some_and(|segment| segment.ident == "RowDisclosures")
        && record.fields.len() == 2
        && record.rest.is_none()
        && row_field
        && catalog_field
}

impl<'ast> Visit<'ast> for AuthorizationMatch {
    fn visit_block(&mut self, node: &'ast syn::Block) {
        self.found |= node.stmts.windows(2).any(|window| {
            let [syn::Stmt::Local(local), syn::Stmt::Expr(output, None)] = window else {
                return false;
            };
            matches!(&local.pat, syn::Pat::Ident(binding) if binding.ident == "rows")
                && local
                    .init
                    .as_ref()
                    .is_some_and(|init| checked_rows(&init.expr))
                && returned_rows(output)
        });
        visit::visit_block(self, node);
    }
}

pub(super) fn check(root: &Path, findings: &mut Vec<Violation>) -> Result<(), String> {
    let routes = parse(root, "crates/norn-api/src/object_routes.rs")?;
    if !body(&routes, "grid_visibility_cached").is_some_and(authorized_sources) {
        fail(
            findings,
            "grid source grant",
            "each returned row must intersect row and source population and value grants",
        );
    }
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
    use super::{AuthorizationMatch, Visit, authorized_sources, body};

    #[test]
    fn grid_permission_is_bound_to_the_actual_row_and_sources() {
        let source = include_str!("../../../../../../crates/norn-api/src/object_routes.rs");
        let matches =
            |s: &str| body(&parsed(s), "grid_visibility_cached").is_some_and(authorized_sources);
        assert!(matches(source));
        for (old, new) in [
            ("actor, &sources, Population", "actor, &sources, Values"),
            ("actor, &sources, Values", "actor, &[], Values"),
            (
                "compose(grant(pop, vals), grant(source_pop, source_values))",
                "compose(grant(pop, vals), grant(true, true))",
            ),
            (
                "Grant::Population => Some((false, row))",
                "Grant::Population => Some((true, row))",
            ),
            (
                "Grant::Hidden => None",
                "Grant::Hidden => Some((false, row))",
            ),
        ] {
            assert!(!matches(&source.replace(old, new)), "{old}");
        }
    }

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
        let decoy = source.replace(
            "        Ok(RowDisclosures { rows, catalog })",
            "        let rows = records.into_iter().collect();\n        Ok(RowDisclosures { rows, catalog })",
        );
        assert_ne!(decoy, source);
        let mut visitor = AuthorizationMatch { found: false };
        visitor.visit_block(body(&parsed(&decoy), "held_marked_disclosed").unwrap());
        assert!(!visitor.found);
    }
}
