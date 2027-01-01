use std::collections::BTreeSet;
use std::sync::Arc;

use norn_ir::RuntimeValue as Value;
use serde::{Deserialize, Serialize};

use super::{HostReader, next, receipt_by_key, to_i64, to_u64};
use crate::commit_log::{COMMITS_AHEAD, Entry};
use crate::engine::{MAX_SAFE_INTEGER, SqlEngine, params, params_ref};
use crate::error::CellError;
use crate::store::{MAIN_WORLD, Receipt, SignInsEnded};
use crate::system::{GENESIS_HASH, LEDGER};

const ENDED_SIGN_INS: &str =
    r#"SELECT "seq" FROM "_norn_ledger" WHERE "event_kind" = 5 AND "seq" > ?1 ORDER BY "seq""#;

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
        let newest = crate::commit_log::newest_commit(self.conn)?;
        let (_, hash) = crate::commit_log::hashes_before(self.conn, next(newest, "commit_seq")?)?;
        let seq = crate::commit_log::highest(self.conn, LEDGER, "seq")?;
        Ok((seq, hash))
    }

    pub(crate) fn ledger_ends_at(&self, head: &LedgerHead) -> Result<bool, CellError> {
        let seq = crate::commit_log::highest(self.conn, LEDGER, "seq")?;
        if seq != head.seq {
            return Ok(false);
        }
        let Some(row) = self.ledger_rows(seq, Some(1))?.pop() else {
            return Ok(head.hash == GENESIS_HASH);
        };
        let Some(entry) =
            crate::commit_log::entry_at(self.conn, to_u64(row.commit, "commit_seq")?)?
        else {
            return Ok(false);
        };
        Ok(entry
            .ledger_entries()?
            .last()
            .is_some_and(|event| event.seq == seq && event.hash == head.hash))
    }

    pub fn ledger(&self, from: u64) -> Result<Vec<LedgerEntry>, CellError> {
        self.check_ledger(from.saturating_sub(1))?;
        self.ledger_range_with(from, None)
    }

    pub fn ledger_page(&self, after: u64, limit: usize) -> Result<Vec<LedgerEntry>, CellError> {
        self.check_ledger(after)?;
        if !matches!(i64::try_from(after), Ok(v) if v < MAX_SAFE_INTEGER) {
            return Ok(Vec::new());
        }
        self.ledger_range_with(after.saturating_add(1), Some(limit))
    }

    pub fn sign_ins_ended_after(&self, after: u64) -> Result<Vec<(u64, SignInsEnded)>, CellError> {
        self.check_live()?;
        crate::commit_log::stored_rows(
            self.conn,
            ENDED_SIGN_INS,
            params_ref![to_i64(after, "seq")?],
        )?
        .into_iter()
        .map(|(seq, _row)| {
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

    fn proven_entries(&self, entry: &Entry) -> Result<Vec<LedgerEntry>, CellError> {
        let entries = entry.ledger_entries()?;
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
        crate::commit_log::check_indexes(self.conn, &[(&entry, &entries)])?;
        Ok(entry.receipt == record.receipt && entries == record.entries)
    }

    fn ledger_rows(&self, from: u64, limit: Option<usize>) -> Result<Vec<LedgerRow>, CellError> {
        let limit = limit.map_or(-1, |l| {
            i64::try_from(l)
                .unwrap_or(MAX_SAFE_INTEGER)
                .min(MAX_SAFE_INTEGER)
        });
        crate::commit_log::stored_rows(
            self.conn,
            &format!("SELECT \"seq\", \"commit_seq\", \"world\" FROM \"{LEDGER}\" WHERE \"seq\" >= ?1 ORDER BY \"seq\" LIMIT ?2"),
            crate::engine::params_ref![to_i64(from, "seq")?, limit],
        )?
            .into_iter()
            .map(|(seq, row)| {
                Ok(LedgerRow {
                    seq,
                    commit: row.get(1)?,
                    world: row.get(2)?,
                })
            })
            .collect()
    }

    fn check_last_event(&self, last: u64) -> Result<(), CellError> {
        let newest = crate::commit_log::newest_commit(self.conn)?;
        crate::commit_log::check_end(self.conn, newest)?;
        let Some(receipt) = self.verified_receipt_at(newest)? else {
            return Ok(());
        };
        let (first, count) = (receipt.body.first_event_seq, receipt.body.event_count);
        let saved = crate::history_selection::receipt_last_sequence(first, count)
            .ok_or_else(|| corrupt(newest, "the event range does not fit"))?;
        if saved > last {
            return Err(corrupt(saved, "ledger sequence gap"));
        }
        Ok(())
    }

    fn ledger_range_with(
        &self,
        from: u64,
        limit: Option<usize>,
    ) -> Result<Vec<LedgerEntry>, CellError> {
        let from = from.max(1);
        let rows = self.ledger_rows(from, limit)?;
        if rows.first().is_some_and(|row| row.seq != from) {
            return Err(corrupt(from, "ledger sequence gap"));
        }
        if limit.is_none_or(|limit| rows.len() < limit) {
            let last = rows
                .last()
                .map_or_else(|| from.saturating_sub(1), |row| row.seq);
            self.check_last_event(last)?;
        }
        for (before, row) in rows.iter().zip(rows.iter().skip(1)) {
            if row.seq != next(before.seq, "seq")? {
                return Err(corrupt(row.seq, "ledger sequence gap"));
            }
        }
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
                let mut events = entry.ledger_entries()?.into_iter();
                while let Some(row) = rows.next_if(|row| row.commit == commit) {
                    let event = events
                        .by_ref()
                        .find(|event| event.seq == row.seq && event.world == row.world)
                        .ok_or_else(|| corrupt(row.seq, "the commit has no event here"))?;
                    self.verify_durable_event(&event.world, event.commit_seq, &event.event)
                        .map_err(|e| unproven_at(&event, e))?;
                    out.push(event);
                }
            }
        }
        if let Some(row) = rows.next() {
            return Err(corrupt(row.seq, "ledger events without a receipt"));
        }
        Ok(out)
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
            let page = self.page_after(limit, (last, most.min(COMMITS_AHEAD)), |after, most| {
                crate::commit_log::entries_after(self.conn, after, most)
            })?;
            if page.is_empty() {
                crate::commit_log::check_end(self.conn, last)?;
                break;
            }
            for receipt in page {
                let commit_seq = receipt.body.commit_seq;
                if commit_seq != next(last, "commit_seq")? {
                    return Err(corrupt(commit_seq, "commit sequence gap"));
                }
                last = commit_seq;
                receipts.push(Arc::unwrap_or_clone(receipt));
            }
        }
        Ok(receipts)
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

    fn entry_pages_from(
        &self,
        checkpoint: u64,
    ) -> impl Iterator<Item = Result<Vec<Entry>, CellError>> + '_ {
        let mut after = Some(checkpoint);
        std::iter::from_fn(move || {
            let page = crate::commit_log::entries_after(self.conn, after?, COMMITS_AHEAD);
            after = match &page {
                Ok(entries) => Some(entries.last()?.commit_seq),
                Err(_) => None,
            };
            Some(page)
        })
    }

    pub fn receipt_at(&self, commit_seq: u64) -> Result<Option<Receipt>, CellError> {
        Ok(self.entry_at(commit_seq)?.map(|entry| entry.receipt))
    }

    pub(crate) fn entry_at(&self, commit_seq: u64) -> Result<Option<Entry>, CellError> {
        self.check_live()?;
        let Some(before) = commit_seq.checked_sub(1) else {
            return Ok(None);
        };
        match crate::commit_log::entries_after(self.conn, before, 1)?.pop() {
            Some(entry) if entry.commit_seq == commit_seq => Ok(Some(entry)),
            Some(entry) => Err(corrupt(entry.commit_seq, "commit sequence gap")),
            None => {
                crate::commit_log::check_end(self.conn, before)?;
                Ok(None)
            }
        }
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
            .ledger_range_with(base, Some(1))?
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
        for page in self.entry_pages_from(checkpoint.commits) {
            let mut checked = Vec::new();
            for entry in page? {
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
                indexed.count(body);
                for entry in &batch_entries {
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
                        if let Some(marker) = crate::quantity::boundary_marker(entry, body)?
                            && boundary.replace(marker).is_some()
                        {
                            return Err(q_corrupt());
                        }
                        let count = u64::try_from(requests.len()).map_err(|_r| q_corrupt())?;
                        let start = end.checked_sub(count).ok_or_else(q_corrupt)?;
                        if seq >= start {
                            let idx = usize::try_from(seq.saturating_sub(start))
                                .map_err(|_r| q_corrupt())?;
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
                    prev.clone_from(&entry.hash);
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
                checked.push((entry, batch_entries));
            }
            let checked: Vec<_> = checked
                .iter()
                .map(|(entry, entries)| (entry, entries.as_slice()))
                .collect();
            crate::commit_log::check_indexes(self.conn, &checked)?;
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
        if checkpoint.commits == 0 {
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
