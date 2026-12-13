//! MAPPING-PRESERVATION-1: each object map that writes a protected type is
//! checked against every governing law that reads only members the mapping
//! decides (constants, gaps, null links and expressions over declared source
//! code sets), for every coded valuation its guard admits. A law that reads
//! free source input, or reads through a link, is decided at ingest by the
//! kernel's observed-commit check.

use std::collections::{BTreeMap, BTreeSet};

use norn_core::AdmittedCore;
use norn_expr::Value;
use norn_ir::mapping::{GapReason, ObjectMap};
use norn_ir::source_schema::{Origin, SourceSchemaIr};
use norn_ir::v2::core::CoreProgram;
use norn_ir::{ArtifactEnvelope, ArtifactPayload};

use super::closure::{Decided, InForce, Outcome, mapping_payload};
use super::eval::{
    EvalStop, MAX_COMBINATIONS, WORK_BUDGET, evaluate_core_rule, expand_assignments,
    expr_value_to_string, rule_single_hop_fields, serde_value_to_expr,
};
use super::{GoverningCoreRule, codes, finding};
use crate::entity_scopes::ScopedViews;
use crate::{Diagnostic, DiagnosticWitness, EffectiveObjectType};

/// What one map member writes, as far as the mapping alone decides.
enum Slot {
    /// A value fixed by the mapping (a constant, a gap or a null link).
    Fixed(Value),
    /// A value computed from source fields that all have declared code sets.
    Coded(Box<AdmittedCore>),
}

struct MapState {
    slots: BTreeMap<String, Slot>,
    guard: Option<AdmittedCore>,
}

fn input_fields(program: &CoreProgram) -> Option<BTreeSet<String>> {
    let mut fields = BTreeSet::new();
    for path in program.read_paths() {
        if path.alias != "input" || !path.hops.is_empty() {
            return None;
        }
        fields.insert(path.property.0);
    }
    Some(fields)
}

fn empty_input() -> Value {
    Value::object([("input", Value::Object(BTreeMap::new()))])
}

/// The declared code set of each field of `dataset`: its values, plus `null`
/// unless the source declares the field required.
fn coded_domains(schema: &SourceSchemaIr, dataset: &str) -> BTreeMap<String, Vec<Value>> {
    let mut domains: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    for set in schema
        .code_sets
        .iter()
        .filter(|set| set.dataset == dataset && set.origin == Origin::Declared)
    {
        let required = schema.fields.iter().any(|field| {
            field.dataset == dataset && field.name == set.field && field.required == Some(true)
        });
        let mut values: Vec<Value> = set
            .values
            .iter()
            .map(|code| Value::String(code.value.clone()))
            .collect();
        if !required {
            values.push(Value::Null);
        }
        domains.insert(set.field.clone(), values);
    }
    domains
}

fn slot_for(
    program: &CoreProgram,
    coded: &BTreeMap<String, Vec<Value>>,
    work: &mut u64,
) -> Option<Slot> {
    let admitted =
        crate::core_expr::admit_program_standalone(program, crate::core_expr::DEFAULT_CORE_BUDGET)
            .ok()?;
    let fields = input_fields(program)?;
    if fields.is_empty() {
        return super::eval::eval_value(&admitted, &empty_input(), work)
            .ok()
            .map(Slot::Fixed);
    }
    fields
        .iter()
        .all(|field| coded.contains_key(field))
        .then_some(Slot::Coded(Box::new(admitted)))
}

fn map_state(
    map: &ObjectMap,
    target: &EffectiveObjectType,
    coded: &BTreeMap<String, Vec<Value>>,
    work: &mut u64,
) -> MapState {
    let mut slots = BTreeMap::new();
    for property in map.properties.iter().filter(|p| p.nested.is_none()) {
        if let Some(slot) = slot_for(&property.value, coded, work) {
            slots.insert(property.property.as_str().to_owned(), slot);
        }
    }
    for lifecycle in &map.lifecycles {
        if let Some(state) = &lifecycle.state
            && let Some(slot) = slot_for(state, coded, work)
        {
            slots.insert(lifecycle.property.as_str().to_owned(), slot);
        }
    }
    for link in &map.links {
        let chunks = map
            .links
            .iter()
            .filter(|other| other.link == link.link)
            .take(2)
            .count();
        if chunks == 1
            && let Some(Slot::Fixed(Value::Null)) = slot_for(&link.key, coded, work)
        {
            slots.insert(link.link.as_str().to_owned(), Slot::Fixed(Value::Null));
        }
    }
    for gap in &map.gaps {
        let member = gap.member.as_str();
        if let Some(property) = target.properties.iter().find(|p| p.id.as_str() == member) {
            if let Ok(Some(default)) = property.default_value()
                && let Some(value) = serde_value_to_expr(default)
            {
                slots.insert(member.to_owned(), Slot::Fixed(value));
            }
        } else if gap.reason != GapReason::Defaulted {
            slots.insert(member.to_owned(), Slot::Fixed(Value::Null));
        }
    }
    let guard = map.when.as_ref().and_then(|when| {
        let fields = input_fields(when)?;
        fields
            .iter()
            .all(|field| coded.contains_key(field))
            .then(|| {
                crate::core_expr::admit_program_standalone(
                    when,
                    crate::core_expr::DEFAULT_CORE_BUDGET,
                )
                .ok()
            })
            .flatten()
    });
    MapState { slots, guard }
}

/// Which of the record's coded valuations the map writes.
enum Guard {
    Writes,
    Skips,
    Unknown,
}

fn guard_on(
    state: &MapState,
    has_when: bool,
    input: &Value,
    work: &mut u64,
) -> Result<Guard, EvalStop> {
    match (&state.guard, has_when) {
        (_, false) => Ok(Guard::Writes),
        (None, true) => Ok(Guard::Unknown),
        (Some(guard), true) => match super::eval::eval_bool(guard, input, work) {
            Ok(true) => Ok(Guard::Writes),
            Ok(false) => Ok(Guard::Skips),
            Err(EvalStop::Budget) => Err(EvalStop::Budget),
            Err(EvalStop::Other) => Ok(Guard::Unknown),
        },
    }
}

/// MAPPING-PRESERVATION-1: every object map of a mapping that writes a
/// protected type is checked against each governing law that reads only
/// members the mapping decides (constants, gaps, null links, and expressions
/// over declared source code sets), over every coded valuation its guard
/// admits. A law that reads a member taken from free source input, or reads
/// through a link, is decided at ingest by the kernel commit check.
pub(super) fn check_mapping_writers(
    writers: &[&ArtifactEnvelope],
    laws: &InForce<'_, '_>,
    views: &ScopedViews<'_>,
    findings: &mut Vec<Diagnostic>,
    decided: &mut Decided,
) {
    for artifact in writers {
        let Some(mapping) = mapping_payload(artifact) else {
            continue;
        };
        let view = views.known(artifact);
        let catalog = view.catalog();
        let schema = view
            .pool()
            .iter()
            .find(|candidate| {
                matches!(candidate.payload, ArtifactPayload::SourceSchema(_))
                    && candidate.artifact_id == mapping.source.schema_id
                    && candidate.version == mapping.source.version
            })
            .and_then(|schema| {
                serde_json::to_value(schema.payload.to_json_value())
                    .and_then(serde_json::from_value::<SourceSchemaIr>)
                    .ok()
            });
        for (index, map) in mapping.maps.iter().enumerate() {
            let Some(Ok(target)) = catalog.object_type(&map.target.entity) else {
                continue;
            };
            if !laws.protects(target) {
                continue;
            }
            let rules = laws.rules(target, catalog);
            if rules.is_empty() {
                continue;
            }
            let coded = schema
                .as_ref()
                .filter(|_| map.source.nested_in.is_none())
                .map_or_default(|schema| coded_domains(schema, &map.source.dataset));
            let mapped = MappedTarget {
                artifact,
                index,
                map,
                target,
            };
            check_one_map(&mapped, &rules, &coded, findings, decided);
        }
    }
}

/// One object map of a mapping and the protected type it writes.
struct MappedTarget<'m> {
    artifact: &'m ArtifactEnvelope,
    index: usize,
    map: &'m ObjectMap,
    target: &'m EffectiveObjectType,
}

fn check_one_map(
    mapped: &MappedTarget<'_>,
    rules: &[GoverningCoreRule],
    coded: &BTreeMap<String, Vec<Value>>,
    findings: &mut Vec<Diagnostic>,
    decided: &mut Decided,
) {
    let MappedTarget {
        artifact,
        index,
        map,
        target,
    } = *mapped;
    let pointer = format!("/payload/maps/{index}");
    let writer = format!("map:{}", map.id);
    let mut work = WORK_BUDGET;
    let state = map_state(map, target, coded, &mut work);
    for rule in rules {
        let Some(needed) = rule_single_hop_fields(rule) else {
            continue;
        };
        if !needed.iter().all(|field| state.slots.contains_key(field)) {
            continue;
        }
        let mut inputs: BTreeSet<String> = BTreeSet::new();
        for field in &needed {
            if let Some(Slot::Coded(expression)) = state.slots.get(field) {
                inputs.extend(input_fields(expression.program()).unwrap_or_default());
            }
        }
        if let Some(when) = map.when.as_ref().filter(|_| state.guard.is_some()) {
            inputs.extend(input_fields(when).unwrap_or_default());
        }
        let ordered: Vec<String> = inputs.into_iter().collect();
        let Some(assignments) = expand_assignments(&ordered, coded) else {
            decided.record(
                artifact.artifact_id.as_str(),
                &writer,
                &rule.id,
                Outcome::Undecided,
            );
            findings.push(map_unknown(
                artifact,
                &pointer,
                map,
                rule,
                &format!(
                    "its coded source valuations exceed the combination budget ({MAX_COMBINATIONS})"
                ),
            ));
            continue;
        };
        let outcome = match evaluate_map(map, &state, rule, &needed, &assignments, &mut work) {
            MapVerdict::Preserved => Outcome::Preserved,
            MapVerdict::Violated { state: post, input } => {
                findings.push(map_violation(
                    artifact, &pointer, map, target, rule, post, input,
                ));
                Outcome::Violated
            }
            MapVerdict::Unknown(detail) => {
                findings.push(map_unknown(artifact, &pointer, map, rule, &detail));
                Outcome::Undecided
            }
        };
        decided.record(artifact.artifact_id.as_str(), &writer, &rule.id, outcome);
    }
}

enum MapVerdict {
    Preserved,
    Violated {
        state: BTreeMap<String, String>,
        input: BTreeMap<String, String>,
    },
    Unknown(String),
}

fn evaluate_map(
    map: &ObjectMap,
    state: &MapState,
    rule: &GoverningCoreRule,
    needed: &BTreeSet<String>,
    assignments: &[BTreeMap<String, Value>],
    work: &mut u64,
) -> MapVerdict {
    let mut unknown: Option<String> = None;
    for assignment in assignments {
        let input = Value::object([("input", Value::Object(assignment.clone()))]);
        let Ok(guard) = guard_on(state, map.when.is_some(), &input, work) else {
            return MapVerdict::Unknown("its work budget ran out".to_owned());
        };
        if matches!(guard, Guard::Skips) {
            continue;
        }
        let mut post: BTreeMap<String, Value> = BTreeMap::new();
        let mut written = true;
        for field in needed {
            match state.slots.get(field) {
                Some(Slot::Fixed(value)) => {
                    post.insert(field.clone(), value.clone());
                }
                Some(Slot::Coded(expression)) => {
                    match super::eval::eval_value(expression, &input, work) {
                        Ok(value) => {
                            post.insert(field.clone(), value);
                        }
                        Err(EvalStop::Budget) => {
                            return MapVerdict::Unknown("its work budget ran out".to_owned());
                        }
                        Err(EvalStop::Other) => written = false,
                    }
                }
                None => written = false,
            }
        }
        if !written {
            continue;
        }
        match evaluate_core_rule(rule, &post, work) {
            Ok(true) => {}
            Ok(false) if matches!(guard, Guard::Writes) => {
                return MapVerdict::Violated {
                    state: post
                        .iter()
                        .map(|(k, v)| (k.clone(), expr_value_to_string(v)))
                        .collect(),
                    input: assignment
                        .iter()
                        .map(|(k, v)| (k.clone(), expr_value_to_string(v)))
                        .collect(),
                };
            }
            Ok(false) => {
                unknown.get_or_insert_with(|| {
                    "a coded record violates the law, but the map's guard cannot be decided for it"
                        .to_owned()
                });
            }
            Err(EvalStop::Budget) => {
                return MapVerdict::Unknown("its work budget ran out".to_owned());
            }
            Err(EvalStop::Other) => {
                unknown.get_or_insert_with(|| {
                    "the law cannot be evaluated over the mapped record".to_owned()
                });
            }
        }
    }
    unknown.map_or(MapVerdict::Preserved, MapVerdict::Unknown)
}

fn map_unknown(
    artifact: &ArtifactEnvelope,
    pointer: &str,
    map: &ObjectMap,
    rule: &GoverningCoreRule,
    detail: &str,
) -> Diagnostic {
    finding(
        codes::PRESERVATION_UNKNOWN,
        artifact,
        pointer,
        format!(
            "mapping {:?} map {:?} against protected law {:?} is unknown: {detail}",
            artifact.artifact_id, map.id, rule.id
        ),
        None,
    )
}

fn map_violation(
    artifact: &ArtifactEnvelope,
    pointer: &str,
    map: &ObjectMap,
    target: &EffectiveObjectType,
    rule: &GoverningCoreRule,
    state: BTreeMap<String, String>,
    input: BTreeMap<String, String>,
) -> Diagnostic {
    let writer = format!("map:{}", map.id);
    let trace = vec![format!(
        "mapping {} -> {writer} on {}",
        artifact.artifact_id,
        target.name.as_str()
    )];
    let detail = format!(
        "mapping {:?} map {:?} writes a record of {:?} violating protected law {:?}",
        artifact.artifact_id,
        map.id,
        target.name.as_str(),
        rule.id
    );
    finding(
        codes::PRESERVATION_VIOLATED,
        artifact,
        pointer,
        detail.clone(),
        Some(DiagnosticWitness::core_law_violation(
            Vec::new(),
            artifact.artifact_id.as_str(),
            writer,
            target.name.as_str(),
            rule.id.as_str(),
            state,
            input,
            trace,
            detail,
        )),
    )
}
