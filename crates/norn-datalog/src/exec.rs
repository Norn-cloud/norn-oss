use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;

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

type Row = Vec<u32>;
type Table = BTreeSet<Row>;
type Buckets = BTreeMap<Row, Table>;

#[derive(Clone, Default)]
struct IndexedTable {
    rows: Table,
    indexes: BTreeMap<Vec<usize>, Buckets>,
}

impl IndexedTable {
    fn index(&mut self, row: &[u32], meter: &mut Meter) -> Result<(), Diagnostic> {
        for (columns, buckets) in &mut self.indexes {
            meter.work(columns.len().saturating_add(row.len()), None)?;
            let key = columns
                .iter()
                .map(|&i| row.get(i).copied().ok_or_else(broken))
                .collect::<Result<Row, _>>()?;
            buckets.entry(key).or_default().insert(row.to_vec());
        }
        Ok(())
    }

    fn extend(&mut self, rows: &Table, meter: &mut Meter) -> Result<(), Diagnostic> {
        for row in rows {
            self.index(row, meter)?;
            self.rows.insert(row.clone());
        }
        Ok(())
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
        let usage = &mut self.usage;
        add(
            &mut usage.derived_facts,
            1,
            budget.max_derived_facts,
            Some(rule),
        )?;
        add(
            &mut usage.derived_values,
            width,
            budget.max_derived_values,
            Some(rule),
        )?;
        add(
            &mut usage.result_bytes,
            bytes,
            budget.max_result_bytes,
            Some(rule),
        )
    }
}

fn key(value: &Value) -> Result<Vec<u8>, Diagnostic> {
    norn_canonical::canonical_json_of(value)
        .map_err(|_unencodable| refusal(Code::UnencodableValue, None, None))
}

enum Slot {
    Variable(usize),
    Constant(u32),
}

struct CompiledAtom {
    relation: usize,
    slots: Vec<Slot>,
    lookup: Vec<usize>,
}

struct CompiledRule<'a> {
    id: &'a str,
    stratum: usize,
    head: CompiledAtom,
    positive: Vec<CompiledAtom>,
    negative: Vec<CompiledAtom>,
    variables: usize,
}

struct Domain<'a> {
    relations: BTreeMap<&'a str, usize>,
    numbers: BTreeMap<Vec<u8>, u32>,
    values: Vec<Value>,
    sizes: Vec<usize>,
}

impl Domain<'_> {
    fn number(&self, key: &[u8]) -> Result<u32, Diagnostic> {
        self.numbers.get(key).copied().ok_or_else(broken)
    }

    fn bytes(&self, row: &[u32]) -> Result<usize, Diagnostic> {
        let mut total = 0_usize;
        for number in row {
            let index = usize::try_from(*number).map_err(|_overflow| broken())?;
            let size = *self.sizes.get(index).ok_or_else(broken)?;
            total = total.checked_add(size).ok_or_else(broken)?;
        }
        Ok(total)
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
        let mut slots = Vec::with_capacity(atom.terms.len());
        for term in &atom.terms {
            slots.push(match term {
                Term::Variable(name) => {
                    let next = variables.len();
                    Slot::Variable(*variables.entry(name.clone()).or_insert(next))
                }
                Term::Constant(value) => Slot::Constant(self.number(&key(value)?)?),
                Term::Aggregate(_) => {
                    return Err(refusal(Code::AggregateNotAdmitted, None, None));
                }
            });
        }
        Ok(CompiledAtom {
            relation,
            slots,
            lookup: Vec::new(),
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
        let mut bound = BTreeSet::new();
        for atom in &mut positive {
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
        let head = self.atom(&rule.head, &mut variables)?;
        Ok(CompiledRule {
            id: &rule.id,
            stratum: *strata
                .get(rule.head.predicate.as_str())
                .ok_or_else(broken)?,
            head,
            positive,
            negative,
            variables: variables.len(),
        })
    }
}

type Inputs<'f> = (
    BTreeMap<String, BTreeSet<Vec<Vec<u8>>>>,
    BTreeMap<Vec<u8>, &'f Value>,
);

fn inputs<'f>(
    program: &Program,
    facts: &'f Facts,
    budget: ExecBudget,
    usage: &mut Usage,
) -> Result<Inputs<'f>, Diagnostic> {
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
        .map(|predicate| (predicate.name.as_str(), predicate))
        .collect();
    let mut text = 0_usize;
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
        for text_value in tuples.iter().flatten().flat_map(constant_texts) {
            add(&mut text, text_value.len(), budget.max_text_bytes, None)?;
        }
    }
    let mut distinct = BTreeMap::new();
    let mut constants = BTreeMap::new();
    for (name, tuples) in facts {
        if tuples
            .iter()
            .flatten()
            .flat_map(constant_texts)
            .any(|text_value| norn_canonical::nfc(text_value) != text_value)
        {
            return Err(refusal(Code::NoncanonicalConstant, None, Some(name)));
        }
        let mut rows = BTreeSet::new();
        for tuple in tuples {
            let mut row = Vec::with_capacity(tuple.len());
            for value in tuple {
                let encoded = key(value)?;
                constants.entry(encoded.clone()).or_insert(value);
                row.push(encoded);
            }
            rows.insert(row);
        }
        distinct.insert(name.clone(), rows);
    }
    Ok((distinct, constants))
}

fn domain<'a>(
    program: &'a Program,
    mut constants: BTreeMap<Vec<u8>, &'a Value>,
) -> Result<Domain<'a>, Diagnostic> {
    for rule in &program.rules {
        for atom in std::iter::once(&rule.head).chain(rule.body.iter().map(Literal::atom)) {
            for term in &atom.terms {
                if let Term::Constant(value) = term {
                    constants.entry(key(value)?).or_insert(value);
                }
            }
        }
    }
    let mut numbers = BTreeMap::new();
    let mut values = Vec::with_capacity(constants.len());
    let mut sizes = Vec::with_capacity(constants.len());
    for (encoded, value) in constants {
        let number = u32::try_from(values.len()).map_err(|_overflow| exhausted(None))?;
        sizes.push(encoded.len());
        numbers.insert(encoded, number);
        values.push(value.clone());
    }
    let names: BTreeSet<&str> = program
        .predicates
        .iter()
        .map(|predicate| predicate.name.as_str())
        .collect();
    Ok(Domain {
        relations: names.into_iter().zip(0..).collect(),
        numbers,
        values,
        sizes,
    })
}

fn load(
    keyed: &BTreeMap<String, BTreeSet<Vec<Vec<u8>>>>,
    domain: &Domain<'_>,
    rules: &[CompiledRule<'_>],
    meter: &mut Meter,
) -> Result<Vec<IndexedTable>, Diagnostic> {
    let mut tables = vec![IndexedTable::default(); domain.relations.len()];
    for atom in rules
        .iter()
        .flat_map(|rule| &rule.positive)
        .filter(|atom| !atom.lookup.is_empty())
    {
        tables
            .get_mut(atom.relation)
            .ok_or_else(broken)?
            .indexes
            .entry(atom.lookup.clone())
            .or_default();
    }
    for (name, rows) in keyed {
        let relation = *domain.relations.get(name.as_str()).ok_or_else(broken)?;
        let table = tables.get_mut(relation).ok_or_else(broken)?;
        for encoded in rows {
            meter.work(encoded.len().max(1), None)?;
            meter.usage.input_facts = meter.usage.input_facts.saturating_add(1);
            let row = encoded
                .iter()
                .map(|value| domain.number(value))
                .collect::<Result<Row, _>>()?;
            table.index(&row, meter)?;
            table.rows.insert(row);
        }
    }
    Ok(tables)
}

fn prefix(atom: &CompiledAtom, binding: &[Option<u32>]) -> Row {
    let mut prefix = Row::new();
    for slot in &atom.slots {
        let fixed = match slot {
            Slot::Constant(value) => Some(*value),
            Slot::Variable(index) => binding.get(*index).copied().flatten(),
        };
        let Some(value) = fixed else { break };
        prefix.push(value);
    }
    prefix
}

fn unify(atom: &CompiledAtom, row: &[u32], binding: &mut [Option<u32>]) -> Option<Vec<usize>> {
    let mut bound = Vec::new();
    for (slot, value) in atom.slots.iter().zip(row) {
        let agrees = match slot {
            Slot::Constant(constant) => constant == value,
            Slot::Variable(index) => match binding.get_mut(*index) {
                Some(Some(current)) => *current == *value,
                Some(unbound @ None) => {
                    *unbound = Some(*value);
                    bound.push(*index);
                    true
                }
                None => false,
            },
        };
        if !agrees {
            release(binding, &bound);
            return None;
        }
    }
    Some(bound)
}

fn release(binding: &mut [Option<u32>], bound: &[usize]) {
    for index in bound {
        if let Some(slot) = binding.get_mut(*index) {
            *slot = None;
        }
    }
}

fn ground(atom: &CompiledAtom, binding: &[Option<u32>]) -> Result<Row, Diagnostic> {
    atom.slots
        .iter()
        .map(|slot| match slot {
            Slot::Constant(value) => Ok(*value),
            Slot::Variable(index) => binding.get(*index).copied().flatten().ok_or_else(broken),
        })
        .collect()
}

struct Pass<'s, 'r> {
    rule: &'s CompiledRule<'r>,
    full: &'s [IndexedTable],
    delta: Option<(usize, &'s BTreeMap<usize, IndexedTable>)>,
}

struct Pending {
    rows: Vec<Table>,
    values: usize,
}

impl Pass<'_, '_> {
    fn join(
        &self,
        position: usize,
        binding: &mut [Option<u32>],
        domain: &Domain<'_>,
        pending: &mut Pending,
        meter: &mut Meter,
    ) -> Result<(), Diagnostic> {
        let rule = self.rule;
        let Some(atom) = rule.positive.get(position) else {
            return self.head(binding, domain, pending, meter);
        };
        let empty = IndexedTable::default();
        let table = match self.delta {
            Some((at, recent)) if at == position => recent.get(&atom.relation).unwrap_or(&empty),
            Some(_) | None => self.full.get(atom.relation).ok_or_else(broken)?,
        };
        let (rows, leading) = if atom.lookup.is_empty() {
            (&table.rows, prefix(atom, binding))
        } else {
            let key = atom
                .lookup
                .iter()
                .map(|&i| match atom.slots.get(i) {
                    Some(Slot::Constant(value)) => Ok(*value),
                    Some(Slot::Variable(index)) => {
                        binding.get(*index).copied().flatten().ok_or_else(broken)
                    }
                    None => Err(broken()),
                })
                .collect::<Result<Row, _>>()?;
            meter.work(key.len(), Some(rule.id))?;
            let Some(bucket) = table
                .indexes
                .get(&atom.lookup)
                .ok_or_else(broken)?
                .get(&key)
            else {
                return Ok(());
            };
            (bucket, Row::new())
        };
        for row in rows
            .range(leading.clone()..)
            .take_while(|row| row.starts_with(&leading))
        {
            meter.work(row.len().saturating_add(1), Some(rule.id))?;
            if let Some(bound) = unify(atom, row, binding) {
                let result = self.join(position.saturating_add(1), binding, domain, pending, meter);
                release(binding, &bound);
                result?;
            }
        }
        Ok(())
    }

    fn head(
        &self,
        binding: &[Option<u32>],
        domain: &Domain<'_>,
        pending: &mut Pending,
        meter: &mut Meter,
    ) -> Result<(), Diagnostic> {
        let rule = self.rule;
        for atom in &rule.negative {
            meter.work(atom.slots.len().saturating_add(1), Some(rule.id))?;
            let table = self.full.get(atom.relation).ok_or_else(broken)?;
            if table.rows.contains(&ground(atom, binding)?) {
                return Ok(());
            }
        }
        meter.work(rule.head.slots.len().saturating_add(1), Some(rule.id))?;
        let row = ground(&rule.head, binding)?;
        let known = self
            .full
            .get(rule.head.relation)
            .ok_or_else(broken)?
            .rows
            .contains(&row);
        let queue = pending
            .rows
            .get_mut(rule.head.relation)
            .ok_or_else(broken)?;
        if known || queue.contains(&row) {
            return Ok(());
        }
        meter.derived(rule.id, row.len(), domain.bytes(&row)?)?;
        pending.values = pending.values.saturating_add(row.len());
        meter.usage.peak_pending_values = meter.usage.peak_pending_values.max(pending.values);
        queue.insert(row);
        Ok(())
    }
}

fn absorb(
    pending: Pending,
    full: &mut [IndexedTable],
    meter: &mut Meter,
) -> Result<BTreeMap<usize, IndexedTable>, Diagnostic> {
    let mut delta = BTreeMap::new();
    for (relation, rows) in pending.rows.into_iter().enumerate() {
        if rows.is_empty() {
            continue;
        }
        let table = full.get_mut(relation).ok_or_else(broken)?;
        table.extend(&rows, meter)?;
        let mut recent = IndexedTable {
            rows: Table::new(),
            indexes: table
                .indexes
                .keys()
                .cloned()
                .map(|columns| (columns, Buckets::new()))
                .collect(),
        };
        for row in &rows {
            recent.index(row, meter)?;
        }
        recent.rows = rows;
        delta.insert(relation, recent);
    }
    Ok(delta)
}

fn saturate(
    rules: &[&CompiledRule<'_>],
    full: &mut [IndexedTable],
    domain: &Domain<'_>,
    meter: &mut Meter,
) -> Result<(), Diagnostic> {
    let own: BTreeSet<usize> = rules.iter().map(|rule| rule.head.relation).collect();
    let overhead = rules.iter().fold(0_usize, |total, rule| {
        total
            .saturating_add(1)
            .saturating_add(rule.positive.len())
            .saturating_add(rule.negative.len())
    });
    let mut delta: Option<BTreeMap<usize, IndexedTable>> = None;
    loop {
        meter.work(overhead, None)?;
        meter.usage.rounds = meter.usage.rounds.saturating_add(1);
        let mut pending = Pending {
            rows: vec![Table::new(); full.len()],
            values: 0,
        };
        for rule in rules {
            let mut binding = vec![None; rule.variables];
            match &delta {
                None => Pass {
                    rule,
                    full: &*full,
                    delta: None,
                }
                .join(0, &mut binding, domain, &mut pending, meter)?,
                Some(recent) => {
                    for (position, atom) in rule.positive.iter().enumerate() {
                        if own.contains(&atom.relation) && recent.contains_key(&atom.relation) {
                            Pass {
                                rule,
                                full: &*full,
                                delta: Some((position, recent)),
                            }
                            .join(
                                0,
                                &mut binding,
                                domain,
                                &mut pending,
                                meter,
                            )?;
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
    full: &[IndexedTable],
) -> Result<Vec<Relation>, Diagnostic> {
    let derived: BTreeSet<&str> = program
        .predicates
        .iter()
        .filter(|predicate| predicate.kind == RelationKind::Derived)
        .map(|predicate| predicate.name.as_str())
        .collect();
    let mut relations = Vec::with_capacity(derived.len());
    for (name, relation) in &domain.relations {
        if !derived.contains(name) {
            continue;
        }
        let mut tuples = Vec::new();
        for row in &full.get(*relation).ok_or_else(broken)?.rows {
            let mut tuple = Tuple::with_capacity(row.len());
            for number in row {
                let index = usize::try_from(*number).map_err(|_overflow| broken())?;
                tuple.push(domain.values.get(index).ok_or_else(broken)?.clone());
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
    let (keyed, constants) = inputs(program, facts, budget, &mut meter.usage)?;
    let domain = domain(program, constants)?;
    let strata: BTreeMap<&str, usize> = plan
        .groups
        .iter()
        .flat_map(|group| {
            group
                .predicates
                .iter()
                .map(|name| (name.as_str(), group.stratum))
        })
        .collect();
    let mut rules = Vec::with_capacity(program.rules.len());
    for rule in &program.rules {
        rules.push(domain.rule(rule, &strata)?);
    }
    rules.sort_by(|left, right| left.id.cmp(right.id));
    let mut full = load(&keyed, &domain, &rules, &mut meter)?;
    let levels: BTreeSet<usize> = rules.iter().map(|rule| rule.stratum).collect();
    for level in levels {
        let stratum: Vec<&CompiledRule<'_>> =
            rules.iter().filter(|rule| rule.stratum == level).collect();
        saturate(&stratum, &mut full, &domain, &mut meter)?;
    }
    Ok(Evaluation {
        relations: render(program, &domain, &full)?,
        usage: meter.usage,
    })
}
