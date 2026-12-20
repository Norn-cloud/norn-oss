use super::{body, fail, parse};
use crate::Violation;
use std::path::Path;
use syn::visit::{self, Visit};

fn same_expr(expr: &syn::Expr, expected: &str) -> bool {
    syn::parse_str::<syn::Expr>(expected).is_ok_and(|expected| expr == &expected)
}

fn local_binding(block: &syn::Block, name: &str, expression: &str) -> Option<usize> {
    block.stmts.iter().position(|statement| {
        let syn::Stmt::Local(local) = statement else {
            return false;
        };
        matches!(&local.pat, syn::Pat::Ident(pattern) if pattern.ident == name)
            && local
                .init
                .as_ref()
                .is_some_and(|init| same_expr(init.expr.as_ref(), expression))
    })
}

fn refusal_then(branch: &syn::ExprIf, function: &str) -> bool {
    matches!(branch.then_branch.stmts.as_slice(), [syn::Stmt::Expr(
        syn::Expr::Return(result), _)]
        if matches!(result.expr.as_deref(), Some(syn::Expr::Call(error))
            if matches!(error.func.as_ref(), syn::Expr::Path(path)
                if path.path.segments.last().is_some_and(|segment| segment.ident == "Err"))
                && error.args.first().is_some_and(|arg| matches!(arg, syn::Expr::Call(call)
                    if matches!(call.func.as_ref(), syn::Expr::Path(path)
                        if path.path.segments.last().is_some_and(|segment| segment.ident == function))))))
}

fn conditional(block: &syn::Block, condition: &str, refusal: &str) -> Option<usize> {
    block
        .stmts
        .iter()
        .enumerate()
        .find_map(|(index, statement)| {
            let syn::Stmt::Expr(syn::Expr::If(branch), None) = statement else {
                return None;
            };
            (same_expr(branch.cond.as_ref(), condition) && refusal_then(branch, refusal))
                .then_some(index)
        })
}

struct CommitCalls {
    found: usize,
}

impl<'ast> Visit<'ast> for CommitCalls {
    fn visit_expr_call(&mut self, node: &'ast syn::ExprCall) {
        let is_commit = matches!(node.func.as_ref(), syn::Expr::Path(path)
            if path.path.segments.last().is_some_and(|segment| segment.ident == "execute"))
            && node.args.iter().any(|arg| {
                matches!(arg, syn::Expr::Path(path)
                    if path.path.segments.last().is_some_and(|segment| segment.ident == "Commit"))
            });
        if is_commit {
            self.found = self.found.saturating_add(1);
        }
        visit::visit_expr_call(self, node);
    }
}

fn wired(block: &syn::Block) -> bool {
    let Some(target) = local_binding(
        block,
        "target",
        r#"selection.goal.target.as_ref().ok_or_else(|| Refusal::invalid("missing action binding"))?"#,
    ) else {
        return false;
    };
    let Some(units) = local_binding(
        block,
        "units",
        "selection.goal.alternatives.get(usize::from(selection.index)).and_then(|row| row.first()).ok_or_else(|| Refusal::invalid(\"invalid capacity alternative\"))?",
    ) else {
        return false;
    };
    let Some(snapshot) = local_binding(
        block,
        "snapshot",
        "version_of(&host.cell()?.owner().read())?",
    ) else {
        return false;
    };
    let Some(answer) = local_binding(
        block,
        "answer",
        "crate::view_routes::query_decision(host, (&scope, actor), &selection.view_id, &serde_json::to_string(&selection.goal).map_err(Refusal::host)?, access,)?",
    ) else {
        return false;
    };
    let Some(action_gate) = conditional(
        block,
        "target.action_id != action || msg.ids != target.ids || msg.input.len() != 1 || msg.input.get(&target.input).and_then(norn_ir::RuntimeValue::as_i64) != Some(i64::from(*units))",
        "invalid",
    ) else {
        return false;
    };
    let Some(revalidation) = conditional(
        block,
        "answer.get(\"certificateId\").and_then(Value::as_str) != Some(selection.certificate_id.as_str()) || !answer.pointer(\"/forecast/frontier\").and_then(Value::as_array).is_some_and(|frontier| {frontier.iter().any(|entry| {entry.get(\"index\").and_then(Value::as_u64) == Some(u64::from(selection.index))})})",
        "snapshot_moved",
    ) else {
        return false;
    };
    if !(target < units
        && units < action_gate
        && action_gate < snapshot
        && snapshot.checked_add(1) == Some(answer)
        && answer.checked_add(1) == Some(revalidation)
        && revalidation.checked_add(2) == Some(block.stmts.len()))
    {
        return false;
    }
    let mut commits = CommitCalls { found: 0 };
    commits.visit_block(block);
    commits.found == 1
        && matches!(block.stmts.last(), Some(syn::Stmt::Expr(expr, None))
        if same_expr(expr, "super::execute(host, subject, msg, now, super::Execution::Commit, None, Some(snapshot),)"))
}

pub(super) fn check(root: &Path, findings: &mut Vec<Violation>) -> Result<(), String> {
    let source = parse(root, "crates/norn-api/src/actions/v2/native/capacity.rs")?;
    if !body(&source, "checked").is_some_and(wired) {
        fail(
            findings,
            "capacity proposal application",
            "bind the requested action and input to the selected plan, revalidate its certificate and exact frontier index against the authorized live view, then commit against the captured snapshot",
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{body, wired};
    use crate::assurance::mediation::wiring::parsed;

    fn accepted(source: &str) -> bool {
        let file = parsed(source);
        body(&file, "checked").is_some_and(wired)
    }

    #[test]
    fn capacity_application_revalidates_the_bound_live_selection() {
        let source =
            include_str!("../../../../../../crates/norn-api/src/actions/v2/native/capacity.rs");
        assert!(accepted(source));
        for (old, new) in [
            ("Some(i64::from(*units))", "Some(0)"),
            (
                "&selection.goal).map_err(Refusal::host)?",
                "&selection.certificate_id).map_err(Refusal::host)?",
            ),
            ("Some(selection.certificate_id.as_str())", "Some(\"\")"),
            ("Some(u64::from(selection.index))", "Some(0)"),
            ("Some(snapshot),", "None,"),
            (
                "let answer = crate::view_routes",
                "let snapshot = 0; let answer = crate::view_routes",
            ),
            ("super::Execution::Replay,", "super::Execution::Commit,"),
        ] {
            let mutation = source.replacen(old, new, 1);
            assert_ne!(source, mutation, "mutation site must exist: {old}");
            assert!(!accepted(&mutation), "accepted capacity fault: {old}");
        }
    }
}
