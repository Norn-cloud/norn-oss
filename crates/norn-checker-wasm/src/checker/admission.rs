use std::collections::BTreeMap;

use norn_checker::{
    ReceiptSources, SourceSpan, decode_artifact_json_owned, json_source_span_entry,
};
use norn_ir::RuntimeValue;
use norn_ir::canonical::{JsonValue as ExactJson, parse_json_tokens};
use norn_ui_checker::check_artifact_set_with_receipt;

use super::{
    AbiError, ArtifactEnvelope, CHECK_FORMAT, ContextInput, Diagnostic, EntityArtifactSetContext,
    ResourceLimitProfile, TenantLayer, Value, decode_context, decode_envelopes,
    diagnostics_to_json, envelopes_or_invalid, invalid, json, parse_array, parse_context,
};

#[doc = " Check a candidate artifact set and issue its receipt"]
#[doc = " (`norn_ui_checker::check_artifact_set_with_flow_source_map`)."]
#[doc = ""]
#[doc = " `artifacts_json` is a JSON array of artifact envelopes. `context_json` is"]
#[doc = " `null` or an object with the optional members `base` (the installed base"]
#[doc = " layer: an array of envelopes), `registry` (registry value type names a"]
#[doc = " `ref` may name), `tenant` (`{\"tenantId\", \"namespace\"}` when the artifacts"]
#[doc = " are a tenant layer), `limits` (a resource-limit profile; default"]
#[doc = " `norn.limits/1`), and `flowSourceMap` (an optional checked, non-executable"]
#[doc = " authoring projection)."]
#[doc = ""]
#[doc = " Returns `{\"format\", \"admitted\", \"diagnostics\", \"receipt\","]
#[doc = " \"receiptSha256\"}`: `diagnostics` is the `norn-checker/diagnostics@1`"]
#[doc = " document, `receipt` the `norn-checker/receipt@2` document when the map is"]
#[doc = " absent and `@3` when present. When an artifact is not a decodable envelope,"]
#[doc = " `diagnostics` holds the decode findings and `receipt`/`receiptSha256` are"]
#[doc = " `null` (fail closed). Composition refusals may carry advisory"]
#[doc = " `bindingObligations` outside the receipt. Each proposal is a candidate"]
#[doc = " for explicit review and conveys no execution authority."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = ""]
#[doc = " [`AbiError`] when an argument is not JSON of that shape, a base envelope"]
#[doc = " does not decode, or the receipt cannot be issued."]
pub fn check_artifact_set_json(
    artifacts_json: &str,
    context_json: &str,
) -> Result<String, AbiError> {
    let (sources, preflight_base, context) = if let Some(fast) =
        fast_request(artifacts_json, context_json)
    {
        let sources = ReceiptSources::from_decoded(fast.artifacts, fast.base, fast.source_spans)
            .map_err(receipt_error)?;
        (sources, None, fast.context)
    } else {
        let request = match legacy_request(artifacts_json, context_json)? {
            Ok(request) => request,
            Err(findings) => return Ok(refused(&findings)),
        };
        let sources =
            ReceiptSources::new(&request.artifacts, &request.base).map_err(receipt_error)?;
        (sources, request.preflight_base, request.context)
    };
    let limits = context
        .limits
        .unwrap_or_else(ResourceLimitProfile::norn_limits_v1);
    let tenant = context.tenant.as_ref().map(|tenant| TenantLayer {
        tenant_id: &tenant.tenant_id,
        namespace: &tenant.namespace,
    });
    let checked = check_artifact_set_with_receipt(
        &sources,
        &EntityArtifactSetContext {
            registry: &context.registry,
            base: preflight_base.as_deref().unwrap_or_else(|| sources.base()),
            tenant,
        },
        &limits,
    )
    .map_err(receipt_error)?;
    let (receipt_bytes, sha256) = checked
        .receipt
        .canonical_json_and_sha256()
        .map_err(receipt_error)?;
    let receipt_str = String::from_utf8(receipt_bytes).map_err(receipt_error)?;
    let diagnostics_str = crate::abi_json(diagnostics_to_json(&checked.diagnostics));
    let format_str = serde_json::to_string(CHECK_FORMAT).map_err(receipt_error)?;
    let sha_str = serde_json::to_string(&sha256).map_err(receipt_error)?;
    let mut output = String::with_capacity(
        diagnostics_str
            .len()
            .saturating_add(receipt_str.len())
            .saturating_add(160),
    );
    output.push_str("{\"admitted\":");
    output.push_str(if checked.receipt.admitted {
        "true"
    } else {
        "false"
    });
    output.push_str(",\"diagnostics\":");
    output.push_str(&diagnostics_str);
    output.push_str(",\"format\":");
    output.push_str(&format_str);
    output.push_str(",\"receipt\":");
    output.push_str(&receipt_str);
    output.push_str(",\"receiptSha256\":");
    output.push_str(&sha_str);
    output.push('}');
    Ok(output)
}

struct FastRequest {
    artifacts: Vec<ArtifactEnvelope>,
    base: Vec<ArtifactEnvelope>,
    source_spans: BTreeMap<String, SourceSpan>,
    context: ContextInput,
}

struct LegacyRequest {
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
) -> Result<Result<LegacyRequest, Vec<Diagnostic>>, AbiError> {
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
    Ok(Ok(LegacyRequest {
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

#[doc = " Decode-once fast path for canonical ASCII JSON inputs: consumes `ExactJson` into"]
#[doc = " `Value` without string clones or parallel `RuntimeValue` trees, then decodes"]
#[doc = " envelopes directly into `ReceiptSources::from_decoded` with zero re-serialization."]
fn fast_request(artifacts: &str, context: &str) -> Option<FastRequest> {
    let context_value = parse_canonical_value(context)?;
    let mut context = decode_context(context_value).ok()?;
    let base_values = std::mem::take(&mut context.base);
    let mut base = Vec::with_capacity(base_values.len());
    for value in base_values {
        base.push(decode_artifact_json_owned(value).ok()?);
    }

    let Value::Array(candidate_values) = parse_canonical_value(artifacts)? else {
        return None;
    };
    let mut source_spans = BTreeMap::new();
    let mut decoded_artifacts = Vec::with_capacity(candidate_values.len());
    for value in candidate_values {
        if let Some((id, span)) = json_source_span_entry(&value) {
            source_spans.insert(id, span);
        }
        decoded_artifacts.push(decode_artifact_json_owned(value).ok()?);
    }

    Some(FastRequest {
        artifacts: decoded_artifacts,
        base,
        source_spans,
        context,
    })
}

#[doc = " Parse JSON once via the Norn1 token parser and move directly into `serde_json::Value`"]
#[doc = " when every string is ASCII and every number token is already canonical Norn1 decimal."]
#[doc = " Returns `None` on non-canonical inputs or limits so the caller falls back to `legacy_request`."]
fn parse_canonical_value(text: &str) -> Option<Value> {
    if text.len() > 1024 * 1024 {
        return None;
    }
    project_canonical(parse_json_tokens(text).ok()?, 0)
}

fn is_canonical_small_int(token: &str) -> bool {
    let bytes = token.as_bytes();
    let digits = match bytes.first() {
        Some(b'-') => {
            let rest = bytes.get(1..).unwrap_or(&[]);
            if rest.is_empty() || rest.first() == Some(&b'0') {
                return false;
            }
            rest
        }
        Some(_) => bytes,
        None => return false,
    };
    if digits.is_empty() || digits.len() > 18 {
        return false;
    }
    if digits.len() > 1 && digits.first() == Some(&b'0') {
        return false;
    }
    digits.iter().all(u8::is_ascii_digit)
}

fn project_canonical(value: ExactJson, depth: usize) -> Option<Value> {
    if depth > 64 {
        return None;
    }
    Some(match value {
        ExactJson::Null => Value::Null,
        ExactJson::Bool(flag) => Value::Bool(flag),
        ExactJson::String(text) => {
            if !text.is_ascii() {
                return None;
            }
            Value::String(text)
        }
        ExactJson::Number(token) => {
            if is_canonical_small_int(&token)
                && let Ok(int) = token.parse::<i64>()
            {
                Value::Number(int.into())
            } else {
                let exact = RuntimeValue::from_json_text(&token).ok()?;
                let number = exact.as_decimal()?.canonical();
                if number != token {
                    return None;
                }
                serde_json::from_str(&token).ok()?
            }
        }
        ExactJson::Array(items) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                out.push(project_canonical(item, depth.saturating_add(1))?);
            }
            Value::Array(out)
        }
        ExactJson::Object(items) => {
            let mut map = serde_json::Map::new();
            for (key, item) in items {
                if !key.is_ascii() {
                    return None;
                }
                let projected = project_canonical(item, depth.saturating_add(1))?;
                map.insert(key, projected);
            }
            Value::Object(map)
        }
    })
}
