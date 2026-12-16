#![doc = " Core v2/v3 cell system tables and sparse marking storage helpers."]

use std::collections::{BTreeMap, BTreeSet};

use crate::engine::{SqlEngine, SqlRow, params, params_ref};
use crate::error::CellError;

#[doc = " Canonical store format tag recorded in `_norn_meta` and ledger events."]
pub const STORE_FORMAT: &str = "norn.cell.store/8";
#[doc = " Previous-hash of the first ledger entry."]
pub const GENESIS_HASH: &str = "0000000000000000000000000000000000000000000000000000000000000000";

macro_rules! table_consts { ($($name:ident = $val:literal;)*) => { $(pub(crate) const $name: &str = $val;)* }; }

table_consts! {
    FACT_VALUES = "_norn_fact_values";
    LEDGER = "_norn_ledger";
    RECEIPT = "_norn_receipt";
    OUTBOX = "_norn_outbox";
    OUTBOX_RECORD = "_norn_outbox_record";
    PERFORM_CLAIM = "_norn_perform_claim";
    TIMER = "_norn_timer";
    RUN = "_norn_run";
    INBOX = "_norn_inbox";
    VERSIONS = "_norn_version";
    LINK_VERSIONS = "_norn_link_version";
    LINK_CREATION = "_norn_link_creation";
    LINK_MARKINGS = "_norn_link_markings";
    META = "_norn_meta";
    DEFINITION_VERSION = "_norn_definition_version";
    DEFINITION_REGISTRY = "_norn_definition_registry";
    DEFINITION_ADMISSION_RECEIPT = "_norn_definition_admission_receipt";
    DEFINITION_ACTIVE = "_norn_definition_active";
    MARKING_CURRENT = "_norn_marking_current";
    MARKING_SUBJECT = "_norn_marking_subject";
    MARKING_OCCURRENCE = "";
    MARKING_VERSION = "_norn_marking_version";
    MARKING_SNAPSHOT = "_norn_marking_snapshot";
    MARKING_CURRENT_NONEMPTY = "_norn_marking_current_nonempty";
    MARKING_VERSION_NONEMPTY = "_norn_marking_version_nonempty";
    MERKLE_NODE = "_norn_merkle_node";
    PACK_DICT = "_norn_pack_dict";
    NORM_KEY = "_norn_norm_key";
}

pub(crate) const EVENT_KIND_QTY_TRANSITION: i64 = 1;
pub(crate) const EVENT_KIND_QTY_REVERSE: i64 = 2;
pub(crate) const EVENT_KIND_FACT_CREATED: i64 = 3;
pub(crate) const EVENT_KIND_FACT_DELETED: i64 = 4;

#[doc = " Extracted scalar index fields for a canonical ledger event payload."]
#[derive(Debug, Default)]
pub(crate) struct LedgerEventIndex<'a> {
    pub(crate) event_kind: Option<i64>,
    pub(crate) qty_ledger: Option<&'a str>,
    pub(crate) qty_original_id: Option<&'a str>,
    pub(crate) fact_type: Option<&'a str>,
    pub(crate) fact_key: Option<&'a str>,
}

#[doc = " Extract typed scalar index columns from an event payload so SQLite queries"]
#[doc = " and partial indexes never invoke `json_extract()` over compressed event blobs."]
pub(crate) fn classify_ledger_event(event: &norn_ir::RuntimeValue) -> LedgerEventIndex<'_> {
    if event.get("type").and_then(norn_ir::RuntimeValue::as_str) == Some("quantity.transition") {
        let req = event.get("request");
        let ledger = req
            .and_then(|r| r.get("ledgerId"))
            .and_then(norn_ir::RuntimeValue::as_str);
        let op = req.and_then(|r| r.get("operation"));
        let is_reverse = op
            .and_then(|o| o.get("kind"))
            .and_then(norn_ir::RuntimeValue::as_str)
            == Some("reverse");
        let original_id = if is_reverse {
            op.and_then(|o| o.get("original_id"))
                .and_then(norn_ir::RuntimeValue::as_str)
        } else {
            None
        };
        return LedgerEventIndex {
            event_kind: Some(if is_reverse {
                EVENT_KIND_QTY_REVERSE
            } else {
                EVENT_KIND_QTY_TRANSITION
            }),
            qty_ledger: ledger,
            qty_original_id: original_id,
            fact_type: None,
            fact_key: None,
        };
    }
    if let Some(op) = event.get("op").and_then(norn_ir::RuntimeValue::as_str)
        && matches!(op, "created" | "deleted")
    {
        let key = event.get("key");
        return LedgerEventIndex {
            event_kind: Some(if op == "created" {
                EVENT_KIND_FACT_CREATED
            } else {
                EVENT_KIND_FACT_DELETED
            }),
            qty_ledger: None,
            qty_original_id: None,
            fact_type: key
                .and_then(|k| k.get("objectType"))
                .and_then(norn_ir::RuntimeValue::as_str),
            fact_key: key
                .and_then(|k| k.get("key"))
                .and_then(norn_ir::RuntimeValue::as_str),
        };
    }
    LedgerEventIndex::default()
}

pub(crate) struct MarkingSlot<'a> {
    pub(crate) world: &'a str,
    pub(crate) object_type: &'a str,
    pub(crate) subject: i64,
    pub(crate) property: &'a str,
    pub(crate) version: i64,
}

pub(crate) struct MarkingTarget<'a> {
    pub(crate) world: &'a str,
    pub(crate) object_type: &'a str,
    pub(crate) key: &'a str,
    pub(crate) version: i64,
}

impl<'a> MarkingTarget<'a> {
    const fn slot(&self, subject: i64, property: &'a str) -> MarkingSlot<'a> {
        MarkingSlot {
            world: self.world,
            object_type: self.object_type,
            subject,
            property,
            version: self.version,
        }
    }
}

pub(crate) fn marking_subject<E: SqlEngine>(
    e: &E,
    world: &str,
    object_type: &str,
    id: &str,
) -> Result<Option<i64>, CellError> {
    e.query_optional(
        &format!("SELECT \"subject\" FROM \"{MARKING_SUBJECT}\" WHERE \"world\"=?1 AND \"object_type\"=?2 AND \"id\"=?3"),
        params![world, object_type, id],
        |row| row.get(0),
    )
}

pub(crate) fn ensure_marking_subject<E: SqlEngine>(
    e: &E,
    world: &str,
    object_type: &str,
    id: &str,
) -> Result<i64, CellError> {
    e.execute(
        &format!("INSERT INTO \"{MARKING_SUBJECT}\" (\"world\",\"object_type\",\"id\") VALUES (?1,?2,?3) ON CONFLICT (\"world\",\"object_type\",\"id\") DO NOTHING"),
        params![world, object_type, id],
    )?;
    marking_subject(e, world, object_type, id)?
        .ok_or_else(|| CellError::Engine("marking subject was not retained".to_owned()))
}

pub(crate) fn has_marking_snapshot<E: SqlEngine>(
    e: &E,
    world: &str,
    object_type: &str,
    id: &str,
    version: i64,
    current: bool,
) -> Result<bool, CellError> {
    Ok(e.query_optional(
        &format!("SELECT 1 FROM \"{MARKING_SNAPSHOT}\" WHERE \"world\"=?1 AND \"object_type\"=?2 AND \"id\"=?3 AND \"version\"=?4 AND \"is_current\"=?5"),
        params![world, object_type, id, version, i64::from(current)],
        |row| row.get::<i64>(0),
    )?.is_some())
}

pub(crate) fn query_marking_slot<E: SqlEngine>(
    e: &E,
    current: bool,
    s: &MarkingSlot<'_>,
) -> Result<Option<String>, CellError> {
    let table = if current {
        MARKING_CURRENT
    } else {
        MARKING_VERSION
    };
    e.query_optional(
        &format!("SELECT \"markings\" FROM \"{table}\" WHERE \"world\"=?1 AND \"object_type\"=?2 AND \"subject\"=?3 AND \"property\"=?4 AND \"version\"=?5"),
        params![s.world, s.object_type, s.subject, s.property, s.version],
        |row| row.get(0),
    )
}

fn upsert_marking_slot<E: SqlEngine>(
    e: &E,
    current: bool,
    s: &MarkingSlot<'_>,
    encoded: &str,
) -> Result<(), CellError> {
    let sql = if current {
        format!(
            "INSERT INTO \"{MARKING_CURRENT}\" (\"world\",\"object_type\",\"subject\",\"property\",\"version\",\"markings\") VALUES (?1,?2,?3,?4,?5,?6) ON CONFLICT (\"world\",\"object_type\",\"subject\",\"property\") DO UPDATE SET \"version\"=excluded.\"version\",\"markings\"=excluded.\"markings\""
        )
    } else {
        format!(
            "INSERT INTO \"{MARKING_VERSION}\" (\"world\",\"object_type\",\"subject\",\"property\",\"version\",\"markings\") VALUES (?1,?2,?3,?4,?5,?6) ON CONFLICT (\"world\",\"object_type\",\"subject\",\"property\",\"version\") DO UPDATE SET \"markings\"=excluded.\"markings\""
        )
    };
    e.execute(
        &sql,
        params![
            s.world,
            s.object_type,
            s.subject,
            s.property,
            s.version,
            encoded
        ],
    )
}

fn delete_current_slot<E: SqlEngine>(
    e: &E,
    t: &MarkingTarget<'_>,
    subject: i64,
    property: &str,
) -> Result<(), CellError> {
    e.execute(
        &format!("DELETE FROM \"{MARKING_CURRENT}\" WHERE \"world\"=?1 AND \"object_type\"=?2 AND \"subject\"=?3 AND \"property\"=?4"),
        params![t.world, t.object_type, subject, property],
    )
}

fn adjust_snapshot_nonempty_slots<E: SqlEngine>(
    e: &E,
    t: &MarkingTarget<'_>,
    current: bool,
    delta: i64,
) -> Result<(), CellError> {
    e.execute(
        &format!("UPDATE \"{MARKING_SNAPSHOT}\" SET \"nonempty_slots\"=\"nonempty_slots\"+?1 WHERE \"world\"=?2 AND \"object_type\"=?3 AND \"id\"=?4 AND \"version\"=?5 AND \"is_current\"=?6"),
        params![delta, t.world, t.object_type, t.key, t.version, i64::from(current)],
    )
}

fn upsert_snapshot_increment<E: SqlEngine>(
    e: &E,
    t: &MarkingTarget<'_>,
    current: bool,
) -> Result<(), CellError> {
    if current {
        e.execute_ref(
            &format!("DELETE FROM \"{MARKING_SNAPSHOT}\" WHERE \"world\"=?1 AND \"object_type\"=?2 AND \"id\"=?3 AND \"version\"!=?4 AND \"is_current\"=1"),
            params_ref![t.world, t.object_type, t.key, t.version],
        )?;
    }
    e.execute_ref(
        &format!("INSERT INTO \"{MARKING_SNAPSHOT}\" (\"world\",\"object_type\",\"id\",\"version\",\"is_current\",\"nonempty_slots\") VALUES (?1,?2,?3,?4,?5,1) ON CONFLICT (\"world\",\"object_type\",\"id\",\"version\",\"is_current\") DO UPDATE SET \"nonempty_slots\"=\"nonempty_slots\"+1"),
        params_ref![t.world, t.object_type, t.key, t.version, i64::from(current)],
    )
}

pub(crate) fn write_nonempty_marking_slot<E: SqlEngine>(
    e: &E,
    current: bool,
    t: &MarkingTarget<'_>,
    subject: i64,
    property: &str,
    encoded: &str,
) -> Result<(), CellError> {
    let slot = t.slot(subject, property);
    let was_nonempty = query_marking_slot(e, current, &slot)?.is_some_and(|raw| raw != "[]");
    upsert_marking_slot(e, current, &slot, encoded)?;
    if !was_nonempty {
        upsert_snapshot_increment(e, t, current)?;
    }
    Ok(())
}

pub(crate) fn persist_sparse_marking_rows<E: SqlEngine>(
    e: &E,
    t: &MarkingTarget<'_>,
    existing_subject: Option<i64>,
    existing_current: &BTreeSet<String>,
    markings: &BTreeMap<String, BTreeSet<String>>,
    always_write_snapshot: bool,
) -> Result<(), CellError> {
    if let Some(subject) = existing_subject {
        for property in existing_current
            .iter()
            .filter(|p| !markings.contains_key(*p))
        {
            delete_current_slot(e, t, subject, property)?;
        }
    }
    if markings.is_empty() && !always_write_snapshot {
        if existing_subject.is_some() || t.version > 1 {
            e.execute_ref(
                &format!("DELETE FROM \"{MARKING_SNAPSHOT}\" WHERE \"world\"=?1 AND \"object_type\"=?2 AND \"id\"=?3 AND \"is_current\"=1"),
                params_ref![t.world, t.object_type, t.key],
            )?;
        }
        return Ok(());
    }
    if !markings.is_empty() {
        let subject = match existing_subject {
            Some(s) => s,
            None => ensure_marking_subject(e, t.world, t.object_type, t.key)?,
        };
        for (property, labels) in markings {
            let encoded = serde_json::to_string(labels).map_err(CellError::Json)?;
            let slot = t.slot(subject, property);
            upsert_marking_slot(e, true, &slot, &encoded)?;
            upsert_marking_slot(e, false, &slot, &encoded)?;
        }
    }
    let nonempty = i64::try_from(markings.len())
        .map_err(|_err| CellError::OutOfRange("marking slot count"))?;
    e.execute_ref(
        &format!("DELETE FROM \"{MARKING_SNAPSHOT}\" WHERE \"world\"=?1 AND \"object_type\"=?2 AND \"id\"=?3 AND \"is_current\"=1"),
        params_ref![t.world, t.object_type, t.key],
    )?;
    for is_current in [1_i64, 0_i64] {
        e.execute_ref(
            &format!("INSERT INTO \"{MARKING_SNAPSHOT}\" (\"world\",\"object_type\",\"id\",\"version\",\"is_current\",\"nonempty_slots\") VALUES (?1,?2,?3,?4,?5,?6)"),
            params_ref![t.world, t.object_type, t.key, t.version, is_current, nonempty],
        )?;
    }
    Ok(())
}

pub(crate) fn apply_sparse_declassification<E: SqlEngine>(
    e: &E,
    t: &MarkingTarget<'_>,
    property: &str,
    remove: &[String],
) -> Result<(), CellError> {
    let invalid = || {
        CellError::MarkingDeclassificationInvalid(
            "a requested marking is duplicated or is not effective on the property".to_owned(),
        )
    };
    let Some(subject) = marking_subject(e, t.world, t.object_type, t.key)? else {
        return Err(invalid());
    };
    let slot = t.slot(subject, property);
    let mut labels: BTreeSet<String> = query_marking_slot(e, true, &slot)?
        .map(|encoded| serde_json::from_str(&encoded).map_err(CellError::Json))
        .transpose()?
        .unwrap_or_default();
    let distinct: BTreeSet<_> = remove.iter().collect();
    if distinct.len() != remove.len() || remove.iter().any(|m| !labels.contains(m)) {
        return Err(invalid());
    }
    for m in remove {
        labels.remove(m);
    }
    if labels.is_empty() {
        delete_current_slot(e, t, subject, property)?;
        adjust_snapshot_nonempty_slots(e, t, true, -1)
    } else {
        upsert_marking_slot(
            e,
            true,
            &slot,
            &serde_json::to_string(&labels).map_err(CellError::Json)?,
        )
    }
}

#[doc = " Core v2/v3 system DDL in application order."]
pub const SYSTEM_DDL: &[&str] = &[
    r#"CREATE TABLE IF NOT EXISTS "_norn_clock" ("id" INTEGER NOT NULL PRIMARY KEY CHECK ("id"=1), "logical_time" INTEGER NOT NULL, "commit_seq" INTEGER NOT NULL, "receipt_hash" TEXT NOT NULL)"#,
    r#"INSERT OR IGNORE INTO "_norn_clock" ("id","logical_time","commit_seq","receipt_hash") VALUES (1,0,0,'')"#,
    r#"CREATE TABLE IF NOT EXISTS "_norn_quantity_ledger" ("world" TEXT NOT NULL, "ledger" TEXT NOT NULL, "version" INTEGER NOT NULL, "pack" TEXT NOT NULL, "unrestricted" TEXT NOT NULL, "defined_at" INTEGER NOT NULL, PRIMARY KEY ("world", "ledger"))"#,
    r#"CREATE TABLE IF NOT EXISTS "_norn_quantity_balance" ("world" TEXT NOT NULL, "ledger" TEXT NOT NULL, "account" TEXT NOT NULL, "unit" TEXT NOT NULL, "layer" TEXT NOT NULL, "posted" TEXT NOT NULL, "held" TEXT NOT NULL, "version" INTEGER NOT NULL, PRIMARY KEY ("world", "ledger", "account", "unit", "layer"))"#,
    r#"CREATE TABLE IF NOT EXISTS "_norn_quantity_history" ("world" TEXT NOT NULL, "ledger" TEXT NOT NULL, "account" TEXT NOT NULL, "unit" TEXT NOT NULL, "layer" TEXT NOT NULL, "posted" TEXT NOT NULL, "held" TEXT NOT NULL, "version" INTEGER NOT NULL, "commit_seq" INTEGER NOT NULL, PRIMARY KEY ("world", "ledger", "account", "unit", "layer", "version"))"#,
    r#"CREATE INDEX IF NOT EXISTS "_norn_quantity_history/commit_seq" ON "_norn_quantity_history" ("commit_seq", "world", "ledger", "account", "unit", "layer", "version")"#,
    r#"CREATE TABLE IF NOT EXISTS "_norn_quantity_reservation" ("world" TEXT NOT NULL, "ledger" TEXT NOT NULL, "id" TEXT NOT NULL, "record" TEXT NOT NULL, "version" INTEGER NOT NULL, "commit_seq" INTEGER NOT NULL, "created_at" INTEGER NOT NULL, PRIMARY KEY ("world", "ledger", "id"))"#,
    r#"CREATE TABLE IF NOT EXISTS "_norn_quantity_posting" ("world" TEXT NOT NULL, "ledger" TEXT NOT NULL, "id" TEXT NOT NULL, "record" TEXT NOT NULL, "reverses" TEXT, "version" INTEGER NOT NULL, "commit_seq" INTEGER NOT NULL, PRIMARY KEY ("world", "ledger", "id"))"#,
    r#"CREATE UNIQUE INDEX IF NOT EXISTS "_norn_quantity_posting/reversal" ON "_norn_quantity_posting" ("world", "ledger", "reverses")"#,
    r#"CREATE INDEX IF NOT EXISTS "_norn_quantity_posting/commit_seq" ON "_norn_quantity_posting" ("commit_seq", "world", "ledger", "id")"#,
    r#"CREATE TABLE IF NOT EXISTS "_norn_meta" ("key" TEXT NOT NULL PRIMARY KEY, "value" TEXT NOT NULL)"#,
    r#"CREATE TABLE IF NOT EXISTS "_norn_ledger" ("seq" INTEGER NOT NULL PRIMARY KEY, "commit_seq" INTEGER NOT NULL, "world" TEXT NOT NULL, "event" TEXT NOT NULL, "prev_hash" TEXT NOT NULL, "hash" TEXT NOT NULL, "event_kind" INTEGER, "qty_ledger" TEXT, "qty_original_id" TEXT, "fact_type" TEXT, "fact_key" TEXT)"#,
    r#"CREATE INDEX IF NOT EXISTS "_norn_ledger/commit" ON "_norn_ledger" ("commit_seq")"#,
    r#"CREATE INDEX IF NOT EXISTS "_norn_ledger/quantity_latest" ON "_norn_ledger" ("world", "qty_ledger", "seq" DESC) WHERE "event_kind" IN (1, 2)"#,
    r#"CREATE INDEX IF NOT EXISTS "_norn_ledger/quantity_reversal" ON "_norn_ledger" ("world", "qty_ledger", "qty_original_id") WHERE "event_kind" = 2"#,
    r#"CREATE INDEX IF NOT EXISTS "_norn_ledger/fact_lifecycle" ON "_norn_ledger" ("world", "fact_type", "fact_key", "commit_seq") WHERE "event_kind" IN (3, 4)"#,
    r#"CREATE TABLE IF NOT EXISTS "_norn_receipt" ("commit_seq" INTEGER NOT NULL PRIMARY KEY, "world" TEXT NOT NULL, "idempotency_key" TEXT, "request_hash" TEXT NOT NULL, "receipt" TEXT NOT NULL, "receipt_hash" TEXT NOT NULL, "first_event_seq" INTEGER, "has_quantity" INTEGER NOT NULL DEFAULT 0)"#,
    r#"CREATE INDEX IF NOT EXISTS "_norn_receipt/quantity_boundary" ON "_norn_receipt" ("first_event_seq") WHERE "has_quantity" = 1"#,
    r#"CREATE UNIQUE INDEX IF NOT EXISTS "_norn_receipt/idempotency" ON "_norn_receipt" ("world", "idempotency_key")"#,
    r#"CREATE TABLE IF NOT EXISTS "_norn_outbox" ("command_id" TEXT NOT NULL PRIMARY KEY, "position" INTEGER NOT NULL, "generation" INTEGER NOT NULL, "commit_seq" INTEGER NOT NULL, "idempotency_key" TEXT NOT NULL, "deadline" INTEGER, "command" TEXT NOT NULL, "result" TEXT, "consumed_commit_seq" INTEGER, "queue" TEXT NOT NULL DEFAULT 'fifo' CHECK ("queue" IN ('fifo', 'parked')))"#,
    r#"CREATE UNIQUE INDEX IF NOT EXISTS "_norn_outbox/position" ON "_norn_outbox" ("position")"#,
    r#"CREATE INDEX IF NOT EXISTS "_norn_outbox/queue" ON "_norn_outbox" ("queue", "position") WHERE "consumed_commit_seq" IS NULL"#,
    crate::outbox_ledger::DDL,
    r#"CREATE TABLE IF NOT EXISTS "_norn_perform_claim" ("command_id" TEXT NOT NULL, "generation" INTEGER NOT NULL, "commit_seq" INTEGER NOT NULL, PRIMARY KEY ("command_id", "generation"))"#,
    r#"CREATE TABLE IF NOT EXISTS "_norn_timer" ("timer_id" TEXT NOT NULL PRIMARY KEY, "due" INTEGER NOT NULL, "timer" TEXT NOT NULL, "commit_seq" INTEGER NOT NULL)"#,
    r#"CREATE INDEX IF NOT EXISTS "_norn_timer/due" ON "_norn_timer" ("due", "timer_id")"#,
    r#"CREATE INDEX IF NOT EXISTS "_norn_timer/quantity_due" ON "_norn_timer" ("due", "timer_id") WHERE "timer_id">='norn.quantity.expiry/' AND "timer_id"<'norn.quantity.expiry0'"#,
    r#"CREATE INDEX IF NOT EXISTS "_norn_timer/ordinary_due" ON "_norn_timer" ("due", "timer_id") WHERE "timer_id"<'norn.quantity.expiry/' OR "timer_id">='norn.quantity.expiry0'"#,
    r#"CREATE TABLE IF NOT EXISTS "_norn_run" ("command_id" TEXT NOT NULL, "generation" INTEGER NOT NULL, "attempt" INTEGER NOT NULL, "outcome" TEXT NOT NULL, "consumed_commit_seq" INTEGER, PRIMARY KEY ("command_id", "generation", "attempt"))"#,
    r#"CREATE TABLE IF NOT EXISTS "_norn_inbox" ("position" INTEGER NOT NULL PRIMARY KEY, "observation_id" TEXT NOT NULL, "observed" TEXT NOT NULL, "consumed_commit_seq" INTEGER)"#,
    r#"CREATE UNIQUE INDEX IF NOT EXISTS "_norn_inbox/id" ON "_norn_inbox" ("observation_id")"#,
    r#"CREATE TABLE IF NOT EXISTS "_norn_version" ("world" TEXT NOT NULL, "root_type" TEXT NOT NULL, "id" TEXT NOT NULL, "version" INTEGER NOT NULL, PRIMARY KEY ("world", "root_type", "id"))"#,
    r#"CREATE TABLE IF NOT EXISTS "_norn_link_version" ("world" TEXT NOT NULL, "link_table" TEXT NOT NULL, "source" TEXT NOT NULL, "target" TEXT NOT NULL, "link" TEXT NOT NULL, "source_type" TEXT NOT NULL, "target_type" TEXT NOT NULL, "version" INTEGER NOT NULL, PRIMARY KEY ("world", "link_table", "source", "target"))"#,
    r#"CREATE INDEX IF NOT EXISTS "_norn_link_version/source_order" ON "_norn_link_version" ("world", "source", "link_table", "target", "link", "source_type", "target_type")"#,
    r#"CREATE INDEX IF NOT EXISTS "_norn_link_version/target_order" ON "_norn_link_version" ("world", "target", "link_table", "source", "link", "source_type", "target_type")"#,
    r#"CREATE INDEX IF NOT EXISTS "_norn_link_version/source_link_order" ON "_norn_link_version" ("world", "source", "link", "link_table", "target", "source_type", "target_type")"#,
    r#"CREATE INDEX IF NOT EXISTS "_norn_link_version/target_link_order" ON "_norn_link_version" ("world", "target", "link", "link_table", "source", "source_type", "target_type")"#,
    r#"CREATE TABLE IF NOT EXISTS "_norn_link_creation" ("world" TEXT NOT NULL, "link_table" TEXT NOT NULL, "source" TEXT NOT NULL, "target" TEXT NOT NULL, "created_commit" INTEGER, "creation_version" INTEGER, PRIMARY KEY ("world", "link_table", "source", "target"))"#,
    r#"CREATE TABLE IF NOT EXISTS "_norn_link_markings" ("world" TEXT NOT NULL, "link_table" TEXT NOT NULL, "source" TEXT NOT NULL, "target" TEXT NOT NULL, "markings" TEXT NOT NULL, PRIMARY KEY ("world", "link_table", "source", "target"))"#,
    r#"CREATE TABLE IF NOT EXISTS "_norn_definition_version" ("version" INTEGER NOT NULL PRIMARY KEY, "receipt_sha256" TEXT NOT NULL, "canonical_set" TEXT NOT NULL, "model_hash" TEXT NOT NULL, "ddl_hash" TEXT NOT NULL, "installed_at" INTEGER NOT NULL, "commit_seq" INTEGER NOT NULL)"#,
    r#"CREATE UNIQUE INDEX IF NOT EXISTS "_norn_definition_version/commit" ON "_norn_definition_version" ("commit_seq")"#,
    r#"CREATE TABLE IF NOT EXISTS "_norn_definition_registry" ("version" INTEGER NOT NULL PRIMARY KEY, "registry" TEXT NOT NULL)"#,
    r#"CREATE TABLE IF NOT EXISTS "_norn_definition_admission_receipt" ("version" INTEGER NOT NULL PRIMARY KEY, "receipt" TEXT NOT NULL)"#,
    r#"CREATE TABLE IF NOT EXISTS "_norn_definition_active" ("id" INTEGER NOT NULL PRIMARY KEY, "version" INTEGER NOT NULL)"#,
    r#"CREATE TABLE IF NOT EXISTS "_norn_fact_values" ("world" TEXT NOT NULL, "root_type" TEXT NOT NULL, "object_type" TEXT NOT NULL, "id" TEXT NOT NULL, "version" INTEGER NOT NULL, "commit_seq" INTEGER NOT NULL, "snapshot" TEXT NOT NULL, "hash" TEXT NOT NULL, PRIMARY KEY ("world", "root_type", "id", "version"))"#,
    r#"CREATE INDEX IF NOT EXISTS "_norn_fact_values/commit" ON "_norn_fact_values" ("world", "commit_seq", "root_type", "id", "version")"#,
    r#"CREATE INDEX IF NOT EXISTS "_norn_fact_values/key_frontier" ON "_norn_fact_values" ("world", "id", "commit_seq", "root_type", "version")"#,
    r#"CREATE INDEX IF NOT EXISTS "_norn_fact_values/root_frontier" ON "_norn_fact_values" ("world", "root_type", "commit_seq", "id", "version")"#,
    r#"CREATE TABLE IF NOT EXISTS "_norn_marking_subject" ("subject" INTEGER NOT NULL PRIMARY KEY, "world" TEXT NOT NULL, "object_type" TEXT NOT NULL, "id" TEXT NOT NULL)"#,
    r#"CREATE UNIQUE INDEX IF NOT EXISTS "_norn_marking_subject/identity" ON "_norn_marking_subject" ("world", "object_type", "id")"#,
    r#"CREATE TABLE IF NOT EXISTS "_norn_marking_current" ("world" TEXT NOT NULL, "object_type" TEXT NOT NULL, "subject" INTEGER NOT NULL, "property" TEXT NOT NULL, "version" INTEGER NOT NULL, "markings" TEXT NOT NULL, PRIMARY KEY ("world", "object_type", "subject", "property"))"#,
    r#"CREATE TABLE IF NOT EXISTS "_norn_marking_version" ("world" TEXT NOT NULL, "object_type" TEXT NOT NULL, "subject" INTEGER NOT NULL, "property" TEXT NOT NULL, "version" INTEGER NOT NULL, "markings" TEXT NOT NULL, PRIMARY KEY ("world", "object_type", "subject", "property", "version"))"#,
    r#"CREATE TABLE IF NOT EXISTS "_norn_marking_snapshot" ("world" TEXT NOT NULL, "object_type" TEXT NOT NULL, "id" TEXT NOT NULL, "version" INTEGER NOT NULL, "is_current" INTEGER NOT NULL, "nonempty_slots" INTEGER NOT NULL DEFAULT 0, PRIMARY KEY ("world", "object_type", "id", "version", "is_current"))"#,
    r#"CREATE INDEX IF NOT EXISTS "_norn_marking_current_nonempty" ON "_norn_marking_current" ("world", "object_type", "property") WHERE "markings" != '[]'"#,
    r#"CREATE INDEX IF NOT EXISTS "_norn_marking_version_nonempty" ON "_norn_marking_version" ("world", "object_type", "property") WHERE "markings" != '[]'"#,
    r#"CREATE TABLE IF NOT EXISTS "_norn_merkle_node" ("level" INTEGER NOT NULL, "idx" INTEGER NOT NULL, "hash" BLOB NOT NULL, PRIMARY KEY ("level", "idx"))"#,
    r#"CREATE TABLE IF NOT EXISTS "_norn_pack_dict" ("dict_id" INTEGER NOT NULL PRIMARY KEY, "dict" BLOB NOT NULL)"#,
    r#"CREATE TABLE IF NOT EXISTS "_norn_norm_key" ("world" TEXT NOT NULL, "owner" TEXT NOT NULL, "key_name" TEXT NOT NULL, "id" TEXT NOT NULL, "scope" TEXT NOT NULL, "norm_tuple" TEXT NOT NULL, PRIMARY KEY ("world", "owner", "key_name", "id"))"#,
    r#"CREATE UNIQUE INDEX IF NOT EXISTS "_norn_norm_key/unique" ON "_norn_norm_key" ("world", "owner", "key_name", "scope", "norm_tuple")"#,
];

fn table_has_column<E: SqlEngine>(conn: &E, table: &str, column: &str) -> Result<bool, CellError> {
    let rows = conn.query(&format!("PRAGMA table_info(\"{table}\")"), params![])?;
    for raw in rows {
        if SqlRow(raw).get::<String>(1)? == column {
            return Ok(true);
        }
    }
    Ok(false)
}

fn upgrade_typed_index_columns<E: SqlEngine>(conn: &E) -> Result<(), CellError> {
    let has_ledger_kind = table_has_column(conn, LEDGER, "event_kind")?;
    if !has_ledger_kind {
        for col in [
            r#"ALTER TABLE "_norn_ledger" ADD COLUMN "event_kind" INTEGER"#,
            r#"ALTER TABLE "_norn_ledger" ADD COLUMN "qty_ledger" TEXT"#,
            r#"ALTER TABLE "_norn_ledger" ADD COLUMN "qty_original_id" TEXT"#,
            r#"ALTER TABLE "_norn_ledger" ADD COLUMN "fact_type" TEXT"#,
            r#"ALTER TABLE "_norn_ledger" ADD COLUMN "fact_key" TEXT"#,
            r#"DROP INDEX IF EXISTS "_norn_ledger/quantity_latest""#,
            r#"DROP INDEX IF EXISTS "_norn_ledger/quantity_reversal""#,
        ] {
            conn.execute_batch(col)?;
        }
        for raw in conn.query(
            &format!("SELECT \"seq\", \"event\" FROM \"{LEDGER}\" ORDER BY \"seq\""),
            params![],
        )? {
            let row = SqlRow(raw);
            let seq: i64 = row.get(0)?;
            let ev_text = crate::compression::decode_payload(conn, row.get_ref(1)?)?;
            if let Ok(val) = norn_ir::RuntimeValue::from_json_text(&ev_text) {
                let idx = classify_ledger_event(&val);
                if idx.event_kind.is_some() {
                    conn.execute_ref(
                        &format!("UPDATE \"{LEDGER}\" SET \"event_kind\"=?1, \"qty_ledger\"=?2, \"qty_original_id\"=?3, \"fact_type\"=?4, \"fact_key\"=?5 WHERE \"seq\"=?6"),
                        params_ref![idx.event_kind, idx.qty_ledger, idx.qty_original_id, idx.fact_type, idx.fact_key, seq],
                    )?;
                }
            }
        }
    }
    let has_receipt_qty = table_has_column(conn, RECEIPT, "has_quantity")?;
    if !has_receipt_qty {
        for col in [
            r#"ALTER TABLE "_norn_receipt" ADD COLUMN "first_event_seq" INTEGER"#,
            r#"ALTER TABLE "_norn_receipt" ADD COLUMN "has_quantity" INTEGER NOT NULL DEFAULT 0"#,
            r#"DROP INDEX IF EXISTS "_norn_receipt/quantity_boundary""#,
            r#"DROP INDEX IF EXISTS "_norn_receipt/quantity_group_boundary""#,
        ] {
            conn.execute_batch(col)?;
        }
        for raw in conn.query(
            &format!(
                "SELECT \"commit_seq\", \"receipt\" FROM \"{RECEIPT}\" ORDER BY \"commit_seq\""
            ),
            params![],
        )? {
            let row = SqlRow(raw);
            let commit_seq: i64 = row.get(0)?;
            let rec_text = crate::compression::decode_payload(conn, row.get_ref(1)?)?;
            if let Ok(body) = serde_json::from_str::<crate::store::ReceiptBody>(&rec_text) {
                let first_seq = i64::try_from(body.first_event_seq)
                    .map_err(|_err| CellError::OutOfRange("first_event_seq"))?;
                let has_qty = i64::from(body.quantity.is_some());
                conn.execute_ref(
                    &format!("UPDATE \"{RECEIPT}\" SET \"first_event_seq\"=?1, \"has_quantity\"=?2 WHERE \"commit_seq\"=?3"),
                    params_ref![first_seq, has_qty, commit_seq],
                )?;
            }
        }
    }
    Ok(())
}

pub(crate) fn init_core_tables<E: SqlEngine>(conn: &E) -> Result<(), CellError> {
    let ledger_exists = conn
        .query_optional(
            "SELECT 1 FROM sqlite_master WHERE type='table' AND name=?1",
            params![LEDGER],
            |r| r.get::<i64>(0),
        )?
        .is_some();
    if ledger_exists {
        upgrade_typed_index_columns(conn)?;
    }
    for stmt in SYSTEM_DDL
        .iter()
        .chain(&crate::due_retry::DDL)
        .chain(&crate::function_receipt::DDL)
    {
        conn.execute_batch(stmt)?;
    }
    Ok(())
}
