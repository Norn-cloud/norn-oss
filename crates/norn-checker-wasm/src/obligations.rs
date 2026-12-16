#![doc = " Read-only proof obligation summary over admitted artifact sets."]
#![doc = ""]
#![doc = " Reuses `norn_checker::obligations` to reconstruct the conservative goal"]
#![doc = " inventory (`GENERATOR_PROFILE`) without claiming proof or granting"]
#![doc = " activation authority."]

use std::collections::{BTreeMap, BTreeSet};

use norn_checker::TenantLayer;
use norn_checker::obligations::layers::build_summary_challenge_for_context;
use norn_checker::obligations::{
    ChallengeError, DefinitionSource, GENERATOR_PROFILE, describe_challenge_limit,
};
use norn_ir::{ArtifactEnvelope, PropertyTypeName, ResourceLimitProfile};
use serde::Deserialize;
use serde_json::value::RawValue;
use serde_json::{Value, json};

use crate::checker::TenantInput;

#[doc = " Format tag of the [`analyze_obligations_json`] summary document."]
pub const OBLIGATIONS_SUMMARY_FORMAT: &str = "norn-checker/obligations-summary@1";

#[doc = " Maximum number of individual goal entries emitted inline in `goals`."]
const MAX_SUMMARY_GOALS: usize = 64;

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ObligationsContextInput {
    #[serde(default)]
    base: Option<Box<RawValue>>,
    #[serde(default)]
    registry: BTreeSet<PropertyTypeName>,
    #[serde(default)]
    tenant: Option<TenantInput>,
    #[serde(default)]
    limits: Option<ResourceLimitProfile>,
    #[serde(default)]
    flow_source_map: Value,
}

#[doc = " Generate a read-only, bounded proof obligation summary for an admitted"]
#[doc = " artifact set and checker context."]
#[doc = ""]
#[doc = " Always reports honest status: `\"generated_unproved\"` when obligations were"]
#[doc = " reconstructed, or `\"unavailable\"` with a `reason` when obligation generation"]
#[doc = " is refused or exceeds checker budgets. Never claims a law is proved."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = ""]
#[doc = " Returns an error string when `artifacts_json` is not a JSON array or"]
#[doc = " `context_json` is not `null` or a valid checker context object."]
pub fn analyze_obligations_json(
    artifacts_json: &str,
    context_json: &str,
) -> Result<String, String> {
    let parsed_artifacts: Value = serde_json::from_str(artifacts_json)
        .map_err(|error| format!("invalid artifacts: {error}"))?;
    if !parsed_artifacts.is_array() {
        return Err("invalid artifacts: expected a JSON array of artifact envelopes".to_owned());
    }
    let context: ObligationsContextInput =
        serde_json::from_str::<Option<ObligationsContextInput>>(context_json)
            .map_err(|error| format!("invalid context: {error}"))?
            .unwrap_or_default();

    drop(context.flow_source_map);
    if context
        .limits
        .as_ref()
        .is_some_and(|limits| *limits != ResourceLimitProfile::norn_limits_v1())
    {
        return Ok(unavailable_summary(
            "obligation summary uses norn.limits/1 qualification limits",
        ));
    }

    let base_json = context.base.as_deref().map_or("[]", RawValue::get);

    let source = match DefinitionSource::parse(artifacts_json, base_json) {
        Ok(source) => source,
        Err(error) => {
            let reason = if error == ChallengeError::Limit {
                describe_parse_limit(artifacts_json, base_json)
            } else {
                error.to_string()
            };
            return Ok(unavailable_summary(&reason));
        }
    };
    let tenant = context.tenant.as_ref().map(|tenant| TenantLayer {
        tenant_id: &tenant.tenant_id,
        namespace: &tenant.namespace,
    });
    let challenge = match build_summary_challenge_for_context(
        &source,
        &context.registry,
        tenant,
        &json!({ "exprProfile": norn_checker::receipt::EXPR_PROFILE }),
        &json!({ "mode": "read_only_summary" }),
        &json!({ "status": "generated_unproved" }),
    ) {
        Ok(challenge) => challenge,
        Err(error) => {
            let reason = if error == ChallengeError::Limit {
                describe_limit_from_json(artifacts_json, base_json, &context.registry)
            } else {
                error.to_string()
            };
            return Ok(unavailable_summary(&reason));
        }
    };

    Ok(summarize_challenge_body(challenge.body()))
}

fn describe_parse_limit(artifacts_json: &str, base_json: &str) -> String {
    let total_bytes = artifacts_json.len().saturating_add(base_json.len());
    if total_bytes > 8_388_608 {
        return format!(
            "protected challenge resource limit exceeded: combined input JSON size {total_bytes} bytes exceeds the 8388608-byte portable challenge budget"
        );
    }
    "protected challenge resource limit exceeded: artifact identity/dependency work budget exceeded"
        .to_owned()
}

fn describe_limit_from_json(
    artifacts_json: &str,
    base_json: &str,
    registry: &BTreeSet<PropertyTypeName>,
) -> String {
    let artifacts: Vec<ArtifactEnvelope> = serde_json::from_str(artifacts_json).unwrap_or_default();
    let base: Vec<ArtifactEnvelope> = serde_json::from_str(base_json).unwrap_or_default();
    describe_challenge_limit(&artifacts, &base, registry)
}

fn unavailable_summary(reason: &str) -> String {
    crate::abi_json(json!({
        "format": OBLIGATIONS_SUMMARY_FORMAT,
        "generatorProfile": GENERATOR_PROFILE,
        "status": "unavailable",
        "reason": reason,
        "totalGoals": 0,
        "byKind": {},
        "goals": [],
        "truncated": false,
    }))
}

fn summarize_challenge_body(body: &Value) -> String {
    let laws: &[Value] = body
        .get("lawStatements")
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice);
    let writers: &[Value] = body
        .get("writerStatements")
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice);
    let boundaries: &[Value] = body
        .get("openBoundaries")
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice);
    let raw_goals: &[Value] = body
        .get("obligations")
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice);

    let mut by_kind: BTreeMap<String, usize> = BTreeMap::new();
    let mut goals: Vec<Value> = Vec::with_capacity(raw_goals.len().min(MAX_SUMMARY_GOALS));

    for raw in raw_goals {
        let kind = raw
            .pointer("/goal/kind")
            .and_then(Value::as_str)
            .unwrap_or("unknown");
        let count = by_kind.entry(kind.to_owned()).or_insert(0);
        *count = count.saturating_add(1);

        if goals.len() < MAX_SUMMARY_GOALS {
            goals.push(project_goal(raw, kind, laws, writers, boundaries));
        }
    }

    let total_goals = raw_goals.len();
    let truncated = total_goals > MAX_SUMMARY_GOALS;
    crate::abi_json(json!({
        "format": OBLIGATIONS_SUMMARY_FORMAT,
        "generatorProfile": GENERATOR_PROFILE,
        "status": "generated_unproved",
        "totalGoals": total_goals,
        "byKind": by_kind,
        "goals": goals,
        "truncated": truncated,
    }))
}

fn project_goal(
    raw: &Value,
    kind: &str,
    laws: &[Value],
    writers: &[Value],
    boundaries: &[Value],
) -> Value {
    let subject = resolve_subject(raw, laws);
    let target = resolve_target(raw, &subject, writers, boundaries);
    let id = if target == subject {
        format!("{kind}:{subject}")
    } else {
        format!("{kind}:{subject}:{target}")
    };
    let description = describe_goal(kind, &subject, &target);
    let assessment = raw
        .get("assessment")
        .and_then(Value::as_str)
        .unwrap_or("unknown");
    json!({
        "id": id,
        "kind": kind,
        "subject": subject,
        "target": target,
        "description": description,
        "assessment": assessment,
    })
}

fn resolve_subject(raw: &Value, laws: &[Value]) -> String {
    if let Some(law_idx) = raw
        .get("law")
        .and_then(Value::as_u64)
        .and_then(|idx| usize::try_from(idx).ok())
        && let Some(artifact_id) = laws
            .get(law_idx)
            .and_then(|entry| entry.get("artifactId"))
            .and_then(Value::as_str)
    {
        return artifact_id.to_owned();
    }
    if let Some(object_type) = raw.pointer("/statement/objectType").and_then(Value::as_str) {
        return match raw.pointer("/statement/property").and_then(Value::as_str) {
            Some(property) => format!("{object_type}.{property}"),
            None => object_type.to_owned(),
        };
    }
    "unknown".to_owned()
}

fn resolve_target(raw: &Value, subject: &str, writers: &[Value], boundaries: &[Value]) -> String {
    if let Some(writer_idx) = raw
        .pointer("/goal/writer")
        .and_then(Value::as_u64)
        .and_then(|idx| usize::try_from(idx).ok())
        && let Some(writer) = writers.get(writer_idx)
    {
        return format_writer_identity(writer.get("identity"));
    }
    if let Some(boundary_idx) = raw
        .pointer("/goal/boundary")
        .and_then(Value::as_u64)
        .and_then(|idx| usize::try_from(idx).ok())
        && let Some(boundary) = boundaries.get(boundary_idx).and_then(Value::as_str)
    {
        return boundary.to_owned();
    }
    if let Some(observation) = raw.pointer("/goal/observation").and_then(Value::as_str) {
        return format!("observation:{observation}");
    }
    if let Some(terminal) = raw.pointer("/goal/terminal").and_then(Value::as_str) {
        return format!("terminal:{terminal}");
    }
    if let Some(transition) = raw.pointer("/goal/transition").and_then(Value::as_str) {
        return format!("transition:{transition}");
    }
    subject.to_owned()
}

fn format_writer_identity(identity: Option<&Value>) -> String {
    let Some(obj) = identity.and_then(Value::as_object) else {
        return "writer:unknown".to_owned();
    };
    let Some(kind) = obj.get("kind").and_then(Value::as_str) else {
        return "writer:unknown".to_owned();
    };
    match kind {
        "artifact" => obj
            .get("artifactId")
            .and_then(Value::as_str)
            .map_or_else(|| "artifact:unknown".to_owned(), str::to_owned),
        "transition" => {
            let object_type = obj
                .get("objectType")
                .and_then(Value::as_str)
                .unwrap_or("unknown");
            let property = obj
                .get("property")
                .and_then(Value::as_str)
                .unwrap_or("unknown");
            let transition = obj
                .get("transition")
                .and_then(Value::as_str)
                .unwrap_or("unknown");
            format!("{object_type}.{property}::{transition}")
        }
        _ => "writer:unknown".to_owned(),
    }
}

fn describe_goal(kind: &str, subject: &str, target: &str) -> String {
    match kind {
        "initialization" => format!("admitted initial states of {subject} satisfy the law"),
        "preservation" => format!("writer {target} preserves {subject}"),
        "non_vacuity" => format!("{subject} has at least one reachable satisfying state"),
        "law_semantics" => format!("qualified interpretation of {subject} under semantics profile"),
        "open_boundary" => format!("runtime entrance {target} preserves {subject}"),
        "translation_preserves" => {
            format!("{subject} preserves {target} across translation")
        }
        "lifecycle_terminal_reachability" => {
            format!("lifecycle {subject} can reach {target}")
        }
        "lifecycle_no_stuck_non_terminal" => {
            format!("non-terminal states of lifecycle {subject} retain a valid exit")
        }
        "lifecycle_transition_non_vacuity" => {
            format!("lifecycle {subject} can fire {target}")
        }
        _ => format!("{kind} obligation for {subject} ({target})"),
    }
}
