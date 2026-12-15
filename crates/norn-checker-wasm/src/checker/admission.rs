use std::collections::BTreeMap;

use norn_checker::{ReceiptSources, SourceSpan};
use norn_ir::RuntimeValue;
use norn_ir::canonical::{HashProfile, JsonValue as ExactJson, parse_json_tokens};
use norn_ui_checker::check_artifact_set_with_flow_source_map_and_json;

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
    let sources = match request.sources {
        RequestSources::Decoded {
            artifacts,
            base,
            source_spans,
        } => ReceiptSources::from_decoded(artifacts, base, source_spans).map_err(receipt_error)?,
        RequestSources::Raw { artifacts, base } => {
            ReceiptSources::new(&artifacts, &base).map_err(receipt_error)?
        }
    };
    let base_slice = request
        .preflight_base
        .as_deref()
        .unwrap_or_else(|| sources.base());
    let (checked, diagnostics_json) = check_artifact_set_with_flow_source_map_and_json(
        &sources,
        &EntityArtifactSetContext {
            registry: &request.context.registry,
            base: base_slice,
            tenant,
        },
        &limits,
        request.context.flow_source_map.as_ref(),
    )
    .map_err(receipt_error)?;
    let bytes = checked.receipt.canonical_json().map_err(receipt_error)?;
    let receipt_str = std::str::from_utf8(&bytes).map_err(receipt_error)?;
    let sha256 = HashProfile::Norn1.hash_canonical_bytes(&bytes);
    let diagnostics_str = crate::abi_json(diagnostics_json);
    let obligations_str = if !checked.receipt.admitted
        && checked
            .diagnostics
            .iter()
            .any(|finding| finding.code.as_str().starts_with("core.composition."))
    {
        let review =
            norn_checker::artifact_set::review_pack_bindings(sources.artifacts(), base_slice);
        if review.obligations.is_empty() {
            None
        } else {
            let value = serde_json::to_value(review.obligations).map_err(receipt_error)?;
            Some(crate::abi_json(value))
        }
    } else {
        None
    };
    let mut output = String::with_capacity(
        diagnostics_str
            .len()
            .saturating_add(receipt_str.len())
            .saturating_add(obligations_str.as_deref().map_or(0, str::len))
            .saturating_add(192),
    );
    output.push_str("{\"admitted\":");
    output.push_str(if checked.receipt.admitted {
        "true"
    } else {
        "false"
    });
    if let Some(obligations) = &obligations_str {
        output.push_str(",\"bindingObligations\":");
        output.push_str(obligations);
    }
    output.push_str(",\"diagnostics\":");
    output.push_str(&diagnostics_str);
    output.push_str(",\"format\":\"");
    output.push_str(CHECK_FORMAT);
    output.push_str("\",\"receipt\":");
    output.push_str(receipt_str);
    output.push_str(",\"receiptSha256\":\"");
    output.push_str(&sha256);
    output.push_str("\"}");
    Ok(output)
}

enum RequestSources {
    Decoded {
        artifacts: Vec<ArtifactEnvelope>,
        base: Vec<ArtifactEnvelope>,
        source_spans: BTreeMap<String, SourceSpan>,
    },
    Raw {
        artifacts: Vec<RuntimeValue>,
        base: Vec<RuntimeValue>,
    },
}

struct Request {
    sources: RequestSources,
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
        sources: RequestSources::Raw {
            artifacts,
            base: base_values(context_value),
        },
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
    let context_value = parse_wire_source(context)?;
    let mut context = decode_context(context_value).ok()?;
    let base = decode_envelopes(&std::mem::take(&mut context.base)).ok()?;
    let Value::Array(candidate_values) = parse_wire_source(artifacts)? else {
        return None;
    };
    let source_spans = candidate_values
        .iter()
        .filter_map(json_artifact_source_span)
        .collect();
    let artifacts = decode_envelopes(&candidate_values).ok()?;
    Some(Request {
        sources: RequestSources::Decoded {
            artifacts,
            base,
            source_spans,
        },
        preflight_base: None,
        context,
    })
}

fn json_artifact_source_span(document: &Value) -> Option<(String, SourceSpan)> {
    let id = document.get("artifactId")?.as_str()?;
    let span = document.pointer("/provenance/sourceSpan")?;
    let start = usize::try_from(span.get("start")?.as_u64()?).ok()?;
    let end = usize::try_from(span.get("end")?.as_u64()?).ok()?;
    (start <= end).then(|| (id.to_owned(), SourceSpan { start, end }))
}

/// Project the wire view in one exact-token parse, enforcing the verbatim
/// parser's decimal and depth budgets without building a duplicate
/// `RuntimeValue` tree.
fn parse_wire_source(text: &str) -> Option<Value> {
    if text.len() > 1024 * 1024 {
        return None;
    }
    project_wire(parse_json_tokens(text).ok()?, 0)
}

/// Keep the fast path within both parsers' depth limits. Deeper inputs
/// preserve the original parser's diagnostics and error precedence.
fn project_wire(value: ExactJson, depth: usize) -> Option<Value> {
    if depth > 64 {
        return None;
    }
    Some(match value {
        ExactJson::Null => Value::Null,
        ExactJson::Bool(value) => Value::Bool(value),
        ExactJson::String(value) => Value::String(value),
        ExactJson::Number(token) => {
            let exact = RuntimeValue::from_json_text(&token).ok()?;
            let number = exact.as_decimal()?.canonical();
            if number.len() > token.len() {
                return None;
            }
            serde_json::from_str(&token).ok()?
        }
        ExactJson::Array(items) => Value::Array(
            items
                .into_iter()
                .map(|item| project_wire(item, depth.saturating_add(1)))
                .collect::<Option<Vec<_>>>()?,
        ),
        ExactJson::Object(items) => {
            let mut wire = serde_json::Map::with_capacity(items.len());
            for (key, value) in items {
                wire.insert(key, project_wire(value, depth.saturating_add(1))?);
            }
            Value::Object(wire)
        }
    })
}
