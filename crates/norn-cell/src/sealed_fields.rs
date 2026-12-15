//! Per-subject sealed fields for crypto-shredding on immutable commit logs.

use std::collections::BTreeMap;
use std::fmt::{self, Write as _};
use std::sync::atomic::{Ordering, compiler_fence};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use hmac::{Hmac, KeyInit as _, Mac as _};
use norn_ir::canonical::{HashProfile, canonical_json_of};
use serde::{Deserialize, Serialize};
use transparency_sha2::Sha256;

use crate::CellError;
use crate::engine::{MAX_SAFE_INTEGER, SqlEngine, SqlValue, params};

pub const SEALED_FIELD_VERSION: u32 = 1;
const ENC_KEY_DOMAIN: &[u8] = b"norn.sealed-field.enc-key/1";
const MAC_KEY_DOMAIN: &[u8] = b"norn.sealed-field.mac-key/1";
const CTR_BLOCK_DOMAIN: &[u8] = b"norn.sealed-field.ctr/1";
const SUBJECT_KEY_DDL: &str = r#"
CREATE TABLE IF NOT EXISTS "_norn_subject_key" ("subject_id" TEXT NOT NULL PRIMARY KEY, "key_id" TEXT NOT NULL, "key_material" BLOB NOT NULL);
CREATE TABLE IF NOT EXISTS "_norn_subject_shred_receipt" ("subject_id" TEXT NOT NULL PRIMARY KEY, "key_id" TEXT NOT NULL, "shredded_at_ms" INTEGER NOT NULL, "commitment_sha256" TEXT NOT NULL);
"#;

type HmacSha256 = Hmac<Sha256>;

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
    #[derive(Clone, PartialEq, Eq)]
    pub struct SubjectKey { key_id: String, material: [u8; 32] }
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
        Ok(Self { key_id, material })
    }
    #[must_use]
    pub fn key_id(&self) -> &str {
        &self.key_id
    }
    #[must_use]
    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.material
    }
}
impl fmt::Debug for SubjectKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SubjectKey")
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

impl SealedFieldEnvelope {
    #[must_use]
    pub fn verify_commitment(&self, field_path: &str) -> bool {
        self.version == SEALED_FIELD_VERSION
            && !self.subject_id.trim().is_empty()
            && !self.key_id.trim().is_empty()
            && !field_path.trim().is_empty()
            && field_commitment(self, field_path)
                .is_ok_and(|e| ct_eq(e.as_bytes(), self.field_commitment_sha256.as_bytes()))
    }
}
impl ShredReceipt {
    #[must_use]
    pub fn verify_commitment(&self) -> bool {
        shred_commitment(&self.subject_id, &self.key_id, self.shredded_at_ms)
            .is_ok_and(|e| ct_eq(e.as_bytes(), self.commitment_sha256.as_bytes()))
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
    let (enc_key, mac_key) = (
        subkey(&key.material, ENC_KEY_DOMAIN, &key.key_id)?,
        subkey(&key.material, MAC_KEY_DOMAIN, &key.key_id)?,
    );
    let mut env = SealedFieldEnvelope {
        version: SEALED_FIELD_VERSION,
        subject_id: subject_id.to_owned(),
        key_id: key.key_id.clone(),
        nonce_hex: encode_hex(&nonce),
        ciphertext_b64: STANDARD.encode(ctr_xor(&enc_key, &nonce, plaintext.as_bytes())?),
        tag_hex: String::new(),
        field_commitment_sha256: String::new(),
    };
    env.tag_hex = encode_hex(&compute_tag(&mac_key, &env, field_path)?);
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
    let tag = decode_hex(&env.tag_hex)
        .filter(|b| b.len() == 32)
        .ok_or_else(|| SealedFieldError::Encoding("tag must be 64 hex digits".to_owned()))?;
    if !ct_eq(
        &compute_tag(
            &subkey(&key.material, MAC_KEY_DOMAIN, &key.key_id)?,
            env,
            field_path,
        )?,
        &tag,
    ) {
        return Err(SealedFieldError::AuthenticationFailed);
    }
    let ct = STANDARD
        .decode(&env.ciphertext_b64)
        .map_err(|e| SealedFieldError::Encoding(e.to_string()))?;
    String::from_utf8(ctr_xor(
        &subkey(&key.material, ENC_KEY_DOMAIN, &key.key_id)?,
        &nonce,
        &ct,
    )?)
    .map_err(|e| SealedFieldError::Encoding(e.to_string()))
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
fn hmac_bytes(key: &[u8; 32], parts: &[&[u8]]) -> Result<[u8; 32], SealedFieldError> {
    let mut mac = HmacSha256::new_from_slice(key)
        .map_err(|_len| SealedFieldError::Encoding("invalid key length".to_owned()))?;
    for p in parts {
        mac.update(p);
    }
    let mut out = [0_u8; 32];
    out.copy_from_slice(&mac.finalize().into_bytes());
    Ok(out)
}
fn subkey(master: &[u8; 32], domain: &[u8], key_id: &str) -> Result<[u8; 32], SealedFieldError> {
    hmac_bytes(master, &[domain, &[0_u8], key_id.as_bytes()])
}
fn ctr_xor(
    enc_key: &[u8; 32],
    nonce: &[u8; 16],
    input: &[u8],
) -> Result<Vec<u8>, SealedFieldError> {
    let (mut out, mut ctr) = (Vec::with_capacity(input.len()), 0_u32);
    for chunk in input.chunks(32) {
        let block = hmac_bytes(enc_key, &[CTR_BLOCK_DOMAIN, nonce, &ctr.to_be_bytes()])?;
        out.extend(chunk.iter().zip(block.iter()).map(|(&b, &m)| b ^ m));
        ctr = ctr
            .checked_add(1)
            .ok_or(SealedFieldError::InvalidInput("sealed payload too large"))?;
    }
    Ok(out)
}
fn canon_hash<T: Serialize>(v: &T) -> Result<String, SealedFieldError> {
    let pre = canonical_json_of(v).map_err(|e| SealedFieldError::Encoding(e.to_string()))?;
    Ok(HashProfile::Norn1.hash_canonical_bytes(&pre))
}
fn compute_tag(
    mac_key: &[u8; 32],
    e: &SealedFieldEnvelope,
    path: &str,
) -> Result<[u8; 32], SealedFieldError> {
    let pre = canonical_json_of(&(
        "norn.sealed-field.mac/1",
        e.version,
        &e.subject_id,
        &e.key_id,
        path,
        &e.nonce_hex,
        &e.ciphertext_b64,
    ))
    .map_err(|err| SealedFieldError::Encoding(err.to_string()))?;
    hmac_bytes(mac_key, &[&pre])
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
fn ct_eq(left: &[u8], right: &[u8]) -> bool {
    left.len() == right.len()
        && left
            .iter()
            .zip(right.iter())
            .fold(0_u8, |a, (&l, &r)| a | (l ^ r))
            == 0
}
