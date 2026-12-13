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

    fn review(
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

fn verify_audited_install<'a, E: SqlEngine>(
    store: &HostStore<E>,
    set: &InstalledDefinitionSet,
    export: &'a norn_cell::export::ExportRecord,
    committed: &norn_cell::store::Receipt,
    fingerprint: &str,
    scope_key: &str,
) -> Result<&'a norn_cell::store::DefinitionInstallRecord, Refusal> {
    let record = export.definition_install.as_ref().ok_or_else(denied)?;
    let batch_bytes =
        norn_ir::canonical::canonical_json_of(&export.batch).map_err(Refusal::host)?;
    let batch_hash = norn_ir::canonical::HashProfile::Norn1.hash_canonical_bytes(&batch_bytes);
    if export.bindings.get("packSealPolicy").map(String::as_str) != Some(fingerprint)
        || export.bindings.get("scope").map(String::as_str) != Some(scope_key)
        || export.batch.scope != scope_key
        || record.installed != *set
        || *committed != export.receipt
        || committed.body.commit_seq != set.commit_seq
        || committed.body.definitions_version != set.version
        || committed.body.first_event_seq == 0
        || committed.body.request_hash != batch_hash
        || record
            .diff
            .get("packSealPolicy")
            .and_then(serde_json::Value::as_str)
            != Some(fingerprint)
        || usize::try_from(committed.body.event_count) != Ok(export.entries.len())
        || export.entries.len() != export.batch.events.len()
        || export.entries.is_empty()
    {
        return Err(denied());
    }
    let ledger = store
        .read()
        .ledger_page(
            committed.body.first_event_seq.saturating_sub(1),
            export.entries.len(),
        )
        .map_err(Refusal::host)?;
    if ledger != export.entries
        || ledger.last().map(|entry| entry.hash.as_str())
            != Some(committed.body.ledger_head.as_str())
        || !export
            .entries
            .iter()
            .zip(&export.batch.events)
            .all(|(entry, event)| entry.event == *event)
    {
        return Err(denied());
    }
    let expected_kind = if record.readmission.is_some() {
        "definitions.readmitted"
    } else {
        "definitions.installed"
    };
    let mut def_events = export.batch.events.iter().filter(|event| {
        event.get("type").and_then(norn_ir::RuntimeValue::as_str) == Some(expected_kind)
    });
    let Some(def_event) = def_events.next() else {
        return Err(denied());
    };
    if def_events.next().is_some() {
        return Err(denied());
    }
    let expected_previous =
        norn_ir::runtime::encode(&(set.version > 1).then_some(set.version.saturating_sub(1)))
            .map_err(Refusal::host)?;
    let expected_diff = norn_ir::runtime::encode(&record.diff).map_err(Refusal::host)?;
    if def_event
        .get("version")
        .and_then(norn_ir::RuntimeValue::as_i64)
        != i64::try_from(set.version).ok()
        || def_event.get("previousVersion") != Some(&expected_previous)
        || def_event
            .get("receiptSha256")
            .and_then(norn_ir::RuntimeValue::as_str)
            != Some(set.receipt_sha256.as_str())
        || def_event.get("diff") != Some(&expected_diff)
    {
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

    fn audit_store(
        &self,
        through: Option<u64>,
    ) -> Result<(InstalledDefinitionSet, Option<String>, norn_ir::cell_id::CellId), Refusal> {
        let policy = self.pack_seal.as_ref().ok_or_else(denied)?;
        let fingerprint = policy.fingerprint()?;
        let scope_key = self.scope().key();
        let _epoch = self.definition_read()?;
        let cell = self.cell()?;
        let store = cell.owner();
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
        let head_receipt = store
            .read()
            .receipt_at(head_commit)
            .map_err(Refusal::host)?
            .ok_or_else(denied)?;
        if usize::try_from(active).ok() != Some(versions.len())
            || head_receipt.body.definitions_version != active
        {
            return Err(denied());
        }
        let end = through.unwrap_or(active);
        if end == 0 || end > active {
            return Err(denied());
        }
        let end_len = usize::try_from(end).map_err(|_error| denied())?;
        let mut previous: Option<InstalledDefinitionSet> = None;
        for (index, set) in versions.into_iter().take(end_len).enumerate() {
            let version = u64::try_from(index)
                .ok()
                .and_then(|number| number.checked_add(1))
                .ok_or_else(denied)?;
            if set.version != version
                || previous
                    .as_ref()
                    .is_some_and(|prior| prior.commit_seq >= set.commit_seq)
            {
                return Err(denied());
            }
            let export = store
                .export_record(set.commit_seq)
                .map_err(Refusal::host)?
                .ok_or_else(denied)?;
            let committed = store
                .read()
                .receipt_at(set.commit_seq)
                .map_err(Refusal::host)?
                .ok_or_else(denied)?;
            let record = verify_audited_install(
                store,
                &set,
                &export,
                &committed,
                &fingerprint,
                &scope_key,
            )?;
            let receipt = record.diff.get("packSealOverride");
            let approval = receipt.map(stored_approval).transpose()?;
            let expected = policy.review(
                self.scope(),
                &id,
                previous.as_ref(),
                &set.canonical_set,
                approval.as_ref(),
            )?;
            if expected.as_ref() != receipt {
                return Err(denied());
            }
            if version == end {
                return Ok((set, approval.map(|(reason, _)| reason), id));
            }
            previous = Some(set);
        }
        Err(denied())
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
            let cell_id = store.cell_id().map_err(Refusal::host)?.ok_or_else(denied)?;
            policy.review(
                self.scope(),
                &cell_id,
                Some(active),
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
        let active = store
            .read()
            .installed_definitions(None)
            .map_err(Refusal::host)?;
        if active.as_ref().map(|set| set.version) != expected {
            return Err(stale());
        }
        let cell_id = store.cell_id().map_err(Refusal::host)?.ok_or_else(denied)?;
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

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use std::collections::BTreeSet;
    use std::path::Path;

    use ed25519_dalek::{Signature, Signer as _, SigningKey};
    use norn_cell::{
        HostStore, InstalledDefinitionInput, StoreOptions,
        engine::{NativeEngine, SqlEngine as _, SqlValue},
    };

    use crate::{
        action_admission::Serving,
        host::{DevHost, PackSeal, reopen_model},
        scope::CellScope,
    };

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn item_set(name: &str) -> String {
        format!(
            r#"[{{"artifactId":"seal.Item.entity","dependencies":[],"irVersion":"0.1","kind":"entity","lifecycle":"active","name":"{name}","namespace":"seal","provenance":{{"source":"system","sourcePath":"t"}},"scope":{{}},"version":"1.0.0","payload":{{"entityVersion":"2.0","objectType":{{"identity":[{{"name":"primary","properties":["id"]}}],"links":[],"name":"seal.Item","properties":[{{"id":"id","type":{{"kind":"text"}}}}]}}}}}}]"#
        )
    }

    fn def_input(
        canonical_set: String,
        receipt: &str,
        diff: serde_json::Value,
        installed_at: u64,
    ) -> InstalledDefinitionInput {
        InstalledDefinitionInput {
            canonical_set,
            registry: Vec::new(),
            receipt_sha256: receipt.to_owned(),
            admission_receipt: None,
            readmission: None,
            diff,
            installed_at,
            layout: None,
        }
    }

    fn sealed_host(
        path: &Path,
        scope: &CellScope,
        original: &str,
        policy: &PackSeal,
    ) -> Result<DevHost<NativeEngine>, Box<dyn std::error::Error>> {
        let model = reopen_model(original, Serving::ACTIONS).map_err(|e| e.message)?;
        let fp = policy.fingerprint().map_err(|e| e.message)?;
        let store = HostStore::provision_definitions(
            NativeEngine::open(path, StoreOptions::default())?,
            model,
            &def_input(
                original.to_owned(),
                "v1",
                serde_json::json!({"packSealPolicy": fp}),
                1,
            ),
            &scope.key(),
        )?;
        DevHost::from_store(store, scope.clone(), |c| c.payload.clone())
            .map_err(|e| e.message.into())
    }

    #[test]
    fn check_pack_seal_and_review_bytes_enforce_binding_and_version() -> TestResult {
        let dir = tempfile::tempdir()?;
        let scope = CellScope {
            org_id: "org_seal".into(),
            environment_id: "dev".into(),
        };
        let original = item_set("seal.Item");
        let changed = item_set("Updated Item");
        let ids = BTreeSet::from(["seal.Item.entity".to_owned()]);
        let root = SigningKey::from_bytes(&[9; 32]);
        let other_root = SigningKey::from_bytes(&[10; 32]);
        let policy = PackSeal::new(root.verifying_key().to_bytes(), &original, &ids)
            .map_err(|e| e.message)?;
        let other = PackSeal::new(other_root.verifying_key().to_bytes(), &original, &ids)
            .map_err(|e| e.message)?;
        let unsealed_host =
            sealed_host(&dir.path().join("sealed.sqlite"), &scope, &original, &policy)?;
        let active = unsealed_host
            .active_definitions()
            .map_err(|e| e.message)?
            .ok_or("missing active definitions")?;
        let cell_id = unsealed_host
            .cell()
            .map_err(|e| e.message)?
            .owner()
            .cell_id()?
            .ok_or("missing cell ID")?;
        let mut zero_active = active.clone();
        zero_active.version = 0;
        assert_eq!(
            policy
                .review_bytes(&scope, &cell_id, &zero_active, &changed, "zero")
                .err()
                .ok_or("version zero accepted")?
                .code,
            "defs.sealed"
        );
        assert_eq!(
            unsealed_host
                .check_pack_seal(&active, &original)
                .err()
                .ok_or("unsealed host planned on sealed store")?
                .code,
            "defs.sealed"
        );
        let wrong_host = unsealed_host.with_pack_seal(other);
        assert_eq!(
            wrong_host
                .check_pack_seal(&active, &original)
                .err()
                .ok_or("mismatched seal planned")?
                .code,
            "defs.sealed"
        );
        let right_host = wrong_host.with_pack_seal(policy);
        assert!(right_host.check_pack_seal(&active, &original).is_ok());
        Ok(())
    }

    #[test]
    fn audit_rejects_forged_journal_override() -> TestResult {
        let dir = tempfile::tempdir()?;
        let scope = CellScope {
            org_id: "org_seal".into(),
            environment_id: "dev".into(),
        };
        let original = item_set("seal.Item");
        let changed = item_set("Updated Item");
        let ids = BTreeSet::from(["seal.Item.entity".to_owned()]);
        let root = SigningKey::from_bytes(&[9; 32]);
        let make_policy = || {
            PackSeal::new(root.verifying_key().to_bytes(), &original, &ids).map_err(|e| e.message)
        };
        let path = dir.path().join("forged.sqlite");
        let host =
            sealed_host(&path, &scope, &original, &make_policy()?)?.with_pack_seal(make_policy()?);
        let active = host
            .active_definitions()
            .map_err(|e| e.message)?
            .ok_or("missing active definitions")?;
        let cell_id = host
            .cell()
            .map_err(|e| e.message)?
            .owner()
            .cell_id()?
            .ok_or("missing cell ID")?;
        let review_a = host
            .pack_seal_review_bytes(1, &changed, "approved A")
            .map_err(|e| e.message)?;
        let review_b = host
            .pack_seal_review_bytes(1, &changed, "approved B")
            .map_err(|e| e.message)?;
        let sig_a = root.sign(&review_a).to_bytes();
        let sig_b = root.sign(&review_b).to_bytes();
        let host = host.with_pack_seal(make_policy()?.with_approval("approved A".into(), sig_a));
        let changed_model = reopen_model(&changed, Serving::ACTIONS).map_err(|e| e.message)?;
        let v2 = host
            .install_definitions(
                changed_model,
                def_input(changed.clone(), "v2", serde_json::json!({}), 2),
                Some(1),
            )
            .map_err(|e| e.message)?;
        assert_eq!(
            host.audit_pack_seal(2).map_err(|e| e.message)?,
            Some("approved A".to_owned())
        );

        let forged_override = make_policy()?
            .review(
                &scope,
                &cell_id,
                Some(&active),
                &changed,
                Some(&("approved B".to_owned(), Signature::from_bytes(&sig_b))),
            )
            .map_err(|e| e.message)?
            .ok_or("missing forged override")?;
        let mut forged = host
            .cell()
            .map_err(|e| e.message)?
            .owner()
            .export_record(v2.commit_seq)?
            .ok_or("missing v2 export record")?;
        if let Some(install) = forged.definition_install.as_mut()
            && let Some(diff) = install.diff.as_object_mut()
        {
            diff.insert("packSealOverride".into(), forged_override);
        }
        let forged_hash = forged.hash()?;
        let forged_json = serde_json::to_string(&forged)?;
        let v2_commit = i64::try_from(v2.commit_seq)?;
        let raw = NativeEngine::open(&path, StoreOptions::default())?;
        raw.definition_writes(|| {
            raw.execute(
                r#"UPDATE "_norn_export_journal" SET "hash" = ?1, "record" = ?2 WHERE "commit_seq" = ?3"#,
                &[
                    SqlValue::Text(forged_hash),
                    SqlValue::Text(forged_json),
                    SqlValue::Integer(v2_commit),
                ],
            )
        })?;
        assert!(host.audit_pack_seal(2).is_err());
        assert!(host.pack_seal_deviations().is_err());
        assert!(host.pack_seal_review_bytes(2, &original, "restore").is_err());
        Ok(())
    }

    #[test]
    fn audit_rejects_active_pointer_rollback() -> TestResult {
        let dir = tempfile::tempdir()?;
        let scope = CellScope {
            org_id: "org_seal".into(),
            environment_id: "dev".into(),
        };
        let original = item_set("seal.Item");
        let changed = item_set("Updated Item");
        let ids = BTreeSet::from(["seal.Item.entity".to_owned()]);
        let root = SigningKey::from_bytes(&[9; 32]);
        let make_policy = || {
            PackSeal::new(root.verifying_key().to_bytes(), &original, &ids).map_err(|e| e.message)
        };
        let path = dir.path().join("rollback.sqlite");
        let host =
            sealed_host(&path, &scope, &original, &make_policy()?)?.with_pack_seal(make_policy()?);
        let review = host
            .pack_seal_review_bytes(1, &changed, "override")
            .map_err(|e| e.message)?;
        let host = host.with_pack_seal(
            make_policy()?.with_approval("override".into(), root.sign(&review).to_bytes()),
        );
        let changed_model = reopen_model(&changed, Serving::ACTIONS).map_err(|e| e.message)?;
        host.install_definitions(
            changed_model,
            def_input(changed.clone(), "v2", serde_json::json!({}), 2),
            Some(1),
        )
        .map_err(|e| e.message)?;
        let raw = NativeEngine::open(&path, StoreOptions::default())?;
        raw.definition_writes(|| {
            raw.execute(r#"UPDATE "_norn_definition_active" SET "version" = 1"#, &[])
        })?;
        assert!(host.pack_seal_deviations().is_err());
        assert!(host.audit_pack_seal(1).is_err());
        assert!(host.pack_seal_review_bytes(1, &changed, "again").is_err());
        Ok(())
    }
}
