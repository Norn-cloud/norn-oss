//! AUTOMATION-OUTBOX-1 (Core 04): transactional automation trigger outbox,
//! lossless overflow continuation, and indexed trigger projection.
//!
//! Matching automation trigger candidates are recorded inside the same `SQLite`
//! transaction as the triggering write (direct action calls, bound flow calls,
//! approved proposals, or raw fact writes). Active, enabled, authority-bound
//! write and action triggers are projected transactionally into
//! `_norn_retained_automation_trigger` inside `SqlEngine::definition_writes`.
//! The commit path probes only touched root hierarchies and committed
//! `norn.ActionCall` ids via indexed `LIMIT 1` lookups, skips snapshot reads
//! and JSON serialization when no rule matches, captures at most
//! [`MAX_PREIMAGES_PER_COMMIT`] preimages, pages rules with keyset
//! cursors (`LIMIT` [`RULE_PAGE_LIMIT`]) so no unbounded rule list is ever
//! materialized in a commit, records up to [`MAX_CANDIDATES_PER_COMMIT`]
//! candidates inline, and persists one idempotent continuation row in
//! `_norn_automation_outbox_continuation` in the same transaction when
//! matching crosses the inline bound. A business write is never refused or
//! rolled back because of hidden automation rules.
//!
//! ## Replay-stable order (matcher version 2)
//! Written targets are matched in `(nfc(root_type), nfc(object_id), root_type,
//! object_id)` order and committed action calls in `(nfc(call_key), call_key)`
//! order. An export canonicalizes every string to NFC, so a restore replays
//! the NFC identities: ordering by them first makes the live and replayed
//! traversals pause at the same target. Raw bytes break ties between
//! identities that only differ before normalization.
//!
//! A cursor alone does not prove a replay equivalent: two traversals can
//! pause at the same target after emitting different candidates. So a paused
//! commit's export also carries [`AutomationInlineEvidence`], and a restore
//! accepts the continuation only when the replayed cursor and inline
//! candidate set both match. Matcher version 1 (the first v7 builds) ordered
//! raw bytes, captured every preimage and exported no evidence; a v1
//! continuation restores only when its cursor matches and no target id in
//! the commit is NFC-ambiguous. Anything else is refused with
//! [`CellError::AutomationMatcherUnreplayable`]. Target ids that collide under
//! NFC within one commit cannot restore at all: the exported batch is NFC
//! (`ExportRecord::batch`), so the restored store would hold fewer objects.
//!
//! ## Snapshot semantics (filtered per rule against `rule.object_type`)
//! - **Created / sibling replacement** (`event:created`): `before_values = None`,
//!   `after_values = Some(after)`. Replacing subtype A with sibling B in one
//!   commit fires `event:created` with `before_values = None` for rules on B
//!   and `event:updated` for rules on their common ancestor.
//! - **Updated** (`event:updated`): `before_values = Some(before)`,
//!   `after_values = Some(after)`.
//! - **Lifecycle entry** (`lifecycle_entered`): the after-state matches and
//!   the before-state did not. Creation into the state counts as entry, with
//!   `before_values = None`.
//! - **Action triggers** (`event:action`): driven from committed `norn.ActionCall`
//!   records in the same transaction: deleted target -> `Some(before)` / `None`;
//!   unchanged target -> `Some(before)` / `Some(after)` (`before == after`);
//!   absent receipt-only target -> `None` / `None`.
//!
//! ## Retirement & U2 obligations (`Core 04` / `Core 05 AUTH-ATTENUATE-1`)
//! - **Retirement & live authority:** retiring an automation deletes its
//!   trigger-index row and marks its pending outbox candidates void
//!   (`voided_commit_seq = commit_seq`) in the same transaction. No trigger
//!   actor grant is stored on candidates; U2 must require the candidate's
//!   revision to remain the current active revision and reauthorize the
//!   author's live grant (`parent_grant_ids` + `author`) and concrete target
//!   row under the dispatch hold.
//! - **Lossless continuation expansion:** select each rule's latest retained
//!   revision at or below the pinned definitions version, then filter to
//!   active, enabled, bound rules. Resume from receipt writes, retained action
//!   calls, and historical versions (including tombstones) with the recorded
//!   matcher version and cursor. Insert candidates idempotently before
//!   draining and apply the dispatch checks above. During a scrub,
//!   retry gated as-of reads without advancing the cursor. Retain the required
//!   history until expansion completes.

mod candidate_codec;
mod capture;
mod continuation;
mod evidence;
mod trigger_index;

use std::collections::{BTreeMap, HashMap};

use norn_ir::RuntimeValue as Value;
use serde::{Deserialize, Serialize};

use crate::Model;
use crate::codec::canonical_json;
use crate::engine::{SqlEngine, params};
use crate::error::CellError;
use crate::read::{HostReader, ObjectRecord, to_i64};
use crate::store::{CommitBatch, WrittenRow};

use capture::{
    ActionCallMeta, action_calls_in_batch, at_or_after, extract_action_call, replay_key,
};
pub(crate) use capture::{AutomationWatch, capture_before, preimage_limit};
use continuation::REPLAYABLE_MATCHER_VERSIONS;
pub use continuation::{
    AUTOMATION_MATCHER_VERSION, AutomationContinuationCursor, AutomationOutboxContinuation,
    current_engine_version,
};
pub use evidence::AutomationInlineEvidence;
use evidence::{commit_has_nfc_ambiguous_target, inline_evidence};
use trigger_index::{
    Page1Cache, RulePage, TriggerMatcher, WatchedRule, query_action_rules_page,
    query_row_rules_page,
};
pub(crate) use trigger_index::{sync_trigger_index, void_retired};

/// The transactional trigger outbox table.
pub(crate) const AUTOMATION_OUTBOX: &str = "_norn_automation_outbox";

/// Maximum automation trigger candidates recorded inline inside one triggering
/// commit. Additional matches are never dropped and never refuse the commit:
/// one idempotent continuation row is written in the same transaction for U2
/// to expand from committed history.
pub const MAX_CANDIDATES_PER_COMMIT: usize = 256;

/// Maximum indexed automation rules fetched per keyset-paged `SQLite` query
/// during a commit.
pub const RULE_PAGE_LIMIT: usize = 64;

/// Maximum `(written object × rule)` evaluations performed inline during one
/// commit before yielding to a transactional continuation row.
pub const MAX_RULE_SCANS_PER_COMMIT: usize = 4_096;

/// Maximum pre-commit object snapshots (preimages) captured for inline
/// matching in one commit. Each inline candidate retains at most one preimage,
/// so the snapshot budget is the candidate budget: targets past it, in
/// replay order, are never read before the write and are deferred to the
/// continuation, which reconstructs their preimages from committed history.
pub const MAX_PREIMAGES_PER_COMMIT: usize = MAX_CANDIDATES_PER_COMMIT;

/// The outbox, continuation, and trigger-projection DDL, applied with the
/// other system tables (purely additive).
pub(crate) const DDL: [&str; 10] = [
    r#"CREATE TABLE IF NOT EXISTS "_norn_automation_outbox" (
  "world" TEXT NOT NULL,
  "automation_id" TEXT NOT NULL,
  "revision" INTEGER NOT NULL,
  "trigger_commit_seq" INTEGER NOT NULL,
  "object_type" TEXT NOT NULL,
  "object_id" TEXT NOT NULL,
  "object_version" INTEGER NOT NULL,
  "trigger_kind" TEXT NOT NULL,
  "action_id" TEXT,
  "before_values" TEXT,
  "after_values" TEXT,
  "recorded_at_ms" INTEGER NOT NULL,
  "consumed_commit_seq" INTEGER,
  "voided_commit_seq" INTEGER,
  PRIMARY KEY ("world", "automation_id", "revision", "trigger_commit_seq", "object_type", "object_id", "object_version")
)"#,
    r#"CREATE INDEX IF NOT EXISTS "_norn_automation_outbox/pending" ON "_norn_automation_outbox" ("world", "trigger_commit_seq", "automation_id", "revision", "object_type", "object_id", "object_version") WHERE "consumed_commit_seq" IS NULL AND "voided_commit_seq" IS NULL"#,
    r#"CREATE INDEX IF NOT EXISTS "_norn_automation_outbox/commit" ON "_norn_automation_outbox" ("world", "trigger_commit_seq", "automation_id", "revision", "object_type", "object_id", "object_version")"#,
    r#"CREATE INDEX IF NOT EXISTS "_norn_automation_outbox/automation" ON "_norn_automation_outbox" ("automation_id", "revision") WHERE "consumed_commit_seq" IS NULL AND "voided_commit_seq" IS NULL"#,
    r#"CREATE TABLE IF NOT EXISTS "_norn_automation_outbox_continuation" (
  "trigger_commit_seq" INTEGER NOT NULL,
  "world" TEXT NOT NULL,
  "cursor" TEXT NOT NULL,
  "storage_version" INTEGER NOT NULL,
  "engine_version" TEXT NOT NULL,
  "definitions_version" INTEGER NOT NULL,
  "matcher_version" INTEGER NOT NULL,
  "recorded_at_ms" INTEGER NOT NULL,
  "completed_commit_seq" INTEGER,
  PRIMARY KEY ("trigger_commit_seq")
)"#,
    r#"CREATE INDEX IF NOT EXISTS "_norn_automation_outbox_continuation/pending" ON "_norn_automation_outbox_continuation" ("world", "trigger_commit_seq") WHERE "completed_commit_seq" IS NULL"#,
    r#"CREATE TABLE IF NOT EXISTS "_norn_retained_automation_trigger" (
  "automation_id" TEXT NOT NULL,
  "revision" INTEGER NOT NULL,
  "object_type" TEXT NOT NULL,
  "root_type" TEXT NOT NULL,
  "trigger_kind" TEXT NOT NULL,
  "action_id" TEXT,
  "lifecycle_property" TEXT,
  "lifecycle_state" TEXT,
  PRIMARY KEY ("automation_id")
)"#,
    r#"CREATE INDEX IF NOT EXISTS "_norn_retained_automation_trigger/type" ON "_norn_retained_automation_trigger" ("object_type", "automation_id") WHERE "trigger_kind" != 'event:action'"#,
    r#"CREATE INDEX IF NOT EXISTS "_norn_retained_automation_trigger/root" ON "_norn_retained_automation_trigger" ("root_type", "trigger_kind")"#,
    r#"CREATE INDEX IF NOT EXISTS "_norn_retained_automation_trigger/action" ON "_norn_retained_automation_trigger" ("action_id", "automation_id") WHERE "trigger_kind" = 'event:action'"#,
];

/// Dedupe key of one automation trigger candidate.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AutomationTriggerKey {
    /// Admitted automation definition id.
    pub automation_id: String,
    /// Installed revision of the automation definition at trigger time.
    pub revision: u64,
    /// Commit sequence of the triggering write.
    pub trigger_commit_seq: u64,
    /// Concrete object type written or targeted by the triggering commit.
    pub object_type: String,
    /// Target object id.
    pub object_id: String,
    /// Target object version in the triggering commit (or existing/0 for an
    /// unchanged or absent receipt-only action call).
    pub object_version: u64,
}

/// Lifecycle state of one durable [`AutomationTriggerCandidate`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AutomationTriggerStatus {
    /// Waiting to be drained or voided.
    Pending,
    /// Drained by this commit sequence.
    Consumed(u64),
    /// Voided before drain by a `:retire` commit at this sequence.
    Voided(u64),
}

impl AutomationTriggerStatus {
    /// Build from mutually exclusive optional consumed / voided commit sequences.
    pub(crate) fn from_commits(
        consumed: Option<u64>,
        voided: Option<u64>,
    ) -> Result<Self, &'static str> {
        match (consumed, voided) {
            (None, None) => Ok(Self::Pending),
            (Some(seq), None) => Ok(Self::Consumed(seq)),
            (None, Some(seq)) => Ok(Self::Voided(seq)),
            (Some(_), Some(_)) => Err("automation trigger cannot be both consumed and voided"),
        }
    }

    /// Commit sequence that drained this candidate, or `None` unless consumed.
    #[must_use]
    pub const fn consumed_commit_seq(self) -> Option<u64> {
        match self {
            Self::Consumed(seq) => Some(seq),
            Self::Pending | Self::Voided(_) => None,
        }
    }

    /// Commit sequence that voided this candidate, or `None` unless voided.
    #[must_use]
    pub const fn voided_commit_seq(self) -> Option<u64> {
        match self {
            Self::Voided(seq) => Some(seq),
            Self::Pending | Self::Consumed(_) => None,
        }
    }
}

/// One durable automation trigger candidate recorded inside the triggering
/// commit transaction.
#[derive(Debug, Clone, PartialEq)]
pub struct AutomationTriggerCandidate {
    /// World in which the triggering write committed.
    pub world: String,
    /// Dedupe key pinning automation revision, commit sequence, and object version.
    pub key: AutomationTriggerKey,
    /// Matched trigger kind (`event:created`, `event:updated`, `event:action`,
    /// or `lifecycle_entered`).
    pub trigger_kind: String,
    /// Triggering action id when the commit carried an `ActionCall` for this target.
    pub action_id: Option<String>,
    /// Exact pre-commit stored property values filtered against the rule's
    /// watched type (`None` on create, sibling replacement, or absent target).
    pub before_values: Option<BTreeMap<String, Value>>,
    /// Exact post-commit stored property values filtered against the rule's
    /// watched type (`None` when the target was deleted or absent).
    pub after_values: Option<BTreeMap<String, Value>>,
    /// Logical time (ms) of the triggering commit.
    pub recorded_at_ms: u64,
    /// Whether this candidate is pending, consumed, or voided.
    pub status: AutomationTriggerStatus,
}

impl AutomationTriggerCandidate {
    /// Commit sequence that drained this candidate, or `None` while pending or voided.
    #[must_use]
    pub const fn consumed_commit_seq(&self) -> Option<u64> {
        self.status.consumed_commit_seq()
    }

    /// Commit sequence of the `:retire` commit that voided this candidate, or `None`.
    #[must_use]
    pub const fn voided_commit_seq(&self) -> Option<u64> {
        self.status.voided_commit_seq()
    }
}

fn row_rule_matches(
    matcher: &TriggerMatcher,
    before_record: Option<&ObjectRecord>,
    after_record: Option<&ObjectRecord>,
) -> bool {
    match matcher {
        TriggerMatcher::Created => before_record.is_none() && after_record.is_some(),
        TriggerMatcher::Updated => before_record.is_some() && after_record.is_some(),
        TriggerMatcher::LifecycleEntered { property, state } => {
            let entered = after_record
                .and_then(|record| record.values.get(property))
                .and_then(Value::as_str)
                == Some(state.as_str());
            let was_in = before_record
                .and_then(|record| record.values.get(property))
                .and_then(Value::as_str)
                == Some(state.as_str());
            entered && !was_in
        }
        TriggerMatcher::Action { .. } => false,
    }
}

/// Lazily serializes one `ObjectRecord`'s stored values to canonical JSON only
/// when a rule actually matches and retains that snapshot after type filtering.
struct LazySnapshot<'a> {
    record: Option<&'a ObjectRecord>,
    cached: Option<String>,
}

impl<'a> LazySnapshot<'a> {
    const fn new(record: Option<&'a ObjectRecord>) -> Self {
        Self {
            record,
            cached: None,
        }
    }

    fn json_for(&mut self, model: &Model, watched_type: &str) -> Result<Option<&str>, CellError> {
        let Some(record) = self
            .record
            .filter(|rec| model.is_a(&rec.object_type, watched_type))
        else {
            return Ok(None);
        };
        if self.cached.is_none() {
            self.cached = Some(canonical_json(&Value::Object(record.values.clone()))?);
        }
        Ok(self.cached.as_deref())
    }
}

struct CandidateEmit<'a> {
    world: &'a str,
    commit_seq: u64,
    recorded_at_ms: u64,
    object_type: &'a str,
    object_id: &'a str,
    object_version: u64,
    action_id: Option<&'a str>,
}

#[derive(Default)]
struct MatchBudget {
    emitted: usize,
    scanned: usize,
}

impl MatchBudget {
    const fn candidates_exhausted(&self) -> bool {
        self.emitted >= MAX_CANDIDATES_PER_COMMIT
    }

    const fn scans_exhausted(&self) -> bool {
        self.scanned >= MAX_RULE_SCANS_PER_COMMIT
    }

    const fn record_candidate(&mut self) {
        self.emitted = self.emitted.saturating_add(1);
    }

    const fn record_scan(&mut self) {
        self.scanned = self.scanned.saturating_add(1);
    }
}

struct RecordContext<'a> {
    batch: &'a CommitBatch,
    commit_seq: u64,
    watch: &'a AutomationWatch,
    final_rows: &'a BTreeMap<(String, String), &'a WrittenRow>,
    /// `final_rows` in replay order (matcher version 2).
    row_order: &'a [(&'a (String, String), &'a WrittenRow)],
    /// `action_calls` in replay order (matcher version 2).
    call_order: &'a [(&'a String, &'a ActionCallMeta)],
}

struct RowTargetCtx<'a> {
    root: &'a str,
    key: &'a str,
    before_record: Option<&'a ObjectRecord>,
    after_record: Option<&'a ObjectRecord>,
    before_lazy: LazySnapshot<'a>,
    after_lazy: LazySnapshot<'a>,
    emit: CandidateEmit<'a>,
}

struct ActionTargetCtx<'a> {
    call_key: &'a str,
    action_id: &'a str,
    effective_object_type: &'a str,
    before_lazy: LazySnapshot<'a>,
    after_lazy: LazySnapshot<'a>,
    emit: CandidateEmit<'a>,
}

fn emit_candidate<E: SqlEngine>(
    reader: &HostReader<'_, E>,
    rule: &WatchedRule,
    ctx: &CandidateEmit<'_>,
    before_lazy: &mut LazySnapshot<'_>,
    after_lazy: &mut LazySnapshot<'_>,
) -> Result<(), CellError> {
    let model = reader.model();
    let before_json = before_lazy.json_for(model, &rule.object_type)?;
    let after_json = after_lazy.json_for(model, &rule.object_type)?;
    insert_candidate(
        reader.conn,
        ctx,
        &rule.automation_id,
        rule.revision,
        rule.matcher.kind_label(),
        before_json,
        after_json,
    )
}

/// What [`record`] wrote for one commit: the continuation row, when matching
/// paused, and the export-only evidence of the inline candidates before it.
pub(crate) struct RecordedAutomation {
    pub(crate) continuation: Option<AutomationOutboxContinuation>,
    pub(crate) inline: Option<AutomationInlineEvidence>,
}

/// Record matching automation trigger candidates inside the triggering commit's
/// `SQLite` transaction (Pass 1: row-write triggers; Pass 2: `event:action`
/// driven from committed `norn.ActionCall` records).
///
/// Never refuses or rolls back a business write on automation fan-out: rule
/// lookups are keyset-paged with `LIMIT`, at most [`MAX_CANDIDATES_PER_COMMIT`]
/// candidates are written inline, and any remaining work persists one
/// idempotent continuation row in `_norn_automation_outbox_continuation` in the
/// same transaction for U2 to expand from committed history.
///
/// A replay of an exported record with a continuation proves equivalence: the
/// replayed cursor must equal the exported one and the replayed inline
/// candidates must match the record's [`AutomationInlineEvidence`]. A matcher
/// version 1 record carries no evidence; it is accepted only when no target in
/// the commit is [`nfc_ambiguous`](evidence::nfc_ambiguous), since then the live ids are the NFC ids
/// and both orders traverse identical targets identically. Anything else is
/// refused with [`CellError::AutomationMatcherUnreplayable`] before the
/// restore writes its file.
pub(crate) fn record<E: SqlEngine>(
    reader: &HostReader<'_, E>,
    batch: &CommitBatch,
    written: &[WrittenRow],
    commit_seq: u64,
    definitions_version: u64,
    watch: &AutomationWatch,
    retained: Option<&crate::export::ExportRecord>,
) -> Result<RecordedAutomation, CellError> {
    let original = retained.and_then(|record| record.automation_continuation.as_ref());
    if let Some(original) = original
        && !REPLAYABLE_MATCHER_VERSIONS.contains(&original.matcher_version)
    {
        return Err(CellError::EngineUnknownVersion {
            found: format!("automation matcher version {}", original.matcher_version),
        });
    }
    let paused = record_inline(reader, batch, written, commit_seq, watch)?;
    let inline = paused
        .as_ref()
        .map(|_| inline_evidence(reader, &batch.world, commit_seq))
        .transpose()?;
    let recorded = if let Some(export) = retained {
        match (paused.as_ref(), original) {
            (None, None) => RecordedAutomation {
                continuation: None,
                inline,
            },
            (_, Some(row)) => {
                if row.trigger_commit_seq != commit_seq
                    || row.world != batch.world
                    || Some(row.storage_version) != export.storage_version
                    || row.definitions_version != definitions_version
                    || row.recorded_at_ms != batch.logical_time
                    || row.completed_commit_seq.is_some()
                {
                    return Err(CellError::LedgerCorrupt {
                        seq: commit_seq,
                        reason: "automation continuation does not match replay".to_owned(),
                    });
                }
                let same_partition = match (row.matcher_version, export.automation_inline.as_ref())
                {
                    (1, None) => !commit_has_nfc_ambiguous_target(batch, written),
                    (1, Some(_)) | (_, None) => false,
                    (_, Some(evidence)) => inline.as_ref() == Some(evidence),
                };
                if paused.as_ref() != Some(&row.cursor) || !same_partition {
                    return Err(CellError::AutomationMatcherUnreplayable {
                        commit_seq,
                        matcher_version: row.matcher_version,
                    });
                }
                RecordedAutomation {
                    continuation: Some(row.clone()),
                    inline: export.automation_inline.to_option(),
                }
            }
            (Some(_), None) => {
                return Err(CellError::LedgerCorrupt {
                    seq: commit_seq,
                    reason: "automation continuation does not match replay".to_owned(),
                });
            }
        }
    } else {
        RecordedAutomation {
            continuation: paused.map(|cursor| AutomationOutboxContinuation {
                trigger_commit_seq: commit_seq,
                world: batch.world.clone(),
                cursor,
                storage_version: crate::engine_release::STORAGE_VERSION,
                engine_version: current_engine_version(),
                definitions_version,
                matcher_version: AUTOMATION_MATCHER_VERSION,
                recorded_at_ms: batch.logical_time,
                completed_commit_seq: None,
            }),
            inline,
        }
    };
    if let Some(row) = &recorded.continuation {
        continuation::insert_continuation(reader.conn, row)?;
    }
    Ok(recorded)
}

/// The batch's committed action calls, from the same fold
/// [`capture_before`] keyed its preimages by ([`action_calls_in_batch`]).
fn committed_action_calls<E: SqlEngine>(
    reader: &HostReader<'_, E>,
    batch: &CommitBatch,
) -> BTreeMap<String, ActionCallMeta> {
    action_calls_in_batch(batch)
        .into_iter()
        .filter_map(|(key, fields)| {
            extract_action_call(reader, &fields).map(|call| (key.to_owned(), call))
        })
        .collect()
}

fn record_inline<E: SqlEngine>(
    reader: &HostReader<'_, E>,
    batch: &CommitBatch,
    written: &[WrittenRow],
    commit_seq: u64,
    watch: &AutomationWatch,
) -> Result<Option<AutomationContinuationCursor>, CellError> {
    if watch.is_empty() {
        return Ok(None);
    }
    let model = reader.model();
    let action_calls = committed_action_calls(reader, batch);
    let mut final_rows: BTreeMap<(String, String), &WrittenRow> = BTreeMap::new();
    for row in written {
        if model.has_type(&row.object_type) {
            let root = reader.root_type(&row.object_type)?.to_owned();
            final_rows.insert((root, row.key.clone()), row);
        }
    }
    let mut row_order: Vec<(&(String, String), &WrittenRow)> = final_rows
        .iter()
        .map(|(target, row)| (target, *row))
        .collect();
    row_order.sort_by_cached_key(|&(target, _)| replay_key(&target.0, &target.1));
    let mut call_order: Vec<(&String, &ActionCallMeta)> = action_calls.iter().collect();
    call_order.sort_by_cached_key(|&(key, _)| replay_key(norn_kernel::ACTION_CALL_TYPE, key));
    let ctx = RecordContext {
        batch,
        commit_seq,
        watch,
        final_rows: &final_rows,
        row_order: &row_order,
        call_order: &call_order,
    };
    let mut budget = MatchBudget::default();
    let mut paused = if watch.watched_row_roots.is_empty() {
        None
    } else {
        record_row_triggers(reader, &ctx, &mut budget)?
    };
    if paused.is_none() && !watch.watched_actions.is_empty() {
        paused = record_action_triggers(reader, &ctx, &mut budget)?;
    }
    Ok(paused)
}

fn record_row_triggers<E: SqlEngine>(
    reader: &HostReader<'_, E>,
    ctx: &RecordContext<'_>,
    budget: &mut MatchBudget,
) -> Result<Option<AutomationContinuationCursor>, CellError> {
    let model = reader.model();
    let mut actions_by_target = HashMap::new();
    for &(_, call) in ctx.call_order {
        actions_by_target
            .entry((call.target_root.as_str(), call.target_key.as_str()))
            .or_insert(call.action_id.as_str());
    }
    let mut row_cache = Page1Cache::default();
    let row_cutoff = ctx
        .watch
        .row_cutoff
        .as_ref()
        .map(|(root, key)| (root.as_str(), key.as_str()));
    for &(target_key, row) in ctx.row_order {
        let (root, key) = target_key;
        if !ctx.watch.watched_row_roots.contains(root) {
            continue;
        }
        let chain = model.chain(&row.object_type)?;
        let mut first_pages = Vec::with_capacity(chain.len());
        for ancestor in chain {
            let page = row_cache.get_or_load(reader.conn, ancestor, query_row_rules_page)?;
            first_pages.push((ancestor.as_str(), page));
        }
        let Some((first_watched, _)) = first_pages.iter().find(|(_, page)| !page.rules.is_empty())
        else {
            continue;
        };
        if at_or_after(root, key, row_cutoff) {
            return Ok(Some(AutomationContinuationCursor::Row {
                root_type: root.clone(),
                object_id: key.clone(),
                ancestor_type: (*first_watched).to_owned(),
                after_automation_id: None,
            }));
        }
        let before_record = ctx.watch.before.get(target_key).and_then(Option::as_ref);
        let after_record = reader.object(&ctx.batch.world, root, key)?;
        let primary_action = actions_by_target
            .get(&(root.as_str(), key.as_str()))
            .copied();
        let mut target = RowTargetCtx {
            root,
            key,
            before_record,
            after_record: after_record.as_ref(),
            before_lazy: LazySnapshot::new(before_record),
            after_lazy: LazySnapshot::new(after_record.as_ref()),
            emit: CandidateEmit {
                world: &ctx.batch.world,
                commit_seq: ctx.commit_seq,
                recorded_at_ms: ctx.batch.logical_time,
                object_type: &row.object_type,
                object_id: &row.key,
                object_version: row.version,
                action_id: primary_action,
            },
        };
        for (ancestor, first_page) in first_pages {
            if first_page.rules.is_empty() {
                continue;
            }
            if let Some(cursor) =
                match_row_rules_for_ancestor(reader, &mut target, ancestor, first_page, budget)?
            {
                return Ok(Some(cursor));
            }
        }
    }
    Ok(None)
}

fn match_row_rules_for_ancestor<E: SqlEngine>(
    reader: &HostReader<'_, E>,
    target: &mut RowTargetCtx<'_>,
    ancestor: &str,
    first_page: RulePage,
    budget: &mut MatchBudget,
) -> Result<Option<AutomationContinuationCursor>, CellError> {
    let model = reader.model();
    let mut page = first_page;
    let mut after_id: Option<String> = None;
    loop {
        let mut prev_id = after_id;
        for rule in &page.rules {
            if budget.scans_exhausted() {
                return Ok(Some(AutomationContinuationCursor::Row {
                    root_type: target.root.to_owned(),
                    object_id: target.key.to_owned(),
                    ancestor_type: ancestor.to_owned(),
                    after_automation_id: prev_id,
                }));
            }
            budget.record_scan();
            let rule_before = target
                .before_record
                .filter(|rec| model.is_a(&rec.object_type, &rule.object_type));
            let rule_after = target
                .after_record
                .filter(|rec| model.is_a(&rec.object_type, &rule.object_type));
            if row_rule_matches(&rule.matcher, rule_before, rule_after) {
                if budget.candidates_exhausted() {
                    return Ok(Some(AutomationContinuationCursor::Row {
                        root_type: target.root.to_owned(),
                        object_id: target.key.to_owned(),
                        ancestor_type: ancestor.to_owned(),
                        after_automation_id: prev_id,
                    }));
                }
                emit_candidate(
                    reader,
                    rule,
                    &target.emit,
                    &mut target.before_lazy,
                    &mut target.after_lazy,
                )?;
                budget.record_candidate();
            }
            prev_id = Some(rule.automation_id.clone());
        }
        if !page.has_more {
            return Ok(None);
        }
        after_id = prev_id;
        page = query_row_rules_page(reader.conn, ancestor, after_id.as_deref(), RULE_PAGE_LIMIT)?;
        if page.rules.is_empty() {
            return Ok(None);
        }
    }
}

fn record_action_triggers<E: SqlEngine>(
    reader: &HostReader<'_, E>,
    ctx: &RecordContext<'_>,
    budget: &mut MatchBudget,
) -> Result<Option<AutomationContinuationCursor>, CellError> {
    let model = reader.model();
    let mut action_cache = Page1Cache::default();
    let call_cutoff = ctx
        .watch
        .action_cutoff
        .as_deref()
        .map(|key| (norn_kernel::ACTION_CALL_TYPE, key));
    for &(call_key, call) in ctx.call_order {
        if !ctx.watch.watched_actions.contains(&call.action_id) {
            continue;
        }
        let first_page =
            action_cache.get_or_load(reader.conn, &call.action_id, query_action_rules_page)?;
        if first_page.rules.is_empty() {
            continue;
        }
        if at_or_after(norn_kernel::ACTION_CALL_TYPE, call_key, call_cutoff) {
            return Ok(Some(AutomationContinuationCursor::Action {
                action_call_key: call_key.clone(),
                action_id: call.action_id.clone(),
                after_automation_id: None,
            }));
        }
        let target_key = (call.target_root.clone(), call.target_key.clone());
        let before_record = ctx.watch.before.get(&target_key).and_then(Option::as_ref);
        let after_record = if model.has_type(&call.target_type) {
            reader.object(&ctx.batch.world, &call.target_root, &call.target_key)?
        } else {
            None
        };
        let written_row = ctx.final_rows.get(&target_key).copied();
        let effective_object_type = after_record
            .as_ref()
            .map(|rec| rec.object_type.as_str())
            .or_else(|| before_record.map(|rec| rec.object_type.as_str()))
            .or_else(|| written_row.map(|row| row.object_type.as_str()))
            .unwrap_or(&call.target_type);
        let object_version = if let Some(row) = written_row {
            row.version
        } else if let Some(after) = &after_record {
            after.version
        } else if let Some(before) = before_record {
            before.version
        } else if model.has_type(effective_object_type) {
            reader.version(&ctx.batch.world, effective_object_type, &call.target_key)?
        } else {
            0
        };
        let mut target = ActionTargetCtx {
            call_key,
            action_id: &call.action_id,
            effective_object_type,
            before_lazy: LazySnapshot::new(before_record),
            after_lazy: LazySnapshot::new(after_record.as_ref()),
            emit: CandidateEmit {
                world: &ctx.batch.world,
                commit_seq: ctx.commit_seq,
                recorded_at_ms: ctx.batch.logical_time,
                object_type: effective_object_type,
                object_id: &call.target_key,
                object_version,
                action_id: Some(call.action_id.as_str()),
            },
        };
        if let Some(cursor) = match_action_rules_for_call(reader, &mut target, first_page, budget)?
        {
            return Ok(Some(cursor));
        }
    }
    Ok(None)
}

fn match_action_rules_for_call<E: SqlEngine>(
    reader: &HostReader<'_, E>,
    target: &mut ActionTargetCtx<'_>,
    first_page: RulePage,
    budget: &mut MatchBudget,
) -> Result<Option<AutomationContinuationCursor>, CellError> {
    let model = reader.model();
    let mut page = first_page;
    let mut after_id: Option<String> = None;
    loop {
        let mut prev_id = after_id;
        for rule in &page.rules {
            if budget.scans_exhausted() {
                return Ok(Some(AutomationContinuationCursor::Action {
                    action_call_key: target.call_key.to_owned(),
                    action_id: target.action_id.to_owned(),
                    after_automation_id: prev_id,
                }));
            }
            budget.record_scan();
            if model.is_a(target.effective_object_type, &rule.object_type) {
                if budget.candidates_exhausted() {
                    return Ok(Some(AutomationContinuationCursor::Action {
                        action_call_key: target.call_key.to_owned(),
                        action_id: target.action_id.to_owned(),
                        after_automation_id: prev_id,
                    }));
                }
                emit_candidate(
                    reader,
                    rule,
                    &target.emit,
                    &mut target.before_lazy,
                    &mut target.after_lazy,
                )?;
                budget.record_candidate();
            }
            prev_id = Some(rule.automation_id.clone());
        }
        if !page.has_more {
            return Ok(None);
        }
        after_id = prev_id;
        page = query_action_rules_page(
            reader.conn,
            target.action_id,
            after_id.as_deref(),
            RULE_PAGE_LIMIT,
        )?;
        if page.rules.is_empty() {
            return Ok(None);
        }
    }
}

fn insert_candidate<E: SqlEngine>(
    conn: &E,
    ctx: &CandidateEmit<'_>,
    automation_id: &str,
    revision: u64,
    trigger_kind: &str,
    before_json: Option<&str>,
    after_json: Option<&str>,
) -> Result<(), CellError> {
    conn.execute(
        &format!(
            "INSERT OR IGNORE INTO \"{AUTOMATION_OUTBOX}\" (\
              \"world\", \"automation_id\", \"revision\", \"trigger_commit_seq\", \
              \"object_type\", \"object_id\", \"object_version\", \"trigger_kind\", \
              \"action_id\", \"before_values\", \"after_values\", \"recorded_at_ms\", \
              \"consumed_commit_seq\", \"voided_commit_seq\"\
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, NULL, NULL)"
        ),
        params![
            ctx.world,
            automation_id,
            to_i64(revision, "automation revision")?,
            to_i64(ctx.commit_seq, "trigger commit seq")?,
            ctx.object_type,
            ctx.object_id,
            to_i64(ctx.object_version, "object version")?,
            trigger_kind,
            ctx.action_id,
            before_json,
            after_json,
            to_i64(ctx.recorded_at_ms, "trigger recorded_at_ms")?,
        ],
    )
}

#[cfg(all(test, feature = "native"))]
mod tests {

    use super::trigger_index::{KIND_CREATED, KIND_LIFECYCLE_ENTERED};
    use super::*;
    use crate::Model;
    use crate::flow_run::RunStarter;
    use crate::retained::{
        RetainedAuthority, RetainedDefinition, RetainedDefinitionChange, RetainedLifecycle,
        payload_sha256,
    };
    use crate::store::FactWriteRow;
    use crate::store::{
        CommitOutcome, CommitPoint, HostStore, InstalledDefinitionInput, MAIN_WORLD, StoreOptions,
    };
    use crate::test_door::TestCommit as _;

    use norn_ir::ObjectTypeDef;
    use serde_json::json;

    type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

    const SCOPE: &str = "org_demo/dev";

    fn sample_model() -> TestResult<(Model, String)> {
        let ticket = json!({
            "name": "demo.Ticket",
            "properties": [
                {
                    "id": "status",
                    "type": {
                        "kind": "enum",
                        "values": [
                            { "value": "open" },
                            { "value": "stalled" },
                            { "value": "closed" }
                        ]
                    }
                },
                { "id": "score", "type": { "kind": "integer" } }
            ],
            "lifecycles": [
                {
                    "property": "status",
                    "initial": ["open"],
                    "terminal": ["closed"],
                    "transitions": [
                        { "id": "stall", "from": ["open"], "to": "stalled" },
                        { "id": "close", "from": ["open", "stalled"], "to": "closed" }
                    ]
                }
            ]
        });
        let ticket_a = json!({
            "name": "demo.TicketA",
            "extends": "demo.Ticket",
            "properties": [
                { "id": "a_tag", "type": { "kind": "text" }, "default": "a" }
            ]
        });
        let ticket_b = json!({
            "name": "demo.TicketB",
            "extends": "demo.Ticket",
            "properties": [
                { "id": "b_tag", "type": { "kind": "text" }, "default": "b" }
            ]
        });
        let note = json!({
            "name": "demo.Note",
            "properties": [
                { "id": "body", "type": { "kind": "text" } }
            ]
        });
        let mut defs: Vec<ObjectTypeDef> = [&ticket, &ticket_a, &ticket_b, &note]
            .into_iter()
            .map(|raw| serde_json::from_value(raw.clone()))
            .collect::<Result<_, _>>()?;
        defs.extend(
            crate::kernel_record_types()
                .into_iter()
                .filter(|record| record.name.as_str() == norn_kernel::ACTION_CALL_TYPE),
        );
        let model = Model::from_definitions(&defs, &[])?;
        let artifacts = sample_artifacts(&ticket, &ticket_a, &ticket_b, &note);
        let canonical = String::from_utf8(Value::from_json(artifacts)?.canonical_json()?)?;
        Ok((model, canonical))
    }

    fn sample_artifacts(
        ticket: &serde_json::Value,
        ticket_a: &serde_json::Value,
        ticket_b: &serde_json::Value,
        note: &serde_json::Value,
    ) -> serde_json::Value {
        json!([
            {
                "irVersion": "0.1",
                "artifactId": "demo.Ticket.entity",
                "kind": "entity",
                "namespace": "demo",
                "name": "Ticket",
                "version": "0.1.0",
                "lifecycle": "draft",
                "scope": { "orgId": "org_demo", "environmentId": "dev" },
                "dependencies": [],
                "provenance": { "source": "authoring_sdk", "sourcePath": "test" },
                "payload": { "entityVersion": "2.0", "objectType": ticket }
            },
            {
                "irVersion": "0.1",
                "artifactId": "demo.TicketA.entity",
                "kind": "entity",
                "namespace": "demo",
                "name": "TicketA",
                "version": "0.1.0",
                "lifecycle": "draft",
                "scope": { "orgId": "org_demo", "environmentId": "dev" },
                "dependencies": [],
                "provenance": { "source": "authoring_sdk", "sourcePath": "test" },
                "payload": { "entityVersion": "2.0", "objectType": ticket_a }
            },
            {
                "irVersion": "0.1",
                "artifactId": "demo.TicketB.entity",
                "kind": "entity",
                "namespace": "demo",
                "name": "TicketB",
                "version": "0.1.0",
                "lifecycle": "draft",
                "scope": { "orgId": "org_demo", "environmentId": "dev" },
                "dependencies": [],
                "provenance": { "source": "authoring_sdk", "sourcePath": "test" },
                "payload": { "entityVersion": "2.0", "objectType": ticket_b }
            },
            {
                "irVersion": "0.1",
                "artifactId": "demo.Note.entity",
                "kind": "entity",
                "namespace": "demo",
                "name": "Note",
                "version": "0.1.0",
                "lifecycle": "draft",
                "scope": { "orgId": "org_demo", "environmentId": "dev" },
                "dependencies": [],
                "provenance": { "source": "authoring_sdk", "sourcePath": "test" },
                "payload": { "entityVersion": "2.0", "objectType": note }
            }
        ])
    }

    fn install_input(canonical_set: &str, installed_at: u64) -> InstalledDefinitionInput {
        InstalledDefinitionInput {
            canonical_set: canonical_set.to_owned(),
            registry: Vec::new(),
            receipt_sha256: "a".repeat(64),
            admission_receipt: None,
            readmission: None,
            installed_at,
            diff: json!({ "added": [], "removed": [], "changed": [], "narrowing": [] }),
            layout: None,
        }
    }

    fn install_automation_for(
        store: &mut HostStore,
        model: &Model,
        canonical_set: &str,
        expected_defs_version: u64,
        id: &str,
        object_type: &str,
        when: &serde_json::Value,
    ) -> TestResult {
        let payload = serde_json::to_string(&json!({
            "title": id,
            "enabled": true,
            "objectType": object_type,
            "when": when,
            "then": {
                "actionId": "demo.ticket.escalate",
                "mode": "auto"
            }
        }))?;
        let change = RetainedDefinitionChange {
            definition: RetainedDefinition {
                kind: "automation".to_owned(),
                id: id.to_owned(),
                revision: 1,
                lifecycle: RetainedLifecycle::Active,
                title: id.to_owned(),
                payload_sha256: payload_sha256(&payload),
                payload,
                signoff: None,
                authority: Some(RetainedAuthority {
                    delegation_id: format!("norn.automation.grant/{id}"),
                    author: RunStarter {
                        subject: "owner@demo".to_owned(),
                        actor_kind: "user".to_owned(),
                        roles: vec!["owner".to_owned()],
                        role_table: "demo".to_owned(),
                        accountable_person: None,
                    },
                    scope: SCOPE.to_owned(),
                    action_id: "demo.ticket.escalate".to_owned(),
                    object_type: object_type.to_owned(),
                    action_digest: "d".repeat(64),
                    parent_grant_ids: vec!["tenant.actions/owner_permit".to_owned()],
                    bound_at: 20,
                    definitions_version: expected_defs_version,
                    revocable: true,
                }),
            },
            expected_revision: None,
        };
        store.install_retained_definition(
            model.clone(),
            &install_input(canonical_set, 20),
            Some(expected_defs_version),
            SCOPE,
            &change,
        )?;
        Ok(())
    }

    fn retire_automation(
        store: &mut HostStore,
        model: &Model,
        canonical_set: &str,
        expected_defs_version: u64,
        id: &str,
        current_revision: u64,
        retired_at: u64,
    ) -> TestResult {
        let current = store
            .read()
            .retained_definition(id, Some(current_revision))?
            .ok_or("missing exists")?;
        let mut definition = current.definition;
        definition.revision = current_revision.saturating_add(1);
        definition.lifecycle = RetainedLifecycle::Retired;
        definition.signoff = None;
        definition.authority = None;
        let change = RetainedDefinitionChange {
            definition,
            expected_revision: Some(current_revision),
        };
        store.install_retained_definition(
            model.clone(),
            &install_input(canonical_set, retired_at),
            Some(expected_defs_version),
            SCOPE,
            &change,
        )?;
        Ok(())
    }

    fn open_with_ticket_automations(
        path: &std::path::Path,
    ) -> TestResult<(HostStore, Model, String)> {
        let (model, canonical) = sample_model()?;
        let mut store = HostStore::open(path, model.clone(), StoreOptions::default())?;
        store.bind("scope", SCOPE)?;
        store.install_definitions(model.clone(), install_input(&canonical, 10), Some(0), SCOPE)?;
        install_automation_for(
            &mut store,
            &model,
            &canonical,
            1,
            "ops.on_create",
            "demo.Ticket",
            &json!({ "kind": "event", "event": "created" }),
        )?;
        install_automation_for(
            &mut store,
            &model,
            &canonical,
            2,
            "ops.on_stalled",
            "demo.Ticket",
            &json!({ "kind": "lifecycle_entered", "property": "status", "state": "stalled" }),
        )?;
        Ok((store, model, canonical))
    }

    fn ticket_batch(idempotency_key: &str, logical_time: u64, status: &str) -> CommitBatch {
        CommitBatch {
            world: MAIN_WORLD.to_owned(),
            scope: SCOPE.to_owned(),
            logical_time,
            idempotency_key: Some(idempotency_key.to_owned()),
            writes: vec![FactWriteRow::Put {
                object_type: "demo.Ticket".to_owned(),
                key: "t-1".to_owned(),
                values: BTreeMap::from([
                    ("status".to_owned(), Value::String(status.into())),
                    ("score".to_owned(), Value::from(40_i64)),
                ]),
            }],
            ..CommitBatch::default()
        }
    }

    fn action_call_write(
        action_id: &str,
        target_type: &str,
        target_key: &str,
        key: &str,
    ) -> FactWriteRow {
        FactWriteRow::Put {
            object_type: norn_kernel::ACTION_CALL_TYPE.to_owned(),
            key: format!("{action_id}/{key}"),
            values: BTreeMap::from([
                ("actionId".to_owned(), Value::String(action_id.into())),
                (
                    "object".to_owned(),
                    Value::Object(BTreeMap::from([
                        ("objectType".to_owned(), Value::String(target_type.into())),
                        ("key".to_owned(), Value::String(target_key.into())),
                    ])),
                ),
            ]),
        }
    }

    #[test]
    fn automation_history_preserves_atomicity_at_each_trigger_time() {
        norn_testkit::check_property(
            &norn_testkit::Settings::new(file!()).cases(3),
            &(90u64..140),
            |at| {
                let run = || -> TestResult {
                    assert_rolls_back_before_commit_and_survives_crash_after_commit(at)?;
                    invalid_automation_revision_rolls_back_retained_state_and_trigger_index(at)?;
                    replay_dedupes_retire_voids_pending_and_lifecycle_captures_before_and_after(
                        at,
                    )?;
                    Ok(())
                };
                run().map_err(|error| proptest::test_runner::TestCaseError::fail(error.to_string()))
            },
        );
    }

    fn assert_rolls_back_before_commit_and_survives_crash_after_commit(at: u64) -> TestResult {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("cell.sqlite");
        let (mut store, model, _canonical) = open_with_ticket_automations(&path)?;

        let create_batch = ticket_batch("create-t1", at, "open");
        let aborted = store.commit_probed(&create_batch, &mut |point| {
            if point == CommitPoint::FactsApplied {
                return Err(CellError::Engine(
                    "simulated crash before commit".to_owned(),
                ));
            }
            Ok(())
        });
        assert!(aborted.is_err());
        assert_eq!(
            store.read().pending_automation_trigger_count(MAIN_WORLD)?,
            0,
            "aborted commit must record no trigger candidates"
        );

        let post_crash = store.commit_probed(&create_batch, &mut |point| {
            if point == CommitPoint::Committed {
                return Err(CellError::Engine("simulated crash after commit".to_owned()));
            }
            Ok(())
        });
        assert!(post_crash.is_err());
        drop(store);

        let reopened = HostStore::open(&path, model, StoreOptions::default())?;
        let pending = reopened
            .read()
            .pending_automation_triggers(MAIN_WORLD, 10)?;
        assert_eq!(pending.len(), 1);
        let trigger = pending.first().ok_or("missing committed trigger")?;
        assert_eq!(trigger.key.automation_id, "ops.on_create");
        assert_eq!(trigger.key.revision, 1);
        assert_eq!(trigger.key.object_type, "demo.Ticket");
        assert_eq!(trigger.key.object_id, "t-1");
        assert_eq!(trigger.key.object_version, 1);
        assert_eq!(trigger.before_values, None);
        assert_eq!(trigger.voided_commit_seq(), None);
        assert_eq!(
            trigger
                .after_values
                .as_ref()
                .and_then(|values| values.get("status")),
            Some(&Value::String("open".into()))
        );
        Ok(())
    }

    fn invalid_automation_revision_rolls_back_retained_state_and_trigger_index(
        at: u64,
    ) -> TestResult {
        let dir = tempfile::tempdir()?;
        let (mut store, model, canonical) =
            open_with_ticket_automations(&dir.path().join("invalid-automation.sqlite"))?;
        let id = "ops.on_create";
        let previous = store
            .read()
            .retained_definition(id, None)?
            .ok_or("missing initial automation")?;
        let head = store.verified_head()?;

        for (payload, unknown_type) in [
            ("{", false),
            (
                r#"{"enabled":true,"objectType":"demo.Ticket","when":{"kind":"event"}}"#,
                false,
            ),
            (
                r#"{"enabled":true,"objectType":"demo.Unknown","when":{"kind":"event","event":"created"}}"#,
                true,
            ),
            (
                r#"{"enabled":false,"objectType":"demo.Unknown","when":{"kind":"event","event":"created"}}"#,
                true,
            ),
            (
                r#"{"enabled":true,"objectType":"demo.Unknown","when":{"kind":"stale","property":"updatedAt","durationMs":60000}}"#,
                true,
            ),
        ] {
            let mut definition = previous.definition.clone();
            definition.revision = 2;
            payload.clone_into(&mut definition.payload);
            definition.payload_sha256 = payload_sha256(payload);
            let result = store.install_retained_definition(
                model.clone(),
                &install_input(&canonical, at),
                Some(3),
                SCOPE,
                &RetainedDefinitionChange {
                    definition,
                    expected_revision: Some(1),
                },
            );
            if unknown_type {
                assert!(
                    matches!(result, Err(CellError::UnknownObjectType(name)) if name == "demo.Unknown")
                );
            } else {
                assert!(matches!(
                    result,
                    Err(CellError::Json(_) | CellError::DefinitionReceiptInvalid(_))
                ));
            }
            assert_eq!(store.verified_head()?, head);
            assert_eq!(
                store.read().retained_definition(id, None)?.as_ref(),
                Some(&previous)
            );
            assert!(store.read().retained_definition(id, Some(2))?.is_none());
            let page = query_row_rules_page(store.read().conn, "demo.Ticket", None, 10)?;
            assert!(
                page.rules
                    .iter()
                    .any(|rule| rule.automation_id == id && rule.revision == 1)
            );
        }
        Ok(())
    }

    fn replay_dedupes_retire_voids_pending_and_lifecycle_captures_before_and_after(
        at: u64,
    ) -> TestResult {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("cell.sqlite");
        let (mut store, model, canonical) = open_with_ticket_automations(&path)?;

        let create_batch = ticket_batch("create-t1", at, "open");
        let CommitOutcome::Committed(create_receipt) = store.commit(&create_batch)? else {
            return Err("expected committed receipt".into());
        };
        let create_seq = create_receipt.body.commit_seq;

        let replayed = store.commit(&create_batch)?;
        assert!(matches!(replayed, CommitOutcome::Replayed(_)));
        assert_eq!(
            store.read().pending_automation_trigger_count(MAIN_WORLD)?,
            1
        );

        let pending = store.read().pending_automation_triggers(MAIN_WORLD, 10)?;
        let dup_key = &pending.first().ok_or("missing pending trigger")?.key;
        insert_candidate(
            store.read().conn,
            &CandidateEmit {
                world: MAIN_WORLD,
                commit_seq: dup_key.trigger_commit_seq,
                recorded_at_ms: at,
                object_type: &dup_key.object_type,
                object_id: &dup_key.object_id,
                object_version: dup_key.object_version,
                action_id: None,
            },
            &dup_key.automation_id,
            dup_key.revision,
            KIND_CREATED,
            None,
            None,
        )?;
        assert_eq!(
            store.read().pending_automation_trigger_count(MAIN_WORLD)?,
            1
        );

        retire_automation(&mut store, &model, &canonical, 3, "ops.on_create", 1, 150)?;
        assert_eq!(
            store.read().pending_automation_trigger_count(MAIN_WORLD)?,
            0,
            "retire must void pending candidates in the same transaction"
        );
        let audited = store
            .read()
            .automation_triggers_for_commit(MAIN_WORLD, create_seq)?;
        let [audited] = audited.as_slice() else {
            return Err("expected one automation trigger".into());
        };
        assert!(audited.voided_commit_seq().is_some());

        let stall_batch = ticket_batch("stall-t1", 200, "stalled");
        let CommitOutcome::Committed(receipt) = store.commit(&stall_batch)? else {
            return Err("expected committed receipt".into());
        };
        let for_commit = store
            .read()
            .automation_triggers_for_commit(MAIN_WORLD, receipt.body.commit_seq)?;
        let [for_commit] = for_commit.as_slice() else {
            return Err("expected one automation trigger".into());
        };
        assert_eq!(for_commit.key.automation_id, "ops.on_stalled");
        assert_eq!(for_commit.key.object_version, 2);
        assert_eq!(for_commit.trigger_kind, KIND_LIFECYCLE_ENTERED);
        assert_eq!(
            for_commit
                .before_values
                .as_ref()
                .and_then(|values| values.get("status")),
            Some(&Value::String("open".into()))
        );
        assert_eq!(
            for_commit
                .after_values
                .as_ref()
                .and_then(|values| values.get("status")),
            Some(&Value::String("stalled".into()))
        );
        Ok(())
    }

    fn assert_unrelated_write_skips_outbox(store: &mut HostStore) -> TestResult {
        let unrelated = CommitBatch {
            world: MAIN_WORLD.to_owned(),
            scope: SCOPE.to_owned(),
            logical_time: 100,
            idempotency_key: Some("note-1".to_owned()),
            writes: vec![FactWriteRow::Put {
                object_type: "demo.Note".to_owned(),
                key: "n-1".to_owned(),
                values: BTreeMap::from([("body".to_owned(), Value::String("hello".into()))]),
            }],
            ..CommitBatch::default()
        };
        let watch = capture_before(&store.read(), &unrelated, MAX_PREIMAGES_PER_COMMIT)?;
        assert!(
            watch.is_empty(),
            "unrelated write must match zero indexed triggers"
        );
        assert!(
            watch.before.is_empty(),
            "unrelated write must perform zero pre-commit object reads"
        );
        let CommitOutcome::Committed(note_rcpt) = store.commit(&unrelated)? else {
            return Err("expected commit".into());
        };
        assert_eq!(
            store.read().pending_automation_trigger_count(MAIN_WORLD)?,
            0
        );
        assert_eq!(
            store
                .read()
                .pending_automation_continuation_count(MAIN_WORLD)?,
            0
        );
        assert_eq!(
            store
                .read()
                .automation_outbox_continuation(note_rcpt.body.commit_seq)?,
            None
        );
        Ok(())
    }

    fn overflow_batch(overflow_count: usize) -> CommitBatch {
        let overflow_writes: Vec<FactWriteRow> = (0..overflow_count)
            .map(|idx| FactWriteRow::Put {
                object_type: "demo.Ticket".to_owned(),
                key: format!("t-bulk-{idx:04}"),
                values: BTreeMap::from([
                    ("status".to_owned(), Value::String("open".into())),
                    ("score".to_owned(), Value::from(10_i64)),
                ]),
            })
            .collect();
        CommitBatch {
            world: MAIN_WORLD.to_owned(),
            scope: SCOPE.to_owned(),
            logical_time: 200,
            idempotency_key: Some("bulk-overflow".to_owned()),
            writes: overflow_writes,
            ..CommitBatch::default()
        }
    }

    fn assert_overflow_rolls_back(
        store: &mut HostStore,
        overflow_batch: &CommitBatch,
    ) -> TestResult {
        let aborted = store.commit_probed(overflow_batch, &mut |point| {
            if point == CommitPoint::FactsApplied {
                return Err(CellError::Engine(
                    "simulated crash after outbox and continuation write".to_owned(),
                ));
            }
            Ok(())
        });
        assert!(aborted.is_err());
        assert_eq!(
            store.read().pending_automation_trigger_count(MAIN_WORLD)?,
            0,
            "rolled-back transaction must leave zero candidates"
        );
        assert_eq!(
            store
                .read()
                .pending_automation_continuation_count(MAIN_WORLD)?,
            0,
            "rolled-back transaction must leave zero continuation rows"
        );
        assert_eq!(
            store
                .read()
                .object(MAIN_WORLD, "demo.Ticket", "t-bulk-0000")?,
            None
        );
        Ok(())
    }

    /// S4: unrelated writes skip all object reads and automation work; a
    /// single-rule, large-batch write over `MAX_CANDIDATES_PER_COMMIT` commits
    /// cleanly with exactly `MAX` inline candidates and one idempotent
    /// continuation row in the same transaction; a rolled-back transaction
    /// leaves neither candidates nor a continuation row.
    #[test]
    fn automation_budget_preserves_first_deferred_cursor() -> TestResult {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        norn_testkit::check_property(
            &norn_testkit::Settings::new(file!()).cases(3),
            &(1usize..64),
            |overflow| {
                let run = || -> TestResult {
                    runtime.block_on(unrelated_write_skips_work_and_large_batch_records_transactional_continuation(overflow))?;
                    keyset_rule_paging_and_mid_rule_list_continuation_cursor(overflow)?;
                    runtime.block_on(preimage_capture_is_budgeted_and_defers_the_rest(overflow))?;
                    action_preimage_budget_defers_the_remaining_calls(overflow)?;
                    Ok(())
                };
                run().map_err(|error| proptest::test_runner::TestCaseError::fail(error.to_string()))
            },
        );
        Ok(())
    }

    async fn unrelated_write_skips_work_and_large_batch_records_transactional_continuation(
        overflow: usize,
    ) -> TestResult {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("hotpath.sqlite");
        let (model, canonical) = sample_model()?;
        let mut store = HostStore::open(&path, model.clone(), StoreOptions::default())?;
        store.bind("scope", SCOPE)?;
        store.install_definitions(model.clone(), install_input(&canonical, 10), Some(0), SCOPE)?;
        install_automation_for(
            &mut store,
            &model,
            &canonical,
            1,
            "ops.on_create",
            "demo.Ticket",
            &json!({ "kind": "event", "event": "created" }),
        )?;

        assert_unrelated_write_skips_outbox(&mut store)?;

        let overflow_count = MAX_CANDIDATES_PER_COMMIT.saturating_add(overflow);
        let overflow_batch = overflow_batch(overflow_count);
        assert_overflow_rolls_back(&mut store, &overflow_batch)?;

        let CommitOutcome::Committed(receipt) = store.commit(&overflow_batch)? else {
            return Err("expected committed receipt".into());
        };
        let commit_seq = receipt.body.commit_seq;
        assert!(
            store
                .read()
                .object(MAIN_WORLD, "demo.Ticket", "t-bulk-0000")?
                .is_some()
        );
        assert!(
            store
                .read()
                .object(
                    MAIN_WORLD,
                    "demo.Ticket",
                    &format!("t-bulk-{:04}", overflow_count.saturating_sub(1)),
                )?
                .is_some(),
            "rows past the inline outbox bound must still commit"
        );
        let inline = store
            .read()
            .automation_triggers_for_commit(MAIN_WORLD, commit_seq)?;
        assert_eq!(inline.len(), MAX_CANDIDATES_PER_COMMIT);
        assert_eq!(
            store
                .read()
                .pending_automation_continuation_count(MAIN_WORLD)?,
            1
        );
        let expected_cursor = AutomationContinuationCursor::Row {
            root_type: "demo.Ticket".to_owned(),
            object_id: format!("t-bulk-{MAX_CANDIDATES_PER_COMMIT:04}"),
            ancestor_type: "demo.Ticket".to_owned(),
            after_automation_id: None,
        };
        let cont = store
            .read()
            .automation_outbox_continuation(commit_seq)?
            .ok_or("missing continuation row exists")?;
        assert_eq!(cont.trigger_commit_seq, commit_seq);
        assert_eq!(cont.world, MAIN_WORLD);
        assert_eq!(cont.cursor, expected_cursor);
        assert_eq!(cont.storage_version, crate::engine_release::STORAGE_VERSION);
        assert_eq!(cont.engine_version, current_engine_version());
        assert_eq!(cont.definitions_version, receipt.body.definitions_version);
        assert_eq!(cont.matcher_version, AUTOMATION_MATCHER_VERSION);
        assert_eq!(cont.recorded_at_ms, 200);
        assert_eq!(cont.completed_commit_seq, None);

        assert_overflow_replays(&mut store, &overflow_batch, &cont)?;
        drop(store);
        assert_overflow_survives_reopen_and_restore(&path, &model, commit_seq, cont).await?;
        Ok(())
    }

    fn assert_overflow_replays(
        store: &mut HostStore,
        overflow_batch: &CommitBatch,
        cont: &AutomationOutboxContinuation,
    ) -> TestResult {
        assert!(matches!(
            store.commit(overflow_batch)?,
            CommitOutcome::Replayed(_)
        ));
        continuation::insert_continuation(
            store.read().conn,
            &AutomationOutboxContinuation {
                recorded_at_ms: 999,
                ..cont.clone()
            },
        )?;
        let pending_conts = store
            .read()
            .pending_automation_continuations(MAIN_WORLD, 10)?;
        assert_eq!(pending_conts.as_slice(), std::slice::from_ref(cont));
        Ok(())
    }

    async fn assert_overflow_survives_reopen_and_restore(
        path: &std::path::Path,
        model: &Model,
        commit_seq: u64,
        cont: AutomationOutboxContinuation,
    ) -> TestResult {
        let reopened = HostStore::open(path, model.clone(), StoreOptions::default())?;
        assert_eq!(
            reopened
                .read()
                .pending_automation_trigger_count(MAIN_WORLD)?,
            u64::try_from(MAX_CANDIDATES_PER_COMMIT)?
        );
        assert_eq!(
            reopened.read().automation_outbox_continuation(commit_seq)?,
            Some(cont.clone())
        );

        let mut record = reopened
            .export_record(commit_seq)?
            .ok_or("missing overflow record")?;
        assert_eq!(record.automation_continuation.as_ref(), Some(&cont));
        let live_candidates = reopened
            .read()
            .automation_triggers_for_commit(MAIN_WORLD, commit_seq)?;

        let mut original = cont;
        original.engine_version.push_str("-other-build");
        let evidence = record.automation_inline.to_option();
        assert_eq!(
            evidence.as_ref().map(|evidence| evidence.candidate_count),
            Some(u64::try_from(MAX_CANDIDATES_PER_COMMIT)?)
        );
        for (case, (matcher_version, inline)) in [
            (1, None),
            (AUTOMATION_MATCHER_VERSION, evidence.clone()),
            (AUTOMATION_MATCHER_VERSION, None),
            (u32::MAX, evidence),
        ]
        .into_iter()
        .enumerate()
        {
            original.matcher_version = matcher_version;
            record.automation_continuation =
                crate::export::ExportAutomationContinuation::Paused(original.clone());
            record.automation_inline = crate::export::ExportAutomationInline::from_option(inline);
            let mut exporter = crate::export::Exporter::new(std::sync::Arc::new(
                object_store::memory::InMemory::new(),
            ));
            for seq in 1..commit_seq {
                let prior = reopened.export_record(seq)?.ok_or("missing prior record")?;
                exporter.append(&prior).await?;
            }
            exporter.append(&record).await?;
            let target = path.with_file_name(format!("restored-{case}.sqlite"));
            let result = HostStore::restore_from(
                &mut exporter,
                &target,
                model.clone(),
                SCOPE,
                &record.bindings,
                StoreOptions::default(),
            )
            .await;
            if matcher_version == AUTOMATION_MATCHER_VERSION && record.automation_inline.is_none() {
                assert!(matches!(
                    result,
                    Err(crate::RestoreError::Cell(CellError::AutomationMatcherUnreplayable {
                        commit_seq: seq,
                        matcher_version: AUTOMATION_MATCHER_VERSION,
                    })) if seq == commit_seq
                ));
                assert!(!target.exists());
            } else if REPLAYABLE_MATCHER_VERSIONS.contains(&matcher_version) {
                result?;
                let restored = HostStore::open(&target, model.clone(), StoreOptions::default())?;
                assert_eq!(
                    restored
                        .read()
                        .automation_outbox_continuation(commit_seq)?
                        .as_ref(),
                    Some(&original)
                );
                assert_eq!(
                    restored
                        .read()
                        .automation_triggers_for_commit(MAIN_WORLD, commit_seq)?,
                    live_candidates
                );
            } else {
                assert!(matches!(
                    result,
                    Err(crate::RestoreError::Cell(CellError::EngineUnknownVersion { found }))
                        if found == format!("automation matcher version {matcher_version}")
                ));
                assert!(!target.exists());
            }
        }
        Ok(())
    }

    fn assert_rule_pages(conn: &impl SqlEngine) -> TestResult {
        let p1 = query_row_rules_page(conn, "demo.Ticket", None, 2)?;
        assert!(p1.has_more);
        let p1_ids: Vec<&str> = p1.rules.iter().map(|r| r.automation_id.as_str()).collect();
        assert_eq!(p1_ids, ["ops.r1", "ops.r2"]);
        let p2 = query_row_rules_page(conn, "demo.Ticket", Some("ops.r2"), 2)?;
        assert!(!p2.has_more);
        let p2_ids: Vec<&str> = p2.rules.iter().map(|r| r.automation_id.as_str()).collect();
        assert_eq!(p2_ids, ["ops.r3"]);

        let a1 = query_action_rules_page(conn, "demo.ticket.ping", None, 1)?;
        assert!(a1.has_more);
        assert_eq!(a1.rules.len(), 1);
        assert_eq!(
            a1.rules.first().ok_or("missing action rule")?.automation_id,
            "ops.a1"
        );
        let a2 = query_action_rules_page(conn, "demo.ticket.ping", Some("ops.a1"), 1)?;
        assert!(!a2.has_more);
        assert_eq!(a2.rules.len(), 1);
        assert_eq!(
            a2.rules.first().ok_or("missing action rule")?.automation_id,
            "ops.a2"
        );
        Ok(())
    }

    /// S4: indexed rule lookups use `LIMIT` with keyset cursors, and a pause in
    /// the middle of a type's rule list records the exact `after_automation_id`
    /// keyset cursor for deterministic U2 resumption.
    fn keyset_rule_paging_and_mid_rule_list_continuation_cursor(overflow: usize) -> TestResult {
        const { assert!(MAX_CANDIDATES_PER_COMMIT == 256) };
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("keyset.sqlite");
        let (model, canonical) = sample_model()?;
        let mut store = HostStore::open(&path, model.clone(), StoreOptions::default())?;
        store.bind("scope", SCOPE)?;
        store.install_definitions(model.clone(), install_input(&canonical, 10), Some(0), SCOPE)?;
        for (idx, id) in ["ops.r1", "ops.r2", "ops.r3"].into_iter().enumerate() {
            install_automation_for(
                &mut store,
                &model,
                &canonical,
                1_u64.saturating_add(u64::try_from(idx)?),
                id,
                "demo.Ticket",
                &json!({ "kind": "event", "event": "created" }),
            )?;
        }
        install_automation_for(
            &mut store,
            &model,
            &canonical,
            4,
            "ops.a1",
            "demo.Ticket",
            &json!({ "kind": "event", "event": "action", "actionId": "demo.ticket.ping" }),
        )?;
        install_automation_for(
            &mut store,
            &model,
            &canonical,
            5,
            "ops.a2",
            "demo.Ticket",
            &json!({ "kind": "event", "event": "action", "actionId": "demo.ticket.ping" }),
        )?;

        assert_rule_pages(store.read().conn)?;

        let writes: Vec<FactWriteRow> = (0..86_usize.saturating_add(overflow))
            .map(|idx| FactWriteRow::Put {
                object_type: "demo.Ticket".to_owned(),
                key: format!("t-{idx:04}"),
                values: BTreeMap::from([
                    ("status".to_owned(), Value::String("open".into())),
                    ("score".to_owned(), Value::from(1_i64)),
                ]),
            })
            .collect();
        let batch = CommitBatch {
            world: MAIN_WORLD.to_owned(),
            scope: SCOPE.to_owned(),
            logical_time: 300,
            idempotency_key: Some("mid-rule-pause".to_owned()),
            writes,
            ..CommitBatch::default()
        };
        let CommitOutcome::Committed(receipt) = store.commit(&batch)? else {
            return Err("expected commit".into());
        };
        assert_eq!(
            store
                .read()
                .automation_triggers_for_commit(MAIN_WORLD, receipt.body.commit_seq)?
                .len(),
            MAX_CANDIDATES_PER_COMMIT
        );
        let cont = store
            .read()
            .automation_outbox_continuation(receipt.body.commit_seq)?
            .ok_or("missing continuation exists")?;
        assert_eq!(
            cont.cursor,
            AutomationContinuationCursor::Row {
                root_type: "demo.Ticket".to_owned(),
                object_id: "t-0085".to_owned(),
                ancestor_type: "demo.Ticket".to_owned(),
                after_automation_id: Some("ops.r1".to_owned()),
            }
        );
        Ok(())
    }

    /// Republish `last` as the final record after `source`'s earlier records
    /// and restore the chain into `target`.
    async fn restore_with_last(
        source: &HostStore,
        model: &Model,
        last: &crate::export::ExportRecord,
        target: &std::path::Path,
    ) -> TestResult<Result<(), crate::RestoreError>> {
        let mut exporter = crate::export::Exporter::new(std::sync::Arc::new(
            object_store::memory::InMemory::new(),
        ));
        for seq in 1..last.receipt.body.commit_seq {
            let prior = source.export_record(seq)?.ok_or("missing prior record")?;
            exporter.append(&prior).await?;
        }
        exporter.append(last).await?;
        Ok(HostStore::restore_from(
            &mut exporter,
            target,
            model.clone(),
            SCOPE,
            &last.bindings,
            StoreOptions::default(),
        )
        .await
        .map(drop))
    }

    fn put_ticket(key: &str) -> FactWriteRow {
        FactWriteRow::Put {
            object_type: "demo.Ticket".to_owned(),
            key: key.to_owned(),
            values: BTreeMap::from([
                ("status".to_owned(), Value::String("open".into())),
                ("score".to_owned(), Value::from(10_i64)),
            ]),
        }
    }

    /// preimages are captured in replay order up to
    /// `MAX_PREIMAGES_PER_COMMIT`; the first target past them pauses Pass 1,
    /// even when no candidate matched before it. The export restores with the
    /// same pause, and the same commit exported by a pre-build (matcher
    /// version 1 captured every preimage, so it recorded no continuation)
    /// still restores.
    async fn preimage_capture_is_budgeted_and_defers_the_rest(overflow: usize) -> TestResult {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("preimages.sqlite");
        let (model, canonical) = sample_model()?;
        let mut store = HostStore::open(&path, model.clone(), StoreOptions::default())?;
        store.bind("scope", SCOPE)?;
        store.install_definitions(model.clone(), install_input(&canonical, 10), Some(0), SCOPE)?;
        install_automation_for(
            &mut store,
            &model,
            &canonical,
            1,
            "ops.on_stalled",
            "demo.Ticket",
            &json!({ "kind": "lifecycle_entered", "property": "status", "state": "stalled" }),
        )?;
        let count = MAX_PREIMAGES_PER_COMMIT.saturating_add(overflow);
        let ids: Vec<String> = (0..count).rev().map(|idx| format!("p-{idx:04}")).collect();
        let batch = CommitBatch {
            world: MAIN_WORLD.to_owned(),
            scope: SCOPE.to_owned(),
            logical_time: 300,
            idempotency_key: Some("preimage-budget".to_owned()),
            writes: ids.iter().map(|id| put_ticket(id)).collect(),
            ..CommitBatch::default()
        };
        let cutoff = format!("p-{MAX_PREIMAGES_PER_COMMIT:04}");
        let watch = capture_before(&store.read(), &batch, MAX_PREIMAGES_PER_COMMIT)?;
        assert_eq!(watch.before.len(), MAX_PREIMAGES_PER_COMMIT);
        assert!(
            watch
                .before
                .keys()
                .all(|(_, key)| key.as_str() < cutoff.as_str())
        );
        assert_eq!(
            watch.row_cutoff,
            Some(("demo.Ticket".to_owned(), cutoff.clone()))
        );
        assert_eq!(watch.action_cutoff, None);

        let CommitOutcome::Committed(receipt) = store.commit(&batch)? else {
            return Err("expected committed receipt".into());
        };
        let commit_seq = receipt.body.commit_seq;
        assert_eq!(
            store
                .read()
                .automation_triggers_for_commit(MAIN_WORLD, commit_seq)?,
            Vec::new()
        );
        let continuation = store
            .read()
            .automation_outbox_continuation(commit_seq)?
            .ok_or("missing continuation")?;
        assert_eq!(
            continuation.cursor,
            AutomationContinuationCursor::Row {
                root_type: "demo.Ticket".to_owned(),
                object_id: cutoff,
                ancestor_type: "demo.Ticket".to_owned(),
                after_automation_id: None,
            }
        );

        let record = store.export_record(commit_seq)?.ok_or("missing record")?;
        let target = dir.path().join("restored.sqlite");
        restore_with_last(&store, &model, &record, &target).await??;
        let restored = HostStore::open(&target, model.clone(), StoreOptions::default())?;
        assert_eq!(
            restored.read().automation_outbox_continuation(commit_seq)?,
            Some(continuation)
        );
        assert_eq!(
            record
                .automation_inline
                .as_ref()
                .map(|evidence| evidence.candidate_count),
            Some(0)
        );
        let mut pre_1704 = record;
        pre_1704.automation_continuation = crate::export::ExportAutomationContinuation::None;
        pre_1704.automation_inline = crate::export::ExportAutomationInline::None;
        let v1_target = dir.path().join("restored-v1.sqlite");
        restore_with_last(&store, &model, &pre_1704, &v1_target).await??;
        let restored = HostStore::open(&v1_target, model.clone(), StoreOptions::default())?;
        assert_eq!(
            restored.read().automation_outbox_continuation(commit_seq)?,
            None
        );
        assert_eq!(
            restored
                .read()
                .automation_triggers_for_commit(MAIN_WORLD, commit_seq)?,
            Vec::new()
        );
        Ok(())
    }

    /// action-call targets share the preimage budget; the first call
    /// past it pauses Pass 2 even when no rule's type matched before it.
    fn action_preimage_budget_defers_the_remaining_calls(overflow: usize) -> TestResult {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("action-preimages.sqlite");
        let (model, canonical) = sample_model()?;
        let mut store = HostStore::open(&path, model.clone(), StoreOptions::default())?;
        store.bind("scope", SCOPE)?;
        store.install_definitions(model.clone(), install_input(&canonical, 10), Some(0), SCOPE)?;
        install_automation_for(
            &mut store,
            &model,
            &canonical,
            1,
            "ops.on_ping",
            "demo.Note",
            &json!({ "kind": "event", "event": "action", "actionId": "demo.ticket.ping" }),
        )?;
        let count = MAX_PREIMAGES_PER_COMMIT.saturating_add(overflow);
        let batch = CommitBatch {
            world: MAIN_WORLD.to_owned(),
            scope: SCOPE.to_owned(),
            logical_time: 300,
            idempotency_key: Some("action-preimage-budget".to_owned()),
            writes: (0..count)
                .rev()
                .map(|idx| {
                    action_call_write(
                        "demo.ticket.ping",
                        "demo.Ticket",
                        &format!("t-{idx:04}"),
                        &format!("c-{idx:04}"),
                    )
                })
                .collect(),
            ..CommitBatch::default()
        };
        let cutoff = format!("demo.ticket.ping/c-{MAX_PREIMAGES_PER_COMMIT:04}");
        let watch = capture_before(&store.read(), &batch, MAX_PREIMAGES_PER_COMMIT)?;
        assert_eq!(watch.before.len(), MAX_PREIMAGES_PER_COMMIT);
        assert_eq!(watch.row_cutoff, None);
        assert_eq!(watch.action_cutoff.as_deref(), Some(cutoff.as_str()));

        let CommitOutcome::Committed(receipt) = store.commit(&batch)? else {
            return Err("expected committed receipt".into());
        };
        let commit_seq = receipt.body.commit_seq;
        assert_eq!(
            store
                .read()
                .automation_triggers_for_commit(MAIN_WORLD, commit_seq)?,
            Vec::new()
        );
        let continuation = store
            .read()
            .automation_outbox_continuation(commit_seq)?
            .ok_or("missing continuation")?;
        assert_eq!(
            continuation.cursor,
            AutomationContinuationCursor::Action {
                action_call_key: cutoff,
                action_id: "demo.ticket.ping".to_owned(),
                after_automation_id: None,
            }
        );
        Ok(())
    }
}
