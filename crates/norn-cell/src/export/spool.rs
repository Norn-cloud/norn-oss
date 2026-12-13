//! Bounded-RAM staging spool for backward-traversed export commit prefixes.
//!
//! On native targets, verified canonical commit bytes and a fixed-width
//! sequence index live in anonymous OS temporary files (`tempfile::tempfile`),
//! keeping memory usage proportional to a single commit regardless of history
//! length. On non-native targets (`wasm32-unknown-unknown --no-default-features`),
//! raw canonical bytes are staged in memory and decoded one record at a time.

use super::{ExportError, ExportRecord};

#[cfg(feature = "native")]
const INDEX_ENTRY_BYTES: u64 = 24;

/// Indexed staging store keyed by 1-based commit sequence number.
pub(crate) struct RecordSpool {
    total: u64,
    written: u64,
    #[cfg(feature = "native")]
    files: Option<NativeSpoolFiles>,
    #[cfg(feature = "native")]
    data_bytes: u64,
    #[cfg(not(feature = "native"))]
    records: Vec<Vec<u8>>,
}

#[cfg(feature = "native")]
struct NativeSpoolFiles {
    data: std::fs::File,
    index: std::fs::File,
}

impl RecordSpool {
    /// Create a spool expecting `total` commits pushed in reverse sequence
    /// order (`total` down to `1`).
    #[cfg_attr(
        not(feature = "native"),
        allow(clippy::unnecessary_wraps, reason = "only native spools open files")
    )]
    pub(crate) fn new(total: u64) -> Result<Self, ExportError> {
        #[cfg(feature = "native")]
        let files = if total == 0 {
            None
        } else {
            Some(NativeSpoolFiles {
                data: tempfile::tempfile()?,
                index: tempfile::tempfile()?,
            })
        };
        Ok(Self {
            total,
            written: 0,
            #[cfg(feature = "native")]
            files,
            #[cfg(feature = "native")]
            data_bytes: 0,
            #[cfg(not(feature = "native"))]
            records: Vec::new(),
        })
    }

    /// Stage one verified commit's canonical bytes at its 1-based sequence.
    ///
    /// Commits must be staged in strict descending order (`total` down to `1`).
    pub(crate) fn push(&mut self, seq: u64, bytes: &[u8]) -> Result<(), ExportError> {
        let expected = self
            .total
            .checked_sub(self.written)
            .ok_or(ExportError::SequenceMismatch)?;
        if seq == 0 || seq != expected {
            return Err(ExportError::SequenceMismatch);
        }
        #[cfg(feature = "native")]
        {
            use std::io::Write as _;
            let files = self
                .files
                .as_mut()
                .ok_or_else(|| ExportError::Invalid("spool is uninitialized".to_owned()))?;
            let offset = self.data_bytes;
            let len = u64::try_from(bytes.len()).map_err(|_overflow| {
                ExportError::Invalid("export record size overflow".to_owned())
            })?;
            files.data.write_all(bytes)?;
            for part in [seq.to_le_bytes(), offset.to_le_bytes(), len.to_le_bytes()] {
                files.index.write_all(&part)?;
            }
            self.data_bytes = offset
                .checked_add(len)
                .ok_or_else(|| ExportError::Invalid("export spool byte overflow".to_owned()))?;
        }
        #[cfg(not(feature = "native"))]
        {
            self.records.push(bytes.to_vec());
        }
        self.written = self
            .written
            .checked_add(1)
            .ok_or_else(|| ExportError::Invalid("export sequence overflow".to_owned()))?;
        Ok(())
    }

    /// Read and decode one staged commit by its 1-based sequence number.
    pub(crate) fn read(&mut self, seq: u64) -> Result<ExportRecord, ExportError> {
        if seq == 0 || seq > self.total || self.written != self.total {
            return Err(ExportError::SequenceMismatch);
        }
        let slot_index = self
            .total
            .checked_sub(seq)
            .ok_or(ExportError::SequenceMismatch)?;
        #[cfg(feature = "native")]
        {
            use std::io::{Read as _, Seek as _, SeekFrom};
            let files = self
                .files
                .as_mut()
                .ok_or_else(|| ExportError::Invalid("spool is uninitialized".to_owned()))?;
            let index_offset = slot_index
                .checked_mul(INDEX_ENTRY_BYTES)
                .ok_or_else(|| ExportError::Invalid("export spool index overflow".to_owned()))?;
            files.index.seek(SeekFrom::Start(index_offset))?;
            let mut slot = [[0_u8; 8]; 3];
            for part in &mut slot {
                files.index.read_exact(part)?;
            }
            let [seq_bytes, offset_bytes, len_bytes] = slot;
            let stored_seq = u64::from_le_bytes(seq_bytes);
            if stored_seq != seq {
                return Err(ExportError::SequenceMismatch);
            }
            let offset = u64::from_le_bytes(offset_bytes);
            let len = u64::from_le_bytes(len_bytes);
            let len_usize = usize::try_from(len).map_err(|_overflow| {
                ExportError::Invalid("export record size overflow".to_owned())
            })?;
            files.data.seek(SeekFrom::Start(offset))?;
            let mut bytes = vec![0_u8; len_usize];
            files.data.read_exact(&mut bytes)?;
            Ok(serde_json::from_slice(&bytes)?)
        }
        #[cfg(not(feature = "native"))]
        {
            let index = usize::try_from(slot_index).map_err(|_overflow| {
                ExportError::Invalid("export spool index overflow".to_owned())
            })?;
            let bytes = self
                .records
                .get(index)
                .ok_or(ExportError::SequenceMismatch)?;
            Ok(serde_json::from_slice(bytes)?)
        }
    }

    /// Total payload bytes written to the native disk spool.
    #[cfg(all(test, feature = "native"))]
    pub(crate) const fn on_disk_bytes(&self) -> u64 {
        self.data_bytes
    }
}

#[cfg(all(test, feature = "native"))]
#[allow(clippy::expect_used, reason = "spool unit regression test")]
mod tests {
    use crate::hegel_support::{assert_hegel, draw};
    use std::collections::BTreeMap;
    use std::future::{Future, ready};
    use std::sync::{Arc, Mutex};

    use super::super::{ExportStorage, MANIFEST_PATH, StorageExporter};
    use crate::test_door::TestCommit as _;
    use crate::{CommitBatch, HostStore, Model};

    #[derive(Clone, Default)]
    struct CountingStorage {
        objects: Arc<Mutex<BTreeMap<String, Vec<u8>>>>,
        gets: Arc<Mutex<BTreeMap<String, usize>>>,
    }

    impl ExportStorage for CountingStorage {
        fn get(&self, key: &str) -> impl Future<Output = Result<Option<Vec<u8>>, String>> + Send {
            let mut g = self.gets.lock().expect("gets");
            let n = g.entry(key.to_owned()).or_insert(0);
            *n = n.saturating_add(1);
            drop(g);
            ready(Ok(self.objects.lock().expect("objs").get(key).cloned()))
        }
        fn put(
            &self,
            key: &str,
            bytes: Vec<u8>,
            create_only: bool,
        ) -> impl Future<Output = Result<bool, String>> + Send {
            let mut o = self.objects.lock().expect("objs");
            if create_only && o.contains_key(key) {
                return ready(Ok(false));
            }
            o.insert(key.to_owned(), bytes);
            ready(Ok(true))
        }
    }

    #[test]
    fn verified_spool_tracks_each_generated_commit() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime");
        assert_hegel(4, |tc| {
            let (commits, width) = draw(&tc, (32u64..96, 1800usize..3000));
            runtime.block_on(verify_spools_prefix_to_disk_with_one_fetch_per_commit(
                commits, width,
            ));
        });
    }

    async fn verify_spools_prefix_to_disk_with_one_fetch_per_commit(commits: u64, width: usize) {
        let def: norn_ir::ObjectTypeDef = serde_json::from_value(
            serde_json::json!({"name": "spool.Item", "properties": [{"id": "note", "type": {"kind": "text"}}]}),
        )
        .expect("def");
        let mut store = HostStore::open_in_memory(Model::from_definitions(&[def], &[]).expect("m"))
            .expect("store");
        let payload = "x".repeat(width);
        let storage = CountingStorage::default();
        let mut pub_exp = StorageExporter::from_storage(storage.clone());

        for seq in 1..=commits {
            store
                .commit(&CommitBatch {
                    world: "main".into(),
                    scope: "org_demo/dev".into(),
                    logical_time: seq.saturating_mul(10),
                    events: vec![norn_ir::RuntimeValue::from(payload.as_str())],
                    ..CommitBatch::default()
                })
                .expect("commit");
            let rec = store.export_record(seq).expect("j").expect("r");
            pub_exp.append(&rec).await.expect("append");
        }
        storage.gets.lock().expect("gets").clear();
        let mut verifier = StorageExporter::from_storage(storage.clone());
        let (manifest, mut spool) = verifier.verify_spooled().await.expect("verify");
        assert_eq!(manifest.head_commit_seq, commits);
        assert!(
            spool.on_disk_bytes() >= commits.saturating_mul(u64::try_from(width).expect("width"))
        );
        assert_eq!(spool.read(1).expect("first").receipt.body.commit_seq, 1);
        assert_eq!(
            spool.read(commits).expect("last").receipt.body.commit_seq,
            commits
        );
        let gets = storage.gets.lock().expect("gets");
        assert_eq!(gets.get(MANIFEST_PATH), Some(&1));
        let fetched: Vec<_> = gets
            .iter()
            .filter(|(k, _)| k.starts_with("commits/"))
            .collect();
        assert_eq!(fetched.len(), usize::try_from(commits).expect("len"));
        assert!(fetched.iter().all(|(_, count)| **count == 1));
    }
}
