#![doc = " Operator input only. Never accept a baseline or verification key from the app."]
use std::collections::BTreeSet;
use std::path::Path;

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use norn_api::host::{ML_DSA_65_PUBLIC_KEY_BYTES, ML_DSA_65_SIGNATURE_BYTES, PackSeal};
use serde::Deserialize;
use serde_json::value::RawValue;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Policy {
    root_public_key: String,
    #[serde(default, rename = "mlDsa65PublicKey")]
    ml_dsa_65_public_key: Option<String>,
    protected: BTreeSet<String>,
    baseline: Box<RawValue>,
    approval: Option<Approval>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Approval {
    reason: String,
    signature: String,
    #[serde(default, rename = "mlDsa65Signature")]
    ml_dsa_65_signature: Option<String>,
}

fn decode<const N: usize>(value: &str) -> Result<[u8; N], String> {
    URL_SAFE_NO_PAD
        .decode(value)
        .ok()
        .and_then(|b| b.try_into().ok())
        .ok_or_else(|| format!("--pack-seal expects {N} bytes in unpadded base64url"))
}

fn decode_hex_or_b64url(value: &str, expected_len: usize, field: &str) -> Result<Vec<u8>, String> {
    let trimmed = value.trim();
    let decoded = if trimmed.len() == expected_len.saturating_mul(2)
        && trimmed.bytes().all(|b| b.is_ascii_hexdigit())
    {
        hex::decode(trimmed).ok()
    } else {
        URL_SAFE_NO_PAD.decode(trimmed).ok()
    };
    decoded
        .filter(|bytes| bytes.len() == expected_len)
        .ok_or_else(|| {
            format!(
                "--pack-seal `{field}` expects {expected_len} bytes in hex or unpadded base64url"
            )
        })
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
    let ed25519_root = decode(&policy.root_public_key)?;
    if let Some(raw_ml_dsa_pk) = &policy.ml_dsa_65_public_key {
        let ml_dsa_pk = decode_hex_or_b64url(
            raw_ml_dsa_pk,
            ML_DSA_65_PUBLIC_KEY_BYTES,
            "mlDsa65PublicKey",
        )?;
        let seal = PackSeal::new_hybrid(
            ed25519_root,
            &ml_dsa_pk,
            policy.baseline.get(),
            &policy.protected,
        )
        .map_err(|error| {
            format!(
                "invalid --pack-seal hybrid root or baseline: {}",
                error.code
            )
        })?;
        return match policy.approval {
            None => Ok(seal),
            Some(approval) => {
                let raw_ml_dsa_sig = approval.ml_dsa_65_signature.as_deref().ok_or_else(|| {
                    "hybrid --pack-seal approval requires `mlDsa65Signature`".to_owned()
                })?;
                let ml_dsa_sig = decode_hex_or_b64url(
                    raw_ml_dsa_sig,
                    ML_DSA_65_SIGNATURE_BYTES,
                    "mlDsa65Signature",
                )?;
                Ok(seal.with_hybrid_approval(
                    approval.reason,
                    decode(&approval.signature)?,
                    ml_dsa_sig,
                ))
            }
        };
    }
    let seal = PackSeal::new(ed25519_root, policy.baseline.get(), &policy.protected)
        .map_err(|error| format!("invalid --pack-seal root or baseline: {}", error.code))?;
    match policy.approval {
        None => Ok(seal),
        Some(approval) => {
            if approval.ml_dsa_65_signature.is_some() {
                return Err(
                    "v1 --pack-seal without `mlDsa65PublicKey` cannot carry `mlDsa65Signature`"
                        .to_owned(),
                );
            }
            Ok(seal.with_approval(approval.reason, decode(&approval.signature)?))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decode_hex_or_b64url_accepts_both_encodings_and_rejects_wrong_length() {
        let pk_bytes = vec![0xab_u8; ML_DSA_65_PUBLIC_KEY_BYTES];
        let as_hex = hex::encode(&pk_bytes);
        let as_b64 = URL_SAFE_NO_PAD.encode(&pk_bytes);
        assert_eq!(
            decode_hex_or_b64url(&as_hex, ML_DSA_65_PUBLIC_KEY_BYTES, "mlDsa65PublicKey"),
            Ok(pk_bytes.clone())
        );
        assert_eq!(
            decode_hex_or_b64url(&as_b64, ML_DSA_65_PUBLIC_KEY_BYTES, "mlDsa65PublicKey"),
            Ok(pk_bytes)
        );
        assert!(
            decode_hex_or_b64url("abcd", ML_DSA_65_PUBLIC_KEY_BYTES, "mlDsa65PublicKey").is_err()
        );
    }
}
