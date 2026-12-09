//! Strict fail-closed parser for `norn test` declarative JSON scenarios.
//!
//! Decodes scenario files through [`norn_ir::RuntimeValue::from_json_text`] so
//! exact numeric/decimal tokens are preserved without `f64` rounding and
//! duplicate JSON keys are refused fail-closed.

use std::path::{Path, PathBuf};

use norn_api::local_cell::LocalActor;
mod fixtures;
mod reveal;
use fixtures::{parse_actor_attributes, parse_retain_step, parse_upload_step};
use norn_ir::{RuntimeObject, RuntimeValue};
use reveal::parse_reveal_step;

use super::pack::{MAX_PACK_BYTES, PackInput};
use super::scenario::{
    ActionStep, ApplyStep, AssertQuarantineStep, DefsStep, GetObjectStep, ListObjectsStep,
    PlanStep, RetainReceiptStep, Scenario, ScenarioSource, ScenarioStep, SeedLink, SeedStep,
    StepScope, TestArgs, UploadFixture, UploadStep,
};
use super::scenario_assert::StepExpect;

const MAX_SCENARIO_BYTES: &str = "16 MiB scenario file limit";
const SCENARIO_HINT: &str = "Run 'norn test --schema' or 'norn test --help' for an example.";
const PACK_EXAMPLE: &str = "Example: \"pack\": { \"source\": \"src/app.ts\" }.";
const VALID_STEP_OPS: &[&str] = &[
    "question",
    "fork",
    "advance_clock",
    "defs",
    "plan",
    "apply",
    "action",
    "seed",
    "get_object",
    "reveal",
    "list_objects",
    "retain_function_receipt",
    "upload",
    "observation",
    "assert_quarantine",
    "assert_invariant",
];
const DEFAULT_RECEIPT_DEADLINE_MS: u64 = 3_600_000;

/// Load and strictly validate one scenario JSON file.
pub(super) fn load_scenario(path: &Path, args: &TestArgs) -> Result<Scenario, String> {
    let text = crate::cell::read_regular_file_bounded(path, MAX_PACK_BYTES, MAX_SCENARIO_BYTES)?;
    let raw = RuntimeValue::from_json_text(&text)
        .map_err(|err| format!("{}: invalid JSON: {err}", path.display()))?;
    let mut scenario = parse_scenario(path, &raw, args)?;
    if crate::cache::active() {
        scenario.source.digest = crate::cache::json_key(&text);
    }
    Ok(scenario)
}

/// Strictly validate one scenario already read from `path` as exact JSON.
pub(super) fn parse_scenario(
    path: &Path,
    raw: &RuntimeValue,
    args: &TestArgs,
) -> Result<Scenario, String> {
    let obj = raw.as_object().ok_or_else(|| {
        format!(
            "{}: scenario root must be a JSON object. {SCENARIO_HINT}",
            path.display()
        )
    })?;
    reject_unknown_keys(
        obj,
        &[
            "name",
            "org",
            "env",
            "clockMs",
            "pack",
            "basePacks",
            "functionAuthorities",
            "steps",
        ],
        "scenario",
    )?;
    let base_dir = path.parent().unwrap_or_else(|| Path::new("."));
    let name = req_string(obj, "name", "scenario")?;
    let (org, env) = (
        opt_string(obj, "org", "scenario")?
            .or_else(|| args.scope.org.clone())
            .ok_or_else(|| {
                format!(
                    "{}: `org` (or --org) is required. {SCENARIO_HINT}",
                    path.display()
                )
            })?,
        opt_string(obj, "env", "scenario")?
            .or_else(|| args.scope.env.clone())
            .ok_or_else(|| {
                format!(
                    "{}: `env` (or --env) is required. {SCENARIO_HINT}",
                    path.display()
                )
            })?,
    );
    let clock_ms = opt_u64(obj, "clockMs", "scenario")?;
    let pack = obj.get("pack").map_or_else(
        || Ok(cli_default_pack(args)),
        |v| parse_pack_object(v, base_dir).map(Some),
    )?;
    let mut base_packs = crate::authoring::base_packs::expand_foundation_base(
        args.pack.foundation.foundation,
        &args.pack.base,
    );
    if let Some(val) = obj.get("basePacks") {
        let items = val
            .as_array()
            .ok_or_else(|| format!("{}: `basePacks` must be an array of paths", path.display()))?;
        for (idx, item) in items.iter().enumerate() {
            let text = item.as_str().ok_or_else(|| {
                format!("{}: `basePacks[{idx}]` must be a string", path.display())
            })?;
            if crate::authoring::base_packs::is_foundation_alias(Path::new(text)) {
                base_packs.push(PathBuf::from(text));
            } else {
                base_packs.push(resolve_rel(base_dir, text));
            }
        }
    }
    let function_authorities =
        opt_string_vec(obj, "functionAuthorities", "scenario")?.unwrap_or_default();
    let steps_val = obj
        .get("steps")
        .and_then(RuntimeValue::as_array)
        .ok_or_else(|| {
            format!(
                "{}: `steps` must be a JSON array. {SCENARIO_HINT}",
                path.display()
            )
        })?;
    let mut steps = Vec::with_capacity(steps_val.len());
    for (idx, step_val) in steps_val.iter().enumerate() {
        steps.push(parse_step(
            step_val,
            base_dir,
            &format!("{}: steps[{idx}]", path.display()),
        )?);
    }
    Ok(Scenario {
        name,
        source: ScenarioSource {
            path: path.to_path_buf(),
            digest: None,
        },
        org,
        env,
        clock_ms,
        pack,
        base_packs,
        function_authorities,
        steps,
        boundary_root: None,
    })
}

fn cli_default_pack(args: &TestArgs) -> Option<PackInput> {
    if let Some(source) = &args.pack.source {
        Some(PackInput::Source(source.clone()))
    } else {
        args.pack
            .artifacts
            .as_ref()
            .map(|artifacts| PackInput::Artifacts(artifacts.clone()))
    }
}

fn resolve_rel(base_dir: &Path, raw: &str) -> PathBuf {
    let candidate = Path::new(raw);
    if candidate.is_absolute() {
        candidate.to_path_buf()
    } else {
        base_dir.join(candidate)
    }
}

fn parse_pack_object(val: &RuntimeValue, base_dir: &Path) -> Result<PackInput, String> {
    let obj = val.as_object().ok_or_else(|| {
        format!("`pack` must be an object with `source` or `artifacts`. {PACK_EXAMPLE}")
    })?;
    reject_unknown_keys(obj, &["source", "artifacts"], "pack")?;
    match (
        opt_string(obj, "source", "pack")?,
        opt_string(obj, "artifacts", "pack")?,
    ) {
        (Some(path), None) => Ok(PackInput::Source(resolve_rel(base_dir, &path))),
        (None, Some(path)) => Ok(PackInput::Artifacts(resolve_rel(base_dir, &path))),
        (Some(_), Some(_)) | (None, None) => Err(format!(
            "`pack` must declare exactly one of `source` or `artifacts`. {PACK_EXAMPLE}"
        )),
    }
}

pub(super) fn parse_step(
    val: &RuntimeValue,
    base_dir: &Path,
    ctx: &str,
) -> Result<ScenarioStep, String> {
    let obj = val
        .as_object()
        .ok_or_else(|| format!("{ctx}: step must be a JSON object. {SCENARIO_HINT}"))?;
    let Some(raw_op) = obj.get("op") else {
        let alias = obj
            .keys()
            .map(String::as_str)
            .find(|key| field_alias_target(key) == Some("op"));
        let hint_part = alias.map_or_else(String::new, |bad| {
            format!(" (found `{bad}` — did you mean `op`?)")
        });
        return Err(format!(
            "{ctx}: missing required `op` field{hint_part}. Valid ops: {}. {SCENARIO_HINT}",
            VALID_STEP_OPS.join(", ")
        ));
    };
    let op = raw_op.as_str().ok_or_else(|| {
        format!(
            "{ctx}: `op` must be a string. Valid ops: {}. {SCENARIO_HINT}",
            VALID_STEP_OPS.join(", ")
        )
    })?;
    match op {
        "advance_clock" => {
            reject_unknown_keys(obj, &["op", "ms"], ctx)?;
            Ok(ScenarioStep::AdvanceClock {
                ms: req_u64(obj, "ms", ctx)?,
            })
        }
        "observation" => {
            reject_unknown_keys(obj, &["op", "observed", "mapping", "replayed"], ctx)?;
            Ok(ScenarioStep::Observation {
                observed: obj
                    .get("observed")
                    .cloned()
                    .ok_or_else(|| format!("{ctx}: observed is required"))?,
                mapping: obj
                    .get("mapping")
                    .cloned()
                    .ok_or_else(|| format!("{ctx}: mapping is required"))?,
                replayed: opt_bool(obj, "replayed", ctx)?,
            })
        }
        "assert_invariant" => {
            reject_unknown_keys(obj, &["op", "expr", "type", "holds"], ctx)?;
            Ok(ScenarioStep::AssertInvariant {
                expr: req_string(obj, "expr", ctx)?,
                object_type: opt_string(obj, "type", ctx)?,
                holds: opt_bool(obj, "holds", ctx)?
                    .ok_or_else(|| format!("{ctx}: holds is required"))?,
            })
        }
        "assert_quarantine" => {
            reject_unknown_keys(
                obj,
                &[
                    "op",
                    "type",
                    "id",
                    "actor",
                    "org",
                    "env",
                    "quarantined",
                    "findingCount",
                ],
                ctx,
            )?;
            Ok(ScenarioStep::AssertQuarantine(Box::new(
                AssertQuarantineStep {
                    object_type: req_string(obj, "type", ctx)?,
                    id: req_string(obj, "id", ctx)?,
                    actor: parse_opt_actor(obj, ctx)?,
                    scope: parse_step_scope(obj, ctx)?,
                    quarantined: opt_bool(obj, "quarantined", ctx)?
                        .ok_or_else(|| format!("{ctx}: quarantined is required"))?,
                    finding_count: opt_usize(obj, "findingCount", ctx)?
                        .ok_or_else(|| format!("{ctx}: findingCount is required"))?,
                },
            )))
        }
        "question" => Ok(ScenarioStep::Question(parse_question_step(obj, ctx)?)),
        "fork" => parse_fork_step(obj, ctx),
        "defs" => parse_defs_step(obj, ctx),
        "plan" => parse_plan_step(obj, base_dir, ctx),
        "apply" => parse_apply_step(obj, base_dir, ctx),
        "action" => parse_action_step(obj, ctx).map(ScenarioStep::Action),
        "seed" => parse_seed_step(obj, ctx),
        "get_object" => parse_get_object_step(obj, ctx),
        "reveal" => parse_reveal_step(obj, ctx),
        "list_objects" => parse_list_objects_step(obj, ctx),
        "retain_function_receipt" => parse_retain_step(obj, ctx),
        "upload" => parse_upload_step(obj, ctx),
        other => {
            let suggestion = suggest_step_op(other)
                .map_or_else(String::new, |cand| format!(" (did you mean `{cand}`?)"));
            Err(format!(
                "{ctx}: unknown step op `{other}`{suggestion}. Valid ops: {}. {SCENARIO_HINT}",
                VALID_STEP_OPS.join(", ")
            ))
        }
    }
}

fn parse_defs_step(obj: &RuntimeObject, ctx: &str) -> Result<ScenarioStep, String> {
    reject_unknown_keys(
        obj,
        &["op", "actor", "org", "env", "version", "expect"],
        ctx,
    )?;
    Ok(ScenarioStep::Defs(Box::new(DefsStep {
        actor: parse_opt_actor(obj, ctx)?,
        scope: parse_step_scope(obj, ctx)?,
        version: opt_u64(obj, "version", ctx)?,
        expect: parse_expect(
            obj,
            &[
                "ok",
                "refusalCode",
                "diagnosticCode",
                "minDefinitions",
                "version",
            ],
            ctx,
        )?,
    })))
}

fn parse_plan_step(
    obj: &RuntimeObject,
    base_dir: &Path,
    ctx: &str,
) -> Result<ScenarioStep, String> {
    reject_unknown_keys(
        obj,
        &["op", "actor", "org", "env", "source", "artifacts", "expect"],
        ctx,
    )?;
    Ok(ScenarioStep::Plan(Box::new(PlanStep {
        actor: parse_opt_actor(obj, ctx)?,
        scope: parse_step_scope(obj, ctx)?,
        pack: parse_step_pack(obj, base_dir, ctx)?,
        expect: parse_expect(
            obj,
            &[
                "ok",
                "refusalCode",
                "diagnosticCode",
                "unchanged",
                "baseVersion",
                "nextVersion",
                "rippleIds",
            ],
            ctx,
        )?,
    })))
}

fn parse_apply_step(
    obj: &RuntimeObject,
    base_dir: &Path,
    ctx: &str,
) -> Result<ScenarioStep, String> {
    let allowed = [
        "op",
        "actor",
        "org",
        "env",
        "source",
        "artifacts",
        "expectedVersion",
        "expect",
    ];
    reject_unknown_keys(obj, &allowed, ctx)?;
    Ok(ScenarioStep::Apply(Box::new(ApplyStep {
        actor: parse_opt_actor(obj, ctx)?,
        scope: parse_step_scope(obj, ctx)?,
        pack: parse_step_pack(obj, base_dir, ctx)?,
        expected_version: opt_u64(obj, "expectedVersion", ctx)?,
        expect: parse_expect(
            obj,
            &[
                "ok",
                "refusalCode",
                "diagnosticCode",
                "unchanged",
                "definitionsVersion",
            ],
            ctx,
        )?,
    })))
}

fn parse_action_step(obj: &RuntimeObject, ctx: &str) -> Result<Box<ActionStep>, String> {
    let allowed = [
        "op",
        "actionId",
        "idempotencyKey",
        "actor",
        "org",
        "env",
        "version",
        "input",
        "receiptInputs",
        "uploadInputs",
        "expect",
    ];
    reject_unknown_keys(obj, &allowed, ctx)?;
    let receipt_inputs = opt_object(obj, "receiptInputs", ctx)?
        .unwrap_or_default()
        .into_iter()
        .map(|(field, name)| match name.as_str() {
            Some(name) => Ok((field, name.to_owned())),
            None => Err(format!(
                "{ctx}: `receiptInputs.{field}` must name a receipt bound by `as` in an earlier retain_function_receipt step"
            )),
        })
        .collect::<Result<Vec<_>, _>>()?;
    let upload_inputs = opt_object(obj, "uploadInputs", ctx)?
        .unwrap_or_default()
        .into_iter()
        .map(|(field, reference)| {
            let reference = reference.as_str().filter(|reference| {
                reference.rsplit_once('.').is_some_and(|(name, property)| {
                    !name.is_empty() && matches!(property, "uploadId" | "sha256" | "size")
                })
            }).ok_or_else(|| format!("{ctx}: `uploadInputs.{field}` must name a bound upload and one of uploadId, sha256, or size"))?;
            if receipt_inputs.iter().any(|(receipt_field, _)| receipt_field == &field) {
                return Err(format!("{ctx}: input field `{field}` is also in receiptInputs"));
            }
            Ok((field, reference.to_owned()))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let input = obj.get("input").cloned().ok_or_else(|| {
        format!("{ctx}: `input` is required (use {{}} for no input). {SCENARIO_HINT}")
    })?;
    let expect_keys = [
        "ok",
        "refusalCode",
        "diagnosticCode",
        "assertReceipt",
        "pending",
        "replayed",
        "objectType",
        "objectId",
        "version",
        "outputContains",
        "refusalPayload",
    ];
    Ok(Box::new(ActionStep {
        action_id: req_string(obj, "actionId", ctx)?,
        idempotency_key: req_string(obj, "idempotencyKey", ctx)?,
        actor: parse_opt_actor(obj, ctx)?,
        scope: parse_step_scope(obj, ctx)?,
        version: opt_u64(obj, "version", ctx)?,
        input,
        receipt_inputs,
        upload_inputs,
        expect: parse_expect(obj, &expect_keys, ctx)?,
    }))
}

fn parse_seed_step(obj: &RuntimeObject, ctx: &str) -> Result<ScenarioStep, String> {
    reject_unknown_keys(
        obj,
        &[
            "op",
            "type",
            "id",
            "idField",
            "values",
            "links",
            "idempotencyKey",
            "org",
            "env",
            "expect",
        ],
        ctx,
    )?;
    let object_type = req_string(obj, "type", ctx)?;
    let id = opt_string(obj, "id", ctx)?;
    let id_field = opt_string(obj, "idField", ctx)?;
    let values = match obj.get("values") {
        Some(RuntimeValue::Object(map)) => map.clone(),
        Some(_) => return Err(format!("{ctx}: `values` must be a JSON object")),
        None => RuntimeObject::new(),
    };
    if id.is_none() {
        if let Some(field) = id_field.as_deref() {
            if !values.contains_key(field) {
                return Err(format!("{ctx}: `seed` requires `id` or `values.{field}`"));
            }
        } else if values.is_empty() {
            return Err(format!("{ctx}: `seed` requires `id` or `values`"));
        }
    }
    let links = match obj.get("links") {
        Some(raw_links) => parse_seed_links(raw_links, ctx)?,
        None => Vec::new(),
    };
    let expect_keys = [
        "ok",
        "refusalCode",
        "diagnosticCode",
        "assertReceipt",
        "replayed",
        "objectType",
        "objectId",
        "version",
        "outputContains",
    ];
    Ok(ScenarioStep::Seed(Box::new(SeedStep {
        object_type,
        id,
        id_field,
        values,
        links,
        idempotency_key: opt_string(obj, "idempotencyKey", ctx)?,
        scope: parse_step_scope(obj, ctx)?,
        expect: parse_expect(obj, &expect_keys, ctx)?,
    })))
}

fn parse_seed_links(raw_links: &RuntimeValue, ctx: &str) -> Result<Vec<SeedLink>, String> {
    match raw_links {
        RuntimeValue::Array(items) => {
            let mut links = Vec::with_capacity(items.len());
            for (idx, item) in items.iter().enumerate() {
                let link_ctx = format!("{ctx}.links[{idx}]");
                let map = item
                    .as_object()
                    .ok_or_else(|| format!("{link_ctx}: link entry must be an object"))?;
                reject_unknown_keys(map, &["link", "targetType", "targetId"], &link_ctx)?;
                links.push(SeedLink {
                    link: req_string(map, "link", &link_ctx)?,
                    target_type: opt_string(map, "targetType", &link_ctx)?,
                    target_id: req_string(map, "targetId", &link_ctx)?,
                });
            }
            Ok(links)
        }
        RuntimeValue::Object(map) => {
            let mut links = Vec::new();
            for (link_name, val) in map {
                match val {
                    RuntimeValue::String(target_id) => links.push(SeedLink {
                        link: link_name.clone(),
                        target_type: None,
                        target_id: target_id.clone(),
                    }),
                    RuntimeValue::Array(items) => {
                        for (idx, item) in items.iter().enumerate() {
                            let target_id = item.as_str().ok_or_else(|| {
                                format!(
                                    "{ctx}.links.{link_name}[{idx}]: target id must be a string"
                                )
                            })?;
                            links.push(SeedLink {
                                link: link_name.clone(),
                                target_type: None,
                                target_id: target_id.to_owned(),
                            });
                        }
                    }
                    RuntimeValue::Null
                    | RuntimeValue::Bool(_)
                    | RuntimeValue::Number(_)
                    | RuntimeValue::Object(_) => {
                        return Err(format!(
                            "{ctx}.links.{link_name}: link target must be a string or array of strings"
                        ));
                    }
                }
            }
            Ok(links)
        }
        RuntimeValue::Null
        | RuntimeValue::Bool(_)
        | RuntimeValue::Number(_)
        | RuntimeValue::String(_) => Err(format!("{ctx}: `links` must be an array or object map")),
    }
}

fn parse_get_object_step(obj: &RuntimeObject, ctx: &str) -> Result<ScenarioStep, String> {
    reject_unknown_keys(
        obj,
        &["op", "type", "id", "actor", "org", "env", "expect"],
        ctx,
    )?;
    let expect_keys = [
        "ok",
        "refusalCode",
        "diagnosticCode",
        "withheld",
        "version",
        "fields",
    ];
    Ok(ScenarioStep::GetObject(Box::new(GetObjectStep {
        object_type: req_string(obj, "type", ctx)?,
        id: req_string(obj, "id", ctx)?,
        actor: parse_opt_actor(obj, ctx)?,
        scope: parse_step_scope(obj, ctx)?,
        expect: parse_expect(obj, &expect_keys, ctx)?,
    })))
}

fn parse_list_objects_step(obj: &RuntimeObject, ctx: &str) -> Result<ScenarioStep, String> {
    let allowed = [
        "op", "type", "actor", "org", "env", "limit", "sort", "filter", "after", "expect",
    ];
    reject_unknown_keys(obj, &allowed, ctx)?;
    let limit = match obj.get("limit") {
        None => None,
        Some(RuntimeValue::Number(num)) => Some(num.canonical()),
        Some(RuntimeValue::String(text)) => Some(text.clone()),
        Some(
            RuntimeValue::Null
            | RuntimeValue::Bool(_)
            | RuntimeValue::Array(_)
            | RuntimeValue::Object(_),
        ) => {
            return Err(format!("{ctx}: `limit` must be an integer or string"));
        }
    };
    let filter = match obj.get("filter") {
        None => None,
        Some(RuntimeValue::String(text)) => Some(text.clone()),
        Some(val) => Some(
            serde_json::to_string(val)
                .map_err(|err| format!("{ctx}: invalid `filter` JSON: {err}"))?,
        ),
    };
    Ok(ScenarioStep::ListObjects(Box::new(ListObjectsStep {
        object_type: req_string(obj, "type", ctx)?,
        actor: parse_opt_actor(obj, ctx)?,
        scope: parse_step_scope(obj, ctx)?,
        query: norn_api::object_query::ObjectQueryParams {
            limit,
            sort: opt_string(obj, "sort", ctx)?,
            filter,
            after: opt_string(obj, "after", ctx)?,
        },
        expect: parse_expect(
            obj,
            &["ok", "refusalCode", "diagnosticCode", "count", "minCount"],
            ctx,
        )?,
    })))
}

fn parse_step_pack(obj: &RuntimeObject, base_dir: &Path, ctx: &str) -> Result<PackInput, String> {
    match (
        opt_string(obj, "source", ctx)?,
        opt_string(obj, "artifacts", ctx)?,
    ) {
        (Some(path), None) => Ok(PackInput::Source(resolve_rel(base_dir, &path))),
        (None, Some(path)) => Ok(PackInput::Artifacts(resolve_rel(base_dir, &path))),
        (Some(_), Some(_)) | (None, None) => Err(format!(
            "{ctx}: must declare exactly one of `source` or `artifacts`. Example: {{ \"op\": \"apply\", \"source\": \"src/app.ts\" }}. {SCENARIO_HINT}"
        )),
    }
}

fn parse_step_scope(obj: &RuntimeObject, ctx: &str) -> Result<StepScope, String> {
    Ok(StepScope {
        org: opt_string(obj, "org", ctx)?,
        env: opt_string(obj, "env", ctx)?,
    })
}

fn parse_opt_actor(obj: &RuntimeObject, ctx: &str) -> Result<Option<LocalActor>, String> {
    let Some(val) = obj.get("actor") else {
        return Ok(None);
    };
    let actor_ctx = format!("{ctx}.actor");
    let actor_obj = val
        .as_object()
        .ok_or_else(|| format!("{ctx}: `actor` must be a JSON object"))?;
    reject_unknown_keys(
        actor_obj,
        &["userId", "roles", "represents", "attributes"],
        &actor_ctx,
    )?;
    let user_id = req_string(actor_obj, "userId", &actor_ctx)?;
    let roles_val = actor_obj
        .get("roles")
        .and_then(RuntimeValue::as_array)
        .ok_or_else(|| {
            format!(
                "{actor_ctx}: `roles` must be an array of strings. Example: \"actor\": {{ \"userId\": \"m1\", \"roles\": [\"member\"] }}"
            )
        })?;
    let mut roles = Vec::with_capacity(roles_val.len());
    for (idx, item) in roles_val.iter().enumerate() {
        let role = item
            .as_str()
            .ok_or_else(|| format!("{actor_ctx}.roles[{idx}]: role must be a string"))?;
        roles.push(role.to_owned());
    }
    let actor = LocalActor::new(user_id, roles);
    let actor = if let Some(represents) = actor_obj.get("represents") {
        let resource: norn_ir::entitlement::ObjectRef = norn_ir::runtime::decode(represents)
            .map_err(|error| format!("{actor_ctx}.represents: {error}"))?;
        if resource.object_type.as_str().trim().is_empty() || resource.key.trim().is_empty() {
            return Err(format!(
                "{actor_ctx}.represents: objectType and key must be non-blank strings"
            ));
        }
        actor.representing(resource)
    } else {
        actor
    };
    let actor = if let Some(attrs_val) = actor_obj.get("attributes") {
        actor.with_attributes(parse_actor_attributes(attrs_val, &actor_ctx)?)
    } else {
        actor
    };
    Ok(Some(actor))
}

fn parse_expect(obj: &RuntimeObject, allowed: &[&str], ctx: &str) -> Result<StepExpect, String> {
    let Some(val) = obj.get("expect") else {
        return Ok(StepExpect::default());
    };
    let expect_ctx = format!("{ctx}.expect");
    let exp = val
        .as_object()
        .ok_or_else(|| format!("{expect_ctx}: must be a JSON object"))?;
    reject_unknown_keys(exp, allowed, &expect_ctx)?;
    Ok(StepExpect {
        status: super::scenario_assert::ExpectedStatus {
            ok: opt_bool(exp, "ok", &expect_ctx)?,
            refusal_code: opt_string(exp, "refusalCode", &expect_ctx)?,
            diagnostic_code: opt_string(exp, "diagnosticCode", &expect_ctx)?,
            refusal_payload: opt_object(exp, "refusalPayload", &expect_ctx)?.unwrap_or_default(),
        },
        definitions: super::scenario_assert::ExpectedDefinitions {
            min_definitions: opt_usize(exp, "minDefinitions", &expect_ctx)?,
            version: opt_u64(exp, "version", &expect_ctx)?,
            unchanged: opt_bool(exp, "unchanged", &expect_ctx)?,
        },
        plan: super::scenario_assert::ExpectedPlan {
            base_version: opt_u64(exp, "baseVersion", &expect_ctx)?,
            next_version: opt_u64(exp, "nextVersion", &expect_ctx)?,
            ripple_ids: opt_string_vec(exp, "rippleIds", &expect_ctx)?,
        },
        definitions_version: opt_u64(exp, "definitionsVersion", &expect_ctx)?,
        receipt: super::scenario_assert::ExpectedReceipt {
            assert_receipt: opt_bool(exp, "assertReceipt", &expect_ctx)?,
            pending: opt_bool(exp, "pending", &expect_ctx)?,
            replayed: opt_bool(exp, "replayed", &expect_ctx)?,
        },
        object: super::scenario_assert::ExpectedObject {
            object_type: opt_string(exp, "objectType", &expect_ctx)?,
            object_id: opt_string(exp, "objectId", &expect_ctx)?,
            fields: opt_object(exp, "fields", &expect_ctx)?,
        },
        visibility: super::scenario_assert::ExpectedVisibility {
            output_contains: opt_object(exp, "outputContains", &expect_ctx)?,
            withheld: opt_bool(exp, "withheld", &expect_ctx)?,
        },
        rows: super::scenario_assert::ExpectedRows {
            count: opt_usize(exp, "count", &expect_ctx)?,
            min_count: opt_usize(exp, "minCount", &expect_ctx)?,
        },
    })
}

fn reject_unknown_keys(obj: &RuntimeObject, allowed: &[&str], ctx: &str) -> Result<(), String> {
    let mut unknown: Vec<&str> = obj
        .keys()
        .map(String::as_str)
        .filter(|key| !allowed.contains(key))
        .collect();
    if unknown.is_empty() {
        return Ok(());
    }
    unknown.sort_unstable();
    let described: Vec<String> = unknown
        .iter()
        .map(|key| match suggest_field(key, allowed) {
            Some(cand) => format!("`{key}` (did you mean `{cand}`?)"),
            None => format!("`{key}`"),
        })
        .collect();
    Err(format!(
        "{ctx}: unknown field(s): {}. Valid fields: {}. {SCENARIO_HINT}",
        described.join(", "),
        allowed.join(", ")
    ))
}

fn field_alias_target(unknown: &str) -> Option<&'static str> {
    match unknown {
        "action" | "action_id" => Some("actionId"),
        "id" | "user" | "user_id" | "actorId" | "actor_id" => Some("userId"),
        "role" => Some("roles"),
        "kind" | "type" | "operation" => Some("op"),
        "key" | "idempotency_key" | "idemKey" => Some("idempotencyKey"),
        "args" | "params" | "payload" | "body" => Some("input"),
        "objectType" | "object_type" | "entity" => Some("type"),
        "objectId" | "object_id" => Some("id"),
        "clock" | "clock_ms" => Some("clockMs"),
        "base" | "base_packs" => Some("basePacks"),
        "expected_version" => Some("expectedVersion"),
        "refusal" | "refusal_code" => Some("refusalCode"),
        "diagnostic" | "diagnostic_code" => Some("diagnosticCode"),
        "min_definitions" => Some("minDefinitions"),
        "base_version" => Some("baseVersion"),
        "next_version" => Some("nextVersion"),
        "definitions_version" => Some("definitionsVersion"),
        "ripple_ids" => Some("rippleIds"),
        "assert_receipt" => Some("assertReceipt"),
        "output_contains" => Some("outputContains"),
        "min_count" => Some("minCount"),
        "orgId" | "org_id" => Some("org"),
        "envId" | "environmentId" | "environment_id" => Some("env"),
        _ => None,
    }
}

fn suggest_field<'a>(unknown: &str, allowed: &[&'a str]) -> Option<&'a str> {
    if let Some(target) = field_alias_target(unknown)
        && let Some(&matched) = allowed.iter().find(|&&cand| cand == target)
    {
        return Some(matched);
    }
    super::suggest::closest(unknown, allowed)
}

fn suggest_step_op(unknown: &str) -> Option<&'static str> {
    let aliased = match unknown {
        "call" | "call_action" | "invoke" => Some("action"),
        "get" | "read" | "fetch" => Some("get_object"),
        "list" | "query" | "query_objects" => Some("list_objects"),
        "clock" | "sleep" | "tick" => Some("advance_clock"),
        "definitions" => Some("defs"),
        "retain" | "receipt" | "retain_receipt" => Some("retain_function_receipt"),
        _ => None,
    };
    aliased.or_else(|| super::suggest::closest(unknown, VALID_STEP_OPS))
}

fn value_as_u64(val: &RuntimeValue) -> Option<u64> {
    let dec = val.as_decimal()?;
    if !dec.is_integer() {
        return None;
    }
    dec.canonical().parse::<u64>().ok()
}

fn req_string(obj: &RuntimeObject, key: &str, ctx: &str) -> Result<String, String> {
    match obj.get(key) {
        Some(RuntimeValue::String(text)) => Ok(text.clone()),
        Some(_) => Err(format!("{ctx}: `{key}` must be a string. {SCENARIO_HINT}")),
        None => Err(format!(
            "{ctx}: missing required `{key}` (a string). {SCENARIO_HINT}"
        )),
    }
}

fn opt_string(obj: &RuntimeObject, key: &str, ctx: &str) -> Result<Option<String>, String> {
    obj.get(key)
        .map(|v| {
            v.as_str()
                .map(str::to_owned)
                .ok_or_else(|| format!("{ctx}: `{key}` must be a string"))
        })
        .transpose()
}

fn opt_bool(obj: &RuntimeObject, key: &str, ctx: &str) -> Result<Option<bool>, String> {
    obj.get(key)
        .map(|v| {
            v.as_bool()
                .ok_or_else(|| format!("{ctx}: `{key}` must be a boolean"))
        })
        .transpose()
}

fn req_u64(obj: &RuntimeObject, key: &str, ctx: &str) -> Result<u64, String> {
    obj.get(key)
        .and_then(value_as_u64)
        .ok_or_else(|| format!("{ctx}: `{key}` must be a non-negative integer"))
}

fn opt_u64(obj: &RuntimeObject, key: &str, ctx: &str) -> Result<Option<u64>, String> {
    obj.get(key)
        .map(|v| {
            value_as_u64(v).ok_or_else(|| format!("{ctx}: `{key}` must be a non-negative integer"))
        })
        .transpose()
}

fn opt_usize(obj: &RuntimeObject, key: &str, ctx: &str) -> Result<Option<usize>, String> {
    opt_u64(obj, key, ctx)?
        .map(|n| {
            usize::try_from(n)
                .map_err(|err| format!("{ctx}: `{key}` exceeds platform usize: {err}"))
        })
        .transpose()
}

fn opt_string_vec(
    obj: &RuntimeObject,
    key: &str,
    ctx: &str,
) -> Result<Option<Vec<String>>, String> {
    let Some(val) = obj.get(key) else {
        return Ok(None);
    };
    let items = val
        .as_array()
        .ok_or_else(|| format!("{ctx}: `{key}` must be an array of strings"))?;
    items
        .iter()
        .enumerate()
        .map(|(idx, item)| {
            item.as_str()
                .map(str::to_owned)
                .ok_or_else(|| format!("{ctx}: `{key}[{idx}]` must be a string"))
        })
        .collect::<Result<Vec<_>, _>>()
        .map(Some)
}

fn opt_object(obj: &RuntimeObject, key: &str, ctx: &str) -> Result<Option<RuntimeObject>, String> {
    obj.get(key)
        .map(|v| {
            v.as_object()
                .cloned()
                .ok_or_else(|| format!("{ctx}: `{key}` must be a JSON object"))
        })
        .transpose()
}

fn parse_fork_step(obj: &RuntimeObject, ctx: &str) -> Result<ScenarioStep, String> {
    reject_unknown_keys(obj, &["op", "world", "atCommit", "steps"], ctx)?;
    let nodes = obj
        .get("steps")
        .and_then(RuntimeValue::as_array)
        .ok_or_else(|| format!("{ctx}: steps must be an array"))?;
    if nodes.is_empty() || nodes.len() > norn_api::scenarios::MAX_SCENARIO_CALLS {
        return Err(format!("{ctx}: a fork needs 1 to 256 steps"));
    }
    let mut steps = Vec::new();
    for (index, node) in nodes.iter().enumerate() {
        let context = format!("{ctx}.steps[{index}]");
        let fields = node
            .as_object()
            .ok_or_else(|| format!("{context}: expected a step"))?;
        steps.push(match fields.get("op").and_then(RuntimeValue::as_str) {
            Some("action") => {
                super::scenario::ForkStep::Action(parse_action_step(fields, &context)?)
            }
            Some("question") => {
                super::scenario::ForkStep::Question(parse_question_step(fields, &context)?)
            }
            _ => return Err(format!("{context}: expected a fork action or question")),
        });
    }
    Ok(ScenarioStep::Fork {
        world: req_string(obj, "world", ctx)?,
        at_commit: opt_u64(obj, "atCommit", ctx)?,
        steps,
    })
}

fn parse_question_step(
    obj: &RuntimeObject,
    ctx: &str,
) -> Result<Box<super::scenario::QuestionStep>, String> {
    reject_unknown_keys(
        obj,
        &["op", "actor", "org", "env", "question", "expect"],
        ctx,
    )?;
    let question = obj
        .get("question")
        .filter(|q| q.as_str().is_some() || q.as_object().is_some())
        .ok_or_else(|| format!("{ctx}: question requires a retained name or QuestionIR"))?
        .clone();
    Ok(Box::new(super::scenario::QuestionStep {
        question,
        actor: parse_opt_actor(obj, ctx)?,
        scope: parse_step_scope(obj, ctx)?,
        expect: parse_expect(
            obj,
            &["ok", "refusalCode", "diagnosticCode", "outputContains"],
            ctx,
        )?,
    }))
}
