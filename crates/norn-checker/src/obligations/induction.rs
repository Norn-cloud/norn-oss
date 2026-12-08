//! Small, source-bound induction statements, not a general solver or install gate.
use std::collections::{BTreeMap, BTreeSet};

use norn_datalog::graph::Budget;
use norn_expr::expression_reads;
use norn_ir::{
    ActionEffectProgram, ActionRoot, ArtifactEnvelope, ArtifactKind, LawIR, LawModality,
    LawResponse, PropertyTypeName, Transition, mapping::MappingDocument,
};
use serde_json::{Value, json};

use super::ChallengeError;
use crate::lifecycle_writes::{FactSchema, fact_decisions};
use crate::{EffectiveCatalog, EffectiveObjectType, verification::LawWriter};

/// The extracted, proved frame decision for preservation goals.
pub(super) mod frame;

pub(super) struct Induction {
    pub(super) laws: Vec<Value>,
    pub(super) writers: Vec<Value>,
    pub(super) goals: Vec<Value>,
}

pub(super) fn rules() -> Value {
    json!({
        "profile":"norn.induction-statements/2",
        "law_at":{
            "always":"(scope(law,s) and condition(law,s)) implies response(law,s)",
            "never":"(scope(law,s) and condition(law,s)) implies not response(law,s)",
            "absentCondition":"true",
            "otherModalities":"unknown"
        },
        "initialization":{
            "quantifier":"forall post",
            "premise":"admitted_initial(law.subject,post,closure)",
            "conclusion":"law_at(law,post)"
        },
        "preservation":{
            "quantifier":"forall pre,post",
            "premise":"admitted_state(pre,closure) and admitted_state(post,closure) and law_at(law,pre) and writer_relation(writer,pre,post)",
            "conclusion":"law_at(law,post)"
        },
        "transition_only":{
            "pre":"pre[writer.property] in transition.from",
            "guards":"all transition.guards evaluated with self=pre",
            "post":"post[writer.property] = transition.to",
            "frame":"same object identity and concrete type; every other stored property equal; no other effects",
            "binding":"transition is the complete effective Transition at transitionDigest; state domains and initial states are bound by closure"
        },
        "non_vacuity":{
            "quantifier":"exists reachable state",
            "conclusion":"scope(law,state) and condition(law,state)",
            "evidence":"requires an admitted initialization and reachable witness; never universal proof"
        },
        "law_semantics":{"requirement":"qualified interpretation of the complete approved LawIR under semantics and assumptions","assessment":"unknown"},
        "open_boundary":{"requirement":"preservation for the referenced runtime entrance under the same closure","assessment":"unknown"},
        "unknown":{"relation":"uninterpreted; no discharge rule","assessment":"unknown"},
        "authority":"transition_frame discharges only the conditional preservation statement; no whole-law proof or activation authority"
    })
}

#[derive(Clone, Copy)]
enum WriterScope {
    All,
    SubjectRelevant,
}

#[derive(Clone, Copy)]
enum LifecycleScope<'a> {
    None,
    All,
    Only(&'a BTreeSet<String>),
}

pub(super) fn build(
    pool: &[ArtifactEnvelope],
    approved: &BTreeMap<String, String>,
    writers: &BTreeSet<LawWriter>,
    boundaries: &BTreeSet<String>,
    registry: &BTreeSet<PropertyTypeName>,
) -> Result<Induction, ChallengeError> {
    build_with_options(
        pool,
        approved,
        writers,
        boundaries,
        registry,
        WriterScope::All,
        LifecycleScope::All,
    )
}

pub(super) fn build_law_goals_only(
    pool: &[ArtifactEnvelope],
    approved: &BTreeMap<String, String>,
    writers: &BTreeSet<LawWriter>,
    boundaries: &BTreeSet<String>,
    registry: &BTreeSet<PropertyTypeName>,
) -> Result<Induction, ChallengeError> {
    build_with_options(
        pool,
        approved,
        writers,
        boundaries,
        registry,
        WriterScope::All,
        LifecycleScope::None,
    )
}

pub(super) fn build_summary(
    pool: &[ArtifactEnvelope],
    approved: &BTreeMap<String, String>,
    writers: &BTreeSet<LawWriter>,
    boundaries: &BTreeSet<String>,
    registry: &BTreeSet<PropertyTypeName>,
    candidate_types: &BTreeSet<String>,
) -> Result<Induction, ChallengeError> {
    build_with_options(
        pool,
        approved,
        writers,
        boundaries,
        registry,
        WriterScope::SubjectRelevant,
        LifecycleScope::Only(candidate_types),
    )
}

fn build_with_options(
    pool: &[ArtifactEnvelope],
    approved: &BTreeMap<String, String>,
    writers: &BTreeSet<LawWriter>,
    boundaries: &BTreeSet<String>,
    registry: &BTreeSet<PropertyTypeName>,
    writer_scope: WriterScope,
    lifecycle_scope: LifecycleScope<'_>,
) -> Result<Induction, ChallengeError> {
    let catalog = EffectiveCatalog::from_artifacts_with_registry(pool, registry);
    let mut result = Induction {
        laws: Vec::new(),
        writers: Vec::new(),
        goals: Vec::new(),
    };
    let mut relation_bytes = 0_usize;
    for writer in writers {
        result
            .writers
            .push(writer_statement(writer, &catalog, &mut relation_bytes)?);
    }
    let by_id: BTreeMap<_, _> = pool.iter().map(|a| (a.artifact_id.as_str(), a)).collect();
    for (law_index, (id, identity)) in approved.iter().enumerate() {
        let artifact = by_id.get(id.as_str()).ok_or(ChallengeError::Closure)?;
        let law: LawIR = serde_json::from_value(
            serde_json::to_value(artifact.payload.to_json_value())
                .map_err(|_error| ChallengeError::Closure)?,
        )
        .map_err(|_error| ChallengeError::Closure)?;
        result.laws.push(json!({"artifactId":id,"sha256":identity}));
        for kind in ["initialization", "non_vacuity", "law_semantics"] {
            result
                .goals
                .push(json!({"law":law_index,"goal":{"kind":kind},
                "statement":{"rule":kind,"law":law_index},"assessment":"unknown"}));
        }
        if let LawResponse::TranslationPreserves { observation, .. } = &law.response {
            result.goals.push(json!({"law":law_index,
                "goal":{"kind":"translation_preserves","observation":observation.id},
                "statement":{"rule":"translation_preserves","law":law_index,
                    "premise":"valid(subject,source) and condition(law,source)",
                    "conclusion":"valid(target,f(source)) and observe(target,f(source)) = observe(subject,source)",
                    "nonVacuity":"premise is satisfiable"},
                "assessment":"unknown"}));
        }
        let reads: Option<Vec<String>> =
            frame_reads(&law, &catalog).map(|fields| fields.into_iter().collect());
        let relevant_types = match writer_scope {
            WriterScope::All => None,
            WriterScope::SubjectRelevant => Some(relevant_types_for_law(&law, &catalog)),
        };
        for (writer_index, writer) in writers.iter().enumerate() {
            if let Some(types) = &relevant_types
                && !writer_relevant_to_types(writer, types, &by_id, &catalog)
            {
                continue;
            }
            let assessment = if transition_frame(&law, reads.as_deref(), writer) {
                "transition_frame"
            } else {
                "unknown"
            };
            result.goals.push(
                json!({"law":law_index,"goal":{"kind":"preservation","writer":writer_index},
                "statement":{"rule":"preservation","law":law_index,"writer":writer_index},
                "assessment":assessment}),
            );
            if result.goals.len() > 8_192 {
                return Err(ChallengeError::Limit);
            }
        }
        for (boundary_index, _) in boundaries.iter().enumerate() {
            result.goals.push(json!({"law":law_index,"goal":{"kind":"open_boundary","boundary":boundary_index},
                "statement":{"rule":"open_boundary","law":law_index,"boundary":boundary_index},"assessment":"unknown"}));
            if result.goals.len() > 8_192 {
                return Err(ChallengeError::Limit);
            }
        }
    }
    match lifecycle_scope {
        LifecycleScope::None => {}
        LifecycleScope::All => super::lifecycle::append(&catalog, pool, &mut result.goals)?,
        LifecycleScope::Only(types) => {
            super::lifecycle::append_filtered(&catalog, pool, &mut result.goals, Some(types))?;
        }
    }
    Ok(result)
}

fn object_matches_seed_types(object: &EffectiveObjectType, seeds: &BTreeSet<String>) -> bool {
    object
        .lineage
        .iter()
        .any(|ancestor| seeds.contains(ancestor.as_str()))
        || object
            .interfaces
            .iter()
            .any(|iface| seeds.contains(iface.as_str()))
}

fn relevant_types_for_law(law: &LawIR, catalog: &EffectiveCatalog) -> BTreeSet<String> {
    let mut seeds: BTreeSet<String> = law.scope.object_types.iter().cloned().collect();
    seeds.insert(law.subject.clone());
    let mut relevant = seeds.clone();
    for name in catalog.object_type_names() {
        let Some(Ok(object)) = catalog.object_type_named(name) else {
            continue;
        };
        if object_matches_seed_types(object, &seeds) {
            relevant.insert(name.to_owned());
        }
    }
    relevant
}

fn writer_relevant_to_types(
    writer: &LawWriter,
    relevant_types: &BTreeSet<String>,
    by_id: &BTreeMap<&str, &ArtifactEnvelope>,
    catalog: &EffectiveCatalog,
) -> bool {
    match writer {
        LawWriter::Transition { object_type, .. } => relevant_types.contains(object_type.as_str()),
        LawWriter::Artifact { artifact_id } => {
            let Some(artifact) = by_id.get(artifact_id.as_str()).copied() else {
                return true;
            };
            artifact_writer_touches_types(artifact, relevant_types, catalog)
        }
    }
}

fn artifact_writer_touches_types(
    artifact: &ArtifactEnvelope,
    relevant_types: &BTreeSet<String>,
    catalog: &EffectiveCatalog,
) -> bool {
    let Ok(payload) = serde_json::to_value(artifact.payload.to_json_value()) else {
        return true;
    };
    match artifact.kind() {
        ArtifactKind::Action => action_touches_types(&payload, relevant_types),
        ArtifactKind::Mapping => mapping_touches_types(&payload, relevant_types, catalog),
        ArtifactKind::Rule => rule_touches_types(artifact, relevant_types),
        ArtifactKind::Connector
        | ArtifactKind::Entity
        | ArtifactKind::Relation
        | ArtifactKind::Widget
        | ArtifactKind::Customization
        | ArtifactKind::Setting
        | ArtifactKind::BusinessPack
        | ArtifactKind::Policy
        | ArtifactKind::Derived
        | ArtifactKind::SourceSchema
        | ArtifactKind::Law
        | ArtifactKind::DefinedConcept
        | ArtifactKind::Labels
        | ArtifactKind::Model => true,
    }
}

fn action_touches_types(payload: &Value, relevant_types: &BTreeSet<String>) -> bool {
    let Ok(action) = serde_json::from_value::<ActionRoot>(payload.clone()) else {
        return true;
    };
    let mut written: BTreeSet<&str> = action
        .writes
        .iter()
        .map(|write| write.entity_kind.as_str())
        .collect();
    if let Some(program) = &action.effect_program {
        match program {
            ActionEffectProgram::UpsertInputObject { object_kind, .. }
            | ActionEffectProgram::FireTransition { object_kind, .. }
            | ActionEffectProgram::MutateParentWithRows { object_kind, .. } => {
                written.insert(object_kind.as_str());
            }
        }
    }
    if written.is_empty() {
        return true;
    }
    written.iter().any(|ty| relevant_types.contains(*ty))
}

fn mapping_touches_types(
    payload: &Value,
    relevant_types: &BTreeSet<String>,
    catalog: &EffectiveCatalog,
) -> bool {
    let Ok(doc) = serde_json::from_value::<MappingDocument>(payload.clone()) else {
        return true;
    };
    match doc {
        MappingDocument::LawInterpretation(_) => false,
        MappingDocument::SourceRecord(ir) => {
            let mut written: BTreeSet<&str> = BTreeSet::new();
            for map in &ir.maps {
                if let Some(Ok(object)) = catalog.object_type(&map.target.entity) {
                    written.insert(object.name.as_str());
                } else {
                    return true;
                }
            }
            if !ir.entitlements.is_empty() {
                written.insert("core.Entitlement");
            }
            written.iter().any(|ty| relevant_types.contains(*ty))
        }
    }
}

fn types_hit_relevant<'a>(
    types: impl IntoIterator<Item = &'a str>,
    relevant_types: &BTreeSet<String>,
) -> bool {
    types.into_iter().any(|ty| relevant_types.contains(ty))
}

fn rule_touches_types(artifact: &ArtifactEnvelope, relevant_types: &BTreeSet<String>) -> bool {
    for (_, output) in fact_decisions(std::iter::once(artifact)) {
        let Some(schema) = FactSchema::of(&output) else {
            return true;
        };
        let Some(types) = schema.values("objectType") else {
            return true;
        };
        if types_hit_relevant(types, relevant_types) {
            return true;
        }
    }
    false
}

fn effective_transition<'a>(
    writer: &LawWriter,
    catalog: &'a EffectiveCatalog,
) -> Result<Option<&'a Transition>, ChallengeError> {
    let LawWriter::Transition {
        object_type,
        property,
        transition,
    } = writer
    else {
        return Ok(None);
    };
    let object = catalog
        .object_type_named(object_type)
        .and_then(Result::ok)
        .ok_or(ChallengeError::Closure)?;
    let lifecycle = object.lifecycle(property).ok_or(ChallengeError::Closure)?;
    lifecycle
        .lifecycle
        .transitions
        .iter()
        .find(|t| t.id.as_str() == transition)
        .map(Some)
        .ok_or(ChallengeError::Closure)
}

fn writer_statement(
    writer: &LawWriter,
    catalog: &EffectiveCatalog,
    relation_bytes: &mut usize,
) -> Result<Value, ChallengeError> {
    let Some(transition) = effective_transition(writer, catalog)? else {
        return Ok(json!({"identity":writer.to_json(),"relation":{"rule":"unknown"}}));
    };
    let text_bytes = transition
        .from
        .iter()
        .map(String::len)
        .chain(transition.guards.iter().map(|guard| guard.as_str().len()))
        .fold(
            transition
                .to
                .len()
                .saturating_add(transition.id.as_str().len())
                .saturating_add(transition.description.as_ref().map_or(0, String::len)),
            usize::saturating_add,
        );
    *relation_bytes =
        relation_bytes.saturating_add(text_bytes.saturating_mul(6).saturating_add(512));
    if *relation_bytes > 8_388_608 {
        return Err(ChallengeError::Limit);
    }
    let bytes = norn_canonical::serialize_json_verbatim(transition)
        .map_err(|_error| ChallengeError::Closure)?;
    norn_canonical::parse_json_verbatim(&bytes).map_err(|_error| ChallengeError::Closure)?;
    let digest = super::exact_commitment(b"effective-transition", &[&bytes])?;
    Ok(
        json!({"identity":writer.to_json(),"relation":{"rule":"transition_only",
        "transitionDigest":digest}}),
    )
}

pub(super) fn frame_reads(law: &LawIR, catalog: &EffectiveCatalog) -> Option<BTreeSet<String>> {
    if !matches!(law.modality, LawModality::Always {} | LawModality::Never {})
        || law.timing.is_some()
        || !law.exceptions.is_empty()
        || !law.scope.lifecycle_states.is_empty()
        || !law.scope.commitments.is_empty()
        || law.scope.object_types.len() != 1
        || law.scope.object_types.first()? != &law.subject
    {
        return None;
    }
    let LawResponse::Predicate { expression } = &law.response else {
        return None;
    };
    let object = catalog.object_type_named(&law.subject)?.ok()?;
    if object.unsupported().is_some() {
        return None;
    }
    let mut fields = independent_reads(expression.as_str(), object)?;
    if let Some(condition) = &law.condition {
        fields.extend(independent_reads(condition.as_str(), object)?);
    }
    Some(fields)
}

fn independent_reads(expression: &str, object: &EffectiveObjectType) -> Option<BTreeSet<String>> {
    let reads = expression_reads(expression, "self").ok()?;
    let actor = expression_reads(expression, "actor").ok()?;
    if reads.whole_root
        || actor.whole_root
        || !actor.fields.is_empty()
        || reads.fields.iter().any(|field| {
            object
                .property(field)
                .is_none_or(|property| property.is_computed() || property.unsupported().is_some())
        })
    {
        return None;
    }
    Some(reads.fields)
}

fn transition_frame(law: &LawIR, reads: Option<&[String]>, writer: &LawWriter) -> bool {
    let LawWriter::Transition {
        object_type,
        property,
        ..
    } = writer
    else {
        return false;
    };
    frame::discharges(&law.subject, object_type, property, reads)
}

/// Explain which portable challenge resource budget was exceeded without
/// weakening or bypassing any protected cap.
#[must_use]
pub fn describe_challenge_limit(
    artifacts: &[ArtifactEnvelope],
    base: &[ArtifactEnvelope],
    registry: &BTreeSet<PropertyTypeName>,
) -> String {
    let pool: Vec<_> = base.iter().chain(artifacts).cloned().collect();
    let law_count = pool
        .iter()
        .filter(|artifact| artifact.kind() == ArtifactKind::Law)
        .count();
    let closure = pool
        .iter()
        .find(|artifact| artifact.kind() == ArtifactKind::Law)
        .and_then(|law| {
            crate::verification::conservative_closure(
                law,
                &pool,
                registry,
                Budget {
                    max_nodes: 16_384,
                    max_edges: 131_072,
                    max_steps: 1_048_576,
                },
            )
            .ok()
        });
    let writers = closure.as_ref().map_or(0, |c| c.writers.len());
    let boundaries = closure.as_ref().map_or(0, |c| c.open_boundaries.len());
    let per_law = writers.saturating_add(boundaries).saturating_add(3);
    let estimated_goals = law_count.saturating_mul(per_law);
    if estimated_goals > 8_192 {
        return format!(
            "protected challenge resource limit exceeded: {law_count} laws * ({writers} writers + {boundaries} open boundaries + 3) = {estimated_goals} estimated goals exceeds the 8192-goal portable challenge budget (check per-pack or narrow the candidate layer)"
        );
    }
    format!(
        "protected challenge resource limit exceeded: portable challenge byte budget (8388608 bytes) exceeded for {law_count} laws, {writers} writers, and {boundaries} open boundaries (check per-pack or narrow the candidate layer)"
    )
}
