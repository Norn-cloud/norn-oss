use norn_core::fuel::V2_RULE_FUEL;
use norn_ir::v2::core::{BinOp, Block, Op, RulePayloadV3};
use norn_ir::v2::idx::ValueId;

use super::{
    BTreeMap, BTreeSet, CoreType, FUEL_ERROR, MAX_RULES, Program, Result, TurnFuel, Value, at,
};
use crate::v2_ext::{ProgramFacts, decode, env};

const MAX_TERMS: usize = 192;

#[derive(Default)]
pub(super) struct Sources {
    origins: Vec<(usize, bool)>,
}

impl Sources {
    pub(super) fn collect(
        &mut self,
        originals: &[Value],
        fuel: &mut TurnFuel,
        eligible: impl Fn(&RulePayloadV3) -> Option<Program>,
    ) -> Result<Vec<Program>> {
        let mut guards = Vec::new();
        let mut remaining = MAX_RULES;
        for (i, entry) in originals.iter().take(MAX_RULES).enumerate() {
            if guards.len() >= MAX_RULES {
                break;
            }
            fuel.charge(1).map_err(|_err| FUEL_ERROR)?;
            let Ok(rule) = decode(at(entry, "/rule")) else {
                continue;
            };
            let mut terms = 0_usize;
            crate::v2_ext::each_op(&rule.program, &mut |_| terms = terms.saturating_add(1));
            let work = u64::try_from(terms).map_err(|_err| FUEL_ERROR)?;
            fuel.charge(work).map_err(|_err| FUEL_ERROR)?;
            if terms > MAX_TERMS {
                continue;
            }
            if let Some(whole) = eligible(&rule) {
                guards.push(whole);
                self.origins.push((i, false));
                continue;
            }
            if remaining == 0 {
                continue;
            }
            fuel.charge(work).map_err(|_err| FUEL_ERROR)?;
            for output in disjuncts(&rule).into_iter().take(remaining) {
                remaining = remaining.saturating_sub(1);
                if guards.len() >= MAX_RULES {
                    break;
                }
                fuel.charge(work).map_err(|_err| FUEL_ERROR)?;
                if let Some(block) = slice(&rule.program.body, output) {
                    let mut part = rule.clone();
                    part.program.body = block;
                    if let Some(guard) = eligible(&part) {
                        guards.push(guard);
                        self.origins.push((i, true));
                    }
                }
            }
        }
        Ok(guards)
    }

    pub(super) fn counts(&self, total: usize, kept: &[(usize, &Program)]) -> (usize, usize) {
        let covered: BTreeMap<_, _> = kept
            .iter()
            .filter_map(|(i, _)| self.origins.get(*i).copied())
            .collect();
        (
            total.saturating_sub(covered.len()),
            covered.values().filter(|v| **v).count(),
        )
    }
}

fn disjuncts(rule: &RulePayloadV3) -> Vec<ValueId> {
    let body = &rule.program.body;
    if rule.output != CoreType::Bool
        || body.lets.len() > MAX_TERMS
        || !rule.program.tables.is_empty()
    {
        return Vec::new();
    }
    let joins: BTreeMap<_, _> = body
        .lets
        .iter()
        .filter_map(|term| {
            if let Op::Bin {
                fun: BinOp::Or,
                lhs,
                rhs,
            } = &term.op
            {
                Some((term.id, [*lhs, *rhs]))
            } else {
                None
            }
        })
        .collect();
    if !joins.contains_key(&body.result) {
        return Vec::new();
    }
    let mut context = env(&rule.slice);
    context.budget = V2_RULE_FUEL;
    if !ProgramFacts::admit_rule(rule, &context).is_ok_and(|facts| facts.total()) {
        return Vec::new();
    }
    let mut stack = vec![body.result];
    let mut seen = BTreeSet::new();
    let mut terms = Vec::new();
    while let Some(id) = stack.pop() {
        if !seen.insert(id) {
            continue;
        }
        if let Some(pair) = joins.get(&id) {
            stack.extend(pair.iter().rev().copied());
        } else {
            terms.push(id);
        }
    }
    terms
}

fn slice(body: &Block, result: ValueId) -> Option<Block> {
    let mut live = BTreeSet::from([result]);
    let mut lets = Vec::new();
    for term in body.lets.iter().rev() {
        if !live.remove(&term.id) {
            continue;
        }
        if let Op::Bin { lhs, rhs, .. } = &term.op {
            live.extend([*lhs, *rhs]);
        } else if let Op::Un { arg, .. } = &term.op {
            live.insert(*arg);
        } else if !matches!(
            &term.op,
            Op::Read { .. } | Op::Param { .. } | Op::Const { .. }
        ) {
            return None;
        }
        lets.push(term.clone());
    }
    if !live.is_empty() {
        return None;
    }
    lets.reverse();
    Some(Block { lets, result })
}
