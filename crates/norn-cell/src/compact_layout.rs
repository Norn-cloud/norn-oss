#![deny(clippy::default_numeric_fallback)]

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::canonical::nfc;
use transparency_sha2::{Digest as _, Sha256};

use crate::compact_layout_core::{
    CompactFactMeta, CompactLink, DictTable, LogicalFactMeta, LogicalLink, decode_fact_batch,
    decode_fact_meta, decode_link, decode_link_batch, encode_fact_batch, encode_fact_meta,
    encode_link, encode_link_batch, witness_compact_roundtrip_succeeds,
};

pub const COMPACT_LINK_BYTES: usize = 13_usize;
pub const COMPACT_FACT_META_BYTES: usize = 24_usize;
const BATCH_MAGIC: &[u8; 4] = b"NCL1";
const DICT_MAGIC: &[u8; 4] = b"NCD1";
const DICT_PREFIX_DOMAIN: &[u8] = b"norn.compact-layout.dict-prefix/1\0";
const BATCH_HEADER_BYTES: usize = 48_usize;
const KIND_SYMBOL: u8 = 1_u8;
const KIND_MARKING_SET: u8 = 2_u8;

#[must_use]
pub fn verify_core_witness() -> bool {
    witness_compact_roundtrip_succeeds()
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CompactLayoutError {
    #[error("compact dictionary capacity exhausted")]
    DictionaryOverflow,
    #[error("unknown compact dictionary id: {0}")]
    UnknownDictId(u32),
    #[error("compact dictionary id {id} exceeds bound watermark {watermark}")]
    IdExceedsWatermark { id: u32, watermark: u32 },
    #[error("compact dictionary entry {id} has unexpected kind")]
    WrongEntryKind { id: u32 },
    #[error("compact batch dictionary watermark {required} exceeds dictionary length {actual}")]
    StaleDictionary { required: u32, actual: usize },
    #[error("compact dictionary prefix digest mismatch at watermark {watermark}")]
    DictionaryIdentityMismatch { watermark: u32 },
    #[error("duplicate compact dictionary entry")]
    DuplicateDictEntry,
    #[error("non-canonical compact dictionary entry: {0}")]
    NonCanonicalEntry(&'static str),
    #[error("invalid compact binary framing: {0}")]
    InvalidFraming(&'static str),
}

#[doc = r"```compile_fail,E0451
use norn_cell::compact_layout::VerifiedDictId;
fn forge() -> VerifiedDictId {
    VerifiedDictId {
        raw: 42,
        dict_len: 43,
        prefix_digest: [0; 32],
    }
}
```"]
#[doc = r"```compile_fail,E0616
use norn_cell::compact_layout::VerifiedDictId;
fn tamper(mut id: VerifiedDictId) {
    id.raw = 99;
}
```"]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct VerifiedDictId {
    raw: u32,
    dict_len: u32,
    prefix_digest: [u8; 32],
}

impl VerifiedDictId {
    #[must_use]
    pub const fn raw(self) -> u32 {
        self.raw
    }

    #[must_use]
    pub const fn dict_watermark(self) -> u32 {
        self.dict_len
    }

    #[must_use]
    pub const fn prefix_digest(self) -> [u8; 32] {
        self.prefix_digest
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct LogicalLinkRecord {
    pub from_obj: String,
    pub link_type: String,
    pub to_obj: String,
    pub flags: u8,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct LogicalFactMetaRecord {
    pub obj_id: String,
    pub type_id: String,
    pub prop_id: String,
    pub rev: u64,
    pub marking_set: BTreeSet<String>,
}

#[doc = r"```compile_fail,E0451
use norn_cell::compact_layout::CompactLinkRow;
fn missing<T>() -> T { unreachable!() }
fn forge() -> CompactLinkRow {
    CompactLinkRow {
        from_obj: missing(),
        link_type: missing(),
        to_obj: missing(),
        flags: 0,
        dict_len: 1,
        prefix_digest: [0; 32],
    }
}
```"]
#[doc = r"```compile_fail,E0616
use norn_cell::compact_layout::CompactLinkRow;
fn tamper(mut row: CompactLinkRow) {
    row.flags = 1;
}
```"]
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CompactLinkRow {
    from_obj: VerifiedDictId,
    link_type: VerifiedDictId,
    to_obj: VerifiedDictId,
    flags: u8,
    dict_len: u32,
    prefix_digest: [u8; 32],
}

impl CompactLinkRow {
    #[must_use]
    pub const fn from_obj(&self) -> VerifiedDictId {
        self.from_obj
    }

    #[must_use]
    pub const fn link_type(&self) -> VerifiedDictId {
        self.link_type
    }

    #[must_use]
    pub const fn to_obj(&self) -> VerifiedDictId {
        self.to_obj
    }

    #[must_use]
    pub const fn flags(&self) -> u8 {
        self.flags
    }

    #[must_use]
    pub const fn dict_watermark(&self) -> u32 {
        self.dict_len
    }

    #[must_use]
    pub const fn prefix_digest(&self) -> [u8; 32] {
        self.prefix_digest
    }

    #[must_use]
    pub const fn to_bytes(&self) -> [u8; COMPACT_LINK_BYTES] {
        let [a0, a1, a2, a3] = self.from_obj.raw.to_le_bytes();
        let [b0, b1, b2, b3] = self.link_type.raw.to_le_bytes();
        let [c0, c1, c2, c3] = self.to_obj.raw.to_le_bytes();
        [a0, a1, a2, a3, b0, b1, b2, b3, c0, c1, c2, c3, self.flags]
    }

    const fn from_core(compact: CompactLink, dict_len: u32, prefix_digest: [u8; 32]) -> Self {
        Self {
            from_obj: VerifiedDictId {
                raw: compact.from_obj,
                dict_len,
                prefix_digest,
            },
            link_type: VerifiedDictId {
                raw: compact.link_type,
                dict_len,
                prefix_digest,
            },
            to_obj: VerifiedDictId {
                raw: compact.to_obj,
                dict_len,
                prefix_digest,
            },
            flags: compact.flags,
            dict_len,
            prefix_digest,
        }
    }

    const fn core_row(&self) -> CompactLink {
        CompactLink {
            from_obj: self.from_obj.raw,
            link_type: self.link_type.raw,
            to_obj: self.to_obj.raw,
            flags: self.flags,
        }
    }
}

#[doc = r"```compile_fail,E0451
use norn_cell::compact_layout::CompactFactRow;
fn missing<T>() -> T { unreachable!() }
fn forge() -> CompactFactRow {
    CompactFactRow {
        obj_id: missing(),
        type_id: missing(),
        prop_id: missing(),
        rev: 1,
        marking_set_id: missing(),
        dict_len: 1,
        prefix_digest: [0; 32],
    }
}
```"]
#[doc = r"```compile_fail,E0616
use norn_cell::compact_layout::CompactFactRow;
fn tamper(mut row: CompactFactRow) {
    row.rev = 2;
}
```"]
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CompactFactRow {
    obj_id: VerifiedDictId,
    type_id: VerifiedDictId,
    prop_id: VerifiedDictId,
    rev: u64,
    marking_set_id: VerifiedDictId,
    dict_len: u32,
    prefix_digest: [u8; 32],
}

impl CompactFactRow {
    #[must_use]
    pub const fn obj_id(&self) -> VerifiedDictId {
        self.obj_id
    }

    #[must_use]
    pub const fn type_id(&self) -> VerifiedDictId {
        self.type_id
    }

    #[must_use]
    pub const fn prop_id(&self) -> VerifiedDictId {
        self.prop_id
    }

    #[must_use]
    pub const fn rev(&self) -> u64 {
        self.rev
    }

    #[must_use]
    pub const fn marking_set_id(&self) -> VerifiedDictId {
        self.marking_set_id
    }

    #[must_use]
    pub const fn dict_watermark(&self) -> u32 {
        self.dict_len
    }

    #[must_use]
    pub const fn prefix_digest(&self) -> [u8; 32] {
        self.prefix_digest
    }

    #[must_use]
    pub const fn to_bytes(&self) -> [u8; COMPACT_FACT_META_BYTES] {
        let [o0, o1, o2, o3] = self.obj_id.raw.to_le_bytes();
        let [t0, t1, t2, t3] = self.type_id.raw.to_le_bytes();
        let [p0, p1, p2, p3] = self.prop_id.raw.to_le_bytes();
        let [r0, r1, r2, r3, r4, r5, r6, r7] = self.rev.to_le_bytes();
        let [m0, m1, m2, m3] = self.marking_set_id.raw.to_le_bytes();
        [
            o0, o1, o2, o3, t0, t1, t2, t3, p0, p1, p2, p3, r0, r1, r2, r3, r4, r5, r6, r7, m0, m1,
            m2, m3,
        ]
    }

    const fn from_core(compact: CompactFactMeta, dict_len: u32, prefix_digest: [u8; 32]) -> Self {
        Self {
            obj_id: VerifiedDictId {
                raw: compact.obj_id,
                dict_len,
                prefix_digest,
            },
            type_id: VerifiedDictId {
                raw: compact.type_id,
                dict_len,
                prefix_digest,
            },
            prop_id: VerifiedDictId {
                raw: compact.prop_id,
                dict_len,
                prefix_digest,
            },
            rev: compact.rev,
            marking_set_id: VerifiedDictId {
                raw: compact.marking_set_id,
                dict_len,
                prefix_digest,
            },
            dict_len,
            prefix_digest,
        }
    }

    const fn core_row(&self) -> CompactFactMeta {
        CompactFactMeta {
            obj_id: self.obj_id.raw,
            type_id: self.type_id.raw,
            prop_id: self.prop_id.raw,
            rev: self.rev,
            marking_set_id: self.marking_set_id.raw,
        }
    }
}

#[doc = r"```compile_fail,E0451
use norn_cell::compact_layout::VerifiedCompactBatch;
fn forge() -> VerifiedCompactBatch {
    VerifiedCompactBatch {
        links: Vec::new(),
        facts: Vec::new(),
        dict_len: 0,
        prefix_digest: [0; 32],
    }
}
```"]
#[doc = r"```compile_fail,E0616
use norn_cell::compact_layout::VerifiedCompactBatch;
fn tamper(mut batch: VerifiedCompactBatch) {
    batch.links.clear();
}
```"]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedCompactBatch {
    links: Vec<CompactLinkRow>,
    facts: Vec<CompactFactRow>,
    dict_len: u32,
    prefix_digest: [u8; 32],
}

impl VerifiedCompactBatch {
    #[must_use]
    pub fn links(&self) -> &[CompactLinkRow] {
        &self.links
    }

    #[must_use]
    pub fn facts(&self) -> &[CompactFactRow] {
        &self.facts
    }

    #[must_use]
    pub const fn dict_watermark(&self) -> u32 {
        self.dict_len
    }

    #[must_use]
    pub const fn prefix_digest(&self) -> [u8; 32] {
        self.prefix_digest
    }

    pub fn to_bytes(&self) -> Result<Vec<u8>, CompactLayoutError> {
        let link_count = u32::try_from(self.links.len())
            .map_err(|_err| CompactLayoutError::InvalidFraming("link count exceeds u32"))?;
        let fact_count = u32::try_from(self.facts.len())
            .map_err(|_err| CompactLayoutError::InvalidFraming("fact count exceeds u32"))?;
        let links_bytes = self.links.len().checked_mul(COMPACT_LINK_BYTES).ok_or(
            CompactLayoutError::InvalidFraming("link byte length overflow"),
        )?;
        let facts_bytes = self
            .facts
            .len()
            .checked_mul(COMPACT_FACT_META_BYTES)
            .ok_or(CompactLayoutError::InvalidFraming(
                "fact byte length overflow",
            ))?;
        let total = BATCH_HEADER_BYTES
            .checked_add(links_bytes)
            .and_then(|size| size.checked_add(facts_bytes))
            .ok_or(CompactLayoutError::InvalidFraming(
                "batch byte length overflow",
            ))?;
        let mut out = Vec::with_capacity(total);
        out.extend_from_slice(BATCH_MAGIC);
        out.extend_from_slice(&self.dict_len.to_le_bytes());
        out.extend_from_slice(&self.prefix_digest);
        out.extend_from_slice(&link_count.to_le_bytes());
        out.extend_from_slice(&fact_count.to_le_bytes());
        for link in &self.links {
            out.extend_from_slice(&link.to_bytes());
        }
        for fact in &self.facts {
            out.extend_from_slice(&fact.to_bytes());
        }
        Ok(out)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedCompactBatch {
    pub links: Vec<LogicalLinkRecord>,
    pub facts: Vec<LogicalFactMetaRecord>,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum DictEntry {
    Symbol(String),
    MarkingSet(BTreeSet<String>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompactDict {
    core: DictTable,
    entries: Vec<DictEntry>,
    index: BTreeMap<DictEntry, usize>,
    prefix_digests: Vec<[u8; 32]>,
}

impl Default for CompactDict {
    fn default() -> Self {
        Self::new()
    }
}

fn genesis_prefix_digest() -> [u8; 32] {
    Sha256::digest(DICT_PREFIX_DOMAIN).into()
}

fn encode_entry_payload(entry: &DictEntry) -> Result<(u8, Vec<u8>), CompactLayoutError> {
    match entry {
        DictEntry::Symbol(text) => Ok((KIND_SYMBOL, text.as_bytes().to_vec())),
        DictEntry::MarkingSet(labels) => {
            let count = u32::try_from(labels.len())
                .map_err(|_err| CompactLayoutError::InvalidFraming("marking count exceeds u32"))?;
            let mut out = Vec::new();
            out.extend_from_slice(&count.to_le_bytes());
            for label in labels {
                let len = u32::try_from(label.len()).map_err(|_err| {
                    CompactLayoutError::InvalidFraming("marking label exceeds u32")
                })?;
                out.extend_from_slice(&len.to_le_bytes());
                out.extend_from_slice(label.as_bytes());
            }
            Ok((KIND_MARKING_SET, out))
        }
    }
}

fn decode_entry_payload(kind: u8, payload: &[u8]) -> Result<DictEntry, CompactLayoutError> {
    match kind {
        KIND_SYMBOL => {
            let text = std::str::from_utf8(payload)
                .map_err(|_err| CompactLayoutError::InvalidFraming("invalid utf-8 symbol"))?;
            if nfc(text) != text {
                return Err(CompactLayoutError::NonCanonicalEntry("symbol not NFC"));
            }
            Ok(DictEntry::Symbol(text.to_owned()))
        }
        KIND_MARKING_SET => {
            let (count_bytes, mut rest) =
                payload
                    .split_first_chunk::<4>()
                    .ok_or(CompactLayoutError::InvalidFraming(
                        "truncated marking count",
                    ))?;
            let count = usize::try_from(u32::from_le_bytes(*count_bytes))
                .map_err(|_err| CompactLayoutError::InvalidFraming("marking count overflow"))?;
            let mut labels = BTreeSet::new();
            let mut prev: Option<String> = None;
            for _ in 0_usize..count {
                let (len_bytes, next) = rest
                    .split_first_chunk::<4>()
                    .ok_or(CompactLayoutError::InvalidFraming("truncated label length"))?;
                let len = usize::try_from(u32::from_le_bytes(*len_bytes))
                    .map_err(|_err| CompactLayoutError::InvalidFraming("label length overflow"))?;
                let (raw_label, after) = next
                    .split_at_checked(len)
                    .ok_or(CompactLayoutError::InvalidFraming("truncated label bytes"))?;
                let label = std::str::from_utf8(raw_label)
                    .map_err(|_err| CompactLayoutError::InvalidFraming("invalid utf-8 label"))?;
                if nfc(label) != label {
                    return Err(CompactLayoutError::NonCanonicalEntry("label not NFC"));
                }
                if prev.as_deref().is_some_and(|prior| label <= prior) {
                    return Err(CompactLayoutError::NonCanonicalEntry(
                        "marking labels not strictly sorted",
                    ));
                }
                prev = Some(label.to_owned());
                labels.insert(label.to_owned());
                rest = after;
            }
            if !rest.is_empty() {
                return Err(CompactLayoutError::InvalidFraming("trailing marking bytes"));
            }
            Ok(DictEntry::MarkingSet(labels))
        }
        _ => Err(CompactLayoutError::InvalidFraming(
            "unknown dict entry kind",
        )),
    }
}

fn chain_prefix_digest(
    prev: &[u8; 32],
    kind: u8,
    payload: &[u8],
) -> Result<[u8; 32], CompactLayoutError> {
    let len = u32::try_from(payload.len())
        .map_err(|_err| CompactLayoutError::InvalidFraming("entry payload exceeds u32"))?;
    let mut hasher = Sha256::new();
    hasher.update(prev);
    hasher.update([kind]);
    hasher.update(len.to_le_bytes());
    hasher.update(payload);
    Ok(hasher.finalize().into())
}

fn parse_raw_link(bytes: &[u8]) -> Result<CompactLink, CompactLayoutError> {
    let (from_obj, rest) =
        bytes
            .split_first_chunk::<4>()
            .ok_or(CompactLayoutError::InvalidFraming(
                "truncated link from_obj",
            ))?;
    let (link_type, rest) =
        rest.split_first_chunk::<4>()
            .ok_or(CompactLayoutError::InvalidFraming(
                "truncated link link_type",
            ))?;
    let (to_obj, rest) = rest
        .split_first_chunk::<4>()
        .ok_or(CompactLayoutError::InvalidFraming("truncated link to_obj"))?;
    let (flags, trailing) = rest
        .split_first()
        .ok_or(CompactLayoutError::InvalidFraming("truncated link flags"))?;
    if !trailing.is_empty() {
        return Err(CompactLayoutError::InvalidFraming("trailing link bytes"));
    }
    Ok(CompactLink {
        from_obj: u32::from_le_bytes(*from_obj),
        link_type: u32::from_le_bytes(*link_type),
        to_obj: u32::from_le_bytes(*to_obj),
        flags: *flags,
    })
}

fn parse_raw_fact(bytes: &[u8]) -> Result<CompactFactMeta, CompactLayoutError> {
    let (obj_id, rest) = bytes
        .split_first_chunk::<4>()
        .ok_or(CompactLayoutError::InvalidFraming("truncated fact obj_id"))?;
    let (type_id, rest) = rest
        .split_first_chunk::<4>()
        .ok_or(CompactLayoutError::InvalidFraming("truncated fact type_id"))?;
    let (prop_id, rest) = rest
        .split_first_chunk::<4>()
        .ok_or(CompactLayoutError::InvalidFraming("truncated fact prop_id"))?;
    let (rev, rest) = rest
        .split_first_chunk::<8>()
        .ok_or(CompactLayoutError::InvalidFraming("truncated fact rev"))?;
    let (marking_set_id, trailing) =
        rest.split_first_chunk::<4>()
            .ok_or(CompactLayoutError::InvalidFraming(
                "truncated fact marking_set_id",
            ))?;
    if !trailing.is_empty() {
        return Err(CompactLayoutError::InvalidFraming("trailing fact bytes"));
    }
    Ok(CompactFactMeta {
        obj_id: u32::from_le_bytes(*obj_id),
        type_id: u32::from_le_bytes(*type_id),
        prop_id: u32::from_le_bytes(*prop_id),
        rev: u64::from_le_bytes(*rev),
        marking_set_id: u32::from_le_bytes(*marking_set_id),
    })
}

fn normalize_markings<'a>(labels: impl IntoIterator<Item = &'a str>) -> BTreeSet<String> {
    labels.into_iter().map(nfc).collect()
}

fn check_id_within_watermark(id: u32, watermark: u32) -> Result<(), CompactLayoutError> {
    if id >= watermark {
        return Err(CompactLayoutError::IdExceedsWatermark { id, watermark });
    }
    Ok(())
}

impl CompactDict {
    #[must_use]
    pub fn new() -> Self {
        Self {
            core: DictTable::new(),
            entries: Vec::new(),
            index: BTreeMap::new(),
            prefix_digests: vec![genesis_prefix_digest()],
        }
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.core.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.core.is_empty()
    }

    #[must_use]
    pub fn prefix_digest_at(&self, watermark: u32) -> Option<[u8; 32]> {
        let idx = usize::try_from(watermark).ok()?;
        self.prefix_digests.get(idx).copied()
    }

    #[must_use]
    pub fn current_prefix_digest(&self) -> [u8; 32] {
        self.prefix_digests
            .last()
            .copied()
            .unwrap_or_else(genesis_prefix_digest)
    }

    fn current_watermark(&self) -> Result<(u32, [u8; 32]), CompactLayoutError> {
        let dict_len = u32::try_from(self.core.len())
            .map_err(|_err| CompactLayoutError::DictionaryOverflow)?;
        let digest = self.prefix_digest_at(dict_len).ok_or(
            CompactLayoutError::DictionaryIdentityMismatch {
                watermark: dict_len,
            },
        )?;
        Ok((dict_len, digest))
    }

    fn verify_prefix(
        &self,
        watermark: u32,
        expected_digest: [u8; 32],
    ) -> Result<(), CompactLayoutError> {
        let required =
            usize::try_from(watermark).map_err(|_err| CompactLayoutError::DictionaryOverflow)?;
        if self.core.len() < required {
            return Err(CompactLayoutError::StaleDictionary {
                required: watermark,
                actual: self.core.len(),
            });
        }
        let actual = self
            .prefix_digest_at(watermark)
            .ok_or(CompactLayoutError::DictionaryIdentityMismatch { watermark })?;
        if actual != expected_digest {
            return Err(CompactLayoutError::DictionaryIdentityMismatch { watermark });
        }
        Ok(())
    }

    fn alloc_symbol_token(&mut self, entry: DictEntry) -> Result<usize, CompactLayoutError> {
        if let Some(&sym) = self.index.get(&entry) {
            return Ok(sym);
        }
        let sym = self.entries.len();
        let next = u32::try_from(sym).map_err(|_err| CompactLayoutError::DictionaryOverflow)?;
        if next == u32::MAX {
            return Err(CompactLayoutError::DictionaryOverflow);
        }
        let (kind, payload) = encode_entry_payload(&entry)?;
        let prev = self.current_prefix_digest();
        let next_digest = chain_prefix_digest(&prev, kind, &payload)?;
        self.entries.push(entry.clone());
        self.index.insert(entry, sym);
        self.prefix_digests.push(next_digest);
        Ok(sym)
    }

    fn intern_entry(&mut self, entry: DictEntry) -> Result<VerifiedDictId, CompactLayoutError> {
        let sym = self.alloc_symbol_token(entry)?;
        let raw = self
            .core
            .intern(sym)
            .ok_or(CompactLayoutError::DictionaryOverflow)?;
        let dict_len = raw
            .checked_add(1_u32)
            .ok_or(CompactLayoutError::DictionaryOverflow)?;
        let prefix_digest = self.prefix_digest_at(dict_len).ok_or(
            CompactLayoutError::DictionaryIdentityMismatch {
                watermark: dict_len,
            },
        )?;
        Ok(VerifiedDictId {
            raw,
            dict_len,
            prefix_digest,
        })
    }

    pub fn intern(&mut self, symbol: &str) -> Result<VerifiedDictId, CompactLayoutError> {
        self.intern_entry(DictEntry::Symbol(nfc(symbol)))
    }

    pub fn intern_marking_set<'a>(
        &mut self,
        labels: impl IntoIterator<Item = &'a str>,
    ) -> Result<VerifiedDictId, CompactLayoutError> {
        self.intern_entry(DictEntry::MarkingSet(normalize_markings(labels)))
    }

    #[must_use]
    pub fn lookup_id(&self, symbol: &str) -> Option<VerifiedDictId> {
        let sym = *self.index.get(&DictEntry::Symbol(nfc(symbol)))?;
        let raw = self.core.find_id(sym)?;
        let dict_len = raw.checked_add(1_u32)?;
        let prefix_digest = self.prefix_digest_at(dict_len)?;
        Some(VerifiedDictId {
            raw,
            dict_len,
            prefix_digest,
        })
    }

    pub fn encode_bytes(&self) -> Result<Vec<u8>, CompactLayoutError> {
        let entry_count = u32::try_from(self.entries.len())
            .map_err(|_err| CompactLayoutError::DictionaryOverflow)?;
        let mut out = Vec::new();
        out.extend_from_slice(DICT_MAGIC);
        out.extend_from_slice(&entry_count.to_le_bytes());
        out.extend_from_slice(&self.current_prefix_digest());
        for entry in &self.entries {
            let (kind, payload) = encode_entry_payload(entry)?;
            let len = u32::try_from(payload.len())
                .map_err(|_err| CompactLayoutError::InvalidFraming("entry payload exceeds u32"))?;
            out.push(kind);
            out.extend_from_slice(&len.to_le_bytes());
            out.extend_from_slice(&payload);
        }
        Ok(out)
    }

    pub fn decode_bytes(bytes: &[u8]) -> Result<Self, CompactLayoutError> {
        let (magic, rest) = bytes
            .split_first_chunk::<4>()
            .ok_or(CompactLayoutError::InvalidFraming("truncated dict magic"))?;
        if magic != DICT_MAGIC {
            return Err(CompactLayoutError::InvalidFraming("bad dict magic"));
        }
        let (count_bytes, rest) = rest
            .split_first_chunk::<4>()
            .ok_or(CompactLayoutError::InvalidFraming("truncated dict count"))?;
        let (digest_bytes, mut rest) = rest
            .split_first_chunk::<32>()
            .ok_or(CompactLayoutError::InvalidFraming("truncated dict digest"))?;
        let expected_count = u32::from_le_bytes(*count_bytes);
        let count = usize::try_from(expected_count)
            .map_err(|_err| CompactLayoutError::DictionaryOverflow)?;
        let mut dict = Self::new();
        for _ in 0_usize..count {
            let (kind, next) = rest
                .split_first()
                .ok_or(CompactLayoutError::InvalidFraming("truncated entry kind"))?;
            let (len_bytes, next) = next
                .split_first_chunk::<4>()
                .ok_or(CompactLayoutError::InvalidFraming("truncated entry length"))?;
            let len = usize::try_from(u32::from_le_bytes(*len_bytes))
                .map_err(|_err| CompactLayoutError::InvalidFraming("entry length overflow"))?;
            let (payload, after) =
                next.split_at_checked(len)
                    .ok_or(CompactLayoutError::InvalidFraming(
                        "truncated entry payload",
                    ))?;
            let entry = decode_entry_payload(*kind, payload)?;
            if dict.index.contains_key(&entry) {
                return Err(CompactLayoutError::DuplicateDictEntry);
            }
            let _ = dict.intern_entry(entry)?;
            rest = after;
        }
        if !rest.is_empty() {
            return Err(CompactLayoutError::InvalidFraming("trailing dict bytes"));
        }
        if dict.current_prefix_digest() != *digest_bytes {
            return Err(CompactLayoutError::DictionaryIdentityMismatch {
                watermark: expected_count,
            });
        }
        Ok(dict)
    }

    fn resolve_symbol_token(&self, sym: usize, id: u32) -> Result<&str, CompactLayoutError> {
        match self.entries.get(sym) {
            Some(DictEntry::Symbol(value)) => Ok(value.as_str()),
            Some(DictEntry::MarkingSet(_)) => Err(CompactLayoutError::WrongEntryKind { id }),
            None => Err(CompactLayoutError::UnknownDictId(id)),
        }
    }

    fn resolve_marking_token(
        &self,
        sym: usize,
        id: u32,
    ) -> Result<&BTreeSet<String>, CompactLayoutError> {
        match self.entries.get(sym) {
            Some(DictEntry::MarkingSet(labels)) => Ok(labels),
            Some(DictEntry::Symbol(_)) => Err(CompactLayoutError::WrongEntryKind { id }),
            None => Err(CompactLayoutError::UnknownDictId(id)),
        }
    }

    pub fn resolve(&self, id: VerifiedDictId) -> Result<&str, CompactLayoutError> {
        check_id_within_watermark(id.raw, id.dict_len)?;
        self.verify_prefix(id.dict_len, id.prefix_digest)?;
        let sym = self
            .core
            .lookup(id.raw)
            .ok_or(CompactLayoutError::UnknownDictId(id.raw))?;
        self.resolve_symbol_token(sym, id.raw)
    }

    pub fn resolve_marking_set(
        &self,
        id: VerifiedDictId,
    ) -> Result<&BTreeSet<String>, CompactLayoutError> {
        check_id_within_watermark(id.raw, id.dict_len)?;
        self.verify_prefix(id.dict_len, id.prefix_digest)?;
        let sym = self
            .core
            .lookup(id.raw)
            .ok_or(CompactLayoutError::UnknownDictId(id.raw))?;
        self.resolve_marking_token(sym, id.raw)
    }

    fn logical_link_tokens(
        &mut self,
        record: &LogicalLinkRecord,
    ) -> Result<LogicalLink, CompactLayoutError> {
        Ok(LogicalLink {
            from_obj: self.alloc_symbol_token(DictEntry::Symbol(nfc(&record.from_obj)))?,
            link_type: self.alloc_symbol_token(DictEntry::Symbol(nfc(&record.link_type)))?,
            to_obj: self.alloc_symbol_token(DictEntry::Symbol(nfc(&record.to_obj)))?,
            flags: record.flags,
        })
    }

    fn logical_fact_tokens(
        &mut self,
        record: &LogicalFactMetaRecord,
    ) -> Result<LogicalFactMeta, CompactLayoutError> {
        let markings = normalize_markings(record.marking_set.iter().map(String::as_str));
        Ok(LogicalFactMeta {
            obj_id: self.alloc_symbol_token(DictEntry::Symbol(nfc(&record.obj_id)))?,
            type_id: self.alloc_symbol_token(DictEntry::Symbol(nfc(&record.type_id)))?,
            prop_id: self.alloc_symbol_token(DictEntry::Symbol(nfc(&record.prop_id)))?,
            rev: record.rev,
            marking_set_id: self.alloc_symbol_token(DictEntry::MarkingSet(markings))?,
        })
    }

    fn hydrate_link(
        &self,
        compact: CompactLink,
        logical: LogicalLink,
    ) -> Result<LogicalLinkRecord, CompactLayoutError> {
        Ok(LogicalLinkRecord {
            from_obj: self
                .resolve_symbol_token(logical.from_obj, compact.from_obj)?
                .to_owned(),
            link_type: self
                .resolve_symbol_token(logical.link_type, compact.link_type)?
                .to_owned(),
            to_obj: self
                .resolve_symbol_token(logical.to_obj, compact.to_obj)?
                .to_owned(),
            flags: logical.flags,
        })
    }

    fn hydrate_fact(
        &self,
        compact: CompactFactMeta,
        logical: LogicalFactMeta,
    ) -> Result<LogicalFactMetaRecord, CompactLayoutError> {
        Ok(LogicalFactMetaRecord {
            obj_id: self
                .resolve_symbol_token(logical.obj_id, compact.obj_id)?
                .to_owned(),
            type_id: self
                .resolve_symbol_token(logical.type_id, compact.type_id)?
                .to_owned(),
            prop_id: self
                .resolve_symbol_token(logical.prop_id, compact.prop_id)?
                .to_owned(),
            rev: logical.rev,
            marking_set: self
                .resolve_marking_token(logical.marking_set_id, compact.marking_set_id)?
                .clone(),
        })
    }

    pub fn encode_link(
        &mut self,
        record: &LogicalLinkRecord,
    ) -> Result<CompactLinkRow, CompactLayoutError> {
        let logical = self.logical_link_tokens(record)?;
        let compact =
            encode_link(&mut self.core, logical).ok_or(CompactLayoutError::DictionaryOverflow)?;
        let (dict_len, prefix_digest) = self.current_watermark()?;
        Ok(CompactLinkRow::from_core(compact, dict_len, prefix_digest))
    }

    pub fn decode_link(
        &self,
        row: &CompactLinkRow,
    ) -> Result<LogicalLinkRecord, CompactLayoutError> {
        self.verify_prefix(row.dict_len, row.prefix_digest)?;
        let compact = row.core_row();
        check_id_within_watermark(compact.from_obj, row.dict_len)?;
        check_id_within_watermark(compact.link_type, row.dict_len)?;
        check_id_within_watermark(compact.to_obj, row.dict_len)?;
        let logical =
            decode_link(&self.core, compact).ok_or_else(|| self.first_missing_link_id(compact))?;
        self.hydrate_link(compact, logical)
    }

    fn admit_link_bytes_at(
        &self,
        bytes: &[u8],
        watermark: u32,
        prefix_digest: [u8; 32],
    ) -> Result<CompactLinkRow, CompactLayoutError> {
        let compact = parse_raw_link(bytes)?;
        let logical =
            decode_link(&self.core, compact).ok_or_else(|| self.first_missing_link_id(compact))?;
        check_id_within_watermark(compact.from_obj, watermark)?;
        check_id_within_watermark(compact.link_type, watermark)?;
        check_id_within_watermark(compact.to_obj, watermark)?;
        let _ = self.resolve_symbol_token(logical.from_obj, compact.from_obj)?;
        let _ = self.resolve_symbol_token(logical.link_type, compact.link_type)?;
        let _ = self.resolve_symbol_token(logical.to_obj, compact.to_obj)?;
        Ok(CompactLinkRow::from_core(compact, watermark, prefix_digest))
    }

    pub fn admit_link_bytes(
        &self,
        bytes: &[u8],
        watermark: u32,
        prefix_digest: [u8; 32],
    ) -> Result<CompactLinkRow, CompactLayoutError> {
        self.verify_prefix(watermark, prefix_digest)?;
        self.admit_link_bytes_at(bytes, watermark, prefix_digest)
    }

    pub fn encode_fact_meta(
        &mut self,
        record: &LogicalFactMetaRecord,
    ) -> Result<CompactFactRow, CompactLayoutError> {
        let logical = self.logical_fact_tokens(record)?;
        let compact = encode_fact_meta(&mut self.core, logical)
            .ok_or(CompactLayoutError::DictionaryOverflow)?;
        let (dict_len, prefix_digest) = self.current_watermark()?;
        Ok(CompactFactRow::from_core(compact, dict_len, prefix_digest))
    }

    pub fn decode_fact_meta(
        &self,
        row: &CompactFactRow,
    ) -> Result<LogicalFactMetaRecord, CompactLayoutError> {
        self.verify_prefix(row.dict_len, row.prefix_digest)?;
        let compact = row.core_row();
        check_id_within_watermark(compact.obj_id, row.dict_len)?;
        check_id_within_watermark(compact.type_id, row.dict_len)?;
        check_id_within_watermark(compact.prop_id, row.dict_len)?;
        check_id_within_watermark(compact.marking_set_id, row.dict_len)?;
        let logical = decode_fact_meta(&self.core, compact)
            .ok_or_else(|| self.first_missing_fact_id(compact))?;
        self.hydrate_fact(compact, logical)
    }

    fn admit_fact_bytes_at(
        &self,
        bytes: &[u8],
        watermark: u32,
        prefix_digest: [u8; 32],
    ) -> Result<CompactFactRow, CompactLayoutError> {
        let compact = parse_raw_fact(bytes)?;
        let logical = decode_fact_meta(&self.core, compact)
            .ok_or_else(|| self.first_missing_fact_id(compact))?;
        check_id_within_watermark(compact.obj_id, watermark)?;
        check_id_within_watermark(compact.type_id, watermark)?;
        check_id_within_watermark(compact.prop_id, watermark)?;
        check_id_within_watermark(compact.marking_set_id, watermark)?;
        let _ = self.resolve_symbol_token(logical.obj_id, compact.obj_id)?;
        let _ = self.resolve_symbol_token(logical.type_id, compact.type_id)?;
        let _ = self.resolve_symbol_token(logical.prop_id, compact.prop_id)?;
        let _ = self.resolve_marking_token(logical.marking_set_id, compact.marking_set_id)?;
        Ok(CompactFactRow::from_core(compact, watermark, prefix_digest))
    }

    pub fn admit_fact_bytes(
        &self,
        bytes: &[u8],
        watermark: u32,
        prefix_digest: [u8; 32],
    ) -> Result<CompactFactRow, CompactLayoutError> {
        self.verify_prefix(watermark, prefix_digest)?;
        self.admit_fact_bytes_at(bytes, watermark, prefix_digest)
    }

    pub fn encode_batch(
        &mut self,
        links: &[LogicalLinkRecord],
        facts: &[LogicalFactMetaRecord],
    ) -> Result<VerifiedCompactBatch, CompactLayoutError> {
        let mut logical_links = Vec::with_capacity(links.len());
        for link in links {
            logical_links.push(self.logical_link_tokens(link)?);
        }
        let mut logical_facts = Vec::with_capacity(facts.len());
        for fact in facts {
            logical_facts.push(self.logical_fact_tokens(fact)?);
        }
        let encoded_links = encode_link_batch(&mut self.core, &logical_links)
            .ok_or(CompactLayoutError::DictionaryOverflow)?;
        let encoded_facts = encode_fact_batch(&mut self.core, &logical_facts)
            .ok_or(CompactLayoutError::DictionaryOverflow)?;
        let (dict_len, prefix_digest) = self.current_watermark()?;
        Ok(VerifiedCompactBatch {
            links: encoded_links
                .into_iter()
                .map(|row| CompactLinkRow::from_core(row, dict_len, prefix_digest))
                .collect(),
            facts: encoded_facts
                .into_iter()
                .map(|row| CompactFactRow::from_core(row, dict_len, prefix_digest))
                .collect(),
            dict_len,
            prefix_digest,
        })
    }

    pub fn decode_batch(
        &self,
        batch: &VerifiedCompactBatch,
    ) -> Result<DecodedCompactBatch, CompactLayoutError> {
        self.verify_prefix(batch.dict_len, batch.prefix_digest)?;
        let raw_links: Vec<CompactLink> =
            batch.links.iter().map(CompactLinkRow::core_row).collect();
        let raw_facts: Vec<CompactFactMeta> =
            batch.facts.iter().map(CompactFactRow::core_row).collect();
        for row in &raw_links {
            check_id_within_watermark(row.from_obj, batch.dict_len)?;
            check_id_within_watermark(row.link_type, batch.dict_len)?;
            check_id_within_watermark(row.to_obj, batch.dict_len)?;
        }
        for row in &raw_facts {
            check_id_within_watermark(row.obj_id, batch.dict_len)?;
            check_id_within_watermark(row.type_id, batch.dict_len)?;
            check_id_within_watermark(row.prop_id, batch.dict_len)?;
            check_id_within_watermark(row.marking_set_id, batch.dict_len)?;
        }
        let logical_links = decode_link_batch(&self.core, &raw_links).ok_or_else(|| {
            raw_links
                .iter()
                .copied()
                .find(|row| decode_link(&self.core, *row).is_none())
                .map_or(CompactLayoutError::UnknownDictId(u32::MAX), |row| {
                    self.first_missing_link_id(row)
                })
        })?;
        let logical_facts = decode_fact_batch(&self.core, &raw_facts).ok_or_else(|| {
            raw_facts
                .iter()
                .copied()
                .find(|row| decode_fact_meta(&self.core, *row).is_none())
                .map_or(CompactLayoutError::UnknownDictId(u32::MAX), |row| {
                    self.first_missing_fact_id(row)
                })
        })?;
        let mut links = Vec::with_capacity(logical_links.len());
        for (compact, logical) in raw_links.into_iter().zip(logical_links) {
            links.push(self.hydrate_link(compact, logical)?);
        }
        let mut facts = Vec::with_capacity(logical_facts.len());
        for (compact, logical) in raw_facts.into_iter().zip(logical_facts) {
            facts.push(self.hydrate_fact(compact, logical)?);
        }
        Ok(DecodedCompactBatch { links, facts })
    }

    pub fn admit_batch_bytes(
        &self,
        bytes: &[u8],
    ) -> Result<VerifiedCompactBatch, CompactLayoutError> {
        let (magic, rest) = bytes
            .split_first_chunk::<4>()
            .ok_or(CompactLayoutError::InvalidFraming("truncated batch magic"))?;
        if magic != BATCH_MAGIC {
            return Err(CompactLayoutError::InvalidFraming("bad batch magic"));
        }
        let (dict_len_bytes, rest) = rest
            .split_first_chunk::<4>()
            .ok_or(CompactLayoutError::InvalidFraming("truncated dict_len"))?;
        let (digest_bytes, rest) =
            rest.split_first_chunk::<32>()
                .ok_or(CompactLayoutError::InvalidFraming(
                    "truncated prefix_digest",
                ))?;
        let (link_count_bytes, rest) = rest
            .split_first_chunk::<4>()
            .ok_or(CompactLayoutError::InvalidFraming("truncated link_count"))?;
        let (fact_count_bytes, mut rest) = rest
            .split_first_chunk::<4>()
            .ok_or(CompactLayoutError::InvalidFraming("truncated fact_count"))?;
        let dict_len = u32::from_le_bytes(*dict_len_bytes);
        let prefix_digest = *digest_bytes;
        self.verify_prefix(dict_len, prefix_digest)?;
        let link_count = usize::try_from(u32::from_le_bytes(*link_count_bytes))
            .map_err(|_err| CompactLayoutError::InvalidFraming("link_count out of range"))?;
        let fact_count = usize::try_from(u32::from_le_bytes(*fact_count_bytes))
            .map_err(|_err| CompactLayoutError::InvalidFraming("fact_count out of range"))?;
        let expected_links = link_count
            .checked_mul(COMPACT_LINK_BYTES)
            .ok_or(CompactLayoutError::InvalidFraming("link byte overflow"))?;
        let expected_facts = fact_count
            .checked_mul(COMPACT_FACT_META_BYTES)
            .ok_or(CompactLayoutError::InvalidFraming("fact byte overflow"))?;
        let expected_body = expected_links
            .checked_add(expected_facts)
            .ok_or(CompactLayoutError::InvalidFraming("batch byte overflow"))?;
        if rest.len() != expected_body {
            return Err(CompactLayoutError::InvalidFraming("batch length mismatch"));
        }
        let mut links = Vec::with_capacity(link_count);
        for _ in 0_usize..link_count {
            let (chunk, next) = rest
                .split_first_chunk::<COMPACT_LINK_BYTES>()
                .ok_or(CompactLayoutError::InvalidFraming("truncated link row"))?;
            links.push(self.admit_link_bytes_at(chunk, dict_len, prefix_digest)?);
            rest = next;
        }
        let mut facts = Vec::with_capacity(fact_count);
        for _ in 0_usize..fact_count {
            let (chunk, next) = rest
                .split_first_chunk::<COMPACT_FACT_META_BYTES>()
                .ok_or(CompactLayoutError::InvalidFraming("truncated fact row"))?;
            facts.push(self.admit_fact_bytes_at(chunk, dict_len, prefix_digest)?);
            rest = next;
        }
        Ok(VerifiedCompactBatch {
            links,
            facts,
            dict_len,
            prefix_digest,
        })
    }

    fn first_missing_link_id(&self, compact: CompactLink) -> CompactLayoutError {
        for id in [compact.from_obj, compact.link_type, compact.to_obj] {
            if self.core.lookup(id).is_none() {
                return CompactLayoutError::UnknownDictId(id);
            }
        }
        CompactLayoutError::UnknownDictId(compact.from_obj)
    }

    fn first_missing_fact_id(&self, compact: CompactFactMeta) -> CompactLayoutError {
        for id in [
            compact.obj_id,
            compact.type_id,
            compact.prop_id,
            compact.marking_set_id,
        ] {
            if self.core.lookup(id).is_none() {
                return CompactLayoutError::UnknownDictId(id);
            }
        }
        CompactLayoutError::UnknownDictId(compact.obj_id)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::{
        BATCH_MAGIC, COMPACT_FACT_META_BYTES, COMPACT_LINK_BYTES, CompactDict, CompactLayoutError,
        LogicalFactMetaRecord, LogicalLinkRecord, verify_core_witness,
    };
    use crate::compact_layout_core::{
        CompactFactMeta, CompactLink, DictTable, LogicalFactMeta, LogicalLink, decode_fact_batch,
        decode_fact_meta, decode_link, decode_link_batch, encode_fact_batch, encode_fact_meta,
        encode_link, encode_link_batch,
    };

    fn sample_link(from: &str, kind: &str, to: &str, flags: u8) -> LogicalLinkRecord {
        LogicalLinkRecord {
            from_obj: from.to_owned(),
            link_type: kind.to_owned(),
            to_obj: to.to_owned(),
            flags,
        }
    }

    fn sample_fact(
        obj: &str,
        ty: &str,
        prop: &str,
        rev: u64,
        markings: &[&str],
    ) -> LogicalFactMetaRecord {
        LogicalFactMetaRecord {
            obj_id: obj.to_owned(),
            type_id: ty.to_owned(),
            prop_id: prop.to_owned(),
            rev,
            marking_set: markings.iter().map(|label| (*label).to_owned()).collect(),
        }
    }

    #[test]
    fn nfc_interning_is_bijective_and_idempotent() {
        assert!(verify_core_witness());
        let mut dict = CompactDict::new();
        assert!(dict.is_empty());
        let composed = dict.intern("caf\u{00e9}").expect("intern composed");
        let decomposed = dict.intern("cafe\u{0301}").expect("intern decomposed");
        assert_eq!(composed, decomposed);
        assert_eq!(dict.len(), 1);
        assert_eq!(dict.lookup_id("cafe\u{0301}"), Some(composed));
        assert_eq!(dict.resolve(composed).expect("resolve"), "caf\u{00e9}");

        let second = dict.intern("account/001").expect("intern second");
        assert_ne!(composed, second);
        assert_eq!(dict.len(), 2);
        assert_eq!(dict.resolve(composed).expect("stable first"), "caf\u{00e9}");
        assert_eq!(dict.resolve(second).expect("stable second"), "account/001");
    }

    #[test]
    fn link_and_fact_roundtrip_and_binary_encoding() {
        let mut dict = CompactDict::new();
        let link = sample_link("ord/0001", "Order.customer", "cust/0042", 0x03_u8);
        let row = dict.encode_link(&link).expect("encode link");
        let bytes = row.to_bytes();
        assert_eq!(bytes.len(), COMPACT_LINK_BYTES);
        let admitted = dict
            .admit_link_bytes(&bytes, row.dict_watermark(), row.prefix_digest())
            .expect("admit link");
        assert_eq!(admitted, row);
        assert_eq!(dict.decode_link(&admitted).expect("decode link"), link);

        let fact = sample_fact(
            "ord/0001",
            "Order",
            "total_amount",
            7_u64,
            &["pii", "restricted", "pii"],
        );
        let fact_row = dict.encode_fact_meta(&fact).expect("encode fact");
        let fact_bytes = fact_row.to_bytes();
        assert_eq!(fact_bytes.len(), COMPACT_FACT_META_BYTES);
        let admitted_fact = dict
            .admit_fact_bytes(
                &fact_bytes,
                fact_row.dict_watermark(),
                fact_row.prefix_digest(),
            )
            .expect("admit fact");
        assert_eq!(admitted_fact, fact_row);
        let decoded_fact = dict.decode_fact_meta(&admitted_fact).expect("decode fact");
        assert_eq!(decoded_fact, fact);
        assert_eq!(
            dict.resolve_marking_set(admitted_fact.marking_set_id())
                .expect("markings"),
            &BTreeSet::from(["pii".to_owned(), "restricted".to_owned()])
        );
    }

    #[test]
    fn batch_roundtrip_and_dictionary_append_stability() {
        let mut dict = CompactDict::new();
        let batch1_links = vec![
            sample_link("obj/1", "rel/owns", "obj/2", 1_u8),
            sample_link("obj/2", "rel/parent", "obj/3", 0_u8),
        ];
        let batch1_facts = vec![sample_fact("obj/1", "Account", "email", 1_u64, &["pii"])];
        let batch1 = dict
            .encode_batch(&batch1_links, &batch1_facts)
            .expect("encode batch 1");
        let batch1_bytes = batch1.to_bytes().expect("serialize batch 1");
        let id_obj1_before = dict.lookup_id("obj/1").expect("id obj/1");

        let batch2_links = vec![sample_link("obj/4", "rel/owns", "obj/5", 2_u8)];
        let batch2_facts = vec![sample_fact(
            "obj/4",
            "Invoice",
            "amount",
            3_u64,
            &["financial", "restricted"],
        )];
        let batch2 = dict
            .encode_batch(&batch2_links, &batch2_facts)
            .expect("encode batch 2");
        assert_eq!(dict.lookup_id("obj/1"), Some(id_obj1_before));
        assert!(batch2.dict_watermark() > batch1.dict_watermark());

        let admitted1 = dict
            .admit_batch_bytes(&batch1_bytes)
            .expect("admit batch 1");
        assert_eq!(admitted1, batch1);
        let decoded1 = dict.decode_batch(&admitted1).expect("decode batch 1");
        assert_eq!(decoded1.links, batch1_links);
        assert_eq!(decoded1.facts, batch1_facts);

        let decoded2 = dict.decode_batch(&batch2).expect("decode batch 2");
        assert_eq!(decoded2.links, batch2_links);
        assert_eq!(decoded2.facts, batch2_facts);
    }

    #[test]
    fn cross_dictionary_substitution_is_rejected() {
        let mut dict_a = CompactDict::new();
        let mut dict_b = CompactDict::new();

        let link_a = sample_link("alice/1", "rel/owns", "asset/1", 1_u8);
        let fact_a = sample_fact("alice/1", "Account", "email", 1_u64, &["pii"]);
        let batch_a = dict_a
            .encode_batch(std::slice::from_ref(&link_a), std::slice::from_ref(&fact_a))
            .expect("encode A");
        let row_a = dict_a.encode_link(&link_a).expect("row A");
        let fact_row_a = dict_a.encode_fact_meta(&fact_a).expect("fact row A");
        let id_a = dict_a.lookup_id("alice/1").expect("id A");
        let batch_a_bytes = batch_a.to_bytes().expect("bytes A");

        let link_b = sample_link("bob/9", "rel/blocks", "asset/9", 1_u8);
        let fact_b = sample_fact("bob/9", "Invoice", "total", 1_u64, &["financial"]);
        let _batch_b = dict_b.encode_batch(&[link_b], &[fact_b]).expect("encode B");
        assert_eq!(dict_a.len(), dict_b.len());

        assert!(matches!(
            dict_b.resolve(id_a),
            Err(CompactLayoutError::DictionaryIdentityMismatch { .. })
        ));
        assert!(matches!(
            dict_b.decode_link(&row_a),
            Err(CompactLayoutError::DictionaryIdentityMismatch { .. })
        ));
        assert!(matches!(
            dict_b.decode_fact_meta(&fact_row_a),
            Err(CompactLayoutError::DictionaryIdentityMismatch { .. })
        ));
        assert!(matches!(
            dict_b.admit_link_bytes(
                &row_a.to_bytes(),
                row_a.dict_watermark(),
                row_a.prefix_digest()
            ),
            Err(CompactLayoutError::DictionaryIdentityMismatch { .. })
        ));
        assert!(matches!(
            dict_b.admit_fact_bytes(
                &fact_row_a.to_bytes(),
                fact_row_a.dict_watermark(),
                fact_row_a.prefix_digest()
            ),
            Err(CompactLayoutError::DictionaryIdentityMismatch { .. })
        ));
        assert!(matches!(
            dict_b.decode_batch(&batch_a),
            Err(CompactLayoutError::DictionaryIdentityMismatch { .. })
        ));
        assert!(matches!(
            dict_b.admit_batch_bytes(&batch_a_bytes),
            Err(CompactLayoutError::DictionaryIdentityMismatch { .. })
        ));
    }

    #[test]
    fn forged_watermark_is_rejected_even_when_ids_exist_later() {
        let mut dict = CompactDict::new();
        let link = sample_link("obj/1", "rel/a", "obj/2", 0_u8);
        let row = dict.encode_link(&link).expect("encode link");

        let genesis = dict.prefix_digest_at(0_u32).expect("genesis");
        let mut forged = Vec::new();
        forged.extend_from_slice(BATCH_MAGIC);
        forged.extend_from_slice(&0_u32.to_le_bytes());
        forged.extend_from_slice(&genesis);
        forged.extend_from_slice(&1_u32.to_le_bytes());
        forged.extend_from_slice(&0_u32.to_le_bytes());
        forged.extend_from_slice(&row.to_bytes());
        assert!(matches!(
            dict.admit_batch_bytes(&forged),
            Err(CompactLayoutError::IdExceedsWatermark { watermark: 0, .. })
        ));

        let prefix1 = dict.prefix_digest_at(1_u32).expect("prefix 1");
        let mut forged_partial = Vec::new();
        forged_partial.extend_from_slice(BATCH_MAGIC);
        forged_partial.extend_from_slice(&1_u32.to_le_bytes());
        forged_partial.extend_from_slice(&prefix1);
        forged_partial.extend_from_slice(&1_u32.to_le_bytes());
        forged_partial.extend_from_slice(&0_u32.to_le_bytes());
        forged_partial.extend_from_slice(&row.to_bytes());
        assert!(matches!(
            dict.admit_batch_bytes(&forged_partial),
            Err(CompactLayoutError::IdExceedsWatermark { watermark: 1, .. })
        ));
    }

    #[test]
    fn dictionary_persist_and_reload_roundtrips_encoded_batches() {
        let mut dict = CompactDict::new();
        let links = vec![sample_link("caf\u{00e9}", "rel/owns", "ord/1", 1_u8)];
        let facts = vec![sample_fact(
            "caf\u{00e9}",
            "Account",
            "owner",
            2_u64,
            &["pii", "restricted"],
        )];
        let batch = dict.encode_batch(&links, &facts).expect("encode batch");
        let batch_bytes = batch.to_bytes().expect("batch bytes");
        let dict_bytes = dict.encode_bytes().expect("dict bytes");

        let reloaded = CompactDict::decode_bytes(&dict_bytes).expect("reload dict");
        assert_eq!(reloaded, dict);
        let admitted = reloaded
            .admit_batch_bytes(&batch_bytes)
            .expect("admit after reload");
        let decoded = reloaded
            .decode_batch(&admitted)
            .expect("decode after reload");
        assert_eq!(decoded.links, links);
        assert_eq!(decoded.facts, facts);

        let mut corrupted = dict_bytes;
        corrupted[10] ^= 0xff_u8;
        assert!(matches!(
            CompactDict::decode_bytes(&corrupted),
            Err(CompactLayoutError::DictionaryIdentityMismatch { .. })
        ));
    }

    #[test]
    fn corruption_and_out_of_bounds_fail_closed() {
        let mut dict = CompactDict::new();
        let sym_id = dict.intern("obj/1").expect("intern sym");
        let mark_id = dict.intern_marking_set(["pii"]).expect("intern marking");

        let wm = u32::try_from(dict.len()).expect("watermark");
        let digest = dict.current_prefix_digest();

        let mut bad_link = [0_u8; COMPACT_LINK_BYTES];
        bad_link[0..4].copy_from_slice(&999_u32.to_le_bytes());
        assert_eq!(
            dict.admit_link_bytes(&bad_link, wm, digest),
            Err(CompactLayoutError::UnknownDictId(999_u32))
        );

        let mut wrong_kind_link = [0_u8; COMPACT_LINK_BYTES];
        wrong_kind_link[0..4].copy_from_slice(&mark_id.raw().to_le_bytes());
        wrong_kind_link[4..8].copy_from_slice(&sym_id.raw().to_le_bytes());
        wrong_kind_link[8..12].copy_from_slice(&sym_id.raw().to_le_bytes());
        assert_eq!(
            dict.admit_link_bytes(&wrong_kind_link, wm, digest),
            Err(CompactLayoutError::WrongEntryKind { id: mark_id.raw() })
        );

        let mut wrong_kind_fact = [0_u8; COMPACT_FACT_META_BYTES];
        wrong_kind_fact[0..4].copy_from_slice(&sym_id.raw().to_le_bytes());
        wrong_kind_fact[4..8].copy_from_slice(&sym_id.raw().to_le_bytes());
        wrong_kind_fact[8..12].copy_from_slice(&sym_id.raw().to_le_bytes());
        wrong_kind_fact[12..20].copy_from_slice(&1_u64.to_le_bytes());
        wrong_kind_fact[20..24].copy_from_slice(&sym_id.raw().to_le_bytes());
        assert_eq!(
            dict.admit_fact_bytes(&wrong_kind_fact, wm, digest),
            Err(CompactLayoutError::WrongEntryKind { id: sym_id.raw() })
        );

        assert!(matches!(
            dict.admit_link_bytes(&[0_u8; 4], wm, digest),
            Err(CompactLayoutError::InvalidFraming(_))
        ));
        assert!(matches!(
            dict.admit_fact_bytes(&[0_u8; 25], wm, digest),
            Err(CompactLayoutError::InvalidFraming(_))
        ));

        let batch = dict
            .encode_batch(&[sample_link("obj/1", "rel/a", "obj/2", 0_u8)], &[])
            .expect("encode");
        let empty = CompactDict::new();
        assert_eq!(
            empty.decode_batch(&batch),
            Err(CompactLayoutError::StaleDictionary {
                required: batch.dict_watermark(),
                actual: 0_usize,
            })
        );
    }

    #[test]
    fn core_roundtrip_and_oob_fail_closed() {
        let mut table = DictTable::new();
        let links = [
            LogicalLink {
                from_obj: 10_usize,
                link_type: 20_usize,
                to_obj: 30_usize,
                flags: 1_u8,
            },
            LogicalLink {
                from_obj: 30_usize,
                link_type: 20_usize,
                to_obj: 40_usize,
                flags: 2_u8,
            },
        ];
        let facts = [LogicalFactMeta {
            obj_id: 10_usize,
            type_id: 50_usize,
            prop_id: 60_usize,
            rev: 9_u64,
            marking_set_id: 70_usize,
        }];
        let enc_links = encode_link_batch(&mut table, &links).expect("encode links");
        let enc_facts = encode_fact_batch(&mut table, &facts).expect("encode facts");
        assert_eq!(
            decode_link_batch(&table, &enc_links).expect("decode links"),
            links
        );
        assert_eq!(
            decode_fact_batch(&table, &enc_facts).expect("decode facts"),
            facts
        );

        let single_link = encode_link(&mut table, links[0]).expect("single link");
        assert_eq!(decode_link(&table, single_link), Some(links[0]));
        let single_fact = encode_fact_meta(&mut table, facts[0]).expect("single fact");
        assert_eq!(decode_fact_meta(&table, single_fact), Some(facts[0]));

        let oob_link = CompactLink {
            from_obj: u32::MAX,
            link_type: 0_u32,
            to_obj: 0_u32,
            flags: 0_u8,
        };
        assert_eq!(decode_link(&table, oob_link), None);
        assert_eq!(decode_link_batch(&table, &[enc_links[0], oob_link]), None);

        let oob_fact = CompactFactMeta {
            obj_id: 0_u32,
            type_id: 0_u32,
            prop_id: 0_u32,
            rev: 1_u64,
            marking_set_id: u32::MAX,
        };
        assert_eq!(decode_fact_meta(&table, oob_fact), None);
        assert_eq!(decode_fact_batch(&table, &[enc_facts[0], oob_fact]), None);
    }
}
