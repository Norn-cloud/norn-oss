//! Zero-allocation join probes, index caches, aggregates, and expression filters.

use std::collections::{BTreeMap, BTreeSet};

use crate::plan_program::{
    CompiledAtom, CompiledExpr, CompiledHeadTerm, CompiledRule, CompiledSlot, FilterClause,
    ProbeKind,
};
use crate::program::{
    ArithOp, BudgetResource, CompareOp, HeadAggregate, SurfaceBudget, SurfaceError, SurfaceResult,
    SurfaceValue,
};
use crate::storage::{MultiColIndex, PackedRelation, SingleColCsr, UnaryBitset, ValueInterner};

#[derive(Default)]
pub(crate) struct PerRelationIndex {
    pub(crate) unary_bitset: Option<UnaryBitset>,
    pub(crate) single_cols: BTreeMap<usize, SingleColCsr>,
    pub(crate) multi_cols: BTreeMap<Vec<usize>, MultiColIndex>,
}

pub(crate) struct RelationIndexes {
    pub(crate) entries: Vec<PerRelationIndex>,
}

impl RelationIndexes {
    pub(crate) fn new(count: usize) -> Self {
        let mut entries = Vec::with_capacity(count);
        for _ in 0..count {
            entries.push(PerRelationIndex::default());
        }
        Self { entries }
    }

    pub(crate) fn invalidate(&mut self, rel_id: usize) {
        if let Some(entry) = self.entries.get_mut(rel_id) {
            entry.unary_bitset = None;
            entry.single_cols.clear();
            entry.multi_cols.clear();
        }
    }

    pub(crate) fn ensure_for_atom(
        &mut self,
        atom: &CompiledAtom,
        table: &PackedRelation,
        universe: usize,
    ) {
        let Some(entry) = self.entries.get_mut(atom.rel_id) else {
            return;
        };
        match &atom.probe {
            ProbeKind::FullScan => {}
            ProbeKind::FullMatch => {
                if table.arity() == 1 && entry.unary_bitset.is_none() {
                    entry.unary_bitset = Some(UnaryBitset::from_relation(table, universe));
                }
            }
            ProbeKind::SingleCol { col } => {
                entry
                    .single_cols
                    .entry(*col)
                    .or_insert_with(|| SingleColCsr::build(table, *col, universe));
            }
            ProbeKind::MultiCol { cols } => {
                entry
                    .multi_cols
                    .entry(cols.clone())
                    .or_insert_with(|| MultiColIndex::build(table, cols));
            }
        }
    }
}

pub(crate) struct Meter {
    budget: SurfaceBudget,
    steps: usize,
    rounds: usize,
    derived_facts: usize,
}

impl Meter {
    pub(crate) const fn new(budget: SurfaceBudget) -> Self {
        Self {
            budget,
            steps: 0,
            rounds: 0,
            derived_facts: 0,
        }
    }

    pub(crate) fn step(&mut self, amount: usize) -> SurfaceResult<()> {
        let next = self
            .steps
            .checked_add(amount)
            .ok_or(SurfaceError::BudgetExhausted {
                resource: BudgetResource::Steps,
                limit: self.budget.max_steps,
            })?;
        if next > self.budget.max_steps {
            return Err(SurfaceError::BudgetExhausted {
                resource: BudgetResource::Steps,
                limit: self.budget.max_steps,
            });
        }
        self.steps = next;
        Ok(())
    }

    pub(crate) fn round(&mut self) -> SurfaceResult<()> {
        let next = self
            .rounds
            .checked_add(1)
            .ok_or(SurfaceError::BudgetExhausted {
                resource: BudgetResource::Rounds,
                limit: self.budget.max_rounds,
            })?;
        if next > self.budget.max_rounds {
            return Err(SurfaceError::BudgetExhausted {
                resource: BudgetResource::Rounds,
                limit: self.budget.max_rounds,
            });
        }
        self.rounds = next;
        Ok(())
    }

    pub(crate) fn derived(&mut self, added: usize) -> SurfaceResult<()> {
        let next = self
            .derived_facts
            .checked_add(added)
            .ok_or(SurfaceError::BudgetExhausted {
                resource: BudgetResource::DerivedFacts,
                limit: self.budget.max_derived_facts,
            })?;
        if next > self.budget.max_derived_facts {
            return Err(SurfaceError::BudgetExhausted {
                resource: BudgetResource::DerivedFacts,
                limit: self.budget.max_derived_facts,
            });
        }
        self.derived_facts = next;
        Ok(())
    }
}

#[derive(Default)]
pub(crate) struct StagedBuffers {
    pub(crate) by_rel: BTreeMap<usize, (Vec<u32>, usize)>,
}

impl StagedBuffers {
    pub(crate) fn push_row(&mut self, rel_id: usize, row: &[u32]) {
        let entry = self.by_rel.entry(rel_id).or_default();
        entry.0.extend_from_slice(row);
        entry.1 = entry.1.saturating_add(1);
    }
}

#[derive(Default)]
pub(crate) struct AggregateCollector {
    seen_solutions: BTreeSet<Vec<u32>>,
    groups: BTreeMap<Vec<u32>, Vec<Vec<u32>>>,
}

impl AggregateCollector {
    pub(crate) fn record(
        &mut self,
        rule: &CompiledRule,
        bindings: &[Option<u32>],
        const_ids: &BTreeMap<SurfaceValue, u32>,
    ) -> SurfaceResult<()> {
        let mut sol = Vec::with_capacity(rule.num_vars);
        for slot in bindings {
            sol.push(slot.unwrap_or(0));
        }
        if !self.seen_solutions.insert(sol) {
            return Ok(());
        }
        let mut key = Vec::new();
        let mut agg_vals = Vec::new();
        for term in &rule.head_terms {
            match term {
                CompiledHeadTerm::Var(var) => {
                    let id = bindings.get(*var).copied().flatten().ok_or_else(|| {
                        SurfaceError::InvalidProgram {
                            message: "unbound head variable during aggregation".to_owned(),
                        }
                    })?;
                    key.push(id);
                }
                CompiledHeadTerm::Const(value) => {
                    let id = const_ids.get(value).copied().ok_or_else(|| {
                        SurfaceError::InvalidProgram {
                            message: "missing interned head constant".to_owned(),
                        }
                    })?;
                    key.push(id);
                }
                CompiledHeadTerm::Aggregate { var, .. } => {
                    let id = bindings.get(*var).copied().flatten().ok_or_else(|| {
                        SurfaceError::InvalidProgram {
                            message: "unbound aggregate variable".to_owned(),
                        }
                    })?;
                    agg_vals.push(id);
                }
            }
        }
        let group = self
            .groups
            .entry(key)
            .or_insert_with(|| vec![Vec::new(); agg_vals.len()]);
        for (bucket, id) in group.iter_mut().zip(agg_vals) {
            bucket.push(id);
        }
        Ok(())
    }

    pub(crate) fn flush(
        self,
        rule: &CompiledRule,
        interner: &mut ValueInterner,
        staged: &mut StagedBuffers,
    ) -> SurfaceResult<()> {
        let mut row = Vec::with_capacity(rule.head_terms.len());
        for (key, buckets) in self.groups {
            row.clear();
            let mut key_iter = key.into_iter();
            let mut bucket_iter = buckets.into_iter();
            for term in &rule.head_terms {
                match term {
                    CompiledHeadTerm::Var(_) | CompiledHeadTerm::Const(_) => {
                        if let Some(id) = key_iter.next() {
                            row.push(id);
                        }
                    }
                    CompiledHeadTerm::Aggregate { aggregate, .. } => {
                        let ids = bucket_iter.next().unwrap_or_default();
                        let computed = fold_aggregate(*aggregate, &ids, interner)?;
                        let id = interner.intern_i64(computed)?;
                        row.push(id);
                    }
                }
            }
            staged.push_row(rule.head_rel, &row);
        }
        Ok(())
    }
}

fn fold_aggregate(
    aggregate: HeadAggregate,
    ids: &[u32],
    interner: &ValueInterner,
) -> SurfaceResult<i64> {
    if aggregate == HeadAggregate::Count {
        let distinct: BTreeSet<u32> = ids.iter().copied().collect();
        return Ok(i64::try_from(distinct.len()).unwrap_or(i64::MAX));
    }
    let mut ints = Vec::with_capacity(ids.len());
    for &id in ids {
        match interner.get(id) {
            Some(SurfaceValue::Integer(n)) => ints.push(*n),
            Some(SurfaceValue::String(_)) | None => {
                return Err(SurfaceError::InvalidProgram {
                    message: format!("`{}` requires integer values", aggregate.as_str()),
                });
            }
        }
    }
    match aggregate {
        HeadAggregate::Count => Ok(i64::try_from(ints.len()).unwrap_or(i64::MAX)),
        HeadAggregate::Sum => {
            let mut acc = 0_i64;
            for n in ints {
                acc = acc
                    .checked_add(n)
                    .ok_or_else(|| SurfaceError::InvalidProgram {
                        message: "integer overflow in `sum` aggregate".to_owned(),
                    })?;
            }
            Ok(acc)
        }
        HeadAggregate::Min => ints
            .into_iter()
            .min()
            .ok_or_else(|| SurfaceError::InvalidProgram {
                message: "empty group in `min` aggregate".to_owned(),
            }),
        HeadAggregate::Max => ints
            .into_iter()
            .max()
            .ok_or_else(|| SurfaceError::InvalidProgram {
                message: "empty group in `max` aggregate".to_owned(),
            }),
    }
}

pub(crate) struct Scratch {
    pub(crate) bindings: Vec<Option<u32>>,
    pub(crate) unbind: Vec<usize>,
    pub(crate) key_buf: Vec<u32>,
    pub(crate) head_buf: Vec<u32>,
}

impl Scratch {
    pub(crate) fn new(num_vars: usize, head_arity: usize) -> Self {
        Self {
            bindings: vec![None; num_vars],
            unbind: Vec::with_capacity(num_vars),
            key_buf: Vec::with_capacity(8),
            head_buf: Vec::with_capacity(head_arity),
        }
    }
}

pub(crate) struct JoinRead<'a> {
    pub(crate) tables: &'a [PackedRelation],
    pub(crate) indexes: &'a RelationIndexes,
    pub(crate) const_ids: &'a BTreeMap<SurfaceValue, u32>,
}

pub(crate) struct JoinWrite<'a> {
    pub(crate) interner: &'a mut ValueInterner,
    pub(crate) meter: &'a mut Meter,
    pub(crate) scratch: &'a mut Scratch,
    pub(crate) staged: &'a mut StagedBuffers,
    pub(crate) agg: &'a mut Option<AggregateCollector>,
}

impl JoinRead<'_> {
    pub(crate) fn join_step(
        &self,
        rule: &CompiledRule,
        plan: &[CompiledAtom],
        pos: usize,
        delta_first: Option<&PackedRelation>,
        write: &mut JoinWrite<'_>,
    ) -> SurfaceResult<()> {
        let Some(atom) = plan.get(pos) else {
            return self.finish_body(rule, write);
        };
        if pos == 0
            && let Some(delta_table) = delta_first
        {
            return self.scan_table(rule, plan, pos, atom, delta_table, delta_first, write);
        }
        let Some(table) = self.tables.get(atom.rel_id) else {
            return Ok(());
        };
        if table.is_empty() {
            return Ok(());
        }
        match &atom.probe {
            ProbeKind::FullMatch => {
                write.meter.step(1)?;
                write.scratch.key_buf.clear();
                if fill_full_key(
                    atom,
                    self.const_ids,
                    &write.scratch.bindings,
                    &mut write.scratch.key_buf,
                ) && self.relation_contains(atom.rel_id, &write.scratch.key_buf)
                {
                    self.join_step(rule, plan, pos.saturating_add(1), delta_first, write)?;
                }
                Ok(())
            }
            ProbeKind::SingleCol { col } => {
                self.probe_single_col(rule, plan, pos, atom, *col, table, delta_first, write)
            }
            ProbeKind::MultiCol { cols } => {
                self.probe_multi_col(rule, plan, pos, atom, cols, table, delta_first, write)
            }
            ProbeKind::FullScan => {
                self.scan_table(rule, plan, pos, atom, table, delta_first, write)
            }
        }
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "probe helpers thread borrowed join tables and scratch state without allocation"
    )]
    fn scan_table(
        &self,
        rule: &CompiledRule,
        plan: &[CompiledAtom],
        pos: usize,
        atom: &CompiledAtom,
        table: &PackedRelation,
        delta_first: Option<&PackedRelation>,
        write: &mut JoinWrite<'_>,
    ) -> SurfaceResult<()> {
        for row_idx in 0..table.len() {
            write.meter.step(1)?;
            let Some(row) = table.row(row_idx) else {
                continue;
            };
            self.try_row(rule, plan, pos, atom, row, delta_first, write)?;
        }
        Ok(())
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "probe helpers thread borrowed join tables and scratch state without allocation"
    )]
    fn probe_single_col(
        &self,
        rule: &CompiledRule,
        plan: &[CompiledAtom],
        pos: usize,
        atom: &CompiledAtom,
        col: usize,
        table: &PackedRelation,
        delta_first: Option<&PackedRelation>,
        write: &mut JoinWrite<'_>,
    ) -> SurfaceResult<()> {
        let Some(key_id) =
            slot_bound_id(atom.slots.get(col), self.const_ids, &write.scratch.bindings)
        else {
            return Ok(());
        };
        let candidates = self
            .indexes
            .entries
            .get(atom.rel_id)
            .and_then(|idx| idx.single_cols.get(&col))
            .map_or(&[][..], |csr| csr.lookup(key_id));
        for &raw_idx in candidates {
            write.meter.step(1)?;
            let Ok(row_idx) = usize::try_from(raw_idx) else {
                continue;
            };
            let Some(row) = table.row(row_idx) else {
                continue;
            };
            self.try_row(rule, plan, pos, atom, row, delta_first, write)?;
        }
        Ok(())
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "probe helpers thread borrowed join tables and scratch state without allocation"
    )]
    fn probe_multi_col(
        &self,
        rule: &CompiledRule,
        plan: &[CompiledAtom],
        pos: usize,
        atom: &CompiledAtom,
        cols: &[usize],
        table: &PackedRelation,
        delta_first: Option<&PackedRelation>,
        write: &mut JoinWrite<'_>,
    ) -> SurfaceResult<()> {
        write.scratch.key_buf.clear();
        for &col in cols {
            let Some(id) =
                slot_bound_id(atom.slots.get(col), self.const_ids, &write.scratch.bindings)
            else {
                return Ok(());
            };
            write.scratch.key_buf.push(id);
        }
        let Some(multi) = self
            .indexes
            .entries
            .get(atom.rel_id)
            .and_then(|idx| idx.multi_cols.get(cols))
        else {
            return Ok(());
        };
        let range = multi.lookup_range(&write.scratch.key_buf);
        for idx in range {
            write.meter.step(1)?;
            let Some(row_idx) = multi.row_id_at(idx) else {
                continue;
            };
            let Some(row) = table.row(row_idx) else {
                continue;
            };
            self.try_row(rule, plan, pos, atom, row, delta_first, write)?;
        }
        Ok(())
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "row unification threads borrowed join state without heap allocation"
    )]
    fn try_row(
        &self,
        rule: &CompiledRule,
        plan: &[CompiledAtom],
        pos: usize,
        atom: &CompiledAtom,
        row: &[u32],
        delta_first: Option<&PackedRelation>,
        write: &mut JoinWrite<'_>,
    ) -> SurfaceResult<()> {
        let mark = write.scratch.unbind.len();
        if unify_row(
            atom,
            row,
            self.const_ids,
            &mut write.scratch.bindings,
            &mut write.scratch.unbind,
        ) {
            let res = self.join_step(rule, plan, pos.saturating_add(1), delta_first, write);
            rollback(&mut write.scratch.bindings, &mut write.scratch.unbind, mark);
            res?;
        }
        Ok(())
    }

    fn finish_body(&self, rule: &CompiledRule, write: &mut JoinWrite<'_>) -> SurfaceResult<()> {
        let eq_mark = write.scratch.unbind.len();
        for eq in &rule.eq_bindings {
            write.meter.step(1)?;
            let Some(val) = eval_expr(&eq.expr, &write.scratch.bindings, write.interner)? else {
                rollback(
                    &mut write.scratch.bindings,
                    &mut write.scratch.unbind,
                    eq_mark,
                );
                return Ok(());
            };
            let id = write.interner.intern(val)?;
            if let Some(slot) = write.scratch.bindings.get_mut(eq.target_var) {
                match *slot {
                    Some(existing) if existing != id => {
                        rollback(
                            &mut write.scratch.bindings,
                            &mut write.scratch.unbind,
                            eq_mark,
                        );
                        return Ok(());
                    }
                    Some(_) => {}
                    None => {
                        *slot = Some(id);
                        write.scratch.unbind.push(eq.target_var);
                    }
                }
            }
        }
        let res = self.eval_filters_and_emit(rule, write);
        rollback(
            &mut write.scratch.bindings,
            &mut write.scratch.unbind,
            eq_mark,
        );
        res
    }

    fn eval_filters_and_emit(
        &self,
        rule: &CompiledRule,
        write: &mut JoinWrite<'_>,
    ) -> SurfaceResult<()> {
        for filter in &rule.filters {
            write.meter.step(1)?;
            if !eval_filter(filter, &write.scratch.bindings, write.interner)? {
                return Ok(());
            }
        }
        for neg in &rule.negative {
            write.meter.step(1)?;
            if self.negated_atom_matches(neg, &write.scratch.bindings, &mut write.scratch.key_buf) {
                return Ok(());
            }
        }
        if let Some(collector) = write.agg.as_mut() {
            return collector.record(rule, &write.scratch.bindings, self.const_ids);
        }
        write.scratch.head_buf.clear();
        for term in &rule.head_terms {
            match term {
                CompiledHeadTerm::Var(var) => {
                    let Some(id) = write.scratch.bindings.get(*var).copied().flatten() else {
                        return Err(SurfaceError::InvalidProgram {
                            message: "unbound head variable".to_owned(),
                        });
                    };
                    write.scratch.head_buf.push(id);
                }
                CompiledHeadTerm::Const(value) => {
                    let Some(&id) = self.const_ids.get(value) else {
                        return Err(SurfaceError::InvalidProgram {
                            message: "missing interned head constant".to_owned(),
                        });
                    };
                    write.scratch.head_buf.push(id);
                }
                CompiledHeadTerm::Aggregate { .. } => {
                    return Err(SurfaceError::InvalidProgram {
                        message: "unexpected aggregate in plain rule head".to_owned(),
                    });
                }
            }
        }
        write
            .staged
            .push_row(rule.head_rel, &write.scratch.head_buf);
        Ok(())
    }

    fn relation_contains(&self, rel_id: usize, key: &[u32]) -> bool {
        if let [single] = *key
            && let Some(bitset) = self
                .indexes
                .entries
                .get(rel_id)
                .and_then(|idx| idx.unary_bitset.as_ref())
        {
            return bitset.contains_id(single);
        }
        self.tables
            .get(rel_id)
            .is_some_and(|table| table.contains_row(key))
    }

    fn negated_atom_matches(
        &self,
        atom: &CompiledAtom,
        bindings: &[Option<u32>],
        key_buf: &mut Vec<u32>,
    ) -> bool {
        let Some(table) = self.tables.get(atom.rel_id) else {
            return false;
        };
        if table.is_empty() {
            return false;
        }
        match &atom.probe {
            ProbeKind::FullMatch => {
                key_buf.clear();
                fill_full_key(atom, self.const_ids, bindings, key_buf)
                    && self.relation_contains(atom.rel_id, key_buf)
            }
            ProbeKind::SingleCol { col } => {
                let Some(key_id) = slot_bound_id(atom.slots.get(*col), self.const_ids, bindings)
                else {
                    return false;
                };
                let candidates = self
                    .indexes
                    .entries
                    .get(atom.rel_id)
                    .and_then(|idx| idx.single_cols.get(col))
                    .map_or(&[][..], |csr| csr.lookup(key_id));
                for &raw_idx in candidates {
                    if let Ok(row_idx) = usize::try_from(raw_idx)
                        && let Some(row) = table.row(row_idx)
                        && row_matches_bound(atom, row, self.const_ids, bindings)
                    {
                        return true;
                    }
                }
                false
            }
            ProbeKind::MultiCol { cols } => {
                key_buf.clear();
                for &col in cols {
                    let Some(id) = slot_bound_id(atom.slots.get(col), self.const_ids, bindings)
                    else {
                        return false;
                    };
                    key_buf.push(id);
                }
                let Some(multi) = self
                    .indexes
                    .entries
                    .get(atom.rel_id)
                    .and_then(|idx| idx.multi_cols.get(cols))
                else {
                    return false;
                };
                for idx in multi.lookup_range(key_buf) {
                    if let Some(row_idx) = multi.row_id_at(idx)
                        && let Some(row) = table.row(row_idx)
                        && row_matches_bound(atom, row, self.const_ids, bindings)
                    {
                        return true;
                    }
                }
                false
            }
            ProbeKind::FullScan => {
                for row_idx in 0..table.len() {
                    if let Some(row) = table.row(row_idx)
                        && row_matches_bound(atom, row, self.const_ids, bindings)
                    {
                        return true;
                    }
                }
                false
            }
        }
    }
}

fn slot_bound_id(
    slot: Option<&CompiledSlot>,
    const_ids: &BTreeMap<SurfaceValue, u32>,
    bindings: &[Option<u32>],
) -> Option<u32> {
    match slot? {
        CompiledSlot::Const(value) => const_ids.get(value).copied(),
        CompiledSlot::Var(var) => bindings.get(*var).copied().flatten(),
        CompiledSlot::Wildcard => None,
    }
}

fn fill_full_key(
    atom: &CompiledAtom,
    const_ids: &BTreeMap<SurfaceValue, u32>,
    bindings: &[Option<u32>],
    key_buf: &mut Vec<u32>,
) -> bool {
    for slot in &atom.slots {
        match slot {
            CompiledSlot::Const(value) => {
                let Some(&id) = const_ids.get(value) else {
                    return false;
                };
                key_buf.push(id);
            }
            CompiledSlot::Var(var) => {
                let Some(id) = bindings.get(*var).copied().flatten() else {
                    return false;
                };
                key_buf.push(id);
            }
            CompiledSlot::Wildcard => return false,
        }
    }
    true
}

fn row_matches_bound(
    atom: &CompiledAtom,
    row: &[u32],
    const_ids: &BTreeMap<SurfaceValue, u32>,
    bindings: &[Option<u32>],
) -> bool {
    for (slot, &cell) in atom.slots.iter().zip(row.iter()) {
        match slot {
            CompiledSlot::Wildcard => {}
            CompiledSlot::Const(value) => {
                if const_ids.get(value).copied() != Some(cell) {
                    return false;
                }
            }
            CompiledSlot::Var(var) => {
                if bindings.get(*var).copied().flatten() != Some(cell) {
                    return false;
                }
            }
        }
    }
    true
}

fn unify_row(
    atom: &CompiledAtom,
    row: &[u32],
    const_ids: &BTreeMap<SurfaceValue, u32>,
    bindings: &mut [Option<u32>],
    unbind: &mut Vec<usize>,
) -> bool {
    let mark = unbind.len();
    for (slot, &cell) in atom.slots.iter().zip(row.iter()) {
        match slot {
            CompiledSlot::Wildcard => {}
            CompiledSlot::Const(value) => {
                if const_ids.get(value).copied() != Some(cell) {
                    rollback(bindings, unbind, mark);
                    return false;
                }
            }
            CompiledSlot::Var(var) => match bindings.get_mut(*var) {
                Some(Some(existing)) if *existing != cell => {
                    rollback(bindings, unbind, mark);
                    return false;
                }
                Some(Some(_)) => {}
                Some(slot_ref @ None) => {
                    *slot_ref = Some(cell);
                    unbind.push(*var);
                }
                None => {
                    rollback(bindings, unbind, mark);
                    return false;
                }
            },
        }
    }
    true
}

fn rollback(bindings: &mut [Option<u32>], unbind: &mut Vec<usize>, mark: usize) {
    while unbind.len() > mark {
        if let Some(var) = unbind.pop()
            && let Some(slot) = bindings.get_mut(var)
        {
            *slot = None;
        }
    }
}

fn eval_expr(
    expr: &CompiledExpr,
    bindings: &[Option<u32>],
    interner: &ValueInterner,
) -> SurfaceResult<Option<SurfaceValue>> {
    match expr {
        CompiledExpr::Var(var) => Ok(bindings
            .get(*var)
            .copied()
            .flatten()
            .and_then(|id| interner.get(id))
            .cloned()),
        CompiledExpr::Const(value) => Ok(Some(value.clone())),
        CompiledExpr::Binary { op, left, right } => {
            let Some(SurfaceValue::Integer(lhs)) = eval_expr(left, bindings, interner)? else {
                return Ok(None);
            };
            let Some(SurfaceValue::Integer(rhs)) = eval_expr(right, bindings, interner)? else {
                return Ok(None);
            };
            let computed = match op {
                ArithOp::Add => lhs.checked_add(rhs),
                ArithOp::Sub => lhs.checked_sub(rhs),
                ArithOp::Mul => lhs.checked_mul(rhs),
                ArithOp::Div => lhs.checked_div(rhs),
            };
            Ok(computed.map(SurfaceValue::Integer))
        }
    }
}

fn eval_filter(
    filter: &FilterClause,
    bindings: &[Option<u32>],
    interner: &ValueInterner,
) -> SurfaceResult<bool> {
    match filter {
        FilterClause::Compare { op, left, right } => {
            let (Some(lhs), Some(rhs)) = (
                eval_expr(left, bindings, interner)?,
                eval_expr(right, bindings, interner)?,
            ) else {
                return Ok(false);
            };
            Ok(match op {
                CompareOp::Eq => lhs == rhs,
                CompareOp::Ne => lhs != rhs,
                CompareOp::Lt => compare_same_type(&lhs, &rhs) == Some(std::cmp::Ordering::Less),
                CompareOp::Le => matches!(
                    compare_same_type(&lhs, &rhs),
                    Some(std::cmp::Ordering::Less | std::cmp::Ordering::Equal)
                ),
                CompareOp::Gt => compare_same_type(&lhs, &rhs) == Some(std::cmp::Ordering::Greater),
                CompareOp::Ge => matches!(
                    compare_same_type(&lhs, &rhs),
                    Some(std::cmp::Ordering::Greater | std::cmp::Ordering::Equal)
                ),
            })
        }
        FilterClause::StringOp {
            op,
            haystack,
            needle,
        } => {
            let (Some(SurfaceValue::String(h)), Some(SurfaceValue::String(n))) = (
                eval_expr(haystack, bindings, interner)?,
                eval_expr(needle, bindings, interner)?,
            ) else {
                return Ok(false);
            };
            Ok(op.eval(h.as_ref(), n.as_ref()))
        }
    }
}

fn compare_same_type(lhs: &SurfaceValue, rhs: &SurfaceValue) -> Option<std::cmp::Ordering> {
    match (lhs, rhs) {
        (SurfaceValue::Integer(a), SurfaceValue::Integer(b)) => Some(a.cmp(b)),
        (SurfaceValue::String(a), SurfaceValue::String(b)) => Some(a.cmp(b)),
        (SurfaceValue::Integer(_), SurfaceValue::String(_))
        | (SurfaceValue::String(_), SurfaceValue::Integer(_)) => None,
    }
}
