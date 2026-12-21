mod finite;
#[cfg(test)]
mod fuel_tests;
mod graph;
mod program;
mod registry;
mod repair;
mod report;

use std::collections::{BTreeMap, BTreeSet};

use norn_core::TurnFuel;
use norn_ir::ArtifactEnvelope;
use norn_ir::v2::intent::Intent;
use serde_json::Value;

use crate::entity_instance::EffectiveObjectType;
use crate::entity_scopes::ScopedViews;

use super::{EXT, Site, array, at, codes};
use crate::Diagnostic;
use graph::Graph;
pub(crate) use report::{challenge, record_proofs};

const PROJECT_FUEL: u64 = 4_000_000;
const MAX_DECLARATIONS: usize = 256;
const MAX_GOAL_DEPTH: usize = 64;
const EXHAUSTIVE: &str = "exhaustive-finite";
const CHECKED: &str = "checked-proof";

struct Writer<'a> {
    artifact: &'a str,
    extension: &'a Value,
    creates: bool,
    updates: bool,
}

struct InheritedLaw<'a> {
    artifact_id: &'a str,
    owner: String,
    origin: &'static str,
    rule: Value,
}

impl InheritedLaw<'_> {
    fn binding(&self) -> (&str, &str, &str, &Value) {
        (self.artifact_id, &self.owner, self.origin, &self.rule)
    }
}

struct Subject<'a> {
    name: &'a str,
    artifact: &'a str,
    payload: &'a Value,
    ancestors: Vec<&'a Value>,
    candidate: bool,
    laws: BTreeMap<String, Value>,
    inherited: BTreeMap<String, InheritedLaw<'a>>,
    writers: BTreeMap<&'a str, Writer<'a>>,
    reads: BTreeSet<&'a str>,
    boundaries: BTreeSet<String>,
}

impl Subject<'_> {
    fn effective_laws(&self) -> impl Iterator<Item = (&String, &Value)> {
        self.laws
            .iter()
            .chain(self.inherited.iter().map(|(id, law)| (id, &law.rule)))
    }
}

struct Assessment {
    status: &'static str,
    evidence: Value,
}

impl Assessment {
    fn local_proof(&self) -> Option<crate::law_honesty::LawProofStatus> {
        use crate::law_honesty::LawProofStatus;
        match self.status {
            EXHAUSTIVE => Some(LawProofStatus::ExhaustiveFinite),
            CHECKED => Some(LawProofStatus::CheckedProof),
            _ => None,
        }
    }

    fn law_status(&self, law: &str) -> &'static str {
        if let Some(violations) = at(&self.evidence, "/witness/violatedLaws").as_array()
            && !violations.iter().any(|id| id.as_str() == Some(law))
        {
            return "blocked_by_joint_laws";
        }
        self.status
    }

    fn reason(&self) -> String {
        if let Some(reason) = at(&self.evidence, "/reason").as_str() {
            return reason.to_owned();
        }
        let action = at(&self.evidence, "/witness/action")
            .as_str()
            .unwrap_or("a writer");
        let laws = array(at(&self.evidence, "/witness/violatedLaws"))
            .iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join(", ");
        format!("{} on {action} for {laws}", self.status)
    }
}

type ResolvedTypes<'a, 'v> = BTreeMap<&'a str, &'v EffectiveObjectType>;

impl<'a> Graph<'a> {
    fn resolved_types<'v>(
        &self,
        pool: &[(&ArtifactEnvelope, Value)],
        views: &'v ScopedViews<'_>,
    ) -> ResolvedTypes<'a, 'v> {
        let owners = pool
            .iter()
            .map(|(artifact, _)| (artifact.artifact_id.as_str(), *artifact))
            .collect::<BTreeMap<_, _>>();
        self.subjects
            .values()
            .filter(|s| s.boundaries.is_empty())
            .filter_map(|s| {
                let fields = at(at(s.payload, EXT), "/object/properties").as_object()?;
                let owner = owners.get(s.artifact)?;
                let effective = views
                    .known(owner)
                    .catalog()
                    .object_type_named(s.name)?
                    .ok()?;
                let needs_view = fields
                    .values()
                    .any(|prop| prop.get("named").is_some() || prop.get("markings").is_some())
                    || !effective.markings.is_empty()
                    || effective.properties.iter().any(|p| !p.markings.is_empty());
                needs_view.then_some((s.name, effective))
            })
            .collect()
    }

    fn assess(
        &self,
        required: &BTreeSet<&str>,
        all: bool,
        named: &ResolvedTypes<'_, '_>,
    ) -> BTreeMap<&'a str, Assessment> {
        let mut fuel = TurnFuel::new(PROJECT_FUEL);
        let mut scheduled = Vec::new();
        for mandatory in [true, false] {
            for subject in self.subjects.values() {
                if (subject.laws.is_empty()
                    && subject.inherited.is_empty()
                    && subject.boundaries.is_empty())
                    || required.contains(subject.name) != mandatory
                    || !(mandatory || all && subject.candidate)
                {
                    continue;
                }
                scheduled.push(subject);
            }
        }
        finite::assess(scheduled, self, named, &mut fuel)
    }

    fn constraint_target(&self, item: &Intent) -> Option<&Subject<'a>> {
        let Intent::Constraint {
            law, inherited_on, ..
        } = item
        else {
            return None;
        };
        if let Some(target) = inherited_on {
            self.subjects
                .get(target.as_str())
                .filter(|row| row.inherited.contains_key(law) && !row.laws.contains_key(law))
        } else {
            self.subjects
                .get(self.laws.get(law).copied().flatten()?)
                .filter(|row| row.laws.contains_key(law))
        }
    }

    fn required(&self) -> BTreeSet<&'a str> {
        self.declarations
            .values()
            .filter_map(|decl| self.constraint_target(&decl.intent).map(|row| row.name))
            .collect()
    }

    fn scope_owner(&self, goal: &str) -> Option<&str> {
        if let Intent::Goal { scope_owner, .. } = &self.declarations.get(goal)?.intent {
            Some(scope_owner)
        } else {
            None
        }
    }

    fn validate_links(
        &self,
        item: &Intent,
        views: &ScopedViews<'_>,
    ) -> Result<EffectiveObjectType, String> {
        item.validate()?;
        let kind = item.object_type();
        let base = self.registry.get(kind).copied().flatten().ok_or_else(|| {
            format!("{kind} needs one installed definition from the goals ontology. Include --foundation")
        })?;
        if !array(at(base, "/objectType/invariants")).is_empty() || !super::laws(base).is_empty() {
            return Err(format!(
                "unsupported attached predicates on installed {kind}"
            ));
        }
        let relation = if matches!(item, Intent::Goal { .. }) {
            "parent"
        } else {
            "goal"
        };
        if !array(at(base, "/objectType/links")).iter().any(|link| {
            at(link, "/id").as_str() == Some(relation)
                && at(link, "/target").as_str() == Some("goals.Goal")
                && at(link, "/cardinality/to").as_str() == Some("one")
                && (relation == "parent"
                    || at(link, "/cardinality/required").as_bool() == Some(true))
        }) {
            return Err(format!("missing {kind}.{relation} link to goals.Goal"));
        }
        let mut visited = BTreeSet::from([item.id()]);
        let mut next = item.goal();
        while let Some(parent) = next {
            if visited.len() > MAX_GOAL_DEPTH {
                return Err(format!("more than {MAX_GOAL_DEPTH} parent goals"));
            }
            if !visited.insert(parent) {
                return Err("cyclic goal ancestry".to_owned());
            }
            if self.scope_owner(parent).is_none() {
                return Err(format!("unknown goal {parent}"));
            }
            next = self
                .declarations
                .get(parent)
                .and_then(|decl| decl.intent.goal());
        }
        if let Intent::Constraint {
            law, inherited_on, ..
        } = item
            && self.constraint_target(item).is_none()
        {
            return Err(match inherited_on {
                Some(target) => format!(
                    "{law} must resolve to one inherited integrity law on {}",
                    target.as_str()
                ),
                None => format!("{law} must resolve to one attached integrity law"),
            });
        }
        if let Intent::Objective {
            view,
            column,
            unit_code,
            ..
        } = item
        {
            let Some(Some(metric)) = self.views.get(view.as_str()) else {
                return Err(format!("unknown or ambiguous view {view}"));
            };
            if !metric.matches(column, unit_code, views) {
                return Err(format!(
                    "expected numeric aggregate {view}.{column} with unit {unit_code}"
                ));
            }
        }
        let def = serde_json::from_value(at(base, "/objectType").clone())
            .map_err(|why| format!("invalid {kind} definition. {why}"))?;
        EffectiveObjectType::standalone(&def)
            .map_err(|why| format!("{kind} requires {}", why.feature))
    }
}

pub(super) fn check(
    pool: &[(&ArtifactEnvelope, Value)],
    start: usize,
    views: &ScopedViews<'_>,
    out: &mut Vec<Diagnostic>,
) {
    if !pool
        .iter()
        .any(|(_, payload)| at(payload, EXT).get("intents").is_some())
    {
        return;
    }
    let graph = Graph::build(pool, start);
    for invalid in &graph.invalid {
        Site {
            artifact: invalid.owner,
            out,
        }
        .push(
            codes::INTENT_BINDING,
            &invalid.pointer,
            invalid.reason.clone(),
        );
    }
    let assessments = graph.assess(&graph.required(), false, &graph.resolved_types(pool, views));
    for (id, decl) in &graph.declarations {
        let mut site = Site {
            artifact: decl.owner,
            out,
        };
        if let Err(why) = graph.record(&decl.intent, &assessments, views) {
            site.push(codes::INTENT_BINDING, &decl.pointer, format!("{id}: {why}"));
            continue;
        }
        if let Intent::Constraint { law, .. } = &decl.intent {
            let result = graph
                .constraint_target(&decl.intent)
                .and_then(|target| assessments.get(target.name));
            if result.and_then(Assessment::local_proof).is_none() {
                let reason = result.map_or_else(|| "no evidence".to_owned(), Assessment::reason);
                site.push(
                    codes::INTENT_UNPROVED,
                    &decl.pointer,
                    format!("{id} requires {law}: {reason}"),
                );
            }
        }
    }
}
