//! Bind a quantity declaration to the exact ontology envelope in its install set.
use crate::Diagnostic;
use norn_ir::business_pack::QuantityLedgerRoot;
use norn_ir::{
    ArtifactEnvelope, ArtifactKind, ArtifactLifecycle, ArtifactPayload, JsonValue,
    OntologyPackRoot, OntologyTermStatus,
};

/// Decode and bind a ledger carrier, returning `None` for other artifact kinds.
///
/// # Errors
/// A malformed carrier, unresolved ontology digest, or missing active unit term.
pub fn bound_declaration(
    artifact: &ArtifactEnvelope,
    visible: &[ArtifactEnvelope],
    base: &[ArtifactEnvelope],
) -> Result<Option<QuantityLedgerRoot>, Box<Diagnostic>> {
    let ArtifactPayload::BusinessPack(payload) = &artifact.payload else {
        return Ok(None);
    };
    if payload.pack_kind.as_value().and_then(JsonValue::as_string) != Some("quantity_ledger") {
        return Ok(None);
    }
    let invalid = |message: &str| {
        Box::new(crate::artifact_set::finding(
            "business_pack.validation.invalid_payload",
            message.to_owned(),
            artifact,
            "/payload/ledger/ontologyArtifact",
        ))
    };
    let root: QuantityLedgerRoot = serde_json::to_value(payload)
        .and_then(serde_json::from_value)
        .map_err(|error| invalid(&error.to_string()))?;
    let pin = &root.ledger.ontology_artifact;
    if root.pack_id != artifact.artifact_id
        || root.ledger.pack_id != root.pack_id
        || root.pack_version != artifact.version
    {
        return Err(invalid("ledger identity must match its carrier envelope"));
    }
    let target = visible
        .iter()
        .chain(base)
        .find(|a| a.artifact_id == pin.artifact_id)
        .ok_or_else(|| invalid("ledger ontology is missing from the installed set"))?;
    if !matches!(
        target.lifecycle,
        ArtifactLifecycle::Active | ArtifactLifecycle::Approved
    ) || target.version != pin.artifact_version
        || target.kind() != ArtifactKind::BusinessPack
        || crate::scope_conflict(&artifact.scope, &target.scope).is_some()
        || !artifact.dependencies.iter().any(|d| {
            d.required
                && d.kind == ArtifactKind::BusinessPack
                && d.artifact_id == pin.artifact_id
                && d.version.as_ref() == Some(&pin.artifact_version)
        })
        || !crate::receipt::ArtifactRef::of(target).is_ok_and(|r| r.sha256 == pin.artifact_sha256)
    {
        return Err(invalid(
            "ledger requires an exact dependency on the promoted ontology envelope and its receipt digest",
        ));
    }
    let ontology: OntologyPackRoot = serde_json::to_value(target.payload.to_json_value())
        .and_then(serde_json::from_value)
        .map_err(|_decode| invalid("ledger pin must resolve to an ontology pack"))?;
    let terms = ontology
        .terms
        .iter()
        .filter(|term| term.status == OntologyTermStatus::Active)
        .map(|term| term.term_id.as_str())
        .collect::<std::collections::BTreeSet<_>>();
    if root.ledger.units.iter().any(|unit| {
        !terms.contains(unit.unit_term_id.as_str())
            || !terms.contains(unit.quantity_kind_term_id.as_str())
    }) {
        return Err(invalid(
            "declared units and quantity kinds must be active terms of the pinned ontology",
        ));
    }
    Ok(Some(root))
}
