use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;

use crate::table::{ColumnIndex, PackedRows, PackedTable, RowHashSet, as_usize, to_u32};
use crate::validate::{constant_texts, refusal};
use crate::{
    Atom, Budget, Code, Diagnostic, Literal, Program, RelationKind, Rule, Term, Value, validate,
};

pub type Tuple = Vec<Value>;

pub type Facts = BTreeMap<String, Vec<Tuple>>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExecBudget {
    pub max_input_facts: usize,
    pub max_text_bytes: usize,
    pub max_derived_facts: usize,
    pub max_derived_values: usize,
    pub max_result_bytes: usize,
    pub max_work: usize,
}

impl Default for ExecBudget {
    fn default() -> Self {
        Self {
            max_input_facts: 65_536,
            max_text_bytes: 4_194_304,
            max_derived_facts: 1_048_576,
            max_derived_values: 4_194_304,
            max_result_bytes: 67_108_864,
            max_work: 16_000_000,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Usage {
    pub supplied_facts: usize,
    pub input_facts: usize,
    pub derived_facts: usize,
    pub derived_values: usize,
    pub result_bytes: usize,
    pub work: usize,
    pub rounds: usize,
    pub peak_pending_values: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Relation {
    pub predicate: String,
    pub tuples: Vec<Tuple>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Evaluation {
    pub relations: Vec<Relation>,
    pub usage: Usage,
}

impl Evaluation {
    #[must_use]
    pub fn tuples(&self, predicate: &str) -> &[Tuple] {
        self.relations
            .iter()
            .find(|relation| relation.predicate == predicate)
            .map_or(&[], |relation| relation.tuples.as_slice())
    }
}

#[derive(Clone, Copy)]
struct OrdValue<'a>(&'a Value);

impl PartialEq for OrdValue<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}

impl Eq for OrdValue<'_> {}

impl PartialOrd for OrdValue<'_> {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for OrdValue<'_> {
    fn cmp(&self, other: &Self) -> Ordering {
        match (self.0, other.0) {
            (Value::Bool(a), Value::Bool(b)) => a.cmp(b),
            (Value::Bool(_), Value::Scope(_) | Value::Text(_))
            | (Value::Scope(_), Value::Text(_)) => Ordering::Less,
            (Value::Scope(_) | Value::Text(_), Value::Bool(_))
            | (Value::Text(_), Value::Scope(_)) => Ordering::Greater,
            (Value::Scope(a), Value::Scope(b)) => [
                &a.org_id,
                &a.tenant_id,
                &a.workspace_id,
                &a.environment_id,
                &a.business_unit_id,
            ]
            .cmp(&[
                &b.org_id,
                &b.tenant_id,
                &b.workspace_id,
                &b.environment_id,
                &b.business_unit_id,
            ]),
            (Value::Text(a), Value::Text(b)) => a.cmp(b),
        }
    }
}

fn exhausted(rule: Option<&str>) -> Diagnostic {
    refusal(Code::BudgetExhausted, rule, None)
}

fn broken() -> Diagnostic {
    refusal(Code::ExecutorInvariant, None, None)
}

fn add(
    total: &mut usize,
    amount: usize,
    limit: usize,
    rule: Option<&str>,
) -> Result<(), Diagnostic> {
    match total.checked_add(amount) {
        Some(sum) if sum <= limit => {
            *total = sum;
            Ok(())
        }
        Some(_) | None => Err(exhausted(rule)),
    }
}

struct Meter {
    budget: ExecBudget,
    usage: Usage,
}

impl Meter {
    fn work(&mut self, amount: usize, rule: Option<&str>) -> Result<(), Diagnostic> {
        add(&mut self.usage.work, amount, self.budget.max_work, rule)
    }

    fn derived(&mut self, rule: &str, width: usize, bytes: usize) -> Result<(), Diagnostic> {
        let budget = self.budget;
        add(
            &mut self.usage.derived_facts,
            1,
            budget.max_derived_facts,
            Some(rule),
        )?;
        add(
            &mut self.usage.derived_values,
            width,
            budget.max_derived_values,
            Some(rule),
        )?;
        add(
            &mut self.usage.result_bytes,
            bytes,
            budget.max_result_bytes,
            Some(rule),
        )
    }
}

#[derive(Clone)]
enum Slot {
    Variable(usize),
    Constant(u32),
}

#[derive(Clone)]
struct CompiledAtom {
    relation: usize,
    slots: Vec<Slot>,
    lookup: Vec<usize>,
    index_id: Option<usize>,
}

struct CompiledRule<'a> {
    id: &'a str,
    stratum: usize,
    head: CompiledAtom,
    positive: Vec<CompiledAtom>,
    #[doc = " Delta-first join plans: `(delta_rel, ordered_atoms)` with the delta atom at position 0."]
    delta_plans: Vec<(usize, Vec<CompiledAtom>)>,
    negative: Vec<CompiledAtom>,
    variables: usize,
}

struct Domain<'a> {
    relations: BTreeMap<&'a str, usize>,
    arities: Vec<usize>,
    numbers: BTreeMap<OrdValue<'a>, u32>,
    values: Vec<Value>,
    sizes: Vec<usize>,
}

impl Domain<'_> {
    fn number(&self, value: &Value) -> Result<u32, Diagnostic> {
        self.numbers
            .get(&OrdValue(value))
            .copied()
            .ok_or_else(broken)
    }

    fn bytes(&self, row: &[u32]) -> Result<usize, Diagnostic> {
        row.iter().try_fold(0_usize, |total, &number| {
            let size = *self.sizes.get(as_usize(number)).ok_or_else(broken)?;
            total.checked_add(size).ok_or_else(broken)
        })
    }

    fn atom(
        &self,
        atom: &Atom,
        variables: &mut BTreeMap<String, usize>,
    ) -> Result<CompiledAtom, Diagnostic> {
        let relation = *self
            .relations
            .get(atom.predicate.as_str())
            .ok_or_else(broken)?;
        let slots = atom
            .terms
            .iter()
            .map(|term| match term {
                Term::Variable(name) => {
                    let next = variables.len();
                    Ok(Slot::Variable(
                        *variables.entry(name.clone()).or_insert(next),
                    ))
                }
                Term::Constant(value) => Ok(Slot::Constant(self.number(value)?)),
                Term::Aggregate(_) => Err(refusal(Code::AggregateNotAdmitted, None, None)),
            })
            .collect::<Result<Vec<_>, _>>()?;
        Ok(CompiledAtom {
            relation,
            slots,
            lookup: Vec::new(),
            index_id: None,
        })
    }

    fn rule<'r>(
        &self,
        rule: &'r Rule,
        strata: &BTreeMap<&str, usize>,
    ) -> Result<CompiledRule<'r>, Diagnostic> {
        let mut variables = BTreeMap::new();
        let mut positive = Vec::new();
        let mut negative = Vec::new();
        for literal in &rule.body {
            match literal {
                Literal::Positive(atom) => positive.push(self.atom(atom, &mut variables)?),
                Literal::Negative(atom) => negative.push(self.atom(atom, &mut variables)?),
            }
        }
        let rule_stratum = *strata
            .get(rule.head.predicate.as_str())
            .ok_or_else(broken)?;
        let assign_lookups = |atoms: &mut [CompiledAtom]| {
            let mut bound = BTreeSet::new();
            for atom in atoms {
                atom.lookup.clear();
                let columns: Vec<_> = atom
                    .slots
                    .iter()
                    .enumerate()
                    .filter_map(|(column, slot)| match slot {
                        Slot::Variable(index) if !bound.contains(index) => None,
                        Slot::Variable(_) | Slot::Constant(_) => Some(column),
                    })
                    .collect();
                if columns.iter().copied().ne(0..columns.len()) {
                    atom.lookup = columns;
                }
                bound.extend(atom.slots.iter().filter_map(|slot| match slot {
                    Slot::Variable(index) => Some(*index),
                    Slot::Constant(_) => None,
                }));
            }
        };
        let raw_positive = positive.clone();
        assign_lookups(&mut positive);

        let mut delta_plans = Vec::new();
        for (pos, atom) in raw_positive.iter().enumerate() {
            let same_stratum = self
                .relations
                .iter()
                .find(|&(_, &rel_id)| rel_id == atom.relation)
                .and_then(|(name, _)| strata.get(name))
                .copied()
                == Some(rule_stratum);
            if same_stratum {
                let mut reordered = Vec::with_capacity(raw_positive.len());
                reordered.push(atom.clone());
                for (idx, other) in raw_positive.iter().enumerate() {
                    if idx != pos {
                        reordered.push(other.clone());
                    }
                }
                assign_lookups(&mut reordered);
                delta_plans.push((atom.relation, reordered));
            }
        }

        let head = self.atom(&rule.head, &mut variables)?;
        Ok(CompiledRule {
            id: &rule.id,
            stratum: rule_stratum,
            head,
            positive,
            delta_plans,
            negative,
            variables: variables.len(),
        })
    }
}

fn validate_inputs<'f>(
    program: &Program,
    facts: &'f Facts,
    budget: ExecBudget,
    usage: &mut Usage,
) -> Result<BTreeSet<OrdValue<'f>>, Diagnostic> {
    let supplied = facts
        .values()
        .try_fold(0_usize, |total, tuples| total.checked_add(tuples.len()))
        .ok_or_else(|| exhausted(None))?;
    if supplied > budget.max_input_facts {
        return Err(exhausted(None));
    }
    usage.supplied_facts = supplied;
    let signatures: BTreeMap<&str, &crate::Predicate> = program
        .predicates
        .iter()
        .map(|p| (p.name.as_str(), p))
        .collect();
    let mut text = 0_usize;
    let mut constants = BTreeSet::new();
    for (name, tuples) in facts {
        let signature = signatures
            .get(name.as_str())
            .ok_or_else(|| refusal(Code::UndefinedPredicate, None, Some(name)))?;
        if signature.kind == RelationKind::Derived {
            return Err(refusal(Code::DerivedInInput, None, Some(name)));
        }
        if tuples.iter().any(|tuple| tuple.len() != signature.arity) {
            return Err(refusal(Code::ArityMismatch, None, Some(name)));
        }
        for value in tuples.iter().flatten() {
            for t in constant_texts(value) {
                add(&mut text, t.len(), budget.max_text_bytes, None)?;
                if !t.is_ascii() && norn_canonical::nfc(t) != t {
                    return Err(refusal(Code::NoncanonicalConstant, None, Some(name)));
                }
            }
            constants.insert(OrdValue(value));
        }
    }
    Ok(constants)
}

fn build_domain<'a>(
    program: &'a Program,
    mut constants: BTreeSet<OrdValue<'a>>,
) -> Result<Domain<'a>, Diagnostic> {
    for rule in &program.rules {
        for atom in std::iter::once(&rule.head).chain(rule.body.iter().map(Literal::atom)) {
            for term in &atom.terms {
                if let Term::Constant(value) = term {
                    constants.insert(OrdValue(value));
                }
            }
        }
    }
    let mut numbers = BTreeMap::new();
    let mut values = Vec::with_capacity(constants.len());
    let mut sizes = Vec::with_capacity(constants.len());
    for ord_value in constants {
        let encoded_len = norn_canonical::canonical_json_of(ord_value.0)
            .map_err(|_unencodable| refusal(Code::UnencodableValue, None, None))?
            .len();
        let number = to_u32(values.len())?;
        sizes.push(encoded_len);
        numbers.insert(ord_value, number);
        values.push(ord_value.0.clone());
    }
    let by_name: BTreeMap<&str, usize> = program
        .predicates
        .iter()
        .map(|p| (p.name.as_str(), p.arity))
        .collect();
    let mut relations = BTreeMap::new();
    let mut arities = Vec::with_capacity(by_name.len());
    for (name, arity) in by_name {
        relations.insert(name, arities.len());
        arities.push(arity);
    }
    Ok(Domain {
        relations,
        arities,
        numbers,
        values,
        sizes,
    })
}

fn load(
    facts: &Facts,
    domain: &Domain<'_>,
    rules: &mut [CompiledRule<'_>],
    meter: &mut Meter,
) -> Result<Vec<PackedTable>, Diagnostic> {
    let mut tables: Vec<PackedTable> = domain
        .arities
        .iter()
        .map(|&a| PackedTable::new(a))
        .collect();
    for rule in rules.iter_mut() {
        for atom in rule
            .positive
            .iter_mut()
            .chain(
                rule.delta_plans
                    .iter_mut()
                    .flat_map(|(_, atoms)| atoms.iter_mut()),
            )
            .filter(|a| !a.lookup.is_empty())
        {
            atom.index_id = Some(
                tables
                    .get_mut(atom.relation)
                    .ok_or_else(broken)?
                    .ensure_index(&atom.lookup),
            );
        }
    }
    let mut row_buf = Vec::new();
    for (name, tuples) in facts {
        let relation = *domain.relations.get(name.as_str()).ok_or_else(broken)?;
        let table = tables.get_mut(relation).ok_or_else(broken)?;
        for tuple in tuples {
            row_buf.clear();
            for value in tuple {
                row_buf.push(domain.number(value)?);
            }
            table.rows.push(&row_buf);
        }
        table.rows.sort_and_dedup();
        let load_work = table
            .rows
            .count
            .checked_mul(table.rows.arity.max(1))
            .ok_or_else(|| exhausted(None))?;
        meter.work(load_work, None)?;
        meter.usage.input_facts = meter.usage.input_facts.saturating_add(table.rows.count);
        let idx_work = table
            .index_cost(table.rows.count)
            .ok_or_else(|| exhausted(None))?;
        meter.work(idx_work, None)?;
        table.rebuild_indexes()?;
    }
    Ok(tables)
}

#[derive(Default)]
struct Scratch {
    values: Vec<u32>,
    bound: Vec<usize>,
}

fn unify(
    atom: &CompiledAtom,
    row: &[u32],
    binding: &mut [Option<u32>],
    bound_stack: &mut Vec<usize>,
) -> bool {
    let mark = bound_stack.len();
    for (slot, value) in atom.slots.iter().zip(row) {
        let agrees = match slot {
            Slot::Constant(c) => c == value,
            Slot::Variable(i) => match binding.get_mut(*i) {
                Some(Some(cur)) => *cur == *value,
                Some(unbound @ None) => {
                    *unbound = Some(*value);
                    bound_stack.push(*i);
                    true
                }
                None => false,
            },
        };
        if !agrees {
            release_since(binding, bound_stack, mark);
            return false;
        }
    }
    true
}

fn release_since(binding: &mut [Option<u32>], bound_stack: &mut Vec<usize>, mark: usize) {
    while bound_stack.len() > mark {
        if let Some(i) = bound_stack.pop()
            && let Some(slot) = binding.get_mut(i)
        {
            *slot = None;
        }
    }
}

fn ground_into(
    atom: &CompiledAtom,
    binding: &[Option<u32>],
    buf: &mut Vec<u32>,
) -> Result<(), Diagnostic> {
    for slot in &atom.slots {
        buf.push(match slot {
            Slot::Constant(v) => *v,
            Slot::Variable(i) => binding.get(*i).copied().flatten().ok_or_else(broken)?,
        });
    }
    Ok(())
}

struct Pending {
    relations: Vec<(PackedRows, RowHashSet)>,
    values: usize,
}

struct EvalState<'a> {
    binding: &'a mut [Option<u32>],
    scratch: &'a mut Scratch,
    domain: &'a Domain<'a>,
    pending: &'a mut Pending,
    meter: &'a mut Meter,
}

struct Pass<'s, 'r> {
    rule: &'s CompiledRule<'r>,
    plan: &'s [CompiledAtom],
    full: &'s [PackedTable],
    delta_first: Option<&'s PackedTable>,
}

impl Pass<'_, '_> {
    fn step_row(
        &self,
        atom: &CompiledAtom,
        position: usize,
        row: &[u32],
        state: &mut EvalState<'_>,
    ) -> Result<(), Diagnostic> {
        state
            .meter
            .work(row.len().saturating_add(1), Some(self.rule.id))?;
        let mark = state.scratch.bound.len();
        if unify(atom, row, state.binding, &mut state.scratch.bound) {
            let result = self.join(position.saturating_add(1), state);
            release_since(state.binding, &mut state.scratch.bound, mark);
            result?;
        }
        Ok(())
    }

    fn join(&self, position: usize, state: &mut EvalState<'_>) -> Result<(), Diagnostic> {
        let Some(atom) = self.plan.get(position) else {
            return self.head(state);
        };
        let table = if position == 0
            && let Some(delta_table) = self.delta_first
        {
            delta_table
        } else {
            self.full.get(atom.relation).ok_or_else(broken)?
        };
        if table.rows.count == 0 {
            return Ok(());
        }
        let mark = state.scratch.values.len();
        if let Some(index_id) = atom.index_id {
            for &col in &atom.lookup {
                let val = match atom.slots.get(col) {
                    Some(Slot::Constant(v)) => *v,
                    Some(Slot::Variable(i)) => state
                        .binding
                        .get(*i)
                        .copied()
                        .flatten()
                        .ok_or_else(broken)?,
                    None => return Err(broken()),
                };
                state.scratch.values.push(val);
            }
            let key = state.scratch.values.get(mark..).unwrap_or(&[]);
            state.meter.work(key.len(), Some(self.rule.id))?;
            let index = table.indexes.get(index_id).ok_or_else(broken)?;
            let range = index.lookup_range(&table.rows, key);
            state.scratch.values.truncate(mark);
            for &row_id in index.order.get(range).unwrap_or(&[]) {
                let row = table.rows.row(as_usize(row_id));
                self.step_row(atom, position, row, state)?;
            }
        } else {
            for slot in &atom.slots {
                let fixed = match slot {
                    Slot::Constant(v) => Some(*v),
                    Slot::Variable(i) => state.binding.get(*i).copied().flatten(),
                };
                let Some(v) = fixed else { break };
                state.scratch.values.push(v);
            }
            let range = table
                .rows
                .prefix_range(state.scratch.values.get(mark..).unwrap_or(&[]));
            state.scratch.values.truncate(mark);
            for row_idx in range {
                let row = table.rows.row(row_idx);
                self.step_row(atom, position, row, state)?;
            }
        }
        Ok(())
    }

    fn head(&self, state: &mut EvalState<'_>) -> Result<(), Diagnostic> {
        let rule = self.rule;
        let mark = state.scratch.values.len();
        for atom in &rule.negative {
            state
                .meter
                .work(atom.slots.len().saturating_add(1), Some(rule.id))?;
            let table = self.full.get(atom.relation).ok_or_else(broken)?;
            state.scratch.values.truncate(mark);
            ground_into(atom, state.binding, &mut state.scratch.values)?;
            if table
                .lookup_set
                .contains(&table.rows, state.scratch.values.get(mark..).unwrap_or(&[]))
            {
                state.scratch.values.truncate(mark);
                return Ok(());
            }
        }
        state
            .meter
            .work(rule.head.slots.len().saturating_add(1), Some(rule.id))?;
        state.scratch.values.truncate(mark);
        ground_into(&rule.head, state.binding, &mut state.scratch.values)?;
        let row = state.scratch.values.get(mark..).unwrap_or(&[]);
        let full_table = self.full.get(rule.head.relation).ok_or_else(broken)?;
        let (rows, seen) = state
            .pending
            .relations
            .get_mut(rule.head.relation)
            .ok_or_else(broken)?;
        if full_table.lookup_set.contains(&full_table.rows, row) || seen.contains(rows, row) {
            state.scratch.values.truncate(mark);
            return Ok(());
        }
        state
            .meter
            .derived(rule.id, row.len(), state.domain.bytes(row)?)?;
        state.pending.values = state.pending.values.saturating_add(row.len());
        state.meter.usage.peak_pending_values = state
            .meter
            .usage
            .peak_pending_values
            .max(state.pending.values);
        let _inserted = seen.insert(rows, row)?;
        state.scratch.values.truncate(mark);
        Ok(())
    }
}

fn absorb(
    pending: Pending,
    full: &mut [PackedTable],
    meter: &mut Meter,
) -> Result<BTreeMap<usize, PackedTable>, Diagnostic> {
    let mut delta = BTreeMap::new();
    for (relation, (mut rows, _)) in pending.relations.into_iter().enumerate() {
        if rows.count == 0 {
            continue;
        }
        rows.sort_and_dedup();
        let table = full.get_mut(relation).ok_or_else(broken)?;
        let merge_work = table
            .index_cost(rows.count)
            .ok_or_else(|| exhausted(None))?;
        meter.work(merge_work, None)?;
        table.merge(&rows)?;
        let mut recent = PackedTable {
            rows,
            lookup_set: RowHashSet::default(),
            indexes: table
                .indexes
                .iter()
                .map(|idx| ColumnIndex {
                    columns: idx.columns.clone(),
                    order: Vec::new(),
                })
                .collect(),
        };
        let recent_work = recent
            .index_cost(recent.rows.count)
            .ok_or_else(|| exhausted(None))?;
        meter.work(recent_work, None)?;
        recent.rebuild_indexes()?;
        delta.insert(relation, recent);
    }
    Ok(delta)
}

fn saturate(
    rules: &[&CompiledRule<'_>],
    full: &mut [PackedTable],
    domain: &Domain<'_>,
    meter: &mut Meter,
) -> Result<(), Diagnostic> {
    let overhead = rules.iter().fold(0_usize, |total, rule| {
        total
            .saturating_add(1)
            .saturating_add(rule.positive.len())
            .saturating_add(rule.negative.len())
    });
    let mut delta: Option<BTreeMap<usize, PackedTable>> = None;
    let mut scratch = Scratch::default();
    loop {
        meter.work(overhead, None)?;
        meter.usage.rounds = meter.usage.rounds.saturating_add(1);
        let mut pending = Pending {
            relations: domain
                .arities
                .iter()
                .map(|&a| (PackedRows::new(a), RowHashSet::default()))
                .collect(),
            values: 0,
        };
        for rule in rules {
            let mut binding = vec![None; rule.variables];
            let mut state = EvalState {
                binding: &mut binding,
                scratch: &mut scratch,
                domain,
                pending: &mut pending,
                meter,
            };
            match &delta {
                None => Pass {
                    rule,
                    plan: &rule.positive,
                    full: &*full,
                    delta_first: None,
                }
                .join(0, &mut state)?,
                Some(recent) => {
                    for (delta_rel, plan) in &rule.delta_plans {
                        if let Some(delta_table) = recent.get(delta_rel) {
                            Pass {
                                rule,
                                plan,
                                full: &*full,
                                delta_first: Some(delta_table),
                            }
                            .join(0, &mut state)?;
                        }
                    }
                }
            }
        }
        let next = absorb(pending, full, meter)?;
        if next.is_empty() {
            return Ok(());
        }
        delta = Some(next);
    }
}

fn render(
    program: &Program,
    domain: &Domain<'_>,
    full: &[PackedTable],
) -> Result<Vec<Relation>, Diagnostic> {
    let derived: BTreeSet<&str> = program
        .predicates
        .iter()
        .filter(|p| p.kind == RelationKind::Derived)
        .map(|p| p.name.as_str())
        .collect();
    let mut relations = Vec::with_capacity(derived.len());
    for (name, relation) in &domain.relations {
        if !derived.contains(name) {
            continue;
        }
        let table = full.get(*relation).ok_or_else(broken)?;
        let mut tuples = Vec::with_capacity(table.rows.count);
        for row_idx in 0..table.rows.count {
            let row = table.rows.row(row_idx);
            let mut tuple = Tuple::with_capacity(row.len());
            for &number in row {
                tuple.push(
                    domain
                        .values
                        .get(as_usize(number))
                        .ok_or_else(broken)?
                        .clone(),
                );
            }
            tuples.push(tuple);
        }
        relations.push(Relation {
            predicate: (*name).to_owned(),
            tuples,
        });
    }
    Ok(relations)
}

pub fn evaluate(
    program: &Program,
    facts: &Facts,
    admission: Budget,
    budget: ExecBudget,
) -> Result<Evaluation, Diagnostic> {
    let plan = validate(program, admission)?;
    let mut meter = Meter {
        budget,
        usage: Usage::default(),
    };
    let constants = validate_inputs(program, facts, budget, &mut meter.usage)?;
    let domain = build_domain(program, constants)?;
    let strata: BTreeMap<&str, usize> = plan
        .groups
        .iter()
        .flat_map(|g| g.predicates.iter().map(|n| (n.as_str(), g.stratum)))
        .collect();
    let mut rules: Vec<_> = program
        .rules
        .iter()
        .map(|r| domain.rule(r, &strata))
        .collect::<Result<_, _>>()?;
    rules.sort_by(|left, right| left.id.cmp(right.id));
    let mut full = load(facts, &domain, &mut rules, &mut meter)?;
    let levels: BTreeSet<usize> = rules.iter().map(|r| r.stratum).collect();
    for level in levels {
        let stratum: Vec<&CompiledRule<'_>> = rules.iter().filter(|r| r.stratum == level).collect();
        saturate(&stratum, &mut full, &domain, &mut meter)?;
    }
    Ok(Evaluation {
        relations: render(program, &domain, &full)?,
        usage: meter.usage,
    })
}
