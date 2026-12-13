use norn_checker::ReceiptSources;
use norn_ir::RuntimeValue;
use norn_ir::canonical::{JsonValue as ExactJson, parse_json_tokens};
use norn_ui_checker::check_artifact_set_with_flow_source_map;

use super::{
    AbiError, ArtifactEnvelope, CHECK_FORMAT, ContextInput, Diagnostic, EntityArtifactSetContext,
    ResourceLimitProfile, TenantLayer, Value, decode_context, decode_envelopes,
    diagnostics_to_json, envelopes_or_invalid, invalid, json, parse_array, parse_context,
};

/// Check a candidate artifact set and issue its receipt
/// (`norn_ui_checker::check_artifact_set_with_flow_source_map`).
///
/// `artifacts_json` is a JSON array of artifact envelopes. `context_json` is
/// `null` or an object with the optional members `base` (the installed base
/// layer: an array of envelopes), `registry` (registry value type names a
/// `ref` may name), `tenant` (`{"tenantId", "namespace"}` when the artifacts
/// are a tenant layer), `limits` (a resource-limit profile; default
/// `norn.limits/1`), and `flowSourceMap` (an optional checked, non-executable
/// authoring projection).
///
/// Returns `{"format", "admitted", "diagnostics", "receipt",
/// "receiptSha256"}`: `diagnostics` is the `norn-checker/diagnostics@1`
/// document, `receipt` the `norn-checker/receipt@2` document when the map is
/// absent and `@3` when present. When an artifact is not a decodable envelope,
/// `diagnostics` holds the decode findings and `receipt`/`receiptSha256` are
/// `null` (fail closed). Composition refusals may carry advisory
/// `bindingObligations` outside the receipt. Each proposal is a candidate
/// for explicit review and conveys no execution authority.
///
/// # Errors
///
/// [`AbiError`] when an argument is not JSON of that shape, a base envelope
/// does not decode, or the receipt cannot be issued.
pub fn check_artifact_set_json(
    artifacts_json: &str,
    context_json: &str,
) -> Result<String, AbiError> {
    let request = match shared_request(artifacts_json, context_json) {
        Some(request) => request,
        None => match legacy_request(artifacts_json, context_json)? {
            Ok(request) => request,
            Err(findings) => return Ok(refused(&findings)),
        },
    };
    let limits = request
        .context
        .limits
        .unwrap_or_else(ResourceLimitProfile::norn_limits_v1);
    let tenant = request.context.tenant.as_ref().map(|tenant| TenantLayer {
        tenant_id: &tenant.tenant_id,
        namespace: &tenant.namespace,
    });
    let sources = ReceiptSources::new(&request.artifacts, &request.base).map_err(receipt_error)?;
    let checked = check_artifact_set_with_flow_source_map(
        &sources,
        &EntityArtifactSetContext {
            registry: &request.context.registry,
            base: request
                .preflight_base
                .as_deref()
                .unwrap_or_else(|| sources.base()),
            tenant,
        },
        &limits,
        request.context.flow_source_map.as_ref(),
    )
    .map_err(receipt_error)?;
    let bytes = checked.receipt.canonical_json().map_err(receipt_error)?;
    let receipt: Value = serde_json::from_slice(&bytes).map_err(receipt_error)?;
    let sha256 = checked.receipt.content_sha256().map_err(receipt_error)?;
    let mut output = json!({
        "format": CHECK_FORMAT,
        "admitted": checked.receipt.admitted,
        "diagnostics": diagnostics_to_json(&checked.diagnostics),
        "receipt": receipt,
        "receiptSha256": sha256,
    });
    if !checked.receipt.admitted
        && checked
            .diagnostics
            .iter()
            .any(|finding| finding.code.as_str().starts_with("core.composition."))
    {
        let review = norn_checker::artifact_set::review_pack_bindings(
            sources.artifacts(),
            request
                .preflight_base
                .as_deref()
                .unwrap_or_else(|| sources.base()),
        );
        if !review.obligations.is_empty()
            && let Some(map) = output.as_object_mut()
        {
            map.insert(
                "bindingObligations".into(),
                serde_json::to_value(review.obligations).map_err(receipt_error)?,
            );
        }
    }
    Ok(crate::abi_json(output))
}

struct Request {
    artifacts: Vec<RuntimeValue>,
    base: Vec<RuntimeValue>,
    preflight_base: Option<Vec<ArtifactEnvelope>>,
    context: ContextInput,
}

fn receipt_error(error: impl std::fmt::Display) -> AbiError {
    AbiError::Receipt(error.to_string())
}

fn refused(findings: &[Diagnostic]) -> String {
    crate::abi_json(json!({
        "format": CHECK_FORMAT,
        "admitted": false,
        "diagnostics": diagnostics_to_json(findings),
        "receipt": null,
        "receiptSha256": null,
    }))
}

fn legacy_request(
    artifacts: &str,
    context: &str,
) -> Result<Result<Request, Vec<Diagnostic>>, AbiError> {
    let candidate_values = parse_array("artifacts", artifacts)?;
    let options = parse_context(context)?;
    let preflight_base = envelopes_or_invalid("context.base", &options.base)?;
    if let Err(findings) = decode_envelopes(&candidate_values) {
        return Ok(Err(findings));
    }
    let RuntimeValue::Array(artifacts) =
        RuntimeValue::from_json_text(artifacts).map_err(receipt_error)?
    else {
        return Err(invalid("artifacts", "expected array"));
    };
    let context_value = RuntimeValue::from_json_text(context).map_err(receipt_error)?;
    Ok(Ok(Request {
        artifacts,
        base: base_values(context_value),
        preflight_base: Some(preflight_base),
        context: options,
    }))
}

fn base_values(context: RuntimeValue) -> Vec<RuntimeValue> {
    let RuntimeValue::Object(mut object) = context else {
        return Vec::new();
    };
    match object.remove("base") {
        Some(RuntimeValue::Array(base)) => base,
        Some(
            RuntimeValue::Null
            | RuntimeValue::Bool(_)
            | RuntimeValue::Number(_)
            | RuntimeValue::String(_)
            | RuntimeValue::Object(_),
        )
        | None => Vec::new(),
    }
}

fn shared_request(artifacts: &str, context: &str) -> Option<Request> {
    let (context_value, exact_context, same_base) = parse_source(context)?;
    let mut context = decode_context(context_value).ok()?;
    let base = decode_envelopes(&std::mem::take(&mut context.base)).ok()?;
    let (candidate_values, exact, _) = parse_source(artifacts)?;
    let (Value::Array(candidate_values), RuntimeValue::Array(artifacts)) =
        (candidate_values, exact)
    else {
        return None;
    };
    decode_envelopes(&candidate_values).ok()?;
    let stable = same_base
        && !base
            .iter()
            .any(|artifact| artifact.kind() == norn_ir::ArtifactKind::Rule);
    Some(Request {
        artifacts,
        base: base_values(exact_context),
        preflight_base: (!stable).then_some(base),
        context,
    })
}

/// Project both views in one document parse. Only use this path when
/// the number tokens fit the verbatim parser's aggregate expansion budget.
fn parse_source(text: &str) -> Option<(Value, RuntimeValue, bool)> {
    if text.len() > 1024 * 1024 {
        return None;
    }
    let mut canonical = true;
    let (wire, exact) = project(parse_json_tokens(text).ok()?, 0, &mut canonical)?;
    Some((wire, exact, canonical))
}

/// Keep the fast path within both parsers' depth limits. Deeper inputs
/// preserve the original parser's diagnostics and error precedence.
fn project(value: ExactJson, depth: usize, canonical: &mut bool) -> Option<(Value, RuntimeValue)> {
    if depth > 64 {
        return None;
    }
    Some(match value {
        ExactJson::Null => (Value::Null, RuntimeValue::Null),
        ExactJson::Bool(value) => (Value::Bool(value), RuntimeValue::Bool(value)),
        ExactJson::String(value) => {
            *canonical &= value.is_ascii();
            (Value::String(value.clone()), RuntimeValue::String(value))
        }
        ExactJson::Number(token) => {
            let exact = RuntimeValue::from_json_text(&token).ok()?;
            let number = exact.as_decimal()?.canonical();
            if number.len() > token.len() {
                return None;
            }
            *canonical &= number == token;
            (serde_json::from_str(&token).ok()?, exact)
        }
        ExactJson::Array(items) => {
            let (wire, exact) = items
                .into_iter()
                .map(|item| project(item, depth.saturating_add(1), canonical))
                .collect::<Option<Vec<_>>>()?
                .into_iter()
                .unzip();
            (Value::Array(wire), RuntimeValue::Array(exact))
        }
        ExactJson::Object(items) => {
            let mut wire = serde_json::Map::new();
            let mut exact = norn_ir::RuntimeObject::new();
            for (key, value) in items {
                *canonical &= key.is_ascii();
                let (wire_value, exact_value) = project(value, depth.saturating_add(1), canonical)?;
                wire.insert(key.clone(), wire_value);
                exact.insert(key, exact_value);
            }
            (Value::Object(wire), RuntimeValue::Object(exact))
        }
    })
}
