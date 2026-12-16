#![doc = " Governed Arrow snapshot bus: each Cell snapshot table is converted to Arrow"]
#![doc = " once per published version, filtered by caller clearance before any batch"]
#![doc = " leaves the bus, and cached by `(scope, version, clearance digest, read"]
#![doc = " footprint)`. A bus is bound to one scope and refuses a read on behalf of"]
#![doc = " another, so no cached slice crosses a scope or a clearance."]

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt;
use std::sync::{Arc, Mutex, OnceLock};

use datafusion::arrow::array::{
    Array, ArrayRef, BooleanBuilder, Decimal128Array, Float64Array, Int64Array, NullBufferBuilder,
    StringArray, StringViewArray, StringViewBuilder, TimestampMillisecondArray,
};
use datafusion::arrow::buffer::ScalarBuffer;
use datafusion::arrow::compute::filter_record_batch;
use datafusion::arrow::datatypes::{Field, Schema};
use datafusion::arrow::record_batch::{RecordBatch, RecordBatchOptions};
use norn_ir::entity_v2::object::PropertyId;
use norn_ir::v2::core::{Footprint, ReadPath};
use norn_ir::v2::label::LabelSet;
use transparency_sha2::{Digest as _, Sha256};

#[doc = " SHA-256 of the canonical encoding of a bottom clearance (`level=0`,"]
#[doc = " `local_only=false`, `bits=0`, empty `overflow`)."]
const BOTTOM_DIGEST: [u8; 32] = [
    1, 212, 72, 175, 217, 40, 6, 84, 88, 207, 103, 11, 96, 245, 165, 148, 215, 53, 175, 1, 114,
    200, 214, 127, 34, 168, 22, 128, 19, 38, 129, 202,
];

#[doc = " Field metadata key holding a column's JSON [`LabelSet`]."]
pub const LABEL_METADATA_KEY: &str = "norn.label";
#[doc = " Schema metadata key holding the join of the labels of every row kept."]
pub const ROWS_LABEL_METADATA_KEY: &str = "norn.rows_label";
#[doc = " Schema metadata key holding the snapshot table alias."]
pub const TABLE_METADATA_KEY: &str = "norn.table";

#[doc = " Typed values of one snapshot column, converted to Arrow exactly once."]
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
                let max_abs = decimal_max_abs(*precision);
                let mut raw = Vec::with_capacity(values.len());
                let mut nulls = NullBufferBuilder::new(values.len());
                for value in values {
                    if let Some(v) = *value {
                        if max_abs.is_none_or(|limit| v.unsigned_abs() > limit) {
                            return Err(BusError::Arrow(format!(
                                "decimal value {v} exceeds precision {precision}"
                            )));
                        }
                        raw.push(v);
                        nulls.append_non_null();
                    } else {
                        raw.push(0);
                        nulls.append_null();
                    }
                }
                Arc::new(
                    Decimal128Array::new(ScalarBuffer::from(raw), nulls.finish())
                        .with_precision_and_scale(*precision, *scale)
                        .map_err(|err| BusError::Arrow(err.to_string()))?,
                )
            }
            Self::Text(values) => {
                let mut builder = StringViewBuilder::with_capacity(values.len());
                for value in values {
                    match value.as_deref() {
                        Some(text) => builder.append_value(text),
                        None => builder.append_null(),
                    }
                }
                Arc::new(builder.finish())
            }
            Self::Int(values) => {
                let (buf, nulls) = build_primitive_buffers(values, 0_i64);
                Arc::new(Int64Array::new(buf, nulls))
            }
            Self::Float(values) => {
                let (buf, nulls) = build_primitive_buffers(values, 0.0_f64);
                Arc::new(Float64Array::new(buf, nulls))
            }
            Self::Bool(values) => {
                let mut builder = BooleanBuilder::with_capacity(values.len());
                for value in values {
                    match *value {
                        Some(flag) => builder.append_value(flag),
                        None => builder.append_null(),
                    }
                }
                Arc::new(builder.finish())
            }
            Self::TimestampMs(values) => {
                let (buf, nulls) = build_primitive_buffers(values, 0_i64);
                Arc::new(TimestampMillisecondArray::new(buf, nulls))
            }
        };
        Ok(array)
    }
}

#[doc = " One labelled property column of a snapshot table."]
#[derive(Debug, Clone, PartialEq)]
pub struct SnapshotColumn {
    pub property: PropertyId,
    pub label: LabelSet,
    pub values: ColumnValues,
}

impl SnapshotColumn {
    #[doc = " A column of property `property` labelled `label`."]
    #[must_use]
    pub fn new(property: &str, label: LabelSet, values: ColumnValues) -> Self {
        Self {
            property: PropertyId(property.to_owned()),
            label,
            values,
        }
    }
}

#[doc = " One Object type of a Cell snapshot. An empty `row_labels` gives every row"]
#[doc = " the bottom label; otherwise it holds one label per row."]
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SnapshotTable {
    pub alias: String,
    pub row_labels: Vec<LabelSet>,
    pub columns: Vec<SnapshotColumn>,
}

impl SnapshotTable {
    #[doc = " A snapshot table of Object type alias `alias`."]
    #[must_use]
    pub fn new(alias: &str, row_labels: Vec<LabelSet>, columns: Vec<SnapshotColumn>) -> Self {
        Self {
            alias: alias.to_owned(),
            row_labels,
            columns,
        }
    }
}

#[doc = " Why the bus refused a publish, a read, or a typed column borrow."]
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

#[doc = " Counters that make extraction and cache reuse observable."]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct BusStats {
    pub version: Option<u64>,
    pub tables_extracted: u64,
    pub cache_hits: u64,
    pub cache_misses: u64,
    pub carried_forward: u64,
}

#[doc = " A clearance-filtered projection of one snapshot version. `batches` holds one"]
#[doc = " batch per footprint alias, sorted by alias; `label` joins every kept column"]
#[doc = " and row label."]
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
    #[doc = " The batch of snapshot table `alias`, if the footprint read it."]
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

type CacheKey = (u64, [u8; 32], u128);
pub(crate) type ViewCacheKey = (u64, [u8; 32], [u8; 32], [u8; 32], u32);

#[derive(Debug)]
struct CacheEntry {
    slice: Arc<GovernedSlice>,
    paths: BTreeSet<ReadPath>,
    aliases: BTreeSet<String>,
}

#[derive(Debug)]
struct ViewCacheEntry {
    rows: Arc<crate::v2_view::ViewRows>,
    table: String,
}

#[derive(Debug)]
struct ExtractedTable {
    batch: RecordBatch,
    column_labels: Vec<LabelSet>,
    row_labels: Vec<LabelSet>,
}

#[derive(Debug, Default)]
struct BusState {
    tables: BTreeMap<String, Arc<ExtractedTable>>,
    cache: HashMap<CacheKey, CacheEntry>,
    view_cache: HashMap<ViewCacheKey, ViewCacheEntry>,
    stats: BusStats,
}

#[doc = " The governed Arrow snapshot bus."]
#[derive(Debug)]
pub struct ArrowSnapshotBus {
    state: Mutex<BusState>,
    max_cache_entries: usize,
    scope_key: Arc<str>,
}

impl ArrowSnapshotBus {
    #[doc = " A bus of the unnamed scope whose slice cache holds at most"]
    #[doc = " `max_cache_entries` entries."]
    #[must_use]
    pub fn new(max_cache_entries: usize) -> Self {
        Self::scoped("", max_cache_entries)
    }

    #[doc = " A bus bound to `scope_key`: every cached slice is keyed by it, and a"]
    #[doc = " read on behalf of another scope is refused before the cache is touched."]
    #[must_use]
    pub fn scoped(scope_key: &str, max_cache_entries: usize) -> Self {
        Self {
            state: Mutex::new(BusState::default()),
            max_cache_entries,
            scope_key: Arc::from(scope_key),
        }
    }

    #[doc = " The scope this bus serves."]
    #[must_use]
    pub fn scope_key(&self) -> &str {
        &self.scope_key
    }

    #[doc = " Publish snapshot `version`, extracting only the `changed` tables."]
    #[doc = " Untouched tables keep their Arrow batches, and cached slices that read"]
    #[doc = " no changed table move to the new version."]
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
        for ((_, digest, fp), mut entry) in old {
            if entry.aliases.is_disjoint(&touched) {
                Arc::make_mut(&mut entry.slice).version = version;
                state.cache.insert((version, digest, fp), entry);
                state.stats.carried_forward = state.stats.carried_forward.saturating_add(1);
            }
        }
        let old_views = std::mem::take(&mut state.view_cache);
        for ((_, c_dig, d_dig, v_dig, limit), mut entry) in old_views {
            if !touched.contains(&entry.table) {
                Arc::make_mut(&mut entry.rows).version = version;
                state
                    .view_cache
                    .insert((version, c_dig, d_dig, v_dig, limit), entry);
            }
        }
        let count = u64::try_from(extracted.len()).unwrap_or(u64::MAX);
        state.stats.tables_extracted = state.stats.tables_extracted.saturating_add(count);
        state.tables.extend(extracted);
        state.stats.version = Some(version);
        Ok(state.stats)
    }

    #[doc = " The slice of the current version that `footprint` reads, with every"]
    #[doc = " column and row whose label does not flow to `clearance` withheld."]
    pub fn read(
        &self,
        clearance: &LabelSet,
        footprint: &Footprint,
    ) -> Result<GovernedSlice, BusError> {
        self.read_scoped(&self.scope_key, clearance, footprint)
    }

    #[doc = " [`Self::read`] on behalf of `scope_key`, refused unless the bus serves"]
    #[doc = " that scope."]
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
        if let Some(path) = footprint
            .reads
            .iter()
            .chain(&footprint.exists)
            .find(|path| !path.hops.is_empty())
        {
            return Err(BusError::HopUnsupported(path.clone()));
        }
        let fp = footprint_fingerprint(footprint);
        let digest = clearance_digest(clearance);
        let mut state = self.state.lock().map_err(|_poisoned| BusError::Poisoned)?;
        let version = state.stats.version.ok_or(BusError::NotPublished)?;
        let key = (version, digest, fp);
        if let Some(entry) = state.cache.get(&key)
            && entry
                .paths
                .iter()
                .eq(footprint.reads.union(&footprint.exists))
        {
            let hit = Arc::clone(&entry.slice);
            state.stats.cache_hits = state.stats.cache_hits.saturating_add(1);
            drop(state);
            return Ok(hit.as_ref().clone());
        }
        let slice = Arc::new(project(
            &state.tables,
            &self.scope_key,
            version,
            digest,
            footprint.reads.union(&footprint.exists),
            clearance,
        )?);
        state.stats.cache_misses = state.stats.cache_misses.saturating_add(1);
        if state.cache.len() >= self.max_cache_entries {
            state.cache.clear();
        }
        if self.max_cache_entries > 0 {
            let paths: BTreeSet<ReadPath> =
                footprint.reads.union(&footprint.exists).cloned().collect();
            let aliases = paths.iter().map(|path| path.alias.clone()).collect();
            state.cache.insert(
                key,
                CacheEntry {
                    slice: Arc::clone(&slice),
                    paths,
                    aliases,
                },
            );
        }
        drop(state);
        Ok(Arc::try_unwrap(slice).unwrap_or_else(|shared| shared.as_ref().clone()))
    }

    #[doc = " Current counters."]
    pub fn stats(&self) -> Result<BusStats, BusError> {
        Ok(self
            .state
            .lock()
            .map_err(|_poisoned| BusError::Poisoned)?
            .stats)
    }

    pub(crate) const fn has_cache(&self) -> bool {
        self.max_cache_entries > 0
    }

    pub(crate) fn get_cached_view(
        &self,
        scope_key: &str,
        clearance: &LabelSet,
        declassify_digest: [u8; 32],
        view_digest: [u8; 32],
        limit: u32,
    ) -> Result<Option<crate::v2_view::ViewRows>, BusError> {
        if scope_key != self.scope_key.as_ref() {
            return Err(BusError::ScopeMismatch {
                bound: String::from(self.scope_key.as_ref()),
                requested: scope_key.to_owned(),
            });
        }
        if self.max_cache_entries == 0 {
            return Ok(None);
        }
        let c_dig = clearance_digest(clearance);
        let state = self.state.lock().map_err(|_poisoned| BusError::Poisoned)?;
        let Some(version) = state.stats.version else {
            return Ok(None);
        };
        let key = (version, c_dig, declassify_digest, view_digest, limit);
        Ok(state
            .view_cache
            .get(&key)
            .map(|entry| entry.rows.as_ref().clone()))
    }

    pub(crate) fn put_cached_view(
        &self,
        table: &str,
        clearance: &LabelSet,
        declassify_digest: [u8; 32],
        view_digest: [u8; 32],
        limit: u32,
        rows: &crate::v2_view::ViewRows,
    ) {
        if self.max_cache_entries == 0 {
            return;
        }
        let c_dig = clearance_digest(clearance);
        let Ok(mut state) = self.state.lock() else {
            return;
        };
        if state.stats.version != Some(rows.version) {
            return;
        }
        if state.view_cache.len() >= self.max_cache_entries {
            state.view_cache.clear();
        }
        let key = (rows.version, c_dig, declassify_digest, view_digest, limit);
        state.view_cache.insert(
            key,
            ViewCacheEntry {
                rows: Arc::new(rows.clone()),
                table: table.to_owned(),
            },
        );
    }

    #[doc = " Count rows of `alias` whose row label flows to `clearance` (for views"]
    #[doc = " that read no columns, such as `Agg.count()`-only views), refusing"]
    #[doc = " requests for another scope."]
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

#[doc = " The least upper bound of two labels."]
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

#[doc = " Whether data labelled `label` may be shown to a caller holding `clearance`."]
#[must_use]
pub fn label_flows_to(label: &LabelSet, clearance: &LabelSet) -> bool {
    label.level <= clearance.level
        && label.bits & !clearance.bits == 0
        && label.overflow.is_subset(&clearance.overflow)
        && (!label.local_only || clearance.local_only)
}

pub(crate) fn bottom_label_json() -> &'static str {
    static BOTTOM: OnceLock<String> = OnceLock::new();
    BOTTOM.get_or_init(|| {
        serde_json::to_string(&LabelSet::default()).unwrap_or_else(|_| "{}".to_owned())
    })
}

fn is_bottom_label(label: &LabelSet) -> bool {
    label.level == 0
        && label.bits == 0
        && !label.local_only
        && label.overflow.is_empty()
        && label.integrity == norn_ir::v2::integrity::IntegrityLevel::default()
}

pub(crate) fn label_json(label: &LabelSet) -> Result<String, String> {
    if is_bottom_label(label) {
        return Ok(bottom_label_json().to_owned());
    }
    serde_json::to_string(label).map_err(|err| err.to_string())
}

fn clearance_digest(clearance: &LabelSet) -> [u8; 32] {
    if clearance.level == 0
        && !clearance.local_only
        && clearance.bits == 0
        && clearance.overflow.is_empty()
    {
        return BOTTOM_DIGEST;
    }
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

fn footprint_fingerprint(footprint: &Footprint) -> u128 {
    let mut lo: u64 = 0xcbf2_9ce4_8422_2325;
    let mut hi: u64 = 0x8422_2325_cbf2_9ce4;
    let mix = |state: &mut u64, prime: u64, bytes: &[u8]| {
        for &byte in bytes {
            *state ^= u64::from(byte);
            *state = state.wrapping_mul(prime);
        }
    };
    for path in footprint.reads.union(&footprint.exists) {
        let alias = path.alias.as_bytes();
        let prop = path.property.as_str().as_bytes();
        let sep = [0xff_u8];
        mix(&mut lo, 0x0000_0100_0000_01b3, alias);
        mix(&mut lo, 0x0000_0100_0000_01b3, &sep);
        mix(&mut lo, 0x0000_0100_0000_01b3, prop);
        mix(&mut lo, 0x0000_0100_0000_01b3, &sep);
        mix(&mut hi, 0x9e37_79b9_7f4a_7c15, prop);
        mix(&mut hi, 0x9e37_79b9_7f4a_7c15, &sep);
        mix(&mut hi, 0x9e37_79b9_7f4a_7c15, alias);
        mix(&mut hi, 0x9e37_79b9_7f4a_7c15, &sep);
    }
    u128::from(hi).wrapping_shl(64) | u128::from(lo)
}

fn build_primitive_buffers<T: datafusion::arrow::datatypes::ArrowNativeType>(
    values: &[Option<T>],
    default: T,
) -> (
    ScalarBuffer<T>,
    Option<datafusion::arrow::buffer::NullBuffer>,
) {
    let mut raw = Vec::with_capacity(values.len());
    let mut nulls = NullBufferBuilder::new(values.len());
    for value in values {
        if let Some(v) = *value {
            raw.push(v);
            nulls.append_non_null();
        } else {
            raw.push(default);
            nulls.append_null();
        }
    }
    (ScalarBuffer::from(raw), nulls.finish())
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

fn project<'a>(
    tables: &BTreeMap<String, Arc<ExtractedTable>>,
    scope_key: &Arc<str>,
    version: u64,
    clearance_digest: [u8; 32],
    paths: impl Iterator<Item = &'a ReadPath>,
    clearance: &LabelSet,
) -> Result<GovernedSlice, BusError> {
    let mut by_alias: BTreeMap<&str, Vec<&ReadPath>> = BTreeMap::new();
    for path in paths {
        by_alias.entry(path.alias.as_str()).or_default().push(path);
    }
    let mut slice = GovernedSlice {
        scope_key: Arc::clone(scope_key),
        version,
        clearance_digest,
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
        let mut keep = BooleanBuilder::with_capacity(table.row_labels.len());
        let mut all_kept = true;
        for row in &table.row_labels {
            let allowed = label_flows_to(row, clearance);
            keep.append_value(allowed);
            if allowed {
                rows_label = label_join(&rows_label, row);
            } else {
                all_kept = false;
            }
        }
        if !all_kept {
            let mask = keep.finish();
            batch = filter_record_batch(&batch, &mask)
                .map_err(|err| BusError::Arrow(err.to_string()))?;
        }
    }
    slice.label = label_join(&slice.label, &rows_label);
    let rows_json = label_json(&rows_label).map_err(BusError::Encode)?;
    let metadata = batch.schema_metadata_mut();
    metadata.insert(TABLE_METADATA_KEY.to_owned(), alias.to_owned());
    metadata.insert(ROWS_LABEL_METADATA_KEY.to_owned(), rows_json);
    Ok(batch)
}

fn decimal_max_abs(precision: u8) -> Option<u128> {
    const MAX_38: u128 = 99_999_999_999_999_999_999_999_999_999_999_999_999;
    match precision {
        0 | 39.. => None,
        38 => Some(MAX_38),
        1..=37 => 10_u128
            .checked_pow(u32::from(precision))
            .map(|limit| limit.saturating_sub(1)),
    }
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

#[doc = " Exact scaled decimals borrowed from an Arrow buffer."]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DecimalSlice<'a> {
    pub values: &'a [i128],
    pub precision: u8,
    pub scale: i8,
}

#[doc = " Borrow a null-free `Int64` column without copying."]
pub fn as_i64_slice<'a>(batch: &'a RecordBatch, column: &str) -> Result<&'a [i64], BusError> {
    let values: &[i64] = dense::<Int64Array>(batch, column, "Int64")?.values();
    Ok(values)
}

#[doc = " Borrow a null-free `Float64` column without copying."]
pub fn as_f64_slice<'a>(batch: &'a RecordBatch, column: &str) -> Result<&'a [f64], BusError> {
    let values: &[f64] = dense::<Float64Array>(batch, column, "Float64")?.values();
    Ok(values)
}

#[doc = " Borrow a null-free `Decimal128` column and its precision and scale without copying."]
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

#[doc = " Iterate a `Utf8View` or `Utf8` column, borrowing each value."]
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
