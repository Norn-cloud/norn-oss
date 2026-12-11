//! Governed Arrow snapshot bus: each Cell snapshot table is converted to Arrow
//! once per published version, filtered by caller clearance before any batch
//! leaves the bus, and cached by `(scope, version, clearance digest, read
//! footprint)`. A bus is bound to one scope and refuses a read on behalf of
//! another, so no cached slice crosses a scope or a clearance.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::sync::{Arc, Mutex};

use datafusion::arrow::array::{
    Array, ArrayRef, BooleanArray, Decimal128Array, Float64Array, Int64Array, StringArray,
    StringViewArray, TimestampMillisecondArray,
};
use datafusion::arrow::compute::filter_record_batch;
use datafusion::arrow::datatypes::{Field, Schema};
use datafusion::arrow::record_batch::{RecordBatch, RecordBatchOptions};
use norn_ir::entity_v2::object::PropertyId;
use norn_ir::v2::core::{Footprint, ReadPath};
use norn_ir::v2::label::LabelSet;
use transparency_sha2::{Digest as _, Sha256};

/// Field metadata key holding a column's JSON [`LabelSet`].
pub const LABEL_METADATA_KEY: &str = "norn.label";
/// Schema metadata key holding the join of the labels of every row kept.
pub const ROWS_LABEL_METADATA_KEY: &str = "norn.rows_label";
/// Schema metadata key holding the snapshot table alias.
pub const TABLE_METADATA_KEY: &str = "norn.table";

/// Typed values of one snapshot column, converted to Arrow exactly once.
#[derive(Debug, Clone, PartialEq)]
pub enum ColumnValues {
    Decimal {
        precision: u8,
        scale: i8,
        values: Vec<Option<i128>>,
    },
    Text(Vec<Option<String>>),
    Int(Vec<Option<i64>>),
    Float(Vec<Option<f64>>),
    Bool(Vec<Option<bool>>),
    TimestampMs(Vec<Option<i64>>),
}

impl ColumnValues {
    pub(crate) fn len(&self) -> usize {
        match self {
            Self::Decimal { values, .. } => values.len(),
            Self::Text(values) => values.len(),
            Self::Int(values) | Self::TimestampMs(values) => values.len(),
            Self::Float(values) => values.len(),
            Self::Bool(values) => values.len(),
        }
    }

    fn to_arrow(&self) -> Result<ArrayRef, BusError> {
        let array: ArrayRef = match self {
            Self::Decimal {
                precision,
                scale,
                values,
            } => {
                for value in values.iter().flatten() {
                    if !fits_decimal_precision(*value, *precision) {
                        return Err(BusError::Arrow(format!(
                            "decimal value {value} exceeds precision {precision}"
                        )));
                    }
                }
                Arc::new(
                    values
                        .iter()
                        .copied()
                        .collect::<Decimal128Array>()
                        .with_precision_and_scale(*precision, *scale)
                        .map_err(|err| BusError::Arrow(err.to_string()))?,
                )
            }
            Self::Text(values) => Arc::new(
                values
                    .iter()
                    .map(Option::as_deref)
                    .collect::<StringViewArray>(),
            ),
            Self::Int(values) => Arc::new(values.iter().copied().collect::<Int64Array>()),
            Self::Float(values) => Arc::new(values.iter().copied().collect::<Float64Array>()),
            Self::Bool(values) => Arc::new(values.iter().copied().collect::<BooleanArray>()),
            Self::TimestampMs(values) => Arc::new(
                values
                    .iter()
                    .copied()
                    .collect::<TimestampMillisecondArray>(),
            ),
        };
        Ok(array)
    }
}

/// One labelled property column of a snapshot table.
#[derive(Debug, Clone, PartialEq)]
pub struct SnapshotColumn {
    pub property: PropertyId,
    pub label: LabelSet,
    pub values: ColumnValues,
}

impl SnapshotColumn {
    /// A column of property `property` labelled `label`.
    #[must_use]
    pub fn new(property: &str, label: LabelSet, values: ColumnValues) -> Self {
        Self {
            property: PropertyId(property.to_owned()),
            label,
            values,
        }
    }
}

/// One Object type of a Cell snapshot. An empty `row_labels` gives every row
/// the bottom label; otherwise it holds one label per row.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SnapshotTable {
    pub alias: String,
    pub row_labels: Vec<LabelSet>,
    pub columns: Vec<SnapshotColumn>,
}

impl SnapshotTable {
    /// A snapshot table of Object type alias `alias`.
    #[must_use]
    pub fn new(alias: &str, row_labels: Vec<LabelSet>, columns: Vec<SnapshotColumn>) -> Self {
        Self {
            alias: alias.to_owned(),
            row_labels,
            columns,
        }
    }
}

/// Why the bus refused a publish, a read, or a typed column borrow.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BusError {
    StaleVersion {
        published: u64,
        offered: u64,
    },
    NotPublished,
    DuplicateTable(String),
    DuplicateColumn {
        table: String,
        column: String,
    },
    RaggedTable(String),
    UnknownTable(String),
    UnknownColumn {
        table: String,
        column: String,
    },
    HopUnsupported(ReadPath),
    ScopeMismatch {
        bound: String,
        requested: String,
    },
    ColumnType {
        column: String,
        expected: &'static str,
    },
    NullsPresent(String),
    Arrow(String),
    Encode(String),
    Poisoned,
}

impl fmt::Display for BusError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "snapshot bus refused: {self:?}")
    }
}

impl std::error::Error for BusError {}

/// Counters that make extraction and cache reuse observable.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct BusStats {
    pub version: Option<u64>,
    pub tables_extracted: u64,
    pub cache_hits: u64,
    pub cache_misses: u64,
    pub carried_forward: u64,
}

/// A clearance-filtered projection of one snapshot version. `batches` holds one
/// batch per footprint alias, sorted by alias; `label` joins every kept column
/// and row label.
#[derive(Debug, Clone)]
pub struct GovernedSlice {
    pub scope_key: Arc<str>,
    pub version: u64,
    pub clearance_digest: [u8; 32],
    pub batches: Arc<[RecordBatch]>,
    pub label: LabelSet,
    pub withheld_columns: BTreeSet<ReadPath>,
}

impl GovernedSlice {
    /// The batch of snapshot table `alias`, if the footprint read it.
    #[must_use]
    pub fn table(&self, alias: &str) -> Option<&RecordBatch> {
        self.batches.iter().find(|batch| {
            batch
                .schema_ref()
                .metadata()
                .get(TABLE_METADATA_KEY)
                .map(String::as_str)
                == Some(alias)
        })
    }
}

type CacheKey = (Arc<str>, u64, [u8; 32], BTreeSet<ReadPath>);

#[derive(Debug)]
struct ExtractedTable {
    batch: RecordBatch,
    column_labels: Vec<LabelSet>,
    row_labels: Vec<LabelSet>,
}

#[derive(Debug, Default)]
struct BusState {
    tables: BTreeMap<String, Arc<ExtractedTable>>,
    cache: BTreeMap<CacheKey, GovernedSlice>,
    stats: BusStats,
}

/// The governed Arrow snapshot bus.
#[derive(Debug)]
pub struct ArrowSnapshotBus {
    state: Mutex<BusState>,
    max_cache_entries: usize,
    scope_key: Arc<str>,
}

impl ArrowSnapshotBus {
    /// A bus of the unnamed scope whose slice cache holds at most
    /// `max_cache_entries` entries.
    #[must_use]
    pub fn new(max_cache_entries: usize) -> Self {
        Self::scoped("", max_cache_entries)
    }

    /// A bus bound to `scope_key`: every cached slice is keyed by it, and a
    /// read on behalf of another scope is refused before the cache is touched.
    #[must_use]
    pub fn scoped(scope_key: &str, max_cache_entries: usize) -> Self {
        Self {
            state: Mutex::new(BusState::default()),
            max_cache_entries,
            scope_key: Arc::from(scope_key),
        }
    }

    /// The scope this bus serves.
    #[must_use]
    pub fn scope_key(&self) -> &str {
        &self.scope_key
    }

    /// Publish snapshot `version`, extracting only the `changed` tables.
    /// Untouched tables keep their Arrow batches, and cached slices that read
    /// no changed table move to the new version.
    pub fn publish(&self, version: u64, changed: &[SnapshotTable]) -> Result<BusStats, BusError> {
        let mut extracted = BTreeMap::new();
        for table in changed {
            let fresh = Arc::new(extract(table)?);
            if extracted.insert(table.alias.clone(), fresh).is_some() {
                return Err(BusError::DuplicateTable(table.alias.clone()));
            }
        }
        let mut state = self.state.lock().map_err(|_poisoned| BusError::Poisoned)?;
        if let Some(published) = state.stats.version
            && version <= published
        {
            return Err(BusError::StaleVersion {
                published,
                offered: version,
            });
        }
        let touched: BTreeSet<String> = extracted.keys().cloned().collect();
        let old = std::mem::take(&mut state.cache);
        for ((scope, _, digest, paths), mut slice) in old {
            let read: BTreeSet<String> = paths.iter().map(|path| path.alias.clone()).collect();
            if read.is_disjoint(&touched) {
                slice.version = version;
                state.cache.insert((scope, version, digest, paths), slice);
                state.stats.carried_forward = state.stats.carried_forward.saturating_add(1);
            }
        }
        let count = u64::try_from(extracted.len()).unwrap_or(u64::MAX);
        state.stats.tables_extracted = state.stats.tables_extracted.saturating_add(count);
        state.tables.extend(extracted);
        state.stats.version = Some(version);
        Ok(state.stats)
    }

    /// The slice of the current version that `footprint` reads, with every
    /// column and row whose label does not flow to `clearance` withheld.
    pub fn read(
        &self,
        clearance: &LabelSet,
        footprint: &Footprint,
    ) -> Result<GovernedSlice, BusError> {
        self.read_scoped(&self.scope_key, clearance, footprint)
    }

    /// [`Self::read`] on behalf of `scope_key`, refused unless the bus serves
    /// that scope.
    pub fn read_scoped(
        &self,
        scope_key: &str,
        clearance: &LabelSet,
        footprint: &Footprint,
    ) -> Result<GovernedSlice, BusError> {
        if scope_key != self.scope_key.as_ref() {
            return Err(BusError::ScopeMismatch {
                bound: String::from(self.scope_key.as_ref()),
                requested: scope_key.to_owned(),
            });
        }
        let paths: BTreeSet<ReadPath> = footprint.reads.union(&footprint.exists).cloned().collect();
        if let Some(path) = paths.iter().find(|path| !path.hops.is_empty()) {
            return Err(BusError::HopUnsupported(path.clone()));
        }
        let digest = clearance_digest(clearance);
        let mut state = self.state.lock().map_err(|_poisoned| BusError::Poisoned)?;
        let version = state.stats.version.ok_or(BusError::NotPublished)?;
        let key = (Arc::clone(&self.scope_key), version, digest, paths);
        if let Some(hit) = state.cache.get(&key).cloned() {
            state.stats.cache_hits = state.stats.cache_hits.saturating_add(1);
            return Ok(hit);
        }
        let slice = project(&state.tables, &key, clearance)?;
        state.stats.cache_misses = state.stats.cache_misses.saturating_add(1);
        if state.cache.len() >= self.max_cache_entries {
            state.cache.clear();
        }
        if self.max_cache_entries > 0 {
            state.cache.insert(key, slice.clone());
        }
        Ok(slice)
    }

    /// Current counters.
    pub fn stats(&self) -> Result<BusStats, BusError> {
        Ok(self
            .state
            .lock()
            .map_err(|_poisoned| BusError::Poisoned)?
            .stats)
    }

    /// Count rows of `alias` whose row label flows to `clearance` (for views
    /// that read no columns, such as `Agg.count()`-only views), refusing
    /// requests for another scope.
    pub(crate) fn table_row_count(
        &self,
        scope_key: &str,
        alias: &str,
        clearance: &LabelSet,
    ) -> Result<(u64, usize, LabelSet), BusError> {
        if scope_key != self.scope_key.as_ref() {
            return Err(BusError::ScopeMismatch {
                bound: self.scope_key.as_ref().to_owned(),
                requested: scope_key.to_owned(),
            });
        }
        let state = self.state.lock().map_err(|_poisoned| BusError::Poisoned)?;
        let version = state.stats.version.ok_or(BusError::NotPublished)?;
        let table = state
            .tables
            .get(alias)
            .ok_or_else(|| BusError::UnknownTable(alias.to_owned()))?;
        if table.row_labels.is_empty() {
            return Ok((version, table.batch.num_rows(), LabelSet::default()));
        }
        let mut count = 0_usize;
        let mut label = LabelSet::default();
        for row_label in &table.row_labels {
            if label_flows_to(row_label, clearance) {
                count = count.saturating_add(1);
                label = label_join(&label, row_label);
            }
        }
        Ok((version, count, label))
    }
}

/// The least upper bound of two labels.
#[must_use]
pub fn label_join(left: &LabelSet, right: &LabelSet) -> LabelSet {
    LabelSet {
        level: left.level.max(right.level),
        bits: left.bits | right.bits,
        overflow: left.overflow.union(&right.overflow).cloned().collect(),
        local_only: left.local_only || right.local_only,
        integrity: norn_ir::v2::integrity::integrity_join(left.integrity, right.integrity),
    }
}

/// Whether data labelled `label` may be shown to a caller holding `clearance`.
#[must_use]
pub fn label_flows_to(label: &LabelSet, clearance: &LabelSet) -> bool {
    label.level <= clearance.level
        && label.bits & !clearance.bits == 0
        && label.overflow.is_subset(&clearance.overflow)
        && (!label.local_only || clearance.local_only)
}

pub(crate) fn label_json(label: &LabelSet) -> Result<String, String> {
    serde_json::to_string(label).map_err(|err| err.to_string())
}

fn clearance_digest(clearance: &LabelSet) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update([clearance.level, u8::from(clearance.local_only)]);
    hasher.update(clearance.bits.to_le_bytes());
    for marking in &clearance.overflow {
        let len = u64::try_from(marking.as_str().len()).unwrap_or(u64::MAX);
        hasher.update(len.to_le_bytes());
        hasher.update(marking.as_str().as_bytes());
    }
    let mut digest = [0_u8; 32];
    digest.copy_from_slice(&hasher.finalize());
    digest
}

fn extract(table: &SnapshotTable) -> Result<ExtractedTable, BusError> {
    let rows = match table.columns.first() {
        Some(first) => first.values.len(),
        None => table.row_labels.len(),
    };
    let labels_fit = table.row_labels.is_empty() || table.row_labels.len() == rows;
    if !labels_fit || table.columns.iter().any(|c| c.values.len() != rows) {
        return Err(BusError::RaggedTable(table.alias.clone()));
    }
    let mut seen = BTreeSet::new();
    let mut fields = Vec::with_capacity(table.columns.len());
    let mut arrays = Vec::with_capacity(table.columns.len());
    for column in &table.columns {
        if !seen.insert(column.property.as_str()) {
            return Err(BusError::DuplicateColumn {
                table: table.alias.clone(),
                column: column.property.as_str().to_owned(),
            });
        }
        let array = column.values.to_arrow()?;
        let label = label_json(&column.label).map_err(BusError::Encode)?;
        let meta = std::collections::HashMap::from([(LABEL_METADATA_KEY.to_owned(), label)]);
        fields.push(
            Field::new(column.property.as_str(), array.data_type().clone(), true)
                .with_metadata(meta),
        );
        arrays.push(array);
    }
    let schema = Arc::new(Schema::new(fields));
    let options = RecordBatchOptions::new().with_row_count(Some(rows));
    let batch = RecordBatch::try_new_with_options(schema, arrays, &options)
        .map_err(|err| BusError::Arrow(err.to_string()))?;
    Ok(ExtractedTable {
        batch,
        column_labels: table.columns.iter().map(|c| c.label.clone()).collect(),
        row_labels: table.row_labels.clone(),
    })
}

fn project(
    tables: &BTreeMap<String, Arc<ExtractedTable>>,
    (scope_key, version, clearance_digest, paths): &CacheKey,
    clearance: &LabelSet,
) -> Result<GovernedSlice, BusError> {
    let mut by_alias: BTreeMap<&str, Vec<&ReadPath>> = BTreeMap::new();
    for path in paths {
        by_alias.entry(path.alias.as_str()).or_default().push(path);
    }
    let mut slice = GovernedSlice {
        scope_key: Arc::clone(scope_key),
        version: *version,
        clearance_digest: *clearance_digest,
        batches: Arc::default(),
        label: LabelSet::default(),
        withheld_columns: BTreeSet::new(),
    };
    let mut batches = Vec::with_capacity(by_alias.len());
    for (alias, reads) in by_alias {
        let table = tables
            .get(alias)
            .ok_or_else(|| BusError::UnknownTable(alias.to_owned()))?;
        batches.push(project_table(alias, table, clearance, &reads, &mut slice)?);
    }
    slice.batches = Arc::from(batches);
    Ok(slice)
}

fn project_table(
    alias: &str,
    table: &ExtractedTable,
    clearance: &LabelSet,
    reads: &[&ReadPath],
    slice: &mut GovernedSlice,
) -> Result<RecordBatch, BusError> {
    let schema = table.batch.schema_ref();
    let mut indices = Vec::with_capacity(reads.len());
    for path in reads {
        let column = path.property.as_str();
        let index = schema
            .index_of(column)
            .map_err(|_missing| BusError::UnknownColumn {
                table: alias.to_owned(),
                column: column.to_owned(),
            })?;
        let label = table
            .column_labels
            .get(index)
            .ok_or_else(|| BusError::UnknownColumn {
                table: alias.to_owned(),
                column: column.to_owned(),
            })?;
        if label_flows_to(label, clearance) {
            slice.label = label_join(&slice.label, label);
            indices.push(index);
        } else {
            slice.withheld_columns.insert((*path).clone());
        }
    }
    let mut batch = table
        .batch
        .project(&indices)
        .map_err(|err| BusError::Arrow(err.to_string()))?;
    let mut rows_label = LabelSet::default();
    if !table.row_labels.is_empty() {
        let keep: BooleanArray = table
            .row_labels
            .iter()
            .map(|row| Some(label_flows_to(row, clearance)))
            .collect();
        for row in table
            .row_labels
            .iter()
            .filter(|row| label_flows_to(row, clearance))
        {
            rows_label = label_join(&rows_label, row);
        }
        batch =
            filter_record_batch(&batch, &keep).map_err(|err| BusError::Arrow(err.to_string()))?;
    }
    slice.label = label_join(&slice.label, &rows_label);
    let rows_json = label_json(&rows_label).map_err(BusError::Encode)?;
    let metadata = batch.schema_metadata_mut();
    metadata.insert(TABLE_METADATA_KEY.to_owned(), alias.to_owned());
    metadata.insert(ROWS_LABEL_METADATA_KEY.to_owned(), rows_json);
    Ok(batch)
}

fn fits_decimal_precision(value: i128, precision: u8) -> bool {
    const MAX_38: u128 = 99_999_999_999_999_999_999_999_999_999_999_999_999;
    if precision == 0 || precision > 38 {
        return false;
    }
    let abs = value.unsigned_abs();
    if precision == 38 {
        return abs <= MAX_38;
    }
    10_u128
        .checked_pow(u32::from(precision))
        .is_some_and(|limit| abs < limit)
}

fn typed<'a, T: Array + 'static>(
    batch: &'a RecordBatch,
    column: &str,
    expected: &'static str,
) -> Result<&'a T, BusError> {
    let array = batch
        .column_by_name(column)
        .ok_or_else(|| BusError::UnknownColumn {
            table: String::new(),
            column: column.to_owned(),
        })?;
    array
        .as_any()
        .downcast_ref::<T>()
        .ok_or_else(|| BusError::ColumnType {
            column: column.to_owned(),
            expected,
        })
}

pub(crate) fn dense<'a, T: Array + 'static>(
    batch: &'a RecordBatch,
    column: &str,
    expected: &'static str,
) -> Result<&'a T, BusError> {
    let array = typed::<T>(batch, column, expected)?;
    if array.null_count() > 0 {
        return Err(BusError::NullsPresent(column.to_owned()));
    }
    Ok(array)
}

/// Exact scaled decimals borrowed from an Arrow buffer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DecimalSlice<'a> {
    pub values: &'a [i128],
    pub precision: u8,
    pub scale: i8,
}

/// Borrow a null-free `Int64` column without copying.
pub fn as_i64_slice<'a>(batch: &'a RecordBatch, column: &str) -> Result<&'a [i64], BusError> {
    let values: &[i64] = dense::<Int64Array>(batch, column, "Int64")?.values();
    Ok(values)
}

/// Borrow a null-free `Float64` column without copying.
pub fn as_f64_slice<'a>(batch: &'a RecordBatch, column: &str) -> Result<&'a [f64], BusError> {
    let values: &[f64] = dense::<Float64Array>(batch, column, "Float64")?.values();
    Ok(values)
}

/// Borrow a null-free `Decimal128` column and its precision and scale without copying.
pub fn as_decimal128_slice<'a>(
    batch: &'a RecordBatch,
    column: &str,
) -> Result<DecimalSlice<'a>, BusError> {
    let array = dense::<Decimal128Array>(batch, column, "Decimal128")?;
    Ok(DecimalSlice {
        values: array.values(),
        precision: array.precision(),
        scale: array.scale(),
    })
}

/// Iterate a `Utf8View` or `Utf8` column, borrowing each value.
pub fn as_str_iter<'a>(
    batch: &'a RecordBatch,
    column: &str,
) -> Result<Box<dyn Iterator<Item = Option<&'a str>> + 'a>, BusError> {
    if let Ok(view) = typed::<StringViewArray>(batch, column, "Utf8View") {
        return Ok(Box::new(view.iter()));
    }
    Ok(Box::new(
        typed::<StringArray>(batch, column, "Utf8View or Utf8")?.iter(),
    ))
}
