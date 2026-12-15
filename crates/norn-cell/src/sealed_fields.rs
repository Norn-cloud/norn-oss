//! Per-subject sealed fields for crypto-shredding on immutable commit logs.

use std::collections::BTreeMap;
use std::fmt::{self, Write as _};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use chacha20poly1305::aead::AeadInOut as _;
use chacha20poly1305::{ChaCha20Poly1305, KeyInit as _};
use hkdf::Hkdf;
use norn_ir::canonical::{HashProfile, canonical_json_of};
use serde::{Deserialize, Serialize};
use subtle::ConstantTimeEq as _;
use transparency_sha2::Sha256;
use zeroize::Zeroizing;

use crate::CellError;
use crate::engine::{MAX_SAFE_INTEGER, SqlEngine, SqlValue, params};

pub const SEALED_FIELD_VERSION: u32 = 2;
const AEAD_INFO_DOMAIN: &[u8] = b"norn.sealed-field.aead/2";
const AAD_DOMAIN: &str = "norn.sealed-field.aad/2";
const SUBJECT_KEY_DDL: &str = r#"
CREATE TABLE IF NOT EXISTS "_norn_subject_key" ("subject_id" TEXT NOT NULL PRIMARY KEY, "key_id" TEXT NOT NULL, "key_material" BLOB NOT NULL);
CREATE TABLE IF NOT EXISTS "_norn_subject_shred_receipt" ("subject_id" TEXT NOT NULL PRIMARY KEY, "key_id" TEXT NOT NULL, "shredded_at_ms" INTEGER NOT NULL, "commitment_sha256" TEXT NOT NULL);
"#;

macro_rules! sealed_types { ($($item:item)*) => {$($item)*}; }

sealed_types! {
    #[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
    pub enum SealedFieldError {
        #[error("sealed field key for subject `{subject_id}` has been shredded")] KeyShredded { subject_id: String, key_id: Option<String> },
        #[error("no sealed field key registered for subject `{subject_id}`")] KeyNotFound { subject_id: String },
        #[error("sealed field key id mismatch: expected `{expected}`, got `{actual}`")] KeyIdMismatch { expected: String, actual: String },
        #[error("unsupported sealed field envelope version `{0}`")] UnsupportedVersion(u32),
        #[error("sealed field authentication failed")] AuthenticationFailed,
        #[error("sealed field commitment mismatch")] CommitmentMismatch,
        #[error("invalid sealed field input: {0}")] InvalidInput(&'static str),
        #[error("sealed field encoding error: {0}")] Encoding(String),
    }
    #[derive(Clone)]
    pub struct SubjectKey { key_id: String, material: Zeroizing<[u8; 32]> }
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    pub struct SealedFieldEnvelope {
        pub version: u32, pub subject_id: String, pub key_id: String, pub nonce_hex: String,
        pub ciphertext_b64: String, pub tag_hex: String, pub field_commitment_sha256: String,
    }
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    pub struct ShredReceipt { pub subject_id: String, pub key_id: String, pub shredded_at_ms: u64, pub commitment_sha256: String }
    #[derive(Debug, Default)]
    pub struct SubjectKeyVault { active: BTreeMap<String, SubjectKey>, shredded: BTreeMap<String, ShredReceipt> }
    #[derive(Debug)]
    pub struct SubjectKeyStore<E> { engine: E }
}

impl SubjectKey {
    /// Construct a per-subject key from a non-blank `key_id` and 32 secret bytes.
    pub fn new(key_id: impl Into<String>, material: [u8; 32]) -> Result<Self, SealedFieldError> {
        let key_id = key_id.into();
        if key_id.trim().is_empty() {
            return Err(SealedFieldError::InvalidInput("key_id must not be blank"));
        }
        Ok(Self {
            key_id,
            material: Zeroizing::new(material),
        })
    }
    #[must_use]
    pub fn key_id(&self) -> &str {
        &self.key_id
    }
    #[must_use]
    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.material
    }
}
impl PartialEq for SubjectKey {
    fn eq(&self, other: &Self) -> bool {
        self.key_id == other.key_id && bool::from(self.material.ct_eq(&*other.material))
    }
}
impl Eq for SubjectKey {}
impl fmt::Debug for SubjectKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SubjectKey")
            .field("key_id", &self.key_id)
            .field("material", &"<redacted>")
            .finish()
    }
}

impl SealedFieldEnvelope {
    #[must_use]
    pub fn verify_commitment(&self, field_path: &str) -> bool {
        self.version == SEALED_FIELD_VERSION
            && !self.subject_id.trim().is_empty()
            && !self.key_id.trim().is_empty()
            && !field_path.trim().is_empty()
            && field_commitment(self, field_path).is_ok_and(|e| {
                bool::from(e.as_bytes().ct_eq(self.field_commitment_sha256.as_bytes()))
            })
    }
}
impl ShredReceipt {
    #[must_use]
    pub fn verify_commitment(&self) -> bool {
        shred_commitment(&self.subject_id, &self.key_id, self.shredded_at_ms)
            .is_ok_and(|e| bool::from(e.as_bytes().ct_eq(self.commitment_sha256.as_bytes())))
    }
}

/// Seal a canonical JSON field payload under `key` and `nonce`.
pub fn seal_field(
    subject_id: &str,
    field_path: &str,
    plaintext: &str,
    key: &SubjectKey,
    nonce: [u8; 16],
) -> Result<SealedFieldEnvelope, SealedFieldError> {
    if subject_id.trim().is_empty() || field_path.trim().is_empty() {
        return Err(SealedFieldError::InvalidInput(
            "subject_id and field_path must not be blank",
        ));
    }
    let nonce_hex = encode_hex(&nonce);
    let material = derive_aead_material(key, &nonce, subject_id, field_path)?;
    let aad = aead_aad(
        SEALED_FIELD_VERSION,
        subject_id,
        key.key_id(),
        field_path,
        &nonce_hex,
    )?;
    let cipher = ChaCha20Poly1305::new((&*material.key).into());
    let mut buf = plaintext.as_bytes().to_vec();
    let tag = cipher
        .encrypt_inout_detached((&*material.nonce).into(), &aad, buf.as_mut_slice().into())
        .map_err(|_err| SealedFieldError::InvalidInput("sealed payload too large"))?;
    let mut env = SealedFieldEnvelope {
        version: SEALED_FIELD_VERSION,
        subject_id: subject_id.to_owned(),
        key_id: key.key_id.clone(),
        nonce_hex,
        ciphertext_b64: STANDARD.encode(&buf),
        tag_hex: encode_hex(tag.as_slice()),
        field_commitment_sha256: String::new(),
    };
    env.field_commitment_sha256 = field_commitment(&env, field_path)?;
    Ok(env)
}

/// Authenticate and decrypt a [`SealedFieldEnvelope`] under `key`.
pub fn unseal_field(
    env: &SealedFieldEnvelope,
    field_path: &str,
    key: &SubjectKey,
) -> Result<String, SealedFieldError> {
    if env.version != SEALED_FIELD_VERSION {
        return Err(SealedFieldError::UnsupportedVersion(env.version));
    }
    if env.subject_id.trim().is_empty() || field_path.trim().is_empty() {
        return Err(SealedFieldError::InvalidInput(
            "subject_id and field_path must not be blank",
        ));
    }
    if env.key_id != key.key_id {
        return Err(SealedFieldError::KeyIdMismatch {
            expected: key.key_id.clone(),
            actual: env.key_id.clone(),
        });
    }
    if !env.verify_commitment(field_path) {
        return Err(SealedFieldError::CommitmentMismatch);
    }
    let nonce: [u8; 16] = decode_hex(&env.nonce_hex)
        .and_then(|b| b.try_into().ok())
        .ok_or_else(|| SealedFieldError::Encoding("nonce must be 32 hex digits".to_owned()))?;
    let tag_bytes: [u8; 16] = decode_hex(&env.tag_hex)
        .and_then(|b| b.try_into().ok())
        .ok_or_else(|| SealedFieldError::Encoding("tag must be 32 hex digits".to_owned()))?;
    let mut buf = STANDARD
        .decode(&env.ciphertext_b64)
        .map_err(|e| SealedFieldError::Encoding(e.to_string()))?;
    let material = derive_aead_material(key, &nonce, &env.subject_id, field_path)?;
    let aad = aead_aad(
        env.version,
        &env.subject_id,
        &env.key_id,
        field_path,
        &env.nonce_hex,
    )?;
    let cipher = ChaCha20Poly1305::new((&*material.key).into());
    cipher
        .decrypt_inout_detached(
            (&*material.nonce).into(),
            &aad,
            buf.as_mut_slice().into(),
            (&tag_bytes).into(),
        )
        .map_err(|_err| SealedFieldError::AuthenticationFailed)?;
    String::from_utf8(buf).map_err(|e| SealedFieldError::Encoding(e.to_string()))
}

impl SubjectKeyVault {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            active: BTreeMap::new(),
            shredded: BTreeMap::new(),
        }
    }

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
        if let Some(r) = self.shredded.get(&subject_id) {
            return Err(shredded_err(&subject_id, &r.key_id));
        }
        self.active.insert(subject_id, key);
        Ok(())
    }

    pub fn subject_key(&self, subject_id: &str) -> Result<&SubjectKey, SealedFieldError> {
        if let Some(r) = self.shredded.get(subject_id) {
            return Err(shredded_err(subject_id, &r.key_id));
        }
        self.active
            .get(subject_id)
            .ok_or_else(|| SealedFieldError::KeyNotFound {
                subject_id: subject_id.to_owned(),
            })
    }

    pub fn seal_field(
        &self,
        subject_id: &str,
        field_path: &str,
        plaintext: &str,
        nonce: [u8; 16],
    ) -> Result<SealedFieldEnvelope, SealedFieldError> {
        seal_field(
            subject_id,
            field_path,
            plaintext,
            self.subject_key(subject_id)?,
            nonce,
        )
    }

    pub fn unseal_field(
        &self,
        env: &SealedFieldEnvelope,
        field_path: &str,
    ) -> Result<String, SealedFieldError> {
        unseal_field(env, field_path, self.subject_key(&env.subject_id)?)
    }

    pub fn shred_subject_key(
        &mut self,
        subject_id: &str,
        shredded_at_ms: u64,
    ) -> Result<ShredReceipt, SealedFieldError> {
        if let Some(r) = self.shredded.get(subject_id) {
            return Err(shredded_err(subject_id, &r.key_id));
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
            commitment_sha256: shred_commitment(subject_id, &key_id, shredded_at_ms)?,
            key_id,
            shredded_at_ms,
        };
        self.shredded.insert(subject_id.to_owned(), receipt.clone());
        Ok(receipt)
    }

    #[must_use]
    pub fn shred_receipt(&self, subject_id: &str) -> Option<&ShredReceipt> {
        self.shredded.get(subject_id)
    }
}

impl<E: SqlEngine> SubjectKeyStore<E> {
    pub fn open(engine: E) -> Result<Self, CellError> {
        engine.execute_batch(SUBJECT_KEY_DDL)?;
        Ok(Self { engine })
    }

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
            if let Some(r) = self.shred_receipt(subject_id)? { return Ok(Err(shredded_err(subject_id, &r.key_id))); }
            self.engine.execute(
                r#"INSERT INTO "_norn_subject_key" ("subject_id","key_id","key_material") VALUES (?1,?2,?3) ON CONFLICT("subject_id") DO UPDATE SET "key_id"=excluded."key_id","key_material"=excluded."key_material""#,
                &[SqlValue::Text(subject_id.to_owned()), SqlValue::Text(key.key_id.clone()), SqlValue::Blob(key.as_bytes().to_vec())],
            )?;
            Ok(Ok(()))
        })
    }

    pub fn load_subject_key(
        &self,
        subject_id: &str,
    ) -> Result<Result<SubjectKey, SealedFieldError>, CellError> {
        if let Some(r) = self.shred_receipt(subject_id)? {
            return Ok(Err(shredded_err(subject_id, &r.key_id)));
        }
        let rows = self.engine.query(
            r#"SELECT "key_id","key_material" FROM "_norn_subject_key" WHERE "subject_id"=?1"#,
            params![subject_id],
        )?;
        let Some(row) = rows.first() else {
            return Ok(Err(SealedFieldError::KeyNotFound {
                subject_id: subject_id.to_owned(),
            }));
        };
        let (Some(SqlValue::Text(key_id)), Some(SqlValue::Blob(bytes))) = (row.first(), row.get(1))
        else {
            return Err(CellError::Encoding("corrupt subject key row".to_owned()));
        };
        let mat: [u8; 32] = bytes
            .as_slice()
            .try_into()
            .map_err(|_len| CellError::Encoding("subject key must be 32 bytes".to_owned()))?;
        Ok(SubjectKey::new(key_id.clone(), mat))
    }

    pub fn seal_field(
        &self,
        subject_id: &str,
        field_path: &str,
        plaintext: &str,
        nonce: [u8; 16],
    ) -> Result<Result<SealedFieldEnvelope, SealedFieldError>, CellError> {
        Ok(self
            .load_subject_key(subject_id)?
            .and_then(|k| seal_field(subject_id, field_path, plaintext, &k, nonce)))
    }

    pub fn unseal_field(
        &self,
        env: &SealedFieldEnvelope,
        field_path: &str,
    ) -> Result<Result<String, SealedFieldError>, CellError> {
        Ok(self
            .load_subject_key(&env.subject_id)?
            .and_then(|k| unseal_field(env, field_path, &k)))
    }

    pub fn shred_subject_key(
        &self,
        subject_id: &str,
        shredded_at_ms: u64,
    ) -> Result<Result<ShredReceipt, SealedFieldError>, CellError> {
        let ts = i64::try_from(shredded_at_ms)
            .ok()
            .filter(|v| *v <= MAX_SAFE_INTEGER)
            .ok_or(CellError::OutOfRange("shredded_at_ms"))?;
        self.engine.transaction(|| {
            if let Some(r) = self.shred_receipt(subject_id)? { return Ok(Err(shredded_err(subject_id, &r.key_id))); }
            let rows = self.engine.query(r#"SELECT "key_id" FROM "_norn_subject_key" WHERE "subject_id"=?1"#, params![subject_id])?;
            let Some(SqlValue::Text(key_id)) = rows.first().and_then(|r| r.first()) else {
                return Ok(Err(SealedFieldError::KeyNotFound { subject_id: subject_id.to_owned() }));
            };
            self.engine.execute(r#"DELETE FROM "_norn_subject_key" WHERE "subject_id"=?1"#, params![subject_id])?;
            let commitment = shred_commitment(subject_id, key_id, shredded_at_ms).map_err(|e| CellError::Encoding(e.to_string()))?;
            self.engine.execute(
                r#"INSERT INTO "_norn_subject_shred_receipt" ("subject_id","key_id","shredded_at_ms","commitment_sha256") VALUES (?1,?2,?3,?4)"#,
                params![subject_id, key_id, ts, commitment],
            )?;
            Ok(Ok(ShredReceipt { subject_id: subject_id.to_owned(), key_id: key_id.clone(), shredded_at_ms, commitment_sha256: commitment }))
        })
    }

    pub fn shred_receipt(&self, subject_id: &str) -> Result<Option<ShredReceipt>, CellError> {
        let rows = self.engine.query(r#"SELECT "key_id","shredded_at_ms","commitment_sha256" FROM "_norn_subject_shred_receipt" WHERE "subject_id"=?1"#, params![subject_id])?;
        let Some(row) = rows.first() else {
            return Ok(None);
        };
        let (Some(SqlValue::Text(key_id)), Some(SqlValue::Integer(ts)), Some(SqlValue::Text(c))) =
            (row.first(), row.get(1), row.get(2))
        else {
            return Err(CellError::Encoding("corrupt shred receipt row".to_owned()));
        };
        Ok(Some(ShredReceipt {
            subject_id: subject_id.to_owned(),
            key_id: key_id.clone(),
            shredded_at_ms: u64::try_from(*ts)
                .map_err(|_neg| CellError::OutOfRange("shredded_at_ms"))?,
            commitment_sha256: c.clone(),
        }))
    }
}

fn shredded_err(subject_id: &str, key_id: &str) -> SealedFieldError {
    SealedFieldError::KeyShredded {
        subject_id: subject_id.to_owned(),
        key_id: Some(key_id.to_owned()),
    }
}
struct AeadMaterial {
    key: Zeroizing<[u8; 32]>,
    nonce: Zeroizing<[u8; 12]>,
}
fn derive_aead_material(
    key: &SubjectKey,
    nonce: &[u8; 16],
    subject_id: &str,
    field_path: &str,
) -> Result<AeadMaterial, SealedFieldError> {
    let hk = Hkdf::<Sha256>::new(Some(nonce), key.as_bytes());
    let mut okm = Zeroizing::new([0_u8; 44]);
    hk.expand_multi_info(
        &[
            AEAD_INFO_DOMAIN,
            &[0_u8],
            subject_id.as_bytes(),
            &[0_u8],
            key.key_id().as_bytes(),
            &[0_u8],
            field_path.as_bytes(),
        ],
        &mut *okm,
    )
    .map_err(|_err| SealedFieldError::Encoding("hkdf expand failed".to_owned()))?;
    let (Some(k), Some(n)) = (okm.first_chunk::<32>(), okm.last_chunk::<12>()) else {
        return Err(SealedFieldError::Encoding(
            "hkdf output length mismatch".to_owned(),
        ));
    };
    let mut enc_key = Zeroizing::new([0_u8; 32]);
    enc_key.copy_from_slice(k);
    let mut aead_nonce = Zeroizing::new([0_u8; 12]);
    aead_nonce.copy_from_slice(n);
    Ok(AeadMaterial {
        key: enc_key,
        nonce: aead_nonce,
    })
}
fn aead_aad(
    version: u32,
    subject_id: &str,
    key_id: &str,
    field_path: &str,
    nonce_hex: &str,
) -> Result<Vec<u8>, SealedFieldError> {
    canonical_json_of(&(
        AAD_DOMAIN, version, subject_id, key_id, field_path, nonce_hex,
    ))
    .map_err(|err| SealedFieldError::Encoding(err.to_string()))
}
fn canon_hash<T: Serialize>(v: &T) -> Result<String, SealedFieldError> {
    let pre = canonical_json_of(v).map_err(|e| SealedFieldError::Encoding(e.to_string()))?;
    Ok(HashProfile::Norn1.hash_canonical_bytes(&pre))
}
fn field_commitment(e: &SealedFieldEnvelope, path: &str) -> Result<String, SealedFieldError> {
    canon_hash(&(
        "norn.sealed-field.commitment/1",
        e.version,
        &e.subject_id,
        &e.key_id,
        path,
        &e.nonce_hex,
        &e.ciphertext_b64,
        &e.tag_hex,
    ))
}
fn shred_commitment(
    subject_id: &str,
    key_id: &str,
    shredded_at_ms: u64,
) -> Result<String, SealedFieldError> {
    canon_hash(&(
        "norn.sealed-field.shred-receipt/1",
        subject_id,
        key_id,
        shredded_at_ms,
    ))
}
fn encode_hex(bytes: &[u8]) -> String {
    bytes.iter().fold(
        String::with_capacity(bytes.len().saturating_mul(2)),
        |mut s, b| {
            let _written = write!(s, "{b:02x}");
            s
        },
    )
}
fn decode_hex(text: &str) -> Option<Vec<u8>> {
    let (chunks, rem) = text.as_bytes().as_chunks::<2>();
    if !rem.is_empty() {
        return None;
    }
    chunks
        .iter()
        .map(|&[h, l]| {
            u8::try_from(
                char::from(h)
                    .to_digit(16)?
                    .checked_mul(16)?
                    .checked_add(char::from(l).to_digit(16)?)?,
            )
            .ok()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_key(id: &str, fill: u8) -> Result<SubjectKey, SealedFieldError> {
        SubjectKey::new(id, [fill; 32])
    }

    #[test]
    fn seal_unseal_roundtrip_and_tamper_detection() -> Result<(), Box<dyn std::error::Error>> {
        let key = test_key("k-1", 0x42)?;
        let wrong_key = test_key("k-1", 0x99)?;
        let nonce = [0x11_u8; 16];
        let path = "customer.email";

        for plaintext in ["", r#"{"email":"alice@example.com"}"#, &"x".repeat(512)] {
            let env = seal_field("subj-1", path, plaintext, &key, nonce)?;
            assert_eq!(env.version, SEALED_FIELD_VERSION);
            assert_eq!(env.tag_hex.len(), 32);
            assert!(env.verify_commitment(path));
            assert_eq!(unseal_field(&env, path, &key)?, plaintext);
        }

        let env = seal_field("subj-1", path, r#""secret""#, &key, nonce)?;

        // Wrong key material with same key_id fails AEAD authentication.
        assert_eq!(
            unseal_field(&env, path, &wrong_key),
            Err(SealedFieldError::AuthenticationFailed)
        );

        // Tampered ciphertext without recomputing commitment fails commitment check.
        let mut tampered = env.clone();
        tampered.ciphertext_b64 = STANDARD.encode(b"tampered");
        assert_eq!(
            unseal_field(&tampered, path, &key),
            Err(SealedFieldError::CommitmentMismatch)
        );

        // Tampered ciphertext with recomputed commitment fails AEAD authentication.
        tampered.field_commitment_sha256 = field_commitment(&tampered, path)?;
        assert_eq!(
            unseal_field(&tampered, path, &key),
            Err(SealedFieldError::AuthenticationFailed)
        );

        // Tampered tag with recomputed commitment fails AEAD authentication.
        let mut bad_tag = env.clone();
        bad_tag.tag_hex = encode_hex(&[0x00_u8; 16]);
        bad_tag.field_commitment_sha256 = field_commitment(&bad_tag, path)?;
        assert_eq!(
            unseal_field(&bad_tag, path, &key),
            Err(SealedFieldError::AuthenticationFailed)
        );

        // Wrong field_path even with recomputed commitment fails AEAD authentication (AAD + HKDF binding).
        let mut wrong_path = env.clone();
        wrong_path.field_commitment_sha256 = field_commitment(&wrong_path, "customer.phone")?;
        assert_eq!(
            unseal_field(&wrong_path, "customer.phone", &key),
            Err(SealedFieldError::AuthenticationFailed)
        );

        // Legacy v1 envelopes are rejected explicitly.
        let mut legacy = env;
        legacy.version = 1;
        assert_eq!(
            unseal_field(&legacy, path, &key),
            Err(SealedFieldError::UnsupportedVersion(1))
        );

        Ok(())
    }

    #[test]
    fn subject_key_redacts_debug_and_vault_shred_works() -> Result<(), Box<dyn std::error::Error>> {
        let key_a = test_key("k-1", 0xAA)?;
        let key_b = test_key("k-1", 0xAA)?;
        let key_c = test_key("k-1", 0xBB)?;
        assert_eq!(key_a, key_b);
        assert_ne!(key_a, key_c);
        let debug_repr = format!("{key_a:?}");
        assert!(debug_repr.contains("<redacted>"));
        assert!(!debug_repr.contains("170"));

        let mut vault = SubjectKeyVault::new();
        vault.register_subject_key("subj-1", key_a)?;
        let env = vault.seal_field("subj-1", "ssn", r#""123-45-6789""#, [7_u8; 16])?;
        assert_eq!(vault.unseal_field(&env, "ssn")?, r#""123-45-6789""#);

        let receipt = vault.shred_subject_key("subj-1", 1_700_000_000_000)?;
        assert!(receipt.verify_commitment());
        assert!(matches!(
            vault.unseal_field(&env, "ssn"),
            Err(SealedFieldError::KeyShredded { .. })
        ));
        Ok(())
    }
}
