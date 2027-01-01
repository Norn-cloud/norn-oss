use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt;
use std::sync::{Arc, Mutex, OnceLock};

use arrow_array::builder::{BooleanBuilder, StringViewBuilder};
use arrow_array::{
    Array, ArrayRef, Decimal128Array, Float64Array, Int64Array, RecordBatch, RecordBatchOptions,
    StringArray, StringViewArray, TimestampMillisecondArray,
};
use arrow_buffer::{ArrowNativeType, NullBuffer, NullBufferBuilder, ScalarBuffer};
use arrow_schema::{Field, Schema};
use arrow_select::filter::filter_record_batch;
use norn_checker::ifc::v2::lattice::LabelCatalog;
use norn_ir::entity_v2::object::PropertyId;
use norn_ir::v2::core::{Footprint, ReadPath};
use norn_ir::v2::integrity::{IntegrityLevel, integrity_flows_to, integrity_join};
use norn_ir::v2::label::LabelSet;
use transparency_sha2::{Digest as _, Sha256};

const BOTTOM_DIGEST: [u8; 32] = [
    1, 212, 72, 175, 217, 40, 6, 84, 88, 207, 103, 11, 96, 245, 165, 148, 215, 53, 175, 1, 114,
    200, 214, 127, 34, 168, 22, 128, 19, 38, 129, 202,
];

pub const LABEL_METADATA_KEY: &str = "norn.label";
pub const ROWS_LABEL_METADATA_KEY: &str = "norn.rows_label";
pub const TABLE_METADATA_KEY: &str = "norn.table";
pub(crate) const TEMPORAL_METADATA_KEY: &str = "norn.temporal";

#[derive(Debug, Clone, PartialEq)]
pub enum ColumnValues {
    Decimal {
        precision: u8,
        scale: i8,
        values: Vec<Option<i128>>,
    },
    Text(Vec<Option<String>>),
    Date(Vec<Option<String>>),
    Instant(Vec<Option<String>>),
    Int(Vec<Option<i64>>),
    Float(Vec<Option<f64>>),
    Bool(Vec<Option<bool>>),
    TimestampMs(Vec<Option<i64>>),
}

impl ColumnValues {
    pub(crate) fn len(&self) -> usize {
        match self {
            Self::Decimal { values, .. } => values.len(),
            Self::Text(values) | Self::Date(values) | Self::Instant(values) => values.len(),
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
            Self::Text(values) | Self::Date(values) | Self::Instant(values) => {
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

#[derive(Debug, Clone, PartialEq)]
pub struct SnapshotColumn {
    pub property: PropertyId,
    pub label: LabelSet,
    pub values: ColumnValues,
}

impl SnapshotColumn {
    #[must_use]
    pub fn new(property: &str, label: LabelSet, values: ColumnValues) -> Self {
        Self {
            property: PropertyId(property.to_owned()),
            label,
            values,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct SnapshotTable {
    pub alias: String,
    pub row_labels: Vec<LabelSet>,
    pub columns: Vec<SnapshotColumn>,
}

impl SnapshotTable {
    #[must_use]
    pub fn new(alias: &str, row_labels: Vec<LabelSet>, columns: Vec<SnapshotColumn>) -> Self {
        Self {
            alias: alias.to_owned(),
            row_labels,
            columns,
        }
    }
}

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

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct BusStats {
    pub version: Option<u64>,
    pub tables_extracted: u64,
    pub cache_hits: u64,
    pub cache_misses: u64,
    pub carried_forward: u64,
}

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

#[derive(Debug)]
pub struct ArrowSnapshotBus {
    state: Mutex<BusState>,
    max_cache_entries: usize,
    scope_key: Arc<str>,
    catalog: Option<Arc<LabelCatalog>>,
}

impl ArrowSnapshotBus {
    #[must_use]
    pub fn new(max_cache_entries: usize) -> Self {
        Self::scoped("", max_cache_entries)
    }

    #[must_use]
    pub fn scoped(scope_key: &str, max_cache_entries: usize) -> Self {
        Self {
            state: Mutex::new(BusState::default()),
            max_cache_entries,
            scope_key: Arc::from(scope_key),
            catalog: None,
        }
    }

    #[must_use]
    pub fn with_catalog(mut self, catalog: Arc<LabelCatalog>) -> Self {
        self.catalog = Some(catalog);
        if let Ok(state) = self.state.get_mut() {
            state.cache.clear();
            state.view_cache.clear();
        }
        self
    }

    #[must_use]
    pub fn catalog(&self) -> Option<&LabelCatalog> {
        self.catalog.as_deref()
    }

    pub(crate) fn flows_to(&self, label: &LabelSet, clearance: &LabelSet) -> bool {
        label_flows_to_in_catalog(self.catalog.as_deref(), label, clearance)
    }

    #[must_use]
    pub fn scope_key(&self) -> &str {
        &self.scope_key
    }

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

    pub fn read(
        &self,
        clearance: &LabelSet,
        footprint: &Footprint,
    ) -> Result<GovernedSlice, BusError> {
        self.read_scoped(&self.scope_key, clearance, footprint)
    }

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
            self.catalog.as_deref(),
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

    pub fn read_scoped_graph(
        &self,
        scope_key: &str,
        clearance: &LabelSet,
        alias: &str,
        src_property: &str,
        dst_property: &str,
    ) -> Result<crate::graph_olap::VisibleGraph, BusError> {
        if scope_key != self.scope_key.as_ref() {
            return Err(BusError::ScopeMismatch {
                bound: String::from(self.scope_key.as_ref()),
                requested: scope_key.to_owned(),
            });
        }
        let state = self.state.lock().map_err(|_poisoned| BusError::Poisoned)?;
        let _version = state.stats.version.ok_or(BusError::NotPublished)?;
        let table = state
            .tables
            .get(alias)
            .ok_or_else(|| BusError::UnknownTable(alias.to_owned()))?;
        let schema = table.batch.schema();
        let src_idx = schema
            .index_of(src_property)
            .map_err(|_missing| BusError::UnknownColumn {
                table: alias.to_owned(),
                column: src_property.to_owned(),
            })?;
        let dst_idx = schema
            .index_of(dst_property)
            .map_err(|_missing| BusError::UnknownColumn {
                table: alias.to_owned(),
                column: dst_property.to_owned(),
            })?;
        let src_arr = table
            .batch
            .column(src_idx)
            .as_any()
            .downcast_ref::<StringArray>()
            .ok_or_else(|| BusError::ColumnType {
                column: src_property.to_owned(),
                expected: "text",
            })?;
        let dst_arr = table
            .batch
            .column(dst_idx)
            .as_any()
            .downcast_ref::<StringArray>()
            .ok_or_else(|| BusError::ColumnType {
                column: dst_property.to_owned(),
                expected: "text",
            })?;
        let src_label = table.column_labels.get(src_idx).cloned().unwrap_or_default();
        let dst_label = table.column_labels.get(dst_idx).cloned().unwrap_or_default();
        let col_label = label_join(&src_label, &dst_label);
        crate::graph_olap::VisibleGraph::from_arrow_columns(
            src_arr,
            dst_arr,
            &col_label,
            &table.row_labels,
            clearance,
            self.catalog.as_deref(),
        )
        .map_err(|err| BusError::Arrow(err.to_string()))
    }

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
            if self.flows_to(row_label, clearance) {
                count = count.saturating_add(1);
                label = label_join(&label, row_label);
            }
        }
        Ok((version, count, label))
    }
}

#[must_use]
pub fn label_join(left: &LabelSet, right: &LabelSet) -> LabelSet {
    LabelSet {
        level: left.level.max(right.level),
        bits: left.bits | right.bits,
        overflow: left.overflow.union(&right.overflow).cloned().collect(),
        local_only: left.local_only || right.local_only,
        integrity: integrity_join(left.integrity, right.integrity),
    }
}

#[must_use]
pub fn label_flows_to(label: &LabelSet, clearance: &LabelSet) -> bool {
    label.level <= clearance.level
        && (!label.local_only || clearance.local_only)
        && integrity_flows_to(label.integrity, clearance.integrity)
        && label.bits == 0
        && label.overflow.is_empty()
}

#[must_use]
pub fn label_flows_to_with_catalog(
    label: &LabelSet,
    clearance: &LabelSet,
    catalog: &LabelCatalog,
) -> bool {
    catalog.flows_to(label, clearance)
        && label.overflow.iter().all(|id| {
            catalog
                .label(std::iter::once(id))
                .is_ok_and(|single| catalog.flows_to(&single, clearance))
        })
        && clearance
            .overflow
            .iter()
            .all(|id| catalog.label(std::iter::once(id)).is_ok())
}

#[must_use]
pub(crate) fn label_flows_to_in_catalog(
    catalog: Option<&LabelCatalog>,
    label: &LabelSet,
    clearance: &LabelSet,
) -> bool {
    match catalog {
        Some(catalog) => label_flows_to_with_catalog(label, clearance, catalog),
        None => label_flows_to(label, clearance),
    }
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
        && label.integrity == IntegrityLevel::default()
}

pub(crate) fn label_json(label: &LabelSet) -> Result<String, String> {
    if is_bottom_label(label) {
        return Ok(bottom_label_json().to_owned());
    }
    serde_json::to_string(label).map_err(|err| err.to_string())
}

fn clearance_digest(clearance: &LabelSet) -> [u8; 32] {
    if is_bottom_label(clearance) {
        return BOTTOM_DIGEST;
    }
    let mut hasher = Sha256::new();
    let integrity = match clearance.integrity {
        IntegrityLevel::Trusted => 0_u8,
        IntegrityLevel::Untrusted => 1_u8,
    };
    hasher.update([clearance.level, u8::from(clearance.local_only), integrity]);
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

fn build_primitive_buffers<T: ArrowNativeType>(
    values: &[Option<T>],
    default: T,
) -> (ScalarBuffer<T>, Option<NullBuffer>) {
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
        let mut meta = std::collections::HashMap::from([(LABEL_METADATA_KEY.to_owned(), label)]);
        if matches!(column.values, ColumnValues::Date(_)) {
            meta.insert(TEMPORAL_METADATA_KEY.to_owned(), "date".to_owned());
        } else if matches!(column.values, ColumnValues::Instant(_)) {
            meta.insert(TEMPORAL_METADATA_KEY.to_owned(), "instant".to_owned());
        }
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
    catalog: Option<&LabelCatalog>,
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
        batches.push(project_table(
            alias, table, clearance, catalog, &reads, &mut slice,
        )?);
    }
    slice.batches = Arc::from(batches);
    Ok(slice)
}

fn project_table(
    alias: &str,
    table: &ExtractedTable,
    clearance: &LabelSet,
    catalog: Option<&LabelCatalog>,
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
        if label_flows_to_in_catalog(catalog, label, clearance) {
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
            let allowed = label_flows_to_in_catalog(catalog, row, clearance);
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DecimalSlice<'a> {
    pub values: &'a [i128],
    pub precision: u8,
    pub scale: i8,
}

pub fn as_i64_slice<'a>(batch: &'a RecordBatch, column: &str) -> Result<&'a [i64], BusError> {
    let values: &[i64] = dense::<Int64Array>(batch, column, "Int64")?.values();
    Ok(values)
}

pub fn as_f64_slice<'a>(batch: &'a RecordBatch, column: &str) -> Result<&'a [f64], BusError> {
    let values: &[f64] = dense::<Float64Array>(batch, column, "Float64")?.values();
    Ok(values)
}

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

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::sync::Arc;

    use norn_checker::ifc::v2::lattice::LabelCatalog;
    use norn_ir::entity_v2::object::PropertyId;
    use norn_ir::v2::core::{Footprint, ReadPath};
    use norn_ir::v2::integrity::IntegrityLevel;
    use norn_ir::v2::label::LabelSet;
    use norn_ir::{MarkingId, MarkingIr, MarkingSeverity, MaskPolicy};

    use super::{
        ArrowSnapshotBus, ColumnValues, SnapshotColumn, SnapshotTable, clearance_digest,
        label_flows_to, label_flows_to_with_catalog,
    };

    fn marking(id: &str, severity: MarkingSeverity) -> MarkingIr {
        MarkingIr {
            id: MarkingId(id.to_owned()),
            label: id.to_owned(),
            severity,
            category: id.split('.').next().unwrap_or_default().to_owned(),
            mask: MaskPolicy::Redacted {},
        }
    }

    fn test_catalog() -> LabelCatalog {
        let mut markings: Vec<MarkingIr> = (0..60)
            .map(|n| marking(&format!("a{n:02}"), MarkingSeverity::Low))
            .collect();
        for id in [
            "pii",
            "pii.contact",
            "pii.contact.phone",
            "pii_other",
            "untrusted.feed",
            "zz",
            "zz.child",
            "zz.child.leaf",
            "zz_sibling",
        ] {
            markings.push(marking(id, MarkingSeverity::Low));
        }
        LabelCatalog::new(&markings)
    }

    fn read_path(alias: &str, prop: &str) -> ReadPath {
        ReadPath {
            alias: alias.to_owned(),
            hops: Vec::new(),
            property: PropertyId(prop.to_owned()),
        }
    }

    #[test]
    fn untrusted_source_never_flows_to_trusted_clearance() -> Result<(), Box<dyn std::error::Error>>
    {
        let trusted = LabelSet::default();
        let untrusted = LabelSet {
            integrity: IntegrityLevel::Untrusted,
            ..LabelSet::default()
        };
        let catalog = Arc::new(test_catalog());

        assert!(!label_flows_to(&untrusted, &trusted));
        assert!(label_flows_to(&untrusted, &untrusted));
        assert!(label_flows_to(&trusted, &untrusted));
        assert!(!label_flows_to_with_catalog(&untrusted, &trusted, &catalog));
        assert!(label_flows_to_with_catalog(
            &untrusted, &untrusted, &catalog
        ));
        assert!(label_flows_to_with_catalog(&trusted, &untrusted, &catalog));
        assert_ne!(clearance_digest(&trusted), clearance_digest(&untrusted));

        let bus = ArrowSnapshotBus::new(8).with_catalog(Arc::clone(&catalog));
        let table = SnapshotTable::new(
            "orders",
            vec![trusted.clone(), untrusted.clone()],
            vec![
                SnapshotColumn::new(
                    "safe",
                    trusted.clone(),
                    ColumnValues::Int(vec![Some(1), Some(2)]),
                ),
                SnapshotColumn::new(
                    "raw_input",
                    untrusted.clone(),
                    ColumnValues::Int(vec![Some(10), Some(20)]),
                ),
            ],
        );
        bus.publish(1, &[table])?;

        let footprint = Footprint {
            reads: BTreeSet::from([
                read_path("orders", "safe"),
                read_path("orders", "raw_input"),
            ]),
            exists: BTreeSet::new(),
        };

        let untrusted_slice = bus.read(&untrusted, &footprint)?;
        assert!(untrusted_slice.withheld_columns.is_empty());
        assert_eq!(
            untrusted_slice
                .table("orders")
                .map(arrow_array::RecordBatch::num_rows),
            Some(2)
        );

        let trusted_slice = bus.read(&trusted, &footprint)?;
        assert!(
            trusted_slice
                .withheld_columns
                .contains(&read_path("orders", "raw_input"))
        );
        assert_eq!(
            trusted_slice
                .table("orders")
                .map(arrow_array::RecordBatch::num_rows),
            Some(1)
        );

        let (_, trusted_count, _) = bus.table_row_count("", "orders", &trusted)?;
        let (_, untrusted_count, _) = bus.table_row_count("", "orders", &untrusted)?;
        assert_eq!(trusted_count, 1);
        assert_eq!(untrusted_count, 2);
        Ok(())
    }

    #[test]
    fn dotted_hierarchy_in_bits_and_overflow_follows_lattice()
    -> Result<(), Box<dyn std::error::Error>> {
        let catalog = Arc::new(test_catalog());
        let label = |id: &str| -> Result<LabelSet, String> {
            catalog
                .label([&MarkingId(id.to_owned())])
                .map_err(|err| format!("{err:?}"))
        };

        let pii = label("pii")?;
        let pii_contact = label("pii.contact")?;
        let pii_phone = label("pii.contact.phone")?;
        let pii_other = label("pii_other")?;
        assert_ne!(pii.bits, 0);
        assert_ne!(pii_phone.bits, 0);

        assert!(label_flows_to_with_catalog(&pii_phone, &pii, &catalog));
        assert!(label_flows_to_with_catalog(
            &pii_phone,
            &pii_contact,
            &catalog
        ));
        assert!(!label_flows_to_with_catalog(&pii, &pii_contact, &catalog));
        assert!(!label_flows_to_with_catalog(&pii_other, &pii, &catalog));

        let zz = label("zz")?;
        let zz_child = label("zz.child")?;
        let zz_leaf = label("zz.child.leaf")?;
        let zz_sibling = label("zz_sibling")?;
        assert!(!zz.overflow.is_empty());
        assert!(!zz_leaf.overflow.is_empty());

        assert!(label_flows_to_with_catalog(&zz_leaf, &zz, &catalog));
        assert!(label_flows_to_with_catalog(&zz_leaf, &zz_child, &catalog));
        assert!(!label_flows_to_with_catalog(&zz, &zz_child, &catalog));
        assert!(!label_flows_to_with_catalog(&zz_sibling, &zz, &catalog));
        Ok(())
    }

    #[test]
    fn snapshot_bus_with_catalog_enforces_dotted_hierarchy()
    -> Result<(), Box<dyn std::error::Error>> {
        let catalog = Arc::new(test_catalog());
        let label = |id: &str| -> Result<LabelSet, String> {
            catalog
                .label([&MarkingId(id.to_owned())])
                .map_err(|err| format!("{err:?}"))
        };
        let pii = label("pii")?;
        let pii_phone = label("pii.contact.phone")?;
        let pii_other = label("pii_other")?;
        let zz = label("zz")?;
        let zz_leaf = label("zz.child.leaf")?;

        let bus = ArrowSnapshotBus::new(4).with_catalog(Arc::clone(&catalog));
        let table = SnapshotTable::new(
            "contacts",
            vec![pii_phone.clone(), pii_other.clone(), zz_leaf.clone()],
            vec![
                SnapshotColumn::new(
                    "phone",
                    pii_phone,
                    ColumnValues::Int(vec![Some(1), Some(2), Some(3)]),
                ),
                SnapshotColumn::new(
                    "other",
                    pii_other,
                    ColumnValues::Int(vec![Some(4), Some(5), Some(6)]),
                ),
                SnapshotColumn::new(
                    "leaf",
                    zz_leaf,
                    ColumnValues::Int(vec![Some(7), Some(8), Some(9)]),
                ),
            ],
        );
        bus.publish(1, &[table])?;

        let footprint = Footprint {
            reads: BTreeSet::from([
                read_path("contacts", "phone"),
                read_path("contacts", "other"),
                read_path("contacts", "leaf"),
            ]),
            exists: BTreeSet::new(),
        };

        let pii_slice = bus.read(&pii, &footprint)?;
        assert!(
            !pii_slice
                .withheld_columns
                .contains(&read_path("contacts", "phone"))
        );
        assert!(
            pii_slice
                .withheld_columns
                .contains(&read_path("contacts", "other"))
        );
        assert!(
            pii_slice
                .withheld_columns
                .contains(&read_path("contacts", "leaf"))
        );
        assert_eq!(
            pii_slice
                .table("contacts")
                .map(arrow_array::RecordBatch::num_rows),
            Some(1)
        );

        let zz_slice = bus.read(&zz, &footprint)?;
        assert!(
            !zz_slice
                .withheld_columns
                .contains(&read_path("contacts", "leaf"))
        );
        assert!(
            zz_slice
                .withheld_columns
                .contains(&read_path("contacts", "phone"))
        );
        assert_eq!(
            zz_slice
                .table("contacts")
                .map(arrow_array::RecordBatch::num_rows),
            Some(1)
        );
        Ok(())
    }

    #[test]
    fn unknown_bits_unknown_overflow_and_catalogless_markings_fail_closed()
    -> Result<(), Box<dyn std::error::Error>> {
        let small_catalog = Arc::new(LabelCatalog::new(&[
            marking("pii.phone", MarkingSeverity::Low),
            marking("zz.child", MarkingSeverity::Low),
        ]));

        let unknown_bit = LabelSet {
            level: 1,
            bits: 1_u64 << 63,
            ..LabelSet::default()
        };
        assert!(!label_flows_to(&unknown_bit, &unknown_bit));
        assert!(!label_flows_to_with_catalog(
            &unknown_bit,
            &unknown_bit,
            &small_catalog
        ));

        let unknown_overflow = LabelSet {
            level: 1,
            overflow: BTreeSet::from([MarkingId("unknown.secret".to_owned())]),
            ..LabelSet::default()
        };
        assert!(!label_flows_to(&unknown_overflow, &unknown_overflow));
        assert!(!label_flows_to_with_catalog(
            &unknown_overflow,
            &unknown_overflow,
            &small_catalog
        ));

        let declared_child = LabelSet {
            level: 1,
            overflow: BTreeSet::from([MarkingId("zz.child".to_owned())]),
            ..LabelSet::default()
        };
        let forged_parent = LabelSet {
            level: 1,
            overflow: BTreeSet::from([MarkingId("zz".to_owned())]),
            ..LabelSet::default()
        };
        assert!(!label_flows_to_with_catalog(
            &declared_child,
            &forged_parent,
            &small_catalog
        ));

        let bus_no_catalog = ArrowSnapshotBus::new(0);
        let bit_col = LabelSet {
            level: 1,
            bits: 1,
            ..LabelSet::default()
        };
        let table = SnapshotTable::new(
            "items",
            vec![LabelSet::default()],
            vec![
                SnapshotColumn::new("by_bit", bit_col, ColumnValues::Int(vec![Some(1)])),
                SnapshotColumn::new(
                    "by_overflow",
                    unknown_overflow,
                    ColumnValues::Int(vec![Some(2)]),
                ),
            ],
        );
        bus_no_catalog.publish(1, &[table])?;
        let footprint = Footprint {
            reads: BTreeSet::from([
                read_path("items", "by_bit"),
                read_path("items", "by_overflow"),
            ]),
            exists: BTreeSet::new(),
        };
        let matching_clearance = LabelSet {
            level: 1,
            bits: 1,
            overflow: BTreeSet::from([MarkingId("unknown.secret".to_owned())]),
            ..LabelSet::default()
        };
        let slice = bus_no_catalog.read(&matching_clearance, &footprint)?;
        assert!(
            slice
                .withheld_columns
                .contains(&read_path("items", "by_bit"))
        );
        assert!(
            slice
                .withheld_columns
                .contains(&read_path("items", "by_overflow"))
        );
        Ok(())
    }
}
