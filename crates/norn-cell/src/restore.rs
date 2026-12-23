use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::engine::{NativeEngine, SqlEngine, params};
use crate::export::{ExportError, ExportManifest, ExportRecord, Exporter};
use crate::history::restore_input;
use crate::system::META;
use crate::{CellError, CommitOutcome, HostStore, LedgerHead, Model, StoreOptions};

macro_rules! restore_types { ($($item:item)*) => {$($item)*}; }

restore_types! {
    #[derive(Debug, thiserror::Error)]
    pub enum RestoreError {
        #[error("restore target already exists: {0}")] TargetExists(PathBuf),
        #[error("restore export verification: {0}")] Export(#[from] ExportError),
        #[error("restore requires a nonempty verified export")] EmptyExport,
        #[error("restore model mismatch")] ModelMismatch,
        #[error("restore model definitions mismatch")] ModelDefinitionsMismatch,
        #[error("restore cell identity or scope mismatch")] IdentityMismatch,
        #[error("restore consumed input mismatch at commit {0}")] InputMismatch(u64),
        #[error("restore recomputed receipt mismatch at commit {0}")] ReceiptMismatch(u64),
        #[error("restore recomputed export journal mismatch at commit {0}")] JournalMismatch(u64),
        #[error("restore rebuilt head mismatch")] HeadMismatch,
        #[error("restore would keep commits 1..={proven_through} of {head_commit}; pass the cut ({proven_through}) to accept it")]
        PrefixNotAcknowledged { proven_through: u64, head_commit: u64 },
        #[error("restore cell: {0}")] Cell(#[from] CellError),
        #[error("restore file: {0}")] File(#[from] std::io::Error),
    }
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct RestoreReport { pub manifest: ExportManifest, pub ledger_head: LedgerHead, pub fenced_commands: usize }
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct HistoryDiagnosis { pub head_commit: u64, pub journal_commits: u64, pub proven_through: u64, pub first_unproven: Option<UnprovenEntry> }
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct UnprovenEntry { pub seq: u64, pub commit_seq: u64, pub op: Option<String>, pub reason: String }
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct PrefixRestore { pub diagnosis: HistoryDiagnosis, pub report: RestoreReport }
}

async fn export_prefix(
    records: &[ExportRecord],
    out_dir: &Path,
) -> Result<(Exporter, ExportManifest), RestoreError> {
    let mut exporter = Exporter::local(out_dir)?;
    for record in records {
        exporter.append(record).await?;
    }
    let manifest = exporter.verify().await?;
    Ok((exporter, manifest))
}

impl HostStore<NativeEngine> {
    pub async fn restore_from(
        exporter: &mut Exporter,
        path: &Path,
        model: Model,
        scope: &str,
        bindings: &BTreeMap<String, String>,
        options: StoreOptions,
    ) -> Result<RestoreReport, RestoreError> {
        Self::restore_with_key(exporter, path, model, scope, bindings, options, None).await
    }

    #[allow(
        clippy::too_many_lines,
        reason = "verified replay and atomic no-clobber publication"
    )]
    async fn restore_with_key(
        exporter: &mut Exporter,
        path: &Path,
        model: Model,
        scope: &str,
        bindings: &BTreeMap<String, String>,
        options: StoreOptions,
        receipt_key: Option<zeroize::Zeroizing<[u8; 32]>>,
    ) -> Result<RestoreReport, RestoreError> {
        let expected_id = crate::cell_identity::from_bindings(bindings)
            .map_err(|_err| RestoreError::IdentityMismatch)?
            .ok_or(RestoreError::IdentityMismatch)?;
        let (manifest, records) = exporter.verify_records().await?;
        refuse_existing(path)?;
        if manifest.head_commit_seq == 0 {
            return Err(RestoreError::EmptyExport);
        }
        for r in &records {
            crate::fork_evidence::verify_main_export_record(r)?;
        }
        admit_records(&records)?;
        if manifest.ddl_hash != model.ddl_hash() {
            return Err(RestoreError::ModelMismatch);
        }
        if manifest.model_hash != model.model_hash() {
            return Err(RestoreError::ModelDefinitionsMismatch);
        }
        if manifest.scope != scope
            || &manifest.bindings != bindings
            || bindings.get("scope").is_some_and(|b| b != scope)
        {
            return Err(RestoreError::IdentityMismatch);
        }
        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let staging = tempfile::tempdir_in(parent)?;
        let file = tempfile::NamedTempFile::new_in(staging.path())?;
        let first = records.first().ok_or(RestoreError::EmptyExport)?;
        let initial = first
            .initial_model
            .as_ref()
            .or_else(|| first.definition_install.as_ref().map(|i| &i.model))
            .ok_or(RestoreError::ModelDefinitionsMismatch)?;
        let mut store = Self::from_retained_engine(
            NativeEngine::open(file.path(), options)?,
            Model::from_retained_snapshot(initial)?,
            &expected_id,
        )?;
        store.require_cell_id(&expected_id)?;
        for record in &records {
            let seq = record.receipt.body.commit_seq;
            for (k, v) in &record.bindings {
                store.bind(k, v)?;
            }
            if let Some(install) = &record.definition_install {
                if store.install_retained_definitions(record)? != install.installed {
                    return Err(RestoreError::ReceiptMismatch(seq));
                }
            } else {
                if record.ddl_hash != store.model().ddl_hash()
                    || record.model_hash != store.model().model_hash()
                    || record.ddl_sql != store.model().ddl_sql()
                {
                    return Err(RestoreError::ModelDefinitionsMismatch);
                }
                restore_input(&mut store, record).map_err(|e| {
                    if let CellError::HistoricalValueUnproven(_) = e {
                        RestoreError::InputMismatch(seq)
                    } else {
                        RestoreError::Cell(e)
                    }
                })?;
                let outcome = store.commit_retained_batch(record)?;
                if !matches!(outcome, CommitOutcome::Committed(_))
                    || outcome.receipt() != &record.receipt
                {
                    return Err(RestoreError::ReceiptMismatch(seq));
                }
            }
            if store.export_record(seq)?.as_ref() != Some(record) {
                return Err(RestoreError::JournalMismatch(seq));
            }
        }
        drop(records);
        store.admit_reconstructed_model()?;
        let ledger_head = store.read().verify_ledger()?;
        let rebuilt_hash = store
            .export_record(ledger_head.commits)?
            .ok_or(RestoreError::HeadMismatch)?
            .hash()?;
        if ledger_head.commits != manifest.head_commit_seq
            || ledger_head.seq != manifest.head_ledger_seq
            || ledger_head.hash != manifest.head_ledger_hash
            || rebuilt_hash != manifest.head_hash
        {
            return Err(RestoreError::HeadMismatch);
        }
        let pending = store.read().pending_commands()?;
        let fenced_commands = pending.len();
        for cmd in pending {
            store.conn.execute(
                &format!("INSERT INTO \"{META}\" (\"key\",\"value\") VALUES (?1,?2)"),
                params![
                    format!("restore:perform_fence:{}", cmd.command.command_id),
                    cmd.command.generation.to_string()
                ],
            )?;
            crate::outbox_ledger::record_restore_fence(
                &store.conn,
                &cmd.command.command_id,
                cmd.command.generation,
                ledger_head.commits,
            )?;
        }
        if let Some(key) = receipt_key {
            store.insert_receipt_key(&key)?;
        }
        store.conn.close()?;
        file.as_file().sync_all()?;
        refuse_existing(path)?;
        file.persist_noclobber(path).map_err(|e| {
            if e.error.kind() == std::io::ErrorKind::AlreadyExists {
                RestoreError::TargetExists(path.to_owned())
            } else {
                RestoreError::File(e.error)
            }
        })?;
        Ok(RestoreReport {
            manifest,
            ledger_head,
            fenced_commands,
        })
    }

    pub fn diagnose_history(source: &Path) -> Result<HistoryDiagnosis, CellError> {
        diagnose(&NativeEngine::open_read_only(source)?).map(|(d, _)| d)
    }

    pub async fn restore_proven_prefix(
        source: &Path,
        target: &Path,
        staging: &Path,
        through: Option<u64>,
        options: StoreOptions,
    ) -> Result<PrefixRestore, RestoreError> {
        let ((diagnosis, records), receipt_key) = {
            let engine = NativeEngine::open_read_only(source)?;
            engine.read_snapshot(|| Ok((diagnose(&engine)?, Self::read_receipt_key(&engine)?)))?
        };
        let ack = match through {
            None => {
                diagnosis.proven_through == diagnosis.head_commit
                    && diagnosis.first_unproven.is_none()
            }
            Some(cut) => cut == diagnosis.proven_through,
        };
        if !ack {
            return Err(RestoreError::PrefixNotAcknowledged {
                proven_through: diagnosis.proven_through,
                head_commit: diagnosis.head_commit,
            });
        }
        let prefix = proven_slice(&diagnosis, &records)?;
        admit_records(prefix)?;
        let (mut exporter, manifest) = export_prefix(prefix, staging).await?;
        let model = latest_model(prefix)?;
        if model.model_hash() != manifest.model_hash {
            return Err(RestoreError::ModelDefinitionsMismatch);
        }
        let report = Self::restore_with_key(
            &mut exporter,
            target,
            model,
            &manifest.scope,
            &manifest.bindings,
            options,
            receipt_key,
        )
        .await?;
        Ok(PrefixRestore { diagnosis, report })
    }

    pub fn backup_proven_prefix_sync(
        source: &Path,
        out_dir: &Path,
    ) -> Result<(HistoryDiagnosis, ExportManifest), RestoreError> {
        let (diagnosis, records) = diagnose(&NativeEngine::open_read_only(source)?)?;
        let prefix = proven_slice(&diagnosis, &records)?;
        let (_, manifest) = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?
            .block_on(export_prefix(prefix, out_dir))?;
        Ok((diagnosis, manifest))
    }

    pub fn restore_proven_prefix_sync(
        source: &Path,
        target: &Path,
        staging: &Path,
        through: Option<u64>,
        options: StoreOptions,
    ) -> Result<PrefixRestore, RestoreError> {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?
            .block_on(Self::restore_proven_prefix(
                source, target, staging, through, options,
            ))
    }
}

fn admit_records(records: &[ExportRecord]) -> Result<(), CellError> {
    for record in records {
        crate::engine_release::admit_export(
            record.storage_version.as_option(),
            crate::engine_release::EXPORT_READER,
        )?;
    }
    Ok(())
}

fn proven_slice<'a>(
    diagnosis: &HistoryDiagnosis,
    records: &'a [ExportRecord],
) -> Result<&'a [ExportRecord], RestoreError> {
    if diagnosis.proven_through == 0 {
        return Err(RestoreError::EmptyExport);
    }
    records
        .get(..usize::try_from(diagnosis.proven_through).unwrap_or(usize::MAX))
        .ok_or(RestoreError::EmptyExport)
}

fn diagnose(engine: &NativeEngine) -> Result<(HistoryDiagnosis, Vec<ExportRecord>), CellError> {
    engine.read_snapshot(|| {
        crate::engine_release::admission(engine)?;
        let mut records = Vec::new();
        while let Some(r) = crate::export_journal::read_record(
            engine,
            u64::try_from(records.len())
                .unwrap_or(u64::MAX)
                .saturating_add(1),
        )? {
            records.push(r);
        }
        let model = latest_model(&records)?;
        let pass = std::cell::RefCell::default();
        let reader =
            crate::read::HostReader::new(engine, &model).with_transaction_verified_receipts(&pass);
        let mut head_commit = 0_u64;
        for table in [
            crate::system::RECEIPT,
            crate::system::LEDGER,
            "_norn_export_journal",
            "_norn_clock",
        ] {
            let max: Option<i64> = engine.query_optional(
                &format!("SELECT COALESCE(MAX(\"commit_seq\"),0) FROM \"{table}\""),
                params![],
                |r| r.get(0),
            )?;
            head_commit = head_commit.max(crate::read::to_u64(max.unwrap_or(0), "commit_seq")?);
        }
        let journal_commits = u64::try_from(records.len()).unwrap_or(u64::MAX);
        let (raw_through, first_unproven) = match reader.first_unproven_entry()? {
            None => (head_commit.min(journal_commits), None),
            Some((entry, err)) => (
                entry.commit_seq.saturating_sub(1).min(journal_commits),
                Some(UnprovenEntry {
                    seq: entry.seq,
                    commit_seq: entry.commit_seq,
                    op: entry
                        .event
                        .get("op")
                        .and_then(norn_ir::RuntimeValue::as_str)
                        .map(str::to_owned),
                    reason: err.to_string(),
                }),
            ),
        };
        let mut proven_through = raw_through;
        while proven_through > 0 {
            let Ok(idx) = usize::try_from(proven_through.saturating_sub(1)) else {
                break;
            };
            if records.get(idx).is_some_and(|r| {
                r.receipt
                    .body
                    .atomic_through
                    .is_some_and(|end| end > proven_through)
            }) {
                proven_through = proven_through.saturating_sub(1);
            } else {
                break;
            }
        }
        Ok((
            HistoryDiagnosis {
                head_commit,
                journal_commits,
                proven_through,
                first_unproven,
            },
            records,
        ))
    })
}

fn latest_model(records: &[ExportRecord]) -> Result<Model, CellError> {
    let snap = records
        .iter()
        .rev()
        .find_map(|r| {
            r.definition_install
                .as_ref()
                .map(|i| &i.model)
                .or(r.initial_model.as_ref())
        })
        .ok_or_else(|| {
            CellError::HistoricalValueUnproven("the journal retains no model".to_owned())
        })?;
    Model::from_retained_snapshot(snap)
}

fn refuse_existing(path: &Path) -> Result<(), RestoreError> {
    for suffix in ["", "-wal", "-shm", "-journal"] {
        let mut name = path.as_os_str().to_owned();
        name.push(suffix);
        let candidate = PathBuf::from(name);
        match std::fs::symlink_metadata(&candidate) {
            Ok(_) => return Err(RestoreError::TargetExists(candidate)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
    }
    Ok(())
}
