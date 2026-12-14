//! Preflight for activating a retained definition set.

use super::{
    Arc, CellError, CommitBatch, DefinitionInstallContext, DefinitionPreflight, HostReader,
    InstalledDefinitionSet, MAIN_WORLD, Model, SqlEngine, definition_by_version,
    preflight_marking_definition_changes, preflight_mask_policy_changes, preflight_retained,
    preflight_riding, preflight_source_marking_changes, resolve_layout_snapshot,
    validate_readmission, verify_admission_receipt,
};

/// A live writer must detect missing seal metadata just as a reopening host does.
fn active_install<E: SqlEngine>(
    engine: &E,
    version: u64,
) -> Result<InstalledDefinitionSet, CellError> {
    let active =
        definition_by_version(engine, version)?.ok_or_else(|| CellError::LedgerCorrupt {
            seq: version,
            reason: "active definitions version has no retained set".to_owned(),
        })?;
    crate::store::HostStore::read_pack_seal(engine, &active)?;
    Ok(active)
}

fn verify_admission(
    previous: Option<&InstalledDefinitionSet>,
    install: &DefinitionInstallContext<'_>,
) -> Result<(), CellError> {
    if install.input.readmission.is_some() {
        let previous = previous.ok_or_else(|| {
            CellError::DefinitionReceiptInvalid(
                "readmission requires an active definitions version".to_owned(),
            )
        })?;
        validate_readmission(
            previous,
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
    cell_scope: Option<&str>,
) -> Result<DefinitionPreflight, CellError> {
    if install
        .expected_version
        .is_some_and(|expected| expected != actual_version.unwrap_or(0))
    {
        return Err(CellError::DefinitionVersionConflict {
            expected: install.expected_version,
            actual: actual_version,
        });
    }
    let previous = actual_version
        .map(|version| active_install(engine, version))
        .transpose()?;
    if let Some(change) = install.retained {
        preflight_retained(previous.as_ref(), previous_model, install, change)?;
        crate::retained::preflight(engine, change)?;
    }
    preflight_riding(engine, install)?;
    let (layout, layout_revision) =
        resolve_layout_snapshot(previous.as_ref(), install.input.layout.as_deref())?;
    verify_admission(previous.as_ref(), install)?;
    let scope_ref = crate::definition_scope::effective_cell_scope(engine, cell_scope)?;
    let candidate = install.candidate_model;
    let candidate_set = install.input.canonical_set.as_str();
    let prev_set = previous
        .as_ref()
        .map(|installed| installed.canonical_set.as_str());
    let identical_retained = install.retained.is_some()
        && prev_set == Some(candidate_set)
        && previous_model.same_definitions(candidate);
    let known = identical_retained
        .then(|| previous_model.retained_install_catalog(&scope_ref, candidate_set))
        .flatten();
    let quantity = if known.is_some() {
        None
    } else {
        crate::definition_scope::check_candidate_in_scope(candidate_set, candidate, &scope_ref)?;
        candidate.check_governing_laws(candidate_set)?;
        crate::quantity::install::additions(prev_set, candidate_set)?
    };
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
        install.candidate_model,
        (prev_set, candidate_set),
        retained,
        (&scope_ref, known.as_ref().map(|(catalog, _)| catalog)),
        (!install.deferred_law_check).then_some(install.input.installed_at),
    )?;
    preflight_marking_definition_changes(engine, previous_model, install.candidate_model)?;
    if !known
        .as_ref()
        .is_some_and(|(_, equal_mask_checked)| *equal_mask_checked)
    {
        preflight_mask_policy_changes(engine, prev_set, candidate_set)?;
    }
    if known.is_none() {
        preflight_source_marking_changes(engine, prev_set, candidate_set)?;
    }
    candidate.remember_retained_install_catalog(
        scope_ref,
        candidate_set,
        Arc::clone(&migration.candidate_catalog),
        prev_set == Some(candidate_set),
    );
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
            model_hash: install.candidate_model.model_hash().to_owned(),
            ddl_hash: install.candidate_model.ddl_hash().to_owned(),
            installed_at: install.input.installed_at,
            commit_seq,
            layout,
            layout_revision,
        },
        migration,
    })
}
