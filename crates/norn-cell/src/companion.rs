use chacha20poly1305::aead::AeadInOut as _;
use chacha20poly1305::{KeyInit as _, XChaCha20Poly1305};
use hkdf::Hkdf;
use serde::{Deserialize, Serialize};
use subtle::ConstantTimeEq as _;
use transparency_sha2::Sha256;
use zeroize::Zeroizing;

use crate::CellError;
use crate::codec::canonical_json;
use crate::export::ExportManifest;
use crate::sight_restore::StoredSights;

pub struct CompanionKey(Zeroizing<[u8; 32]>);

impl std::fmt::Debug for CompanionKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CompanionKey").finish_non_exhaustive()
    }
}

impl CompanionKey {
    pub fn read(mut source: impl std::io::Read) -> Result<Self, CellError> {
        let mut key = Zeroizing::new([0_u8; 32]);
        let whole = source.read_exact(key.as_mut_slice()).is_ok()
            && source.read(&mut [0_u8; 1]).is_ok_and(|more| more == 0);
        whole
            .then_some(Self(key))
            .ok_or_else(|| CellError::Encoding("a companion key is exactly 32 bytes".to_owned()))
    }
}

const MAGIC: &[u8] = b"norn.cell.companion/1\n";
const SEAL_DOMAIN: &[u8] = b"norn.export-audit.v1.seal\0";
const KEY_ID_DOMAIN: &[u8] = b"norn.export-audit.v1.key-id\0";
const KEY_ID_BYTES: usize = 16;
const SALT_BYTES: usize = 32;
const NONCE_BYTES: usize = 24;
const TAG_BYTES: usize = 16;
const LENGTH_BYTES: usize = 8;

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct CompanionContent {
    pub(crate) action_sight: StoredSights,
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Header {
    key_id: String,
    salt: String,
    cell_id: String,
    scope: String,
    head_commit_seq: u64,
    head_hash: String,
}

struct Derived {
    key_id: [u8; KEY_ID_BYTES],
    seal: Zeroizing<[u8; 32]>,
}

fn derive(secret: &[u8; 32], salt: &[u8], cell_id: &str) -> Result<Derived, CellError> {
    let failed = |_length| CellError::Encoding("companion key derivation failed".to_owned());
    let source = Hkdf::<Sha256>::new(Some(salt), secret);
    let (mut key_id, mut seal) = ([0_u8; KEY_ID_BYTES], Zeroizing::new([0_u8; 32]));
    source
        .expand_multi_info(&[KEY_ID_DOMAIN, cell_id.as_bytes()], &mut key_id)
        .map_err(failed)?;
    source
        .expand_multi_info(&[SEAL_DOMAIN, cell_id.as_bytes()], &mut *seal)
        .map_err(failed)?;
    Ok(Derived { key_id, seal })
}

fn cell_id(export: &ExportManifest) -> Result<&str, CellError> {
    export
        .bindings
        .get("cell_id")
        .map(String::as_str)
        .ok_or_else(|| CellError::Encoding("the export names no cell".to_owned()))
}

fn header(export: &ExportManifest, key_id: &[u8], salt: &[u8]) -> Result<Header, CellError> {
    Ok(Header {
        key_id: hex::encode(key_id),
        salt: hex::encode(salt),
        cell_id: cell_id(export)?.to_owned(),
        scope: export.scope.clone(),
        head_commit_seq: export.head_commit_seq,
        head_hash: export.head_hash.clone(),
    })
}

pub(crate) fn seal(
    key: &CompanionKey,
    export: &ExportManifest,
    content: &CompanionContent,
    randomness: impl Fn(&mut [u8]) -> Result<(), CellError>,
) -> Result<Vec<u8>, CellError> {
    let (mut salt, mut nonce) = ([0_u8; SALT_BYTES], [0_u8; NONCE_BYTES]);
    randomness(&mut salt)?;
    randomness(&mut nonce)?;
    let derived = derive(&key.0, &salt, cell_id(export)?)?;
    let head = canonical_json(&header(export, &derived.key_id, &salt)?)?;
    let head_len = u32::try_from(head.len()).map_err(|_size| CellError::OutOfRange("companion"))?;
    let bound = [MAGIC, &head_len.to_be_bytes(), head.as_bytes(), &nonce].concat();
    let body = Zeroizing::new(canonical_json(content)?.into_bytes());
    let body_len = u64::try_from(body.len()).map_err(|_size| CellError::OutOfRange("companion"))?;
    let used = [bound.len(), TAG_BYTES, LENGTH_BYTES, body.len()]
        .into_iter()
        .try_fold(0_usize, usize::checked_add)
        .ok_or(CellError::OutOfRange("companion"))?;
    let padding = crate::companion_core::padding(used).ok_or(CellError::OutOfRange("companion"))?;
    let mut sealed = [
        &body_len.to_be_bytes(),
        body.as_slice(),
        &vec![0_u8; padding],
    ]
    .concat();
    let tag = XChaCha20Poly1305::new((&*derived.seal).into())
        .encrypt_inout_detached((&nonce).into(), &bound, sealed.as_mut_slice().into())
        .map_err(|_size| CellError::OutOfRange("companion"))?;
    Ok([bound.as_slice(), tag.as_slice(), sealed.as_slice()].concat())
}

pub(crate) fn open(
    key: &CompanionKey,
    export: &ExportManifest,
    file: &[u8],
) -> Option<CompanionContent> {
    let rest = file.strip_prefix(MAGIC)?;
    let (head_len, rest) = rest.split_first_chunk::<4>()?;
    let head_len = usize::try_from(u32::from_be_bytes(*head_len)).ok()?;
    let (head, rest) = rest.split_at_checked(head_len)?;
    let (nonce, rest) = rest.split_first_chunk::<NONCE_BYTES>()?;
    let (tag, sealed) = rest.split_first_chunk::<TAG_BYTES>()?;
    let given: Header = serde_json::from_str(str::from_utf8(head).ok()?).ok()?;
    let salt = hex::decode(&given.salt).ok()?;
    let derived = derive(&key.0, &salt, cell_id(export).ok()?).ok()?;
    let key_id = hex::decode(&given.key_id).ok()?;
    if !bool::from(derived.key_id.as_slice().ct_eq(&key_id))
        || given != header(export, &derived.key_id, &salt).ok()?
    {
        return None;
    }
    let bound = file.get(..file.len().checked_sub(rest.len())?)?;
    let mut content = Zeroizing::new(sealed.to_vec());
    XChaCha20Poly1305::new((&*derived.seal).into())
        .decrypt_inout_detached(
            nonce.into(),
            bound,
            content.as_mut_slice().into(),
            tag.into(),
        )
        .ok()?;
    let (length, body) = content.split_first_chunk::<LENGTH_BYTES>()?;
    let length = usize::try_from(u64::from_be_bytes(*length)).ok()?;
    serde_json::from_str(str::from_utf8(body.get(..length)?).ok()?).ok()
}
