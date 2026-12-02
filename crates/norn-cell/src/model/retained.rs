//! Canonical retained definitions and their serialized replay hash inputs.

use std::collections::BTreeMap;

use norn_ir::{
    ArtifactEnvelope, ArtifactKind, InterfaceDef, LawIR, ObjectTypeDef, PropertyTypeDef,
};
use serde::Serialize;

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
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub(super) path_equations:
        BTreeMap<norn_ir::ObjectTypeName, Vec<norn_ir::entity::PathEquation>>,
}
