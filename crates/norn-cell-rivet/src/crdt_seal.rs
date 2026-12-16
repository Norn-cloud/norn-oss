#![doc = " Deterministic Ring-1 CRDT frontier sealing into immutable `core.Evidence` payloads."]
#![doc = ""]
#![doc = " Collaborative CRDT state stays in Ring 1; sealing a frozen frontier computes a"]
#![doc = " deterministic `SHA-256` [`CrdtFrontierSeal`] carrying a `core.Evidence`-compatible"]
#![doc = " [`CoreEvidencePayload`] ready for submission to a governed Ring-0 Norn action without"]
#![doc = " promoting mutable CRDT working state to operational truth."]

use std::collections::BTreeMap;
use std::fmt;

use norn_api::uploads::sha256_hex;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

#[doc = " Canonical driver name for `NLR1` Loro-compatible binary state vectors."]
pub const LORO_WIRE_DRIVER: &str = "loro-wire";
#[doc = " Magic header for `NLR1` Loro-compatible binary state vector frames."]
pub const LORO_WIRE_MAGIC: &[u8; 4] = b"NLR1";
#[doc = " Canonical schema identifier for immutable CRDT frontier seal payloads."]
pub const CRDT_SEAL_SCHEMA: &str = "norn.crdt.frontier_seal/v1";
#[doc = " Maximum binary CRDT snapshot size accepted for sealing (4 MiB)."]
pub const MAX_CRDT_SNAPSHOT_BYTES: usize = 4 * 1024 * 1024;
#[doc = " Maximum encoded causal state vector size accepted for sealing (256 KiB)."]
pub const MAX_STATE_VECTOR_BYTES: usize = 256 * 1024;

const BASE64URL_ALPHABET: &[u8; 64] =
    b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

#[doc = " Errors produced while building or decoding a [`CrdtFrontierSeal`]."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CrdtSealError {
    #[doc = " Snapshot or encoded state vector exceeded the bounded byte limit."]
    PayloadTooLarge,
    #[doc = " Metadata, state vector framing, or seal inputs were empty or malformed."]
    Malformed(String),
}

impl fmt::Display for CrdtSealError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::PayloadTooLarge => f.write_str("CRDT seal payload exceeds maximum byte limit"),
            Self::Malformed(msg) => write!(f, "malformed CRDT frontier seal input: {msg}"),
        }
    }
}

impl std::error::Error for CrdtSealError {}

#[doc = " Immutable `core.Evidence`-compatible attestation payload (L1 constitution C4)"]
#[doc = " referencing a frozen CRDT frontier snapshot."]
#[doc = ""]
#[doc = " The CRDT state itself remains Ring 1 collaborative working state; committing this"]
#[doc = " payload through a governed Norn action records an immutable `core.Evidence` reference"]
#[doc = " in Ring 0 without making live CRDT state operational truth."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CoreEvidencePayload {
    #[doc = " Evidence issuer (canonical actor address, e.g. `session/crdt/{org}/{env}/{key}`)."]
    pub issuer: String,
    #[doc = " Deterministic causal frontier version tag (`crdt-frontier/v1:<digest16>:seq=<n>:rev=<r>`)."]
    pub source_version: String,
    #[doc = " Content digest formatted as `sha256:<64 lowercase hex>` matching `core.Evidence`."]
    pub digest: String,
    #[doc = " Logical acceptance timestamp (Unix milliseconds captured at seal time)."]
    pub accepted_at: u64,
}

impl CoreEvidencePayload {
    #[doc = " Serialize into the snake-case `core.Evidence` interface property layout"]
    #[doc = " (`issuer`, `source_version`, `digest`, `accepted_at`)."]
    #[must_use]
    pub fn to_interface_json(&self) -> Value {
        json!({
            "issuer": self.issuer,
            "source_version": self.source_version,
            "digest": self.digest,
            "accepted_at": self.accepted_at,
        })
    }

    #[doc = " Serialize into the camel-case `EvidenceRef` wire layout"]
    #[doc = " (`issuer`, `sourceVersion`, `digest`, `acceptedAt`)."]
    #[must_use]
    pub fn to_evidence_ref_json(&self) -> Value {
        json!({
            "issuer": self.issuer,
            "sourceVersion": self.source_version,
            "digest": self.digest,
            "acceptedAt": self.accepted_at,
        })
    }
}

#[doc = " Actor and session context bound into a deterministic [`CrdtFrontierSeal`]."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CrdtSealMetadata {
    #[doc = " Canonical actor address (`session/crdt/{orgId}/{envId}/{resourceKey}`)."]
    pub actor_key: String,
    #[doc = " Owning organization identifier."]
    pub org_id: String,
    #[doc = " Owning environment identifier."]
    pub environment_id: String,
    #[doc = " Scoped resource key inside the workspace."]
    pub resource_key: String,
    #[doc = " Monotonic session sequence number at seal time."]
    pub session_seq: u64,
    #[doc = " Monotonic seal/checkpoint revision number."]
    pub revision: u64,
    #[doc = " Seal timestamp in Unix milliseconds (passed explicitly, never read from ambient clock)."]
    pub sealed_at_ms: u64,
    #[doc = " Authenticated principal requesting the seal, when present."]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub principal: Option<String>,
}

#[doc = " Driver-agnostic snapshot inputs bound into a [`CrdtFrontierSeal`]."]
#[derive(Debug, Clone, Copy)]
pub struct CrdtFrontierInput<'a> {
    #[doc = " Underlying CRDT driver name (e.g. [`LORO_WIRE_DRIVER`])."]
    pub driver: &'a str,
    #[doc = " Projected `JSON` representation of the frozen CRDT document (canonicalized on seal)."]
    pub projected_state: &'a Value,
    #[doc = " Exported binary CRDT snapshot bytes."]
    pub snapshot_bytes: &'a [u8],
    #[doc = " Encoded binary causal frontier / state vector bytes."]
    pub state_vector_bytes: &'a [u8],
    #[doc = " Optional decoded causal version vector (`peer_id -> counter`)."]
    #[doc = ""]
    #[doc = " For [`LORO_WIRE_DRIVER`], the version vector is decoded from `state_vector_bytes` and,"]
    #[doc = " when supplied here, must match the decoded vector exactly."]
    pub version_vector: Option<&'a BTreeMap<u64, u64>>,
}

#[doc = " Deterministic, immutable snapshot payload sealing a CRDT frontier for governed"]
#[doc = " Ring-0 action submission."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CrdtFrontierSeal {
    #[doc = " Schema identifier ([`CRDT_SEAL_SCHEMA`])."]
    pub schema: String,
    #[doc = " Underlying CRDT driver name (e.g. `\"loro-wire\"`)."]
    pub driver: String,
    #[doc = " Deterministic `sha256:<64 hex>` seal digest committing to content, text, snapshot bytes,"]
    #[doc = " causal frontier, version vector, and actor/session metadata."]
    pub seal_digest: String,
    #[doc = " Lowercase 64-hex `SHA-256` digest of the canonical projected `JSON` document."]
    pub content_digest: String,
    #[doc = " Lowercase 64-hex `SHA-256` digest of the exported binary CRDT snapshot bytes."]
    pub snapshot_bytes_digest: String,
    #[doc = " Lowercase 64-hex `SHA-256` digest of the canonical `UTF-8` text projection."]
    pub text_digest: String,
    #[doc = " Lowercase 64-hex `SHA-256` digest of the encoded causal frontier / state vector."]
    pub frontier_digest: String,
    #[doc = " `Base64url`-encoded (no padding) binary causal frontier / state vector."]
    pub frontier_b64: String,
    #[doc = " Decoded causal version vector (`peer_id -> counter`) at seal time."]
    pub version_vector: BTreeMap<u64, u64>,
    #[doc = " Size of the exported binary CRDT snapshot in bytes."]
    pub snapshot_bytes_len: u64,
    #[doc = " Actor and session metadata bound into this seal."]
    pub metadata: CrdtSealMetadata,
    #[doc = " Immutable `core.Evidence`-compatible payload ready for Ring-0 governance."]
    pub evidence: CoreEvidencePayload,
    #[doc = " Canonical sorted-key `JSON` projection of the frozen CRDT state."]
    pub projected_state: Value,
}

impl CrdtFrontierSeal {
    #[doc = " Build a governed Norn action `input` `JSON` object carrying both the canonical projected"]
    #[doc = " snapshot and its immutable `core.Evidence` seal metadata."]
    #[must_use]
    pub fn to_action_input(&self) -> Value {
        json!({
            "schema": self.schema,
            "resourceKey": self.metadata.resource_key,
            "sessionKind": "crdt",
            "revision": self.metadata.revision,
            "sessionSeq": self.metadata.session_seq,
            "digest": self.content_digest,
            "sealDigest": self.seal_digest,
            "snapshotBytesDigest": self.snapshot_bytes_digest,
            "textDigest": self.text_digest,
            "frontierDigest": self.frontier_digest,
            "frontierB64": self.frontier_b64,
            "versionVector": self.version_vector,
            "snapshotBytesLen": self.snapshot_bytes_len,
            "metadata": self.metadata,
            "evidence": self.evidence.to_interface_json(),
            "evidenceRef": self.evidence.to_evidence_ref_json(),
            "state": self.projected_state,
        })
    }

    #[doc = " Recompute every digest bound into this seal and verify internal consistency with"]
    #[doc = " [`CoreEvidencePayload`] and `version_vector`."]
    #[must_use]
    pub fn verify_integrity(&self) -> bool {
        if self.schema != CRDT_SEAL_SCHEMA
            || self.driver.trim().is_empty()
            || self.metadata.actor_key.trim().is_empty()
            || self.metadata.org_id.trim().is_empty()
            || self.metadata.environment_id.trim().is_empty()
            || self.metadata.resource_key.trim().is_empty()
        {
            return false;
        }
        let max_snapshot = u64::try_from(MAX_CRDT_SNAPSHOT_BYTES).unwrap_or(u64::MAX);
        if self.snapshot_bytes_len > max_snapshot || !is_lower_hex_64(&self.snapshot_bytes_digest) {
            return false;
        }
        let expected_content = canonical_json_digest(&self.projected_state);
        if self.content_digest != expected_content {
            return false;
        }
        let expected_text = canonical_text_digest(&self.projected_state);
        if self.text_digest != expected_text {
            return false;
        }
        let Ok(sv_bytes) = decode_base64url_nopad(&self.frontier_b64) else {
            return false;
        };
        if sv_bytes.len() > MAX_STATE_VECTOR_BYTES {
            return false;
        }
        if self.driver == LORO_WIRE_DRIVER {
            let Ok(decoded_vv) = decode_loro_state_vector(&sv_bytes) else {
                return false;
            };
            if self.version_vector != decoded_vv {
                return false;
            }
        }
        let expected_frontier = sha256_domain_hex(b"norn.crdt.frontier/v1\n", &sv_bytes);
        if self.frontier_digest != expected_frontier {
            return false;
        }
        let expected_seal_hex = compute_seal_digest_hex(&SealDigestInputs {
            driver: &self.driver,
            metadata: &self.metadata,
            content_digest: &self.content_digest,
            snapshot_bytes_digest: &self.snapshot_bytes_digest,
            text_digest: &self.text_digest,
            frontier_digest: &self.frontier_digest,
            version_vector: &self.version_vector,
            snapshot_bytes_len: self.snapshot_bytes_len,
        });
        let expected_seal = format!("sha256:{expected_seal_hex}");
        let expected_source_version = format_frontier_source_version(
            &self.frontier_digest,
            self.metadata.session_seq,
            self.metadata.revision,
        );
        self.seal_digest == expected_seal
            && is_well_formed_sha256_digest(&self.evidence.digest)
            && self.evidence.digest == self.seal_digest
            && self.evidence.issuer == self.metadata.actor_key
            && self.evidence.source_version == expected_source_version
            && self.evidence.accepted_at == self.metadata.sealed_at_ms
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StateVectorWire {
    version: u8,
    frontier: BTreeMap<u64, u64>,
}

#[doc = " Encode a causal version vector (`peer_id -> counter`) in the canonical `NLR1` wire format."]
#[must_use]
pub fn encode_loro_state_vector(frontier: &BTreeMap<u64, u64>) -> Vec<u8> {
    let wire = StateVectorWire {
        version: 1,
        frontier: frontier.clone(),
    };
    let json = serde_json::to_string(&wire).unwrap_or_default();
    let mut out = Vec::with_capacity(LORO_WIRE_MAGIC.len().saturating_add(json.len()));
    out.extend_from_slice(LORO_WIRE_MAGIC);
    out.extend_from_slice(json.as_bytes());
    out
}

#[doc = " Decode a causal version vector (`peer_id -> counter`) from the canonical `NLR1` wire format."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = " Returns [`CrdtSealError::PayloadTooLarge`] if `bytes` exceeds [`MAX_STATE_VECTOR_BYTES`], or"]
#[doc = " [`CrdtSealError::Malformed`] if the `NLR1` header, `JSON` body, or version tag is invalid."]
pub fn decode_loro_state_vector(bytes: &[u8]) -> Result<BTreeMap<u64, u64>, CrdtSealError> {
    if bytes.is_empty() {
        return Ok(BTreeMap::new());
    }
    if bytes.len() > MAX_STATE_VECTOR_BYTES {
        return Err(CrdtSealError::PayloadTooLarge);
    }
    let body = bytes
        .strip_prefix(LORO_WIRE_MAGIC)
        .ok_or_else(|| CrdtSealError::Malformed("missing NLR1 state vector header".to_owned()))?;
    let wire: StateVectorWire = serde_json::from_slice(body)
        .map_err(|error| CrdtSealError::Malformed(error.to_string()))?;
    if wire.version != 1 {
        return Err(CrdtSealError::Malformed(format!(
            "unsupported state vector version {}",
            wire.version
        )));
    }
    Ok(wire.frontier)
}

#[doc = " Build a deterministic `SHA-256` [`CrdtFrontierSeal`] for a `loro-wire` frontier snapshot"]
#[doc = " without promoting live CRDT state to Ring-0 operational truth."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = " Returns [`CrdtSealError`] when required metadata is empty or snapshot/state-vector sizes"]
#[doc = " exceed configured limits."]
pub fn build_loro_frontier_seal(
    projected_state: &Value,
    snapshot_bytes: &[u8],
    version_vector: &BTreeMap<u64, u64>,
    metadata: CrdtSealMetadata,
) -> Result<CrdtFrontierSeal, CrdtSealError> {
    let sv_bytes = encode_loro_state_vector(version_vector);
    let input = CrdtFrontierInput {
        driver: LORO_WIRE_DRIVER,
        projected_state,
        snapshot_bytes,
        state_vector_bytes: &sv_bytes,
        version_vector: Some(version_vector),
    };
    build_frontier_seal(&input, metadata)
}

#[doc = " Build a deterministic `SHA-256` [`CrdtFrontierSeal`] from driver-agnostic snapshot inputs"]
#[doc = " without promoting CRDT state to Ring-0 operational truth."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = " Returns [`CrdtSealError`] when required actor/session metadata is empty, payload sizes exceed"]
#[doc = " bounds, or a `loro-wire` state vector is malformed or inconsistent with `version_vector`."]
pub fn build_frontier_seal(
    input: &CrdtFrontierInput<'_>,
    metadata: CrdtSealMetadata,
) -> Result<CrdtFrontierSeal, CrdtSealError> {
    validate_seal_inputs(input.driver, &metadata)?;
    if input.snapshot_bytes.len() > MAX_CRDT_SNAPSHOT_BYTES
        || input.state_vector_bytes.len() > MAX_STATE_VECTOR_BYTES
    {
        return Err(CrdtSealError::PayloadTooLarge);
    }

    let snapshot_bytes_len = u64::try_from(input.snapshot_bytes.len()).unwrap_or(u64::MAX);
    let snapshot_bytes_digest = sha256_domain_hex(b"norn.crdt.snapshot/v1\n", input.snapshot_bytes);

    let projected_state = canonicalize_value(input.projected_state);
    let content_digest = canonical_json_digest(&projected_state);
    let text_digest = canonical_text_digest(&projected_state);

    let frontier_b64 = encode_base64url_nopad(input.state_vector_bytes);
    let frontier_digest = sha256_domain_hex(b"norn.crdt.frontier/v1\n", input.state_vector_bytes);
    let version_vector = if input.driver == LORO_WIRE_DRIVER {
        let decoded = decode_loro_state_vector(input.state_vector_bytes)?;
        if let Some(provided) = input.version_vector
            && *provided != decoded
        {
            return Err(CrdtSealError::Malformed(
                "version vector does not match loro-wire state vector".to_owned(),
            ));
        }
        decoded
    } else if let Some(provided) = input.version_vector {
        provided.clone()
    } else {
        decode_loro_state_vector(input.state_vector_bytes).unwrap_or_default()
    };

    let seal_hex = compute_seal_digest_hex(&SealDigestInputs {
        driver: input.driver,
        metadata: &metadata,
        content_digest: &content_digest,
        snapshot_bytes_digest: &snapshot_bytes_digest,
        text_digest: &text_digest,
        frontier_digest: &frontier_digest,
        version_vector: &version_vector,
        snapshot_bytes_len,
    });
    let seal_digest = format!("sha256:{seal_hex}");
    let source_version =
        format_frontier_source_version(&frontier_digest, metadata.session_seq, metadata.revision);
    let evidence = CoreEvidencePayload {
        issuer: metadata.actor_key.clone(),
        source_version,
        digest: seal_digest.clone(),
        accepted_at: metadata.sealed_at_ms,
    };

    Ok(CrdtFrontierSeal {
        schema: CRDT_SEAL_SCHEMA.to_owned(),
        driver: input.driver.to_owned(),
        seal_digest,
        content_digest,
        snapshot_bytes_digest,
        text_digest,
        frontier_digest,
        frontier_b64,
        version_vector,
        snapshot_bytes_len,
        metadata,
        evidence,
        projected_state,
    })
}

fn validate_seal_inputs(
    driver_name: &str,
    metadata: &CrdtSealMetadata,
) -> Result<(), CrdtSealError> {
    if driver_name.trim().is_empty()
        || metadata.actor_key.trim().is_empty()
        || metadata.org_id.trim().is_empty()
        || metadata.environment_id.trim().is_empty()
        || metadata.resource_key.trim().is_empty()
    {
        return Err(CrdtSealError::Malformed(
            "seal requires non-empty driver, actorKey, orgId, environmentId, and resourceKey"
                .to_owned(),
        ));
    }
    Ok(())
}

struct SealDigestInputs<'a> {
    driver: &'a str,
    metadata: &'a CrdtSealMetadata,
    content_digest: &'a str,
    snapshot_bytes_digest: &'a str,
    text_digest: &'a str,
    frontier_digest: &'a str,
    version_vector: &'a BTreeMap<u64, u64>,
    snapshot_bytes_len: u64,
}

fn push_framed(buf: &mut Vec<u8>, bytes: &[u8]) {
    let len = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
    buf.extend_from_slice(&len.to_le_bytes());
    buf.extend_from_slice(bytes);
}

fn compute_seal_digest_hex(inputs: &SealDigestInputs<'_>) -> String {
    let mut buf = Vec::with_capacity(512);
    buf.extend_from_slice(b"norn.crdt.frontier_seal/v1\n");
    push_framed(&mut buf, inputs.driver.as_bytes());
    push_framed(&mut buf, inputs.metadata.actor_key.as_bytes());
    push_framed(&mut buf, inputs.metadata.org_id.as_bytes());
    push_framed(&mut buf, inputs.metadata.environment_id.as_bytes());
    push_framed(&mut buf, inputs.metadata.resource_key.as_bytes());
    buf.extend_from_slice(&inputs.metadata.session_seq.to_le_bytes());
    buf.extend_from_slice(&inputs.metadata.revision.to_le_bytes());
    buf.extend_from_slice(&inputs.metadata.sealed_at_ms.to_le_bytes());
    match &inputs.metadata.principal {
        Some(principal) => {
            buf.push(1_u8);
            push_framed(&mut buf, principal.as_bytes());
        }
        None => {
            buf.push(0_u8);
        }
    }
    push_framed(&mut buf, inputs.content_digest.as_bytes());
    push_framed(&mut buf, inputs.snapshot_bytes_digest.as_bytes());
    push_framed(&mut buf, inputs.text_digest.as_bytes());
    push_framed(&mut buf, inputs.frontier_digest.as_bytes());
    let vv_len = u64::try_from(inputs.version_vector.len()).unwrap_or(u64::MAX);
    buf.extend_from_slice(&vv_len.to_le_bytes());
    for (&peer_id, &counter) in inputs.version_vector {
        buf.extend_from_slice(&peer_id.to_le_bytes());
        buf.extend_from_slice(&counter.to_le_bytes());
    }
    buf.extend_from_slice(&inputs.snapshot_bytes_len.to_le_bytes());
    sha256_hex(&buf)
}

fn format_frontier_source_version(
    frontier_digest: &str,
    session_seq: u64,
    revision: u64,
) -> String {
    let short: String = frontier_digest.chars().take(16).collect();
    format!("crdt-frontier/v1:{short}:seq={session_seq}:rev={revision}")
}

fn canonicalize_value(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let sorted: BTreeMap<&String, Value> = map
                .iter()
                .map(|(k, v)| (k, canonicalize_value(v)))
                .collect();
            let mut out = Map::new();
            for (k, v) in sorted {
                out.insert(k.clone(), v);
            }
            Value::Object(out)
        }
        Value::Array(items) => Value::Array(items.iter().map(canonicalize_value).collect()),
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => value.clone(),
    }
}

fn canonical_json_digest(projected: &Value) -> String {
    let canonical = canonicalize_value(projected);
    let text = serde_json::to_string(&canonical).unwrap_or_default();
    sha256_domain_hex(b"norn.crdt.canonical/v1\n", text.as_bytes())
}

fn canonical_text_digest(projected: &Value) -> String {
    let mut texts: BTreeMap<&str, &str> = BTreeMap::new();
    if let Value::Object(map) = projected {
        for (name, val) in map {
            if let Value::String(text) = val {
                texts.insert(name.as_str(), text.as_str());
            }
        }
    }
    let mut buf = Vec::with_capacity(128);
    buf.extend_from_slice(b"norn.crdt.text/v1\n");
    for (name, text) in texts {
        push_framed(&mut buf, name.as_bytes());
        push_framed(&mut buf, text.as_bytes());
    }
    sha256_hex(&buf)
}

fn sha256_domain_hex(domain: &[u8], payload: &[u8]) -> String {
    let mut buf = Vec::with_capacity(domain.len().saturating_add(payload.len()));
    buf.extend_from_slice(domain);
    buf.extend_from_slice(payload);
    sha256_hex(&buf)
}

fn is_lower_hex_64(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

fn is_well_formed_sha256_digest(value: &str) -> bool {
    value.strip_prefix("sha256:").is_some_and(is_lower_hex_64)
}

fn b64url_char(index: u8) -> char {
    BASE64URL_ALPHABET
        .get(usize::from(index & 0x3f))
        .copied()
        .map_or('A', char::from)
}

fn encode_base64url_nopad(input: &[u8]) -> String {
    let (chunks, rem) = input.as_chunks::<3>();
    let extra = if rem.is_empty() {
        0
    } else {
        rem.len().saturating_add(1)
    };
    let mut out = String::with_capacity(chunks.len().saturating_mul(4).saturating_add(extra));
    for &[b0, b1, b2] in chunks {
        out.push(b64url_char(b0 >> 2));
        out.push(b64url_char(((b0 & 0x03) << 4) | (b1 >> 4)));
        out.push(b64url_char(((b1 & 0x0f) << 2) | (b2 >> 6)));
        out.push(b64url_char(b2 & 0x3f));
    }
    match *rem {
        [b0] => {
            out.push(b64url_char(b0 >> 2));
            out.push(b64url_char((b0 & 0x03) << 4));
        }
        [b0, b1] => {
            out.push(b64url_char(b0 >> 2));
            out.push(b64url_char(((b0 & 0x03) << 4) | (b1 >> 4)));
            out.push(b64url_char((b1 & 0x0f) << 2));
        }
        [] | [_, _, _, ..] => {}
    }
    out
}

fn decode_b64url_byte(byte: u8) -> Option<u8> {
    match byte {
        b'A'..=b'Z' => byte.checked_sub(b'A'),
        b'a'..=b'z' => byte.checked_sub(b'a').map(|val| val.saturating_add(26)),
        b'0'..=b'9' => byte.checked_sub(b'0').map(|val| val.saturating_add(52)),
        b'-' => Some(62),
        b'_' => Some(63),
        _ => None,
    }
}

fn decode_base64url_nopad(input: &str) -> Result<Vec<u8>, CrdtSealError> {
    let bytes = input.as_bytes();
    let (chunks, rem) = bytes.as_chunks::<4>();
    if rem.len() == 1 {
        return Err(CrdtSealError::Malformed(
            "invalid base64url length".to_owned(),
        ));
    }
    let out_len = chunks
        .len()
        .saturating_mul(3)
        .saturating_add(rem.len().saturating_sub(1));
    let mut out = Vec::with_capacity(out_len);
    for &[c0, c1, c2, c3] in chunks {
        let (Some(v0), Some(v1), Some(v2), Some(v3)) = (
            decode_b64url_byte(c0),
            decode_b64url_byte(c1),
            decode_b64url_byte(c2),
            decode_b64url_byte(c3),
        ) else {
            return Err(CrdtSealError::Malformed(
                "invalid base64url character".to_owned(),
            ));
        };
        out.push((v0 << 2) | (v1 >> 4));
        out.push(((v1 & 0x0f) << 4) | (v2 >> 2));
        out.push(((v2 & 0x03) << 6) | v3);
    }
    match *rem {
        [] => {}
        [c0, c1] => {
            let (Some(v0), Some(v1)) = (decode_b64url_byte(c0), decode_b64url_byte(c1)) else {
                return Err(CrdtSealError::Malformed(
                    "invalid base64url character".to_owned(),
                ));
            };
            if v1 & 0x0f != 0 {
                return Err(CrdtSealError::Malformed(
                    "non-canonical trailing base64url bits".to_owned(),
                ));
            }
            out.push((v0 << 2) | (v1 >> 4));
        }
        [c0, c1, c2] => {
            let (Some(v0), Some(v1), Some(v2)) = (
                decode_b64url_byte(c0),
                decode_b64url_byte(c1),
                decode_b64url_byte(c2),
            ) else {
                return Err(CrdtSealError::Malformed(
                    "invalid base64url character".to_owned(),
                ));
            };
            if v2 & 0x03 != 0 {
                return Err(CrdtSealError::Malformed(
                    "non-canonical trailing base64url bits".to_owned(),
                ));
            }
            out.push((v0 << 2) | (v1 >> 4));
            out.push(((v1 & 0x0f) << 4) | (v2 >> 2));
        }
        [_] | [_, _, _, _, ..] => {
            return Err(CrdtSealError::Malformed(
                "invalid base64url length".to_owned(),
            ));
        }
    }
    Ok(out)
}
