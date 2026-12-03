//! Durable indexed frontier of observed link claims (#1028) and governed
//! mapping dispute resolutions (#1549), introduced in storage version 13.
//!
//! Both tables are strictly rebuildable indexes over immutable
//! `_norn_fact_values`, `_norn_ledger`, `_norn_receipt`, and
//! `_norn_export_journal` and confer zero independent write authority.

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::mapping::ObservedLinkClaim;
use norn_ir::{ObjectTypeName, RuntimeValue as Value, VersionKind};
use norn_kernel::{CellCommit, CommitError, Observed};
use serde::{Deserialize, Serialize};

use crate::engine::{SqlEngine, SqlRow, params};
use crate::error::CellError;
use crate::link_claim_frontier_verify::JournalPass;
use crate::mapping_bundle::MappingBundle;
use crate::mapping_conflict::MappingConflict;
use crate::mapping_identity::IdentityEvidence;
use crate::read::{StoreReader, to_i64};
use crate::system::{FACT_VALUES, INBOX, LEDGER, RECEIPT};

pub(crate) use crate::link_claim_frontier_verify::{
    decode_claims_from_fact_values, frontier_has_drift, verify_or_rebuild_on_open,
};

/// Storage version that introduced `_norn_link_claim_frontier` and
/// `_norn_dispute_resolution` (#1028, #1549).
pub(crate) const FRONTIER_STORAGE_VERSION: u32 = 13;
/// Durable link-claim frontier table (storage version 13).
pub(crate) const LINK_CLAIM_FRONTIER: &str = "_norn_link_claim_frontier";
/// Durable dispute-resolution audit index (storage version 13).
pub(crate) const DISPUTE_RESOLUTION: &str = "_norn_dispute_resolution";

/// DDL statements for storage version 13's frontier and resolution indexes.
pub(crate) const DDL: &[&str] = &[
    "CREATE TABLE IF NOT EXISTS \"_norn_link_claim_frontier\" (\n  \"claim_id\" TEXT NOT NULL PRIMARY KEY,\n  \"contribution_id\" TEXT NOT NULL,\n  \"source_scope\" TEXT NOT NULL,\n  \"source_type\" TEXT NOT NULL,\n  \"source_key\" TEXT NOT NULL,\n  \"role\" TEXT NOT NULL,\n  \"target_type\" TEXT,\n  \"target_key\" TEXT,\n  \"observation_id\" TEXT NOT NULL,\n  \"commit_seq\" INTEGER NOT NULL,\n  \"claim_ordinal\" INTEGER NOT NULL,\n  \"source_version\" TEXT NOT NULL,\n  \"version_kind\" TEXT NOT NULL,\n  \"event_keys_json\" TEXT NOT NULL,\n  \"active\" INTEGER NOT NULL DEFAULT 1,\n  \"claim_json\" TEXT NOT NULL\n)",
    r#"CREATE INDEX IF NOT EXISTS "_norn_link_claim_frontier/contribution" ON "_norn_link_claim_frontier" ("contribution_id", "active", "commit_seq", "claim_ordinal")"#,
    r#"CREATE INDEX IF NOT EXISTS "_norn_link_claim_frontier/source_role" ON "_norn_link_claim_frontier" ("source_key", "role", "commit_seq", "claim_ordinal") WHERE "active" = 1"#,
    r#"CREATE INDEX IF NOT EXISTS "_norn_link_claim_frontier/target" ON "_norn_link_claim_frontier" ("target_key", "source_key", "role") WHERE "active" = 1 AND "target_key" IS NOT NULL"#,
    r#"CREATE INDEX IF NOT EXISTS "_norn_link_claim_frontier/observation" ON "_norn_link_claim_frontier" ("observation_id")"#,
    r#"CREATE INDEX IF NOT EXISTS "_norn_link_claim_frontier/delete_withdrawal" ON "_norn_link_claim_frontier" ("source_scope", "source_type", "source_key", "commit_seq") WHERE "target_key" IS NULL AND json_extract("claim_json", '$.provenance.transform') LIKE '%#delete'"#,
    "CREATE TABLE IF NOT EXISTS \"_norn_dispute_resolution\" (\n  \"dispute_id\" TEXT NOT NULL PRIMARY KEY,\n  \"decision\" TEXT NOT NULL CHECK (\"decision\" IN ('accept-first', 'accept-second-as-correction', 'reject')),\n  \"actor\" TEXT NOT NULL,\n  \"reason\" TEXT NOT NULL,\n  \"commit_seq\" INTEGER NOT NULL,\n  \"receipt_hash\" TEXT NOT NULL\n)",
    r#"CREATE INDEX IF NOT EXISTS "_norn_ledger/dispute_resolved" ON "_norn_ledger" ("world", json_extract("event", '$.disputeId'), "commit_seq") WHERE json_extract("event", '$.op') = 'dispute_resolved'"#,
    r#"CREATE INDEX IF NOT EXISTS "_norn_ledger/observed_deleted" ON "_norn_ledger" ("world", json_extract("event", '$.key.objectType'), json_extract("event", '$.key.key'), "commit_seq") WHERE json_extract("event", '$.op') = 'observed_deleted'"#,
    r#"CREATE INDEX IF NOT EXISTS "_norn_receipt/noop_observation" ON "_norn_receipt" ("world", "commit_seq") WHERE json_extract("receipt", '$.consumed.kind') = 'observation' AND (json_array_length(json_extract("receipt", '$.written')) = 0 OR json_extract("receipt", '$.consumed.observationId') LIKE 'mapping-page:%')"#,
    r#"CREATE INDEX IF NOT EXISTS "_norn_receipt/zero_write_obs" ON "_norn_receipt" ("world", "commit_seq") WHERE json_extract("receipt", '$.consumed.kind') = 'observation' AND json_array_length(json_extract("receipt", '$.written')) = 0"#,
    r#"CREATE INDEX IF NOT EXISTS "_norn_inbox/source_delete" ON "_norn_inbox" (json_extract("observed", '$.input.input.connectorInstance'), json_extract("observed", '$.input.input.partition'), json_extract("observed", '$.input.raw.source'), json_extract("observed", '$.input.raw.source_id')) WHERE "observation_id" LIKE 'mapping-bundle:%' AND json_extract("observed", '$.input.raw.kind') = 'delete' AND "consumed_commit_seq" IS NOT NULL"#,
];

/// One row decoded from `_norn_link_claim_frontier`.
#[derive(Debug, Clone)]
pub(crate) struct FrontierRow {
    pub(crate) claim_id: String,
    pub(crate) contribution_id: String,
    pub(crate) commit_seq: u64,
    pub(crate) source_version: String,
    pub(crate) version_kind: VersionKind,
    pub(crate) event_keys: [String; 5],
    pub(crate) active: bool,
    pub(crate) claim: ObservedLinkClaim,
}

/// Durable audit record of one governed `mapping.dispute.resolve` decision.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DisputeResolutionRecord {
    /// The resolved dispute's inbox observation id (`mapping-conflict:` or `mapping-identity:`).
    pub dispute_id: String,
    /// The decision applied (`accept-first`, `accept-second-as-correction`, or `reject`).
    pub decision: String,
    /// The actor who authorized the resolution.
    pub actor: String,
    /// The operator-supplied audit reason.
    pub reason: String,
    /// Commit sequence that recorded the resolution.
    pub commit_seq: u64,
    /// Hash of the commit receipt.
    pub receipt_hash: String,
}

/// Source-event metadata extracted for a committed claim's `observation_id`.
pub(crate) struct ClaimSourceMeta {
    pub(crate) source_version: String,
    pub(crate) version_kind: VersionKind,
    pub(crate) event_keys: [String; 5],
}

impl Default for ClaimSourceMeta {
    fn default() -> Self {
        Self {
            source_version: String::new(),
            version_kind: VersionKind::Lexicographical,
            event_keys: std::array::from_fn(|_| String::new()),
        }
    }
}

/// Decode an [`ObservedLinkClaim`] from a stored `norn.ObservedLinkClaim`
/// object's property map and verify its content-addressed identity matches `key`.
pub(crate) fn parse_claim_from_values(
    key: &str,
    values: &BTreeMap<String, Value>,
) -> Result<ObservedLinkClaim, CellError> {
    let evidence = values
        .get("evidence")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            CellError::Encoding(format!(
                "observed link claim {key} is missing evidence text"
            ))
        })?;
    let parsed = Value::from_json_text(evidence).map_err(|error| {
        CellError::Encoding(format!(
            "observed link claim {key} has invalid evidence JSON: {error}"
        ))
    })?;
    let claim: ObservedLinkClaim = norn_ir::runtime::decode(&parsed).map_err(|error| {
        CellError::Encoding(format!(
            "observed link claim {key} failed to decode: {error}"
        ))
    })?;
    if claim.id()? != key {
        return Err(CellError::Encoding(format!(
            "observed link claim {key} identity does not match its evidence"
        )));
    }
    Ok(claim)
}

fn bundle_meta_with_reader<E: SqlEngine>(
    reader: Option<&StoreReader<'_, E>>,
    bundle: &MappingBundle,
) -> ClaimSourceMeta {
    let version_kind = if let Some(reader) = reader {
        reader
            .bundle_version_kind(bundle)
            .unwrap_or_else(|_| raw_version_kind(&bundle.raw))
    } else {
        raw_version_kind(&bundle.raw)
    };
    let source_version = bundle
        .raw
        .get("source_version")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let event_keys = crate::mapping_identity::keys(&bundle.raw, &bundle.input)
        .map_or_default(|keys| keys.map(|k| norn_ir::canonical::nfc(&k)));
    ClaimSourceMeta {
        source_version,
        version_kind,
        event_keys,
    }
}

fn raw_version_kind(raw: &Value) -> VersionKind {
    raw.get("version_kind")
        .and_then(Value::as_str)
        .and_then(VersionKind::parse_wire)
        .unwrap_or(VersionKind::Lexicographical)
}

pub(crate) fn claim_source_meta<E: SqlEngine>(
    conn: &E,
    reader: Option<&StoreReader<'_, E>>,
    commit_seq: u64,
    claim_id: Option<&str>,
    observation_id: &str,
    committed: bool,
) -> Result<ClaimSourceMeta, CellError> {
    claim_source_meta_cached(
        conn,
        reader,
        commit_seq,
        claim_id,
        observation_id,
        committed,
        &mut JournalPass::new(conn)?,
    )
}

pub(crate) fn claim_source_meta_cached<E: SqlEngine>(
    conn: &E,
    reader: Option<&StoreReader<'_, E>>,
    commit_seq: u64,
    claim_id: Option<&str>,
    observation_id: &str,
    committed: bool,
    journal: &mut JournalPass,
) -> Result<ClaimSourceMeta, CellError> {
    let Some(observed_val) = crate::export_journal::authenticated_claim_observed(
        conn,
        reader,
        commit_seq,
        claim_id,
        observation_id,
        committed,
        journal,
    )?
    else {
        return Ok(ClaimSourceMeta::default());
    };
    let Ok(observed) = norn_ir::runtime::decode::<Observed<Value>>(&observed_val) else {
        return Ok(ClaimSourceMeta::default());
    };
    if observation_id.starts_with("mapping-bundle:") {
        if let Ok(bundle) = norn_ir::runtime::decode::<MappingBundle>(&observed.input) {
            return Ok(bundle_meta_with_reader(reader, &bundle));
        }
    } else if observation_id.starts_with("mapping-conflict:") {
        if let Ok(conflict) = norn_ir::runtime::decode::<MappingConflict>(&observed.input) {
            return Ok(bundle_meta_with_reader(reader, &conflict.incoming));
        }
    } else if observation_id.starts_with("mapping-identity:")
        && let Ok(identity) = norn_ir::runtime::decode::<IdentityEvidence>(&observed.input)
    {
        return Ok(bundle_meta_with_reader(reader, &identity.bundle));
    }
    Ok(ClaimSourceMeta::default())
}

/// Insert one committed `norn.ObservedLinkClaim` into `_norn_link_claim_frontier`.
pub(crate) fn record_claim_in_tx<E: SqlEngine>(
    reader: &StoreReader<'_, E>,
    commit_seq: u64,
    claim_ordinal: u64,
    key: &str,
    values: &BTreeMap<String, Value>,
    journal: &mut Option<JournalPass>,
) -> Result<(), CellError> {
    let journal = match journal {
        Some(existing) => existing,
        None => journal.insert(JournalPass::new(reader.conn)?),
    };
    let claim = parse_claim_from_values(key, values)?;
    let meta = claim_source_meta_cached(
        reader.conn,
        Some(reader),
        commit_seq,
        None,
        &claim.observation_id,
        false,
        journal,
    )?;
    insert_claim_row(
        reader.conn,
        commit_seq,
        claim_ordinal,
        key,
        &claim,
        &meta,
        true,
    )
}

/// Index the first pending write per canonical [`norn_kernel::FactKey`] in `commit`.
pub(crate) fn commit_write_types<'a, E, C, T>(
    model: norn_kernel::CommitModel<'_, '_>,
    commit: &'a norn_kernel::CellCommit<E, C, T>,
) -> BTreeMap<norn_kernel::FactKey, Option<&'a norn_ir::ObjectTypeName>> {
    let mut writes = BTreeMap::new();
    for write in &commit.writes {
        writes
            .entry(model.canonical(&write.key))
            .or_insert_with(|| {
                matches!(write.mutation, norn_kernel::FactMutation::Put { .. })
                    .then_some(&write.key.object_type)
            });
    }
    writes
}

pub(crate) fn insert_claim_row<E: SqlEngine>(
    conn: &E,
    commit_seq: u64,
    claim_ordinal: u64,
    claim_id: &str,
    claim: &ObservedLinkClaim,
    meta: &ClaimSourceMeta,
    active: bool,
) -> Result<(), CellError> {
    let contribution_id = claim.contribution_id()?;
    // Preserve exact Unicode spelling of immutable claim provenance (no NFC
    // rewriting) so resealing retained claims matches `_norn_fact_values`.
    let claim_json = serde_json::to_string(claim)?;
    let event_keys_json = serde_json::to_string(&meta.event_keys)?;
    let commit_seq_i64 = to_i64(commit_seq, "claim commit_seq")?;
    let ordinal_i64 = to_i64(claim_ordinal, "claim ordinal")?;
    for superseded in &claim.supersedes {
        conn.execute(
            &format!(
                "UPDATE \"{LINK_CLAIM_FRONTIER}\" SET \"active\" = 0 WHERE \"claim_id\" = ?1 AND \"active\" = 1"
            ),
            params![superseded.as_str()],
        )?;
    }
    conn.execute(
        &format!(
            "INSERT OR REPLACE INTO \"{LINK_CLAIM_FRONTIER}\" \
             (\"claim_id\", \"contribution_id\", \"source_scope\", \"source_type\", \"source_key\", \"role\", \
              \"target_type\", \"target_key\", \"observation_id\", \"commit_seq\", \"claim_ordinal\", \
              \"source_version\", \"version_kind\", \"event_keys_json\", \"active\", \"claim_json\") \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)"
        ),
        params![
            claim_id,
            contribution_id,
            claim.source_scope.as_str(),
            claim.source_type.as_str(),
            claim.source_key.as_str(),
            claim.role.as_str(),
            claim.target.as_ref().map(|t| t.object_type.as_str()),
            claim.target.as_ref().map(|t| t.key.as_str()),
            claim.observation_id.as_str(),
            commit_seq_i64,
            ordinal_i64,
            meta.source_version.as_str(),
            meta.version_kind.as_str(),
            event_keys_json,
            i64::from(active),
            claim_json,
        ],
    )?;
    Ok(())
}

/// Record any `ObservationEvent::DisputeResolved` ledger events from this
/// commit into `_norn_dispute_resolution` in the same SQLite transaction.
///
/// Enforces fail-closed audit integrity: every `dispute_resolved` event must
/// match the commit's consumed `Observation { observation_id }`, and uses
/// plain `INSERT` (never `INSERT OR REPLACE`) so a recorded resolution can
/// never be overwritten by a later commit.
pub(crate) fn record_dispute_resolutions_in_tx<E: SqlEngine>(
    conn: &E,
    commit_seq: u64,
    receipt_hash: &str,
    consumed: Option<&crate::store::Consumption>,
    allow_dispute_resolution: bool,
    entries: &[crate::read::LedgerEntry],
) -> Result<(), CellError> {
    let commit_seq_i64 = to_i64(commit_seq, "dispute resolution commit_seq")?;
    for entry in entries {
        let event = &entry.event;
        if event.get("op").and_then(Value::as_str) != Some("dispute_resolved") {
            continue;
        }
        if !allow_dispute_resolution {
            return Err(CellError::UnsupportedMappingProfile);
        }
        let dispute_id = event
            .get("disputeId")
            .and_then(Value::as_str)
            .ok_or_else(|| CellError::Encoding("dispute_resolved missing disputeId".to_owned()))?;
        if !(dispute_id.starts_with("mapping-conflict:")
            || dispute_id.starts_with("mapping-identity:"))
        {
            return Err(CellError::Encoding(format!(
                "dispute_resolved requires a mapping dispute id, got {dispute_id}"
            )));
        }
        if !dispute_consumption_valid(conn, commit_seq, dispute_id, consumed)? {
            return Err(CellError::Encoding(format!(
                "dispute_resolved event for {dispute_id} requires consuming that dispute (or resolving a previously consumed legacy dispute)"
            )));
        }
        let decision = event
            .get("decision")
            .and_then(Value::as_str)
            .ok_or_else(|| CellError::Encoding("dispute_resolved missing decision".to_owned()))?;
        let actor = event
            .get("actor")
            .and_then(Value::as_str)
            .ok_or_else(|| CellError::Encoding("dispute_resolved missing actor".to_owned()))?;
        let reason = event
            .get("reason")
            .and_then(Value::as_str)
            .ok_or_else(|| CellError::Encoding("dispute_resolved missing reason".to_owned()))?;
        conn.execute(
            &format!(
                "INSERT INTO \"{DISPUTE_RESOLUTION}\" \
                 (\"dispute_id\", \"decision\", \"actor\", \"reason\", \"commit_seq\", \"receipt_hash\") \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)"
            ),
            params![dispute_id, decision, actor, reason, commit_seq_i64, receipt_hash],
        )?;
        if dispute_id.starts_with("mapping-conflict:")
            && matches!(decision, "accept-second-as-correction" | "reject")
        {
            crate::export_journal::retire_superseded_conflict_bundle(
                conn,
                commit_seq_i64,
                dispute_id,
            )?;
        }
    }
    Ok(())
}

/// A governed `dispute_resolved` commit either consumes `dispute_id` directly
/// (normal pending dispute) or consumes nothing when resolving a pre-v13
/// legacy dispute row that was already generically consumed at an earlier
/// commit sequence (`consumed_commit_seq < commit_seq`).
pub(crate) fn dispute_consumption_valid<E: SqlEngine>(
    conn: &E,
    commit_seq: u64,
    dispute_id: &str,
    consumed: Option<&crate::store::Consumption>,
) -> Result<bool, CellError> {
    match consumed {
        Some(crate::store::Consumption::Observation { observation_id }) => {
            Ok(observation_id == dispute_id)
        }
        None => {
            let seq_i64 = to_i64(commit_seq, "dispute resolution commit_seq")?;
            Ok(conn
                .query_optional(
                    &format!(
                        "SELECT 1 FROM \"{INBOX}\" \
                         WHERE \"observation_id\" = ?1 \
                           AND \"consumed_commit_seq\" IS NOT NULL \
                           AND \"consumed_commit_seq\" < ?2"
                    ),
                    params![dispute_id, seq_i64],
                    |_row| Ok(()),
                )?
                .is_some())
        }
        Some(
            crate::store::Consumption::Timer { .. } | crate::store::Consumption::Result { .. },
        ) => Ok(false),
    }
}

/// Whether `events` contains a governed `dispute_resolved` decision on
/// `observation_id` that supersedes (and atomically consumes) the conflict's
/// still-pending `acceptedBundleId` (`accept-second-as-correction` or `reject`).
pub(crate) fn dispute_supersedes_first(observation_id: &str, events: &[Value]) -> bool {
    observation_id.starts_with("mapping-conflict:")
        && events.iter().any(|event| {
            event.get("op").and_then(Value::as_str) == Some("dispute_resolved")
                && event.get("disputeId").and_then(Value::as_str) == Some(observation_id)
                && matches!(
                    event.get("decision").and_then(Value::as_str),
                    Some("accept-second-as-correction" | "reject")
                )
        })
}

/// When resolving a `mapping-conflict:` row with `accept-second-as-correction`
/// or `reject`, atomically consume any still-pending first capture
/// (`acceptedBundleId`) so it cannot later land and undo the resolution.
pub(crate) fn consume_superseded_conflict_bundle<E: SqlEngine>(
    conn: &E,
    commit_seq: i64,
    observation_id: &str,
    events: &[Value],
) -> Result<(), CellError> {
    if dispute_supersedes_first(observation_id, events) {
        crate::export_journal::retire_superseded_conflict_bundle(conn, commit_seq, observation_id)?;
    }
    Ok(())
}

/// Storage version 13 migration: create `_norn_link_claim_frontier` and
/// `_norn_dispute_resolution` and backfill them from immutable `_norn_fact_values`,
/// `_norn_ledger`, and `_norn_receipt`.
pub(crate) fn migrate_v13_link_claim_frontier<E: SqlEngine>(engine: &E) -> Result<(), CellError> {
    let has_table = |name: &str| -> Result<bool, CellError> {
        Ok(engine
            .query_optional(
                "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1",
                params![name],
                |row| row.get::<i64>(0),
            )?
            .is_some())
    };
    for stmt in DDL {
        if let Some(tbl) = [LEDGER, RECEIPT, INBOX]
            .into_iter()
            .find(|tbl| stmt.contains(&format!("ON \"{tbl}\"")))
            && !has_table(tbl)?
        {
            continue;
        }
        engine.execute_batch(stmt)?;
    }
    if !has_table(FACT_VALUES)? {
        return Ok(());
    }
    crate::link_claim_frontier_verify::rebuild(engine, None, &mut JournalPass::new(engine)?)
}

fn decode_frontier_row(raw: Vec<crate::engine::SqlValue>) -> Result<FrontierRow, CellError> {
    let row = SqlRow(raw);
    let claim_id: String = row.get(0)?;
    let contribution_id: String = row.get(1)?;
    let commit_seq = u64::try_from(row.get::<i64>(2)?).map_err(|err| CellError::LedgerCorrupt {
        seq: 0,
        reason: format!("negative frontier commit_seq for {claim_id}: {err}"),
    })?;
    let source_version: String = row.get(3)?;
    let version_kind =
        VersionKind::parse_wire(&row.get::<String>(4)?).unwrap_or(VersionKind::Lexicographical);
    let event_keys: [String; 5] = serde_json::from_str(&row.get::<String>(5)?)?;
    let active = row.get::<i64>(6)? != 0;
    let claim_val = Value::from_json_text(&row.get::<String>(7)?).map_err(|error| {
        CellError::Encoding(format!("frontier claim JSON for {claim_id}: {error}"))
    })?;
    let claim: ObservedLinkClaim = norn_ir::runtime::decode(&claim_val).map_err(|error| {
        CellError::Encoding(format!("frontier claim decode for {claim_id}: {error}"))
    })?;
    Ok(FrontierRow {
        claim_id,
        contribution_id,
        commit_seq,
        source_version,
        version_kind,
        event_keys,
        active,
        claim,
    })
}

const SELECT_FRONTIER_COLS: &str = "\"claim_id\", \"contribution_id\", \"commit_seq\", \
     \"source_version\", \"version_kind\", \"event_keys_json\", \"active\", \"claim_json\"";

impl<E: SqlEngine> StoreReader<'_, E> {
    fn query_frontier_raw(
        &self,
        where_clause: &str,
        bound: &[crate::engine::SqlValue],
    ) -> Result<Vec<FrontierRow>, CellError> {
        let rows = self.conn.query(
            &format!(
                "SELECT {SELECT_FRONTIER_COLS} FROM \"{LINK_CLAIM_FRONTIER}\" \
                 {where_clause} ORDER BY \"commit_seq\", \"claim_ordinal\", \"claim_id\""
            ),
            bound,
        )?;
        rows.into_iter().map(decode_frontier_row).collect()
    }

    pub(crate) fn query_frontier(
        &self,
        where_clause: &str,
        bound: &[crate::engine::SqlValue],
    ) -> Result<Vec<FrontierRow>, CellError> {
        self.read_frontier_consistent(|| self.query_frontier_raw(where_clause, bound))
    }

    pub(crate) fn delete_withdrawal_commits_for_subject(
        &self,
        source_scope: &str,
        source_type: &str,
        source_key: &str,
    ) -> Result<Vec<i64>, CellError> {
        self.read_frontier_consistent(|| {
            let rows = self.conn.query(
                &format!(
                    "SELECT DISTINCT \"commit_seq\" FROM \"{LINK_CLAIM_FRONTIER}\" \
                     WHERE \"source_scope\" = ?1 AND \"source_type\" = ?2 AND \"source_key\" = ?3 \
                       AND \"target_key\" IS NULL \
                       AND json_extract(\"claim_json\", '$.provenance.transform') LIKE '%#delete'"
                ),
                params![source_scope, source_type, source_key],
            )?;
            rows.into_iter().map(|r| SqlRow(r).get::<i64>(0)).collect()
        })
    }

    pub(crate) fn all_frontier_claims(&self) -> Result<Vec<FrontierRow>, CellError> {
        self.query_frontier("", params![])
    }

    pub(crate) fn frontier_claims_for_endpoints(
        &self,
        source_key: &str,
        role: &str,
        target_key: &str,
    ) -> Result<Vec<FrontierRow>, CellError> {
        self.query_frontier(
            "WHERE \"source_key\" = ?1 AND \"role\" = ?2 AND \"target_key\" = ?3",
            params![source_key, role, target_key],
        )
    }

    pub(crate) fn active_frontier_for_scope(
        &self,
        sources: &BTreeSet<String>,
        targets: &BTreeSet<String>,
    ) -> Result<Vec<FrontierRow>, CellError> {
        self.read_frontier_consistent(|| {
            let mut closed_sources = sources.clone();
            if !targets.is_empty() {
                let target_json = serde_json::to_string(targets)?;
                let matched = self.conn.query(
                    &format!(
                        "SELECT DISTINCT \"source_key\" FROM \"{LINK_CLAIM_FRONTIER}\" \
                         WHERE \"active\" = 1 AND \"target_key\" IS NOT NULL \
                           AND \"target_key\" IN (SELECT value FROM json_each(?1))"
                    ),
                    params![target_json],
                )?;
                for raw in matched {
                    closed_sources.insert(SqlRow(raw).get::<String>(0)?);
                }
            }
            if closed_sources.is_empty() {
                return Ok(Vec::new());
            }
            let source_json = serde_json::to_string(&closed_sources)?;
            self.query_frontier_raw(
                "WHERE \"active\" = 1 AND \"source_key\" IN (SELECT value FROM json_each(?1))",
                params![source_json],
            )
        })
    }

    pub(crate) fn active_claims_for_contribution(
        &self,
        contribution_id: &str,
    ) -> Result<Vec<FrontierRow>, CellError> {
        self.query_frontier(
            "WHERE \"contribution_id\" = ?1 AND \"active\" = 1",
            params![contribution_id],
        )
    }

    pub(crate) fn inactive_claims_for_contribution(
        &self,
        contribution_id: &str,
    ) -> Result<Vec<FrontierRow>, CellError> {
        self.query_frontier(
            "WHERE \"contribution_id\" = ?1 AND \"active\" = 0",
            params![contribution_id],
        )
    }

    pub(crate) fn active_claims_for_source_delete(
        &self,
        source_scope: &str,
        source_type: &str,
        source_key: &str,
    ) -> Result<Vec<FrontierRow>, CellError> {
        self.query_frontier(
            "WHERE \"active\" = 1 AND \"source_key\" = ?1 \
               AND \"source_scope\" = ?2 AND \"source_type\" = ?3 \
               AND \"target_key\" IS NOT NULL",
            params![source_key, source_scope, source_type],
        )
    }

    /// Look up the recorded resolution for one `dispute_id`, if resolved.
    ///
    /// # Errors
    /// Store query failures or an unverified resolution index row.
    pub fn dispute_resolution(
        &self,
        dispute_id: &str,
    ) -> Result<Option<DisputeResolutionRecord>, CellError> {
        self.read_frontier_consistent(|| {
            self.check_live()?;
            let rec = self.conn.query_optional(
                &format!(
                    "SELECT \"dispute_id\", \"decision\", \"actor\", \"reason\", \"commit_seq\", \"receipt_hash\" \
                     FROM \"{DISPUTE_RESOLUTION}\" WHERE \"dispute_id\" = ?1"
                ),
                params![dispute_id],
                crate::mapping_conflict_scoped::decode_dispute_resolution_row,
            )?;
            if let Some(record) = &rec {
                self.verify_dispute_resolution_record(record)?;
            } else {
                self.ensure_no_missing_dispute_resolution(dispute_id)?;
            }
            Ok(rec)
        })
    }
}

pub(crate) fn fresh_claim_writes_match<E, C, I, S: SqlEngine>(
    reader: &StoreReader<'_, S>,
    expected_fresh: &[norn_ir::mapping::ObservedLinkClaim],
    commit: &CellCommit<E, C, I>,
) -> Result<bool, CommitError<CellError>> {
    let catalog = reader.model().type_catalog();
    let claim_type = ObjectTypeName(norn_ir::mapping::OBSERVED_LINK_CLAIM_TYPE.to_owned());
    let mut expected = BTreeMap::new();
    for claim in expected_fresh {
        let id = claim
            .id()
            .map_err(|e| CommitError::Host(CellError::Encoding(e.to_string())))?;
        let raw_values = claim
            .values()
            .map_err(|e| CommitError::Host(CellError::Encoding(e.to_string())))?;
        let values = catalog
            .effective_object_values(&claim_type, &raw_values)
            .map_err(|e| CommitError::Host(CellError::Encoding(e.to_string())))?;
        expected.insert(id, values);
    }
    let mut actual = BTreeMap::new();
    for write in &commit.writes {
        if write.key.object_type.as_str() != norn_ir::mapping::OBSERVED_LINK_CLAIM_TYPE {
            continue;
        }
        let norn_kernel::FactMutation::Put { values } = &write.mutation else {
            return Ok(false);
        };
        actual.insert(write.key.key.clone(), values.clone());
    }
    Ok(actual == expected)
}
