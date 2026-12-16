use std::collections::{BTreeMap, BTreeSet};

use norn_ir::{
    ArtifactEnvelope, ArtifactKind, DiagnosticRemediation, DiagnosticSeverity, ScopeRef,
};

use crate::entity_artifacts::{EntityArtifactSetContext, dedupe_findings};
use crate::graph::{cycle_groups, topological_order};
use crate::{Diagnostic, DiagnosticCode, Span};

mod admission;
pub(crate) mod parallel;
mod timing;

pub use timing::{CheckObserver, CheckPhase, CheckPhaseEvent};

use admission::check_phases;
use timing::Observe;

pub mod codes {
    pub const DUPLICATE_ARTIFACT: &str = "artifact_set.resolution.duplicate_artifact";
    pub const CONFLICTING_VERSION: &str = "artifact_set.resolution.conflicting_version";
    pub const SHADOWS_BASE: &str = "artifact_set.resolution.shadows_base";
    pub const MISSING_DEPENDENCY: &str = "artifact_set.resolution.missing_dependency";
    pub const VERSION_MISMATCH: &str = "artifact_set.resolution.version_mismatch";
    pub const KIND_MISMATCH: &str = "artifact_set.resolution.kind_mismatch";
    pub const KIND_INCOMPATIBLE: &str = "artifact_set.resolution.kind_incompatible";
    pub const DEPENDENCY_CYCLE: &str = "artifact_set.resolution.dependency_cycle";
    pub const INCOMPATIBLE_SCOPE: &str = "artifact_set.scope.incompatible_reference";
}

#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedArtifactSet<'a> {
    pub artifacts: Vec<&'a ArtifactEnvelope>,
    pub base_dependencies: Vec<&'a ArtifactEnvelope>,
}

#[must_use]
pub const fn may_reference(from: &ArtifactKind, to: &ArtifactKind) -> bool {
    use ArtifactKind::{
        Action, BusinessPack, Connector, Customization, DefinedConcept, Derived, Entity, Labels,
        Law, Mapping, Model, Policy, Relation, Rule, Setting, SourceSchema, Widget,
    };
    match from {
        Entity | Model => matches!(to, Entity),
        DefinedConcept => matches!(to, Entity | DefinedConcept),
        Labels => matches!(to, Entity | Action | Rule | Law | Widget),
        Relation => matches!(to, Entity | Relation),
        Derived => matches!(to, Entity | Relation | Derived),
        Setting => matches!(to, Entity | Relation | Setting),
        Rule => matches!(
            to,
            Entity | Relation | Derived | Setting | Rule | Action | Connector | Mapping
        ),
        Action => matches!(
            to,
            Entity | Relation | Derived | Setting | Rule | Policy | Connector | Action
        ),
        Connector => matches!(
            to,
            Entity | Relation | Setting | Rule | Action | Connector | Mapping
        ),
        Policy => matches!(
            to,
            Entity | Relation | Derived | Setting | Rule | Action | Policy
        ),
        Widget => matches!(
            to,
            Entity | Relation | Derived | Setting | Rule | Action | Policy | Widget
        ),
        Customization => !matches!(to, BusinessPack),
        BusinessPack => true,
        SourceSchema => false,
        Mapping => matches!(to, Entity | SourceSchema | BusinessPack),
        Law => matches!(
            to,
            Entity
                | Relation
                | Derived
                | Setting
                | Rule
                | Action
                | Policy
                | Connector
                | Mapping
                | Law
        ),
    }
}

pub fn resolve_artifact_set<'a>(
    artifacts: &'a [ArtifactEnvelope],
    base: &'a [ArtifactEnvelope],
) -> Result<ResolvedArtifactSet<'a>, Vec<Diagnostic>> {
    resolve_artifact_set_with_scopes(artifacts, base).map(|(resolved, _)| resolved)
}

pub(crate) fn resolve_artifact_set_with_scopes<'a>(
    artifacts: &'a [ArtifactEnvelope],
    base: &'a [ArtifactEnvelope],
) -> Result<(ResolvedArtifactSet<'a>, Vec<Diagnostic>), Vec<Diagnostic>> {
    let pools = Pools {
        artifacts,
        base,
        artifacts_by_id: index_by_id(artifacts),
        base_by_id: index_by_id(base),
    };
    let mut findings = identity_findings(artifacts, &pools.base_by_id);
    let mut scope_diags = Vec::new();

    let mut edges: BTreeMap<usize, BTreeSet<usize>> = BTreeMap::new();
    let mut base_dependencies = BTreeSet::new();
    for (owner_index, owner) in artifacts.iter().enumerate() {
        let targets = edges.entry(owner_index).or_default();
        for reference in references(owner) {
            if !may_reference(&owner.kind(), &reference.kind) {
                findings.push(finding(
                    codes::KIND_INCOMPATIBLE,
                    format!(
                        "a {} artifact may not reference a {} artifact ({:?})",
                        kind_name(&owner.kind()),
                        kind_name(&reference.kind),
                        reference.artifact_id
                    ),
                    owner,
                    &format!("{}/kind", reference.pointer),
                ));
            }
            match pools.resolve(owner, &reference) {
                Ok(Some(Target::Candidate(index))) => {
                    if let Some(target) = artifacts.get(index)
                        && let Some(diag) = scope_finding(owner, target, &reference.pointer)
                    {
                        scope_diags.push(diag);
                    }
                    if index != owner_index {
                        targets.insert(index);
                    } else if reference.origin == ReferenceOrigin::PackMember {
                        findings.push(finding(
                            codes::DEPENDENCY_CYCLE,
                            format!(
                                "pack {:?} version {:?} lists itself as a member; a pack cannot contain itself",
                                owner.artifact_id, owner.version
                            ),
                            owner,
                            &reference.pointer,
                        ));
                    }
                }
                Ok(Some(Target::Base(index))) => {
                    if let Some(target) = base.get(index)
                        && let Some(diag) = scope_finding(owner, target, &reference.pointer)
                    {
                        scope_diags.push(diag);
                    }
                    base_dependencies.insert(index);
                }
                Ok(None) => {}
                Err(finding) => findings.push(*finding),
            }
        }
    }

    let (order, blocked) = installation_order(artifacts, &edges);
    findings.extend(cycle_findings(artifacts, &edges, &blocked));

    if !findings.is_empty() {
        return Err(findings);
    }
    let mut base_dependencies: Vec<&ArtifactEnvelope> = base_dependencies
        .into_iter()
        .filter_map(|index| base.get(index))
        .collect();
    base_dependencies.sort_by(|left, right| {
        (&left.artifact_id, &left.version).cmp(&(&right.artifact_id, &right.version))
    });
    base_dependencies.dedup_by(|left, right| {
        left.artifact_id == right.artifact_id && left.version == right.version
    });
    Ok((
        ResolvedArtifactSet {
            artifacts: order
                .into_iter()
                .filter_map(|index| artifacts.get(index))
                .collect(),
            base_dependencies,
        },
        scope_diags,
    ))
}

pub fn protected_closure<'a>(
    artifacts: &'a [ArtifactEnvelope],
    roots: &BTreeSet<String>,
) -> Result<Vec<&'a ArtifactEnvelope>, Vec<Diagnostic>> {
    let resolved = resolve_artifact_set(artifacts, &[])?;
    let by_id: BTreeMap<&str, usize> = resolved
        .artifacts
        .iter()
        .enumerate()
        .map(|(idx, artifact)| (artifact.artifact_id.as_str(), idx))
        .collect();
    let mut visited = vec![false; resolved.artifacts.len()];
    let mut queue = std::collections::VecDeque::new();
    for root in roots {
        if let Some(&idx) = by_id.get(root.as_str())
            && let Some(slot) = visited.get_mut(idx)
            && !*slot
        {
            *slot = true;
            queue.push_back(idx);
        }
    }
    while let Some(idx) = queue.pop_front() {
        if let Some(artifact) = resolved.artifacts.get(idx) {
            for dep in &artifact.dependencies {
                if let Some(&dep_idx) = by_id.get(dep.artifact_id.as_str())
                    && let Some(slot) = visited.get_mut(dep_idx)
                    && !*slot
                {
                    *slot = true;
                    queue.push_back(dep_idx);
                }
            }
        }
    }
    Ok(resolved
        .artifacts
        .into_iter()
        .enumerate()
        .rev()
        .filter(|(idx, _)| visited.get(*idx).copied().unwrap_or(false))
        .map(|(_, artifact)| artifact)
        .collect())
}

#[must_use]
pub fn check_artifact_set(
    artifacts: &[ArtifactEnvelope],
    context: &EntityArtifactSetContext<'_>,
) -> Vec<Diagnostic> {
    check_artifact_set_using(artifacts, context, &mut crate::check_artifact)
}

#[must_use]
pub fn check_artifact_set_observed(
    artifacts: &[ArtifactEnvelope],
    context: &EntityArtifactSetContext<'_>,
    observer: &CheckObserver<'_>,
) -> Vec<Diagnostic> {
    let observe = Observe(Some(observer));
    let (per_artifact, pre_ux_set, post_ux_set) =
        admission::check_findings_only(artifacts, context, &mut crate::check_artifact, observe);
    observe.run(CheckPhase::Deduplicate, || {
        dedupe_findings(
            per_artifact
                .into_iter()
                .flatten()
                .chain(pre_ux_set)
                .chain(post_ux_set),
        )
    })
}

#[derive(Debug, Clone, PartialEq)]
pub struct Ring0ArtifactSetPhases {
    pub resolved_ok: bool,
    pub normalized_artifacts: Vec<ArtifactEnvelope>,
    pub normalized_base: Vec<ArtifactEnvelope>,
    pub per_artifact: Vec<Vec<Diagnostic>>,
    pub pre_ux_set: Vec<Diagnostic>,
    pub post_ux_set: Vec<Diagnostic>,
}

#[must_use]
pub fn check_artifact_set_ring0_phases(
    artifacts: &[ArtifactEnvelope],
    context: &EntityArtifactSetContext<'_>,
) -> Ring0ArtifactSetPhases {
    check_phases(
        artifacts,
        context,
        &mut crate::check_artifact,
        Observe(None),
        |_, _, _, _| (),
    )
    .0
}

#[must_use]
pub fn check_artifact_set_ring0_phases_with<T: Default>(
    artifacts: &[ArtifactEnvelope],
    context: &EntityArtifactSetContext<'_>,
    higher_ring: impl for<'a> FnOnce(
        &'a [ArtifactEnvelope],
        &EntityArtifactSetContext<'a>,
        &crate::entity_scopes::ScopedViews<'a>,
        bool,
    ) -> T,
) -> (Ring0ArtifactSetPhases, T) {
    check_phases(
        artifacts,
        context,
        &mut crate::check_artifact,
        Observe(None),
        higher_ring,
    )
}

#[must_use]
pub fn check_artifact_set_ring0_phases_observed(
    artifacts: &[ArtifactEnvelope],
    context: &EntityArtifactSetContext<'_>,
    observer: &CheckObserver<'_>,
) -> Ring0ArtifactSetPhases {
    check_phases(
        artifacts,
        context,
        &mut crate::check_artifact,
        Observe(Some(observer)),
        |_, _, _, _| (),
    )
    .0
}

pub(crate) fn check_artifact_set_using(
    artifacts: &[ArtifactEnvelope],
    context: &EntityArtifactSetContext<'_>,
    local: &mut impl FnMut(&ArtifactEnvelope) -> Vec<Diagnostic>,
) -> Vec<Diagnostic> {
    let (per_artifact, pre_ux_set, post_ux_set) =
        admission::check_findings_only(artifacts, context, local, Observe(None));
    dedupe_findings(
        per_artifact
            .into_iter()
            .flatten()
            .chain(pre_ux_set)
            .chain(post_ux_set),
    )
}

#[must_use]
pub fn scope_conflict<'s>(
    from: &'s ScopeRef,
    to: &'s ScopeRef,
) -> Option<(&'static str, &'s str, Option<&'s str>)> {
    [
        ("orgId", &from.org_id, &to.org_id),
        ("tenantId", &from.tenant_id, &to.tenant_id),
        ("workspaceId", &from.workspace_id, &to.workspace_id),
        ("environmentId", &from.environment_id, &to.environment_id),
        (
            "businessUnitId",
            &from.business_unit_id,
            &to.business_unit_id,
        ),
    ]
    .into_iter()
    .find_map(|(name, from, to)| {
        let to = to.as_deref()?;
        (from.as_deref() != Some(to)).then_some((name, to, from.as_deref()))
    })
}

pub(crate) fn scope_finding(
    owner: &ArtifactEnvelope,
    target: &ArtifactEnvelope,
    pointer: &str,
) -> Option<Diagnostic> {
    let (dimension, required, actual) = scope_conflict(&owner.scope, &target.scope)?;
    let actual = actual.map_or_else(|| "unset".to_owned(), |value| format!("{value:?}"));
    Some(Diagnostic {
        witness: None,
        code: DiagnosticCode::new(codes::INCOMPATIBLE_SCOPE),
        severity: DiagnosticSeverity::Error,
        message: format!(
            "{:?} is scoped to {dimension} {required:?}, but the referring artifact's {dimension} is {actual}; an artifact may reference only artifacts of its own or a broader scope",
            target.artifact_id
        ),
        span: Some(Span::pointer(pointer)),
        artifact_id: Some(owner.artifact_id.clone()),
        remediation: crate::RemediationHint::Suggested(DiagnosticRemediation::CheckScope),
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ReferenceOrigin {
    OptionalDependency,
    RequiredDependency,
    PackMember,
}

impl ReferenceOrigin {
    const fn is_required(self) -> bool {
        matches!(self, Self::RequiredDependency | Self::PackMember)
    }
}

struct Reference {
    artifact_id: String,
    kind: ArtifactKind,
    version: String,
    origin: ReferenceOrigin,
    pointer: String,
}

enum Target {
    Candidate(usize),
    Base(usize),
}

struct Pools<'a> {
    artifacts: &'a [ArtifactEnvelope],
    base: &'a [ArtifactEnvelope],
    artifacts_by_id: BTreeMap<&'a str, Vec<usize>>,
    base_by_id: BTreeMap<&'a str, Vec<usize>>,
}

impl Pools<'_> {
    fn resolve(
        &self,
        owner: &ArtifactEnvelope,
        reference: &Reference,
    ) -> Result<Option<Target>, Box<Diagnostic>> {
        let id = reference.artifact_id.as_str();
        let (in_set, pool, indices) = if let Some(indices) = self.artifacts_by_id.get(id) {
            (true, self.artifacts, indices)
        } else if let Some(indices) = self.base_by_id.get(id) {
            (false, self.base, indices)
        } else if reference.origin.is_required() {
            return Err(Box::new(finding(
                codes::MISSING_DEPENDENCY,
                format!(
                    "required {} {id:?} version {:?} is neither in the artifact set nor installed",
                    kind_name(&reference.kind),
                    reference.version
                ),
                owner,
                &reference.pointer,
            )));
        } else {
            return Ok(None);
        };
        let Some((index, target)) = indices
            .iter()
            .filter_map(|&index| pool.get(index).map(|target| (index, target)))
            .find(|(_, target)| target.version == reference.version)
        else {
            let available: Vec<&str> = indices
                .iter()
                .filter_map(|&index| pool.get(index))
                .map(|target| target.version.as_str())
                .collect();
            return Err(Box::new(finding(
                codes::VERSION_MISMATCH,
                format!(
                    "{id:?} is pinned at version {:?}, but resolves only at {available:?}",
                    reference.version
                ),
                owner,
                &format!("{}/version", reference.pointer),
            )));
        };
        if target.kind() != reference.kind {
            return Err(Box::new(finding(
                codes::KIND_MISMATCH,
                format!(
                    "{id:?} is referenced as a {} artifact but is a {} artifact",
                    kind_name(&reference.kind),
                    kind_name(&target.kind())
                ),
                owner,
                &format!("{}/kind", reference.pointer),
            )));
        }
        Ok(Some(if in_set {
            Target::Candidate(index)
        } else {
            Target::Base(index)
        }))
    }
}

fn references(artifact: &ArtifactEnvelope) -> Vec<Reference> {
    artifact
        .dependencies
        .iter()
        .enumerate()
        .filter_map(|(index, dependency)| {
            let version = dependency.version.clone()?;
            Some(Reference {
                artifact_id: dependency.artifact_id.clone(),
                kind: dependency.kind.clone(),
                version,
                origin: if dependency.required {
                    ReferenceOrigin::RequiredDependency
                } else {
                    ReferenceOrigin::OptionalDependency
                },
                pointer: format!("/dependencies/{index}"),
            })
        })
        .filter(|reference| {
            let self_dependency = reference.origin != ReferenceOrigin::PackMember
                && reference.artifact_id == artifact.artifact_id
                && reference.version == artifact.version;
            !self_dependency
                && !reference.artifact_id.trim().is_empty()
                && !reference.version.trim().is_empty()
        })
        .collect()
}

const fn kind_name(kind: &ArtifactKind) -> &'static str {
    match kind {
        ArtifactKind::Entity => "entity",
        ArtifactKind::Relation => "relation",
        ArtifactKind::Action => "action",
        ArtifactKind::Rule => "rule",
        ArtifactKind::Connector => "connector",
        ArtifactKind::Widget => "widget",
        ArtifactKind::Customization => "customization",
        ArtifactKind::Setting => "setting",
        ArtifactKind::BusinessPack => "business_pack",
        ArtifactKind::Policy => "policy",
        ArtifactKind::Derived => "derived",
        ArtifactKind::SourceSchema => "source_schema",
        ArtifactKind::Mapping => "mapping",
        ArtifactKind::Law => "law",
        ArtifactKind::DefinedConcept => "defined_concept",
        ArtifactKind::Labels => "labels",
        ArtifactKind::Model => "model",
    }
}

fn index_by_id(artifacts: &[ArtifactEnvelope]) -> BTreeMap<&str, Vec<usize>> {
    let mut out: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    for (index, artifact) in artifacts.iter().enumerate() {
        out.entry(artifact.artifact_id.as_str())
            .or_default()
            .push(index);
    }
    out
}

fn identity_findings(
    artifacts: &[ArtifactEnvelope],
    base_by_id: &BTreeMap<&str, Vec<usize>>,
) -> Vec<Diagnostic> {
    let mut findings = Vec::new();
    let mut first: BTreeMap<&str, &ArtifactEnvelope> = BTreeMap::new();
    for artifact in artifacts {
        let id = artifact.artifact_id.as_str();
        match first.get(id) {
            Some(earlier) if earlier.version == artifact.version => findings.push(finding(
                codes::DUPLICATE_ARTIFACT,
                format!(
                    "{id:?} version {:?} appears more than once in the artifact set",
                    artifact.version
                ),
                artifact,
                "/artifactId",
            )),
            Some(earlier) => findings.push(finding(
                codes::CONFLICTING_VERSION,
                format!(
                    "{id:?} is in the artifact set at version {:?} and at version {:?}; a resolved set holds one version of each artifact",
                    earlier.version, artifact.version
                ),
                artifact,
                "/version",
            )),
            None => {
                first.insert(id, artifact);
                if base_by_id.contains_key(id) {
                    findings.push(finding(
                        codes::SHADOWS_BASE,
                        format!(
                            "{id:?} is an installed base artifact, which is read-only; give the definition its own artifact id"
                        ),
                        artifact,
                        "/artifactId",
                    ));
                }
            }
        }
    }
    findings
}

fn installation_order(
    artifacts: &[ArtifactEnvelope],
    edges: &BTreeMap<usize, BTreeSet<usize>>,
) -> (Vec<usize>, BTreeSet<usize>) {
    topological_order(edges, |index| {
        artifacts
            .get(index)
            .map_or("", |artifact| artifact.artifact_id.as_str())
    })
}

fn cycle_findings(
    artifacts: &[ArtifactEnvelope],
    edges: &BTreeMap<usize, BTreeSet<usize>>,
    blocked: &BTreeSet<usize>,
) -> Vec<Diagnostic> {
    let mut findings = Vec::new();
    for group in cycle_groups(edges, blocked) {
        let mut members: Vec<&ArtifactEnvelope> = group
            .iter()
            .filter_map(|&index| artifacts.get(index))
            .collect();
        members.sort_by(|left, right| left.artifact_id.cmp(&right.artifact_id));
        let Some(&anchor) = members.first() else {
            continue;
        };
        let pointer = references(anchor)
            .into_iter()
            .find(|reference| {
                let own = reference.artifact_id == anchor.artifact_id
                    && reference.version == anchor.version;
                !own && members.iter().any(|member| {
                    member.artifact_id == reference.artifact_id
                        && member.version == reference.version
                })
            })
            .map_or_else(|| "/dependencies".to_owned(), |reference| reference.pointer);
        let names: Vec<&str> = members
            .iter()
            .map(|member| member.artifact_id.as_str())
            .collect();
        findings.push(finding(
            codes::DEPENDENCY_CYCLE,
            format!(
                "artifacts {names:?} depend on each other in a cycle; the set has no installation order"
            ),
            anchor,
            &pointer,
        ));
    }
    findings
}

pub(crate) fn finding(
    code: &str,
    message: String,
    artifact: &ArtifactEnvelope,
    pointer: &str,
) -> Diagnostic {
    Diagnostic {
        witness: None,
        code: DiagnosticCode::new(code),
        severity: DiagnosticSeverity::Error,
        message,
        span: Some(Span::pointer(pointer)),
        artifact_id: Some(artifact.artifact_id.clone()),
        remediation: crate::RemediationHint::Suggested(DiagnosticRemediation::ResolveDependency),
    }
}
