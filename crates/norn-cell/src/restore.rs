use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use crate::added_fields::{
    AddedField, AddedFields, ReplayedDefaults, TableDrop, listed, read_tables, table_names,
};
use crate::companion::{CompanionContent, CompanionKey};
use crate::engine::{NativeEngine, SqlEngine, params};
use crate::export::{
    ColumnDefaults, ExportError, ExportManifest, ExportRecord, Exporter, TableDefaults,
};
use crate::history::restore_input;
use crate::migration::v2_laws::{SavedRecordsUnderLaws, saved_records_under_laws};
use crate::sight_restore::{SightGap, StoredSights};
use crate::system::META;
use crate::{CellError, CommitOutcome, DroppedMarking, HostStore, LedgerHead, Model, StoreOptions};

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
        #[error("commit {0} changes a link and used marked data. A link can't carry a marking, so a restore can't go past the commit before it; nothing was restored. To restore up to an earlier commit, name it with --through")] MarkedLink(u64),
        #[error("restore rebuilt head mismatch")] HeadMismatch,
        #[error("restore would keep commits 1..={proven_through} of {head_commit}; pass --through {proven_through}, or an earlier commit, to accept that the later ones are left out")]
        PrefixNotAcknowledged { proven_through: u64, head_commit: u64 },
        #[error("commit {cut} is past commit {proven_through}, the last of {head_commit} that can be restored here; name that one or an earlier one with --through")]
        CutPastProven { cut: u64, proven_through: u64, head_commit: u64 },
        #[error("commit {cut} is inside a group of commits that belong together; the last commit before that group is {before}")]
        CutInsideGroup { cut: u64, before: u64 },
        #[error("this export doesn't include the records of which version a person had open when they saved; give the companion file made with it (--companion FILE --companion-key KEYFILE), or restore without them (--without-version-records), which the restored store records")]
        CompanionMissing,
        #[error("the companion file {0} can't be written: {1}")] CompanionUnwritten(PathBuf, String),
        #[error("the companion file can't be opened for this export; give the companion file and key made with it, or restore without it (--without-version-records), which the restored store records")]
        CompanionRefused,
        #[error("the source's records of which version a person had open can't be read or don't match its actions; restore without them (--without-version-records), which the restored store records")]
        VersionRecordsUnproven,
        #[error("the source's receipt key can't be read; nothing was restored. A backup directory made with `norn cell backup` restores without the key, but the handles of its receipts then change")]
        ReceiptKeyUnproven,
        #[error("a restore can't give these added fields the default the original has, so nothing was restored: {}", listed(.0))]
        AddedFields(Vec<AddedField>),
        #[error("restore cell: {0}")] Cell(#[from] CellError),
        #[error("restore file: {0}")] File(#[from] std::io::Error),
    }
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct RestoreReport { pub manifest: ExportManifest, pub ledger_head: LedgerHead, pub fenced_commands: usize, pub sight_gaps: Vec<SightGap>, pub left_out: u64, pub not_compared: Vec<AddedField>, pub shared_keys: Vec<String> }
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct HistoryDiagnosis { pub head_commit: u64, pub journal_commits: u64, pub proven_through: u64, pub first_unproven: Option<UnprovenEntry> }
    #[derive(Debug)]
    pub struct StoreDiagnosis { pub history: HistoryDiagnosis, pub sight_gaps: Result<Vec<SightGap>, CellError>, pub marked_links: Option<Result<BTreeMap<String, u64>, CellError>>, pub markings_to_state_again: Option<Result<BTreeSet<DroppedMarking>, CellError>>, pub laws: Option<Result<SavedRecordsUnderLaws, CellError>> }
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct UnprovenEntry { pub seq: u64, pub commit_seq: u64, pub op: Option<String>, pub reason: String }
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct PrefixRestore { pub diagnosis: HistoryDiagnosis, pub report: RestoreReport }
    #[derive(Debug)]
    pub struct PrefixBackup { pub diagnosis: HistoryDiagnosis, pub manifest: ExportManifest, pub trial: Option<Result<RestoreTrial, RestoreError>> }
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct WithoutSights { pub restored_at: Option<u64> }
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct RestoreStop { pub commit: Option<u64>, pub reason: String }
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct RestoreTrial { pub through: u64, pub head_commit: u64, pub proven_in_full: bool, pub stopped: Option<RestoreStop>, pub restorable_through: Option<u64>, pub added_fields: AddedFields }
    #[derive(Debug, Clone)]
    pub enum RestoreSights<'a> { Companion { file: &'a [u8], key: &'a CompanionKey }, Carried(StoredSights), Without(WithoutSights) }
    #[derive(Clone)]
    struct Kept<'a> { receipt_key: Option<zeroize::Zeroizing<[u8; 32]>>, sights: RestoreSights<'a> }
    struct CellSource { diagnosis: HistoryDiagnosis, records: Vec<ExportRecord>, tables: StatedTables, kept: Kept<'static> }
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Extent { Whole, Proven, Through(u64) }
    #[derive(Clone, Copy)]
    struct Expected<'a> { model: &'a Model, scope: &'a str, bindings: &'a BTreeMap<String, String> }
    #[derive(Debug)]
    struct History { exported: ExportManifest, manifest: ExportManifest, records: Vec<ExportRecord>, defaults: Option<ColumnDefaults>, drops: Vec<TableDrop> }
    #[derive(Default)]
    struct Attempt { replaying: Option<u64>, added_fields: AddedFields }
}

type StatedTables = BTreeMap<String, Option<TableDefaults>>;

impl HistoryDiagnosis {
    #[must_use]
    pub const fn is_proven(&self) -> bool {
        self.first_unproven.is_none() && self.proven_through >= self.head_commit
    }
}

impl RestoreTrial {
    #[must_use]
    pub const fn works(&self) -> bool {
        self.proven_in_full && self.stopped.is_none()
    }
}

impl RestoreError {
    #[must_use]
    pub fn without_record_details(&self) -> String {
        match self {
            Self::Cell(CellError::Sqlite(rusqlite::Error::SqliteFailure(error, _))) => {
                format!("sqlite: {error}")
            }
            Self::Export(ExportError::Storage(_)) => {
                "the scratch directory can't be written or read".to_owned()
            }
            Self::Cell(
                CellError::StorageBusy
                | CellError::StoreFormat { .. }
                | CellError::EngineDowngrade { .. }
                | CellError::EngineUnknownVersion { .. }
                | CellError::EngineUpgradeUnsupported { .. },
            )
            | Self::TargetExists(_)
            | Self::EmptyExport
            | Self::ModelMismatch
            | Self::ModelDefinitionsMismatch
            | Self::IdentityMismatch
            | Self::InputMismatch(_)
            | Self::ReceiptMismatch(_)
            | Self::JournalMismatch(_)
            | Self::MarkedLink(_)
            | Self::HeadMismatch
            | Self::PrefixNotAcknowledged { .. }
            | Self::CutPastProven { .. }
            | Self::CutInsideGroup { .. }
            | Self::CompanionMissing
            | Self::CompanionUnwritten(..)
            | Self::CompanionRefused
            | Self::VersionRecordsUnproven
            | Self::ReceiptKeyUnproven
            | Self::AddedFields(_)
            | Self::Export(ExportError::ColumnDefaults(_))
            | Self::File(_) => self.to_string(),
            Self::Cell(_) | Self::Export(_) => {
                "the full error can name records, so it isn't shown here; the restore itself shows it".to_owned()
            }
        }
    }

    const fn says_nothing_about_the_history(&self) -> bool {
        matches!(
            self,
            Self::File(_)
                | Self::TargetExists(_)
                | Self::Cell(CellError::Sqlite(_) | CellError::StorageBusy | CellError::Engine(_))
        )
    }
}

impl RestoreSights<'_> {
    const fn refusal(&self) -> RestoreError {
        match self {
            Self::Companion { .. } => RestoreError::CompanionRefused,
            Self::Carried(_) | Self::Without(_) => RestoreError::VersionRecordsUnproven,
        }
    }

    fn resolve(self, history: &History) -> Result<StoredSights, RestoreError> {
        let manifest = &history.manifest;
        match self {
            Self::Companion { file, key } => crate::companion::open(key, &history.exported, file)
                .map(|content| content.action_sight.through(manifest.head_commit_seq))
                .ok_or(RestoreError::CompanionRefused),
            Self::Carried(sights) => Ok(sights.through(manifest.head_commit_seq)),
            Self::Without(WithoutSights { restored_at }) => Ok(StoredSights::missing(SightGap {
                from_commit: 1,
                through_commit: manifest.head_commit_seq,
                head_hash: manifest.head_hash.clone(),
                restored_at,
            })),
        }
    }
}

impl History {
    async fn read(exporter: &mut Exporter) -> Result<Self, RestoreError> {
        let (manifest, records, defaults) = exporter.verify_records().await?;
        Ok(Self {
            drops: table_drops(&records),
            defaults,
            exported: manifest.clone(),
            manifest,
            records,
        })
    }

    fn up_to(mut self, cut: u64) -> Result<Self, RestoreError> {
        let head_commit = self.manifest.head_commit_seq;
        check_cut(&self.records, cut, head_commit, head_commit)?;
        self.records
            .truncate(usize::try_from(cut).unwrap_or(usize::MAX));
        self.manifest = last_manifest(&self.records)?;
        Ok(self)
    }

    const fn left_out(&self) -> u64 {
        self.exported
            .head_commit_seq
            .saturating_sub(self.manifest.head_commit_seq)
    }
}

fn last_manifest(records: &[ExportRecord]) -> Result<ExportManifest, ExportError> {
    records
        .iter()
        .try_fold(ExportManifest::default(), |head, record| {
            record.advance(&head)
        })
}

fn check_cut(
    records: &[ExportRecord],
    cut: u64,
    proven_through: u64,
    head_commit: u64,
) -> Result<(), RestoreError> {
    if cut == 0 {
        return Err(RestoreError::EmptyExport);
    }
    if cut > proven_through {
        return Err(RestoreError::CutPastProven {
            cut,
            proven_through,
            head_commit,
        });
    }
    let before = before_open_group(records, cut);
    if before == cut {
        Ok(())
    } else {
        Err(RestoreError::CutInsideGroup { cut, before })
    }
}

fn table_drops(records: &[ExportRecord]) -> Vec<TableDrop> {
    let mut before: Option<(&str, BTreeSet<String>)> = None;
    let mut drops = Vec::new();
    for record in records {
        if before
            .as_ref()
            .is_some_and(|(ddl_hash, _)| *ddl_hash == record.ddl_hash)
        {
            continue;
        }
        let Some(model) = retained_model(record) else {
            continue;
        };
        let tables = model.ok().map(|model| table_names(&model));
        let kept = |table: &String| tables.as_ref().is_some_and(|names| names.contains(table));
        if let Some((_, earlier)) = &before {
            let gone = earlier.iter().filter(|table| !kept(table));
            drops.extend(gone.map(|table| TableDrop {
                commit: record.receipt.body.commit_seq,
                table: table.clone(),
            }));
        }
        before = tables.map(|names| (record.ddl_hash.as_str(), names));
    }
    drops
}

fn stated_tables(
    engine: &NativeEngine,
    records: &[ExportRecord],
    cut: u64,
) -> Result<StatedTables, RestoreError> {
    let prefix = first_records(records, cut)?;
    let model = latest_model(prefix)?;
    let recorded = records
        .last()
        .map(|record| record.receipt.body.definitions_version);
    let active = crate::read::active_definition_version(engine).ok();
    if recorded != active.map(Option::unwrap_or_default) {
        let names = table_names(&model).into_iter();
        return Ok(names.map(|name| (name, None)).collect());
    }
    let mut tables: StatedTables = read_tables(engine, &model)?
        .into_iter()
        .map(|(name, columns)| (name, Some(columns)))
        .collect();
    if prefix.len() < records.len() {
        for drop in table_drops(records) {
            if drop.commit > cut
                && let Some(stated) = tables.get_mut(&drop.table)
            {
                *stated = None;
            }
        }
    }
    Ok(tables)
}

async fn export_prefix(
    records: &[ExportRecord],
    tables: StatedTables,
    out_dir: &Path,
) -> Result<History, RestoreError> {
    let mut exporter = Exporter::local(out_dir)?;
    exporter.append_all(records, tables).await?;
    History::read(&mut exporter).await
}

impl HostStore<NativeEngine> {
    pub async fn restore_from(
        exporter: &mut Exporter,
        path: &Path,
        model: Model,
        scope: &str,
        bindings: &BTreeMap<String, String>,
        options: StoreOptions,
        sights: RestoreSights<'_>,
    ) -> Result<RestoreReport, RestoreError> {
        let kept = Kept {
            receipt_key: None,
            sights,
        };
        let history = History::read(exporter).await?;
        Self::restore_with_key(
            &history,
            path,
            Expected {
                model: &model,
                scope,
                bindings,
            },
            options,
            kept,
            &mut Attempt::default(),
        )
    }

    pub async fn restore_export(
        source: &Path,
        target: &Path,
        through: Option<u64>,
        options: StoreOptions,
        sights: Option<RestoreSights<'_>>,
    ) -> Result<RestoreReport, RestoreError> {
        std::fs::metadata(source.join(crate::export::MANIFEST_PATH))?;
        let mut history = History::read(&mut Exporter::local(source)?).await?;
        if history.records.is_empty() {
            return Err(RestoreError::EmptyExport);
        }
        if let Some(cut) = through {
            history = history.up_to(cut)?;
        }
        let kept = Kept {
            receipt_key: None,
            sights: sights.ok_or(RestoreError::CompanionMissing)?,
        };
        Self::restore_as_recorded(&history, target, options, kept, &mut Attempt::default())
    }

    fn restore_as_recorded(
        history: &History,
        target: &Path,
        options: StoreOptions,
        kept: Kept<'_>,
        attempt: &mut Attempt,
    ) -> Result<RestoreReport, RestoreError> {
        Self::restore_with_key(
            history,
            target,
            Expected {
                model: &latest_model(&history.records)?,
                scope: &history.manifest.scope,
                bindings: &history.manifest.bindings,
            },
            options,
            kept,
            attempt,
        )
    }

    fn try_restore(
        mut history: History,
        diagnosis: &HistoryDiagnosis,
        scratch: &Path,
        kept: &Kept<'_>,
    ) -> Result<RestoreTrial, RestoreError> {
        let through = history.manifest.head_commit_seq;
        let mut stopped = None;
        let mut added_fields = AddedFields::default();
        let told = |stopped, restorable_through, added_fields| RestoreTrial {
            through,
            head_commit: diagnosis.head_commit,
            proven_in_full: diagnosis.is_proven(),
            stopped,
            restorable_through,
            added_fields,
        };
        loop {
            let folder = tempfile::tempdir_in(scratch)?;
            let mut attempt = Attempt::default();
            let restored = Self::restore_as_recorded(
                &history,
                &folder.path().join("trial.sqlite"),
                StoreOptions::default(),
                kept.clone(),
                &mut attempt,
            );
            folder.close()?;
            let Attempt {
                replaying,
                added_fields: found,
            } = attempt;
            added_fields.include(found);
            let refused = match restored {
                Ok(_) => {
                    return Ok(told(
                        stopped,
                        Some(history.manifest.head_commit_seq),
                        added_fields,
                    ));
                }
                Err(failed) if failed.says_nothing_about_the_history() => return Err(failed),
                Err(refused) => refused,
            };
            stopped.get_or_insert_with(|| RestoreStop {
                commit: replaying,
                reason: refused.without_record_details(),
            });
            let before = replaying.map_or(0, |commit| {
                before_open_group(&history.records, commit.saturating_sub(1))
            });
            if before == 0 {
                return Ok(told(stopped, None, added_fields));
            }
            history = history.up_to(before)?;
        }
    }

    fn read_cell(
        engine: &NativeEngine,
        (diagnosis, mut records): (HistoryDiagnosis, Vec<ExportRecord>),
        extent: Extent,
        without: Option<WithoutSights>,
    ) -> Result<CellSource, RestoreError> {
        let (proven_through, head_commit) = (diagnosis.proven_through, diagnosis.head_commit);
        if extent == Extent::Whole && !diagnosis.is_proven() {
            return Err(RestoreError::PrefixNotAcknowledged {
                proven_through,
                head_commit,
            });
        }
        let cut = if let Extent::Through(cut) = extent {
            cut
        } else {
            proven_through
        };
        check_cut(&records, cut, proven_through, head_commit)?;
        let tables = stated_tables(engine, &records, cut)?;
        records.truncate(first_records(&records, cut)?.len());
        admit_records(&records)?;
        let sights = if let Some(chosen) = without {
            RestoreSights::Without(chosen)
        } else {
            crate::sight_restore::read_sights(engine, cut)
                .map(RestoreSights::Carried)
                .map_err(|_unread| RestoreError::VersionRecordsUnproven)?
        };
        let receipt_key =
            Self::read_receipt_key(engine).map_err(|_unread| RestoreError::ReceiptKeyUnproven)?;
        Ok(CellSource {
            diagnosis,
            records,
            tables,
            kept: Kept {
                receipt_key,
                sights,
            },
        })
    }

    pub fn diagnose_and_try_sync(
        source: &Path,
        at: Option<u64>,
        scratch: &Path,
        without: Option<WithoutSights>,
    ) -> Result<(StoreDiagnosis, Result<RestoreTrial, RestoreError>), CellError> {
        let engine = NativeEngine::open_read_only(source)?;
        let (told, read) = engine.read_snapshot(|| {
            let found = diagnose(&engine)?;
            let told = describe(&engine, found.0.clone(), at);
            Ok((
                told,
                Self::read_cell(&engine, found, Extent::Proven, without),
            ))
        })?;
        Ok((
            told,
            read.and_then(|source| Self::try_cell(source, scratch)),
        ))
    }

    fn try_cell(source: CellSource, scratch: &Path) -> Result<RestoreTrial, RestoreError> {
        let CellSource {
            diagnosis,
            records,
            tables,
            kept,
        } = source;
        let staging = tempfile::tempdir_in(scratch)?;
        let exported = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?
            .block_on(export_prefix(&records, tables, staging.path()));
        staging.close()?;
        drop(records);
        Self::try_restore(exported?, &diagnosis, scratch, &kept)
    }

    #[allow(
        clippy::too_many_lines,
        reason = "verified replay and atomic no-clobber publication"
    )]
    fn restore_with_key(
        history: &History,
        path: &Path,
        Expected {
            model,
            scope,
            bindings,
        }: Expected<'_>,
        options: StoreOptions,
        kept: Kept<'_>,
        attempt: &mut Attempt,
    ) -> Result<RestoreReport, RestoreError> {
        let History {
            manifest, records, ..
        } = history;
        let expected_id = crate::cell_identity::from_bindings(bindings)
            .map_err(|_err| RestoreError::IdentityMismatch)?
            .ok_or(RestoreError::IdentityMismatch)?;
        refuse_existing(path)?;
        if manifest.head_commit_seq == 0 {
            return Err(RestoreError::EmptyExport);
        }
        for r in records {
            crate::fork_evidence::verify_main_export_record(r)?;
        }
        admit_records(records)?;
        if manifest.ddl_hash != model.ddl_hash() {
            return Err(RestoreError::ModelMismatch);
        }
        let adopted = if manifest.model_hash != model.model_hash()
            && latest_model(records)?.interfaces().eq(model.interfaces())
        {
            Some(model.clone().recorded_as(&manifest.model_hash)?)
        } else {
            None
        };
        let model = adopted.as_ref().unwrap_or(model);
        if manifest.model_hash != model.model_hash() {
            return Err(RestoreError::ModelDefinitionsMismatch);
        }
        if manifest.scope != scope
            || &manifest.bindings != bindings
            || bindings.get("scope").is_some_and(|b| b != scope)
        {
            return Err(RestoreError::IdentityMismatch);
        }
        let refused = kept.sights.refusal();
        let sights = kept.sights.resolve(history)?;
        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let staging = tempfile::tempdir_in(parent)?;
        let file = tempfile::NamedTempFile::new_in(staging.path())?;
        let first = records.first().ok_or(RestoreError::EmptyExport)?;
        let initial = retained_model(first).ok_or(RestoreError::ModelDefinitionsMismatch)??;
        let installed = first.definition_install.as_ref();
        let first_installed = installed.map_or_else(BTreeSet::new, |_| table_names(&initial));
        let mut store = Self::from_retained_engine(
            NativeEngine::open(file.path(), options)?,
            initial,
            &expected_id,
        )?;
        store.require_cell_id(&expected_id)?;
        store.replayed = Some(ReplayedDefaults::new(
            history.defaults.clone(),
            history.drops.clone(),
            first_installed,
            manifest.head_commit_seq,
        ));
        store.restored_sights = sights.by_commit();
        let replayed = Self::replay_records(&mut store, records, &mut attempt.replaying);
        store.restored_sights.clear();
        if let Some(defaults) = store.replayed.take() {
            if replayed.is_ok() {
                defaults.compare(&store.conn, &store.model)?;
            }
            attempt.added_fields = defaults.into_found();
        }
        let refused_fields = &attempt.added_fields.refused;
        if !refused_fields.is_empty() {
            attempt.replaying = refused_fields.iter().filter_map(|field| field.commit).min();
            return Err(RestoreError::AddedFields(refused_fields.clone()));
        }
        replayed?;
        crate::sight_restore::restore_sights(&store.conn, &sights, records, &mut attempt.replaying)
            .map_err(|error| match error {
                CellError::HistoricalValueUnproven(_) => refused,
                other => RestoreError::Cell(other),
            })?;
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
        if let Some(key) = kept.receipt_key {
            store.insert_receipt_key(&key)?;
        }
        let shared_keys = crate::stored_keys::held_keys(&store.conn, &store.model)?;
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
            manifest: manifest.clone(),
            left_out: history.left_out(),
            ledger_head,
            fenced_commands,
            sight_gaps: sights.into_gaps(),
            not_compared: attempt.added_fields.not_compared.clone(),
            shared_keys,
        })
    }

    fn replay_records(
        store: &mut Self,
        records: &[ExportRecord],
        replaying: &mut Option<u64>,
    ) -> Result<(), RestoreError> {
        for record in records {
            let seq = record.receipt.body.commit_seq;
            *replaying = Some(seq);
            if let Some(defaults) = &store.replayed {
                defaults.replaying(seq);
            }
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
                restore_input(store, record).map_err(|e| {
                    if let CellError::HistoricalValueUnproven(_) = e {
                        RestoreError::InputMismatch(seq)
                    } else {
                        RestoreError::Cell(e)
                    }
                })?;
                let outcome = store
                    .commit_retained_batch(record)
                    .map_err(|error| match error {
                        CellError::ClassifiedLinkMutation => RestoreError::MarkedLink(seq),
                        other => RestoreError::Cell(other),
                    })?;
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
        *replaying = None;
        Ok(())
    }

    pub fn diagnose_history(source: &Path) -> Result<HistoryDiagnosis, CellError> {
        diagnose(&NativeEngine::open_read_only(source)?).map(|(d, _)| d)
    }

    pub fn diagnose_store(source: &Path, at: Option<u64>) -> Result<StoreDiagnosis, CellError> {
        let engine = NativeEngine::open_read_only(source)?;
        engine.read_snapshot(|| {
            let (history, _) = diagnose(&engine)?;
            Ok(describe(&engine, history, at))
        })
    }

    pub fn recorded_sight_gaps(source: &Path) -> Result<Vec<SightGap>, CellError> {
        crate::sight_restore::read_gaps(&NativeEngine::open_read_only(source)?)
    }

    pub async fn restore_proven_prefix(
        source: &Path,
        target: &Path,
        staging: &Path,
        through: Option<u64>,
        options: StoreOptions,
        without: Option<WithoutSights>,
    ) -> Result<PrefixRestore, RestoreError> {
        let extent = through.map_or(Extent::Whole, Extent::Through);
        let CellSource {
            diagnosis,
            records,
            tables,
            kept,
        } = {
            let engine = NativeEngine::open_read_only(source)?;
            engine.read_snapshot(|| {
                let found = diagnose(&engine)?;
                Ok(Self::read_cell(&engine, found, extent, without))
            })??
        };
        let history = export_prefix(&records, tables, staging).await?;
        drop(records);
        let mut report =
            Self::restore_as_recorded(&history, target, options, kept, &mut Attempt::default())?;
        report.left_out = diagnosis
            .head_commit
            .saturating_sub(report.ledger_head.commits);
        Ok(PrefixRestore { diagnosis, report })
    }

    pub fn backup_proven_prefix_sync(
        source: &Path,
        out_dir: &Path,
        companion: Option<(&Path, &CompanionKey)>,
        randomness: impl Fn(&mut [u8]) -> Result<(), CellError>,
        scratch: Option<&Path>,
    ) -> Result<PrefixBackup, RestoreError> {
        if let Some((path, _)) = companion {
            crate::export::free_beside(path)
                .map_err(|reason| RestoreError::CompanionUnwritten(path.to_owned(), reason))?;
        }
        let engine = NativeEngine::open_read_only(source)?;
        let ((diagnosis, records), sights, tables) = engine.read_snapshot(|| {
            let found = diagnose(&engine)?;
            let sights = companion
                .map(|_given| crate::sight_restore::read_sights(&engine, found.0.proven_through))
                .transpose()?;
            let tables = if found.0.proven_through == 0 {
                Ok(StatedTables::new())
            } else {
                stated_tables(&engine, &found.1, found.0.proven_through)
            };
            Ok((found, sights, tables))
        })?;
        let prefix = proven_slice(&diagnosis, &records)?;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let history = runtime.block_on(export_prefix(prefix, tables?, out_dir))?;
        drop(records);
        let manifest = history.manifest.clone();
        let sealed;
        let mut carried = RestoreSights::Without(WithoutSights { restored_at: None });
        if let Some(((path, key), action_sight)) = companion.zip(sights) {
            let content = CompanionContent { action_sight };
            sealed = crate::companion::seal(key, &manifest, &content, randomness)?;
            runtime
                .block_on(crate::export::create_beside(path, sealed.clone()))
                .map_err(|reason| RestoreError::CompanionUnwritten(path.to_owned(), reason))?;
            carried = RestoreSights::Companion { file: &sealed, key };
        }
        let kept = Kept {
            receipt_key: None,
            sights: carried,
        };
        let trial = scratch.map(|scratch| Self::try_restore(history, &diagnosis, scratch, &kept));
        Ok(PrefixBackup {
            diagnosis,
            manifest,
            trial,
        })
    }

    pub fn restore_export_sync(
        source: &Path,
        target: &Path,
        through: Option<u64>,
        options: StoreOptions,
        sights: Option<RestoreSights<'_>>,
    ) -> Result<RestoreReport, RestoreError> {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?
            .block_on(Self::restore_export(
                source, target, through, options, sights,
            ))
    }

    pub fn restore_proven_prefix_sync(
        source: &Path,
        target: &Path,
        staging: &Path,
        through: Option<u64>,
        options: StoreOptions,
        without: Option<WithoutSights>,
    ) -> Result<PrefixRestore, RestoreError> {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?
            .block_on(Self::restore_proven_prefix(
                source, target, staging, through, options, without,
            ))
    }
}

fn describe(engine: &NativeEngine, history: HistoryDiagnosis, at: Option<u64>) -> StoreDiagnosis {
    let proven = history.is_proven();
    StoreDiagnosis {
        sight_gaps: crate::sight_restore::read_gaps(engine),
        marked_links: proven.then(|| crate::store::links_marked_by_this_release(engine)),
        markings_to_state_again: proven.then(|| crate::store::markings_to_state_again(engine)),
        laws: at
            .filter(|_| proven)
            .map(|at| saved_records_under_laws(engine, at)),
        history,
    }
}

fn admit_records(records: &[ExportRecord]) -> Result<(), CellError> {
    for record in records {
        crate::engine_release::admit_export(
            record.storage_version.as_option(),
            crate::engine_release::EXPORTS,
        )?;
    }
    Ok(())
}

fn before_open_group(records: &[ExportRecord], cut: u64) -> u64 {
    let before = usize::try_from(cut).unwrap_or(usize::MAX);
    let open = records.iter().take(before).rev().take_while(|record| {
        let end = record.receipt.body.atomic_through;
        end.is_some_and(|end| end > cut)
    });
    cut.saturating_sub(u64::try_from(open.count()).unwrap_or(u64::MAX))
}

fn proven_slice<'a>(
    diagnosis: &HistoryDiagnosis,
    records: &'a [ExportRecord],
) -> Result<&'a [ExportRecord], RestoreError> {
    if diagnosis.proven_through == 0 {
        return Err(RestoreError::EmptyExport);
    }
    first_records(records, diagnosis.proven_through)
}

fn first_records(records: &[ExportRecord], count: u64) -> Result<&[ExportRecord], RestoreError> {
    records
        .get(..usize::try_from(count).unwrap_or(usize::MAX))
        .ok_or(RestoreError::EmptyExport)
}

const fn is_damage(error: &CellError) -> bool {
    matches!(
        error,
        CellError::LedgerCorrupt { .. } | CellError::HistoricalValueUnproven(_)
    )
}

fn readable_records(
    engine: &NativeEngine,
) -> Result<(Vec<ExportRecord>, Option<UnprovenEntry>), CellError> {
    let mut records: Vec<ExportRecord> = Vec::new();
    for commit_seq in 1_u64.. {
        match crate::export_journal::read_record(engine, commit_seq) {
            Ok(Some(record)) => records.push(record),
            Ok(None) => break,
            Err(error) if is_damage(&error) => {
                let last = records.last().map(|record| &record.receipt.body);
                let unreadable = UnprovenEntry {
                    seq: last.map_or(1, |body| {
                        body.first_event_seq.saturating_add(body.event_count)
                    }),
                    commit_seq,
                    op: None,
                    reason: error.to_string(),
                };
                return Ok((records, Some(unreadable)));
            }
            Err(error) => return Err(error),
        }
    }
    Ok((records, None))
}

fn first_unproven(
    reader: &crate::read::HostReader<'_, NativeEngine>,
    records: &[ExportRecord],
) -> Result<Option<UnprovenEntry>, CellError> {
    for entry in records.iter().flat_map(|record| &record.entries) {
        let found = reader.verify_durable_event(&entry.world, entry.commit_seq, &entry.event);
        let Err(error) = found else { continue };
        if !is_damage(&error) {
            return Err(error);
        }
        let op = entry
            .event
            .get("op")
            .and_then(norn_ir::RuntimeValue::as_str);
        return Ok(Some(UnprovenEntry {
            seq: entry.seq,
            commit_seq: entry.commit_seq,
            op: op.map(str::to_owned),
            reason: error.to_string(),
        }));
    }
    Ok(None)
}

fn diagnose(engine: &NativeEngine) -> Result<(HistoryDiagnosis, Vec<ExportRecord>), CellError> {
    engine.read_snapshot(|| {
        crate::engine_release::admission(engine)?;
        let (records, unreadable) = readable_records(engine)?;
        let model = latest_model(&records)?;
        let pass = std::cell::RefCell::default();
        let reader =
            crate::read::HostReader::new(engine, &model).with_transaction_verified_receipts(&pass);
        let mut head_commit = 0_u64;
        for table in [crate::commit_log::LOG, crate::system::LEDGER, "_norn_clock"] {
            let max: Option<i64> = engine.query_optional(
                &format!("SELECT COALESCE(MAX(\"commit_seq\"),0) FROM \"{table}\""),
                params![],
                |r| r.get(0),
            )?;
            head_commit = head_commit.max(crate::read::to_u64(max.unwrap_or(0), "commit_seq")?);
        }
        let journal_commits = u64::try_from(records.len()).unwrap_or(u64::MAX);
        let first_unproven = first_unproven(&reader, &records)?;
        let raw_through = first_unproven
            .as_ref()
            .map_or(head_commit, |entry| entry.commit_seq.saturating_sub(1))
            .min(journal_commits);
        let first_unproven = first_unproven.or(unreadable);
        let proven_through = before_open_group(&records, raw_through);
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
    records
        .iter()
        .rev()
        .find_map(retained_model)
        .ok_or_else(|| {
            CellError::HistoricalValueUnproven("the journal retains no model".to_owned())
        })?
}

pub(crate) fn retained_model(record: &ExportRecord) -> Option<Result<Model, CellError>> {
    let installed = record.definition_install.as_ref();
    installed.map(Model::from_retained_install).or_else(|| {
        let initial = record.initial_model.as_ref();
        initial.map(|snapshot| Model::from_initial_snapshot(snapshot, &record.model_hash))
    })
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
