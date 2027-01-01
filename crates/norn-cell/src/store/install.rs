use super::{
    CellError, CommitBatch, DefinitionInstallContext, DefinitionPreflight, EarlierMarkings,
    HostReader, HostStore, InstalledDefinitionSet, MAIN_WORLD, Model, Receipt, RefCell, SqlEngine,
    check_marking_mask_weakening, check_returning_types, definition_by_version, definition_event,
    preflight_marking_definition_changes, preflight_reveal_policy_changes, validate_readmission,
    validate_readmission_transition, verify_admission_receipt,
};

use norn_ir::ArtifactEnvelope;

#[derive(Debug, PartialEq, Eq)]
pub struct DefinitionSnapshot {
    context: String,
    handle: String,
}

impl DefinitionSnapshot {
    #[must_use]
    pub fn handle(&self) -> &str {
        &self.handle
    }

    pub fn law_dates(artifacts: &[ArtifactEnvelope], at: u64) -> Result<Vec<String>, CellError> {
        use norn_kernel::action_commit::v2_row_laws::{RowSettings, reads_settings};
        let policy = Model::v2_write_laws(artifacts)
            .or_else(|error| readable_dates(artifacts).and(Err(error)))?;
        policy
            .laws
            .iter()
            .filter(|(_, laws)| reads_settings(laws))
            .map(|(object_type, _)| {
                RowSettings::for_type(&policy, object_type, at)
                    .map(|settings| settings.today.to_string())
                    .ok_or(CellError::ComputeRefused("defs.clock_unavailable"))
            })
            .collect()
    }

    fn capture<E: SqlEngine>(engine: &E, model: &Model, context: &str) -> Result<Self, CellError> {
        let reader = HostReader::new(engine, model);
        let key = HostStore::read_receipt_key(engine)?
            .ok_or(CellError::ComputeRefused("defs.snapshot_unavailable"))?;
        let digest = norn_ir::canonical::domain_hash_hex(
            b"norn.definitions.snapshot/1",
            &(
                context,
                reader.active_definitions_identity()?,
                reader.ledger_tail()?,
                reader.next_commit_seq()?,
                crate::quantity::clock_floor(engine)?,
            ),
        )?;
        Ok(Self {
            context: context.to_owned(),
            handle: crate::compute::lineage::keyed_lineage_handle(key.as_slice(), &digest),
        })
    }
}

impl<E: SqlEngine> HostStore<E> {
    pub fn definition_snapshot(&self, context: &str) -> Result<DefinitionSnapshot, CellError> {
        self.read().check_live()?;
        self.conn
            .read_snapshot(|| DefinitionSnapshot::capture(&self.conn, &self.model, context))
    }

    pub fn snapshot_holds(&self, snapshot: &DefinitionSnapshot) -> Result<bool, CellError> {
        let now = self.definition_snapshot(&snapshot.context)?;
        Ok(now == *snapshot)
    }
}

pub fn readable_dates(artifacts: &[ArtifactEnvelope]) -> Result<(), CellError> {
    let unreadable = norn_checker::setting_dates::unreadable(artifacts);
    if unreadable.is_empty() {
        Ok(())
    } else {
        Err(CellError::SettingDatesUnreadable {
            settings: unreadable,
        })
    }
}

fn applied_laws(
    artifacts: &[ArtifactEnvelope],
    installed: &[ArtifactEnvelope],
) -> Result<(), CellError> {
    let laws = norn_checker::v2_ext::standing_laws::never_applied(artifacts, installed);
    if laws.is_empty() {
        Ok(())
    } else {
        Err(CellError::LawsNotApplied { laws })
    }
}

fn active_install<E: SqlEngine>(
    engine: &E,
    version: u64,
) -> Result<InstalledDefinitionSet, CellError> {
    let active =
        definition_by_version(engine, version)?.ok_or_else(|| CellError::LedgerCorrupt {
            seq: version,
            reason: "active definitions version has no retained set".to_owned(),
        })?;
    HostStore::read_pack_seal(engine, &active)?;
    Ok(active)
}

fn verify_admission(
    previous: Option<&InstalledDefinitionSet>,
    install: &DefinitionInstallContext<'_>,
) -> Result<(), CellError> {
    if install.input.readmission.is_some() {
        let prev = previous.ok_or_else(|| {
            CellError::DefinitionReceiptInvalid(
                "readmission requires an active definitions version".to_owned(),
            )
        })?;
        validate_readmission(
            prev,
            install.candidate_model,
            install.input,
            install.expected_version,
        )?;
    } else if let Some(receipt) = &install.input.admission_receipt {
        verify_admission_receipt(receipt, &install.input.receipt_sha256)?;
    }
    Ok(())
}

pub(crate) fn preflight_definition_install<E: SqlEngine>(
    engine: &E,
    previous_model: &Model,
    install: &DefinitionInstallContext<'_>,
    actual_version: Option<u64>,
    retained: Option<&crate::export::ExportRecord>,
    (cell_scope, earlier): (Option<&str>, &RefCell<EarlierMarkings>),
) -> Result<DefinitionPreflight, CellError> {
    if install
        .expected_version
        .is_some_and(|exp| exp != actual_version.unwrap_or(0))
    {
        return Err(CellError::DefinitionVersionConflict {
            expected: install.expected_version,
            actual: actual_version,
        });
    }
    if let Some(snapshot) = install.snapshot
        && DefinitionSnapshot::capture(engine, previous_model, &snapshot.context)? != *snapshot
    {
        return Err(CellError::DefinitionSnapshotConflict);
    }
    let previous = actual_version
        .map(|v| active_install(engine, v))
        .transpose()?;
    verify_admission(previous.as_ref(), install)?;
    let limit = engine.payload_limit();
    limit.admit(install.input.canonical_set.len())?;
    limit.admit(install.candidate_model.ddl_sql().len())?;
    let scope_ref = crate::definition_scope::effective_cell_scope(engine, cell_scope)?;
    let (candidate, cand_set, prev_set) = (
        install.candidate_model,
        install.input.canonical_set.as_str(),
        previous.as_ref().map(|i| i.canonical_set.as_str()),
    );
    let artifacts = crate::definition_scope::scoped_artifacts(cand_set, "candidate", &scope_ref)?;
    let previous_artifacts = prev_set
        .map(serde_json::from_str::<Vec<ArtifactEnvelope>>)
        .transpose()?;
    if !install.deferred_law_check && install.input.readmission.is_none() {
        readable_dates(&artifacts)?;
        applied_laws(
            &artifacts,
            previous_artifacts.as_deref().unwrap_or_default(),
        )?;
    }
    crate::definition_scope::bind_model(candidate, &artifacts)?;
    candidate.check_governing_laws(&artifacts)?;
    let quantity = crate::quantity::install::additions(prev_set, cand_set)?;
    if let Some(requests) = &quantity {
        let batch = CommitBatch {
            world: MAIN_WORLD.to_owned(),
            logical_time: install.input.installed_at,
            ..CommitBatch::default()
        };
        for request in requests.iter() {
            crate::quantity::plan(engine, &batch, request)?;
        }
    }
    let migration = crate::migration::preflight_model_migration(
        engine,
        previous_model,
        candidate,
        (previous_artifacts.as_deref(), &artifacts),
        (retained, earlier),
        (&scope_ref, None),
        (!install.deferred_law_check).then_some(install.input.installed_at),
    )?;
    if retained.is_none() {
        preflight_marking_definition_changes(previous_model, candidate)?;
        check_returning_types(engine, previous_model, candidate, earlier)?;
        check_marking_mask_weakening(
            engine,
            previous_model,
            previous_artifacts.as_deref(),
            &artifacts,
        )?;
    }
    preflight_reveal_policy_changes(
        engine,
        previous_model,
        candidate,
        previous_artifacts.as_deref(),
        &artifacts,
    )?;
    let version = actual_version
        .unwrap_or(0)
        .checked_add(1)
        .ok_or(CellError::OutOfRange("definitions version"))?;
    let commit_seq = HostReader::new(engine, previous_model).next_commit_seq()?;
    Ok(DefinitionPreflight {
        quantity,
        installed: InstalledDefinitionSet {
            version,
            receipt_sha256: install.input.receipt_sha256.clone(),
            admission_receipt: install.input.admission_receipt.clone(),
            canonical_set: install.input.canonical_set.clone(),
            registry: install.input.registry.clone(),
            model_hash: candidate.model_hash().to_owned(),
            ddl_hash: candidate.ddl_hash().to_owned(),
            installed_at: install.input.installed_at,
            commit_seq,
            layout: install.input.layout.clone(),
            layout_revision: 0,
        },
        migration,
    })
}

impl<E: SqlEngine> HostStore<E> {
    pub(crate) fn verify_definition_install(
        versions: &[InstalledDefinitionSet],
        version_index: usize,
        receipt: &Receipt,
        record: &crate::export::ExportRecord,
    ) -> Result<(), CellError> {
        Self::verify_definition_install_model(versions, version_index, receipt, record).map(|_| ())
    }

    pub(crate) fn verify_definition_install_model(
        versions: &[InstalledDefinitionSet],
        version_index: usize,
        receipt: &Receipt,
        record: &crate::export::ExportRecord,
    ) -> Result<Model, CellError> {
        let version = versions
            .get(version_index)
            .ok_or(CellError::OutOfRange("definition history index"))?;
        let corrupt = |reason: &str| CellError::LedgerCorrupt {
            seq: version.commit_seq,
            reason: reason.to_owned(),
        };
        let installation = record
            .definition_install
            .as_ref()
            .ok_or_else(|| corrupt("installed definitions have no typed export record"))?;
        if let Some(receipt_text) = &version.admission_receipt {
            verify_admission_receipt(receipt_text, &version.receipt_sha256)?;
        }
        let prior = version_index.checked_sub(1).and_then(|i| versions.get(i));
        if let Some(readmission) = &installation.readmission {
            let prev =
                prior.ok_or_else(|| corrupt("definition readmission has no prior version"))?;
            if readmission.previous_receipt_sha256 != prev.receipt_sha256
                || prev.canonical_set != version.canonical_set
                || prev.registry != version.registry
                || prev.model_hash != version.model_hash
                || prev.ddl_hash != version.ddl_hash
                || version.admission_receipt.is_none()
            {
                return Err(corrupt(
                    "definition readmission changed its definitions or lost receipt evidence",
                ));
            }
            validate_readmission_transition(prev, version, readmission)?;
        }
        let event = definition_event(
            version.version,
            (version.version > 1).then_some(version.version.saturating_sub(1)),
            &version.receipt_sha256,
            &version.registry,
            &installation.diff,
            installation.readmission.as_ref(),
        )?;
        let installed_model = Model::from_retained_install(installation)?;
        installed_model
            .check_governing_laws(&serde_json::from_str::<Vec<_>>(&version.canonical_set)?)?;
        if installation.installed != *version
            || record.receipt != *receipt
            || installed_model.model_hash() != version.model_hash
            || installed_model.ddl_hash() != version.ddl_hash
            || record.model_hash != version.model_hash
            || record.ddl_hash != version.ddl_hash
            || !crate::quantity::install::verify_record(record, event)?
            || record.batch.quantity
                != crate::quantity::install::additions(
                    prior.map(|p| p.canonical_set.as_str()),
                    &version.canonical_set,
                )?
            || usize::try_from(receipt.body.event_count) != Ok(record.entries.len())
        {
            return Err(corrupt(
                "definition history disagrees with its typed export record",
            ));
        }
        Ok(installed_model)
    }
}
