//! Checked congruence closure over core-program values.
//!
//! Hash-consing in A-normal form: two bindings of one block share a class iff
//! they apply the same operator, at the same declared type, to operands of
//! the same classes (commutative operators compare their operands as a set).
//! That relation is exactly congruence, so equal classes evaluate to the same
//! value and trap at the same inputs.
//!
//! There are no rewrite rules. `x - x` is never `0`, `x + 0` never `x`, and
//! nothing distributes: on checked, range-refined scaled decimals each such
//! rewrite can remove a trap (`Overflow`, `OutOfRange`, `RoundingRequired`)
//! and so change which commits are refused. Classes never cross blocks: a
//! branch-local binding is never merged with a binding of another block, so
//! no trapping operation can be hoisted out of the branch that guards it.

use std::collections::BTreeMap;

use norn_ir::v2::core::{BinOp, Block, CoreProgram, Op, UnOp};
use norn_ir::v2::idx::{Idx, ValueId};

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Node {
    Param(u32),
    Const(String),
    Un(u8, u32),
    Bin(u8, u32, u32),
    Opaque(u32),
}

/// The congruence classes of every binding of one program.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CongruenceClosure {
    classes: BTreeMap<ValueId, u32>,
    table: BTreeMap<(u32, String, Node), u32>,
    blocks: u32,
}

impl CongruenceClosure {
    /// Close `program` under congruence.
    #[must_use]
    pub fn close(program: &CoreProgram) -> Self {
        let mut closure = Self::default();
        closure.block(&program.body);
        for table in program.tables.iter() {
            for arm in table.arms.iter() {
                if let Some(guard) = &arm.guard {
                    closure.block(guard);
                }
                closure.block(&arm.body);
            }
        }
        closure
    }

    /// Whether `left` and `right` are bound and congruent.
    #[must_use]
    pub fn congruent(&self, left: ValueId, right: ValueId) -> bool {
        matches!(
            (self.classes.get(&left), self.classes.get(&right)),
            (Some(a), Some(b)) if a == b
        )
    }

    /// The number of distinct classes.
    #[must_use]
    pub fn class_count(&self) -> usize {
        self.table.len()
    }

    fn block(&mut self, block: &Block) {
        let scope = self.blocks;
        self.blocks = self.blocks.saturating_add(1);
        for binding in &block.lets {
            let (ty, node) = match serde_json::to_string(&binding.ty) {
                Ok(ty) => (ty, self.node(binding.id, &binding.op)),
                Err(_error) => (String::new(), Node::Opaque(binding.id.raw())),
            };
            let fresh = u32::try_from(self.table.len()).unwrap_or(u32::MAX);
            let class = *self.table.entry((scope, ty, node)).or_insert(fresh);
            self.classes.insert(binding.id, class);
            self.nested(&binding.op);
        }
    }

    fn nested(&mut self, op: &Op) {
        match op {
            Op::If {
                then, otherwise, ..
            } => {
                self.block(then);
                self.block(otherwise);
            }
            Op::Fold { step, .. } => self.block(step),
            Op::Const { .. }
            | Op::Param { .. }
            | Op::Read { .. }
            | Op::Exists { .. }
            | Op::Un { .. }
            | Op::Bin { .. }
            | Op::Div { .. }
            | Op::DateAddMonths { .. }
            | Op::IntervalsOverlap { .. }
            | Op::StartsWith { .. }
            | Op::Take { .. }
            | Op::Tokens { .. }
            | Op::DaysBetween { .. }
            | Op::SecondsBetween { .. }
            | Op::AddDays { .. }
            | Op::AddSeconds { .. }
            | Op::ResolveLocalTimestamp { .. }
            | Op::ListConcat { .. }
            | Op::ScaledBinary { .. }
            | Op::Tally { .. }
            | Op::Match { .. }
            | Op::Unwrap { .. }
            | Op::Record { .. }
            | Op::List { .. }
            | Op::Field { .. }
            | Op::Declassify { .. }
            | Op::Endorse { .. }
            | Op::ReadSetting { .. } => {}
        }
    }

    fn class(&self, id: ValueId) -> Option<u32> {
        self.classes.get(&id).copied()
    }

    fn node(&self, id: ValueId, op: &Op) -> Node {
        let opaque = Node::Opaque(id.raw());
        match op {
            Op::Param { param } => Node::Param(param.raw()),
            Op::Const { value } => serde_json::to_string(value).map_or(opaque, Node::Const),
            Op::Un { fun, arg } => self
                .class(*arg)
                .map_or(opaque, |arg| Node::Un(un_code(*fun), arg)),
            Op::Bin { fun, lhs, rhs } => match (self.class(*lhs), self.class(*rhs)) {
                (Some(left), Some(right)) => {
                    let (code, commutative) = bin_code(*fun);
                    let (left, right) = if commutative && right < left {
                        (right, left)
                    } else {
                        (left, right)
                    };
                    Node::Bin(code, left, right)
                }
                (None, _) | (_, None) => opaque,
            },
            Op::Read { .. }
            | Op::Exists { .. }
            | Op::Div { .. }
            | Op::DateAddMonths { .. }
            | Op::IntervalsOverlap { .. }
            | Op::StartsWith { .. }
            | Op::Take { .. }
            | Op::Tokens { .. }
            | Op::DaysBetween { .. }
            | Op::SecondsBetween { .. }
            | Op::AddDays { .. }
            | Op::AddSeconds { .. }
            | Op::ResolveLocalTimestamp { .. }
            | Op::ListConcat { .. }
            | Op::ScaledBinary { .. }
            | Op::Tally { .. }
            | Op::If { .. }
            | Op::Match { .. }
            | Op::Fold { .. }
            | Op::Unwrap { .. }
            | Op::Record { .. }
            | Op::List { .. }
            | Op::Field { .. }
            | Op::Declassify { .. }
            | Op::Endorse { .. }
            | Op::ReadSetting { .. } => opaque,
        }
    }
}

const fn un_code(fun: UnOp) -> u8 {
    match fun {
        UnOp::Not => 0,
        UnOp::Neg => 1,
        UnOp::Abs => 2,
        UnOp::IsSome => 3,
        UnOp::Len => 4,
        UnOp::Trim => 5,
    }
}

/// A stable code per operator and whether swapping its operands keeps both
/// its value and its traps.
const fn bin_code(fun: BinOp) -> (u8, bool) {
    match fun {
        BinOp::Add => (0, true),
        BinOp::Sub => (1, false),
        BinOp::Mul => (2, true),
        BinOp::Min => (3, true),
        BinOp::Max => (4, true),
        BinOp::Eq => (5, true),
        BinOp::Ne => (6, true),
        BinOp::Lt => (7, false),
        BinOp::Le => (8, false),
        BinOp::Gt => (9, false),
        BinOp::Ge => (10, false),
        BinOp::And => (11, true),
        BinOp::Or => (12, true),
        BinOp::TryMul => (13, true),
        BinOp::NearestQuotients => (14, false),
    }
}
