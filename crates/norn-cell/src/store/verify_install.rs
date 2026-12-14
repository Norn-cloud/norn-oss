//! Verification of installed definition receipts and their quantity activations.
use super::{
    CellError, HostStore, InstalledDefinitionSet, Model, Receipt, SqlEngine, definition_event,
    readmission_canonical_set_matches, validate_readmission_transition, verify_admission_receipt,
};

impl<E: SqlEngine> HostStore<E> {
    /// The typed install proof of retained definition version
    /// `versions[index]`, installed by `receipt`: its export record, admission
    /// receipt, readmission against the version before it, ledger event,
    /// retained model and governing laws all agree with the retained row.
    /// Run for every install after an open checkpoint and, on every open,
    /// for the version active at the checkpoint: live
    /// catalog reads consume its retained set.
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
        let installation =
            record
                .definition_install
                .as_ref()
                .ok_or_else(|| CellError::LedgerCorrupt {
                    seq: version.commit_seq,
                    reason: "installed definitions have no typed export record".to_owned(),
                })?;
        if let Some(receipt_text) = &version.admission_receipt {
            verify_admission_receipt(receipt_text, &version.receipt_sha256)?;
        }
        if let Some(readmission) = &installation.readmission {
            let previous = version_index
                .checked_sub(1)
                .and_then(|index| versions.get(index))
                .ok_or_else(|| CellError::LedgerCorrupt {
                    seq: version.commit_seq,
                    reason: "definition readmission has no prior version".to_owned(),
                })?;
            if readmission.previous_receipt_sha256 != previous.receipt_sha256
                || !readmission_canonical_set_matches(
                    &previous.canonical_set,
                    &version.canonical_set,
                    previous.layout.as_deref(),
                    version.layout.as_deref(),
                    previous.layout_revision,
                    readmission.layout_migration,
                )?
                || previous.registry != version.registry
                || previous.model_hash != version.model_hash
                || previous.ddl_hash != version.ddl_hash
                || version.admission_receipt.is_none()
            {
                return Err(CellError::LedgerCorrupt {
                    seq: version.commit_seq,
                    reason:
                        "definition readmission changed its definitions or lost receipt evidence"
                            .to_owned(),
                });
            }
            validate_readmission_transition(previous, version, readmission)?;
        }
        let event = definition_event(
            version.version,
            (version.version > 1).then_some(version.version.saturating_sub(1)),
            &version.receipt_sha256,
            &version.registry,
            &installation.diff,
            installation.readmission.as_ref(),
        )?;
        let installed_model = Model::from_retained_snapshot(&installation.model)?;
        installed_model.check_governing_laws(&version.canonical_set)?;
        if installation.installed != *version
            || record.receipt != *receipt
            || installed_model.model_hash() != version.model_hash
            || installed_model.ddl_hash() != version.ddl_hash
            || record.model_hash != version.model_hash
            || record.ddl_hash != version.ddl_hash
            || !crate::quantity::install::verify_record(record, event)?
            || record.batch.quantity
                != crate::quantity::install::additions(
                    version_index
                        .checked_sub(1)
                        .and_then(|i| versions.get(i))
                        .map(|prior| prior.canonical_set.as_str()),
                    &version.canonical_set,
                )?
            || usize::try_from(receipt.body.event_count) != Ok(record.entries.len())
        {
            return Err(CellError::LedgerCorrupt {
                seq: version.commit_seq,
                reason: "definition history disagrees with its typed export record".to_owned(),
            });
        }
        Ok(installed_model)
    }
}
