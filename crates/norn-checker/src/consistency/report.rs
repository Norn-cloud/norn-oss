//! DIAG-PIN-1: source-pinned refusal diagnostics; never proof evidence.
use std::collections::{BTreeMap, BTreeSet};

use norn_expr::schema::Schema;
use norn_ir::v2::core::CoreProgram;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::diagnosis::{self, Diagnosis, MAX_DECLARATIONS, Unknown as DiagUnknown};
use super::finite::{FiniteOracle, PROFILE};
use crate::table_analysis::Unknown;

/// Inputs to a refusal diagnostic, never an admission/proof challenge.
pub struct Attempt<'a> {
    /// Exact attempted source bytes.
    pub source: &'a [u8],
    /// Exact base bytes.
    pub base: &'a [u8],
    /// Retained semantics/editability authority profile bytes.
    pub profile: &'a [u8],
    /// Explicit closed-world assumptions, including roster snapshot identity.
    pub assumptions: &'a str,
    /// Fixed enumerable universe; relaxing a declaration does not change it.
    pub schema: &'a Schema,
    /// Stable source identity/pointer and admitted Boolean Core program per member.
    pub members: &'a [(super::RuleOrigin, CoreProgram)],
    /// Only input constraints explicitly editable under the retained profile.
    pub editable: &'a BTreeSet<usize>,
    /// Protected laws and fixed inputs, retained independently of editable inputs.
    pub protected: &'a BTreeSet<usize>,
    /// Whole-search oracle query ceiling.
    pub max_calls: usize,
}

/// Pinned refusal report. No conversion to `Challenge`, `EvidencePins` or proof records.
pub struct Report {
    /// SHA-256 of exact source, base and canonical profile.
    pub digests: [String; 3],
    /// Diagnostic result only; no admission or proof verdict.
    pub diagnosis: Result<Diagnosis, DiagUnknown<Unknown>>,
    /// Existing readable diagnostics, with exact source member locations.
    pub diagnostics: Vec<crate::Diagnostic>,
}

fn member_labels(
    indices: &BTreeSet<usize>,
    members: &[(super::RuleOrigin, CoreProgram)],
) -> Vec<String> {
    indices
        .iter()
        .filter_map(|i| members.get(*i))
        .map(|(o, _)| format!("{}{}", o.artifact_id.as_deref().unwrap_or(""), o.pointer))
        .collect()
}

/// Reproduce a diagnostic from exact inputs. Ordinary admission remains separate.
#[must_use]
pub fn diagnose_attempt(attempt: &Attempt<'_>) -> Report {
    let (digests, diagnosis) = match attempt_pins(attempt) {
        Ok(digests) => (digests, diagnose_constraints(attempt)),
        Err(error) => (
            [hash(attempt.source), hash(attempt.base), String::new()],
            Err(DiagUnknown::Oracle(Unknown::Expression(format!(
                "diagnosis profile cannot be canonicalized: {error}"
            )))),
        ),
    };
    let mut diagnostics = Vec::new();
    let mut emit = |code, message: String, origin: Option<&super::RuleOrigin>| {
        diagnostics.push(super::finding(
            code,
            crate::DiagnosticSeverity::Error,
            message,
            origin,
        ));
    };
    let context = format!(
        "Closed world: {}. Limits [contexts, domain bytes, evaluations, expression fuel] {:?}; at most {} queries and {} declarations. Protected laws remain unchanged. Edit only authorized inputs and resubmit for ordinary admission.",
        attempt.assumptions,
        FiniteOracle::bounds(),
        attempt.max_calls,
        MAX_DECLARATIONS
    );
    match &diagnosis {
        Err(error) => emit(
            "consistency.diagnosis.unknown",
            format!("Diagnosis unknown: {error:?}. {context}"),
            None,
        ),
        Ok(result) => {
            let correction = match result.corrections.first() {
                Some(c) => format!(
                    "One independently checked minimal editable correction set: {}.",
                    member_labels(c, attempt.members).join(", ")
                ),
                None => "No correction exists among the explicitly editable inputs.".into(),
            };
            let code = if result.corrections.is_empty() {
                "consistency.diagnosis.no_editable_repair"
            } else {
                "consistency.diagnosis.conflict"
            };
            for core in &result.cores {
                if core.is_empty() {
                    emit(
                        code,
                        format!("The fixed background is inconsistent. {context}"),
                        None,
                    );
                }
                let joined = member_labels(core, attempt.members).join("; ");
                for index in core {
                    emit(
                        code,
                        format!(
                            "These declarations cannot hold together: {joined}. {correction} {context}"
                        ),
                        attempt.members.get(*index).map(|(o, _)| o),
                    );
                }
            }
        }
    }
    Report {
        digests,
        diagnosis,
        diagnostics,
    }
}

fn diagnose_constraints(attempt: &Attempt<'_>) -> Result<Diagnosis, DiagUnknown<Unknown>> {
    let origins: BTreeSet<_> = attempt.members.iter().map(|(o, _)| o).collect();
    if origins.len() != attempt.members.len()
        || attempt.members.iter().any(|(o, _)| {
            o.artifact_id.as_deref().is_none_or(str::is_empty)
                || (!o.pointer.is_empty() && !o.pointer.starts_with('/'))
        })
    {
        return Err(DiagUnknown::Oracle(Unknown::Expression(
            "source member identities are incomplete or duplicated".into(),
        )));
    }
    if !attempt.editable.is_disjoint(attempt.protected)
        || attempt
            .protected
            .iter()
            .any(|i| *i >= attempt.members.len())
    {
        return Err(DiagUnknown::InvalidEditable);
    }
    let predicates: Vec<_> = attempt.members.iter().map(|(_, p)| p).collect();
    let mut oracle = FiniteOracle::new(attempt.schema, &predicates).map_err(DiagUnknown::Oracle)?;
    diagnosis::diagnose(
        &mut oracle,
        predicates.len(),
        attempt.editable,
        attempt.max_calls,
    )
}

fn hash(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn encode_member(origin: &super::RuleOrigin, program: &CoreProgram) -> Value {
    json!([
        origin.artifact_id,
        origin.pointer,
        serde_json::to_value(program).unwrap_or(Value::Null)
    ])
}

fn attempt_pins(attempt: &Attempt<'_>) -> Result<[String; 3], norn_canonical::CanonicalJsonError> {
    let members: Vec<_> = attempt
        .members
        .iter()
        .map(|(o, p)| encode_member(o, p))
        .collect();
    let profile = json!([
        PROFILE,
        env!("CARGO_PKG_VERSION"),
        crate::receipt::EXPR_PROFILE,
        attempt.profile,
        json!(["norn.diagnosis-schema/1", schema_node(attempt.schema)]),
        members,
        attempt.assumptions,
        attempt.editable,
        attempt.protected,
        attempt.max_calls,
        MAX_DECLARATIONS,
        FiniteOracle::bounds()
    ]);
    let profile = norn_canonical::canonical_json_exact_of(&profile)?;
    Ok([hash(attempt.source), hash(attempt.base), hash(&profile)])
}

fn schema_node(schema: &Schema) -> Value {
    match schema {
        Schema::Object {
            properties,
            required,
        } => json!([
            "object",
            properties
                .iter()
                .map(|(k, v)| (k, schema_node(v)))
                .collect::<BTreeMap<_, _>>(),
            required
        ]),
        Schema::Array(item) => json!(["array", schema_node(item)]),
        Schema::String(values) => json!(["string", values]),
        Schema::Integer => json!(["integer"]),
        Schema::Number => json!(["number"]),
        Schema::Decimal(ty) => json!([
            "decimal",
            type_pin(&ty.to_canonical_value(norn_expr::env::TypeEnvVersion::V2))
        ]),
        Schema::Boolean => json!(["boolean"]),
        Schema::Null => json!(["null"]),
        Schema::Json => json!(["json"]),
        Schema::Nullable(item) => json!(["nullable", schema_node(item)]),
    }
}

fn type_pin(value: &norn_canonical::JsonValue) -> Value {
    use norn_canonical::JsonValue as V;
    match value {
        V::Null => json!(["null"]),
        V::Bool(v) => json!(["bool", v]),
        V::Number(v) => json!(["number", v]),
        V::String(v) => json!(["string", v]),
        V::Array(v) => json!(["array", v.iter().map(type_pin).collect::<Vec<_>>()]),
        V::Object(v) => json!([
            "object",
            v.iter()
                .map(|(k, v)| (k, type_pin(v)))
                .collect::<BTreeMap<_, _>>()
        ]),
    }
}

/// Shared exact-source projection for diagnostic-only constraint cores.
pub(crate) fn core_findings(
    code: &str,
    severity: &crate::DiagnosticSeverity,
    message: &str,
    origins: &[&super::RuleOrigin],
) -> Vec<crate::Diagnostic> {
    origins
        .iter()
        .map(|origin| super::finding(code, severity.clone(), message.into(), Some(origin)))
        .collect()
}
