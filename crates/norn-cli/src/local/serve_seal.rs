//! Operator input only. Never accept a baseline or verification key from the app.
use std::collections::BTreeSet;
use std::path::Path;

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use norn_api::host::PackSeal;
use serde::Deserialize;
use serde_json::value::RawValue;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Policy {
    root_public_key: String,
    protected: BTreeSet<String>,
    baseline: Box<RawValue>,
    approval: Option<Approval>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Approval {
    reason: String,
    signature: String,
}

fn decode<const N: usize>(value: &str) -> Result<[u8; N], String> {
    URL_SAFE_NO_PAD
        .decode(value)
        .ok()
        .and_then(|b| b.try_into().ok())
        .ok_or_else(|| format!("--pack-seal expects {N} bytes in unpadded base64url"))
}

pub(super) fn load(path: &Path) -> Result<PackSeal, String> {
    let raw =
        crate::cell::read_regular_file_bounded(path, 16 * 1024 * 1024, "16 MiB seal policy limit")?;
    norn_ir::canonical::parse_json(&raw)
        .map_err(|error| format!("invalid --pack-seal JSON: {error}"))?;
    let policy: Policy = serde_json::from_str(&raw).map_err(|error| {
        format!(
            "invalid --pack-seal fields at line {}, column {}",
            error.line(),
            error.column()
        )
    })?;
    let seal = PackSeal::new(
        decode(&policy.root_public_key)?,
        policy.baseline.get(),
        &policy.protected,
    )
    .map_err(|error| format!("invalid --pack-seal root or baseline: {}", error.code))?;
    match policy.approval {
        None => Ok(seal),
        Some(approval) => Ok(seal.with_approval(approval.reason, decode(&approval.signature)?)),
    }
}
