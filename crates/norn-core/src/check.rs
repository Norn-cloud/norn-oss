use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use norn_ir::v2::core::{
    Block, CoreProgram, ElisionCertificate, Let, Op, ReadPath, ReadSource, TotalityReport,
    TrapKind, TrapSite,
};
use norn_ir::v2::idx::{TableId, ValueId};
use norn_ir::v2::matching::{Exhaustiveness, HitPolicyV3, MatchReport};
use norn_ir::v2::ty::CoreType;

use crate::abs::{Abs, abs_list_item_worst_canonical_bytes, fit};
use crate::compiled::{self, CompiledProgram};
use crate::digest;
use crate::footprint::{self, Footprints};
use crate::ops::{self, Traps};
use crate::value_map::{ValueMap, ValueSet};
use crate::{pat, tally, tokens};

mod lists;
mod narrow;
mod ops_ext;

use ops_ext::{join, unique};

const MATCH_BUDGET: u64 = norn_match::DEFAULT_BUDGET;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CoreEnv {
    pub aliases: BTreeMap<String, ReadSource>,
    pub budget: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ErrorCode {
    Unbound,
    Redefined,
    UnknownParam,
    UnknownTable,
    TableReused,
    Type,
    Schema,
    Overlap,
    ReadConflict,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckError {
    pub at: Option<ValueId>,
    pub code: ErrorCode,
    pub detail: String,
}

impl fmt::Display for CheckError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "{:?} at {:?}: {}",
            self.code, self.at, self.detail
        )
    }
}

impl std::error::Error for CheckError {}

fn err(at: Option<ValueId>, code: ErrorCode, detail: impl Into<String>) -> CheckError {
    CheckError {
        at,
        code,
        detail: detail.into(),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Totality {
    Total,
    Fallible {
        kinds: BTreeSet<TrapKind>,
        over_budget: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoundElision {
    core_digest: [u8; 32],
    kind: BoundElisionKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum BoundElisionKind {
    None,
    AllProven,
    Subset(BTreeSet<ValueId>),
}

impl BoundElision {
    #[inline]
    pub(crate) const fn core_digest(&self) -> &[u8; 32] {
        &self.core_digest
    }

    #[inline]
    pub(crate) const fn kind(&self) -> &BoundElisionKind {
        &self.kind
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdmittedCore {
    digest: [u8; 32],
    budget: u64,
    compiled: CompiledProgram,
    report: TotalityReport,
    has_required_reads: bool,
    program: CoreProgram,
    range: Abs,
    footprints: Footprints,
    params: Vec<Abs>,
    reads: BTreeMap<ReadPath, CoreType>,
    read_abs: compiled::CompiledReadAbs,
    settings: BTreeMap<String, CoreType>,
    setting_abs: BTreeMap<String, Abs>,
    matches: BTreeMap<TableId, MatchReport>,
    elidable: BTreeSet<ValueId>,
}

impl AdmittedCore {
    #[must_use]
    pub const fn program(&self) -> &CoreProgram {
        &self.program
    }

    #[must_use]
    pub const fn digest(&self) -> &[u8; 32] {
        &self.digest
    }

    #[must_use]
    pub const fn budget(&self) -> u64 {
        self.budget
    }

    #[must_use]
    pub const fn report(&self) -> &TotalityReport {
        &self.report
    }

    #[must_use]
    pub fn totality(&self) -> Totality {
        let over_budget = self.report.cost_bound > self.budget;
        if self.report.traps.is_empty() && !over_budget {
            return Totality::Total;
        }
        Totality::Fallible {
            kinds: self.report.traps.iter().map(|site| site.kind).collect(),
            over_budget,
        }
    }

    #[must_use]
    pub const fn range(&self) -> &Abs {
        &self.range
    }

    #[must_use]
    pub const fn match_reports(&self) -> &BTreeMap<TableId, MatchReport> {
        &self.matches
    }

    #[must_use]
    pub const fn footprints(&self) -> &Footprints {
        &self.footprints
    }

    #[must_use]
    pub fn has_only_direct_snapshot_reads(&self) -> bool {
        let paths = &self.footprints.prefetch;
        self.program().is_snapshot_program()
            && paths.whole_aliases.is_empty()
            && paths.link_hops.is_empty()
            && paths.by_source.iter().all(|(source, paths)| {
                *source == ReadSource::Snapshot
                    && paths.exists.is_empty()
                    && paths.reads.iter().all(|path| path.alias == "self")
            })
    }

    pub(crate) fn params(&self) -> &[Abs] {
        &self.params
    }

    #[must_use]
    pub const fn read_types(&self) -> &BTreeMap<ReadPath, CoreType> {
        &self.reads
    }

    #[must_use]
    pub const fn settings(&self) -> &BTreeMap<String, CoreType> {
        &self.settings
    }

    #[must_use]
    pub const fn proven_elidable(&self) -> &BTreeSet<ValueId> {
        &self.elidable
    }

    #[must_use]
    pub fn elision_certificate(&self) -> ElisionCertificate {
        ElisionCertificate::seal(&self.digest, self.elidable.clone())
    }

    #[must_use]
    pub fn certifies(&self, certificate: &ElisionCertificate) -> bool {
        certificate.sealed()
            && certificate.program_digest == norn_canonical::hex::encode(&self.digest)
            && certificate.proven_elidable.is_subset(&self.elidable)
    }

    pub fn bind_elision(
        &self,
        certificate: &ElisionCertificate,
    ) -> Result<BoundElision, crate::ContractError> {
        if !self.certifies(certificate) {
            return Err(crate::ContractError::ElisionCertificate);
        }
        let kind = if certificate.proven_elidable.is_empty() {
            BoundElisionKind::None
        } else if certificate.proven_elidable.len() == self.elidable.len() {
            BoundElisionKind::AllProven
        } else {
            BoundElisionKind::Subset(certificate.proven_elidable.clone())
        };
        Ok(BoundElision {
            core_digest: self.digest,
            kind,
        })
    }

    #[must_use]
    pub fn bind_proven_elision(&self) -> BoundElision {
        let kind = if self.elidable.is_empty() {
            BoundElisionKind::None
        } else {
            BoundElisionKind::AllProven
        };
        BoundElision {
            core_digest: self.digest,
            kind,
        }
    }

    pub(crate) fn compiled(&self) -> &CompiledProgram {
        &self.compiled
    }

    pub(crate) fn read_abs(&self) -> &[(Option<Abs>, bool)] {
        &self.read_abs
    }

    pub(crate) const fn has_required_reads(&self) -> bool {
        self.has_required_reads
    }

    pub(crate) const fn setting_abs(&self) -> &BTreeMap<String, Abs> {
        &self.setting_abs
    }
}

#[derive(Clone, Copy, Default)]
struct ProgramFlags {
    has_if: bool,
    needs_defs: bool,
    needs_value_types: bool,
}

fn scan_block_flags(block: &Block, flags: &mut ProgramFlags) {
    for binding in &block.lets {
        match &binding.op {
            Op::If {
                then, otherwise, ..
            } => {
                flags.has_if = true;
                flags.needs_defs = true;
                scan_block_flags(then, flags);
                scan_block_flags(otherwise, flags);
            }
            Op::Read { .. } | Op::ResolveLocalTimestamp { .. } => {
                flags.needs_defs = true;
            }
            Op::Fold { step, .. } | Op::AgreeBy { step, .. } => {
                flags.needs_value_types = true;
                scan_block_flags(step, flags);
            }
            Op::ListConcat { .. } | Op::Field { .. } => {
                flags.needs_value_types = true;
            }
            Op::Const { .. }
            | Op::Param { .. }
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
            | Op::ScaledBinary { .. }
            | Op::ListQuery { .. }
            | Op::Tally { .. }
            | Op::Match { .. }
            | Op::Unwrap { .. }
            | Op::Record { .. }
            | Op::List { .. }
            | Op::Declassify { .. }
            | Op::Endorse { .. }
            | Op::ReadSetting { .. } => {}
        }
    }
}

fn scan_program_flags(program: &CoreProgram) -> ProgramFlags {
    let mut flags = ProgramFlags::default();
    scan_block_flags(&program.body, &mut flags);
    for table in program.tables.iter() {
        for arm in table.arms.iter() {
            if let Some(guard) = &arm.guard {
                scan_block_flags(guard, &mut flags);
            }
            scan_block_flags(&arm.body, &mut flags);
        }
    }
    flags
}

pub fn admit_core(program: CoreProgram, env: &CoreEnv) -> Result<AdmittedCore, CheckError> {
    let schema = |detail: String| err(None, ErrorCode::Schema, detail);
    let digest = digest::program_digest(&program).map_err(schema)?;
    let params = program
        .params
        .iter()
        .map(|param| Abs::of(&param.ty))
        .collect::<Result<Vec<_>, _>>()
        .map_err(schema)?;
    for table in program.tables.iter() {
        for column in &table.columns {
            Abs::of(column).map_err(schema)?;
        }
    }
    let hint = program.body.lets.len();
    let flags = scan_program_flags(&program);
    let mut analyzer = Analyzer {
        program: &program,
        track_abs: flags.has_if,
        track_defs: flags.needs_defs,
        defs: if flags.needs_defs {
            ValueMap::with_hint(hint)
        } else {
            ValueMap::empty()
        },
        abs: if flags.has_if {
            ValueMap::with_hint(hint)
        } else {
            ValueMap::empty()
        },
        seen: ValueSet::with_hint(hint),
        read_bindings: Vec::new(),
        tables: BTreeSet::new(),
        traps: BTreeSet::new(),
        dead: 0,
        costs: ValueMap::with_hint(hint),
        stable_lists: ValueSet::with_hint(0),
        list_costs: BTreeMap::new(),
        index_bound: 0,
        reads: BTreeMap::new(),
        settings: BTreeMap::new(),
        matches: BTreeMap::new(),
        elidable: BTreeSet::new(),
        elidable_set: ValueSet::with_hint(hint),
    };
    let mut scope_env = Env::with_hint(hint);
    let (range, cost_bound) = analyzer.block(&program.body, &mut scope_env, false)?;
    let Analyzer {
        traps,
        costs,
        list_costs,
        index_bound,
        reads,
        settings,
        matches,
        elidable,
        elidable_set,
        ..
    } = analyzer;
    let report = TotalityReport {
        traps: traps
            .into_iter()
            .map(|(at, kind)| TrapSite { at, kind })
            .collect(),
        cost_bound: cost_bound.saturating_add(index_bound),
    };
    let trapping: BTreeSet<ValueId> = report.traps.iter().map(|site| site.at).collect();
    let (footprints, all) = footprint::infer(&program, &env.aliases, &trapping);
    let compiled = compiled::compile_program(
        &program,
        all,
        &costs,
        &list_costs,
        &elidable_set,
        flags.needs_value_types,
    )?;
    let (read_abs, has_required_reads) = compiled::compile_read_abs(&compiled.read_paths, &reads)?;
    let setting_abs = compiled::compile_setting_abs(&settings)?;
    Ok(AdmittedCore {
        digest,
        budget: env.budget,
        compiled,
        report,
        has_required_reads,
        program,
        range,
        footprints,
        params,
        reads,
        read_abs,
        settings,
        setting_abs,
        matches,
        elidable,
    })
}

struct Env {
    repeated: bool,
    values: ValueMap<Abs>,
    reads: BTreeMap<ReadPath, Abs>,
    val_trail: Vec<(ValueId, Option<Abs>)>,
    read_trail: Vec<(ReadPath, Option<Abs>)>,
}

impl Env {
    fn with_hint(hint: usize) -> Self {
        Self {
            repeated: false,
            values: ValueMap::with_hint(hint),
            reads: BTreeMap::new(),
            val_trail: Vec::new(),
            read_trail: Vec::new(),
        }
    }

    const fn mark(&self) -> (usize, usize, bool) {
        (self.val_trail.len(), self.read_trail.len(), self.repeated)
    }

    fn set_value(&mut self, id: ValueId, abs: Abs) {
        let prev = self.values.insert(id, abs);
        self.val_trail.push((id, prev));
    }

    fn set_root_value(&mut self, id: ValueId, abs: Abs) {
        self.values.insert(id, abs);
    }

    fn set_read(&mut self, path: ReadPath, abs: Abs) {
        let prev = self.reads.insert(path.clone(), abs);
        self.read_trail.push((path, prev));
    }

    fn rewind(&mut self, (val_mark, read_mark, repeated): (usize, usize, bool)) {
        while self.val_trail.len() > val_mark {
            if let Some((id, prev)) = self.val_trail.pop() {
                match prev {
                    Some(old) => {
                        self.values.insert(id, old);
                    }
                    None => {
                        self.values.remove(id);
                    }
                }
            }
        }
        while self.read_trail.len() > read_mark {
            if let Some((path, prev)) = self.read_trail.pop() {
                match prev {
                    Some(old) => {
                        self.reads.insert(path, old);
                    }
                    None => {
                        self.reads.remove(&path);
                    }
                }
            }
        }
        self.repeated = repeated;
    }
}

struct Analyzer<'p> {
    program: &'p CoreProgram,
    track_abs: bool,
    track_defs: bool,
    defs: ValueMap<&'p Op>,
    abs: ValueMap<Abs>,
    seen: ValueSet,
    read_bindings: Vec<(ValueId, &'p ReadPath)>,
    tables: BTreeSet<TableId>,
    traps: BTreeSet<(ValueId, TrapKind)>,
    dead: u32,
    costs: ValueMap<u64>,
    stable_lists: ValueSet,
    list_costs: BTreeMap<ValueId, u64>,
    index_bound: u64,
    reads: BTreeMap<ReadPath, CoreType>,
    settings: BTreeMap<String, CoreType>,
    matches: BTreeMap<TableId, MatchReport>,
    elidable: BTreeSet<ValueId>,
    elidable_set: ValueSet,
}

type Inferred = (Abs, u64, u64);

fn lookup(env: &Env, at: Option<ValueId>, id: ValueId) -> Result<&Abs, CheckError> {
    env.values
        .get(id)
        .ok_or_else(|| err(at, ErrorCode::Unbound, format!("{id:?} is not in scope")))
}

fn accumulate_list_item_bytes(
    total: u64,
    index: usize,
    source: &Abs,
    fitted: &Abs,
    elem_ty: &CoreType,
) -> u64 {
    let byte_abs = if matches!(elem_ty, CoreType::JsonExt) && matches!(source, Abs::Record(_)) {
        source
    } else {
        fitted
    };
    let with_sep = if index > 0 {
        total.saturating_add(1)
    } else {
        total
    };
    with_sep.saturating_add(abs_list_item_worst_canonical_bytes(byte_abs))
}

impl<'p> Analyzer<'p> {
    fn define(&mut self, id: ValueId) -> Result<(), CheckError> {
        if self.seen.insert(id) {
            Ok(())
        } else {
            Err(err(Some(id), ErrorCode::Redefined, "bound twice"))
        }
    }

    fn block(
        &mut self,
        block: &'p Block,
        env: &mut Env,
        scoped: bool,
    ) -> Result<(Abs, u64), CheckError> {
        let mark = env.mark();
        let mut cost = 0_u64;
        for binding in &block.lets {
            let result = self.binding(binding, env);
            let (abs, spent) = match result {
                Ok(pair) => pair,
                Err(error) => {
                    if scoped {
                        env.rewind(mark);
                    }
                    return Err(error);
                }
            };
            if let Err(error) = self.define(binding.id) {
                if scoped {
                    env.rewind(mark);
                }
                return Err(error);
            }
            if self.track_abs {
                self.abs.insert(binding.id, abs.clone());
            }
            if scoped {
                env.set_value(binding.id, abs);
            } else {
                env.set_root_value(binding.id, abs);
            }
            if self.track_defs {
                self.defs.insert(binding.id, &binding.op);
                if let Op::Read { path } = &binding.op {
                    self.read_bindings.push((binding.id, path));
                }
            }
            cost = cost.saturating_add(spent);
        }
        let output = lookup(env, None, block.result).cloned();
        if scoped {
            env.rewind(mark);
        }
        Ok((output?, cost))
    }

    fn binding(&mut self, binding: &'p Let, env: &mut Env) -> Result<(Abs, u64), CheckError> {
        let at = Some(binding.id);
        let declared = Abs::of(&binding.ty).map_err(|detail| err(at, ErrorCode::Schema, detail))?;
        let mut kinds = Traps::new();
        let (inferred, extra, nested) = self.op(binding, env, &mut kinds)?;
        let result_weight = if matches!(binding.op, Op::ListQuery { .. }) {
            inferred.weight().max(declared.weight())
        } else {
            declared.weight()
        };
        let abs = if matches!(binding.op, Op::List { .. })
            || (matches!(binding.op, Op::Read { .. })
                && matches!(binding.ty, CoreType::List { .. })
                && inferred == declared)
        {
            inferred
        } else {
            fit(&inferred, &binding.ty, &mut kinds)
                .map_err(|detail| err(at, ErrorCode::Type, detail))?
        };
        if kinds.is_empty() && matches!(binding.ty, CoreType::Int(_)) {
            self.elidable.insert(binding.id);
            self.elidable_set.insert(binding.id);
        }
        if self.dead == 0 {
            self.traps
                .extend(kinds.into_iter().map(|kind| (binding.id, kind)));
        }
        let borrowed = matches!(binding.ty, CoreType::List { .. })
            && (matches!(binding.op, Op::Read { .. })
                || matches!(&binding.op, Op::Param { param }
                    if self.program.params.get(*param).is_some_and(|p| p.ty == binding.ty)));
        if borrowed {
            self.stable_lists.insert(binding.id);
        }
        let weight = if env.repeated && borrowed {
            1
        } else {
            result_weight
        };
        let own = weight.saturating_add(1).saturating_add(extra);
        self.costs.insert(binding.id, own);
        Ok((abs, own.saturating_add(nested)))
    }

    fn record(
        binding: &Let,
        fields: &BTreeMap<String, ValueId>,
        env: &Env,
        kinds: &mut Traps,
    ) -> Result<Inferred, CheckError> {
        let at = Some(binding.id);
        let typed = |detail: String| err(at, ErrorCode::Type, detail);
        let CoreType::Record { members } = &binding.ty else {
            return Err(typed("record requires a record type".into()));
        };
        if !fields.keys().eq(members.keys()) {
            return Err(typed("record keys differ from declared members".into()));
        }
        let mut out = BTreeMap::new();
        let mut cost = 0_u64;
        for ((name, id), ty) in fields.iter().zip(members.values()) {
            let source = lookup(env, at, *id)?;
            cost = cost.saturating_add(source.weight());
            out.insert(name.clone(), fit(source, ty, kinds).map_err(typed)?);
        }
        Ok((Abs::Record(out), cost, 0))
    }
    fn list(
        binding: &Let,
        items: &[ValueId],
        env: &Env,
        kinds: &mut Traps,
    ) -> Result<Inferred, CheckError> {
        let at = Some(binding.id);
        let typed = |detail: String| err(at, ErrorCode::Type, detail);
        let CoreType::List { elem, max_len } = &binding.ty else {
            return Err(typed("list requires a list type".into()));
        };
        let limits = norn_ir::ValueLimits::DEFAULT;
        let len = u32::try_from(items.len()).map_err(|error| typed(error.to_string()))?;
        if len > limits.effective_collection_max_items(Some(*max_len)) {
            return Err(typed("list exceeds its declared or hard item limit".into()));
        }
        let mut cost = 0_u64;
        let mut range: Option<Abs> = None;
        let mut total_bytes = 2_u64;
        for (index, id) in items.iter().enumerate() {
            let source = lookup(env, at, *id)?;
            cost = cost.saturating_add(source.weight());
            let item = fit(source, elem, kinds).map_err(typed)?;
            total_bytes = accumulate_list_item_bytes(total_bytes, index, source, &item, elem);
            range = Some(join(range, &item, at)?);
        }
        if total_bytes > limits.hard_collection_max_canonical_bytes {
            kinds.insert(TrapKind::ListTooLong);
        }
        let item = match range {
            Some(item) => item,
            None => Abs::of(elem).map_err(typed)?,
        };
        Ok((
            Abs::List {
                max_len: len,
                elem: Box::new(item),
            },
            cost,
            0,
        ))
    }

    fn op(
        &mut self,
        binding: &'p Let,
        env: &mut Env,
        kinds: &mut Traps,
    ) -> Result<Inferred, CheckError> {
        let at = Some(binding.id);
        let typed = |detail: String| err(at, ErrorCode::Type, detail);
        let plain = |abs: Abs| Ok((abs, 0, 0));
        match &binding.op {
            Op::Const { value } => plain(ops::literal(value, &binding.ty).map_err(typed)?),
            Op::Param { param } => {
                let param = self
                    .program
                    .params
                    .get(*param)
                    .ok_or_else(|| err(at, ErrorCode::UnknownParam, format!("{param:?}")))?;
                plain(Abs::of(&param.ty).map_err(typed)?)
            }
            Op::Read { path } => {
                if let Some(ty) = self.reads.get(path)
                    && *ty != binding.ty
                {
                    return Err(err(at, ErrorCode::ReadConflict, format!("{path:?}")));
                }
                self.reads.insert(path.clone(), binding.ty.clone());
                let abs = if let Some(narrowed) = env.reads.get(path) {
                    narrowed.clone()
                } else {
                    Abs::of(&binding.ty).map_err(typed)?
                };
                plain(abs)
            }
            Op::Exists { .. } => plain(Abs::Bool),
            Op::Un { .. }
            | Op::Bin { .. }
            | Op::Div { .. }
            | Op::StartsWith { .. }
            | Op::Take { .. }
            | Op::ScaledBinary { .. } => self.scalar_op(binding, env, kinds),
            Op::DateAddMonths { .. }
            | Op::IntervalsOverlap { .. }
            | Op::DaysBetween { .. }
            | Op::SecondsBetween { .. }
            | Op::AddDays { .. }
            | Op::AddSeconds { .. }
            | Op::ResolveLocalTimestamp { .. } => self.temporal_op(binding, env, kinds),
            Op::Record { .. }
            | Op::List { .. }
            | Op::ListConcat { .. }
            | Op::Tokens { .. }
            | Op::Tally { .. }
            | Op::Field { .. } => Self::aggregate_op(binding, env, kinds),
            Op::If {
                cond,
                then,
                otherwise,
            } => self.branch(binding, *cond, [then, otherwise], env, kinds),
            Op::Match { table, scrutinees } => {
                self.matching(binding, *table, scrutinees, env, kinds)
            }
            Op::ListQuery { list, query } => self.list_query(binding.id, *list, query, env),
            Op::AgreeBy {
                list,
                fields,
                elem,
                step,
            } => self.agree_by(binding.id, *list, fields, *elem, step, env),
            Op::Fold {
                list,
                init,
                acc,
                elem,
                step,
            } => self.fold(binding, (*list, *init), (*acc, *elem), step, env, kinds),
            Op::Unwrap { value } => {
                let Abs::Opt { may_none, inner } = lookup(env, at, *value)? else {
                    return Err(typed(format!("cannot unwrap {value:?}")));
                };
                if *may_none {
                    kinds.insert(TrapKind::UnwrapNone);
                }
                plain((**inner).clone())
            }
            Op::Declassify { value, .. } | Op::Endorse { value, .. } => {
                plain(lookup(env, at, *value)?.clone())
            }
            Op::ReadSetting { key, as_of } => {
                let date = (*as_of).map(|id| lookup(env, at, id)).transpose()?;
                plain(self.setting(binding, key, date, kinds)?)
            }
        }
    }

    fn scalar_op(
        &self,
        binding: &Let,
        env: &Env,
        kinds: &mut Traps,
    ) -> Result<Inferred, CheckError> {
        let at = Some(binding.id);
        let typed = |detail: String| err(at, ErrorCode::Type, detail);
        let get = |id: ValueId| lookup(env, at, id);
        let plain = |abs: Abs| Ok((abs, 0, 0));
        let weighted = |(abs, extra)| Ok((abs, extra, 0));
        match &binding.op {
            Op::Un { fun, arg } => weighted(ops::unary(*fun, get(*arg)?, kinds).map_err(typed)?),
            Op::Bin { fun, lhs, rhs } => {
                let (left, right) = (get(*lhs)?, get(*rhs)?);
                if *fun == norn_ir::v2::core::BinOp::Sub
                    && (lhs == rhs
                        || self
                            .read_path_of(*lhs)
                            .is_some_and(|path| self.read_path_of(*rhs) == Some(path)))
                {
                    if let Abs::Int { .. } = left {
                        return plain(Abs::Int { lo: 0, hi: 0 });
                    }
                    if let Abs::Dec { scale, unit, .. } = left {
                        return plain(Abs::Dec {
                            scale: *scale,
                            unit: unit.clone(),
                            lo: 0,
                            hi: 0,
                        });
                    }
                }
                weighted(ops::binary(*fun, left, right, kinds).map_err(typed)?)
            }
            Op::Div {
                num,
                den,
                rounding,
                scale,
            } => plain(
                ops::divide(
                    (get(*num)?, get(*den)?),
                    (*scale, *rounding),
                    &binding.ty,
                    kinds,
                )
                .map_err(typed)?,
            ),
            Op::StartsWith { text, prefix } => {
                weighted(ops::starts_with((get(*text)?, get(*prefix)?)).map_err(typed)?)
            }
            Op::Take { text, count } => weighted(ops::take(get(*text)?, *count).map_err(typed)?),
            Op::ScaledBinary {
                fun,
                lhs,
                rhs,
                scale,
                rounding,
            } => plain(
                ops_ext::scaled_binary(*fun, (get(*lhs)?, get(*rhs)?), (*scale, *rounding), kinds)
                    .map_err(typed)?,
            ),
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
            | Op::If { .. }
            | Op::Match { .. }
            | Op::Fold { .. }
            | Op::AgreeBy { .. }
            | Op::Unwrap { .. }
            | Op::Record { .. }
            | Op::List { .. }
            | Op::ListConcat { .. }
            | Op::Tokens { .. }
            | Op::Tally { .. }
            | Op::ListQuery { .. }
            | Op::Field { .. }
            | Op::Declassify { .. }
            | Op::Endorse { .. }
            | Op::ReadSetting { .. } => Err(typed("unexpected non-scalar op".into())),
        }
    }

    fn temporal_op(
        &self,
        binding: &Let,
        env: &Env,
        kinds: &mut Traps,
    ) -> Result<Inferred, CheckError> {
        let at = Some(binding.id);
        let typed = |detail: String| err(at, ErrorCode::Type, detail);
        let get = |id: ValueId| lookup(env, at, id);
        let plain = |abs: Abs| Ok((abs, 0, 0));
        let weighted = |(abs, extra)| Ok((abs, extra, 0));
        match &binding.op {
            Op::DateAddMonths { date, months, mode } => {
                plain(ops::add_months((get(*date)?, get(*months)?), *mode, kinds).map_err(typed)?)
            }
            Op::IntervalsOverlap {
                a_start,
                a_end,
                b_start,
                b_end,
            } => plain(
                ops::intervals_overlap(
                    (get(*a_start)?, get(*a_end)?, get(*b_start)?, get(*b_end)?),
                    kinds,
                )
                .map_err(typed)?,
            ),
            Op::DaysBetween { from, to } => {
                plain(ops::days_between((get(*from)?, get(*to)?)).map_err(typed)?)
            }
            Op::SecondsBetween { from, to } => {
                plain(ops::seconds_between((get(*from)?, get(*to)?), kinds).map_err(typed)?)
            }
            Op::AddDays { date, days } => {
                plain(ops::add_days((get(*date)?, get(*days)?), kinds).map_err(typed)?)
            }
            Op::AddSeconds { instant, seconds } => {
                plain(ops::add_seconds((get(*instant)?, get(*seconds)?), kinds).map_err(typed)?)
            }
            Op::ResolveLocalTimestamp {
                local,
                zone,
                policy,
            } => {
                let const_of = |id: &ValueId| {
                    self.defs.get(*id).copied().and_then(|op| {
                        if let Op::Const { value } = op {
                            Some(value)
                        } else {
                            None
                        }
                    })
                };
                weighted(
                    ops::resolve_local_timestamp(
                        (get(*local)?, get(*zone)?, get(*policy)?),
                        (const_of(local), const_of(zone), const_of(policy)),
                        kinds,
                    )
                    .map_err(typed)?,
                )
            }
            Op::Const { .. }
            | Op::Param { .. }
            | Op::Read { .. }
            | Op::Exists { .. }
            | Op::Un { .. }
            | Op::Bin { .. }
            | Op::Div { .. }
            | Op::StartsWith { .. }
            | Op::Take { .. }
            | Op::ScaledBinary { .. }
            | Op::If { .. }
            | Op::Match { .. }
            | Op::Fold { .. }
            | Op::AgreeBy { .. }
            | Op::Unwrap { .. }
            | Op::Record { .. }
            | Op::List { .. }
            | Op::ListConcat { .. }
            | Op::Tokens { .. }
            | Op::Tally { .. }
            | Op::ListQuery { .. }
            | Op::Field { .. }
            | Op::Declassify { .. }
            | Op::Endorse { .. }
            | Op::ReadSetting { .. } => Err(typed("unexpected non-temporal op".into())),
        }
    }

    fn aggregate_op(binding: &Let, env: &Env, kinds: &mut Traps) -> Result<Inferred, CheckError> {
        let at = Some(binding.id);
        let typed = |detail: String| err(at, ErrorCode::Type, detail);
        let get = |id: ValueId| lookup(env, at, id);
        match &binding.op {
            Op::Record { fields } => Self::record(binding, fields, env, kinds),
            Op::List { items } => Self::list(binding, items, env, kinds),
            Op::ListConcat { lhs, rhs } => {
                let (abs, extra) = ops_ext::list_concat(get(*lhs)?, get(*rhs)?, &binding.ty, kinds)
                    .map_err(typed)?;
                Ok((abs, extra, 0))
            }
            Op::Tokens {
                text,
                max_count,
                max_bytes,
            } => {
                let (abs, extra) =
                    tokens::analyze(get(*text)?, (*max_count, *max_bytes), &binding.ty)
                        .map_err(typed)?;
                Ok((abs, extra, 0))
            }
            Op::Tally {
                list,
                filter,
                measure,
            } => {
                let items = get(*list)?;
                let filter = match filter {
                    Some(filter) => Some((filter, get(filter.rhs)?)),
                    None => None,
                };
                let rhs = tally::measure_rhs(measure).map(get).transpose()?;
                let (abs, extra) =
                    tally::analyze(&binding.ty, items, filter, (measure, rhs), kinds)
                        .map_err(typed)?;
                Ok((abs, extra, 0))
            }
            Op::Field { record, field } => {
                let member = match get(*record)? {
                    Abs::Record(members) => members.get(field),
                    Abs::Bool
                    | Abs::Int { .. }
                    | Abs::Dec { .. }
                    | Abs::Currency
                    | Abs::Text { .. }
                    | Abs::Enum(_)
                    | Abs::Instant
                    | Abs::Date { .. }
                    | Abs::Duration
                    | Abs::Opt { .. }
                    | Abs::List { .. }
                    | Abs::Json => None,
                };
                let member =
                    member.ok_or_else(|| typed(format!("{record:?} has no member {field}")))?;
                Ok((member.clone(), 0, 0))
            }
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
            | Op::DaysBetween { .. }
            | Op::SecondsBetween { .. }
            | Op::AddDays { .. }
            | Op::AddSeconds { .. }
            | Op::ResolveLocalTimestamp { .. }
            | Op::ScaledBinary { .. }
            | Op::If { .. }
            | Op::Match { .. }
            | Op::Fold { .. }
            | Op::AgreeBy { .. }
            | Op::ListQuery { .. }
            | Op::Unwrap { .. }
            | Op::Declassify { .. }
            | Op::Endorse { .. }
            | Op::ReadSetting { .. } => Err(typed("unexpected non-aggregate op".into())),
        }
    }

    fn setting(
        &mut self,
        binding: &Let,
        key: &str,
        date: Option<&Abs>,
        kinds: &mut Traps,
    ) -> Result<Abs, CheckError> {
        let at = Some(binding.id);
        if date.is_some_and(|abs| !matches!(abs, Abs::Date { .. })) {
            return Err(err(
                at,
                ErrorCode::Type,
                format!("setting {key} is read at a non-date"),
            ));
        }
        if let Some(ty) = self.settings.get(key)
            && *ty != binding.ty
        {
            return Err(err(at, ErrorCode::ReadConflict, format!("setting {key}")));
        }
        self.settings.insert(key.to_owned(), binding.ty.clone());
        if !matches!(binding.ty, CoreType::Option { .. }) {
            kinds.insert(TrapKind::SettingMissing);
        }
        Abs::of(&binding.ty).map_err(|detail| err(at, ErrorCode::Type, detail))
    }

    fn branch(
        &mut self,
        binding: &'p Let,
        cond: ValueId,
        arms: [&'p Block; 2],
        env: &mut Env,
        kinds: &mut Traps,
    ) -> Result<Inferred, CheckError> {
        let at = Some(binding.id);
        if *lookup(env, at, cond)? != Abs::Bool {
            return Err(err(at, ErrorCode::Type, "condition is not bool"));
        }
        let mut joined: Option<Abs> = None;
        let mut nested = 0_u64;
        for (block, truth) in arms.into_iter().zip([true, false]) {
            let mark = env.mark();
            let live = self.narrow(cond, truth, env, 0);
            let mut local = Traps::new();
            if !live {
                self.dead = self.dead.saturating_add(1);
            }
            let analyzed = self.block(block, env, true);
            if !live {
                self.dead = self.dead.saturating_sub(1);
            }
            env.rewind(mark);
            let (abs, cost) = analyzed?;
            nested = nested.max(cost);
            let fitted = fit(&abs, &binding.ty, &mut local)
                .map_err(|detail| err(at, ErrorCode::Type, detail))?;
            if live {
                kinds.extend(local);
            }
            joined = Some(join(joined, &fitted, at)?);
        }
        let joined = joined.ok_or_else(|| err(at, ErrorCode::Type, "no branch"))?;
        Ok((joined, 0, nested))
    }

    fn matching(
        &mut self,
        binding: &'p Let,
        table_id: TableId,
        scrutinees: &[ValueId],
        env: &mut Env,
        kinds: &mut Traps,
    ) -> Result<Inferred, CheckError> {
        let at = Some(binding.id);
        let typed = |detail: String| err(at, ErrorCode::Type, detail);
        let program = self.program;
        let table = program
            .tables
            .get(table_id)
            .ok_or_else(|| err(at, ErrorCode::UnknownTable, format!("{table_id:?}")))?;
        if !self.tables.insert(table_id) {
            return Err(err(at, ErrorCode::TableReused, format!("{table_id:?}")));
        }
        if scrutinees.len() != table.columns.len() {
            return Err(typed(
                "scrutinee count differs from the table's columns".into(),
            ));
        }
        let mut columns = Vec::new();
        for (id, column) in scrutinees.iter().zip(&table.columns) {
            let abs = lookup(env, at, *id)?.clone();
            let fitted = fit(&abs, column, kinds).map_err(typed)?;
            columns.push(fitted);
        }
        let collect = table.hit_policy == HitPolicyV3::Collect;
        let target = if collect {
            let CoreType::List { elem, .. } = &binding.ty else {
                return Err(typed("a collect table yields a list".into()));
            };
            &**elem
        } else {
            &binding.ty
        };
        let width = u64::try_from(table.columns.len())
            .unwrap_or(u64::MAX)
            .max(1);
        let (mut tests, mut most, mut all) = (0_u64, 0_u64, 0_u64);
        let report = norn_match::analyze_match(&pat::narrowed(table, &columns), MATCH_BUDGET)
            .map_err(|error| typed(format!("{table_id:?}: {error}")))?;
        let mut joined: Option<Abs> = None;
        let mut total_bytes = 2_u64;
        for (index, arm) in table.arms.iter().enumerate() {
            tests = tests.saturating_add(width);
            if let Some(guard) = &arm.guard {
                let (abs, cost) = self.block(guard, env, true)?;
                if abs != Abs::Bool {
                    return Err(typed("guard is not bool".into()));
                }
                tests = tests.saturating_add(cost);
            }
            let (body, cost) = self.block(&arm.body, env, true)?;
            most = most.max(cost);
            all = all.saturating_add(cost);
            let fitted = fit(&body, target, kinds).map_err(typed)?;
            if collect {
                total_bytes =
                    accumulate_list_item_bytes(total_bytes, index, &body, &fitted, target);
            }
            joined = Some(join(joined, &fitted, at)?);
        }
        if table.hit_policy == HitPolicyV3::Unique {
            unique(table_id, &report, at)?;
        }
        if !collect && report.exhaustiveness != Exhaustiveness::Exhaustive {
            kinds.insert(TrapKind::OutOfRange);
        }
        self.matches.insert(table_id, report);
        let body = match joined {
            Some(abs) => abs,
            None => Abs::of(target).map_err(typed)?,
        };
        if collect {
            let limits = norn_ir::ValueLimits::DEFAULT;
            if total_bytes > limits.hard_collection_max_canonical_bytes {
                kinds.insert(TrapKind::ListTooLong);
            }
            let max_len = u32::try_from(table.arms.len()).unwrap_or(u32::MAX);
            let list = Abs::List {
                max_len,
                elem: Box::new(body),
            };
            return Ok((list, 0, tests.saturating_add(all)));
        }
        Ok((body, 0, tests.saturating_add(most)))
    }

    fn fold(
        &mut self,
        binding: &'p Let,
        (list, init): (ValueId, ValueId),
        (acc, elem): (ValueId, ValueId),
        step: &'p Block,
        env: &mut Env,
        kinds: &mut Traps,
    ) -> Result<Inferred, CheckError> {
        let at = Some(binding.id);
        let typed = |detail: String| err(at, ErrorCode::Type, detail);
        let Abs::List {
            max_len,
            elem: item,
        } = lookup(env, at, list)?.clone()
        else {
            return Err(typed("fold over a non-list".into()));
        };
        let start = fit(lookup(env, at, init)?, &binding.ty, kinds).map_err(typed)?;
        self.define(acc)?;
        self.define(elem)?;
        let declared = Abs::of(&binding.ty).map_err(typed)?;
        let mark = env.mark();
        env.repeated = true;
        env.set_value(acc, declared.clone());
        env.set_value(elem, *item);
        let analyzed = self.block(step, env, true);
        env.rewind(mark);
        let (result, cost) = analyzed?;
        let stepped = fit(&result, &binding.ty, kinds).map_err(typed)?;
        let per_item = declared.weight().saturating_add(1).saturating_add(cost);
        let nested = u64::from(max_len).saturating_mul(per_item);
        Ok((join(Some(start), &stepped, at)?, 0, nested))
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};

    use norn_ir::PropertyId;
    use norn_ir::v2::core::{Block, CoreProgram, Let, Literal, Op, ReadPath, ReadSource, TrapKind};
    use norn_ir::v2::idx::{Idx, IdxVec, TableId, ValueId};
    use norn_ir::v2::matching::{Arm, HitPolicyV3, MatchTable, Pat};
    use norn_ir::v2::ty::CoreType;

    use super::{CoreEnv, Totality, admit_core};

    fn vid(raw: u32) -> ValueId {
        ValueId::from_raw(raw)
    }

    fn text_lit(id: u32, value: &str) -> Let {
        let max_bytes = u32::try_from(value.len()).unwrap_or(u32::MAX);
        Let {
            id: vid(id),
            ty: CoreType::Text { max_bytes },
            op: Op::Const {
                value: Literal::Text(value.to_owned()),
            },
        }
    }

    fn text_read(id: u32, alias: &str, property: &str) -> Let {
        Let {
            id: vid(id),
            ty: CoreType::Text { max_bytes: 65_536 },
            op: Op::Read {
                path: ReadPath {
                    alias: alias.to_owned(),
                    hops: Vec::new(),
                    property: PropertyId(property.to_owned()),
                },
            },
        }
    }

    fn record_let(id: u32, fields: Vec<(&str, ValueId, CoreType)>) -> (Let, CoreType) {
        let mut field_ids = BTreeMap::new();
        let mut members = BTreeMap::new();
        for (name, field_id, ty) in fields {
            field_ids.insert(name.to_owned(), field_id);
            members.insert(name.to_owned(), ty);
        }
        let ty = CoreType::Record { members };
        let binding = Let {
            id: vid(id),
            ty: ty.clone(),
            op: Op::Record { fields: field_ids },
        };
        (binding, ty)
    }

    fn core_env() -> CoreEnv {
        CoreEnv {
            aliases: BTreeMap::from([("event".to_owned(), ReadSource::Snapshot)]),
            budget: 5_000_000,
        }
    }

    fn program(lets: Vec<Let>, result: u32) -> CoreProgram {
        CoreProgram {
            params: IdxVec::new(),
            tables: IdxVec::new(),
            body: Block {
                lets,
                result: vid(result),
            },
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn assert_unsupported_predicates(lets: &[Let], path: &impl Fn(&str) -> ReadPath) {
        use norn_ir::v2::core::BinOp;
        use norn_ir::v2::ty::IntRange;
        for variant in 0..5 {
            let mut candidate = program(lets.to_vec(), 18);
            let Some(unused) = candidate.body.lets.get_mut(1) else {
                unreachable!("unused binding")
            };
            match variant {
                0 => {
                    unused.ty = CoreType::Option {
                        inner: Box::new(unused.ty.clone()),
                    }
                }
                1 => {
                    unused.op = Op::Bin {
                        fun: BinOp::Add,
                        lhs: vid(12),
                        rhs: vid(12),
                    }
                }
                2 => {
                    let Ok(param) = candidate.params.push(norn_ir::v2::core::Param {
                        name: "value".into(),
                        ty: unused.ty.clone(),
                    }) else {
                        unreachable!("first parameter")
                    };
                    unused.op = Op::Param { param };
                    unused.ty = CoreType::Int(IntRange { lo: 0, hi: 1 });
                }
                3 => {
                    unused.ty = CoreType::Bool;
                    unused.op = Op::Exists {
                        path: path("ignored"),
                    };
                }
                _ => {
                    unused.op = Op::Const {
                        value: Literal::Int(2),
                    };
                    unused.ty = CoreType::Int(IntRange { lo: 0, hi: 1 });
                }
            }
            let fallback = admit_core(candidate, &core_env())
                .unwrap_or_else(|_| unreachable!("typed fallback"));
            assert!(
                fallback.compiled().predicate.is_none(),
                "unsupported direct predicate"
            );
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn direct_predicates_keep_unused_input_observations() {
        use crate::{EvalExit, ValidatedInputs, Value};
        use norn_ir::v2::core::BinOp;
        use norn_ir::v2::ty::IntRange;
        norn_testkit::finite::check_property([i64::MIN, 0, i64::MAX], |x| {
            let path = |property: &str| ReadPath {
                alias: "event".into(),
                hops: Vec::new(),
                property: PropertyId(property.into()),
            };
            let read = |id, name| Let {
                id: vid(id),
                ty: CoreType::Int(IntRange {
                    lo: i64::MIN,
                    hi: i64::MAX,
                }),
                op: Op::Read { path: path(name) },
            };
            let lets = vec![
                read(12, "z"),
                read(4, "ignored"),
                read(7, "a"),
                Let {
                    id: vid(18),
                    ty: CoreType::Bool,
                    op: Op::Bin {
                        fun: BinOp::Gt,
                        lhs: vid(7),
                        rhs: vid(12),
                    },
                },
            ];
            let mut admitted = admit_core(program(lets.clone(), 18), &core_env())
                .unwrap_or_else(|_| unreachable!("typed signed comparison"));
            let Some(plan) = &admitted.compiled().predicate else {
                unreachable!("direct comparison expected")
            };
            let reads = BTreeMap::from([
                (path("z"), Value::Int(0)),
                (path("ignored"), Value::Int(1)),
                (path("a"), Value::Int(x)),
            ]);
            let expected = reads.keys().cloned().collect::<BTreeSet<_>>();
            let data = ValidatedInputs::new(&admitted, vec![], reads)
                .unwrap_or_else(|_| unreachable!("three integer inputs"));
            assert!(plan.evaluate(&data, 9).is_none());
            let Some(report) = plan.evaluate(&data, 10) else {
                unreachable!("complete comparison")
            };
            assert_eq!(report.exit, EvalExit::Value(Value::Bool(x > 0)));
            assert_eq!(report.fuel_used, 10);
            assert_eq!(report.executed_reads.reads, expected);
            assert!(report.executed_reads.exists.is_empty());
            let owned = norn_ir::v2::core::Footprint::from(report.executed_reads.clone());
            let Ok(serialized) = serde_json::to_value(report.executed_reads.as_ref()) else {
                unreachable!("serializable observation")
            };
            assert_eq!(
                serde_json::from_value::<norn_ir::v2::core::Footprint>(serialized).ok(),
                Some(owned.clone())
            );
            assert_eq!(crate::ExecutedReads::from(owned), report.executed_reads);
            admitted.compiled.complete = None;
            let Ok(actual) = crate::eval(&admitted, &data) else {
                unreachable!("validated comparison")
            };
            assert_eq!(actual, report);
            assert!(
                std::ptr::eq(
                    actual.executed_reads.as_ref(),
                    report.executed_reads.as_ref()
                ),
                "direct observation missing"
            );
            assert_unsupported_predicates(&lets, &path);
            let other = admit_core(program(lets, 4), &core_env())
                .unwrap_or_else(|_| unreachable!("read result"));
            assert!(other.compiled().predicate.is_none());
            assert_eq!(
                crate::eval(&other, &data),
                Err(crate::ContractError::ProgramMismatch)
            );
        });
    }

    #[test]
    fn bounded_heterogeneous_record_list_is_total_and_oversized_traps() {
        let (rec_set, _) = record_let(
            2,
            vec![
                ("op", vid(0), CoreType::Text { max_bytes: 3 }),
                ("key", vid(1), CoreType::Text { max_bytes: 65_536 }),
            ],
        );
        let (rec_tr, _) = record_let(
            6,
            vec![
                ("op", vid(3), CoreType::Text { max_bytes: 10 }),
                ("key", vid(4), CoreType::Text { max_bytes: 65_536 }),
                ("transition", vid(5), CoreType::Text { max_bytes: 5 }),
            ],
        );
        let base_lets = vec![
            text_lit(0, "set"),
            text_read(1, "event", "id"),
            rec_set,
            text_lit(3, "transition"),
            text_read(4, "event", "id"),
            text_lit(5, "count"),
            rec_tr,
        ];
        let mut bounded_lets = base_lets.clone();
        bounded_lets.push(Let {
            id: vid(7),
            ty: CoreType::List {
                elem: Box::new(CoreType::JsonExt),
                max_len: 2,
            },
            op: Op::List {
                items: vec![vid(2), vid(6)],
            },
        });
        let admitted = admit_core(program(bounded_lets, 7), &core_env())
            .expect("bounded heterogeneous list admits");
        assert_eq!(admitted.totality(), Totality::Total);

        let mut oversized_lets = base_lets;
        oversized_lets.push(Let {
            id: vid(7),
            ty: CoreType::List {
                elem: Box::new(CoreType::JsonExt),
                max_len: 3,
            },
            op: Op::List {
                items: vec![vid(2), vid(6), vid(2)],
            },
        });
        let oversized_core =
            admit_core(program(oversized_lets, 7), &core_env()).expect("oversized list analyzes");
        assert_eq!(
            oversized_core.totality(),
            Totality::Fallible {
                kinds: BTreeSet::from([TrapKind::ListTooLong]),
                over_budget: false,
            }
        );
    }

    #[test]
    fn conditional_record_or_empty_list_is_total() {
        let (rec, rec_ty) = record_let(
            3,
            vec![
                ("op", vid(1), CoreType::Text { max_bytes: 3 }),
                ("key", vid(2), CoreType::Text { max_bytes: 65_536 }),
            ],
        );
        let cond_prog = program(
            vec![
                Let {
                    id: vid(0),
                    ty: CoreType::Bool,
                    op: Op::Read {
                        path: ReadPath {
                            alias: "event".to_owned(),
                            hops: Vec::new(),
                            property: PropertyId("flag".to_owned()),
                        },
                    },
                },
                Let {
                    id: vid(6),
                    ty: CoreType::List {
                        elem: Box::new(CoreType::JsonExt),
                        max_len: 1,
                    },
                    op: Op::If {
                        cond: vid(0),
                        then: Block {
                            lets: vec![
                                text_lit(1, "set"),
                                text_read(2, "event", "id"),
                                rec,
                                Let {
                                    id: vid(4),
                                    ty: CoreType::List {
                                        elem: Box::new(rec_ty),
                                        max_len: 1,
                                    },
                                    op: Op::List {
                                        items: vec![vid(3)],
                                    },
                                },
                            ],
                            result: vid(4),
                        },
                        otherwise: Block {
                            lets: vec![Let {
                                id: vid(5),
                                ty: CoreType::List {
                                    elem: Box::new(CoreType::JsonExt),
                                    max_len: 0,
                                },
                                op: Op::List { items: Vec::new() },
                            }],
                            result: vid(5),
                        },
                    },
                },
            ],
            6,
        );
        let admitted = admit_core(cond_prog, &core_env()).expect("conditional list admits");
        assert_eq!(admitted.totality(), Totality::Total);
    }

    #[test]
    fn opaque_json_list_still_traps_with_list_too_long() {
        let opaque_prog = program(
            vec![
                Let {
                    id: vid(0),
                    ty: CoreType::JsonExt,
                    op: Op::Read {
                        path: ReadPath {
                            alias: "event".to_owned(),
                            hops: Vec::new(),
                            property: PropertyId("raw".to_owned()),
                        },
                    },
                },
                Let {
                    id: vid(1),
                    ty: CoreType::List {
                        elem: Box::new(CoreType::JsonExt),
                        max_len: 1,
                    },
                    op: Op::List {
                        items: vec![vid(0)],
                    },
                },
            ],
            1,
        );
        let opaque_core = admit_core(opaque_prog, &core_env()).expect("opaque json analyzes");
        assert_eq!(
            opaque_core.totality(),
            Totality::Fallible {
                kinds: BTreeSet::from([TrapKind::ListTooLong]),
                over_budget: false,
            }
        );
    }

    #[test]
    fn collect_match_table_enforces_canonical_byte_limit() {
        let bool_read = Let {
            id: vid(0),
            ty: CoreType::Bool,
            op: Op::Read {
                path: ReadPath {
                    alias: "event".to_owned(),
                    hops: Vec::new(),
                    property: PropertyId("flag".to_owned()),
                },
            },
        };
        let build_collect = |item_let: Let, elem_ty: CoreType| -> CoreProgram {
            let mut arms = IdxVec::new();
            for _ in 0..3 {
                arms.push(Arm {
                    pats: vec![Pat::Wild],
                    guard: None,
                    body: Block {
                        lets: Vec::new(),
                        result: vid(1),
                    },
                })
                .expect("push arm");
            }
            let mut tables = IdxVec::new();
            tables
                .push(MatchTable {
                    hit_policy: HitPolicyV3::Collect,
                    columns: vec![CoreType::Bool],
                    arms,
                })
                .expect("push table");
            CoreProgram {
                params: IdxVec::new(),
                tables,
                body: Block {
                    lets: vec![
                        bool_read.clone(),
                        item_let,
                        Let {
                            id: vid(2),
                            ty: CoreType::List {
                                elem: Box::new(elem_ty),
                                max_len: 3,
                            },
                            op: Op::Match {
                                table: TableId::from_raw(0),
                                scrutinees: vec![vid(0)],
                            },
                        },
                    ],
                    result: vid(2),
                },
            }
        };

        let oversized = build_collect(
            text_read(1, "event", "id"),
            CoreType::Text { max_bytes: 65_536 },
        );
        let oversized_core =
            admit_core(oversized, &core_env()).expect("oversized collect analyzes");
        assert_eq!(
            oversized_core.totality(),
            Totality::Fallible {
                kinds: BTreeSet::from([TrapKind::ListTooLong]),
                over_budget: false,
            }
        );

        let bounded = build_collect(text_lit(1, "ok"), CoreType::Text { max_bytes: 2 });
        let bounded_core = admit_core(bounded, &core_env()).expect("bounded collect admits");
        assert_eq!(bounded_core.totality(), Totality::Total);
    }
}
