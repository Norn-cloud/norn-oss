use std::collections::BTreeSet;

use norn_authoring::{
    AuthoringProgram, CompilerLimits, ProfileChecker, QuestionsCompileOutcome,
    RetainedDefinitionDoc, compile_questions_program,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json, value::RawValue};

use super::{AuthoringFailure, BoundedJsonArray, InvocationBudget};

/// Replay the original emission order so cache hits check the caller's duplicate IDs and budget.
#[derive(Serialize, Deserialize)]
pub(super) enum Emission {
    Artifact {
        source_path: String,
        artifact_id: Option<String>,
        canonical_json: Box<RawValue>,
    },
    Retained(String, RetainedDefinitionDoc),
}

impl Emission {
    pub(super) fn apply(&self, sink: &mut ArtifactSink<'_>) -> Result<(), AuthoringFailure> {
        match self {
            Self::Artifact {
                source_path,
                artifact_id,
                canonical_json,
            } => {
                check_unique_artifact_id(artifact_id.as_deref(), source_path, sink.seen_ids)?;
                sink.out
                    .push_raw_json(
                        "typescript compile output",
                        canonical_json.get(),
                        sink.budget,
                    )
                    .map_err(AuthoringFailure::Io)
            }
            Self::Retained(path, doc) => retain_question(path, doc, sink),
        }
    }
}

pub(super) struct ArtifactSink<'a> {
    pub(super) seen_ids: &'a mut BTreeSet<String>,
    pub(super) out: &'a mut BoundedJsonArray,
    pub(super) budget: &'a mut InvocationBudget,
    pub(super) emissions: Option<Vec<Emission>>,
}

fn check_unique_artifact_id(
    artifact_id: Option<&str>,
    source_path: &str,
    seen_ids: &mut BTreeSet<String>,
) -> Result<(), AuthoringFailure> {
    if let Some(id) = artifact_id
        && !seen_ids.insert(id.to_owned())
    {
        let refused = json!({
            "ok": false,
            "diagnostics": [{
                "code": "NORN-FLOW-LITERAL",
                "message": format!("duplicate artifactId `{id}` declared in `{source_path}`"),
                "file": source_path,
            }],
        })
        .to_string();
        return Err(AuthoringFailure::Diagnostics(refused));
    }
    Ok(())
}

pub(super) fn emit_artifact(
    artifact: &Value,
    source_path: &str,
    sink: &mut ArtifactSink<'_>,
) -> Result<(), AuthoringFailure> {
    let artifact_id = artifact.get("artifactId").and_then(Value::as_str);
    check_unique_artifact_id(artifact_id, source_path, sink.seen_ids)?;
    let capture = sink.emissions.is_some();
    let canonical = sink
        .out
        .push_value_capturing("typescript compile output", artifact, sink.budget, capture)
        .map_err(AuthoringFailure::Io)?;
    if let (Some(emissions), Some(canonical_json)) = (&mut sink.emissions, canonical) {
        emissions.push(Emission::Artifact {
            source_path: source_path.to_owned(),
            artifact_id: artifact_id.map(str::to_owned),
            canonical_json,
        });
    }
    Ok(())
}

pub(super) fn retain_question(
    source_path: &str,
    doc: &RetainedDefinitionDoc,
    sink: &mut ArtifactSink<'_>,
) -> Result<(), AuthoringFailure> {
    if doc.kind == "question" && sink.budget.questions.is_some() {
        let bytes = norn_ir::canonical::canonical_json_of(doc)
            .map_err(|error| AuthoringFailure::Io(error.to_string()))?;
        sink.budget
            .charge_output_bytes(source_path, bytes.len())
            .map_err(AuthoringFailure::Io)?;
        if let Some(list) = &mut sink.budget.questions {
            if let Some(existing) = list.iter_mut().find(|q| q.id == doc.id) {
                *existing = doc.clone();
            } else {
                list.push(doc.clone());
            }
        }
    }
    Ok(())
}

fn set_contains_id(set: &BTreeSet<String>, id: &str) -> bool {
    set.contains(id)
}

/// Retain projection-owned questions plus any standalone `Norn.question`
/// declarations in `vpath`, returning whether at least one question was kept.
pub(super) fn collect_retained_questions(
    checker: &ProfileChecker,
    program: &AuthoringProgram,
    vpath: &str,
    source_path: &str,
    retained: Vec<RetainedDefinitionDoc>,
    check_standalone: bool,
    sink: &mut ArtifactSink<'_>,
) -> Result<bool, AuthoringFailure> {
    let mut has_retained = !retained.is_empty();
    let mut already_retained = BTreeSet::new();
    for doc in retained {
        already_retained.insert(doc.id.clone());
        retain_question(source_path, &doc, sink)?;
        if let Some(emissions) = &mut sink.emissions {
            emissions.push(Emission::Retained(source_path.to_owned(), doc));
        }
    }
    if !check_standalone {
        return Ok(has_retained);
    }
    let outcome =
        compile_questions_program(checker, program, vpath, CompilerLimits::default(), true)
            .map_err(|err| AuthoringFailure::Io(err.to_string()))?;
    let QuestionsCompileOutcome::Ok { questions } = outcome else {
        return Ok(has_retained);
    };
    for payload in questions {
        let Some(name) = payload.get("name").and_then(Value::as_str) else {
            continue;
        };
        if set_contains_id(&already_retained, name) {
            continue;
        }
        let doc = RetainedDefinitionDoc {
            kind: "question".to_owned(),
            id: name.to_owned(),
            payload,
        };
        retain_question(source_path, &doc, sink)?;
        if let Some(emissions) = &mut sink.emissions {
            emissions.push(Emission::Retained(source_path.to_owned(), doc));
        }
        has_retained = true;
    }
    Ok(has_retained)
}
