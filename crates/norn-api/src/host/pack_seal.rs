//! Operator-pinned artifacts for one cell. Mount the same trusted baseline and
//! root key on every writer, including after restart. An override authorizes one
//! exact transition and never changes the trusted baseline or grants write access.
//! Pack members and declared dependencies follow their protected roots. Pin
//! other semantic inputs explicitly when the artifact graph omits those edges.

use super::DevHost;
use crate::{refusal::Refusal, scope::CellScope, uploads::sha256_hex};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use ed25519_dalek::{Signature, VerifyingKey};
use norn_cell::{HostStore, InstalledDefinitionInput, InstalledDefinitionSet, engine::SqlEngine};
use std::collections::{BTreeMap, BTreeSet};

type Pins = BTreeMap<String, String>;

/// Trusted host configuration. Never deserialize the root key from a change request.
pub struct PackSeal {
    root: VerifyingKey,
    baseline: Pins,
    approval: Option<(String, Signature)>,
}

fn stale() -> Refusal {
    Refusal::new(
        http::StatusCode::CONFLICT,
        "defs.stale",
        "the protected definitions changed",
        "replan against the current revision",
    )
}

fn denied() -> Refusal {
    Refusal::new(
        http::StatusCode::FORBIDDEN,
        "defs.sealed",
        "the change affects a protected pack",
        "a root signature must acknowledge loss of inherited guarantees for this exact revision",
    )
}

fn pins(set: &str, protected: &BTreeSet<String>) -> Result<Pins, Refusal> {
    let mut result = Pins::new();
    let artifacts = crate::kernel_set::retained_artifacts(set).map_err(Refusal::host)?;
    let closure = norn_checker::artifact_set::protected_closure(&artifacts, protected)
        .map_err(|_findings| denied())?;
    for artifact in closure {
        let id = &artifact.artifact_id;
        let pin = norn_checker::receipt::ArtifactRef::of(artifact).map_err(Refusal::host)?;
        if result.insert(id.clone(), pin.sha256).is_some() {
            return Err(denied());
        }
    }
    Ok(result)
}

impl PackSeal {
    /// Pin protected IDs from an independently trusted, admitted release.
    /// # Errors
    /// Invalid root, malformed set, duplicate, empty or missing protected IDs.
    pub fn new(
        root: [u8; 32],
        trusted_set: &str,
        protected: &BTreeSet<String>,
    ) -> Result<Self, Refusal> {
        let root = VerifyingKey::from_bytes(&root).map_err(|_error| denied())?;
        let baseline = pins(trusted_set, protected)?;
        if root.is_weak()
            || protected.is_empty()
            || protected.iter().any(|id| id.trim().is_empty())
            || protected.iter().any(|id| !baseline.contains_key(id))
        {
            return Err(denied());
        }
        Ok(Self {
            root,
            baseline,
            approval: None,
        })
    }

    /// Approvals rotate independently of the protected baseline and root.
    pub(crate) fn fingerprint(&self) -> Result<String, Refusal> {
        norn_ir::canonical::domain_hash_hex(
            b"norn.pack-seal.policy/v1\0",
            &(self.root.to_bytes(), &self.baseline),
        )
        .map_err(Refusal::host)
    }

    #[cfg(all(feature = "native", not(target_arch = "wasm32")))]
    pub(crate) fn check_reopen(policy: Option<&Self>, stored: Option<&str>) -> Result<(), Refusal> {
        if policy.map(Self::fingerprint).transpose()?.as_deref() != stored {
            return Err(denied());
        }
        Ok(())
    }

    /// Build the exact scope, cell, version, and set bytes for offline root
    /// review. Sign only after reviewing both admitted sets. The host needs no
    /// signing secret. Version 2 binds raw UTF-8 digests alongside the NFC
    /// display text. Earlier approvals must be signed again.
    /// # Errors
    /// Missing scope, empty or oversized rationale, or encoding failure.
    pub fn review_bytes(
        &self,
        scope: &CellScope,
        cell_id: &norn_ir::cell_id::CellId,
        active: &InstalledDefinitionSet,
        proposed: &str,
        reason: &str,
    ) -> Result<Vec<u8>, Refusal> {
        if active.version == 0
            || scope.org_id.trim().is_empty()
            || scope.environment_id.trim().is_empty()
            || reason.trim().is_empty()
            || reason.len() > 1024
        {
            return Err(denied());
        }
        let scope_key = scope.key();
        norn_ir::canonical::canonical_json_of(&(
            "norn.pack-seal.override/v2",
            "I acknowledge loss of inherited guarantees",
            &scope_key,
            sha256_hex(scope_key.as_bytes()),
            cell_id.as_str(),
            active.version.to_string(),
            sha256_hex(active.canonical_set.as_bytes()),
            sha256_hex(proposed.as_bytes()),
            &self.baseline,
            reason,
            sha256_hex(reason.as_bytes()),
        ))
        .map_err(Refusal::host)
    }

    /// Supply an offline signature. Each install rechecks it against the live version.
    #[must_use]
    pub fn with_approval(mut self, reason: String, signature: [u8; 64]) -> Self {
        self.approval = Some((reason, Signature::from_bytes(&signature)));
        self
    }

    pub(crate) fn check_initial(&self, proposed: &str) -> Result<(), Refusal> {
        if pins(proposed, &self.baseline.keys().cloned().collect())? != self.baseline {
            return Err(denied());
        }
        Ok(())
    }

    fn changes_protected(
        &self,
        active: &InstalledDefinitionSet,
        proposed: &str,
    ) -> Result<bool, Refusal> {
        let ids = self.baseline.keys().cloned().collect();
        Ok(pins(proposed, &ids)? != pins(&active.canonical_set, &ids)?)
    }

    pub(super) fn review(
        &self,
        scope: &CellScope,
        cell_id: &norn_ir::cell_id::CellId,
        active: Option<&InstalledDefinitionSet>,
        proposed: &str,
        approval: Option<&(String, Signature)>,
    ) -> Result<Option<serde_json::Value>, Refusal> {
        let Some(active) = active else {
            self.check_initial(proposed)?;
            return Ok(None);
        };
        if !self.changes_protected(active, proposed)? {
            return Ok(None);
        }
        let (reason, signature) = approval.ok_or_else(denied)?;
        let bytes = self.review_bytes(scope, cell_id, active, proposed, reason)?;
        self.root
            .verify_strict(&bytes, signature)
            .map_err(|_error| denied())?;
        Ok(Some(serde_json::json!({
            "reviewSha256": sha256_hex(&bytes),
            "rootSha256": sha256_hex(self.root.as_bytes()),
            "signature": URL_SAFE_NO_PAD.encode(signature.to_bytes()),
            "reason": norn_ir::canonical::nfc(reason),
            "reasonUtf8": URL_SAFE_NO_PAD.encode(reason.as_bytes()),
            "inheritedGuarantees": false,
            "baseVersion": active.version,
        })))
    }
}

/// Journal encoding normalizes text, while the signature binds the original bytes.
fn stored_approval(receipt: &serde_json::Value) -> Result<(String, Signature), Refusal> {
    let decode = |key: &str| {
        let encoded = receipt
            .get(key)
            .and_then(serde_json::Value::as_str)
            .ok_or_else(denied)?;
        URL_SAFE_NO_PAD.decode(encoded).map_err(|_error| denied())
    };
    let reason = String::from_utf8(decode("reasonUtf8")?).map_err(|_error| denied())?;
    let signature = Signature::from_slice(&decode("signature")?).map_err(|_error| denied())?;
    Ok((reason, signature))
}

type AuditedStore = (
    InstalledDefinitionSet,
    Option<String>,
    norn_ir::cell_id::CellId,
);

struct AuditContext<'a> {
    policy: &'a PackSeal,
    id: &'a norn_ir::cell_id::CellId,
    fingerprint: &'a str,
    scope_key: &'a str,
}

fn expected_definition_event(
    set: &InstalledDefinitionSet,
    previous: Option<&InstalledDefinitionSet>,
    record: &norn_cell::store::DefinitionInstallRecord,
) -> Result<norn_ir::RuntimeValue, Refusal> {
    let previous_version = previous.map(|prior| prior.version);
    let raw = if let Some(readmission) = &record.readmission {
        let Some(prior) = previous else {
            return Err(denied());
        };
        if readmission.previous_receipt_sha256 != prior.receipt_sha256
            || set.admission_receipt.is_none()
            || prior.registry != set.registry
            || prior.model_hash != set.model_hash
            || prior.ddl_hash != set.ddl_hash
        {
            return Err(denied());
        }
        serde_json::json!({
            "type": "definitions.readmitted",
            "version": set.version,
            "previousVersion": previous_version,
            "previousReceiptSha256": readmission.previous_receipt_sha256,
            "receiptSha256": set.receipt_sha256,
            "previousCheckerVersion": readmission.previous_checker_version,
            "previousExprProfile": readmission.previous_expr_profile,
            "checkerVersion": readmission.checker_version,
            "exprProfile": readmission.expr_profile,
            "diff": record.diff,
        })
    } else {
        let mut event = serde_json::json!({
            "type": "definitions.installed",
            "version": set.version,
            "previousVersion": previous_version,
            "receiptSha256": set.receipt_sha256,
            "diff": record.diff,
        });
        if !set.registry.is_empty()
            && let Some(map) = event.as_object_mut()
        {
            map.insert("registry".into(), serde_json::json!(set.registry));
        }
        event
    };
    norn_ir::runtime::encode(&raw).map_err(Refusal::host)
}

fn install_events_match(
    export: &norn_cell::export::ExportRecord,
    set: &InstalledDefinitionSet,
    expected: &norn_ir::RuntimeValue,
) -> bool {
    let Some(requests) = &export.batch.quantity else {
        return export.batch.idempotency_key.is_none()
            && matches!(export.batch.events.as_slice(), [event] if event == expected);
    };
    let expected_key = format!("definition-ledgers/{}", set.version);
    if requests.0.is_empty()
        || export.batch.idempotency_key.as_deref() != Some(expected_key.as_str())
    {
        return false;
    }
    let mut rest = export.batch.events.as_slice();
    if rest
        .first()
        .and_then(|event| event.get("type"))
        .and_then(norn_ir::RuntimeValue::as_str)
        == Some(norn_cell::system::STORE_FORMAT)
        && let Some((boundary, tail)) = rest.split_first()
    {
        if boundary.get("quantityBoundary").is_none() {
            return false;
        }
        rest = tail;
    }
    let Some((def_event, transitions)) = rest.split_first() else {
        return false;
    };
    def_event == expected
        && transitions.len() == requests.0.len()
        && transitions.iter().all(|event| {
            event.get("type").and_then(norn_ir::RuntimeValue::as_str) == Some("quantity.transition")
        })
}

fn advance_atomic_span(
    pending: Option<u64>,
    commit_seq: u64,
    is_install: bool,
    span: norn_cell::AtomicBackfillSpan,
) -> Result<Option<u64>, Refusal> {
    match (pending, span.as_option()) {
        (None, None) => Ok(None),
        (None, Some(end)) => {
            if !is_install || end <= commit_seq {
                return Err(denied());
            }
            Ok(Some(end))
        }
        (Some(expected_end), Some(end)) => {
            if is_install || end != expected_end || commit_seq > expected_end {
                return Err(denied());
            }
            Ok((commit_seq < expected_end).then_some(expected_end))
        }
        (Some(_expected_end), None) => Err(denied()),
    }
}

fn verify_audited_install<'a, E: SqlEngine>(
    store: &HostStore<E>,
    set: &InstalledDefinitionSet,
    previous: Option<&InstalledDefinitionSet>,
    export: &'a norn_cell::export::ExportRecord,
    committed: &norn_cell::store::Receipt,
    ctx: &AuditContext<'_>,
) -> Result<&'a norn_cell::store::DefinitionInstallRecord, Refusal> {
    norn_cell::verify_main_export_record(export).map_err(|_error| denied())?;
    let record = export.definition_install.as_ref().ok_or_else(denied)?;
    if export.bindings.get("packSealPolicy").map(String::as_str) != Some(ctx.fingerprint)
        || export.bindings.get("scope").map(String::as_str) != Some(ctx.scope_key)
        || export.batch.scope != ctx.scope_key
        || export.batch.world != norn_cell::MAIN_WORLD
        || export.consumed_input.is_some()
        || export.initial_model.is_some()
        || export.batch.consumes.is_some()
        || !export.batch.writes.is_empty()
        || !committed.body.written.is_empty()
        || export.model_hash != set.model_hash
        || export.ddl_hash != set.ddl_hash
        || record.installed != *set
        || *committed != export.receipt
        || committed.body.commit_seq != set.commit_seq
        || committed.body.definitions_version != set.version
        || committed.body.logical_time != set.installed_at
        || committed.body.first_event_seq == 0
        || export.entries.is_empty()
        || record
            .diff
            .get("packSealPolicy")
            .and_then(serde_json::Value::as_str)
            != Some(ctx.fingerprint)
    {
        return Err(denied());
    }
    let expected_event = expected_definition_event(set, previous, record)?;
    if !install_events_match(export, set, &expected_event) {
        return Err(denied());
    }
    let ledger = store
        .read()
        .ledger_page(
            committed.body.first_event_seq.saturating_sub(1),
            export.entries.len(),
        )
        .map_err(Refusal::host)?;
    if ledger != export.entries {
        return Err(denied());
    }
    Ok(record)
}

impl<E: SqlEngine> DevHost<E> {
    /// Attach operator policy before exposing this host to writers.
    #[must_use]
    pub fn with_pack_seal(mut self, policy: PackSeal) -> Self {
        self.pack_seal = Some(policy);
        self
    }

    /// Recompute deviations from the trusted release, including after restart
    /// or later unrelated installs. Missing policy conveys no guarantee.
    /// # Errors
    /// Missing or unverifiable install history, or unreadable artifacts.
    pub fn pack_seal_deviations(&self) -> Result<Option<Vec<String>>, Refusal> {
        let Some(policy) = &self.pack_seal else {
            return Ok(None);
        };
        let (active, _) = self.audited_definitions(None)?;
        let current = pins(
            &active.canonical_set,
            &policy.baseline.keys().cloned().collect(),
        )?;
        let changed: BTreeSet<_> = policy
            .baseline
            .keys()
            .chain(current.keys())
            .filter(|id| policy.baseline.get(*id) != current.get(*id))
            .cloned()
            .collect();
        Ok(Some(changed.into_iter().collect()))
    }

    /// Replay the retained history through this install against the mounted baseline and key.
    /// Returns the original signed rationale for a waiver and none for an
    /// unchanged protected set. Never uses the pending operator approval.
    /// # Errors
    /// Refuses unsealed hosts, missing history, and unverifiable receipts.
    pub fn audit_pack_seal(&self, version: u64) -> Result<Option<String>, Refusal> {
        self.audited_definitions(Some(version))
            .map(|(_, reason)| reason)
    }

    pub(crate) fn audited_definitions(
        &self,
        through: Option<u64>,
    ) -> Result<(InstalledDefinitionSet, Option<String>), Refusal> {
        self.audit_store(through)
            .map(|(set, reason, _)| (set, reason))
    }

    fn audit_store(&self, through: Option<u64>) -> Result<AuditedStore, Refusal> {
        let _epoch = self.definition_read()?;
        let cell = self.cell()?;
        self.audit_store_with(cell.owner(), through)
    }

    fn verify_install_step(
        &self,
        store: &HostStore<E>,
        ctx: &AuditContext<'_>,
        set: &InstalledDefinitionSet,
        previous: Option<&InstalledDefinitionSet>,
        receipt: &norn_cell::store::Receipt,
    ) -> Result<Option<String>, Refusal> {
        let export = store
            .export_record(set.commit_seq)
            .map_err(Refusal::host)?
            .ok_or_else(denied)?;
        let record = verify_audited_install(store, set, previous, &export, receipt, ctx)?;
        let override_receipt = record.diff.get("packSealOverride");
        let approval = override_receipt.map(stored_approval).transpose()?;
        let expected = ctx.policy.review(
            self.scope(),
            ctx.id,
            previous,
            &set.canonical_set,
            approval.as_ref(),
        )?;
        if expected.as_ref() != override_receipt {
            return Err(denied());
        }
        Ok(approval.map(|(reason, _)| reason))
    }

    fn audit_store_with(
        &self,
        store: &HostStore<E>,
        through: Option<u64>,
    ) -> Result<AuditedStore, Refusal> {
        let policy = self.pack_seal.as_ref().ok_or_else(denied)?;
        let fingerprint = policy.fingerprint()?;
        let scope_key = self.scope().key();
        if store.pack_seal_binding().map_err(Refusal::host)?.as_ref() != Some(&fingerprint) {
            return Err(denied());
        }
        let id = store.cell_id().map_err(Refusal::host)?.ok_or_else(denied)?;
        let active = store
            .read()
            .active_definitions_version()
            .map_err(Refusal::host)?
            .ok_or_else(denied)?;
        let versions = store
            .read()
            .installed_definition_versions()
            .map_err(Refusal::host)?;
        let head_commit = store.export_commit_count().map_err(Refusal::host)?;
        let end = through.unwrap_or(active);
        if usize::try_from(active).ok() != Some(versions.len()) || end == 0 || end > active {
            return Err(denied());
        }
        let ctx = AuditContext {
            policy,
            id: &id,
            fingerprint: &fingerprint,
            scope_key: &scope_key,
        };
        let (mut expected_commit, mut version_index, mut active_version) = (0_u64, 0_usize, 0_u64);
        let (mut atomic_pending, mut previous, mut target) = (None, None, None);
        loop {
            let page = store
                .read()
                .receipts_after(expected_commit, 64)
                .map_err(Refusal::host)?;
            let page_len = page.len();
            if page_len == 0 {
                break;
            }
            for receipt in page {
                expected_commit = expected_commit.checked_add(1).ok_or_else(denied)?;
                if receipt.body.commit_seq != expected_commit {
                    return Err(denied());
                }
                let is_install = versions
                    .get(version_index)
                    .is_some_and(|set| set.commit_seq == expected_commit);
                atomic_pending = advance_atomic_span(
                    atomic_pending,
                    expected_commit,
                    is_install,
                    receipt.body.atomic_through,
                )?;
                if is_install {
                    let set = versions.get(version_index).ok_or_else(denied)?;
                    let expected_version = u64::try_from(version_index)
                        .ok()
                        .and_then(|number| number.checked_add(1))
                        .ok_or_else(denied)?;
                    if set.version != expected_version
                        || receipt.body.definitions_version != expected_version
                    {
                        return Err(denied());
                    }
                    let reason = self.verify_install_step(store, &ctx, set, previous, &receipt)?;
                    if set.version == end {
                        target = Some((set.clone(), reason));
                    }
                    active_version = set.version;
                    previous = Some(set);
                    version_index = version_index.checked_add(1).ok_or_else(denied)?;
                } else if receipt.body.definitions_version != active_version {
                    return Err(denied());
                }
            }
            if page_len < 64 {
                break;
            }
        }
        if expected_commit != head_commit
            || version_index != versions.len()
            || active_version != active
            || atomic_pending.is_some()
        {
            return Err(denied());
        }
        let (set, reason) = target.ok_or_else(denied)?;
        Ok((set, reason, id))
    }

    /// Prepare an offline review of an independently admitted canonical set.
    /// The caller must inspect both sets before signing. Installation still
    /// checks authority, the live version and the exact proposed bytes.
    /// # Errors
    /// Refuses unsealed or unauditable history, a stale base, an invalid
    /// rationale, or a proposal without a protected change.
    pub fn pack_seal_review_bytes(
        &self,
        expected_version: u64,
        proposed: &str,
        reason: &str,
    ) -> Result<Vec<u8>, Refusal> {
        let policy = self.pack_seal.as_ref().ok_or_else(denied)?;
        let (active, _, cell_id) = self.audit_store(None)?;
        if active.version != expected_version {
            return Err(stale());
        }
        if !policy.changes_protected(&active, proposed)? {
            return Err(denied());
        }
        policy.review_bytes(self.scope(), &cell_id, &active, proposed, reason)
    }

    pub(crate) fn check_pack_seal(
        &self,
        active: &InstalledDefinitionSet,
        proposed: &str,
    ) -> Result<(), Refusal> {
        let _epoch = self.definition_read()?;
        let cell = self.cell()?;
        let store = cell.owner();
        let bound = store.pack_seal_binding().map_err(Refusal::host)?;
        let configured = self
            .pack_seal
            .as_ref()
            .map(PackSeal::fingerprint)
            .transpose()?;
        if bound != configured {
            return Err(denied());
        }
        if let Some(policy) = &self.pack_seal {
            let (audited, _, cell_id) = self.audit_store_with(store, None)?;
            if audited != *active {
                return Err(if audited.version == active.version {
                    denied()
                } else {
                    stale()
                });
            }
            policy.review(
                self.scope(),
                &cell_id,
                Some(&audited),
                proposed,
                policy.approval.as_ref(),
            )?;
        }
        Ok(())
    }

    pub(super) fn check_seal_fields(input: &InstalledDefinitionInput) -> Result<(), Refusal> {
        if input.diff.get("packSealOverride").is_some()
            || input.diff.get("packSealPolicy").is_some()
        {
            return Err(denied());
        }
        Ok(())
    }

    pub(crate) fn enforce_pack_seal(
        &self,
        store: &HostStore<E>,
        input: &mut InstalledDefinitionInput,
        expected: Option<u64>,
    ) -> Result<(), Refusal> {
        Self::check_seal_fields(input)?;
        let Some(policy) = &self.pack_seal else {
            return Ok(());
        };
        let (active, cell_id) = if store.pack_seal_binding().map_err(Refusal::host)?.is_some() {
            let (audited, _, cell_id) = self.audit_store_with(store, None)?;
            (Some(audited), cell_id)
        } else {
            let active = store
                .read()
                .installed_definitions(None)
                .map_err(Refusal::host)?;
            let head_commit = store.export_commit_count().map_err(Refusal::host)?;
            let head_version = if head_commit == 0 {
                0
            } else {
                store
                    .read()
                    .receipt_at(head_commit)
                    .map_err(Refusal::host)?
                    .ok_or_else(denied)?
                    .body
                    .definitions_version
            };
            if active.as_ref().map_or(0, |set| set.version) != head_version {
                return Err(denied());
            }
            let cell_id = store.cell_id().map_err(Refusal::host)?.ok_or_else(denied)?;
            (active, cell_id)
        };
        if active.as_ref().map(|set| set.version) != expected {
            return Err(stale());
        }
        let audit = policy.review(
            self.scope(),
            &cell_id,
            active.as_ref(),
            &input.canonical_set,
            policy.approval.as_ref(),
        )?;
        let diff = input.diff.as_object_mut().ok_or_else(denied)?;
        diff.insert("packSealPolicy".into(), policy.fingerprint()?.into());
        if let Some(receipt) = audit {
            diff.insert("packSealOverride".into(), receipt);
        }
        Ok(())
    }
}
