//! Read-only analytics over admitted `EntityIR` v2 definitions and authorized
//! after-images. The reader supplies admission, signature verification, effective
//! markings, and completeness. This adapter checks the slice boundary and binds
//! every result to its definition set, world, tenant and ordered source receipts.
//! The upstream reader must enforce inverse multiplicity and acyclicity at each
//! commit. This profile admits no deletes, inherited members or repeated writes
//! to the same object within a commit.

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::{
    ArtifactEnvelope, ArtifactLifecycle, ArtifactPayload, EntityRoot, JsonValue, Multiplicity,
    ObjectTypeDef,
};
use serde::{Deserialize, Serialize};

mod measures;
mod planning;
pub use measures::Comparison;
pub use planning::{Series, Supply};

use super::{
    IntelligenceError, ObjectRef, Receipt, Snapshot, anomaly, blast_radius, digest, identifier,
    invalid, ocel_trace, receipt, sha256,
};

/// Read authority and inclusive commit frontier supplied by the snapshot reader.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Scope {
    pub world: String,
    pub tenant: String,
    pub sequence: u64,
    pub clearance: BTreeSet<String>,
}

/// One authorized object incarnation. Integer measures use canonical decimal
/// strings so that large minor units never round through a binary float.
/// Goal records retain the goal compiler's exact JSON integer convention.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Fact {
    pub world: String,
    pub tenant: String,
    pub sequence: u64,
    pub observed_ms: i64,
    pub recorded_ms: i64,
    pub actor: String,
    pub action: String,
    pub receipt_sha256: String,
    pub object: ObjectRef,
    pub values: BTreeMap<String, JsonValue>,
    #[serde(default)]
    pub links: BTreeMap<String, Vec<ObjectRef>>,
    #[serde(default)]
    pub markings: BTreeSet<String>,
}

impl Fact {
    fn check_commit(&self, first: &Self, scope: &Scope) -> Result<(), IntelligenceError> {
        if self.tenant != scope.tenant
            || self.world != scope.world
            || self.sequence > scope.sequence
            || self.actor != first.actor
            || self.action != first.action
            || self.recorded_ms != first.recorded_ms
            || self.receipt_sha256 != first.receipt_sha256
        {
            return Err(invalid("outside scope or inconsistent commit"));
        }
        self.object.validate()
    }

    fn text(&self, field: &str) -> Result<&str, IntelligenceError> {
        self.values
            .get(field)
            .and_then(JsonValue::as_string)
            .ok_or_else(|| invalid("missing text or exact integer field"))
    }

    fn integer(&self, field: &str) -> Result<i64, IntelligenceError> {
        let text = self.text(field)?;
        text.parse::<i64>()
            .ok()
            .filter(|n| n.to_string() == text)
            .ok_or_else(|| invalid("expected canonical integer"))
    }
}

/// Only evidence observable from committed after-images.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Discovery {
    pub directly_follows: CommitGraph,
    pub conformance: LifecycleConformance,
    pub markings: BTreeSet<String>,
}

/// Waiting times between commits, without service latency or refusal statistics.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CommitGraph {
    pub edges: Vec<ocel_trace::DfgEdge>,
    pub variants: Vec<ocel_trace::TraceVariant>,
    pub bottleneck: Option<ocel_trace::DfgEdge>,
}

/// Lifecycle evidence excludes consumption and refusal checks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LifecycleConformance {
    pub checked_transitions: usize,
    pub violations: Vec<ocel_trace::ConformanceViolation>,
}

/// A checked, borrowed population. Latest instances drive graph and measure
/// queries. History is kept for temporal projections.
pub struct Projection<'a> {
    scope: &'a Scope,
    snapshot: Snapshot,
    source: String,
    types: BTreeMap<String, ObjectTypeDef>,
    history: Vec<&'a Fact>,
    latest: BTreeMap<&'a ObjectRef, &'a Fact>,
    markings: BTreeSet<String>,
    laws: BTreeMap<String, norn_ir::LawIR>,
}

impl<'a> Projection<'a> {
    /// Requires admitted definitions and authenticated after-images from a
    /// reader enforcing inverse multiplicity and acyclicity at every frontier.
    pub fn new(
        definitions: &[ArtifactEnvelope],
        scope: &'a Scope,
        facts: &'a [Fact],
    ) -> Result<Self, IntelligenceError> {
        identifier(&scope.world)?;
        identifier(&scope.tenant)?;
        let mut artifacts = BTreeMap::new();
        let mut types = BTreeMap::new();
        let mut laws = BTreeMap::new();
        for artifact in definitions {
            if artifact.lifecycle != ArtifactLifecycle::Active
                || artifact
                    .scope
                    .tenant_id
                    .as_ref()
                    .is_some_and(|id| id != &scope.tenant)
                || artifacts.insert(&artifact.artifact_id, artifact).is_some()
            {
                return Err(invalid("inactive, foreign or duplicate artifact"));
            }
            if let ArtifactPayload::Law(law) = &artifact.payload {
                laws.insert(
                    artifact.artifact_id.clone(),
                    law.to_json_value().decode().map_err(invalid)?,
                );
            }
            if let ArtifactPayload::Entity(entity) = &artifact.payload {
                let EntityRoot::V2(root) = entity.to_json_value().decode().map_err(invalid)? else {
                    return Err(invalid("expected concrete v2 object type"));
                };
                let def = root.object_type;
                if def.extends.is_some()
                    || !def.implements.is_empty()
                    || types.insert(def.name.0.clone(), def).is_some()
                {
                    return Err(invalid(
                        "expected distinct concrete types without inherited members",
                    ));
                }
            }
        }
        let snapshot = Snapshot {
            sequence: scope.sequence,
            definition_sha256: digest(b"norn.intelligence.definitions.v1\0", &artifacts)?,
        };
        let mut history: Vec<_> = facts.iter().collect();
        history.sort_by_key(|row| (row.sequence, &row.object));
        if history.is_empty() {
            return Err(invalid("empty history"));
        }
        let mut latest = BTreeMap::new();
        let mut markings = BTreeSet::new();
        let mut receipts = BTreeSet::new();
        let mut previous = i64::MIN;
        for batch in history.chunk_by(|a, b| a.sequence == b.sequence) {
            let Some(&first) = batch.first() else {
                continue;
            };
            if first.recorded_ms < previous || !receipts.insert(&first.receipt_sha256) {
                return Err(invalid("unordered commit or replayed receipt"));
            }
            previous = first.recorded_ms;
            sha256(&first.receipt_sha256)?;
            identifier(&first.actor)?;
            identifier(&first.action)?;
            for &fact in batch {
                fact.check_commit(first, scope)?;
                if latest
                    .insert(&fact.object, fact)
                    .is_some_and(|old| old.sequence == fact.sequence)
                {
                    return Err(invalid("duplicate object in commit"));
                }
                let def = types
                    .get(&fact.object.object_type)
                    .ok_or_else(|| invalid("unknown object type"))?;
                validate(fact, def, &mut markings)?;
            }
            for target in batch.iter().flat_map(|f| f.links.values().flatten()) {
                if !latest.contains_key(target) {
                    return Err(invalid("unresolved link endpoint at commit"));
                }
            }
        }
        if !markings.is_subset(&scope.clearance) {
            return Err(invalid("insufficient clearance"));
        }
        let source = digest(
            b"norn.intelligence.population.v1\0",
            &(&scope.world, &scope.tenant, &history),
        )?;
        Ok(Self {
            scope,
            snapshot,
            source,
            types,
            history,
            latest,
            markings,
            laws,
        })
    }

    fn bind<T: Serialize>(
        &self,
        selectors: &impl Serialize,
        result: Receipt<T>,
    ) -> Result<Receipt<T>, IntelligenceError> {
        receipt(
            b"norn.intelligence.scoped.v1\0",
            &self.snapshot,
            &(&self.source, selectors, result.input_sha256),
            result.evidence,
        )
    }

    /// The target of each declared forward role is the prerequisite.
    pub fn blast_radius(
        &self,
        origin: &ObjectRef,
        hops: usize,
    ) -> Result<Receipt<blast_radius::BlastRadius>, IntelligenceError> {
        let mut nodes = Vec::new();
        let mut links = Vec::new();
        for &fact in self.latest.values() {
            nodes.push(blast_radius::Node {
                object: fact.object.clone(),
                definition_id: fact.object.object_type.clone(),
            });
            for (role, targets) in &fact.links {
                for target in targets {
                    links.push(blast_radius::Link {
                        id: digest(
                            b"norn.intelligence.link.v1\0",
                            &(&fact.object, role, target),
                        )?,
                        link_type: role.clone(),
                        prerequisite: target.clone(),
                        dependent: fact.object.clone(),
                    });
                }
            }
        }
        self.bind(
            &(),
            blast_radius::project(
                &self.snapshot,
                &nodes,
                &links,
                &blast_radius::Origin::Object(origin.clone()),
                hops,
            )?,
        )
    }

    /// Discover lifecycle changes and linked-object traces in commit order.
    /// No service latency measurement is available in this input profile.
    pub fn discover(&self) -> Result<Receipt<Discovery>, IntelligenceError> {
        let mut model = ocel_trace::ConformanceModel::default();
        for (name, def) in &self.types {
            match def.lifecycles.as_slice() {
                [] => (),
                [life] => {
                    model.lifecycles.insert(name.clone(), life.clone());
                }
                _ => return Err(invalid("ambiguous lifecycle")),
            }
        }
        let mut states = BTreeMap::new();
        let mut calls = Vec::new();
        for batch in self.history.chunk_by(|a, b| a.sequence == b.sequence) {
            let Some(&fact) = batch.first() else { continue };
            let mut transitions = Vec::new();
            let mut pinned_objects = BTreeSet::new();
            for &fact in batch {
                if let Some(life) = model.lifecycles.get(&fact.object.object_type) {
                    let to = fact.text(life.property.as_str())?;
                    let from = states.insert(&fact.object, to);
                    if from != Some(to) {
                        transitions.push(ocel_trace::ObjectTransition {
                            object: fact.object.clone(),
                            from_state: from.map(str::to_owned),
                            to_state: to.to_owned(),
                        });
                    }
                }
                pinned_objects.extend(fact.links.values().flatten().cloned());
                pinned_objects.insert(fact.object.clone());
            }
            calls.push(ocel_trace::CellActionTrace {
                action_id: fact.action.clone(),
                call_id: fact.sequence.to_string(),
                committed_at_ms: fact.recorded_ms,
                actor_id: fact.actor.clone(),
                outcome: ocel_trace::TraceOutcome::Committed,
                consumed_objects: BTreeSet::new(),
                produced_objects: BTreeSet::new(),
                pinned_objects,
                read_paths: BTreeSet::new(),
                latency_us: 0,
                transitions,
                markings: self.markings.clone(),
            });
        }
        let ordered = calls.iter().collect::<Vec<_>>();
        let columns = ocel_trace::TraceColumns::from_traces(&ordered)?;
        let view = columns
            .view(self.markings.clone())
            .map_err(|e| invalid(e.to_string()))?;
        let graph =
            ocel_trace::discover_directly_follows(&view).map_err(|e| invalid(e.to_string()))?;
        let report = ocel_trace::check_conformance(&ordered, &model);
        receipt(
            b"norn.intelligence.scoped.discovery.v1\0",
            &self.snapshot,
            &self.source,
            Discovery {
                directly_follows: CommitGraph {
                    edges: graph.edges,
                    variants: graph.variants,
                    bottleneck: graph.bottleneck,
                },
                conformance: LifecycleConformance {
                    checked_transitions: report.checked_transitions,
                    violations: report.violations,
                },
                markings: self.markings.clone(),
            },
        )
    }

    /// Screen one latest amount per object within one declared type.
    pub fn anomaly(
        &self,
        kind: &str,
        subject: &str,
        amount: &str,
        unit: &str,
        policy: &anomaly::AnomalyPolicy,
    ) -> Result<Receipt<anomaly::Anomalies>, IntelligenceError> {
        self.integer_property(kind, amount)?;
        let mut events = Vec::new();
        for &fact in self
            .latest
            .values()
            .filter(|row| row.object.object_type == kind)
        {
            events.push(anomaly::ValuedEvent {
                id: fact.object.object_id.clone(),
                subject: fact.text(subject)?.to_owned(),
                timestamp_ms: fact.observed_ms,
                unit: fact.text(unit)?.to_owned(),
                amount_minor: fact.integer(amount)?,
                residual: None,
                receipt_sha256: fact.receipt_sha256.clone(),
            });
        }
        if events.is_empty() {
            return Err(invalid("empty amount population"));
        }
        self.bind(
            &(kind, subject, amount, unit),
            anomaly::project(&self.snapshot, policy, &events)?,
        )
    }
}

fn validate(
    fact: &Fact,
    def: &ObjectTypeDef,
    markings: &mut BTreeSet<String>,
) -> Result<(), IntelligenceError> {
    markings.extend(fact.markings.iter().cloned());
    markings.extend(def.markings.iter().map(|m| m.0.clone()));
    let mut keys: BTreeSet<_> = fact.values.keys().map(String::as_str).collect();
    for field in &def.properties {
        if keys.remove(field.id.as_str()) {
            markings.extend(field.markings.iter().map(|m| m.0.clone()));
        }
    }
    let mut roles: BTreeSet<_> = fact.links.keys().map(String::as_str).collect();
    for link in &def.links {
        let role = link.id.as_str();
        roles.remove(role);
        let targets = fact.links.get(role).map_or_default(Vec::as_slice);
        if (link.cardinality.required && targets.is_empty())
            || (link.cardinality.to == Multiplicity::One && targets.len() > 1)
        {
            return Err(invalid("invalid link multiplicity"));
        }
        let mut seen = BTreeSet::new();
        for target in targets {
            if target.object_type != link.target.as_str() || !seen.insert(target) {
                return Err(invalid("invalid link endpoint"));
            }
        }
    }
    if !keys.is_empty() || !roles.is_empty() {
        return Err(invalid("undeclared property or link"));
    }
    Ok(())
}
