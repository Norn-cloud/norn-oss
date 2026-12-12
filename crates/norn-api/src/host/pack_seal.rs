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

    fn review(
        &self,
        scope: &CellScope,
        cell_id: &norn_ir::cell_id::CellId,
        active: Option<&InstalledDefinitionSet>,
        proposed: &str,
    ) -> Result<Option<serde_json::Value>, Refusal> {
        let Some(active) = active else {
            self.check_initial(proposed)?;
            return Ok(None);
        };
        let ids = self.baseline.keys().cloned().collect();
        let next = pins(proposed, &ids)?;
        let prior = pins(&active.canonical_set, &ids)?;
        if prior == next {
            return Ok(None);
        }
        let (reason, signature) = self.approval.as_ref().ok_or_else(denied)?;
        let bytes = self.review_bytes(scope, cell_id, active, proposed, reason)?;
        self.root
            .verify_strict(&bytes, signature)
            .map_err(|_error| denied())?;
        Ok(Some(serde_json::json!({
            "reviewSha256": sha256_hex(&bytes),
            "rootSha256": sha256_hex(self.root.as_bytes()),
            "signature": URL_SAFE_NO_PAD.encode(signature.to_bytes()),
            "reason": reason,
            "inheritedGuarantees": false,
            "baseVersion": active.version,
        })))
    }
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
    /// No active definition set or unreadable artifacts.
    pub fn pack_seal_deviations(&self) -> Result<Option<Vec<String>>, Refusal> {
        let Some(policy) = &self.pack_seal else {
            return Ok(None);
        };
        let active = self.active_definitions()?.ok_or_else(denied)?;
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

    pub(crate) fn check_pack_seal(
        &self,
        active: &InstalledDefinitionSet,
        proposed: &str,
    ) -> Result<(), Refusal> {
        if let Some(policy) = &self.pack_seal {
            let cell_id = self
                .cell()?
                .owner()
                .cell_id()
                .map_err(Refusal::host)?
                .ok_or_else(denied)?;
            policy.review(self.scope(), &cell_id, Some(active), proposed)?;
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
            return Err(Refusal::new(
                http::StatusCode::CONFLICT,
                "defs.stale",
                "the protected definitions changed",
                "replan against the current revision",
            ));
        }
        let cell_id = store.cell_id().map_err(Refusal::host)?.ok_or_else(denied)?;
        let audit = policy.review(
            self.scope(),
            &cell_id,
            active.as_ref(),
            &input.canonical_set,
        )?;
        let diff = input.diff.as_object_mut().ok_or_else(denied)?;
        diff.insert("packSealPolicy".into(), policy.fingerprint()?.into());
        if let Some(receipt) = audit {
            diff.insert("packSealOverride".into(), receipt);
        }
        Ok(())
    }
}
