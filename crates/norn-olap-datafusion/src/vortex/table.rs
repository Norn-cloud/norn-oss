//! Arrow `RecordBatch` encoding/decoding and `DataFusion` [`TableProvider`]
//! integration ([`VortexDatasetTable`]) for `VTXF` Vortex files.

use std::collections::BTreeMap;
use std::fs::File;
use std::future::Future;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;

use datafusion::arrow::array::{
    Array, ArrayRef, BooleanArray, Decimal128Array, Int32Array, Int64Array, LargeStringArray,
    StringArray, StringViewArray, UInt64Array,
};
use datafusion::arrow::datatypes::{DataType, Field, Schema, SchemaRef};
use datafusion::arrow::record_batch::RecordBatch;
use datafusion::catalog::Session;
use datafusion::common::runtime::SpawnedTask;
use datafusion::datasource::{TableProvider, TableType};
use datafusion::logical_expr::Expr;
use datafusion::physical_plan::ExecutionPlan;
use datafusion::prelude::SessionContext;
use transparency_sha2::{Digest as _, Sha256};

use super::range_scan::{self, ManifestObject, RangeScan};
use norn_cell::analytics::vortex_format::{
    VORTEX_FORMAT_VERSION, VortexColumnData, VortexColumnType, VortexError, VortexFieldMeta,
    VortexFooter, decode_vortex_container, encode_footer, encode_segment, header,
};
use norn_cell::analytics::{Column, ColumnKind, TableSchema, Value, hex};
use norn_cell::dataset_manifest::ManifestFile;

/// Summary returned after writing a `.vortex` file to disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VortexWriteSummary {
    /// Deterministic lowercase hex SHA-256 of the written `.vortex` bytes.
    pub sha256: String,
    /// Total admitted rows written across all segments.
    pub rows: u64,
    /// Total file size in bytes.
    pub bytes: u64,
    /// Parsed footer metadata describing columns, encodings, and byte ranges.
    pub footer: VortexFooter,
}

impl VortexWriteSummary {
    /// Build a [`ManifestFile`] pointing at `uri` with [`super::ColumnarFormat::Vortex`].
    #[must_use]
    pub fn to_manifest_file(&self, uri: impl Into<String>) -> ManifestFile {
        ManifestFile::vortex(uri.into(), self.sha256.clone(), self.rows, self.bytes)
    }
}

/// Convert a Norn [`TableSchema`] to its canonical Arrow [`SchemaRef`].
#[must_use]
pub fn table_schema_to_arrow(table: &TableSchema) -> SchemaRef {
    let fields: Vec<Field> = table.columns.iter().map(column_to_arrow_field).collect();
    Arc::new(Schema::new(fields))
}

fn column_to_arrow_field(column: &Column) -> Field {
    let data_type = match column.kind {
        ColumnKind::Integer => DataType::Decimal128(38, 0),
        ColumnKind::Decimal { scale } => {
            DataType::Decimal128(38, i8::try_from(scale).unwrap_or(37))
        }
        ColumnKind::Boolean => DataType::Boolean,
        ColumnKind::Text | ColumnKind::Timestamp | ColumnKind::Date | ColumnKind::Opaque => {
            DataType::Utf8
        }
    };
    Field::new(&column.id, data_type, column.nullable)
}

/// Build one Arrow [`RecordBatch`] from typed Norn analytical [`Value`] rows
/// conforming to `table`.
///
/// # Errors
/// Returns [`VortexError`] when a row value does not match its declared column
/// kind, violates non-nullability, or exceeds exact decimal bounds.
pub fn batches_from_table_rows(
    table: &TableSchema,
    rows: &[BTreeMap<String, Value>],
) -> Result<RecordBatch, VortexError> {
    let schema = table_schema_to_arrow(table);
    let mut arrays: Vec<ArrayRef> = Vec::with_capacity(table.columns.len());
    for column in &table.columns {
        arrays.push(build_column_array(column, rows)?);
    }
    RecordBatch::try_new(schema, arrays)
        .map_err(|err| VortexError::CorruptContainer(format!("failed to build RecordBatch: {err}")))
}

fn build_column_array(
    column: &Column,
    rows: &[BTreeMap<String, Value>],
) -> Result<ArrayRef, VortexError> {
    match column.kind {
        ColumnKind::Integer => build_decimal_array(column, 0, rows),
        ColumnKind::Decimal { scale } => build_decimal_array(column, scale, rows),
        ColumnKind::Boolean => {
            let mut vals = Vec::with_capacity(rows.len());
            for row in rows {
                match row.get(&column.id) {
                    None | Some(Value::Null) => {
                        check_nullable(column)?;
                        vals.push(None);
                    }
                    Some(Value::Bool(flag)) => vals.push(Some(*flag)),
                    Some(_) => {
                        return Err(VortexError::UnsupportedType(format!(
                            "column {} expects boolean",
                            column.id
                        )));
                    }
                }
            }
            Ok(Arc::new(BooleanArray::from(vals)))
        }
        ColumnKind::Text | ColumnKind::Timestamp | ColumnKind::Date | ColumnKind::Opaque => {
            let mut vals = Vec::with_capacity(rows.len());
            for row in rows {
                match row.get(&column.id) {
                    None | Some(Value::Null) => {
                        check_nullable(column)?;
                        vals.push(None);
                    }
                    Some(Value::Text(text) | Value::Instant { text, .. } | Value::Json(text)) => {
                        vals.push(Some(text.clone()));
                    }
                    Some(_) => {
                        return Err(VortexError::UnsupportedType(format!(
                            "column {} expects text/temporal/opaque value",
                            column.id
                        )));
                    }
                }
            }
            Ok(Arc::new(StringArray::from(vals)))
        }
    }
}

fn check_nullable(column: &Column) -> Result<(), VortexError> {
    if column.nullable {
        Ok(())
    } else {
        Err(VortexError::CorruptContainer(format!(
            "non-nullable column {} received null value",
            column.id
        )))
    }
}

fn build_decimal_array(
    column: &Column,
    scale: u32,
    rows: &[BTreeMap<String, Value>],
) -> Result<ArrayRef, VortexError> {
    let mut vals = Vec::with_capacity(rows.len());
    for row in rows {
        match row.get(&column.id) {
            None | Some(Value::Null) => {
                check_nullable(column)?;
                vals.push(None);
            }
            Some(Value::Number(text)) => {
                vals.push(Some(parse_scaled_i128(text, scale)?));
            }
            Some(_) => {
                return Err(VortexError::UnsupportedType(format!(
                    "column {} expects exact decimal number",
                    column.id
                )));
            }
        }
    }
    let scale_i8 = i8::try_from(scale)
        .map_err(|_err| VortexError::UnsupportedType(format!("scale {scale} exceeds i8")))?;
    let array = Decimal128Array::from(vals)
        .with_precision_and_scale(38, scale_i8)
        .map_err(|err| VortexError::UnsupportedType(err.to_string()))?;
    Ok(Arc::new(array))
}

fn parse_scaled_i128(raw: &str, scale: u32) -> Result<i128, VortexError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(VortexError::CorruptContainer(
            "empty decimal literal".to_owned(),
        ));
    }
    let (negative, unsigned) = match trimmed.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, trimmed.strip_prefix('+').unwrap_or(trimmed)),
    };
    let (int_part, frac_part) = match unsigned.split_once('.') {
        Some((i, f)) => (i, f),
        None => (unsigned, ""),
    };
    if int_part.is_empty() && frac_part.is_empty() {
        return Err(VortexError::CorruptContainer(format!(
            "invalid decimal literal: {raw}"
        )));
    }
    let trimmed_frac = frac_part.trim_end_matches('0');
    let scale_usize = usize::try_from(scale)
        .map_err(|_err| VortexError::UnsupportedType("decimal scale overflow".to_owned()))?;
    if trimmed_frac.len() > scale_usize {
        return Err(VortexError::CorruptContainer(format!(
            "decimal {raw} exceeds declared scale {scale}"
        )));
    }
    let mut digits = String::with_capacity(int_part.len().saturating_add(scale_usize));
    digits.push_str(int_part);
    digits.push_str(trimmed_frac);
    let pad = scale_usize.saturating_sub(trimmed_frac.len());
    for _ in 0..pad {
        digits.push('0');
    }
    if !digits.bytes().all(|b| b.is_ascii_digit()) {
        return Err(VortexError::CorruptContainer(format!(
            "non-digit character in decimal literal: {raw}"
        )));
    }
    let magnitude = if digits.is_empty() {
        0_i128
    } else {
        digits.parse::<i128>().map_err(|err| {
            VortexError::CorruptContainer(format!("decimal overflow for {raw}: {err}"))
        })?
    };
    if negative {
        magnitude
            .checked_neg()
            .ok_or_else(|| VortexError::CorruptContainer(format!("decimal neg overflow: {raw}")))
    } else {
        Ok(magnitude)
    }
}

/// Write Arrow `batches` into a deterministic `.vortex` (`VTXF`) file at `path`.
///
/// # Errors
/// Returns [`VortexError`] when schemas disagree, an unsupported Arrow type is
/// encountered, or writing/syncing to disk fails.
pub fn write_vortex_batches(
    path: &Path,
    table: &TableSchema,
    batches: &[RecordBatch],
) -> Result<VortexWriteSummary, VortexError> {
    let schema = batches
        .first()
        .map_or_else(|| table_schema_to_arrow(table), RecordBatch::schema);
    let file = File::create(path)
        .map_err(|err| VortexError::Io(format!("create {}: {err}", path.display())))?;
    let mut writer = VortexWriter::new(file, table, &schema)?;
    for batch in batches {
        writer.write(batch)?;
    }
    writer.finish_with_summary()
}

pub(crate) struct VortexWriter {
    file: File,
    hasher: Sha256,
    footer: VortexFooter,
    offset: u64,
    chunks: usize,
}

impl VortexWriter {
    pub(crate) fn new(
        mut file: File,
        table: &TableSchema,
        schema: &Schema,
    ) -> Result<Self, VortexError> {
        let header = header();
        file.write_all(&header)
            .map_err(|err| VortexError::Io(err.to_string()))?;
        let mut hasher = Sha256::new();
        hasher.update(&header);
        Ok(Self {
            file,
            hasher,
            offset: u64::try_from(header.len()).unwrap_or(u64::MAX),
            chunks: 0,
            footer: VortexFooter {
                format_version: VORTEX_FORMAT_VERSION,
                table_name: table.name.clone(),
                table_pin: table.pin.clone(),
                row_count: 0,
                fields: arrow_schema_to_vortex_fields(schema)?,
                segments: Vec::new(),
            },
        })
    }

    /// Write one segment, bounding the metadata accumulated for the footer.
    pub(crate) fn write(&mut self, batch: &RecordBatch) -> Result<(), VortexError> {
        let schema = batch.schema();
        if arrow_schema_to_vortex_fields(&schema)? != self.footer.fields {
            return Err(VortexError::CorruptContainer(
                "batch differs from the Vortex schema".to_owned(),
            ));
        }
        let mut bytes = Vec::new();
        let data = batch_to_vortex_segment(batch)?;
        let segment = encode_segment(&self.footer.fields, &data, self.offset, &mut bytes)?;
        let next_chunks = self.chunks.saturating_add(segment.chunks.len());
        if next_chunks.saturating_mul(64)
            > norn_cell::analytics::vortex_format::MAX_VORTEX_FOOTER_BYTES
        {
            return Err(VortexError::CorruptContainer(
                "Vortex segment index is too large".to_owned(),
            ));
        }
        let chunk_bytes = u64::try_from(bytes.len())
            .map_err(|_err| VortexError::CorruptContainer("segment size overflow".to_owned()))?;
        let next_offset = self
            .offset
            .checked_add(chunk_bytes)
            .ok_or_else(|| VortexError::CorruptContainer("file offset overflow".to_owned()))?;
        let next_rows = self
            .footer
            .row_count
            .checked_add(segment.row_count)
            .ok_or_else(|| VortexError::CorruptContainer("total row count overflow".to_owned()))?;
        self.file
            .write_all(&bytes)
            .map_err(|err| VortexError::Io(err.to_string()))?;
        self.hasher.update(&bytes);
        self.chunks = next_chunks;
        self.offset = next_offset;
        self.footer.row_count = next_rows;
        self.footer.segments.push(segment);
        Ok(())
    }

    pub(crate) fn finish(self) -> Result<VortexFooter, VortexError> {
        self.finish_with_summary().map(|summary| summary.footer)
    }

    fn finish_with_summary(mut self) -> Result<VortexWriteSummary, VortexError> {
        let footer_bytes = encode_footer(&self.footer)?;
        let footer_len = u64::try_from(footer_bytes.len())
            .map_err(|_err| VortexError::CorruptContainer("footer length overflow".to_owned()))?;
        let total_bytes = self
            .offset
            .checked_add(footer_len)
            .ok_or_else(|| VortexError::CorruptContainer("file size overflow".to_owned()))?;
        self.file
            .write_all(&footer_bytes)
            .and_then(|()| self.file.sync_all())
            .map_err(|err| VortexError::Io(err.to_string()))?;
        self.hasher.update(&footer_bytes);
        let sha256 = hex(&self.hasher.finalize());
        Ok(VortexWriteSummary {
            sha256,
            rows: self.footer.row_count,
            bytes: total_bytes,
            footer: self.footer,
        })
    }
}

/// Read a `.vortex` (`VTXF`) file into Arrow [`RecordBatch`]es, optionally
/// verifying `expected_sha256` and applying column `projection` pushdown.
///
/// # Errors
/// Returns [`VortexError`] when the file cannot be read, fails digest
/// verification, or contains invalid `VTXF` data.
pub fn read_vortex_batches(
    path: &Path,
    expected_sha256: Option<&str>,
    projection: Option<&[usize]>,
) -> Result<(SchemaRef, Vec<RecordBatch>, VortexFooter), VortexError> {
    let bytes = std::fs::read(path)
        .map_err(|err| VortexError::Io(format!("read {}: {err}", path.display())))?;
    let (footer, segments) = decode_vortex_container(&bytes, expected_sha256, projection)?;
    let selected: Vec<usize> = match projection {
        Some(indices) => indices.to_vec(),
        None => (0..footer.fields.len()).collect(),
    };
    let projected_fields: Vec<Field> = selected
        .iter()
        .map(|&idx| {
            footer
                .fields
                .get(idx)
                .map(vortex_field_to_arrow)
                .ok_or_else(|| VortexError::CorruptContainer("missing projected field".to_owned()))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let schema = Arc::new(Schema::new(projected_fields));
    let mut batches = Vec::with_capacity(segments.len());
    for segment in segments {
        let arrays = segment
            .into_iter()
            .map(vortex_column_to_arrow)
            .collect::<Result<Vec<_>, _>>()?;
        let batch = RecordBatch::try_new(Arc::clone(&schema), arrays)
            .map_err(|err| VortexError::CorruptContainer(format!("arrow batch decode: {err}")))?;
        batches.push(batch);
    }
    Ok((schema, batches, footer))
}

#[allow(
    clippy::wildcard_enum_match_arm,
    reason = "Arrow DataType has 30+ variants; only Norn's columnar storage types are supported"
)]
fn arrow_schema_to_vortex_fields(schema: &Schema) -> Result<Vec<VortexFieldMeta>, VortexError> {
    schema
        .fields()
        .iter()
        .map(|field| {
            let column_type = match field.data_type() {
                DataType::Utf8 | DataType::LargeUtf8 | DataType::Utf8View => VortexColumnType::Utf8,
                DataType::Decimal128(precision, scale) => VortexColumnType::Decimal128 {
                    precision: *precision,
                    scale: *scale,
                },
                DataType::Boolean => VortexColumnType::Boolean,
                DataType::Int64 => VortexColumnType::Int64,
                DataType::UInt64 => VortexColumnType::UInt64,
                DataType::Int32 => VortexColumnType::Int32,
                other => {
                    return Err(VortexError::UnsupportedType(format!(
                        "column {} has unsupported Arrow type {other:?}",
                        field.name()
                    )));
                }
            };
            Ok(VortexFieldMeta {
                name: field.name().clone(),
                column_type,
                nullable: field.is_nullable(),
            })
        })
        .collect()
}

fn vortex_field_to_arrow(field: &VortexFieldMeta) -> Field {
    let data_type = match field.column_type {
        VortexColumnType::Utf8 => DataType::Utf8,
        VortexColumnType::Decimal128 { precision, scale } => DataType::Decimal128(precision, scale),
        VortexColumnType::Boolean => DataType::Boolean,
        VortexColumnType::Int64 => DataType::Int64,
        VortexColumnType::UInt64 => DataType::UInt64,
        VortexColumnType::Int32 => DataType::Int32,
    };
    Field::new(&field.name, data_type, field.nullable)
}

fn batch_to_vortex_segment(batch: &RecordBatch) -> Result<Vec<VortexColumnData>, VortexError> {
    let schema = batch.schema();
    let mut columns = Vec::with_capacity(batch.num_columns());
    for (idx, array) in batch.columns().iter().enumerate() {
        let field = schema
            .fields()
            .get(idx)
            .ok_or_else(|| VortexError::CorruptContainer("missing batch field".to_owned()))?;
        columns.push(arrow_array_to_vortex(array.as_ref(), field.name())?);
    }
    Ok(columns)
}

fn arrow_array_to_vortex(array: &dyn Array, name: &str) -> Result<VortexColumnData, VortexError> {
    let len = array.len();
    let any = array.as_any();
    if let Some(arr) = any.downcast_ref::<StringArray>() {
        return Ok(VortexColumnData::Utf8(
            (0..len)
                .map(|i| (!arr.is_null(i)).then(|| arr.value(i).to_owned()))
                .collect(),
        ));
    }
    if let Some(arr) = any.downcast_ref::<LargeStringArray>() {
        return Ok(VortexColumnData::Utf8(
            (0..len)
                .map(|i| (!arr.is_null(i)).then(|| arr.value(i).to_owned()))
                .collect(),
        ));
    }
    if let Some(arr) = any.downcast_ref::<StringViewArray>() {
        return Ok(VortexColumnData::Utf8(
            (0..len)
                .map(|i| (!arr.is_null(i)).then(|| arr.value(i).to_owned()))
                .collect(),
        ));
    }
    if let Some(arr) = any.downcast_ref::<Decimal128Array>() {
        return Ok(VortexColumnData::Decimal128 {
            precision: arr.precision(),
            scale: arr.scale(),
            values: (0..len)
                .map(|i| (!arr.is_null(i)).then(|| arr.value(i)))
                .collect(),
        });
    }
    if let Some(arr) = any.downcast_ref::<BooleanArray>() {
        return Ok(VortexColumnData::Boolean(
            (0..len)
                .map(|i| (!arr.is_null(i)).then(|| arr.value(i)))
                .collect(),
        ));
    }
    if let Some(arr) = any.downcast_ref::<Int64Array>() {
        return Ok(VortexColumnData::Int64(
            (0..len)
                .map(|i| (!arr.is_null(i)).then(|| arr.value(i)))
                .collect(),
        ));
    }
    if let Some(arr) = any.downcast_ref::<UInt64Array>() {
        return Ok(VortexColumnData::UInt64(
            (0..len)
                .map(|i| (!arr.is_null(i)).then(|| arr.value(i)))
                .collect(),
        ));
    }
    if let Some(arr) = any.downcast_ref::<Int32Array>() {
        return Ok(VortexColumnData::Int32(
            (0..len)
                .map(|i| (!arr.is_null(i)).then(|| arr.value(i)))
                .collect(),
        ));
    }
    Err(VortexError::UnsupportedType(format!(
        "column {name} has unsupported Arrow type {:?}",
        array.data_type()
    )))
}

pub(super) fn vortex_column_to_arrow(col: VortexColumnData) -> Result<ArrayRef, VortexError> {
    let array: ArrayRef = match col {
        VortexColumnData::Utf8(values) => Arc::new(StringArray::from(values)),
        VortexColumnData::Decimal128 {
            precision,
            scale,
            values,
        } => {
            let array = Decimal128Array::from(values)
                .with_precision_and_scale(precision, scale)
                .map_err(|error| VortexError::CorruptContainer(error.to_string()))?;
            Arc::new(array)
        }
        VortexColumnData::Boolean(values) => Arc::new(BooleanArray::from(values)),
        VortexColumnData::Int64(values) => Arc::new(Int64Array::from(values)),
        VortexColumnData::UInt64(values) => Arc::new(UInt64Array::from(values)),
        VortexColumnData::Int32(values) => Arc::new(Int32Array::from(values)),
    };
    Ok(array)
}

/// A `DataFusion` [`TableProvider`] backed by one or more verified `.vortex`
/// (`VTXF`) landed dataset files with per-column projection pushdown.
#[derive(Debug, Clone)]
pub struct VortexDatasetTable {
    files: Vec<Arc<ManifestObject>>,
    schema: SchemaRef,
    footer: Arc<VortexFooter>,
    scan_bytes: usize,
}

impl VortexDatasetTable {
    /// Open a single `.vortex` file, verifying its `VTXF` footer and optional
    /// SHA-256 content digest.
    ///
    /// # Errors
    /// Returns [`VortexError`] when reading, digest verification, or footer
    /// validation fails.
    pub fn open(
        path: impl Into<PathBuf>,
        expected_sha256: Option<String>,
    ) -> Result<Self, VortexError> {
        Self::open_files(vec![(path.into(), expected_sha256)])
    }

    /// Open multiple `.vortex` files sharing an identical schema.
    ///
    /// # Errors
    /// Returns [`VortexError`] when the file list is empty, any file fails
    /// verification, or schemas disagree across files.
    pub fn open_files(files: Vec<(PathBuf, Option<String>)>) -> Result<Self, VortexError> {
        Self::open_with_budget(files, 512 << 20)
    }

    pub(crate) fn open_with_budget(
        files: Vec<(PathBuf, Option<String>)>,
        scan_bytes: usize,
    ) -> Result<Self, VortexError> {
        let mut objects = Vec::with_capacity(files.len());
        for (path, digest) in files {
            if let Some(expected) = &digest {
                range_scan::verify(&path, expected)?;
            }
            let footer = range_scan::open_footer(&path)?;
            objects.push(Arc::new(ManifestObject {
                path,
                digest,
                footer,
            }));
        }
        let footer = Arc::clone(
            &objects
                .first()
                .ok_or_else(|| {
                    VortexError::CorruptContainer(
                        "Vortex scan requires at least one file".to_owned(),
                    )
                })?
                .footer,
        );
        if objects.iter().any(|object| {
            object.footer.fields != footer.fields
                || object.footer.table_name != footer.table_name
                || object.footer.table_pin != footer.table_pin
        }) {
            return Err(VortexError::CorruptContainer(
                "Vortex schema or table pin differs across files".to_owned(),
            ));
        }
        let arrow_fields: Vec<Field> = footer.fields.iter().map(vortex_field_to_arrow).collect();
        let schema = Arc::new(Schema::new(arrow_fields));
        Ok(Self {
            files: objects,
            schema,
            footer,
            scan_bytes,
        })
    }

    /// Parsed footer of the primary `.vortex` file.
    #[must_use]
    pub fn footer(&self) -> &VortexFooter {
        &self.footer
    }
}

impl TableProvider for VortexDatasetTable {
    fn schema(&self) -> SchemaRef {
        Arc::clone(&self.schema)
    }

    fn table_type(&self) -> TableType {
        TableType::Base
    }

    fn scan<'life0, 'life1, 'life2, 'life3, 'async_trait>(
        &'life0 self,
        state: &'life1 dyn Session,
        projection: Option<&'life2 Vec<usize>>,
        _filters: &'life3 [Expr],
        _limit: Option<usize>,
    ) -> Pin<
        Box<
            dyn Future<Output = datafusion::error::Result<Arc<dyn ExecutionPlan>>>
                + Send
                + 'async_trait,
        >,
    >
    where
        'life0: 'async_trait,
        'life1: 'async_trait,
        'life2: 'async_trait,
        'life3: 'async_trait,
        Self: 'async_trait,
    {
        Box::pin(async move {
            let to_verify: Vec<(PathBuf, String)> = self
                .files
                .iter()
                .filter_map(|object| {
                    object
                        .digest
                        .as_ref()
                        .map(|digest| (object.path.clone(), digest.clone()))
                })
                .collect();
            if !to_verify.is_empty() {
                SpawnedTask::spawn_blocking(move || {
                    for (path, digest) in &to_verify {
                        range_scan::verify(path, digest)?;
                    }
                    Ok::<(), VortexError>(())
                })
                .await
                .map_err(|err| datafusion::error::DataFusionError::Execution(err.to_string()))?
                .map_err(|err| datafusion::error::DataFusionError::Execution(err.to_string()))?;
            }
            let projection = projection
                .cloned()
                .unwrap_or_else(|| (0..self.schema.fields().len()).collect());
            let schema = Arc::new(self.schema.project(&projection)?);
            let workers = state.config_options().execution.target_partitions;
            Ok(RangeScan::plan(
                &self.files,
                schema,
                projection,
                workers,
                self.scan_bytes,
            ))
        })
    }
}

/// Register a verified `.vortex` dataset file into a `DataFusion`
/// [`SessionContext`] under `table_name`.
///
/// # Errors
/// Returns [`VortexError`] when opening, verifying, or registering the table fails.
pub fn register_vortex_dataset(
    ctx: &SessionContext,
    table_name: &str,
    path: &Path,
    expected_sha256: Option<&str>,
) -> Result<Arc<VortexDatasetTable>, VortexError> {
    let table = Arc::new(VortexDatasetTable::open(
        path,
        expected_sha256.map(ToOwned::to_owned),
    )?);
    let cloned = Arc::clone(&table);
    let provider: Arc<dyn TableProvider> = cloned;
    let _previous = ctx
        .register_table(table_name, provider)
        .map_err(|err| VortexError::Io(format!("register Vortex table {table_name}: {err}")))?;
    Ok(table)
}
