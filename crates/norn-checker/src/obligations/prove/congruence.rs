use std::collections::{BTreeMap, BTreeSet};

use norn_ir::Rounding;
use norn_ir::v2::core::{BinOp, Block, CoreProgram, Literal, Op, UnOp};
use norn_ir::v2::idx::{Idx, ValueId};
use norn_ir::v2::ty::{CoreType, DecimalTy};

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct DecimalKey {
    scale: u8,
    lo: String,
    hi: String,
    rounding: u8,
}

impl DecimalKey {
    fn of(d: &DecimalTy) -> Self {
        Self {
            scale: d.scale,
            lo: d.lo.0.clone(),
            hi: d.hi.0.clone(),
            rounding: match d.rounding {
                None => 0,
                Some(Rounding::Refuse) => 1,
                Some(Rounding::TowardZero) => 2,
                Some(Rounding::HalfEven) => 3,
                Some(Rounding::HalfAwayFromZero) => 4,
                Some(Rounding::Floor) => 5,
            },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum TypeKey {
    Bool,
    Int(i64, i64),
    Decimal(DecimalKey),
    Quantity(DecimalKey, norn_ir::UnitSystem, String),
    Currency,
    Text(u32),
    Enum(BTreeSet<String>),
    Instant,
    Date,
    Duration,
    Option(Box<Self>),
    List(Box<Self>, u32),
    Record(BTreeMap<String, Self>),
    JsonExt,
}

impl TypeKey {
    fn of(ty: &CoreType) -> Self {
        match ty {
            CoreType::Bool => Self::Bool,
            CoreType::Int(r) => Self::Int(r.lo, r.hi),
            CoreType::Decimal(d) => Self::Decimal(DecimalKey::of(d)),
            CoreType::Quantity(q) => Self::Quantity(
                DecimalKey::of(&q.amount),
                q.unit.system,
                q.unit.code.clone(),
            ),
            CoreType::Currency => Self::Currency,
            CoreType::Text { max_bytes } => Self::Text(*max_bytes),
            CoreType::Enum { values } => Self::Enum(values.clone()),
            CoreType::Instant => Self::Instant,
            CoreType::Date => Self::Date,
            CoreType::Duration => Self::Duration,
            CoreType::Option { inner } => Self::Option(Box::new(Self::of(inner))),
            CoreType::List { elem, max_len } => Self::List(Box::new(Self::of(elem)), *max_len),
            CoreType::Record { members } => Self::Record(
                members
                    .iter()
                    .map(|(k, v)| (k.clone(), Self::of(v)))
                    .collect(),
            ),
            CoreType::JsonExt => Self::JsonExt,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum LiteralKey {
    Bool(bool),
    Int(i64),
    Decimal(String),
    Text(String),
    Enum(String),
    Date(String),
    None,
}

impl LiteralKey {
    fn of(lit: &Literal) -> Self {
        match lit {
            Literal::Bool(b) => Self::Bool(*b),
            Literal::Int(v) => Self::Int(*v),
            Literal::Decimal(d) => Self::Decimal(d.0.clone()),
            Literal::Text(s) => Self::Text(s.clone()),
            Literal::Enum(s) => Self::Enum(s.clone()),
            Literal::Date(s) => Self::Date(s.clone()),
            Literal::None => Self::None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Node {
    Param(u32),
    Const(LiteralKey),
    Un(u8, u32),
    Bin(u8, u32, u32),
    Opaque(u32),
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CongruenceClosure {
    classes: BTreeMap<ValueId, u32>,
    types: BTreeMap<TypeKey, u32>,
    table: BTreeMap<(u32, u32, Node), u32>,
    blocks: u32,
}

impl CongruenceClosure {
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

    #[must_use]
    pub fn congruent(&self, left: ValueId, right: ValueId) -> bool {
        matches!(
            (self.classes.get(&left), self.classes.get(&right)),
            (Some(a), Some(b)) if a == b
        )
    }

    #[must_use]
    pub fn class_count(&self) -> usize {
        self.table.len()
    }

    fn intern_type(&mut self, ty: &CoreType) -> u32 {
        let key = TypeKey::of(ty);
        let fresh = u32::try_from(self.types.len()).unwrap_or(u32::MAX);
        *self.types.entry(key).or_insert(fresh)
    }

    fn block(&mut self, block: &Block) {
        let scope = self.blocks;
        self.blocks = self.blocks.saturating_add(1);
        for binding in &block.lets {
            let ty_id = self.intern_type(&binding.ty);
            let node = self.node(binding.id, &binding.op);
            let fresh = u32::try_from(self.table.len()).unwrap_or(u32::MAX);
            let class = *self.table.entry((scope, ty_id, node)).or_insert(fresh);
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
            Op::Fold { step, .. } | Op::AgreeBy { step, .. } => self.block(step),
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
            | Op::ListQuery { .. }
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
            Op::Const { value } => Node::Const(LiteralKey::of(value)),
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
            | Op::ListQuery { .. }
            | Op::If { .. }
            | Op::Match { .. }
            | Op::Fold { .. }
            | Op::AgreeBy { .. }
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
