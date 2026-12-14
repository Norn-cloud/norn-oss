use std::collections::{BTreeMap, BTreeSet};

use norn_ir::rule::RuleRoot;
use norn_ir::v2::core::CoreProgram;
use norn_ir::verification::{LawIR, LawModality, LawResponse};
use norn_ir::{
    ActionEffectProgram, ActionRoot, ArtifactEnvelope, ArtifactKind, ArtifactPayload,
    ObjectTypeDef, ObjectTypeName, ScopeRef,
};

/// Typed action hyperedge combining all declared read and write subjects.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActionFootprint {
    pub reads: BTreeSet<ObjectTypeName>,
    pub writes: BTreeSet<ObjectTypeName>,
    pub complete: bool,
}

impl ActionFootprint {
    pub(super) fn subjects(&self) -> impl Iterator<Item = &ObjectTypeName> {
        self.reads.union(&self.writes)
    }
}

/// Typed law hyperedge, including subjects of any referenced action.
#[derive(Debug, Clone)]
pub struct LawFootprint {
    pub law: LawIR,
    pub digest: String,
    pub subjects: BTreeSet<ObjectTypeName>,
    pub writers: BTreeSet<String>,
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
    artifact_pins: Vec<String>,
    scopes: Vec<ScopeRef>,
    required_dimensions: BTreeSet<String>,
}

impl PartitionGraph {
    /// Build a partition graph from admitted effective object definitions and compiled artifacts.
    pub fn from_artifacts(
        objects: impl IntoIterator<Item = ObjectTypeDef>,
        artifacts: &[ArtifactEnvelope],
    ) -> Result<Self, String> {
        let mut types = BTreeMap::new();
        for o in objects {
            let n = o.name.clone();
            if types.insert(n.clone(), o).is_some() {
                return Err(format!("duplicate object type {}", n.as_str()));
            }
        }
        let mut revs: BTreeMap<(ArtifactKind, &str), Vec<&ArtifactEnvelope>> = BTreeMap::new();
        for a in artifacts {
            revs.entry((a.kind(), a.artifact_id.as_str()))
                .or_default()
                .push(a);
        }
        let mut inp = ArtifactInputs::default();
        for a in artifacts {
            collect_artifact(a, &revs, &mut inp)?;
        }
        let actions: BTreeMap<_, _> = inp
            .actions
            .into_iter()
            .map(|(id, act)| {
                let rule = act
                    .synchronous_rule
                    .as_ref()
                    .and_then(|p| inp.rules.get(&(p.artifact_id.clone(), p.version.clone())));
                let mut fp = action_footprint(&act, rule, &types);
                let resolved = fp.subjects().all(|s| types.contains_key(s));
                fp.complete &= resolved;
                (id, fp)
            })
            .collect();
        let paths = PathCatalog::new(&types);
        let mut laws = BTreeMap::new();
        for law in inp.laws {
            let id = law.id.clone();
            if laws
                .insert(id.clone(), law_footprint(law, &types, &paths, &actions)?)
                .is_some()
            {
                return Err(format!("duplicate law {id}"));
            }
        }
        inp.artifact_pins.sort_unstable();
        Ok(Self {
            objects: types,
            actions,
            laws,
            artifact_pins: inp.artifact_pins,
            scopes: inp.scopes,
            required_dimensions: inp.required_dimensions,
        })
    }

    #[must_use]
    pub const fn objects(&self) -> &BTreeMap<ObjectTypeName, ObjectTypeDef> {
        &self.objects
    }

    #[must_use]
    pub const fn actions(&self) -> &BTreeMap<String, ActionFootprint> {
        &self.actions
    }

    #[must_use]
    pub const fn laws(&self) -> &BTreeMap<String, LawFootprint> {
        &self.laws
    }

    /// Match the exact retained governing law revisions on a store before mounting it.
    #[must_use]
    pub fn matches_installed_laws(&self, installed: &[ArtifactEnvelope]) -> bool {
        let mut seen = BTreeSet::new();
        installed.len() == self.laws.len()
            && installed.iter().all(|a| {
                matches!(a.payload, ArtifactPayload::Law(_))
                    && seen.insert(&a.artifact_id)
                    && artifact_pin(a).is_ok_and(|p| self.artifact_pins.binary_search(&p).is_ok())
            })
    }

    /// Stable content digest of effective object types, action dependencies and law footprints.
    pub fn digest(&self) -> Result<String, String> {
        let actions: Vec<_> = self
            .actions
            .iter()
            .map(|(id, a)| (id, &a.reads, &a.writes, a.complete))
            .collect();
        let laws: Vec<_> = self
            .laws
            .iter()
            .map(|(id, l)| (id, &l.digest, &l.subjects, &l.writers, l.complete))
            .collect();
        norn_ir::canonical::domain_hash_hex(
            b"norn.cell.partition-graph.v1\0",
            &(&self.objects, actions, laws, &self.artifact_pins),
        )
        .map_err(|e| e.to_string())
    }

    pub(super) fn admits_scope(&self, scope: &ScopeRef) -> bool {
        self.scopes
            .iter()
            .all(|t| crate::entity_scopes::scope_visible(scope, t))
            && self.required_dimensions.iter().all(|k| match k.as_str() {
                "orgId" => scope.org_id.is_some(),
                "tenantId" => scope.tenant_id.is_some(),
                "environmentId" => scope.environment_id.is_some(),
                "workspaceId" => scope.workspace_id.is_some(),
                "businessUnitId" => scope.business_unit_id.is_some(),
                _ => false,
            })
    }

    pub(super) fn is_marked(&self, subject: &ObjectTypeName) -> bool {
        self.objects.get(subject).is_some_and(|o| {
            !o.markings.is_empty()
                || o.properties.iter().any(|p| !p.markings.is_empty())
                || o.links
                    .iter()
                    .flat_map(|l| &l.properties)
                    .any(|p| !p.markings.is_empty())
        })
    }
}

#[derive(Default)]
struct ArtifactInputs {
    actions: BTreeMap<String, ActionRoot>,
    rules: BTreeMap<(String, String), RuleRoot>,
    laws: Vec<LawIR>,
    artifact_pins: Vec<String>,
    scopes: Vec<ScopeRef>,
    required_dimensions: BTreeSet<String>,
}

fn is_partition_kind(k: &ArtifactKind) -> bool {
    matches!(
        k,
        ArtifactKind::Action | ArtifactKind::Rule | ArtifactKind::Law
    )
}

fn collect_artifact(
    a: &ArtifactEnvelope,
    revs: &BTreeMap<(ArtifactKind, &str), Vec<&ArtifactEnvelope>>,
    inp: &mut ArtifactInputs,
) -> Result<(), String> {
    if matches!(
        a.payload,
        ArtifactPayload::Action(_) | ArtifactPayload::Rule(_) | ArtifactPayload::Law(_)
    ) {
        inp.scopes.push(a.scope.clone());
        inp.artifact_pins.push(artifact_pin(a)?);
        for d in a
            .dependencies
            .iter()
            .filter(|d| d.required && is_partition_kind(&d.kind))
        {
            let mut vis = revs
                .get(&(d.kind.clone(), d.artifact_id.as_str()))
                .into_iter()
                .flatten()
                .filter(|t| {
                    d.version.as_ref().is_none_or(|v| v == &t.version)
                        && crate::entity_scopes::scope_visible(&a.scope, &t.scope)
                });
            if vis.next().is_none() || vis.next().is_some() {
                return Err(format!(
                    "unresolved partition dependency {} of {}",
                    d.artifact_id, a.artifact_id
                ));
            }
        }
    }
    if let ArtifactPayload::Action(p) = &a.payload {
        let act: ActionRoot = p.to_json_value().decode()?;
        inp.required_dimensions
            .extend(act.scope_required.iter().cloned());
        if inp.actions.insert(a.artifact_id.clone(), act).is_some() {
            return Err(format!("duplicate action artifact {}", a.artifact_id));
        }
    } else if let ArtifactPayload::Rule(p) = &a.payload {
        let rule: RuleRoot = p.to_json_value().decode()?;
        if !rule.source_commands.is_empty() {
            return Err(format!(
                "unmodeled source commands in rule {}",
                a.artifact_id
            ));
        }
        inp.required_dimensions
            .extend(rule.scope_required.iter().cloned());
        if inp
            .rules
            .insert((a.artifact_id.clone(), a.version.clone()), rule)
            .is_some()
        {
            return Err(format!("duplicate rule revision {}", a.artifact_id));
        }
    } else if let ArtifactPayload::Law(p) = &a.payload {
        inp.laws.push(p.to_json_value().decode()?);
    }
    Ok(())
}

fn artifact_pin(a: &ArtifactEnvelope) -> Result<String, String> {
    norn_ir::canonical::domain_hash_hex(b"norn.cell.partition-input-artifact.v1\0", a)
        .map_err(|e| e.to_string())
}

fn action_footprint(
    act: &ActionRoot,
    sync_rule: Option<&RuleRoot>,
    types: &BTreeMap<ObjectTypeName, ObjectTypeDef>,
) -> ActionFootprint {
    let reads = act
        .slice
        .iter()
        .chain(sync_rule.into_iter().flat_map(|r| &r.slice))
        .map(|s| s.object_type.clone())
        .chain(act.aggregates.iter().map(|f| f.object_type.clone()))
        .collect();
    let mut writes: BTreeSet<_> = act
        .writes
        .iter()
        .map(|w| ObjectTypeName(w.entity_kind.clone()))
        .collect();
    for l in &act.create_links {
        writes.extend(
            l.source
                .iter()
                .map(|s| ObjectTypeName(s.object_type.clone())),
        );
        writes.insert(ObjectTypeName(l.target_type.clone()));
    }
    let mut complete = (act.synchronous_rule.is_none() || sync_rule.is_some())
        && act.quantity_effect.is_none()
        && act.commands.is_empty()
        && act.extensions.as_ref().is_none_or(BTreeMap::is_empty)
        && sync_rule.is_none_or(|r| r.extensions.as_ref().is_none_or(BTreeMap::is_empty));
    if let Some(effect) = &act.effect_program {
        writes.insert(ObjectTypeName(effect.target().object_kind.to_owned()));
        if let ActionEffectProgram::MutateParentWithRows {
            object_kind,
            collections,
            ..
        } = effect
        {
            let mut cfg: BTreeSet<_> = collections.iter().map(|c| c.id.as_str()).collect();
            complete &= !cfg.is_empty() && cfg.len() == collections.len();
            if let Some(parent) = types.get(&ObjectTypeName(object_kind.clone())) {
                for owned in &parent.owned_collections {
                    complete &= cfg.remove(owned.id.as_str());
                    writes.insert(owned.child_type.clone());
                }
            }
            complete &= cfg.is_empty();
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
    paths: &PathCatalog<'_>,
    actions: &BTreeMap<String, ActionFootprint>,
) -> Result<LawFootprint, String> {
    let digest = norn_ir::canonical::domain_hash_hex(b"norn.cell.law-footprint.v1\0", &law)
        .map_err(|e| e.to_string())?;
    let mut subjects: BTreeSet<_> = law
        .scope
        .object_types
        .iter()
        .chain(&law.scope.commitments)
        .chain(law.scope.lifecycle_states.iter().map(|s| &s.object_type))
        .chain(std::iter::once(&law.subject))
        .map(|n| ObjectTypeName(n.clone()))
        .collect();
    let mut complete = true;
    match &law.response {
        LawResponse::Action { artifact_id } => {
            complete = actions.get(artifact_id).is_some_and(|e| {
                subjects.extend(e.subjects().cloned());
                e.complete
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
        .flat_map(|s| std::iter::once(s).chain(paths.implementations(s)))
        .cloned()
        .collect();
    complete &= paths.add_law_reads(&law, &mut expanded);
    complete &= expanded.iter().all(|s| objects.contains_key(s));
    let writers = actions
        .iter()
        .filter(|(_, a)| !a.writes.is_disjoint(&expanded))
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

struct PathCatalog<'a> {
    objects: &'a BTreeMap<ObjectTypeName, ObjectTypeDef>,
    targets: BTreeMap<ObjectTypeName, BTreeSet<ObjectTypeName>>,
    links: BTreeMap<ObjectTypeName, BTreeMap<String, BTreeSet<ObjectTypeName>>>,
}

impl<'a> PathCatalog<'a> {
    fn new(objects: &'a BTreeMap<ObjectTypeName, ObjectTypeDef>) -> Self {
        let mut targets: BTreeMap<ObjectTypeName, BTreeSet<ObjectTypeName>> = BTreeMap::new();
        for o in objects.values() {
            let mut cur = Some(o);
            for _ in 0..objects.len() {
                let Some(def) = cur else { break };
                let aliases = def
                    .implements
                    .iter()
                    .map(|i| ObjectTypeName(i.as_str().to_owned()));
                for name in std::iter::once(def.name.clone()).chain(aliases) {
                    targets.entry(name).or_default().insert(o.name.clone());
                }
                cur = def.extends.as_ref().and_then(|p| objects.get(p));
            }
        }
        let mut links: BTreeMap<ObjectTypeName, BTreeMap<String, BTreeSet<ObjectTypeName>>> =
            BTreeMap::new();
        for def in objects.values() {
            for link in &def.links {
                let Some(dests) = targets.get(&link.target) else {
                    continue;
                };
                links
                    .entry(def.name.clone())
                    .or_default()
                    .entry(link.id.as_str().to_owned())
                    .or_default()
                    .extend(dests.iter().cloned());
                if let Some(inv) = &link.inverse {
                    for d in dests {
                        links
                            .entry(d.clone())
                            .or_default()
                            .entry(inv.as_str().to_owned())
                            .or_default()
                            .insert(def.name.clone());
                    }
                }
            }
        }
        Self {
            objects,
            targets,
            links,
        }
    }

    fn implementations(&self, name: &ObjectTypeName) -> impl Iterator<Item = &ObjectTypeName> {
        self.targets.get(name).into_iter().flatten()
    }

    fn add_law_reads(&self, law: &LawIR, subjects: &mut BTreeSet<ObjectTypeName>) -> bool {
        let src = ObjectTypeName(law.subject.clone());
        let until_ok = match &law.modality {
            LawModality::Until { predicate } => self.law_reads(&src, predicate, subjects),
            LawModality::Always {} | LawModality::Never {} | LawModality::Eventually {} => true,
        };
        if !until_ok
            || !law
                .condition
                .iter()
                .chain(law.exceptions.iter().map(|e| &e.condition))
                .all(|p| self.law_reads(&src, p, subjects))
        {
            return false;
        }
        match &law.response {
            LawResponse::Predicate { expression } => self.law_reads(&src, expression, subjects),
            LawResponse::TranslationPreserves {
                target_type,
                assignments,
                observation,
            } => {
                assignments.values().chain([&observation.source]).all(|p| {
                    self.admitted_reads(&src, crate::lifecycle_guard::admit_snapshot(p), subjects)
                }) && self.admitted_reads(
                    &ObjectTypeName(target_type.clone()),
                    crate::lifecycle_guard::admit_snapshot(&observation.target),
                    subjects,
                )
            }
            LawResponse::Invariant {
                object_type,
                invariant_id,
            } => {
                let owner = ObjectTypeName(object_type.clone());
                self.objects
                    .get(&owner)
                    .and_then(|o| o.invariants.iter().find(|i| i.id.as_str() == invariant_id))
                    .is_some_and(|i| {
                        self.admitted_reads(
                            &owner,
                            crate::lifecycle_guard::admit(&i.rule.program),
                            subjects,
                        )
                    })
            }
            LawResponse::Transition {
                object_type,
                property,
                transition_id,
            } => {
                let owner = ObjectTypeName(object_type.clone());
                self.objects
                    .get(&owner)
                    .and_then(|o| {
                        o.lifecycles
                            .iter()
                            .find(|l| l.property.as_str() == property)
                    })
                    .and_then(|l| {
                        l.transitions
                            .iter()
                            .find(|t| t.id.as_str() == transition_id)
                    })
                    .is_some_and(|t| {
                        t.guards.iter().all(|g| {
                            self.admitted_reads(&owner, crate::lifecycle_guard::admit(g), subjects)
                        })
                    })
            }
            LawResponse::Action { .. } => true,
        }
    }

    fn admitted_reads<E>(
        &self,
        src: &ObjectTypeName,
        core: Result<norn_core::AdmittedCore, E>,
        subjects: &mut BTreeSet<ObjectTypeName>,
    ) -> bool {
        core.is_ok_and(|c| {
            c.read_types()
                .keys()
                .all(|p| self.follow(src, std::slice::from_ref(&p.property.0), subjects))
        })
    }

    fn law_reads(
        &self,
        src: &ObjectTypeName,
        prog: &CoreProgram,
        subjects: &mut BTreeSet<ObjectTypeName>,
    ) -> bool {
        let (mut paths, elems) = crate::law_core::program_self_paths(prog);
        paths.extend(elems.into_iter().map(|(c, m)| vec![c, m]));
        paths
            .into_iter()
            .all(|p| !p.is_empty() && self.follow(src, &p, subjects))
    }

    fn follow(
        &self,
        src: &ObjectTypeName,
        path: &[String],
        subjects: &mut BTreeSet<ObjectTypeName>,
    ) -> bool {
        let Some((member, rest)) = path.split_first() else {
            return true;
        };
        if let Some(targets) = self.links.get(src).and_then(|l| l.get(member)) {
            subjects.extend(targets.iter().cloned());
            return targets.iter().all(|t| self.follow(t, rest, subjects));
        }
        self.objects
            .get(src)
            .is_some_and(|o| o.properties.iter().any(|p| p.id.as_str() == member))
    }
}
