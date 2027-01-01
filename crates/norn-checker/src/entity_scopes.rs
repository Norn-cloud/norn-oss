mod refs;
mod view;

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::{ArtifactEnvelope, EntityRoot, PropertyTypeName, ScopeRef};

use crate::artifact_set::scope_conflict;
use crate::{Diagnostic, Span};

pub(crate) use refs::check_decoded_entity_reference_scopes;
pub use refs::check_entity_reference_scopes_all;
pub(crate) use view::AdmissionViews;
pub use view::{Model, ScopedView, ScopedViews};

pub(crate) type ScopeKey = [Option<String>; 5];

fn dimensions(scope: &ScopeRef) -> [Option<&str>; 5] {
    [
        scope.org_id.as_deref(),
        scope.tenant_id.as_deref(),
        scope.workspace_id.as_deref(),
        scope.environment_id.as_deref(),
        scope.business_unit_id.as_deref(),
    ]
}

pub(crate) fn scope_key(scope: &ScopeRef) -> ScopeKey {
    dimensions(scope).map(|dimension| dimension.map(str::to_owned))
}

pub(crate) fn scopes_overlap(left: &ScopeRef, right: &ScopeRef) -> bool {
    dimensions(left)
        .into_iter()
        .zip(dimensions(right))
        .all(|(a, b)| a.is_none() || b.is_none() || a == b)
}

#[must_use]
pub fn scope_visible(consumer: &ScopeRef, target: &ScopeRef) -> bool {
    scope_conflict(consumer, target).is_none()
}

#[must_use]
pub const fn check_executables(_artifacts: &[ArtifactEnvelope]) -> Vec<Diagnostic> {
    Vec::new()
}

pub(crate) fn scoped_path_equation_findings(
    _artifacts: &[ArtifactEnvelope],
    _base: &[ArtifactEnvelope],
    _registry: &BTreeSet<PropertyTypeName>,
    _views: &ScopedViews<'_>,
) -> Vec<Diagnostic> {
    Vec::new()
}

pub(crate) fn check_cross_scope_duplicates<'a>(
    artifacts: impl IntoIterator<Item = (&'a ArtifactEnvelope, &'a EntityRoot)>,
    base: impl IntoIterator<Item = (&'a ArtifactEnvelope, &'a EntityRoot)>,
) -> Vec<Diagnostic> {
    let mut base_types: BTreeMap<String, &ArtifactEnvelope> = BTreeMap::new();
    let mut base_props: BTreeMap<String, &ArtifactEnvelope> = BTreeMap::new();
    for (artifact, root) in base {
        match root {
            EntityRoot::V2(root) => {
                base_types
                    .entry(root.object_type.name.0.clone())
                    .or_insert(artifact);
            }
            EntityRoot::V2Interface(root) => {
                base_types
                    .entry(root.interface.name.0.clone())
                    .or_insert(artifact);
            }
            EntityRoot::V2PropertyTypes(root) => {
                for def in &root.property_types {
                    base_props.entry(def.name.0.clone()).or_insert(artifact);
                }
            }
            EntityRoot::V2Extension(_) | EntityRoot::V2Markings(_) => {}
        }
    }
    let mut types = DupTypeState {
        base: base_types,
        seen: BTreeMap::new(),
        out: Vec::new(),
    };
    let mut seen_props: BTreeMap<String, &ArtifactEnvelope> = BTreeMap::new();
    for (artifact, root) in artifacts {
        match root {
            EntityRoot::V2(root) => {
                types.check(
                    artifact,
                    &root.object_type.name.0,
                    "/payload/objectType/name",
                    crate::object_types::codes::SHADOWS_BASE,
                    crate::object_types::codes::DUPLICATE_NAME,
                );
            }
            EntityRoot::V2Interface(root) => {
                types.check(
                    artifact,
                    &root.interface.name.0,
                    "/payload/interface/name",
                    crate::interfaces::codes::SHADOWS_BASE,
                    crate::interfaces::codes::DUPLICATE_NAME,
                );
            }
            EntityRoot::V2PropertyTypes(root) => {
                for (index, def) in root.property_types.iter().enumerate() {
                    let name = &def.name.0;
                    let pointer = format!("/payload/propertyTypes/{index}/name");
                    if let Some(owner) = base_props
                        .get(name)
                        .or_else(|| seen_props.get(name))
                        .filter(|owner| !scope_visible(&artifact.scope, &owner.scope))
                    {
                        types.out.push(dup_finding(
                            crate::property_types::codes::DUPLICATE_NAME,
                            format!(
                                "property type {name:?} is already defined by artifact {:?}",
                                owner.artifact_id
                            ),
                            artifact,
                            &pointer,
                        ));
                    } else {
                        seen_props.entry(name.clone()).or_insert(artifact);
                    }
                }
            }
            EntityRoot::V2Extension(_) | EntityRoot::V2Markings(_) => {}
        }
    }
    types.out
}

struct DupTypeState<'a> {
    base: BTreeMap<String, &'a ArtifactEnvelope>,
    seen: BTreeMap<String, &'a ArtifactEnvelope>,
    out: Vec<Diagnostic>,
}

impl<'a> DupTypeState<'a> {
    fn check(
        &mut self,
        artifact: &'a ArtifactEnvelope,
        name: &str,
        pointer: &str,
        shadows_code: &str,
        dup_code: &str,
    ) {
        if let Some(owner) = self.base.get(name) {
            if !scope_visible(&artifact.scope, &owner.scope) {
                self.out.push(dup_finding(
                    shadows_code,
                    format!("type {name:?} shadows an installed base definition"),
                    artifact,
                    pointer,
                ));
            }
        } else if let Some(owner) = self.seen.get(name) {
            if !scope_visible(&artifact.scope, &owner.scope) {
                self.out.push(dup_finding(
                    dup_code,
                    format!(
                        "type {name:?} is already defined by artifact {:?}",
                        owner.artifact_id
                    ),
                    artifact,
                    pointer,
                ));
            }
        } else {
            self.seen.insert(name.to_owned(), artifact);
        }
    }
}

fn dup_finding(
    code: &str,
    message: String,
    artifact: &ArtifactEnvelope,
    pointer: &str,
) -> Diagnostic {
    Diagnostic {
        witness: None,
        code: crate::DiagnosticCode::new(code),
        severity: norn_ir::DiagnosticSeverity::Error,
        message,
        span: Some(Span::pointer(pointer)),
        artifact_id: Some(artifact.artifact_id.clone()),
        remediation: crate::RemediationHint::Suggested(
            norn_ir::DiagnosticRemediation::FixDefinition,
        ),
    }
}

pub(crate) fn entity_object_type_owners<'a>(
    artifacts: &'a [ArtifactEnvelope],
    base: &'a [ArtifactEnvelope],
) -> BTreeMap<String, &'a ArtifactEnvelope> {
    let mut owners = BTreeMap::new();
    for artifact in artifacts.iter().chain(base) {
        if artifact.kind() == norn_ir::ArtifactKind::Entity
            && artifact.payload.as_object_map().contains_key("objectType")
            && let Ok(root) =
                crate::ir_json::decode_entity_root_serde(artifact.payload.as_object_map())
        {
            match root {
                EntityRoot::V2(def) => {
                    owners.entry(def.object_type.name.0).or_insert(artifact);
                }
                EntityRoot::V2Interface(_)
                | EntityRoot::V2Extension(_)
                | EntityRoot::V2PropertyTypes(_)
                | EntityRoot::V2Markings(_) => {}
            }
        }
    }
    owners
}

pub(crate) fn is_redundant_unknown_after_scope(
    diagnostic: &Diagnostic,
    scope_sites: &BTreeSet<(String, String)>,
) -> bool {
    let code = diagnostic.code.as_str();
    let is_unknown = matches!(
        code,
        crate::object_types::codes::UNKNOWN_SUPERTYPE
            | crate::object_types::codes::UNKNOWN_INTERFACE
            | crate::object_types::codes::UNKNOWN_EXTENSION_TARGET
            | crate::object_types::codes::UNKNOWN_LINK_TARGET
            | crate::object_types::codes::UNKNOWN_REPLACEMENT
            | crate::object_types::codes::INVALID_OWNED_COLLECTION
            | crate::interfaces::codes::UNKNOWN_LINK_TARGET
            | crate::interfaces::codes::UNKNOWN_REPLACEMENT
            | crate::property_types::codes::UNKNOWN_REF
    ) || (code == crate::interfaces::codes::DISJOINT_VIOLATION
        && diagnostic.message.contains("names no interface"));
    if !is_unknown {
        return false;
    }
    let (Some(artifact_id), Some(span)) = (&diagnostic.artifact_id, &diagnostic.span) else {
        return false;
    };
    scope_sites.contains(&(artifact_id.clone(), span.pointer.clone()))
}
