use std::collections::{BTreeMap, BTreeSet};

use norn_ir::RuntimeValue as Value;
use serde::{Deserialize, Serialize};
use transparency_sha2::{Digest as _, Sha256};

use crate::action_sight::Sight;
use crate::codec::{canonical_json, hash_json};
use crate::compression::{PackDictionary, decode_entry, encode_entry};
use crate::engine::{
    MAX_SAFE_INTEGER, SqlEngine, SqlRow, SqlValue, SqlValueRef, ToSqlValueRef as _, params_ref,
};
use crate::error::CellError;
use crate::read::{LedgerEntry, entry_hash_with_pin, to_i64, to_u64};
use crate::store::{Receipt, ReceiptBody};
use crate::system::{GENESIS_HASH, LEDGER};

pub(crate) const LOG: &str = "_norn_commit_log";
pub(crate) const KEYS: &str = "_norn_receipt_key";
pub(crate) const QUANTITIES: &str = "_norn_receipt_quantity";

pub(crate) const DDL: [&str; 3] = [
    r#"CREATE TABLE IF NOT EXISTS "_norn_commit_log" ("commit_seq" INTEGER NOT NULL PRIMARY KEY, "head" BLOB NOT NULL, "hashes" BLOB NOT NULL, "body" TEXT NOT NULL)"#,
    r#"CREATE TABLE IF NOT EXISTS "_norn_receipt_key" ("world" TEXT NOT NULL, "idempotency_key" TEXT NOT NULL, "commit_seq" INTEGER NOT NULL, PRIMARY KEY ("world", "idempotency_key")) WITHOUT ROWID"#,
    r#"CREATE TABLE IF NOT EXISTS "_norn_receipt_quantity" ("commit_seq" INTEGER NOT NULL PRIMARY KEY, "first_event_seq" INTEGER NOT NULL)"#,
];

const FORMAT: u8 = 1;
const COLUMNS: &str = r#""commit_seq", "head", "hashes", "body""#;
const WITH_PREVIOUS: &str = r#""commit_seq", "head", "hashes", "body", (SELECT "before"."head" FROM "_norn_commit_log" AS "before" WHERE "before"."commit_seq" = "_norn_commit_log"."commit_seq" - 1)"#;
const PART_END: char = '\n';
const HASH_HERE: char = '\u{1}';
const HASH_DIGITS: usize = 64;
pub(crate) const MOST_WRITES: usize = 64;
pub(crate) const MOST_TEXT_BYTES: usize = 64 * 1_024;
const BYTES_AHEAD: u32 = 4 * 1_024 * 1_024;
const BYTES_A_ROW: u32 = 512;
pub(crate) const COMMITS_AHEAD: u32 = 32;

#[cfg(test)]
#[path = "../tests/kept_entries.rs"]
pub(crate) mod kept_entries;

type Hash = [u8; 32];

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Head {
    pub(crate) charge: u32,
    pub(crate) export: String,
    pub(crate) receipt: String,
    request: String,
    pub(crate) ledger: String,
    text: Hash,
}

struct Opened {
    commit_seq: u64,
    head: Head,
    previous: Option<Head>,
    text: String,
}

pub(crate) struct Entry {
    pub(crate) commit_seq: u64,
    pub(crate) head: Head,
    previous: Option<Head>,
    pub(crate) receipt: Receipt,
    text: String,
}

pub(crate) struct NewEntry<'a> {
    pub(crate) export_hash: &'a str,
    pub(crate) journal: String,
    pub(crate) receipt: &'a Receipt,
    pub(crate) charge: u32,
    pub(crate) entries: &'a [LedgerEntry],
    pub(crate) sight: &'a Sight,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
enum SavedHashes {
    From(i64),
    Here(Vec<String>),
}

#[derive(Clone, Copy)]
enum Part {
    Journal,
    Receipt,
    SavedHashes,
    Events,
    Sight,
}

fn corrupt(commit_seq: u64, reason: &str) -> CellError {
    CellError::LedgerCorrupt {
        seq: commit_seq,
        reason: reason.to_owned(),
    }
}

pub(crate) fn stored_rows(
    engine: &impl SqlEngine,
    sql: &str,
    params: &[SqlValueRef<'_>],
) -> Result<Vec<(u64, SqlRow)>, CellError> {
    engine
        .query_ref(sql, params)?
        .into_iter()
        .map(|values| {
            let row = SqlRow(values);
            let number = match row.get_ref(0)? {
                SqlValue::Integer(number) => {
                    crate::history_selection::decode_high_water(Some(*number), MAX_SAFE_INTEGER)
                }
                SqlValue::Null | SqlValue::Real(_) | SqlValue::Text(_) | SqlValue::Blob(_) => None,
            };
            let number = number.ok_or_else(|| corrupt(0, "a stored number is not a number"))?;
            Ok((number, row))
        })
        .collect()
}

fn store_row(
    engine: &impl SqlEngine,
    sql: &str,
    number: u64,
    rest: &[SqlValueRef<'_>],
) -> Result<(), CellError> {
    let stored = to_i64(number, "stored number")?;
    if crate::history_selection::decode_high_water(Some(stored), MAX_SAFE_INTEGER) != Some(number) {
        return Err(CellError::OutOfRange("stored number"));
    }
    let mut values = vec![SqlValueRef::Integer(stored)];
    values.extend(rest);
    engine.execute_ref(sql, &values)
}

pub(crate) fn hash_bytes(text: &str) -> Option<Hash> {
    if text.bytes().any(|byte| byte.is_ascii_uppercase()) {
        return None;
    }
    let mut hash = [0_u8; 32];
    hex::decode_to_slice(text, &mut hash).ok().map(|()| hash)
}

fn taken<const N: usize>(bytes: &mut &[u8]) -> Option<[u8; N]> {
    let (first, rest) = bytes.split_first_chunk::<N>()?;
    *bytes = rest;
    Some(*first)
}

impl Head {
    fn fields(&self) -> Option<Vec<u8>> {
        let mut bytes = vec![FORMAT];
        bytes.extend(self.charge.to_le_bytes());
        for hash in [&self.export, &self.receipt, &self.request, &self.ledger] {
            bytes.extend(hash_bytes(hash)?);
        }
        bytes.extend(self.text);
        Some(bytes)
    }

    fn check(commit_seq: u64, fields: &[u8]) -> [u8; 8] {
        let mut digest = Sha256::new();
        digest.update(commit_seq.to_le_bytes());
        digest.update(fields);
        let digest: Hash = digest.finalize().into();
        digest.first_chunk().copied().unwrap_or_default()
    }

    fn encoded(&self, commit_seq: u64) -> Result<Vec<u8>, CellError> {
        let mut bytes = self
            .fields()
            .ok_or_else(|| corrupt(commit_seq, "a hash of the commit is not a SHA-256 hash"))?;
        let check = Self::check(commit_seq, &bytes);
        bytes.extend(check);
        Ok(bytes)
    }

    fn stored(commit_seq: u64, value: &SqlValue) -> Result<Self, CellError> {
        let SqlValue::Blob(bytes) = value else {
            return Err(corrupt(commit_seq, "the commit's head does not verify"));
        };
        Self::decoded(commit_seq, bytes)
    }

    fn decoded(commit_seq: u64, bytes: &[u8]) -> Result<Self, CellError> {
        let damaged = || corrupt(commit_seq, "the commit's head does not verify");
        let (fields, check) = bytes.split_last_chunk::<8>().ok_or_else(damaged)?;
        if Self::check(commit_seq, fields) != *check {
            return Err(damaged());
        }
        let mut rest = fields;
        if taken::<1>(&mut rest) != Some([FORMAT]) {
            return Err(corrupt(commit_seq, "the commit is in an unknown format"));
        }
        let charge = taken(&mut rest).map(u32::from_le_bytes);
        let mut next = || taken::<32>(&mut rest).ok_or_else(damaged);
        let [export, receipt, request, ledger] =
            [next()?, next()?, next()?, next()?].map(hex::encode);
        let text = next()?;
        if !rest.is_empty() {
            return Err(damaged());
        }
        Ok(Self {
            charge: charge.ok_or_else(damaged)?,
            export,
            receipt,
            request,
            ledger,
            text,
        })
    }
}

fn next_hash(text: &str) -> Option<(&str, Hash, &str)> {
    let mut digits = 0_usize;
    for (at, byte) in text.bytes().enumerate() {
        digits = if matches!(byte, b'0'..=b'9' | b'a'..=b'f') {
            digits.saturating_add(1)
        } else {
            0
        };
        if digits == HASH_DIGITS {
            let (found, after) = text.split_at_checked(at.saturating_add(1))?;
            let (before, hash) = found.split_at_checked(found.len().saturating_sub(HASH_DIGITS))?;
            return Some((before, hash_bytes(hash)?, after));
        }
    }
    None
}

fn without_hashes(text: &str) -> (String, Vec<u8>) {
    let (mut kept, mut hashes) = (String::with_capacity(text.len()), Vec::new());
    let mut rest = text;
    while let Some((before, hash, after)) = next_hash(rest) {
        kept.push_str(before);
        kept.push(HASH_HERE);
        hashes.extend(hash);
        rest = after;
    }
    kept.push_str(rest);
    let different: BTreeSet<&[u8]> = hashes.chunks(32).collect();
    if different.len().saturating_mul(2) < hashes.chunks(32).len() {
        return (text.to_owned(), Vec::new());
    }
    (kept, hashes)
}

fn with_hashes(kept: &str, mut hashes: &[u8]) -> Option<String> {
    let mut text = String::with_capacity(kept.len().saturating_add(hashes.len().saturating_mul(2)));
    let mut pieces = kept.split(HASH_HERE);
    text.push_str(pieces.next()?);
    for piece in pieces {
        text.push_str(&hex::encode(taken::<32>(&mut hashes)?));
        text.push_str(piece);
    }
    hashes.is_empty().then_some(text)
}

fn part(text: &str, part: Part) -> &str {
    let at = match part {
        Part::Journal => 0,
        Part::Receipt => 1,
        Part::SavedHashes => 2,
        Part::Events => 3,
        Part::Sight => 4,
    };
    text.split(PART_END).nth(at).unwrap_or_default()
}

fn without_known_hashes(body: &ReceiptBody) -> ReceiptBody {
    let mut kept = body.clone();
    kept.request_hash.clear();
    kept.ledger_head.clear();
    for row in &mut kept.written {
        row.snapshot_sha256 = match row.snapshot_sha256 {
            Some(_) => None,
            None => Some(String::new()),
        };
    }
    kept
}

fn saved_hashes(engine: &impl SqlEngine, body: &ReceiptBody) -> Result<SavedHashes, CellError> {
    let hashes: Vec<String> = body
        .written
        .iter()
        .filter_map(|row| row.snapshot_sha256.clone())
        .collect();
    if hashes.is_empty() {
        return Ok(SavedHashes::Here(hashes));
    }
    let count = row_count(&hashes)?;
    let first = crate::saved_versions::newest_row(engine)?
        .saturating_sub(count)
        .saturating_add(1);
    let held = held_hashes(
        engine,
        &[(first, count, to_i64(body.commit_seq, "commit_seq")?)],
    )?;
    let found = hashes_from(first, count, &held);
    Ok(if found.as_ref() == Some(&hashes) {
        SavedHashes::From(first)
    } else {
        SavedHashes::Here(hashes)
    })
}

fn row_count<T>(rows: &[T]) -> Result<i64, CellError> {
    i64::try_from(rows.len()).map_err(|_err| CellError::OutOfRange("written rows"))
}

fn hashes_from(first: i64, count: i64, held: &BTreeMap<i64, String>) -> Option<Vec<String>> {
    (first..first.saturating_add(count))
        .map(|row| held.get(&row).cloned())
        .collect()
}

fn held_hashes(
    engine: &impl SqlEngine,
    ranges: &[(i64, i64, i64)],
) -> Result<BTreeMap<i64, String>, CellError> {
    if ranges.iter().all(|(_, count, _)| *count == 0) {
        return Ok(BTreeMap::new());
    }
    let asked = canonical_json(ranges)?;
    stored_rows(
        engine,
        &crate::saved_versions::hashes_of_rows(),
        params_ref![asked],
    )?
    .into_iter()
    .filter_map(|(row, values)| Some((row, values.get(1).ok()?)))
    .map(|(row, hash)| Ok((to_i64(row, "saved row")?, hash)))
    .collect()
}

pub(crate) fn append(
    engine: &impl SqlEngine,
    new: NewEntry<'_>,
    dictionary: Option<&PackDictionary>,
) -> Result<(), CellError> {
    let body = &new.receipt.body;
    let commit_seq = body.commit_seq;
    let limit = engine.payload_limit();
    let receipt = canonical_json(&without_known_hashes(body))?;
    let events = new
        .entries
        .iter()
        .map(|entry| canonical_json(&entry.event))
        .collect::<Result<Vec<_>, _>>()?;
    let sight = canonical_json(new.sight)?;
    for text in [&new.journal, &receipt, &sight].into_iter().chain(&events) {
        limit.admit(text.len())?;
    }
    let events = format!("[{}]", events.join(","));
    let bytes = [&new.journal, &receipt, &events, &sight]
        .iter()
        .fold(0_usize, |sum, text| sum.saturating_add(text.len()));
    let hashes = if body.written.len() > MOST_WRITES || bytes > MOST_TEXT_BYTES {
        let hashes = body.written.iter();
        SavedHashes::Here(
            hashes
                .filter_map(|row| row.snapshot_sha256.clone())
                .collect(),
        )
    } else {
        saved_hashes(engine, body)?
    };
    let parts = [
        new.journal,
        receipt,
        canonical_json(&hashes)?,
        events,
        sight,
    ];
    let text = parts.join("\n");
    let head = Head {
        charge: new.charge,
        export: new.export_hash.to_owned(),
        receipt: new.receipt.hash.clone(),
        request: body.request_hash.clone(),
        ledger: body.ledger_head.clone(),
        text: Sha256::digest(&text).into(),
    };
    let (kept, hashes) = without_hashes(&text);
    let stored = encode_entry(engine, &kept, dictionary)?;
    store_row(
        engine,
        &format!(r#"INSERT INTO "{LOG}" ({COLUMNS}) VALUES (?1, ?2, ?3, ?4)"#),
        commit_seq,
        params_ref![head.encoded(commit_seq)?, hashes, stored],
    )
}

pub(crate) fn index_receipt(engine: &impl SqlEngine, body: &ReceiptBody) -> Result<(), CellError> {
    if let Some(key) = &body.idempotency_key {
        store_row(
            engine,
            &format!(
                r#"INSERT INTO "{KEYS}" ("commit_seq", "world", "idempotency_key") VALUES (?1, ?2, ?3)"#
            ),
            body.commit_seq,
            params_ref![body.world, key],
        )?;
    }
    if body.quantity.is_some() {
        store_row(
            engine,
            &format!(
                r#"INSERT INTO "{QUANTITIES}" ("commit_seq", "first_event_seq") VALUES (?1, ?2)"#
            ),
            body.commit_seq,
            params_ref![to_i64(body.first_event_seq, "first_event_seq")?],
        )?;
    }
    Ok(())
}

pub(crate) fn last_read_together((range, most): (&str, &str)) -> String {
    format!(
        r#"(SELECT MAX("at") FROM (SELECT "at", "size", SUM("size") OVER (ORDER BY "at") AS "sum" FROM (SELECT "commit_seq" AS "at", octet_length("head") + octet_length("hashes") + octet_length("body") + {BYTES_A_ROW} AS "size" FROM "{LOG}" WHERE {range} ORDER BY "commit_seq" LIMIT {most})) WHERE "sum" <= {BYTES_AHEAD} OR "sum" = "size")"#
    )
}

fn opened(engine: &impl SqlEngine, (commit_seq, row): &(u64, SqlRow)) -> Result<Opened, CellError> {
    let commit_seq = *commit_seq;
    let head = Head::stored(commit_seq, row.get_ref(1)?)?;
    let kept = decode_entry(engine, row.get_ref(3)?);
    let text = match (kept, row.get_ref(2)?) {
        (Ok(kept), SqlValue::Blob(hashes)) => with_hashes(&kept, hashes),
        (Err(CellError::Encoding(_) | CellError::OutOfRange(_)) | Ok(_), _) => None,
        (Err(error), _) => return Err(error),
    };
    let text = text
        .filter(|text| Hash::from(Sha256::digest(text)) == head.text)
        .ok_or_else(|| corrupt(commit_seq, "the commit's text does not verify"))?;
    let before = commit_seq.saturating_sub(1);
    Ok(Opened {
        commit_seq,
        head,
        previous: Head::stored(before, row.get_ref(4)?).ok(),
        text,
    })
}

fn all_opened(
    engine: &impl SqlEngine,
    sql: &str,
    params: &[SqlValueRef<'_>],
) -> Result<Vec<Opened>, CellError> {
    stored_rows(engine, sql, params)?
        .iter()
        .map(|row| opened(engine, row))
        .collect()
}

fn with_receipts(engine: &impl SqlEngine, opened: Vec<Opened>) -> Result<Vec<Entry>, CellError> {
    let mut found = Vec::with_capacity(opened.len());
    let mut ranges = Vec::new();
    for entry in opened {
        let body: ReceiptBody = serde_json::from_str(part(&entry.text, Part::Receipt))?;
        let hashes: SavedHashes = serde_json::from_str(part(&entry.text, Part::SavedHashes))?;
        if let SavedHashes::From(first) = hashes {
            let derived = body
                .written
                .iter()
                .filter(|row| row.snapshot_sha256.is_none());
            let count = row_count(&derived.collect::<Vec<_>>())?;
            ranges.push((first, count, to_i64(entry.commit_seq, "commit_seq")?));
        }
        found.push((entry, body, hashes));
    }
    let held = held_hashes(engine, &ranges)?;
    found
        .into_iter()
        .map(|(entry, body, hashes)| entry.with_receipt(body, hashes, &held))
        .collect()
}

impl Opened {
    fn with_receipt(
        self,
        mut body: ReceiptBody,
        hashes: SavedHashes,
        held: &BTreeMap<i64, String>,
    ) -> Result<Entry, CellError> {
        let damaged = || corrupt(self.commit_seq, "receipt hash does not verify");
        let mut hashes: Box<dyn Iterator<Item = String>> = match hashes {
            SavedHashes::From(first) => {
                Box::new((first..).map_while(|row| held.get(&row).cloned()))
            }
            SavedHashes::Here(hashes) => Box::new(hashes.into_iter()),
        };
        for row in &mut body.written {
            row.snapshot_sha256 = match row.snapshot_sha256 {
                Some(_) => None,
                None => Some(hashes.next().ok_or_else(damaged)?),
            };
        }
        drop(hashes);
        body.request_hash.clone_from(&self.head.request);
        body.ledger_head.clone_from(&self.head.ledger);
        if body.commit_seq != self.commit_seq || hash_json(&body)? != self.head.receipt {
            return Err(damaged());
        }
        Ok(Entry {
            commit_seq: self.commit_seq,
            receipt: Receipt {
                body,
                hash: self.head.receipt.clone(),
            },
            head: self.head,
            previous: self.previous,
            text: self.text,
        })
    }
}

pub(crate) fn entries_after(
    engine: &impl SqlEngine,
    after: u64,
    most: u32,
) -> Result<Vec<Entry>, CellError> {
    let last = last_read_together((r#""commit_seq" > ?1"#, "?2"));
    let opened = all_opened(
        engine,
        &format!(
            r#"SELECT {WITH_PREVIOUS} FROM "{LOG}" WHERE "commit_seq" > ?1 AND "commit_seq" <= {last} ORDER BY "commit_seq""#
        ),
        params_ref![to_i64(after, "commit_seq")?, i64::from(most)],
    )?;
    with_receipts(engine, opened)
}

pub(crate) fn entries_at(
    engine: &impl SqlEngine,
    commits: &[i64],
) -> Result<Vec<Entry>, CellError> {
    let opened = all_opened(
        engine,
        &format!(
            r#"SELECT {WITH_PREVIOUS} FROM "{LOG}" WHERE "commit_seq" IN (SELECT value FROM json_each(?1)) ORDER BY "commit_seq""#
        ),
        params_ref![serde_json::to_string(commits)?],
    )?;
    with_receipts(engine, opened)
}

fn opened_at(engine: &impl SqlEngine, commit_seq: u64) -> Result<Option<Opened>, CellError> {
    let opened = all_opened(
        engine,
        &format!(r#"SELECT {WITH_PREVIOUS} FROM "{LOG}" WHERE "commit_seq" = ?1"#),
        params_ref![to_i64(commit_seq, "commit_seq")?],
    )?;
    Ok(opened
        .into_iter()
        .find(|entry| entry.commit_seq == commit_seq))
}

pub(crate) fn entry_at(
    engine: &impl SqlEngine,
    commit_seq: u64,
) -> Result<Option<Entry>, CellError> {
    let opened = opened_at(engine, commit_seq)?.into_iter().collect();
    Ok(with_receipts(engine, opened)?.into_iter().next())
}

pub(crate) fn newest(engine: &impl SqlEngine) -> Result<Option<Entry>, CellError> {
    let commits = newest_commit(engine)?;
    if commits == 0 {
        return Ok(None);
    }
    entry_at(engine, commits)
}

pub(crate) fn newest_commit(engine: &impl SqlEngine) -> Result<u64, CellError> {
    highest(engine, LOG, "commit_seq")
}

pub(crate) fn highest(
    engine: &impl SqlEngine,
    table: &str,
    column: &str,
) -> Result<u64, CellError> {
    let sql = format!(r#"SELECT COALESCE(MAX("{column}"), 0) FROM "{table}""#);
    one_number(engine, &sql, &[]).map(Option::unwrap_or_default)
}

fn one_number(
    engine: &impl SqlEngine,
    sql: &str,
    params: &[SqlValueRef<'_>],
) -> Result<Option<u64>, CellError> {
    let found = stored_rows(engine, sql, params)?;
    Ok(found.first().map(|(number, _)| *number))
}

pub(crate) fn head_at(engine: &impl SqlEngine, commit_seq: u64) -> Result<Option<Head>, CellError> {
    Ok(heads_after(engine, commit_seq.saturating_sub(1), 1)?
        .into_iter()
        .find_map(|(found, head)| (found == commit_seq).then_some(head)))
}

pub(crate) fn heads_after(
    engine: &impl SqlEngine,
    after: u64,
    most: u32,
) -> Result<Vec<(u64, Head)>, CellError> {
    stored_rows(
        engine,
        &format!(
            r#"SELECT "commit_seq", "head" FROM "{LOG}" WHERE "commit_seq" > ?1 ORDER BY "commit_seq" LIMIT ?2"#
        ),
        params_ref![to_i64(after, "commit_seq")?, i64::from(most)],
    )?
    .into_iter()
    .map(|(commit_seq, row)| Ok((commit_seq, Head::stored(commit_seq, row.get_ref(1)?)?)))
    .collect()
}

pub(crate) fn hashes_before(
    engine: &impl SqlEngine,
    commit_seq: u64,
) -> Result<(String, String), CellError> {
    let previous = match commit_seq.saturating_sub(1) {
        0 => None,
        before => head_at(engine, before)?,
    };
    hashes_of(commit_seq, previous.as_ref())
}

fn hashes_of(commit_seq: u64, previous: Option<&Head>) -> Result<(String, String), CellError> {
    let before = commit_seq.saturating_sub(1);
    match previous {
        Some(head) => Ok((head.export.clone(), head.ledger.clone())),
        None if before == 0 => Ok((GENESIS_HASH.to_owned(), GENESIS_HASH.to_owned())),
        None => Err(corrupt(before, "the commit's entry is missing or damaged")),
    }
}

pub(crate) fn journal_at(
    engine: &impl SqlEngine,
    commit_seq: u64,
) -> Result<Option<String>, CellError> {
    Ok(opened_at(engine, commit_seq)?.map(|entry| part(&entry.text, Part::Journal).to_owned()))
}

pub(crate) fn sight_at(
    engine: &impl SqlEngine,
    commit_seq: u64,
) -> Result<Option<Sight>, CellError> {
    opened_at(engine, commit_seq)?
        .map(|entry| Ok(serde_json::from_str(part(&entry.text, Part::Sight))?))
        .transpose()
}

pub(crate) fn commit_of_key(
    engine: &impl SqlEngine,
    world: &str,
    key: &str,
) -> Result<Option<u64>, CellError> {
    one_number(
        engine,
        &format!(
            r#"SELECT "commit_seq" FROM "{KEYS}" WHERE "world" = ?1 AND "idempotency_key" = ?2"#
        ),
        params_ref![world, key],
    )
}

impl Entry {
    pub(crate) fn journal(&self) -> &str {
        part(&self.text, Part::Journal)
    }

    pub(crate) fn saves_hashes_here(&self) -> Result<bool, CellError> {
        let hashes: SavedHashes = serde_json::from_str(part(&self.text, Part::SavedHashes))?;
        Ok(matches!(hashes, SavedHashes::Here(_)))
    }

    pub(crate) fn previous_hashes(&self) -> Result<(String, String), CellError> {
        hashes_of(self.commit_seq, self.previous.as_ref())
    }

    pub(crate) fn ledger_entries(&self) -> Result<Vec<LedgerEntry>, CellError> {
        let body = &self.receipt.body;
        let events: Vec<Value> = serde_json::from_str(part(&self.text, Part::Events))?;
        let damaged = || corrupt(self.commit_seq, "receipt head does not match the ledger");
        if u64::try_from(events.len()).ok() != Some(body.event_count) {
            return Err(damaged());
        }
        if events.is_empty() {
            return Ok(Vec::new());
        }
        let (_, mut prev) = self.previous_hashes()?;
        let mut entries = Vec::with_capacity(events.len());
        for (seq, event) in (body.first_event_seq..=MAX_SAFE_INTEGER.unsigned_abs()).zip(events) {
            let hash = entry_hash_with_pin(
                seq,
                self.commit_seq,
                &body.world,
                &event,
                &prev,
                body.fork_pin.as_ref(),
            )?;
            entries.push(LedgerEntry {
                seq,
                commit_seq: self.commit_seq,
                world: body.world.clone(),
                event,
                prev_hash: std::mem::replace(&mut prev, hash.clone()),
                hash,
                fork_pin: body.fork_pin.clone(),
            });
        }
        if prev != self.head.ledger {
            return Err(damaged());
        }
        Ok(entries)
    }
}

#[derive(Default)]
pub(crate) struct Indexed {
    keys: u64,
    quantities: u64,
}

impl Indexed {
    pub(crate) fn count(&mut self, body: &ReceiptBody) {
        self.keys = self
            .keys
            .saturating_add(u64::from(body.idempotency_key.is_some()));
        self.quantities = self
            .quantities
            .saturating_add(u64::from(body.quantity.is_some()));
    }

    pub(crate) fn check(&self, engine: &impl SqlEngine) -> Result<(), CellError> {
        for (table, expected) in [(KEYS, self.keys), (QUANTITIES, self.quantities)] {
            let held = one_number(engine, &format!(r#"SELECT COUNT(*) FROM "{table}""#), &[])?;
            if held != Some(expected) {
                return Err(corrupt(0, &format!("{table} does not match the commits")));
            }
        }
        Ok(())
    }
}

pub(crate) fn check_indexes(
    engine: &impl SqlEngine,
    commits: &[(&Entry, &[LedgerEntry])],
) -> Result<(), CellError> {
    let (Some((first, _)), Some((last, _))) = (commits.first(), commits.last()) else {
        return Ok(());
    };
    let through = last.commit_seq;
    let range = [
        SqlValueRef::Integer(to_i64(first.commit_seq, "commit_seq")?),
        SqlValueRef::Integer(to_i64(through, "commit_seq")?),
    ];
    let (mut keys, mut quantities, mut events) = (Vec::new(), Vec::new(), Vec::new());
    for (entry, entries) in commits {
        let body = &entry.receipt.body;
        let commit = to_i64(entry.commit_seq, "commit_seq")?;
        if let Some(key) = &body.idempotency_key {
            keys.push((body.world.as_str(), key.as_str(), commit));
        }
        if body.quantity.is_some() {
            let first = to_i64(body.first_event_seq, "first_event_seq")?;
            quantities.push(vec![SqlValue::Integer(commit), SqlValue::Integer(first)]);
        }
        for entry in *entries {
            events.push(ledger_row(entry)?);
        }
    }
    check_keys(engine, keys, through)?;
    let found = stored_rows(
        engine,
        &format!(
            r#"SELECT "commit_seq", "first_event_seq" FROM "{QUANTITIES}" WHERE "commit_seq" BETWEEN ?1 AND ?2 ORDER BY "commit_seq""#
        ),
        &range,
    )?;
    same_rows(&found, &quantities, through)?;
    let found = stored_rows(
        engine,
        &format!(
            r#"SELECT {LEDGER_COLUMNS} FROM "{LEDGER}" WHERE "commit_seq" BETWEEN ?1 AND ?2 ORDER BY "commit_seq", "seq""#
        ),
        &range,
    )?;
    same_rows(&found, &events, through)
}

fn check_keys(
    engine: &impl SqlEngine,
    mut keys: Vec<(&str, &str, i64)>,
    through: u64,
) -> Result<(), CellError> {
    if keys.is_empty() {
        return Ok(());
    }
    keys.sort_unstable();
    let places = vec!["(?,?)"; keys.len()].join(",");
    let asked: Vec<SqlValueRef<'_>> = keys
        .iter()
        .flat_map(|(world, key, _)| [SqlValueRef::Text(world), SqlValueRef::Text(key)])
        .collect();
    let found = stored_rows(
        engine,
        &format!(
            r#"SELECT "commit_seq", "world", "idempotency_key" FROM "{KEYS}" WHERE ("world", "idempotency_key") IN (VALUES {places}) ORDER BY "world", "idempotency_key""#
        ),
        &asked,
    )?;
    let expected: Vec<Vec<SqlValue>> = keys
        .into_iter()
        .map(|(world, key, commit)| vec![SqlValue::Integer(commit), world.into(), key.into()])
        .collect();
    same_rows(&found, &expected, through)
}

fn same_rows(
    found: &[(u64, SqlRow)],
    expected: &[Vec<SqlValue>],
    through: u64,
) -> Result<(), CellError> {
    let same = found
        .iter()
        .zip(expected)
        .take_while(|((_, found), expected)| found.0 == **expected)
        .count();
    if same == found.len() && same == expected.len() {
        return Ok(());
    }
    let commit = match expected.get(same).and_then(|row| row.first()) {
        Some(SqlValue::Integer(commit)) => to_u64(*commit, "commit_seq")?,
        Some(SqlValue::Null | SqlValue::Real(_) | SqlValue::Text(_) | SqlValue::Blob(_)) | None => {
            through
        }
    };
    Err(corrupt(commit, "a search row does not match the commit"))
}

const LEDGER_COLUMNS: &str = r#""commit_seq", "seq", "world", "event_kind", "qty_ledger", "qty_original_id", "fact_type", "fact_key""#;

fn ledger_row(entry: &LedgerEntry) -> Result<Vec<SqlValue>, CellError> {
    let index = crate::system::classify_ledger_event(&entry.event);
    let text = |text: Option<&str>| text.map_or(SqlValue::Null, SqlValue::from);
    Ok(vec![
        SqlValue::Integer(to_i64(entry.commit_seq, "commit_seq")?),
        SqlValue::Integer(to_i64(entry.seq, "seq")?),
        SqlValue::Text(entry.world.clone()),
        index.event_kind.map_or(SqlValue::Null, SqlValue::Integer),
        text(index.qty_ledger),
        text(index.qty_original_id),
        text(index.fact_type),
        text(index.fact_key),
    ])
}

pub(crate) fn index_event(engine: &impl SqlEngine, entry: &LedgerEntry) -> Result<(), CellError> {
    let row = ledger_row(entry)?;
    let rest: Vec<SqlValueRef<'_>> = row
        .iter()
        .skip(1)
        .map(|value| value.to_sql_value_ref())
        .collect();
    store_row(
        engine,
        &format!(r#"INSERT INTO "{LEDGER}" ({LEDGER_COLUMNS}) VALUES (?1,?2,?3,?4,?5,?6,?7,?8)"#),
        entry.commit_seq,
        &rest,
    )
}

pub(crate) fn check_end(engine: &impl SqlEngine, last: u64) -> Result<(), CellError> {
    let clock = one_number(
        engine,
        r#"SELECT "commit_seq" FROM "_norn_clock" WHERE "id" = 1"#,
        &[],
    )?
    .ok_or_else(|| corrupt(last, "the clock is missing"))?;
    if clock > last {
        return Err(corrupt(last, "the commit after this one is missing"));
    }
    Ok(())
}
