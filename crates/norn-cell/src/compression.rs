use std::collections::BTreeSet;
use std::sync::{Arc, Mutex, OnceLock};

use transparency_sha2::{Digest as _, Sha256};

use crate::engine::{SqlEngine, SqlValue, params_ref};
use crate::error::CellError;
use crate::model::Model;
use crate::system::PACK_DICT;

const MAGIC_PLAIN: &[u8; 4] = b"\x00NC1";
const MAGIC_DICT: &[u8; 4] = b"\x00NC2";

const MIN_COMPRESS_BYTES: usize = 512;
const MIN_JOURNAL_BYTES: usize = 64;
const MIN_SAVINGS_BYTES: usize = 16;
const MAX_PAYLOAD_BYTES: usize = 32 * 1024 * 1024;
const MAX_DICT_BYTES: usize = 16 * 1024;
const MAX_OFFSET: usize = 65_535;
const MIN_MATCH: usize = 4;
const WINDOW: usize = MAX_OFFSET + 1;
const MAX_SEARCHED_BYTES: usize = 1024 * 1024;
const DICT_ID_MASK: u64 = 0x001F_FFFF_FFFF_FFFF;
const DICT_CACHE_CAP: usize = 64;
const JOURNAL_TEXT: &str = concat!(
    r#"{"actOn":{"batch":{"markingReferenceReads":[{"expected":1,"key":{"key":"","#,
    r#""objectType":""}}],"markingValueReads":[{"expected":1,"key":{"key":"","#,
    r#""objectType":""}}],"markingWriteReads":[[{"key":"","objectType":""},"",[]],[{"key":"","#,
    r#""objectType":""},"",[]]],"scope":"","writes":[{"put":{"key":"","objectType":"","#,
    r#""values":{"":""}}},{"put":{"key":"","objectType":"norn.ActionCall","values":{"key":"","#,
    r#""lineage":["norn.ActionCall"],"modelHash":"","objectType":"norn.ActionCall","#,
    r#""rootType":"norn.ActionCall","scope":"","values":{"actionArtifactId":"","actionId":"","#,
    r#""actionVersion":"1.0.0","actor":"","claimDeltaDigest":"sha256:","derivedValues":[],"#,
    r#""effectKind":"v2","effectiveInput":null,"from":"","input":{"ids":{"":""},"#,
    r#""input":{"":""}},"object":{"key":"","objectType":""},"parameterPins":null,"#,
    r#""preconditionOutcomes":[],"principalInputs":null,"rowOperations":[],"ruleBinding":null,"#,
    r#""to":"","trace":null,"transition":"","turn":""}}}]},"contextId":2,"nornExportJournal":2,"#,
    r#""previous":"","storageVersion":14},"version":1,"world":"main"}{"commitSeq":1,"#,
    r#""definitionsVersion":2,"enqueued":[],"eventCount":0,"firstEventSeq":3,"#,
    r#""idempotencyKey":"","ledgerHead":"","logicalTime":17,"requestHash":"","scheduled":[],"#,
    r#""world":"main","written":[{"key":"","objectType":"","snapshotSha256":"","version":1},"#,
    r#"{"key":"","objectType":"norn.ActionCall","snapshotSha256":"","#,
    r#""version":1}]}{"":{"actedOn":"00000000000000000001","given":"--------------------","#,
    r#""objectId":"","objectType":"","written":{"":1}}}"#
);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PayloadLimit(usize);

impl Default for PayloadLimit {
    fn default() -> Self {
        Self(MAX_PAYLOAD_BYTES)
    }
}

impl PayloadLimit {
    #[must_use]
    pub const fn at_most(bytes: usize) -> Self {
        if bytes < MAX_PAYLOAD_BYTES {
            Self(bytes)
        } else {
            Self(MAX_PAYLOAD_BYTES)
        }
    }

    const ENTRY: Self = Self(4 * MAX_PAYLOAD_BYTES);

    pub(crate) const fn admit(self, bytes: usize) -> Result<(), CellError> {
        if bytes > self.0 {
            return Err(CellError::PayloadTooLarge { limit: self.0 });
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Search {
    Newest,
    Longest,
}

impl Search {
    const fn hash_bits(self) -> u32 {
        match self {
            Self::Newest => 12,
            Self::Longest => 14,
        }
    }

    const fn tries(self) -> usize {
        match self {
            Self::Newest => 1,
            Self::Longest => 8,
        }
    }
}

struct Seen {
    search: Search,
    newest: Vec<u32>,
    earlier: Vec<u32>,
}

impl Seen {
    fn new(search: Search, bytes: usize) -> Self {
        let earlier = match search {
            Search::Newest => 0,
            Search::Longest => bytes.min(WINDOW),
        };
        Self {
            search,
            newest: vec![u32::MAX; 1_usize.checked_shl(search.hash_bits()).unwrap_or(1)],
            earlier: vec![u32::MAX; earlier],
        }
    }

    fn add(&mut self, buf: &[u8], pos: usize) {
        let slot = hash4(buf, pos, self.search.hash_bits()).and_then(|at| self.newest.get_mut(at));
        let Some(slot) = slot else {
            return;
        };
        let before = std::mem::replace(slot, u32::try_from(pos).unwrap_or(u32::MAX));
        if let Some(earlier) = self.earlier.get_mut(pos & MAX_OFFSET) {
            *earlier = before;
        }
    }

    fn longest(&self, buf: &[u8], pos: usize) -> Option<(usize, usize)> {
        let mut next = self
            .newest
            .get(hash4(buf, pos, self.search.hash_bits())?)
            .copied();
        let mut best: Option<(usize, usize)> = None;
        for _ in 0..self.search.tries() {
            let Some(place) = next.and_then(|place| usize::try_from(place).ok()) else {
                break;
            };
            let Some(offset) = pos
                .checked_sub(place)
                .filter(|at| (1..=MAX_OFFSET).contains(at))
            else {
                break;
            };
            let length = same_bytes(buf, place, pos);
            if length >= MIN_MATCH && best.is_none_or(|(_, longest)| length > longest) {
                best = Some((offset, length));
            }
            next = self.earlier.get(place & MAX_OFFSET).copied();
        }
        best
    }
}

fn same_bytes(buf: &[u8], earlier: usize, later: usize) -> usize {
    let (earlier, later) = (buf.get(earlier..), buf.get(later..));
    let pairs = earlier.unwrap_or(&[]).iter().zip(later.unwrap_or(&[]));
    pairs
        .take_while(|(earlier, later)| earlier == later)
        .count()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PackDictionary {
    pub(crate) id: i64,
    pub(crate) bytes: Arc<[u8]>,
    pub(crate) shortest: usize,
}

static DICT_CACHE: OnceLock<Mutex<Vec<PackDictionary>>> = OnceLock::new();

fn dict_cache() -> &'static Mutex<Vec<PackDictionary>> {
    DICT_CACHE.get_or_init(|| Mutex::new(Vec::new()))
}

fn cache_get(id: i64) -> Option<Arc<[u8]>> {
    let guard = dict_cache().lock().ok()?;
    guard
        .iter()
        .find(|entry| entry.id == id)
        .map(|entry| Arc::clone(&entry.bytes))
}

fn cache_put(dict: &PackDictionary) {
    let Ok(mut guard) = dict_cache().lock() else {
        return;
    };
    if guard.iter().any(|entry| entry.id == dict.id) {
        return;
    }
    if guard.len() >= DICT_CACHE_CAP {
        guard.remove(0);
    }
    guard.push(dict.clone());
}

pub(crate) fn build_pack_dictionary(model: &Model) -> PackDictionary {
    const SYSTEM_TOKENS: &[&str] = &[
        r#"{"commitSeq":"#,
        r#","definitionsVersion":"#,
        r#","enqueued":[],"eventCount":"#,
        r#","firstEventSeq":"#,
        r#","idempotencyKey":"#,
        r#","ledgerHead":""#,
        r#","logicalTime":"#,
        r#","requestHash":""#,
        r#","scheduled":[],"world":"main","written":[{"key":""#,
        r#"","objectType":""#,
        r#"","snapshotSha256":""#,
        r#"","version":"#,
        r#"{"key":""#,
        r#"","lineage":[""#,
        r#"","modelHash":""#,
        r#"","rootType":""#,
        r#"","scope":""#,
        r#"","values":{""#,
        r#""artifactId":""#,
        r#""dependencies":[],"irVersion":"0.1","kind":""#,
        r#""lifecycle":"active","name":""#,
        r#""namespace":""#,
        r#""payload":{"#,
        r#""provenance":{"source":""#,
        r#""sourcePath":""#,
        r#""version":"1.0.0""#,
        r#""norn.cell.export/5""#,
        r#""norn.cell.store/8""#,
        r#""norn.quantity.commit/2""#,
        r#""quantity.transition""#,
        r#""norn.ActionCall""#,
        r#""changedProperties":[""#,
        r#""beforeVersion":"#,
        r#""afterVersion":"#,
        r#""op":"modified""#,
        r#""op":"created""#,
        r#""op":"deleted""#,
        r#""op":"transitioned""#,
        r#""causality":{"#,
        r#""balanceVersions":["#,
        r#""ledgerId":""#,
        r#""operation":{"#,
        r#""account":""#,
        r#""unit":""#,
        r#""layer":""#,
        r#""posted":""#,
        r#""held":""#,
        r#""amountUnscaled":""#,
        r#""unitPrecision":"#,
        r#""legId":""#,
        r#""accountId":""#,
        r#""unitId":""#,
    ];
    let mut buf = Vec::with_capacity(4096);
    for tok in SYSTEM_TOKENS {
        append_bounded(&mut buf, tok.as_bytes());
    }
    let mut names = BTreeSet::new();
    for obj in model.object_types() {
        names.insert(obj.name.as_str().to_owned());
        for prop in &obj.properties {
            names.insert(prop.id.as_str().to_owned());
        }
        for link in &obj.links {
            names.insert(link.id.as_str().to_owned());
            for prop in &link.properties {
                names.insert(prop.id.as_str().to_owned());
            }
        }
    }
    for name in names {
        append_bounded(&mut buf, b"\"");
        append_bounded(&mut buf, name.as_bytes());
        append_bounded(&mut buf, b"\":");
    }
    append_bounded(&mut buf, model.model_hash().as_bytes());
    append_bounded(&mut buf, model.ddl_hash().as_bytes());

    kept_dictionary(buf, MIN_COMPRESS_BYTES)
}

pub(crate) fn build_journal_dictionary(pack: &PackDictionary) -> PackDictionary {
    let mut buf = Vec::with_capacity(MAX_DICT_BYTES);
    append_bounded(&mut buf, JOURNAL_TEXT.as_bytes());
    append_bounded(&mut buf, &pack.bytes);
    kept_dictionary(buf, MIN_JOURNAL_BYTES)
}

fn kept_dictionary(buf: Vec<u8>, shortest: usize) -> PackDictionary {
    let dict = PackDictionary {
        id: dict_id_for_bytes(&buf),
        bytes: Arc::from(buf.into_boxed_slice()),
        shortest,
    };
    cache_put(&dict);
    dict
}

fn dict_id_for_bytes(bytes: &[u8]) -> i64 {
    let digest: [u8; 32] = Sha256::digest(bytes).into();
    let mut id_bytes = [0_u8; 8];
    id_bytes.copy_from_slice(digest.get(..8).unwrap_or(&[0; 8]));
    let raw_id = u64::from_le_bytes(id_bytes);
    let masked = (raw_id & DICT_ID_MASK).max(1);
    i64::try_from(masked).unwrap_or(1)
}

fn append_bounded(buf: &mut Vec<u8>, bytes: &[u8]) {
    let remaining = MAX_DICT_BYTES.saturating_sub(buf.len());
    if remaining == 0 {
        return;
    }
    let take = bytes.len().min(remaining);
    if let Some(slice) = bytes.get(..take) {
        buf.extend_from_slice(slice);
    }
}

pub(crate) fn persist_pack_dictionary<E: SqlEngine>(
    conn: &E,
    dict: &PackDictionary,
) -> Result<(), CellError> {
    conn.execute_ref(
        &format!("INSERT OR IGNORE INTO \"{PACK_DICT}\" (\"dict_id\", \"dict\") VALUES (?1, ?2)"),
        params_ref![dict.id, dict.bytes.as_ref()],
    )
}

fn load_pack_dictionary<E: SqlEngine>(conn: &E, dict_id: i64) -> Result<Arc<[u8]>, CellError> {
    if let Some(cached) = cache_get(dict_id) {
        return Ok(cached);
    }
    let raw: Vec<u8> = conn
        .query_optional_ref(
            &format!("SELECT \"dict\" FROM \"{PACK_DICT}\" WHERE \"dict_id\" = ?1"),
            params_ref![dict_id],
            |r| r.get(0),
        )?
        .ok_or_else(|| {
            CellError::Encoding(format!("missing pack compression dictionary {dict_id}"))
        })?;
    if raw.len() > MAX_DICT_BYTES {
        return Err(CellError::OutOfRange("pack compression dictionary bytes"));
    }
    let dict = PackDictionary {
        id: dict_id,
        bytes: Arc::from(raw.into_boxed_slice()),
        shortest: MIN_COMPRESS_BYTES,
    };
    cache_put(&dict);
    Ok(dict.bytes)
}

pub(crate) fn encode_payload(
    canonical_utf8: &str,
    dict: Option<&PackDictionary>,
    limit: PayloadLimit,
) -> Result<SqlValue, CellError> {
    encode_searched(canonical_utf8, dict, limit, Search::Newest)
}

fn encode_searched(
    canonical_utf8: &str,
    dict: Option<&PackDictionary>,
    limit: PayloadLimit,
    search: Search,
) -> Result<SqlValue, CellError> {
    let input = canonical_utf8.as_bytes();
    limit.admit(input.len())?;
    if input.len() < dict.map_or(MIN_COMPRESS_BYTES, |d| d.shortest) {
        return Ok(SqlValue::Text(canonical_utf8.to_owned()));
    }
    let compressed = match dict {
        Some(d) => compress_with_dict(input, d, search),
        None => compress_plain(input, search),
    };
    Ok(
        if compressed.len().saturating_add(MIN_SAVINGS_BYTES) <= input.len() {
            SqlValue::Blob(compressed)
        } else {
            SqlValue::Text(canonical_utf8.to_owned())
        },
    )
}

pub(crate) fn encode_payload_with_conn<E: SqlEngine>(
    conn: &E,
    canonical_utf8: &str,
    dict: Option<&PackDictionary>,
) -> Result<SqlValue, CellError> {
    let value = encode_payload(canonical_utf8, dict, conn.payload_limit())?;
    with_dictionary(conn, value, dict)
}

pub(crate) fn encode_wrapped<E: SqlEngine>(
    conn: &E,
    text: &str,
    dict: Option<&PackDictionary>,
) -> Result<SqlValue, CellError> {
    let value = encode_payload(text, dict, PayloadLimit::ENTRY)?;
    with_dictionary(conn, value, dict)
}

pub(crate) fn stored_bytes(
    text: &str,
    dict: &PackDictionary,
    limit: PayloadLimit,
) -> Result<usize, CellError> {
    Ok(match encode_payload(text, Some(dict), limit)? {
        SqlValue::Text(text) => text.len(),
        SqlValue::Blob(bytes) => bytes.len(),
        SqlValue::Null | SqlValue::Integer(_) | SqlValue::Real(_) => 0,
    })
}

pub(crate) fn encode_entry<E: SqlEngine>(
    conn: &E,
    text: &str,
    dict: Option<&PackDictionary>,
) -> Result<SqlValue, CellError> {
    let search = if text.len() > MAX_SEARCHED_BYTES {
        Search::Newest
    } else {
        Search::Longest
    };
    let value = encode_searched(text, dict, PayloadLimit::ENTRY, search)?;
    with_dictionary(conn, value, dict)
}

fn with_dictionary<E: SqlEngine>(
    conn: &E,
    value: SqlValue,
    dict: Option<&PackDictionary>,
) -> Result<SqlValue, CellError> {
    if let (SqlValue::Blob(bytes), Some(d)) = (&value, dict)
        && bytes.get(..4) == Some(MAGIC_DICT.as_slice())
    {
        persist_pack_dictionary(conn, d)?;
    }
    Ok(value)
}

pub(crate) fn decode_payload<E: SqlEngine>(
    conn: &E,
    value: &SqlValue,
) -> Result<String, CellError> {
    decode_within(conn, value, PayloadLimit::default())
}

#[derive(Debug, Default)]
pub(crate) struct KnownText(std::sync::OnceLock<Box<[u8]>>);

impl KnownText {
    pub(crate) fn decode<E: SqlEngine>(
        &self,
        conn: &E,
        value: &SqlValue,
        text: &str,
    ) -> Result<String, CellError> {
        let SqlValue::Blob(bytes) = value else {
            return decode_payload(conn, value);
        };
        if self.0.get().is_some_and(|known| **known == **bytes) {
            return Ok(text.to_owned());
        }
        let found = decode_payload(conn, value)?;
        if found == text && bytes.starts_with(MAGIC_PLAIN) {
            self.0.get_or_init(|| bytes.clone().into_boxed_slice());
        }
        Ok(found)
    }
}

pub(crate) fn decode_entry<E: SqlEngine>(conn: &E, value: &SqlValue) -> Result<String, CellError> {
    decode_within(conn, value, PayloadLimit::ENTRY)
}

fn decode_within<E: SqlEngine>(
    conn: &E,
    value: &SqlValue,
    limit: PayloadLimit,
) -> Result<String, CellError> {
    match value {
        SqlValue::Text(s) => Ok(s.clone()),
        SqlValue::Blob(bytes) => decode_blob(bytes, limit, |id| load_pack_dictionary(conn, id)),
        SqlValue::Null | SqlValue::Integer(_) | SqlValue::Real(_) => Err(CellError::Encoding(
            "expected text or compressed blob payload".to_owned(),
        )),
    }
}

pub(crate) fn decode_blob(
    bytes: &[u8],
    limit: PayloadLimit,
    mut lookup_dict: impl FnMut(i64) -> Result<Arc<[u8]>, CellError>,
) -> Result<String, CellError> {
    let magic = bytes
        .get(..4)
        .ok_or_else(|| CellError::Encoding("truncated compressed payload".to_owned()))?;
    let (raw_len, dict_bytes, stream): (usize, Option<Arc<[u8]>>, &[u8]) = if magic == MAGIC_PLAIN {
        let len_slice = bytes
            .get(4..8)
            .ok_or_else(|| CellError::Encoding("truncated compressed header".to_owned()))?;
        let mut len_arr = [0_u8; 4];
        len_arr.copy_from_slice(len_slice);
        let raw_len = usize::try_from(u32::from_le_bytes(len_arr))
            .map_err(|_err| CellError::OutOfRange("decompressed length"))?;
        let stream = bytes
            .get(8..)
            .ok_or_else(|| CellError::Encoding("truncated compressed stream".to_owned()))?;
        (raw_len, None, stream)
    } else if magic == MAGIC_DICT {
        let len_slice = bytes
            .get(4..8)
            .ok_or_else(|| CellError::Encoding("truncated compressed header".to_owned()))?;
        let id_slice = bytes
            .get(8..16)
            .ok_or_else(|| CellError::Encoding("truncated compressed dict id".to_owned()))?;
        let mut len_arr = [0_u8; 4];
        len_arr.copy_from_slice(len_slice);
        let mut id_arr = [0_u8; 8];
        id_arr.copy_from_slice(id_slice);
        let raw_len = usize::try_from(u32::from_le_bytes(len_arr))
            .map_err(|_err| CellError::OutOfRange("decompressed length"))?;
        let dict_id = i64::from_le_bytes(id_arr);
        let dict = lookup_dict(dict_id)?;
        let stream = bytes
            .get(16..)
            .ok_or_else(|| CellError::Encoding("truncated compressed stream".to_owned()))?;
        (raw_len, Some(dict), stream)
    } else {
        return Err(CellError::Encoding(
            "unrecognized compressed payload magic".to_owned(),
        ));
    };
    if raw_len > limit.0 {
        return Err(CellError::OutOfRange("decompressed payload bytes"));
    }
    let decoded = decompress_lz77(stream, raw_len, dict_bytes.as_deref().unwrap_or(&[]), limit)?;
    String::from_utf8(decoded).map_err(|e| CellError::Encoding(e.to_string()))
}

#[inline]
fn hash4(buf: &[u8], pos: usize, bits: u32) -> Option<usize> {
    let slice = buf.get(pos..pos.saturating_add(4))?;
    let mut arr = [0_u8; 4];
    arr.copy_from_slice(slice);
    let v = u32::from_le_bytes(arr);
    let hash = v
        .wrapping_mul(2_654_435_761_u32)
        .checked_shr(32_u32.saturating_sub(bits))?;
    usize::try_from(hash).ok()
}

fn push_ext_len(out: &mut Vec<u8>, mut extra: usize) {
    while extra >= 255 {
        out.push(255);
        extra = extra.saturating_sub(255);
    }
    out.push(u8::try_from(extra).unwrap_or(254));
}

fn compress_plain(input: &[u8], search: Search) -> Vec<u8> {
    let raw_len = u32::try_from(input.len()).unwrap_or(u32::MAX);
    let mut out = Vec::with_capacity(input.len().min(4096).saturating_add(16));
    out.extend_from_slice(MAGIC_PLAIN);
    out.extend_from_slice(&raw_len.to_le_bytes());
    compress_lz77_into(input, &[], search, &mut out);
    out
}

fn compress_with_dict(input: &[u8], dict: &PackDictionary, search: Search) -> Vec<u8> {
    let raw_len = u32::try_from(input.len()).unwrap_or(u32::MAX);
    let mut out = Vec::with_capacity(input.len().min(4096).saturating_add(24));
    out.extend_from_slice(MAGIC_DICT);
    out.extend_from_slice(&raw_len.to_le_bytes());
    out.extend_from_slice(&dict.id.to_le_bytes());
    compress_lz77_into(input, &dict.bytes, search, &mut out);
    out
}

fn compress_lz77_into(input: &[u8], dict: &[u8], search: Search, out: &mut Vec<u8>) {
    if input.is_empty() {
        return;
    }
    let dict_len = dict.len().min(MAX_DICT_BYTES);
    let dict_slice = dict.get(..dict_len).unwrap_or(&[]);
    let mut combined = Vec::with_capacity(dict_len.saturating_add(input.len()));
    combined.extend_from_slice(dict_slice);
    combined.extend_from_slice(input);

    let total_len = combined.len();
    let match_limit = total_len.saturating_sub(MIN_MATCH);
    let mut seen = Seen::new(search, total_len);
    for pos in 0..dict_len.saturating_sub(MIN_MATCH - 1) {
        seen.add(&combined, pos);
    }

    let mut anchor = dict_len;
    let mut pos = dict_len;

    while pos <= match_limit {
        let matched = seen.longest(&combined, pos);
        seen.add(&combined, pos);

        if let Some((offset, mlen)) = matched {
            let lit_len = pos.saturating_sub(anchor);
            let enc_mlen = mlen.saturating_sub(MIN_MATCH);
            let lit_nib = u8::try_from(lit_len.min(15)).unwrap_or(15);
            let match_nib = u8::try_from(enc_mlen.min(15)).unwrap_or(15);
            out.push((lit_nib << 4) | match_nib);
            if lit_len >= 15 {
                push_ext_len(out, lit_len.saturating_sub(15));
            }
            if let Some(lits) = combined.get(anchor..pos) {
                out.extend_from_slice(lits);
            }
            let off16 = u16::try_from(offset).unwrap_or(u16::MAX);
            out.extend_from_slice(&off16.to_le_bytes());
            if enc_mlen >= 15 {
                push_ext_len(out, enc_mlen.saturating_sub(15));
            }
            let end = pos.saturating_add(mlen);
            if search == Search::Longest {
                for inside in pos.saturating_add(1)..end {
                    seen.add(&combined, inside);
                }
            }
            pos = end;
            anchor = end;
        } else {
            pos = pos.saturating_add(1);
        }
    }

    let tail_len = total_len.saturating_sub(anchor);
    let lit_nib = u8::try_from(tail_len.min(15)).unwrap_or(15);
    out.push(lit_nib << 4);
    if tail_len >= 15 {
        push_ext_len(out, tail_len.saturating_sub(15));
    }
    if let Some(tail) = combined.get(anchor..total_len) {
        out.extend_from_slice(tail);
    }
}

fn read_ext_len(
    stream: &[u8],
    cursor: &mut usize,
    base: usize,
    limit: PayloadLimit,
) -> Result<usize, CellError> {
    let mut len = base;
    loop {
        let byte = *stream
            .get(*cursor)
            .ok_or_else(|| CellError::Encoding("truncated compressed length".to_owned()))?;
        *cursor = cursor.saturating_add(1);
        len = len
            .checked_add(usize::from(byte))
            .ok_or(CellError::OutOfRange("compressed length"))?;
        if len > limit.0 {
            return Err(CellError::OutOfRange("decompressed payload bytes"));
        }
        if byte != 255 {
            return Ok(len);
        }
    }
}

fn decompress_lz77(
    stream: &[u8],
    expected_len: usize,
    dict: &[u8],
    limit: PayloadLimit,
) -> Result<Vec<u8>, CellError> {
    if expected_len == 0 {
        return if stream.is_empty() {
            Ok(Vec::new())
        } else {
            Err(CellError::Encoding(
                "non-empty stream for empty payload".to_owned(),
            ))
        };
    }
    let mut out = Vec::with_capacity(expected_len);
    let mut cursor = 0_usize;
    let dict_len = dict.len();

    while cursor < stream.len() {
        let token = *stream
            .get(cursor)
            .ok_or_else(|| CellError::Encoding("truncated token".to_owned()))?;
        cursor = cursor.saturating_add(1);
        let mut lit_len = usize::from(token >> 4);
        if lit_len == 15 {
            lit_len = read_ext_len(stream, &mut cursor, lit_len, limit)?;
        }
        let lit_end = cursor
            .checked_add(lit_len)
            .ok_or(CellError::OutOfRange("literal slice"))?;
        let lits = stream
            .get(cursor..lit_end)
            .ok_or_else(|| CellError::Encoding("truncated literals".to_owned()))?;
        if out.len().saturating_add(lits.len()) > expected_len {
            return Err(CellError::Encoding(
                "decompressed payload exceeds declared length".to_owned(),
            ));
        }
        out.extend_from_slice(lits);
        cursor = lit_end;

        if cursor >= stream.len() {
            break;
        }
        let off_slice = stream
            .get(cursor..cursor.saturating_add(2))
            .ok_or_else(|| CellError::Encoding("truncated match offset".to_owned()))?;
        cursor = cursor.saturating_add(2);
        let mut off_arr = [0_u8; 2];
        off_arr.copy_from_slice(off_slice);
        let offset = usize::from(u16::from_le_bytes(off_arr));
        if offset == 0 {
            return Err(CellError::Encoding("zero match offset".to_owned()));
        }
        let mut match_len = usize::from(token & 0x0F);
        if match_len == 15 {
            match_len = read_ext_len(stream, &mut cursor, match_len, limit)?;
        }
        let total_match = match_len
            .checked_add(MIN_MATCH)
            .ok_or(CellError::OutOfRange("match length"))?;
        if out.len().saturating_add(total_match) > expected_len {
            return Err(CellError::Encoding(
                "decompressed match exceeds declared length".to_owned(),
            ));
        }
        let logical_pos = dict_len.saturating_add(out.len());
        let src_start = logical_pos
            .checked_sub(offset)
            .ok_or_else(|| CellError::Encoding("match offset out of window".to_owned()))?;
        for step in 0..total_match {
            let src = src_start.saturating_add(step);
            let byte = if src < dict_len {
                *dict
                    .get(src)
                    .ok_or_else(|| CellError::Encoding("dict offset out of bounds".to_owned()))?
            } else {
                let out_idx = src.saturating_sub(dict_len);
                *out.get(out_idx)
                    .ok_or_else(|| CellError::Encoding("output offset out of bounds".to_owned()))?
            };
            out.push(byte);
        }
    }

    if out.len() != expected_len {
        return Err(CellError::Encoding(
            "decompressed length mismatch".to_owned(),
        ));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hegel_support::{TestCase, assert_hegel, draw};

    fn drawn_text(tc: &TestCase, bytes: usize) -> String {
        let repeats = draw(tc, 1..=64_usize);
        let mut state = draw(tc, 1..=u64::from(u32::MAX));
        (0..bytes)
            .map(|at| {
                if at.checked_rem(repeats) == Some(0) {
                    state = state
                        .wrapping_mul(6_364_136_223_846_793_005)
                        .wrapping_add(1);
                }
                char::from(b'!'.saturating_add(u8::try_from(state >> 58).unwrap_or(0)))
            })
            .collect()
    }

    fn reads_back(value: &SqlValue, limit: PayloadLimit, dict: &PackDictionary) -> Option<String> {
        match value {
            SqlValue::Text(text) => Some(text.clone()),
            SqlValue::Blob(bytes) => {
                decode_blob(bytes, limit, |_| Ok(Arc::clone(&dict.bytes))).ok()
            }
            SqlValue::Null | SqlValue::Integer(_) | SqlValue::Real(_) => None,
        }
    }

    #[test]
    fn a_text_is_saved_exactly_when_it_can_be_read_back() {
        assert_hegel(128, |tc| {
            let limit_bytes = if draw(&tc, 0..8_u8) == 0 {
                draw(&tc, MAX_OFFSET..150_000_usize)
            } else {
                draw(&tc, 0..6_000_usize)
            };
            let limit = PayloadLimit::at_most(limit_bytes);
            let length = match draw(&tc, 0..4_u8) {
                0 => limit_bytes,
                1 => limit_bytes.saturating_add(1),
                2 => limit_bytes.saturating_sub(1),
                _ => draw(&tc, 0..12_000_usize),
            };
            let text = drawn_text(&tc, length);
            let dict = PackDictionary {
                id: 42,
                bytes: Arc::from(drawn_text(&tc, draw(&tc, 0..600_usize)).into_bytes()),
                shortest: draw(&tc, 0..600_usize),
            };
            let chosen = (draw(&tc, 0..2_u8) == 0).then_some(&dict);
            let search = if draw(&tc, 0..2_u8) == 0 {
                Search::Newest
            } else {
                Search::Longest
            };
            match encode_searched(&text, chosen, limit, search) {
                Ok(saved) => {
                    assert!(length <= limit_bytes);
                    assert_eq!(reads_back(&saved, limit, &dict), Some(text));
                }
                Err(refused) => {
                    assert!(length > limit_bytes);
                    assert_eq!(refused.payload_limit(), Some(limit_bytes));
                    let larger = compress_plain(text.as_bytes(), search);
                    assert!(decode_blob(&larger, limit, |_| Ok(Arc::clone(&dict.bytes))).is_err());
                    assert_eq!(
                        reads_back(&SqlValue::Text(text.clone()), limit, &dict),
                        Some(text)
                    );
                }
            }
        });
    }

    #[test]
    fn compression_round_trips_plain_dict_legacy_and_refuses_corrupt() {
        let dict_bytes: Arc<[u8]> = Arc::from(
            br#"{"commitSeq":1,"world":"main","objectType":"Order","snapshotSha256":""#.as_slice(),
        );
        let dict = PackDictionary {
            id: 42,
            bytes: Arc::clone(&dict_bytes),
            shortest: MIN_COMPRESS_BYTES,
        };
        let cases: &[String] = &[
            String::new(),
            r#"{"small":true}"#.to_owned(),
            r#"{"commitSeq":1,"world":"main","objectType":"Order","snapshotSha256":"abcdef"}"#
                .repeat(24),
            (0..200)
                .map(|i| {
                    format!(r#"{{"commitSeq":{i},"world":"main","objectType":"Order","v":"x"}}"#)
                })
                .collect::<Vec<_>>()
                .join(","),
        ];
        for sample in cases {
            let plain_blob = compress_plain(sample.as_bytes(), Search::Newest);
            let plain_back = decode_blob(&plain_blob, PayloadLimit::default(), |_| {
                Err(CellError::Encoding("unexpected dict lookup".to_owned()))
            });
            assert_eq!(plain_back.ok().as_deref(), Some(sample.as_str()));

            let dict_blob = compress_with_dict(sample.as_bytes(), &dict, Search::Newest);
            let dict_back = decode_blob(&dict_blob, PayloadLimit::default(), |id| {
                if id == dict.id {
                    Ok(Arc::clone(&dict.bytes))
                } else {
                    Err(CellError::Encoding("wrong dict".to_owned()))
                }
            });
            assert_eq!(dict_back.ok().as_deref(), Some(sample.as_str()));

            let encoded = encode_payload(sample, Some(&dict), PayloadLimit::default());
            if sample.len() < MIN_COMPRESS_BYTES {
                assert!(matches!(encoded, Ok(SqlValue::Text(_))));
            } else {
                assert!(matches!(encoded, Ok(SqlValue::Blob(ref b)) if b.len() < sample.len()));
            }
        }
        let id_a = dict_id_for_bytes(b"pack-schema-alpha");
        let id_b = dict_id_for_bytes(b"pack-schema-beta");
        let id_c = dict_id_for_bytes(b"pack-schema-gamma");
        assert_ne!(id_a, id_b);
        assert_ne!(id_b, id_c);
        assert_ne!(id_a, id_c);
        assert!(id_a > 1 && id_a <= crate::engine::MAX_SAFE_INTEGER);
        assert!(id_b > 1 && id_b <= crate::engine::MAX_SAFE_INTEGER);
        assert!(
            decode_blob(b"BAD!", PayloadLimit::default(), |_| Ok(Arc::clone(
                &dict_bytes
            )))
            .is_err()
        );
        let mut bomb = Vec::from(MAGIC_PLAIN.as_slice());
        bomb.extend_from_slice(&u32::MAX.to_le_bytes());
        assert!(
            decode_blob(&bomb, PayloadLimit::default(), |_| Ok(Arc::clone(
                &dict_bytes
            )))
            .is_err()
        );
    }
}
