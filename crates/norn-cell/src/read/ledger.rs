use std::collections::BTreeSet;

use norn_ir::RuntimeValue as Value;
use serde::{Deserialize, Serialize};

use super::{HostReader, decode_receipts, entry_hash, next, receipt_by_key, to_i64, to_u64};
use crate::codec::hash_json;
use crate::engine::{MAX_SAFE_INTEGER, SqlEngine, SqlRow, SqlValue, params};
use crate::error::CellError;
use crate::store::{MAIN_WORLD, Receipt, SignInsEnded};
use crate::system::{GENESIS_HASH, LEDGER, RECEIPT};

const RECEIPT_COLS: &str = "\"commit_seq\", \"world\", \"idempotency_key\", \"request_hash\", \"receipt\", \"receipt_hash\"";
const LEDGER_COLS: &str = "\"seq\", \"commit_seq\", \"world\", \"event\", \"prev_hash\", \"hash\"";
const LEDGER_PAGE: usize = 64;

macro_rules! ledger_dto {
    ($( $(#[derive($($d:path),+)])? pub struct $n:ident { $( $(#[$fm:meta])* pub $f:ident : $t:ty ),* $(,)? } )*) => {$(
        $(#[derive($($d),+)])?
        #[serde(rename_all = "camelCase")]
        pub struct $n { $( $(#[$fm])* pub $f: $t ),* }
    )*};
}

ledger_dto! {
    #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
    pub struct LedgerEntry {
        pub seq: u64, pub commit_seq: u64, pub world: String, pub event: Value, pub prev_hash: String, pub hash: String,
        #[serde(default, skip_serializing_if = "Option::is_none")] pub fork_pin: Option<crate::fork::ForkPin>,
    }
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub struct LedgerHead { pub seq: u64, pub hash: String, pub commits: u64 }
}

impl LedgerEntry {
    #[must_use]
    pub fn rule_input(&self) -> Value {
        let mut event = match self.event.get("op").and_then(Value::as_str) {
            Some("observed_fact") => self.event.get("event").unwrap_or(&self.event).clone(),
            Some("observed_deleted") => {
                norn_ir::runtime_object! { "op" => "deleted", "key" => self.event.get("key") }
            }
            Some("observed_transition") => norn_ir::runtime_object! {
                "op" => "transitioned", "key" => self.event.get("key"), "lifecycle" => self.event.get("property"),
                "transition" => self.event.get("transition"), "from" => self.event.get("from"), "to" => self.event.get("to"),
            },
            Some(_) | None => self.event.clone(),
        };
        if let Some(obj) = event.as_object_mut() {
            obj.remove("causality");
        }
        event
    }
}

impl LedgerHead {
    #[must_use]
    pub fn genesis() -> Self {
        Self {
            seq: 0,
            hash: GENESIS_HASH.to_owned(),
            commits: 0,
        }
    }
}

fn decode_ledger_row(
    conn: &impl SqlEngine,
    values: Vec<crate::engine::SqlValue>,
) -> Result<LedgerEntry, CellError> {
    let row = SqlRow(values);
    let event_raw = crate::compression::decode_payload(conn, row.get_ref(3)?)?;
    Ok(LedgerEntry {
        seq: to_u64(row.get(0)?, "seq")?,
        commit_seq: to_u64(row.get(1)?, "commit_seq")?,
        world: row.get(2)?,
        event: Value::from_json_text(&event_raw).map_err(|e| CellError::Encoding(e.to_string()))?,
        prev_hash: row.get(4)?,
        hash: row.get(5)?,
        fork_pin: None,
    })
}

fn verify_entry_hash(
    entry: &LedgerEntry,
    expected_pin: Option<&crate::fork::ForkPin>,
) -> Result<(), CellError> {
    if crate::read::entry_hash_with_pin(
        entry.seq,
        entry.commit_seq,
        &entry.world,
        &entry.event,
        &entry.prev_hash,
        expected_pin,
    )? != entry.hash
    {
        return Err(CellError::LedgerCorrupt {
            seq: entry.seq,
            reason: "entry hash does not verify".to_owned(),
        });
    }
    Ok(())
}

impl<E: SqlEngine> HostReader<'_, E> {
    pub(crate) fn next_commit_seq(&self) -> Result<u64, CellError> {
        let last: i64 = self.conn.query_row(
            &format!("SELECT COALESCE(MAX(\"commit_seq\"), 0) FROM \"{RECEIPT}\""),
            params![],
            |r| r.get(0),
        )?;
        next(to_u64(last, "commit_seq")?, "commit_seq")
    }

    pub fn saved_at(&self) -> Result<u64, CellError> {
        self.check_live()?;
        let saved: i64 = self.conn.query_row(
            r#"SELECT "logical_time" FROM "_norn_clock" WHERE "id"=1"#,
            params![],
            |r| r.get(0),
        )?;
        crate::history_selection::decode_high_water(Some(saved), MAX_SAFE_INTEGER)
            .ok_or(CellError::OutOfRange("cell clock"))
    }

    pub(crate) fn ledger_tail(&self) -> Result<(u64, String), CellError> {
        match self.conn.query_optional(
            &format!("SELECT \"seq\", \"hash\" FROM \"{LEDGER}\" ORDER BY \"seq\" DESC LIMIT 1"),
            params![],
            |r| Ok((r.get::<i64>(0)?, r.get::<String>(1)?)),
        )? {
            Some((seq, hash)) => Ok((to_u64(seq, "seq")?, hash)),
            None => Ok((0, GENESIS_HASH.to_owned())),
        }
    }

    pub fn ledger(&self, from: u64) -> Result<Vec<LedgerEntry>, CellError> {
        self.check_ledger(from.saturating_sub(1))?;
        self.ledger_range_with(from, None, true)
    }

    pub fn ledger_page(&self, after: u64, limit: usize) -> Result<Vec<LedgerEntry>, CellError> {
        self.check_ledger(after)?;
        if !matches!(i64::try_from(after), Ok(v) if v < MAX_SAFE_INTEGER) {
            return Ok(Vec::new());
        }
        self.ledger_range_with(after.saturating_add(1), Some(limit), true)
    }

    pub fn sign_ins_ended_after(&self, after: u64) -> Result<Vec<(u64, SignInsEnded)>, CellError> {
        self.check_live()?;
        let rows = self.conn.query(
            &format!("SELECT \"seq\" FROM \"{LEDGER}\" WHERE \"event_kind\" = 5 AND \"seq\" > ?1 ORDER BY \"seq\""),
            params![to_i64(after, "seq")?],
        )?;
        rows.into_iter()
            .map(|row| {
                let stored = Some(SqlRow(row).get(0)?);
                let seq = crate::history_selection::decode_high_water(stored, MAX_SAFE_INTEGER)
                    .ok_or(CellError::OutOfRange("seq"))?;
                let found = self.ledger_page(seq.saturating_sub(1), 1)?;
                let ended = found
                    .first()
                    .filter(|entry| entry.seq == seq && entry.world == MAIN_WORLD)
                    .and_then(|entry| SignInsEnded::from_ledger_event(&entry.event));
                let ended = ended.ok_or_else(|| CellError::LedgerCorrupt {
                    seq,
                    reason: "not a record of ended sign-ins".to_owned(),
                })?;
                Ok((seq, ended))
            })
            .collect()
    }

    pub fn ledger_head(&self) -> Result<u64, CellError> {
        self.check_live()?;
        self.ledger_tail().map(|(seq, _hash)| seq)
    }

    fn collect_written_markings(
        &self,
        world: &str,
        rows: impl Iterator<Item = (String, String, u64)>,
    ) -> Result<Option<BTreeSet<String>>, CellError> {
        let mut labels = BTreeSet::new();
        let mut any = false;
        for (ty, key, ver) in rows {
            let Some(committed) = self.committed_labels(world, &ty, &key, ver)? else {
                return Ok(None);
            };
            any = true;
            labels.extend(committed);
        }
        Ok(any.then_some(labels))
    }

    pub fn fact_event_markings(
        &self,
        entry: &LedgerEntry,
    ) -> Result<Option<BTreeSet<String>>, CellError> {
        let Some(verified) = self.verified_history_event(entry)? else {
            return Ok(None);
        };
        let mut projected = entry.clone();
        projected.event = verified;
        let event = entry.rule_input();
        if projected.rule_input() != event {
            return Ok(None);
        }
        let Some(receipt) = self.receipt_at(entry.commit_seq)? else {
            return Ok(None);
        };
        let body = receipt.body;
        if body.world != entry.world
            || entry.seq < body.first_event_seq
            || entry.seq.saturating_sub(body.first_event_seq) >= body.event_count
        {
            return Ok(None);
        }
        if matches!(
            event.get("op").and_then(Value::as_str),
            Some("created" | "set" | "modified" | "deleted" | "transitioned")
        ) {
            let Some(key) = event
                .get("key")
                .and_then(|v| norn_ir::runtime::decode::<norn_kernel::FactKey>(v).ok())
            else {
                return Ok(None);
            };
            let rows = body
                .written
                .into_iter()
                .filter(|r| {
                    r.key == key.key && self.model.is_a(&r.object_type, key.object_type.as_str())
                })
                .map(|r| (r.object_type, r.key, r.version));
            return self.collect_written_markings(&entry.world, rows);
        }
        if entry.event.get("type").and_then(Value::as_str) == Some("definitions.installed")
            && body.definitions_version != 0
            && let Some(inst) = self.installed_definitions(Some(body.definitions_version))?
            && inst.commit_seq == entry.commit_seq
            && entry
                .event
                .get("version")
                .and_then(Value::as_i64)
                .and_then(|v| u64::try_from(v).ok())
                == Some(inst.version)
            && entry.event.get("receiptSha256").and_then(Value::as_str)
                == Some(inst.receipt_sha256.as_str())
        {
            return Ok(Some(BTreeSet::new()));
        }
        let extra =
            if entry.event.get("type").and_then(Value::as_str) == Some("marking.declassified") {
                let (Some(ty), Some(key), Some(ver)) = (
                    entry.event.get("objectType").and_then(Value::as_str),
                    entry.event.get("key").and_then(Value::as_str),
                    entry
                        .event
                        .get("expectedVersion")
                        .and_then(Value::as_i64)
                        .and_then(|v| u64::try_from(v).ok()),
                ) else {
                    return Ok(None);
                };
                Some((ty.to_owned(), key.to_owned(), ver))
            } else {
                None
            };
        let rows = body
            .written
            .into_iter()
            .map(|r| (r.object_type, r.key, r.version))
            .chain(extra);
        self.collect_written_markings(&entry.world, rows)
    }

    fn cached_receipt_fork_pin(
        &self,
        store_pin: Option<&crate::fork::ForkPin>,
        commit_seq: u64,
        cache: &mut Option<(u64, Option<crate::fork::ForkPin>)>,
    ) -> Result<Option<crate::fork::ForkPin>, CellError> {
        if store_pin.is_none_or(|p| commit_seq <= p.main_horizon) {
            return Ok(None);
        }
        if let Some((seq, cached)) = cache.as_ref()
            && *seq == commit_seq
        {
            return Ok(cached.clone());
        }
        let rows = self.conn.query(
            &format!("SELECT {RECEIPT_COLS} FROM \"{RECEIPT}\" WHERE \"commit_seq\" = ?1 LIMIT 1"),
            params![to_i64(commit_seq, "commit_seq")?],
        )?;
        let pin = decode_receipts(self.conn, rows)?
            .into_iter()
            .next()
            .and_then(|r| r.body.fork_pin);
        *cache = Some((commit_seq, pin.clone()));
        Ok(pin)
    }

    fn ledger_entries_span_with_pin(
        &self,
        (after, ahead): &mut (i64, std::vec::IntoIter<Vec<SqlValue>>),
        count: u64,
        pin: Option<&crate::fork::ForkPin>,
    ) -> Result<Vec<LedgerEntry>, CellError> {
        let count = usize::try_from(to_i64(count, "event count")?)
            .map_err(|_large| CellError::Encoding("event count".to_owned()))?;
        let mut out = Vec::new();
        let last = crate::export_journal::last_read_together(
            (LEDGER, "seq"),
            &["commit_seq", "world", "event", "prev_hash", "hash"],
            (r#""seq" > ?1"#, "?2"),
        );
        while out.len() < count {
            if ahead.len() == 0 {
                let wanted = i64::try_from(count.saturating_sub(out.len()).max(LEDGER_PAGE))
                    .unwrap_or(MAX_SAFE_INTEGER)
                    .min(crate::export_journal::ROWS_AHEAD.into());
                let rows = self.conn.query_ref(
                    &format!("SELECT {LEDGER_COLS} FROM \"{LEDGER}\" WHERE \"seq\" > ?1 AND \"seq\" <= {last} ORDER BY \"seq\""),
                    crate::engine::params_ref![*after, wanted],
                )?;
                if let Some(SqlValue::Integer(last)) = rows.last().and_then(|row| row.first()) {
                    *after = *last;
                }
                *ahead = rows.into_iter();
            }
            let Some(values) = ahead.next() else {
                break;
            };
            let mut entry = decode_ledger_row(self.conn, values)?;
            verify_entry_hash(&entry, pin)?;
            entry.fork_pin = pin.cloned();
            self.verify_durable_event(&entry.world, entry.commit_seq, &entry.event)
                .map_err(|e| unproven_at(&entry, e))?;
            out.push(entry);
        }
        Ok(out)
    }

    pub(crate) fn holds_save(
        &self,
        record: &crate::export::ExportRecord,
    ) -> Result<bool, CellError> {
        let Some(receipt) = self.receipt_at(record.receipt.body.commit_seq)? else {
            return Ok(false);
        };
        let body = &receipt.body;
        let before = to_i64(body.first_event_seq, "seq")?.saturating_sub(1);
        let entries = self.ledger_entries_span_with_pin(
            &mut (before, Vec::new().into_iter()),
            body.event_count,
            body.fork_pin.as_ref(),
        )?;
        for request in body.quantity.as_ref().iter().flat_map(|all| &all.0) {
            crate::quantity::verify_transition_projection(
                self.conn,
                &body.world,
                body.commit_seq,
                request,
            )?;
        }
        let same = |(held, saved): (&LedgerEntry, &LedgerEntry)| {
            held.seq == saved.seq && held.hash == saved.hash
        };
        Ok(receipt == record.receipt
            && entries.len() == record.entries.len()
            && entries.iter().zip(&record.entries).all(same))
    }

    fn ledger_range_with(
        &self,
        from: u64,
        limit: Option<usize>,
        verify: bool,
    ) -> Result<Vec<LedgerEntry>, CellError> {
        let limit = limit.map_or(-1, |l| {
            i64::try_from(l)
                .unwrap_or(MAX_SAFE_INTEGER)
                .min(MAX_SAFE_INTEGER)
        });
        let rows = self.conn.query(
            &format!("SELECT {LEDGER_COLS} FROM \"{LEDGER}\" WHERE \"seq\" >= ?1 ORDER BY \"seq\" LIMIT ?2"),
            params![to_i64(from, "seq")?, limit],
        )?;
        let store_pin = (!rows.is_empty())
            .then(|| crate::fork::read_pin_unvalidated_state(self.conn))
            .transpose()?
            .flatten();
        let mut pin_cache = None;
        let mut out = Vec::with_capacity(rows.len());
        for values in rows {
            let mut entry = decode_ledger_row(self.conn, values)?;
            let expected_pin =
                self.cached_receipt_fork_pin(store_pin.as_ref(), entry.commit_seq, &mut pin_cache)?;
            if verify || entry.event.get("type").and_then(Value::as_str) == Some("command.result") {
                verify_entry_hash(&entry, expected_pin.as_ref())?;
                entry.fork_pin = expected_pin;
            } else if entry_hash(
                entry.seq,
                entry.commit_seq,
                &entry.world,
                &entry.event,
                &entry.prev_hash,
            )? != entry.hash
            {
                entry.fork_pin = expected_pin;
            }
            if verify {
                self.verify_durable_event(&entry.world, entry.commit_seq, &entry.event)
                    .map_err(|e| unproven_at(&entry, e))?;
            }
            out.push(entry);
        }
        Ok(out)
    }

    #[cfg(feature = "native")]
    pub(crate) fn first_unproven_entry(
        &self,
    ) -> Result<Option<(LedgerEntry, CellError)>, CellError> {
        let mut from = 1_u64;
        loop {
            let page = self.ledger_range_with(from, Some(512), false)?;
            let Some(last) = page.last().map(|e| e.seq) else {
                return Ok(None);
            };
            for entry in page {
                if let Err(err) =
                    self.verify_durable_event(&entry.world, entry.commit_seq, &entry.event)
                {
                    return if matches!(
                        err,
                        CellError::HistoricalValueUnproven(_) | CellError::LedgerCorrupt { .. }
                    ) {
                        Ok(Some((entry, err)))
                    } else {
                        Err(err)
                    };
                }
            }
            from = last.saturating_add(1);
        }
    }

    pub fn receipts(&self) -> Result<Vec<Receipt>, CellError> {
        self.check_live()?;
        decode_receipts(
            self.conn,
            self.conn.query(
                &format!("SELECT {RECEIPT_COLS} FROM \"{RECEIPT}\" ORDER BY \"commit_seq\""),
                params![],
            )?,
        )
    }

    pub fn receipt_by_idempotency_key(
        &self,
        world: &str,
        key: &str,
    ) -> Result<Option<Receipt>, CellError> {
        self.check_live()?;
        let found = receipt_by_key(self.conn, world, key)?;
        if found.is_none() {
            self.check_receipt_miss()?;
        }
        Ok(found)
    }

    pub fn receipts_after(&self, after: u64, limit: usize) -> Result<Vec<Receipt>, CellError> {
        self.check_live()?;
        let limit = i64::try_from(limit)
            .unwrap_or(MAX_SAFE_INTEGER)
            .min(MAX_SAFE_INTEGER);
        decode_receipts(
            self.conn,
            self.conn.query(
                &format!("SELECT {RECEIPT_COLS} FROM \"{RECEIPT}\" WHERE \"commit_seq\" > ?1 ORDER BY \"commit_seq\" LIMIT ?2"),
                params![to_i64(after, "commit_seq")?, limit],
            )?,
        )
    }

    pub fn receipts_between(
        &self,
        after: u64,
        through: u64,
    ) -> Result<Option<Vec<Receipt>>, CellError> {
        let Some(span) = through.checked_sub(after) else {
            return Ok(None);
        };
        let receipts = self.receipts_after(after, usize::try_from(span).unwrap_or(usize::MAX))?;
        let found = receipts.iter().map(|receipt| receipt.body.commit_seq);
        Ok(found
            .eq(after.saturating_add(1)..=through)
            .then_some(receipts))
    }

    fn receipts_together(&self, after: &mut u64) -> Result<Vec<Receipt>, CellError> {
        self.check_live()?;
        let last = crate::export_journal::last_read_together(
            (RECEIPT, "commit_seq"),
            &crate::export_journal::RECEIPT_TEXTS,
            (r#""commit_seq" > ?1"#, "32"),
        );
        let rows = self.conn.query_ref(
            &format!("SELECT {RECEIPT_COLS} FROM \"{RECEIPT}\" WHERE \"commit_seq\" > ?1 AND \"commit_seq\" <= {last} ORDER BY \"commit_seq\""),
            crate::engine::params_ref![to_i64(*after, "commit_seq")?],
        )?;
        let last = match rows.last().and_then(|row| row.first()) {
            Some(SqlValue::Integer(last)) => Some(*last),
            _ => None,
        };
        let receipts = decode_receipts(self.conn, rows)?;
        *after = crate::history_selection::decode_high_water(last, MAX_SAFE_INTEGER)
            .ok_or(CellError::OutOfRange("commit_seq"))?;
        Ok(receipts)
    }

    pub(crate) fn receipt_stream_from(
        &self,
        checkpoint: u64,
    ) -> impl Iterator<Item = Result<Receipt, CellError>> + '_ {
        let (mut page, mut after, mut done) =
            (std::collections::VecDeque::new(), checkpoint, false);
        std::iter::from_fn(move || {
            if let Some(r) = page.pop_front() {
                return Some(Ok(r));
            }
            if done {
                return None;
            }
            match self.receipts_together(&mut after) {
                Ok(receipts) => {
                    done = receipts.is_empty();
                    page = receipts.into();
                    page.pop_front().map(Ok)
                }
                Err(err) => {
                    done = true;
                    Some(Err(err))
                }
            }
        })
    }

    pub fn receipt_at(&self, commit_seq: u64) -> Result<Option<Receipt>, CellError> {
        self.check_live()?;
        if commit_seq == 0 {
            return Ok(None);
        }
        Ok(self
            .receipts_after(commit_seq.saturating_sub(1), 1)?
            .into_iter()
            .find(|r| r.body.commit_seq == commit_seq))
    }

    pub fn verify_ledger(&self) -> Result<LedgerHead, CellError> {
        self.verify_ledger_from(&LedgerHead::genesis())
    }

    pub fn verify_ledger_from(&self, checkpoint: &LedgerHead) -> Result<LedgerHead, CellError> {
        self.verify_ledger_with_boundary(checkpoint).map(|(h, _)| h)
    }

    pub(crate) fn verify_ledger_with_boundary(
        &self,
        checkpoint: &LedgerHead,
    ) -> Result<(LedgerHead, Option<crate::quantity::FormatBoundary>), CellError> {
        self.conn
            .read_snapshot(|| self.verify_ledger_streaming(checkpoint, None))
    }

    #[allow(
        clippy::too_many_lines,
        reason = "one fused streaming pass: anchor, hash chain, batched events, transparency, quantity replay"
    )]
    pub(crate) fn verify_ledger_streaming(
        &self,
        checkpoint: &LedgerHead,
        mut transparency: Option<&mut crate::transparency::ReceiptLog>,
    ) -> Result<(LedgerHead, Option<crate::quantity::FormatBoundary>), CellError> {
        let base = checkpoint.seq;
        let anchor_corrupt = || CellError::LedgerCorrupt {
            seq: base,
            reason: "the verified checkpoint no longer anchors the ledger".to_owned(),
        };
        if base == 0 {
            if checkpoint.hash != GENESIS_HASH {
                return Err(anchor_corrupt());
            }
        } else if !self
            .ledger_range_with(base, Some(1), true)?
            .first()
            .is_some_and(|e| e.seq == base && e.hash == checkpoint.hash)
        {
            return Err(anchor_corrupt());
        }
        let store_pin = crate::fork::read_pin_unvalidated_state(self.conn)?;
        let mut time_floor = 0_u64;
        let mut fork_pin = None;
        if checkpoint.commits > 0 {
            let anchor = self.receipts_after(checkpoint.commits.saturating_sub(1), 1)?;
            let Some(r) = anchor.first() else {
                return Err(anchor_corrupt());
            };
            time_floor = r.body.logical_time;
            fork_pin.clone_from(&r.body.fork_pin);
            crate::fork_evidence::verify_receipt_fork_binding(store_pin.as_ref(), &r.body)?;
            if r.body.commit_seq != checkpoint.commits
                || r.body.ledger_head != checkpoint.hash
                || crate::history_selection::receipt_last_sequence(
                    r.body.first_event_seq,
                    r.body.event_count,
                ) != Some(base)
                || !hash_json(&r.body).is_ok_and(|h| h == r.hash)
            {
                return Err(anchor_corrupt());
            }
        } else if base != 0 {
            return Err(anchor_corrupt());
        }
        let mut boundary = self.quantity_boundary.filter(|b| b.seq <= base);
        if base > 0 && self.quantity_boundary.is_none() {
            boundary = crate::quantity::format_boundary(self.conn)?.filter(|b| b.seq <= base);
        }
        let from = if base == 0 { -1 } else { to_i64(base, "seq")? };
        let mut ahead = (from, Vec::new().into_iter());
        let mut qty_replay = (base == 0).then(crate::quantity::QuantityReplay::default);
        let (mut expected_seq, mut expected_commit, mut prev) =
            (base, checkpoint.commits, checkpoint.hash.clone());
        for receipt in self.receipt_stream_from(checkpoint.commits) {
            let receipt = receipt?;
            let body = &receipt.body;
            expected_commit = next(expected_commit, "commit_seq")?;
            let corrupt = |reason: &str| CellError::LedgerCorrupt {
                seq: body.commit_seq,
                reason: reason.to_owned(),
            };
            if body.commit_seq != expected_commit {
                return Err(corrupt("commit sequence gap"));
            }
            crate::fork_evidence::verify_receipt_fork_binding(store_pin.as_ref(), body)?;
            crate::fork_evidence::verify_receipt_fork_lineage(
                fork_pin.as_ref(),
                (expected_seq, prev.as_str()),
                body,
            )?;
            if fork_pin != body.fork_pin {
                fork_pin.clone_from(&body.fork_pin);
            }
            if body.logical_time < time_floor {
                return Err(corrupt("receipt logical time goes back"));
            }
            time_floor = body.logical_time;
            if body.quantity.is_some() != body.quantity_result.is_some()
                || (body.quantity_intent.is_some() && body.quantity.is_none())
                || body.quantity.as_ref().is_some_and(|reqs| {
                    reqs.is_empty()
                        || reqs.len() > 100
                        || body
                            .quantity_result
                            .as_ref()
                            .is_none_or(|res| res.len() != reqs.len())
                })
            {
                return Err(corrupt("quantity receipt provenance is incomplete"));
            }
            if body.first_event_seq != next(expected_seq, "seq")? {
                return Err(corrupt("receipt span does not continue the ledger"));
            }
            let end = body
                .first_event_seq
                .checked_add(body.event_count)
                .ok_or_else(|| corrupt("event span out of range"))?;
            let batch_entries = self.ledger_entries_span_with_pin(
                &mut ahead,
                body.event_count,
                body.fork_pin.as_ref(),
            )?;
            let mut entries_iter = batch_entries.into_iter();
            for seq in body.first_event_seq..end {
                let entry = entries_iter
                    .next()
                    .ok_or_else(|| corrupt("receipt names events past the ledger head"))?;
                if entry.seq != seq {
                    return Err(CellError::LedgerCorrupt {
                        seq: entry.seq,
                        reason: "sequence gap".to_owned(),
                    });
                }
                if entry.prev_hash != prev {
                    return Err(CellError::LedgerCorrupt {
                        seq: entry.seq,
                        reason: "previous hash does not chain".to_owned(),
                    });
                }
                if entry.commit_seq != body.commit_seq
                    || entry.world != body.world
                    || entry.fork_pin != body.fork_pin
                {
                    return Err(corrupt("an event does not belong to its receipt"));
                }
                if let Some(requests) = body.quantity.as_ref() {
                    let q_corrupt =
                        || CellError::from(norn_kernel::quantity::QuantityError::Corrupt);
                    if let Some(marker) = crate::quantity::boundary_marker(&entry, body)?
                        && boundary.replace(marker).is_some()
                    {
                        return Err(q_corrupt());
                    }
                    let count = u64::try_from(requests.len()).map_err(|_r| q_corrupt())?;
                    let start = end.checked_sub(count).ok_or_else(q_corrupt)?;
                    if seq >= start {
                        let idx =
                            usize::try_from(seq.saturating_sub(start)).map_err(|_r| q_corrupt())?;
                        let request = requests.get(idx).ok_or_else(q_corrupt)?;
                        if boundary.is_none_or(|b| body.first_event_seq < b.seq)
                            || entry.event != crate::quantity::transition_event(request)?
                        {
                            return Err(q_corrupt());
                        }
                    } else if entry.event.get("type").and_then(Value::as_str)
                        == Some("quantity.transition")
                    {
                        return Err(q_corrupt());
                    }
                }
                prev = entry.hash;
                expected_seq = seq;
            }
            if body.ledger_head != prev {
                return Err(corrupt("receipt head does not match the ledger"));
            }
            if let Some(requests) = body.quantity.as_ref() {
                if body.event_count
                    < u64::try_from(requests.len())
                        .map_err(|_r| norn_kernel::quantity::QuantityError::Corrupt)?
                {
                    return Err(norn_kernel::quantity::QuantityError::Corrupt.into());
                }
                if base > 0 {
                    for request in requests.iter() {
                        crate::quantity::verify_transition_projection(
                            self.conn,
                            &body.world,
                            body.commit_seq,
                            request,
                        )?;
                    }
                }
            }
            if let Some(replay) = qty_replay.as_mut() {
                replay.step_receipt(&receipt)?;
            }
            if let Some(log) = transparency.as_deref_mut() {
                log.push(&receipt.hash);
            }
        }
        let trailing_from = if expected_seq == 0 {
            0
        } else {
            next(expected_seq, "seq")?
        };
        if let Some(trailing) = self.conn.query_optional(
            &format!(
                "SELECT \"seq\" FROM \"{LEDGER}\" WHERE \"seq\" >= ?1 ORDER BY \"seq\" LIMIT 1"
            ),
            params![to_i64(trailing_from, "seq")?],
            |r| r.get::<i64>(0),
        )? {
            return Err(CellError::LedgerCorrupt {
                seq: to_u64(trailing, "seq")?,
                reason: "ledger events without a receipt".to_owned(),
            });
        }
        crate::quantity::validate_boundary(self.conn, boundary)?;
        if let Some(replay) = qty_replay {
            replay.verify_tables(self.conn)?;
        }
        Ok((
            LedgerHead {
                seq: expected_seq,
                hash: prev,
                commits: expected_commit,
            },
            boundary,
        ))
    }
}

fn unproven_at(entry: &LedgerEntry, error: CellError) -> CellError {
    if let CellError::HistoricalValueUnproven(r) = error {
        CellError::HistoricalValueUnproven(format!(
            "ledger seq {} (commit {}): {r}",
            entry.seq, entry.commit_seq
        ))
    } else {
        error
    }
}
