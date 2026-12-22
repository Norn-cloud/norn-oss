use std::collections::{BTreeMap, BTreeSet};

use norn_ir::RuntimeValue as Value;
use norn_projections::sqlite_ddl::{
    ID_COLUMN, OVERFLOW_COLUMN, SCOPE_COLUMN, SOURCE_COLUMN, TARGET_COLUMN, TYPE_COLUMN,
    VERSION_COLUMN, WORLD_COLUMN, quote_identifier,
};
use norn_projections::{PropertyColumn, ValueEncoding};
use serde::Serialize;

use crate::codec::{DecodeContext, canonicalize_stored_value, decode_stored_value, hash_json};
use crate::engine::{
    DefaultEngine, MAX_SAFE_INTEGER, MAX_STATEMENT_BYTES, SqlEngine, SqlRow, SqlValue, params,
};
use crate::error::CellError;
use crate::model::Model;
use crate::store::{InstalledDefinitionSet, Receipt, ReceiptBody};
use crate::system::{
    DEFINITION_ACTIVE, DEFINITION_ADMISSION_RECEIPT, DEFINITION_REGISTRY, DEFINITION_VERSION,
    RECEIPT,
};

mod batch;
mod ledger;
mod links;
mod markings_batch;
mod objects;
mod queue;
mod saved_input;

#[cfg(test)]
pub(crate) use batch::RECORD_READ_EVIDENCE_BYTES;
pub(crate) use batch::{
    EVIDENCE_ROW_BYTES, answered_prefix, batch_binding, evidence_budget_binding, read_batched,
};
pub use ledger::{LedgerEntry, LedgerHead};
pub use links::{
    LinkDirection, LinkEdgeRecord, LinkPagePosition, LinkReadPage, LinkRecord, LinkRef,
};
pub use objects::ObjectRecord;
pub use queue::{PendingCommand, PendingObservation, PendingTimer, RunRecord, classify};
pub use saved_input::ReportedMarkings;

#[derive(Debug, Clone)]
pub struct ClassifiedRecord<'r, M = BTreeMap<String, Vec<String>>> {
    pub record: &'r ObjectRecord,
    pub held: bool,
    pub markings: Option<M>,
    pub(crate) occurrence: BTreeSet<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DefinitionInstall {
    pub version: u64,
    pub commit: u64,
    pub at: u64,
    pub diff: Value,
}

const DEF_COLS: &str = "\"version\",\"receipt_sha256\",\"canonical_set\",\"model_hash\",\"ddl_hash\",\"installed_at\",\"commit_seq\"";

pub(crate) fn decode_receipts(
    conn: &impl SqlEngine,
    rows: Vec<Vec<SqlValue>>,
) -> Result<Vec<Receipt>, CellError> {
    rows.into_iter()
        .map(|vals| {
            let r = SqlRow(vals);
            let (seq, world, key, req_hash): (u64, String, Option<String>, String) = (
                to_u64(r.get(0)?, "commit_seq")?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
            );
            let raw_receipt = crate::compression::decode_payload(conn, r.get_ref(4)?)?;
            let body: ReceiptBody = serde_json::from_str(&raw_receipt)?;
            if body.commit_seq != seq
                || body.world != world
                || body.idempotency_key != key
                || body.request_hash != req_hash
            {
                return Err(CellError::LedgerCorrupt {
                    seq,
                    reason: "receipt columns disagree with the hashed receipt".to_owned(),
                });
            }
            let hash: String = r.get(5)?;
            if hash_json(&body)? != hash {
                return Err(CellError::LedgerCorrupt {
                    seq,
                    reason: "receipt hash does not verify".to_owned(),
                });
            }
            Ok(Receipt { body, hash })
        })
        .collect()
}

pub(crate) fn to_i64(value: u64, what: &'static str) -> Result<i64, CellError> {
    (value <= u64::try_from(MAX_SAFE_INTEGER).unwrap_or(u64::MAX))
        .then(|| i64::try_from(value).ok())
        .flatten()
        .ok_or(CellError::OutOfRange(what))
}

pub(crate) fn to_u64(value: i64, what: &'static str) -> Result<u64, CellError> {
    (0..=MAX_SAFE_INTEGER)
        .contains(&value)
        .then(|| u64::try_from(value).ok())
        .flatten()
        .ok_or(CellError::OutOfRange(what))
}

pub(crate) fn next(value: u64, what: &'static str) -> Result<u64, CellError> {
    norn_kernel::FactVersion(value)
        .checked_next()
        .map(|next| next.0)
        .ok_or(CellError::OutOfRange(what))
}
pub(crate) fn placeholders(count: usize) -> String {
    vec!["?"; count].join(", ")
}
pub(crate) fn column_list(columns: &[&str]) -> String {
    columns
        .iter()
        .map(|c| quote_identifier(c))
        .collect::<Vec<_>>()
        .join(", ")
}

pub(crate) fn read_projection(columns: &[(&str, bool)]) -> Vec<String> {
    columns
        .iter()
        .map(|(col, is_int)| {
            let q = quote_identifier(col);
            if *is_int {
                format!("(SELECT CASE WHEN typeof(\"_norn_i\")='integer' THEN CAST(\"_norn_i\" AS TEXT) ELSE \"_norn_i\" END FROM (SELECT {q} AS \"_norn_i\"))")
            } else {
                q
            }
        })
        .collect()
}

pub(crate) fn query_expressions(
    engine: &impl SqlEngine,
    table: &str,
    exprs: &[String],
    suffix: &str,
    params: &[SqlValue],
) -> Result<Vec<Vec<SqlValue>>, CellError> {
    let sql = format!("SELECT {} {suffix}", exprs.join(", "));
    if sql.len() <= MAX_STATEMENT_BYTES {
        return engine.query(&sql, params);
    }
    if exprs.len() < 2 {
        return Err(CellError::OutOfRange("SQL statement bytes"));
    }
    let (left, right) = exprs.split_at(exprs.len().div_ceil(2));
    let (mut rows, mut rem) = (
        query_expressions(engine, table, left, suffix, params)?,
        query_expressions(engine, table, right, suffix, params)?,
    );
    if rows.len() != rem.len() {
        return Err(CellError::CorruptValue {
            table: table.to_owned(),
            column: "projected query row count".to_owned(),
        });
    }
    for (row, rest) in rows.iter_mut().zip(&mut rem) {
        row.append(rest);
    }
    Ok(rows)
}

pub(crate) fn query_projected(
    engine: &impl SqlEngine,
    table: &str,
    columns: &[(&str, bool)],
    suffix: &str,
    params: &[SqlValue],
) -> Result<Vec<Vec<SqlValue>>, CellError> {
    query_expressions(engine, table, &read_projection(columns), suffix, params)
}

fn push_prop_cols(cols: &mut Vec<(String, bool)>, props: &[PropertyColumn], has_overflow: bool) {
    cols.extend(props.iter().filter_map(|c| {
        c.column
            .as_ref()
            .map(|n| (n.clone(), c.encoding == ValueEncoding::Integer))
    }));
    if has_overflow {
        cols.push((OVERFLOW_COLUMN.to_owned(), false));
    }
}

fn dump_projection(model: &Model, table_name: &str) -> Option<(Vec<(String, bool)>, String)> {
    let mut cols = Vec::new();
    if let Some(t) = model
        .schema()
        .object_tables
        .iter()
        .find(|t| t.table == table_name)
    {
        let fixed: &[&str] = if t.is_root() {
            &[
                WORLD_COLUMN,
                ID_COLUMN,
                TYPE_COLUMN,
                SCOPE_COLUMN,
                VERSION_COLUMN,
            ]
        } else {
            &[WORLD_COLUMN, ID_COLUMN, SCOPE_COLUMN]
        };
        cols.extend(fixed.iter().map(|c| ((*c).to_owned(), false)));
        push_prop_cols(&mut cols, &t.columns, t.has_overflow);
        return Some((
            cols,
            format!(
                "ORDER BY {},{}",
                quote_identifier(WORLD_COLUMN),
                quote_identifier(ID_COLUMN)
            ),
        ));
    }
    let t = model
        .schema()
        .link_tables
        .iter()
        .find(|t| t.table == table_name)?;
    cols.extend(
        [WORLD_COLUMN, SOURCE_COLUMN, TARGET_COLUMN]
            .into_iter()
            .map(|c| (c.to_owned(), false)),
    );
    push_prop_cols(&mut cols, &t.columns, t.has_overflow);
    Some((
        cols,
        format!(
            "ORDER BY {},{},{}",
            quote_identifier(WORLD_COLUMN),
            quote_identifier(SOURCE_COLUMN),
            quote_identifier(TARGET_COLUMN)
        ),
    ))
}

pub(crate) fn entry_hash(
    seq: u64,
    commit_seq: u64,
    world: &str,
    event: &Value,
    prev: &str,
) -> Result<String, CellError> {
    entry_hash_with_pin(seq, commit_seq, world, event, prev, None)
}

pub(crate) fn entry_hash_with_pin(
    seq: u64,
    commit_seq: u64,
    world: &str,
    event: &Value,
    prev: &str,
    fork_pin: Option<&crate::fork::ForkPin>,
) -> Result<String, CellError> {
    #[derive(Serialize)]
    #[serde(rename_all = "camelCase")]
    struct Hashed<'a> {
        seq: u64,
        commit_seq: u64,
        world: &'a str,
        event: &'a Value,
        prev: &'a str,
        #[serde(skip_serializing_if = "Option::is_none")]
        fork_pin: Option<&'a crate::fork::ForkPin>,
    }
    hash_json(&Hashed {
        seq,
        commit_seq,
        world,
        event,
        prev,
        fork_pin,
    })
}

pub(crate) fn receipt_by_key(
    conn: &impl SqlEngine,
    world: &str,
    key: &str,
) -> Result<Option<Receipt>, CellError> {
    let rows = conn.query(
        &format!("SELECT \"commit_seq\",\"world\",\"idempotency_key\",\"request_hash\",\"receipt\",\"receipt_hash\" FROM \"{RECEIPT}\" WHERE \"world\"=?1 AND \"idempotency_key\"=?2 LIMIT 2"),
        params![world, key],
    )?;
    let mut iter = decode_receipts(conn, rows)?.into_iter();
    let receipt = iter.next();
    if iter.next().is_some()
        || receipt.as_ref().is_some_and(|r| {
            r.body.world != world || r.body.idempotency_key.as_deref() != Some(key)
        })
    {
        return Err(CellError::LedgerCorrupt {
            seq: receipt.map_or(0, |r| r.body.commit_seq),
            reason: "receipt columns disagree with the hashed receipt".to_owned(),
        });
    }
    Ok(receipt)
}

pub(crate) fn decode_row(
    context: DecodeContext<'_, '_>,
    table: &str,
    columns: &[PropertyColumn],
    has_overflow: bool,
    row: &SqlRow,
    offset: usize,
) -> Result<BTreeMap<String, Value>, CellError> {
    let (mut values, mut index) = (BTreeMap::new(), offset);
    for col in columns.iter().filter(|c| c.column.is_some()) {
        values.insert(
            col.property.as_str().to_owned(),
            decode_stored_value(context, table, col, row.get_ref(index)?)?,
        );
        index = index
            .checked_add(1)
            .ok_or(CellError::OutOfRange("column index"))?;
    }
    if has_overflow {
        let overflow = match row.get_ref(index)? {
            SqlValue::Text(text) => serde_json::from_str::<BTreeMap<String, Value>>(text)?,
            SqlValue::Null | SqlValue::Integer(_) | SqlValue::Real(_) | SqlValue::Blob(_) => {
                BTreeMap::new()
            }
        };
        for col in columns.iter().filter(|c| c.column.is_none()) {
            let name = col.property.as_str();
            values.insert(
                name.to_owned(),
                canonicalize_stored_value(context, col, overflow.get(name).unwrap_or(&Value::Null)),
            );
        }
    }
    Ok(values)
}

pub(crate) fn active_definition_version(engine: &impl SqlEngine) -> Result<Option<u64>, CellError> {
    engine
        .query_optional(
            &format!("SELECT \"version\" FROM \"{DEFINITION_ACTIVE}\" WHERE \"id\"=1"),
            params![],
            |r| r.get::<i64>(0),
        )?
        .map(|v| to_u64(v, "definitions version"))
        .transpose()
}

pub(crate) fn refuse_stale_model(
    engine: &impl SqlEngine,
    model: &Model,
    active: Option<u64>,
) -> Result<(), CellError> {
    let Some(active) = active else { return Ok(()) };
    let (mh, dh): (String, String) = engine
        .query_optional(&format!("SELECT \"model_hash\",\"ddl_hash\" FROM \"{DEFINITION_VERSION}\" WHERE \"version\"=?1"), params![to_i64(active, "definitions version")?], |r| Ok((r.get(0)?, r.get(1)?)))?
        .ok_or_else(|| CellError::LedgerCorrupt { seq: active, reason: "active definitions version has no retained set".to_owned() })?;
    if mh == model.model_hash() && dh == model.ddl_hash() {
        return Ok(());
    }
    let cached: Option<i64> = engine.query_row(&format!("SELECT MAX(\"version\") FROM \"{DEFINITION_VERSION}\" WHERE \"model_hash\"=?1 AND \"ddl_hash\"=?2"), params![model.model_hash(), model.ddl_hash()], |r| r.get(0))?;
    Err(CellError::DefinitionVersionConflict {
        expected: cached
            .map(|v| to_u64(v, "definitions version"))
            .transpose()?,
        actual: Some(active),
    })
}

pub(crate) fn validate_active_definition_pointer(
    engine: &impl SqlEngine,
) -> Result<Option<u64>, CellError> {
    let (a, l): (Option<i64>, Option<i64>) = engine.query_row(
        &format!("SELECT (SELECT \"version\" FROM \"{DEFINITION_ACTIVE}\" WHERE \"id\"=1),(SELECT \"version\" FROM \"{DEFINITION_VERSION}\" ORDER BY \"version\" DESC LIMIT 1)"),
        params![],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    match (
        a.map(|v| to_u64(v, "definitions version")).transpose()?,
        l.map(|v| to_u64(v, "definitions version")).transpose()?,
    ) {
        (None, None) => Ok(None),
        (Some(a), Some(l)) if a == l && a > 0 => Ok(Some(a)),
        (a, l) => Err(CellError::LedgerCorrupt {
            seq: a.or(l).unwrap_or(0),
            reason: "active definitions pointer does not name the latest retained version"
                .to_owned(),
        }),
    }
}

fn hydrate_definition(
    engine: &impl SqlEngine,
    row: &SqlRow,
) -> Result<InstalledDefinitionSet, CellError> {
    let version = to_u64(row.get(0)?, "definitions version")?;
    let v_sql = to_i64(version, "definitions version")?;
    let registry = engine
        .query_optional(
            &format!("SELECT \"registry\" FROM \"{DEFINITION_REGISTRY}\" WHERE \"version\"=?1"),
            params![v_sql],
            |r| r.get::<String>(0),
        )?
        .map(|raw| serde_json::from_str(&raw))
        .transpose()?
        .unwrap_or_default();
    let admission_receipt = engine.query_optional(
        &format!("SELECT \"receipt\" FROM \"{DEFINITION_ADMISSION_RECEIPT}\" WHERE \"version\"=?1"),
        params![v_sql],
        |r| r.get::<String>(0),
    )?;
    Ok(InstalledDefinitionSet {
        version,
        receipt_sha256: row.get(1)?,
        admission_receipt,
        canonical_set: crate::compression::decode_payload(engine, row.get_ref(2)?)?,
        registry,
        model_hash: row.get(3)?,
        ddl_hash: row.get(4)?,
        installed_at: to_u64(row.get(5)?, "definitions installed_at")?,
        commit_seq: to_u64(row.get(6)?, "definitions commit_seq")?,
        layout: None,
        layout_revision: 0,
    })
}

pub(crate) fn definition_by_version(
    engine: &impl SqlEngine,
    version: u64,
) -> Result<Option<InstalledDefinitionSet>, CellError> {
    engine.query_optional(
        &format!("SELECT {DEF_COLS} FROM \"{DEFINITION_VERSION}\" WHERE \"version\"=?1"),
        params![to_i64(version, "definitions version")?],
        |r| hydrate_definition(engine, r),
    )
}

pub(crate) type PendingDigests = BTreeMap<(String, String, u64), String>;

#[derive(Debug)]
pub(crate) enum ScopedCache<'a, T> {
    None,
    Shared(&'a std::cell::RefCell<T>),
    InTransaction(&'a std::cell::RefCell<T>),
}
impl<T> Clone for ScopedCache<'_, T> {
    fn clone(&self) -> Self {
        *self
    }
}
impl<T> Copy for ScopedCache<'_, T> {}

#[derive(Debug, Clone, Copy)]
pub(crate) struct ReaderLiveness<'a> {
    pub(crate) fork: Option<&'a crate::fork::ForkPin>,
    pub(crate) fork_state: Option<&'a std::cell::Cell<Option<crate::fork::ForkState>>>,
}

pub struct HostReader<'a, E: SqlEngine = DefaultEngine> {
    pub(crate) conn: &'a E,
    pub(crate) model: &'a Model,
    pub(crate) pending_digests: Option<(u64, &'a PendingDigests)>,
    pub(crate) verified_receipts: ScopedCache<'a, crate::history::VerifiedReceipts>,
    pub(crate) quantity_boundary: Option<crate::quantity::FormatBoundary>,
    pub(crate) liveness: ReaderLiveness<'a>,
}

impl<'a, E: SqlEngine> HostReader<'a, E> {
    pub(crate) const fn new(conn: &'a E, model: &'a Model) -> Self {
        Self {
            conn,
            model,
            pending_digests: None,
            verified_receipts: ScopedCache::None,
            quantity_boundary: None,
            liveness: ReaderLiveness {
                fork: None,
                fork_state: None,
            },
        }
    }
    pub(crate) const fn with_verified_receipts(
        mut self,
        cache: &'a std::cell::RefCell<crate::history::VerifiedReceipts>,
    ) -> Self {
        self.verified_receipts = ScopedCache::Shared(cache);
        self
    }
    pub(crate) const fn with_transaction_verified_receipts(
        mut self,
        cache: &'a std::cell::RefCell<crate::history::VerifiedReceipts>,
    ) -> Self {
        self.verified_receipts = ScopedCache::InTransaction(cache);
        self
    }
    pub(crate) const fn with_liveness(
        mut self,
        fork: Option<&'a crate::fork::ForkPin>,
        fork_state: &'a std::cell::Cell<Option<crate::fork::ForkState>>,
    ) -> Self {
        self.liveness = ReaderLiveness {
            fork,
            fork_state: Some(fork_state),
        };
        self
    }
    pub(crate) const fn with_pending_digests(
        mut self,
        commit: u64,
        digests: &'a PendingDigests,
    ) -> Self {
        self.pending_digests = Some((commit, digests));
        self
    }
    pub(crate) const fn with_quantity_boundary(
        mut self,
        boundary: Option<crate::quantity::FormatBoundary>,
    ) -> Self {
        self.quantity_boundary = boundary;
        self
    }

    pub(crate) fn check_live(&self) -> Result<(), CellError> {
        if let (Some(pin), Some(cache)) = (self.liveness.fork, self.liveness.fork_state) {
            let state = if let Some(s) = cache.get() {
                s
            } else {
                let s = crate::fork::read_state(self.conn)?;
                cache.set(Some(s));
                s
            };
            if state != crate::fork::ForkState::Open {
                return Err(CellError::ForkClosed {
                    world: pin.world.clone(),
                    state: state.as_str().to_owned(),
                });
            }
        }
        Ok(())
    }
    pub(crate) fn check_history(&self, _: &'static str) -> Result<(), CellError> {
        self.check_live()
    }
    pub(crate) fn check_ledger(&self, _: u64) -> Result<(), CellError> {
        self.check_live()
    }
    pub(crate) fn check_receipt_miss(&self) -> Result<(), CellError> {
        self.check_live()
    }

    #[must_use]
    pub const fn model(&self) -> &'a Model {
        self.model
    }

    pub fn active_definitions_version(&self) -> Result<Option<u64>, CellError> {
        self.check_live()?;
        validate_active_definition_pointer(self.conn)
    }

    pub fn active_definitions_identity(&self) -> Result<Option<(u64, String)>, CellError> {
        self.check_live()?;
        let Some(version) = validate_active_definition_pointer(self.conn)? else {
            return Ok(None);
        };
        let digest = self
            .conn
            .query_optional(
                &format!(
                    "SELECT \"receipt_sha256\" FROM \"{DEFINITION_VERSION}\" WHERE \"version\"=?1"
                ),
                params![to_i64(version, "definitions version")?],
                |r| r.get::<String>(0),
            )?
            .ok_or_else(|| CellError::LedgerCorrupt {
                seq: version,
                reason: "active definitions pointer has no retained version".to_owned(),
            })?;
        Ok(Some((version, digest)))
    }

    pub fn installed_definitions(
        &self,
        version: Option<u64>,
    ) -> Result<Option<InstalledDefinitionSet>, CellError> {
        self.check_live()?;
        let Some(ver) = version.or(validate_active_definition_pointer(self.conn)?) else {
            return Ok(None);
        };
        let inst = definition_by_version(self.conn, ver)?;
        if inst.is_none() && ver == validate_active_definition_pointer(self.conn)?.unwrap_or(0) {
            return Err(CellError::LedgerCorrupt {
                seq: ver,
                reason: "active definitions pointer has no retained version".to_owned(),
            });
        }
        Ok(inst)
    }

    pub fn installed_definition_versions(&self) -> Result<Vec<InstalledDefinitionSet>, CellError> {
        self.check_live()?;
        self.conn
            .query(
                &format!("SELECT {DEF_COLS} FROM \"{DEFINITION_VERSION}\" ORDER BY \"version\""),
                params![],
            )?
            .into_iter()
            .map(|v| hydrate_definition(self.conn, &SqlRow(v)))
            .collect()
    }

    pub fn definition_installs_before(
        &self,
        before: Option<u64>,
        limit: usize,
    ) -> Result<Vec<DefinitionInstall>, CellError> {
        self.check_live()?;
        let limit = i64::try_from(limit)
            .unwrap_or(MAX_SAFE_INTEGER)
            .min(MAX_SAFE_INTEGER);
        let before = before.map_or(Ok(MAX_SAFE_INTEGER), |version| to_i64(version, "version"))?;
        self.conn
            .query(
                &format!("SELECT \"version\",\"commit_seq\" FROM \"{DEFINITION_VERSION}\" WHERE \"version\" < ?1 ORDER BY \"version\" DESC LIMIT ?2"),
                params![before, limit],
            )?
            .into_iter()
            .map(|row| {
                let row = SqlRow(row);
                let stored = |raw| {
                    crate::history_selection::decode_high_water(Some(raw), MAX_SAFE_INTEGER)
                };
                let version = stored(row.get(0)?).ok_or(CellError::OutOfRange("version"))?;
                let commit = stored(row.get(1)?).ok_or(CellError::OutOfRange("commit_seq"))?;
                self.definition_install(version, commit)
            })
            .collect()
    }

    fn definition_install(
        &self,
        version: u64,
        commit: u64,
    ) -> Result<DefinitionInstall, CellError> {
        let corrupt = || CellError::LedgerCorrupt {
            seq: commit,
            reason: "definitions version has no matching install".to_owned(),
        };
        let body = self.receipt_at(commit)?.ok_or_else(corrupt)?.body;
        if body.definitions_version != version {
            return Err(corrupt());
        }
        let count = usize::try_from(body.event_count.min(2)).unwrap_or(2);
        if count == 0 {
            return Err(corrupt());
        }
        let mut entries = self
            .ledger_page(body.first_event_seq.saturating_sub(1), count)?
            .into_iter();
        let mut entry = entries.next().ok_or_else(corrupt)?;
        if crate::quantity::boundary_marker(&entry, &body)?.is_some() {
            entry = entries.next().ok_or_else(corrupt)?;
        }
        let event = &entry.event;
        let installs = matches!(
            event.get("type").and_then(Value::as_str),
            Some("definitions.installed" | "definitions.readmitted")
        );
        let named = event
            .get("version")
            .and_then(Value::as_i64)
            .and_then(|named| u64::try_from(named).ok());
        if entry.commit_seq != commit || !installs || named != Some(version) {
            return Err(corrupt());
        }
        let diff = event.get("diff").cloned().ok_or_else(corrupt)?;
        Ok(DefinitionInstall {
            version,
            commit,
            at: body.logical_time,
            diff,
        })
    }

    pub fn retained_definition(
        &self,
        _: &str,
        _: Option<u64>,
    ) -> Result<Option<crate::retained::RetainedDefinitionRecord>, CellError> {
        Ok(None)
    }
    pub fn retained_definitions(
        &self,
        _: &str,
        _: bool,
        _: Option<&str>,
        _: usize,
    ) -> Result<Vec<crate::retained::RetainedDefinitionRecord>, CellError> {
        Ok(Vec::new())
    }
    pub fn mapping_footprint(
        &self,
        _: &crate::mapping_bundle::MappingInput,
    ) -> Result<crate::mapping_bundle::MappingFootprint, CellError> {
        Err(CellError::Engine("v1 mapping ingestion removed".to_owned()))
    }

    pub fn dump(&self) -> Result<BTreeMap<String, Vec<String>>, CellError> {
        self.check_history("dump")?;
        let names: Vec<String> = self
            .conn
            .query(
                "SELECT \"name\" FROM \"sqlite_master\" WHERE \"type\"='table' ORDER BY \"name\"",
                params![],
            )?
            .into_iter()
            .map(|v| SqlRow(v).get(0))
            .collect::<Result<_, _>>()?;
        let mut out = BTreeMap::new();
        for name in names {
            let proj = dump_projection(self.model, &name);
            let int_cols: Vec<bool> = proj
                .as_ref()
                .map_or_default(|(cols, _)| cols.iter().map(|(_, i)| *i).collect());
            let rows = if let Some((cols, order_by)) = &proj {
                let refs: Vec<(&str, bool)> = cols.iter().map(|(c, i)| (c.as_str(), *i)).collect();
                query_projected(
                    self.conn,
                    &name,
                    &refs,
                    &format!("FROM {} {order_by}", quote_identifier(&name)),
                    &[],
                )?
            } else {
                self.conn.query(
                    &format!("SELECT * FROM {}", quote_identifier(&name)),
                    params![],
                )?
            };
            let mut rendered: Vec<String> = rows
                .into_iter()
                .map(|vals| {
                    let cells: Vec<serde_json::Value> = vals
                        .into_iter()
                        .enumerate()
                        .map(|(idx, val)| {
                            let is_int = int_cols.get(idx).copied().unwrap_or(false);
                            match val {
                                SqlValue::Null => serde_json::Value::Null,
                                SqlValue::Integer(n) => serde_json::Value::from(n),
                                SqlValue::Real(n) => serde_json::Value::from(n),
                                SqlValue::Text(t) if is_int => t.parse::<i64>().map_or_else(
                                    |_err| serde_json::Value::String(t),
                                    serde_json::Value::from,
                                ),
                                SqlValue::Text(t) => serde_json::Value::String(t),
                                SqlValue::Blob(b) => serde_json::Value::from(b),
                            }
                        })
                        .collect();
                    serde_json::Value::Array(cells).to_string()
                })
                .collect();
            rendered.sort();
            out.insert(name, rendered);
        }
        Ok(out)
    }
}
