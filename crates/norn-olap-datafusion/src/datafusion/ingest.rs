use std::collections::{BTreeMap, BTreeSet};
use std::io::{Read as _, Seek as _, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use datafusion::arrow::array::{
    Array, ArrayRef, BooleanArray, StringArray, TimestampMicrosecondArray,
    TimestampMillisecondArray, TimestampNanosecondArray, TimestampSecondArray, UInt64Array,
};
use datafusion::arrow::csv::reader::{Format as CsvFormat, ReaderBuilder as CsvReaderBuilder};
use datafusion::arrow::datatypes::{DataType, Field, Schema, SchemaRef, TimeUnit};
use datafusion::arrow::record_batch::RecordBatch;
use datafusion::logical_expr::lit;
use parquet::arrow::ProjectionMask;
use parquet::arrow::arrow_reader::{
    ArrowReaderMetadata, ArrowReaderOptions, ParquetRecordBatchReaderBuilder,
};
use parquet::basic::{LogicalType, Type as PhysicalType};
use serde_json::value::RawValue;

use super::catalog::{self, sha256_file};
use super::laws::{self, HeldRow, TypedRow};
use super::storage::{self, MAX_BATCH_BYTES, Sink, Tenant, col};
use super::values::{self, Cell, format_day, format_second};
use super::{DATASET_COLD, EXHAUSTED, Engine, Outcome, STALE, engine_error, refusal};
use crate::arrow_conv::TypedArray;
use norn_cell::analytics::backend::StoreBody;
use norn_cell::analytics::store_body::{legacy_land_response, legacy_store_request};
use norn_cell::analytics::{
    ColumnKind, ColumnarFormat, FileFormat, LandRequest, LandResponse, LandedFile, LineageRequest,
    LineageResponse, LoadRequest, LoadResponse, MAX_RESIDUE_PAGES, RESIDUE_EXCEEDED,
    RESIDUE_PAGE_BYTES, RESIDUE_PAGE_ROWS, ResidueRow, RowFinding, RuleCheck, RuleCount,
    SettleRequest, StoreRequest, TableSchema, TenantId, ValidRange, dataset_cache_id_for_format,
};

pub const ATTEMPT_UNKNOWN: &str = "bulk.attempt_unknown";
pub const ATTEMPT_BUSY: &str = "bulk.attempt_busy";
pub(super) const ATTEMPT_TTL: Duration = Duration::from_secs(3600);
const MAX_ATTEMPTS: usize = 64;
const MAX_TENANT_ATTEMPTS: usize = 16;
const CHUNK_ROWS: usize = 1024;
const MAX_ROW_GROUPS: usize = 100_000;
const MAX_FIELDS: usize = 4096;
const STORE_RECEIPT_VERSION: u8 = 1;

pub(super) type Attempts = BTreeMap<(TenantId, String), Held>;
type Extreme = ((i64, i32), String);
type RangeMap = BTreeMap<usize, (Extreme, Extreme)>;
type SourcePlan = (Vec<(usize, ColumnKind)>, Vec<usize>);

#[derive(Debug)]
pub(super) struct Held {
    leased: bool,
    landed: Option<Landed>,
    dir: PathBuf,
    touched: Instant,
    bytes: u64,
    heap_bytes: u64,
}

#[derive(Debug)]
struct Landed {
    request: LandRequest,
    answer: LandResponse,
    staged: Option<Staged>,
}

#[derive(Debug, Clone)]
struct Staged {
    table: TableSchema,
    typed: BTreeMap<u64, TypedRow>,
    held: Vec<HeldRow>,
    residue: BTreeMap<u64, (BTreeSet<String>, usize)>,
    counts: BTreeMap<String, RuleCount>,
    held_by_rules: u64,
    residue_held: BTreeSet<u64>,
    load: LoadResponse,
    heap_bytes: usize,
}

fn cell_heap_bytes(cell: &Cell) -> usize {
    std::mem::size_of::<Cell>().saturating_add(match cell {
        Cell::Text(s) | Cell::Instant { text: s, .. } => s.len(),
        Cell::Null | Cell::Bool(_) | Cell::Dec(_) => 0,
    })
}

fn typed_row_heap_bytes(row: &TypedRow) -> usize {
    std::mem::size_of::<TypedRow>().saturating_add(
        row.cells
            .iter()
            .fold(0_usize, |a, c| a.saturating_add(cell_heap_bytes(c))),
    )
}

fn held_row_heap_bytes(row: &HeldRow) -> usize {
    std::mem::size_of::<HeldRow>()
        .saturating_add(row.reason.len())
        .saturating_add(row.rule.as_ref().map_or(0, String::len))
        .saturating_add(row.values.iter().fold(0_usize, |a, v| {
            a.saturating_add(std::mem::size_of::<Option<String>>())
                .saturating_add(v.as_ref().map_or(0, String::len))
        }))
}

#[derive(Debug, serde::Serialize, serde::Deserialize)]
pub(super) struct Files {
    pub data: PathBuf,
    data_sha256: String,
    pub held: PathBuf,
    held_sha256: String,
}

pub(super) struct Dataset {
    pub table: TableSchema,
    pub rows: Vec<TypedRow>,
    pub held: BTreeSet<u64>,
}

#[derive(Debug, serde::Serialize, serde::Deserialize)]
struct KeptLanding {
    table: TableSchema,
    data: KeptFile,
    held: KeptFile,
    #[serde(default, skip_serializing_if = "ColumnarFormat::is_parquet")]
    format: ColumnarFormat,
}

#[derive(Debug, serde::Serialize, serde::Deserialize)]
struct KeptFile {
    path: PathBuf,
    sha256: String,
    uri: String,
}

#[derive(serde::Serialize)]
struct StoreReceipt<'r> {
    version: u8,
    request: &'r StoreRequest,
    response: &'r LandResponse,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct RecordedStore {
    #[serde(default)]
    version: Option<u8>,
    request: Box<RawValue>,
    response: Box<RawValue>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Staged,
    Written,
}

struct Lease<'e> {
    engine: &'e Engine,
    tenant: TenantId,
    token: String,
    dir: PathBuf,
    landed: Option<Landed>,
}

impl Drop for Lease<'_> {
    fn drop(&mut self) {
        let key = (self.tenant.clone(), std::mem::take(&mut self.token));
        let mut attempts = self.engine.attempts();
        if let (Some(landed), Some(held)) = (self.landed.take(), attempts.get_mut(&key)) {
            held.leased = false;
            held.heap_bytes = landed
                .staged
                .as_ref()
                .map_or(0, |s| u64::try_from(s.heap_bytes).unwrap_or(u64::MAX));
            held.landed = Some(landed);
            held.touched = Instant::now();
            held.bytes = std::fs::read_dir(&self.dir).map_or(0, |es| {
                es.flatten()
                    .filter_map(|e| e.metadata().ok())
                    .fold(0_u64, |a, m| a.saturating_add(m.len()))
            });
        } else {
            attempts.remove(&key);
            drop(attempts);
            let _rm = std::fs::remove_dir_all(&self.dir);
        }
    }
}

fn contract(request: &LandRequest) -> LandRequest {
    let mut req = request.clone();
    req.load.file.url.clear();
    req
}

fn store_contract(request: &StoreRequest) -> StoreRequest {
    let mut req = request.clone();
    req.land = contract(&req.land);
    req.data.url.clear();
    req.held.url.clear();
    req
}

fn json_text(value: &impl serde::Serialize) -> Outcome<String> {
    serde_json::to_string(value).map_err(|e| engine_error(e.to_string()))
}

fn is_full(attempts: &Attempts, tenant: &TenantId, memory: usize) -> bool {
    let cap = u64::try_from(memory).unwrap_or(u64::MAX).saturating_mul(64);
    let heap_cap = u64::try_from(memory).unwrap_or(u64::MAX);
    let mine = attempts.keys().filter(|(o, _)| o == tenant).count();
    let (bytes, heap_bytes) = attempts.values().fold((0_u64, 0_u64), |(db, hb), h| {
        (db.saturating_add(h.bytes), hb.saturating_add(h.heap_bytes))
    });
    attempts.len() >= MAX_ATTEMPTS
        || mine >= MAX_TENANT_ATTEMPTS
        || bytes > cap
        || heap_bytes > heap_cap
}

fn begin_attempt<'e>(engine: &'e Engine, tenant: &TenantId) -> Outcome<(Lease<'e>, std::fs::File)> {
    let full = || refusal(EXHAUSTED, "the engine holds as many landings as it may");
    let expired: Vec<PathBuf> = {
        let mut attempts = engine.attempts();
        let keys: Vec<_> = attempts
            .iter()
            .filter(|(_, h)| !h.leased && h.touched.elapsed() >= engine.attempt_ttl)
            .map(|(k, _)| k.clone())
            .collect();
        let dirs: Vec<PathBuf> = keys
            .into_iter()
            .filter_map(|k| attempts.remove(&k).map(|h| h.dir))
            .collect();
        if is_full(&attempts, tenant, engine.memory) {
            drop(attempts);
            for dir in dirs {
                let _r = std::fs::remove_dir_all(dir);
            }
            return Err(full());
        }
        dirs
    };
    for dir in expired {
        let _r = std::fs::remove_dir_all(dir);
    }
    let dir = catalog::create_private_temp_dir(&engine.private(tenant)?.join("scratch"), "a")?;
    let token = dir
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default()
        .to_owned();
    let key = (tenant.clone(), token.clone());
    {
        let mut attempts = engine.attempts();
        if is_full(&attempts, tenant, engine.memory) || attempts.contains_key(&key) {
            drop(attempts);
            let _r = std::fs::remove_dir_all(&dir);
            return Err(full());
        }
        attempts.insert(
            key,
            Held {
                leased: true,
                landed: None,
                dir: dir.clone(),
                touched: Instant::now(),
                bytes: 0,
                heap_bytes: 0,
            },
        );
    }
    let lease = Lease {
        engine,
        tenant: tenant.clone(),
        token,
        dir,
        landed: None,
    };
    let file = catalog::create_new(&lease.dir.join("source"))?;
    Ok((lease, file))
}

fn lease_attempt<'e>(
    engine: &'e Engine,
    request: &LandRequest,
    phase: Phase,
    answer: Option<&LandResponse>,
    through: Option<u64>,
) -> Outcome<(Lease<'e>, Landed)> {
    let tenant = &request.load.tenant;
    let mut attempts = engine.attempts();
    let held = attempts
        .get_mut(&(tenant.clone(), request.attempt.clone()))
        .ok_or_else(|| refusal(ATTEMPT_UNKNOWN, "the landing attempt is not held"))?;
    if held.leased {
        return Err(refusal(ATTEMPT_BUSY, "the landing attempt is in use"));
    }
    let matches = held.landed.as_ref().is_some_and(|l| {
        let p = if l.answer.data.is_some() && l.answer.held.is_some() {
            Phase::Written
        } else {
            Phase::Staged
        };
        l.request == contract(request) && p == phase && answer.is_none_or(|a| *a == l.answer)
    });
    if !matches {
        return Err(refusal(
            STALE,
            "the landing attempt is another landing's or another step's",
        ));
    }
    if let Some(through) = through
        && held
            .landed
            .as_ref()
            .and_then(|l| l.answer.residue.last())
            .map(|r| r.row)
            != Some(through)
    {
        return Err(refusal(
            STALE,
            "the settle does not end at the residue page the engine answered",
        ));
    }
    let landed = held
        .landed
        .take()
        .ok_or_else(|| refusal(STALE, "the landing attempt is not landed"))?;
    held.leased = true;
    let dir = held.dir.clone();
    drop(attempts);
    Ok((
        Lease {
            engine,
            tenant: tenant.clone(),
            token: request.attempt.clone(),
            dir,
            landed: None,
        },
        landed,
    ))
}

#[derive(Clone, Copy)]
struct Caps {
    cell: usize,
    chunk: usize,
    total: u64,
    footer: u64,
}

impl Caps {
    fn of(memory: usize) -> Self {
        let q = memory.div_euclid(4).max(1);
        Self {
            cell: q.min(64 << 20),
            chunk: q.clamp(1, MAX_BATCH_BYTES),
            total: u64::try_from(memory).unwrap_or(u64::MAX).saturating_mul(64),
            footer: u64::try_from(q.min(64 << 20)).unwrap_or(u64::MAX),
        }
    }
}

struct Meter {
    caps: Caps,
    total: u64,
}

impl Meter {
    fn text(&mut self, text: &str) -> Outcome<()> {
        if text.len() > self.caps.cell {
            return Err(refusal(EXHAUSTED, "a value is wider than the load's bound"));
        }
        self.total = self
            .total
            .saturating_add(u64::try_from(text.len()).unwrap_or(u64::MAX));
        if self.total > self.caps.total {
            return Err(refusal(EXHAUSTED, "the load decodes more than its bound"));
        }
        Ok(())
    }
}

fn ts_parts(array: &dyn Array, row: usize, unit: TimeUnit) -> Outcome<(i64, i64)> {
    let any = array.as_any();
    let err = || engine_error("ts");
    Ok(match unit {
        TimeUnit::Nanosecond => {
            let v = any
                .downcast_ref::<TimestampNanosecondArray>()
                .ok_or_else(err)?
                .value(row);
            (v.div_euclid(1_000_000_000), v.rem_euclid(1_000_000_000))
        }
        TimeUnit::Microsecond => {
            let v = any
                .downcast_ref::<TimestampMicrosecondArray>()
                .ok_or_else(err)?
                .value(row);
            (
                v.div_euclid(1_000_000),
                v.rem_euclid(1_000_000).saturating_mul(1000),
            )
        }
        TimeUnit::Millisecond => {
            let v = any
                .downcast_ref::<TimestampMillisecondArray>()
                .ok_or_else(err)?
                .value(row);
            (
                v.div_euclid(1000),
                v.rem_euclid(1000).saturating_mul(1_000_000),
            )
        }
        TimeUnit::Second => (
            any.downcast_ref::<TimestampSecondArray>()
                .ok_or_else(err)?
                .value(row),
            0,
        ),
    })
}

fn arrow_cell_text(
    array: &dyn Array,
    typed: Option<TypedArray<'_>>,
    row: usize,
    kind: ColumnKind,
    blank_is_null: bool,
) -> Outcome<Option<String>> {
    if array.is_null(row) {
        return Ok(None);
    }
    if let DataType::Timestamp(unit, zone) = array.data_type() {
        let (secs, nanos) = ts_parts(array, row, *unit)?;
        if kind == ColumnKind::Timestamp {
            let frac = if *unit == TimeUnit::Nanosecond {
                format!("{nanos:09}")
            } else {
                format!("{:06}", nanos.div_euclid(1000))
            };
            return Ok(Some(format!("{}.{frac}Z", format_second(secs))));
        }
        let (off, us, base) = (
            if zone.is_some() { "+00" } else { "" },
            nanos.div_euclid(1000),
            format_second(secs).replacen('T', " ", 1),
        );
        return Ok(Some(if us == 0 {
            format!("{base}{off}")
        } else {
            format!("{base}.{}{off}", format!("{us:06}").trim_end_matches('0'))
        }));
    }
    let Some(typed) = typed else {
        return Err(refusal(
            "bulk.unsupported_encoding",
            "a field of a type this load does not read",
        ));
    };
    let val = match typed {
        TypedArray::Date32(a) => return Ok(Some(format_day(i64::from(a.value(row))))),
        TypedArray::Utf8(a) => {
            let s = a.value(row);
            return Ok((!blank_is_null || !s.trim_matches(' ').is_empty()).then(|| s.to_owned()));
        }
        TypedArray::LargeUtf8(a) => {
            let s = a.value(row);
            return Ok((!blank_is_null || !s.trim_matches(' ').is_empty()).then(|| s.to_owned()));
        }
        TypedArray::Utf8View(a) => {
            let s = a.value(row);
            return Ok((!blank_is_null || !s.trim_matches(' ').is_empty()).then(|| s.to_owned()));
        }
        TypedArray::Bool(a) => {
            return Ok(Some(if a.value(row) { "true" } else { "false" }.to_owned()));
        }
        TypedArray::Int8(a) => a.value(row).to_string(),
        TypedArray::Int16(a) => a.value(row).to_string(),
        TypedArray::Int32(a) => a.value(row).to_string(),
        TypedArray::Int64(a) => a.value(row).to_string(),
        TypedArray::UInt8(a) => a.value(row).to_string(),
        TypedArray::UInt16(a) => a.value(row).to_string(),
        TypedArray::UInt32(a) => a.value(row).to_string(),
        TypedArray::UInt64(a) => a.value(row).to_string(),
        TypedArray::Float32(a) => a.value(row).to_string(),
        TypedArray::Float64(a) => a.value(row).to_string(),
        TypedArray::Decimal128(a) => a.value_as_string(row),
    };
    Ok((!blank_is_null || !val.trim_matches(' ').is_empty()).then_some(val))
}

fn build_source_plan(req: &LoadRequest, field_idx: &BTreeMap<&str, usize>) -> Outcome<SourcePlan> {
    let plan: Vec<(usize, ColumnKind)> = req
        .table
        .columns
        .iter()
        .map(|c| {
            let name = req.headers.get(&c.id).unwrap_or(&c.id);
            let idx = *field_idx.get(name.as_str()).ok_or_else(|| {
                refusal(
                    "bulk.missing_column",
                    format!("the file has no column {name}"),
                )
            })?;
            Ok((idx, c.kind))
        })
        .collect::<Outcome<_>>()?;
    let roots: Vec<usize> = plan
        .iter()
        .map(|(i, _)| *i)
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    Ok((plan, roots))
}

fn decode_source_batch(
    rec: &RecordBatch,
    plan: &[(usize, ColumnKind)],
    roots: &[usize],
    blank_is_null: bool,
    meter: &mut Meter,
    row_num: &mut u64,
    each: &mut dyn FnMut(u64, Vec<Option<String>>) -> Outcome<()>,
) -> Outcome<()> {
    if rec.get_array_memory_size() > meter.caps.chunk {
        return Err(refusal(EXHAUSTED, "the load decodes more than its bound"));
    }
    // Hoist column lookup and Arrow TypedArray downcast once per batch.
    let mut cols: Vec<(&dyn Array, Option<TypedArray<'_>>, ColumnKind)> =
        Vec::with_capacity(plan.len());
    for (idx, kind) in plan {
        let pos = roots
            .binary_search(idx)
            .map_err(|_e| engine_error("source column"))?;
        let arr = rec
            .columns()
            .get(pos)
            .ok_or_else(|| engine_error("source column"))?;
        cols.push((arr.as_ref(), TypedArray::from_array(arr.as_ref()), *kind));
    }
    for r in 0..rec.num_rows() {
        *row_num = row_num.saturating_add(1);
        let mut texts = Vec::with_capacity(cols.len());
        for &(arr, typed, kind) in &cols {
            let text = arrow_cell_text(arr, typed, r, kind, blank_is_null)?;
            if let Some(t) = &text {
                meter.text(t)?;
            }
            texts.push(text);
        }
        each(*row_num, texts)?;
    }
    Ok(())
}

fn read_csv(
    req: &LoadRequest,
    file: &Path,
    meter: &mut Meter,
    each: &mut dyn FnMut(u64, Vec<Option<String>>) -> Outcome<()>,
) -> Outcome<()> {
    let mut source =
        std::fs::File::open(file).map_err(|e| refusal("bulk.unreadable", e.to_string()))?;
    let mut bom = [0_u8; 3];
    let start = if source.read(&mut bom).unwrap_or(0) == 3 && bom == *b"\xEF\xBB\xBF" {
        3
    } else {
        0
    };
    source
        .seek(SeekFrom::Start(start))
        .map_err(|e| engine_error(e.to_string()))?;
    let (inferred, _) = CsvFormat::default()
        .with_header(true)
        .infer_schema(&mut source, Some(0))
        .map_err(|e| engine_error(e.to_string()))?;
    if inferred.fields().len() > MAX_FIELDS {
        return Err(refusal(
            "bulk.unsupported_encoding",
            "the file declares too much structure",
        ));
    }
    let fields: Vec<Field> = inferred
        .fields()
        .iter()
        .map(|f| Field::new(f.name(), DataType::Utf8, true))
        .collect();
    let field_idx: BTreeMap<&str, usize> = fields
        .iter()
        .enumerate()
        .map(|(i, f)| (f.name().as_str(), i))
        .collect();
    let (plan, roots) = build_source_plan(req, &field_idx)?;
    source
        .seek(SeekFrom::Start(start))
        .map_err(|e| engine_error(e.to_string()))?;
    let reader = CsvReaderBuilder::new(Arc::new(Schema::new(fields)))
        .with_header(true)
        .with_batch_size(CHUNK_ROWS)
        .with_projection(roots.clone())
        .build(source)
        .map_err(|e| engine_error(e.to_string()))?;
    let mut row_num = 0_u64;
    for rec in reader {
        let rec = rec.map_err(|e| engine_error(e.to_string()))?;
        decode_source_batch(&rec, &plan, &roots, true, meter, &mut row_num, each)?;
    }
    Ok(())
}

fn open_parquet_meta(file: &Path, caps: Caps) -> Outcome<(std::fs::File, ArrowReaderMetadata)> {
    let mut source =
        std::fs::File::open(file).map_err(|e| refusal("bulk.unreadable", e.to_string()))?;
    let len = source
        .metadata()
        .map_err(|e| engine_error(e.to_string()))?
        .len();
    if len < 12 {
        return Err(engine_error("not a Parquet file"));
    }
    let mut tail = [0_u8; 8];
    source
        .seek(SeekFrom::End(-8))
        .and_then(|_| source.read_exact(&mut tail))
        .map_err(|e| engine_error(e.to_string()))?;
    let (sz, magic) = tail.split_at(4);
    let footer = u32::from_le_bytes(sz.try_into().map_err(|_e| engine_error("footer"))?);
    if magic != b"PAR1" {
        return Err(engine_error("not a Parquet file"));
    }
    if u64::from(footer) > caps.footer || u64::from(footer).saturating_add(8) > len {
        return Err(refusal(
            EXHAUSTED,
            "the Parquet footer is larger than the load's bound",
        ));
    }
    source
        .seek(SeekFrom::Start(0))
        .map_err(|e| engine_error(e.to_string()))?;
    let meta = ArrowReaderMetadata::load(
        &source,
        ArrowReaderOptions::new().with_skip_arrow_metadata(true),
    )
    .map_err(|e| engine_error(e.to_string()))?;
    if meta.metadata().num_row_groups() > MAX_ROW_GROUPS
        || meta.schema().fields().len() > MAX_FIELDS
    {
        return Err(refusal(
            "bulk.unsupported_encoding",
            "the file declares too much structure",
        ));
    }
    Ok((source, meta))
}

fn read_parquet(
    req: &LoadRequest,
    file: &Path,
    meter: &mut Meter,
    each: &mut dyn FnMut(u64, Vec<Option<String>>) -> Outcome<()>,
) -> Outcome<()> {
    let (source, meta) = open_parquet_meta(file, meter.caps)?;
    let cols_with =
        |pred: fn(&parquet::schema::types::ColumnDescriptor) -> bool| -> BTreeSet<String> {
            meta.parquet_schema()
                .columns()
                .iter()
                .filter(|d| pred(d))
                .filter_map(|d| d.path().parts().first().cloned())
                .collect()
        };
    let int96 = cols_with(|d| d.physical_type() == PhysicalType::INT96);
    let nanos = cols_with(
        |d| matches!(d.logical_type_ref(), Some(LogicalType::Timestamp(t)) if matches!(t.unit, parquet::basic::TimeUnit::NANOS)),
    );
    let field_idx: BTreeMap<&str, usize> = meta
        .schema()
        .fields()
        .iter()
        .enumerate()
        .map(|(i, f)| (f.name().as_str(), i))
        .collect();
    let (plan, roots) = build_source_plan(req, &field_idx)?;
    for (idx, kind) in &plan {
        if *kind != ColumnKind::Timestamp {
            continue;
        }
        let field = meta
            .schema()
            .fields()
            .get(*idx)
            .ok_or_else(|| engine_error("source column"))?;
        let name = field.name();
        // norn-guard: allow-perf-antipattern — O(log n) BTreeSet lookup per schema column
        let is_int96 = int96.contains(name);
        // norn-guard: allow-perf-antipattern — O(log n) BTreeSet lookup per schema column
        let is_nanos = nanos.contains(name);
        let bad_ts = is_int96
            || matches!(
                field.data_type(),
                DataType::Timestamp(TimeUnit::Nanosecond, Some(_))
            )
            || (matches!(
                field.data_type(),
                DataType::Timestamp(TimeUnit::Nanosecond, None)
            ) && !is_nanos);
        if bad_ts {
            return Err(refusal(
                "bulk.unsupported_encoding",
                format!("{name} holds instants this load cannot import exactly"),
            ));
        }
    }
    let mask = ProjectionMask::roots(meta.parquet_schema(), roots.iter().copied());
    let reader = ParquetRecordBatchReaderBuilder::new_with_metadata(source, meta)
        .with_projection(mask)
        .with_batch_size(CHUNK_ROWS)
        .build()
        .map_err(|e| engine_error(e.to_string()))?;
    let mut row_num = 0_u64;
    for rec in reader {
        let rec = rec.map_err(|e| engine_error(e.to_string()))?;
        decode_source_batch(&rec, &plan, &roots, false, meter, &mut row_num, each)?;
    }
    Ok(())
}

impl Staged {
    fn record(&mut self, findings: &[HeldRow]) {
        let mut held = BTreeSet::new();
        for f in findings {
            let Some(rule) = &f.rule else { continue };
            let e = self
                .counts
                .entry(rule.clone())
                .or_insert_with(|| RuleCount {
                    label: f.reason.clone(),
                    rows: 0,
                    holds: false,
                });
            if f.reason.as_bytes() < e.label.as_bytes() {
                e.label.clone_from(&f.reason);
            }
            e.rows = e.rows.saturating_add(1);
            e.holds |= f.holds;
            if f.holds {
                held.insert(f.row);
            }
        }
        for row in held {
            if !self.residue.contains_key(&row) || self.residue_held.insert(row) {
                self.held_by_rules = self.held_by_rules.saturating_add(1);
            }
        }
    }
}

fn flush_stage_chunk(
    rows: &mut Vec<TypedRow>,
    checks: &[RuleCheck],
    st: &mut Staged,
    memory: usize,
) -> Outcome<()> {
    if rows.is_empty() {
        return Ok(());
    }
    let checked = laws::check_rules(&st.table, checks, rows)?;
    let max_res =
        usize::try_from(MAX_RESIDUE_PAGES.saturating_mul(RESIDUE_PAGE_ROWS)).unwrap_or(usize::MAX);
    for row in rows.drain(..) {
        if let Some(rules) = checked.residue.get(&row.row) {
            let wide = st
                .table
                .columns
                .iter()
                .zip(&row.cells)
                .filter(|(c, _)| laws::is_wide(c.kind))
                .map(|(_, c)| c.as_str().map_or(0, str::len))
                .fold(0_usize, usize::saturating_add);
            st.heap_bytes = st
                .heap_bytes
                .saturating_add(std::mem::size_of::<(u64, (BTreeSet<String>, usize))>());
            st.residue.insert(row.row, (rules.clone(), wide));
        }
        st.heap_bytes = st.heap_bytes.saturating_add(typed_row_heap_bytes(&row));
        st.typed.insert(row.row, row);
    }
    if st.residue.len() > max_res {
        return Err(refusal(
            RESIDUE_EXCEEDED,
            format!("the landing leaves more residue than {MAX_RESIDUE_PAGES} pages"),
        ));
    }
    st.record(&checked.findings);
    for f in &checked.findings {
        st.heap_bytes = st.heap_bytes.saturating_add(held_row_heap_bytes(f));
    }
    st.held.extend(checked.findings);
    if st.heap_bytes > memory.saturating_mul(4) {
        return Err(refusal(
            EXHAUSTED,
            "the staged landing exceeds the engine memory bound",
        ));
    }
    Ok(())
}

fn stage(
    req: &LoadRequest,
    checks: &[RuleCheck],
    file: &Path,
    bytes: u64,
    memory: usize,
) -> Outcome<Staged> {
    let started = Instant::now();
    for c in &req.table.columns {
        values::check_laws(c)?;
    }
    let mut staged = Staged {
        table: req.table.clone(),
        typed: BTreeMap::new(),
        held: Vec::new(),
        residue: BTreeMap::new(),
        counts: BTreeMap::new(),
        held_by_rules: 0,
        residue_held: BTreeSet::new(),
        load: LoadResponse {
            load: req.load.clone(),
            rows: 0,
            rejected: 0,
            reasons: BTreeMap::new(),
            bytes,
            millis: 0,
        },
        heap_bytes: 0,
    };
    let (mut meter, mut chunk) = (
        Meter {
            caps: Caps::of(memory),
            total: 0,
        },
        Vec::new(),
    );
    let mut on_row = |row_num: u64, texts: Vec<Option<String>>| -> Outcome<()> {
        let mut cells = Vec::with_capacity(staged.table.columns.len());
        let mut err = None;
        for (c, t) in staged.table.columns.iter().zip(&texts) {
            match values::type_text(c, t.as_deref()) {
                Ok(cell) => cells.push(cell),
                Err(r) => {
                    err = Some(r);
                    break;
                }
            }
        }
        if let Some(reason) = err {
            let count = staged.load.reasons.entry(reason.clone()).or_insert(0);
            *count = count.saturating_add(1);
            staged.load.rejected = staged.load.rejected.saturating_add(1);
            let held_row = HeldRow {
                row: row_num,
                reason,
                rule: None,
                holds: true,
                values: texts,
            };
            staged.heap_bytes = staged
                .heap_bytes
                .saturating_add(held_row_heap_bytes(&held_row));
            if staged.heap_bytes > memory.saturating_mul(4) {
                return Err(refusal(
                    EXHAUSTED,
                    "the staged landing exceeds the engine memory bound",
                ));
            }
            staged.held.push(held_row);
        } else {
            staged.load.rows = staged.load.rows.saturating_add(1);
            chunk.push(TypedRow {
                row: row_num,
                cells,
            });
            if chunk.len() >= CHUNK_ROWS {
                flush_stage_chunk(&mut chunk, checks, &mut staged, memory)?;
            }
        }
        Ok(())
    };
    match req.file.format {
        FileFormat::Csv => read_csv(req, file, &mut meter, &mut on_row)?,
        FileFormat::Parquet => read_parquet(req, file, &mut meter, &mut on_row)?,
    }
    flush_stage_chunk(&mut chunk, checks, &mut staged, memory)?;
    staged.load.millis = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    Ok(staged)
}

fn residue_page(staged: &Staged, after: u64, limit: u32) -> Outcome<Vec<ResidueRow>> {
    let take = usize::try_from(limit.clamp(1, RESIDUE_PAGE_ROWS)).unwrap_or(1);
    let (mut out, mut bytes) = (Vec::new(), 1_usize);
    for (row, (rules, wide)) in staged.residue.range(after.saturating_add(1)..).take(take) {
        if wide.saturating_add(2) > RESIDUE_PAGE_BYTES {
            return Err(refusal(
                RESIDUE_EXCEEDED,
                format!("residue row {row} is larger than a residue page"),
            ));
        }
        let typed = staged
            .typed
            .get(row)
            .ok_or_else(|| engine_error("a residue row without its typed row"))?;
        let values = staged
            .table
            .columns
            .iter()
            .zip(&typed.cells)
            .filter_map(|(c, cell)| cell.present(c.kind).map(|v| (c.id.clone(), v)))
            .collect();
        let item = ResidueRow {
            row: *row,
            values,
            rules: rules.iter().cloned().collect(),
        };
        let size = json_text(&item)?.len().saturating_add(1);
        if size.saturating_add(1) > RESIDUE_PAGE_BYTES {
            return Err(refusal(
                RESIDUE_EXCEEDED,
                format!("residue row {row} is larger than a residue page"),
            ));
        }
        bytes = bytes.saturating_add(size);
        if bytes > RESIDUE_PAGE_BYTES {
            break;
        }
        out.push(item);
    }
    Ok(out)
}

fn write_held_parquet(table: &TableSchema, held: &[HeldRow], path: &Path) -> Outcome<u64> {
    let mut sorted = held.to_vec();
    sorted.sort_by(|a, b| {
        (
            a.row,
            a.rule.as_deref().map(str::as_bytes),
            a.reason.as_bytes(),
        )
            .cmp(&(
                b.row,
                b.rule.as_deref().map(str::as_bytes),
                b.reason.as_bytes(),
            ))
    });
    let mut fields = vec![
        Field::new(":row", DataType::UInt64, true),
        Field::new(":reason", DataType::Utf8, true),
        Field::new(":rule", DataType::Utf8, true),
        Field::new(":holds", DataType::Boolean, true),
    ];
    fields.extend(
        table
            .columns
            .iter()
            .map(|c| Field::new(&c.id, DataType::Utf8, true)),
    );
    let schema: SchemaRef = Arc::new(Schema::new(fields));
    let mut sink = Sink::create(path, &schema)?;
    for chunk in sorted.chunks(CHUNK_ROWS) {
        let mut arrays: Vec<ArrayRef> = vec![
            Arc::new(UInt64Array::from_iter_values(chunk.iter().map(|r| r.row))),
            Arc::new(StringArray::from_iter_values(
                chunk.iter().map(|r| r.reason.as_str()),
            )),
            Arc::new(StringArray::from(
                chunk.iter().map(|r| r.rule.clone()).collect::<Vec<_>>(),
            )),
            Arc::new(BooleanArray::from(
                chunk.iter().map(|r| r.holds).collect::<Vec<_>>(),
            )),
        ];
        for i in 0..table.columns.len() {
            arrays.push(Arc::new(StringArray::from(
                chunk
                    .iter()
                    .map(|r| r.values.get(i).cloned().flatten())
                    .collect::<Vec<_>>(),
            )));
        }
        sink.write(&storage::batch(&schema, arrays)?)?;
    }
    sink.finish()
}

fn write_outputs(
    staged: &Staged,
    data_path: &Path,
    held_path: &Path,
) -> Outcome<(u64, u64, Vec<ValidRange>)> {
    let table = &staged.table;
    let held_back: BTreeSet<u64> = staged
        .held
        .iter()
        .filter(|h| h.holds && h.rule.is_some())
        .map(|h| h.row)
        .collect();
    let kept: Vec<&TypedRow> = staged
        .typed
        .values()
        // norn-guard: allow-perf-antipattern — O(log n) BTreeSet lookup
        .filter(|r| !held_back.contains(&r.row))
        .collect();
    let mut ranges = RangeMap::new();
    for row in &kept {
        for (idx, c) in table.columns.iter().enumerate() {
            if matches!(c.kind, ColumnKind::Timestamp | ColumnKind::Date)
                && let Some((k, t)) = row
                    .cells
                    .get(idx)
                    .and_then(|cell| cell.instant().zip(cell.as_str()))
            {
                let e = ranges
                    .entry(idx)
                    .or_insert_with(|| ((k, t.to_owned()), (k, t.to_owned())));
                if k < e.0.0 {
                    e.0 = (k, t.to_owned());
                }
                if k > e.1.0 {
                    e.1 = (k, t.to_owned());
                }
            }
        }
    }
    let data_schema = storage::storage_schema(
        vec![
            Field::new(":id", DataType::Utf8, true),
            Field::new(":v", DataType::UInt64, true),
            Field::new(":row", DataType::UInt64, true),
        ],
        table,
    );
    let mut data_sink = Sink::create(data_path, &data_schema)?;
    for chunk in kept.chunks(CHUNK_ROWS) {
        let mut arrays: Vec<ArrayRef> = vec![
            Arc::new(StringArray::from_iter_values(
                chunk.iter().map(|r| r.row.to_string()),
            )),
            Arc::new(UInt64Array::from(vec![1_u64; chunk.len()])),
            Arc::new(UInt64Array::from_iter_values(chunk.iter().map(|r| r.row))),
        ];
        storage::extend_table_arrays(&mut arrays, table, chunk, |r| &r.cells)?;
        data_sink.write(&storage::batch(&data_schema, arrays)?)?;
    }
    let (data_rows, held_rows) = (
        data_sink.finish()?,
        write_held_parquet(table, &staged.held, held_path)?,
    );
    let valid_time = table
        .columns
        .iter()
        .enumerate()
        .filter_map(|(i, c)| {
            ranges.get(&i).map(|((_, from), (_, to))| ValidRange {
                column: c.id.clone(),
                from: from.clone(),
                to: to.clone(),
            })
        })
        .collect();
    Ok((data_rows, held_rows, valid_time))
}

fn finish_or_residue(dir: &Path, req: &LandRequest, staged: &Staged) -> Outcome<LandResponse> {
    let mut resp = LandResponse {
        landing: req.landing.clone(),
        attempt: req.attempt.clone(),
        load: staged.load.clone(),
        data: None,
        held: None,
        valid_time: Vec::new(),
        findings: staged.counts.clone(),
        held_by_rules: staged.held_by_rules,
        residue_total: u64::try_from(staged.residue.len()).unwrap_or(u64::MAX),
        residue: Vec::new(),
        stored: None,
    };
    if !staged.residue.is_empty() {
        resp.residue = residue_page(staged, 0, req.residue_page)?;
        return Ok(resp);
    }
    let (data, held) = (dir.join("data.parquet"), dir.join("held.parquet"));
    let (data_rows, held_rows, valid_time) = write_outputs(staged, &data, &held)?;
    let seal_file = |p: &Path, rows: u64| -> Outcome<LandedFile> {
        catalog::seal(p)?;
        let (sha256, bytes) = sha256_file(p).map_err(|e| engine_error(e.to_string()))?;
        Ok(LandedFile {
            sha256,
            rows,
            bytes,
        })
    };
    resp.valid_time = valid_time;
    resp.data = Some(seal_file(&data, data_rows)?);
    resp.held = Some(seal_file(&held, held_rows)?);
    Ok(resp)
}

fn record_dataset(
    tenant: &mut Tenant,
    table: &TableSchema,
    load_id: &str,
    files: &Files,
    lineage: &str,
) -> Outcome<()> {
    let (files_json, schema_json) = (json_text(files)?, json_text(table)?);
    tenant.catalog.write(|tx| {
        catalog::set(tx, &format!("load:{}", table.name), load_id)?;
        catalog::set(tx, &format!("dataset:{}", table.name), &schema_json)?;
        catalog::set(tx, &format!("files:{}", table.name), &files_json)?;
        catalog::set(tx, &format!("lineage:{load_id}"), lineage)
    })
}

pub(super) fn load(
    engine: &Engine,
    tenant: &mut Tenant,
    req: &LoadRequest,
    file: &Path,
) -> Outcome<LoadResponse> {
    let (digest, bytes) =
        sha256_file(file).map_err(|e| refusal("bulk.unreadable", e.to_string()))?;
    if digest != req.file.sha256 {
        return Err(refusal(
            "bulk.digest_mismatch",
            "the file is not the recorded upload",
        ));
    }
    let dir = catalog::ScopedDir(catalog::create_private_temp_dir(&tenant.staging(), "load")?);
    let staged = stage(req, &[], file, bytes, engine.memory)?;
    let (data, held) = (dir.0.join("data.parquet"), dir.0.join("held.parquet"));
    let _w = write_outputs(&staged, &data, &held)?;
    let objects = tenant.objects();
    let ((data, data_sha256, _), (held, held_sha256, _)) = (
        catalog::install(&data, &objects)?,
        catalog::install(&held, &objects)?,
    );
    let files = Files {
        data,
        data_sha256,
        held,
        held_sha256,
    };
    record_dataset(
        tenant,
        &req.table,
        &req.load,
        &files,
        &format!("{} {}", req.file.sha256, req.file.uri),
    )?;
    Ok(staged.load)
}

pub(super) fn land(
    engine: &Engine,
    req: &LandRequest,
    fetch: impl FnOnce(std::fs::File) -> Outcome<()>,
) -> Outcome<LandResponse> {
    if !req.attempt.is_empty() {
        return Err(refusal(
            "analytics.invalid",
            "the engine names a landing's attempt; send none",
        ));
    }
    let (mut lease, source) = begin_attempt(engine, &req.load.tenant)?;
    fetch(source)?;
    let req = LandRequest {
        attempt: lease.token.clone(),
        ..req.clone()
    };
    let file = lease.dir.join("source");
    catalog::seal(&file)?;
    let (digest, bytes) =
        sha256_file(&file).map_err(|e| refusal("bulk.unreadable", e.to_string()))?;
    if digest != req.load.file.sha256 {
        return Err(refusal(
            "bulk.digest_mismatch",
            "the file is not the recorded upload",
        ));
    }
    let staged_res = stage(&req.load, &req.checks, &file, bytes, engine.memory);
    let _rm = std::fs::remove_file(&file);
    let staged = staged_res?;
    let mut after = 0_u64;
    for _ in 0..MAX_RESIDUE_PAGES {
        match residue_page(&staged, after, req.residue_page)?.last() {
            Some(last) => after = last.row,
            None => break,
        }
    }
    if !residue_page(&staged, after, 1)?.is_empty() {
        return Err(refusal(
            RESIDUE_EXCEEDED,
            format!("the landing leaves more residue than {MAX_RESIDUE_PAGES} pages"),
        ));
    }
    let answer = finish_or_residue(&lease.dir, &req, &staged)?;
    lease.landed = Some(Landed {
        request: contract(&req),
        answer: answer.clone(),
        staged: (!answer.residue.is_empty()).then_some(staged),
    });
    Ok(answer)
}

pub(super) fn settle(engine: &Engine, req: &SettleRequest) -> Outcome<LandResponse> {
    let land = &req.land;
    let (mut lease, landed) = lease_attempt(engine, land, Phase::Staged, None, Some(req.through))?;
    let mut staged = landed
        .staged
        .ok_or_else(|| refusal(STALE, "the landing attempt is not staged"))?;
    let by_rule: BTreeMap<&str, &RuleCheck> =
        land.checks.iter().map(|c| (c.rule.as_str(), c)).collect();
    let (mut seen, mut findings) = (BTreeSet::new(), Vec::new());
    for f in &req.findings {
        let Some(check) = by_rule
            .get(f.rule.as_str())
            .filter(|c| c.label == f.label && c.holds() == f.holds)
        else {
            return Err(refusal(
                "bulk.invalid_finding",
                "the finding does not match the landed rule's label and hold",
            ));
        };
        let ok = f.row <= req.through
            // norn-guard: allow-perf-antipattern — O(log n) BTreeSet lookup
            && staged.residue.get(&f.row).is_some_and(|(r, _)| r.contains(&f.rule));
        if !ok || !seen.insert((f.row, f.rule.clone())) {
            return Err(refusal(
                "bulk.invalid_finding",
                format!("row {} is not residue up to {}", f.row, req.through),
            ));
        }
        let typed = staged
            .typed
            .get(&f.row)
            .ok_or_else(|| engine_error("a residue row without its typed row"))?;
        findings.push(laws::finding(check, typed));
    }
    staged.record(&findings);
    staged.held.extend(findings);
    staged.residue = staged.residue.split_off(&req.through.saturating_add(1));
    let answer = finish_or_residue(&lease.dir, land, &staged)?;
    lease.landed = Some(Landed {
        request: contract(land),
        answer: answer.clone(),
        staged: (!answer.residue.is_empty()).then_some(staged),
    });
    Ok(answer)
}

pub(super) struct StoreAnswer {
    pub answer: LandResponse,
    recorded: Option<Box<RawValue>>,
}

pub(super) fn store(
    engine: &Engine,
    req: &StoreRequest,
    send: impl FnOnce(&Path, &Path) -> Outcome<()>,
) -> Outcome<StoreAnswer> {
    let land = &req.land;
    if req.landed.landing != land.landing || req.landed.attempt != land.attempt {
        return Err(refusal(STALE, "the answer is not this landing's"));
    }
    if req.landed.data.is_none() || req.landed.held.is_none() {
        return Err(refusal(
            "analytics.invalid",
            "the landing has residue to settle",
        ));
    }
    let (lease, landed) = match lease_attempt(engine, land, Phase::Written, Some(&req.landed), None)
    {
        Ok(leased) => leased,
        Err(unknown) if unknown.code == ATTEMPT_UNKNOWN => {
            return replayed(engine, req, false)?.ok_or(unknown);
        }
        Err(err) => return Err(err),
    };
    let (Some(data_sha), Some(held_sha)) = (
        landed.answer.data.as_ref().map(|f| f.sha256.clone()),
        landed.answer.held.as_ref().map(|f| f.sha256.clone()),
    ) else {
        return Err(engine_error("a written attempt names its files"));
    };
    let (data, held) = (
        lease.dir.join("data.parquet"),
        lease.dir.join("held.parquet"),
    );
    send(&data, &held)?;
    let table = &land.load.table;
    let cache = dataset_cache_id_for_format(table, &data_sha, &held_sha, ColumnarFormat::Parquet);
    let response = LandResponse {
        stored: Some(cache.clone()),
        ..landed.answer
    };
    engine.with(&land.load.tenant, |tenant| {
        catalog::verify_object(&data, &data_sha)?;
        catalog::verify_object(&held, &held_sha)?;
        let ((data_obj, _, _), (held_obj, _, _)) = (
            catalog::install(&data, &tenant.objects())?,
            catalog::install(&held, &tenant.objects())?,
        );
        let record = json_text(&KeptLanding {
            table: table.clone(),
            format: ColumnarFormat::Parquet,
            data: KeptFile {
                path: data_obj,
                sha256: data_sha.clone(),
                uri: req.data.uri.clone(),
            },
            held: KeptFile {
                path: held_obj,
                sha256: held_sha.clone(),
                uri: req.held.uri.clone(),
            },
        })?;
        let receipt = json_text(&StoreReceipt {
            version: STORE_RECEIPT_VERSION,
            request: &store_contract(req),
            response: &response,
        })?;
        tenant.catalog.write(|tx| {
            catalog::set(tx, &format!("landing:{cache}"), &record)?;
            catalog::set(tx, &format!("store:{}", land.attempt), &receipt)?;
            catalog::set(
                tx,
                &format!("lineage:{}", land.load.load),
                &format!("{} {}", land.load.file.sha256, land.load.file.uri),
            )
        })
    })?;
    drop(lease);
    Ok(StoreAnswer {
        answer: response,
        recorded: None,
    })
}

pub(super) fn store_json(
    engine: &Engine,
    body: &StoreBody,
    send: impl FnOnce(&Path, &Path) -> Outcome<()>,
) -> Outcome<Box<RawValue>> {
    let result = if body.is_legacy() {
        replayed(engine, body.request(), true)?
            .ok_or_else(|| refusal(ATTEMPT_UNKNOWN, "the legacy receipt does not exist"))?
    } else {
        store(engine, body.request(), send)?
    };
    result.recorded.map_or_else(
        || serde_json::value::to_raw_value(&result.answer).map_err(|e| engine_error(e.to_string())),
        Ok,
    )
}

fn replayed(engine: &Engine, req: &StoreRequest, legacy: bool) -> Outcome<Option<StoreAnswer>> {
    let land = &req.land;
    let Some(text) = engine.with(&land.load.tenant, |t| {
        Ok(t.catalog.meta(&format!("store:{}", land.attempt)))
    })?
    else {
        return Ok(None);
    };
    let dec = |e: serde_json::Error| engine_error(e.to_string());
    let receipt: RecordedStore = serde_json::from_str(&text).map_err(dec)?;
    let recorded: StoreRequest = match (receipt.version, legacy) {
        (None, _) => legacy_store_request(&receipt.request).map_err(dec)?,
        (Some(STORE_RECEIPT_VERSION), false) => {
            serde_json::from_str(receipt.request.get()).map_err(dec)?
        }
        (Some(STORE_RECEIPT_VERSION), true) => {
            return Err(refusal(STALE, "the store is another request's"));
        }
        (Some(_), _) => return Err(engine_error("unknown store receipt version")),
    };
    if recorded != store_contract(req) {
        return Err(refusal(STALE, "the store is another request's"));
    }
    let answer = match receipt.version {
        None => legacy_land_response(&receipt.response).map_err(dec)?,
        Some(_) => serde_json::from_str(receipt.response.get()).map_err(dec)?,
    };
    Ok(Some(StoreAnswer {
        answer,
        recorded: Some(receipt.response),
    }))
}

pub(super) fn open_files(
    tenant: &mut Tenant,
    table: &str,
    load: &str,
) -> Outcome<(TableSchema, Files)> {
    let cold = || {
        refusal(
            DATASET_COLD,
            "the dataset's files are not kept by this engine",
        )
    };
    if tenant.catalog.meta(&format!("load:{table}")).as_deref() != Some(load) {
        let kept: KeptLanding = serde_json::from_str(
            &tenant
                .catalog
                .meta(&format!("landing:{load}"))
                .ok_or_else(cold)?,
        )
        .map_err(|e| engine_error(e.to_string()))?;
        if kept.table.name != table
            || dataset_cache_id_for_format(
                &kept.table,
                &kept.data.sha256,
                &kept.held.sha256,
                kept.format,
            ) != load
        {
            return Err(refusal(STALE, "the kept landing is not this dataset"));
        }
        catalog::verify_object(&kept.data.path, &kept.data.sha256)?;
        catalog::verify_object(&kept.held.path, &kept.held.sha256)?;
        let lineage = format!("{} {}", kept.data.sha256, kept.data.uri);
        let files = Files {
            data: kept.data.path,
            data_sha256: kept.data.sha256,
            held: kept.held.path,
            held_sha256: kept.held.sha256,
        };
        record_dataset(tenant, &kept.table, load, &files, &lineage)?;
    }
    let schema = storage::schema_of(tenant, &format!("dataset:{table}"))?;
    let files: Files = serde_json::from_str(
        &tenant
            .catalog
            .meta(&format!("files:{table}"))
            .ok_or_else(cold)?,
    )
    .map_err(|e| engine_error(e.to_string()))?;
    tenant.verify(&files.data, &files.data_sha256)?;
    tenant.verify(&files.held, &files.held_sha256)?;
    Ok((schema, files))
}

pub(super) fn dataset(
    engine: &Engine,
    tenant: &mut Tenant,
    table: &str,
    load: &str,
) -> Outcome<Dataset> {
    let (schema, files) = open_files(tenant, table, load)?;
    let mut rows = Vec::new();
    for rec in engine.scan(tenant, &[files.data], None)? {
        let nums = TypedArray::from_array(storage::named(&rec, ":row")?.as_ref())
            .ok_or_else(|| engine_error("a data row without its number"))?;
        let cols = schema
            .columns
            .iter()
            .map(|c| storage::column_cells(&rec, c))
            .collect::<Outcome<Vec<_>>>()?;
        for at in 0..rec.num_rows() {
            rows.push(TypedRow {
                row: nums
                    .u64_value(at)
                    .ok_or_else(|| engine_error("a data row without its number"))?,
                cells: cols
                    .iter()
                    .map(|c| c.get(at).cloned().unwrap_or(Cell::Null))
                    .collect(),
            });
        }
    }
    rows.sort_by_key(|r| r.row);
    let mut held = BTreeSet::new();
    let pred = col(":holds").eq(lit(true)).and(col(":rule").is_not_null());
    for rec in engine.scan_cols(
        tenant,
        &[files.held],
        Some(pred),
        Some(vec![":row".to_owned()]),
    )? {
        if let Some(nums) = TypedArray::from_array(storage::named(&rec, ":row")?.as_ref()) {
            held.extend((0..rec.num_rows()).filter_map(|at| nums.u64_value(at)));
        }
    }
    Ok(Dataset {
        table: schema,
        rows,
        held,
    })
}

pub(super) fn lineage(
    engine: &Engine,
    tenant: &mut Tenant,
    req: &LineageRequest,
) -> Outcome<LineageResponse> {
    let (_schema, files) = open_files(tenant, &req.table, &req.load)?;
    let matched: usize = engine
        .scan_cols(
            tenant,
            &[files.data],
            Some(col(":row").eq(lit(req.row))),
            Some(vec![":row".to_owned()]),
        )?
        .iter()
        .map(RecordBatch::num_rows)
        .fold(0_usize, usize::saturating_add);
    let mut held = Vec::new();
    let cols = vec![
        ":reason".to_owned(),
        ":rule".to_owned(),
        ":holds".to_owned(),
    ];
    for rec in engine.scan_cols(
        tenant,
        &[files.held],
        Some(col(":row").eq(lit(req.row))),
        Some(cols),
    )? {
        let reasons = TypedArray::from_array(storage::named(&rec, ":reason")?.as_ref());
        let rules = TypedArray::from_array(storage::named(&rec, ":rule")?.as_ref());
        let holds = TypedArray::from_array(storage::named(&rec, ":holds")?.as_ref());
        for at in 0..rec.num_rows() {
            held.push((
                rules.and_then(|a| a.str_value(at)).map(str::to_owned),
                reasons
                    .and_then(|a| a.str_value(at))
                    .map_or_default(str::to_owned),
                holds.and_then(|a| a.bool_value(at)).unwrap_or(false),
            ));
        }
    }
    held.sort_by(|a, b| {
        (a.0.as_ref().map(String::as_bytes), a.1.as_bytes())
            .cmp(&(b.0.as_ref().map(String::as_bytes), b.1.as_bytes()))
    });
    let mut resp = LineageResponse {
        admitted: matched == 1,
        refused: None,
        findings: Vec::new(),
    };
    for (rule, reason, holds) in held {
        match rule {
            Some(rule) => resp.findings.push(RowFinding {
                row: req.row,
                rule,
                label: reason,
                holds,
            }),
            None => resp.refused = Some(reason),
        }
    }
    Ok(resp)
}
