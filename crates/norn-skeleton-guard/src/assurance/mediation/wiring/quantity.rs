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

fn only_local(stmts: &[syn::Stmt], name: &str, expected: &str) -> Option<usize> {
    let mut matches = stmts.iter().enumerate().filter(|(_, statement)| {
        matches!(
            statement,
            syn::Stmt::Local(local)
                if matches!(&local.pat, syn::Pat::Ident(ident) if ident.ident == name)
        )
    });
    let (index, statement) = matches.next()?;
    (matches.next().is_none() && same_stmt(statement, expected)).then_some(index)
}

fn for_body<'a>(stmt: &'a syn::Stmt, input: &str) -> Option<&'a [syn::Stmt]> {
    let syn::Stmt::Expr(syn::Expr::ForLoop(iter), None) = stmt else {
        return None;
    };
    (matches!(iter.pat.as_ref(), syn::Pat::Ident(p) if p.ident == "leg" && p.mutability.is_none())
        && same_expr(&iter.expr, input))
    .then_some(iter.body.stmts.as_slice())
}

fn checked_changes_wired(function: &syn::Block) -> bool {
    let [
        _,
        _,
        units,
        residuals,
        changes,
        seen,
        scan,
        balanced,
        syn::Stmt::Expr(result, None),
    ] = function.stmts.as_slice()
    else {
        return false;
    };
    let Some(
        [
            unit,
            identity,
            layer,
            declared,
            observed,
            amount,
            bucket,
            stage,
            totals,
            update,
        ],
    ) = for_body(scan, "legs")
    else {
        return false;
    };
    same_stmt(units, "let units = checked_ledger_units(pack).ok_or(QuantityError::Corrupt)?;")
        && same_stmt(residuals, "let mut residuals = BTreeMap::new();")
        && same_stmt(changes, "let mut changes = BTreeMap::<QuantityKey, (i128, i128)>::new();")
        && same_stmt(seen, "let mut seen = BTreeSet::new();")
        && same_stmt(unit, "let unit = units.get(leg.unit_id.as_str()).ok_or(QuantityError::Corrupt)?;")
        && same_stmt(identity, "if !seen.insert(&leg.leg_id) || !identity(&leg.layer) || !pack.accounts.iter().any(|a| {
            a.account_id == leg.account_id && a.allowed_unit_ids.contains(&leg.unit_id)
        }) { return Err(QuantityError::Corrupt); }")
        && same_stmt(layer, "let layer = pack.layers.iter().find(|l| l.layer_id == leg.layer).ok_or(QuantityError::Corrupt)?;")
        && same_stmt(declared, "let declared = Partition { unit_id: &unit.unit_id, unit_term: &unit.unit_term_id, dimension: &unit.quantity_kind_term_id, precision: unit.precision, layer: &layer.layer_id, };")
        && same_stmt(observed, "let observed = Partition { unit_id: &leg.unit_id, precision: leg.unit_precision, layer: &leg.layer, ..declared };")
        && same_stmt(bucket, "let (_, terms) = residuals.entry((declared.unit_id, declared.layer)).or_insert_with(|| (declared, VecDeque::new()));")
        && same_stmt(amount, "let amount = number(&leg.amount_unscaled)?;")
        && same_stmt(stage, "if amount < 0 { terms.push_front((observed, amount)); } else { terms.push_back((observed, amount)); }")
        && same_stmt(totals, "let totals = changes.entry(key(leg)).or_default();")
        && same_stmt(update, "*totals = amount_core::add_leg(totals.0, totals.1, amount).ok_or(QuantityError::Overflow)?;")
        && same_stmt(balanced, "for (bucket, mut terms) in residuals.into_values() {
            let mut net = 0_i128;
            while let Some((observed, amount)) = if net > 0 { terms.pop_front() } else { terms.pop_back() } {
                net = match amount_core::add_residual(&bucket, &observed, net, amount) {
                    Residual::Added(next) => next,
                    Residual::WrongPartition => return Err(QuantityError::Corrupt),
                    Residual::Overflow => return Err(QuantityError::Overflow),
                };
            }
            if net != 0 { return Err(QuantityError::InvalidContract); }
        }")
        && same_expr(result, "Ok(changes)")
}

fn checked_changes_plan_wired(function: &syn::Block) -> bool {
    let Some((at, _)) = movement_arm(
        function,
        "QuantityOperation::Reverse { original_id, posting_id, }",
    ) else {
        return false;
    };
    let unique = |name, expected| only_local(&function.stmts, name, expected);
    let Some(legs) = unique("legs", "let legs = quantity_legs(request, state)?;") else {
        return false;
    };
    let Some(pack) = unique(
        "pack",
        "let pack = state.pack.as_ref().ok_or(QuantityError::Corrupt)?;",
    ) else {
        return false;
    };
    let Some(changes) = unique(
        "changes",
        "let mut changes = checked_changes(pack, &legs)?;",
    ) else {
        return false;
    };
    let settled = function.stmts.iter().enumerate().any(|(i,statement)| {
        i > at && matches!(statement, syn::Stmt::Expr(syn::Expr::ForLoop(iter), None) if same_expr(&iter.expr,"changes"))
    });
    let overwritten = function.stmts.iter().any(|statement| {
        matches!(statement, syn::Stmt::Expr(syn::Expr::Assign(assign), _) if same_expr(&assign.left, "changes"))
    });
    legs < changes && pack < changes && changes < at && settled && !overwritten
}

fn selected_legs_wired(function: &syn::Block) -> bool {
    let [
        reservation,
        pack,
        bounds,
        checked,
        ids,
        totals,
        scan,
        balanced,
        syn::Stmt::Expr(syn::Expr::Match(selection), None),
    ] = function.stmts.as_slice()
    else {
        return false;
    };
    let Some([_, _, _, _, net, update]) = for_body(scan, "&reservation.remaining") else {
        return false;
    };
    same_stmt(reservation, "let reservation = open_reservation(state)?;")
        && same_stmt(
            pack,
            "let pack = state.pack.as_ref().ok_or(QuantityError::Corrupt)?;",
        )
        && same_stmt(
            bounds,
            "if reservation.remaining.is_empty() || reservation.remaining.len() > reservation.legs.len() { return Err(QuantityError::Corrupt); }",
        )
        && same_stmt(checked, "checked_changes(pack, &reservation.legs)?;")
        && same_stmt(ids, "let mut remaining_ids = BTreeSet::new();")
        && same_stmt(totals, "let mut remaining_totals = BTreeMap::new();")
        && same_stmt(
            net,
            "let net = remaining_totals.entry((&leg.unit_id, &leg.layer)).or_insert(norn_ir::ExactSum::ZERO);",
        )
        && same_stmt(
            update,
            "*net = net.add(value).ok_or(QuantityError::Overflow)?;",
        )
        && same_stmt(
            balanced,
            "if remaining_totals.values().any(|net| !net.is_zero()) { return Err(QuantityError::Corrupt); }",
        )
        && same_expr(&selection.expr, "resolution")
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
    if body(&source, "checked_ledger_units").is_some()
        || !body(&source, "checked_changes").is_some_and(checked_changes_wired)
        || !planner.is_some_and(checked_changes_plan_wired)
        || !body(&source, "selected_legs").is_some_and(selected_legs_wired)
    {
        fail(
            findings,
            "quantity checked changes",
            "checked_changes must validate pack units via checked_ledger_units, propagate amount_core::add_residual results and wrong-partition/overflow refusals, reject nonzero residuals, and gate both prepare_quantity and selected_legs",
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{
        checked_changes_plan_wired, checked_changes_wired, reversal_plan_wired, reversal_wired,
        selected_legs_wired, wired,
    };
    use crate::assurance::mediation::wiring::parsed;

    fn checked_changes_accepted(source: &str) -> bool {
        let file = parsed(source);
        super::body(&file, "checked_ledger_units").is_none()
            && super::body(&file, "checked_changes").is_some_and(checked_changes_wired)
            && super::body(&file, "prepare_quantity").is_some_and(checked_changes_plan_wired)
            && super::body(&file, "selected_legs").is_some_and(selected_legs_wired)
    }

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

    #[test]
    fn production_checked_changes_validates_units_and_residuals() {
        let source = include_str!("../../../../../../crates/norn-kernel/src/quantity.rs");
        assert!(checked_changes_accepted(source));
        let spaced = source.replacen(
            "amount_core::add_residual",
            "amount_core :: add_residual",
            1,
        );
        assert_ne!(source, spaced);
        assert!(checked_changes_accepted(&spaced));
        for (from, to) in [
            (
                "let units = checked_ledger_units(pack).ok_or(QuantityError::Corrupt)?;",
                "let units = BTreeMap::new();",
            ),
            (
                "let units = checked_ledger_units(pack).ok_or(QuantityError::Corrupt)?;",
                "let units = checked_ledger_units(pack).unwrap_or_default();",
            ),
            (
                "let units = checked_ledger_units(pack).ok_or(QuantityError::Corrupt)?;",
                "let units = checked_ledger_units(pack).ok_or(QuantityError::Corrupt)?; let units = BTreeMap::new();",
            ),
            (
                "let unit = units\n            .get(leg.unit_id.as_str())\n            .ok_or(QuantityError::Corrupt)?;",
                "let unit = pack.units.first().ok_or(QuantityError::Corrupt)?;",
            ),
            (
                "net = match amount_core::add_residual(&bucket, &observed, net, amount) {",
                "let _ = match amount_core::add_residual(&bucket, &observed, net, amount) {",
            ),
            (
                "Residual::Added(next) => next,",
                "Residual::Added(_) => net,",
            ),
            (
                "Residual::WrongPartition => return Err(QuantityError::Corrupt),",
                "Residual::WrongPartition => net,",
            ),
            (
                "Residual::Overflow => return Err(QuantityError::Overflow),",
                "Residual::Overflow => net,",
            ),
            (
                "amount_core::add_residual(&bucket, &observed, net, amount)",
                "amount_core::add_residual(&bucket, &bucket, net, amount)",
            ),
            ("terms.pop_front()", "terms.pop_back()"),
            (
                "terms.push_front((observed, amount))",
                "terms.push_back((observed, amount))",
            ),
            (
                "Residual::Overflow => return Err(QuantityError::Overflow),\n            };",
                "Residual::Overflow => return Err(QuantityError::Overflow),\n            };\n            net = 0;",
            ),
            (
                "precision: leg.unit_precision,",
                "precision: unit.precision,",
            ),
            (
                "if net != 0 {\n            return Err(QuantityError::InvalidContract);\n        }",
                "",
            ),
            ("if net != 0 {", "if false {"),
            (
                "if net != 0 {",
                "return Ok(changes);\n        if net != 0 {",
            ),
            ("!net.is_zero()", "false"),
        ] {
            let changed = source.replacen(from, to, 1);
            assert_ne!(source, changed, "{from}");
            assert!(!checked_changes_accepted(&changed), "{from}");
        }
    }

    #[test]
    fn production_quantity_callers_cannot_bypass_checked_changes() {
        let source = include_str!("../../../../../../crates/norn-kernel/src/quantity.rs");
        assert!(checked_changes_accepted(source));
        let shadowed_helper = format!("{source}\nfn checked_ledger_units() {{}}");
        assert!(!checked_changes_accepted(&shadowed_helper));
        for (from, to) in [
            (
                "let mut changes = checked_changes(pack, &legs)?;",
                "let mut changes = BTreeMap::new();",
            ),
            (
                "let mut changes = checked_changes(pack, &legs)?;",
                "let mut changes = checked_changes(pack, &legs).unwrap_or_default();",
            ),
            (
                "let mut changes = checked_changes(pack, &legs)?;",
                "let mut changes = checked_changes(pack, &[])?;",
            ),
            (
                "let mut changes = checked_changes(pack, &legs)?;",
                "let mut changes = checked_changes(pack, &legs)?; let mut changes = BTreeMap::new();",
            ),
            (
                "let mut changes = checked_changes(pack, &legs)?;",
                "let mut changes = checked_changes(pack, &legs)?; changes = BTreeMap::new();",
            ),
            (
                "for (key, (net, _gross)) in changes {",
                "for (key, (net, _gross)) in BTreeMap::new() {",
            ),
            ("checked_changes(pack, &reservation.legs)?;", ""),
            (
                "checked_changes(pack, &reservation.legs)?;",
                "let _ = checked_changes(pack, &reservation.legs);",
            ),
            (
                "checked_changes(pack, &reservation.legs)?;",
                "if false { checked_changes(pack, &reservation.legs)?; }",
            ),
            (
                "checked_changes(pack, &reservation.legs)?;",
                "checked_changes(pack, &reservation.remaining)?;",
            ),
        ] {
            let changed = source.replacen(from, to, 1);
            assert_ne!(source, changed, "{from}");
            assert!(!checked_changes_accepted(&changed), "{from}");
        }
    }
}
