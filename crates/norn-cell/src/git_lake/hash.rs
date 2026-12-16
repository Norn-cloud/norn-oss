//! Git object hashing (`SHA-1` and `SHA-256`), OID validation, and object graph parsing.

use std::fmt;

use serde::{Deserialize, Serialize};
use transparency_sha2::{Digest as _, Sha256};

use super::GitLakeError;

/// Hash algorithm used by a Git repository.
#[derive(
    Debug, Default, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum GitHashFormat {
    /// Standard 20-byte (40-hex-character) `SHA-1` object format.
    #[default]
    Sha1,
    /// Modern 32-byte (64-hex-character) `SHA-256` object format.
    Sha256,
}

impl GitHashFormat {
    /// Raw byte length of an object digest.
    #[must_use]
    pub const fn raw_len(self) -> usize {
        match self {
            Self::Sha1 => 20,
            Self::Sha256 => 32,
        }
    }

    /// Lowercase hexadecimal string length of an object digest.
    #[must_use]
    pub const fn hex_len(self) -> usize {
        match self {
            Self::Sha1 => 40,
            Self::Sha256 => 64,
        }
    }

    /// Wire format name used by Git capabilities.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Sha1 => "sha1",
            Self::Sha256 => "sha256",
        }
    }
}

/// Core Git object types stored in packs and manifests.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GitObjectKind {
    /// Commit object (`PACK` type 1).
    Commit,
    /// Tree object (`PACK` type 2).
    Tree,
    /// Blob object (`PACK` type 3).
    Blob,
    /// Annotated tag object (`PACK` type 4).
    Tag,
}

impl GitObjectKind {
    /// Numeric type identifier in a Git `PACK` v2 object header.
    #[must_use]
    pub const fn pack_type_id(self) -> u8 {
        match self {
            Self::Commit => 1,
            Self::Tree => 2,
            Self::Blob => 3,
            Self::Tag => 4,
        }
    }

    /// Decode a base object type from a Git `PACK` v2 header nibble.
    #[must_use]
    pub const fn from_pack_type_id(id: u8) -> Option<Self> {
        match id {
            1 => Some(Self::Commit),
            2 => Some(Self::Tree),
            3 => Some(Self::Blob),
            4 => Some(Self::Tag),
            _ => None,
        }
    }

    /// Canonical ASCII type label used in Git loose-object headers.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Commit => "commit",
            Self::Tree => "tree",
            Self::Blob => "blob",
            Self::Tag => "tag",
        }
    }
}

/// Validated lowercase hexadecimal Git object identifier (`SHA-1` or `SHA-256`).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct GitOid(String);

impl GitOid {
    /// Parse a lowercase hex OID matching a specific [`GitHashFormat`].
    pub fn parse(format: GitHashFormat, value: &str) -> Result<Self, GitLakeError> {
        if value.len() != format.hex_len() || !is_lower_hex(value) {
            return Err(GitLakeError::InvalidOid(format!(
                "expected {} lowercase hex chars for {}, got `{value}`",
                format.hex_len(),
                format.as_str()
            )));
        }
        Ok(Self(value.to_owned()))
    }

    /// Parse a lowercase hex OID matching either `SHA-1` (40 hex) or `SHA-256` (64 hex).
    pub fn parse_any(value: &str) -> Result<Self, GitLakeError> {
        if (value.len() == 40 || value.len() == 64) && is_lower_hex(value) {
            return Ok(Self(value.to_owned()));
        }
        Err(GitLakeError::InvalidOid(format!(
            "expected 40 or 64 lowercase hex chars, got `{value}`"
        )))
    }

    /// Construct a [`GitOid`] from raw digest bytes.
    pub fn from_raw_bytes(format: GitHashFormat, raw: &[u8]) -> Result<Self, GitLakeError> {
        if raw.len() != format.raw_len() {
            return Err(GitLakeError::InvalidOid(format!(
                "expected {} raw bytes for {}, got {}",
                format.raw_len(),
                format.as_str(),
                raw.len()
            )));
        }
        Ok(Self(hex::encode(raw)))
    }

    /// Decode this OID into raw digest bytes.
    pub fn to_raw_bytes(&self) -> Result<Vec<u8>, GitLakeError> {
        hex::decode(&self.0).map_err(|err| GitLakeError::InvalidOid(err.to_string()))
    }

    /// All-zero sentinel OID used for ref creation and deletion.
    #[must_use]
    pub fn zero(format: GitHashFormat) -> Self {
        Self("0".repeat(format.hex_len()))
    }

    /// Returns `true` when every hex digit is `'0'`.
    #[must_use]
    pub fn is_zero(&self) -> bool {
        self.0.bytes().all(|byte| byte == b'0')
    }

    /// Infer the [`GitHashFormat`] from this OID's validated length.
    #[must_use]
    pub fn format(&self) -> GitHashFormat {
        if self.0.len() == 64 {
            GitHashFormat::Sha256
        } else {
            GitHashFormat::Sha1
        }
    }

    /// Borrow the canonical lowercase hexadecimal representation.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for GitOid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl TryFrom<String> for GitOid {
    type Error = GitLakeError;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::parse_any(&value)
    }
}

impl From<GitOid> for String {
    fn from(value: GitOid) -> Self {
        value.0
    }
}

fn is_lower_hex(value: &str) -> bool {
    value
        .bytes()
        .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

/// Streaming pure-Rust FIPS 180-4 `SHA-1` hasher.
#[derive(Debug, Clone)]
pub struct Sha1Hasher {
    state: [u32; 5],
    buffer: [u8; 64],
    buffered: usize,
    total_len: u64,
}

impl Default for Sha1Hasher {
    fn default() -> Self {
        Self::new()
    }
}

impl Sha1Hasher {
    /// Initialize a fresh `SHA-1` digest state.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            state: [
                0x6745_2301,
                0xefcd_ab89,
                0x98ba_dcfe,
                0x1032_5476,
                0xc3d2_e1f0,
            ],
            buffer: [0_u8; 64],
            buffered: 0,
            total_len: 0,
        }
    }

    /// Absorb additional input bytes into the hash state.
    pub fn update(&mut self, data: &[u8]) {
        let added = u64::try_from(data.len()).unwrap_or(0);
        self.total_len = self.total_len.wrapping_add(added);
        let mut offset = 0_usize;

        if self.buffered > 0 {
            let needed = 64_usize.saturating_sub(self.buffered);
            let take = needed.min(data.len());
            let end = self.buffered.wrapping_add(take);
            if let (Some(dst), Some(src)) =
                (self.buffer.get_mut(self.buffered..end), data.get(..take))
            {
                dst.copy_from_slice(src);
                self.buffered = end;
                offset = take;
            }
            if self.buffered == 64 {
                let block = self.buffer;
                compress_sha1_block(&mut self.state, &block);
                self.buffered = 0;
            }
        }

        while let Some(rest) = data.get(offset..) {
            if rest.len() < 64 {
                if !rest.is_empty()
                    && let Some(dst) = self.buffer.get_mut(..rest.len())
                {
                    dst.copy_from_slice(rest);
                    self.buffered = rest.len();
                }
                break;
            }
            let Some(chunk) = rest.get(..64) else {
                break;
            };
            let mut block = [0_u8; 64];
            block.copy_from_slice(chunk);
            compress_sha1_block(&mut self.state, &block);
            offset = offset.wrapping_add(64);
        }
    }

    /// Finalize the `SHA-1` computation and return the 20-byte digest.
    #[must_use]
    pub fn finalize(mut self) -> [u8; 20] {
        let bit_len = self.total_len.wrapping_mul(8);
        let pad_len = if self.buffered < 56 {
            56_usize.saturating_sub(self.buffered)
        } else {
            120_usize.saturating_sub(self.buffered)
        };
        let total_pad = pad_len.wrapping_add(8);
        let mut trailer = [0_u8; 128];
        if let Some(first) = trailer.first_mut() {
            *first = 0x80;
        }
        if let Some(len_slot) = trailer.get_mut(pad_len..total_pad) {
            len_slot.copy_from_slice(&bit_len.to_be_bytes());
        }
        if let Some(slice) = trailer.get(..total_pad) {
            self.update(slice);
        }

        let mut out = [0_u8; 20];
        let (chunks, _) = out.as_chunks_mut::<4>();
        for (chunk, word) in chunks.iter_mut().zip(self.state) {
            *chunk = word.to_be_bytes();
        }
        out
    }
}

fn compress_sha1_block(state: &mut [u32; 5], block: &[u8; 64]) {
    let mut schedule = [0_u32; 80];
    let (block_chunks, _) = block.as_chunks::<4>();
    for (slot, chunk) in schedule.iter_mut().take(16).zip(block_chunks) {
        *slot = u32::from_be_bytes(*chunk);
    }
    for idx in 16_usize..80_usize {
        let w3 = schedule.get(idx.wrapping_sub(3)).copied().unwrap_or(0);
        let w8 = schedule.get(idx.wrapping_sub(8)).copied().unwrap_or(0);
        let w14 = schedule.get(idx.wrapping_sub(14)).copied().unwrap_or(0);
        let w16 = schedule.get(idx.wrapping_sub(16)).copied().unwrap_or(0);
        if let Some(slot) = schedule.get_mut(idx) {
            *slot = (w3 ^ w8 ^ w14 ^ w16).rotate_left(1);
        }
    }

    let [mut st0, mut st1, mut st2, mut st3, mut st4] = *state;
    for (round, &word) in schedule.iter().enumerate() {
        let (mix, constant) = if round < 20 {
            ((st1 & st2) | ((!st1) & st3), 0x5a82_7999_u32)
        } else if round < 40 {
            (st1 ^ st2 ^ st3, 0x6ed9_eba1_u32)
        } else if round < 60 {
            ((st1 & st2) | (st1 & st3) | (st2 & st3), 0x8f1b_bcdc_u32)
        } else {
            (st1 ^ st2 ^ st3, 0xca62_c1d6_u32)
        };
        let next = st0
            .rotate_left(5)
            .wrapping_add(mix)
            .wrapping_add(st4)
            .wrapping_add(constant)
            .wrapping_add(word);
        st4 = st3;
        st3 = st2;
        st2 = st1.rotate_left(30);
        st1 = st0;
        st0 = next;
    }

    let [h0, h1, h2, h3, h4] = *state;
    *state = [
        h0.wrapping_add(st0),
        h1.wrapping_add(st1),
        h2.wrapping_add(st2),
        h3.wrapping_add(st3),
        h4.wrapping_add(st4),
    ];
}

/// Compute a FIPS 180-4 `SHA-1` digest over `data`.
#[must_use]
pub fn sha1_digest(data: &[u8]) -> [u8; 20] {
    let mut hasher = Sha1Hasher::new();
    hasher.update(data);
    hasher.finalize()
}

/// Compute a `SHA-256` digest over `data`.
#[must_use]
pub fn sha256_digest(data: &[u8]) -> [u8; 32] {
    let digest = Sha256::digest(data);
    let mut out = [0_u8; 32];
    out.copy_from_slice(digest.as_ref());
    out
}

/// Compute a lowercase hexadecimal `SHA-256` digest over `data`.
#[must_use]
pub fn sha256_hex(data: &[u8]) -> String {
    hex::encode(sha256_digest(data))
}

/// Compute raw digest bytes using the selected [`GitHashFormat`].
#[must_use]
pub fn digest_bytes(format: GitHashFormat, data: &[u8]) -> Vec<u8> {
    match format {
        GitHashFormat::Sha1 => sha1_digest(data).to_vec(),
        GitHashFormat::Sha256 => sha256_digest(data).to_vec(),
    }
}

/// Compute the canonical Git object OID for `"{kind} {len}\0{body}"`.
#[must_use]
pub fn hash_git_object(format: GitHashFormat, kind: GitObjectKind, body: &[u8]) -> GitOid {
    let header = format!("{} {}\0", kind.as_str(), body.len());
    match format {
        GitHashFormat::Sha1 => {
            let mut hasher = Sha1Hasher::new();
            hasher.update(header.as_bytes());
            hasher.update(body);
            GitOid(hex::encode(hasher.finalize()))
        }
        GitHashFormat::Sha256 => {
            let mut hasher = Sha256::new();
            hasher.update(header.as_bytes());
            hasher.update(body);
            GitOid(hex::encode(hasher.finalize()))
        }
    }
}

/// Extract the root tree OID and parent commit OIDs from a raw Git commit payload.
#[must_use]
pub fn parse_commit_parents_and_tree(body: &[u8]) -> (Option<GitOid>, Vec<GitOid>) {
    let mut tree = None;
    let mut parents = Vec::new();
    for line in body.split(|&byte| byte == b'\n') {
        if line.is_empty() {
            break;
        }
        let Ok(text) = std::str::from_utf8(line) else {
            continue;
        };
        if let Some(rest) = text.strip_prefix("tree ") {
            if tree.is_none()
                && let Ok(oid) = GitOid::parse_any(rest.trim())
            {
                tree = Some(oid);
            }
        } else if let Some(rest) = text.strip_prefix("parent ")
            && let Ok(oid) = GitOid::parse_any(rest.trim())
        {
            parents.push(oid);
        }
    }
    (tree, parents)
}

/// Extract the referenced object OID from a raw Git annotated tag payload.
#[must_use]
pub fn parse_tag_target(body: &[u8]) -> Option<GitOid> {
    for line in body.split(|&byte| byte == b'\n') {
        if line.is_empty() {
            break;
        }
        let Ok(text) = std::str::from_utf8(line) else {
            continue;
        };
        if let Some(rest) = text.strip_prefix("object ") {
            return GitOid::parse_any(rest.trim()).ok();
        }
    }
    None
}

/// Parse binary Git tree entries (`<mode> <name>\0<raw-oid>`).
pub fn parse_tree_entries(
    format: GitHashFormat,
    body: &[u8],
) -> Result<Vec<(String, GitOid)>, GitLakeError> {
    decode_tree(format, body, true)
}

/// Return local tree edges only. Mode 160000 points into a different repository.
pub fn parse_tree_children(
    format: GitHashFormat,
    body: &[u8],
) -> Result<Vec<GitOid>, GitLakeError> {
    Ok(decode_tree(format, body, false)?
        .into_iter()
        .map(|(_, oid)| oid)
        .collect())
}

fn decode_tree(
    format: GitHashFormat,
    body: &[u8],
    include_gitlinks: bool,
) -> Result<Vec<(String, GitOid)>, GitLakeError> {
    let mut entries = Vec::new();
    let mut pos = 0_usize;
    let raw_len = format.raw_len();

    while pos < body.len() {
        let rest = body
            .get(pos..)
            .ok_or_else(|| GitLakeError::InvalidObject("truncated tree entry".to_owned()))?;
        let space_rel = rest.iter().position(|&byte| byte == b' ').ok_or_else(|| {
            GitLakeError::InvalidObject("tree entry missing mode separator".to_owned())
        })?;
        let mode_bytes = rest
            .get(..space_rel)
            .ok_or_else(|| GitLakeError::InvalidObject("invalid tree mode slice".to_owned()))?;
        if mode_bytes.is_empty() || !mode_bytes.iter().all(|&byte| (b'0'..=b'7').contains(&byte)) {
            return Err(GitLakeError::InvalidObject(
                "invalid octal tree mode".to_owned(),
            ));
        }

        let after_space = space_rel
            .checked_add(1)
            .ok_or_else(|| GitLakeError::InvalidObject("tree offset overflow".to_owned()))?;
        let name_and_tail = rest
            .get(after_space..)
            .ok_or_else(|| GitLakeError::InvalidObject("truncated tree entry name".to_owned()))?;
        let nul_rel = name_and_tail
            .iter()
            .position(|&byte| byte == 0)
            .ok_or_else(|| {
                GitLakeError::InvalidObject("tree entry missing NUL terminator".to_owned())
            })?;
        let name_bytes = name_and_tail
            .get(..nul_rel)
            .ok_or_else(|| GitLakeError::InvalidObject("invalid tree name slice".to_owned()))?;
        if name_bytes.is_empty() {
            return Err(GitLakeError::InvalidObject(
                "empty tree entry name".to_owned(),
            ));
        }
        let name = String::from_utf8(name_bytes.to_vec())
            .map_err(|_err| GitLakeError::InvalidObject("non-UTF-8 tree entry name".to_owned()))?;

        let oid_start = pos
            .checked_add(after_space)
            .and_then(|v| v.checked_add(nul_rel))
            .and_then(|v| v.checked_add(1))
            .ok_or_else(|| GitLakeError::InvalidObject("tree OID offset overflow".to_owned()))?;
        let oid_end = oid_start
            .checked_add(raw_len)
            .ok_or_else(|| GitLakeError::InvalidObject("tree OID end overflow".to_owned()))?;
        let oid_raw = body
            .get(oid_start..oid_end)
            .ok_or_else(|| GitLakeError::InvalidObject("truncated tree entry OID".to_owned()))?;
        let oid = GitOid::from_raw_bytes(format, oid_raw)?;
        let mode = mode_bytes
            .iter()
            .position(|&b| b != b'0')
            .and_then(|start| mode_bytes.get(start..));
        if include_gitlinks || mode != Some(b"160000".as_slice()) {
            entries.push((name, oid));
        }
        pos = oid_end;
    }

    Ok(entries)
}
