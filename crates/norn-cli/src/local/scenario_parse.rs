//! Strict fail-closed parser for `norn test` declarative JSON scenarios.
//!
//! Decodes scenario files through [`norn_ir::RuntimeValue::from_json_text`] so
//! exact numeric/decimal tokens are preserved without `f64` rounding and
//! duplicate JSON keys are refused fail-closed.

use std::path::{Path, PathBuf};

use norn_api::local_cell::{FixtureDispatch, FixtureFault, LocalActor};
use norn_api::uploads::PinnedIngestRequest;
use norn_ir::{RuntimeObject, RuntimeValue};

use super::pack::{PackInput, read_runtime_json_file};
use super::scenario::{
    ActionStep, ApplyStep, AssertQuarantineStep, DefsStep, GetObjectStep, ListObjectsStep,
    PlanStep, RetainReceiptStep, Scenario, ScenarioStep, StepScope, TestArgs, UploadFixture,
    UploadStep,
};
use super::scenario_assert::StepExpect;

const MAX_SCENARIO_BYTES: &str = "16 MiB scenario file limit";
const SCENARIO_HINT: &str = "Run 'norn test --schema' or 'norn test --help' for an example.";
const PACK_EXAMPLE: &str = "Example: \"pack\": { \"source\": \"src/app.ts\" }.";
const VALID_STEP_OPS: &[&str] = &[
    "advance_clock",
    "defs",
    "plan",
    "apply",
    "action",
    "get_object",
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
    parse_scenario(
        path,
        &read_runtime_json_file(path, MAX_SCENARIO_BYTES)?,
        args,
    )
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
    let mut base_packs = args.pack.base.clone();
    if let Some(val) = obj.get("basePacks") {
        let items = val
            .as_array()
            .ok_or_else(|| format!("{}: `basePacks` must be an array of paths", path.display()))?;
        for (idx, item) in items.iter().enumerate() {
            let text = item.as_str().ok_or_else(|| {
                format!("{}: `basePacks[{idx}]` must be a string", path.display())
            })?;
            base_packs.push(resolve_rel(base_dir, text));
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
        source_path: path.to_path_buf(),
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
        "defs" => parse_defs_step(obj, ctx),
        "plan" => parse_plan_step(obj, base_dir, ctx),
        "apply" => parse_apply_step(obj, base_dir, ctx),
        "action" => parse_action_step(obj, ctx),
        "get_object" => parse_get_object_step(obj, ctx),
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

fn parse_action_step(obj: &RuntimeObject, ctx: &str) -> Result<ScenarioStep, String> {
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
    ];
    Ok(ScenarioStep::Action(Box::new(ActionStep {
        action_id: req_string(obj, "actionId", ctx)?,
        idempotency_key: req_string(obj, "idempotencyKey", ctx)?,
        actor: parse_opt_actor(obj, ctx)?,
        scope: parse_step_scope(obj, ctx)?,
        version: opt_u64(obj, "version", ctx)?,
        input,
        receipt_inputs,
        upload_inputs,
        expect: parse_expect(obj, &expect_keys, ctx)?,
    })))
}

fn parse_upload_step(obj: &RuntimeObject, ctx: &str) -> Result<ScenarioStep, String> {
    reject_unknown_keys(
        obj,
        &[
            "op",
            "actor",
            "org",
            "env",
            "fileName",
            "contentType",
            "sha256",
            "text",
            "base64",
            "file",
            "as",
            "mapping",
            "mappingSha256",
            "dataset",
            "source",
            "connectorInstance",
            "sourceVersion",
            "idColumn",
            "expect",
        ],
        ctx,
    )?;
    let fixture = match (
        opt_string(obj, "text", ctx)?,
        opt_string(obj, "base64", ctx)?,
        opt_string(obj, "file", ctx)?,
    ) {
        (Some(text), None, None) => UploadFixture::Text(text),
        (None, Some(encoded), None) => UploadFixture::Base64(encoded),
        (None, None, Some(path)) => UploadFixture::File(PathBuf::from(path)),
        _ => {
            return Err(format!(
                "{ctx}: upload needs exactly one of `text`, `base64` or `file`"
            ));
        }
    };
    let sha256 = req_string(obj, "sha256", ctx)?;
    if !is_lower_hex_sha256(&sha256) {
        return Err(format!("{ctx}: `sha256` must be 64 lowercase hex digits"));
    }
    let bind = opt_string(obj, "as", ctx)?;
    if bind.as_deref() == Some("") {
        return Err(format!("{ctx}: upload binding `as` must be nonempty"));
    }
    let ingest = parse_upload_ingest(obj, &sha256, ctx)?;
    Ok(ScenarioStep::Upload(Box::new(UploadStep {
        actor: parse_opt_actor(obj, ctx)?,
        scope: parse_step_scope(obj, ctx)?,
        file_name: req_string(obj, "fileName", ctx)?,
        content_type: req_string(obj, "contentType", ctx)?,
        fixture,
        sha256,
        bind,
        ingest,
        expect: parse_expect(
            obj,
            &["ok", "refusalCode", "diagnosticCode", "outputContains"],
            ctx,
        )?,
    })))
}

fn is_lower_hex_sha256(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f'))
}

fn parse_upload_ingest(
    obj: &RuntimeObject,
    sha256: &str,
    ctx: &str,
) -> Result<Option<PinnedIngestRequest>, String> {
    let mapping = opt_string(obj, "mapping", ctx)?;
    let mapping_sha256 = opt_string(obj, "mappingSha256", ctx)?;
    let dataset = opt_string(obj, "dataset", ctx)?;
    let source = opt_string(obj, "source", ctx)?;
    let connector_instance = opt_string(obj, "connectorInstance", ctx)?;
    let source_version = opt_string(obj, "sourceVersion", ctx)?;
    let id_column = opt_string(obj, "idColumn", ctx)?;
    let Some(mapping) = mapping else {
        if mapping_sha256.is_some()
            || dataset.is_some()
            || source.is_some()
            || connector_instance.is_some()
            || source_version.is_some()
            || id_column.is_some()
        {
            return Err(format!(
                "{ctx}: upload ingest options (`dataset`, `source`, `connectorInstance`, `mappingSha256`, `sourceVersion`, `idColumn`) require `mapping`"
            ));
        }
        return Ok(None);
    };
    if mapping.trim().is_empty() {
        return Err(format!("{ctx}: `mapping` must be nonempty"));
    }
    if let Some(pin) = &mapping_sha256
        && !is_lower_hex_sha256(pin)
    {
        return Err(format!(
            "{ctx}: `mappingSha256` must be 64 lowercase hex digits"
        ));
    }
    Ok(Some(PinnedIngestRequest {
        mapping,
        mapping_sha256,
        dataset,
        source,
        connector_instance,
        sha256: Some(sha256.to_owned()),
        source_version,
        id_column,
    }))
}

fn parse_retain_step(obj: &RuntimeObject, ctx: &str) -> Result<ScenarioStep, String> {
    let allowed = [
        "op",
        "as",
        "commandId",
        "runId",
        "authority",
        "manifest",
        "inputs",
        "pins",
        "deadlineMs",
        "result",
        "fault",
        "expect",
    ];
    reject_unknown_keys(obj, &allowed, ctx)?;
    let command_id = req_string(obj, "commandId", ctx)?;
    let fault = opt_string(obj, "fault", ctx)?
        .map(|name| {
            FixtureFault::parse(&name).ok_or_else(|| {
                format!(
                    "{ctx}: unknown `fault` `{name}`. Valid faults: {}",
                    FixtureFault::NAMES.join(", ")
                )
            })
        })
        .transpose()?;
    let result = opt_object(obj, "result", ctx)?.ok_or_else(|| {
        format!(
            "{ctx}: `result` is required: the summary the fixture executor reports. {SCENARIO_HINT}"
        )
    })?;
    Ok(ScenarioStep::RetainFunctionReceipt(Box::new(
        RetainReceiptStep {
            bind: opt_string(obj, "as", ctx)?,
            dispatch: FixtureDispatch {
                run_id: opt_string(obj, "runId", ctx)?.unwrap_or_else(|| command_id.clone()),
                command_id,
                authority: req_string(obj, "authority", ctx)?,
                manifest: req_string(obj, "manifest", ctx)?,
                inputs: opt_object(obj, "inputs", ctx)?.unwrap_or_default(),
                pins: parse_pins(obj, ctx)?,
                deadline_ms: opt_u64(obj, "deadlineMs", ctx)?
                    .unwrap_or(DEFAULT_RECEIPT_DEADLINE_MS),
                result,
                fault,
            },
            expect: parse_expect(obj, &["ok", "refusalCode", "diagnosticCode"], ctx)?,
        },
    )))
}

fn parse_pins(obj: &RuntimeObject, ctx: &str) -> Result<Vec<(String, String)>, String> {
    let Some(val) = obj.get("pins") else {
        return Ok(Vec::new());
    };
    let items = val
        .as_array()
        .ok_or_else(|| format!("{ctx}: `pins` must be an array of `type`/`id` objects"))?;
    items
        .iter()
        .enumerate()
        .map(|(idx, item)| {
            let pin_ctx = format!("{ctx}.pins[{idx}]");
            let pin = item
                .as_object()
                .ok_or_else(|| format!("{pin_ctx}: must be a JSON object"))?;
            reject_unknown_keys(pin, &["type", "id"], &pin_ctx)?;
            Ok((
                req_string(pin, "type", &pin_ctx)?,
                req_string(pin, "id", &pin_ctx)?,
            ))
        })
        .collect()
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
        "op", "type", "actor", "org", "env", "limit", "sort", "filter", "expect",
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
        query: super::scenario::ListObjectsQuery {
            limit,
            sort: opt_string(obj, "sort", ctx)?,
            filter,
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
    reject_unknown_keys(actor_obj, &["userId", "roles", "represents"], &actor_ctx)?;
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
