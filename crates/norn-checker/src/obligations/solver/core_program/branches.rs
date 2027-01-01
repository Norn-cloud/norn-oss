use std::collections::BTreeMap;

use norn_ir::v2::core::{BinOp, Block, Let, Op, UnOp};
use norn_ir::v2::idx::ValueId;

use super::super::super::explicit::expr::Compare;
use super::domains::exact;
use super::{BoolExpr, LinearDag, LinearVal, Scope, lower_core_op_dag};

const MAX_PATHS: usize = 64;
const MAX_PATH_WORK: usize = 16_384;
const EXHAUSTED: &str = "conditional expression exceeds the linear path budget";

#[derive(Clone, Default)]
struct Path {
    guard: Option<usize>,
    values: BTreeMap<ValueId, LinearVal>,
}

impl Path {
    fn bind(&mut self, binding: &Let, value: LinearVal) -> Result<(), String> {
        if self.values.insert(binding.id, value).is_some() {
            return Err("shadowed linear expression binding".to_owned());
        }
        Ok(())
    }
}

struct Lowering<'a> {
    scope: &'a Scope,
    dag: &'a mut LinearDag,
    forks: usize,
    work: usize,
}

impl Lowering<'_> {
    fn charge(&mut self, amount: usize) -> Result<(), String> {
        self.work = self.work.checked_sub(amount).ok_or(EXHAUSTED)?;
        Ok(())
    }

    fn both(&mut self, prefix: Option<usize>, node: usize) -> usize {
        match prefix {
            None => node,
            Some(lhs) => self.dag.push(BoolExpr::Logic {
                conj: true,
                lhs,
                rhs: node,
            }),
        }
    }

    fn fork(
        &mut self,
        binding: &Let,
        (cond, then, otherwise): (ValueId, &Block, &Block),
        path: Path,
    ) -> Result<Vec<Path>, String> {
        self.forks = self.forks.checked_sub(1).ok_or(EXHAUSTED)?;
        self.charge(path.values.len())?;
        let Some(&LinearVal::Bool(test)) = path.values.get(&cond) else {
            return Err("expected a Boolean branch condition".to_owned());
        };
        let inverse = self.dag.push(BoolExpr::Not(test));
        let mut exits = Vec::new();
        for (arm, gate, mut entry) in [(then, test, path.clone()), (otherwise, inverse, path)] {
            entry.guard = Some(self.both(entry.guard, gate));
            for mut exit in self.block(arm, entry)? {
                let value = exit
                    .values
                    .get(&arm.result)
                    .ok_or("unbound conditional result")?
                    .clone();
                for local in &arm.lets {
                    exit.values.remove(&local.id);
                }
                exit.bind(binding, value)?;
                exits.push(exit);
            }
        }
        Ok(exits)
    }

    fn fork_minmax(
        &mut self,
        binding: &Let,
        fun: BinOp,
        lhs: ValueId,
        rhs: ValueId,
        path: Path,
    ) -> Result<Vec<Path>, String> {
        self.forks = self.forks.checked_sub(1).ok_or(EXHAUSTED)?;
        self.charge(path.values.len())?;
        let left = path
            .values
            .get(&lhs)
            .ok_or("unbound min/max lhs")?
            .clone();
        let right = path
            .values
            .get(&rhs)
            .ok_or("unbound min/max rhs")?
            .clone();
        let (diff, left_val, right_val) = match (&left, &right) {
            (LinearVal::Num(l), LinearVal::Num(r)) | (LinearVal::Date(l), LinearVal::Date(r)) => {
                (l.add_scaled(r, -1)?, left, right)
            }
            _ => return Err("min/max requires numeric or date operands".to_owned()),
        };
        let op = if matches!(fun, BinOp::Min) {
            Compare::Le
        } else {
            Compare::Ge
        };
        let test = self.dag.push(BoolExpr::NumCmp { op, diff });
        let inverse = self.dag.push(BoolExpr::Not(test));
        let mut first = path.clone();
        first.guard = Some(self.both(first.guard, test));
        first.bind(binding, left_val)?;
        let mut second = path;
        second.guard = Some(self.both(second.guard, inverse));
        second.bind(binding, right_val)?;
        Ok(vec![first, second])
    }

    fn fork_abs(&mut self, binding: &Let, arg: ValueId, path: Path) -> Result<Vec<Path>, String> {
        self.forks = self.forks.checked_sub(1).ok_or(EXHAUSTED)?;
        self.charge(path.values.len())?;
        let Some(LinearVal::Num(aff)) = path.values.get(&arg).cloned() else {
            return Err("abs requires a numeric operand".to_owned());
        };
        let negated = aff.scale(-1)?;
        let nonneg = self.dag.push(BoolExpr::NumCmp {
            op: Compare::Ge,
            diff: aff.clone(),
        });
        let negative = self.dag.push(BoolExpr::Not(nonneg));
        let mut first = path.clone();
        first.guard = Some(self.both(first.guard, nonneg));
        first.bind(binding, LinearVal::Num(aff))?;
        let mut second = path;
        second.guard = Some(self.both(second.guard, negative));
        second.bind(binding, LinearVal::Num(negated))?;
        Ok(vec![first, second])
    }

    fn block(&mut self, block: &Block, entry: Path) -> Result<Vec<Path>, String> {
        let mut paths = vec![entry];
        for binding in &block.lets {
            if !exact(&binding.ty, self.scope.scale) {
                return Err("unsupported or rounded binding in linear expression".to_owned());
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
                    next.extend(self.fork(binding, (*cond, then, otherwise), path)?);
                }
                paths = next;
            } else if let Op::Bin {
                fun: fun @ (BinOp::Min | BinOp::Max),
                lhs,
                rhs,
            } = &binding.op
            {
                let mut next = Vec::new();
                for path in paths {
                    next.extend(self.fork_minmax(binding, *fun, *lhs, *rhs, path)?);
                }
                paths = next;
            } else if let Op::Un {
                fun: UnOp::Abs,
                arg,
            } = &binding.op
            {
                let mut next = Vec::new();
                for path in paths {
                    next.extend(self.fork_abs(binding, *arg, path)?);
                }
                paths = next;
            } else {
                for path in &mut paths {
                    let value =
                        lower_core_op_dag(&binding.op, &path.values, self.dag, self.scope)?;
                    path.bind(binding, value)?;
                }
            }
        }
        Ok(paths)
    }
}

pub(super) fn lower(block: &Block, scope: &Scope, dag: &mut LinearDag) -> Result<usize, String> {
    let mut lowering = Lowering {
        scope,
        dag,
        forks: MAX_PATHS,
        work: MAX_PATH_WORK,
    };
    let mut root = None;
    for path in lowering.block(block, Path::default())? {
        let Some(&LinearVal::Bool(value)) = path.values.get(&block.result) else {
            return Err("a number where a Boolean was expected".to_owned());
        };
        let holds = match path.guard {
            None => value,
            Some(guard) => {
                let lhs = lowering.dag.push(BoolExpr::Not(guard));
                lowering.dag.push(BoolExpr::Logic {
                    conj: false,
                    lhs,
                    rhs: value,
                })
            }
        };
        root = Some(lowering.both(root, holds));
    }
    root.ok_or_else(|| "missing CoreProgram result binding".to_owned())
}
