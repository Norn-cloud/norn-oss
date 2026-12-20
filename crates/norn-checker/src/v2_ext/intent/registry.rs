use std::collections::{BTreeMap, BTreeSet};

use norn_core::TurnFuel;
use norn_ir::{ArtifactEnvelope, ArtifactKind, Invariant, ObjectTypeName};
use serde_json::{Value, json};

use super::Graph;
use super::program::{Program, Result, Row, Shape};
use crate::v2_ext::{array, at};

struct Standalone<'a> {
    artifact: &'a ArtifactEnvelope,
    payload: &'a Value,
    base: bool,
}

#[derive(Default)]
pub(super) struct Registry<'a> {
    standalone: Vec<Standalone<'a>>,
    parents: BTreeMap<&'a str, BTreeSet<&'a str>>,
}

impl<'a> Registry<'a> {
    pub(super) fn include(
        &mut self,
        artifact: &'a ArtifactEnvelope,
        payload: &'a Value,
        base: bool,
    ) {
        let kind = artifact.kind();
        if matches!(kind, ArtifactKind::Law | ArtifactKind::Rule) {
            self.standalone.push(Standalone {
                artifact,
                payload,
                base,
            });
        }
        if kind != ArtifactKind::Entity {
            return;
        }
        if let Some(name) = at(payload, "/objectType/name").as_str() {
            let parents = self.parents.entry(name).or_default();
            parents.extend(
                array(at(payload, "/objectType/implements"))
                    .iter()
                    .filter_map(Value::as_str),
            );
            parents.extend(crate::v2_ext::inheritance::object_parents(payload));
        }
        if let Some(name) = at(payload, "/interface/name").as_str() {
            self.parents.entry(name).or_default().extend(
                array(at(payload, "/interface/extends"))
                    .iter()
                    .filter_map(Value::as_str),
            );
        }
    }

    fn subjects(&self, root: &str) -> BTreeSet<&'a str> {
        let mut visited = BTreeSet::new();
        let mut todo = vec![root];
        while let Some(current) = todo.pop() {
            if let Some((name, parents)) = self.parents.get_key_value(current)
                && visited.insert(*name)
            {
                todo.extend(parents.iter().copied());
            }
        }
        visited
    }

    pub(super) fn evaluate(
        &self,
        subject: &str,
        values: &serde_json::Map<String, Value>,
    ) -> Result<BTreeSet<&'a str>> {
        let required: &[&str] = match subject {
            "goals.Constraint" => &["goals.Constraint.safety_non_compensatory"],
            "goals.Objective" => &[
                "goals.Objective.valid_bounds",
                "goals.Objective.non_negative_weight",
            ],
            _ => &[],
        };
        let mut checked = BTreeSet::new();
        let mut fuel = TurnFuel::new(100_000);
        for entry in &self.standalone {
            let law = entry.payload;
            let id = at(law, "/id").as_str().unwrap_or_default();
            if at(law, "/subject").as_str() != Some(subject)
                && at(law, "/scope/root/id").as_str() != Some(subject)
                && !array(at(law, "/scope/objectTypes"))
                    .iter()
                    .any(|name| name.as_str() == Some(subject))
                && !required.contains(&id)
            {
                continue;
            }
            if entry.artifact.kind() != ArtifactKind::Law
                || !entry.base
                || !checked.insert(id)
                || id.is_empty()
                || at(law, "/subject").as_str() != Some(subject)
                || at(law, "/scope/root/id").as_str() != Some(subject)
                || at(law, "/scope/root/kind").as_str() != Some("entity")
                || at(law, "/scope/objectTypes") != &json!([subject])
                || at(law, "/modality/kind").as_str() != Some("always")
                || at(law, "/severity").as_str() != Some("error")
                || at(law, "/response/kind").as_str() != Some("predicate")
                || !at(law, "/condition").is_null()
            {
                return Err(format!(
                    "ambiguous or unsupported installed ontology law {id} on {subject}"
                ));
            }
            let raw = json!({
                "ruleId":id, "ruleVersion":"3", "params":{}, "output":{"kind":"bool"},
                "slice":[Invariant::snapshot(ObjectTypeName(subject.to_owned()))],
                "program":at(law,"/response/expression")
            });
            let program = Program::load(&raw, "self", subject, &Shape::new())
                .map_err(|why| format!("cannot admit installed ontology law {id}: {why}"))?;
            let row = program.persisted(values)?;
            if !program
                .test(&row, &Row::new(), &mut fuel)
                .map_err(|why| why.reason)?
            {
                return Err(format!(
                    "installed ontology law {id} refused this declaration"
                ));
            }
        }
        if let Some(missing) = required.iter().find(|id| !checked.contains(**id)) {
            return Err(format!("missing installed ontology law {missing}"));
        }
        Ok(checked)
    }

    pub(super) fn inventory(&self, graph: &Graph<'_>) -> Vec<Value> {
        let mut implementors = BTreeMap::<_, BTreeSet<_>>::new();
        for object in graph.subjects.values().filter(|s| s.candidate) {
            for name in self.subjects(object.name) {
                implementors.entry(name).or_default().insert(object.name);
            }
        }
        let mut entries = Vec::new();
        let mut sorted: Vec<_> = self.standalone.iter().collect();
        sorted.sort_by_key(|e| (&e.artifact.artifact_id, &e.artifact.version));
        for entry in sorted {
            let payload = entry.payload;
            let subject = at(payload, "/subject").as_str();
            let law = entry.artifact.kind() == ArtifactKind::Law;
            let objects = subject.and_then(|id| implementors.get(id));
            entries.push(json!({
                "artifactId":entry.artifact.artifact_id,
                "version":entry.artifact.version,
                "origin":if entry.base {"base"} else {"candidate"},
                "kind":if law {"law"} else {"rule"},
                "id":if law {at(payload,"/id")} else {at(payload,"/ruleId")},
                "subject":subject, "implementors":objects.cloned().unwrap_or_default(),
                "conditional":!at(payload,"/condition").is_null(),
                "representation":if at(payload,"/response/expression/body").is_object() {"core"}
                     else if payload.get("graph").is_some() {"decision-graph"} else {"other"},
                "rowEnforcement":"declared-only", "preservation":"unknown"
            }));
        }
        entries
    }
}
