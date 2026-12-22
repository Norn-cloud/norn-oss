use std::collections::BTreeSet;
use std::sync::{Mutex, MutexGuard, PoisonError};

use norn_cell::engine::SqlEngine;
use norn_cell::{InstalledDefinitionSet, Model};
use norn_ir::ArtifactEnvelope;
use serde_json::value::RawValue;

use super::{PlannedArtifact, admission_diagnostics, diff, unservable};
use crate::host::{DevHost, reopen_artifacts, serves_actions};
use crate::kernel_set::{self, AdmittedSet, Serving};
use crate::refusal::{Refusal, RefusalDiagnostic};

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Key {
    active_version: u64,
    active_receipt: String,
    active_model: String,
    serving: Serving,
    advisory: bool,
    submission: String,
}

impl Key {
    pub(super) fn of<E: SqlEngine>(
        host: &DevHost<E>,
        active: &InstalledDefinitionSet,
        artifacts: &[Box<RawValue>],
        advisory: bool,
    ) -> Result<Self, Refusal> {
        let texts: Vec<&str> = artifacts.iter().map(|raw| raw.get()).collect();
        Ok(Self {
            active_version: active.version,
            active_receipt: active.receipt_sha256.clone(),
            active_model: active.model_hash.clone(),
            serving: serves_actions(host.cell()?.owner().model()),
            advisory,
            submission: norn_ir::canonical::domain_hash_hex(
                b"norn.definitions.submission/1",
                &(&active.canonical_set, &active.admission_receipt, texts),
            )
            .map_err(Refusal::host)?,
        })
    }
}

#[derive(Debug, Clone)]
pub(super) struct Analysis {
    pub(super) added: Vec<PlannedArtifact>,
    pub(super) changed: Vec<PlannedArtifact>,
    pub(super) same: Vec<String>,
    pub(super) diagnostics: Vec<RefusalDiagnostic>,
    pub(super) model: Model,
    pub(super) upgrade: Vec<norn_checker::Diagnostic>,
}

impl Analysis {
    pub(super) fn of(
        before: &[ArtifactEnvelope],
        admitted: &AdmittedSet,
        tenant: &[ArtifactEnvelope],
        include_advisory: bool,
        serving: Serving,
    ) -> Result<Self, Refusal> {
        let after =
            kernel_set::retained_artifacts(&admitted.canonical_set).map_err(Refusal::host)?;
        let (added, changed, same) = diff(tenant, before)?;
        let diagnostics = if include_advisory {
            admission_diagnostics(tenant, &after, admitted)?
        } else {
            Vec::new()
        };
        Ok(Self {
            added,
            changed,
            same,
            diagnostics,
            model: reopen_artifacts(&after, serving)
                .map_err(|refusal| unservable(refusal.explanation))?,
            upgrade: norn_checker::formal::check_upgrade(before, &after, &BTreeSet::new()),
        })
    }
}

type Planned = (Key, AdmittedSet, Analysis);

#[derive(Debug, Default)]
pub(crate) struct PlannedChange(Mutex<Option<Planned>>);

impl PlannedChange {
    fn slot(&self) -> MutexGuard<'_, Option<Planned>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) fn keep(&self, key: Key, admitted: &AdmittedSet, analysis: &Analysis) {
        *self.slot() = Some((key, admitted.clone(), analysis.clone()));
    }

    pub(super) fn take(&self, key: &Key) -> Option<(AdmittedSet, Analysis)> {
        self.slot()
            .take_if(|(planned, ..)| planned == key)
            .map(|(_, admitted, analysis)| (admitted, analysis))
    }

    pub(crate) fn clear(&self) {
        *self.slot() = None;
    }
}
