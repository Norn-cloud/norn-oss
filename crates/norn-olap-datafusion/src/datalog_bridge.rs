use std::fmt;

use datafusion::arrow::record_batch::RecordBatch;
use norn_ir::v2::label::LabelSet;

#[derive(Debug, Clone, Copy)]
pub struct DatalogRelation<'a> {
    pub predicate: &'a str,
    pub batch: &'a RecordBatch,
    pub columns: &'a [&'a str],
    pub acyclic: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DatalogColumnType {
    Int64,
    Text,
}

#[derive(Debug, Clone, Copy)]
pub struct DatalogOutput<'a> {
    pub predicate: &'a str,
    pub columns: &'a [(&'a str, DatalogColumnType)],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DatalogBudget {
    pub max_input_facts: usize,
    pub max_output_rows: usize,
}

impl DatalogBudget {
    #[must_use]
    pub const fn new(max_input_facts: usize, max_output_rows: usize) -> Self {
        Self {
            max_input_facts,
            max_output_rows,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BridgeError(pub String);

impl fmt::Display for BridgeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for BridgeError {}

#[derive(Debug, Clone)]
pub struct RecursiveBatch {
    pub batch: RecordBatch,
    pub label: LabelSet,
    pub input_facts: usize,
}

pub fn evaluate_recursive(
    _source: &str,
    _inputs: &[DatalogRelation<'_>],
    _output: &DatalogOutput<'_>,
    _budget: DatalogBudget,
) -> Result<RecursiveBatch, BridgeError> {
    Err(BridgeError("datalog_bridge has been removed".to_owned()))
}
