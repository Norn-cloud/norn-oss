//! Flat dense-slot compiled representation of an admitted [`CoreProgram`].
//!
//! Built once during [`crate::admit_core`] so evaluation executes over dense
//! `0..num_slots` array indices, inlined fuel costs and elision flags,
//! pre-parsed numeric/date constants, pre-parsed decimal type and pattern
//! bounds, and direct/binary-search dispatch for unguarded scalar match tables.

mod dispatch;

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::Rounding;
use norn_ir::v2::core::{
    BinOp, Block, CoreProgram, DateOverflowMode, Let, Op, ReadPath, ScaledOp, TallyMeasure, UnOp,
};
use norn_ir::v2::idx::{Idx, TableId, ValueId};
use norn_ir::v2::matching::{HitPolicyV3, MatchTable};
use norn_ir::v2::row::RowComparison;
use norn_ir::v2::ty::CoreType;

use crate::abs::{self, Abs};
use crate::check::{CheckError, ErrorCode};
use crate::ops;
use crate::pat::CompiledPat;
use crate::value::Value;

pub(crate) use dispatch::{CompiledArm, CompiledTable, ScalarDispatch};
use dispatch::{block_uses_slot, build_scalar_dispatch};

/// Pre-parsed runtime conformance schema for a [`CoreType`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum CompiledType {
    Bool,
    Int {
        lo: i64,
        hi: i64,
    },
    Dec {
        scale: u8,
        lo: i128,
        hi: i128,
        rounding: Rounding,
    },
    Currency,
    Text {
        byte_cap: u64,
    },
    Enum(BTreeSet<String>),
    Instant,
    Date,
    Duration,
    Option(Box<CompiledType>),
    List {
        elem: Box<CompiledType>,
        item_cap: u32,
    },
    Record(BTreeMap<String, CompiledType>),
    JsonExt,
}

impl CompiledType {
    /// Compile `ty`, pre-parsing decimal bounds and effective limits once.
    pub(crate) fn of(ty: &CoreType) -> Result<Self, String> {
        if let Some((dec, _)) = abs::dec_target(ty) {
            let (lo, hi) = abs::dec_bounds(dec)?;
            return Ok(Self::Dec {
                scale: dec.scale,
                lo,
                hi,
                rounding: Rounding::effective(dec.rounding),
            });
        }
        let limits = norn_ir::ValueLimits::DEFAULT;
        Ok(match ty {
            CoreType::Bool => Self::Bool,
            CoreType::Int(range) => Self::Int {
                lo: range.lo,
                hi: range.hi,
            },
            CoreType::Currency => Self::Currency,
            CoreType::Text { max_bytes } => Self::Text {
                byte_cap: limits.effective_string_byte_bound(Some(*max_bytes)),
            },
            CoreType::Enum { values } => Self::Enum(values.clone()),
            CoreType::Instant => Self::Instant,
            CoreType::Date => Self::Date,
            CoreType::Duration => Self::Duration,
            CoreType::Option { inner } => Self::Option(Box::new(Self::of(inner)?)),
            CoreType::List { elem, max_len } => Self::List {
                elem: Box::new(Self::of(elem)?),
                item_cap: limits.effective_collection_max_items(Some(*max_len)),
            },
            CoreType::Record { members } => Self::Record(
                members
                    .iter()
                    .map(|(name, member)| Ok((name.clone(), Self::of(member)?)))
                    .collect::<Result<_, String>>()?,
            ),
            CoreType::JsonExt => Self::JsonExt,
            CoreType::Decimal(_) | CoreType::Quantity(_) => {
                return Err("decimal handled above".into());
            }
        })
    }

    pub(crate) const fn is_int(&self) -> bool {
        matches!(self, Self::Int { .. })
    }
}

/// Pre-compiled tally filter referencing a dense slot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CompiledTallyFilter {
    pub(crate) field: String,
    pub(crate) cmp: RowComparison,
    pub(crate) rhs: usize,
}

/// Pre-compiled tally measure referencing dense slots.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum CompiledTallyMeasure {
    Count,
    SumCompare {
        field: Option<String>,
        cmp: RowComparison,
        rhs: usize,
    },
}

/// Pre-compiled operation referencing dense slot indices.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum CompiledOp {
    Const(Value),
    Param(usize),
    Read {
        path: ReadPath,
        optional: bool,
    },
    Exists {
        path: ReadPath,
    },
    Un {
        fun: UnOp,
        arg: usize,
    },
    Bin {
        fun: BinOp,
        lhs: usize,
        rhs: usize,
    },
    Div {
        num: usize,
        den: usize,
        rounding: Rounding,
        scale: u8,
    },
    ScaledBinary {
        fun: ScaledOp,
        lhs: usize,
        rhs: usize,
        scale: u8,
        rounding: Rounding,
    },
    StartsWith {
        text: usize,
        prefix: usize,
    },
    Take {
        text: usize,
        count: u32,
    },
    DateAddMonths {
        date: usize,
        months: usize,
        mode: DateOverflowMode,
    },
    IntervalsOverlap {
        a_start: usize,
        a_end: usize,
        b_start: usize,
        b_end: usize,
    },
    DaysBetween {
        from: usize,
        to: usize,
    },
    SecondsBetween {
        from: usize,
        to: usize,
    },
    AddDays {
        date: usize,
        days: usize,
    },
    AddSeconds {
        instant: usize,
        seconds: usize,
    },
    ResolveLocalTimestamp {
        local: usize,
        zone: usize,
        policy: usize,
    },
    Record {
        fields: Vec<(String, usize)>,
    },
    List {
        items: Vec<usize>,
    },
    ListConcat {
        lhs: usize,
        rhs: usize,
    },
    Tokens {
        text: usize,
        max_count: u32,
        max_bytes: u32,
        item_cap: usize,
        byte_cap: u64,
    },
    Tally {
        list: usize,
        filter: Option<CompiledTallyFilter>,
        measure: CompiledTallyMeasure,
    },
    Field {
        record: usize,
        field: String,
    },
    If {
        cond: usize,
        then: Box<CompiledBlock>,
        otherwise: Box<CompiledBlock>,
    },
    Match {
        table: usize,
        scrutinees: Vec<usize>,
    },
    Fold {
        list: usize,
        init: usize,
        acc: usize,
        elem: usize,
        step: Box<CompiledBlock>,
        per_item: u64,
        step_reads_list: bool,
    },
    Unwrap {
        value: usize,
    },
    CopySlot {
        value: usize,
    },
    ReadSetting {
        key: String,
        as_of: Option<usize>,
        optional: bool,
    },
}

/// Whether a compiled binding requires a runtime `conform` pass on its output.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ConformCheck {
    Required,
    Skip,
}

/// One compiled let-binding with inlined fuel cost and elision metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CompiledLet {
    pub(crate) id: ValueId,
    pub(crate) slot: usize,
    pub(crate) fuel_cost: u64,
    pub(crate) proven_elidable: bool,
    pub(crate) conform: ConformCheck,
    pub(crate) ty: CompiledType,
    pub(crate) op: CompiledOp,
}

/// A compiled ANF block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CompiledBlock {
    pub(crate) lets: Vec<CompiledLet>,
    pub(crate) result: usize,
    /// True when `result` was bound inside `self.lets` and can be moved out
    /// on block exit without cloning.
    pub(crate) result_is_local: bool,
}

/// Flat dense-slot compiled program stored inside [`crate::AdmittedCore`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CompiledProgram {
    pub(crate) body: CompiledBlock,
    pub(crate) tables: Vec<CompiledTable>,
    pub(crate) num_slots: usize,
    pub(crate) has_reads: bool,
}

/// Compile an already-admitted [`CoreProgram`] into dense-slot form.
pub(crate) fn compile_program(
    program: &CoreProgram,
    costs: &BTreeMap<ValueId, u64>,
    elidable: &BTreeSet<ValueId>,
) -> Result<CompiledProgram, CheckError> {
    let mut compiler = Compiler {
        program,
        costs,
        elidable,
        slots: BTreeMap::new(),
        next_slot: 0,
        tables: vec![None; program.tables.len()],
        has_reads: false,
    };
    let body = compiler.block(&program.body)?;
    let tables = compiler
        .tables
        .into_iter()
        .map(|entry| {
            entry.unwrap_or(CompiledTable {
                collect: false,
                width: 1,
                columns: Vec::new(),
                arms: Vec::new(),
                fast_dispatch: None,
            })
        })
        .collect();
    Ok(CompiledProgram {
        body,
        tables,
        num_slots: compiler.next_slot,
        has_reads: compiler.has_reads,
    })
}

fn schema_err(at: Option<ValueId>, detail: impl Into<String>) -> CheckError {
    CheckError {
        at,
        code: ErrorCode::Schema,
        detail: detail.into(),
    }
}

struct Compiler<'a> {
    program: &'a CoreProgram,
    costs: &'a BTreeMap<ValueId, u64>,
    elidable: &'a BTreeSet<ValueId>,
    slots: BTreeMap<ValueId, usize>,
    next_slot: usize,
    tables: Vec<Option<CompiledTable>>,
    has_reads: bool,
}

impl Compiler<'_> {
    fn alloc_slot(&mut self, id: ValueId) -> usize {
        let slot = self.next_slot;
        self.next_slot = self.next_slot.saturating_add(1);
        self.slots.insert(id, slot);
        slot
    }

    fn slot_of(&self, at: Option<ValueId>, id: ValueId) -> Result<usize, CheckError> {
        self.slots.get(&id).copied().ok_or_else(|| CheckError {
            at,
            code: ErrorCode::Unbound,
            detail: format!("{id:?} is not in scope"),
        })
    }

    fn block(&mut self, block: &Block) -> Result<CompiledBlock, CheckError> {
        let first_local = self.next_slot;
        let mut lets = Vec::with_capacity(block.lets.len());
        for binding in &block.lets {
            lets.push(self.binding(binding)?);
        }
        let result = self.slot_of(None, block.result)?;
        let result_is_local = result >= first_local;
        Ok(CompiledBlock {
            lets,
            result,
            result_is_local,
        })
    }

    fn binding(&mut self, binding: &Let) -> Result<CompiledLet, CheckError> {
        let at = Some(binding.id);
        let ty = CompiledType::of(&binding.ty).map_err(|detail| schema_err(at, detail))?;
        let (op, skip_conform) = self.compile_op(binding, &ty)?;
        let slot = self.alloc_slot(binding.id);
        let fuel_cost = self.costs.get(&binding.id).copied().unwrap_or(u64::MAX);
        let proven_elidable = self.elidable.contains(&binding.id);
        let conform = if skip_conform {
            ConformCheck::Skip
        } else {
            ConformCheck::Required
        };
        Ok(CompiledLet {
            id: binding.id,
            slot,
            fuel_cost,
            proven_elidable,
            conform,
            ty,
            op,
        })
    }

    fn compile_op(
        &mut self,
        binding: &Let,
        ty: &CompiledType,
    ) -> Result<(CompiledOp, bool), CheckError> {
        let at = Some(binding.id);
        let get = |this: &Self, id: ValueId| this.slot_of(at, id);
        match &binding.op {
            Op::Const { value } => {
                let raw =
                    ops::literal_value(value).ok_or_else(|| schema_err(at, "invalid literal"))?;
                match abs::conform(raw.clone(), ty) {
                    Ok(conformed) => Ok((CompiledOp::Const(conformed), true)),
                    Err(_) => Ok((CompiledOp::Const(raw), false)),
                }
            }
            Op::Param { param } => {
                let index = usize::try_from(param.raw())
                    .map_err(|_overflow| schema_err(at, "param index overflow"))?;
                let same_ty = self
                    .program
                    .params
                    .get(*param)
                    .is_some_and(|declared| declared.ty == binding.ty);
                Ok((CompiledOp::Param(index), same_ty))
            }
            Op::Read { path } => {
                self.has_reads = true;
                Ok((
                    CompiledOp::Read {
                        path: path.clone(),
                        optional: matches!(ty, CompiledType::Option(_)),
                    },
                    true,
                ))
            }
            Op::Exists { path } => {
                self.has_reads = true;
                let plain_bool = matches!(ty, CompiledType::Bool);
                Ok((CompiledOp::Exists { path: path.clone() }, plain_bool))
            }
            Op::Un { .. }
            | Op::Bin { .. }
            | Op::Div { .. }
            | Op::ScaledBinary { .. }
            | Op::StartsWith { .. }
            | Op::Take { .. } => self.compile_scalar(binding),
            Op::DateAddMonths { .. }
            | Op::IntervalsOverlap { .. }
            | Op::DaysBetween { .. }
            | Op::SecondsBetween { .. }
            | Op::AddDays { .. }
            | Op::AddSeconds { .. }
            | Op::ResolveLocalTimestamp { .. } => self.compile_temporal(binding),
            Op::Record { .. }
            | Op::List { .. }
            | Op::ListConcat { .. }
            | Op::Tokens { .. }
            | Op::Tally { .. }
            | Op::Field { .. } => self.compile_aggregate(binding, ty),
            Op::If {
                cond,
                then,
                otherwise,
            } => Ok((
                CompiledOp::If {
                    cond: get(self, *cond)?,
                    then: Box::new(self.block(then)?),
                    otherwise: Box::new(self.block(otherwise)?),
                },
                false,
            )),
            Op::Match { table, scrutinees } => self.compile_match(at, *table, scrutinees),
            Op::Fold {
                list,
                init,
                acc,
                elem,
                step,
            } => self.compile_fold(binding, (*list, *init), (*acc, *elem), step),
            Op::Unwrap { value } => Ok((
                CompiledOp::Unwrap {
                    value: get(self, *value)?,
                },
                false,
            )),
            Op::Declassify { value, .. } | Op::Endorse { value, .. } => Ok((
                CompiledOp::CopySlot {
                    value: get(self, *value)?,
                },
                false,
            )),
            Op::ReadSetting { key, as_of } => {
                let as_of = as_of.map(|id| get(self, id)).transpose()?;
                Ok((
                    CompiledOp::ReadSetting {
                        key: key.clone(),
                        as_of,
                        optional: matches!(ty, CompiledType::Option(_)),
                    },
                    false,
                ))
            }
        }
    }

    fn compile_scalar(&self, binding: &Let) -> Result<(CompiledOp, bool), CheckError> {
        let at = Some(binding.id);
        let get = |id: ValueId| self.slot_of(at, id);
        let op = match &binding.op {
            Op::Un { fun, arg } => CompiledOp::Un {
                fun: *fun,
                arg: get(*arg)?,
            },
            Op::Bin { fun, lhs, rhs } => CompiledOp::Bin {
                fun: *fun,
                lhs: get(*lhs)?,
                rhs: get(*rhs)?,
            },
            Op::Div {
                num,
                den,
                rounding,
                scale,
            } => CompiledOp::Div {
                num: get(*num)?,
                den: get(*den)?,
                rounding: *rounding,
                scale: *scale,
            },
            Op::ScaledBinary {
                fun,
                lhs,
                rhs,
                scale,
                rounding,
            } => CompiledOp::ScaledBinary {
                fun: *fun,
                lhs: get(*lhs)?,
                rhs: get(*rhs)?,
                scale: *scale,
                rounding: *rounding,
            },
            Op::StartsWith { text, prefix } => CompiledOp::StartsWith {
                text: get(*text)?,
                prefix: get(*prefix)?,
            },
            Op::Take { text, count } => CompiledOp::Take {
                text: get(*text)?,
                count: *count,
            },
            Op::Const { .. }
            | Op::Param { .. }
            | Op::Read { .. }
            | Op::Exists { .. }
            | Op::DateAddMonths { .. }
            | Op::IntervalsOverlap { .. }
            | Op::DaysBetween { .. }
            | Op::SecondsBetween { .. }
            | Op::AddDays { .. }
            | Op::AddSeconds { .. }
            | Op::ResolveLocalTimestamp { .. }
            | Op::Record { .. }
            | Op::List { .. }
            | Op::ListConcat { .. }
            | Op::Tokens { .. }
            | Op::Tally { .. }
            | Op::Field { .. }
            | Op::If { .. }
            | Op::Match { .. }
            | Op::Fold { .. }
            | Op::Unwrap { .. }
            | Op::Declassify { .. }
            | Op::Endorse { .. }
            | Op::ReadSetting { .. } => return Err(schema_err(at, "non-scalar op")),
        };
        Ok((op, false))
    }

    fn compile_temporal(&self, binding: &Let) -> Result<(CompiledOp, bool), CheckError> {
        let at = Some(binding.id);
        let get = |id: ValueId| self.slot_of(at, id);
        let op = match &binding.op {
            Op::DateAddMonths { date, months, mode } => CompiledOp::DateAddMonths {
                date: get(*date)?,
                months: get(*months)?,
                mode: *mode,
            },
            Op::IntervalsOverlap {
                a_start,
                a_end,
                b_start,
                b_end,
            } => CompiledOp::IntervalsOverlap {
                a_start: get(*a_start)?,
                a_end: get(*a_end)?,
                b_start: get(*b_start)?,
                b_end: get(*b_end)?,
            },
            Op::DaysBetween { from, to } => CompiledOp::DaysBetween {
                from: get(*from)?,
                to: get(*to)?,
            },
            Op::SecondsBetween { from, to } => CompiledOp::SecondsBetween {
                from: get(*from)?,
                to: get(*to)?,
            },
            Op::AddDays { date, days } => CompiledOp::AddDays {
                date: get(*date)?,
                days: get(*days)?,
            },
            Op::AddSeconds { instant, seconds } => CompiledOp::AddSeconds {
                instant: get(*instant)?,
                seconds: get(*seconds)?,
            },
            Op::ResolveLocalTimestamp {
                local,
                zone,
                policy,
            } => CompiledOp::ResolveLocalTimestamp {
                local: get(*local)?,
                zone: get(*zone)?,
                policy: get(*policy)?,
            },
            Op::Const { .. }
            | Op::Param { .. }
            | Op::Read { .. }
            | Op::Exists { .. }
            | Op::Un { .. }
            | Op::Bin { .. }
            | Op::Div { .. }
            | Op::ScaledBinary { .. }
            | Op::StartsWith { .. }
            | Op::Take { .. }
            | Op::Record { .. }
            | Op::List { .. }
            | Op::ListConcat { .. }
            | Op::Tokens { .. }
            | Op::Tally { .. }
            | Op::Field { .. }
            | Op::If { .. }
            | Op::Match { .. }
            | Op::Fold { .. }
            | Op::Unwrap { .. }
            | Op::Declassify { .. }
            | Op::Endorse { .. }
            | Op::ReadSetting { .. } => return Err(schema_err(at, "non-temporal op")),
        };
        Ok((op, false))
    }

    fn compile_aggregate(
        &self,
        binding: &Let,
        ty: &CompiledType,
    ) -> Result<(CompiledOp, bool), CheckError> {
        let at = Some(binding.id);
        let get = |id: ValueId| self.slot_of(at, id);
        match &binding.op {
            Op::Record { fields } => {
                let compiled = fields
                    .iter()
                    .map(|(name, id)| Ok((name.clone(), get(*id)?)))
                    .collect::<Result<Vec<_>, CheckError>>()?;
                Ok((CompiledOp::Record { fields: compiled }, false))
            }
            Op::List { items } => {
                let compiled = items
                    .iter()
                    .map(|id| get(*id))
                    .collect::<Result<Vec<_>, CheckError>>()?;
                Ok((CompiledOp::List { items: compiled }, true))
            }
            Op::ListConcat { lhs, rhs } => Ok((
                CompiledOp::ListConcat {
                    lhs: get(*lhs)?,
                    rhs: get(*rhs)?,
                },
                true,
            )),
            Op::Tokens {
                text,
                max_count,
                max_bytes,
            } => self.compile_tokens(at, ty, *text, (*max_count, *max_bytes)),
            Op::Tally {
                list,
                filter,
                measure,
            } => self.compile_tally(at, *list, filter.as_ref(), measure),
            Op::Field { record, field } => Ok((
                CompiledOp::Field {
                    record: get(*record)?,
                    field: field.clone(),
                },
                false,
            )),
            Op::Const { .. }
            | Op::Param { .. }
            | Op::Read { .. }
            | Op::Exists { .. }
            | Op::Un { .. }
            | Op::Bin { .. }
            | Op::Div { .. }
            | Op::ScaledBinary { .. }
            | Op::StartsWith { .. }
            | Op::Take { .. }
            | Op::DateAddMonths { .. }
            | Op::IntervalsOverlap { .. }
            | Op::DaysBetween { .. }
            | Op::SecondsBetween { .. }
            | Op::AddDays { .. }
            | Op::AddSeconds { .. }
            | Op::ResolveLocalTimestamp { .. }
            | Op::If { .. }
            | Op::Match { .. }
            | Op::Fold { .. }
            | Op::Unwrap { .. }
            | Op::Declassify { .. }
            | Op::Endorse { .. }
            | Op::ReadSetting { .. } => Err(schema_err(at, "non-aggregate op")),
        }
    }

    fn compile_tokens(
        &self,
        at: Option<ValueId>,
        ty: &CompiledType,
        text: ValueId,
        (max_count, max_bytes): (u32, u32),
    ) -> Result<(CompiledOp, bool), CheckError> {
        let CompiledType::List { elem, item_cap } = ty else {
            return Err(schema_err(at, "tokens requires list type"));
        };
        let CompiledType::Text { byte_cap } = elem.as_ref() else {
            return Err(schema_err(at, "tokens requires text element type"));
        };
        let item_cap = usize::try_from(*item_cap)
            .map_err(|_overflow| schema_err(at, "tokens cap overflow"))?;
        Ok((
            CompiledOp::Tokens {
                text: self.slot_of(at, text)?,
                max_count,
                max_bytes,
                item_cap,
                byte_cap: *byte_cap,
            },
            false,
        ))
    }

    fn compile_tally(
        &self,
        at: Option<ValueId>,
        list: ValueId,
        filter: Option<&norn_ir::v2::core::TallyFilter>,
        measure: &TallyMeasure,
    ) -> Result<(CompiledOp, bool), CheckError> {
        let filter = match filter {
            Some(f) => Some(CompiledTallyFilter {
                field: f.field.clone(),
                cmp: f.cmp,
                rhs: self.slot_of(at, f.rhs)?,
            }),
            None => None,
        };
        let measure = match measure {
            TallyMeasure::Count {} => CompiledTallyMeasure::Count,
            TallyMeasure::SumCompare { field, cmp, rhs } => CompiledTallyMeasure::SumCompare {
                field: field.clone(),
                cmp: *cmp,
                rhs: self.slot_of(at, *rhs)?,
            },
        };
        Ok((
            CompiledOp::Tally {
                list: self.slot_of(at, list)?,
                filter,
                measure,
            },
            false,
        ))
    }

    fn compile_match(
        &mut self,
        at: Option<ValueId>,
        table_id: TableId,
        scrutinees: &[ValueId],
    ) -> Result<(CompiledOp, bool), CheckError> {
        let scrutinees = scrutinees
            .iter()
            .map(|id| self.slot_of(at, *id))
            .collect::<Result<Vec<_>, CheckError>>()?;
        let table = self
            .program
            .tables
            .get(table_id)
            .ok_or_else(|| schema_err(at, "unknown table"))?;
        let table_index = usize::try_from(table_id.raw())
            .map_err(|_overflow| schema_err(at, "table index overflow"))?;
        let compiled_table = self.compile_table(at, table)?;
        if let Some(slot) = self.tables.get_mut(table_index) {
            *slot = Some(compiled_table);
        }
        Ok((
            CompiledOp::Match {
                table: table_index,
                scrutinees,
            },
            false,
        ))
    }

    fn compile_table(
        &mut self,
        at: Option<ValueId>,
        table: &MatchTable,
    ) -> Result<CompiledTable, CheckError> {
        let collect = table.hit_policy == HitPolicyV3::Collect;
        let width = u64::try_from(table.columns.len())
            .unwrap_or(u64::MAX)
            .max(1);
        let columns = table
            .columns
            .iter()
            .map(|col| CompiledType::of(col).map_err(|detail| schema_err(at, detail)))
            .collect::<Result<Vec<_>, CheckError>>()?;
        let mut arms = Vec::with_capacity(table.arms.len());
        for arm in table.arms.iter() {
            let pats = arm.pats.iter().map(CompiledPat::compile).collect();
            let guard = arm
                .guard
                .as_ref()
                .map(|block| self.block(block))
                .transpose()?;
            let body = self.block(&arm.body)?;
            arms.push(CompiledArm { pats, guard, body });
        }
        let fast_dispatch =
            if !collect && columns.len() == 1 && arms.iter().all(|arm| arm.guard.is_none()) {
                columns
                    .first()
                    .and_then(|col| build_scalar_dispatch(col, table, &arms))
            } else {
                None
            };
        Ok(CompiledTable {
            collect,
            width,
            columns,
            arms,
            fast_dispatch,
        })
    }

    fn compile_fold(
        &mut self,
        binding: &Let,
        (list, init): (ValueId, ValueId),
        (acc, elem): (ValueId, ValueId),
        step: &Block,
    ) -> Result<(CompiledOp, bool), CheckError> {
        let at = Some(binding.id);
        let list_slot = self.slot_of(at, list)?;
        let init_slot = self.slot_of(at, init)?;
        let acc_slot = self.alloc_slot(acc);
        let elem_slot = self.alloc_slot(elem);
        let compiled_step = self.block(step)?;
        let step_reads_list = block_uses_slot(&compiled_step, list_slot, &self.tables);
        let per_item = Abs::of(&binding.ty)
            .map_err(|detail| schema_err(at, detail))?
            .weight()
            .saturating_add(1);
        Ok((
            CompiledOp::Fold {
                list: list_slot,
                init: init_slot,
                acc: acc_slot,
                elem: elem_slot,
                step: Box::new(compiled_step),
                per_item,
                step_reads_list,
            },
            true,
        ))
    }
}

fn present_type(ty: &CoreType) -> &CoreType {
    match ty {
        CoreType::Option { inner } => inner,
        CoreType::Bool
        | CoreType::Int(_)
        | CoreType::Decimal(_)
        | CoreType::Quantity(_)
        | CoreType::Currency
        | CoreType::Text { .. }
        | CoreType::Enum { .. }
        | CoreType::Instant
        | CoreType::Date
        | CoreType::Duration
        | CoreType::List { .. }
        | CoreType::Record { .. }
        | CoreType::JsonExt => ty,
    }
}

/// Pre-parsed runtime read-path abstractions sorted by [`ReadPath`], with a
/// flag recording whether each path is optional.
pub(crate) type CompiledReadAbs = Vec<(ReadPath, Abs, bool)>;

/// Pre-parse every admitted read path's runtime [`Abs`] once at admission,
/// sorted by [`ReadPath`] along with whether the read is optional.
pub(crate) fn compile_read_abs(
    reads: &BTreeMap<ReadPath, CoreType>,
) -> Result<(CompiledReadAbs, bool), CheckError> {
    let mut out = Vec::with_capacity(reads.len());
    let mut has_required = false;
    for (path, ty) in reads {
        let optional = matches!(ty, CoreType::Option { .. });
        if !optional {
            has_required = true;
        }
        let abs = Abs::of(present_type(ty)).map_err(|detail| schema_err(None, detail))?;
        out.push((path.clone(), abs, optional));
    }
    Ok((out, has_required))
}

/// Pre-parse every admitted setting key's runtime [`Abs`] once at admission.
pub(crate) fn compile_setting_abs(
    settings: &BTreeMap<String, CoreType>,
) -> Result<BTreeMap<String, Abs>, CheckError> {
    settings
        .iter()
        .map(|(key, ty)| {
            let abs = Abs::of(present_type(ty)).map_err(|detail| schema_err(None, detail))?;
            Ok((key.clone(), abs))
        })
        .collect()
}
