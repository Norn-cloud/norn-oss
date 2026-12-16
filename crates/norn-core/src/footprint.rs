#![doc = " Read footprints: the may-read prefetch set, the result's data and control"]
#![doc = " dependencies, and the link hops both traverse. A read through an alias the"]
#![doc = " environment does not declare fails closed to a whole-alias footprint."]

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::LinkId;
use norn_ir::v2::core::{Block, CoreProgram, Footprint, FootprintMap, Op, ReadPath, ReadSource};
use norn_ir::v2::idx::{TableId, ValueId};

use crate::tally;

#[doc = " Read paths grouped by source, with fail-closed aliases and link hops."]
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReadSet {
    pub by_source: FootprintMap,
    #[doc = " Aliases the environment does not declare: the whole alias is read."]
    pub whole_aliases: BTreeSet<String>,
    #[doc = " Every link-hop prefix a path traverses, per alias."]
    pub link_hops: BTreeSet<(String, Vec<LinkId>)>,
}

impl ReadSet {
    fn classify(paths: &Footprint, aliases: &BTreeMap<String, ReadSource>) -> Self {
        let mut set = Self::default();
        for (path, exists) in paths
            .reads
            .iter()
            .map(|path| (path, false))
            .chain(paths.exists.iter().map(|path| (path, true)))
        {
            for len in 1..=path.hops.len() {
                if let Some(hops) = path.hops.get(..len) {
                    set.link_hops.insert((path.alias.clone(), hops.to_vec()));
                }
            }
            let Some(source) = aliases.get(&path.alias) else {
                set.whole_aliases.insert(path.alias.clone());
                continue;
            };
            let footprint = set.by_source.entry(*source).or_default();
            if exists {
                footprint.exists.insert(path.clone());
            } else {
                footprint.reads.insert(path.clone());
            }
        }
        set
    }

    fn holds(&self, path: &ReadPath, exists: bool) -> bool {
        self.whole_aliases.contains(&path.alias)
            || self.by_source.values().any(|footprint| {
                if exists {
                    footprint.exists.contains(path)
                } else {
                    footprint.reads.contains(path)
                }
            })
    }

    #[doc = " Whether every read and presence check of `executed` is in this set."]
    #[must_use]
    pub fn covers(&self, executed: &Footprint) -> bool {
        executed.reads.iter().all(|path| self.holds(path, false))
            && executed.exists.iter().all(|path| self.holds(path, true))
    }

    #[doc = " Whether `path` is covered as an existence probe without allocating a"]
    #[doc = " temporary [`Footprint`]."]
    pub(crate) fn covers_exists(&self, path: &ReadPath) -> bool {
        self.holds(path, true)
    }
}

#[doc = " The static footprints of one program."]
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Footprints {
    #[doc = " Every path any evaluation may read."]
    pub prefetch: ReadSet,
    #[doc = " The paths the result depends on, by data or control flow."]
    pub output: ReadSet,
}

fn union(a: &Footprint, b: &Footprint) -> Footprint {
    Footprint {
        reads: a.reads.union(&b.reads).cloned().collect(),
        exists: a.exists.union(&b.exists).cloned().collect(),
    }
}

fn opt_union(a: Option<Footprint>, b: Option<Footprint>) -> Option<Footprint> {
    match (a, b) {
        (None, other) | (other, None) => other,
        (Some(x), Some(y)) => Some(union(&x, &y)),
    }
}

pub(crate) fn infer(
    program: &CoreProgram,
    aliases: &BTreeMap<String, ReadSource>,
    trapping: &BTreeSet<ValueId>,
) -> Footprints {
    let mut all = Footprint::default();
    let mut blocks = vec![&program.body];
    for table in program.tables.iter() {
        for arm in table.arms.iter() {
            blocks.extend(arm.guard.iter());
            blocks.push(&arm.body);
        }
    }
    while let Some(block) = blocks.pop() {
        for binding in &block.lets {
            match &binding.op {
                Op::Read { path } => {
                    all.reads.insert(path.clone());
                }
                Op::Exists { path } => {
                    all.exists.insert(path.clone());
                }
                Op::If {
                    then, otherwise, ..
                } => blocks.extend([then, otherwise]),
                Op::Fold { step, .. } => blocks.push(step),
                Op::Const { .. }
                | Op::Param { .. }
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
                | Op::Tally { .. }
                | Op::ScaledBinary { .. }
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
    }
    if all.reads.is_empty() && all.exists.is_empty() {
        return Footprints::default();
    }
    let mut deps = Deps {
        program,
        trapping,
        by_value: BTreeMap::new(),
    };
    let (output, _) = deps.block(&program.body);
    Footprints {
        prefetch: ReadSet::classify(&all, aliases),
        output: ReadSet::classify(&output, aliases),
    }
}

struct Deps<'p> {
    program: &'p CoreProgram,
    trapping: &'p BTreeSet<ValueId>,
    by_value: BTreeMap<ValueId, Footprint>,
}

impl Deps<'_> {
    fn get(&self, id: ValueId) -> Footprint {
        self.by_value.get(&id).cloned().unwrap_or_default()
    }

    fn all(&self, ids: &[ValueId]) -> Footprint {
        ids.iter()
            .fold(Footprint::default(), |acc, id| union(&acc, &self.get(*id)))
    }

    fn is_trapping(&self, id: ValueId) -> bool {
        self.trapping.contains(&id)
    }

    fn block(&mut self, block: &Block) -> (Footprint, Option<Footprint>) {
        let mut traps: Option<Footprint> = None;
        for binding in &block.lets {
            let (footprint, nested_traps) = self.op(&binding.op);
            if self.is_trapping(binding.id) {
                traps = opt_union(traps, Some(footprint.clone()));
            }
            traps = opt_union(traps, nested_traps);
            self.by_value.insert(binding.id, footprint);
        }
        let result = self.get(block.result);
        let output = traps
            .as_ref()
            .map_or_else(|| result.clone(), |t| union(&result, t));
        (output, traps)
    }

    fn op(&mut self, op: &Op) -> (Footprint, Option<Footprint>) {
        match op {
            Op::Const { .. } | Op::Param { .. } | Op::ReadSetting { as_of: None, .. } => {
                (Footprint::default(), None)
            }
            Op::ReadSetting {
                as_of: Some(date), ..
            } => (self.get(*date), None),
            Op::Read { path } => (
                Footprint {
                    reads: BTreeSet::from([path.clone()]),
                    exists: BTreeSet::new(),
                },
                None,
            ),
            Op::Exists { path } => (
                Footprint {
                    reads: BTreeSet::new(),
                    exists: BTreeSet::from([path.clone()]),
                },
                None,
            ),
            Op::Un { arg: value, .. }
            | Op::Take { text: value, .. }
            | Op::Tokens { text: value, .. }
            | Op::Unwrap { value }
            | Op::Field { record: value, .. }
            | Op::Declassify { value, .. }
            | Op::Endorse { value, .. } => (self.get(*value), None),
            Op::Record { fields } => (
                self.all(&fields.values().copied().collect::<Vec<_>>()),
                None,
            ),
            Op::List { items } => (self.all(items), None),
            Op::Bin { .. }
            | Op::ListConcat { .. }
            | Op::ScaledBinary { .. }
            | Op::Div { .. }
            | Op::DateAddMonths { .. }
            | Op::StartsWith { .. }
            | Op::DaysBetween { .. }
            | Op::SecondsBetween { .. }
            | Op::AddDays { .. }
            | Op::AddSeconds { .. } => (self.binary_op(op), None),
            Op::Tally {
                list,
                filter,
                measure,
            } => {
                let operands: Vec<ValueId> = [
                    Some(*list),
                    filter.as_ref().map(|filter| filter.rhs),
                    tally::measure_rhs(measure),
                ]
                .into_iter()
                .flatten()
                .collect();
                (self.all(&operands), None)
            }
            Op::IntervalsOverlap {
                a_start,
                a_end,
                b_start,
                b_end,
            } => (self.all(&[*a_start, *a_end, *b_start, *b_end]), None),
            Op::ResolveLocalTimestamp {
                local,
                zone,
                policy,
            } => (self.all(&[*local, *zone, *policy]), None),
            Op::If {
                cond,
                then,
                otherwise,
            } => self.if_op(*cond, then, otherwise),
            Op::Match { table, scrutinees } => self.match_op(*table, scrutinees),
            Op::Fold {
                list,
                init,
                acc,
                elem,
                step,
            } => self.fold_op((*list, *init), (*acc, *elem), step),
        }
    }

    fn binary_op(&self, op: &Op) -> Footprint {
        let pair = match op {
            Op::Bin { lhs, rhs, .. }
            | Op::ListConcat { lhs, rhs }
            | Op::ScaledBinary { lhs, rhs, .. } => [*lhs, *rhs],
            Op::Div { num, den, .. } => [*num, *den],
            Op::DateAddMonths { date, months, .. } => [*date, *months],
            Op::StartsWith { text, prefix } => [*text, *prefix],
            Op::DaysBetween { from, to } | Op::SecondsBetween { from, to } => [*from, *to],
            Op::AddDays { date, days } => [*date, *days],
            Op::AddSeconds { instant, seconds } => [*instant, *seconds],
            Op::Const { .. }
            | Op::Param { .. }
            | Op::Read { .. }
            | Op::Exists { .. }
            | Op::Un { .. }
            | Op::Take { .. }
            | Op::Tokens { .. }
            | Op::Unwrap { .. }
            | Op::Field { .. }
            | Op::Declassify { .. }
            | Op::Endorse { .. }
            | Op::ReadSetting { .. }
            | Op::Record { .. }
            | Op::List { .. }
            | Op::Tally { .. }
            | Op::IntervalsOverlap { .. }
            | Op::ResolveLocalTimestamp { .. }
            | Op::If { .. }
            | Op::Match { .. }
            | Op::Fold { .. } => return Footprint::default(),
        };
        self.all(&pair)
    }

    fn if_op(
        &mut self,
        cond: ValueId,
        then: &Block,
        otherwise: &Block,
    ) -> (Footprint, Option<Footprint>) {
        let cond_fp = self.get(cond);
        let (then_fp, then_traps) = self.block(then);
        let (else_fp, else_traps) = self.block(otherwise);
        let both = union(&then_fp, &else_fp);
        let traps = opt_union(then_traps, else_traps).map(|fp| union(&cond_fp, &fp));
        (union(&cond_fp, &both), traps)
    }

    fn match_op(
        &mut self,
        table: TableId,
        scrutinees: &[ValueId],
    ) -> (Footprint, Option<Footprint>) {
        let scrut = self.all(scrutinees);
        let mut out = scrut.clone();
        let mut traps: Option<Footprint> = None;
        let program = self.program;
        if let Some(table) = program.tables.get(table) {
            let mut guard_prefix = Footprint::default();
            for arm in table.arms.iter() {
                if let Some(guard) = &arm.guard {
                    let (guard_fp, guard_traps) = self.block(guard);
                    out = union(&out, &guard_fp);
                    traps = opt_union(traps, guard_traps.map(|fp| union(&guard_prefix, &fp)));
                    guard_prefix = union(&guard_prefix, &guard_fp);
                }
                let (body_fp, body_traps) = self.block(&arm.body);
                out = union(&out, &body_fp);
                traps = opt_union(traps, body_traps.map(|fp| union(&guard_prefix, &fp)));
            }
        }
        (out, traps.map(|fp| union(&scrut, &fp)))
    }

    fn fold_op(
        &mut self,
        (list, init): (ValueId, ValueId),
        (acc, elem): (ValueId, ValueId),
        step: &Block,
    ) -> (Footprint, Option<Footprint>) {
        let items = self.get(list);
        let mut state = union(&items, &self.get(init));
        let mut traps: Option<Footprint> = None;
        loop {
            self.by_value.insert(acc, state.clone());
            self.by_value.insert(elem, items.clone());
            let (step_fp, step_traps) = self.block(step);
            let next_traps = opt_union(traps.clone(), step_traps.map(|fp| union(&state, &fp)));
            let next = union(&state, &step_fp);
            if next == state && next_traps == traps {
                break (state, traps);
            }
            state = next;
            traps = next_traps;
        }
    }
}
