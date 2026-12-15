//! Bind a quantity declaration to the exact ontology envelope in its install set.

use std::collections::BTreeSet;

use norn_ir::business_pack::QuantityLedgerRoot;
use norn_ir::{
    ArtifactEnvelope, ArtifactKind, ArtifactLifecycle, ArtifactPayload, JsonValue,
    OntologyPackRoot, OntologyTermStatus,
};

use crate::Diagnostic;

/// Decode and bind a ledger carrier, returning `None` for other artifact kinds.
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
    let invalid = |msg: &str| {
        Box::new(crate::artifact_set::finding(
            "business_pack.validation.invalid_payload",
            msg.to_owned(),
            artifact,
            "/payload/ledger/ontologyArtifact",
        ))
    };
    let root: QuantityLedgerRoot = payload.to_json_value().decode().map_err(|e| invalid(&e))?;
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
    let ontology: OntologyPackRoot = target
        .payload
        .to_json_value()
        .decode()
        .map_err(|_decode| invalid("ledger pin must resolve to an ontology pack"))?;
    let terms: BTreeSet<&str> = ontology
        .terms
        .iter()
        .filter(|t| t.status == OntologyTermStatus::Active)
        .map(|t| t.term_id.as_str())
        .collect();
    if root.ledger.units.iter().any(|u| {
        !terms.contains(u.unit_term_id.as_str())
            || !terms.contains(u.quantity_kind_term_id.as_str())
    }) {
        return Err(invalid(
            "declared units and quantity kinds must be active terms of the pinned ontology",
        ));
    }
    Ok(Some(root))
}
