use std::collections::VecDeque;
use std::fmt;
use std::fs::File;
use std::io::{Read as _, Seek as _, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::SystemTime;

use datafusion::arrow::datatypes::SchemaRef;
use datafusion::arrow::record_batch::{RecordBatch, RecordBatchOptions};
use datafusion::common::runtime::SpawnedTask;
use datafusion::common::tree_node::TreeNodeRecursion;
use datafusion::error::{DataFusionError, Result as DfResult};
use datafusion::execution::TaskContext;
use datafusion::physical_expr::{EquivalenceProperties, PhysicalExpr};
use datafusion::physical_plan::execution_plan::{Boundedness, EmissionType};
use datafusion::physical_plan::stream::RecordBatchStreamAdapter;
use datafusion::physical_plan::{
    DisplayAs, DisplayFormatType, ExecutionPlan, Partitioning, PlanProperties,
    SendableRecordBatchStream,
};
use futures::StreamExt as _;
use transparency_sha2::{Digest as _, Sha256};

use super::table::vortex_column_to_arrow;
use norn_cell::analytics::vortex_format::{
    VORTEX_HEADER_BYTES, VORTEX_TRAILER_BYTES, VortexError, VortexFooter, check_header, codec,
    footer_len, parse_footer_json,
};

/// Reserve a small process-wide LRU for parsed footers. Data pages never enter it.
const CACHE_BYTES: usize = 8 << 20;
const CACHE_ENTRIES: usize = 64;
const MAX_WORKERS: usize = 32;

#[derive(Debug, PartialEq, Eq)]
struct CacheKey {
    path: PathBuf,
    size: u64,
    modified: SystemTime,
}

#[derive(Debug, Default)]
struct FooterCache {
    entries: VecDeque<(CacheKey, usize, Arc<VortexFooter>)>,
    bytes: usize,
}

impl FooterCache {
    fn get(&mut self, key: &CacheKey) -> Option<Arc<VortexFooter>> {
        let index = self
            .entries
            .iter()
            .position(|(stored, _, _)| stored == key)?;
        let entry = self.entries.remove(index)?;
        let footer = Arc::clone(&entry.2);
        self.entries.push_back(entry);
        Some(footer)
    }

    fn put(&mut self, key: CacheKey, bytes: usize, footer: &Arc<VortexFooter>) {
        if bytes > CACHE_BYTES || self.get(&key).is_some() {
            return;
        }
        if let Some(stale) = self
            .entries
            .iter()
            .position(|(stored, _, _)| stored.path == key.path)
            && let Some((_, removed, _)) = self.entries.remove(stale)
        {
            self.bytes = self.bytes.saturating_sub(removed);
        }
        while self.entries.len() >= CACHE_ENTRIES || self.bytes.saturating_add(bytes) > CACHE_BYTES
        {
            let Some((_, removed, _)) = self.entries.pop_front() else {
                return;
            };
            self.bytes = self.bytes.saturating_sub(removed);
        }
        self.bytes = self.bytes.saturating_add(bytes);
        self.entries.push_back((key, bytes, Arc::clone(footer)));
    }
}

static FOOTERS: Mutex<FooterCache> = Mutex::new(FooterCache {
    entries: VecDeque::new(),
    bytes: 0,
});

fn io<T>(result: std::io::Result<T>) -> Result<T, VortexError> {
    result.map_err(|error| VortexError::Io(error.to_string()))
}

fn invalid(detail: &str) -> VortexError {
    VortexError::CorruptContainer(detail.to_owned())
}

pub(super) fn verify(path: &Path, expected: &str) -> Result<(), VortexError> {
    let (actual, _) = io(crate::datafusion::file_digest(path))?;
    if actual != expected {
        return Err(VortexError::DigestMismatch {
            expected: expected.to_owned(),
            actual,
        });
    }
    Ok(())
}

pub(super) fn open_footer(path: &Path) -> Result<Arc<VortexFooter>, VortexError> {
    let mut file = io(File::open(path))?;
    let meta = io(file.metadata())?;
    let key = CacheKey {
        path: path.to_path_buf(),
        size: meta.len(),
        modified: io(meta.modified())?,
    };
    if let Some(footer) = FOOTERS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(&key)
    {
        return Ok(footer);
    }
    let mut header = [0; VORTEX_HEADER_BYTES];
    io(file.read_exact(&mut header))?;
    check_header(&header)?;
    let header_len = u64::try_from(VORTEX_HEADER_BYTES).unwrap_or(u64::MAX);
    let trailer_seek = i64::try_from(VORTEX_TRAILER_BYTES)
        .ok()
        .and_then(i64::checked_neg)
        .ok_or_else(|| invalid("invalid trailer size"))?;
    let mut trailer = [0; VORTEX_TRAILER_BYTES];
    let trailer_start = io(file.seek(SeekFrom::End(trailer_seek)))?;
    io(file.read_exact(&mut trailer))?;
    let len = footer_len(&trailer)?;
    let start = trailer_start
        .checked_sub(u64::try_from(len).unwrap_or(u64::MAX))
        .filter(|start| *start >= header_len)
        .ok_or_else(|| invalid("footer overlaps the header"))?;
    let payload = read_range(&mut file, start, len)?;
    let footer = Arc::new(parse_footer_json(&payload)?);
    validate_ranges(&footer, start)?;
    let bytes = len.saturating_mul(4).saturating_add(path.as_os_str().len());
    FOOTERS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .put(key, bytes, &footer);
    Ok(footer)
}

fn validate_ranges(footer: &VortexFooter, footer_start: u64) -> Result<(), VortexError> {
    let mut offset = u64::try_from(VORTEX_HEADER_BYTES).unwrap_or(u64::MAX);
    let mut rows = 0_u64;
    for segment in &footer.segments {
        rows = rows
            .checked_add(segment.row_count)
            .ok_or_else(|| invalid("row count overflow"))?;
        if segment.chunks.len() != footer.fields.len() {
            return Err(invalid("segment column count differs from the schema"));
        }
        for (index, chunk) in segment.chunks.iter().enumerate() {
            if index != chunk.column_index
                || chunk.offset != offset
                || chunk.null_count > segment.row_count
            {
                return Err(invalid("invalid segment chunk metadata"));
            }
            offset = offset
                .checked_add(chunk.length)
                .ok_or_else(|| invalid("chunk range overflow"))?;
        }
    }
    if rows != footer.row_count || offset != footer_start {
        return Err(invalid("segment ranges do not match the footer"));
    }
    Ok(())
}

fn read_range(file: &mut File, offset: u64, length: usize) -> Result<Vec<u8>, VortexError> {
    let mut bytes = vec![0; length];
    io(file.seek(SeekFrom::Start(offset)))?;
    io(file.read_exact(&mut bytes))?;
    Ok(bytes)
}

#[derive(Debug, Clone)]
pub(super) struct ManifestObject {
    pub(super) path: PathBuf,
    pub(super) digest: Option<String>,
    pub(super) footer: Arc<VortexFooter>,
}

#[derive(Debug, Clone)]
struct Segment {
    object: Arc<ManifestObject>,
    index: usize,
}

/// Use content addresses so mount paths do not affect partition assignment.
fn worker_for(object: &ManifestObject, index: usize, workers: usize) -> usize {
    if workers <= 1 {
        return 0;
    }
    let mut prefix = Sha256::new();
    let filename = object.path.file_name().unwrap_or_default();
    let identity = object
        .digest
        .as_ref()
        .map_or_else(|| filename.as_encoded_bytes(), String::as_bytes);
    prefix.update(identity);
    prefix.update(u64::try_from(index).unwrap_or(u64::MAX).to_le_bytes());
    (0..workers)
        .max_by_key(|worker| {
            let mut hash = prefix.clone();
            hash.update(u64::try_from(*worker).unwrap_or(u64::MAX).to_le_bytes());
            hash.finalize()
        })
        .unwrap_or(0)
}

#[derive(Debug)]
pub(super) struct RangeScan {
    partitions: Vec<Arc<[Segment]>>,
    projection: Arc<[usize]>,
    max_bytes: usize,
    properties: Arc<PlanProperties>,
}

impl RangeScan {
    pub(super) fn plan(
        objects: &[Arc<ManifestObject>],
        schema: SchemaRef,
        projection: Vec<usize>,
        workers: usize,
        max_bytes: usize,
    ) -> Arc<dyn ExecutionPlan> {
        let segments = objects
            .iter()
            .map(|object| object.footer.segments.len())
            .sum::<usize>();
        let workers = workers.clamp(1, MAX_WORKERS).min(segments.max(1));
        let mut partitions = vec![Vec::new(); workers];
        for object in objects {
            for index in 0..object.footer.segments.len() {
                let worker = worker_for(object, index, workers);
                if let Some(partition) = partitions.get_mut(worker) {
                    partition.push(Segment {
                        object: Arc::clone(object),
                        index,
                    });
                }
            }
        }
        let properties = Arc::new(PlanProperties::new(
            EquivalenceProperties::new(schema),
            Partitioning::UnknownPartitioning(workers),
            EmissionType::Incremental,
            Boundedness::Bounded,
        ));
        Arc::new(Self {
            partitions: partitions.into_iter().map(Arc::from).collect(),
            projection: projection.into(),
            max_bytes: max_bytes.div_euclid(workers),
            properties,
        })
    }
}

impl DisplayAs for RangeScan {
    fn fmt_as(&self, _kind: DisplayFormatType, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "VortexRangeScan: partitions={}", self.partitions.len())
    }
}

impl ExecutionPlan for RangeScan {
    fn name(&self) -> &'static str {
        "VortexRangeScan"
    }

    fn properties(&self) -> &Arc<PlanProperties> {
        &self.properties
    }

    fn children(&self) -> Vec<&Arc<dyn ExecutionPlan>> {
        Vec::new()
    }

    fn apply_expressions(
        &self,
        _apply: &mut dyn FnMut(&Arc<dyn PhysicalExpr>) -> DfResult<TreeNodeRecursion>,
    ) -> DfResult<TreeNodeRecursion> {
        Ok(TreeNodeRecursion::Continue)
    }

    fn with_new_children(
        self: Arc<Self>,
        children: Vec<Arc<dyn ExecutionPlan>>,
    ) -> DfResult<Arc<dyn ExecutionPlan>> {
        if !children.is_empty() {
            return Err(DataFusionError::Internal(
                "Vortex scan has no children".to_owned(),
            ));
        }
        Ok(self)
    }

    fn execute(
        &self,
        partition: usize,
        _context: Arc<TaskContext>,
    ) -> DfResult<SendableRecordBatchStream> {
        let segments = Arc::clone(self.partitions.get(partition).ok_or_else(|| {
            DataFusionError::Internal("unknown Vortex scan partition".to_owned())
        })?);
        let projection = Arc::clone(&self.projection);
        let schema = self.schema();
        let stream_schema = Arc::clone(&schema);
        let budget = self.max_bytes;
        let stream = futures::stream::iter(0..segments.len()).then(move |index| {
            let segment = segments.get(index).cloned();
            let projection = Arc::clone(&projection);
            let schema = Arc::clone(&schema);
            async move {
                let segment = segment.ok_or_else(|| {
                    DataFusionError::Internal("missing Vortex segment".to_owned())
                })?;
                SpawnedTask::spawn_blocking(move || segment.read(schema, &projection, budget))
                    .await
                    .map_err(|error| DataFusionError::Execution(error.to_string()))?
            }
        });
        Ok(Box::pin(RecordBatchStreamAdapter::new(
            stream_schema,
            stream,
        )))
    }
}

fn exhausted() -> DataFusionError {
    DataFusionError::ResourcesExhausted("Vortex segment exceeds the scan memory budget".to_owned())
}

fn execution(error: &VortexError) -> DataFusionError {
    DataFusionError::Execution(error.to_string())
}

impl Segment {
    /// Reserve scratch for decoded values and Arrow array construction.
    fn read(
        &self,
        schema: SchemaRef,
        projection: &[usize],
        budget: usize,
    ) -> DfResult<RecordBatch> {
        let footer = &self.object.footer;
        let segment = footer
            .segments
            .get(self.index)
            .ok_or_else(|| execution(&invalid("missing segment")))?;
        let rows = usize::try_from(segment.row_count).map_err(|_error| exhausted())?;
        if projection.is_empty() {
            return Ok(RecordBatch::try_new_with_options(
                schema,
                Vec::new(),
                &RecordBatchOptions::new().with_row_count(Some(rows)),
            )?);
        }
        let mut remaining = budget
            .checked_sub(rows.saturating_mul(64).saturating_mul(projection.len()))
            .ok_or_else(exhausted)?;
        let mut file = File::open(&self.object.path).map_err(DataFusionError::IoError)?;
        let mut arrays = Vec::with_capacity(projection.len());
        for &column in projection {
            let chunk = segment
                .chunks
                .get(column)
                .ok_or_else(|| execution(&invalid("missing chunk")))?;
            let field = footer
                .fields
                .get(column)
                .ok_or_else(|| execution(&invalid("missing field")))?;
            let len = usize::try_from(chunk.length).map_err(|_error| exhausted())?;
            if len > remaining {
                return Err(exhausted());
            }
            let bytes =
                read_range(&mut file, chunk.offset, len).map_err(|error| execution(&error))?;
            let values = codec::decode_column_chunk_bounded(
                &bytes,
                &field.column_type,
                chunk.encoding,
                rows,
                chunk.null_count,
                remaining.saturating_sub(len).div_euclid(2),
            )
            .map_err(|error| execution(&error))?;
            let array = vortex_column_to_arrow(values).map_err(|error| execution(&error))?;
            remaining = remaining
                .checked_sub(array.get_buffer_memory_size())
                .ok_or_else(exhausted)?;
            arrays.push(array);
        }
        Ok(RecordBatch::try_new_with_options(
            schema,
            arrays,
            &RecordBatchOptions::new().with_row_count(Some(rows)),
        )?)
    }
}
