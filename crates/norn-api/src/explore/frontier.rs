use std::collections::{BTreeMap, BTreeSet};

use norn_ir::RuntimeValue;
use serde::Serialize;
use serde_json::{Value, json};

use super::diff::Snapshot;
use super::session::{World, WorldId};

#[derive(Serialize)]
pub(super) enum EvidenceLevel {
    Structural,
    Bounded,
    RuntimeEnforced,
}

pub(super) fn includes_type(snapshot: &Snapshot, concrete: &str, requested: &str) -> bool {
    concrete == requested
        || snapshot
            .object_types
            .iter()
            .filter(|def| def.get("name").and_then(Value::as_str) == Some(concrete))
            .flat_map(|def| entries(def, "/lineage"))
            .any(|value| value.as_str() == Some(requested))
}

fn entries<'a>(value: &'a Value, pointer: &str) -> impl Iterator<Item = &'a Value> {
    value
        .pointer(pointer)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
}

pub(super) fn payloads<'a>(
    snapshot: &'a Snapshot,
    kind: &'a str,
) -> impl Iterator<Item = &'a Value> {
    snapshot.artifacts.iter().filter_map(move |artifact| {
        (artifact.get("kind").and_then(Value::as_str) == Some(kind))
            .then(|| artifact.get("payload"))
            .flatten()
    })
}

pub(super) fn roles(snapshot: &Snapshot) -> BTreeSet<&str> {
    payloads(snapshot, "policy")
        .flat_map(|policy| {
            let catalog = entries(policy, "/principalCatalog").flat_map(|entry| {
                let role = (entry.pointer("/source/kind").and_then(Value::as_str) == Some("role"))
                    .then(|| entry.get("name").and_then(Value::as_str))
                    .flatten();
                role.into_iter()
                    .chain(entries(entry, "/source/roles").filter_map(Value::as_str))
            });
            let conditions = entries(policy, "/rules")
                .flat_map(|rule| entries(rule, "/allOf"))
                .flat_map(|condition| entries(condition, "/role/anyOf"))
                .filter_map(Value::as_str);
            catalog.chain(conditions)
        })
        .collect()
}

pub(super) fn schema(snapshot: &Snapshot) -> Value {
    json!({"actions":payloads(snapshot,"action").collect::<Vec<_>>(),
        "objectTypes":snapshot.object_types,"laws":payloads(snapshot,"law").collect::<Vec<_>>(),
        "accessPolicies":payloads(snapshot,"policy").filter(|p| p.get("accessVersion").is_some()).collect::<Vec<_>>(),
        "roles":roles(snapshot)})
}

pub(super) fn observation(world: &World) -> Value {
    let Some(outcome) = &world.outcome else {
        return Value::Null;
    };
    let step = world.step.as_ref().map(|step| &step.document);
    json!({"actionId":step.and_then(|step| step.get("actionId")),
        "roles":step.and_then(|step| step.pointer("/actor/roles")),
        "refusalCode":outcome.refusal_code,"coverage":coverage_keys(world)})
}

pub(super) fn report(snapshot: &Snapshot, worlds: &BTreeMap<WorldId, World>) -> Value {
    let mut coverage = Coverage::default();
    for world in worlds.values() {
        coverage.observe(world);
    }
    let actions: Vec<_> = payloads(snapshot, "action").collect();
    let role_actions: Vec<_> = roles(snapshot)
        .into_iter()
        .flat_map(|role| {
            actions
                .iter()
                .filter_map(|action| {
                    let id = action.get("actionId")?.as_str()?;
                    let allowed = coverage.allowed.contains(&(role, id));
                    let denied = coverage.denied.contains(&(role, id));
                    Some(
                        json!({"role":role,"actionId":id,"allowed":allowed,"denied":denied,
                "untested": !allowed && !denied}),
                    )
                })
                .collect::<Vec<_>>()
        })
        .collect();
    let laws: Vec<_> = payloads(snapshot, "law")
        .map(|law| {
            let id = law.get("id").and_then(Value::as_str).unwrap_or_default();
            let holds = coverage.law_holds.contains(id);
            let violated = coverage.law_violations.contains(id);
            json!({"lawId":id,"onType":law.get("subject"),"holds":holds,"violated":violated,
            "neverTriggered":!holds && !violated})
        })
        .collect();
    let ungoverned: Vec<_> = actions
        .iter()
        .filter_map(|action| {
            (action.get("effectProgram").is_some() && action.get("access").is_none())
                .then(|| action.get("actionId"))
                .flatten()
        })
        .collect();
    json!({"evidenceLevel":EvidenceLevel::Bounded,"declarationsEvidenceLevel":EvidenceLevel::Structural,
        "observationsEvidenceLevel":EvidenceLevel::RuntimeEnforced,
        "transitions":transitions(snapshot, &coverage.visited),
        "disallowedAttempts":coverage.disallowed,
        "laws":laws,"roleActions":role_actions,"immutableRefusals":coverage.immutable_refusals,
        "ungovernedMutatingActions":ungoverned,"writtenTypesWithoutLaws":coverage.without_laws})
}

type Edge<'a> = (&'a str, &'a str, &'a str, &'a str, &'a str);

fn transitions(snapshot: &Snapshot, visited: &BTreeSet<Edge<'_>>) -> Vec<Value> {
    let mut result = Vec::new();
    for kind in &snapshot.object_types {
        let kind_name = kind.get("name").and_then(Value::as_str).unwrap_or_default();
        for lifecycle in entries(kind, "/lifecycles") {
            let property = lifecycle
                .get("property")
                .and_then(Value::as_str)
                .unwrap_or_default();
            for transition in entries(lifecycle, "/transitions") {
                let id = transition
                    .get("id")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let to = transition
                    .get("to")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                for from in entries(transition, "/from").filter_map(Value::as_str) {
                    result.push(json!({"objectType":kind_name,"lifecycle":property,"transitionId":id,
                        "fromState":from,"toState":to,"visited":visited.contains(&(kind_name,property,id,from,to))}));
                }
            }
        }
    }
    result
}

#[derive(Default)]
struct Coverage<'a> {
    visited: BTreeSet<Edge<'a>>,
    disallowed: Vec<&'a Value>,
    allowed: BTreeSet<(&'a str, &'a str)>,
    denied: BTreeSet<(&'a str, &'a str)>,
    law_holds: BTreeSet<&'a str>,
    law_violations: BTreeSet<&'a str>,
    immutable_refusals: Vec<&'a Value>,
    without_laws: BTreeSet<&'a str>,
}

impl<'a> Coverage<'a> {
    fn observe(&mut self, world: &'a World) {
        let (Some(step), Some(outcome)) = (&world.step, &world.outcome) else {
            return;
        };
        let trace = &outcome.explain_allow;
        if let Some(action) = step.document.get("actionId").and_then(RuntimeValue::as_str) {
            for role in step
                .document
                .pointer("/actor/roles")
                .and_then(RuntimeValue::as_array)
                .into_iter()
                .flatten()
                .filter_map(RuntimeValue::as_str)
            {
                if outcome.refusal_code.as_deref() == Some(crate::refusal::codes::AUTHZ_DENIED) {
                    self.denied.insert((role, action));
                } else if outcome.refusal_code.is_none() {
                    self.allowed.insert((role, action));
                }
            }
        }
        let committed =
            outcome.value.get("outcome").and_then(RuntimeValue::as_str) == Some("committed");
        for check in entries(trace, "/decision/lifecycle") {
            if check.get("permitted").and_then(Value::as_bool) == Some(false) {
                self.disallowed.push(check);
            } else if committed && let Some(edge) = edge(check) {
                self.visited.insert(edge);
            }
        }
        for law in entries(trace, "/decision/laws") {
            let Some(id) = law.get("lawId").and_then(Value::as_str) else {
                continue;
            };
            match law.get("outcome").and_then(Value::as_str) {
                Some("held") => {
                    self.law_holds.insert(id);
                }
                Some("violated") => {
                    self.law_violations.insert(id);
                }
                _ => {}
            }
        }
        self.immutable_refusals
            .extend(entries(trace, "/decision/immutableRefusals"));
        if committed {
            self.without_laws.extend(
                entries(trace, "/decision/lawsAbsentForWrittenTypes").filter_map(Value::as_str),
            );
        }
    }
}

fn edge(value: &Value) -> Option<Edge<'_>> {
    let text = |name| value.get(name).and_then(Value::as_str);
    Some((
        text("objectType")?,
        text("lifecycle")?,
        text("transitionId")?,
        text("fromState")?,
        text("toState")?,
    ))
}

pub(super) fn coverage_keys(world: &World) -> BTreeSet<String> {
    let mut coverage = Coverage::default();
    coverage.observe(world);
    coverage
        .visited
        .into_iter()
        .map(|edge| format!("edge:{edge:?}"))
        .chain(
            coverage
                .allowed
                .into_iter()
                .map(|key| format!("allow:{key:?}")),
        )
        .chain(
            coverage
                .denied
                .into_iter()
                .map(|key| format!("deny:{key:?}")),
        )
        .chain(
            coverage
                .law_holds
                .into_iter()
                .map(|id| format!("hold:{id}")),
        )
        .chain(
            coverage
                .law_violations
                .into_iter()
                .map(|id| format!("violate:{id}")),
        )
        .collect()
}
