use super::{body, fail, parse};
use crate::Violation;
use std::path::Path;
use syn::parse::Parser;

fn same_expr(expr: &syn::Expr, expected: &str) -> bool {
    syn::parse_str::<syn::Expr>(expected).is_ok_and(|expected| expr == &expected)
}

fn target_binding(statement: &syn::Stmt) -> bool {
    let syn::Stmt::Local(local) = statement else {
        return false;
    };
    matches!(&local.pat, syn::Pat::Ident(pattern) if pattern.ident == "target")
        && local.init.as_ref().is_some_and(|init| {
            same_expr(
                init.expr.as_ref(),
                "resolution_core::decide(reservation.status, action, now, reservation.expires_at, posting_id_valid,).map_err(resolution_refusal)?",
            )
        })
}

fn action_binding(statement: &syn::Stmt) -> bool {
    let syn::Stmt::Local(local) = statement else {
        return false;
    };
    matches!(&local.pat, syn::Pat::Tuple(pattern)
        if pattern.elems.len() == 2
            && matches!(pattern.elems.first(), Some(syn::Pat::Ident(ident)) if ident.ident == "action")
            && matches!(pattern.elems.iter().nth(1), Some(syn::Pat::Ident(ident)) if ident.ident == "posting_id_valid"))
        && local.init.as_ref().is_some_and(|init| {
            same_expr(
                init.expr.as_ref(),
                "match &request.operation {
                    QuantityOperation::Expire { .. } => (resolution_core::Action::Expire, true),
                    QuantityOperation::Void { .. } => (resolution_core::Action::Void, true),
                    QuantityOperation::PostReservation { posting_id, .. } => { (resolution_core::Action::Post, identity(posting_id)) }
                    QuantityOperation::Define { .. } | QuantityOperation::Post { .. } | QuantityOperation::Reserve { .. } | QuantityOperation::Reverse { .. } => return Err(QuantityError::InvalidContract),
                }",
            )
        })
}

fn statement_expr(statement: &syn::Stmt, expected: &str) -> bool {
    matches!(statement, syn::Stmt::Expr(expr, Some(_)) if same_expr(expr, expected))
}

fn resolution_arm(function: &syn::Block) -> Option<&syn::Block> {
    let pattern = syn::Pat::parse_multi
        .parse_str(
            "QuantityOperation::PostReservation { reservation_id, .. }
        | QuantityOperation::Void { reservation_id, .. }
        | QuantityOperation::Expire { reservation_id }",
        )
        .ok()?;
    let mut arms = function.stmts.iter().filter_map(|statement| {
        let syn::Stmt::Local(local) = statement else {
            return None;
        };
        let syn::Expr::Match(selection) = local.init.as_ref()?.expr.as_ref() else {
            return None;
        };
        if !same_expr(&selection.expr, "&request.operation") {
            return None;
        }
        let arm = selection
            .arms
            .iter()
            .find(|arm| arm.pat == pattern && arm.guard.is_none())?;
        let syn::Expr::Block(block) = arm.body.as_ref() else {
            return None;
        };
        Some(&block.block)
    });
    let selected = arms.next()?;
    arms.next().is_none().then_some(selected)
}

fn wired(function: &syn::Block) -> bool {
    let Some(arm) = resolution_arm(function) else {
        return false;
    };
    let reservation = arm.stmts.iter().position(|statement| {
        matches!(statement, syn::Stmt::Local(local)
            if matches!(&local.pat, syn::Pat::Ident(ident) if ident.ident == "reservation" && ident.mutability.is_some())
            && local.init.as_ref().is_some_and(|init| same_expr(&init.expr, "state.reservation.clone().ok_or(QuantityError::Terminal)?")))
    });
    let action = arm.stmts.iter().position(action_binding);
    let target = arm.stmts.iter().position(target_binding);
    let subtract = arm
        .stmts
        .iter()
        .position(|statement| statement_expr(statement, "subtract_legs(&mut reservation, &legs)?"));
    let finish = arm.stmts.iter().position(|statement| {
        statement_expr(
            statement,
            "reservation.status = resolution_core::finish(target, reservation.remaining.is_empty())",
        )
    });
    let store = arm.stmts.iter().position(|statement| {
        statement_expr(
            statement,
            "plan.reservation = Some((reservation_id.clone(), reservation))",
        )
    });
    reservation
        .zip(action)
        .is_some_and(|(source, action)| source < action)
        && action
            .zip(target)
            .is_some_and(|(action, target)| action < target)
        && target
            .zip(subtract)
            .is_some_and(|(target, subtract)| target < subtract)
        && subtract
            .zip(finish)
            .is_some_and(|(subtract, finish)| subtract < finish)
        && finish
            .zip(store)
            .is_some_and(|(finish, store)| finish < store)
}

pub(super) fn check(root: &Path, findings: &mut Vec<Violation>) -> Result<(), String> {
    let source = parse(root, "crates/norn-kernel/src/quantity.rs")?;
    if !body(&source, "prepare_quantity").is_some_and(wired) {
        fail(
            findings,
            "quantity reservation resolution",
            "the production planner must select the resolution action and identity, propagate the decision from current status and time/deadline, subtract legs before finishing from the remaining amount, and store the updated reservation",
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::wired;
    use crate::assurance::mediation::wiring::parsed;

    fn accepted(source: &str) -> bool {
        let file = parsed(source);
        super::body(&file, "prepare_quantity").is_some_and(wired)
    }

    #[test]
    fn production_quantity_planner_uses_checked_resolution_flow() {
        let source = include_str!("../../../../../../crates/norn-kernel/src/quantity.rs");
        assert!(accepted(source));
        for (from, to) in [
            (
                "state.reservation.clone().ok_or(QuantityError::Terminal)?",
                "other.reservation.clone().ok_or(QuantityError::Terminal)?",
            ),
            (
                "resolution_core::finish(target, reservation.remaining.is_empty())",
                "resolution_core::finish(target, true)",
            ),
            (
                "                reservation.expires_at,\n                posting_id_valid,",
                "                now,\n                posting_id_valid,",
            ),
            (
                "reservation.status,\n                action,",
                "ReservationStatus::Open,\n                action,",
            ),
            (
                "                now,\n                reservation.expires_at,",
                "                0,\n                reservation.expires_at,",
            ),
            (
                "                reservation.expires_at,\n                posting_id_valid,",
                "                reservation.expires_at,\n                true,",
            ),
            (
                "(resolution_core::Action::Post, identity(posting_id))",
                "(resolution_core::Action::Post, true)",
            ),
            (
                "            .map_err(resolution_refusal)?;",
                "            ?;",
            ),
            (
                "            subtract_legs(&mut reservation, &legs)?;",
                "            reservation.status = resolution_core::finish(target, reservation.remaining.is_empty());\n            subtract_legs(&mut reservation, &legs)?;",
            ),
            (
                "plan.reservation = Some((reservation_id.clone(), reservation));",
                "plan.reservation = Some((reservation_id.clone(), other_reservation));",
            ),
        ] {
            assert!(source.contains(from));
            assert!(!accepted(&source.replacen(from, to, 1)));
        }
    }
}
