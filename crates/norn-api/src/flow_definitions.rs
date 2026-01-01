//! The `flow` retained-definition kind: an automation drawn on the canvas,
//! lowered by `lowerFlow` into exactly two kernel artifacts, its Run entity
//! (whose lifecycle is the flow's state machine) and its `decide` rule.
//!
//! A flow is installed into the cell's kernel set: the checker admits the
//! active set with this flow's previous artifacts replaced, the Run type
//! enters the model, and one governed commit installs the new set with the
//! flow's revision. The artifacts are retained verbatim, so the run driver
//! reads them back from the active set. Retiring keeps them (run history
//! stays interpretable) and only marks the flow `retired`.
//!
//! Payload `{flow: {id, version}, artifacts: [<Run entity>, <decide rule>],
//! layout?}`.
//!
//! Hop 3 of a flow. The previous hop has two separate implementations that
//! must agree: a source `Norn.flow` lowers in the `norn` CLI through Rust
//! `crates/norn-authoring/src/compiler/lower_flow.rs`, and the Studio canvas
//! lowers in the browser through the TS builder's own `lowerFlow`
//! (`tools/norn-ts/src/builder/lower-flow.ts`;
//! `tools/norn-ts/test/compiler.test.ts` holds them to identical IR on its
//! fixtures). This module checks their output and rebuilds the candidate
//! admitted set; the retained-definition route commits it with
//! `cell.install_retained_definition` (`definition_routes.rs`). Next hop: the
//! run routes (`run_routes.rs`, `flow_driver.rs`, `timers.rs`) read the
//! installed rule back and evaluate each turn with `norn_kernel::flow_turn`.

use std::collections::BTreeMap;

use norn_ir::{ArtifactEnvelope, ArtifactKind, RuntimeValue};
use serde::Serialize;
use serde_json::Value;
use utoipa::ToSchema;

use crate::kernel_set::{self, AdmittedSet, KernelRefusal};
use crate::refusal::{Refusal, RefusalDiagnostic};

/// Stable `definition.flow_*` codes.
pub mod codes {
    /// The payload is not the flow shape, or the artifacts are not exactly
    /// `lowerFlow`'s output.
    pub const SHAPE_INVALID: &str = "definition.flow_shape_invalid";
    /// The definition id is not `flow.id`.
    pub const ID_MISMATCH: &str = "definition.flow_id_mismatch";
    /// An artifact the flow does not own.
    pub const ARTIFACT_FOREIGN: &str = "definition.flow_artifact_foreign";
    /// A flow may not declare actions.
    pub const ACTION_DECLARED: &str = "definition.flow_action_declared";
    /// A `perform` names no registered built-in and no installed binding.
    pub const FUNCTION_UNKNOWN: &str = "definition.flow_function_unknown";
    /// An artifact scoped outside the cell.
    pub const SCOPE_CONFLICT: &str = "definition.flow_scope_conflict";
    /// A `commands` output that could construct a record without fixed literals.
    pub const COMMAND_UNVERIFIABLE: &str = "definition.flow_command_unverifiable";
    /// An artifact id another definition already owns.
    pub const ARTIFACT_CONFLICT: &str = "definition.flow_artifact_conflict";
    /// A flow title or step label is not a bounded display string.
    pub const LABEL_INVALID: &str = "definition.flow_label_invalid";
    /// Retiring a flow while a run may still be live.
    pub const RUNS_LIVE: &str = "definition.flow_runs_live";
}

/// What a flow's install, read and list report.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct FlowSummary {
    /// The flow id, also the definition id.
    pub flow_id: String,
    /// The flow's authored version.
    pub version: String,
    /// Its display title (the canvas flow title), when it has one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// The `decide` rule's artifact id.
    pub rule_artifact_id: String,
    /// The Run object type.
    pub run_type: String,
}

/// Registered built-in functions: `(function, version)` resolves.
pub type Builtins = fn(&str, u32) -> bool;

/// Whether `id` is dotted lower-case segments, as `lowerFlow` requires.
#[must_use]
pub fn valid_flow_id(id: &str) -> bool {
    let segments: Vec<&str> = id.split('.').collect();
    segments.len() >= 2
        && segments.iter().all(|segment| {
            let mut bytes = segment.bytes();
            bytes.next().is_some_and(|first| first.is_ascii_lowercase())
                && bytes.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
        })
}

/// The Run type `lowerFlow` derives: the namespace, then the last segment in
/// `PascalCase` (split on `_`) followed by `Run`.
#[must_use]
pub fn run_type(flow_id: &str) -> String {
    let (namespace, name) = flow_id.rsplit_once('.').unwrap_or(("", flow_id));
    let pascal: String = name
        .split('_')
        .map(|part| {
            let mut chars = part.chars();
            chars.next().map_or_else(String::new, |first| {
                first.to_uppercase().chain(chars).collect()
            })
        })
        .collect();
    format!("{namespace}.{pascal}Run")
}

/// The two artifact ids a flow owns.
#[must_use]
pub fn owned_ids(flow_id: &str) -> (String, String) {
    (
        format!("{}.entity", run_type(flow_id)),
        format!("{flow_id}.flow.rule"),
    )
}

/// A checked flow: its two artifacts and summary.
#[derive(Debug, Clone)]
pub struct Flow {
    /// The Run entity, then the rule.
    pub artifacts: Vec<ArtifactEnvelope>,
    /// Their indices in the submitted `artifacts`, in the same order.
    pub indices: [usize; 2],
    /// Every perform as `(pointer, function, functionVersion)`, re-resolved
    /// under the write lock before the commit.
    pub performs: Vec<(String, String, String)>,
    /// The built-in resolver the performs were checked against.
    pub builtins: Option<Builtins>,
    /// What the install reports.
    pub summary: FlowSummary,
}

/// An artifact payload as plain JSON for structural reads (numbers are not
/// judged here; the checker admits the exact values).
fn json(payload: &norn_ir::JsonValue) -> Value {
    serde_json::to_value(payload).unwrap_or(Value::Null)
}

fn error(code: &str, message: impl Into<String>, pointer: impl Into<String>) -> RefusalDiagnostic {
    RefusalDiagnostic::error(code, message, pointer)
}

/// Every finding for a flow payload (its canonical text) installed as `id`,
/// against the registered built-ins and the active bindings' versions, and
/// the flow when there are none.
#[must_use]
#[allow(
    clippy::too_many_lines,
    reason = "one flow's shape, ownership, scope and perform rules, checked together in payload order"
)]
pub fn check(
    id: &str,
    canonical: &str,
    cell_scope: &crate::scope::CellScope,
    builtins: Option<Builtins>,
    bindings: &BTreeMap<String, u64>,
) -> (Vec<RefusalDiagnostic>, Option<Flow>) {
    let mut findings = Vec::new();
    let (Ok(value), Ok(exact)) = (
        serde_json::from_str::<Value>(canonical),
        RuntimeValue::from_json_text(canonical),
    ) else {
        findings.push(error(codes::SHAPE_INVALID, "a flow is a JSON object", ""));
        return (findings, None);
    };
    let Some(object) = value.as_object() else {
        findings.push(error(codes::SHAPE_INVALID, "a flow is an object", ""));
        return (findings, None);
    };
    for key in object
        .keys()
        .filter(|key| !["flow", "artifacts", "layout"].contains(&key.as_str()))
    {
        findings.push(error(
            codes::SHAPE_INVALID,
            format!("unknown member {key:?}"),
            format!("/{key}"),
        ));
    }
    let flow_id = value
        .pointer("/flow/id")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let version = value
        .pointer("/flow/version")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if !valid_flow_id(flow_id) {
        findings.push(error(
            codes::SHAPE_INVALID,
            "flow.id is dotted lower-case segments (namespace.name)",
            "/flow/id",
        ));
    } else if flow_id != id {
        findings.push(error(
            codes::ID_MISMATCH,
            "the definition id is flow.id",
            "/flow/id",
        ));
    }
    if version.trim().is_empty() {
        findings.push(error(
            codes::SHAPE_INVALID,
            "flow.version is a non-blank string",
            "/flow/version",
        ));
    }
    let title = display(value.get("flow"), &mut findings);
    let Some(RuntimeValue::Array(sources)) = exact.get("artifacts") else {
        findings.push(error(
            codes::SHAPE_INVALID,
            "artifacts is lowerFlow's artifact list",
            "/artifacts",
        ));
        return (findings, None);
    };
    let (entity_id, rule_id) = owned_ids(flow_id);
    let mut artifacts = Vec::new();
    for (index, source) in sources.iter().enumerate() {
        let at = format!("/artifacts/{index}");
        let Ok(artifact) = norn_ir::runtime::decode::<ArtifactEnvelope>(source) else {
            findings.push(error(codes::SHAPE_INVALID, "not an artifact envelope", at));
            continue;
        };
        if norn_checker::scope_conflict(&cell_scope.as_scope_ref(), &artifact.scope).is_some() {
            findings.push(error(
                codes::SCOPE_CONFLICT,
                "the artifact is scoped outside this cell",
                format!("{at}/scope"),
            ));
        }
        if artifact.kind() == ArtifactKind::Action {
            findings.push(error(
                codes::ACTION_DECLARED,
                "a flow references existing actions; it declares none",
                format!("{at}/kind"),
            ));
        } else if artifact.artifact_id != entity_id && artifact.artifact_id != rule_id {
            findings.push(error(
                codes::ARTIFACT_FOREIGN,
                format!("a flow owns exactly {entity_id} and {rule_id}"),
                format!("{at}/artifactId"),
            ));
        }
        artifacts.push((index, artifact));
    }
    let find = |wanted: &str, kind: ArtifactKind| {
        artifacts
            .iter()
            .filter(|(_, artifact)| artifact.artifact_id == wanted && artifact.kind() == kind)
            .collect::<Vec<_>>()
    };
    let (entities, rules) = (
        find(&entity_id, ArtifactKind::Entity),
        find(&rule_id, ArtifactKind::Rule),
    );
    let (entity_index, entity, rule_index, rule) = match (entities.as_slice(), rules.as_slice()) {
        ([entity], [rule]) if sources.len() == 2 => (entity.0, &entity.1, rule.0, &rule.1),
        _ => {
            findings.push(error(
                codes::SHAPE_INVALID,
                format!("artifacts are exactly the Run entity {entity_id} and the rule {rule_id}"),
                "/artifacts",
            ));
            return (findings, None);
        }
    };
    let rule_at = format!("/artifacts/{rule_index}");
    if rule.version != version {
        findings.push(error(
            codes::SHAPE_INVALID,
            "the rule's version is flow.version",
            format!("{rule_at}/version"),
        ));
    }
    let rule_payload = json(&rule.payload.to_json_value());
    if rule_payload.get("contract").and_then(Value::as_str) != Some("decide") {
        findings.push(error(
            codes::SHAPE_INVALID,
            "the rule's contract is decide",
            format!("{rule_at}/payload/contract"),
        ));
    }
    let entity_deps: Vec<_> = rule
        .dependencies
        .iter()
        .filter(|dependency| dependency.kind == ArtifactKind::Entity)
        .collect();
    if !matches!(entity_deps.as_slice(), [only] if only.artifact_id == entity_id) {
        findings.push(error(
            codes::SHAPE_INVALID,
            format!("the rule depends on exactly one entity, {entity_id}"),
            format!("{rule_at}/dependencies"),
        ));
    }
    let lifecycles = json(&entity.payload.to_json_value())
        .pointer("/objectType/lifecycles")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let initial = lifecycles
        .first()
        .and_then(|lifecycle| lifecycle.get("initial"))
        .and_then(Value::as_array)
        .is_some_and(|initial| !initial.is_empty());
    if lifecycles.len() != 1 || !initial {
        findings.push(error(
            codes::SHAPE_INVALID,
            "the Run type has exactly one lifecycle with an initial state",
            format!("/artifacts/{entity_index}/payload/objectType/lifecycles"),
        ));
    }
    let mut resolved_performs = Vec::new();
    match norn_checker::flow_performs::perform_refs(&rule_payload) {
        Err(refused) => findings.push(error(
            codes::COMMAND_UNVERIFIABLE,
            refused.message,
            format!("{rule_at}/payload{}", refused.pointer),
        )),
        Ok(performs) => {
            for perform in performs {
                let at = format!("{rule_at}/payload{}", perform.pointer);
                match perform.name {
                    Some((function, version))
                        if resolves(&function, &version, builtins, bindings) =>
                    {
                        resolved_performs.push((at, function, version));
                    }
                    name => {
                        let named = name.map_or_else(
                            || "a function that is not a literal".to_owned(),
                            |(f, v)| format!("{f}@{v}"),
                        );
                        findings.push(error(
                            codes::FUNCTION_UNKNOWN,
                            format!("this step performs {named}: neither a registered built-in nor an installed binding at that version"),
                            at,
                        ));
                    }
                }
            }
        }
    }
    let flow = Flow {
        artifacts: vec![entity.clone(), rule.clone()],
        indices: [entity_index, rule_index],
        performs: resolved_performs,
        builtins,
        summary: FlowSummary {
            flow_id: flow_id.to_owned(),
            version: version.to_owned(),
            title,
            rule_artifact_id: rule_id,
            run_type: run_type(flow_id),
        },
    };
    (findings, Some(flow))
}

/// The longest flow title or step label, in characters after trimming.
pub const MAX_LABEL_CHARS: usize = 120;

fn label_ok(text: Option<&str>) -> bool {
    text.map(str::trim).is_some_and(|text| {
        (1..=MAX_LABEL_CHARS).contains(&text.chars().count()) && !text.chars().any(char::is_control)
    })
}

/// `payload.flow`'s display data, as `lowerFlow` reports it: an optional
/// `title` and `steps: [{id, label}]`, each a bounded display string, step
/// ids unique. Display-only: nothing that runs reads them. Returns the title.
fn display(flow: Option<&Value>, findings: &mut Vec<RefusalDiagnostic>) -> Option<String> {
    let object = flow?.as_object()?;
    for key in object
        .keys()
        .filter(|key| !["id", "version", "title", "steps"].contains(&key.as_str()))
    {
        findings.push(error(
            codes::SHAPE_INVALID,
            format!("flow has id, version, title and steps, not {key:?}"),
            format!("/flow/{key}"),
        ));
    }
    let title = object.get("title").map(|title| {
        if !label_ok(title.as_str()) {
            findings.push(error(
                codes::LABEL_INVALID,
                format!("a flow title is 1 to {MAX_LABEL_CHARS} characters after trimming, without control characters"),
                "/flow/title",
            ));
        }
        title.as_str().unwrap_or_default().trim().to_owned()
    });
    if let Some(steps) = object.get("steps") {
        let Some(steps) = steps.as_array() else {
            findings.push(error(
                codes::SHAPE_INVALID,
                "flow.steps is a list of {id, label}",
                "/flow/steps",
            ));
            return title;
        };
        let mut seen = std::collections::BTreeSet::new();
        for (index, step) in steps.iter().enumerate() {
            let at = format!("/flow/steps/{index}");
            let id = step.get("id").and_then(Value::as_str);
            let well_formed = step.as_object().is_some_and(|step| step.len() == 2)
                && id.is_some_and(|id| !id.is_empty() && seen.insert(id.to_owned()));
            if !well_formed {
                findings.push(error(
                    codes::SHAPE_INVALID,
                    "a step is {id, label} with a unique id",
                    at.clone(),
                ));
            }
            if !label_ok(step.get("label").and_then(Value::as_str)) {
                findings.push(error(
                    codes::LABEL_INVALID,
                    format!("a step label is 1 to {MAX_LABEL_CHARS} characters after trimming, without control characters"),
                    format!("{at}/label"),
                ));
            }
        }
    }
    title
}

/// Whether `(function, version)` is a registered built-in or an installed,
/// active binding at exactly that version.
fn resolves(
    function: &str,
    version: &str,
    builtins: Option<Builtins>,
    bindings: &BTreeMap<String, u64>,
) -> bool {
    let builtin = version
        .parse::<u32>()
        .is_ok_and(|number| builtins.is_some_and(|resolve| resolve(function, number)));
    builtin
        || bindings
            .get(function)
            .is_some_and(|bound| bound.to_string() == version)
}

/// Re-resolve every perform of `flow` against the bindings active now,
/// under the write lock: a binding retired or revised since validation
/// refuses the install instead of committing a stale pin.
///
/// # Errors
/// `definition.refused` naming each perform that no longer resolves.
pub fn recheck(flow: &Flow, bindings: &BTreeMap<String, u64>) -> Result<(), Refusal> {
    let stale: Vec<RefusalDiagnostic> = flow
        .performs
        .iter()
        .filter(|(_, function, version)| !resolves(function, version, flow.builtins, bindings))
        .map(|(at, function, version)| {
            error(
                codes::FUNCTION_UNKNOWN,
                format!("this step performs {function}@{version}, which is no longer installed at that version"),
                at.clone(),
            )
        })
        .collect();
    if stale.is_empty() {
        Ok(())
    } else {
        Err(crate::definition_routes::refused_with(stale))
    }
}

/// The built-in function a human decision is lowered to (D58): the step asks
/// a person and the run waits for their server-issued receipt.
pub const DECISION_FUNCTION: &str = "norn.decision";

/// The built-in function a read-only question step is lowered to (QUESTION-STEP-1).
pub const QUESTION_FUNCTION: &str = "norn.question";

/// The plain-words restatement (D59) of a flow payload, from its IR: what
/// starts it, then each step in the order the rule performs it, by its
/// label (or id), with the tool and exact version it calls, or the person
/// it asks. A signer signs these words before the flow can change what the
/// system does. Deterministic: the same payload always restates the same.
///
/// # Errors
/// The payload is not a flow or its commands are not verifiable.
pub fn restate(canonical: &str) -> Result<String, String> {
    let value: Value = serde_json::from_str(canonical).map_err(|error| error.to_string())?;
    let flow = value.get("flow").ok_or("not a flow payload")?;
    let flow_id = flow
        .get("id")
        .and_then(Value::as_str)
        .ok_or("the flow has no id")?;
    let version = flow
        .get("version")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let title = flow
        .get("title")
        .and_then(Value::as_str)
        .map_or(flow_id, str::trim);
    let labels: BTreeMap<&str, &str> = flow
        .get("steps")
        .and_then(Value::as_array)
        .map_or(&[][..], Vec::as_slice)
        .iter()
        .filter_map(|step| {
            Some((
                step.get("id")?.as_str()?,
                step.get("label")?.as_str()?.trim(),
            ))
        })
        .collect();
    let rule = flow_rule(&value, flow_id).ok_or("the flow has no rule")?;
    let performs =
        norn_checker::flow_performs::perform_refs(rule.get("payload").unwrap_or(&Value::Null))
            .map_err(|refused| refused.message)?;
    let mut lines = vec![
        format!("Automation \"{title}\" (version {version})."),
        "It runs when a run of it is started.".to_owned(),
    ];
    let mut seen = std::collections::BTreeSet::new();
    let mut number = 0_usize;
    for perform in &performs {
        let step = perform.step.as_deref().unwrap_or("an unnamed step");
        if !seen.insert(step.to_owned()) {
            continue;
        }
        number = number.saturating_add(1);
        let name = labels.get(step).copied().unwrap_or(step);
        let does = match &perform.name {
            Some((function, _)) if function == DECISION_FUNCTION => {
                "asks a person to decide, and waits for their decision".to_owned()
            }
            Some((function, _)) if function == QUESTION_FUNCTION => {
                "reads an admitted question (read-only)".to_owned()
            }
            Some((function, function_version)) => {
                format!("calls {function} at version {function_version}")
            }
            None => "calls a tool that cannot be named before it runs".to_owned(),
        };
        lines.push(format!("{number}. {name}: {does}."));
    }
    if number == 0 {
        lines.push("It calls no tools and asks no one.".to_owned());
    }
    Ok(lines.join("\n"))
}

fn flow_rule<'a>(value: &'a Value, flow_id: &str) -> Option<&'a Value> {
    let (_, rule_id) = owned_ids(flow_id);
    value.get("artifacts")?.as_array()?.iter().find(|artifact| {
        artifact.get("artifactId").and_then(Value::as_str) == Some(rule_id.as_str())
    })
}

/// The binding version a flow's performs pin `binding_id` to, if any.
#[must_use]
pub fn pinned_version(canonical: &str, binding_id: &str) -> Option<String> {
    let value: Value = serde_json::from_str(canonical).ok()?;
    let flow_id = value.pointer("/flow/id")?.as_str()?;
    let rule = flow_rule(&value, flow_id)?;
    norn_checker::flow_performs::perform_refs(rule.get("payload")?)
        .ok()?
        .into_iter()
        .find_map(|perform| {
            perform
                .name
                .filter(|(function, _)| function == binding_id)
                .map(|(_, version)| version)
        })
}

/// The active kernel set with `flow`'s artifacts in place of any it already
/// owns, admitted. Findings on the flow's artifacts point into the payload.
///
/// # Errors
/// The checker's refusal, as `definition.refused` diagnostics.
pub fn rebuild(
    active_set: &str,
    active_receipt: Option<&str>,
    flow: &Flow,
    previously_owned: &[String],
) -> Result<AdmittedSet, Refusal> {
    let owned: Vec<&str> = flow
        .artifacts
        .iter()
        .map(|artifact| artifact.artifact_id.as_str())
        .collect();
    let active = kernel_set::retained_artifacts(active_set).map_err(Refusal::host)?;
    // An id already in the set belongs to whoever installed it; only this
    // flow's own previous revision may be replaced.
    let conflicts: Vec<RefusalDiagnostic> = active
        .iter()
        .filter(|artifact| owned.contains(&artifact.artifact_id.as_str()))
        .filter(|artifact| !previously_owned.contains(&artifact.artifact_id))
        .filter_map(|artifact| {
            let at = owned.iter().position(|id| *id == artifact.artifact_id)?;
            let index = flow.indices.get(at)?;
            Some(error(
                codes::ARTIFACT_CONFLICT,
                format!(
                    "{} is already installed by another definition",
                    artifact.artifact_id
                ),
                format!("/artifacts/{index}/artifactId"),
            ))
        })
        .collect();
    if !conflicts.is_empty() {
        return Err(crate::definition_routes::refused_with(conflicts));
    }
    // The trusted base is what the retained receipt recorded, never what a
    // submitted id claims; admit_over preserves exact retained decimal tokens.
    kernel_set::admit_over(active_set, active_receipt, &flow.artifacts).map_err(|refusal| {
        let diagnostics = match refusal {
            KernelRefusal::Refused(findings) => findings
                .iter()
                .map(|finding| {
                    let index = finding
                        .artifact_id
                        .as_deref()
                        .and_then(|id| owned.iter().position(|owned| *owned == id))
                        .and_then(|at| flow.indices.get(at).copied());
                    let mut diagnostic =
                        RefusalDiagnostic::from_checker(std::slice::from_ref(finding), "")
                            .pop()
                            .unwrap_or_else(|| {
                                RefusalDiagnostic::error(codes::SHAPE_INVALID, "", "")
                            });
                    diagnostic.span = index.map(|index| crate::refusal::RefusalSpan {
                        pointer: format!(
                            "/artifacts/{index}{}",
                            finding
                                .span
                                .as_ref()
                                .map_or("", |span| span.pointer.as_str())
                        ),
                    });
                    diagnostic
                })
                .collect(),
            KernelRefusal::Invalid(detail) => vec![RefusalDiagnostic {
                code: codes::SHAPE_INVALID.to_owned(),
                severity: "error".to_owned(),
                message: detail,
                law: None,
                span: None,
                witness: None,
            }],
        };
        crate::definition_routes::refused_with(diagnostics)
    })
}
