#![doc = " Git `PACK` v2 parser, delta reconstructor, writer, and byte-range index."]

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::GitLakeError;
use super::hash::{
    GitHashFormat, GitObjectKind, GitOid, digest_bytes, hash_git_object, sha256_hex,
};
use super::zlib::{zlib_compress_stored, zlib_decompress_prefix};

const PACK_MAGIC: &[u8; 4] = b"PACK";
const PACK_VERSION: u32 = 2;
const PACK_HEADER_LEN: usize = 12;
const OFS_DELTA_TYPE: u8 = 6;
const REF_DELTA_TYPE: u8 = 7;

fn pack_err(message: impl Into<String>) -> GitLakeError {
    GitLakeError::Pack(message.into())
}

#[doc = " Resource bounds enforced while decoding untrusted Git `PACK` v2 streams."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackLimits {
    #[doc = " Maximum number of objects permitted in a single packfile."]
    pub max_objects: u32,
    #[doc = " Maximum inflated size of any individual object in bytes."]
    pub max_object_bytes: u64,
    #[doc = " Maximum cumulative inflated bytes across all objects in a packfile."]
    pub max_total_bytes: u64,
    #[doc = " Maximum chained delta resolution depth (`OFS_DELTA` / `REF_DELTA`)."]
    pub max_delta_depth: u32,
}

impl Default for PackLimits {
    fn default() -> Self {
        Self {
            max_objects: 100_000,
            max_object_bytes: 67_108_864,
            max_total_bytes: 268_435_456,
            max_delta_depth: 50,
        }
    }
}

#[doc = " A verified Git object with its canonical OID and uncompressed body."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitObject {
    #[doc = " Core object type (`commit`, `tree`, `blob`, or `tag`)."]
    pub kind: GitObjectKind,
    #[doc = " Verified lowercase hex object identifier."]
    pub oid: GitOid,
    #[doc = " Raw uncompressed Git object payload (without the loose-object header)."]
    pub body: Vec<u8>,
}

impl GitObject {
    #[doc = " Construct a [`GitObject`] and compute its canonical [`GitOid`]."]
    #[must_use]
    pub fn new(format: GitHashFormat, kind: GitObjectKind, body: Vec<u8>) -> Self {
        let oid = hash_git_object(format, kind, &body);
        Self { kind, oid, body }
    }
}

#[doc = " Byte-range metadata for a single non-delta object inside an immutable pack layer."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PackObjectEntry {
    #[doc = " Core object type stored at `offset`."]
    pub kind: GitObjectKind,
    #[doc = " Byte offset from the start of the packfile to the entry header."]
    pub offset: u64,
    #[doc = " Exact encoded byte length of the entry header plus compressed payload."]
    pub encoded_len: u64,
    #[doc = " Uncompressed object payload length in bytes."]
    pub raw_len: u64,
}

#[doc = " Deterministic OID-to-byte-range index for an immutable pack layer."]
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PackLayerIndex {
    #[doc = " Map from lowercase hex OID to its byte-range entry inside the pack layer."]
    pub entries: BTreeMap<String, PackObjectEntry>,
}

#[doc = " Output of [`build_pack`] ready for immutable publication to object storage."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuiltPack {
    #[doc = " Complete canonical Git `PACK` v2 bytes including trailing digest."]
    pub pack_bytes: Vec<u8>,
    #[doc = " Lowercase `SHA-256` hex digest of the entire `pack_bytes` payload."]
    pub pack_sha256: String,
    #[doc = " Byte-range index enabling verified `O(1)` range reads of individual objects."]
    pub index: PackLayerIndex,
    #[doc = " Number of unique objects encoded in the packfile."]
    pub object_count: u64,
}

enum DeltaBase {
    Offset(u64),
    Ref(GitOid),
}

struct PendingDelta {
    offset: u64,
    base: DeltaBase,
    delta: Vec<u8>,
}

struct ResolvedEntry {
    object: GitObject,
    depth: u32,
}

struct PackAccumulator {
    format: GitHashFormat,
    max_obj_usize: usize,
    total_bytes: u64,
    by_offset: BTreeMap<u64, ResolvedEntry>,
    by_oid: BTreeMap<GitOid, ResolvedEntry>,
    pending: Vec<PendingDelta>,
}

impl PackAccumulator {
    fn new(format: GitHashFormat, limits: &PackLimits) -> Result<Self, GitLakeError> {
        let max_obj_usize = usize::try_from(limits.max_object_bytes)
            .map_err(|_err| pack_err("max_object_bytes exceeds platform usize"))?;
        Ok(Self {
            format,
            max_obj_usize,
            total_bytes: 0,
            by_offset: BTreeMap::new(),
            by_oid: BTreeMap::new(),
            pending: Vec::new(),
        })
    }

    fn record_object(
        &mut self,
        offset: u64,
        kind: GitObjectKind,
        body: Vec<u8>,
        depth: u32,
        max_total_bytes: u64,
    ) -> Result<(), GitLakeError> {
        self.total_bytes = add_total_bytes(self.total_bytes, body.len(), max_total_bytes)?;
        let object = GitObject::new(self.format, kind, body);
        self.by_oid.insert(
            object.oid.clone(),
            ResolvedEntry {
                object: object.clone(),
                depth,
            },
        );
        self.by_offset
            .insert(offset, ResolvedEntry { object, depth });
        Ok(())
    }

    fn parse_entry(
        &mut self,
        bytes: &[u8],
        pos: &mut usize,
        payload_end: usize,
        limits: &PackLimits,
    ) -> Result<(), GitLakeError> {
        let entry_offset =
            u64::try_from(*pos).map_err(|_err| pack_err("pack entry offset exceeds u64"))?;
        let slice = bytes
            .get(*pos..payload_end)
            .ok_or_else(|| pack_err("truncated pack entry"))?;
        let (type_id, declared_size, header_len) = decode_object_header(slice)?;
        if declared_size > limits.max_object_bytes {
            return Err(pack_err(format!(
                "object size {declared_size} exceeds limit {}",
                limits.max_object_bytes
            )));
        }
        *pos = pos
            .checked_add(header_len)
            .ok_or_else(|| pack_err("pack cursor overflow"))?;

        if let Some(kind) = GitObjectKind::from_pack_type_id(type_id) {
            let body =
                read_inflated_entry(bytes, pos, payload_end, declared_size, self.max_obj_usize)?;
            self.record_object(entry_offset, kind, body, 0, limits.max_total_bytes)?;
        } else if type_id == OFS_DELTA_TYPE {
            let base = read_ofs_delta_base(bytes, pos, payload_end, entry_offset)?;
            let delta =
                read_inflated_entry(bytes, pos, payload_end, declared_size, self.max_obj_usize)?;
            self.total_bytes =
                add_total_bytes(self.total_bytes, delta.len(), limits.max_total_bytes)?;
            self.pending.push(PendingDelta {
                offset: entry_offset,
                base,
                delta,
            });
        } else if type_id == REF_DELTA_TYPE {
            let base = read_ref_delta_base(self.format, bytes, pos, payload_end)?;
            let delta =
                read_inflated_entry(bytes, pos, payload_end, declared_size, self.max_obj_usize)?;
            self.total_bytes =
                add_total_bytes(self.total_bytes, delta.len(), limits.max_total_bytes)?;
            self.pending.push(PendingDelta {
                offset: entry_offset,
                base,
                delta,
            });
        } else {
            return Err(pack_err(format!("unsupported pack object type {type_id}")));
        }
        Ok(())
    }

    fn resolve_deltas(&mut self, limits: &PackLimits) -> Result<(), GitLakeError> {
        let mut pending = std::mem::take(&mut self.pending);
        while !pending.is_empty() {
            let mut remaining = Vec::new();
            let mut progressed = false;

            for item in pending {
                let maybe_base = match &item.base {
                    DeltaBase::Offset(offset) => self.by_offset.get(offset),
                    DeltaBase::Ref(oid) => self.by_oid.get(oid),
                };
                let Some(base_entry) = maybe_base else {
                    remaining.push(item);
                    continue;
                };
                let next_depth = base_entry
                    .depth
                    .checked_add(1)
                    .ok_or_else(|| pack_err("delta depth overflow"))?;
                if next_depth > limits.max_delta_depth {
                    return Err(pack_err(format!(
                        "delta chain depth {next_depth} exceeds limit {}",
                        limits.max_delta_depth
                    )));
                }
                let kind = base_entry.object.kind;
                let reconstructed =
                    apply_git_delta(&base_entry.object.body, &item.delta, self.max_obj_usize)?;
                self.record_object(
                    item.offset,
                    kind,
                    reconstructed,
                    next_depth,
                    limits.max_total_bytes,
                )?;
                progressed = true;
            }

            if !progressed {
                return Err(pack_err("unresolved delta base object in packfile"));
            }
            pending = remaining;
        }
        Ok(())
    }
}

#[doc = " Parse and verify a complete Git `PACK` v2 stream, reconstructing all deltas."]
pub fn parse_pack(
    format: GitHashFormat,
    bytes: &[u8],
    limits: &PackLimits,
) -> Result<Vec<GitObject>, GitLakeError> {
    let (object_count, payload_end) = validate_pack_envelope(format, bytes, limits)?;
    let mut acc = PackAccumulator::new(format, limits)?;
    let mut pos = PACK_HEADER_LEN;

    for _ in 0..object_count {
        acc.parse_entry(bytes, &mut pos, payload_end, limits)?;
    }
    if pos != payload_end {
        return Err(pack_err("trailing unparsed bytes before pack checksum"));
    }

    acc.resolve_deltas(limits)?;
    Ok(acc
        .by_offset
        .into_values()
        .map(|entry| entry.object)
        .collect())
}

fn validate_pack_envelope(
    format: GitHashFormat,
    bytes: &[u8],
    limits: &PackLimits,
) -> Result<(u32, usize), GitLakeError> {
    let hash_len = format.raw_len();
    let min_len = PACK_HEADER_LEN
        .checked_add(hash_len)
        .ok_or_else(|| pack_err("pack minimum length overflow"))?;
    if bytes.len() < min_len {
        return Err(pack_err("packfile shorter than header and checksum"));
    }
    if bytes.get(..4) != Some(PACK_MAGIC.as_slice()) {
        return Err(pack_err("invalid PACK magic header"));
    }
    let ver_bytes = bytes
        .get(4..8)
        .ok_or_else(|| pack_err("missing PACK version"))?;
    let [v0, v1, v2, v3] = *ver_bytes else {
        return Err(pack_err("invalid PACK version slice"));
    };
    let version = u32::from_be_bytes([v0, v1, v2, v3]);
    if version != PACK_VERSION {
        return Err(pack_err(format!("unsupported PACK version {version}")));
    }
    let count_bytes = bytes
        .get(8..12)
        .ok_or_else(|| pack_err("missing PACK object count"))?;
    let [c0, c1, c2, c3] = *count_bytes else {
        return Err(pack_err("invalid PACK object count slice"));
    };
    let object_count = u32::from_be_bytes([c0, c1, c2, c3]);
    if object_count > limits.max_objects {
        return Err(pack_err(format!(
            "pack object count {object_count} exceeds limit {}",
            limits.max_objects
        )));
    }

    let payload_end = bytes
        .len()
        .checked_sub(hash_len)
        .ok_or_else(|| pack_err("pack checksum offset underflow"))?;
    let payload = bytes
        .get(..payload_end)
        .ok_or_else(|| pack_err("missing pack payload"))?;
    let trailer = bytes
        .get(payload_end..)
        .ok_or_else(|| pack_err("missing pack checksum trailer"))?;
    let expected = digest_bytes(format, payload);
    if expected.as_slice() != trailer {
        return Err(GitLakeError::DigestMismatch {
            context: "PACK v2 trailer checksum".to_owned(),
            expected: hex::encode(&expected),
            actual: hex::encode(trailer),
        });
    }
    Ok((object_count, payload_end))
}

fn read_inflated_entry(
    bytes: &[u8],
    pos: &mut usize,
    payload_end: usize,
    declared_size: u64,
    max_obj_usize: usize,
) -> Result<Vec<u8>, GitLakeError> {
    let slice = bytes
        .get(*pos..payload_end)
        .ok_or_else(|| pack_err("truncated compressed pack entry"))?;
    let (inflated, consumed) = zlib_decompress_prefix(slice, max_obj_usize)?;
    let actual_size = u64::try_from(inflated.len())
        .map_err(|_err| pack_err("inflated object size exceeds u64"))?;
    if actual_size != declared_size {
        return Err(pack_err(format!(
            "pack entry size mismatch: header declared {declared_size}, inflated {actual_size}"
        )));
    }
    *pos = pos
        .checked_add(consumed)
        .ok_or_else(|| pack_err("pack cursor overflow after inflate"))?;
    Ok(inflated)
}

fn read_ofs_delta_base(
    bytes: &[u8],
    pos: &mut usize,
    payload_end: usize,
    entry_offset: u64,
) -> Result<DeltaBase, GitLakeError> {
    let slice = bytes
        .get(*pos..payload_end)
        .ok_or_else(|| pack_err("truncated OFS_DELTA base offset"))?;
    let mut cursor = 0_usize;
    let first = *slice
        .get(cursor)
        .ok_or_else(|| pack_err("empty OFS_DELTA offset"))?;
    cursor = cursor
        .checked_add(1)
        .ok_or_else(|| pack_err("OFS_DELTA cursor overflow"))?;
    let mut rel_offset = u64::from(first & 0x7f);
    let mut byte = first;
    while (byte & 0x80) != 0 {
        byte = *slice
            .get(cursor)
            .ok_or_else(|| pack_err("truncated OFS_DELTA continuation"))?;
        cursor = cursor
            .checked_add(1)
            .ok_or_else(|| pack_err("OFS_DELTA cursor overflow"))?;
        rel_offset = rel_offset
            .checked_add(1)
            .and_then(|val| val.checked_mul(128))
            .and_then(|val| val.checked_add(u64::from(byte & 0x7f)))
            .ok_or_else(|| pack_err("OFS_DELTA relative offset overflow"))?;
    }
    if rel_offset == 0 {
        return Err(pack_err("OFS_DELTA relative offset must be non-zero"));
    }
    let base_offset = entry_offset
        .checked_sub(rel_offset)
        .ok_or_else(|| pack_err("OFS_DELTA base offset precedes pack start"))?;
    *pos = pos
        .checked_add(cursor)
        .ok_or_else(|| pack_err("pack cursor overflow after OFS_DELTA header"))?;
    Ok(DeltaBase::Offset(base_offset))
}

fn read_ref_delta_base(
    format: GitHashFormat,
    bytes: &[u8],
    pos: &mut usize,
    payload_end: usize,
) -> Result<DeltaBase, GitLakeError> {
    let raw_len = format.raw_len();
    let end = pos
        .checked_add(raw_len)
        .ok_or_else(|| pack_err("REF_DELTA offset overflow"))?;
    if end > payload_end {
        return Err(pack_err("truncated REF_DELTA base OID"));
    }
    let raw = bytes
        .get(*pos..end)
        .ok_or_else(|| pack_err("missing REF_DELTA base OID"))?;
    let base_oid = GitOid::from_raw_bytes(format, raw)?;
    *pos = end;
    Ok(DeltaBase::Ref(base_oid))
}

fn add_total_bytes(current: u64, added: usize, limit: u64) -> Result<u64, GitLakeError> {
    let added_u64 = u64::try_from(added).map_err(|_err| pack_err("object byte length overflow"))?;
    let next = current
        .checked_add(added_u64)
        .ok_or_else(|| pack_err("total pack byte count overflow"))?;
    if next > limit {
        return Err(pack_err(format!(
            "total inflated pack bytes {next} exceeds limit {limit}"
        )));
    }
    Ok(next)
}

#[doc = " Apply a Git binary delta instruction stream to `base` and validate source/target lengths."]
pub fn apply_git_delta(
    base: &[u8],
    delta: &[u8],
    max_output: usize,
) -> Result<Vec<u8>, GitLakeError> {
    let (src_size, mut pos) = decode_delta_varint(delta, 0)?;
    let base_len = u64::try_from(base.len()).map_err(|_err| pack_err("base length overflow"))?;
    if src_size != base_len {
        return Err(pack_err(format!(
            "delta source size mismatch: expected {src_size}, got {base_len}"
        )));
    }
    let (dst_size, next_pos) = decode_delta_varint(delta, pos)?;
    pos = next_pos;
    let dst_len =
        usize::try_from(dst_size).map_err(|_err| pack_err("delta target size overflow"))?;
    if dst_len > max_output {
        return Err(pack_err(format!(
            "delta target size {dst_len} exceeds limit {max_output}"
        )));
    }

    let mut out = Vec::with_capacity(dst_len.min(65_536));
    while pos < delta.len() {
        let cmd = *delta
            .get(pos)
            .ok_or_else(|| pack_err("truncated delta opcode"))?;
        pos = pos
            .checked_add(1)
            .ok_or_else(|| pack_err("delta cursor overflow"))?;
        if (cmd & 0x80) != 0 {
            apply_delta_copy(cmd, base, delta, &mut pos, &mut out, dst_len)?;
        } else if cmd != 0 {
            let count = usize::from(cmd);
            let next_len = out
                .len()
                .checked_add(count)
                .ok_or_else(|| pack_err("delta output length overflow"))?;
            if next_len > dst_len {
                return Err(pack_err(format!(
                    "delta insert exceeds declared target size {dst_len}"
                )));
            }
            let end = pos
                .checked_add(count)
                .ok_or_else(|| pack_err("delta insert slice overflow"))?;
            let literal = delta
                .get(pos..end)
                .ok_or_else(|| pack_err("truncated delta insert literal"))?;
            out.extend_from_slice(literal);
            pos = end;
        } else {
            return Err(pack_err("reserved delta opcode 0x00"));
        }
    }

    if out.len() != dst_len {
        return Err(pack_err(format!(
            "delta target length mismatch: expected {dst_len}, produced {}",
            out.len()
        )));
    }
    Ok(out)
}

fn apply_delta_copy(
    cmd: u8,
    base: &[u8],
    delta: &[u8],
    pos: &mut usize,
    out: &mut Vec<u8>,
    dst_len: usize,
) -> Result<(), GitLakeError> {
    let mut copy_off = 0_usize;
    for (bit, shift) in [(0x01_u8, 0_u32), (0x02, 8), (0x04, 16), (0x08, 24)] {
        if (cmd & bit) != 0 {
            let byte = *delta
                .get(*pos)
                .ok_or_else(|| pack_err("truncated delta copy offset"))?;
            *pos = pos
                .checked_add(1)
                .ok_or_else(|| pack_err("delta cursor overflow"))?;
            let shifted = usize::from(byte)
                .checked_shl(shift)
                .ok_or_else(|| pack_err("delta copy offset shift overflow"))?;
            copy_off |= shifted;
        }
    }
    let mut copy_size = 0_usize;
    for (bit, shift) in [(0x10_u8, 0_u32), (0x20, 8), (0x40, 16)] {
        if (cmd & bit) != 0 {
            let byte = *delta
                .get(*pos)
                .ok_or_else(|| pack_err("truncated delta copy size"))?;
            *pos = pos
                .checked_add(1)
                .ok_or_else(|| pack_err("delta cursor overflow"))?;
            let shifted = usize::from(byte)
                .checked_shl(shift)
                .ok_or_else(|| pack_err("delta copy size shift overflow"))?;
            copy_size |= shifted;
        }
    }
    if copy_size == 0 {
        copy_size = 0x1_0000;
    }
    let next_len = out
        .len()
        .checked_add(copy_size)
        .ok_or_else(|| pack_err("delta output length overflow"))?;
    if next_len > dst_len {
        return Err(pack_err(format!(
            "delta copy exceeds declared target size {dst_len}"
        )));
    }
    let copy_end = copy_off
        .checked_add(copy_size)
        .ok_or_else(|| pack_err("delta copy range overflow"))?;
    let segment = base
        .get(copy_off..copy_end)
        .ok_or_else(|| pack_err("delta copy range exceeds base object"))?;
    out.extend_from_slice(segment);
    Ok(())
}

fn decode_delta_varint(delta: &[u8], start: usize) -> Result<(u64, usize), GitLakeError> {
    let mut pos = start;
    let mut value = 0_u64;
    let mut shift = 0_u32;
    loop {
        if shift >= 64 {
            return Err(pack_err("delta header varint overflow"));
        }
        let byte = *delta
            .get(pos)
            .ok_or_else(|| pack_err("truncated delta header varint"))?;
        pos = pos
            .checked_add(1)
            .ok_or_else(|| pack_err("delta varint cursor overflow"))?;
        let chunk = u64::from(byte & 0x7f);
        let part = chunk
            .checked_shl(shift)
            .ok_or_else(|| pack_err("delta varint shift overflow"))?;
        if part.wrapping_shr(shift) != chunk {
            return Err(pack_err("delta header varint bit overflow"));
        }
        value |= part;
        if (byte & 0x80) == 0 {
            return Ok((value, pos));
        }
        shift = shift
            .checked_add(7)
            .ok_or_else(|| pack_err("delta varint bit shift overflow"))?;
    }
}

#[doc = " Build a canonical, deduplicated Git `PACK` v2 layer and its byte-range index."]
pub fn build_pack(format: GitHashFormat, objects: &[GitObject]) -> Result<BuiltPack, GitLakeError> {
    let mut deduped: BTreeMap<&str, &GitObject> = BTreeMap::new();
    for object in objects {
        let computed = hash_git_object(format, object.kind, &object.body);
        if computed != object.oid {
            return Err(GitLakeError::DigestMismatch {
                context: format!("git object {}", object.oid),
                expected: object.oid.as_str().to_owned(),
                actual: computed.as_str().to_owned(),
            });
        }
        deduped.entry(object.oid.as_str()).or_insert(object);
    }

    let object_count_u32 =
        u32::try_from(deduped.len()).map_err(|_err| pack_err("pack object count exceeds u32"))?;
    let object_count = u64::from(object_count_u32);

    let mut pack_bytes = Vec::new();
    pack_bytes.extend_from_slice(PACK_MAGIC);
    pack_bytes.extend_from_slice(&PACK_VERSION.to_be_bytes());
    pack_bytes.extend_from_slice(&object_count_u32.to_be_bytes());

    let mut index = PackLayerIndex::default();
    for (oid_hex, object) in deduped {
        let offset =
            u64::try_from(pack_bytes.len()).map_err(|_err| pack_err("pack offset exceeds u64"))?;
        let raw_len = u64::try_from(object.body.len())
            .map_err(|_err| pack_err("object length exceeds u64"))?;
        encode_object_header(object.kind.pack_type_id(), raw_len, &mut pack_bytes);
        let compressed = zlib_compress_stored(&object.body);
        pack_bytes.extend_from_slice(&compressed);
        let end = u64::try_from(pack_bytes.len())
            .map_err(|_err| pack_err("pack end offset exceeds u64"))?;
        let encoded_len = end
            .checked_sub(offset)
            .ok_or_else(|| pack_err("pack entry encoded length underflow"))?;
        index.entries.insert(
            oid_hex.to_owned(),
            PackObjectEntry {
                kind: object.kind,
                offset,
                encoded_len,
                raw_len,
            },
        );
    }

    let trailer = digest_bytes(format, &pack_bytes);
    pack_bytes.extend_from_slice(&trailer);
    let pack_sha256 = sha256_hex(&pack_bytes);

    Ok(BuiltPack {
        pack_bytes,
        pack_sha256,
        index,
        object_count,
    })
}

#[doc = " Decode and cryptographically verify a single non-delta object slice from a pack layer."]
pub fn decode_single_pack_entry(
    format: GitHashFormat,
    entry_bytes: &[u8],
    expected_oid: &GitOid,
    expected_kind: GitObjectKind,
    max_output: usize,
) -> Result<GitObject, GitLakeError> {
    let (type_id, declared_size, header_len) = decode_object_header(entry_bytes)?;
    let kind = GitObjectKind::from_pack_type_id(type_id)
        .ok_or_else(|| pack_err(format!("expected base object type, got {type_id}")))?;
    if kind != expected_kind {
        return Err(pack_err(format!(
            "pack entry type mismatch: expected {}, got {}",
            expected_kind.as_str(),
            kind.as_str()
        )));
    }
    let compressed = entry_bytes
        .get(header_len..)
        .ok_or_else(|| pack_err("truncated single pack entry payload"))?;
    let (body, consumed) = zlib_decompress_prefix(compressed, max_output)?;
    let actual_size =
        u64::try_from(body.len()).map_err(|_err| pack_err("inflated entry length exceeds u64"))?;
    if consumed != compressed.len() || actual_size != declared_size {
        return Err(pack_err("single pack entry length mismatch"));
    }
    let actual_oid = hash_git_object(format, kind, &body);
    if actual_oid != *expected_oid {
        return Err(GitLakeError::DigestMismatch {
            context: format!("git object {expected_oid}"),
            expected: expected_oid.as_str().to_owned(),
            actual: actual_oid.as_str().to_owned(),
        });
    }
    Ok(GitObject {
        kind,
        oid: actual_oid,
        body,
    })
}

fn decode_object_header(input: &[u8]) -> Result<(u8, u64, usize), GitLakeError> {
    let first = *input
        .first()
        .ok_or_else(|| pack_err("empty pack object header"))?;
    let type_id = first.wrapping_shr(4) & 0x07;
    let mut size = u64::from(first & 0x0f);
    let mut more = (first & 0x80) != 0;
    let mut pos = 1_usize;
    let mut shift = 4_u32;

    while more {
        if shift >= 64 {
            return Err(pack_err("pack object size header overflow"));
        }
        let byte = *input
            .get(pos)
            .ok_or_else(|| pack_err("truncated pack object size header"))?;
        pos = pos
            .checked_add(1)
            .ok_or_else(|| pack_err("pack header cursor overflow"))?;
        let chunk = u64::from(byte & 0x7f);
        let part = chunk
            .checked_shl(shift)
            .ok_or_else(|| pack_err("pack object size shift overflow"))?;
        if part.wrapping_shr(shift) != chunk {
            return Err(pack_err("pack object size bit overflow"));
        }
        size |= part;
        shift = shift
            .checked_add(7)
            .ok_or_else(|| pack_err("pack header shift overflow"))?;
        more = (byte & 0x80) != 0;
    }

    Ok((type_id, size, pos))
}

fn encode_object_header(type_id: u8, size: u64, out: &mut Vec<u8>) {
    let low = u8::try_from(size & 0x0f).unwrap_or(0);
    let mut remaining = size.wrapping_shr(4);
    let mut first = type_id.wrapping_shl(4) | low;
    if remaining != 0 {
        first |= 0x80;
    }
    out.push(first);
    while remaining != 0 {
        let mut next = u8::try_from(remaining & 0x7f).unwrap_or(0);
        remaining = remaining.wrapping_shr(7);
        if remaining != 0 {
            next |= 0x80;
        }
        out.push(next);
    }
}
