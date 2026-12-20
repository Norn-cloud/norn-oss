use super::{body, fail, parse};
use crate::Violation;
use std::path::Path;
use syn::parse::Parser;

fn same_expr(expr: &syn::Expr, expected: &str) -> bool {
    syn::parse_str::<syn::Expr>(expected).is_ok_and(|expected| expr == &expected)
}

fn same_stmt(statement: &syn::Stmt, expected: &str) -> bool {
    syn::parse_str::<syn::Stmt>(expected).is_ok_and(|expected| statement == &expected)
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

fn movement_arm<'a>(function: &'a syn::Block, pattern: &str) -> Option<(usize, &'a syn::Block)> {
    let pattern = syn::Pat::parse_multi.parse_str(pattern).ok()?;
    let mut arms = function.stmts.iter().enumerate().filter_map(|(at, stmt)| {
        let syn::Stmt::Local(local) = stmt else {
            return None;
        };
        let syn::Expr::Match(selection) = local.init.as_ref()?.expr.as_ref() else {
            return None;
        };
        if !matches!(&local.pat, syn::Pat::Ident(ident) if ident.ident == "movement" && ident.mutability.is_none())
            || !same_expr(&selection.expr, "&request.operation")
        {
            return None;
        }
        let mut matched = selection.arms.iter().filter(|arm| arm.pat == pattern);
        let arm = matched.next()?;
        if arm.guard.is_some() || matched.next().is_some() {
            return None;
        }
        let syn::Expr::Block(block) = arm.body.as_ref() else {
            return None;
        };
        Some((at, &block.block))
    });
    let selected = arms.next()?;
    arms.next().is_none().then_some(selected)
}

fn wired(function: &syn::Block) -> bool {
    let Some((_, arm)) = movement_arm(
        function,
        "QuantityOperation::PostReservation { reservation_id, .. }
        | QuantityOperation::Void { reservation_id, .. }
        | QuantityOperation::Expire { reservation_id }",
    ) else {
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

fn reversal_wired(function: &syn::Block) -> bool {
    let [syn::Stmt::Expr(syn::Expr::Match(selection), None)] = function.stmts.as_slice() else {
        return false;
    };
    let Ok(pattern) = syn::Pat::parse_single.parse_str("QuantityOperation::Reverse { .. }") else {
        return false;
    };
    let mut arms = selection.arms.iter().filter(|arm| arm.pat == pattern);
    let Some(arm) = arms.next() else {
        return false;
    };
    if !same_expr(&selection.expr, "&request.operation")
        || arm.guard.is_some()
        || arms.next().is_some()
    {
        return false;
    }
    let syn::Expr::Block(block) = arm.body.as_ref() else {
        return false;
    };
    let [
        projection,
        flag,
        gate,
        original,
        syn::Stmt::Expr(legs, None),
    ] = block.block.stmts.as_slice()
    else {
        return false;
    };
    same_stmt(projection, "let (status, original) = match &state.original {
        OriginalPostingState::Absent => (amount_core::OriginalStatus::Absent, None),
        OriginalPostingState::Active(original) => { (amount_core::OriginalStatus::Active, Some(original)) }
        OriginalPostingState::AlreadyReversed(original) => { (amount_core::OriginalStatus::AlreadyReversed, Some(original)) }
    };")
        && same_stmt(flag, "let is_reversal = original.is_some_and(|posting| posting.reverses.is_some());")
        && same_stmt(gate, "if !amount_core::reversal_eligible(status, is_reversal) { return Err(QuantityError::InvalidReversal); }")
        && same_stmt(original, "let Some(original) = original else { return Err(QuantityError::InvalidReversal); };")
        && same_expr(legs, "original.legs.iter().map(|leg| {
            let amount = amount_core::reverse_amount(number(&leg.amount_unscaled)?).ok_or(QuantityError::Overflow)?;
            let mut reversed = leg.clone();
            reversed.amount_unscaled = amount.to_string();
            Ok(reversed)
        }).collect()")
}

fn reversal_plan_wired(function: &syn::Block) -> bool {
    let Some((match_index, arm)) = movement_arm(
        function,
        "QuantityOperation::Reverse { original_id, posting_id, }",
    ) else {
        return false;
    };
    let mut legs = function.stmts.iter().take(match_index).filter(|statement| {
        matches!(statement, syn::Stmt::Local(local) if matches!(&local.pat, syn::Pat::Ident(ident) if ident.ident == "legs"))
    });
    let [identity_check, posting, syn::Stmt::Expr(movement, None)] = arm.stmts.as_slice() else {
        return false;
    };
    legs.next()
        .is_some_and(|stmt| same_stmt(stmt, "let legs = quantity_legs(request, state)?;"))
        && legs.next().is_none()
        && same_stmt(
            identity_check,
            "if !identity(original_id) || !identity(posting_id) || original_id == posting_id { return Err(QuantityError::InvalidReversal); }",
        )
        && same_stmt(
            posting,
            "plan.posting = Some((posting_id.clone(), QuantityPosting { legs: legs.clone(), reverses: Some(original_id.clone()), },));",
        )
        && same_expr(movement, "Movement::Post")
}

pub(super) fn check(root: &Path, findings: &mut Vec<Violation>) -> Result<(), String> {
    let source = parse(root, "crates/norn-kernel/src/quantity.rs")?;
    let planner = body(&source, "prepare_quantity");
    if !planner.is_some_and(wired) {
        fail(
            findings,
            "quantity reservation resolution",
            "the production planner must select the resolution action and identity, propagate the decision from current status and time/deadline, subtract legs before finishing from the remaining amount, and store the updated reservation",
        );
    }
    if !body(&source, "quantity_legs").is_some_and(reversal_wired)
        || !planner.is_some_and(reversal_plan_wired)
    {
        fail(
            findings,
            "quantity reversal legs",
            "the production reversal path must project &state.original faithfully, derive reversal status from that original's reverses field, deny ineligible reversals as InvalidReversal before arithmetic, propagate amount_core::reverse_amount(number(&leg.amount_unscaled)?) onto each cloned leg, bind legs via quantity_legs(request, state)? in prepare_quantity, and record the Reverse posting with checked legs, Some(original_id.clone()), and Movement::Post",
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{reversal_plan_wired, reversal_wired, wired};
    use crate::assurance::mediation::wiring::parsed;

    fn accepted(source: &str) -> bool {
        let file = parsed(source);
        super::body(&file, "prepare_quantity").is_some_and(wired)
    }

    fn reversal_accepted(source: &str) -> bool {
        let file = parsed(source);
        super::body(&file, "quantity_legs").is_some_and(reversal_wired)
            && super::body(&file, "prepare_quantity").is_some_and(reversal_plan_wired)
    }

    #[test]
    fn production_quantity_legs_uses_checked_reversal_flow() {
        let source = include_str!("../../../../../../crates/norn-kernel/src/quantity.rs");
        assert!(reversal_accepted(source));
        let spaced = source.replace(
            "!amount_core::reversal_eligible",
            "! amount_core :: reversal_eligible",
        );
        assert_ne!(source, spaced);
        assert!(reversal_accepted(&spaced));
        for (from, to) in [
            ("match &state.original {", "match &other.original {"),
            (
                "OriginalStatus::Absent, None",
                "OriginalStatus::Active, None",
            ),
            (
                "OriginalStatus::Active, Some(original)",
                "OriginalStatus::Active, Some(other)",
            ),
            (
                "OriginalStatus::AlreadyReversed, Some(original)",
                "OriginalStatus::Active, Some(original)",
            ),
            ("posting.reverses.is_some()", "posting.reverses.is_none()"),
            (
                "!amount_core::reversal_eligible",
                "amount_core::reversal_eligible",
            ),
            (
                "reversal_eligible(status, is_reversal)",
                "reversal_eligible(status, false)",
            ),
            (
                "if !amount_core::reversal_eligible",
                "let _ = amount_core::reverse_amount(0); if !amount_core::reversal_eligible",
            ),
            (
                "number(&leg.amount_unscaled)?",
                "number(&other.amount_unscaled)?",
            ),
            (
                "let mut reversed = leg.clone();",
                "let mut reversed = other.clone();",
            ),
            (
                "reversed.amount_unscaled = amount.to_string();",
                "reversed.amount_unscaled = (-amount).to_string();",
            ),
            ("Ok(reversed)", "Ok(leg.clone())"),
            (
                "let legs = quantity_legs(request, state)?;",
                "let legs = Vec::new();",
            ),
            (
                "let legs = quantity_legs(request, state)?;",
                "let legs = quantity_legs(request, state)?; let legs = Vec::new();",
            ),
            ("|| original_id == posting_id", ""),
            (
                "legs: legs.clone(),\n                    reverses: Some(original_id.clone()),",
                "legs: Vec::new(),\n                    reverses: Some(original_id.clone()),",
            ),
            ("reverses: Some(original_id.clone()),", "reverses: None,"),
            (
                "reverses: Some(original_id.clone()),\n                },\n            ));\n            Movement::Post",
                "reverses: Some(original_id.clone()),\n                },\n            ));\n            Movement::Reserve",
            ),
        ] {
            let changed = source.replace(from, to);
            assert_ne!(source, changed, "{from}");
            assert!(!reversal_accepted(&changed), "{from}");
        }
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
