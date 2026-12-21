use std::collections::BTreeMap;

use norn_core::TurnFuel;
use norn_ir::v2::core::{Block, Let, Op};
use norn_ir::v2::idx::ValueId;
use norn_ir::v2::ty::CoreType;

use super::{BoolExpr, LinearDag, LinearVal, ParamDomain, lower_core_op_dag};

const MAX_PATHS: usize = 64;
const PATH_WORK: usize = 16_384;
const EXHAUSTED: &str = "conditional expression exceeds the linear path budget";

#[derive(Clone, Default)]
struct Path {
    guard: Option<usize>,
    values: BTreeMap<ValueId, LinearVal>,
}

struct Lowering<'a, 'p> {
    domains: &'a [ParamDomain],
    dag: &'a mut LinearDag<'p>,
    fuel: &'a mut TurnFuel,
    scale: u8,
    factor: i128,
    forks: usize,
    work: usize,
}

impl Lowering<'_, '_> {
    fn charge(&mut self, amount: usize) -> Result<(), String> {
        self.work = self.work.checked_sub(amount).ok_or(EXHAUSTED)?;
        super::super::debit(self.fuel, amount)
    }

    fn extend(&mut self, prefix: Option<usize>, node: usize) -> usize {
        match prefix {
            None => node,
            Some(lhs) => self.dag.push(BoolExpr::Logic {
                conj: true,
                lhs,
                rhs: node,
            }),
        }
    }

    fn block(&mut self, block: &Block, entry: Path) -> Result<Vec<Path>, String> {
        let mut paths = vec![entry];
        for binding in &block.lets {
            if !exact(&binding.ty, self.scale) {
                return Err(
                    "unsupported, rounded or over-precision binding in linear expression"
                        .to_owned(),
                );
            }
            self.charge(paths.len())?;
            if let Op::If {
                cond,
                then,
                otherwise,
            } = &binding.op
            {
                let mut next = Vec::new();
                for path in paths {
                    self.forks = self.forks.checked_sub(1).ok_or(EXHAUSTED)?;
                    self.charge(path.values.len())?;
                    let Some(&LinearVal::Bool(test)) = path.values.get(cond) else {
                        return Err("expected a Boolean branch condition".to_owned());
                    };
                    let inverse = self.dag.push(BoolExpr::Not(test));
                    for (arm, gate, mut fork) in
                        [(then, test, path.clone()), (otherwise, inverse, path)]
                    {
                        fork.guard = Some(self.extend(fork.guard, gate));
                        for mut exit in self.block(arm, fork)? {
                            let out = exit
                                .values
                                .get(&arm.result)
                                .ok_or("unbound conditional result")?
                                .clone();
                            for local in &arm.lets {
                                exit.values.remove(&local.id);
                            }
                            exit.bind(binding, out)?;
                            next.push(exit);
                        }
                    }
                }
                paths = next;
            } else {
                for path in &mut paths {
                    let val = lower_core_op_dag(
                        &binding.op,
                        self.domains,
                        &path.values,
                        self.dag,
                        self.scale,
                        self.factor,
                    )?;
                    path.bind(binding, val)?;
                }
            }
        }
        Ok(paths)
    }
}

impl Path {
    fn bind(&mut self, binding: &Let, val: LinearVal) -> Result<(), String> {
        if self.values.insert(binding.id, val).is_some() {
            return Err("shadowed linear expression binding".into());
        }
        Ok(())
    }
}

fn exact(ty: &CoreType, scale: u8) -> bool {
    matches!(
        ty,
        CoreType::Bool
            | CoreType::Int(_)
            | CoreType::Date
            | CoreType::Text { .. }
            | CoreType::Enum { .. }
            | CoreType::Currency
    ) || ty
        .decimal_parts()
        .is_some_and(|(dec, _)| dec.scale <= scale && dec.rounding.is_none())
}

pub(super) fn lower(
    block: &Block,
    domains: &[ParamDomain],
    dag: &mut LinearDag<'_>,
    scale: u8,
    factor: i128,
    fuel: &mut TurnFuel,
) -> Result<usize, String> {
    let mut lowering = Lowering {
        domains,
        dag,
        fuel,
        scale,
        factor,
        forks: MAX_PATHS - 1,
        work: PATH_WORK,
    };
    let mut root = None;
    for path in lowering.block(block, Path::default())? {
        let Some(&LinearVal::Bool(value)) = path.values.get(&block.result) else {
            return Err("expected a Boolean expression result".to_owned());
        };
        let implication = if let Some(guard) = path.guard {
            let lhs = lowering.dag.push(BoolExpr::Not(guard));
            lowering.dag.push(BoolExpr::Logic {
                conj: false,
                lhs,
                rhs: value,
            })
        } else {
            value
        };
        root = Some(lowering.extend(root, implication));
    }
    root.ok_or_else(|| "no paths through conditional expression".to_owned())
}
