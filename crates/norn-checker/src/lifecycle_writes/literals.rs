//! Literal values of record constructors in a decide graph's typed [`CoreProgram`] sites.
//!
//! Inspects `Op::Record`, `Op::List`, `Op::Const`, `Op::If`, and `Op::Match`
//! directly on typed Core IR without evaluating or parsing expression text.
//! A nested record constructor is read as [`Value::Object`], and any non-literal
//! binding is [`Value::Computed`].

use std::collections::BTreeMap;

use norn_ir::RuntimeValue;
use norn_ir::v2::core::{Block, CoreProgram, Literal, Op};
use norn_ir::v2::idx::ValueId;

/// Deepest record nesting followed; deeper records are treated as computed.
const MAX_DEPTH: usize = 32;

/// A member value of a constructed record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Value {
    /// Exactly one string or enum literal.
    Str(String),
    /// Exactly one boolean, number, date, or `null` literal.
    Scalar(RuntimeValue),
    /// Exactly one nested record constructor.
    Object(Record),
    /// Anything computed or dynamic.
    Computed,
}

/// One record constructor: its members in deterministic key order.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Record {
    members: Vec<(String, Value)>,
    closed: bool,
}

impl Record {
    /// Every member key in Core `Op::Record` is statically closed and unique.
    pub(super) const fn has_closed_keys(&self) -> bool {
        self.closed
    }

    /// Add a member while assembling the scalar columns of one table fact.
    pub(super) fn insert(&mut self, name: &str, value: Value) {
        if let Some((_, previous)) = self.members.iter_mut().find(|(member, _)| member == name) {
            *previous = value;
        } else {
            self.members.push((name.to_owned(), value));
        }
    }

    /// Reconstruct one dotted table column, within the depth limit.
    pub(super) fn insert_path(&mut self, path: &str, value: Value) {
        self.insert_path_at(path, value, MAX_DEPTH);
    }

    fn insert_path_at(&mut self, path: &str, value: Value, remaining: usize) {
        let Some((head, tail)) = path.split_once('.') else {
            self.insert(path, value);
            return;
        };
        if remaining == 0 {
            self.insert(head, Value::Computed);
            return;
        }
        let mut nested = match self.get(head) {
            Some(Value::Object(record)) => record.clone(),
            _ => Self::default(),
        };
        nested.insert_path_at(tail, value, remaining.saturating_sub(1));
        self.insert(head, Value::Object(nested));
    }

    /// The value of member `name`.
    pub(super) fn get(&self, name: &str) -> Option<&Value> {
        self.members
            .iter()
            .find(|(member, _)| member == name)
            .map(|(_, value)| value)
    }

    /// The string literal of member `name`.
    pub(super) fn literal(&self, name: &str) -> Option<&str> {
        match self.get(name) {
            Some(Value::Str(value)) => Some(value),
            _ => None,
        }
    }

    /// The record's members in order.
    pub(super) fn entries(&self) -> impl Iterator<Item = (&str, &Value)> {
        self.members
            .iter()
            .map(|(name, value)| (name.as_str(), value))
    }

    fn runtime_value(&self) -> Option<RuntimeValue> {
        let mut entries = BTreeMap::new();
        for (name, value) in &self.members {
            entries.insert(name.clone(), value.runtime_value()?);
        }
        Some(RuntimeValue::Object(entries))
    }
}

impl Value {
    /// The exact runtime value when this member is a literal value.
    pub(super) fn runtime_value(&self) -> Option<RuntimeValue> {
        match self {
            Self::Str(value) => Some(RuntimeValue::String(value.clone())),
            Self::Scalar(value) => Some(value.clone()),
            Self::Object(record) => record.runtime_value(),
            Self::Computed => None,
        }
    }
}

fn literal_to_value(literal: &Literal) -> Value {
    match literal {
        Literal::Text(s) | Literal::Enum(s) => Value::Str(s.clone()),
        Literal::Bool(flag) => Value::Scalar(RuntimeValue::Bool(*flag)),
        Literal::Int(n) => Value::Scalar(RuntimeValue::Number(norn_ir::Decimal::from(*n))),
        Literal::Decimal(dec) => dec
            .as_str()
            .parse::<norn_ir::Decimal>()
            .ok()
            .map_or(Value::Computed, |n| Value::Scalar(RuntimeValue::Number(n))),
        Literal::Date(date) => Value::Str(date.clone()),
        Literal::None => Value::Scalar(RuntimeValue::Null),
    }
}

fn resolve_value(id: ValueId, bindings: &BTreeMap<ValueId, &Op>, depth: usize) -> Value {
    if depth > MAX_DEPTH {
        return Value::Computed;
    }
    match bindings.get(&id) {
        Some(Op::Const { value }) => literal_to_value(value),
        Some(Op::Record { fields }) => {
            let mut members = Vec::with_capacity(fields.len());
            for (k, v) in fields {
                members.push((
                    k.clone(),
                    resolve_value(*v, bindings, depth.saturating_add(1)),
                ));
            }
            Record {
                members,
                closed: depth < MAX_DEPTH,
            }
            .into_value()
        }
        _ => Value::Computed,
    }
}

impl Record {
    fn into_value(self) -> Value {
        Value::Object(self)
    }
}

fn collect_records_in_block<'a>(
    block: &'a Block,
    outer: &BTreeMap<ValueId, &'a Op>,
    out: &mut Vec<Record>,
) {
    let mut bindings = outer.clone();
    for binding in &block.lets {
        match &binding.op {
            Op::Record { fields } => {
                let mut members = Vec::with_capacity(fields.len());
                for (k, v) in fields {
                    members.push((k.clone(), resolve_value(*v, &bindings, 1)));
                }
                out.push(Record {
                    members,
                    closed: true,
                });
            }
            Op::If {
                then, otherwise, ..
            } => {
                collect_records_in_block(then, &bindings, out);
                collect_records_in_block(otherwise, &bindings, out);
            }
            Op::Fold { step, .. } => {
                collect_records_in_block(step, &bindings, out);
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
            | Op::List { .. }
            | Op::Field { .. }
            | Op::Declassify { .. }
            | Op::Endorse { .. }
            | Op::ReadSetting { .. } => {}
        }
        bindings.insert(binding.id, &binding.op);
    }
}

/// Every record constructor of `program`, nested ones included, in block order.
pub(super) fn records(program: &CoreProgram) -> Vec<Record> {
    let mut out = Vec::new();
    let empty = BTreeMap::new();
    collect_records_in_block(&program.body, &empty, &mut out);
    for table in program.tables.iter() {
        for arm in table.arms.iter() {
            if let Some(guard) = &arm.guard {
                collect_records_in_block(guard, &empty, &mut out);
            }
            collect_records_in_block(&arm.body, &empty, &mut out);
        }
    }
    out
}

fn extract_closed_list<'a>(
    id: ValueId,
    bindings: &BTreeMap<ValueId, &'a Op>,
    program: &'a CoreProgram,
    depth: usize,
    out: &mut Vec<Record>,
) -> bool {
    if depth > MAX_DEPTH {
        return false;
    }
    match bindings.get(&id) {
        Some(Op::List { items }) => items.iter().all(|item| {
            extract_closed_item(*item, bindings, program, depth.saturating_add(1), out)
        }),
        Some(Op::ListConcat { lhs, rhs }) => {
            extract_closed_list(*lhs, bindings, program, depth.saturating_add(1), out)
                && extract_closed_list(*rhs, bindings, program, depth.saturating_add(1), out)
        }
        Some(Op::If {
            then, otherwise, ..
        }) => {
            extract_closed_list_block(then, bindings, program, depth.saturating_add(1), out)
                && extract_closed_list_block(
                    otherwise,
                    bindings,
                    program,
                    depth.saturating_add(1),
                    out,
                )
        }
        Some(Op::Match { table, .. }) => program.tables.get(*table).is_some_and(|t| {
            t.arms.iter().all(|arm| {
                extract_closed_list_block(
                    &arm.body,
                    bindings,
                    program,
                    depth.saturating_add(1),
                    out,
                )
            })
        }),
        _ => false,
    }
}

fn extract_closed_item<'a>(
    id: ValueId,
    bindings: &BTreeMap<ValueId, &'a Op>,
    program: &'a CoreProgram,
    depth: usize,
    out: &mut Vec<Record>,
) -> bool {
    if depth > MAX_DEPTH {
        return false;
    }
    match bindings.get(&id) {
        Some(Op::Record { fields }) => {
            let mut members = Vec::with_capacity(fields.len());
            for (k, v) in fields {
                members.push((k.clone(), resolve_value(*v, bindings, 1)));
            }
            out.push(Record {
                members,
                closed: true,
            });
            true
        }
        Some(Op::If {
            then, otherwise, ..
        }) => {
            extract_closed_item_block(then, bindings, program, depth.saturating_add(1), out)
                && extract_closed_item_block(
                    otherwise,
                    bindings,
                    program,
                    depth.saturating_add(1),
                    out,
                )
        }
        _ => false,
    }
}

fn extract_closed_list_block<'a>(
    block: &'a Block,
    outer: &BTreeMap<ValueId, &'a Op>,
    program: &'a CoreProgram,
    depth: usize,
    out: &mut Vec<Record>,
) -> bool {
    let mut bindings = outer.clone();
    for binding in &block.lets {
        bindings.insert(binding.id, &binding.op);
    }
    extract_closed_list(block.result, &bindings, program, depth, out)
}

fn extract_closed_item_block<'a>(
    block: &'a Block,
    outer: &BTreeMap<ValueId, &'a Op>,
    program: &'a CoreProgram,
    depth: usize,
    out: &mut Vec<Record>,
) -> bool {
    let mut bindings = outer.clone();
    for binding in &block.lets {
        bindings.insert(binding.id, &binding.op);
    }
    extract_closed_item(block.result, &bindings, program, depth, out)
}

/// Every closed fact-change record constructor of a fact-list program when
/// the program is provably composed only of static lists, `if`/`match`
/// branches, and closed record constructors. Returns `None` if any dynamic or
/// opaque item could emit an arbitrary fact at runtime.
pub(super) fn closed_fact_records(program: &CoreProgram) -> Option<Vec<Record>> {
    let mut out = Vec::new();
    extract_closed_list_block(&program.body, &BTreeMap::new(), program, 0, &mut out).then_some(out)
}

/// One complete scalar or record literal; other programs stay computed.
pub(super) fn whole_value(program: &CoreProgram) -> Value {
    if !program.params.is_empty() || !program.tables.is_empty() {
        return Value::Computed;
    }
    let bindings: BTreeMap<_, _> = program
        .body
        .lets
        .iter()
        .map(|binding| (binding.id, &binding.op))
        .collect();
    resolve_value(program.body.result, &bindings, 0)
}

/// The literal when `program` returns exactly one string or enum literal.
pub(super) fn whole_literal(program: &CoreProgram) -> Option<String> {
    if let Value::Str(value) = whole_value(program) {
        Some(value)
    } else {
        None
    }
}
