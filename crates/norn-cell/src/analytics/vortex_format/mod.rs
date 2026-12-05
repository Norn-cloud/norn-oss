//! Vortex columnar container format (`VTXF`) and [`ColumnarFormat`] selection
//! under Norn's governed [`crate::dataset_manifest::DatasetManifest`].
//!
//! Container framing and metadata types are target-independent (including
//! `wasm32-unknown-unknown`). `DataFusion` `TableProvider` integration lives in
//! the `table` module under `feature = "datafusion"` on non-WASM targets.

mod codec;
#[cfg(all(feature = "datafusion", not(target_arch = "wasm32")))]
pub mod table;

use std::fmt;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use super::{TableSchema, dataset_cache_id, hex_digest};

#[cfg(all(feature = "datafusion", not(target_arch = "wasm32")))]
pub use table::{
    VortexDatasetTable, VortexWriteSummary, batches_from_table_rows, read_vortex_batches,
    register_vortex_dataset, table_schema_to_arrow, write_vortex_batches,
};

/// Leading and trailing 4-byte Vortex file magic (`VTXF`).
pub const VORTEX_MAGIC: [u8; 4] = *b"VTXF";
/// Current Vortex container framing version.
pub const VORTEX_FORMAT_VERSION: u16 = 1;
/// Size in bytes of the fixed leading file header (`VTXF` + version + flags).
pub const VORTEX_HEADER_BYTES: usize = 8;
/// Size in bytes of the fixed trailing footer trailer (`footer_len:u32` + `VTXF`).
pub const VORTEX_TRAILER_BYTES: usize = 8;
/// Maximum allowed footer size (16 MiB) to fail closed on corrupt files.
pub const MAX_VORTEX_FOOTER_BYTES: usize = 16 * 1024 * 1024;

/// Columnar file format of a landed dataset file under [`crate::dataset_manifest::DatasetManifest`].
#[derive(
    Debug, Default, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum ColumnarFormat {
    /// Apache Parquet (default; omitted from canonical manifest JSON so
    /// existing Parquet manifests remain byte-identical).
    #[default]
    Parquet,
    /// Vortex columnar format (`VTXF` magic/footer framing).
    Vortex,
}

impl ColumnarFormat {
    /// Returns `true` when this format is the default [`Self::Parquet`].
    #[must_use]
    #[allow(
        clippy::trivially_copy_pass_by_ref,
        reason = "serde skip_serializing_if passes a reference"
    )]
    pub const fn is_parquet(&self) -> bool {
        matches!(self, Self::Parquet)
    }

    /// Canonical lowercase format name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Parquet => "parquet",
            Self::Vortex => "vortex",
        }
    }

    /// Canonical file extension without leading dot.
    #[must_use]
    pub const fn file_extension(self) -> &'static str {
        self.as_str()
    }

    /// Uppercase format label used in Apache Iceberg v2 data-file entries.
    #[must_use]
    pub const fn iceberg_file_format(self) -> &'static str {
        match self {
            Self::Parquet => "PARQUET",
            Self::Vortex => "VORTEX",
        }
    }

    /// Parse a case-insensitive Iceberg or manifest format identifier.
    ///
    /// # Errors
    /// Returns [`VortexError::UnsupportedFormat`] for unknown format names.
    pub fn parse_format(name: &str) -> Result<Self, VortexError> {
        if name.eq_ignore_ascii_case("parquet") {
            Ok(Self::Parquet)
        } else if name.eq_ignore_ascii_case("vortex") {
            Ok(Self::Vortex)
        } else {
            Err(VortexError::UnsupportedFormat(name.to_owned()))
        }
    }
}

impl fmt::Display for ColumnarFormat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Format-aware dataset cache identity.
///
/// For [`ColumnarFormat::Parquet`], this returns the exact byte-identical
/// result of [`dataset_cache_id`]. For non-Parquet formats such as
/// [`ColumnarFormat::Vortex`], the format name is hashed into the cache ID so
/// Parquet and Vortex cache entries never collide.
#[must_use]
pub fn dataset_cache_id_for_format(
    table: &TableSchema,
    data_sha256: &str,
    held_sha256: &str,
    format: ColumnarFormat,
) -> String {
    match format {
        ColumnarFormat::Parquet => dataset_cache_id(table, data_sha256, held_sha256),
        ColumnarFormat::Vortex => format!(
            "l{}",
            hex_digest(
                format!(
                    "{}\n{}\n{data_sha256}\n{held_sha256}\n{}",
                    table.name,
                    table.pin,
                    format.as_str()
                )
                .as_bytes()
            )
        ),
    }
}

/// Errors produced while encoding, decoding, or verifying Vortex columnar files.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum VortexError {
    /// Missing or invalid `VTXF` magic bytes.
    #[error("invalid Vortex file magic: {0}")]
    InvalidMagic(String),
    /// Unsupported container format version.
    #[error("unsupported Vortex format version: {0}")]
    UnsupportedVersion(u16),
    /// Unsupported columnar format identifier.
    #[error("unsupported columnar format: {0}")]
    UnsupportedFormat(String),
    /// SHA-256 content digest mismatch (fail-closed integrity check).
    #[error("Vortex file SHA-256 mismatch: expected {expected}, actual {actual}")]
    DigestMismatch {
        /// Expected hex SHA-256 digest.
        expected: String,
        /// Actual computed hex SHA-256 digest.
        actual: String,
    },
    /// Truncated or malformed binary framing or footer.
    #[error("corrupt Vortex container: {0}")]
    CorruptContainer(String),
    /// Unsupported Arrow or schema type.
    #[error("unsupported Vortex column type: {0}")]
    UnsupportedType(String),
    /// Host I/O or execution error.
    #[error("Vortex I/O error: {0}")]
    Io(String),
}

/// Column compression encoding selected for a Vortex column chunk.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VortexEncoding {
    /// Raw typed little-endian values.
    Plain,
    /// Run-length encoding of consecutive equal non-null values.
    Rle,
    /// Dictionary encoding with minimal-width bit-packed codes.
    Dictionary,
    /// Frame-of-reference base + bit-packed unsigned deltas.
    BitPacked,
}

/// Typed columnar primitive stored inside a Vortex segment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum VortexColumnType {
    /// UTF-8 text.
    Utf8,
    /// Exact 128-bit decimal with declared precision and scale.
    Decimal128 {
        /// Total decimal digits (1..=38).
        precision: u8,
        /// Fractional digits.
        scale: i8,
    },
    /// Boolean flag.
    Boolean,
    /// Signed 64-bit integer.
    Int64,
    /// Unsigned 64-bit integer.
    UInt64,
    /// Signed 32-bit integer.
    Int32,
}

/// Schema field metadata stored in [`VortexFooter`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct VortexFieldMeta {
    /// Column name.
    pub name: String,
    /// Physical Vortex column type.
    pub column_type: VortexColumnType,
    /// Whether nulls are permitted.
    pub nullable: bool,
}

/// Byte-range and encoding metadata for one column chunk within a segment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct VortexChunkMeta {
    /// Zero-based index into [`VortexFooter::fields`].
    pub column_index: usize,
    /// Compression encoding used for this chunk's non-null values.
    pub encoding: VortexEncoding,
    /// Number of null entries in this chunk.
    pub null_count: u64,
    /// Byte offset from the start of the `.vortex` file.
    pub offset: u64,
    /// Byte length of the encoded chunk payload.
    pub length: u64,
}

/// Metadata for one row-group segment inside a `.vortex` file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct VortexSegmentMeta {
    /// Number of rows in this segment.
    pub row_count: u64,
    /// Column chunks in schema field order.
    pub chunks: Vec<VortexChunkMeta>,
}

/// Footer metadata persisted at the tail of every `.vortex` file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct VortexFooter {
    /// Container format version ([`VORTEX_FORMAT_VERSION`]).
    pub format_version: u16,
    /// Governed Norn object type / table name.
    pub table_name: String,
    /// Content pin of the Norn [`TableSchema`].
    pub table_pin: String,
    /// Total rows across all segments.
    pub row_count: u64,
    /// Ordered physical columns.
    pub fields: Vec<VortexFieldMeta>,
    /// Row-group segments with per-column byte offsets for projection pushdown.
    pub segments: Vec<VortexSegmentMeta>,
}

/// Typed in-memory column values for portable `VTXF` encoding and decoding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VortexColumnData {
    /// UTF-8 strings.
    Utf8(Vec<Option<String>>),
    /// 128-bit scaled decimals.
    Decimal128 {
        /// Decimal precision.
        precision: u8,
        /// Decimal scale.
        scale: i8,
        /// Unscaled 128-bit values.
        values: Vec<Option<i128>>,
    },
    /// Booleans.
    Boolean(Vec<Option<bool>>),
    /// Signed 64-bit integers.
    Int64(Vec<Option<i64>>),
    /// Unsigned 64-bit integers.
    UInt64(Vec<Option<u64>>),
    /// Signed 32-bit integers.
    Int32(Vec<Option<i32>>),
}

impl VortexColumnData {
    /// Number of logical rows in this column.
    #[must_use]
    pub fn len(&self) -> usize {
        match self {
            Self::Utf8(values) => values.len(),
            Self::Decimal128 { values, .. } => values.len(),
            Self::Boolean(values) => values.len(),
            Self::Int64(values) => values.len(),
            Self::UInt64(values) => values.len(),
            Self::Int32(values) => values.len(),
        }
    }

    /// Returns `true` when the column contains zero rows.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Physical type descriptor for this column.
    #[must_use]
    pub const fn column_type(&self) -> VortexColumnType {
        match self {
            Self::Utf8(_) => VortexColumnType::Utf8,
            Self::Decimal128 {
                precision, scale, ..
            } => VortexColumnType::Decimal128 {
                precision: *precision,
                scale: *scale,
            },
            Self::Boolean(_) => VortexColumnType::Boolean,
            Self::Int64(_) => VortexColumnType::Int64,
            Self::UInt64(_) => VortexColumnType::UInt64,
            Self::Int32(_) => VortexColumnType::Int32,
        }
    }
}

/// Verify `bytes` against leading/trailing `VTXF` magic and parse its [`VortexFooter`].
///
/// # Errors
/// Returns [`VortexError`] when magic bytes, version, bounds, or JSON footer are invalid.
pub fn parse_vortex_footer(bytes: &[u8]) -> Result<VortexFooter, VortexError> {
    let min_len = VORTEX_HEADER_BYTES
        .checked_add(VORTEX_TRAILER_BYTES)
        .ok_or_else(|| VortexError::CorruptContainer("length overflow".to_owned()))?;
    if bytes.len() < min_len {
        return Err(VortexError::InvalidMagic(
            "file shorter than VTXF header and trailer".to_owned(),
        ));
    }
    if bytes.get(0..4) != Some(VORTEX_MAGIC.as_slice()) {
        return Err(VortexError::InvalidMagic(
            "leading magic bytes are not VTXF".to_owned(),
        ));
    }
    let version_bytes: [u8; 2] = bytes
        .get(4..6)
        .and_then(|slice| slice.try_into().ok())
        .ok_or_else(|| VortexError::CorruptContainer("missing version header".to_owned()))?;
    let version = u16::from_le_bytes(version_bytes);
    if version != VORTEX_FORMAT_VERSION {
        return Err(VortexError::UnsupportedVersion(version));
    }
    let trailer_start = bytes
        .len()
        .checked_sub(VORTEX_TRAILER_BYTES)
        .ok_or_else(|| VortexError::CorruptContainer("trailer underflow".to_owned()))?;
    let footer_len_end = trailer_start
        .checked_add(4)
        .ok_or_else(|| VortexError::CorruptContainer("trailer overflow".to_owned()))?;
    if bytes.get(footer_len_end..bytes.len()) != Some(VORTEX_MAGIC.as_slice()) {
        return Err(VortexError::InvalidMagic(
            "trailing magic bytes are not VTXF".to_owned(),
        ));
    }
    let footer_len_bytes: [u8; 4] = bytes
        .get(trailer_start..footer_len_end)
        .and_then(|slice| slice.try_into().ok())
        .ok_or_else(|| VortexError::CorruptContainer("missing footer length".to_owned()))?;
    let footer_len = usize::try_from(u32::from_le_bytes(footer_len_bytes))
        .map_err(|_overflow| VortexError::CorruptContainer("footer length overflow".to_owned()))?;
    if footer_len > MAX_VORTEX_FOOTER_BYTES {
        return Err(VortexError::CorruptContainer(
            "footer exceeds maximum allowed size".to_owned(),
        ));
    }
    let footer_start = trailer_start.checked_sub(footer_len).ok_or_else(|| {
        VortexError::CorruptContainer("footer length exceeds file size".to_owned())
    })?;
    if footer_start < VORTEX_HEADER_BYTES {
        return Err(VortexError::CorruptContainer(
            "footer overlaps leading header".to_owned(),
        ));
    }
    let footer_slice = bytes
        .get(footer_start..trailer_start)
        .ok_or_else(|| VortexError::CorruptContainer("footer slice out of bounds".to_owned()))?;
    let footer: VortexFooter = serde_json::from_slice(footer_slice)
        .map_err(|err| VortexError::CorruptContainer(format!("invalid footer JSON: {err}")))?;
    if footer.format_version != VORTEX_FORMAT_VERSION {
        return Err(VortexError::UnsupportedVersion(footer.format_version));
    }
    Ok(footer)
}

/// Verify SHA-256 content addressing for a `.vortex` payload.
///
/// # Errors
/// Returns [`VortexError::DigestMismatch`] when `bytes` does not match `expected_sha256`.
pub fn verify_vortex_digest(bytes: &[u8], expected_sha256: &str) -> Result<String, VortexError> {
    let actual = hex_digest(bytes);
    if actual == expected_sha256 {
        Ok(actual)
    } else {
        Err(VortexError::DigestMismatch {
            expected: expected_sha256.to_owned(),
            actual,
        })
    }
}

/// Encode row-group segments into a deterministic `VTXF` byte buffer and return
/// `(bytes, sha256, footer)`.
///
/// # Errors
/// Returns [`VortexError`] on schema mismatch or serialization overflow.
pub fn encode_vortex_container(
    table_name: &str,
    table_pin: &str,
    fields: &[VortexFieldMeta],
    segments: &[Vec<VortexColumnData>],
) -> Result<(Vec<u8>, String, VortexFooter), VortexError> {
    let mut out = Vec::new();
    out.extend_from_slice(&VORTEX_MAGIC);
    out.extend_from_slice(&VORTEX_FORMAT_VERSION.to_le_bytes());
    out.extend_from_slice(&0_u16.to_le_bytes());

    let mut total_rows = 0_u64;
    let mut segment_metas = Vec::with_capacity(segments.len());

    for segment in segments {
        let meta = encode_segment(fields, segment, &mut out)?;
        total_rows = total_rows
            .checked_add(meta.row_count)
            .ok_or_else(|| VortexError::CorruptContainer("total row count overflow".to_owned()))?;
        segment_metas.push(meta);
    }

    let footer = VortexFooter {
        format_version: VORTEX_FORMAT_VERSION,
        table_name: table_name.to_owned(),
        table_pin: table_pin.to_owned(),
        row_count: total_rows,
        fields: fields.to_vec(),
        segments: segment_metas,
    };
    let footer_bytes = norn_ir::canonical::canonical_json_of(&footer)
        .map_err(|err| VortexError::CorruptContainer(format!("footer encode error: {err}")))?;
    if footer_bytes.len() > MAX_VORTEX_FOOTER_BYTES {
        return Err(VortexError::CorruptContainer(
            "encoded footer exceeds maximum allowed size".to_owned(),
        ));
    }
    let footer_len = u32::try_from(footer_bytes.len())
        .map_err(|_err| VortexError::CorruptContainer("footer length exceeds u32".to_owned()))?;
    out.extend_from_slice(&footer_bytes);
    out.extend_from_slice(&footer_len.to_le_bytes());
    out.extend_from_slice(&VORTEX_MAGIC);

    let sha256 = hex_digest(&out);
    Ok((out, sha256, footer))
}

fn encode_segment(
    fields: &[VortexFieldMeta],
    segment: &[VortexColumnData],
    out: &mut Vec<u8>,
) -> Result<VortexSegmentMeta, VortexError> {
    if segment.len() != fields.len() {
        return Err(VortexError::CorruptContainer(format!(
            "segment column count {} does not match schema field count {}",
            segment.len(),
            fields.len()
        )));
    }
    let row_count = segment.first().map_or(0, VortexColumnData::len);
    let row_count_u64 = u64::try_from(row_count)
        .map_err(|_err| VortexError::CorruptContainer("row count overflow".to_owned()))?;
    let mut chunks = Vec::with_capacity(fields.len());

    for (col_idx, (field, col_data)) in fields.iter().zip(segment.iter()).enumerate() {
        if col_data.len() != row_count {
            return Err(VortexError::CorruptContainer(format!(
                "column {} row count {} does not match segment row count {row_count}",
                field.name,
                col_data.len()
            )));
        }
        if col_data.column_type() != field.column_type {
            return Err(VortexError::UnsupportedType(format!(
                "column {} type mismatch",
                field.name
            )));
        }
        let offset = u64::try_from(out.len())
            .map_err(|_err| VortexError::CorruptContainer("file offset overflow".to_owned()))?;
        let (encoding, null_count, payload) = codec::encode_column_chunk(col_data)?;
        let length = u64::try_from(payload.len())
            .map_err(|_err| VortexError::CorruptContainer("chunk length overflow".to_owned()))?;
        out.extend_from_slice(&payload);
        chunks.push(VortexChunkMeta {
            column_index: col_idx,
            encoding,
            null_count,
            offset,
            length,
        });
    }

    Ok(VortexSegmentMeta {
        row_count: row_count_u64,
        chunks,
    })
}

/// Decode a `VTXF` byte buffer, optionally verifying `expected_sha256` and
/// decoding only the column indices listed in `projection`.
///
/// # Errors
/// Returns [`VortexError`] if digest verification, framing, or chunk decoding fails.
pub fn decode_vortex_container(
    bytes: &[u8],
    expected_sha256: Option<&str>,
    projection: Option<&[usize]>,
) -> Result<(VortexFooter, Vec<Vec<VortexColumnData>>), VortexError> {
    if let Some(expected) = expected_sha256 {
        let _verified = verify_vortex_digest(bytes, expected)?;
    }
    let footer = parse_vortex_footer(bytes)?;
    let selected: Vec<usize> = match projection {
        Some(indices) => {
            for &idx in indices {
                if idx >= footer.fields.len() {
                    return Err(VortexError::CorruptContainer(format!(
                        "projection column index {idx} out of bounds for {} fields",
                        footer.fields.len()
                    )));
                }
            }
            indices.to_vec()
        }
        None => (0..footer.fields.len()).collect(),
    };

    let mut decoded_segments = Vec::with_capacity(footer.segments.len());
    for segment in &footer.segments {
        let row_count = usize::try_from(segment.row_count).map_err(|_err| {
            VortexError::CorruptContainer("segment row count overflow".to_owned())
        })?;
        let mut columns = Vec::with_capacity(selected.len());
        for &col_idx in &selected {
            let field = footer.fields.get(col_idx).ok_or_else(|| {
                VortexError::CorruptContainer("projected field index missing".to_owned())
            })?;
            let chunk = segment
                .chunks
                .iter()
                .find(|entry| entry.column_index == col_idx)
                .ok_or_else(|| {
                    VortexError::CorruptContainer(format!(
                        "segment missing chunk for column index {col_idx}"
                    ))
                })?;
            let start = usize::try_from(chunk.offset).map_err(|_err| {
                VortexError::CorruptContainer("chunk offset overflow".to_owned())
            })?;
            let len = usize::try_from(chunk.length).map_err(|_err| {
                VortexError::CorruptContainer("chunk length overflow".to_owned())
            })?;
            let end = start.checked_add(len).ok_or_else(|| {
                VortexError::CorruptContainer("chunk byte range overflow".to_owned())
            })?;
            let slice = bytes.get(start..end).ok_or_else(|| {
                VortexError::CorruptContainer("chunk byte range out of file bounds".to_owned())
            })?;
            let col_data = codec::decode_column_chunk(
                slice,
                &field.column_type,
                chunk.encoding,
                row_count,
                chunk.null_count,
            )?;
            columns.push(col_data);
        }
        decoded_segments.push(columns);
    }

    Ok((footer, decoded_segments))
}
