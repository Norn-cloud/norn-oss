use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::{BufRead, BufReader, Read, Seek, Write};
use std::sync::Arc;

use arrow_array::{Array, ArrayRef, RecordBatch, StringArray};
use arrow_cast::display::{ArrayFormatter, FormatOptions};
use arrow_schema::{DataType, Field, Schema};
use calamine::{Data, DataRef, Reader, Xlsx};
use norn_cell::dataset_manifest::ManifestFile;
use parquet::arrow::{ArrowWriter, arrow_reader::ParquetRecordBatchReaderBuilder};
use parquet::file::properties::WriterProperties;
use serde_json::value::RawValue;
use sha2::{Digest, Sha256};

use super::{
    BATCH_ROWS, Batch, Domain, Format, Job, MAX_COLUMNS, MAX_MESSAGE_BYTES, Receipt, Sealed,
    lake_key, open, seal, verify_receipt,
};
use crate::uploads::{CsvRecordGuard, Profile, S3Config, csv_reader, hex, normalize_cell};

const OPERATIONAL_ROW_BYTES: usize = MAX_MESSAGE_BYTES / 4;

type Cells = Vec<Option<String>>;
type Rows<'a> = dyn FnMut(Cells) -> Result<(), String> + 'a;

/// Storage operations for the worker host. The host chooses the configured
/// bucket by the authenticated job's store, never from a caller's URL.
pub trait ObjectStorage {
    /// Open an object as a stream.
    fn get(&self, key: &str) -> std::io::Result<Box<dyn Read>>;
    /// Stream a verified immutable object to storage and await success.
    fn put(&self, key: &str, body: &mut File, bytes: u64) -> std::io::Result<()>;
}

/// `SigV4` storage adapter for a native worker. URLs are made only from
/// its configured endpoint and the keys authenticated by the processor.
pub struct S3Storage<'a> {
    agent: ureq::Agent,
    config: &'a S3Config,
    now_ms: u64,
}

impl<'a> S3Storage<'a> {
    /// Configure the worker's streaming client with a trusted clock.
    #[must_use]
    pub fn new(config: &'a S3Config, now_ms: u64) -> Self {
        let agent = ureq::Agent::config_builder()
            .https_only(true)
            .max_redirects(0)
            .timeout_global(Some(std::time::Duration::from_secs(u64::from(
                super::super::URL_SECONDS,
            ))))
            .build()
            .into();
        Self {
            agent,
            config,
            now_ms,
        }
    }
}

impl ObjectStorage for S3Storage<'_> {
    fn get(&self, key: &str) -> std::io::Result<Box<dyn Read>> {
        let response = self
            .agent
            .get(
                self.config
                    .presign("GET", key, self.now_ms, super::super::URL_SECONDS),
            )
            .call()
            .map_err(std::io::Error::other)?;
        if response.status() != http::StatusCode::OK {
            return Err(std::io::Error::other("unexpected upload read status"));
        }
        Ok(Box::new(response.into_body().into_reader()))
    }

    fn put(&self, key: &str, body: &mut File, bytes: u64) -> std::io::Result<()> {
        let response = self
            .agent
            .put(
                self.config
                    .presign_put(key, bytes, self.now_ms, super::super::URL_SECONDS),
            )
            .header("Content-Type", "application/vnd.apache.parquet")
            .send(&*body)
            .map_err(std::io::Error::other)?;
        if !response.status().is_success() {
            return Err(std::io::Error::other("normalized upload write failed"));
        }
        Ok(())
    }
}

/// Process the JSON POST body from the Cell with the configured R2 or S3
/// stores. A successful response body is the sealed JSON receipt returned
/// to the Cell, or submitted by the caller for an asynchronous job.
///
/// # Errors
/// Invalid job, unavailable storage, or unsupported input.
pub fn process_request(
    uploads: &S3Config,
    documents: Option<&S3Config>,
    body: &[u8],
    now_ms: u64,
) -> Result<Sealed, String> {
    let signed = super::parse_message(body).map_err(|e| e.message)?;
    let config = [(false, Some(uploads)), (true, documents)]
        .into_iter()
        .find_map(|(documents, config)| {
            let config = config?;
            let job: Job = open(config, Domain::Job, &signed).ok()?;
            (job.documents == documents && job.owns(config)).then_some(config)
        })
        .ok_or("invalid upload worker job")?;
    process(&S3Storage::new(config, now_ms), config, &signed, now_ms)
}

/// Hash one storage read and normalize its verified snapshot into Parquet.
/// Scratch files stay on the worker, including for seek-based file formats.
///
/// # Errors
/// Invalid job, changed bytes, unsupported input, or failed storage I/O.
pub fn process(
    storage: &dyn ObjectStorage,
    s3: &S3Config,
    signed: &Sealed,
    now_ms: u64,
) -> Result<Sealed, String> {
    let job: Job = open(s3, Domain::Job, signed).map_err(|e| e.message)?;
    if !job.owns(s3) || now_ms > job.expires_ms {
        return Err("invalid or expired upload worker job".to_owned());
    }
    let raw = storage.get(&job.key).map_err(error)?;
    let (mut file, sha256, size) = spool(raw, job.expected_size)?;
    if job
        .expected_sha256
        .as_ref()
        .is_some_and(|expected| *expected != sha256)
    {
        let receipt = Receipt {
            job,
            sha256,
            size,
            columns: Vec::new(),
            lake: None,
        };
        return seal(s3, Domain::Receipt, &receipt).map_err(|e| e.message);
    }
    let (columns, lake) = if let Some(format) = job.format {
        let (mut data, profile) = normalize(&mut file, format)?;
        let (columns, rows) = profile.finish();
        let (normalized, bytes) = hash_copy(&mut data, &mut std::io::sink(), None)?;
        data.rewind().map_err(error)?;
        let key = lake_key(&job.scope, &sha256, &normalized);
        storage.put(&key, &mut data, bytes).map_err(error)?;
        (
            columns,
            Some(ManifestFile::parquet(s3.uri(&key), normalized, rows, bytes)),
        )
    } else {
        (Vec::new(), None)
    };
    let receipt = Receipt {
        job,
        sha256,
        size,
        columns,
        lake,
    };
    let signed = seal(s3, Domain::Receipt, &receipt).map_err(|e| e.message)?;
    verify_receipt(s3, &receipt.job, &signed).map_err(|e| e.message)?;
    Ok(signed)
}

/// Stream bounded signed pages from a previously normalized object. The
/// callback acknowledges each page before the worker reads the next one.
/// The lake digest is verified before any page is released.
///
/// # Errors
/// Invalid receipt, changed content, a failed callback, or storage I/O.
pub fn stream_batches(
    storage: &dyn ObjectStorage,
    s3: &S3Config,
    signed: &Sealed,
    from: u64,
    mut send: impl FnMut(Sealed) -> Result<(), String>,
) -> Result<(), String> {
    let receipt: Receipt = open(s3, Domain::Receipt, signed).map_err(|e| e.message)?;
    verify_receipt(s3, &receipt.job, signed).map_err(|e| e.message)?;
    let lake = receipt.lake.ok_or("the upload has no table")?;
    if from > lake.rows {
        return Err("row offset exceeds the upload".to_owned());
    }
    let key = lake_key(&receipt.job.scope, &receipt.sha256, &lake.sha256);
    let (file, sha, _) = spool(storage.get(&key).map_err(error)?, Some(lake.bytes))?;
    if sha != lake.sha256 {
        return Err("normalized upload digest mismatch".to_owned());
    }
    let reader = ParquetRecordBatchReaderBuilder::try_new(file)
        .map_err(error)?
        .with_offset(usize::try_from(from).map_err(error)?)
        .with_batch_size(BATCH_ROWS)
        .build()
        .map_err(error)?;
    let mut batch = Batch {
        scope: receipt.job.scope,
        upload_id: receipt.job.upload_id,
        sha256: receipt.sha256,
        lake_sha256: lake.sha256,
        offset: from,
        rows: Vec::new(),
    };
    let mut bytes = 0_usize;
    parquet_rows(reader, &mut |row| {
        let row = operational_cells(&row);
        let row_bytes = operational_size(&row)?;
        if batch.rows.len() == BATCH_ROWS || bytes.saturating_add(row_bytes) > OPERATIONAL_ROW_BYTES
        {
            send(seal(s3, Domain::Batch, &batch).map_err(|e| e.message)?)?;
            batch.offset = batch
                .offset
                .saturating_add(u64::try_from(batch.rows.len()).map_err(error)?);
            batch.rows.clear();
            bytes = 0;
        }
        bytes = bytes.saturating_add(row_bytes);
        batch.rows.push(row);
        Ok(())
    })?;
    if !batch.rows.is_empty() {
        send(seal(s3, Domain::Batch, &batch).map_err(|e| e.message)?)?;
    }
    Ok(())
}

fn error(e: impl std::fmt::Display) -> String {
    e.to_string()
}

fn spool(mut source: impl Read, expected: Option<u64>) -> Result<(File, String, u64), String> {
    let mut file = tempfile::tempfile().map_err(error)?;
    let (sha256, size) = hash_copy(&mut source, &mut file, expected)?;
    file.rewind().map_err(error)?;
    Ok((file, sha256, size))
}

fn hash_copy(
    source: &mut impl Read,
    out: &mut impl Write,
    expected: Option<u64>,
) -> Result<(String, u64), String> {
    let mut hash = Sha256::new();
    let mut size = 0_u64;
    let mut bytes = vec![0_u8; 64 * 1024];
    loop {
        let n = source.read(&mut bytes).map_err(error)?;
        if n == 0 {
            break;
        }
        size = size
            .checked_add(u64::try_from(n).map_err(error)?)
            .ok_or("size overflow")?;
        if expected.is_some_and(|expected| size > expected) {
            return Err("the upload does not match its expected size".to_owned());
        }
        let chunk = bytes.get(..n).ok_or("invalid read size")?;
        hash.update(chunk);
        out.write_all(chunk).map_err(error)?;
    }
    if expected.is_some_and(|expected| size != expected) {
        return Err("the upload does not match its expected size".to_owned());
    }
    Ok((hex(&hash.finalize()), size))
}

fn operational_cells(row: &[Option<String>]) -> Cells {
    row.iter()
        .map(|cell| cell.as_deref().and_then(normalize_cell))
        .collect()
}

fn operational_size(row: &[Option<String>]) -> Result<usize, String> {
    let bytes = serde_json::to_string(row).map_err(error)?.len();
    if bytes > OPERATIONAL_ROW_BYTES {
        return Err("normalized upload row exceeds the message limit".to_owned());
    }
    Ok(bytes)
}

struct BoundedCsv<R> {
    source: R,
    guard: CsvRecordGuard,
}

impl<R: Read> Read for BoundedCsv<R> {
    fn read(&mut self, chunk: &mut [u8]) -> std::io::Result<usize> {
        let n = self.source.read(chunk)?;
        if n == 0 {
            self.guard.finish().map_err(std::io::Error::other)?;
        } else {
            let input = chunk
                .get(..n)
                .ok_or_else(|| std::io::Error::other("invalid read size"))?;
            self.guard
                .check(input, MAX_MESSAGE_BYTES)
                .map_err(std::io::Error::other)?;
        }
        Ok(n)
    }
}

fn normalize(raw: &mut File, format: Format) -> Result<(File, Profile), String> {
    match format {
        Format::Csv => {
            let mut source = BufReader::new(raw);
            if source
                .fill_buf()
                .map_err(error)?
                .starts_with(b"\xEF\xBB\xBF")
            {
                source.consume(3);
            }
            let mut reader = csv_reader(BoundedCsv {
                source,
                guard: CsvRecordGuard::default(),
            });
            let mut header = csv::StringRecord::new();
            reader.read_record(&mut header).map_err(error)?;
            write_rows(header.iter(), |each| {
                for (offset, record) in reader.records().enumerate() {
                    let record = record.map_err(error)?;
                    if record.len() != header.len() {
                        return Err(format!(
                            "row {} has {} cells, the header {}",
                            offset.saturating_add(2),
                            record.len(),
                            header.len()
                        ));
                    }
                    each(record.iter().map(|text| present(text.to_owned())).collect())?;
                }
                Ok(())
            })
        }
        Format::Parquet => normalize_parquet(raw),
        Format::Jsonl => jsonl(raw),
        Format::Xlsx => xlsx(raw),
    }
}

fn normalize_parquet(raw: &mut File) -> Result<(File, Profile), String> {
    let reader = ParquetRecordBatchReaderBuilder::try_new(raw.try_clone().map_err(error)?)
        .map_err(error)?
        .with_batch_size(BATCH_ROWS);
    let schema = Arc::clone(reader.schema());
    let mut profile = file_profile(schema.fields().iter().map(|f| f.name().as_str()))?;
    let mut file = tempfile::tempfile().map_err(error)?;
    let mut writer =
        ArrowWriter::try_new(&mut file, schema, Some(writer_properties())).map_err(error)?;
    for batch in reader.build().map_err(error)? {
        let batch = batch.map_err(error)?;
        visit_parquet_batch(&batch, &mut |row| {
            let cells = operational_cells(&row);
            operational_size(&cells)?;
            profile.push(&cells, 256);
            Ok(())
        })?;
        writer.write(&batch).map_err(error)?;
    }
    writer.close().map_err(error)?;
    file.rewind().map_err(error)?;
    Ok((file, profile))
}

fn file_profile<'a>(names: impl IntoIterator<Item = &'a str>) -> Result<Profile, String> {
    let names = names.into_iter().collect::<Vec<_>>();
    let profile = Profile::new(names.iter().copied())?;
    let unique: BTreeSet<_> = names.into_iter().collect();
    if unique.len() != profile.width()
        || unique
            .iter()
            .any(|name| name.trim().is_empty() || name.len() > 256)
    {
        return Err(
            "the upload needs distinct, nonempty column names of at most 256 bytes".to_owned(),
        );
    }
    Ok(profile)
}

fn writer_properties() -> WriterProperties {
    WriterProperties::builder()
        .set_max_row_group_row_count(Some(8192))
        .set_max_row_group_bytes(Some(4 * 1024 * 1024))
        .build()
}

fn write_rows<'a>(
    names: impl IntoIterator<Item = &'a str>,
    read: impl FnOnce(&mut Rows<'_>) -> Result<(), String>,
) -> Result<(File, Profile), String> {
    let names = names.into_iter().collect::<Vec<_>>();
    let mut profile = file_profile(names.iter().copied())?;
    let fields = names
        .into_iter()
        .map(|name| Field::new(name, DataType::Utf8, true));
    let schema = Arc::new(Schema::new(fields.collect::<Vec<_>>()));
    let mut file = tempfile::tempfile().map_err(error)?;
    let mut writer =
        ArrowWriter::try_new(&mut file, Arc::clone(&schema), Some(writer_properties()))
            .map_err(error)?;
    let mut rows = Vec::new();
    let mut bytes = 0_usize;
    read(&mut |row| {
        let len = row
            .iter()
            .flatten()
            .map(String::len)
            .fold(0_usize, usize::saturating_add);
        if len > MAX_MESSAGE_BYTES {
            return Err("upload row is wider than 1 MiB".to_owned());
        }
        if rows.len() == BATCH_ROWS || bytes.saturating_add(len) > MAX_MESSAGE_BYTES {
            write_group(&mut writer, &schema, &mut rows)?;
            bytes = 0;
        }
        bytes = bytes.saturating_add(len);
        let cells = operational_cells(&row);
        operational_size(&cells)?;
        profile.push(&cells, 256);
        rows.push(row);
        Ok(())
    })?;
    write_group(&mut writer, &schema, &mut rows)?;
    writer.close().map_err(error)?;
    file.rewind().map_err(error)?;
    Ok((file, profile))
}

fn write_group(
    writer: &mut ArrowWriter<&mut File>,
    schema: &Arc<Schema>,
    rows: &mut Vec<Cells>,
) -> Result<(), String> {
    if rows.is_empty() {
        return Ok(());
    }
    let arrays = (0..schema.fields().len())
        .map(|i| {
            let array =
                StringArray::from_iter(rows.iter().map(|r| r.get(i).and_then(Option::as_deref)));
            let array: ArrayRef = Arc::new(array);
            array
        })
        .collect();
    let batch = RecordBatch::try_new(Arc::clone(schema), arrays).map_err(error)?;
    writer.write(&batch).map_err(error)?;
    rows.clear();
    Ok(())
}

fn parquet_rows(
    reader: impl Iterator<Item = Result<RecordBatch, arrow_schema::ArrowError>>,
    each: &mut Rows<'_>,
) -> Result<(), String> {
    for batch in reader {
        visit_parquet_batch(&batch.map_err(error)?, each)?;
    }
    Ok(())
}

fn visit_parquet_batch(batch: &RecordBatch, each: &mut Rows<'_>) -> Result<(), String> {
    let options = FormatOptions::default().with_display_error(false);
    let formatters = batch
        .columns()
        .iter()
        .map(|column| ArrayFormatter::try_new(column.as_ref(), &options).map_err(error))
        .collect::<Result<Vec<_>, _>>()?;
    for index in 0..batch.num_rows() {
        let mut row = Vec::with_capacity(batch.num_columns());
        for (column, formatter) in batch.columns().iter().zip(&formatters) {
            let cell = if column.is_null(index) {
                None
            } else {
                let mut text = String::new();
                formatter.value(index).write(&mut text).map_err(error)?;
                present(text)
            };
            row.push(cell);
        }
        each(row)?;
    }
    Ok(())
}

fn present(text: String) -> Option<String> {
    (!text.trim().is_empty()).then_some(text)
}

fn json_lines(
    raw: &mut File,
    mut each: impl FnMut(BTreeMap<String, Box<RawValue>>) -> Result<(), String>,
) -> Result<(), String> {
    let mut reader = BufReader::new(raw);
    let mut line = String::new();
    loop {
        let n = reader
            .by_ref()
            .take(
                u64::try_from(MAX_MESSAGE_BYTES)
                    .map_err(error)?
                    .saturating_add(1),
            )
            .read_line(&mut line)
            .map_err(error)?;
        if n == 0 {
            return Ok(());
        }
        if n > MAX_MESSAGE_BYTES {
            return Err("JSONL row exceeds 1 MiB".to_owned());
        }
        if !line.trim().is_empty() {
            each(serde_json::from_str(&line).map_err(error)?)?;
        }
        line.clear();
    }
}

fn jsonl(raw: &mut File) -> Result<(File, Profile), String> {
    let mut columns = BTreeSet::new();
    json_lines(raw, |row| {
        columns.extend(row.into_keys());
        if columns.len() > MAX_COLUMNS {
            return Err("too many JSONL columns".to_owned());
        }
        Ok(())
    })?;
    raw.rewind().map_err(error)?;
    write_rows(columns.iter().map(String::as_str), |each| {
        json_lines(raw, |row| {
            let cells = columns
                .iter()
                .map(|key| match row.get(key).map(|v| v.get()) {
                    None | Some("null") => Ok(None),
                    Some(text) if text.starts_with('"') => {
                        serde_json::from_str(text).map(present).map_err(error)
                    }
                    Some(text) => Ok(Some(text.to_owned())),
                })
                .collect::<Result<_, String>>()?;
            each(cells)
        })
    })
}

fn xlsx(raw: &mut File) -> Result<(File, Profile), String> {
    let mut book = Xlsx::new(raw).map_err(error)?;
    let sheet = book
        .sheet_names()
        .into_iter()
        .next()
        .ok_or("workbook has no worksheets")?;
    let mut reader = book.worksheet_cells_reader(&sheet).map_err(error)?;
    let mut cell = reader.next_cell().map_err(error)?;
    let mut next_row = cell.as_ref().map_or_default(|c| c.get_position().0);
    let mut read_row = || -> Result<Option<Cells>, String> {
        let Some(first) = cell.as_ref() else {
            return Ok(None);
        };
        let row = next_row;
        next_row = row.saturating_add(1);
        let first_row = first.get_position().0;
        if first_row < row || first_row >= 1_048_576 {
            return Err("worksheet rows exceed the limit or are out of order".to_owned());
        }
        let mut values = Vec::new();
        while let Some(current) = cell.take() {
            let (cell_row, col) = current.get_position();
            if cell_row != row {
                cell = Some(current);
                break;
            }
            let col = usize::try_from(col).map_err(error)?;
            if col >= MAX_COLUMNS || col < values.len() {
                return Err("worksheet columns exceed the limit or are out of order".to_owned());
            }
            values.resize(col, None);
            let value = match current.get_value() {
                DataRef::Empty => None,
                DataRef::Error(error) => return Err(format!("invalid spreadsheet cell: {error}")),
                value @ (DataRef::Int(_)
                | DataRef::Float(_)
                | DataRef::String(_)
                | DataRef::SharedString(_)
                | DataRef::Bool(_)
                | DataRef::DateTime(_)
                | DataRef::DateTimeIso(_)
                | DataRef::DurationIso(_)) => present(Data::from(value.clone()).to_string()),
            };
            values.push(value);
            cell = reader.next_cell().map_err(error)?;
        }
        Ok(Some(values))
    };
    let names = read_row()?.ok_or("worksheet has no header row")?;
    write_rows(
        names.iter().map(|name| name.as_deref().unwrap_or_default()),
        |each| {
            while let Some(mut row) = read_row()? {
                if row.len() > names.len() {
                    return Err("worksheet row is wider than its header".to_owned());
                }
                row.resize(names.len(), None);
                each(row)?;
            }
            Ok(())
        },
    )
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "upload worker fixture assertions")]
#[path = "tests.rs"]
mod tests;
