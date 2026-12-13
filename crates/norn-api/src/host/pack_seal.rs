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
        if scope.org_id.trim().is_empty()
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
        let policy = self.pack_seal.as_ref().ok_or_else(denied)?;
        let fingerprint = policy.fingerprint()?;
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
        let end = through.unwrap_or(active);
        if end == 0 || end > active {
            return Err(denied());
        }
        let mut previous = None;
        for version in 1..=end {
            let set = store
                .read()
                .installed_definitions(Some(version))
                .map_err(Refusal::host)?
                .ok_or_else(denied)?;
            let export = store
                .export_record(set.commit_seq)
                .map_err(Refusal::host)?
                .ok_or_else(denied)?;
            let record = export.definition_install.ok_or_else(denied)?;
            if set.version != version
                || export.bindings.get("packSealPolicy") != Some(&fingerprint)
                || record.installed != set
                || store
                    .read()
                    .receipt_at(set.commit_seq)
                    .map_err(Refusal::host)?
                    .as_ref()
                    != Some(&export.receipt)
                || record
                    .diff
                    .get("packSealPolicy")
                    .and_then(serde_json::Value::as_str)
                    != Some(fingerprint.as_str())
            {
                return Err(denied());
            }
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
                return Ok((set, approval.map(|(reason, _)| reason)));
            }
            previous = Some(set);
        }
        Err(denied())
    }

    fn seal_cell_id(&self) -> Result<norn_ir::cell_id::CellId, Refusal> {
        self.cell()?
            .owner()
            .cell_id()
            .map_err(Refusal::host)?
            .ok_or_else(denied)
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
        let (active, _) = self.audited_definitions(None)?;
        if active.version != expected_version {
            return Err(stale());
        }
        if !policy.changes_protected(&active, proposed)? {
            return Err(denied());
        }
        policy.review_bytes(
            self.scope(),
            &self.seal_cell_id()?,
            &active,
            proposed,
            reason,
        )
    }

    pub(crate) fn check_pack_seal(
        &self,
        active: &InstalledDefinitionSet,
        proposed: &str,
    ) -> Result<(), Refusal> {
        if let Some(policy) = &self.pack_seal {
            policy.review(
                self.scope(),
                &self.seal_cell_id()?,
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
