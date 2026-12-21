use norn_core::fuel::V2_RULE_FUEL;
use norn_ir::v2::core::RulePayloadV3;

use super::{BTreeMap, CoreType, FUEL_ERROR, MAX_RULES, Program, Result, TurnFuel, Value, at};
use crate::v2_ext::{ProgramFacts, decode, env};

use super::super::super::program::disjunction::{MAX_TERMS, leaves, slice};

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
            if rule.output != CoreType::Bool {
                continue;
            }
            let terms = leaves(&rule.program);
            let mut context = env(&rule.slice);
            context.budget = V2_RULE_FUEL;
            if terms.is_empty()
                || !ProgramFacts::admit_rule(&rule, &context).is_ok_and(|facts| facts.total())
            {
                continue;
            }
            for output in terms.into_iter().take(remaining) {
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
