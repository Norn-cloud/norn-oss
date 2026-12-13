//! Versioned local payload encoding. Logical events and export/5 envelopes keep
//! their original Norn1 preimages; this module only factors repeated storage.

use std::collections::BTreeMap;

use norn_ir::{RuntimeValue as Value, canonical::HashProfile};
use serde::{Deserialize, Serialize};

use crate::CellError;
use crate::codec::canonical_json;
use crate::engine::{SqlEngine, params};
use crate::read::to_i64;

mod cursor;
pub(crate) use cursor::{ExportDecodeCursor, decode_event_budgeted};

const PREFIX: &str = "norn.cell.payload-storage/1:";
const MIN_BYTES: usize = 1024;

pub(crate) fn init(engine: &impl SqlEngine) -> Result<(), CellError> {
    engine.execute_batch(
        r#"CREATE TABLE IF NOT EXISTS "_norn_payload" (
        "hash" TEXT NOT NULL PRIMARY KEY, "scope" TEXT NOT NULL,
        "world" TEXT NOT NULL, "body" TEXT NOT NULL
    )"#,
    )?;
    engine.execute_batch(
        r#"CREATE TABLE IF NOT EXISTS "_norn_command_origin" (
        "command_id" TEXT NOT NULL, "generation" INTEGER NOT NULL, "commit_seq" INTEGER NOT NULL,
        PRIMARY KEY ("command_id","generation")
    )"#,
    )?;
    engine.execute_batch(
        r#"CREATE TABLE IF NOT EXISTS "_norn_export_payload" (
        "commit_seq" INTEGER NOT NULL, "ordinal" INTEGER NOT NULL, "hash" TEXT NOT NULL,
        PRIMARY KEY ("commit_seq","ordinal")
    )"#,
    )?;
    engine.execute_batch(
        r#"CREATE TABLE IF NOT EXISTS "_norn_ledger_payload" (
        "seq" INTEGER NOT NULL PRIMARY KEY, "scope" TEXT NOT NULL,
        "world" TEXT NOT NULL, "hash" TEXT NOT NULL
    )"#,
    )
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Reference {
    scope: String,
    world: String,
    hash: String,
}

fn corrupt() -> CellError {
    CellError::LedgerCorrupt {
        seq: 0,
        reason: "scoped payload reference does not verify".to_owned(),
    }
}

fn digest(scope: &str, world: &str, body: &str) -> Result<String, CellError> {
    let mut preimage = String::with_capacity(
        PREFIX
            .len()
            .saturating_add(scope.len())
            .saturating_add(world.len())
            .saturating_add(body.len())
            .saturating_add(256),
    );
    for (index, part) in [PREFIX, scope, world, body].into_iter().enumerate() {
        preimage.push(if index == 0 { '[' } else { ',' });
        norn_ir::canonical::write_canonical_string(part, &mut preimage);
    }
    preimage.push(']');
    debug_assert_eq!(
        preimage.as_bytes(),
        norn_ir::canonical::canonical_json_of(&(PREFIX, scope, world, body))?.as_slice(),
        "INGEST-PACK-ONE-PASS-1: the digest preimage differs from the tuple's canonical JSON"
    );
    Ok(HashProfile::Norn1.hash_canonical_bytes(preimage.as_bytes()))
}

fn normalized(text: &str) -> Result<String, CellError> {
    Ok(serde_json::from_str(&canonical_json(text)?)?)
}

fn check_scope(engine: &impl SqlEngine, scope: &str) -> Result<(), CellError> {
    let bound: Option<String> = engine.query_optional(
        r#"SELECT "value" FROM "_norn_meta" WHERE "key"='binding:scope'"#,
        &[],
        |row| row.get(0),
    )?;
    if let Some(bound) = bound
        && normalized(&bound)? != normalized(scope)?
    {
        return Err(corrupt());
    }
    Ok(())
}

/// [`check_scope`] of a batch's own spelling of its scope, as a packed
/// record checks it before storing a body (EXPORT-RESIDUE-1).
pub(crate) fn check_batch_scope(engine: &impl SqlEngine, scope: &str) -> Result<(), CellError> {
    check_scope(engine, &normalized(scope)?)
}

fn store(
    engine: &impl SqlEngine,
    scope: &str,
    world: &str,
    body: &str,
) -> Result<Reference, CellError> {
    let scope = normalized(scope)?;
    let world = normalized(world)?;
    check_scope(engine, &scope)?;
    let hash = digest(&scope, &world, body)?;
    store_at(engine, scope, world, body, hash)
}

/// [`store`] for an already normalized and checked `scope` and `world`, and
/// the `body`'s own [`digest`] under them.
fn store_at(
    engine: &impl SqlEngine,
    scope: String,
    world: String,
    body: &str,
    hash: String,
) -> Result<Reference, CellError> {
    let prior: Option<(String, String, String)> = engine.query_optional(
        r#"SELECT "scope","world","body" FROM "_norn_payload" WHERE "hash"=?1"#,
        params![hash],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )?;
    match prior {
        Some((found_scope, found_world, found))
            if found_scope == scope && found_world == world && found == body => {}
        Some(_) => return Err(corrupt()),
        None => {
            engine.execute(
            r#"INSERT INTO "_norn_payload" ("hash","scope","world","body") VALUES (?1,?2,?3,?4)"#,
            params![hash, scope, world, body],
        )?;
        }
    }
    Ok(Reference { scope, world, hash })
}

fn load(engine: &impl SqlEngine, reference: &Reference) -> Result<Value, CellError> {
    check_scope(engine, &reference.scope)?;
    let stored: Option<(String, String, String)> = engine.query_optional(
        r#"SELECT "scope","world","body" FROM "_norn_payload" WHERE "hash"=?1"#,
        params![reference.hash],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )?;
    let (scope, world, body) = stored.ok_or_else(corrupt)?;
    if scope != reference.scope
        || world != reference.world
        || digest(&scope, &world, &body)? != reference.hash
    {
        return Err(corrupt());
    }
    Ok(serde_json::from_str(&body)?)
}

pub(crate) fn encode_result(
    engine: &impl SqlEngine,
    scope: &str,
    world: &str,
    value: &Value,
) -> Result<String, CellError> {
    let body = canonical_json(value)?;
    if body.len() < MIN_BYTES {
        return Ok(body);
    }
    Ok(format!(
        "{PREFIX}{}",
        canonical_json(&store(engine, scope, world, &body)?)?
    ))
}

pub(crate) fn remember_command(
    engine: &impl SqlEngine,
    command: &str,
    generation: u64,
    commit: u64,
) -> Result<(), CellError> {
    let prior: Option<i64> = engine.query_optional(r#"SELECT "commit_seq" FROM "_norn_command_origin" WHERE "command_id"=?1 AND "generation"=?2"#,
        params![command, to_i64(generation, "generation")?], |row| row.get(0))?;
    if let Some(prior) = prior {
        if prior != to_i64(commit, "origin commit")? {
            return Err(corrupt());
        }
    } else {
        engine.execute(r#"INSERT INTO "_norn_command_origin" ("command_id","generation","commit_seq") VALUES (?1,?2,?3)"#,
            params![command, to_i64(generation, "generation")?, to_i64(commit, "origin commit")?])?;
    }
    Ok(())
}

pub(crate) fn command_world(
    engine: &impl SqlEngine,
    command: &str,
    generation: u64,
) -> Result<Option<String>, CellError> {
    engine.query_optional(r#"SELECT r."world" FROM "_norn_command_origin" AS o JOIN "_norn_receipt" AS r ON r."commit_seq"=o."commit_seq" WHERE o."command_id"=?1 AND o."generation"=?2"#,
        params![command, to_i64(generation, "generation")?], |row| row.get(0))
}

pub(crate) fn receipt_world(engine: &impl SqlEngine, commit: u64) -> Result<String, CellError> {
    engine.query_row(
        r#"SELECT "world" FROM "_norn_receipt" WHERE "commit_seq"=?1"#,
        params![to_i64(commit, "receipt commit")?],
        |row| row.get(0),
    )
}

pub(crate) fn decode_result(
    engine: &impl SqlEngine,
    encoded: &str,
    world: Option<&str>,
) -> Result<Value, CellError> {
    match encoded.strip_prefix(PREFIX) {
        Some(reference) => {
            let reference: Reference = serde_json::from_str(reference)?;
            if world.map(normalized).transpose()?.as_deref() != Some(reference.world.as_str()) {
                return Err(corrupt());
            }
            load(engine, &reference)
        }
        None => Ok(serde_json::from_str(encoded)?),
    }
}

fn placeholder(reference: &Reference) -> Value {
    norn_ir::runtime_object! { "$nornPayload" => reference.hash.clone() }
}

/// Encode a ledger event for storage. Returns its stored text and the event
/// exactly as [`decode_event`] reads it back: the stored text parsed, with a
/// payload stored apart parsed from its body in place of its placeholder.
/// The writer's journal and receipt proof use that value, so they see what a
/// ledger reader sees whichever event shapes the classifiers overlap on
pub(crate) fn encode_event(
    engine: &impl SqlEngine,
    seq: u64,
    scope: &str,
    world: &str,
    event: &Value,
) -> Result<(String, Value), CellError> {
    let inline = |event: &Value| -> Result<(String, Value), CellError> {
        let text = canonical_json(event)?;
        let decoded = serde_json::from_str(&text)?;
        Ok((text, decoded))
    };
    if event.get("type").and_then(Value::as_str) != Some("command.result") {
        return inline(event);
    }
    let Some(result) = event.get("result") else {
        return inline(event);
    };
    let body = canonical_json(result)?;
    if body.len() < MIN_BYTES {
        return inline(event);
    }
    let reference = store(engine, scope, world, &body)?;
    let mut encoded = event.clone();
    encoded
        .as_object_mut()
        .ok_or_else(corrupt)?
        .insert("result".to_owned(), placeholder(&reference));
    engine.execute(
        r#"INSERT INTO "_norn_ledger_payload" ("seq","scope","world","hash") VALUES (?1,?2,?3,?4)"#,
        params![
            to_i64(seq, "payload event seq")?,
            reference.scope,
            reference.world,
            reference.hash
        ],
    )?;
    let text = canonical_json(&encoded)?;
    let mut decoded: Value = serde_json::from_str(&text)?;
    decoded
        .as_object_mut()
        .ok_or_else(corrupt)?
        .insert("result".to_owned(), serde_json::from_str(&body)?);
    Ok((text, decoded))
}

pub(crate) fn decode_event(
    engine: &impl SqlEngine,
    seq: u64,
    world: &str,
    encoded: &str,
) -> Result<Value, CellError> {
    let reference: Option<Reference> = engine.query_optional(
        r#"SELECT "scope","world","hash" FROM "_norn_ledger_payload" WHERE "seq"=?1"#,
        params![to_i64(seq, "payload event seq")?],
        |row| {
            Ok(Reference {
                scope: row.get(0)?,
                world: row.get(1)?,
                hash: row.get(2)?,
            })
        },
    )?;
    let mut event: Value = serde_json::from_str(encoded)?;
    if let Some(reference) = reference {
        if reference.world != normalized(world)?
            || event.get("type").and_then(Value::as_str) != Some("command.result")
            || event.get("result") != Some(&placeholder(&reference))
        {
            return Err(corrupt());
        }
        event
            .as_object_mut()
            .ok_or_else(corrupt)?
            .insert("result".to_owned(), load(engine, &reference)?);
    }
    Ok(event)
}

pub(crate) const EVENT_BYTES: &str = r#"(COALESCE(octet_length("event"),0) + COALESCE((
    SELECT octet_length(b."body") FROM "_norn_ledger_payload" AS p
    JOIN "_norn_payload" AS b ON b."hash"=p."hash"
    WHERE p."seq"="_norn_ledger"."seq"
),0))"#;

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(untagged)]
#[cfg_attr(test, derive(Debug))]
enum PathPart {
    Key(String),
    Index(usize),
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(test, derive(Debug))]
struct AtPath {
    path: Vec<PathPart>,
    reference: Reference,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(test, derive(Debug))]
struct Packed {
    scope: String,
    world: String,
    commit_seq: u64,
    inline: String,
    references: Vec<AtPath>,
}

/// A journal row's logical byte bound. A residue row (EXPORT-RESIDUE-1) is
/// also charged every row it is rebuilt from: its receipt, each ledger entry
/// with its referenced body, and its context, with a per-entry allowance for
/// the field names the rebuilt record spells out, and six times the raw DDL:
/// the longest JSON escape of one byte (`\u00XX`).
pub(crate) const EXPORT_BYTES: &str = r#"(octet_length("_norn_export_journal"."record") + COALESCE((
    SELECT SUM(octet_length(b."body")) FROM "_norn_export_payload" AS p
    JOIN "_norn_payload" AS b ON b."hash"=p."hash"
    WHERE p."commit_seq"="_norn_export_journal"."commit_seq"
),0) + CASE WHEN substr("_norn_export_journal"."record",1,27)='norn.cell.export-residue/1:' THEN 512 + COALESCE((
    SELECT octet_length(r."receipt") + octet_length(r."receipt_hash") FROM "_norn_receipt" AS r
    WHERE r."commit_seq"="_norn_export_journal"."commit_seq"
),0) + COALESCE((
    SELECT SUM(128 + octet_length(l."world") + octet_length(l."event") + octet_length(l."prev_hash")
        + octet_length(l."hash") + COALESCE((
            SELECT octet_length(b."body") FROM "_norn_ledger_payload" AS lp
            JOIN "_norn_payload" AS b ON b."hash"=lp."hash" WHERE lp."seq"=l."seq"
        ),0))
    FROM "_norn_ledger" AS l WHERE l."commit_seq"="_norn_export_journal"."commit_seq"
),0) + COALESCE((
    SELECT octet_length(c."store_format") + octet_length(c."ddl_hash") + octet_length(c."model_hash")
        + 6 * octet_length(c."ddl_sql") + octet_length(c."bindings")
    FROM "_norn_export_context" AS c
    WHERE c."hash"=json_extract(substr("_norn_export_journal"."record",28),'$.context')
),0) ELSE 0 END)"#;

/// One value's canonical body and its children's, in the value's own order
/// (an object's members by key, an array's elements by index).
struct Body {
    text: String,
    children: Vec<Self>,
}

/// Every node's canonical body, built once from its children's: Norn1 writes
/// an object as its members sorted by NFC key, each `"key":value`, and an
/// array as its elements in order, so a node's text is its children's texts
/// joined. Canonicalizing each node from scratch read the record once per
/// nesting level. Leaves, and any object Norn1 would refuse (two keys equal
/// under NFC), are canonicalized directly.
fn bodies(value: &Value) -> Result<Body, CellError> {
    match value {
        Value::Object(object) => {
            let children = object.values().map(bodies).collect::<Result<Vec<_>, _>>()?;
            let mut members: Vec<(String, &str, &str)> = object
                .keys()
                .zip(&children)
                .map(|(key, child)| {
                    (
                        norn_ir::canonical::nfc(key),
                        key.as_str(),
                        child.text.as_str(),
                    )
                })
                .collect();
            members.sort_unstable_by(|left, right| left.0.cmp(&right.0));
            if members
                .windows(2)
                .any(|pair| matches!(pair, [left, right] if left.0 == right.0))
            {
                let text = canonical_json(value)?;
                return Ok(Body { text, children });
            }
            let mut text = String::from("{");
            for (index, (_, key, child)) in members.iter().enumerate() {
                if index > 0 {
                    text.push(',');
                }
                text.push_str(&canonical_json(*key)?);
                text.push(':');
                text.push_str(child);
            }
            text.push('}');
            Ok(Body { text, children })
        }
        Value::Array(values) => {
            let children = values.iter().map(bodies).collect::<Result<Vec<_>, _>>()?;
            let mut text = String::from("[");
            for (index, child) in children.iter().enumerate() {
                if index > 0 {
                    text.push(',');
                }
                text.push_str(&child.text);
            }
            text.push(']');
            Ok(Body { text, children })
        }
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => Ok(Body {
            text: canonical_json(value)?,
            children: Vec::new(),
        }),
    }
}

#[allow(
    clippy::too_many_arguments,
    reason = "one recursive walk carries the value, its body and the packing state"
)]
fn pack(
    engine: &impl SqlEngine,
    scope: &str,
    world: &str,
    value: &Value,
    body: &Body,
    field: &str,
    path: &mut Vec<PathPart>,
    references: &mut Vec<AtPath>,
    scope_checked: &mut bool,
) -> Result<Value, CellError> {
    if body.text.len() >= MIN_BYTES || field == "ddlSql" {
        let hash = digest(scope, world, &body.text)?;
        let exists = engine
            .query_optional(
                r#"SELECT 1 FROM "_norn_payload" WHERE "hash"=?1 AND "scope"=?2 AND "world"=?3"#,
                params![hash, scope, world],
                |row| row.get::<i64>(0),
            )?
            .is_some();
        if exists || matches!(field, "ddlSql" | "result" | "outcome") {
            if !*scope_checked {
                check_scope(engine, scope)?;
                *scope_checked = true;
            }
            references.push(AtPath {
                path: path.clone(),
                reference: store_at(engine, scope.to_owned(), world.to_owned(), &body.text, hash)?,
            });
            return Ok(Value::Null);
        }
    }
    match value {
        Value::Object(object) => {
            let mut packed = BTreeMap::new();
            for ((key, value), body) in object.iter().zip(&body.children) {
                path.push(PathPart::Key(key.clone()));
                packed.insert(
                    key.clone(),
                    pack(
                        engine,
                        scope,
                        world,
                        value,
                        body,
                        key,
                        path,
                        references,
                        scope_checked,
                    )?,
                );
                path.pop();
            }
            Ok(Value::Object(packed))
        }
        Value::Array(values) => {
            let mut packed = Vec::new();
            for (index, (value, body)) in values.iter().zip(&body.children).enumerate() {
                path.push(PathPart::Index(index));
                packed.push(pack(
                    engine,
                    scope,
                    world,
                    value,
                    body,
                    "",
                    path,
                    references,
                    scope_checked,
                )?);
                path.pop();
            }
            Ok(Value::Array(packed))
        }
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => Ok(value.clone()),
    }
}

fn target<'a>(value: &'a mut Value, path: &[PathPart]) -> Result<&'a mut Value, CellError> {
    let mut value = value;
    for part in path {
        value = match (part, value) {
            (PathPart::Key(key), Value::Object(object)) => {
                object.get_mut(key).ok_or_else(corrupt)?
            }
            (PathPart::Index(index), Value::Array(array)) => {
                array.get_mut(*index).ok_or_else(corrupt)?
            }
            (_part, _value) => return Err(corrupt()),
        };
    }
    Ok(value)
}

/// Packed encoding of `record`, given its Norn1 canonical text.
///
/// INGEST-PACK-ONE-PASS-1: the canonical text is read once into the span of
/// every node ([`spans`]). Norn1 text is compositional (a node's canonical
/// body is its own span of the record's text) and already canonical (members
/// in NFC key order, NFC strings), so each node's body is borrowed from the
/// text, and the inline text is the record's text with each stored node's
/// span written as `null`. Before, the text was parsed back into a value, each
/// node's body was copied at each nesting level, and the inline value was
/// rebuilt and canonicalized again. The bytes are the same; any text the scan
/// does not take goes down that former path, and debug builds run both and
/// require equal bytes.
pub(crate) fn encode_export(
    engine: &impl SqlEngine,
    record: &crate::export_journal::ExportRecordRef<'_>,
    canonical: &str,
) -> Result<String, CellError> {
    let scope = normalized(&record.batch.scope)?;
    let world = normalized(&record.batch.world)?;
    let Some(tree) = spans(canonical) else {
        return encode_parsed(engine, record, canonical, scope, world);
    };
    let mut references = Vec::new();
    let mut stored = Vec::new();
    pack_spans(
        engine,
        &Packing {
            scope: &scope,
            world: &world,
            text: canonical,
        },
        &tree,
        "",
        &mut Vec::new(),
        &mut references,
        &mut stored,
        &mut false,
    )?;
    let mut inline = String::with_capacity(canonical.len());
    let mut at = 0;
    for (start, end) in &stored {
        inline.push_str(canonical.get(at..*start).ok_or_else(corrupt)?);
        inline.push_str("null");
        at = *end;
    }
    inline.push_str(canonical.get(at..).ok_or_else(corrupt)?);
    #[cfg(debug_assertions)]
    {
        let value: Value = serde_json::from_str(canonical)?;
        let body = bodies(&value)?;
        debug_assert!(
            spans_agree(canonical, &tree, &body, &value),
            "INGEST-PACK-ONE-PASS-1: a node's span differs from its composed body"
        );
        let mut former = value;
        for at in &references {
            *target(&mut former, &at.path)? = Value::Null;
        }
        debug_assert_eq!(
            canonical_json(&former)?,
            inline,
            "INGEST-PACK-ONE-PASS-1: the inline text differs from the former path's"
        );
    }
    finish_export(engine, record, scope, world, inline, references)
}

/// The former [`encode_export`]: parse the canonical text back, compose every
/// node's body, pack the value and canonicalize the inline value again.
fn encode_parsed(
    engine: &impl SqlEngine,
    record: &crate::export_journal::ExportRecordRef<'_>,
    canonical: &str,
    scope: String,
    world: String,
) -> Result<String, CellError> {
    let value: Value = serde_json::from_str(canonical)?;
    let mut references = Vec::new();
    let body = bodies(&value)?;
    let inline = pack(
        engine,
        &scope,
        &world,
        &value,
        &body,
        "",
        &mut Vec::new(),
        &mut references,
        &mut false,
    )?;
    let inline = canonical_json(&inline)?;
    finish_export(engine, record, scope, world, inline, references)
}

/// Index a packed record's references and write its envelope.
fn finish_export(
    engine: &impl SqlEngine,
    record: &crate::export_journal::ExportRecordRef<'_>,
    scope: String,
    world: String,
    inline: String,
    references: Vec<AtPath>,
) -> Result<String, CellError> {
    let packed = Packed {
        scope,
        world,
        commit_seq: record.receipt.body.commit_seq,
        inline,
        references,
    };
    for (ordinal, at) in packed.references.iter().enumerate() {
        engine.execute(r#"INSERT INTO "_norn_export_payload" ("commit_seq","ordinal","hash") VALUES (?1,?2,?3)"#,
            params![to_i64(packed.commit_seq, "payload export seq")?, i64::try_from(ordinal).map_err(|_overflow| corrupt())?, at.reference.hash])?;
    }
    Ok(format!("{PREFIX}{}", canonical_json(&packed)?))
}

/// One node of a canonical text: its span, and its members (an object's,
/// each with its key as parsed) or elements (an array's), in text order.
struct Span {
    start: usize,
    end: usize,
    children: Vec<(Option<String>, Self)>,
}

/// Deepest nesting [`spans`] takes; deeper text goes down the former path,
/// which refuses it as it always has.
const MAX_SPAN_DEPTH: usize = 64;

/// Every node's span in the Norn1 canonical text `text`, or `None` for any
/// text this scan does not take (it then goes down the former path, whose
/// result or refusal is its own). Each number is read as the former path's
/// parse reads it, so a number that parse refuses is not taken either.
fn spans(text: &str) -> Option<Span> {
    let bytes = text.as_bytes();
    let (span, end) = span_at(text, bytes, 0, 0)?;
    (end == bytes.len()).then_some(span)
}

fn span_at(text: &str, bytes: &[u8], start: usize, depth: usize) -> Option<(Span, usize)> {
    if depth > MAX_SPAN_DEPTH {
        return None;
    }
    let node = |end: usize, children: Vec<(Option<String>, Span)>| {
        Some((
            Span {
                start,
                end,
                children,
            },
            end,
        ))
    };
    let next = |at: usize| at.checked_add(1);
    match bytes.get(start)? {
        first @ (b'n' | b't' | b'f') => {
            let word = match first {
                b'n' => "null",
                b't' => "true",
                _other => "false",
            };
            let end = start.checked_add(word.len())?;
            (text.get(start..end)? == word).then_some(())?;
            node(end, Vec::new())
        }
        b'"' => node(string_end(bytes, start)?, Vec::new()),
        b'-' | b'0'..=b'9' => {
            let mut end = next(start)?;
            while bytes
                .get(end)
                .is_some_and(|byte| matches!(byte, b'0'..=b'9' | b'.' | b'e' | b'E' | b'+' | b'-'))
            {
                end = next(end)?;
            }
            Value::from_json_text(text.get(start..end)?).ok()?;
            node(end, Vec::new())
        }
        open @ (b'[' | b'{') => {
            let close = if *open == b'[' { b']' } else { b'}' };
            let mut children = Vec::new();
            let mut at = next(start)?;
            if bytes.get(at) != Some(&close) {
                loop {
                    let (key, value_at) = if close == b'}' {
                        let key_end = string_end(bytes, at)?;
                        let key: String = serde_json::from_str(text.get(at..key_end)?).ok()?;
                        (bytes.get(key_end) == Some(&b':')).then_some(())?;
                        (Some(key), next(key_end)?)
                    } else {
                        (None, at)
                    };
                    let (child, end) = span_at(text, bytes, value_at, next(depth)?)?;
                    children.push((key, child));
                    match bytes.get(end)? {
                        b',' => at = next(end)?,
                        byte if *byte == close => {
                            at = end;
                            break;
                        }
                        _other => return None,
                    }
                }
            }
            node(next(at)?, children)
        }
        _other => None,
    }
}

/// The end (one past the closing quote) of the JSON string starting at
/// `start`.
fn string_end(bytes: &[u8], start: usize) -> Option<usize> {
    if bytes.get(start) != Some(&b'"') {
        return None;
    }
    let mut at = start.checked_add(1)?;
    loop {
        match bytes.get(at)? {
            b'"' => return at.checked_add(1),
            b'\\' => at = at.checked_add(2)?,
            _other => at = at.checked_add(1)?,
        }
    }
}

/// The scope, world and canonical text one [`pack_spans`] walk packs.
struct Packing<'a> {
    scope: &'a str,
    world: &'a str,
    text: &'a str,
}

/// [`pack`] over spans: the same nodes, in the same order, stored by the
/// same rule; a stored node's span is recorded in `stored` (in text order)
/// instead of rebuilding the value around it.
#[allow(
    clippy::too_many_arguments,
    reason = "one recursive walk carries the node and the packing state"
)]
fn pack_spans(
    engine: &impl SqlEngine,
    packing: &Packing<'_>,
    node: &Span,
    field: &str,
    path: &mut Vec<PathPart>,
    references: &mut Vec<AtPath>,
    stored: &mut Vec<(usize, usize)>,
    scope_checked: &mut bool,
) -> Result<(), CellError> {
    let body = packing.text.get(node.start..node.end).ok_or_else(corrupt)?;
    if body.len() >= MIN_BYTES || field == "ddlSql" {
        let hash = digest(packing.scope, packing.world, body)?;
        let exists = engine
            .query_optional(
                r#"SELECT 1 FROM "_norn_payload" WHERE "hash"=?1 AND "scope"=?2 AND "world"=?3"#,
                params![hash, packing.scope, packing.world],
                |row| row.get::<i64>(0),
            )?
            .is_some();
        if exists || matches!(field, "ddlSql" | "result" | "outcome") {
            if !*scope_checked {
                check_scope(engine, packing.scope)?;
                *scope_checked = true;
            }
            references.push(AtPath {
                path: path.clone(),
                reference: store_at(
                    engine,
                    packing.scope.to_owned(),
                    packing.world.to_owned(),
                    body,
                    hash,
                )?,
            });
            stored.push((node.start, node.end));
            return Ok(());
        }
    }
    for (index, (key, child)) in node.children.iter().enumerate() {
        path.push(match key {
            Some(key) => PathPart::Key(key.clone()),
            None => PathPart::Index(index),
        });
        pack_spans(
            engine,
            packing,
            child,
            key.as_deref().unwrap_or(""),
            path,
            references,
            stored,
            scope_checked,
        )?;
        path.pop();
    }
    Ok(())
}

/// Whether every node's span is its composed body, with the same members.
#[cfg(any(test, debug_assertions))]
fn spans_agree(text: &str, node: &Span, body: &Body, value: &Value) -> bool {
    let own = text.get(node.start..node.end) == Some(body.text.as_str())
        && node.children.len() == body.children.len();
    own && match value {
        Value::Object(object) => object.iter().zip(&node.children).zip(&body.children).all(
            |(((key, value), (span_key, child)), body)| {
                span_key.as_deref() == Some(key.as_str()) && spans_agree(text, child, body, value)
            },
        ),
        Value::Array(values) => values.iter().zip(&node.children).zip(&body.children).all(
            |((value, (span_key, child)), body)| {
                span_key.is_none() && spans_agree(text, child, body, value)
            },
        ),
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => true,
    }
}

pub(crate) fn decode_export(
    engine: &impl SqlEngine,
    encoded: &str,
    expected_commit: u64,
) -> Result<crate::export::ExportRecord, CellError> {
    if let Some(residue) = encoded.strip_prefix(crate::export_journal_residue::PREFIX) {
        return crate::export_journal_residue::decode(engine, residue, expected_commit);
    }
    let Some(encoded) = encoded.strip_prefix(PREFIX) else {
        return Ok(serde_json::from_str(encoded)?);
    };
    let packed: Packed = serde_json::from_str(encoded)?;
    if packed.commit_seq != expected_commit {
        return Err(corrupt());
    }
    check_scope(engine, &packed.scope)?;
    let rows = engine.query(
        r#"SELECT "hash" FROM "_norn_export_payload" WHERE "commit_seq"=?1 ORDER BY "ordinal""#,
        params![to_i64(packed.commit_seq, "payload export seq")?],
    )?;
    let indexed: Vec<String> = rows
        .into_iter()
        .map(|row| crate::engine::SqlRow(row).get(0))
        .collect::<Result<_, _>>()?;
    if indexed
        != packed
            .references
            .iter()
            .map(|at| at.reference.hash.clone())
            .collect::<Vec<_>>()
    {
        return Err(corrupt());
    }
    let mut value: Value = serde_json::from_str(&packed.inline)?;
    let mut seen = std::collections::BTreeSet::new();
    for at in &packed.references {
        if at.reference.scope != packed.scope
            || at.reference.world != packed.world
            || !seen.insert(at.path.clone())
            || *target(&mut value, &at.path)? != Value::Null
        {
            return Err(corrupt());
        }
    }
    for at in &packed.references {
        *target(&mut value, &at.path)? = load(engine, &at.reference)?;
    }
    let record: crate::export::ExportRecord =
        norn_ir::runtime::decode(&value).map_err(CellError::Encoding)?;
    if record.batch.scope != packed.scope
        || record.batch.world != packed.world
        || record.receipt.body.commit_seq != packed.commit_seq
    {
        return Err(corrupt());
    }
    Ok(record)
}

#[cfg(all(test, feature = "native"))]
mod tests {
    #![allow(
        clippy::expect_used,
        clippy::indexing_slicing,
        reason = "test assertions"
    )]
    use super::*;
    use crate::test_door::TestCommit as _;
    use crate::{CommitBatch, Consumption, EffectRow, HostStore, MAIN_WORLD, Model, OutboxCommand};

    fn batch(key: &str) -> CommitBatch {
        CommitBatch {
            scope: "org_demo/dev".to_owned(),
            world: MAIN_WORLD.to_owned(),
            logical_time: 100,
            idempotency_key: Some(key.to_owned()),
            ..CommitBatch::default()
        }
    }

    fn result_store(width: usize) -> (HostStore, Value) {
        let mut store =
            HostStore::open_in_memory(Model::from_definitions(&[], &[]).expect("model"))
                .expect("store");
        store.bind("scope", "org_demo/dev").expect("binding");
        let mut enqueue = batch("enqueue");
        enqueue.effects.push(EffectRow::Enqueue {
            command: OutboxCommand {
                enqueue_position: None,
                command_id: "read-1".to_owned(),
                generation: 0,
                idempotency_key: "read-1".to_owned(),
                deadline: None,
                command: norn_ir::runtime_object! { "kind" => "read" },
            },
        });
        store.commit(&enqueue).expect("enqueue");
        let outcome =
            norn_ir::runtime_object! { "body" => "payload-marker".repeat(width), "ok" => true };
        assert!(
            store
                .record_performed("read-1", 0, &outcome)
                .expect("result")
        );
        assert_eq!(
            store
                .read()
                .head_command()
                .expect("pending")
                .expect("command")
                .result,
            Some(outcome.clone())
        );
        let mut consume = batch("consume");
        consume.consumes = Some(Consumption::Result {
            command_id: "read-1".to_owned(),
            generation: 0,
        });
        consume.events.push(
            norn_ir::runtime_object! { "type" => "command.result", "result" => outcome.clone() },
        );
        store.commit(&consume).expect("consume");
        (store, outcome)
    }

    proptest::proptest! {
        #![proptest_config(proptest::test_runner::Config::with_cases(4))]
        #[test]
            fn results_events_and_journal_share_one_scoped_body_and_one_ddl(width in 10_000usize..14_000) {
                let (store, outcome) = result_store(width);
                let body = canonical_json(&outcome).expect("body");
                let count: i64 = store
                    .conn
                    .query_row(
                        r#"SELECT COUNT(*) FROM "_norn_payload" WHERE "body"=?1"#,
                        params![body],
                        |row| row.get(0),
                    )
                    .expect("count");
                assert_eq!(count, 1);
                let event_bytes: i64 = store
                    .conn
                    .query_row(
                        r#"SELECT SUM(octet_length("event")) FROM "_norn_ledger""#,
                        &[],
                        |row| row.get(0),
                    )
                    .expect("event bytes");
                assert!(event_bytes < 1024);
                let journal_bytes: i64 = store
                    .conn
                    .query_row(
                        r#"SELECT SUM(octet_length("record")) FROM "_norn_export_journal""#,
                        &[],
                        |row| row.get(0),
                    )
                    .expect("journal bytes");
                assert!(
                    journal_bytes < 20_000,
                    "journal must contain references: {journal_bytes}"
                );
                let ddl = canonical_json(store.read().model().ddl_sql()).expect("ddl");
                let ddl_count: i64 = store
                    .conn
                    .query_row(
                        r#"SELECT COUNT(*) FROM "_norn_payload" WHERE "body"=?1"#,
                        params![ddl],
                        |row| row.get(0),
                    )
                    .expect("ddl count");
                assert_eq!(ddl_count, 1);
                assert_eq!(
                    store.read().runs("read-1").expect("runs")[0].outcome,
                    outcome
                );
                assert_eq!(
                    store.read().ledger(0).expect("events")[0]
                        .event
                        .get("result"),
                    Some(&outcome)
                );
                let record = store.export_record(2).expect("export").expect("record");
                assert_eq!(record.entries[0].event.get("result"), Some(&outcome));
                assert_eq!(record.format, crate::export::EXPORT_FORMAT);
                store
                    .read()
                    .verify_ledger()
                    .expect("logical hashes unchanged");
                store
                    .conn
                    .execute(
                        r#"UPDATE "_norn_export_journal" SET "record"=?1 WHERE "commit_seq"=2"#,
                        params![canonical_json(&record).expect("legacy bytes")],
                    )
                    .expect("legacy fixture");
                assert_eq!(store.export_record(2).expect("inline export"), Some(record));
            }
    }

    proptest::proptest! {
        #![proptest_config(proptest::test_runner::Config::with_cases(4))]
        #[test]
            fn missing_changed_and_cross_scope_payloads_fail_closed(width in 10_000usize..14_000) {
                let (store, outcome) = result_store(width);
                let hash = digest(
                    "org_demo/dev",
                    MAIN_WORLD,
                    &canonical_json(&outcome).expect("body"),
                )
                .expect("hash");
                store
                    .conn
                    .execute(
                        r#"UPDATE "_norn_payload" SET "world"='other' WHERE "hash"=?1"#,
                        params![hash],
                    )
                    .expect("tamper world");
                assert!(store.read().runs("read-1").is_err());
                store
                    .conn
                    .execute(
                        r#"UPDATE "_norn_payload" SET "world"='main',"body"='{}' WHERE "hash"=?1"#,
                        params![hash],
                    )
                    .expect("tamper bytes");
                assert!(store.read().ledger(0).is_err());
                store
                    .conn
                    .execute(
                        r#"DELETE FROM "_norn_payload" WHERE "hash"=?1"#,
                        params![hash],
                    )
                    .expect("remove fixture payload");
                assert!(store.export_record(2).is_err());
            }
    }

    proptest::proptest! {
        #![proptest_config(proptest::test_runner::Config::with_cases(4))]
        #[test]
            fn references_cannot_hide_payload_bytes_from_history_budgets(width in 10_000usize..14_000) {
                let (store, _) = result_store(width);
                let limits = crate::reactive::ReactiveLimits {
                    max_candidate_bytes_per_commit: 1024,
                    ..crate::reactive::ReactiveLimits::from_profile(
                        &norn_ir::ResourceLimitProfile::norn_limits_v1(),
                    )
                };
                let mut budget = crate::reactive::DecodeBudget::new(&limits);
                assert!(
                    store
                        .read()
                        .ledger_page_with_budget(0, 1, &mut budget)
                        .expect("budget")
                        .is_none()
                );
                let bytes = crate::export::record_decode_bytes(&store.conn, 2)
                    .expect("logical bytes")
                    .expect("journal record");
                assert!(bytes > 400_000);
                store
                    .conn
                    .execute(
                        r#"DELETE FROM "_norn_export_payload" WHERE "commit_seq"=2"#,
                        &[],
                    )
                    .expect("remove length index");
                assert!(
                    store.export_record(2).is_err(),
                    "missing length bindings must refuse before loading bodies"
                );
            }
    }
    proptest::proptest! {
        #![proptest_config(proptest::test_runner::Config::with_cases(4))]
        #[test]
            fn result_references_must_match_the_commands_world(width in 10_000usize..14_000) {
                let (store, outcome) = result_store(width);
                let other = encode_result(&store.conn, "org_demo/dev", "other", &outcome)
                    .expect("valid other-world reference");
                store
                    .conn
                    .execute(
                        r#"UPDATE "_norn_run" SET "outcome"=?1 WHERE "command_id"='read-1'"#,
                        params![other],
                    )
                    .expect("substitute fixture reference");
                assert!(store.read().runs("read-1").is_err());
            }
    }

    proptest::proptest! {
        #![proptest_config(proptest::test_runner::Config::with_cases(4))]
        #[test]
            fn journal_sequence_is_bound_before_decoding_referenced_content(width in 10_000usize..14_000) {
                let (store, _) = result_store(width);
                let encoded: String = store
                    .conn
                    .query_row(
                        r#"SELECT "record" FROM "_norn_export_journal" WHERE "commit_seq"=2"#,
                        &[],
                        |row| row.get(0),
                    )
                    .expect("packed record");
                let mut packed: Packed =
                    serde_json::from_str(encoded.strip_prefix(PREFIX).expect("version prefix"))
                        .expect("packed manifest");
                packed.inline = "not JSON".to_owned();
                let encoded = format!(
                    "{PREFIX}{}",
                    serde_json::to_string(&packed).expect("fixture")
                );
                assert!(
                    matches!(
                        decode_export(&store.conn, &encoded, 1),
                        Err(CellError::LedgerCorrupt { .. })
                    ),
                    "foreign row must refuse before parsing inline JSON"
                );
                assert!(
                    matches!(
                        decode_export(&store.conn, &encoded, 2),
                        Err(CellError::Json(_))
                    ),
                    "matching sequence reaches the intentionally malformed inline JSON"
                );
            }
    }

    proptest::proptest! {
        #![proptest_config(proptest::test_runner::Config::with_cases(5))]
        #[test]
            fn local_reference_envelopes_preserve_the_admitted_json_nesting_depth(depth in 1usize..=76) {
                let mut store =
                    HostStore::open_in_memory(Model::from_definitions(&[], &[]).expect("model"))
                        .expect("store");
                let mut nested = Value::Bool(true);
                for _ in 0..depth {
                    nested = Value::Array(vec![nested]);
                }
                let mut input = batch("nested");
                input
                    .events
                    .push(norn_ir::runtime_object! { "type" => "nested", "body" => nested });
                store.commit(&input).expect("nested event commits");
                let record = store
                    .export_record(1)
                    .expect("nested journal decodes")
                    .expect("record");
                assert_eq!(record.batch, input);
                assert_eq!(record.entries[0].event, record.batch.events[0]);
            }
    }

    proptest::proptest! {
        #![proptest_config(proptest::test_runner::Config::with_cases(4))]
        #[test]
            fn export_rebuild_interns_results_again_without_expanding_stored_copies(width in 10_000usize..14_000) {
                let (store, outcome) = result_store(width);
                let records = (1..=2)
                    .map(|seq| store.export_record(seq).expect("export").expect("record"))
                    .collect::<Vec<_>>();
                let rebuilt = HostStore::rebuild_export_history(
                    crate::engine::NativeEngine::open_in_memory().expect("engine"),
                    &records,
                    &records[1].hash().expect("head hash"),
                )
                .expect("verified replay");
                assert_eq!(
                    rebuilt.read().runs("read-1").expect("restored runs")[0].outcome,
                    outcome
                );
                let body = canonical_json(&outcome).expect("body");
                let count: i64 = rebuilt
                    .conn
                    .query_row(
                        r#"SELECT COUNT(*) FROM "_norn_payload" WHERE "body"=?1"#,
                        params![body],
                        |row| row.get(0),
                    )
                    .expect("body copies");
                assert_eq!(count, 1);
                let raw: String = rebuilt
                    .conn
                    .query_row(
                        r#"SELECT "outcome" FROM "_norn_run" WHERE "command_id"='read-1'"#,
                        &[],
                        |row| row.get(0),
                    )
                    .expect("stored outcome");
                assert!(raw.starts_with(PREFIX));
            }
    }

    proptest::proptest! {
        #![proptest_config(proptest::test_runner::Config::with_cases(5))]
        #[test]
            fn decomposed_scope_preserves_the_existing_nfc_journal_behavior(prefix in "[a-z]{0,20}") {
                let mut store =
                    HostStore::open_in_memory(Model::from_definitions(&[], &[]).expect("model"))
                        .expect("store");
                let scoped = format!("org_{prefix}e\u{301}/dev"); let scope=scoped.as_str();
                store.bind("scope", scope).expect("binding");
                let mut input = batch("unicode-scope");
                input.scope = scope.to_owned();
                input
                    .events
                    .push(norn_ir::runtime_object! { "type" => "unicode.scope" });
                store.commit(&input).expect("existing scope commits");
                let record = store
                    .export_record(1)
                    .expect("normalized journal decodes")
                    .expect("record");
                assert_eq!(record.batch.scope, format!("org_{prefix}é/dev"));
                assert_eq!(
                    record.batch.scope,
                    normalized(scope).expect("canonical scope")
                );
                store.read().verify_ledger().expect("unchanged chain");
            }
    }

    proptest::proptest! {
        #![proptest_config(proptest::test_runner::Config::with_cases(4))]
        #[test]
            fn missing_ledger_bindings_refuse_without_reinterpreting_legacy_lookalikes(width in 10_000usize..14_000) {
                let (store, _) = result_store(width);
                store
                    .conn
                    .execute(r#"DELETE FROM "_norn_ledger_payload" WHERE "seq"=1"#, &[])
                    .expect("remove fixture index");
                assert!(store.read().ledger(0).is_err());
                let mut legacy =
                    HostStore::open_in_memory(Model::from_definitions(&[], &[]).expect("model"))
                        .expect("store");
                let mut input = batch("literal-marker");
                input.events.push(norn_ir::runtime_object! { "type" => "command.result", "result" => norn_ir::runtime_object! { "$nornPayload" => "literal-user-data" } });
                legacy.commit(&input).expect("literal event");
                assert_eq!(
                    legacy
                        .read()
                        .ledger(0)
                        .expect("literal event remains readable")[0]
                        .event,
                    input.events[0]
                );
            }
    }
    proptest::proptest! {
        #![proptest_config(proptest::test_runner::Config::with_cases(5))]
        #[test]
            fn scoped_payloads_refuse_a_foreign_batch_without_partial_writes(width in 2000usize..5000) {
                let mut store =
                    HostStore::open_in_memory(Model::from_definitions(&[], &[]).expect("model"))
                        .expect("store");
                store.bind("scope", "org_demo/dev").expect("binding");
                let mut input = batch("foreign-scope");
                input.scope = "org_other/dev".to_owned();
                input.events.push(norn_ir::runtime_object! { "type" => "command.result", "result" => norn_ir::runtime_object! { "body" => "x".repeat(width) } });
                assert!(store.commit(&input).is_err());
                assert_eq!(
                    store.read().verify_ledger().expect("unchanged ledger").seq,
                    0
                );
                let rows: i64 = store
                    .conn
                    .query_row(r#"SELECT COUNT(*) FROM "_norn_payload""#, &[], |row| {
                        row.get(0)
                    })
                    .expect("content count");
                assert_eq!(rows, 0);
            }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
#[allow(clippy::expect_used, reason = "canonical body equivalence")]
mod body_tests {
    use super::*;
    use proptest::prelude::*;

    fn values() -> impl Strategy<Value = Value> {
        let leaf = prop_oneof![
            Just(Value::Null),
            any::<bool>().prop_map(Value::Bool),
            (-10_000i64..10_000, 0u32..1_000).prop_map(|(n, fraction)| {
                Value::from_json_text(format!("{n}.{fraction:03}")).expect("decimal")
            }),
            "[a-zA-Z0-9 \"\\\\\u{7f}\u{e9}\u{301}\u{1f600}\n\t]{0,8}".prop_map(Value::String),
        ];
        leaf.prop_recursive(4, 64, 6, |inner| {
            prop_oneof![
                prop::collection::vec(inner.clone(), 0..6).prop_map(Value::Array),
                prop::collection::btree_map("[a-z\u{e9}\u{301}\"_]{0,4}", inner, 0..6)
                    .prop_map(Value::Object),
            ]
        })
    }

    fn agrees(body: &Body, value: &Value) -> bool {
        let direct = canonical_json(value);
        let own = match &direct {
            Ok(text) => *text == body.text,
            Err(_) => true,
        };
        own && match value {
            Value::Object(object) => object
                .values()
                .zip(&body.children)
                .all(|(value, body)| agrees(body, value)),
            Value::Array(values) => values
                .iter()
                .zip(&body.children)
                .all(|(value, body)| agrees(body, value)),
            Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => true,
        }
    }

    proptest! {
        /// Every node's composed body is byte-for-byte its Norn1 canonical
        /// JSON, keys needing NFC and escapes included.
        #[test]
        fn composed_bodies_equal_canonical_json(value in values()) {
            match bodies(&value) {
                Ok(body) => prop_assert!(agrees(&body, &value)),
                Err(_) => prop_assert!(canonical_json(&value).is_err()),
            }
        }

        /// INGEST-PACK-ONE-PASS-1: every node's span of the canonical text
        /// is its composed body, with the members the parsed text has.
        #[test]
        fn spans_are_composed_bodies(value in values()) {
            if let Ok(text) = canonical_json(&value) {
                let parsed: Value = serde_json::from_str(&text).expect("canonical text parses");
                let body = bodies(&parsed).expect("canonical text composes");
                let tree = spans(&text);
                prop_assert!(tree.is_some_and(|tree| spans_agree(&text, &tree, &body, &parsed)));
            }
        }
    }
}
