//! Two-stage recursive Datalog over governed Arrow batches. Stage one loads
//! thin edge columns into Ring-0 `norn-datalog`; stage two evaluates the
//! recursive program to its fixpoint and hands the derived tuples back to
//! `DataFusion` as a typed, labelled `MemTable`. `DataFusion` never runs inside
//! the fixpoint.
//!
//! After parsing, charge every inline fact and every required Arrow row
//! before loading tuples. Check acyclic inputs on their first two columns.
//! The output limit applies after the fixpoint and does not bound intermediate work.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt;
use std::sync::Arc;

use datafusion::arrow::array::{Array, ArrayRef, Int64Array, StringArray, StringViewArray};
use datafusion::arrow::datatypes::{DataType, Field, Schema};
use datafusion::arrow::record_batch::{RecordBatch, RecordBatchOptions};
use datafusion::datasource::MemTable;
use datafusion::prelude::SessionContext;
use norn_datalog::surface::{
    Budget as SurfaceBudget, NumberedFactsBuilder, Program, Value, ValueInterner,
    evaluate_numbered, parse_program,
};
use norn_ir::v2::label::LabelSet;

use crate::snapshot_bus::{LABEL_METADATA_KEY, ROWS_LABEL_METADATA_KEY, label_join, label_json};

/// One governed input relation: `columns` of `batch`, in order, become the
/// tuples of `predicate`.
#[derive(Debug, Clone, Copy)]
pub struct DatalogRelation<'a> {
    pub predicate: &'a str,
    pub batch: &'a RecordBatch,
    pub columns: &'a [&'a str],
    pub acyclic: bool,
}

/// The Arrow type of one derived column.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DatalogColumnType {
    Int64,
    Text,
}

/// The derived relation to materialize and its typed column names.
#[derive(Debug, Clone, Copy)]
pub struct DatalogOutput<'a> {
    pub predicate: &'a str,
    pub columns: &'a [(&'a str, DatalogColumnType)],
}

/// Fail-closed work bounds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DatalogBudget {
    /// All program facts plus required Arrow rows, before deduplication.
    pub max_input_facts: usize,
    pub max_output_rows: usize,
}

impl DatalogBudget {
    /// A budget of `max_input_facts` loaded facts and `max_output_rows` derived rows.
    #[must_use]
    pub const fn new(max_input_facts: usize, max_output_rows: usize) -> Self {
        Self {
            max_input_facts,
            max_output_rows,
        }
    }
}

/// Why the bridge refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BridgeError {
    Ungoverned { predicate: String, column: String },
    UnknownColumn { predicate: String, column: String },
    UnsupportedColumn { predicate: String, column: String },
    NullValue { predicate: String, column: String },
    InputBudget { limit: usize },
    OutputBudget { limit: usize, derived: usize },
    Cycle { predicate: String, node: String },
    Program(String),
    OutputShape { predicate: String, column: String },
    Arrow(String),
}

impl fmt::Display for BridgeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "datalog bridge refused: {self:?}")
    }
}

impl std::error::Error for BridgeError {}

/// Derived tuples in sorted order, labelled with the join of every input
/// relation the output predicate depends on.
#[derive(Debug, Clone)]
pub struct RecursiveBatch {
    pub batch: RecordBatch,
    pub label: LabelSet,
    /// Total charged to the input budget, including repeated fact declarations.
    pub input_facts: usize,
}

impl RecursiveBatch {
    /// Register the derived batch as `DataFusion` table `name`.
    pub fn register(&self, ctx: &SessionContext, name: &str) -> Result<(), BridgeError> {
        let table = MemTable::try_new(self.batch.schema(), vec![vec![self.batch.clone()]])
            .map_err(|err| BridgeError::Arrow(err.to_string()))?;
        ctx.register_table(name, Arc::new(table))
            .map_err(|err| BridgeError::Arrow(err.to_string()))?;
        Ok(())
    }
}

/// Load `inputs` into `norn-datalog`, evaluate `program` to its fixpoint, and
/// materialize `output` as a labelled Arrow batch.
/// The program must define the output. Each external predicate it depends on,
/// including through negation, requires at least one labelled batch. Pass a
/// zero-row batch for a known empty relation. All batches must match the
/// predicate's arity and cannot also be program facts or rule heads.
pub fn evaluate_recursive(
    program: &str,
    inputs: &[DatalogRelation<'_>],
    output: &DatalogOutput<'_>,
    budget: DatalogBudget,
) -> Result<RecursiveBatch, BridgeError> {
    let parsed = parse_program(program).map_err(|err| BridgeError::Program(err.to_string()))?;
    let needed = parsed.needed([output.predicate]);
    let mut builder = NumberedFactsBuilder::new();
    let mut label = LabelSet::default();
    let mut by_predicate: BTreeMap<&str, Vec<&DatalogRelation<'_>>> = BTreeMap::new();
    for relation in inputs {
        by_predicate
            .entry(relation.predicate)
            .or_default()
            .push(relation);
    }
    check_bindings(&parsed, &needed, &by_predicate, output)?;
    let limit = budget.max_input_facts;
    let input_facts = std::iter::once(parsed.facts.len())
        .chain(
            needed
                .iter()
                .filter_map(|name| by_predicate.get(name.as_str()))
                .flatten()
                .map(|relation| relation.batch.num_rows()),
        )
        .try_fold(0_usize, |total, count| {
            total.checked_add(count).filter(|sum| *sum <= limit)
        })
        .ok_or(BridgeError::InputBudget { limit })?;
    let mut row_buf = Vec::new();
    for predicate in &needed {
        let Some(predicate_relations) = by_predicate.get(predicate.as_str()) else {
            continue;
        };
        let mut edges: Vec<(u32, u32)> = Vec::new();
        let require_acyclic = predicate_requires_acyclic(predicate_relations)?;
        for relation in predicate_relations {
            label = label_join(&label, &relation_label(relation)?);
            load_relation_ids(
                relation,
                &mut builder,
                &mut row_buf,
                if require_acyclic {
                    Some(&mut edges)
                } else {
                    None
                },
            )?;
        }
        if require_acyclic {
            check_acyclic_ids(predicate.as_str(), &edges, builder.interner())?;
        }
    }
    let facts = builder.finish();
    let wanted = [output.predicate];
    let eval_budget = SurfaceBudget {
        max_input_facts: budget.max_input_facts,
        ..SurfaceBudget::default()
    };
    let derived = evaluate_numbered(&parsed, &facts, Some(&wanted), eval_budget)
        .map_err(|err| BridgeError::Program(err.to_string()))?;
    let tuples = derived.tuples(output.predicate);
    if tuples.len() > budget.max_output_rows {
        return Err(BridgeError::OutputBudget {
            limit: budget.max_output_rows,
            derived: tuples.len(),
        });
    }
    let batch = materialize(output, tuples, &label)?;
    Ok(RecursiveBatch {
        batch,
        label,
        input_facts,
    })
}

/// Absent stored relations evaluate as empty. In particular a missing
/// negated relation would admit rows without carrying that input's markings.
fn check_bindings(
    parsed: &Program,
    needed: &BTreeSet<String>,
    by_predicate: &BTreeMap<&str, Vec<&DatalogRelation<'_>>>,
    output: &DatalogOutput<'_>,
) -> Result<(), BridgeError> {
    let defined = parsed.defined();
    if !defined.contains(output.predicate) {
        return Err(BridgeError::Program(format!(
            "program does not define output predicate `{}`",
            output.predicate
        )));
    }
    let arities = parsed
        .arities()
        .map_err(|err| BridgeError::Program(err.to_string()))?;
    for name in needed {
        let batches = by_predicate.get(name.as_str());
        match (defined.get(name.as_str()), batches) {
            (Some(_), Some(_)) => {
                return Err(BridgeError::Program(format!(
                    "program defines governed input predicate `{name}`"
                )));
            }
            (None, None) => {
                return Err(BridgeError::Program(format!(
                    "missing governed input predicate `{name}`"
                )));
            }
            _ => {}
        }
        let arity = arities.get(name).copied();
        if (name == output.predicate && Some(output.columns.len()) != arity)
            || batches
                .into_iter()
                .flatten()
                .any(|batch| Some(batch.columns.len()) != arity)
        {
            return Err(BridgeError::Program(format!(
                "column count differs from arity of predicate `{name}`"
            )));
        }
    }
    Ok(())
}

fn predicate_requires_acyclic(relations: &[&DatalogRelation<'_>]) -> Result<bool, BridgeError> {
    let mut require_acyclic = false;
    for relation in relations {
        if relation.acyclic {
            if relation.columns.len() < 2 {
                return Err(BridgeError::Program(format!(
                    "acyclic relation {:?} requires at least 2 columns",
                    relation.predicate
                )));
            }
            require_acyclic = true;
        }
    }
    Ok(require_acyclic)
}

fn relation_error(relation: &DatalogRelation<'_>, column: &str) -> (String, String) {
    (relation.predicate.to_owned(), column.to_owned())
}

fn parse_label(raw: Option<&String>) -> Option<LabelSet> {
    serde_json::from_str(raw?).ok()
}

fn relation_label(relation: &DatalogRelation<'_>) -> Result<LabelSet, BridgeError> {
    let schema = relation.batch.schema_ref();
    let ungoverned = |column: &str| {
        let (predicate, column) = relation_error(relation, column);
        BridgeError::Ungoverned { predicate, column }
    };
    let mut label = parse_label(schema.metadata().get(ROWS_LABEL_METADATA_KEY))
        .ok_or_else(|| ungoverned(ROWS_LABEL_METADATA_KEY))?;
    for column in relation.columns {
        let field = schema.field_with_name(column).map_err(|_missing| {
            let (predicate, column) = relation_error(relation, column);
            BridgeError::UnknownColumn { predicate, column }
        })?;
        let column_label = parse_label(field.metadata().get(LABEL_METADATA_KEY))
            .ok_or_else(|| ungoverned(column))?;
        label = label_join(&label, &column_label);
    }
    Ok(label)
}

fn column_ids(
    relation: &DatalogRelation<'_>,
    column: &str,
    builder: &mut NumberedFactsBuilder,
) -> Result<Vec<u32>, BridgeError> {
    let (predicate, name) = relation_error(relation, column);
    let array =
        relation
            .batch
            .column_by_name(column)
            .ok_or_else(|| BridgeError::UnknownColumn {
                predicate: predicate.clone(),
                column: name.clone(),
            })?;
    if array.null_count() > 0 {
        return Err(BridgeError::NullValue {
            predicate,
            column: name,
        });
    }
    let any = array.as_any();
    if let Some(ints) = any.downcast_ref::<Int64Array>() {
        let mut ids = Vec::with_capacity(ints.len());
        for &val in ints.values() {
            let id = builder
                .intern_i64(val)
                .map_err(|err| BridgeError::Program(err.to_string()))?;
            ids.push(id);
        }
        return Ok(ids);
    }
    if let Some(text) = any.downcast_ref::<StringViewArray>() {
        let mut ids = Vec::with_capacity(text.len());
        for val in text.iter().flatten() {
            let id = builder
                .intern_str(val)
                .map_err(|err| BridgeError::Program(err.to_string()))?;
            ids.push(id);
        }
        return Ok(ids);
    }
    if let Some(text) = any.downcast_ref::<StringArray>() {
        let mut ids = Vec::with_capacity(text.len());
        for val in text.iter().flatten() {
            let id = builder
                .intern_str(val)
                .map_err(|err| BridgeError::Program(err.to_string()))?;
            ids.push(id);
        }
        return Ok(ids);
    }
    Err(BridgeError::UnsupportedColumn {
        predicate,
        column: name,
    })
}

fn load_relation_ids(
    relation: &DatalogRelation<'_>,
    builder: &mut NumberedFactsBuilder,
    row_buf: &mut Vec<u32>,
    mut edges: Option<&mut Vec<(u32, u32)>>,
) -> Result<(), BridgeError> {
    let mut cols = Vec::with_capacity(relation.columns.len());
    for column in relation.columns {
        cols.push(column_ids(relation, column, builder)?);
    }
    let rows = relation.batch.num_rows();
    for row_idx in 0..rows {
        row_buf.clear();
        for col in &cols {
            let id = col
                .get(row_idx)
                .copied()
                .ok_or_else(|| BridgeError::Arrow("ragged edge columns".to_owned()))?;
            row_buf.push(id);
        }
        if let Some(edge_list) = edges.as_deref_mut()
            && let (Some(&from), Some(&to)) = (row_buf.first(), row_buf.get(1))
        {
            edge_list.push((from, to));
        }
        builder
            .push_ids(relation.predicate, row_buf)
            .map_err(|err| BridgeError::Program(err.to_string()))?;
    }
    Ok(())
}

fn check_acyclic_ids(
    predicate: &str,
    edges: &[(u32, u32)],
    interner: &ValueInterner,
) -> Result<(), BridgeError> {
    let mut successors: BTreeMap<u32, BTreeSet<u32>> = BTreeMap::new();
    let mut indegree: BTreeMap<u32, usize> = BTreeMap::new();
    for &(from, to) in edges {
        indegree.entry(from).or_insert(0);
        if successors.entry(from).or_default().insert(to) {
            let entry = indegree.entry(to).or_insert(0);
            *entry = entry.saturating_add(1);
        }
    }
    let mut ready: Vec<u32> = indegree
        .iter()
        .filter(|(_, degree)| **degree == 0)
        .map(|(&node, _)| node)
        .collect();
    while let Some(node) = ready.pop() {
        indegree.remove(&node);
        for &next in successors.get(&node).into_iter().flatten() {
            if let Some(degree) = indegree.get_mut(&next) {
                *degree = degree.saturating_sub(1);
                if *degree == 0 {
                    ready.push(next);
                }
            }
        }
    }
    let min_node = indegree.keys().filter_map(|&id| interner.get(id)).min();
    match min_node {
        Some(node) => Err(BridgeError::Cycle {
            predicate: predicate.to_owned(),
            node: value_text(node),
        }),
        None => Ok(()),
    }
}

fn value_text(value: &Value) -> String {
    match value {
        Value::Integer(int) => int.to_string(),
        Value::String(text) => text.as_ref().to_owned(),
    }
}

fn materialize(
    output: &DatalogOutput<'_>,
    tuples: &[Vec<Value>],
    label: &LabelSet,
) -> Result<RecordBatch, BridgeError> {
    let label = label_json(label).map_err(BridgeError::Arrow)?;
    if tuples
        .iter()
        .any(|tuple| tuple.len() != output.columns.len())
    {
        return Err(BridgeError::OutputShape {
            predicate: output.predicate.to_owned(),
            column: String::new(),
        });
    }
    let mut fields = Vec::with_capacity(output.columns.len());
    let mut arrays: Vec<ArrayRef> = Vec::with_capacity(output.columns.len());
    for (index, (name, kind)) in output.columns.iter().enumerate() {
        let shape = || BridgeError::OutputShape {
            predicate: output.predicate.to_owned(),
            column: (*name).to_owned(),
        };
        let cells = tuples.iter().map(|tuple| {
            if tuple.len() == output.columns.len() {
                tuple.get(index)
            } else {
                None
            }
        });
        let (array, data_type): (ArrayRef, DataType) = match kind {
            DatalogColumnType::Int64 => {
                let values: Option<Vec<i64>> = cells
                    .map(|cell| match cell? {
                        Value::Integer(int) => Some(*int),
                        Value::String(_) => None,
                    })
                    .collect();
                let values = values.ok_or_else(shape)?;
                (Arc::new(Int64Array::from(values)), DataType::Int64)
            }
            DatalogColumnType::Text => {
                let values: Option<Vec<&str>> = cells
                    .map(|cell| match cell? {
                        Value::String(text) => Some(text.as_ref()),
                        Value::Integer(_) => None,
                    })
                    .collect();
                let values = values.ok_or_else(shape)?;
                (
                    Arc::new(values.into_iter().map(Some).collect::<StringViewArray>()),
                    DataType::Utf8View,
                )
            }
        };
        let meta = HashMap::from([(LABEL_METADATA_KEY.to_owned(), label.clone())]);
        fields.push(Field::new(*name, data_type, false).with_metadata(meta));
        arrays.push(array);
    }
    let metadata = HashMap::from([(ROWS_LABEL_METADATA_KEY.to_owned(), label)]);
    let schema = Arc::new(Schema::new_with_metadata(fields, metadata));
    let options = RecordBatchOptions::new().with_row_count(Some(tuples.len()));
    RecordBatch::try_new_with_options(schema, arrays, &options)
        .map_err(|err| BridgeError::Arrow(err.to_string()))
}
