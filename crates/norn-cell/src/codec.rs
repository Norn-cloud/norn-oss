//! Property values ↔ SQLite values, by [`ValueEncoding`].
//!
//! Instance values are exact runtime values: decimals are exact
//! [`norn_ir::Decimal`]s, stored as their canonical text and read back as numbers
//! (an exact decimal string is also accepted on write). Integers are
//! integral numbers or exact integer strings stored with SQLite's `INTEGER`
//! affinity; values outside the SQL seam's safe-integer range bind as decimal
//! text so SQLite stores the same signed 64-bit integer. Booleans are stored
//! as `0`/`1`; `json-ext` values are stored as Norn1 canonical JSON text and
//! read back exactly. Nothing passes through `f64`.

use std::fmt::Write as _;

use norn_checker::property_codec::{self, EncodedValue, PropertyCodecError};
use norn_ir::canonical::{HashProfile, write_canonical_string};
use norn_ir::{PropertyKind, RuntimeValue as Value};
use norn_projections::{PropertyColumn, ValueEncoding};
use serde::Serialize;

use crate::engine::{MAX_SAFE_INTEGER, SqlEngine, SqlRow, SqlValue, params};
use crate::error::CellError;
use crate::model::Model;
use crate::read::LedgerEntry;
use crate::store::CommitBatch;

/// The effective contract that owns a decoded property value.
#[derive(Debug, Clone, Copy)]
pub(crate) enum ValueOwner<'a> {
    /// A property stored on an object type.
    Object { object_type: &'a str },
    /// A property stored on a link declared by an object type.
    Link { source_type: &'a str, link: &'a str },
}

/// Model contract and owner for one committed-value read.
#[derive(Debug, Clone, Copy)]
pub(crate) struct DecodeContext<'m, 'o> {
    pub(crate) model: &'m Model,
    pub(crate) owner: ValueOwner<'o>,
}

/// Canonicalize one already-decoded stored value through its effective
/// property contract. This is shared by SQL-column, overflow, and selected
/// property reads so legacy temporal spellings do not escape through a read
/// path. Invalid source strings remain intact for quality reporting.
pub(crate) fn canonicalize_stored_value(
    context: DecodeContext<'_, '_>,
    column: &PropertyColumn,
    value: &Value,
) -> Value {
    match context.owner {
        ValueOwner::Object { object_type } => {
            context
                .model
                .canonicalize_object_value(object_type, column.property.as_str(), value)
        }
        ValueOwner::Link { source_type, link } => context.model.canonicalize_link_value(
            source_type,
            link,
            column.property.as_str(),
            value,
        ),
    }
}

/// Decode one SQL column and apply the same effective-contract canonicalizer
/// used by JSON overflow values.
pub(crate) fn decode_stored_value(
    context: DecodeContext<'_, '_>,
    table: &str,
    column: &PropertyColumn,
    value: &SqlValue,
) -> Result<Value, CellError> {
    Ok(canonicalize_stored_value(
        context,
        column,
        &decode(table, column, value)?,
    ))
}

/// Encode `value` for `column` (`owner` names the type for errors).
pub(crate) fn encode(
    owner: &str,
    column: &PropertyColumn,
    value: &Value,
) -> Result<SqlValue, CellError> {
    let mismatch = |expected: &'static str| CellError::ValueType {
        owner: owner.to_owned(),
        property: column.property.as_str().to_owned(),
        expected,
    };
    match property_codec::encode(property_kind(column.encoding), value) {
        Ok(EncodedValue::Null) if !column.nullable => Err(CellError::MissingValue {
            owner: owner.to_owned(),
            property: column.property.as_str().to_owned(),
        }),
        Ok(EncodedValue::Null) => Ok(SqlValue::Null),
        Ok(EncodedValue::Integer(value)) => Ok(sql_integer(value)),
        Ok(EncodedValue::Text(value)) => Ok(SqlValue::Text(value)),
        Err(PropertyCodecError::ValueType(expected)) => Err(mismatch(expected)),
        Err(PropertyCodecError::Runtime(error)) => Err(CellError::Value(error)),
        Err(PropertyCodecError::Corrupt) => Err(mismatch("an encodable value")),
    }
}

/// Decode a stored value of `column` (`table` names it for errors).
pub(crate) fn decode(
    table: &str,
    column: &PropertyColumn,
    value: &SqlValue,
) -> Result<Value, CellError> {
    let corrupt = || CellError::CorruptValue {
        table: table.to_owned(),
        column: column.property.as_str().to_owned(),
    };
    let encoded = match value {
        SqlValue::Null => EncodedValue::Null,
        SqlValue::Integer(value) => EncodedValue::Integer(*value),
        SqlValue::Text(value) => EncodedValue::Text(value.clone()),
        SqlValue::Real(_) | SqlValue::Blob(_) => return Err(corrupt()),
    };
    property_codec::decode(property_kind(column.encoding), &encoded)
        .map_err(|_codec_error| corrupt())
}

const fn property_kind(encoding: ValueEncoding) -> PropertyKind {
    match encoding {
        ValueEncoding::Text => PropertyKind::Text,
        ValueEncoding::Decimal => PropertyKind::Decimal,
        ValueEncoding::Integer => PropertyKind::Integer,
        ValueEncoding::Boolean => PropertyKind::Boolean,
        ValueEncoding::Json => PropertyKind::JsonExt,
    }
}

/// Norn1 canonical JSON text of `value` (exact: runtime values serialize their
/// decimals as exact number tokens).
pub(crate) fn canonical_json<T: Serialize + ?Sized>(value: &T) -> Result<String, CellError> {
    let bytes = norn_ir::canonical::canonical_json_of(value)?;
    Ok(String::from_utf8(bytes)
        .unwrap_or_else(|error| String::from_utf8_lossy(error.as_bytes()).into_owned()))
}

/// Norn1 hash (lower-case hex SHA-256 with the Norn1 domain tag) of `value`.
pub(crate) fn hash_json<T: Serialize + ?Sized>(value: &T) -> Result<String, CellError> {
    let bytes = norn_ir::canonical::canonical_json_of(value)?;
    Ok(HashProfile::Norn1.hash_canonical_bytes(&bytes))
}

/// Keep every integer parameter in the host-safe range while allowing SQLite
/// INTEGER-affinity columns to retain exact native `i64` values.
fn sql_integer(value: i64) -> SqlValue {
    if (-MAX_SAFE_INTEGER..=MAX_SAFE_INTEGER).contains(&value) {
        SqlValue::Integer(value)
    } else {
        SqlValue::Text(value.to_string())
    }
}

/// Encode a 64-char lowercase hex digest as a compact 32-byte SQLite BLOB.
/// Non-digest strings (such as test fixtures) stay text verbatim.
pub(crate) fn encode_ledger_hash(hex: &str) -> SqlValue {
    match norn_ir::runtime::hex::decode::<32>(hex) {
        Some(bytes) => SqlValue::Blob(bytes.to_vec()),
        None => SqlValue::Text(hex.to_owned()),
    }
}

/// Decode a ledger hash stored as either a 32-byte BLOB or legacy/tampered TEXT.
pub(crate) fn decode_ledger_hash(row: &SqlRow, index: usize) -> Result<String, CellError> {
    match row.get_ref(index)? {
        SqlValue::Blob(bytes) if bytes.len() == 32 => Ok(norn_ir::runtime::hex::encode(bytes)),
        SqlValue::Text(text) => Ok(text.clone()),
        SqlValue::Null | SqlValue::Integer(_) | SqlValue::Real(_) | SqlValue::Blob(_) => {
            Err(CellError::Engine("invalid ledger hash column".to_owned()))
        }
    }
}

/// Whether every string and object key in `value` is already NFC-normalized,
/// so `serde_json::from_str(&canonical_json(value)?)` equals `value` directly.
pub(crate) fn value_is_nfc(value: &Value) -> bool {
    match value {
        Value::Null | Value::Bool(_) | Value::Number(_) => true,
        Value::String(text) => text.is_ascii() || norn_ir::canonical::nfc(text) == *text,
        Value::Array(items) => items.iter().all(value_is_nfc),
        Value::Object(map) => map.iter().all(|(key, item)| {
            (key.is_ascii() || norn_ir::canonical::nfc(key) == *key) && value_is_nfc(item)
        }),
    }
}

/// Pre-canonicalized commit batch artifacts reused across request hashing,
/// ledger event encoding/hashing, export record assembly, and residue encoding.
pub(crate) struct PreCanonicalBatch {
    pub(crate) events: Vec<String>,
    pub(crate) batch_without_events: String,
    pub(crate) batch: String,
    pub(crate) request_hash: String,
}

#[allow(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde skip_serializing_if passes a reference to the slice reference field"
)]
const fn slice_empty<T>(slice: &&[T]) -> bool {
    slice.is_empty()
}

/// Borrowing mirror of [`CommitBatch`] with an empty `events` array so the
/// non-event fields canonicalize once without re-encoding `events`.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CommitBatchWithoutEvents<'a> {
    world: &'a str,
    scope: &'a str,
    logical_time: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    idempotency_key: Option<&'a String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    consumes: Option<&'a crate::store::Consumption>,
    #[serde(skip_serializing_if = "Option::is_none")]
    quantity: Option<&'a crate::store::QuantityBatch<norn_ir::quantity_ledger::QuantityRequest>>,
    #[serde(skip_serializing_if = "crate::store::QuantityIntentPin::is_none")]
    quantity_intent: &'a crate::store::QuantityIntentPin,
    writes: &'a [crate::store::FactWriteRow],
    #[serde(skip_serializing_if = "slice_empty")]
    marking_reads: &'a [norn_kernel::FactExpectation],
    #[serde(skip_serializing_if = "slice_empty")]
    marking_reference_reads: &'a [norn_kernel::FactExpectation],
    #[serde(skip_serializing_if = "slice_empty")]
    marking_property_reads: &'a [(norn_kernel::FactExpectation, Vec<String>)],
    #[serde(skip_serializing_if = "slice_empty")]
    marking_write_reads: &'a [crate::store::WriteRead],
    #[serde(skip_serializing_if = "slice_empty")]
    marking_predicate_reads: &'a [(norn_ir::ObjectTypeName, Vec<String>)],
    #[serde(skip_serializing_if = "slice_empty")]
    marking_historical_reads: &'a [norn_kernel::FactExpectation],
    #[serde(skip_serializing_if = "slice_empty")]
    marking_derived_properties: &'a [(norn_kernel::FactKey, Vec<String>)],
    #[serde(skip_serializing_if = "slice_empty")]
    marking_value_reads: &'a [norn_kernel::FactExpectation],
    #[serde(skip_serializing_if = "crate::store::OccurrenceReadOverrides::is_default")]
    marking_occurrence_reads: &'a crate::store::OccurrenceReadOverrides,
    #[serde(skip_serializing_if = "slice_empty")]
    marking_events: &'a [u64],
    facts: &'a [norn_ir::FactChange],
    #[serde(skip_serializing_if = "slice_empty")]
    marking_declassifications: &'a [crate::store::MarkingDeclassification],
    links: &'a [crate::store::LinkChange],
    events: &'static [Value],
    effects: &'a [crate::store::EffectRow],
}

/// Find the byte index of the closing `]` of a top-level `"<key>":[]` member
/// in canonical JSON without parsing nested values.
fn find_top_level_empty_array(json: &str, target_key: &str) -> Option<usize> {
    let bytes = json.as_bytes();
    if bytes.first() != Some(&b'{') {
        return None;
    }
    let mut i = 1_usize;
    while i < bytes.len() {
        if bytes.get(i) == Some(&b'}') {
            return None;
        }
        let key_start = i.checked_add(1)?;
        let key_end = skip_json_string(bytes, i)?;
        let key = json.get(key_start..key_end.checked_sub(1)?)?;
        if bytes.get(key_end) != Some(&b':') {
            return None;
        }
        let val_start = key_end.checked_add(1)?;
        if key == target_key && json.get(val_start..val_start.checked_add(2)?) == Some("[]") {
            return val_start.checked_add(1);
        }
        let val_end = skip_json_value(bytes, val_start)?;
        match bytes.get(val_end) {
            Some(&b',') => i = val_end.checked_add(1)?,
            Some(&b'}') => return None,
            _other => return None,
        }
    }
    None
}

fn skip_json_string(bytes: &[u8], start: usize) -> Option<usize> {
    if bytes.get(start) != Some(&b'"') {
        return None;
    }
    let mut i = start.checked_add(1)?;
    while let Some(&byte) = bytes.get(i) {
        if byte == b'\\' {
            i = i.checked_add(2)?;
        } else if byte == b'"' {
            return i.checked_add(1);
        } else {
            i = i.checked_add(1)?;
        }
    }
    None
}

fn skip_json_value(bytes: &[u8], start: usize) -> Option<usize> {
    match bytes.get(start)? {
        b'"' => skip_json_string(bytes, start),
        b'{' | b'[' => {
            let mut depth = 1_usize;
            let mut i = start.checked_add(1)?;
            while depth > 0 {
                match *bytes.get(i)? {
                    b'"' => i = skip_json_string(bytes, i)?,
                    b'{' | b'[' => {
                        depth = depth.checked_add(1)?;
                        i = i.checked_add(1)?;
                    }
                    b'}' | b']' => {
                        depth = depth.checked_sub(1)?;
                        i = i.checked_add(1)?;
                    }
                    _other => i = i.checked_add(1)?,
                }
            }
            Some(i)
        }
        _other => {
            let mut i = start.checked_add(1)?;
            while let Some(&byte) = bytes.get(i) {
                if matches!(byte, b',' | b'}' | b']') {
                    return Some(i);
                }
                i = i.checked_add(1)?;
            }
            None
        }
    }
}

/// Canonicalize each event and the enclosing [`CommitBatch`] once.
pub(crate) fn canonical_batch(batch: &CommitBatch) -> Result<PreCanonicalBatch, CellError> {
    let mut events = Vec::with_capacity(batch.events.len());
    let mut events_bytes = 0_usize;
    for event in &batch.events {
        let encoded = canonical_json(event)?;
        events_bytes = events_bytes.saturating_add(encoded.len().saturating_add(1));
        events.push(encoded);
    }
    let without_events = CommitBatchWithoutEvents {
        world: &batch.world,
        scope: &batch.scope,
        logical_time: batch.logical_time,
        idempotency_key: batch.idempotency_key.as_ref(),
        consumes: batch.consumes.as_ref(),
        quantity: batch.quantity.as_ref(),
        quantity_intent: &batch.quantity_intent,
        writes: &batch.writes,
        marking_reads: &batch.marking_reads,
        marking_reference_reads: &batch.marking_reference_reads,
        marking_property_reads: &batch.marking_property_reads,
        marking_write_reads: &batch.marking_write_reads,
        marking_predicate_reads: &batch.marking_predicate_reads,
        marking_historical_reads: &batch.marking_historical_reads,
        marking_derived_properties: &batch.marking_derived_properties,
        marking_value_reads: &batch.marking_value_reads,
        marking_occurrence_reads: &batch.marking_occurrence_reads,
        marking_events: &batch.marking_events,
        facts: &batch.facts,
        marking_declassifications: &batch.marking_declassifications,
        links: &batch.links,
        events: &[],
        effects: &batch.effects,
    };
    let batch_without_events = canonical_json(&without_events)?;
    let full = if events.is_empty() {
        batch_without_events.clone()
    } else if let Some(slot) = find_top_level_empty_array(&batch_without_events, "events") {
        let mut combined =
            String::with_capacity(batch_without_events.len().saturating_add(events_bytes));
        combined.push_str(batch_without_events.get(..slot).unwrap_or_default());
        for (index, event) in events.iter().enumerate() {
            if index > 0 {
                combined.push(',');
            }
            combined.push_str(event);
        }
        combined.push_str(batch_without_events.get(slot..).unwrap_or_default());
        combined
    } else {
        canonical_json(batch)?
    };
    debug_assert_eq!(
        full,
        canonical_json(batch)?,
        "pre-canonical CommitBatch differs from canonical_json"
    );
    let request_hash = HashProfile::Norn1.hash_canonical_bytes(full.as_bytes());
    Ok(PreCanonicalBatch {
        events,
        batch_without_events,
        batch: full,
        request_hash,
    })
}

/// Norn1 hash of one ledger entry from an already-canonicalized `event` JSON
/// string, avoiding re-canonicalization of the event body.
#[expect(
    clippy::let_underscore_must_use,
    reason = "fmt::Write for String is infallible; its trait signature still returns Result"
)]
pub(crate) fn entry_hash_with_pin_canonical(
    seq: u64,
    commit_seq: u64,
    world: &str,
    canonical_event: &str,
    prev: &str,
    fork_pin: Option<&crate::fork::ForkPin>,
) -> Result<String, CellError> {
    let mut preimage = String::with_capacity(
        canonical_event
            .len()
            .saturating_add(world.len())
            .saturating_add(prev.len())
            .saturating_add(128),
    );
    let _ = write!(preimage, r#"{{"commitSeq":{commit_seq},"event":"#);
    preimage.push_str(canonical_event);
    if let Some(pin) = fork_pin {
        preimage.push_str(r#","forkPin":"#);
        preimage.push_str(&canonical_json(pin)?);
    }
    preimage.push_str(r#","prev":"#);
    write_canonical_string(prev, &mut preimage);
    let _ = write!(preimage, r#","seq":{seq},"world":"#);
    write_canonical_string(world, &mut preimage);
    preimage.push('}');
    Ok(HashProfile::Norn1.hash_canonical_bytes(preimage.as_bytes()))
}

/// Append one canonical [`LedgerEntry`] JSON object to `out` using an
/// already-canonicalized `event` JSON string.
#[expect(
    clippy::let_underscore_must_use,
    reason = "fmt::Write for String is infallible; its trait signature still returns Result"
)]
pub(crate) fn append_canonical_ledger_entry(
    out: &mut String,
    entry: &LedgerEntry,
    canonical_event: &str,
) -> Result<(), CellError> {
    let _ = write!(out, r#"{{"commitSeq":{},"event":"#, entry.commit_seq);
    out.push_str(canonical_event);
    if let Some(pin) = &entry.fork_pin {
        out.push_str(r#","forkPin":"#);
        out.push_str(&canonical_json(pin)?);
    }
    out.push_str(r#","hash":"#);
    write_canonical_string(&entry.hash, out);
    out.push_str(r#","prevHash":"#);
    write_canonical_string(&entry.prev_hash, out);
    let _ = write!(out, r#","seq":{},"world":"#, entry.seq);
    write_canonical_string(&entry.world, out);
    out.push('}');
    Ok(())
}

/// Prepared row tuple for batched `_norn_ledger` insertion.
pub(crate) type LedgerInsertRow = (i64, String, SqlValue, SqlValue, Option<i64>);

#[expect(
    clippy::let_underscore_must_use,
    reason = "fmt::Write for String is infallible; its trait signature still returns Result"
)]
fn execute_ledger_chunk<E: SqlEngine>(
    conn: &E,
    ledger: &str,
    single_sql: &str,
    commit_seq: i64,
    world: &str,
    chunk: &[LedgerInsertRow],
) -> Result<(), CellError> {
    let mut bindings = Vec::with_capacity(2_usize.saturating_add(chunk.len().saturating_mul(5)));
    bindings.push(SqlValue::Integer(commit_seq));
    bindings.push(SqlValue::Text(world.to_owned()));
    for (row_seq, encoded, prev_hash, hash, event_kind) in chunk {
        bindings.push(SqlValue::Integer(*row_seq));
        bindings.push(SqlValue::Text(encoded.clone()));
        bindings.push(prev_hash.clone());
        bindings.push(hash.clone());
        bindings.push(SqlValue::from(*event_kind));
    }
    if chunk.len() == 1 {
        conn.execute(single_sql, &bindings)?;
        return Ok(());
    }
    let mut sql = format!(
        "INSERT INTO \"{ledger}\" (\"seq\", \"commit_seq\", \"world\", \"event\", \"prev_hash\", \"hash\", \"event_kind\") VALUES "
    );
    for idx in 0..chunk.len() {
        if idx > 0 {
            sql.push(',');
        }
        let base = 3_usize.saturating_add(idx.saturating_mul(5));
        let _ = write!(
            sql,
            "(?{base},?1,?2,?{},?{},?{},?{})",
            base.saturating_add(1),
            base.saturating_add(2),
            base.saturating_add(3),
            base.saturating_add(4),
        );
    }
    conn.execute(&sql, &bindings)?;
    Ok(())
}

/// Batch-insert prepared `_norn_ledger` rows in chunks of 16 (`2 + 16 * 5 = 82`
/// parameters, within [`crate::engine::MAX_PARAMETERS`]), sharing `commit_seq`
/// and `world` once per chunk.
pub(crate) fn insert_ledger_rows<E: SqlEngine>(
    conn: &E,
    commit_seq: i64,
    world: &str,
    rows: &[LedgerInsertRow],
) -> Result<(), CellError> {
    const CHUNK: usize = 16;
    let ledger = crate::system::LEDGER;
    let single_sql = format!(
        "INSERT INTO \"{ledger}\" (\"seq\", \"commit_seq\", \"world\", \"event\", \"prev_hash\", \"hash\", \"event_kind\") VALUES (?3, ?1, ?2, ?4, ?5, ?6, ?7)"
    );
    for chunk in rows.chunks(CHUNK) {
        execute_ledger_chunk(conn, ledger, &single_sql, commit_seq, world, chunk)?;
    }
    Ok(())
}

/// Insert a scheduled timer row into `_norn_timer`, replacing any prior timer
/// with the same `timer_id`.
pub(crate) fn schedule_timer(
    conn: &impl SqlEngine,
    commit_seq: i64,
    timer: &crate::store::TimerEntry,
) -> Result<(), CellError> {
    let table = crate::system::TIMER;
    conn.execute(
        &format!("DELETE FROM \"{table}\" WHERE \"timer_id\" = ?1"),
        params![timer.timer_id],
    )?;
    conn.execute(
        &format!(
            "INSERT INTO \"{table}\" (\"timer_id\", \"due\", \"timer\", \"commit_seq\") VALUES (?1, ?2, ?3, ?4)"
        ),
        params![
            timer.timer_id,
            crate::read::to_i64(timer.due, "due")?,
            canonical_json(&timer.timer)?,
            commit_seq
        ],
    )?;
    Ok(())
}

/// Persist a commit receipt into `_norn_receipt`, returning the signed
/// [`crate::Receipt`] and its single pre-computed canonical JSON body string.
pub(crate) fn insert_receipt(
    conn: &impl SqlEngine,
    body: crate::ReceiptBody,
) -> Result<(crate::Receipt, String), CellError> {
    let canonical = canonical_json(&body)?;
    let hash = norn_ir::canonical::HashProfile::Norn1.hash_canonical_bytes(canonical.as_bytes());
    let receipt_kind = crate::system::classify_receipt_kind(&body);
    let table = crate::system::RECEIPT;
    conn.execute(
        &format!(
            "INSERT INTO \"{table}\" (\"commit_seq\", \"world\", \"idempotency_key\", \"request_hash\", \"receipt\", \"receipt_hash\", \"receipt_kind\") VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)"
        ),
        params![
            crate::read::to_i64(body.commit_seq, "commit_seq")?,
            body.world,
            body.idempotency_key,
            body.request_hash,
            canonical,
            hash,
            receipt_kind
        ],
    )?;
    Ok((crate::Receipt { body, hash }, canonical))
}
