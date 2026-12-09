//! What a law governing a row an action writes reads in the post-state.
//!
//! The kernel evaluates every law of a written row over the post-state, so a
//! law's read of a property the same action writes on that row yields exactly
//! the value of that write's program: its label is the write program's label,
//! not the property's declared marking (which bounds only stored values the
//! action did not compute). A law whose every read is such a write and whose
//! body is a linear identity over the write programs (`a + (b - a) == b`)
//! holds on every post-state, so whether it holds depends on nothing.

use std::collections::BTreeMap;

use norn_core::Dec;
use norn_ir::v2::core::{BinOp, Block, CoreProgram, Literal, Op, ReadPath, UnOp};
use norn_ir::v2::idx::ValueId;
use norn_ir::v2::label::LabelSet;

/// One property an action writes on one binding: the label of the value it
/// stores and, when a single program writes it, that program.
pub struct Written {
    pub label: LabelSet,
    pub program: Option<CoreProgram>,
}

/// Every `(binding, property)` an action writes.
pub type Writes = BTreeMap<(String, String), Written>;

/// A value of the action's pre-state or input.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Atom {
    Read(ReadPath),
    Param(String),
}

/// `constant + Σ coefficient · atom`, exactly.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Linear {
    terms: BTreeMap<Atom, i128>,
    mantissa: i128,
    scale: u8,
}

impl Linear {
    fn atom(atom: Atom) -> Self {
        Self {
            terms: BTreeMap::from([(atom, 1)]),
            ..Self::default()
        }
    }

    fn constant(value: Dec) -> Self {
        Self {
            mantissa: value.mantissa(),
            scale: value.scale(),
            ..Self::default()
        }
    }

    /// `self + sign · other`, or `None` when a coefficient overflows.
    fn plus(mut self, other: &Self, sign: i128) -> Option<Self> {
        for (atom, coefficient) in &other.terms {
            let slot = self.terms.entry(atom.clone()).or_insert(0);
            *slot = slot.checked_add(coefficient.checked_mul(sign)?)?;
        }
        self.terms.retain(|_, coefficient| *coefficient != 0);
        let scale = self.scale.max(other.scale);
        let lhs = rescale(self.mantissa, self.scale, scale)?;
        let rhs = rescale(other.mantissa, other.scale, scale)?.checked_mul(sign)?;
        self.mantissa = lhs.checked_add(rhs)?;
        self.scale = scale;
        Some(self)
    }

    fn is_zero(&self) -> bool {
        self.terms.is_empty() && self.mantissa == 0
    }
}

fn rescale(mantissa: i128, from: u8, to: u8) -> Option<i128> {
    mantissa.checked_mul(10_i128.checked_pow(u32::from(to.checked_sub(from)?))?)
}

fn op_of(block: &Block, id: ValueId) -> Option<&Op> {
    block
        .lets
        .iter()
        .find(|binding| binding.id == id)
        .map(|binding| &binding.op)
}

/// The value `id` of `core`'s top-level block as a linear form, reading
/// through `read`; `None` outside `+`, `-`, negation, constants, inputs and
/// declassification.
fn linear(
    core: &CoreProgram,
    id: ValueId,
    allow_params: bool,
    read: &dyn Fn(&ReadPath) -> Option<Linear>,
) -> Option<Linear> {
    match op_of(&core.body, id)? {
        Op::Const {
            value: Literal::Int(value),
        } => Dec::new(i128::from(*value), 0).map(Linear::constant),
        Op::Const {
            value: Literal::Decimal(value),
        } => Dec::parse(value.as_str()).map(Linear::constant),
        Op::Param { param } if allow_params => Some(Linear::atom(Atom::Param(
            core.params.get(*param)?.name.clone(),
        ))),
        Op::Param { .. } => None,
        Op::Read { path } => read(path),
        Op::Declassify { value, .. } => linear(core, *value, allow_params, read),
        Op::Un {
            fun: UnOp::Neg,
            arg,
        } => Linear::default().plus(&linear(core, *arg, allow_params, read)?, -1),
        Op::Bin {
            fun: fun @ (BinOp::Add | BinOp::Sub),
            lhs,
            rhs,
        } => {
            let sign = if *fun == BinOp::Add { 1 } else { -1 };
            linear(core, *lhs, allow_params, read)?
                .plus(&linear(core, *rhs, allow_params, read)?, sign)
        }
        Op::Const { .. }
        | Op::Exists { .. }
        | Op::Un { .. }
        | Op::Bin { .. }
        | Op::Div { .. }
        | Op::DateAddMonths { .. }
        | Op::If { .. }
        | Op::Match { .. }
        | Op::Fold { .. }
        | Op::Unwrap { .. }
        | Op::Field { .. }
        | Op::ReadSetting { .. } => None,
    }
}

/// Whether every `Op` anywhere in `block` (including unreferenced `lets` and
/// nested blocks) reads only direct properties of `trigger` written in `writes`,
/// with no parameters, settings, or existence probes.
fn all_ops_written(block: &Block, trigger: &str, binding: &str, writes: &Writes) -> bool {
    for let_binding in &block.lets {
        match &let_binding.op {
            Op::Param { .. } | Op::Exists { .. } | Op::ReadSetting { .. } => return false,
            Op::Read { path } => {
                let key = (binding.to_owned(), path.property.as_str().to_owned());
                if path.alias != trigger || !path.hops.is_empty() || !writes.contains_key(&key) {
                    return false;
                }
            }
            Op::If { then_, else_, .. } => {
                if !all_ops_written(then_, trigger, binding, writes)
                    || !all_ops_written(else_, trigger, binding, writes)
                {
                    return false;
                }
            }
            Op::Match { arms, default, .. } => {
                if !arms
                    .iter()
                    .all(|arm| all_ops_written(&arm.body, trigger, binding, writes))
                    || !default
                        .as_ref()
                        .is_none_or(|body| all_ops_written(body, trigger, binding, writes))
                {
                    return false;
                }
            }
            Op::Fold { body, .. } => {
                if !all_ops_written(body, trigger, binding, writes) {
                    return false;
                }
            }
            Op::Const { .. }
            | Op::Un { .. }
            | Op::Bin { .. }
            | Op::Div { .. }
            | Op::DateAddMonths { .. }
            | Op::Unwrap { .. }
            | Op::Field { .. }
            | Op::Declassify { .. } => {}
        }
    }
    true
}

/// Whether `law`, evaluated on the row `binding` names, holds on every
/// post-state of an action writing `writes`: its result is a conjunction of
/// `==`, `<=` or `>=` comparisons whose sides are equal linear forms once
/// each read of the row is replaced by the program that writes it. A write
/// that traps never commits, so only the law itself must be total.
#[must_use]
pub fn holds(law: &CoreProgram, trigger: &str, binding: &str, writes: &Writes) -> bool {
    if !law.params.is_empty() || !all_ops_written(&law.body, trigger, binding, writes) {
        return false;
    }
    let read = |path: &ReadPath| {
        if path.alias != trigger || !path.hops.is_empty() {
            return None;
        }
        let key = (binding.to_owned(), path.property.as_str().to_owned());
        let program = writes.get(&key)?.program.as_ref()?;
        linear(program, program.body.result, true, &|inner: &ReadPath| {
            Some(Linear::atom(Atom::Read(inner.clone())))
        })
    };
    always(law, law.body.result, &read)
}

fn always(core: &CoreProgram, id: ValueId, read: &dyn Fn(&ReadPath) -> Option<Linear>) -> bool {
    match op_of(&core.body, id) {
        Some(Op::Const {
            value: Literal::Bool(true),
        }) => true,
        Some(Op::Bin {
            fun: BinOp::And,
            lhs,
            rhs,
        }) => always(core, *lhs, read) && always(core, *rhs, read),
        Some(Op::Bin {
            fun: BinOp::Eq | BinOp::Le | BinOp::Ge,
            lhs,
            rhs,
        }) => linear(core, *lhs, false, read)
            .zip(linear(core, *rhs, false, read))
            .and_then(|(lhs, rhs)| lhs.plus(&rhs, -1))
            .is_some_and(|difference| difference.is_zero()),
        _ => false,
    }
}
