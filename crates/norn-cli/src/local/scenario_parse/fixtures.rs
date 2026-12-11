//! Parsing of upload and signed receipt fixture declarations.
use super::{
    ConnectorFaultExpect, ConnectorFaultStep, DEFAULT_RECEIPT_DEADLINE_MS, PathBuf,
    RetainReceiptStep, RuntimeObject, SCENARIO_HINT, ScenarioStep, UploadFixture, UploadStep,
    opt_bool, opt_object, opt_string, opt_u64, parse_expect, parse_opt_actor, parse_step_scope,
    reject_unknown_keys, req_string,
};
use norn_api::local_cell::{ConnectorFault, ConnectorFaultSpec, FixtureDispatch, FixtureFault};
use norn_api::uploads::PinnedIngestRequest;
use norn_ir::RuntimeValue;
pub(super) fn parse_upload_step(obj: &RuntimeObject, ctx: &str) -> Result<ScenarioStep, String> {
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

pub(super) fn parse_retain_step(obj: &RuntimeObject, ctx: &str) -> Result<ScenarioStep, String> {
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

pub(super) fn parse_connector_fault_step(
    obj: &RuntimeObject,
    ctx: &str,
) -> Result<ScenarioStep, String> {
    reject_unknown_keys(
        obj,
        &["op", "commandId", "fault", "payload", "result", "expect"],
        ctx,
    )?;
    let command_id = req_string(obj, "commandId", ctx)?;
    let fault_name = req_string(obj, "fault", ctx)?;
    let fault = ConnectorFault::parse(&fault_name).ok_or_else(|| {
        format!(
            "{ctx}: unknown connector `fault` `{fault_name}`. Valid faults: {}",
            ConnectorFault::NAMES.join(", ")
        )
    })?;
    let payload = opt_object(obj, "payload", ctx)?.unwrap_or_default();
    let result = opt_object(obj, "result", ctx)?
        .unwrap_or_else(|| RuntimeObject::from([("ok".to_owned(), RuntimeValue::Bool(true))]));
    let expect = if let Some(exp) = opt_object(obj, "expect", ctx)? {
        let exp_ctx = format!("{ctx}.expect");
        reject_unknown_keys(
            &exp,
            &["ok", "refusalCode", "remoteEffects", "localSettlements"],
            &exp_ctx,
        )?;
        let refusal_code = opt_string(&exp, "refusalCode", &exp_ctx)?;
        let ok = opt_bool(&exp, "ok", &exp_ctx)?.unwrap_or_else(|| refusal_code.is_none());
        ConnectorFaultExpect {
            ok,
            refusal_code,
            remote_effects: opt_u64(&exp, "remoteEffects", &exp_ctx)?.unwrap_or(1),
            local_settlements: opt_u64(&exp, "localSettlements", &exp_ctx)?.unwrap_or(1),
        }
    } else {
        ConnectorFaultExpect::default()
    };
    Ok(ScenarioStep::ConnectorFault(Box::new(ConnectorFaultStep {
        spec: ConnectorFaultSpec {
            command_id,
            fault,
            payload,
            result,
        },
        expect,
    })))
}

pub(super) fn parse_question_step(
    obj: &RuntimeObject,
    ctx: &str,
) -> Result<Box<crate::local::scenario::QuestionStep>, String> {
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
    Ok(Box::new(crate::local::scenario::QuestionStep {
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

pub(super) fn parse_actor_attributes(
    val: &RuntimeValue,
    actor_ctx: &str,
) -> Result<std::collections::BTreeMap<String, norn_api::principal::AttrValue>, String> {
    use norn_api::principal::AttrValue;
    let obj = val
        .as_object()
        .ok_or_else(|| format!("{actor_ctx}.attributes: must be a JSON object"))?;
    if obj.len() > norn_api::principal::MAX_PRINCIPAL_ATTRIBUTES {
        return Err(format!(
            "{actor_ctx}.attributes: exceeds maximum of {} attributes",
            norn_api::principal::MAX_PRINCIPAL_ATTRIBUTES
        ));
    }
    let mut out = std::collections::BTreeMap::new();
    for (key, item) in obj {
        if !norn_api::principal::is_valid_principal_attribute_name(key) {
            return Err(format!(
                "{actor_ctx}.attributes.{key}: invalid or reserved principal attribute name"
            ));
        }
        let attr = match item {
            RuntimeValue::Bool(flag) => AttrValue::Bool(*flag),
            RuntimeValue::Number(num) => {
                let parsed = item.as_i64().filter(|_| num.is_integer()).ok_or_else(|| {
                    format!("{actor_ctx}.attributes.{key}: numeric attribute must be an integer")
                })?;
                AttrValue::Long(parsed)
            }
            RuntimeValue::String(text) => AttrValue::String(text.clone()),
            RuntimeValue::Array(items) => {
                let mut strings = Vec::with_capacity(items.len());
                for (idx, elem) in items.iter().enumerate() {
                    let s = elem.as_str().ok_or_else(|| {
                        format!("{actor_ctx}.attributes.{key}[{idx}]: set elements must be strings")
                    })?;
                    strings.push(AttrValue::String(s.to_owned()));
                }
                AttrValue::Set(strings)
            }
            RuntimeValue::Null | RuntimeValue::Object(_) => {
                return Err(format!(
                    "{actor_ctx}.attributes.{key}: must be a string, integer, boolean, or string array"
                ));
            }
        };
        if !norn_api::principal::is_valid_principal_attribute_value(&attr) {
            return Err(format!(
                "{actor_ctx}.attributes.{key}: attribute value exceeds bounds or contains control characters"
            ));
        }
        out.insert(key.to_owned(), attr);
    }
    Ok(out)
}
