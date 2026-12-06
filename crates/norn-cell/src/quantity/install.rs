//! Derive the immutable ledger activations carried by a definition install.
use std::collections::BTreeMap;

use norn_ir::ArtifactEnvelope;
use norn_ir::quantity_ledger::{QUANTITY_CELL_VERSION, QuantityOperation, QuantityRequest};

use crate::store::QuantityBatch;
use crate::{CellError, CommitBatch};

fn declarations(set: &str) -> Result<BTreeMap<String, QuantityRequest>, CellError> {
    let artifacts: Vec<ArtifactEnvelope> = serde_json::from_str(set)?;
    let mut ledgers = BTreeMap::new();
    for artifact in &artifacts {
        let Some(root) =
            norn_checker::quantity_ledger::bound_declaration(artifact, &artifacts, &[])
                .map_err(|error| CellError::DefinitionMigrationRefused(error.message))?
        else {
            continue;
        };
        norn_checker::quantity_ledger::seal_ledger_pack(&root.ledger).map_err(|error| {
            CellError::DefinitionMigrationRefused(format!(
                "invalid ledger {}: {:?}",
                root.pack_id, error.diagnostics
            ))
        })?;
        let request = QuantityRequest {
            version: QUANTITY_CELL_VERSION.into(),
            ledger_id: root.pack_id.clone(),
            balance_versions: vec![],
            operation: QuantityOperation::Define {
                account_limit: root.account_limit,
                pack: root.ledger,
                unrestricted_accounts: root.unrestricted_accounts,
            },
        };
        if ledgers.insert(root.pack_id.clone(), request).is_some() {
            return Err(CellError::DefinitionMigrationRefused(format!(
                "duplicate ledger {}",
                root.pack_id
            )));
        }
    }
    Ok(ledgers)
}

pub(crate) fn additions(
    previous: Option<&str>,
    candidate: &str,
) -> Result<Option<QuantityBatch<QuantityRequest>>, CellError> {
    let mut next = declarations(candidate)?;
    if let Some(previous) = previous {
        for (id, prior) in declarations(previous)? {
            if next.remove(&id).as_ref() != Some(&prior) {
                return Err(CellError::DefinitionMigrationRefused(format!(
                    "installed ledger {id} is immutable"
                )));
            }
        }
    }
    Ok((!next.is_empty()).then(|| QuantityBatch(next.into_values().collect())))
}

pub(crate) fn attach(
    batch: &mut CommitBatch,
    additions: Option<QuantityBatch<QuantityRequest>>,
    version: u64,
) {
    if additions.is_some() {
        batch.idempotency_key = Some(format!("definition-ledgers/{version}"));
    }
    batch.quantity = additions;
}

pub(crate) fn pin_retry_input(
    batch: &mut CommitBatch,
    version: u64,
) -> Result<Option<norn_ir::RuntimeValue>, CellError> {
    if batch.quantity.is_none() {
        return Ok(None);
    }
    let input = super::retry_input(batch)?;
    batch.quantity_intent =
        crate::store::QuantityIntentPin::Pinned(super::retry_identity(&input, version)?);
    Ok(Some(input))
}

/// Rebuild the exclusive install batch from its definition event and admitted requests.
pub(crate) fn verify_record(
    record: &crate::export::ExportRecord,
    event: norn_ir::RuntimeValue,
) -> Result<bool, CellError> {
    let Some(install) = &record.definition_install else {
        return Ok(false);
    };
    let mut expected = CommitBatch {
        world: crate::MAIN_WORLD.to_owned(),
        scope: record.batch.scope.clone(),
        logical_time: install.installed.installed_at,
        events: vec![event],
        ..CommitBatch::default()
    };
    if let Some(requests) = &record.batch.quantity {
        let mut allowed = declarations(&install.installed.canonical_set)?;
        if requests.is_empty()
            || requests
                .iter()
                .any(|r| allowed.remove(&r.ledger_id).as_ref() != Some(r))
        {
            return Ok(false);
        }
        attach(
            &mut expected,
            Some(requests.clone()),
            install.installed.version,
        );
        if record.quantity_input != pin_retry_input(&mut expected, install.installed.version)? {
            return Ok(false);
        }
        if let Some(entry) = record.entries.first()
            && let Some(boundary) = super::boundary_marker(entry, &record.receipt.body)?
        {
            expected.events.insert(0, super::boundary_event(boundary)?);
        }
        for request in requests.iter() {
            expected.events.push(super::transition_event(request)?);
        }
    }
    Ok(record.batch == expected)
}
