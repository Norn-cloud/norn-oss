use std::collections::BTreeMap;
#[cfg(feature = "native")]
use std::path::Path;
#[cfg(feature = "native")]
use std::sync::Arc;

use norn_ir::RuntimeValue as Value;
#[cfg(feature = "native")]
use object_store::{
    ObjectStore, ObjectStoreExt as _, PutMode, PutOptions, local::LocalFileSystem,
    path::Path as ObjectPath,
};
use serde::{Deserialize, Serialize};

use crate::codec::{canonical_json, hash_json};
use crate::read::entry_hash;
use crate::system::{GENESIS_HASH, STORE_FORMAT};
use crate::{
    CellError, CommitBatch, DefinitionInstallRecord, InstalledDefinitionSet, LedgerEntry, Model,
    Receipt,
};

mod column_defaults;
mod optional_fields;
pub(crate) use column_defaults::ColumnDefaults;
#[cfg(feature = "native")]
pub(crate) use column_defaults::{ColumnDefault, TableDefaults};
pub use optional_fields::{ExportInitialModel, ExportStorageVersion};
pub(crate) use optional_fields::{ExportInitialModelRef, is_legacy_storage_version};

pub const EXPORT_FORMAT: &str = "norn.cell.export/5";
pub const MANIFEST_PATH: &str = "manifest.json";
pub const OMITTED_PATH: &str = "omitted.json";
pub const OMITTED: &[&str] = &["actionSight"];
const OMITTED_FORMAT: &str = "norn.cell.export.omitted/1";

macro_rules! export_dto {
    ($( $(#[derive($($extra:path),*)])? pub struct $n:ident { $( $(#[$fm:meta])* pub $f:ident : $t:ty ),* $(,)? } )*) => {$(
        #[derive(Debug, Clone, PartialEq, Serialize, Deserialize $(, $($extra),*)?)]
        #[serde(rename_all = "camelCase", deny_unknown_fields)]
        pub struct $n { $( $(#[$fm])* pub $f: $t ),* }
    )*};
}

export_dto! {
    pub struct ExportRecord {
        pub format: String, pub store_format: String, pub ddl_hash: String, pub model_hash: String,
        pub ddl_sql: String, pub bindings: BTreeMap<String, String>, pub previous: String, pub batch: CommitBatch,
        #[serde(default, skip_serializing_if = "Option::is_none")] pub quantity_input: Option<Value>,
        pub receipt: Receipt, pub entries: Vec<LedgerEntry>, pub consumed_input: Option<Value>,
        #[serde(default, skip_serializing_if = "Option::is_none")] pub definition_install: Option<DefinitionInstallRecord>,
        #[serde(default, skip_serializing_if = "ExportInitialModel::is_none")] pub initial_model: ExportInitialModel,
        #[serde(default, skip_serializing_if = "is_legacy_storage_version")] pub storage_version: ExportStorageVersion,
    }
    #[derive(Eq)]
    pub struct ExportManifest {
        pub store_format: String, pub format: String, pub head_commit_seq: u64, pub head_hash: String,
        pub head_ledger_seq: u64, pub head_ledger_hash: String, pub ddl_hash: String, pub model_hash: String,
        pub definitions_version: u64, pub bindings: BTreeMap<String, String>, pub scope: String,
        #[serde(default, skip_serializing_if = "Option::is_none")] pub column_defaults: Option<String>,
    }
}

impl ExportRecord {
    pub fn hash(&self) -> Result<String, CellError> {
        hash_json(self)
    }

    pub fn bytes(&self) -> Result<Vec<u8>, CellError> {
        Ok(canonical_json(self)?.into_bytes())
    }

    fn reject_fork_evidence(&self) -> Result<(), ExportError> {
        let body = &self.receipt.body;
        if body.fork_pin.is_some()
            || body.written.iter().any(|r| r.fork_world.is_some())
            || self.entries.iter().any(|e| e.fork_pin.is_some())
        {
            return Err(ExportError::Cell(CellError::ForkEvidenceForbidden));
        }
        Ok(())
    }

    pub fn advance(&self, head: &ExportManifest) -> Result<ExportManifest, ExportError> {
        self.reject_fork_evidence()?;
        let body = &self.receipt.body;
        let invalid = |s: &str| ExportError::Invalid(s.to_owned());
        if self.format != EXPORT_FORMAT
            || !supported_store_format(&self.store_format)
            || !supported_store_format(&head.store_format)
            || (head.head_commit_seq != 0
                && self.store_format != head.store_format
                && !(head.store_format == crate::system::LEGACY_STORE_FORMAT
                    && self.store_format == STORE_FORMAT))
        {
            return Err(ExportError::UnsupportedFormat);
        }
        if crate::cell_identity::from_bindings(&self.bindings)
            .ok()
            .flatten()
            .is_none()
        {
            return Err(ExportError::IdentityMismatch);
        }
        if self.ddl_hash != hash_json(&self.ddl_sql)? {
            return Err(invalid("DDL hash mismatch"));
        }
        if body.commit_seq != increment(head.head_commit_seq)? || self.previous != head.head_hash {
            return Err(ExportError::SequenceMismatch);
        }
        if head.head_commit_seq != 0
            && (head.bindings != self.bindings || head.scope != self.batch.scope)
        {
            return Err(ExportError::IdentityMismatch);
        }
        self.verify_definition_state(head)?;
        let expected_intent = self
            .quantity_input
            .as_ref()
            .map(|input| crate::quantity::retry_identity(input, body.definitions_version))
            .transpose()?;
        if body.request_hash != hash_json(&self.batch)?
            || self.receipt.hash != hash_json(body)?
            || body.world != self.batch.world
            || body.logical_time != self.batch.logical_time
            || body.idempotency_key != self.batch.idempotency_key
            || body.quantity != self.batch.quantity
            || body.quantity_intent != self.batch.quantity_intent
            || body.quantity.is_some() != self.quantity_input.is_some()
            || body.quantity_intent != expected_intent
            || body.quantity.is_some() != body.quantity_result.is_some()
            || body.consumed != self.batch.consumes
            || body.first_event_seq != increment(head.head_ledger_seq)?
            || body.event_count
                != u64::try_from(self.entries.len())
                    .map_err(|_err| invalid("event count overflow"))?
            || self.entries.len() != self.batch.events.len()
            || self.batch.consumes.is_some() != self.consumed_input.is_some()
        {
            return Err(ExportError::ReceiptMismatch);
        }
        let (mut seq, mut hash) = (head.head_ledger_seq, head.head_ledger_hash.clone());
        for (entry, event) in self.entries.iter().zip(&self.batch.events) {
            seq = increment(seq)?;
            if entry.seq != seq
                || entry.commit_seq != body.commit_seq
                || entry.world != body.world
                || entry.event != *event
                || entry.prev_hash != hash
                || entry.hash != entry_hash(seq, body.commit_seq, &body.world, event, &hash)?
            {
                return Err(ExportError::LedgerMismatch);
            }
            hash.clone_from(&entry.hash);
        }
        if hash != body.ledger_head {
            return Err(ExportError::ReceiptMismatch);
        }
        self.manifest_at(seq)
    }

    pub fn validate_manifest(&self, manifest: &ExportManifest) -> Result<(), ExportError> {
        self.reject_fork_evidence()?;
        if self.receipt.body.is_incomplete_atomic_frontier() {
            return Err(ExportError::Invalid(
                "export manifest points inside an incomplete atomic definition-install backfill"
                    .to_owned(),
            ));
        }
        let ledger_seq = match self.entries.last() {
            Some(e) => e.seq,
            None => self
                .receipt
                .body
                .first_event_seq
                .checked_sub(1)
                .ok_or(ExportError::LedgerMismatch)?,
        };
        if self.manifest_at(ledger_seq)?.naming(manifest) != *manifest {
            return Err(ExportError::ManifestMismatch);
        }
        Ok(())
    }

    fn manifest_at(&self, ledger_seq: u64) -> Result<ExportManifest, ExportError> {
        let b = &self.receipt.body;
        Ok(ExportManifest {
            format: EXPORT_FORMAT.to_owned(),
            store_format: self.store_format.clone(),
            head_commit_seq: b.commit_seq,
            head_hash: self.hash()?,
            head_ledger_seq: ledger_seq,
            head_ledger_hash: b.ledger_head.clone(),
            ddl_hash: self.ddl_hash.clone(),
            model_hash: self.model_hash.clone(),
            definitions_version: b.definitions_version,
            bindings: self.bindings.clone(),
            scope: self.batch.scope.clone(),
            column_defaults: None,
        })
    }

    fn verify_definition_state(&self, head: &ExportManifest) -> Result<(), ExportError> {
        let body = &self.receipt.body;
        let invalid = |s: &str| ExportError::Invalid(s.to_owned());
        if head.head_commit_seq != 0 && self.initial_model.is_some() {
            return Err(invalid("initial model appears after export genesis"));
        }
        let Some(install) = &self.definition_install else {
            if body.definitions_version != head.definitions_version {
                return Err(ExportError::ReceiptMismatch);
            }
            if head.head_commit_seq == 0 {
                let snap = self
                    .initial_model
                    .as_ref()
                    .ok_or_else(|| invalid("version-zero genesis lacks its typed initial model"))?;
                let model = Model::from_initial_snapshot(snap, &self.model_hash)?;
                if self.model_hash != model.model_hash()
                    || self.ddl_hash != model.ddl_hash()
                    || self.ddl_sql != model.ddl_sql()
                {
                    return Err(ExportError::IdentityMismatch);
                }
            } else if head.ddl_hash != self.ddl_hash || head.model_hash != self.model_hash {
                return Err(ExportError::IdentityMismatch);
            }
            return Ok(());
        };
        if self.initial_model.is_some() {
            return Err(invalid("an install may not also supply an initial model"));
        }
        let inst = &install.installed;
        let model = Model::from_retained_install(install)?;
        if inst.version != increment(head.definitions_version)?
            || body.definitions_version != inst.version
            || inst.commit_seq != body.commit_seq
            || inst.installed_at != body.logical_time
            || inst.model_hash != model.model_hash()
            || inst.ddl_hash != model.ddl_hash()
            || self.model_hash != model.model_hash()
            || self.ddl_hash != model.ddl_hash()
            || self.ddl_sql != model.ddl_sql()
        {
            return Err(invalid(
                "typed definitions installation disagrees with its model or receipt",
            ));
        }
        let canonical = Value::from_json_text(&inst.canonical_set)
            .map_err(|e| invalid(&format!("installed artifact set is invalid: {e}")))?;
        if !matches!(canonical, Value::Array(_))
            || canonical
                .canonical_json()
                .map_err(|e| invalid(&e.to_string()))?
                != inst.canonical_set.as_bytes()
            || inst.receipt_sha256.len() != 64
            || !inst
                .receipt_sha256
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        {
            return Err(invalid(
                "installed artifact set or checker digest is not canonical",
            ));
        }
        if let Some(r) = &inst.admission_receipt {
            crate::store::verify_admission_receipt(r, &inst.receipt_sha256)?;
        }
        if install.readmission.is_some() && inst.admission_receipt.is_none() {
            return Err(invalid(
                "definition readmission lacks its canonical admission receipt",
            ));
        }
        let prev = (head.definitions_version != 0).then_some(head.definitions_version);
        let event = crate::store::definition_event(
            inst.version,
            prev,
            &inst.receipt_sha256,
            &inst.registry,
            &install.diff,
            install.readmission.as_ref(),
        )?;
        if !crate::quantity::install::verify_record(self, event)? || self.consumed_input.is_some() {
            return Err(invalid(
                "typed installation is not the exclusive install commit",
            ));
        }
        Ok(())
    }
}

fn increment(seq: u64) -> Result<u64, ExportError> {
    seq.checked_add(1)
        .ok_or_else(|| ExportError::Invalid("export sequence overflow".to_owned()))
}

fn advance_atomic_state(
    pending: Option<u64>,
    record: &ExportRecord,
) -> Result<Option<u64>, ExportError> {
    let seq = record.receipt.body.commit_seq;
    match (pending, record.receipt.body.atomic_through.as_option()) {
        (None, None) => Ok(None),
        (None, Some(end)) if record.definition_install.is_some() && end > seq => Ok(Some(end)),
        (Some(exp), Some(end))
            if record.definition_install.is_none() && end == exp && seq <= exp =>
        {
            Ok((seq < exp).then_some(exp))
        }
        _ => Err(ExportError::Invalid(
            "inconsistent atomic definition-install backfill span".to_owned(),
        )),
    }
}

impl Default for ExportManifest {
    fn default() -> Self {
        Self {
            format: EXPORT_FORMAT.to_owned(),
            store_format: STORE_FORMAT.to_owned(),
            head_commit_seq: 0,
            head_hash: GENESIS_HASH.to_owned(),
            head_ledger_seq: 0,
            head_ledger_hash: GENESIS_HASH.to_owned(),
            ddl_hash: String::new(),
            model_hash: String::new(),
            definitions_version: 0,
            bindings: BTreeMap::new(),
            scope: String::new(),
            column_defaults: None,
        }
    }
}

impl ExportManifest {
    fn naming(self, stated: &Self) -> Self {
        Self {
            column_defaults: stated.column_defaults.clone(),
            ..self
        }
    }

    pub fn bytes(&self) -> Result<Vec<u8>, CellError> {
        Ok(canonical_json(self)?.into_bytes())
    }

    pub fn from_bytes(bytes: Option<&[u8]>) -> Result<Self, ExportError> {
        let manifest = bytes
            .map(crate::codec::from_json_bytes::<Self>)
            .transpose()?
            .unwrap_or_default();
        if manifest.format != EXPORT_FORMAT || !supported_store_format(&manifest.store_format) {
            return Err(ExportError::UnsupportedFormat);
        }
        if manifest.head_commit_seq == 0 {
            let mut empty = Self::default();
            empty.store_format.clone_from(&manifest.store_format);
            if manifest != empty {
                return Err(ExportError::ManifestMismatch);
            }
        }
        Ok(manifest)
    }
}

fn supported_store_format(format: &str) -> bool {
    format == STORE_FORMAT || format == crate::system::LEGACY_STORE_FORMAT
}

macro_rules! export_errors {
    ($( $(#[$attr:meta])+ $v:ident $( ( $(#[$pm:meta])? $t:ty ) )? ),* $(,)?) => {
        #[derive(Debug, thiserror::Error)]
        pub enum ExportError {
            $( $(#[$attr])+ $v $( ( $(#[$pm])? $t ) )?, )*
        }
    };
}

export_errors! {
    #[error("unsupported export or cell-store format")] UnsupportedFormat,
    #[error("commit sequence gap or export hash-chain mismatch")] SequenceMismatch,
    #[error("export belongs to another model or cell scope")] IdentityMismatch,
    #[error("commit batch, receipt, or event span mismatch")] ReceiptMismatch,
    #[error("ledger event hash-chain mismatch")] LedgerMismatch,
    #[error("export genesis mismatch")] GenesisMismatch,
    #[error("manifest head or identity mismatch")] ManifestMismatch,
    #[error("content address mismatch")] ContentAddressMismatch,
    #[error("the export's list of column defaults {0}")] ColumnDefaults(&'static str),
    #[error("object storage: {0}")] Storage(String),
    #[cfg(feature = "native")] #[error("export directory: {0}")] Directory(#[from] std::io::Error),
    #[error("cell export record: {0}")] Cell(#[from] CellError),
    #[error("export JSON: {0}")] Json(#[from] serde_json::Error),
    #[error("invalid export: {0}")] Invalid(String),
}

#[allow(
    async_fn_in_trait,
    reason = "wasm futures are isolate-local; native retains Send"
)]
pub trait ExportStorage {
    #[cfg(target_arch = "wasm32")]
    async fn get(&self, key: &str) -> Result<Option<Vec<u8>>, String>;
    #[cfg(not(target_arch = "wasm32"))]
    fn get(
        &self,
        key: &str,
    ) -> impl std::future::Future<Output = Result<Option<Vec<u8>>, String>> + Send;
    #[cfg(target_arch = "wasm32")]
    async fn put(&self, key: &str, bytes: Vec<u8>, create_only: bool) -> Result<bool, String>;
    #[cfg(not(target_arch = "wasm32"))]
    fn put(
        &self,
        key: &str,
        bytes: Vec<u8>,
        create_only: bool,
    ) -> impl std::future::Future<Output = Result<bool, String>> + Send;
}

pub struct StorageExporter<S> {
    storage: S,
    head: Option<ExportManifest>,
    staged: Option<(ExportManifest, u64)>,
    omitted_stated: bool,
}

impl<S> std::fmt::Debug for StorageExporter<S> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StorageExporter")
            .field("head", &self.head)
            .field("staged", &self.staged)
            .finish_non_exhaustive()
    }
}

impl<S> StorageExporter<S> {
    #[must_use]
    pub const fn from_storage(storage: S) -> Self {
        Self {
            storage,
            head: None,
            staged: None,
            omitted_stated: false,
        }
    }
    #[must_use]
    pub const fn checkpoint(&self) -> Option<&ExportManifest> {
        self.head.as_ref()
    }
}

impl<S: ExportStorage> StorageExporter<S> {
    async fn read_manifest(&self) -> Result<ExportManifest, ExportError> {
        ExportManifest::from_bytes(
            self.storage
                .get(MANIFEST_PATH)
                .await
                .map_err(ExportError::Storage)?
                .as_deref(),
        )
    }

    pub async fn resume_from_journal(
        &mut self,
        record_at: impl FnOnce(u64) -> Result<Option<ExportRecord>, CellError>,
    ) -> Result<ExportManifest, ExportError> {
        (self.head, self.staged) = (None, None);
        let manifest = self.read_manifest().await?;
        if manifest.head_commit_seq != 0 {
            let record =
                record_at(manifest.head_commit_seq)?.ok_or(ExportError::SequenceMismatch)?;
            record.validate_manifest(&manifest)?;
            if self.load_record(&manifest.head_hash).await? != record {
                return Err(ExportError::IdentityMismatch);
            }
            self.load_column_defaults(&manifest).await?;
        }
        self.head = Some(manifest.clone());
        Ok(manifest)
    }

    pub async fn verify(&mut self) -> Result<ExportManifest, ExportError> {
        self.verify_records().await.map(|(m, _, _)| m)
    }

    pub(crate) async fn verify_records(
        &mut self,
    ) -> Result<(ExportManifest, Vec<ExportRecord>, Option<ColumnDefaults>), ExportError> {
        (self.head, self.staged) = (None, None);
        let manifest = self.read_manifest().await?;
        let (mut address, mut expected_seq, mut records) = (
            manifest.head_hash.clone(),
            manifest.head_commit_seq,
            Vec::new(),
        );
        while expected_seq != 0 {
            let record = self.load_record(&address).await?;
            if record.receipt.body.commit_seq != expected_seq {
                return Err(ExportError::SequenceMismatch);
            }
            address.clone_from(&record.previous);
            records.push(record);
            expected_seq = expected_seq
                .checked_sub(1)
                .ok_or_else(|| ExportError::Invalid("export sequence underflow".to_owned()))?;
        }
        if address != GENESIS_HASH {
            return Err(ExportError::GenesisMismatch);
        }
        records.reverse();
        let mut verified = ExportManifest {
            store_format: manifest.store_format.clone(),
            ..ExportManifest::default()
        };
        let mut pending_atomic = None;
        for record in &records {
            verified = record.advance(&verified)?;
            pending_atomic = advance_atomic_state(pending_atomic, record)?;
        }
        if pending_atomic.is_some() {
            return Err(ExportError::Invalid(
                "export ends inside an incomplete atomic definition-install backfill".to_owned(),
            ));
        }
        let verified = verified.naming(&manifest);
        if verified != manifest {
            return Err(ExportError::ManifestMismatch);
        }
        let column_defaults = self.load_column_defaults(&verified).await?;
        self.head = Some(verified.clone());
        Ok((verified, records, column_defaults))
    }

    pub async fn active_definitions(
        &mut self,
    ) -> Result<Option<InstalledDefinitionSet>, ExportError> {
        let (manifest, records, _) = self.verify_records().await?;
        if manifest.definitions_version == 0 {
            return Ok(None);
        }
        for record in records.into_iter().rev() {
            if let Some(install) = record.definition_install {
                if install.installed.version != manifest.definitions_version {
                    return Err(ExportError::Invalid(
                        "active exported definitions disagree with the manifest".to_owned(),
                    ));
                }
                return Ok(Some(install.installed));
            }
        }
        Err(ExportError::Invalid(
            "active exported definitions have no installation record".to_owned(),
        ))
    }

    async fn load_column_defaults(
        &self,
        manifest: &ExportManifest,
    ) -> Result<Option<ColumnDefaults>, ExportError> {
        let Some(hash) = &manifest.column_defaults else {
            return Ok(None);
        };
        let bytes = self
            .storage
            .get(&column_defaults::key(hash)?)
            .await
            .map_err(ExportError::Storage)?
            .ok_or(ExportError::ColumnDefaults("is missing"))?;
        ColumnDefaults::read(hash, &manifest.head_hash, &bytes).map(Some)
    }

    async fn load_record(&self, hash: &str) -> Result<ExportRecord, ExportError> {
        let key = object_key(hash)?;
        let bytes = self
            .storage
            .get(&key)
            .await
            .map_err(ExportError::Storage)?
            .ok_or_else(|| ExportError::Storage(format!("missing object {key}")))?;
        let record: ExportRecord = crate::codec::from_json_bytes(&bytes)?;
        if record.hash()? != hash || record.bytes()?.as_slice() != bytes.as_slice() {
            return Err(ExportError::ContentAddressMismatch);
        }
        Ok(record)
    }

    async fn state_omitted(&mut self) -> Result<(), ExportError> {
        if !self.omitted_stated {
            let stated = serde_json::json!({"format": OMITTED_FORMAT, "omitted": OMITTED});
            let bytes = canonical_json(&stated)?.into_bytes();
            let _created = self
                .storage
                .put(OMITTED_PATH, bytes, true)
                .await
                .map_err(ExportError::Storage)?;
            self.omitted_stated = true;
        }
        Ok(())
    }

    pub async fn append(&mut self, record: &ExportRecord) -> Result<ExportManifest, ExportError> {
        let published_head = match &self.head {
            Some(head) => head.clone(),
            None => self.verify().await?,
        };
        let (effective_head, pending_atomic) = match &self.staged {
            Some((staged, end)) => (staged.clone(), Some(*end)),
            None => (published_head.clone(), None),
        };
        let Some((next, next_pending)) = self.keep(&effective_head, pending_atomic, record).await?
        else {
            return Ok(published_head);
        };
        self.state_omitted().await?;
        if let Some(end) = next_pending {
            self.staged = Some((next, end));
            return Ok(published_head);
        }
        self.write_manifest(next.clone()).await?;
        Ok(next)
    }

    #[cfg(feature = "native")]
    pub(crate) async fn append_all(
        &mut self,
        records: &[ExportRecord],
        tables: BTreeMap<String, Option<TableDefaults>>,
    ) -> Result<ExportManifest, ExportError> {
        let (mut head, mut pending) = (self.verify().await?, None);
        for record in records {
            if let Some(kept) = self.keep(&head, pending, record).await? {
                (head, pending) = kept;
            }
        }
        if pending.is_some() || head.head_commit_seq == 0 {
            return Err(ExportError::SequenceMismatch);
        }
        self.state_omitted().await?;
        let (hash, bytes) = ColumnDefaults::new(&head.head_hash, tables).stored()?;
        self.put_once(&column_defaults::key(&hash)?, bytes).await?;
        head.column_defaults = Some(hash);
        self.write_manifest(head.clone()).await?;
        Ok(head)
    }

    async fn keep(
        &self,
        head: &ExportManifest,
        pending: Option<u64>,
        record: &ExportRecord,
    ) -> Result<Option<(ExportManifest, Option<u64>)>, ExportError> {
        let hash = record.hash()?;
        if record.receipt.body.commit_seq == head.head_commit_seq && hash == head.head_hash {
            let _ = self.load_record(&hash).await?;
            return Ok(None);
        }
        let next = record.advance(head)?;
        let next_pending = advance_atomic_state(pending, record)?;
        self.put_once(&object_key(&hash)?, record.bytes()?).await?;
        Ok(Some((next, next_pending)))
    }

    async fn put_once(&self, key: &str, bytes: Vec<u8>) -> Result<(), ExportError> {
        if self
            .storage
            .put(key, bytes.clone(), true)
            .await
            .map_err(ExportError::Storage)?
        {
            return Ok(());
        }
        let existing = self
            .storage
            .get(key)
            .await
            .map_err(ExportError::Storage)?
            .ok_or_else(|| ExportError::Storage(format!("missing existing object {key}")))?;
        if existing.as_slice() != bytes.as_slice() {
            return Err(ExportError::Invalid(
                "immutable export object differs".to_owned(),
            ));
        }
        Ok(())
    }

    async fn write_manifest(&mut self, next: ExportManifest) -> Result<(), ExportError> {
        if !self
            .storage
            .put(MANIFEST_PATH, next.bytes()?, false)
            .await
            .map_err(ExportError::Storage)?
        {
            return Err(ExportError::Storage(
                "manifest was not published".to_owned(),
            ));
        }
        self.staged = None;
        self.head = Some(next);
        Ok(())
    }
}

#[cfg(feature = "native")]
#[derive(Debug)]
pub struct NativeExportStorage {
    storage: Arc<dyn ObjectStore>,
}

#[cfg(feature = "native")]
impl ExportStorage for NativeExportStorage {
    async fn get(&self, key: &str) -> Result<Option<Vec<u8>>, String> {
        match self.storage.get(&ObjectPath::from(key)).await {
            Ok(r) => r
                .bytes()
                .await
                .map(|b| Some(b.to_vec()))
                .map_err(|e| e.to_string()),
            Err(object_store::Error::NotFound { .. }) => Ok(None),
            Err(e) => Err(e.to_string()),
        }
    }
    async fn put(&self, key: &str, bytes: Vec<u8>, create_only: bool) -> Result<bool, String> {
        let path = ObjectPath::from(key);
        if create_only {
            match self
                .storage
                .put_opts(
                    &path,
                    bytes.into(),
                    PutOptions {
                        mode: PutMode::Create,
                        ..PutOptions::default()
                    },
                )
                .await
            {
                Ok(_) => Ok(true),
                Err(object_store::Error::AlreadyExists { .. }) => Ok(false),
                Err(e) => Err(e.to_string()),
            }
        } else {
            self.storage
                .put(&path, bytes.into())
                .await
                .map(|_| true)
                .map_err(|e| e.to_string())
        }
    }
}

#[cfg(feature = "native")]
pub type Exporter = StorageExporter<NativeExportStorage>;

#[cfg(feature = "native")]
impl StorageExporter<NativeExportStorage> {
    #[must_use]
    pub fn new(storage: Arc<dyn ObjectStore>) -> Self {
        Self::from_storage(NativeExportStorage { storage })
    }
    pub fn local(path: &Path) -> Result<Self, ExportError> {
        std::fs::create_dir_all(path)?;
        let storage = LocalFileSystem::new_with_prefix(path)
            .map_err(|e| ExportError::Storage(e.to_string()))?
            .with_fsync(true);
        Ok(Self::new(Arc::new(storage)))
    }
}

#[cfg(feature = "native")]
pub(crate) fn free_beside(path: &Path) -> Result<(), String> {
    let _place = beside(path)?;
    match std::fs::symlink_metadata(path) {
        Ok(_) => Err("it already exists".to_owned()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.to_string()),
    }
}

#[cfg(feature = "native")]
fn beside(path: &Path) -> Result<(NativeExportStorage, &str), String> {
    let name = path
        .file_name()
        .and_then(std::ffi::OsStr::to_str)
        .filter(|name| ObjectPath::from(*name).as_ref() == *name)
        .ok_or_else(|| "the file name has characters it can't keep".to_owned())?;
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let storage = LocalFileSystem::new_with_prefix(parent)
        .map_err(|error| error.to_string())?
        .with_fsync(true);
    let storage = NativeExportStorage {
        storage: Arc::new(storage),
    };
    Ok((storage, name))
}

#[cfg(feature = "native")]
pub(crate) async fn create_beside(path: &Path, bytes: Vec<u8>) -> Result<(), String> {
    let (storage, name) = beside(path)?;
    if storage.put(name, bytes, true).await? {
        Ok(())
    } else {
        Err("it already exists".to_owned())
    }
}

pub fn object_key(hash: &str) -> Result<String, ExportError> {
    address("commits", hash)
}

fn address(folder: &str, hash: &str) -> Result<String, ExportError> {
    if hash.len() != 64
        || !hash
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return Err(ExportError::Invalid("invalid content address".to_owned()));
    }
    Ok(format!("{folder}/{hash}.json"))
}

#[cfg(feature = "native")]
pub fn object_path(hash: &str) -> Result<ObjectPath, ExportError> {
    object_key(hash).map(ObjectPath::from)
}
