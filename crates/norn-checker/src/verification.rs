//! Structural law admission checks and type-owner indexing.

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::{
    ArtifactEnvelope, ArtifactKind, LawIR, LawModality, LawRoot, LawTiming, PropertyTypeName,
};

use crate::entity_scopes::{ScopedView, ScopedViews};
use crate::{Diagnostic, DiagnosticCode, DiagnosticRemediation, DiagnosticSeverity, Span};

/// Stable law diagnostic codes.
pub mod codes {
    pub const UNRESOLVED_SCOPE: &str = "core.laws.unresolved_scope";
    pub const INVALID_DOCUMENT: &str = "law.validation.invalid_document";
    pub const UNSUPPORTED_TEMPORAL: &str = "law.validation.unsupported_temporal";
    pub const PREDICATE_TYPE: &str = "law.model.predicate_type";
    pub const UNKNOWN_BINDING: &str = "law.model.unknown_binding";
    pub const WEAKENS_INHERITED: &str = "law.model.weakens_inherited";
    pub const CLOSURE_REFUSED: &str = "law.model.closure_refused";
    pub const CROSS_ENTITY_DEADLOCK: &str = "domain.law.cross_entity_transition_deadlock";
}

pub(crate) type LawTypeOwners<'a> = BTreeMap<String, Option<&'a ArtifactEnvelope>>;

pub(crate) fn law_type_owners<'a>(view: &ScopedView<'a>) -> LawTypeOwners<'a> {
    let mut interfaces = BTreeMap::<_, BTreeSet<_>>::new();
    for (definition, owner) in view
        .layer()
        .interfaces
        .iter()
        .zip(&view.layer().interface_owners)
    {
        if let Some(artifact) = view.pool().get(*owner) {
            interfaces
                .entry((artifact.artifact_id.as_str(), artifact.version.as_str()))
                .or_default()
                .insert(definition.name.as_str());
        }
    }
    let catalog = view.catalog();
    let mut owners = BTreeMap::new();
    for artifact in view.pool().iter().copied() {
        let key = (artifact.artifact_id.as_str(), artifact.version.as_str());
        let mut names = interfaces.get(&key).cloned().unwrap_or_default();
        if let Some(Ok(object)) = catalog.object_type(&artifact.artifact_id) {
            names.insert(object.name.as_str());
        }
        for name in names {
            owners
                .entry(name.to_owned())
                .and_modify(|owner| *owner = None)
                .or_insert(Some(artifact));
        }
    }
    owners
}

pub(crate) fn finding(
    code: &str,
    artifact: &ArtifactEnvelope,
    pointer: &str,
    message: impl Into<String>,
) -> Diagnostic {
    Diagnostic {
        witness: None,
        code: DiagnosticCode::new(code),
        severity: DiagnosticSeverity::Error,
        message: message.into(),
        span: Some(Span::pointer(pointer)),
        artifact_id: Some(artifact.artifact_id.clone()),
        remediation: crate::RemediationHint::Suggested(DiagnosticRemediation::FixDefinition),
    }
}

fn decode(artifact: &ArtifactEnvelope) -> Result<LawIR, String> {
    serde_json::to_value(artifact.payload.to_json_value())
        .and_then(serde_json::from_value)
        .map_err(|error| error.to_string())
}

/// Decode and locally check one law artifact.
#[must_use]
pub fn check_law_local(artifact: &ArtifactEnvelope) -> Vec<Diagnostic> {
    let law = match decode(artifact) {
        Ok(law) => law,
        Err(error) => {
            return vec![finding(
                codes::INVALID_DOCUMENT,
                artifact,
                "/payload",
                error,
            )];
        }
    };
    let mut out = Vec::new();
    let root = match &law.scope.root {
        LawRoot::Company(id)
        | LawRoot::App(id)
        | LawRoot::Pack(id)
        | LawRoot::Cell(id)
        | LawRoot::Entity(id) => id,
    };
    if [&law.id, &law.owner, &law.rationale, &law.subject, root]
        .iter()
        .any(|v| v.trim().is_empty())
        || law.scope.object_types.is_empty()
        || law
            .scope
            .object_types
            .iter()
            .chain(&law.scope.commitments)
            .any(|v| v.trim().is_empty())
    {
        out.push(finding(
            codes::INVALID_DOCUMENT,
            artifact,
            "/payload",
            "law identity, owner, rationale, subject, root and object types must be explicit and nonblank",
        ));
    }
    if !matches!(law.modality, LawModality::Eventually { .. }) && law.timing.is_some() {
        out.push(finding(
            codes::UNSUPPORTED_TEMPORAL,
            artifact,
            "/payload/timing",
            "timing bounds are supported only on eventually; safety and strong-until are unbounded",
        ));
    }
    if let Some(LawTiming::Within { millis }) = &law.timing
        && crate::deontic::canonical_positive_millis(millis).is_none()
    {
        out.push(finding(
            codes::INVALID_DOCUMENT,
            artifact,
            "/payload/timing/millis",
            "timing.millis must be a canonical positive integer string",
        ));
    }
    if let Err(refusal) = crate::law_exceptions::check_tree(&law.id, &law.exceptions) {
        out.push(finding(
            refusal.code(),
            artifact,
            "/payload/exceptions",
            format!("{refusal:?}"),
        ));
    }
    out
}

/// Whole-set structural law admission.
#[must_use]
pub fn check_law_set(
    artifacts: &[ArtifactEnvelope],
    base: &[ArtifactEnvelope],
    registry: &BTreeSet<PropertyTypeName>,
) -> Vec<Diagnostic> {
    let views = ScopedViews::new(artifacts, base, registry);
    check_law_set_in(artifacts, base, registry, &views)
}

pub(crate) fn check_law_set_in(
    artifacts: &[ArtifactEnvelope],
    _base: &[ArtifactEnvelope],
    _registry: &BTreeSet<PropertyTypeName>,
    views: &ScopedViews<'_>,
) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    for artifact in artifacts.iter().filter(|a| a.kind() == ArtifactKind::Law) {
        let Ok(law) = decode(artifact) else {
            continue;
        };
        let view = views.known(artifact);
        let owners = view.law_type_owners();
        if !owners.contains_key(law.subject.as_str()) {
            out.push(finding(
                codes::UNKNOWN_BINDING,
                artifact,
                "/payload/subject",
                format!(
                    "law subject '{}' does not bind to a visible entity or interface",
                    law.subject
                ),
            ));
        }
    }
    out
}
