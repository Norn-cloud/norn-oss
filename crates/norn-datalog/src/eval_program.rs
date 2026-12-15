//! Packed stride-arity semi-naive evaluator for compiled surface Datalog programs.

use std::collections::{BTreeMap, BTreeSet};

use crate::eval_join::{
    AggregateCollector, JoinRead, JoinWrite, Meter, RelationIndexes, Scratch, StagedBuffers,
};
use crate::parser::parse_program;
pub use crate::plan_program::PreparedProgram;
use crate::plan_program::{CompiledRule, CompiledStratum, JoinPlan};
use crate::program::{
    BudgetResource, SurfaceBudget, SurfaceError, SurfaceProgram, SurfaceResult, SurfaceValue,
};
use crate::storage::{InMemoryStorage, NumberedFacts, PackedRelation, ValueInterner};

/// Derived relations produced by evaluating a surface Datalog program to fixpoint.
#[derive(Debug, Clone, Default)]
pub struct Derived {
    relations: BTreeMap<String, Vec<Vec<SurfaceValue>>>,
}

impl Derived {
    /// Sorted derived tuples for `predicate` (empty slice if none were derived).
    #[must_use]
    pub fn tuples(&self, predicate: &str) -> &[Vec<SurfaceValue>] {
        self.relations.get(predicate).map_or(&[], Vec::as_slice)
    }

    /// Every derived predicate materialized in this result.
    pub fn predicates(&self) -> impl Iterator<Item = &str> {
        self.relations.keys().map(String::as_str)
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.relations.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.relations.is_empty()
    }
}

/// Reusable environment for compiling and evaluating surface Datalog programs.
#[derive(Debug, Clone, Default)]
pub struct Environment {
    budget: SurfaceBudget,
}

impl Environment {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            budget: SurfaceBudget {
                max_input_facts: 2_000_000,
                max_derived_facts: 4_000_000,
                max_rounds: 10_000,
                max_steps: 200_000_000,
            },
        }
    }

    #[must_use]
    pub const fn with_budget(budget: SurfaceBudget) -> Self {
        Self { budget }
    }

    #[must_use]
    pub const fn budget(&self) -> SurfaceBudget {
        self.budget
    }

    pub fn compile(&self, program: &SurfaceProgram) -> SurfaceResult<PreparedProgram> {
        PreparedProgram::compile(program)
    }

    pub fn parse_and_compile(&self, source: &str) -> SurfaceResult<PreparedProgram> {
        let parsed = parse_program(source)?;
        PreparedProgram::compile(&parsed)
    }

    pub fn evaluate(
        &self,
        program: &SurfaceProgram,
        storage: &InMemoryStorage,
        wanted: Option<&[&str]>,
    ) -> SurfaceResult<Derived> {
        let prepared = PreparedProgram::compile(program)?;
        prepared.evaluate(storage, wanted, self.budget)
    }

    pub fn evaluate_numbered(
        &self,
        program: &SurfaceProgram,
        facts: &NumberedFacts,
        wanted: Option<&[&str]>,
    ) -> SurfaceResult<Derived> {
        let prepared = PreparedProgram::compile(program)?;
        prepared.evaluate_numbered(facts, wanted, self.budget)
    }
}

/// Evaluate `program` over `storage` with default fail-closed budgets.
pub fn evaluate(
    program: &SurfaceProgram,
    storage: &InMemoryStorage,
    wanted: Option<&[&str]>,
) -> SurfaceResult<Derived> {
    evaluate_with_budget(program, storage, wanted, SurfaceBudget::default())
}

/// Evaluate `program` over `storage` under an explicit [`SurfaceBudget`].
pub fn evaluate_with_budget(
    program: &SurfaceProgram,
    storage: &InMemoryStorage,
    wanted: Option<&[&str]>,
    budget: SurfaceBudget,
) -> SurfaceResult<Derived> {
    let prepared = PreparedProgram::compile(program)?;
    prepared.evaluate(storage, wanted, budget)
}

/// Evaluate `program` over pre-numbered [`NumberedFacts`] without re-interning.
pub fn evaluate_numbered(
    program: &SurfaceProgram,
    facts: &NumberedFacts,
    wanted: Option<&[&str]>,
    budget: SurfaceBudget,
) -> SurfaceResult<Derived> {
    let prepared = PreparedProgram::compile(program)?;
    prepared.evaluate_numbered(facts, wanted, budget)
}

impl PreparedProgram {
    /// Evaluate the compiled program over an [`InMemoryStorage`].
    pub fn evaluate(
        &self,
        storage: &InMemoryStorage,
        wanted: Option<&[&str]>,
        budget: SurfaceBudget,
    ) -> SurfaceResult<Derived> {
        if storage.is_overflowed() {
            return Err(SurfaceError::BudgetExhausted {
                resource: BudgetResource::InputFacts,
                limit: budget.max_input_facts,
            });
        }
        let needed = wanted.map(|w| self.program_snapshot.needed(w.iter().copied()));
        let mut total_inputs = self.inline_facts.len();
        for name in &self.predicates {
            if is_needed(name, needed.as_ref()) {
                total_inputs = total_inputs
                    .checked_add(storage.relation_row_count(name))
                    .ok_or(SurfaceError::BudgetExhausted {
                        resource: BudgetResource::InputFacts,
                        limit: budget.max_input_facts,
                    })?;
            }
        }
        if total_inputs > budget.max_input_facts {
            return Err(SurfaceError::BudgetExhausted {
                resource: BudgetResource::InputFacts,
                limit: budget.max_input_facts,
            });
        }

        let mut interner = storage.interner().clone();
        let mut tables = Vec::with_capacity(self.predicates.len());
        for (rel_id, name) in self.predicates.iter().enumerate() {
            let arity = self.arities.get(rel_id).copied().unwrap_or(0);
            let packed = if is_needed(name, needed.as_ref()) {
                match storage.pack_relation(name) {
                    Some(rel) if rel.arity() == arity => rel,
                    Some(rel) => {
                        return Err(SurfaceError::ArityMismatch {
                            predicate: name.clone(),
                            expected: arity,
                            found: rel.arity(),
                        });
                    }
                    None => PackedRelation::empty(arity),
                }
            } else {
                PackedRelation::empty(arity)
            };
            tables.push(packed);
        }
        self.run_engine(&mut interner, &mut tables, needed.as_ref(), budget)
    }

    /// Evaluate the compiled program over pre-numbered [`NumberedFacts`].
    pub fn evaluate_numbered(
        &self,
        facts: &NumberedFacts,
        wanted: Option<&[&str]>,
        budget: SurfaceBudget,
    ) -> SurfaceResult<Derived> {
        let needed = wanted.map(|w| self.program_snapshot.needed(w.iter().copied()));
        let mut total_inputs = self.inline_facts.len();
        for name in &self.predicates {
            if is_needed(name, needed.as_ref())
                && let Some(rel) = facts.relation(name)
            {
                total_inputs =
                    total_inputs
                        .checked_add(rel.len())
                        .ok_or(SurfaceError::BudgetExhausted {
                            resource: BudgetResource::InputFacts,
                            limit: budget.max_input_facts,
                        })?;
            }
        }
        if total_inputs > budget.max_input_facts {
            return Err(SurfaceError::BudgetExhausted {
                resource: BudgetResource::InputFacts,
                limit: budget.max_input_facts,
            });
        }

        let mut interner = facts.interner().clone();
        let mut tables = Vec::with_capacity(self.predicates.len());
        for (rel_id, name) in self.predicates.iter().enumerate() {
            let arity = self.arities.get(rel_id).copied().unwrap_or(0);
            let packed = if is_needed(name, needed.as_ref()) {
                match facts.relation(name) {
                    Some(rel) if rel.arity() == arity => rel.clone(),
                    Some(rel) => {
                        return Err(SurfaceError::ArityMismatch {
                            predicate: name.clone(),
                            expected: arity,
                            found: rel.arity(),
                        });
                    }
                    None => PackedRelation::empty(arity),
                }
            } else {
                PackedRelation::empty(arity)
            };
            tables.push(packed);
        }
        self.run_engine(&mut interner, &mut tables, needed.as_ref(), budget)
    }

    fn run_engine(
        &self,
        interner: &mut ValueInterner,
        tables: &mut [PackedRelation],
        needed: Option<&BTreeSet<String>>,
        budget: SurfaceBudget,
    ) -> SurfaceResult<Derived> {
        let mut inline_staged: BTreeMap<usize, (Vec<u32>, usize)> = BTreeMap::new();
        for fact in &self.inline_facts {
            let Some(name) = self.predicates.get(fact.rel_id) else {
                continue;
            };
            if !is_needed(name, needed) {
                continue;
            }
            let entry = inline_staged.entry(fact.rel_id).or_default();
            for value in &fact.values {
                entry.0.push(interner.intern_ref(value)?);
            }
            entry.1 = entry.1.saturating_add(1);
        }
        for (rel_id, (raw, units)) in inline_staged {
            if let Some(table) = tables.get_mut(rel_id) {
                let _delta = table.merge_staged(raw, units);
            }
        }

        let mut resolved_consts = Vec::with_capacity(self.constants.len());
        for value in &self.constants {
            resolved_consts.push(interner.intern_ref(value)?);
        }

        let mut engine = Engine {
            tables,
            interner,
            resolved_consts,
            indexes: RelationIndexes::new(self.predicates.len()),
            meter: Meter::new(budget),
        };

        let mut derived_pred_ids = Vec::new();
        for stratum in &self.strata {
            if !stratum_is_needed(stratum, &self.predicates, needed) {
                continue;
            }
            derived_pred_ids.extend(stratum.predicates.iter().copied());
            engine.eval_stratum(stratum)?;
        }

        let mut output = BTreeMap::new();
        for rel_id in derived_pred_ids {
            let Some(name) = self.predicates.get(rel_id) else {
                continue;
            };
            if let Some(table) = engine.tables.get(rel_id) {
                let tuples = decode_sorted_tuples(table, engine.interner);
                output.insert(name.clone(), tuples);
            }
        }
        Ok(Derived { relations: output })
    }
}

fn is_needed(name: &str, needed: Option<&BTreeSet<String>>) -> bool {
    needed.is_none_or(|set| BTreeSet::contains(set, name))
}

fn stratum_is_needed(
    stratum: &CompiledStratum,
    predicates: &[String],
    needed: Option<&BTreeSet<String>>,
) -> bool {
    let Some(set) = needed else {
        return true;
    };
    for &pred_id in &stratum.predicates {
        if let Some(name) = predicates.get(pred_id)
            && BTreeSet::contains(set, name)
        {
            return true;
        }
    }
    false
}

fn decode_sorted_tuples(
    table: &PackedRelation,
    interner: &ValueInterner,
) -> Vec<Vec<SurfaceValue>> {
    let mut tuples = Vec::with_capacity(table.len());
    for idx in 0..table.len() {
        let Some(row) = table.row(idx) else {
            continue;
        };
        let mut decoded = Vec::with_capacity(row.len());
        for &id in row {
            if let Some(val) = interner.get(id) {
                decoded.push(val.clone());
            }
        }
        tuples.push(decoded);
    }
    tuples.sort();
    tuples
}

struct Engine<'a> {
    tables: &'a mut [PackedRelation],
    interner: &'a mut ValueInterner,
    resolved_consts: Vec<u32>,
    indexes: RelationIndexes,
    meter: Meter,
}

impl Engine<'_> {
    fn eval_stratum(&mut self, stratum: &CompiledStratum) -> SurfaceResult<()> {
        if stratum.rules.is_empty() {
            return Ok(());
        }
        self.prepare_stratum_indexes(stratum, true);
        self.meter.round()?;

        let mut staged = StagedBuffers::default();
        for rule in &stratum.rules {
            self.eval_rule_plan(rule, &rule.positive, None, &mut staged)?;
        }
        let mut deltas = self.commit_staged(staged)?;
        if !stratum.recursive {
            return Ok(());
        }

        while !deltas.is_empty() {
            self.meter.round()?;
            for (&rel_id, delta_table) in &deltas {
                self.indexes.update_delta(rel_id, delta_table);
            }
            self.prepare_stratum_indexes(stratum, false);
            let mut next_staged = StagedBuffers::default();
            for rule in &stratum.rules {
                for (delta_rel, plan) in &rule.delta_plans {
                    if let Some(delta_table) = deltas.get(delta_rel) {
                        self.eval_rule_plan(rule, plan, Some(delta_table), &mut next_staged)?;
                    }
                }
            }
            deltas = self.commit_staged(next_staged)?;
        }
        Ok(())
    }

    fn prepare_stratum_indexes(&mut self, stratum: &CompiledStratum, initial_round: bool) {
        let universe = self.interner.len();
        for rule in &stratum.rules {
            if initial_round {
                if let Some(tri) = &rule.positive.triangle {
                    if let Some(table) = self.tables.get(tri.rel_xy) {
                        self.indexes
                            .ensure_single_col(tri.rel_xy, tri.xy_col_x, table, universe);
                    }
                    if let Some(table) = self.tables.get(tri.rel_xz) {
                        self.indexes
                            .ensure_single_col(tri.rel_xz, tri.xz_col_x, table, universe);
                    }
                    if let Some(table) = self.tables.get(tri.rel_yz) {
                        self.indexes
                            .ensure_single_col(tri.rel_yz, tri.yz_col_y, table, universe);
                    }
                } else {
                    for atom in &rule.positive.atoms {
                        if let Some(table) = self.tables.get(atom.rel_id) {
                            self.indexes.ensure_for_atom(atom, table, universe);
                        }
                    }
                }
            } else {
                for (_, plan) in &rule.delta_plans {
                    // Position 0 scans the delta table directly; only index positions 1..
                    for atom in plan.atoms.iter().skip(1) {
                        if let Some(table) = self.tables.get(atom.rel_id) {
                            self.indexes.ensure_for_atom(atom, table, universe);
                        }
                    }
                }
            }
            for atom in &rule.negative {
                if let Some(table) = self.tables.get(atom.rel_id) {
                    self.indexes.ensure_for_atom(atom, table, universe);
                }
            }
        }
    }

    fn commit_staged(
        &mut self,
        staged: StagedBuffers,
    ) -> SurfaceResult<BTreeMap<usize, PackedRelation>> {
        let mut deltas = BTreeMap::new();
        for (rel_id, (raw, units)) in staged.by_rel {
            let Some(table) = self.tables.get_mut(rel_id) else {
                continue;
            };
            let delta = table.merge_staged(raw, units);
            if !delta.is_empty() {
                self.meter.derived(delta.len())?;
                deltas.insert(rel_id, delta);
            }
        }
        Ok(deltas)
    }

    fn eval_rule_plan(
        &mut self,
        rule: &CompiledRule,
        plan: &JoinPlan,
        delta_first: Option<&PackedRelation>,
        staged: &mut StagedBuffers,
    ) -> SurfaceResult<()> {
        let mut scratch = Scratch::new(rule.num_vars, rule.head_terms.len());
        let mut agg = if rule.is_aggregate {
            Some(AggregateCollector::for_rule(rule))
        } else {
            None
        };
        let read = JoinRead {
            tables: self.tables,
            indexes: &self.indexes,
            resolved_consts: &self.resolved_consts,
        };
        let mut write = JoinWrite {
            interner: self.interner,
            meter: &mut self.meter,
            scratch: &mut scratch,
            staged,
            agg: &mut agg,
        };
        read.eval_plan(rule, plan, delta_first, &mut write)?;
        if let Some(collector) = agg {
            collector.flush(rule, self.interner, staged)?;
        }
        Ok(())
    }
}
