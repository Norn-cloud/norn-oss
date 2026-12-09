//! Canonical retained definitions and their serialized replay hash inputs.

use std::collections::BTreeMap;

use norn_ir::{
    ArtifactEnvelope, ArtifactKind, InterfaceDef, LawIR, ObjectTypeDef, PropertyTypeDef,
};
use norn_projections::sqlite_ddl::SqliteDdlInput;
use serde::{Deserialize, Serialize, de::IntoDeserializer};

use super::BindingIndexSpec;
use crate::error::CellError;

pub(super) fn retained_path_equations(
    artifacts: &[ArtifactEnvelope],
) -> Result<BTreeMap<norn_ir::ObjectTypeName, Vec<norn_ir::entity::PathEquation>>, CellError> {
    let mut equations = BTreeMap::new();
    for artifact in artifacts {
        if let norn_ir::ArtifactPayload::Entity(entity) = &artifact.payload {
            if !entity.is_entity_ir_v2()
                || !entity.extensions.as_ref().is_some_and(|extensions| {
                    extensions.contains_key(norn_ir::entity::PATH_EQUATIONS_SLOT)
                })
            {
                continue;
            }
            let root: norn_ir::EntityRoot =
                serde_json::from_value(serde_json::to_value(artifact.payload.to_json_value())?)?;
            if let norn_ir::EntityRoot::V2(root) = root
                && let Some(value) = root
                    .extensions
                    .as_ref()
                    .and_then(|e| e.get(norn_ir::entity::PATH_EQUATIONS_SLOT))
            {
                let declarations = serde_json::from_value(serde_json::to_value(value)?)?;
                if equations
                    .insert(root.object_type.name, declarations)
                    .is_some()
                {
                    return Err(CellError::DefinitionReceiptInvalid(
                        "duplicate path equation owner".into(),
                    ));
                }
            }
        }
    }
    Ok(equations)
}

pub(super) fn canonical_law_artifacts(
    artifacts: &[ArtifactEnvelope],
) -> Result<Vec<ArtifactEnvelope>, CellError> {
    let mut laws: Vec<_> = artifacts
        .iter()
        .filter(|a| a.kind() == ArtifactKind::Law)
        .cloned()
        .collect();
    laws.sort_by(|a, b| a.artifact_id.cmp(&b.artifact_id));
    for artifact in &laws {
        let _: LawIR =
            serde_json::from_value(serde_json::to_value(artifact.payload.to_json_value())?)?;
    }
    if laws
        .windows(2)
        .any(|pair| matches!(pair, [a, b] if a.artifact_id == b.artifact_id))
    {
        return Err(CellError::DefinitionReceiptInvalid(
            "duplicate governing law artifact".to_owned(),
        ));
    }
    Ok(laws)
}

pub(super) fn canonical_setting_artifacts(
    artifacts: &[ArtifactEnvelope],
) -> Result<Vec<ArtifactEnvelope>, CellError> {
    let mut settings: Vec<_> = artifacts
        .iter()
        .filter(|a| a.kind() == ArtifactKind::Setting)
        .cloned()
        .collect();
    settings.sort_by(|a, b| {
        a.artifact_id
            .cmp(&b.artifact_id)
            .then_with(|| a.version.cmp(&b.version))
    });
    for artifact in &settings {
        let _: norn_ir::SettingRoot =
            norn_ir::SettingRoot::deserialize(artifact.payload.to_json_value().into_deserializer())
                .map_err(|error: serde::de::value::Error| {
                    CellError::DefinitionReceiptInvalid(error.to_string())
                })?;
    }
    if settings.windows(2).any(
        |pair| matches!(pair, [a, b] if a.artifact_id == b.artifact_id && a.version == b.version),
    ) {
        return Err(CellError::DefinitionReceiptInvalid(
            "duplicate setting artifact".to_owned(),
        ));
    }
    Ok(settings)
}

/// Hash object/property definitions and invariant-bearing interfaces, including
/// semantics absent from projected DDL.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ReplayDefinitions<'a> {
    pub(super) object_types: BTreeMap<&'a str, &'a ObjectTypeDef>,
    pub(super) property_types: BTreeMap<&'a str, &'a PropertyTypeDef>,
    /// Inheritance models pin all interface contracts, including owners with no
    /// invariants of their own. Flat models retain the invariant-only hash so
    /// existing object/property-only histories keep their identity.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) interfaces: Option<BTreeMap<&'a str, &'a InterfaceDef>>,
    /// Query access paths projected from admitted widget bindings. Omitting
    /// this field preserves hashes for snapshots that predate binding indexes.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(super) binding_indexes: Vec<BindingIndexSpec>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(super) law_artifacts: Vec<ArtifactEnvelope>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(super) setting_artifacts: Vec<ArtifactEnvelope>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub(super) path_equations:
        BTreeMap<norn_ir::ObjectTypeName, Vec<norn_ir::entity::PathEquation>>,
}

impl super::Model {
    /// OBS-EVIDENCE-1: retain laws from the admitted artifact set, never an observation payload.
    /// Install admission checks this exact set against the canonical definition version.
    ///
    /// # Errors
    /// Malformed/duplicate laws or an invalid entity projection.
    pub fn with_governing_laws(self, artifacts: &[ArtifactEnvelope]) -> Result<Self, CellError> {
        Self::new_with_binding_indexes(
            &SqliteDdlInput {
                object_types: &self.object_types().cloned().collect::<Vec<_>>(),
                property_types: &self.inner.property_types,
            },
            &self.inner.interfaces,
            &self.inner.binding_indexes,
            artifacts,
            artifacts,
            &retained_path_equations(artifacts)?,
        )
    }

    /// The `norn.v2/1.0.0` policy of `canonical_set`: the write laws
    /// (invariants, laws and ledger laws) its v2 entities declare, by object
    /// type, and every reviewed setting those laws read. These are the laws a
    /// v2 commit checks its post-state against and an install rechecks live
    /// objects under. A set without v2 entities declares none.
    ///
    /// # Errors
    /// A malformed canonical set, v2 entity extension or setting.
    pub(crate) fn v2_write_laws(
        canonical_set: &str,
    ) -> Result<norn_kernel::action_commit::v2_exec::V2Policy, CellError> {
        let v2 = norn_kernel::action_commit::v2_exec::V2_EXTENSION;
        let artifacts: Vec<ArtifactEnvelope> =
            serde_json::from_str::<Vec<ArtifactEnvelope>>(canonical_set)?
                .into_iter()
                .filter(|artifact| {
                    artifact.kind() == norn_ir::ArtifactKind::Setting
                        || matches!(&artifact.payload, norn_ir::ArtifactPayload::Entity(entity)
                        if entity.extensions.as_ref().is_some_and(|e| e.contains_key(v2)))
                })
                .collect();
        if artifacts
            .iter()
            .all(|artifact| artifact.kind() == norn_ir::ArtifactKind::Setting)
        {
            return Ok(norn_kernel::action_commit::v2_exec::V2Policy::default());
        }
        norn_kernel::action_commit::v2_exec::V2Policy::from_artifacts(&artifacts)
            .map_err(CellError::DefinitionReceiptInvalid)
    }

    /// Exact retained law envelopes, available to effective-instance resolution.
    #[must_use]
    pub fn law_artifacts(&self) -> &[ArtifactEnvelope] {
        &self.inner.law_artifacts
    }

    /// Exact retained setting envelopes, available to effective-dated law evaluation.
    #[must_use]
    pub fn setting_artifacts(&self) -> &[ArtifactEnvelope] {
        &self.inner.setting_artifacts
    }

    /// Retained PATH-EQ-1 declarations, by declaring object type.
    pub(crate) fn path_equations(
        &self,
    ) -> &BTreeMap<norn_ir::ObjectTypeName, Vec<norn_ir::entity::PathEquation>> {
        &self.inner.path_equations
    }

    /// OBS-LEGACY-1: missing historical law retention cannot borrow current authority.
    pub(crate) fn check_governing_laws(&self, canonical_set: &str) -> Result<(), CellError> {
        let artifacts = serde_json::from_str::<Vec<ArtifactEnvelope>>(canonical_set)?;
        if self.inner.path_equations != retained_path_equations(&artifacts)? {
            return Err(CellError::DefinitionReceiptInvalid(
                "retained path equations differ from installed definitions".into(),
            ));
        }
        let expected = canonical_law_artifacts(&artifacts)?;
        if self.inner.law_artifacts.is_empty() && !expected.is_empty() {
            return Err(CellError::LegacyLawSnapshot);
        }
        if self.law_artifacts() != expected {
            return Err(CellError::DefinitionReceiptInvalid(
                "retained governing laws differ from the installed artifact set".to_owned(),
            ));
        }
        let expected_settings = canonical_setting_artifacts(&artifacts)?;
        if self.setting_artifacts() != expected_settings {
            return Err(CellError::DefinitionReceiptInvalid(
                "retained setting artifacts differ from the installed artifact set".to_owned(),
            ));
        }
        Ok(())
    }
}
