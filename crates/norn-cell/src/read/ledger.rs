use std::collections::BTreeSet;

use norn_ir::RuntimeValue as Value;
use serde::{Deserialize, Serialize};

use super::{HostReader, next, receipt_by_key, to_i64, to_u64};
use crate::commit_log::{COMMITS_AHEAD, Entry};
use crate::engine::{MAX_SAFE_INTEGER, SqlEngine, SqlRow, params};
use crate::error::CellError;
use crate::store::Receipt;
use crate::system::{GENESIS_HASH, LEDGER};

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

struct LedgerRow {
    seq: u64,
    commit: i64,
    world: String,
}

fn corrupt(seq: u64, reason: &str) -> CellError {
    CellError::LedgerCorrupt {
        seq,
        reason: reason.to_owned(),
    }
}

impl<E: SqlEngine> HostReader<'_, E> {
    pub(crate) fn next_commit_seq(&self) -> Result<u64, CellError> {
        next(crate::commit_log::newest_commit(self.conn)?, "commit_seq")
    }

    pub(crate) fn ledger_tail(&self) -> Result<(u64, String), CellError> {
        let newest = crate::commit_log::newest_commit(self.conn)?;
        let (_, hash) = crate::commit_log::hashes_before(self.conn, next(newest, "commit_seq")?)?;
        let seq = self.conn.query_row(
            &format!("SELECT COALESCE(MAX(\"seq\"), 0) FROM \"{LEDGER}\""),
            params![],
            |row| row.get(0),
        )?;
        Ok((to_u64(seq, "seq")?, hash))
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

    fn proven_entries(&self, entry: &Entry) -> Result<Vec<LedgerEntry>, CellError> {
        let entries = entry.ledger_entries(self.conn)?;
        for entry in &entries {
            self.verify_durable_event(&entry.world, entry.commit_seq, &entry.event)
                .map_err(|error| unproven_at(entry, error))?;
        }
        Ok(entries)
    }

    pub(crate) fn holds_save(
        &self,
        record: &crate::export::ExportRecord,
    ) -> Result<bool, CellError> {
        self.check_live()?;
        let commit_seq = record.receipt.body.commit_seq;
        let Some(entry) = crate::commit_log::entry_at(self.conn, commit_seq)? else {
            return Ok(false);
        };
        let body = &entry.receipt.body;
        for request in body.quantity.as_ref().iter().flat_map(|all| &all.0) {
            crate::quantity::verify_transition_projection(
                self.conn,
                &body.world,
                body.commit_seq,
                request,
            )?;
        }
        let entries = self.proven_entries(&entry)?;
        crate::commit_log::check_indexes(self.conn, &entry, &entries)?;
        Ok(entry.receipt == record.receipt && entries == record.entries)
    }

    fn ledger_rows(&self, from: u64, limit: Option<usize>) -> Result<Vec<LedgerRow>, CellError> {
        let limit = limit.map_or(-1, |l| {
            i64::try_from(l)
                .unwrap_or(MAX_SAFE_INTEGER)
                .min(MAX_SAFE_INTEGER)
        });
        self.conn
            .query(
                &format!("SELECT \"seq\", \"commit_seq\", \"world\" FROM \"{LEDGER}\" WHERE \"seq\" >= ?1 ORDER BY \"seq\" LIMIT ?2"),
                params![to_i64(from, "seq")?, limit],
            )?
            .into_iter()
            .map(|values| {
                let row = SqlRow(values);
                Ok(LedgerRow {
                    seq: to_u64(row.get(0)?, "seq")?,
                    commit: row.get(1)?,
                    world: row.get(2)?,
                })
            })
            .collect()
    }

    fn ledger_range_with(
        &self,
        from: u64,
        limit: Option<usize>,
        verify: bool,
    ) -> Result<Vec<LedgerEntry>, CellError> {
        let rows = self.ledger_rows(from, limit)?;
        let store_pin = (!rows.is_empty())
            .then(|| crate::fork::read_pin_unvalidated_state(self.conn))
            .transpose()?
            .flatten();
        let mut commits: Vec<i64> = rows.iter().map(|row| row.commit).collect();
        commits.dedup();
        let mut out = Vec::with_capacity(rows.len());
        let mut rows = rows.into_iter().peekable();
        for page in commits.chunks(usize::try_from(COMMITS_AHEAD).unwrap_or(1)) {
            for entry in crate::commit_log::entries_at(self.conn, page)? {
                let commit = to_i64(entry.commit_seq, "commit_seq")?;
                let pinned = entry.receipt.body.fork_pin.is_some();
                if pinned
                    && store_pin
                        .as_ref()
                        .is_none_or(|pin| entry.commit_seq <= pin.main_horizon)
                {
                    return Err(corrupt(entry.commit_seq, "entry hash does not verify"));
                }
                let mut events = entry.ledger_entries(self.conn)?.into_iter();
                while let Some(row) = rows.next_if(|row| row.commit == commit) {
                    let event = events
                        .by_ref()
                        .find(|event| event.seq == row.seq && event.world == row.world)
                        .ok_or_else(|| corrupt(row.seq, "the commit has no event here"))?;
                    if verify {
                        self.verify_durable_event(&event.world, event.commit_seq, &event.event)
                            .map_err(|e| unproven_at(&event, e))?;
                    }
                    out.push(event);
                }
            }
        }
        if let Some(row) = rows.next() {
            return Err(corrupt(row.seq, "ledger events without a receipt"));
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
        self.receipts_after(0, usize::MAX)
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
        let mut receipts: Vec<Receipt> = Vec::new();
        let mut last = after;
        while receipts.len() < limit {
            let most = u32::try_from(limit.saturating_sub(receipts.len())).unwrap_or(u32::MAX);
            let page = crate::commit_log::entries_after(self.conn, last, most.min(COMMITS_AHEAD))?;
            if page.is_empty() {
                crate::commit_log::check_end(self.conn, last)?;
                break;
            }
            for entry in page {
                if entry.commit_seq != next(last, "commit_seq")? {
                    return Err(corrupt(entry.commit_seq, "commit sequence gap"));
                }
                last = entry.commit_seq;
                receipts.push(entry.receipt);
            }
        }
        Ok(receipts)
    }

    fn entry_stream_from(
        &self,
        checkpoint: u64,
    ) -> impl Iterator<Item = Result<Entry, CellError>> + '_ {
        let (mut page, mut after, mut done) =
            (std::collections::VecDeque::new(), checkpoint, false);
        std::iter::from_fn(move || {
            if page.is_empty() && !done {
                match crate::commit_log::entries_after(self.conn, after, COMMITS_AHEAD) {
                    Ok(entries) => {
                        done = entries.is_empty();
                        page = entries.into();
                    }
                    Err(error) => {
                        done = true;
                        return Some(Err(error));
                    }
                }
            }
            let entry: Entry = page.pop_front()?;
            after = entry.commit_seq;
            Some(Ok(entry))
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
        let mut indexed = crate::commit_log::Indexed::default();
        let mut qty_replay = (base == 0).then(crate::quantity::QuantityReplay::default);
        let (mut expected_seq, mut expected_commit, mut prev) =
            (base, checkpoint.commits, checkpoint.hash.clone());
        for entry in self.entry_stream_from(checkpoint.commits) {
            let entry = entry?;
            let receipt = &entry.receipt;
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
            let batch_entries = self.proven_entries(&entry)?;
            crate::commit_log::check_indexes(self.conn, &entry, &batch_entries)?;
            indexed.count(body);
            for entry in batch_entries {
                let seq = entry.seq;
                if entry.prev_hash != prev {
                    return Err(CellError::LedgerCorrupt {
                        seq,
                        reason: "previous hash does not chain".to_owned(),
                    });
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
                replay.step_receipt(receipt)?;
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
        crate::commit_log::check_end(self.conn, expected_commit)?;
        if base == 0 {
            indexed.check(self.conn)?;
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
