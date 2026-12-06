use std::collections::BTreeSet;

use norn_authoring::RetainedDefinitionDoc;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{AuthoringFailure, BoundedJsonArray, InvocationBudget};

/// Replay the original emission order so cache hits check the caller's duplicate IDs and budget.
#[derive(Serialize, Deserialize)]
pub(super) enum Emission {
    Artifact(String, Value),
    Retained(String, RetainedDefinitionDoc),
}

impl Emission {
    pub(super) fn apply(&self, sink: &mut ArtifactSink<'_>) -> Result<(), AuthoringFailure> {
        match self {
            Self::Artifact(path, artifact) => append_unique_artifact(artifact, path, sink),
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

fn append_unique_artifact(
    artifact: &Value,
    source_path: &str,
    sink: &mut ArtifactSink<'_>,
) -> Result<(), AuthoringFailure> {
    if let Some(id) = artifact.get("artifactId").and_then(Value::as_str)
        && !sink.seen_ids.insert(id.to_owned())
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
    sink.out
        .push_value("typescript compile output", artifact, sink.budget)
        .map_err(AuthoringFailure::Io)
}

pub(super) fn emit_artifact(
    artifact: Value,
    source_path: &str,
    sink: &mut ArtifactSink<'_>,
) -> Result<(), AuthoringFailure> {
    append_unique_artifact(&artifact, source_path, sink)?;
    if let Some(emissions) = &mut sink.emissions {
        emissions.push(Emission::Artifact(source_path.to_owned(), artifact));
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
            list.push(doc.clone());
        }
    }
    Ok(())
}
