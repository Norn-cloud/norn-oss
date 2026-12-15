//! Zero-allocation join probes, index caches, WCOJ triangle join, streaming aggregates, and expression filters.

use std::collections::{BTreeMap, BTreeSet};

use crate::plan_program::{
    CompiledAtom, CompiledExpr, CompiledHeadTerm, CompiledRule, CompiledSlot, FilterClause,
    JoinPlan, ProbeKind, TrianglePlan,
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

    pub(crate) fn update_delta(&mut self, rel_id: usize, delta: &PackedRelation) {
        if let Some(entry) = self.entries.get_mut(rel_id) {
            if let Some(bitset) = entry.unary_bitset.as_mut() {
                bitset.insert_relation(delta);
            }
            entry.single_cols.clear();
            entry.multi_cols.clear();
        }
    }

    pub(crate) fn ensure_single_col(
        &mut self,
        rel_id: usize,
        col: usize,
        table: &PackedRelation,
        universe: usize,
    ) {
        if let Some(entry) = self.entries.get_mut(rel_id) {
            entry
                .single_cols
                .entry(col)
                .or_insert_with(|| SingleColCsr::build(table, col, universe));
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
                    entry.unary_bitset = UnaryBitset::from_relation(table, universe);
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

enum AggSlot {
    Count(BTreeSet<u32>),
    Sum(i64),
    Min(Option<i64>),
    Max(Option<i64>),
}

impl AggSlot {
    fn new(kind: HeadAggregate) -> Self {
        match kind {
            HeadAggregate::Count => Self::Count(BTreeSet::new()),
            HeadAggregate::Sum => Self::Sum(0),
            HeadAggregate::Min => Self::Min(None),
            HeadAggregate::Max => Self::Max(None),
        }
    }

    fn update(&mut self, id: u32, interner: &ValueInterner) -> SurfaceResult<()> {
        match self {
            Self::Count(distinct) => {
                distinct.insert(id);
                Ok(())
            }
            Self::Sum(acc) => {
                let n = expect_int(id, HeadAggregate::Sum, interner)?;
                *acc = acc
                    .checked_add(n)
                    .ok_or_else(|| SurfaceError::InvalidProgram {
                        message: "integer overflow in `sum` aggregate".to_owned(),
                    })?;
                Ok(())
            }
            Self::Min(cur) => {
                let n = expect_int(id, HeadAggregate::Min, interner)?;
                *cur = Some(cur.map_or(n, |prev| prev.min(n)));
                Ok(())
            }
            Self::Max(cur) => {
                let n = expect_int(id, HeadAggregate::Max, interner)?;
                *cur = Some(cur.map_or(n, |prev| prev.max(n)));
                Ok(())
            }
        }
    }

    fn finish(self) -> SurfaceResult<i64> {
        match self {
            Self::Count(distinct) => Ok(i64::try_from(distinct.len()).unwrap_or(i64::MAX)),
            Self::Sum(acc) => Ok(acc),
            Self::Min(Some(val)) | Self::Max(Some(val)) => Ok(val),
            Self::Min(None) => Err(SurfaceError::InvalidProgram {
                message: "empty group in `min` aggregate".to_owned(),
            }),
            Self::Max(None) => Err(SurfaceError::InvalidProgram {
                message: "empty group in `max` aggregate".to_owned(),
            }),
        }
    }
}

fn expect_int(id: u32, aggregate: HeadAggregate, interner: &ValueInterner) -> SurfaceResult<i64> {
    match interner.get(id) {
        Some(SurfaceValue::Integer(n)) => Ok(*n),
        Some(SurfaceValue::String(_)) | None => Err(SurfaceError::InvalidProgram {
            message: format!("`{}` requires integer values", aggregate.as_str()),
        }),
    }
}

pub(crate) struct AggregateCollector {
    needs_solution_dedup: bool,
    agg_kinds: Vec<HeadAggregate>,
    seen_solutions: BTreeSet<Vec<u32>>,
    groups: BTreeMap<Vec<u32>, Vec<AggSlot>>,
}

impl AggregateCollector {
    pub(crate) fn for_rule(rule: &CompiledRule) -> Self {
        let mut agg_kinds = Vec::new();
        let mut needs_solution_dedup = false;
        for term in &rule.head_terms {
            if let CompiledHeadTerm::Aggregate { aggregate, .. } = term {
                agg_kinds.push(*aggregate);
                if *aggregate == HeadAggregate::Sum {
                    needs_solution_dedup = true;
                }
            }
        }
        Self {
            needs_solution_dedup,
            agg_kinds,
            seen_solutions: BTreeSet::new(),
            groups: BTreeMap::new(),
        }
    }

    pub(crate) fn record(
        &mut self,
        rule: &CompiledRule,
        bindings: &[Option<u32>],
        resolved_consts: &[u32],
        interner: &ValueInterner,
    ) -> SurfaceResult<()> {
        if self.needs_solution_dedup {
            let mut sol = Vec::with_capacity(rule.num_vars);
            for slot in bindings {
                sol.push(slot.unwrap_or(0));
            }
            if !self.seen_solutions.insert(sol) {
                return Ok(());
            }
        }
        let mut key = Vec::new();
        let mut agg_vals = Vec::with_capacity(self.agg_kinds.len());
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
                CompiledHeadTerm::Const(const_idx) => {
                    let id = resolved_consts.get(*const_idx).copied().ok_or_else(|| {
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
        let group = self.groups.entry(key).or_insert_with(|| {
            self.agg_kinds
                .iter()
                .map(|&kind| AggSlot::new(kind))
                .collect()
        });
        for (slot, id) in group.iter_mut().zip(agg_vals) {
            slot.update(id, interner)?;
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
        for (key, slots) in self.groups {
            row.clear();
            let mut key_iter = key.into_iter();
            let mut slot_iter = slots.into_iter();
            for term in &rule.head_terms {
                match term {
                    CompiledHeadTerm::Var(_) | CompiledHeadTerm::Const(_) => {
                        if let Some(id) = key_iter.next() {
                            row.push(id);
                        }
                    }
                    CompiledHeadTerm::Aggregate { .. } => {
                        let computed = match slot_iter.next() {
                            Some(slot) => slot.finish()?,
                            None => 0,
                        };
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
    pub(crate) resolved_consts: &'a [u32],
}

pub(crate) struct JoinWrite<'a> {
    pub(crate) interner: &'a mut ValueInterner,
    pub(crate) meter: &'a mut Meter,
    pub(crate) scratch: &'a mut Scratch,
    pub(crate) staged: &'a mut StagedBuffers,
    pub(crate) agg: &'a mut Option<AggregateCollector>,
}

impl JoinRead<'_> {
    pub(crate) fn eval_plan(
        &self,
        rule: &CompiledRule,
        plan: &JoinPlan,
        delta_first: Option<&PackedRelation>,
        write: &mut JoinWrite<'_>,
    ) -> SurfaceResult<()> {
        if delta_first.is_none()
            && let Some(tri) = &plan.triangle
        {
            return self.eval_triangle_wcoj(rule, tri, write);
        }
        // Fast empty-relation short-circuit before doing any join work.
        for (pos, atom) in plan.atoms.iter().enumerate() {
            if pos == 0
                && let Some(delta_table) = delta_first
            {
                if delta_table.is_empty() {
                    return Ok(());
                }
                continue;
            }
            if self
                .tables
                .get(atom.rel_id)
                .is_none_or(PackedRelation::is_empty)
            {
                return Ok(());
            }
        }
        self.join_step(rule, plan, 0, delta_first, write)
    }

    /// Worst-case optimal Leapfrog Triejoin for cyclic 3-way binary triangle joins.
    #[allow(
        clippy::too_many_lines,
        clippy::similar_names,
        reason = "three-level Leapfrog Triejoin over (x, y, z) edges uses standard xy/xz/yz naming"
    )]
    fn eval_triangle_wcoj(
        &self,
        rule: &CompiledRule,
        tri: &TrianglePlan,
        write: &mut JoinWrite<'_>,
    ) -> SurfaceResult<()> {
        let (Some(table_xy), Some(table_xz), Some(table_yz)) = (
            self.tables.get(tri.rel_xy),
            self.tables.get(tri.rel_xz),
            self.tables.get(tri.rel_yz),
        ) else {
            return Ok(());
        };
        if table_xy.is_empty() || table_xz.is_empty() || table_yz.is_empty() {
            return Ok(());
        }
        let (Some(csr_xy), Some(csr_xz), Some(csr_yz)) = (
            self.indexes
                .entries
                .get(tri.rel_xy)
                .and_then(|e| e.single_cols.get(&tri.xy_col_x)),
            self.indexes
                .entries
                .get(tri.rel_xz)
                .and_then(|e| e.single_cols.get(&tri.xz_col_x)),
            self.indexes
                .entries
                .get(tri.rel_yz)
                .and_then(|e| e.single_cols.get(&tri.yz_col_y)),
        ) else {
            return Ok(());
        };

        let keys_xy_x = csr_xy.distinct_keys();
        let keys_xz_x = csr_xz.distinct_keys();
        let keys_yz_y = csr_yz.distinct_keys();
        if keys_xy_x.is_empty() || keys_xz_x.is_empty() || keys_yz_y.is_empty() {
            return Ok(());
        }

        let mut ix_a = 0_usize;
        let mut ix_b = 0_usize;
        while let (Some(&kx_a), Some(&kx_b)) = (keys_xy_x.get(ix_a), keys_xz_x.get(ix_b)) {
            if kx_a < kx_b {
                ix_a = gallop_u32(&keys_xy_x, ix_a.saturating_add(1), kx_b);
                continue;
            }
            if kx_b < kx_a {
                ix_b = gallop_u32(&keys_xz_x, ix_b.saturating_add(1), kx_a);
                continue;
            }
            let x = kx_a;
            ix_a = ix_a.saturating_add(1);
            ix_b = ix_b.saturating_add(1);
            write.meter.step(1)?;

            let rows_xy = csr_xy.lookup(x);
            let rows_xz = csr_xz.lookup(x);
            if rows_xy.is_empty() || rows_xz.is_empty() {
                continue;
            }

            let mut iy_a = 0_usize;
            let mut iy_b = 0_usize;
            while let (Some(y_a), Some(&y_b)) = (
                col_at(table_xy, rows_xy, tri.xy_col_y, iy_a),
                keys_yz_y.get(iy_b),
            ) {
                if y_a < y_b {
                    iy_a = gallop_col(
                        table_xy,
                        rows_xy,
                        tri.xy_col_y,
                        iy_a.saturating_add(1),
                        y_b,
                    );
                    continue;
                }
                if y_b < y_a {
                    iy_b = gallop_u32(&keys_yz_y, iy_b.saturating_add(1), y_a);
                    continue;
                }
                let y = y_a;
                iy_a = iy_a.saturating_add(1);
                iy_b = iy_b.saturating_add(1);

                let rows_yz = csr_yz.lookup(y);
                if rows_yz.is_empty() {
                    continue;
                }

                let mut iz_a = 0_usize;
                let mut iz_b = 0_usize;
                while let (Some(z_a), Some(z_b)) = (
                    col_at(table_xz, rows_xz, tri.xz_col_z, iz_a),
                    col_at(table_yz, rows_yz, tri.yz_col_z, iz_b),
                ) {
                    if z_a < z_b {
                        iz_a = gallop_col(
                            table_xz,
                            rows_xz,
                            tri.xz_col_z,
                            iz_a.saturating_add(1),
                            z_b,
                        );
                        continue;
                    }
                    if z_b < z_a {
                        iz_b = gallop_col(
                            table_yz,
                            rows_yz,
                            tri.yz_col_z,
                            iz_b.saturating_add(1),
                            z_a,
                        );
                        continue;
                    }
                    let z = z_a;
                    iz_a = iz_a.saturating_add(1);
                    iz_b = iz_b.saturating_add(1);
                    write.meter.step(1)?;

                    if let Some(slot) = write.scratch.bindings.get_mut(tri.var_x) {
                        *slot = Some(x);
                    }
                    if let Some(slot) = write.scratch.bindings.get_mut(tri.var_y) {
                        *slot = Some(y);
                    }
                    if let Some(slot) = write.scratch.bindings.get_mut(tri.var_z) {
                        *slot = Some(z);
                    }
                    let res = self.finish_body_all(rule, write);
                    if let Some(slot) = write.scratch.bindings.get_mut(tri.var_x) {
                        *slot = None;
                    }
                    if let Some(slot) = write.scratch.bindings.get_mut(tri.var_y) {
                        *slot = None;
                    }
                    if let Some(slot) = write.scratch.bindings.get_mut(tri.var_z) {
                        *slot = None;
                    }
                    res?;
                }
            }
        }
        Ok(())
    }

    fn join_step(
        &self,
        rule: &CompiledRule,
        plan: &JoinPlan,
        pos: usize,
        delta_first: Option<&PackedRelation>,
        write: &mut JoinWrite<'_>,
    ) -> SurfaceResult<()> {
        let Some(atom) = plan.atoms.get(pos) else {
            return self.finish_body_tail(rule, plan, write);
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
                    self.resolved_consts,
                    &write.scratch.bindings,
                    &mut write.scratch.key_buf,
                ) && self.relation_contains(atom.rel_id, &write.scratch.key_buf)
                    && self.check_step_guards(rule, plan, pos, write)?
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
        plan: &JoinPlan,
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
        plan: &JoinPlan,
        pos: usize,
        atom: &CompiledAtom,
        col: usize,
        table: &PackedRelation,
        delta_first: Option<&PackedRelation>,
        write: &mut JoinWrite<'_>,
    ) -> SurfaceResult<()> {
        let Some(key_id) = slot_bound_id(
            atom.slots.get(col),
            self.resolved_consts,
            &write.scratch.bindings,
        ) else {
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
        plan: &JoinPlan,
        pos: usize,
        atom: &CompiledAtom,
        cols: &[usize],
        table: &PackedRelation,
        delta_first: Option<&PackedRelation>,
        write: &mut JoinWrite<'_>,
    ) -> SurfaceResult<()> {
        write.scratch.key_buf.clear();
        for &col in cols {
            let Some(id) = slot_bound_id(
                atom.slots.get(col),
                self.resolved_consts,
                &write.scratch.bindings,
            ) else {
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
        plan: &JoinPlan,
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
            self.resolved_consts,
            &mut write.scratch.bindings,
            &mut write.scratch.unbind,
        ) {
            let res = match self.check_step_guards(rule, plan, pos, write) {
                Ok(true) => self.join_step(rule, plan, pos.saturating_add(1), delta_first, write),
                Ok(false) => Ok(()),
                Err(err) => Err(err),
            };
            rollback(&mut write.scratch.bindings, &mut write.scratch.unbind, mark);
            res?;
        }
        Ok(())
    }

    fn check_step_guards(
        &self,
        rule: &CompiledRule,
        plan: &JoinPlan,
        pos: usize,
        write: &mut JoinWrite<'_>,
    ) -> SurfaceResult<bool> {
        if let Some(filter_ids) = plan.step_filters.get(pos) {
            for &f_idx in filter_ids {
                if let Some(filter) = rule.filters.get(f_idx) {
                    write.meter.step(1)?;
                    if !eval_filter(filter, &write.scratch.bindings, write.interner)? {
                        return Ok(false);
                    }
                }
            }
        }
        if let Some(neg_ids) = plan.step_negatives.get(pos) {
            for &n_idx in neg_ids {
                if let Some(neg) = rule.negative.get(n_idx) {
                    write.meter.step(1)?;
                    if self.negated_atom_matches(
                        neg,
                        &write.scratch.bindings,
                        &mut write.scratch.key_buf,
                    ) {
                        return Ok(false);
                    }
                }
            }
        }
        Ok(true)
    }

    fn finish_body_tail(
        &self,
        rule: &CompiledRule,
        plan: &JoinPlan,
        write: &mut JoinWrite<'_>,
    ) -> SurfaceResult<()> {
        self.finish_body_with(rule, Some((&plan.tail_filters, &plan.tail_negatives)), write)
    }

    fn finish_body_all(&self, rule: &CompiledRule, write: &mut JoinWrite<'_>) -> SurfaceResult<()> {
        self.finish_body_with(rule, None, write)
    }

    fn finish_body_with(
        &self,
        rule: &CompiledRule,
        subset: Option<(&[usize], &[usize])>,
        write: &mut JoinWrite<'_>,
    ) -> SurfaceResult<()> {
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
        let res = self.eval_filters_and_emit(rule, subset, write);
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
        subset: Option<(&[usize], &[usize])>,
        write: &mut JoinWrite<'_>,
    ) -> SurfaceResult<()> {
        if let Some((filter_ids, neg_ids)) = subset {
            for &f_idx in filter_ids {
                if let Some(filter) = rule.filters.get(f_idx) {
                    write.meter.step(1)?;
                    if !eval_filter(filter, &write.scratch.bindings, write.interner)? {
                        return Ok(());
                    }
                }
            }
            for &n_idx in neg_ids {
                if let Some(neg) = rule.negative.get(n_idx) {
                    write.meter.step(1)?;
                    if self.negated_atom_matches(
                        neg,
                        &write.scratch.bindings,
                        &mut write.scratch.key_buf,
                    ) {
                        return Ok(());
                    }
                }
            }
        } else {
            for filter in &rule.filters {
                write.meter.step(1)?;
                if !eval_filter(filter, &write.scratch.bindings, write.interner)? {
                    return Ok(());
                }
            }
            for neg in &rule.negative {
                write.meter.step(1)?;
                if self.negated_atom_matches(
                    neg,
                    &write.scratch.bindings,
                    &mut write.scratch.key_buf,
                ) {
                    return Ok(());
                }
            }
        }
        if let Some(collector) = write.agg.as_mut() {
            return collector.record(
                rule,
                &write.scratch.bindings,
                self.resolved_consts,
                write.interner,
            );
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
                CompiledHeadTerm::Const(const_idx) => {
                    let Some(&id) = self.resolved_consts.get(*const_idx) else {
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
                fill_full_key(atom, self.resolved_consts, bindings, key_buf)
                    && self.relation_contains(atom.rel_id, key_buf)
            }
            ProbeKind::SingleCol { col } => {
                let Some(key_id) =
                    slot_bound_id(atom.slots.get(*col), self.resolved_consts, bindings)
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
                        && row_matches_bound(atom, row, self.resolved_consts, bindings)
                    {
                        return true;
                    }
                }
                false
            }
            ProbeKind::MultiCol { cols } => {
                key_buf.clear();
                for &col in cols {
                    let Some(id) =
                        slot_bound_id(atom.slots.get(col), self.resolved_consts, bindings)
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
                        && row_matches_bound(atom, row, self.resolved_consts, bindings)
                    {
                        return true;
                    }
                }
                false
            }
            ProbeKind::FullScan => {
                for row_idx in 0..table.len() {
                    if let Some(row) = table.row(row_idx)
                        && row_matches_bound(atom, row, self.resolved_consts, bindings)
                    {
                        return true;
                    }
                }
                false
            }
        }
    }
}

#[inline]
fn col_at(table: &PackedRelation, row_ids: &[u32], col: usize, pos: usize) -> Option<u32> {
    let raw_id = *row_ids.get(pos)?;
    let row_index = usize::try_from(raw_id).ok()?;
    table.row(row_index)?.get(col).copied()
}

/// Galloping lower-bound over a sorted `u32` slice starting at `start`.
fn gallop_u32(slice: &[u32], start: usize, target: u32) -> usize {
    let len = slice.len();
    if start >= len {
        return len;
    }
    let mut lo = start;
    let mut step = 1_usize;
    let mut hi = start;
    while hi < len && slice.get(hi).copied().is_some_and(|v| v < target) {
        lo = hi.saturating_add(1);
        hi = lo.saturating_add(step);
        step = step.saturating_mul(2);
    }
    let bound_hi = hi.min(len);
    let rel = slice
        .get(lo..bound_hi)
        .map_or(0, |window| window.partition_point(|&v| v < target));
    lo.saturating_add(rel)
}

/// Galloping lower-bound over a virtual sorted column slice `(table, row_ids, col)`.
fn gallop_col(
    table: &PackedRelation,
    row_ids: &[u32],
    col: usize,
    start: usize,
    target: u32,
) -> usize {
    let len = row_ids.len();
    if start >= len {
        return len;
    }
    let mut lo = start;
    let mut step = 1_usize;
    let mut hi = start;
    while hi < len && col_at(table, row_ids, col, hi).is_some_and(|v| v < target) {
        lo = hi.saturating_add(1);
        hi = lo.saturating_add(step);
        step = step.saturating_mul(2);
    }
    let mut right = hi.min(len);
    let mut left = lo;
    while left < right {
        let mid = left.saturating_add(right.saturating_sub(left) / 2);
        if col_at(table, row_ids, col, mid).is_some_and(|v| v < target) {
            left = mid.saturating_add(1);
        } else {
            right = mid;
        }
    }
    left
}

fn slot_bound_id(
    slot: Option<&CompiledSlot>,
    resolved_consts: &[u32],
    bindings: &[Option<u32>],
) -> Option<u32> {
    match slot? {
        CompiledSlot::Const(idx) => resolved_consts.get(*idx).copied(),
        CompiledSlot::Var(var) => bindings.get(*var).copied().flatten(),
        CompiledSlot::Wildcard => None,
    }
}

fn fill_full_key(
    atom: &CompiledAtom,
    resolved_consts: &[u32],
    bindings: &[Option<u32>],
    key_buf: &mut Vec<u32>,
) -> bool {
    for slot in &atom.slots {
        match slot {
            CompiledSlot::Const(idx) => {
                let Some(&id) = resolved_consts.get(*idx) else {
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
    resolved_consts: &[u32],
    bindings: &[Option<u32>],
) -> bool {
    for (slot, &cell) in atom.slots.iter().zip(row.iter()) {
        match slot {
            CompiledSlot::Wildcard => {}
            CompiledSlot::Const(idx) => {
                if resolved_consts.get(*idx).copied() != Some(cell) {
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
    resolved_consts: &[u32],
    bindings: &mut [Option<u32>],
    unbind: &mut Vec<usize>,
) -> bool {
    let mark = unbind.len();
    for (slot, &cell) in atom.slots.iter().zip(row.iter()) {
        match slot {
            CompiledSlot::Wildcard => {}
            CompiledSlot::Const(idx) => {
                if resolved_consts.get(*idx).copied() != Some(cell) {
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
            // Fast O(1) interned-ID equality/inequality check for two bound variables.
            if let (CompiledExpr::Var(lv), CompiledExpr::Var(rv)) = (left, right)
                && matches!(op, CompareOp::Eq | CompareOp::Ne)
            {
                let (Some(lid), Some(rid)) = (
                    bindings.get(*lv).copied().flatten(),
                    bindings.get(*rv).copied().flatten(),
                ) else {
                    return Ok(false);
                };
                return Ok(if *op == CompareOp::Eq {
                    lid == rid
                } else {
                    lid != rid
                });
            }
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
