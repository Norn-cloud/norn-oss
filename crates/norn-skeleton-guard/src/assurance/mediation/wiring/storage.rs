use super::{Calls, SomeBinding, body, call_name, fail, is_ident, parse};
use crate::Violation;
use std::path::Path;
use syn::visit::{self, Visit};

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

struct SnapshotBinding {
    parameters: [&'static str; 3],
    found: bool,
}

impl<'ast> Visit<'ast> for SnapshotBinding {
    fn visit_local(&mut self, local: &'ast syn::Local) {
        let mut snapshot = SomeBinding {
            wanted: "snapshot",
            found: false,
        };
        snapshot.visit_pat(&local.pat);
        if snapshot.found
            && let Some(init) = &local.init
            && let syn::Expr::Call(call) = init.expr.as_ref()
        {
            let is_bind = matches!(call.func.as_ref(), syn::Expr::Path(path)
                if path.path.segments.len() == 2
                    && path.path.segments.first().is_some_and(|part| part.ident == "Snapshot")
                    && path.path.segments.last().is_some_and(|part| part.ident == "bind_snapshot"));
            let args = call.args.len() == self.parameters.len()
                && call
                    .args
                    .iter()
                    .zip(self.parameters)
                    .all(|(arg, expected)| is_ident(arg, expected));
            self.found |= is_bind && args;
        }
        visit::visit_local(self, local);
    }
}

struct DecoderBinding {
    found: bool,
}

impl<'ast> Visit<'ast> for DecoderBinding {
    fn visit_expr_method_call(&mut self, call: &'ast syn::ExprMethodCall) {
        self.found |= call.method == "decode_marking_slots_with_occurrence"
            && is_ident(call.receiver.as_ref(), "self")
            && call.args.len() == 3
            && call
                .args
                .first()
                .is_some_and(|arg| is_ident(arg, "object_type"))
            && call
                .args
                .iter()
                .nth(1)
                .is_some_and(|arg| is_ident(arg, "snapshot"));
        visit::visit_expr_method_call(self, call);
    }
}

fn returns_none(block: &syn::Block) -> bool {
    matches!(block.stmts.as_slice(), [syn::Stmt::Expr(syn::Expr::Return(result), Some(_))]
        if result.expr.as_deref().is_some_and(|value| matches!(value, syn::Expr::Call(ok)
            if call_name(ok).as_deref() == Some("Ok") && ok.args.len() == 1
                && ok.args.first().is_some_and(|arg| is_ident(arg, "None")))))
}

fn is_literal(expr: &syn::Expr, value: &str) -> bool {
    matches!(expr, syn::Expr::Lit(syn::ExprLit { lit: syn::Lit::Int(literal), .. })
        if literal.base10_digits() == value)
}

fn reads_row_version(expr: &syn::Expr) -> bool {
    let syn::Expr::Try(try_expr) = expr else {
        return false;
    };
    let syn::Expr::MethodCall(call) = try_expr.expr.as_ref() else {
        return false;
    };
    let turbofish = call.turbofish.as_ref().is_some_and(|args| {
        args.args.len() == 1
            && matches!(args.args.first(), Some(syn::GenericArgument::Type(syn::Type::Path(ty)))
                if ty.path.is_ident("i64"))
    });
    call.method == "get"
        && is_ident(call.receiver.as_ref(), "row")
        && turbofish
        && call.args.len() == 1
        && call.args.first().is_some_and(|arg| is_literal(arg, "1"))
}

fn checks_nonempty_markings(expr: &syn::Expr) -> bool {
    let syn::Expr::Unary(unary) = expr else {
        return false;
    };
    let syn::Expr::MethodCall(call) = unary.expr.as_ref() else {
        return false;
    };
    matches!(unary.op, syn::UnOp::Not(_))
        && call.method == "is_empty"
        && is_ident(call.receiver.as_ref(), "markings")
        && call.args.is_empty()
}

fn binds_next_snapshot(local: &syn::Local) -> bool {
    let mut next = SomeBinding {
        wanted: "next",
        found: false,
    };
    next.visit_pat(&local.pat);
    let Some(init) = &local.init else {
        return false;
    };
    let syn::Expr::MethodCall(call) = init.expr.as_ref() else {
        return false;
    };
    let fail_closed = init.diverge.as_ref().is_some_and(|(_, expression)| {
        matches!(expression.as_ref(), syn::Expr::Block(block) if returns_none(&block.block))
    });
    next.found
        && call.method == "accept_slot"
        && is_ident(call.receiver.as_ref(), "snapshot")
        && call.args.len() == 2
        && call.args.first().is_some_and(reads_row_version)
        && call
            .args
            .iter()
            .nth(1)
            .is_some_and(checks_nonempty_markings)
        && fail_closed
}

fn assigns_next_snapshot(expr: &syn::Expr) -> bool {
    matches!(expr, syn::Expr::Assign(assign)
        if is_ident(assign.left.as_ref(), "snapshot")
            && is_ident(assign.right.as_ref(), "next"))
}

fn returns_complete_snapshot(function: &syn::Block) -> bool {
    let Some(syn::Stmt::Expr(expression, None)) = function.stmts.last() else {
        return false;
    };
    let syn::Expr::Call(ok) = expression else {
        return false;
    };
    if call_name(ok).as_deref() != Some("Ok") || ok.args.len() != 1 {
        return false;
    }
    let Some(syn::Expr::MethodCall(returned)) = ok.args.first() else {
        return false;
    };
    returned.method == "then_some"
        && matches!(returned.receiver.as_ref(), syn::Expr::MethodCall(check)
            if check.method == "is_complete" && is_ident(check.receiver.as_ref(), "snapshot"))
}

struct SnapshotConsumption {
    slot_refused: bool,
    advances_checked_value: bool,
    returns_only_complete: bool,
}

impl<'ast> Visit<'ast> for SnapshotConsumption {
    fn visit_expr_for_loop(&mut self, loop_expr: &'ast syn::ExprForLoop) {
        let mut next_is_checked = false;
        let mut snapshot_advances = false;
        for statement in &loop_expr.body.stmts {
            match statement {
                syn::Stmt::Local(local) => next_is_checked |= binds_next_snapshot(local),
                syn::Stmt::Expr(expression, _)
                    if next_is_checked && assigns_next_snapshot(expression) =>
                {
                    snapshot_advances = true;
                }
                syn::Stmt::Item(_) | syn::Stmt::Macro(_) | syn::Stmt::Expr(_, _) => {}
            }
        }
        self.slot_refused |= next_is_checked;
        self.advances_checked_value |= next_is_checked && snapshot_advances;
        visit::visit_expr_for_loop(self, loop_expr);
    }
}

fn check_snapshot_flow(
    root: &Path,
    direct: &syn::File,
    findings: &mut Vec<Violation>,
) -> Result<(), String> {
    let name = "effective_and_occurrence_markings";
    let mut binding = SnapshotBinding {
        parameters: ["v_sql", "marked_v", "expected_slots"],
        found: false,
    };
    let mut decoder = DecoderBinding { found: false };
    if let Some(function) = body(direct, name) {
        binding.visit_block(function);
        decoder.visit_block(function);
    }
    if !binding.found || !decoder.found {
        fail(
            findings,
            name,
            "the requested version, stored version and expected slot count must be bound to the shared decoder",
        );
    }
    let batch = parse(root, "crates/norn-cell/src/read/markings_batch.rs")?;
    let mut binding = SnapshotBinding {
        parameters: ["version", "marked_version", "expected_slots"],
        found: false,
    };
    let mut decoder = DecoderBinding { found: false };
    if let Some(function) = body(&batch, "decode_current_marking_group") {
        binding.visit_block(function);
        decoder.visit_block(function);
    }
    if !binding.found || !decoder.found {
        fail(
            findings,
            "batched marking read",
            "the current row version and slot count must be bound to the shared decoder",
        );
    }
    let mut consumption = SnapshotConsumption {
        slot_refused: false,
        advances_checked_value: false,
        returns_only_complete: false,
    };
    if let Some(function) = body(direct, "decode_marking_slots_with_occurrence") {
        consumption.visit_block(function);
        consumption.returns_only_complete = returns_complete_snapshot(function);
    }
    if !consumption.slot_refused
        || !consumption.advances_checked_value
        || !consumption.returns_only_complete
    {
        fail(
            findings,
            "marking slot decoder",
            "every slot version must consume the snapshot budget and disclose only a complete result",
        );
    }
    Ok(())
}

pub(super) fn check(root: &Path, findings: &mut Vec<Violation>) -> Result<(), String> {
    let objects = parse(root, "crates/norn-cell/src/read/objects.rs")?;
    check_snapshot_flow(root, &objects, findings)?;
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

#[cfg(test)]
mod tests {
    use super::super::parsed;
    use super::{
        ReturnedCall, SnapshotBinding, SnapshotConsumption, Visit, body, returns_complete_snapshot,
    };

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
    fn direct_and_batch_reads_bind_snapshot_and_decode_through_it() {
        let objects = parsed(include_str!(
            "../../../../../../crates/norn-cell/src/read/objects.rs"
        ));
        let mut direct = SnapshotBinding {
            parameters: ["v_sql", "marked_v", "expected_slots"],
            found: false,
        };
        let mut decoder = super::DecoderBinding { found: false };
        if let Some(function) = body(&objects, "effective_and_occurrence_markings") {
            direct.visit_block(function);
            decoder.visit_block(function);
        }
        assert!(direct.found && decoder.found);
        let batch = parsed(include_str!(
            "../../../../../../crates/norn-cell/src/read/markings_batch.rs"
        ));
        let mut binding = SnapshotBinding {
            parameters: ["version", "marked_version", "expected_slots"],
            found: false,
        };
        let mut decoder = super::DecoderBinding { found: false };
        if let Some(function) = body(&batch, "decode_current_marking_group") {
            binding.visit_block(function);
            decoder.visit_block(function);
        }
        assert!(binding.found && decoder.found);
        let mut consumption = SnapshotConsumption {
            slot_refused: false,
            advances_checked_value: false,
            returns_only_complete: false,
        };
        if let Some(function) = body(&objects, "decode_marking_slots_with_occurrence") {
            consumption.visit_block(function);
        }
        assert!(
            consumption.slot_refused
                && consumption.advances_checked_value
                && consumption.returns_only_complete
        );
        {
            let decoder = parsed(include_str!(
                "../../../../../../crates/norn-cell/src/read/objects.rs"
            ));
            let mut observed = SnapshotConsumption {
                slot_refused: false,
                advances_checked_value: false,
                returns_only_complete: false,
            };
            if let Some(function) = body(&decoder, "decode_marking_slots_with_occurrence") {
                observed.visit_block(function);
                observed.returns_only_complete = returns_complete_snapshot(function);
            }
            assert!(
                observed.slot_refused
                    && observed.advances_checked_value
                    && observed.returns_only_complete
            );
        }
        let invalid_version = parsed(
            "fn f() { for row in rows { let Some(next) = snapshot.accept_slot(row.get::<i64>(0)?, true) else { return Ok(None); }; snapshot = next; } Ok(snapshot.is_complete().then_some((result, occ))) }",
        );
        let constant_nonempty = parsed(
            "fn f() { for row in rows { let Some(next) = snapshot.accept_slot(row.get::<i64>(1)?, true) else { return Ok(None); }; snapshot = next; } Ok(snapshot.is_complete().then_some((result, occ))) }",
        );
        let discarded_completeness =
            parsed("fn f() { snapshot.is_complete(); Ok(Some((result, occ))) }");
        for (source, want_slot, want_return) in [
            (&invalid_version, false, true),
            (&constant_nonempty, false, true),
            (&discarded_completeness, false, false),
        ] {
            let mut observed = SnapshotConsumption {
                slot_refused: false,
                advances_checked_value: false,
                returns_only_complete: false,
            };
            if let Some(function) = body(source, "f") {
                observed.visit_block(function);
                observed.returns_only_complete = returns_complete_snapshot(function);
            }
            assert_eq!(
                observed.slot_refused && observed.advances_checked_value,
                want_slot
            );
            assert_eq!(observed.returns_only_complete, want_return);
        }
        let bypass = parsed(
            "impl Reader { fn f(&self) { let Some(snapshot) = Snapshot::bind_snapshot(v_sql, marked_v, expected_slots) else { return; }; self.decode_marking_slots_with_occurrence(object_type, other_snapshot, rows); } }",
        );
        let mut binding = SnapshotBinding {
            parameters: ["v_sql", "marked_v", "expected_slots"],
            found: false,
        };
        let mut decoder = super::DecoderBinding { found: false };
        if let Some(function) = body(&bypass, "f") {
            binding.visit_block(function);
            decoder.visit_block(function);
        }
        assert!(binding.found);
        assert!(!decoder.found);
    }
}
