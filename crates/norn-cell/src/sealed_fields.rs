//! Per-subject sealed fields for crypto-shredding on immutable commit logs.
//!
//! Sealed fields protect personal or regulated subject data at the cell ingress
//! boundary using per-subject Data Encryption Keys (DEKs) held outside the cell
//! commit log. Each [`SealedFieldEnvelope`] carries authenticated ciphertext
//! bound to `(subject_id, key_id, field_path, nonce)` alongside an immutable
//! [`SealedFieldEnvelope::field_commitment_sha256`].
//!
//! Destroying a subject's key via [`SubjectKeyVault::shred_subject_key`] or
//! [`SubjectKeyStore::shred_subject_key`] renders every historical copy
//! cryptographically unreadable ([`SealedFieldError::KeyShredded`]) while every
//! commit receipt and Merkle transparency proof continues verifying forever.

use std::collections::BTreeMap;
use std::fmt::{self, Write as _};
use std::sync::atomic::{Ordering, compiler_fence};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use hmac::{Hmac, KeyInit as _, Mac as _};
use norn_ir::canonical::{HashProfile, canonical_json_of};
use serde::{Deserialize, Serialize};
use transparency_sha2::Sha256;

use crate::CellError;
use crate::engine::{MAX_SAFE_INTEGER, SqlEngine, SqlValue};

/// Envelope wire format version.
pub const SEALED_FIELD_VERSION: u32 = 1;

const ENC_KEY_DOMAIN: &[u8] = b"norn.sealed-field.enc-key/1";
const MAC_KEY_DOMAIN: &[u8] = b"norn.sealed-field.mac-key/1";
const CTR_BLOCK_DOMAIN: &[u8] = b"norn.sealed-field.ctr/1";
const MAC_DOMAIN: &str = "norn.sealed-field.mac/1";
const FIELD_COMMITMENT_DOMAIN: &str = "norn.sealed-field.commitment/1";
const SHRED_RECEIPT_DOMAIN: &str = "norn.sealed-field.shred-receipt/1";

const SUBJECT_KEY_DDL: &str = r#"
CREATE TABLE IF NOT EXISTS "_norn_subject_key" (
  "subject_id" TEXT NOT NULL PRIMARY KEY,
  "key_id" TEXT NOT NULL,
  "key_material" BLOB NOT NULL
);
CREATE TABLE IF NOT EXISTS "_norn_subject_shred_receipt" (
  "subject_id" TEXT NOT NULL PRIMARY KEY,
  "key_id" TEXT NOT NULL,
  "shredded_at_ms" INTEGER NOT NULL,
  "commitment_sha256" TEXT NOT NULL
);
"#;
const UPSERT_KEY_SQL: &str = r#"INSERT INTO "_norn_subject_key" ("subject_id", "key_id", "key_material") VALUES (?1, ?2, ?3) ON CONFLICT("subject_id") DO UPDATE SET "key_id" = excluded."key_id", "key_material" = excluded."key_material""#;
const SELECT_KEY_SQL: &str =
    r#"SELECT "key_id", "key_material" FROM "_norn_subject_key" WHERE "subject_id" = ?1"#;
const SELECT_KEY_ID_SQL: &str =
    r#"SELECT "key_id" FROM "_norn_subject_key" WHERE "subject_id" = ?1"#;
const DELETE_KEY_SQL: &str = r#"DELETE FROM "_norn_subject_key" WHERE "subject_id" = ?1"#;
const INSERT_SHRED_SQL: &str = r#"INSERT INTO "_norn_subject_shred_receipt" ("subject_id", "key_id", "shredded_at_ms", "commitment_sha256") VALUES (?1, ?2, ?3, ?4)"#;
const SELECT_SHRED_SQL: &str = r#"SELECT "key_id", "shredded_at_ms", "commitment_sha256" FROM "_norn_subject_shred_receipt" WHERE "subject_id" = ?1"#;

type HmacSha256 = Hmac<Sha256>;

/// Failures returned when sealing, unsealing, or shredding subject fields.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SealedFieldError {
    /// The subject's encryption key was permanently crypto-shredded.
    #[error("sealed field key for subject `{subject_id}` has been shredded")]
    KeyShredded {
        /// Subject whose key was destroyed.
        subject_id: String,
        /// Destroyed key identifier, when recorded in the shred receipt.
        key_id: Option<String>,
    },
    /// No active or shredded key record exists for the requested subject.
    #[error("no sealed field key registered for subject `{subject_id}`")]
    KeyNotFound {
        /// Missing subject identifier.
        subject_id: String,
    },
    /// The envelope's `key_id` does not match the supplied [`SubjectKey`].
    #[error("sealed field key id mismatch: expected `{expected}`, got `{actual}`")]
    KeyIdMismatch {
        /// Key identifier held by the caller or vault.
        expected: String,
        /// Key identifier stored inside the envelope.
        actual: String,
    },
    /// The envelope version is unsupported by this reader.
    #[error("unsupported sealed field envelope version `{0}`")]
    UnsupportedVersion(u32),
    /// The authentication tag failed verification.
    #[error("sealed field authentication failed")]
    AuthenticationFailed,
    /// The stored `field_commitment_sha256` disagrees with the envelope fields.
    #[error("sealed field commitment mismatch")]
    CommitmentMismatch,
    /// Caller supplied a blank identifier or out-of-range parameter.
    #[error("invalid sealed field input: {0}")]
    InvalidInput(&'static str),
    /// Canonical JSON, hexadecimal, Base64, or UTF-8 decoding failed.
    #[error("sealed field encoding error: {0}")]
    Encoding(String),
}

/// Per-subject 256-bit Data Encryption Key (DEK), redacted in `Debug` and
/// wiped to zero on drop.
#[derive(Clone, PartialEq, Eq)]
pub struct SubjectKey {
    key_id: String,
    material: [u8; 32],
}

impl SubjectKey {
    /// Construct a per-subject key from a non-blank `key_id` and 32 secret bytes.
    pub fn new(key_id: impl Into<String>, material: [u8; 32]) -> Result<Self, SealedFieldError> {
        let key_id = key_id.into();
        if key_id.trim().is_empty() {
            return Err(SealedFieldError::InvalidInput("key_id must not be blank"));
        }
        Ok(Self { key_id, material })
    }

    /// Stable identifier for this key version.
    #[must_use]
    pub fn key_id(&self) -> &str {
        &self.key_id
    }

    /// Raw 32-byte key material for host key-wrapping or isolated vault storage.
    #[must_use]
    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.material
    }
}

impl fmt::Debug for SubjectKey {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("SubjectKey")
            .field("key_id", &self.key_id)
            .field("material", &"<redacted>")
            .finish()
    }
}

impl Drop for SubjectKey {
    fn drop(&mut self) {
        self.material.fill(0);
        compiler_fence(Ordering::SeqCst);
    }
}

/// Authenticated per-subject ciphertext envelope stored in immutable cell logs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SealedFieldEnvelope {
    /// Envelope schema version (`1`).
    pub version: u32,
    /// Subject whose DEK encrypts this field.
    pub subject_id: String,
    /// Identifier of the subject's DEK used to seal this field.
    pub key_id: String,
    /// Lowercase hexadecimal encoding of the 128-bit nonce.
    pub nonce_hex: String,
    /// Standard Base64 encoding of the encrypted canonical JSON bytes.
    pub ciphertext_b64: String,
    /// Lowercase hexadecimal encoding of the 256-bit HMAC-SHA256 tag.
    pub tag_hex: String,
    /// Immutable SHA-256 commitment verifiable forever, even after erasure.
    pub field_commitment_sha256: String,
}

impl SealedFieldEnvelope {
    /// Recompute and verify `field_commitment_sha256` without the subject DEK.
    #[must_use]
    pub fn verify_commitment(&self, field_path: &str) -> bool {
        if self.version != SEALED_FIELD_VERSION
            || self.subject_id.trim().is_empty()
            || self.key_id.trim().is_empty()
            || field_path.trim().is_empty()
        {
            return false;
        }
        compute_field_commitment(self, field_path).is_ok_and(|expected| {
            constant_time_eq(expected.as_bytes(), self.field_commitment_sha256.as_bytes())
        })
    }

    /// Canonical Norn1 SHA-256 digest of the serialized envelope for receipts
    /// and RFC 6962 Merkle transparency proofs.
    pub fn canonical_digest(&self) -> Result<String, SealedFieldError> {
        let bytes =
            canonical_json_of(self).map_err(|err| SealedFieldError::Encoding(err.to_string()))?;
        Ok(HashProfile::Norn1.hash_canonical_bytes(&bytes))
    }
}

/// Auditable proof that a subject's DEK was permanently destroyed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ShredReceipt {
    /// Subject whose DEK was shredded.
    pub subject_id: String,
    /// Identifier of the shredded DEK.
    pub key_id: String,
    /// Logical or epoch millisecond timestamp of erasure.
    pub shredded_at_ms: u64,
    /// Canonical Norn1 SHA-256 commitment over this shred record.
    pub commitment_sha256: String,
}

impl ShredReceipt {
    /// Verify that `commitment_sha256` matches the canonical shred preimage.
    #[must_use]
    pub fn verify_commitment(&self) -> bool {
        compute_shred_commitment(&self.subject_id, &self.key_id, self.shredded_at_ms).is_ok_and(
            |expected| constant_time_eq(expected.as_bytes(), self.commitment_sha256.as_bytes()),
        )
    }
}

/// Seal a canonical JSON field payload under a per-subject [`SubjectKey`].
pub fn seal_field(
    subject_id: &str,
    field_path: &str,
    plaintext_canonical_json: &str,
    key: &SubjectKey,
    nonce: [u8; 16],
) -> Result<SealedFieldEnvelope, SealedFieldError> {
    if subject_id.trim().is_empty() || field_path.trim().is_empty() {
        return Err(SealedFieldError::InvalidInput(
            "subject_id and field_path must not be blank",
        ));
    }
    let enc_key = derive_subkey(&key.material, ENC_KEY_DOMAIN, &key.key_id)?;
    let mac_key = derive_subkey(&key.material, MAC_KEY_DOMAIN, &key.key_id)?;
    let ciphertext = ctr_xor(&enc_key, &nonce, plaintext_canonical_json.as_bytes())?;
    let mut envelope = SealedFieldEnvelope {
        version: SEALED_FIELD_VERSION,
        subject_id: subject_id.to_owned(),
        key_id: key.key_id.clone(),
        nonce_hex: encode_hex(&nonce),
        ciphertext_b64: STANDARD.encode(&ciphertext),
        tag_hex: String::new(),
        field_commitment_sha256: String::new(),
    };
    envelope.tag_hex = encode_hex(&compute_tag(&mac_key, &envelope, field_path)?);
    envelope.field_commitment_sha256 = compute_field_commitment(&envelope, field_path)?;
    Ok(envelope)
}

/// Verify and decrypt a [`SealedFieldEnvelope`] bound to `field_path`.
pub fn unseal_field(
    envelope: &SealedFieldEnvelope,
    field_path: &str,
    key: &SubjectKey,
) -> Result<String, SealedFieldError> {
    if envelope.version != SEALED_FIELD_VERSION {
        return Err(SealedFieldError::UnsupportedVersion(envelope.version));
    }
    if envelope.subject_id.trim().is_empty() || field_path.trim().is_empty() {
        return Err(SealedFieldError::InvalidInput(
            "subject_id and field_path must not be blank",
        ));
    }
    if envelope.key_id != key.key_id {
        return Err(SealedFieldError::KeyIdMismatch {
            expected: key.key_id.clone(),
            actual: envelope.key_id.clone(),
        });
    }
    if !envelope.verify_commitment(field_path) {
        return Err(SealedFieldError::CommitmentMismatch);
    }
    let nonce_bytes = decode_hex(&envelope.nonce_hex)
        .filter(|bytes| bytes.len() == 16)
        .ok_or_else(|| SealedFieldError::Encoding("nonce must be 32 hex digits".to_owned()))?;
    let mut nonce = [0_u8; 16];
    nonce.copy_from_slice(&nonce_bytes);
    let actual_tag = decode_hex(&envelope.tag_hex)
        .filter(|bytes| bytes.len() == 32)
        .ok_or_else(|| SealedFieldError::Encoding("tag must be 64 hex digits".to_owned()))?;
    let mac_key = derive_subkey(&key.material, MAC_KEY_DOMAIN, &key.key_id)?;
    let expected_tag = compute_tag(&mac_key, envelope, field_path)?;
    if !constant_time_eq(&expected_tag, &actual_tag) {
        return Err(SealedFieldError::AuthenticationFailed);
    }
    let ciphertext = STANDARD
        .decode(&envelope.ciphertext_b64)
        .map_err(|err| SealedFieldError::Encoding(err.to_string()))?;
    let enc_key = derive_subkey(&key.material, ENC_KEY_DOMAIN, &key.key_id)?;
    let plaintext = ctr_xor(&enc_key, &nonce, &ciphertext)?;
    String::from_utf8(plaintext).map_err(|err| SealedFieldError::Encoding(err.to_string()))
}

/// Isolated in-memory per-subject key vault with irreversible crypto-shredding.
#[derive(Debug, Default)]
pub struct SubjectKeyVault {
    active: BTreeMap<String, SubjectKey>,
    shredded: BTreeMap<String, ShredReceipt>,
}

impl SubjectKeyVault {
    /// Create an empty vault.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            active: BTreeMap::new(),
            shredded: BTreeMap::new(),
        }
    }

    /// Register or rotate an active key for `subject_id`.
    pub fn register_subject_key(
        &mut self,
        subject_id: impl Into<String>,
        key: SubjectKey,
    ) -> Result<(), SealedFieldError> {
        let subject_id = subject_id.into();
        if subject_id.trim().is_empty() {
            return Err(SealedFieldError::InvalidInput(
                "subject_id must not be blank",
            ));
        }
        if let Some(receipt) = self.shredded.get(&subject_id) {
            return Err(shredded_err(&subject_id, &receipt.key_id));
        }
        self.active.insert(subject_id, key);
        Ok(())
    }

    /// Look up the active [`SubjectKey`] for `subject_id`.
    pub fn subject_key(&self, subject_id: &str) -> Result<&SubjectKey, SealedFieldError> {
        if let Some(receipt) = self.shredded.get(subject_id) {
            return Err(shredded_err(subject_id, &receipt.key_id));
        }
        self.active
            .get(subject_id)
            .ok_or_else(|| SealedFieldError::KeyNotFound {
                subject_id: subject_id.to_owned(),
            })
    }

    /// Seal a field for `subject_id` using its active vault key.
    pub fn seal_field(
        &self,
        subject_id: &str,
        field_path: &str,
        plaintext_canonical_json: &str,
        nonce: [u8; 16],
    ) -> Result<SealedFieldEnvelope, SealedFieldError> {
        seal_field(
            subject_id,
            field_path,
            plaintext_canonical_json,
            self.subject_key(subject_id)?,
            nonce,
        )
    }

    /// Unseal an envelope using the active key for `envelope.subject_id`.
    pub fn unseal_field(
        &self,
        envelope: &SealedFieldEnvelope,
        field_path: &str,
    ) -> Result<String, SealedFieldError> {
        unseal_field(
            envelope,
            field_path,
            self.subject_key(&envelope.subject_id)?,
        )
    }

    /// Permanently destroy `subject_id`'s key material and record a [`ShredReceipt`].
    pub fn shred_subject_key(
        &mut self,
        subject_id: &str,
        shredded_at_ms: u64,
    ) -> Result<ShredReceipt, SealedFieldError> {
        if let Some(receipt) = self.shredded.get(subject_id) {
            return Err(shredded_err(subject_id, &receipt.key_id));
        }
        let key = self
            .active
            .remove(subject_id)
            .ok_or_else(|| SealedFieldError::KeyNotFound {
                subject_id: subject_id.to_owned(),
            })?;
        let key_id = key.key_id.clone();
        drop(key);
        let receipt = ShredReceipt {
            subject_id: subject_id.to_owned(),
            key_id: key_id.clone(),
            shredded_at_ms,
            commitment_sha256: compute_shred_commitment(subject_id, &key_id, shredded_at_ms)?,
        };
        self.shredded.insert(subject_id.to_owned(), receipt.clone());
        Ok(receipt)
    }

    /// Return the recorded [`ShredReceipt`] for `subject_id`, if shredded.
    #[must_use]
    pub fn shred_receipt(&self, subject_id: &str) -> Option<&ShredReceipt> {
        self.shredded.get(subject_id)
    }

    /// Whether `subject_id` has been crypto-shredded.
    #[must_use]
    pub fn is_shredded(&self, subject_id: &str) -> bool {
        self.shredded.contains_key(subject_id)
    }
}

/// Isolated [`SqlEngine`]-backed per-subject key store stored separately from
/// cell commit logs and snapshots.
#[derive(Debug)]
pub struct SubjectKeyStore<E> {
    engine: E,
}

impl<E: SqlEngine> SubjectKeyStore<E> {
    /// Open or initialize the isolated subject key tables on `engine`.
    pub fn open(engine: E) -> Result<Self, CellError> {
        engine.execute_batch(SUBJECT_KEY_DDL)?;
        Ok(Self { engine })
    }

    /// Persist or rotate an active [`SubjectKey`] for `subject_id`.
    pub fn register_subject_key(
        &self,
        subject_id: &str,
        key: &SubjectKey,
    ) -> Result<Result<(), SealedFieldError>, CellError> {
        if subject_id.trim().is_empty() {
            return Ok(Err(SealedFieldError::InvalidInput(
                "subject_id must not be blank",
            )));
        }
        self.engine.transaction(|| {
            if let Some(receipt) = self.load_shred_receipt(subject_id)? {
                return Ok(Err(shredded_err(subject_id, &receipt.key_id)));
            }
            let bindings = [
                SqlValue::Text(subject_id.to_owned()),
                SqlValue::Text(key.key_id.clone()),
                SqlValue::Blob(key.as_bytes().to_vec()),
            ];
            self.engine.execute(UPSERT_KEY_SQL, &bindings)?;
            Ok(Ok(()))
        })
    }

    /// Load the active [`SubjectKey`] for `subject_id`.
    pub fn load_subject_key(
        &self,
        subject_id: &str,
    ) -> Result<Result<SubjectKey, SealedFieldError>, CellError> {
        if let Some(receipt) = self.load_shred_receipt(subject_id)? {
            return Ok(Err(shredded_err(subject_id, &receipt.key_id)));
        }
        let rows = self
            .engine
            .query(SELECT_KEY_SQL, &[SqlValue::Text(subject_id.to_owned())])?;
        let Some(row) = rows.first() else {
            return Ok(Err(SealedFieldError::KeyNotFound {
                subject_id: subject_id.to_owned(),
            }));
        };
        let (Some(SqlValue::Text(key_id)), Some(SqlValue::Blob(bytes))) = (row.first(), row.get(1))
        else {
            return Err(CellError::Encoding("corrupt subject key row".to_owned()));
        };
        if bytes.len() != 32 {
            return Err(CellError::Encoding(
                "subject key material must be 32 bytes".to_owned(),
            ));
        }
        let mut material = [0_u8; 32];
        material.copy_from_slice(bytes);
        Ok(SubjectKey::new(key_id.clone(), material))
    }

    /// Seal a field using the persisted key for `subject_id`.
    pub fn seal_field(
        &self,
        subject_id: &str,
        field_path: &str,
        plaintext_canonical_json: &str,
        nonce: [u8; 16],
    ) -> Result<Result<SealedFieldEnvelope, SealedFieldError>, CellError> {
        Ok(match self.load_subject_key(subject_id)? {
            Ok(key) => seal_field(
                subject_id,
                field_path,
                plaintext_canonical_json,
                &key,
                nonce,
            ),
            Err(err) => Err(err),
        })
    }

    /// Unseal an envelope using the persisted key for `envelope.subject_id`.
    pub fn unseal_field(
        &self,
        envelope: &SealedFieldEnvelope,
        field_path: &str,
    ) -> Result<Result<String, SealedFieldError>, CellError> {
        Ok(match self.load_subject_key(&envelope.subject_id)? {
            Ok(key) => unseal_field(envelope, field_path, &key),
            Err(err) => Err(err),
        })
    }

    /// Atomically delete `subject_id`'s key material and persist a [`ShredReceipt`].
    pub fn shred_subject_key(
        &self,
        subject_id: &str,
        shredded_at_ms: u64,
    ) -> Result<Result<ShredReceipt, SealedFieldError>, CellError> {
        let timestamp = i64::try_from(shredded_at_ms)
            .ok()
            .filter(|value| *value <= MAX_SAFE_INTEGER)
            .ok_or(CellError::OutOfRange("shredded_at_ms"))?;
        self.engine.transaction(|| {
            if let Some(receipt) = self.load_shred_receipt(subject_id)? {
                return Ok(Err(shredded_err(subject_id, &receipt.key_id)));
            }
            let rows = self
                .engine
                .query(SELECT_KEY_ID_SQL, &[SqlValue::Text(subject_id.to_owned())])?;
            let Some(SqlValue::Text(key_id)) = rows.first().and_then(|row| row.first()) else {
                return Ok(Err(SealedFieldError::KeyNotFound {
                    subject_id: subject_id.to_owned(),
                }));
            };
            self.engine
                .execute(DELETE_KEY_SQL, &[SqlValue::Text(subject_id.to_owned())])?;
            let commitment_sha256 = compute_shred_commitment(subject_id, key_id, shredded_at_ms)
                .map_err(|err| CellError::Encoding(err.to_string()))?;
            let bindings = [
                SqlValue::Text(subject_id.to_owned()),
                SqlValue::Text(key_id.clone()),
                SqlValue::Integer(timestamp),
                SqlValue::Text(commitment_sha256.clone()),
            ];
            self.engine.execute(INSERT_SHRED_SQL, &bindings)?;
            Ok(Ok(ShredReceipt {
                subject_id: subject_id.to_owned(),
                key_id: key_id.clone(),
                shredded_at_ms,
                commitment_sha256,
            }))
        })
    }

    /// Fetch the persisted [`ShredReceipt`] for `subject_id`, if any.
    pub fn shred_receipt(&self, subject_id: &str) -> Result<Option<ShredReceipt>, CellError> {
        self.load_shred_receipt(subject_id)
    }

    /// Recover the underlying [`SqlEngine`].
    #[must_use]
    pub fn into_engine(self) -> E {
        self.engine
    }

    fn load_shred_receipt(&self, subject_id: &str) -> Result<Option<ShredReceipt>, CellError> {
        let rows = self
            .engine
            .query(SELECT_SHRED_SQL, &[SqlValue::Text(subject_id.to_owned())])?;
        let Some(row) = rows.first() else {
            return Ok(None);
        };
        let (
            Some(SqlValue::Text(key_id)),
            Some(SqlValue::Integer(ts)),
            Some(SqlValue::Text(commitment_sha256)),
        ) = (row.first(), row.get(1), row.get(2))
        else {
            return Err(CellError::Encoding("corrupt shred receipt row".to_owned()));
        };
        let shredded_at_ms =
            u64::try_from(*ts).map_err(|_err| CellError::OutOfRange("shredded_at_ms"))?;
        Ok(Some(ShredReceipt {
            subject_id: subject_id.to_owned(),
            key_id: key_id.clone(),
            shredded_at_ms,
            commitment_sha256: commitment_sha256.clone(),
        }))
    }
}

fn shredded_err(subject_id: &str, key_id: &str) -> SealedFieldError {
    SealedFieldError::KeyShredded {
        subject_id: subject_id.to_owned(),
        key_id: Some(key_id.to_owned()),
    }
}

fn derive_subkey(
    master: &[u8; 32],
    domain: &[u8],
    key_id: &str,
) -> Result<[u8; 32], SealedFieldError> {
    let mut mac = HmacSha256::new_from_slice(master)
        .map_err(|_err| SealedFieldError::Encoding("invalid key length".to_owned()))?;
    mac.update(domain);
    mac.update(&[0_u8]);
    mac.update(key_id.as_bytes());
    let mut out = [0_u8; 32];
    out.copy_from_slice(&mac.finalize().into_bytes());
    Ok(out)
}

fn ctr_xor(
    enc_key: &[u8; 32],
    nonce: &[u8; 16],
    input: &[u8],
) -> Result<Vec<u8>, SealedFieldError> {
    let mut output = Vec::with_capacity(input.len());
    let mut counter: u32 = 0;
    for chunk in input.chunks(32) {
        let mut prf = HmacSha256::new_from_slice(enc_key)
            .map_err(|_err| SealedFieldError::Encoding("invalid key length".to_owned()))?;
        prf.update(CTR_BLOCK_DOMAIN);
        prf.update(nonce);
        prf.update(&counter.to_be_bytes());
        for (&byte, &mask) in chunk.iter().zip(prf.finalize().into_bytes().iter()) {
            output.push(byte ^ mask);
        }
        counter = counter
            .checked_add(1)
            .ok_or(SealedFieldError::InvalidInput("sealed payload too large"))?;
    }
    Ok(output)
}

fn compute_tag(
    mac_key: &[u8; 32],
    env: &SealedFieldEnvelope,
    field_path: &str,
) -> Result<[u8; 32], SealedFieldError> {
    let preimage = canonical_json_of(&(
        MAC_DOMAIN,
        env.version,
        &env.subject_id,
        &env.key_id,
        field_path,
        &env.nonce_hex,
        &env.ciphertext_b64,
    ))
    .map_err(|err| SealedFieldError::Encoding(err.to_string()))?;
    let mut mac = HmacSha256::new_from_slice(mac_key)
        .map_err(|_err| SealedFieldError::Encoding("invalid MAC key length".to_owned()))?;
    mac.update(&preimage);
    let mut out = [0_u8; 32];
    out.copy_from_slice(&mac.finalize().into_bytes());
    Ok(out)
}

fn compute_field_commitment(
    env: &SealedFieldEnvelope,
    field_path: &str,
) -> Result<String, SealedFieldError> {
    let preimage = canonical_json_of(&(
        FIELD_COMMITMENT_DOMAIN,
        env.version,
        &env.subject_id,
        &env.key_id,
        field_path,
        &env.nonce_hex,
        &env.ciphertext_b64,
        &env.tag_hex,
    ))
    .map_err(|err| SealedFieldError::Encoding(err.to_string()))?;
    Ok(HashProfile::Norn1.hash_canonical_bytes(&preimage))
}

fn compute_shred_commitment(
    subject_id: &str,
    key_id: &str,
    shredded_at_ms: u64,
) -> Result<String, SealedFieldError> {
    let preimage = canonical_json_of(&(SHRED_RECEIPT_DOMAIN, subject_id, key_id, shredded_at_ms))
        .map_err(|err| SealedFieldError::Encoding(err.to_string()))?;
    Ok(HashProfile::Norn1.hash_canonical_bytes(&preimage))
}

fn encode_hex(bytes: &[u8]) -> String {
    bytes.iter().fold(
        String::with_capacity(bytes.len().saturating_mul(2)),
        |mut out, byte| {
            let _written = write!(out, "{byte:02x}");
            out
        },
    )
}

fn decode_hex(text: &str) -> Option<Vec<u8>> {
    let (chunks, remainder) = text.as_bytes().as_chunks::<2>();
    if !remainder.is_empty() {
        return None;
    }
    chunks
        .iter()
        .map(|&[hi, lo]| {
            let high = char::from(hi).to_digit(16)?;
            let low = char::from(lo).to_digit(16)?;
            u8::try_from(high.checked_mul(16)?.checked_add(low)?).ok()
        })
        .collect()
}

fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    left.iter()
        .zip(right.iter())
        .fold(0_u8, |acc, (&lhs, &rhs)| acc | (lhs ^ rhs))
        == 0
}

#[cfg(test)]
mod tests {
    use ct_merkle::mem_backed_tree::MemoryBackedTree;
    use transparency_sha2::Sha256;

    use super::{
        SealedFieldError, SubjectKey, SubjectKeyStore, SubjectKeyVault, seal_field, unseal_field,
    };

    #[test]
    fn seal_unseal_tamper_and_shred_preserves_receipt_chain()
    -> Result<(), Box<dyn std::error::Error>> {
        norn_testkit::check_property(
            &norn_testkit::Settings::new(file!()).cases(6),
            &(proptest::array::uniform16(proptest::num::u8::ANY)),
            |nonce| {
                let run = || -> Result<(), Box<dyn std::error::Error>> {
                    let mut vault = SubjectKeyVault::new();
                    let alice_key = SubjectKey::new("dek-alice-v1", [0x11_u8; 32])?;
                    vault.register_subject_key("subject-alice", alice_key.clone())?;
                    vault.register_subject_key(
                        "subject-bob",
                        SubjectKey::new("dek-bob-v1", [0x22_u8; 32])?,
                    )?;

                    let alice_plain = r#"{"email":"alice@example.org","ssn":"000-11-2222"}"#;
                    let bob_plain = r#"{"email":"bob@example.org"}"#;
                    let alice_env =
                        vault.seal_field("subject-alice", "customer.pii", alice_plain, nonce)?;
                    let bob_env =
                        vault.seal_field("subject-bob", "customer.pii", bob_plain, [9_u8; 16])?;

                    assert!(!alice_env.ciphertext_b64.contains("alice@example.org"));
                    assert!(
                        alice_env.verify_commitment("customer.pii")
                            && !alice_env.verify_commitment("customer.other")
                    );
                    assert_eq!(vault.unseal_field(&alice_env, "customer.pii")?, alice_plain);

                    let mut tree: MemoryBackedTree<Sha256, String> = MemoryBackedTree::new();
                    let alice_digest = alice_env.canonical_digest()?;
                    tree.push(alice_digest.clone());
                    tree.push(bob_env.canonical_digest()?);
                    let proof = tree.prove_inclusion(0);
                    assert!(
                        tree.root()
                            .verify_inclusion(&alice_digest, 0, &proof)
                            .is_ok()
                    );

                    let mut tampered = alice_env.clone();
                    tampered.ciphertext_b64.push('A');
                    assert_eq!(
                        unseal_field(&tampered, "customer.pii", &alice_key),
                        Err(SealedFieldError::CommitmentMismatch)
                    );
                    assert_eq!(
                        unseal_field(&alice_env, "customer.wrong", &alice_key),
                        Err(SealedFieldError::CommitmentMismatch)
                    );
                    let mut bad_tag = seal_field(
                        "subject-alice",
                        "customer.pii",
                        alice_plain,
                        &alice_key,
                        [8_u8; 16],
                    )?;
                    bad_tag.tag_hex = "00".repeat(32);
                    bad_tag.field_commitment_sha256 =
                        super::compute_field_commitment(&bad_tag, "customer.pii")?;
                    assert_eq!(
                        unseal_field(&bad_tag, "customer.pii", &alice_key),
                        Err(SealedFieldError::AuthenticationFailed)
                    );

                    let receipt = vault.shred_subject_key("subject-alice", 1_770_000_000_000)?;
                    assert!(receipt.verify_commitment() && vault.is_shredded("subject-alice"));
                    assert_eq!(
                        vault.unseal_field(&alice_env, "customer.pii"),
                        Err(SealedFieldError::KeyShredded {
                            subject_id: "subject-alice".to_owned(),
                            key_id: Some("dek-alice-v1".to_owned()),
                        })
                    );
                    assert!(
                        alice_env.verify_commitment("customer.pii")
                            && alice_env.canonical_digest()? == alice_digest
                    );
                    assert!(
                        tree.root()
                            .verify_inclusion(&alice_digest, 0, &proof)
                            .is_ok()
                    );
                    assert_eq!(vault.unseal_field(&bob_env, "customer.pii")?, bob_plain);
                    Ok(())
                };
                let result = run();
                result
                    .map_err(|error| proptest::test_runner::TestCaseError::fail(error.to_string()))
            },
        );
        Ok(())
    }

    #[cfg(feature = "native")]
    #[test]
    fn sqlite_subject_key_store_persists_and_shreds_atomically()
    -> Result<(), Box<dyn std::error::Error>> {
        norn_testkit::check_property(
            &norn_testkit::Settings::new(file!()).cases(6),
            &(proptest::array::uniform16(proptest::num::u8::ANY)),
            |nonce| {
                let run = || -> Result<(), Box<dyn std::error::Error>> {
                    let store =
                        SubjectKeyStore::open(crate::engine::NativeEngine::open_in_memory()?)?;
                    store.register_subject_key(
                        "subj-1",
                        &SubjectKey::new("dek-sql-1", [0x5a_u8; 32])?,
                    )??;
                    let env =
                        store.seal_field("subj-1", "profile.ssn", r#""123-45-6789""#, nonce)??;
                    assert_eq!(
                        store.unseal_field(&env, "profile.ssn")??,
                        r#""123-45-6789""#
                    );
                    let shred = store.shred_subject_key("subj-1", 1_770_000_123_456)??;
                    assert!(
                        shred.verify_commitment() && store.shred_receipt("subj-1")? == Some(shred)
                    );
                    assert!(matches!(
                        store.unseal_field(&env, "profile.ssn")?,
                        Err(SealedFieldError::KeyShredded { .. })
                    ));
                    assert!(env.verify_commitment("profile.ssn"));
                    Ok(())
                };
                let result = run();
                result
                    .map_err(|error| proptest::test_runner::TestCaseError::fail(error.to_string()))
            },
        );
        Ok(())
    }
}
