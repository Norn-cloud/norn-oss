use std::collections::{BTreeMap, BTreeSet};

use norn_ir::ArtifactEnvelope;
use norn_ir::v2::intent::Intent;
use serde_json::{Value, json};

use crate::entity_instance::EffectiveObjectType;
use crate::entity_scopes::ScopedViews;
use crate::grades::{Evidence, RowModelRef};
use crate::law_honesty::LawProofStatus;
use crate::obligations::evidence::EvidenceIdentity;
use crate::obligations::prove::ProofReport;
use crate::obligations::{ChallengeError, GENERATOR_PROFILE, exact_commitment};
use crate::receipt::ArtifactSetRef;
use crate::v2_ext::payload_json;

use super::{Assessment, Graph, Subject};

const LIMIT: usize = 4096;

pub(crate) fn record_proofs(
    artifacts: &[ArtifactEnvelope],
    base: &[ArtifactEnvelope],
    registry: &BTreeSet<norn_ir::PropertyTypeName>,
    report: &mut ProofReport,
) {
    let pool: Vec<_> = base
        .iter()
        .chain(artifacts)
        .map(|a| (a, payload_json(a)))
        .collect();
    let graph = Graph::build(&pool, base.len());
    let views = ScopedViews::new(artifacts, base, registry);
    let assessments = graph.assess(
        &graph.required(),
        true,
        &graph.resolved_types(&pool, &views),
    );
    let installed = base
        .iter()
        .map(|a| a.artifact_id.as_str())
        .collect::<BTreeSet<_>>();
    let completed = graph
        .subjects
        .values()
        .filter(|s| s.candidate && !s.laws.is_empty() && !installed.contains(s.artifact))
        .filter_map(|s| {
            assessments
                .get(s.name)?
                .local_proof()
                .map(|proof| (s, proof))
        });
    let relevant: BTreeSet<_> = completed
        .clone()
        .map(|(s, _)| s.artifact.to_owned())
        .collect();
    if relevant.is_empty() {
        return;
    }
    let Ok(pins) = ArtifactSetRef::of(artifacts, base) else {
        return;
    };
    let digests = crate::grades::exact_unique_artifact_digests(artifacts, &relevant);
    for (subject, proof) in completed {
        let Some(Some(digest)) = digests.get(subject.artifact) else {
            continue;
        };
        let Ok(models) = model_digests(subject, assessments.get(subject.name), &pins) else {
            continue;
        };
        for (law, model) in models {
            report.record_law_proof(
                subject.artifact,
                law,
                LawProofStatus::Structural,
                Some(digest.clone()),
            );
            report.upsert_evidence(Evidence {
                artifact_id: subject.artifact.to_owned(),
                member: law.to_owned(),
                proof,
                identity: EvidenceIdentity::Current,
                digest: digest.clone(),
                model: Some(RowModelRef::new(&pins, subject.artifact, law, proof, model)),
            });
        }
    }
}

fn model_digests<'a>(
    subject: &'a Subject<'_>,
    assessment: Option<&Assessment>,
    pins: &ArtifactSetRef,
) -> Result<BTreeMap<&'a str, String>, ChallengeError> {
    let Some(result) = assessment.filter(|a| a.local_proof().is_some()) else {
        return Ok(BTreeMap::new());
    };
    let bytes = norn_canonical::canonical_json_exact_of(&result.evidence)
        .map_err(|_err| ChallengeError::LossyInput)?;
    let mut digests = BTreeMap::new();
    for law in subject.laws.keys() {
        let digest = exact_commitment(
            b"norn.row-induction/1",
            &[
                GENERATOR_PROFILE.as_bytes(),
                pins.sha256.as_bytes(),
                subject.artifact.as_bytes(),
                law.as_bytes(),
                &bytes,
            ],
        )?;
        digests.insert(law.as_str(), digest);
    }
    Ok(digests)
}

fn inherited_evidence(
    subject: &Subject<'_>,
    assessment: Option<&Assessment>,
    pins: &ArtifactSetRef,
    conditional: &mut serde_json::Map<String, Value>,
) -> Result<serde_json::Map<String, Value>, ChallengeError> {
    let mut entries = serde_json::Map::new();
    if subject.inherited.is_empty() {
        return Ok(entries);
    }
    let bytes = assessment
        .filter(|a| a.local_proof().is_some())
        .map(|a| norn_canonical::canonical_json_exact_of(&a.evidence))
        .transpose()
        .map_err(|_err| ChallengeError::LossyInput)?;
    for (id, law) in &subject.inherited {
        let status = assessment.map_or("unknown", |a| a.law_status(id));
        let mut entry = json!({"owner":law.owner,"origin":law.origin,"artifactId":law.artifact_id,"status":status});
        if let Some(fields) = entry.as_object_mut() {
            if let Some(model) = &bytes {
                let declaration = norn_canonical::canonical_json_exact_of(&law.binding())
                    .map_err(|_err| ChallengeError::LossyInput)?;
                let digest = exact_commitment(
                    b"norn.inherited-law/1",
                    &[
                        GENERATOR_PROFILE.as_bytes(),
                        pins.sha256.as_bytes(),
                        subject.artifact.as_bytes(),
                        subject.name.as_bytes(),
                        id.as_bytes(),
                        &declaration,
                        model,
                    ],
                )?;
                fields.insert("modelDigest".to_owned(), Value::String(digest));
            } else if let Some(proposal) = conditional.remove(id) {
                fields.insert("preservation".to_owned(), proposal);
            }
        }
        entries.insert(id.clone(), entry);
    }
    Ok(entries)
}

impl Graph<'_> {
    pub(super) fn record(
        &self,
        item: &Intent,
        assessments: &BTreeMap<&str, Assessment>,
        views: &ScopedViews<'_>,
    ) -> Result<Value, String> {
        let schema = self.validate_links(item, views)?;
        let owner = item.goal().and_then(|goal| self.scope_owner(goal));
        let mut record = match item {
            Intent::Goal {
                id,
                name,
                scope_owner,
                priority_tier,
                parent,
            } => {
                json!({
                    "objectType":item.object_type(), "values":{
                        "id":id, "name":name, "priority_tier":priority_tier,
                        "scope_owner":scope_owner, "status":"proposed"
                    },
                    "links":{"parent":parent},
                    "status":"missing_constraint_or_objective"
                })
            }
            Intent::Constraint {
                id,
                goal,
                name,
                priority_tier,
                law,
                rationale,
                ..
            } => {
                let subject = self
                    .constraint_target(item)
                    .ok_or("missing constraint target")?;
                let mut constraint = json!({
                    "objectType":item.object_type(), "values":{
                        "id":id, "name":name, "priority_tier":priority_tier, "predicate_expr":law,
                        "scope_owner":owner, "source_artifact_id":subject.artifact,
                        "non_compensatory":true, "rationale":rationale,
                        "lower_bound":null,"upper_bound":null,"unit_code":null,"metric_expr":null
                    },
                    "links":{"goal":goal}, "law":law, "on":subject.name,
                    "status":assessments.get(subject.name).map_or("unknown",|a|a.law_status(law))
                });
                if let Some(origin) = subject.inherited.get(law)
                    && let Some(fields) = constraint.as_object_mut()
                {
                    fields.insert("inheritedFrom".to_owned(), json!(origin.artifact_id));
                }
                constraint
            }
            Intent::Objective {
                id,
                name,
                goal,
                priority_tier,
                view,
                column,
                unit_code,
                direction,
                target_value,
                lower_bound,
                upper_bound,
            } => {
                let metric = self
                    .views
                    .get(view.as_str())
                    .and_then(Option::as_ref)
                    .map(|measure| measure.raw);
                json!({
                    "objectType":item.object_type(), "values":{
                        "id":id, "name":name, "priority_tier":priority_tier, "scope_owner":owner,
                        "metric_expr":format!("{view}.{column}"), "direction":direction, "unit_code":unit_code,
                        "target_value":target_value, "lower_bound":lower_bound,"upper_bound":upper_bound,
                        "weight":null, "epsilon_tolerance":null
                    },
                    "links":{"goal":goal}, "view":view, "column":column,
                    "on":metric.and_then(|v|v.get("from")), "groupBy":metric.and_then(|v|v.get("groupBy")),
                    "status":"unmeasured"
                })
            }
        };
        self.check_fields(item, &schema, &mut record)?;
        Ok(record)
    }

    fn check_fields(
        &self,
        item: &Intent,
        schema: &EffectiveObjectType,
        record: &mut Value,
    ) -> Result<(), String> {
        let values = record
            .get("values")
            .and_then(Value::as_object)
            .ok_or("missing intent fields")?;
        for (key, value) in values {
            let field = schema
                .property(key)
                .ok_or_else(|| format!("{} requires field {key}", item.object_type()))?;
            if !(field.nullable && value.is_null()) && field.check_value(value).is_err() {
                return Err(format!(
                    "invalid {}.{key} for the installed ontology",
                    item.object_type()
                ));
            }
        }
        if schema
            .properties
            .iter()
            .any(|field| !field.nullable && !values.contains_key(field.id.as_str()))
        {
            return Err(format!("missing required field of {}", item.object_type()));
        }
        let checked = self.catalog.evaluate(item.object_type(), values)?;
        if let Some(fields) = record.as_object_mut() {
            fields.insert("checkedOntologyLaws".to_owned(), json!(checked));
        }
        Ok(())
    }
}

#[derive(Default)]
struct Coverage {
    complete: usize,
    without_laws: usize,
    checked: usize,
    exhaustive: usize,
    conditional: usize,
}

impl Coverage {
    fn include(
        &mut self,
        subject: &Subject<'_>,
        assessment: Option<&Assessment>,
        preservation: &serde_json::Map<String, Value>,
    ) {
        let count = subject.laws.len().saturating_add(subject.inherited.len());
        if count == 0 {
            self.without_laws = self.without_laws.saturating_add(1);
            return;
        }
        let proved = assessment.and_then(Assessment::local_proof);
        match proved {
            Some(LawProofStatus::CheckedProof) => {
                self.checked = self.checked.saturating_add(count);
            }
            Some(LawProofStatus::ExhaustiveFinite) => {
                self.exhaustive = self.exhaustive.saturating_add(count);
            }
            _ => {
                let preserved = preservation
                    .values()
                    .filter(|item| {
                        item.get("status").and_then(Value::as_str) == Some("checked-implication")
                            && item.get("digest").is_some_and(Value::is_string)
                    })
                    .count();
                self.conditional = self.conditional.saturating_add(preserved);
                return;
            }
        }
        self.complete = self.complete.saturating_add(1);
    }
}

#[derive(Default)]
struct Statements {
    coverage: Coverage,
    writers: Vec<Value>,
    laws: Vec<Value>,
    boundaries: Vec<String>,
    goals: Vec<Value>,
    objects: Vec<Value>,
}

impl Statements {
    fn coverage(&self) -> Value {
        let c = &self.coverage;
        let total = self.laws.len();
        json!({
            "records":{
                "total":self.objects.len(), "complete":c.complete, "withoutLaws":c.without_laws
            },
            "applications":{
                "total":total, "checkedProof":c.checked, "exhaustiveFinite":c.exhaustive,
                "unproved":total.saturating_sub(c.checked).saturating_sub(c.exhaustive),
                "conditionalPreservation":c.conditional
            }
        })
    }

    fn add_obligations(
        &mut self,
        subject: &Subject<'_>,
        assessment: Option<&Assessment>,
    ) -> Result<(), ChallengeError> {
        let start = self.writers.len();
        for (action, writer) in &subject.writers {
            self.writers.push(json!({
                "identity":{"kind":"artifact","artifactId":writer.artifact}, "action":action,
                "objectType":subject.name, "creates":writer.creates, "updates":writer.updates
            }));
        }
        let first = self.boundaries.len();
        self.boundaries.extend(subject.boundaries.iter().cloned());
        let status = assessment.map_or("no_row_law", |a| a.status);
        if subject.laws.is_empty() && subject.inherited.is_empty() {
            if self.goals.len().saturating_add(subject.boundaries.len()) > LIMIT {
                return Err(ChallengeError::Limit);
            }
            for boundary in first..self.boundaries.len() {
                self.goals
                    .push(json!({"statement":{"objectType":subject.name},
                    "goal":{"kind":"open_boundary","boundary":boundary},"assessment":"unknown"}));
            }
        }
        for (law, _) in subject.effective_laws() {
            let count = subject.writers.values().fold(
                subject.boundaries.len().saturating_add(1),
                |n, writer| {
                    n.saturating_add(usize::from(writer.creates))
                        .saturating_add(usize::from(writer.updates))
                },
            );
            if self.goals.len().saturating_add(count) > LIMIT {
                return Err(ChallengeError::Limit);
            }
            let index = self.laws.len();
            let mut statement =
                json!({"artifactId":subject.artifact, "lawId":law, "objectType":subject.name});
            if let Some(inherited) = subject.inherited.get(law)
                && let Some(fields) = statement.as_object_mut()
            {
                fields.insert("inheritedFrom".to_owned(), json!(inherited.artifact_id));
            }
            self.laws.push(statement);
            let non_vacuity = match status {
                super::EXHAUSTIVE => status,
                super::CHECKED => "witnessed",
                _ => "unknown",
            };
            self.goals
                .push(json!({"law":index,"goal":{"kind":"non_vacuity"},"assessment":non_vacuity}));
            for (writer, (action, decl)) in subject.writers.iter().enumerate() {
                let outcome = assessment.map_or("unknown", |a| {
                    if a.local_proof().is_some()
                        || a.evidence
                            .pointer("/witness/action")
                            .and_then(Value::as_str)
                            == Some(*action)
                    {
                        a.law_status(law)
                    } else {
                        "unknown"
                    }
                });
                for (applies, kind) in [
                    (decl.creates, "initialization"),
                    (decl.updates, "preservation"),
                ] {
                    if applies {
                        self.goals.push(json!({"law":index,"goal":{"kind":kind,"writer":start.saturating_add(writer)},"assessment":outcome}));
                    }
                }
            }
            for boundary in first..self.boundaries.len() {
                self.goals.push(json!({"law":index,"goal":{"kind":"open_boundary","boundary":boundary},"assessment":"unknown"}));
            }
        }
        Ok(())
    }

    fn add(
        &mut self,
        subject: &Subject<'_>,
        assessment: Option<&Assessment>,
        linked: &BTreeSet<(&str, &str)>,
        pins: &ArtifactSetRef,
        shapes: &super::finite::preservation::Shapes<'_>,
        fuel: &mut norn_core::TurnFuel,
    ) -> Result<(), ChallengeError> {
        self.add_obligations(subject, assessment)?;
        let status = assessment.map_or("no_row_law", |a| a.status);
        let unlinked = subject
            .effective_laws()
            .map(|(law, _)| law)
            .filter(|law| !linked.contains(&(subject.name, law.as_str())))
            .collect::<Vec<_>>();
        let mut preservation = if status == "unknown" {
            super::finite::preservation::assess(subject, pins, shapes, fuel)
        } else {
            serde_json::Map::new()
        };
        self.coverage.include(subject, assessment, &preservation);
        let inherited = inherited_evidence(subject, assessment, pins, &mut preservation)?;
        let mut object = json!({
            "inheritedLaws":inherited,
            "objectType":subject.name, "artifactId":subject.artifact, "status":status,
            "laws":subject.laws.keys().collect::<Vec<_>>(), "unlinkedLaws":unlinked,
            "writers":subject.writers.keys().collect::<Vec<_>>(), "readPins":subject.reads,
            "boundaries":subject.boundaries, "analysis":assessment.map(|a|&a.evidence),
            "modelDigests":model_digests(subject, assessment, pins)?,
        });
        if status == "unknown"
            && let Some(fields) = object.as_object_mut()
        {
            fields.insert("preservation".to_owned(), Value::Object(preservation));
        }
        self.objects.push(object);
        Ok(())
    }
}

pub(crate) fn challenge(
    artifacts: &[ArtifactEnvelope],
    base: &[ArtifactEnvelope],
    registry: &BTreeSet<norn_ir::PropertyTypeName>,
) -> Result<Value, ChallengeError> {
    let pool: Vec<_> = base
        .iter()
        .chain(artifacts)
        .map(|a| (a, payload_json(a)))
        .collect();
    let graph = Graph::build(&pool, base.len());
    let required = graph.required();
    let views = ScopedViews::new(artifacts, base, registry);
    let named = graph.resolved_types(&pool, &views);
    let assessments = graph.assess(&required, true, &named);
    let mut linked = BTreeSet::new();
    let mut goals = BTreeSet::new();
    let mut records: Vec<_> = graph
        .declarations
        .values()
        .map(|decl| {
            let item = &decl.intent;
            match graph.record(item, &assessments, &views) {
                Ok(record) => {
                    match item {
                        Intent::Constraint { law, goal, .. } => {
                            if let Some(target) = graph.constraint_target(item) {
                                linked.insert((target.name, law.as_str()));
                            }
                            goals.insert(goal.as_str());
                        }
                        Intent::Objective { goal, .. } => {
                            goals.insert(goal.as_str());
                        }
                        Intent::Goal { .. } => {}
                    }
                    record
                }
                Err(reason) => json!({"declaration":item,"status":"unresolved","reason":reason}),
            }
        })
        .collect();
    for (record, decl) in records.iter_mut().zip(graph.declarations.values()) {
        if let Intent::Goal { id, .. } = &decl.intent
            && goals.contains(id.as_str())
            && let Some(status) = record.get_mut("status")
            && status == "missing_constraint_or_objective"
        {
            *status = json!("linked");
        }
    }
    let pins = ArtifactSetRef::of(artifacts, base).map_err(|_err| ChallengeError::LossyInput)?;
    let mut statements = Statements::default();
    let shapes = super::finite::preservation::shapes(graph.subjects.values(), &named);
    let mut fuel = norn_core::TurnFuel::new(super::PROJECT_FUEL);
    for subject in graph.subjects.values() {
        if subject.candidate
            || required.contains(subject.name)
            || assessments.contains_key(subject.name)
        {
            statements.add(
                subject,
                assessments.get(subject.name),
                &linked,
                &pins,
                &shapes,
                &mut fuel,
            )?;
        }
    }
    let issues: Vec<_> = graph
        .invalid
        .iter()
        .map(|issue| {
            json!({
                "artifactId":issue.owner,"pointer":issue.pointer,"reason":issue.reason
            })
        })
        .collect();
    Ok(json!({
        "generatorProfile":GENERATOR_PROFILE,
        "lawStatements":statements.laws, "writerStatements":statements.writers,
        "openBoundaries":statements.boundaries, "obligations":statements.goals,
        "intent":{
            "format":"norn/intent@1", "artifactSetSha256":pins.sha256,
            "inheritanceFormat":"norn/inherited-laws@1",
            "scope":"declared_v2_row_writes_before_commit", "records":records, "issues":issues,
            "coverage":statements.coverage(),
            "objects":statements.objects, "standalone":graph.catalog.inventory(&graph)
        }
    }))
}
