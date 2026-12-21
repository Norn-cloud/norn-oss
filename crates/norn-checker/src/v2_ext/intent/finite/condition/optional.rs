use norn_ir::v2::core::{BinOp, Let, Literal, Op, UnOp};
use norn_ir::v2::idx::ValueId;
use norn_ir::v2::ty::CoreType;

use super::{Formula, Result, Scope, exact_type};

#[derive(Clone, Copy)]
pub(super) enum Operand {
    Scalar(ValueId),
    Presence(ValueId),
    AlwaysPresent,
    Optional { present: ValueId, payload: ValueId },
}

impl Operand {
    pub(super) fn scalar(self) -> Result<ValueId> {
        let Self::Scalar(id) = self else {
            return Err("unsupported use of an optional value".into());
        };
        Ok(id)
    }
}

fn lookup(mapped: &Scope<'_>, key: ValueId) -> Result<Operand> {
    mapped
        .get(&key)
        .map(|(value, _)| *value)
        .ok_or_else(|| "unbound optional operand".into())
}

impl Formula {
    pub(super) fn option_op(
        &mut self,
        term: &Let,
        mapped: &Scope<'_>,
        local: &mut Vec<Let>,
    ) -> Result<Option<Operand>> {
        if let CoreType::Option { inner } = &term.ty {
            if !matches!(
                &term.op,
                Op::Const {
                    value: Literal::None
                }
            ) || !exact_type(inner)
            {
                return Err("unsupported optional expression in writer condition".into());
            }
            let present = self.bind_local(
                local,
                CoreType::Bool,
                Op::Const {
                    value: Literal::Bool(false),
                },
            )?;
            let value = self.parameter(inner)?;
            let payload = self.bind_local(local, (**inner).clone(), value)?;
            return Ok(Some(Operand::Optional { present, payload }));
        }
        let result = if let Op::Un {
            fun: UnOp::IsSome,
            arg,
        } = &term.op
        {
            match lookup(mapped, *arg)? {
                Operand::Optional { present, .. } | Operand::Presence(present) => present,
                Operand::AlwaysPresent => self.bind_local(
                    local,
                    CoreType::Bool,
                    Op::Const {
                        value: Literal::Bool(true),
                    },
                )?,
                Operand::Scalar(_) => return Err("expected optional presence operand".into()),
            }
        } else if let Op::Unwrap { value } = &term.op {
            let Some((Operand::Optional { payload, .. }, CoreType::Option { inner })) =
                mapped.get(value)
            else {
                return Err("expected optional unwrap operand".into());
            };
            if **inner != term.ty {
                return Err("implicit conversion on optional unwrap".into());
            }
            *payload
        } else if let Op::Bin { fun, lhs, rhs } = &term.op
            && matches!(fun, BinOp::Eq | BinOp::Ne)
            && let (
                Operand::Optional {
                    present: a,
                    payload: x,
                },
                Operand::Optional {
                    present: b,
                    payload: y,
                },
            ) = (lookup(mapped, *lhs)?, lookup(mapped, *rhs)?)
        {
            let mut bind = |op| self.bind_local(local, CoreType::Bool, op);
            let same = bind(Op::Bin {
                fun: BinOp::Eq,
                lhs: a,
                rhs: b,
            })?;
            let absent = bind(Op::Un {
                fun: UnOp::Not,
                arg: a,
            })?;
            let equal = bind(Op::Bin {
                fun: BinOp::Eq,
                lhs: x,
                rhs: y,
            })?;
            let matches = bind(Op::Bin {
                fun: BinOp::Or,
                lhs: absent,
                rhs: equal,
            })?;
            let both = bind(Op::Bin {
                fun: BinOp::And,
                lhs: same,
                rhs: matches,
            })?;
            if *fun == BinOp::Ne {
                bind(Op::Un {
                    fun: UnOp::Not,
                    arg: both,
                })?
            } else {
                both
            }
        } else {
            return Ok(None);
        };
        Ok(Some(Operand::Scalar(result)))
    }
}
