//! Parsed representation of a stored checker receipt.

use norn_ir::FlowSourceMap;

use super::{
    ArtifactRef, ArtifactSetRef, CHECKER_NAME, FLOW_SOURCE_MAP_RECEIPT_FORMAT,
    LAW_ENROLLMENT_RECEIPT_FORMAT, LEGACY_RECEIPT_FORMAT, RECEIPT_FORMAT, ReceiptError,
    invalid_receipt, is_lower_hex_sha256,
};

#[derive(Debug)]
pub(super) struct StoredReceiptExtensions {
    pub(super) identifier_profile: Option<String>,
    pub(super) flow_source_map: Option<FlowSourceMap>,
    pub(super) law_enrollment: Option<serde_json::Value>,
}

#[derive(Debug)]
pub(super) struct StoredReceipt {
    pub(super) format: String,
    pub(super) checker_version: String,
    pub(super) expr_profile: String,
    pub(super) artifact_set: ArtifactSetRef,
    pub(super) limit_profile: StoredProfileRef,
    pub(super) type_env: Option<StoredProfileRef>,
    pub(super) diagnostics_errors: u64,
    pub(super) diagnostics_sha256: String,
    pub(super) admitted: bool,
    pub(super) extensions: StoredReceiptExtensions,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct StoredProfileRef {
    pub(super) id: String,
    pub(super) version: u32,
    pub(super) sha256: String,
}

pub(super) fn parse_stored_receipt(
    value: &serde_json::Value,
) -> Result<StoredReceipt, ReceiptError> {
    let object = exact_object(
        value,
        "receipt",
        &[
            "format",
            "checker",
            "artifactSet",
            "limitProfile",
            "exprProfile",
            "diagnostics",
            "admitted",
        ],
        &[
            "typeEnv",
            "identifierProfile",
            "flowSourceMap",
            "lawEnrollment",
        ],
    )?;
    let format = required_string(object, "format", "receipt")?;
    let identifier_profile = object
        .get("identifierProfile")
        .map(|value| {
            value
                .as_str()
                .map(str::to_owned)
                .ok_or_else(|| invalid_receipt("receipt.identifierProfile must be a string"))
        })
        .transpose()?;
    let flow_source_map = object
        .get("flowSourceMap")
        .map(|value| {
            serde_json::from_value(value.clone()).map_err(|error| {
                invalid_receipt(format!("receipt.flowSourceMap is invalid: {error}"))
            })
        })
        .transpose()?;
    let law_enrollment = object.get("lawEnrollment").cloned();
    validate_stored_receipt_format(
        &format,
        identifier_profile.as_deref(),
        flow_source_map.as_ref(),
        law_enrollment.as_ref(),
    )?;
    let checker = exact_object(
        required_value(object, "checker", "receipt")?,
        "receipt.checker",
        &["name", "version"],
        &[],
    )?;
    let checker_name = required_string(checker, "name", "receipt.checker")?;
    if checker_name != CHECKER_NAME {
        return Err(invalid_receipt(format!(
            "receipt checker name must be {CHECKER_NAME:?}"
        )));
    }

    let artifact_set = parse_artifact_set(required_value(object, "artifactSet", "receipt")?)?;
    let limit_profile = parse_profile_ref(
        required_value(object, "limitProfile", "receipt")?,
        "receipt.limitProfile",
    )?;
    let type_env = object
        .get("typeEnv")
        .map(|value| parse_profile_ref(value, "receipt.typeEnv"))
        .transpose()?;
    let diagnostics = exact_object(
        required_value(object, "diagnostics", "receipt")?,
        "receipt.diagnostics",
        &["count", "errors", "sha256"],
        &[],
    )?;
    let diagnostics_count = required_u64(diagnostics, "count", "receipt.diagnostics")?;
    let diagnostics_errors = required_u64(diagnostics, "errors", "receipt.diagnostics")?;
    if diagnostics_errors > diagnostics_count {
        return Err(invalid_receipt(
            "receipt diagnostics error count exceeds its total count",
        ));
    }
    let diagnostics_sha256 = required_string(diagnostics, "sha256", "receipt.diagnostics")?;
    if !is_lower_hex_sha256(&diagnostics_sha256) {
        return Err(invalid_receipt(
            "diagnostics hash must be 64 lowercase hexadecimal characters",
        ));
    }

    Ok(StoredReceipt {
        format,
        checker_version: required_string(checker, "version", "receipt.checker")?,
        expr_profile: required_string(object, "exprProfile", "receipt")?,
        artifact_set,
        limit_profile,
        type_env,
        diagnostics_errors,
        diagnostics_sha256,
        admitted: required_bool(object, "admitted", "receipt")?,
        extensions: StoredReceiptExtensions {
            identifier_profile,
            flow_source_map,
            law_enrollment,
        },
    })
}

fn validate_stored_receipt_format(
    format: &str,
    identifier_profile: Option<&str>,
    flow_source_map: Option<&FlowSourceMap>,
    law_enrollment: Option<&serde_json::Value>,
) -> Result<(), ReceiptError> {
    if format == LAW_ENROLLMENT_RECEIPT_FORMAT {
        if identifier_profile.is_none()
            || law_enrollment.is_none_or(|value| value.as_array().is_none_or(Vec::is_empty))
        {
            return Err(invalid_receipt(
                "receipt@4 requires identifierProfile and nonempty lawEnrollment",
            ));
        }
    } else if law_enrollment.is_some() {
        return Err(invalid_receipt("lawEnrollment requires receipt@4"));
    }
    match format {
        LEGACY_RECEIPT_FORMAT if identifier_profile.is_some() || flow_source_map.is_some() => {
            return Err(invalid_receipt(
                "receipt@1 cannot contain identifierProfile or flowSourceMap",
            ));
        }
        RECEIPT_FORMAT if identifier_profile.is_none() || flow_source_map.is_some() => {
            return Err(invalid_receipt(
                "receipt@2 requires identifierProfile and must not contain flowSourceMap",
            ));
        }
        FLOW_SOURCE_MAP_RECEIPT_FORMAT
            if identifier_profile.is_none() || flow_source_map.is_none() =>
        {
            return Err(invalid_receipt(
                "receipt@3 requires identifierProfile and flowSourceMap",
            ));
        }
        _ => {}
    }
    Ok(())
}

fn parse_artifact_set(value: &serde_json::Value) -> Result<ArtifactSetRef, ReceiptError> {
    let object = exact_object(
        value,
        "receipt.artifactSet",
        &["artifacts", "base", "sha256"],
        &[],
    )?;
    let artifacts = parse_artifact_refs(
        required_value(object, "artifacts", "receipt.artifactSet")?,
        "receipt.artifactSet.artifacts",
    )?;
    let base = parse_artifact_refs(
        required_value(object, "base", "receipt.artifactSet")?,
        "receipt.artifactSet.base",
    )?;
    let sha256 = required_string(object, "sha256", "receipt.artifactSet")?;
    if !is_lower_hex_sha256(&sha256) {
        return Err(invalid_receipt(
            "artifact-set hash must be 64 lowercase hexadecimal characters",
        ));
    }
    Ok(ArtifactSetRef {
        artifacts,
        base,
        sha256,
    })
}

fn parse_artifact_refs(
    value: &serde_json::Value,
    what: &str,
) -> Result<Vec<ArtifactRef>, ReceiptError> {
    let values = value
        .as_array()
        .ok_or_else(|| invalid_receipt(format!("{what} must be an array")))?;
    values
        .iter()
        .enumerate()
        .map(|(index, value)| {
            let path = format!("{what}[{index}]");
            let object = exact_object(value, &path, &["artifactId", "version", "sha256"], &[])?;
            let artifact_id = required_string(object, "artifactId", &path)?;
            let version = required_string(object, "version", &path)?;
            let sha256 = required_string(object, "sha256", &path)?;
            if !is_lower_hex_sha256(&sha256) {
                return Err(invalid_receipt(format!(
                    "{path}.sha256 must be 64 lowercase hexadecimal characters"
                )));
            }
            Ok(ArtifactRef {
                artifact_id,
                version,
                sha256,
            })
        })
        .collect()
}

fn parse_profile_ref(
    value: &serde_json::Value,
    what: &str,
) -> Result<StoredProfileRef, ReceiptError> {
    let object = exact_object(value, what, &["id", "version", "sha256"], &[])?;
    let id = required_string(object, "id", what)?;
    let version = required_u64(object, "version", what)?;
    let version = u32::try_from(version).map_err(|error| {
        invalid_receipt(format!("{what}.version is outside the u32 range: {error}"))
    })?;
    let sha256 = required_string(object, "sha256", what)?;
    if !is_lower_hex_sha256(&sha256) {
        return Err(invalid_receipt(format!(
            "{what}.sha256 must be 64 lowercase hexadecimal characters"
        )));
    }
    Ok(StoredProfileRef {
        id,
        version,
        sha256,
    })
}

fn exact_object<'a>(
    value: &'a serde_json::Value,
    what: &str,
    required: &[&str],
    optional: &[&str],
) -> Result<&'a serde_json::Map<String, serde_json::Value>, ReceiptError> {
    let object = value
        .as_object()
        .ok_or_else(|| invalid_receipt(format!("{what} must be an object")))?;
    for field in required {
        if !object.contains_key(*field) {
            return Err(invalid_receipt(format!("{what}.{field} is missing")));
        }
    }
    if let Some(field) = object
        .keys()
        .find(|field| !required.contains(&field.as_str()) && !optional.contains(&field.as_str()))
    {
        return Err(invalid_receipt(format!("{what}.{field} is unknown")));
    }
    Ok(object)
}

fn required_string(
    object: &serde_json::Map<String, serde_json::Value>,
    field: &str,
    what: &str,
) -> Result<String, ReceiptError> {
    required_value(object, field, what)?
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| invalid_receipt(format!("{what}.{field} must be a string")))
}

fn required_u64(
    object: &serde_json::Map<String, serde_json::Value>,
    field: &str,
    what: &str,
) -> Result<u64, ReceiptError> {
    required_value(object, field, what)?
        .as_u64()
        .ok_or_else(|| invalid_receipt(format!("{what}.{field} must be a nonnegative integer")))
}

fn required_bool(
    object: &serde_json::Map<String, serde_json::Value>,
    field: &str,
    what: &str,
) -> Result<bool, ReceiptError> {
    required_value(object, field, what)?
        .as_bool()
        .ok_or_else(|| invalid_receipt(format!("{what}.{field} must be a boolean")))
}

fn required_value<'a>(
    object: &'a serde_json::Map<String, serde_json::Value>,
    field: &str,
    what: &str,
) -> Result<&'a serde_json::Value, ReceiptError> {
    object
        .get(field)
        .ok_or_else(|| invalid_receipt(format!("{what}.{field} is missing")))
}
