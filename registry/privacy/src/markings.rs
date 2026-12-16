#![doc = " Canonical privacy catalog. Regenerate through the `norn-cell`"]
#![doc = " `path_equations::privacy_catalog_matches_typed_source` test."]
use norn_ir::{
    ArtifactEnvelope, ArtifactLifecycle, ArtifactPayload, ArtifactProvenance, EntityIrVersion,
    MarkingCatalogRootV2, MarkingId, MarkingIr, MarkingSeverity, MaskPolicy, ProvenanceSource,
    ScopeRef,
};

fn marking(id: &str, label: &str, severity: MarkingSeverity, mask: MaskPolicy) -> MarkingIr {
    MarkingIr {
        id: MarkingId(id.into()),
        label: label.into(),
        severity,
        category: id.into(),
        mask,
    }
}

#[doc = " The shipped markings, including every marking referenced by core value types."]
pub fn artifact() -> Result<ArtifactEnvelope, serde_json::Error> {
    let root = MarkingCatalogRootV2 {
        entity_version: EntityIrVersion::V2_0,
        markings: vec![
            marking(
                "pii.contact",
                "Contact",
                MarkingSeverity::High,
                MaskPolicy::Pseudonym {
                    subject: "Customer".into(),
                },
            ),
            marking(
                "pii.identity",
                "Government identity",
                MarkingSeverity::Critical,
                MaskPolicy::Refuse {},
            ),
            marking(
                "pii.financial",
                "Personal financial",
                MarkingSeverity::High,
                MaskPolicy::Redacted {},
            ),
            marking(
                "confidential.finance",
                "Confidential financial",
                MarkingSeverity::High,
                MaskPolicy::Redacted {},
            ),
            marking(
                "pii.health",
                "Personal health",
                MarkingSeverity::Critical,
                MaskPolicy::Redacted {},
            ),
        ],
        extensions: None,
    };
    Ok(ArtifactEnvelope {
        ir_version: "0.1".into(),
        artifact_id: "privacy.markings.entity".into(),
        namespace: "privacy".into(),
        name: "Personal data markings".into(),
        version: "0.1.0".into(),
        lifecycle: ArtifactLifecycle::Active,
        scope: ScopeRef::default(),
        dependencies: Vec::new(),
        provenance: ArtifactProvenance {
            source: ProvenanceSource::System,
            source_path: Some("registry/privacy/src/markings.rs".into()),
            actor_id: None,
            created_at: None,
        },
        payload: ArtifactPayload::Entity(serde_json::from_str(&serde_json::to_string(&root)?)?),
    })
}
