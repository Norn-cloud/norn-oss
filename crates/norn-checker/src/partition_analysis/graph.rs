use std::collections::{BTreeMap, BTreeSet};

use norn_ir::rule::RuleRoot;
use norn_ir::verification::{LawIR, LawModality, LawResponse};
use norn_ir::{ActionRoot, ArtifactEnvelope, ArtifactPayload, ObjectTypeDef, ObjectTypeName};

/// Typed action hyperedge. All declared read and write subjects compose one edge.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActionFootprint {
    /// Object types read by the action or its pinned synchronous rule.
    pub reads: BTreeSet<ObjectTypeName>,
    /// Object types written or linked by the action.
    pub writes: BTreeSet<ObjectTypeName>,
    /// Whether all declared dependencies were resolved.
    pub complete: bool,
}

impl ActionFootprint {
    pub(super) fn subjects(&self) -> impl Iterator<Item = &ObjectTypeName> {
        self.reads.union(&self.writes)
    }
}

/// Typed law hyperedge, including the subjects of a referenced action.
#[derive(Debug, Clone)]
pub struct LawFootprint {
    /// Stable source definition.
    pub law: LawIR,
    /// Content digest of the exact law revision (hex SHA-256).
    pub digest: String,
    /// Object types participating in the protected relation.
    pub subjects: BTreeSet<ObjectTypeName>,
    /// Actions that can change one or more subjects.
    pub writers: BTreeSet<String>,
    /// Whether all declared dependencies were resolved.
    pub complete: bool,
}

impl LawFootprint {
    pub(super) fn timed_obligation(&self) -> bool {
        matches!(self.law.modality, LawModality::Eventually {})
            && self.law.timing.is_some()
            && matches!(self.law.response, LawResponse::Action { .. })
    }
}

/// Object-type vertices and ActionIR/LawIR hyperedges from one compiled set.
#[derive(Debug, Clone)]
pub struct PartitionGraph {
    objects: BTreeMap<ObjectTypeName, ObjectTypeDef>,
    actions: BTreeMap<String, ActionFootprint>,
    laws: BTreeMap<String, LawFootprint>,
    /// Full retained source pins for the action, rule, and law artifacts that
    /// produced the reduced graph. Footprints alone intentionally erase details
    /// (for example action scope and rule predicates) that a review must still
    /// bind to the exact admitted input revision.
    artifact_pins: Vec<String>,
    scopes: Vec<norn_ir::ScopeRef>,
    required_dimensions: BTreeSet<String>,
}

impl PartitionGraph {
    /// Use admitted effective object definitions and compiled artifacts. Pass the
    /// same effective types the checker installs, including inherited IFC markings.
    /// The artifact input must cover all actions and laws that govern the types.
    pub fn from_artifacts(
        objects: impl IntoIterator<Item = ObjectTypeDef>,
        artifacts: &[ArtifactEnvelope],
    ) -> Result<Self, String> {
        let types = object_types(objects)?;
        let revisions = revisions(artifacts);
        let mut inputs = ArtifactInputs::default();
        for artifact in artifacts {
            collect_artifact(artifact, &revisions, &mut inputs)?;
        }
        let actions = action_footprints(inputs.actions, &inputs.rules, &types);
        let laws = law_footprints(inputs.laws, &types, &actions)?;
        let mut artifact_pins = inputs.artifact_pins;
        artifact_pins.sort_unstable();
        Ok(Self {
            objects: types,
            actions,
            laws,
            artifact_pins,
            scopes: inputs.scopes,
            required_dimensions: inputs.required_dimensions,
        })
    }

    /// The effective object vertices keyed by exact IR type names.
    #[must_use]
    pub const fn objects(&self) -> &BTreeMap<ObjectTypeName, ObjectTypeDef> {
        &self.objects
    }

    /// Action edges keyed by action artifact identity.
    #[must_use]
    pub const fn actions(&self) -> &BTreeMap<String, ActionFootprint> {
        &self.actions
    }

    /// Law edges keyed by stable `LawIR` identifier.
    #[must_use]
    pub const fn laws(&self) -> &BTreeMap<String, LawFootprint> {
        &self.laws
    }

    /// Match the exact retained governing law revisions on a store before mounting it.
    /// Action and rule availability remains the admitting host's responsibility.
    #[must_use]
    pub fn matches_installed_laws(&self, installed: &[ArtifactEnvelope]) -> bool {
        let mut seen = BTreeSet::new();
        installed.len() == self.laws.len()
            && installed.iter().all(|artifact| {
                matches!(artifact.payload, ArtifactPayload::Law(_))
                    && seen.insert(&artifact.artifact_id)
                    && artifact_pin(artifact)
                        .is_ok_and(|pin| self.artifact_pins.binary_search(&pin).is_ok())
            })
    }

    /// Stable content digest of this graph's effective object types, action
    /// dependencies and law footprints. Topology approvals bind to this digest
    /// so a changed dependency closure invalidates an earlier review.
    pub fn digest(&self) -> Result<String, String> {
        let actions: Vec<_> = self
            .actions
            .iter()
            .map(|(id, action)| (id, &action.reads, &action.writes, action.complete))
            .collect();
        let laws: Vec<_> = self
            .laws
            .iter()
            .map(|(id, law)| (id, &law.digest, &law.subjects, &law.writers, law.complete))
            .collect();
        norn_ir::canonical::domain_hash_hex(
            b"norn.cell.partition-graph.v1\0",
            &(&self.objects, actions, laws, &self.artifact_pins),
        )
        .map_err(|error| error.to_string())
    }

    pub(super) fn admits_scope(&self, scope: &norn_ir::ScopeRef) -> bool {
        self.scopes
            .iter()
            .all(|target| crate::entity_scopes::scope_visible(scope, target))
            && self
                .required_dimensions
                .iter()
                .all(|key| match key.as_str() {
                    "orgId" => scope.org_id.is_some(),
                    "tenantId" => scope.tenant_id.is_some(),
                    "environmentId" => scope.environment_id.is_some(),
                    "workspaceId" => scope.workspace_id.is_some(),
                    "businessUnitId" => scope.business_unit_id.is_some(),
                    _ => false,
                })
    }

    pub(super) fn is_marked(&self, subject: &ObjectTypeName) -> bool {
        self.objects.get(subject).is_some_and(|object| {
            !object.markings.is_empty()
                || object
                    .properties
                    .iter()
                    .any(|property| !property.markings.is_empty())
                || object
                    .links
                    .iter()
                    .flat_map(|link| &link.properties)
                    .any(|property| !property.markings.is_empty())
        })
    }
}

type Revisions<'a> = BTreeMap<(norn_ir::ArtifactKind, &'a str), Vec<&'a ArtifactEnvelope>>;

#[derive(Default)]
struct ArtifactInputs {
    actions: BTreeMap<String, ActionRoot>,
    rules: BTreeMap<(String, String), RuleRoot>,
    laws: Vec<LawIR>,
    artifact_pins: Vec<String>,
    scopes: Vec<norn_ir::ScopeRef>,
    required_dimensions: BTreeSet<String>,
}

fn object_types(
    objects: impl IntoIterator<Item = ObjectTypeDef>,
) -> Result<BTreeMap<ObjectTypeName, ObjectTypeDef>, String> {
    let mut types = BTreeMap::new();
    for object in objects {
        let name = object.name.clone();
        if types.insert(name.clone(), object).is_some() {
            return Err(format!("duplicate object type {}", name.as_str()));
        }
    }
    Ok(types)
}

fn revisions(artifacts: &[ArtifactEnvelope]) -> Revisions<'_> {
    let mut revisions = BTreeMap::new();
    for artifact in artifacts {
        revisions
            .entry((artifact.kind(), artifact.artifact_id.as_str()))
            .or_insert_with(Vec::new)
            .push(artifact);
    }
    revisions
}

fn collect_artifact(
    artifact: &ArtifactEnvelope,
    revisions: &Revisions<'_>,
    inputs: &mut ArtifactInputs,
) -> Result<(), String> {
    if matches!(
        artifact.payload,
        ArtifactPayload::Action(_) | ArtifactPayload::Rule(_) | ArtifactPayload::Law(_)
    ) {
        inputs.scopes.push(artifact.scope.clone());
        inputs.artifact_pins.push(artifact_pin(artifact)?);
        validate_dependencies(artifact, revisions)?;
    }
    collect_payload(artifact, inputs)
}

fn validate_dependencies(
    artifact: &ArtifactEnvelope,
    revisions: &Revisions<'_>,
) -> Result<(), String> {
    for dep in artifact.dependencies.iter().filter(|dep| {
        dep.required
            && matches!(
                dep.kind,
                norn_ir::ArtifactKind::Action
                    | norn_ir::ArtifactKind::Rule
                    | norn_ir::ArtifactKind::Law
            )
    }) {
        let targets = revisions.get(&(dep.kind.clone(), dep.artifact_id.as_str()));
        let mut visible = targets.into_iter().flatten().filter(|target| {
            dep.version.as_ref().is_none_or(|v| v == &target.version)
                && crate::entity_scopes::scope_visible(&artifact.scope, &target.scope)
        });
        if visible.next().is_none() || visible.next().is_some() {
            return Err(format!(
                "unresolved partition dependency {} of {}",
                dep.artifact_id, artifact.artifact_id
            ));
        }
    }
    Ok(())
}

fn collect_payload(artifact: &ArtifactEnvelope, inputs: &mut ArtifactInputs) -> Result<(), String> {
    match &artifact.payload {
        ArtifactPayload::Action(payload) => {
            let action: ActionRoot = payload.to_json_value().decode()?;
            inputs
                .required_dimensions
                .extend(action.scope_required.iter().cloned());
            if inputs
                .actions
                .insert(artifact.artifact_id.clone(), action)
                .is_some()
            {
                return Err(format!(
                    "duplicate action artifact {}",
                    artifact.artifact_id
                ));
            }
        }
        ArtifactPayload::Rule(payload) => {
            let rule: RuleRoot = payload.to_json_value().decode()?;
            if !rule.source_commands.is_empty() {
                return Err(format!(
                    "unmodeled source commands in rule {}",
                    artifact.artifact_id
                ));
            }
            inputs
                .required_dimensions
                .extend(rule.scope_required.iter().cloned());
            if inputs
                .rules
                .insert(
                    (artifact.artifact_id.clone(), artifact.version.clone()),
                    rule,
                )
                .is_some()
            {
                return Err(format!("duplicate rule revision {}", artifact.artifact_id));
            }
        }
        ArtifactPayload::Law(payload) => {
            inputs.laws.push(payload.to_json_value().decode::<LawIR>()?);
        }
        ArtifactPayload::Entity(_)
        | ArtifactPayload::Relation(_)
        | ArtifactPayload::Connector(_)
        | ArtifactPayload::Widget(_)
        | ArtifactPayload::Customization(_)
        | ArtifactPayload::Setting(_)
        | ArtifactPayload::BusinessPack(_)
        | ArtifactPayload::Policy(_)
        | ArtifactPayload::Derived(_)
        | ArtifactPayload::SourceSchema(_)
        | ArtifactPayload::Mapping(_)
        | ArtifactPayload::DefinedConcept(_)
        | ArtifactPayload::Labels(_)
        | ArtifactPayload::Model(_) => {}
    }
    Ok(())
}

fn action_footprints(
    actions: BTreeMap<String, ActionRoot>,
    rules: &BTreeMap<(String, String), RuleRoot>,
    types: &BTreeMap<ObjectTypeName, ObjectTypeDef>,
) -> BTreeMap<String, ActionFootprint> {
    actions
        .into_iter()
        .map(|(id, action)| {
            let rule = action
                .synchronous_rule
                .as_ref()
                .and_then(|pin| rules.get(&(pin.artifact_id.clone(), pin.version.clone())));
            let mut footprint = action_footprint(&action, rule, types);
            let resolved = footprint
                .subjects()
                .all(|subject| types.contains_key(subject));
            footprint.complete &= resolved;
            (id, footprint)
        })
        .collect()
}

fn law_footprints(
    laws: Vec<LawIR>,
    types: &BTreeMap<ObjectTypeName, ObjectTypeDef>,
    actions: &BTreeMap<String, ActionFootprint>,
) -> Result<BTreeMap<String, LawFootprint>, String> {
    let paths = super::paths::PathCatalog::new(types);
    let mut footprints = BTreeMap::new();
    for law in laws {
        let id = law.id.clone();
        if footprints
            .insert(id.clone(), law_footprint(law, types, &paths, actions)?)
            .is_some()
        {
            return Err(format!("duplicate law {id}"));
        }
    }
    Ok(footprints)
}

fn artifact_pin(artifact: &ArtifactEnvelope) -> Result<String, String> {
    norn_ir::canonical::domain_hash_hex(b"norn.cell.partition-input-artifact.v1\0", artifact)
        .map_err(|error| error.to_string())
}

fn action_footprint(
    action: &ActionRoot,
    synchronous_rule: Option<&RuleRoot>,
    types: &BTreeMap<ObjectTypeName, ObjectTypeDef>,
) -> ActionFootprint {
    let reads = action
        .slice
        .iter()
        .chain(synchronous_rule.into_iter().flat_map(|rule| &rule.slice))
        .map(|slice| slice.object_type.clone())
        .chain(
            action
                .aggregates
                .iter()
                .map(|fold| fold.object_type.clone()),
        )
        .collect();
    let mut writes: BTreeSet<_> = action
        .writes
        .iter()
        .map(|write| ObjectTypeName(write.entity_kind.clone()))
        .collect();
    for link in &action.create_links {
        writes.extend(
            link.source
                .iter()
                .map(|source| ObjectTypeName(source.object_type.clone())),
        );
        writes.insert(ObjectTypeName(link.target_type.clone()));
    }
    let mut complete = (action.synchronous_rule.is_none() || synchronous_rule.is_some())
        && action.quantity_effect.is_none()
        && action.commands.is_empty()
        && action.extensions.as_ref().is_none_or(BTreeMap::is_empty)
        && synchronous_rule
            .is_none_or(|rule| rule.extensions.as_ref().is_none_or(BTreeMap::is_empty));
    if let Some(effect) = &action.effect_program {
        writes.insert(ObjectTypeName(effect.target().object_kind.to_owned()));
        if let norn_ir::ActionEffectProgram::MutateParentWithRows {
            object_kind,
            collections,
            ..
        } = effect
        {
            let mut configured: BTreeSet<_> = collections.iter().map(|c| c.id.as_str()).collect();
            complete &= !configured.is_empty() && configured.len() == collections.len();
            if let Some(parent) = types.get(&ObjectTypeName(object_kind.clone())) {
                for owned in &parent.owned_collections {
                    complete &= configured.remove(owned.id.as_str());
                    writes.insert(owned.child_type.clone());
                }
            }
            complete &= configured.is_empty();
        }
    }
    ActionFootprint {
        reads,
        writes,
        complete,
    }
}

fn law_footprint(
    law: LawIR,
    objects: &BTreeMap<ObjectTypeName, ObjectTypeDef>,
    paths: &super::paths::PathCatalog<'_>,
    actions: &BTreeMap<String, ActionFootprint>,
) -> Result<LawFootprint, String> {
    let digest = norn_ir::canonical::domain_hash_hex(b"norn.cell.law-footprint.v1\0", &law)
        .map_err(|error| error.to_string())?;
    let mut subjects: BTreeSet<_> = law
        .scope
        .object_types
        .iter()
        .chain(&law.scope.commitments)
        .chain(
            law.scope
                .lifecycle_states
                .iter()
                .map(|scope| &scope.object_type),
        )
        .chain(std::iter::once(&law.subject))
        .map(|name| ObjectTypeName(name.clone()))
        .collect();
    let mut complete = true;
    match &law.response {
        LawResponse::Action { artifact_id } => {
            complete = actions.get(artifact_id).is_some_and(|edge| {
                subjects.extend(edge.subjects().cloned());
                edge.complete
            });
        }
        LawResponse::Invariant { object_type, .. }
        | LawResponse::Transition { object_type, .. }
        | LawResponse::TranslationPreserves {
            target_type: object_type,
            ..
        } => {
            subjects.insert(ObjectTypeName(object_type.clone()));
        }
        LawResponse::Predicate { .. } => {}
    }
    let mut expanded: BTreeSet<_> = subjects
        .iter()
        .flat_map(|subject| std::iter::once(subject).chain(paths.implementations(subject)))
        .cloned()
        .collect();
    complete &= paths.add_law_reads(&law, &mut expanded);
    complete &= expanded.iter().all(|subject| objects.contains_key(subject));
    let writers = actions
        .iter()
        .filter(|(_, action)| !action.writes.is_disjoint(&expanded))
        .map(|(id, _)| id.clone())
        .collect();
    Ok(LawFootprint {
        law,
        digest,
        subjects: expanded,
        writers,
        complete,
    })
}
