//! The normalized SQLite-format cell store over a host-provided [`SqlEngine`]
//! (T2-ST-1 #2540, T2-ST-2 #2541).
//!
//! Objects and links live in the tables the DDL projection derives from the
//! object model ([`Model`]); events, receipts, the command outbox, timers,
//! the observation inbox, `perform` runs, and version high-water marks live in the
//! system tables ([`crate::system`]). One commit is one engine
//! transaction: the consumed delivery, object
//! writes and fact changes, link changes, ledger events, outbox and timer
//! effects, and the receipt either all land or none do. A crash anywhere
//! before the transaction commits leaves the store as it was; reopening verifies the ledger
//! hash chain and every receipt ([`StoreReader::verify_ledger`]).
//!
//! The store makes no durability claim; its host engine owns those guarantees.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
#[cfg(feature = "native")]
use std::path::Path;
use std::sync::Arc;

use norn_ir::{FactChange, RuntimeValue as Value};
use serde::{Deserialize, Serialize};
#[cfg(feature = "native")]
use tokio::sync::Notify;

use crate::automation_outbox;
use crate::codec::{canonical_json, hash_json};
#[cfg(feature = "native")]
use crate::engine::NativeEngine;
use crate::engine::{DefaultEngine, SqlEngine, SqlValue, params};
use crate::error::CellError;
use crate::export_journal;
use crate::model::{Model, ModelDefinitionSnapshot};
use crate::read::{
    LedgerHead, StoreReader, active_definition_version, definition_by_version, next,
    receipt_by_key, to_i64, to_u64, validate_active_definition_pointer,
};
use crate::system::{
    DEFINITION_ACTIVE, DEFINITION_ADMISSION_RECEIPT, DEFINITION_LAYOUT, DEFINITION_REGISTRY,
    DEFINITION_VERSION, INBOX, MARKING_SNAPSHOT, META, MarkingSlot, MarkingTarget, STORE_FORMAT,
    ensure_marking_subject, query_marking_slot, write_nonempty_marking_slot,
};
use crate::write::Writer;

/// The main world's id in the `_world` columns.
pub const MAIN_WORLD: &str = "main";

/// Do not partially update classification state when an install would need
/// to touch an unbounded number of retained fact versions. The transaction
/// rolls back and the caller may schedule a separately bounded backfill.
const MARKING_INSTALL_BACKFILL_LIMIT: usize = 4_096;

type SourceMarkingKey = (String, String, String);

fn source_field_markings(
    canonical_set: &str,
) -> Result<BTreeMap<SourceMarkingKey, BTreeSet<String>>, CellError> {
    let artifacts: Vec<serde_json::Value> =
        serde_json::from_str(canonical_set).map_err(CellError::Json)?;
    let mut markings = BTreeMap::<SourceMarkingKey, BTreeSet<String>>::new();
    for artifact in artifacts.iter().filter(|artifact| {
        artifact.get("kind").and_then(serde_json::Value::as_str) == Some("source_schema")
    }) {
        let schema_id = artifact
            .get("artifactId")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| {
                CellError::DefinitionMigrationRefused(
                    "source schema has no artifact identity".to_owned(),
                )
            })?;
        let payload = artifact.get("payload").ok_or_else(|| {
            CellError::DefinitionMigrationRefused("source schema has no typed payload".to_owned())
        })?;
        let schema =
            norn_checker::source_schema::decode_source_schema(payload).map_err(|findings| {
                CellError::DefinitionMigrationRefused(format!(
                    "source schema classification contract is unavailable: {findings:?}"
                ))
            })?;
        for field in schema.fields {
            markings
                .entry((schema_id.to_owned(), field.dataset, field.name))
                .or_default()
                .extend(field.markings.into_iter().map(|marking| marking.0));
        }
    }
    Ok(markings)
}

fn preflight_mask_policy_changes(previous: Option<&str>, candidate: &str) -> Result<(), CellError> {
    let Some(previous) = previous else {
        return Ok(());
    };
    let previous_artifacts: Vec<norn_ir::ArtifactEnvelope> =
        serde_json::from_str(previous).map_err(CellError::Json)?;
    let candidate_artifacts: Vec<norn_ir::ArtifactEnvelope> =
        serde_json::from_str(candidate).map_err(CellError::Json)?;
    let old = norn_checker::marking_catalog_from_artifacts(&previous_artifacts);
    let new = norn_checker::marking_catalog_from_artifacts(&candidate_artifacts);
    let mut reveal_indexes: Option<(RevealRuleIndex, RevealRuleIndex)> = None;
    for (id, marking) in old {
        let weakens = new
            .get(&id)
            .is_none_or(|candidate| marking.mask.weakened_by(&candidate.mask));
        if weakens {
            return Err(CellError::DefinitionMigrationRefused(format!(
                "install removes or weakens mask policy for `{}`; declassify the exact fact versions instead",
                id.as_str()
            )));
        }
        // PRIVACY-2: no rule may newly allow revealing a declared marking.
        if reveal_indexes.is_none() {
            reveal_indexes = Some((
                RevealRuleIndex::from_artifacts(&previous_artifacts)?,
                RevealRuleIndex::from_artifacts(&candidate_artifacts)?,
            ));
        }
        if let Some((before, after)) = &reveal_indexes
            && let Some(rule) = after.first_widened(before, id.as_str())
        {
            return Err(CellError::DefinitionMigrationRefused(format!(
                "install widens who may reveal `{}` (rule {rule}); reveal grants on a declared marking are never widened in place",
                id.as_str()
            )));
        }
    }
    Ok(())
}

use crate::reveal_policy::RevealRuleIndex;

fn preflight_source_marking_changes<E: SqlEngine>(
    engine: &E,
    previous: Option<&str>,
    candidate: &str,
) -> Result<(), CellError> {
    let old = match previous {
        Some(previous) => source_field_markings(previous)?,
        None => BTreeMap::new(),
    };
    let new = source_field_markings(candidate)?;
    for ((schema, dataset, field), labels) in &old {
        for marking in labels {
            if !new
                .get(&(schema.clone(), dataset.clone(), field.clone()))
                .is_some_and(|labels| labels.contains(marking))
            {
                return Err(CellError::DefinitionMigrationRefused(format!(
                    "install removes source-derived marking `{marking}` from `{schema}/{dataset}/{field}`; declassify the exact fact versions instead"
                )));
            }
        }
    }
    let addition = new.iter().find_map(|(key, labels)| {
        labels
            .iter()
            .find(|marking| !old.get(key).is_some_and(|old| old.contains(*marking)))
            .map(|marking| (key, marking))
    });
    if let Some(((schema, dataset, field), marking)) = addition {
        // Retained snapshots do not index source-field dependencies. Updating
        // only the next observation would leave earlier derived values public;
        // refuse until a bounded backfill can prove all affected versions.
        let retained: Option<i64> = engine.query_optional(
            &format!("SELECT 1 FROM \"{MARKING_SNAPSHOT}\" LIMIT 1"),
            params![],
            |row| row.get(0),
        )?;
        if retained.is_some() {
            return Err(CellError::DefinitionMigrationRefused(format!(
                "install adds source-derived marking `{marking}` to `{schema}/{dataset}/{field}` with retained fact versions; refusing an incomplete lineage backfill"
            )));
        }
    }
    Ok(())
}

fn preflight_marking_definition_changes<E: SqlEngine>(
    engine: &E,
    previous: &Model,
    candidate: &Model,
) -> Result<BTreeMap<(String, String), Vec<String>>, CellError> {
    let mut additions = BTreeMap::<(String, String), Vec<String>>::new();
    for old_type in previous.object_types() {
        let object_type = old_type.name.as_str().to_owned();
        if !candidate.has_type(&object_type) {
            continue;
        }
        let old = previous.definition_markings(&object_type)?;
        let new = candidate.definition_markings(&object_type)?;
        for (property, old_markings) in old {
            let new_markings = new.get(&property).cloned().unwrap_or_default();
            for marking in &old_markings {
                if !new_markings.contains(marking) {
                    return Err(CellError::DefinitionMigrationRefused(format!(
                        "install removes effective marking `{marking}` from `{object_type}.{property}`; declassify the exact fact versions instead"
                    )));
                }
            }
        }
    }
    for new_type in candidate.object_types() {
        let object_type = new_type.name.as_str().to_owned();
        let new = candidate.definition_markings(&object_type)?;
        let old = if previous.has_type(&object_type) {
            previous.definition_markings(&object_type)?
        } else {
            BTreeMap::new()
        };
        let old_computed = if previous.has_type(&object_type) {
            previous.computed_property_inputs(&object_type)?
        } else {
            BTreeMap::new()
        };
        let new_computed = candidate.computed_property_inputs(&object_type)?;
        for (property, new_markings) in new {
            let old_markings = old.get(&property).cloned().unwrap_or_default();
            let added = new_markings
                .into_iter()
                .filter(|marking| !old_markings.contains(marking))
                .collect::<Vec<_>>();
            if !added.is_empty()
                || !old.contains_key(&property)
                || new_computed
                    .get(&property)
                    .is_some_and(|inputs| old_computed.get(&property) != Some(inputs))
            {
                additions.insert((object_type.clone(), property), added);
            }
        }
    }

    for (object_type, property) in additions.keys() {
        for current in [true, false] {
            let count: i64 = engine.query_optional(
                &format!(
                    "SELECT COUNT(*) FROM (SELECT 1 FROM \"{MARKING_SNAPSHOT}\" WHERE \"object_type\" = ?1 AND \"is_current\" = ?2 LIMIT ?3)"
                ),
                params![object_type, i64::from(current), i64::try_from(MARKING_INSTALL_BACKFILL_LIMIT + 1).map_err(|_conversion_error| CellError::OutOfRange("marking backfill limit"))?],
                |row| row.get(0),
            )?.unwrap_or(0);
            if count
                > i64::try_from(MARKING_INSTALL_BACKFILL_LIMIT)
                    .map_err(|_conversion_error| CellError::OutOfRange("marking backfill limit"))?
            {
                return Err(CellError::DefinitionMigrationRefused(format!(
                    "adding a marking to `{object_type}.{property}` requires updating more than {MARKING_INSTALL_BACKFILL_LIMIT} retained snapshots; refusing an incomplete backfill"
                )));
            }
        }
    }
    Ok(additions)
}

pub(crate) fn apply_marking_definition_changes<E: SqlEngine>(
    engine: &E,
    previous: &Model,
    candidate: &Model,
) -> Result<(), CellError> {
    let additions = preflight_marking_definition_changes(engine, previous, candidate)?;
    let changed_types = additions
        .keys()
        .map(|(object_type, _)| object_type.clone())
        .collect::<BTreeSet<_>>();
    // New declarations classify all retained versions, not only the next
    // write. Otherwise a definition install could make an old raw value
    // readable under the new catalog. The bounded scan refuses the whole
    // install before publishing an incomplete classification update.
    for ((object_type, property), added) in additions {
        backfill_marking_table(engine, &object_type, &property, &added, true)?;
        backfill_marking_table(engine, &object_type, &property, &added, false)?;
    }
    for object_type in changed_types {
        backfill_computed_markings(engine, candidate, &object_type)?;
    }
    Ok(())
}

fn backfill_computed_markings<E: SqlEngine>(
    engine: &E,
    candidate: &Model,
    object_type: &str,
) -> Result<(), CellError> {
    if candidate.computed_property_inputs(object_type)?.is_empty() {
        return Ok(());
    }
    let rows = engine.query(
        &format!("SELECT \"world\", \"id\", \"version\", \"is_current\" FROM \"{MARKING_SNAPSHOT}\" WHERE \"object_type\" = ?1 ORDER BY \"world\", \"id\", \"version\" LIMIT ?2"),
        params![object_type, i64::try_from(2 * MARKING_INSTALL_BACKFILL_LIMIT + 1).map_err(|_conversion_error| CellError::OutOfRange("marking backfill limit"))?],
    )?;
    if rows.len() > 2 * MARKING_INSTALL_BACKFILL_LIMIT {
        return Err(CellError::DefinitionMigrationRefused(
            "computed marking backfill exceeds retained snapshot budget".to_owned(),
        ));
    }
    let reader = StoreReader::new(engine, candidate);
    for raw in rows {
        let row = crate::engine::SqlRow(raw);
        let world: String = row.get(0)?;
        let id: String = row.get(1)?;
        let version: i64 = row.get(2)?;
        let current = row.get::<i64>(3)? == 1;
        let selected = if current {
            None
        } else {
            Some(to_u64(version, "marking snapshot version")?)
        };
        let Some(snapshot) = reader.effective_markings(&world, object_type, &id, selected)? else {
            // Existing incomplete snapshots continue to fail closed.
            continue;
        };
        let mut effective = snapshot
            .into_iter()
            .map(|(property, labels)| (property, labels.into_iter().collect::<BTreeSet<_>>()))
            .collect::<BTreeMap<_, _>>();
        let changed = candidate.close_computed_markings(object_type, &mut effective)?;
        for property in changed {
            let labels = effective.get(&property).ok_or_else(|| {
                CellError::Engine("computed classification target is missing".to_owned())
            })?;
            if labels.is_empty() {
                continue;
            }
            let subject = ensure_marking_subject(engine, &world, object_type, &id)?;
            let encoded = serde_json::to_string(labels).map_err(CellError::Json)?;
            let target = MarkingTarget {
                world: &world,
                object_type,
                key: &id,
                version,
            };
            write_nonempty_marking_slot(engine, current, &target, subject, &property, &encoded)?;
        }
    }
    Ok(())
}

fn backfill_marking_table<E: SqlEngine>(
    engine: &E,
    object_type: &str,
    property: &str,
    additions: &[String],
    current: bool,
) -> Result<(), CellError> {
    if additions.is_empty() {
        return Ok(());
    }
    let is_current = i64::from(current);
    let rows = engine.query(
        &format!(
            "SELECT \"world\", \"id\", \"version\" FROM \"{MARKING_SNAPSHOT}\" WHERE \"object_type\" = ?1 AND \"is_current\" = ?2 ORDER BY \"world\", \"id\" LIMIT ?3"
        ),
        params![object_type, is_current, i64::try_from(MARKING_INSTALL_BACKFILL_LIMIT + 1).map_err(|_conversion_error| CellError::OutOfRange("marking backfill limit"))?],
    )?;
    if rows.len() > MARKING_INSTALL_BACKFILL_LIMIT {
        return Err(CellError::DefinitionMigrationRefused(format!(
            "adding a marking to `{object_type}.{property}` requires updating more than {MARKING_INSTALL_BACKFILL_LIMIT} retained snapshots; refusing an incomplete backfill"
        )));
    }
    for raw in rows {
        let row = crate::engine::SqlRow(raw);
        let world: String = row.get(0)?;
        let id: String = row.get(1)?;
        let version: i64 = row.get(2)?;
        let subject = ensure_marking_subject(engine, &world, object_type, &id)?;
        let slot = MarkingSlot {
            world: &world,
            object_type,
            subject,
            property,
            version,
        };
        let mut markings = query_marking_slot(engine, current, &slot)?
            .map(|encoded| serde_json::from_str::<Vec<String>>(&encoded).map_err(CellError::Json))
            .transpose()?
            .unwrap_or_default();
        for marking in additions {
            if !markings.contains(marking) {
                markings.push(marking.clone());
            }
        }
        markings.sort();
        let encoded = serde_json::to_string(&markings).map_err(CellError::Json)?;
        let target = MarkingTarget {
            world: &world,
            object_type,
            key: &id,
            version,
        };
        write_nonempty_marking_slot(engine, current, &target, subject, property, &encoded)?;
    }
    Ok(())
}

/// Largest canonical observation admitted to the inbox, including provenance.
/// Larger source payloads must be carried by an immutable blob reference.
pub const MAX_OBSERVATION_BYTES: usize = 2 * 1024 * 1024;

/// SQLite journal mode of a file-backed store.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum JournalMode {
    /// Rollback journal (`DELETE`), SQLite's default.
    #[default]
    Delete,
    /// Write-ahead log.
    Wal,
}

/// How a file-backed store is opened.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct StoreOptions {
    /// The journal mode.
    pub journal_mode: JournalMode,
    /// The native page cache size in pages; `None` is
    /// [`DEFAULT_CACHE_KIB`]. A small cache makes SQLite spill uncommitted
    /// pages to the file mid-transaction, which the crash simulations use to
    /// exercise hot-journal and WAL recovery.
    pub cache_pages: Option<u32>,
    /// OPEN-CHECKPOINT-1 (#1551 round 4): the host's open-checkpoint key,
    /// from its secret store, never from the cell file. `None` opens every
    /// time from genesis and records no checkpoint.
    pub checkpoint_key: Option<crate::open_checkpoint::CheckpointKey>,
}

/// The native page cache a file-backed store keeps when
/// [`StoreOptions::cache_pages`] is `None`: 16 MiB, so one import page's
/// transaction fits without spilling (INGEST-CACHE-1).
pub const DEFAULT_CACHE_KIB: u32 = 16 * 1024;

/// One retained, checker-admitted definition set installed in the cell.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct InstalledDefinitionSet {
    /// Monotonically increasing per-cell version.
    pub version: u64,
    /// Admission receipt digest supplied by the shared checker.
    pub receipt_sha256: String,
    /// Canonical full checker admission receipt, if this version was written
    /// by a host that retains receipt bodies.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub admission_receipt: Option<String>,
    /// Canonical full artifact-list JSON, encoded as UTF-8 text.
    pub canonical_set: String,
    /// Exact package@version selections used to resolve this definition set.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub registry: Vec<String>,
    /// Projected-model hash, including defaults and lifecycle semantics.
    pub model_hash: String,
    /// Projected SQLite DDL hash.
    pub ddl_hash: String,
    /// Host logical timestamp in milliseconds.
    pub installed_at: u64,
    /// The commit sequence that installed this version.
    pub commit_seq: u64,
    /// Canonical versioned editor layout, retained independently of semantic
    /// artifacts. Missing on versions predating layout persistence.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layout: Option<String>,
    /// Monotonic editor-layout revision. It changes only when `layout` does.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub layout_revision: u64,
}

/// Input to one runtime definition-set installation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct InstalledDefinitionInput {
    /// Canonical full artifact-list JSON, encoded as UTF-8 text.
    pub canonical_set: String,
    /// Exact package@version selections used to resolve this definition set.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub registry: Vec<String>,
    /// Admission receipt digest supplied by the shared checker.
    pub receipt_sha256: String,
    /// Canonical full checker admission receipt to retain with this version.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub admission_receipt: Option<String>,
    /// Present only when this is an admission-profile readmission of the
    /// unchanged definition set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub readmission: Option<DefinitionReadmission>,
    /// Bounded added/removed/changed/narrowing summary for the ledger event.
    pub diff: serde_json::Value,
    /// Host logical timestamp in milliseconds.
    pub installed_at: u64,
    /// Canonical sidecar bytes. `None` inherits the exact previous snapshot;
    /// a present empty sidecar explicitly resets it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layout: Option<String>,
}

/// Checker/profile transition recorded when unchanged definitions are
/// re-admitted after a checker or expression-profile upgrade.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DefinitionReadmission {
    /// Receipt digest retained by the preceding definitions version.
    pub previous_receipt_sha256: String,
    /// Checker version recorded by the preceding receipt.
    pub previous_checker_version: String,
    /// Expression profile recorded by the preceding receipt.
    pub previous_expr_profile: String,
    /// Checker version that admitted this readmission.
    pub checker_version: String,
    /// Expression profile that admitted this readmission.
    pub expr_profile: String,
    /// The only permitted canonical-set change during readmission: removal of
    /// editor-only fields that have been extracted into the layout sidecar.
    #[serde(default, skip_serializing_if = "is_false")]
    pub layout_migration: bool,
}

#[allow(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde skip_serializing_if requires a borrowed field"
)]
fn is_false(value: &bool) -> bool {
    !value
}

/// The typed install data retained in a commit export and replayed on restore.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DefinitionInstallRecord {
    /// The immutable history row installed by this commit.
    pub installed: InstalledDefinitionSet,
    /// The entity projection admitted with the full artifact set.
    pub model: ModelDefinitionSnapshot,
    /// The bounded install diff in the corresponding ledger event.
    pub diff: serde_json::Value,
    /// Checker/profile transition, when this commit re-admitted an unchanged
    /// set under a newer checker or profile.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub readmission: Option<DefinitionReadmission>,
    /// The retained (non-kernel) definition revision this commit appended.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retained: Option<crate::retained::RetainedDefinitionChange>,
    /// Retained revisions committed with this install's kernel set, in the
    /// same transaction (#1469: a pack's approvals publish with its actions,
    /// or not at all).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub riding: Vec<crate::retained::RetainedDefinitionChange>,
}

/// Construct the exact ledger event emitted for a typed definition install.
/// Export verification uses this same representation so ordinary business
/// events cannot masquerade as definition-install commits.
pub(crate) fn definition_installed_event(
    version: u64,
    previous_version: Option<u64>,
    receipt_sha256: &str,
    registry: &[String],
    diff: &serde_json::Value,
) -> Result<Value, CellError> {
    #[derive(Serialize)]
    #[serde(rename_all = "camelCase")]
    struct Event<'a> {
        #[serde(rename = "type")]
        kind: &'static str,
        version: u64,
        previous_version: Option<u64>,
        receipt_sha256: &'a str,
        #[serde(skip_serializing_if = "Vec::is_empty")]
        registry: Vec<String>,
        diff: &'a serde_json::Value,
    }

    norn_ir::runtime::encode(&Event {
        kind: "definitions.installed",
        version,
        previous_version,
        receipt_sha256,
        registry: registry.to_vec(),
        diff,
    })
    .map_err(CellError::Encoding)
}

/// Construct the exact ledger event for either a new set or a readmission.
pub(crate) fn definition_event(
    version: u64,
    previous_version: Option<u64>,
    receipt_sha256: &str,
    registry: &[String],
    diff: &serde_json::Value,
    readmission: Option<&DefinitionReadmission>,
) -> Result<Value, CellError> {
    #[derive(Serialize)]
    #[serde(rename_all = "camelCase")]
    struct Event<'a> {
        #[serde(rename = "type")]
        kind: &'static str,
        version: u64,
        previous_version: Option<u64>,
        previous_receipt_sha256: &'a str,
        receipt_sha256: &'a str,
        previous_checker_version: &'a str,
        previous_expr_profile: &'a str,
        checker_version: &'a str,
        expr_profile: &'a str,
        diff: &'a serde_json::Value,
    }

    let Some(readmission) = readmission else {
        return definition_installed_event(
            version,
            previous_version,
            receipt_sha256,
            registry,
            diff,
        );
    };

    norn_ir::runtime::encode(&Event {
        kind: "definitions.readmitted",
        version,
        previous_version,
        previous_receipt_sha256: &readmission.previous_receipt_sha256,
        receipt_sha256,
        previous_checker_version: &readmission.previous_checker_version,
        previous_expr_profile: &readmission.previous_expr_profile,
        checker_version: &readmission.checker_version,
        expr_profile: &readmission.expr_profile,
        diff,
    })
    .map_err(CellError::Encoding)
}

pub(crate) fn verify_admission_receipt(
    receipt: &str,
    expected_sha256: &str,
) -> Result<(), CellError> {
    let found = norn_checker::admission_receipt_sha256(receipt)
        .map_err(|error| CellError::DefinitionReceiptInvalid(error.to_string()))?;
    if found != expected_sha256 {
        return Err(CellError::DefinitionReceiptInvalid(format!(
            "stored receipt digest {found} does not match recorded digest {expected_sha256}"
        )));
    }
    Ok(())
}

fn verify_receipt_profile(
    receipt: &str,
    checker_version: &str,
    expr_profile: &str,
) -> Result<(), CellError> {
    let value: serde_json::Value = serde_json::from_str(receipt)
        .map_err(|error| CellError::DefinitionReceiptInvalid(error.to_string()))?;
    let recorded_checker = value
        .get("checker")
        .and_then(|checker| checker.get("version"))
        .and_then(serde_json::Value::as_str);
    let recorded_profile = value.get("exprProfile").and_then(serde_json::Value::as_str);
    if recorded_checker != Some(checker_version) || recorded_profile != Some(expr_profile) {
        return Err(CellError::DefinitionReceiptInvalid(
            "receipt checker/profile does not match the readmission metadata".to_owned(),
        ));
    }
    Ok(())
}

fn validate_readmission_transition(
    previous: &InstalledDefinitionSet,
    installed: &InstalledDefinitionSet,
    readmission: &DefinitionReadmission,
) -> Result<(), CellError> {
    if readmission.previous_checker_version.is_empty()
        || readmission.previous_expr_profile.is_empty()
        || readmission.checker_version.is_empty()
        || readmission.expr_profile.is_empty()
        || previous.receipt_sha256 != readmission.previous_receipt_sha256
        || !readmission_canonical_set_matches(
            &previous.canonical_set,
            &installed.canonical_set,
            previous.layout.as_deref(),
            installed.layout.as_deref(),
            previous.layout_revision,
            readmission.layout_migration,
        )?
        || previous.registry != installed.registry
        || previous.model_hash != installed.model_hash
        || previous.ddl_hash != installed.ddl_hash
    {
        return Err(CellError::DefinitionReceiptInvalid(
            "readmission must preserve the active definition set and model and name its previous receipt".to_owned(),
        ));
    }
    let Some(receipt) = &installed.admission_receipt else {
        return Err(CellError::DefinitionReceiptInvalid(
            "readmission must retain the new canonical admission receipt".to_owned(),
        ));
    };
    verify_admission_receipt(receipt, &installed.receipt_sha256)?;
    verify_receipt_profile(
        receipt,
        &readmission.checker_version,
        &readmission.expr_profile,
    )?;
    if let Some(previous_receipt) = &previous.admission_receipt {
        verify_admission_receipt(previous_receipt, &previous.receipt_sha256)?;
        verify_receipt_profile(
            previous_receipt,
            &readmission.previous_checker_version,
            &readmission.previous_expr_profile,
        )?;
    }
    Ok(())
}

fn readmission_canonical_set_matches(
    previous: &str,
    installed: &str,
    previous_layout: Option<&str>,
    installed_layout: Option<&str>,
    previous_layout_revision: u64,
    layout_migration: bool,
) -> Result<bool, CellError> {
    if !layout_migration {
        return Ok(previous == installed);
    }
    let mut original = norn_ir::RuntimeValue::from_json_text(previous).map_err(|error| {
        CellError::DefinitionReceiptInvalid(format!(
            "previous artifact set is invalid during layout migration: {error}"
        ))
    })?;
    let norn_ir::RuntimeValue::Array(artifacts) = &mut original else {
        return Err(CellError::DefinitionReceiptInvalid(
            "previous artifact set is not an array during layout migration".to_owned(),
        ));
    };
    let mut extracted_layout = norn_ir::LayoutSidecar::default();
    for artifact in artifacts {
        let extracted = norn_checker::extract_inline_layout(artifact).map_err(|diagnostics| {
            CellError::DefinitionReceiptInvalid(format!(
                "previous inline layout cannot be migrated: {}",
                norn_checker::diagnostics_to_json(&diagnostics)
            ))
        })?;
        for (artifact_id, layout) in extracted.artifacts {
            if extracted_layout
                .artifacts
                .insert(artifact_id, layout)
                .is_some()
            {
                return Ok(false);
            }
        }
    }
    let normalized = String::from_utf8(original.canonical_json().map_err(|error| {
        CellError::DefinitionReceiptInvalid(format!(
            "normalized artifact set cannot be encoded: {error}"
        ))
    })?)
    .map_err(|error| {
        CellError::DefinitionReceiptInvalid(format!(
            "normalized artifact set is not UTF-8: {error}"
        ))
    })?;
    if normalized == previous || normalized != installed {
        return Ok(false);
    }

    let previous_layout_value = previous_layout.map(decode_layout_snapshot).transpose()?;
    let installed_layout_value = installed_layout.map(decode_layout_snapshot).transpose()?;
    // A retained empty snapshot with an advanced layout revision is an
    // explicit clear. Its absence of artifact entries intentionally
    // suppresses the legacy geometry still present in historical bytes.
    if previous_layout_revision > 0
        && previous_layout_value.as_ref().is_some_and(|layout| {
            layout
                .get("artifacts")
                .and_then(Value::as_object)
                .is_some_and(BTreeMap::is_empty)
        })
    {
        return Ok(matches!(
            (&previous_layout_value, &installed_layout_value),
            (Some(previous), Some(installed)) if previous == installed
        ));
    }

    let extracted_value = norn_ir::runtime::encode(&extracted_layout).map_err(|error| {
        CellError::DefinitionReceiptInvalid(format!(
            "extracted layout cannot be encoded during migration: {error}"
        ))
    })?;
    let Some(installed_layout_value) = installed_layout_value else {
        return Ok(!layout_has_required_fields(&extracted_value));
    };
    Ok(layout_fields_match(
        &extracted_value,
        previous_layout_value.as_ref(),
        &installed_layout_value,
        &mut Vec::new(),
    ))
}

fn decode_layout_snapshot(layout: &str) -> Result<Value, CellError> {
    let value = Value::from_json_text(layout).map_err(|error| {
        CellError::DefinitionReceiptInvalid(format!("stored layout sidecar is invalid: {error}"))
    })?;
    norn_ir::runtime::decode::<norn_ir::LayoutSidecar>(&value).map_err(|error| {
        CellError::DefinitionReceiptInvalid(format!("stored layout sidecar is invalid: {error}"))
    })?;
    Ok(value)
}

fn layout_has_required_fields(layout: &Value) -> bool {
    layout
        .get("artifacts")
        .and_then(Value::as_object)
        .is_some_and(|artifacts| !artifacts.is_empty())
}

fn layout_fields_match(
    extracted: &Value,
    previous: Option<&Value>,
    installed: &Value,
    path: &mut Vec<String>,
) -> bool {
    match (extracted.as_object(), installed.as_object()) {
        (Some(extracted), Some(installed)) => {
            for (member, value) in extracted {
                let Some(installed_value) = installed.get(member) else {
                    return false;
                };
                let previous_value = previous.and_then(|value| value.get(member));
                path.push(member.clone());
                let matches = match layout_field_mode(path) {
                    Some(LayoutFieldMode::Settings) => {
                        settings_field_matches(value, previous_value, installed_value)
                    }
                    Some(LayoutFieldMode::Exact) => {
                        value == installed_value
                            || previous_value.is_some_and(|previous| previous == installed_value)
                    }
                    None => layout_fields_match(value, previous_value, installed_value, path),
                };
                path.pop();
                if !matches {
                    return false;
                }
            }
            true
        }
        _ => extracted == installed || previous.is_some_and(|value| value == installed),
    }
}

enum LayoutFieldMode {
    Exact,
    Settings,
}

fn layout_field_mode(path: &[String]) -> Option<LayoutFieldMode> {
    let member = path.last()?.as_str();
    match (path.len(), member) {
        (3, "settings") if path.first().is_some_and(|part| part == "artifacts") => {
            Some(LayoutFieldMode::Settings)
        }
        (3, "viewport") if path.first().is_some_and(|part| part == "artifacts") => {
            Some(LayoutFieldMode::Exact)
        }
        (5, "position" | "description" | "folded")
            if path.first().is_some_and(|part| part == "artifacts")
                && path.get(2).is_some_and(|part| part == "nodes") =>
        {
            Some(LayoutFieldMode::Exact)
        }
        (5, "name" | "targetHandle" | "type")
            if path.first().is_some_and(|part| part == "artifacts")
                && path.get(2).is_some_and(|part| part == "edges") =>
        {
            Some(LayoutFieldMode::Exact)
        }
        (7, "folded")
            if path.first().is_some_and(|part| part == "artifacts")
                && path.get(2).is_some_and(|part| part == "nodes")
                && path.get(4).is_some_and(|part| part == "rows") =>
        {
            Some(LayoutFieldMode::Exact)
        }
        (7, "width")
            if path.first().is_some_and(|part| part == "artifacts")
                && path.get(2).is_some_and(|part| part == "nodes")
                && path.get(4).is_some_and(|part| part == "columns") =>
        {
            Some(LayoutFieldMode::Exact)
        }
        _ => None,
    }
}

fn settings_field_matches(extracted: &Value, previous: Option<&Value>, installed: &Value) -> bool {
    if extracted == installed || previous.is_some_and(|value| value == installed) {
        return true;
    }
    match (
        extracted.as_object(),
        previous.and_then(Value::as_object),
        installed.as_object(),
    ) {
        (Some(extracted), previous, Some(installed)) => extracted.iter().all(|(member, value)| {
            let Some(installed_value) = installed.get(member) else {
                return false;
            };
            settings_field_matches(
                value,
                previous.and_then(|value| value.get(member)),
                installed_value,
            )
        }),
        _ => false,
    }
}

#[cfg(test)]
mod readmission_layout_tests {
    #![allow(
        clippy::expect_used,
        clippy::indexing_slicing,
        clippy::panic,
        reason = "focused fixtures exercise the private readmission trust check"
    )]

    use super::readmission_canonical_set_matches;
    use norn_ir::RuntimeValue as Value;
    use serde_json::json;

    const LEGACY_SET: &str = r#"[{"artifactId":"rule.layout","kind":"rule","payload":{"ruleVersion":"2.0","graph":{"nodes":[{"id":"node-1","position":{"x":1,"y":2},"description":"inline"}],"edges":[],"settings":{"mode":"inline"}}}}]"#;

    fn canonical(value: &Value) -> String {
        String::from_utf8(value.canonical_json().expect("canonical JSON")).expect("UTF-8 JSON")
    }

    fn migration_pair() -> (String, String, String) {
        let mut legacy = Value::from_json_text(LEGACY_SET).expect("legacy artifact set");
        let previous = canonical(&legacy);
        let Value::Array(artifacts) = &mut legacy else {
            panic!("fixture is an array")
        };
        let extracted =
            norn_checker::extract_inline_layout(&mut artifacts[0]).expect("legacy layout extracts");
        let installed = canonical(&legacy);
        let layout = norn_ir::runtime::encode(&extracted).expect("sidecar encodes");
        (previous, installed, canonical(&layout))
    }

    fn layout(artifacts: &serde_json::Value) -> String {
        let value = Value::from_json(json!({
            "layoutVersion": "0.1",
            "artifacts": artifacts
        }))
        .expect("sidecar is exact JSON");
        canonical(&value)
    }

    #[test]
    fn migration_requires_extracted_geometry_and_accepts_existing_sidecar_precedence() {
        let (previous, installed, extracted) = migration_pair();
        assert!(
            readmission_canonical_set_matches(
                &previous,
                &installed,
                None,
                Some(&extracted),
                0,
                true,
            )
            .expect("valid initial migration")
        );
        assert!(
            !readmission_canonical_set_matches(&previous, &installed, None, None, 0, true,)
                .expect("missing sidecar is a mismatch")
        );

        let tampered = layout(&json!({
            "rule.layout": {
                "nodes": {
                    "node-1": {
                        "position": { "x": 4, "y": 5 },
                        "description": "inline"
                    }
                },
                "settings": { "mode": "inline" }
            }
        }));
        assert!(
            !readmission_canonical_set_matches(
                &previous,
                &installed,
                None,
                Some(&tampered),
                0,
                true,
            )
            .expect("tampered geometry is a mismatch")
        );

        let inherited = layout(&json!({
            "rule.layout": {
                "nodes": {
                    "node-1": {
                        "position": { "x": 9, "y": 8 },
                        "description": "saved"
                    }
                },
                "settings": { "mode": "saved", "extra": true },
                "viewport": { "x": 1, "y": 2, "zoom": 1 }
            },
            "orphan.artifact": {
                "nodes": { "orphan-node": { "position": { "x": 0, "y": 0 } } }
            }
        }));
        let retained_sidecar_wins = layout(&json!({
            "rule.layout": {
                "nodes": {
                    "node-1": {
                        "position": { "x": 9, "y": 8 },
                        "description": "saved"
                    }
                },
                "settings": { "mode": "saved", "extra": true }
            }
        }));
        assert!(
            readmission_canonical_set_matches(
                &previous,
                &installed,
                Some(&inherited),
                Some(&retained_sidecar_wins),
                1,
                true,
            )
            .expect("an inherited sidecar value takes precedence")
        );

        let inline_wins = layout(&json!({
            "rule.layout": {
                "nodes": {
                    "node-1": {
                        "position": { "x": 1, "y": 2 },
                        "description": "inline"
                    }
                },
                "settings": { "mode": "inline", "extra": true }
            }
        }));
        assert!(
            readmission_canonical_set_matches(
                &previous,
                &installed,
                Some(&inherited),
                Some(&inline_wins),
                1,
                true,
            )
            .expect("legacy inline fields are also retained by current composition")
        );
    }

    #[test]
    fn migration_keeps_explicit_nulls_and_retained_empty_clears() {
        let (previous, installed, _) = migration_pair();
        let cleared_field = layout(&json!({
            "rule.layout": {
                "nodes": { "node-1": { "position": null, "description": "inline" } },
                "settings": { "mode": "inline" }
            }
        }));
        let prior_clear = layout(&json!({
            "rule.layout": {
                "nodes": { "node-1": { "position": null } }
            }
        }));
        assert!(
            readmission_canonical_set_matches(
                &previous,
                &installed,
                Some(&prior_clear),
                Some(&cleared_field),
                2,
                true,
            )
            .expect("an explicit null clear is retained")
        );

        let empty = layout(&json!({}));
        assert!(
            readmission_canonical_set_matches(
                &previous,
                &installed,
                Some(&empty),
                Some(&empty),
                2,
                true,
            )
            .expect("a retained explicit empty snapshot suppresses inline migration")
        );
    }
}

fn validate_readmission(
    previous: &InstalledDefinitionSet,
    candidate_model: &Model,
    input: &InstalledDefinitionInput,
    expected_version: Option<u64>,
) -> Result<(), CellError> {
    let Some(readmission) = &input.readmission else {
        if let Some(receipt) = &input.admission_receipt {
            verify_admission_receipt(receipt, &input.receipt_sha256)?;
        }
        return Ok(());
    };

    if expected_version != Some(previous.version)
        || previous.receipt_sha256 != readmission.previous_receipt_sha256
        || !readmission_canonical_set_matches(
            &previous.canonical_set,
            &input.canonical_set,
            previous.layout.as_deref(),
            input.layout.as_deref().or(previous.layout.as_deref()),
            previous.layout_revision,
            readmission.layout_migration,
        )?
        || previous.registry != input.registry
        || previous.model_hash != candidate_model.model_hash()
        || previous.ddl_hash != candidate_model.ddl_hash()
        || readmission.previous_checker_version.is_empty()
        || readmission.previous_expr_profile.is_empty()
        || readmission.checker_version.is_empty()
        || readmission.expr_profile.is_empty()
    {
        return Err(CellError::DefinitionReceiptInvalid(
            "readmission must preserve the active definition set and model and name its prior and current checker profiles".to_owned(),
        ));
    }
    let Some(receipt) = &input.admission_receipt else {
        return Err(CellError::DefinitionReceiptInvalid(
            "readmission must retain the new canonical admission receipt".to_owned(),
        ));
    };
    verify_admission_receipt(receipt, &input.receipt_sha256)?;
    verify_receipt_profile(
        receipt,
        &readmission.checker_version,
        &readmission.expr_profile,
    )?;
    if let Some(previous_receipt) = &previous.admission_receipt {
        verify_admission_receipt(previous_receipt, &previous.receipt_sha256)?;
        verify_receipt_profile(
            previous_receipt,
            &readmission.previous_checker_version,
            &readmission.previous_expr_profile,
        )?;
    }
    Ok(())
}

/// A whole-object write: the `CellHost` commit's fact write, after the
/// kernel's compare-and-swap check (the new version is the current one plus
/// one; versions never repeat for an id within its type hierarchy).
///
/// Externally tagged (`{"put": {...}}`): an internally tagged decoder would
/// buffer the exact values through `f64` (#2770).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", rename_all_fields = "camelCase")]
pub enum FactWriteRow {
    /// Create the object, or replace all of its property values.
    /// This is a trusted embedding primitive, not the authored creation contract.
    Put {
        /// The object's (concrete) type.
        object_type: String,
        /// The object id.
        key: String,
        /// The complete property values; omitted ones take their declared
        /// default, or `null`.
        values: BTreeMap<String, Value>,
    },
    /// Delete the object (on an absent one this only bumps its version
    /// high-water mark).
    Delete {
        /// The object's type.
        object_type: String,
        /// The object id.
        key: String,
    },
}

impl FactWriteRow {
    /// The written object's type and id.
    #[must_use]
    pub fn target(&self) -> (&str, &str) {
        match self {
            Self::Put {
                object_type, key, ..
            }
            | Self::Delete { object_type, key } => (object_type, key),
        }
    }
}

/// A link change in a commit.
///
/// Externally tagged, like [`FactWriteRow`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", rename_all_fields = "camelCase")]
pub enum LinkChange {
    /// Link `source` to `target` with these link property values.
    Add {
        /// The source object's type (the declaring type or a subtype).
        object_type: String,
        /// The link id.
        link: String,
        /// The source object id.
        source: String,
        /// The target object id.
        target: String,
        /// Link property values by property id.
        #[serde(default)]
        values: BTreeMap<String, Value>,
        /// The target object's type as the caller names it (the kernel's
        /// `LinkKey`); the declared link target when absent.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        target_type: Option<String>,
    },
    /// Remove the link from `source` to `target` (a no-op when absent).
    Remove {
        /// The source object's type.
        object_type: String,
        /// The link id.
        link: String,
        /// The source object id.
        source: String,
        /// The target object id.
        target: String,
        /// As for [`LinkChange::Add`].
        #[serde(default, skip_serializing_if = "Option::is_none")]
        target_type: Option<String>,
    },
}

/// A link a commit added or removed, with its new version (#3013).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LinkedRow {
    /// The source object's type, as the change named it.
    pub object_type: String,
    /// The link id.
    pub link: String,
    /// The source object id.
    pub source: String,
    /// The target object's type.
    pub target_type: String,
    /// The target object id.
    pub target: String,
    /// The link's new version.
    pub version: u64,
}

/// A command to enqueue in the outbox for `perform`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OutboxCommand {
    /// Stable command id (unique in the outbox).
    pub command_id: String,
    /// Request generation the result must match.
    pub generation: u64,
    /// The key the external system deduplicates on.
    pub idempotency_key: String,
    /// Logical deadline in milliseconds, if any.
    pub deadline: Option<u64>,
    /// The whole serialized command (freshness policy and payload included).
    pub command: Value,
}

/// A timer to schedule (replacing a pending timer with the same id).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TimerEntry {
    /// Stable timer id.
    pub timer_id: String,
    /// Logical due time in milliseconds.
    pub due: u64,
    /// The whole serialized timer (its payload is the input delivered to
    /// `decide` when it fires).
    pub timer: Value,
}

/// One host effect of a commit, applied in order.
///
/// Externally tagged, like [`FactWriteRow`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", rename_all_fields = "camelCase")]
pub enum EffectRow {
    /// Enqueue a command for `perform`. A command id already enqueued at the
    /// same or a newer generation (pending or consumed) is a no-op, so a
    /// re-issue never re-executes; a newer generation of a pending command
    /// replaces it in place (dropping its recorded result: the new generation
    /// fences it); a newer generation of a consumed one is appended.
    Enqueue {
        /// The command.
        command: OutboxCommand,
    },
    /// Durably claim the current unperformed outbox head before dispatching
    /// it outside the cell. The command id and generation must still name
    /// that head, and may be claimed only once.
    ClaimPerform {
        /// The command id.
        command_id: String,
        /// The generation being dispatched.
        generation: u64,
    },
    /// Durably record an outbox reconciliation decision for `(command_id, generation)` (`D1`).
    ReconcileOutbox {
        /// The command id being reconciled.
        command_id: String,
        /// The generation being reconciled.
        generation: u64,
        /// The durable reconciliation decision (`ConfirmedOutcome`,
        /// `AuthorizeReissue`, or `RequireCompensation`).
        decision: norn_kernel::world::outbox_ledger::ReconciliationDecision,
        /// Optional confirmed outcome payload when `decision` is
        /// `ConfirmedOutcome`; its canonical digest must match `outcome_digest`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        confirmed_outcome: Option<Value>,
        /// Optional restore-fence generation observed when this reconciliation
        /// was committed, so a subsequent restore replays the prerequisite fence
        /// before replaying this reconciliation.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        fenced_at: Option<u64>,
    },
    /// Durably record the result of a compensation attempt for `(command_id, generation)` (`D1`).
    RecordCompensation {
        /// The command id being compensated.
        command_id: String,
        /// The generation being compensated.
        generation: u64,
        /// Whether compensation completed.
        ok: bool,
        /// Optional restore-fence generation observed when this compensation
        /// was committed.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        fenced_at: Option<u64>,
    },
    /// Durably attach an external outcome verified by `proof` to its original
    /// generation (`D1`), surviving export and restore.
    RecordLateOutcome {
        /// The command id.
        command_id: String,
        /// Exact immutable claim proof of the generation that produced this outcome.
        proof: norn_kernel::world::outbox_ledger::DispatchProof,
        /// Whether the external outcome succeeded.
        ok: bool,
        /// The external outcome payload.
        outcome: Value,
    },
    /// Insert or replace a timer by id; its incarnation is this commit.
    Schedule {
        /// The timer.
        timer: TimerEntry,
    },
    /// Remove a timer (absent is a no-op).
    CancelTimer {
        /// The timer id.
        timer_id: String,
    },
}

/// The delivery a commit consumes (the `CellHost` consumption reference).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum Consumption {
    /// A timer, identified by id and incarnation: a timer rescheduled since
    /// delivery is a different timer.
    Timer {
        /// The timer id.
        timer_id: String,
        /// The commit that scheduled this incarnation.
        incarnation: u64,
    },
    /// The recorded result of the outbox head command.
    Result {
        /// The command id.
        command_id: String,
        /// The generation it was performed under.
        generation: u64,
    },
    /// An ingested observation.
    Observation {
        /// The observation id.
        observation_id: String,
    },
}

impl fmt::Display for Consumption {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Timer {
                timer_id,
                incarnation,
            } => write!(f, "timer {timer_id} scheduled at {incarnation}"),
            Self::Result {
                command_id,
                generation,
            } => write!(f, "result of {command_id} generation {generation}"),
            Self::Observation { observation_id } => write!(f, "observation {observation_id}"),
        }
    }
}

/// Everything one commit writes, atomically, in this order: consumption,
/// object writes, fact changes, link changes, events, effects, receipt.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommitBatch {
    /// The world (`main` or a fork id).
    pub world: String,
    /// The tenant scope recorded on created objects.
    pub scope: String,
    /// The host's logical time of the turn, in milliseconds.
    pub logical_time: u64,
    /// A caller idempotency key: a second commit with the same key and the
    /// same request returns the first receipt; with a different request it
    /// is refused.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub idempotency_key: Option<String>,
    /// The delivery this commit consumes; it must be pending.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub consumes: Option<Consumption>,
    /// Bounded quantity operation, atomically admitted with this batch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quantity: Option<QuantityBatch<norn_ir::quantity_ledger::QuantityRequest>>,
    /// Store-generated input fingerprint retained in committed batches.
    /// Caller-supplied values are ignored when deriving retry identity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quantity_intent: Option<String>,
    /// Whole-object writes, in order.
    #[serde(default)]
    pub writes: Vec<FactWriteRow>,
    /// Kernel-trusted optimistic reads used to derive the writes in this
    /// turn. The writer uses their immutable marking snapshots to propagate
    /// classifications into derived facts.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub marking_reads: Vec<norn_kernel::FactExpectation>,
    /// Additive existence dependencies from kernel-proven reference reads.
    /// These resolve occurrence and identity labels; complete `marking_reads` always
    /// retain their full value lineage even if also listed here.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub marking_reference_reads: Vec<norn_kernel::FactExpectation>,
    /// Kernel-proven property operands of exact-version action inputs.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub marking_property_reads: Vec<(norn_kernel::FactExpectation, Vec<String>)>,
    /// Predicate filter and window property dependencies evaluated by this turn
    /// (covers schema and per-row candidate markings even on empty results).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub marking_predicate_reads: Vec<(norn_ir::ObjectTypeName, Vec<String>)>,
    /// Immutable Function input lineage, independent of freshness/CAS.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub marking_historical_reads: Vec<norn_kernel::FactExpectation>,
    /// Trusted adapter outputs whose values were recomputed, even when their
    /// serialized values equal the previous version. This adds read lineage;
    /// it never removes existing labels or reclassifies historical versions.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub marking_derived_properties: Vec<(norn_kernel::FactKey, Vec<String>)>,
    /// Additional destination CAS reads that conservatively protect changed
    /// values of that destination only. Each must name an exact written
    /// destination's current version. Sibling outputs do not read its values.
    /// These can add value lineage, never subtract declared occurrence inputs.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub marking_value_reads: Vec<norn_kernel::FactExpectation>,
    /// Additional occurrence inputs. Unauthenticated overrides are additive:
    /// every complete `marking_reads` entry remains in occurrence lineage.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub marking_occurrence_reads: Option<Vec<norn_kernel::FactExpectation>>,
    /// Immutable ledger inputs evaluated by this turn, separate from live
    /// optimistic reads. Zero denotes unresolved event attribution.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub marking_events: Vec<u64>,
    /// Canonical fact changes, in order.
    #[serde(default)]
    pub facts: Vec<FactChange>,
    /// Authorized removals from the current effective-marking set. The
    /// matching `marking.declassified` event is still required in `events`;
    /// both are hashed and committed with the same receipt.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub marking_declassifications: Vec<MarkingDeclassification>,
    /// Link changes, in order.
    #[serde(default)]
    pub links: Vec<LinkChange>,
    /// Ledger events, in order.
    #[serde(default)]
    pub events: Vec<Value>,
    /// Outbox and timer effects, in order.
    #[serde(default)]
    pub effects: Vec<EffectRow>,
}

/// One exact-version, authorized declassification applied by the cell writer.
///
/// The API supplies this only after checking `norn.declassify` for each
/// marking. The cell repeats the object-version compare-and-swap inside the
/// commit transaction and requires the corresponding canonical ledger event.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MarkingDeclassification {
    /// The concrete object type.
    pub object_type: String,
    /// The object's opaque store id.
    pub key: String,
    /// The property whose current markings are changed.
    pub property: String,
    /// The exact current fact version the request authorized.
    pub expected_version: u64,
    /// Markings removed from the current snapshot only.
    pub markings: Vec<String>,
    /// The authenticated actor that authorized the operation.
    pub actor: String,
    /// Human-entered reason retained in the hash-chained ledger.
    pub reason: String,
}

impl MarkingDeclassification {
    /// The canonical audit event that must accompany this change.
    ///
    /// # Errors
    /// Returns a cell encoding error if the event cannot be represented.
    pub fn ledger_event(&self) -> Result<Value, CellError> {
        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct Event<'a> {
            #[serde(rename = "type")]
            kind: &'static str,
            object_type: &'a str,
            key: &'a str,
            property: &'a str,
            expected_version: u64,
            markings: &'a [String],
            actor: &'a str,
            reason: &'a str,
        }

        norn_ir::runtime::encode(&Event {
            kind: "marking.declassified",
            object_type: &self.object_type,
            key: &self.key,
            property: &self.property,
            expected_version: self.expected_version,
            markings: &self.markings,
            actor: &self.actor,
            reason: &self.reason,
        })
        .map_err(CellError::Encoding)
    }
}

/// The receipt of one reveal: who saw which marked property of which exact
/// fact version, when (the commit's logical time) and why. The API commits it
/// only after the PDP allowed `norn.reveal` for every marking on the property,
/// and before it returns the value; the receipt never carries the value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MarkingReveal {
    /// The concrete object type.
    pub object_type: String,
    /// The object's opaque store id.
    pub key: String,
    /// The property revealed.
    pub property: String,
    /// The exact fact version whose value was revealed.
    pub version: u64,
    /// The markings the reveal was decided for.
    pub markings: Vec<String>,
    /// The authenticated actor the value was revealed to.
    pub actor: String,
    /// The purpose the actor gave; empty when none.
    pub purpose: String,
}

impl MarkingReveal {
    /// The canonical `marking.revealed` ledger event.
    ///
    /// # Errors
    /// Returns a cell encoding error if the event cannot be represented.
    pub fn ledger_event(&self) -> Result<Value, CellError> {
        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct Event<'a> {
            #[serde(rename = "type")]
            kind: &'static str,
            #[serde(flatten)]
            reveal: &'a MarkingReveal,
        }
        norn_ir::runtime::encode(&Event {
            kind: "marking.revealed",
            reveal: self,
        })
        .map_err(CellError::Encoding)
    }
}

/// An object's version after a commit wrote it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WrittenRow {
    /// The object type.
    pub object_type: String,
    /// The object id.
    pub key: String,
    /// The new version.
    pub version: u64,
    /// SNAPSHOT-RECEIPT-1: producing receipt commits to this incarnation.
    /// Missing legacy commitments deserialize but never prove historical values.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot_sha256: Option<String>,
    /// FORK-EVIDENCE-1 (Unit 2b, v11): minting fork world (`None` on `main`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fork_world: Option<String>,
}

/// Ordered atomic intents/results. A singleton retains its canonical scalar encoding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuantityBatch<T>(
    /// Intents or their corresponding results in declared order.
    pub Vec<T>,
);

/// The hashed body of a receipt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReceiptBody {
    /// The commit's sequence number (1-based, gapless): its ledger position.
    pub commit_seq: u64,
    /// The admitted definitions version used for this commit (`0` for a
    /// legacy/unseeded store). Omitted from legacy receipt hashes.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub definitions_version: u64,
    /// The world committed to.
    pub world: String,
    /// The turn's logical time.
    pub logical_time: u64,
    /// The caller idempotency key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub idempotency_key: Option<String>,
    /// Norn1 hash of the [`CommitBatch`].
    pub request_hash: String,
    /// Typed quantity provenance, bound into the receipt hash. Legacy ordinary
    /// receipts omit this field regardless of their event type names.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quantity: Option<QuantityBatch<norn_ir::quantity_ledger::QuantityRequest>>,
    /// Exact quantity result, derived under the transaction and hash bound.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quantity_result: Option<QuantityBatch<norn_kernel::quantity::QuantityResult>>,
    /// Store-computed fingerprint of complete original inputs and the pinned
    /// definitions version, before materialization.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quantity_intent: Option<String>,
    /// The delivery consumed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub consumed: Option<Consumption>,
    /// All fact versions emitted by whole-object and canonical writes.
    pub written: Vec<WrittenRow>,
    /// The links the commit added or removed, with their new versions
    /// (#3013). Omitted when empty.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub linked: Vec<LinkedRow>,
    /// Ledger sequence number of the first event (the next one when there are
    /// none).
    pub first_event_seq: u64,
    /// How many events the commit appended.
    pub event_count: u64,
    /// The ledger head hash after the commit.
    pub ledger_head: String,
    /// Command ids enqueued.
    pub enqueued: Vec<String>,
    /// Timer ids scheduled.
    pub scheduled: Vec<String>,
    /// FORK-EVIDENCE-1 (Unit 2b, v11): durable fork pin (`None` on `main`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fork_pin: Option<crate::fork::ForkPin>,
    /// Inclusive closing `commit_seq` of an atomic install + backfill span.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub atomic_through: Option<u64>,
}

#[allow(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde skip_serializing_if requires a reference predicate"
)]
pub(crate) const fn is_zero(value: &u64) -> bool {
    *value == 0
}

/// A commit receipt: its body and the body's Norn1 hash.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Receipt {
    /// The hashed body.
    pub body: ReceiptBody,
    /// Norn1 hash of `body`.
    pub hash: String,
}

/// What a commit did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommitOutcome {
    /// The batch was committed.
    Committed(Receipt),
    /// The idempotency key was already committed with this exact request:
    /// nothing was written and the recorded receipt is returned.
    Replayed(Receipt),
}

impl CommitOutcome {
    /// The receipt.
    #[must_use]
    pub const fn receipt(&self) -> &Receipt {
        match self {
            Self::Committed(receipt) | Self::Replayed(receipt) => receipt,
        }
    }
}

/// Where a commit is when a fault probe runs (`CellStore::commit_probed_unchecked`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum CommitPoint {
    /// The transaction began; nothing written.
    Begun,
    /// The delivery consumed, object writes and fact changes applied.
    FactsApplied,
    /// Link changes applied.
    LinksApplied,
    /// Events appended to the ledger.
    EventsAppended,
    /// Outbox and timer effects written.
    EffectsEnqueued,
    /// The receipt written; committing the engine transaction is next.
    ReceiptWritten,
    /// The engine transaction committed; the caller has not yet been told.
    Committed,
}

impl CommitPoint {
    /// Every point, in commit order.
    pub const ALL: [Self; 7] = [
        Self::Begun,
        Self::FactsApplied,
        Self::LinksApplied,
        Self::EventsAppended,
        Self::EffectsEnqueued,
        Self::ReceiptWritten,
        Self::Committed,
    ];
}

/// A guarded commit's failure: the guard refused, or the store failed.
#[derive(Debug)]
pub enum GuardedError<X> {
    /// The guard refused the commit; nothing was written.
    Guard(X),
    /// The store failed; nothing was written (unless the probe failed at
    /// [`CommitPoint::Committed`]).
    Store(CellError),
}

impl<X> From<CellError> for GuardedError<X> {
    fn from(error: CellError) -> Self {
        Self::Store(error)
    }
}

#[cfg(feature = "native")]
impl<X> From<rusqlite::Error> for GuardedError<X> {
    fn from(error: rusqlite::Error) -> Self {
        Self::Store(CellError::Sqlite(error))
    }
}

pub(crate) type CandidateValidator<E> =
    fn(&StoreReader<'_, E>, &CommitBatch, bool) -> Result<(), CellError>;

/// In-transaction head and definitions-version fence for `FORK-MERGE-1` replay.
#[derive(Debug, Clone)]
pub(crate) struct CommitPrecondition {
    pub(crate) expected_head: LedgerHead,
    pub(crate) expected_definitions_version: Option<u64>,
}

/// The normalized store of one tenant cell over a SQLite-format database.
#[derive(Debug)]
pub struct CellStore<E: SqlEngine = DefaultEngine> {
    pub(crate) conn: E,
    pub(crate) transparency: RefCell<crate::transparency::ReceiptLog>,
    pub(crate) instance_identity: Arc<()>,
    pub(crate) model: Model,
    pub(crate) candidate_validator: Cell<Option<CandidateValidator<E>>>,
    pub(crate) commit_precondition: RefCell<Option<CommitPrecondition>>,
    #[cfg(feature = "native")]
    pub(crate) export_notify: Arc<Notify>,
    /// The last head this store verified (#2975): verification at open,
    /// then [`Self::verified_head`] extends it over later commits only.
    verified: RefCell<LedgerHead>,
    pub(crate) source_disputes: RefCell<crate::mapping_conflict::SourceDisputeIndex>,
    pub(crate) mapping_plans: RefCell<crate::mapping_bundle::MappingPlanCache>,
    verified_receipts: RefCell<crate::history::VerifiedReceipts>,
    /// Immutable quantity boundary found at open or established by a committed
    /// upgrade. Mutable metadata is checked against it, never used as authority.
    quantity_boundary: Cell<Option<crate::quantity::FormatBoundary>>,
    /// FORK-PIN-1: the durable pin of a forked store, loaded at open.
    pub(crate) fork: Option<crate::fork::ForkPin>,
    /// FORK-LIFE-1: cached lifecycle state of a forked store (`None` on `main`).
    pub(crate) fork_state: Cell<Option<crate::fork::ForkState>>,
    /// HOST-INSTALL-LIVE-1: how many live objects the last definitions
    /// check or install evaluated under the candidate's governing laws.
    pub(crate) law_checked: Cell<u64>,
    /// OPEN-CHECKPOINT-1 (#1551 round 4): the history scrub, the reads it
    /// holds back, and the checkpoint this handle validated.
    pub(crate) scrub: RefCell<crate::scrub::Scrub>,
}

#[derive(Clone, Copy)]
pub(crate) struct DefinitionInstallContext<'a> {
    pub(crate) candidate_model: &'a Model,
    pub(crate) input: &'a InstalledDefinitionInput,
    pub(crate) expected_version: Option<u64>,
    pub(crate) retained: Option<&'a crate::retained::RetainedDefinitionChange>,
    pub(crate) riding: &'a [crate::retained::RetainedDefinitionChange],
    /// #1469 S1: the version row the transaction wrote, as written, so the
    /// install answers what it committed without a separate readback.
    pub(crate) committed: Option<&'a RefCell<Option<InstalledDefinitionSet>>>,
    /// When true, `HOST-INSTALL-LIVE-1` law validation runs inside the same
    /// transaction AFTER DDL and the install's atomic backfill batch apply.
    pub(crate) deferred_law_check: bool,
}

pub(crate) struct DefinitionPreflight {
    pub(crate) installed: InstalledDefinitionSet,
    pub(crate) migration: crate::migration::MigrationPlan,
}

/// CELL-ID-1: the identity a fresh provisioning binds; never invoked on a retry.
type ProvisionIdentity<'a> =
    RefCell<dyn FnMut() -> Result<norn_ir::cell_id::CellId, CellError> + 'a>;

mod system_write;
pub(crate) use system_write::{At, SystemWrite};

/// PARKED-1 (P3): a parked command's result, recorded by the commit that
/// consumes it, in its transaction: a result row exists iff its consuming
/// commit does.
#[derive(Debug)]
pub(crate) struct ParkedSettlement {
    /// The parked command.
    pub(crate) command_id: String,
    /// Its generation.
    pub(crate) generation: u64,
    /// The result recorded and consumed.
    pub(crate) outcome: Value,
}

/// ID-NORMALIZED-RETAINED: only verified-prefix callers select retained input.
#[derive(Clone, Copy)]
enum CommitOrigin<'a> {
    Host(Option<&'a ParkedSettlement>),
    Current,
    Provisioning(&'a str, &'a ProvisionIdentity<'a>),
    Retained(&'a crate::export::ExportRecord),
}

/// A retained revision rides the governed install without changing the
/// kernel unless it is a flow: its set, receipt and model are the active ones.
fn preflight_retained(
    previous: Option<&InstalledDefinitionSet>,
    previous_model: &Model,
    install: &DefinitionInstallContext<'_>,
    change: &crate::retained::RetainedDefinitionChange,
) -> Result<(), CellError> {
    // Non-flow retained revisions keep the prior kernel identity.
    let unchanged = previous.is_some_and(|previous| {
        previous.canonical_set == install.input.canonical_set
            && previous.receipt_sha256 == install.input.receipt_sha256
    });
    if !unchanged && change.definition.kind != "flow" {
        return Err(CellError::DefinitionReceiptInvalid(
            "a retained revision installs over the active kernel set and receipt, unchanged"
                .to_owned(),
        ));
    }
    // Nor does it change the model (Fable S6): only a flow installs a new
    // kernel set, and with it a new projected model.
    let same_model = install.candidate_model.model_hash() == previous_model.model_hash()
        && install.candidate_model.ddl_hash() == previous_model.ddl_hash();
    if !same_model && change.definition.kind != "flow" {
        return Err(CellError::DefinitionReceiptInvalid(
            "a retained revision that is not a flow installs over the active model, unchanged"
                .to_owned(),
        ));
    }
    Ok(())
}

/// Revisions riding a kernel set install (#1469): never a flow (a flow
/// installs its own set), never alongside a single retained revision, each
/// id once, and each the next revision of its id.
fn preflight_riding<E: SqlEngine>(
    engine: &E,
    install: &DefinitionInstallContext<'_>,
) -> Result<(), CellError> {
    if install.riding.is_empty() {
        return Ok(());
    }
    if install.retained.is_some() {
        return Err(CellError::DefinitionReceiptInvalid(
            "a retained revision and riding revisions never share one install".to_owned(),
        ));
    }
    let mut ids = std::collections::BTreeSet::new();
    for change in install.riding {
        if change.definition.kind == "flow" || !ids.insert(change.definition.id.as_str()) {
            return Err(CellError::DefinitionReceiptInvalid(
                "a riding revision is one non-flow revision per id".to_owned(),
            ));
        }
        crate::retained::preflight(engine, change)?;
    }
    Ok(())
}

pub(crate) fn preflight_definition_install<E: SqlEngine>(
    engine: &E,
    previous_model: &Model,
    install: &DefinitionInstallContext<'_>,
    actual_version: Option<u64>,
    retained: Option<&crate::export::ExportRecord>,
    cell_scope: Option<&str>,
) -> Result<DefinitionPreflight, CellError> {
    if install
        .expected_version
        .is_some_and(|expected| expected != actual_version.unwrap_or(0))
    {
        return Err(CellError::DefinitionVersionConflict {
            expected: install.expected_version,
            actual: actual_version,
        });
    }
    let previous = actual_version
        .map(|version| {
            definition_by_version(engine, version)?.ok_or_else(|| CellError::LedgerCorrupt {
                seq: version,
                reason: "active definitions version has no retained set".to_owned(),
            })
        })
        .transpose()?;
    if let Some(change) = install.retained {
        preflight_retained(previous.as_ref(), previous_model, install, change)?;
        crate::retained::preflight(engine, change)?;
    }
    preflight_riding(engine, install)?;
    let (layout, layout_revision) =
        resolve_layout_snapshot(previous.as_ref(), install.input.layout.as_deref())?;
    if install.input.readmission.is_some() {
        let previous = previous.as_ref().ok_or_else(|| {
            CellError::DefinitionReceiptInvalid(
                "readmission requires an active definitions version".to_owned(),
            )
        })?;
        validate_readmission(
            previous,
            install.candidate_model,
            install.input,
            install.expected_version,
        )?;
    } else if let Some(receipt) = &install.input.admission_receipt {
        verify_admission_receipt(receipt, &install.input.receipt_sha256)?;
    }
    let scope_ref = crate::definition_scope::preflight_candidate(
        engine,
        &install.input.canonical_set,
        install.candidate_model,
        cell_scope,
    )?;
    install
        .candidate_model
        .check_governing_laws(&install.input.canonical_set)?;
    let prev_set = previous
        .as_ref()
        .map(|installed| installed.canonical_set.as_str());
    let migration = crate::migration::preflight_model_migration(
        engine,
        previous_model,
        install.candidate_model,
        (prev_set, &install.input.canonical_set),
        retained,
        &scope_ref,
        !install.deferred_law_check,
    )?;
    preflight_marking_definition_changes(engine, previous_model, install.candidate_model)?;
    preflight_mask_policy_changes(prev_set, &install.input.canonical_set)?;
    preflight_source_marking_changes(engine, prev_set, &install.input.canonical_set)?;
    let version = actual_version
        .unwrap_or(0)
        .checked_add(1)
        .ok_or(CellError::OutOfRange("definitions version"))?;
    let commit_seq = StoreReader::new(engine, previous_model).next_commit_seq()?;
    Ok(DefinitionPreflight {
        installed: InstalledDefinitionSet {
            version,
            receipt_sha256: install.input.receipt_sha256.clone(),
            admission_receipt: install.input.admission_receipt.clone(),
            canonical_set: install.input.canonical_set.clone(),
            registry: install.input.registry.clone(),
            model_hash: install.candidate_model.model_hash().to_owned(),
            ddl_hash: install.candidate_model.ddl_hash().to_owned(),
            installed_at: install.input.installed_at,
            commit_seq,
            layout,
            layout_revision,
        },
        migration,
    })
}

fn resolve_layout_snapshot(
    previous: Option<&InstalledDefinitionSet>,
    supplied: Option<&str>,
) -> Result<(Option<String>, u64), CellError> {
    if let Some(layout) = supplied {
        let value = norn_ir::RuntimeValue::from_json_text(layout).map_err(|error| {
            CellError::DefinitionReceiptInvalid(format!("layout sidecar is invalid: {error}"))
        })?;
        let canonical = value.canonical_json().map_err(|error| {
            CellError::DefinitionReceiptInvalid(format!("layout sidecar is invalid: {error}"))
        })?;
        norn_ir::runtime::decode::<norn_ir::LayoutSidecar>(&value).map_err(|error| {
            CellError::DefinitionReceiptInvalid(format!("layout sidecar is invalid: {error}"))
        })?;
        if canonical.as_slice() != layout.as_bytes() {
            return Err(CellError::DefinitionReceiptInvalid(
                "layout sidecar is not in canonical JSON form".to_owned(),
            ));
        }
    }
    let old_layout = previous.and_then(|installed| installed.layout.as_deref());
    let old_revision = previous.map_or(0, |installed| installed.layout_revision);
    let layout = supplied
        .map(str::to_owned)
        .or_else(|| previous.and_then(|installed| installed.layout.clone()));
    let changed = supplied.is_some_and(|layout| Some(layout) != old_layout);
    let layout_revision = if changed {
        old_revision
            .checked_add(1)
            .ok_or(CellError::OutOfRange("layout revision"))?
    } else {
        old_revision
    };
    Ok((layout, layout_revision))
}

#[cfg(feature = "native")]
impl CellStore<NativeEngine> {
    /// Open (or create) the store file at `path` for `model`.
    ///
    /// Creates the system tables and the model's tables if absent, checks
    /// that an existing file has this store format and was created for the
    /// same model (DDL hash), and verifies its ledger and receipts before
    /// returning a writable store.
    ///
    /// # Errors
    ///
    /// [`CellError::SchemaMismatch`] for a file of another format or model;
    /// [`CellError::LedgerCorrupt`] for a ledger that does not verify; SQLite
    /// errors otherwise.
    pub fn open(path: &Path, model: Model, options: StoreOptions) -> Result<Self, CellError> {
        Self::from_engine(NativeEngine::open(path, options)?, model)
    }

    /// An in-memory store for `model` (tests and simulation).
    ///
    /// # Errors
    ///
    /// SQL engine errors.
    pub fn open_in_memory(model: Model) -> Result<Self, CellError> {
        Self::from_engine(NativeEngine::open_in_memory()?, model)
    }
}

// Check before DDL, definition decoding, or host model selection touches old data.
// ENGINE-UPGRADE-1: a cell newer than this engine, or one it cannot order,
// refuses here, before the format check names it a pre-alpha store.
fn validate_store_format<E: SqlEngine>(engine: &E) -> Result<(), CellError> {
    crate::engine_release::admission(engine)?;
    let exists = engine
        .query_optional(
            "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1",
            params![META],
            |row| row.get::<i64>(0),
        )?
        .is_some();
    if exists
        && let Some(found) = engine.query_optional(
            &format!("SELECT value FROM \"{META}\" WHERE key = ?1"),
            params!["format"],
            |row| row.get::<String>(0),
        )?
        && found != STORE_FORMAT
    {
        return Err(CellError::StoreFormat {
            found,
            expected: STORE_FORMAT.to_owned(),
        });
    }
    Ok(())
}

impl<E: SqlEngine> CellStore<E> {
    /// Whether the tenant engine has no application schema or persisted state.
    ///
    /// # Errors
    /// SQL failures; existing metadata, ledger or history returns false.
    pub fn engine_is_fresh(engine: &E) -> Result<bool, CellError> {
        let platform = engine.platform_table_globs();
        // An index is judged by the table it belongs to.
        let filter = " AND (CASE WHEN type = 'index' THEN tbl_name ELSE name END) NOT GLOB ?"
            .repeat(platform.len());
        let sql = format!(
            "SELECT name FROM sqlite_master WHERE name NOT GLOB 'sqlite_*'{filter} LIMIT 1"
        );
        let globs: Vec<SqlValue> = platform.iter().map(|glob| SqlValue::from(*glob)).collect();
        engine.query(&sql, &globs).map(|schema| schema.is_empty())
    }

    /// Initialize this store over an already-open engine.
    ///
    /// The engine supplies transaction and parameter/result handling; the
    /// store owns the schema, value encoding, and ledger contracts.
    ///
    /// # Errors
    ///
    /// [`CellError::StoreFormat`] or [`CellError::SchemaMismatch`] when the
    /// engine already contains a store for another format or model;
    /// [`CellError::EngineDowngrade`], [`CellError::EngineUnknownVersion`] or
    /// [`CellError::EngineUpgradeUnsupported`] when its storage version is one
    /// this engine cannot serve ([`crate::engine_release`]);
    /// [`CellError::LedgerCorrupt`] when its ledger does not verify; engine
    /// errors otherwise.
    /// Fresh stores use SQLite's `lower`, `hex`, and `randomblob` functions.
    /// Hosts excluding these functions must use [`Self::from_engine_with_identity_source`]
    /// or [`Self::from_engine_bound`]. Reopening never invokes the identity source.
    pub fn from_engine(conn: E, model: Model) -> Result<Self, CellError> {
        Self::from_engine_with_identity_source(conn, model, crate::cell_identity::generate)
    }

    /// Staging only: callers verify the complete retained prefix before replay.
    /// CELL-ID-1: the staged engine is created under the retained `cell_id`.
    pub(crate) fn from_retained_engine(
        conn: E,
        model: Model,
        cell_id: &norn_ir::cell_id::CellId,
    ) -> Result<Self, CellError> {
        if !Self::engine_is_fresh(&conn)? {
            return Err(CellError::HistoricalValueUnproven(
                "retained replay requires an empty engine".to_owned(),
            ));
        }
        conn.transaction(|| Self::init_schema(&conn, &model, &mut |_| Ok(cell_id.clone())))?;
        conn.admitted()?;
        Ok(Self::unverified(conn, model))
    }

    /// ID-UNIQUE-1: no reconstructed writable cell escapes without current admission.
    pub(crate) fn admit_reconstructed_model(&mut self) -> Result<(), CellError> {
        let model = Model::from_snapshot(&self.model.definitions_snapshot())?;
        crate::identity::validate(&StoreReader::new(&self.conn, &model))?;
        self.model = model;
        Ok(())
    }

    /// Atomically initialize, bind and install a tenant's first admitted set.
    /// An identical request reopens the initial revision without writing.
    ///
    /// A fresh engine's logical identity comes from SQLite's `lower`, `hex`,
    /// and `randomblob` functions. Hosts excluding these functions must use
    /// [`Self::provision_definitions_with_identity_source`].
    ///
    /// # Errors
    /// Store failures roll back all schema and data. A changed request, scope,
    /// or invalid retained history refuses. Identical retries reopen the current model.
    pub fn provision_definitions(
        conn: E,
        model: Model,
        input: &InstalledDefinitionInput,
        scope: &str,
    ) -> Result<Self, CellError> {
        Self::provision_definitions_with_identity_source(
            conn,
            model,
            input,
            scope,
            crate::cell_identity::generate,
        )
    }

    /// [`Self::provision_definitions`] with an injectable identity source.
    /// CELL-ID-1: `source` is called only when the engine is fresh, inside the
    /// provisioning transaction; a retry reopens the bound identity without
    /// calling it. Callers that expect one identity check it with
    /// [`Self::require_cell_id`].
    ///
    /// # Errors
    /// As [`Self::provision_definitions`], plus an identity source failure,
    /// which rolls the provisioning back.
    pub fn provision_definitions_with_identity_source(
        conn: E,
        model: Model,
        input: &InstalledDefinitionInput,
        scope: &str,
        source: impl FnMut(&E) -> Result<norn_ir::cell_id::CellId, CellError>,
    ) -> Result<Self, CellError> {
        Self::provision_inner(conn, model, input, scope, source, &[])
    }

    /// [`Self::provision_definitions`], with every `riding` retained revision
    /// (a pack's approvals) appended in the provisioning transaction: the
    /// first set is never live without them (#1469 S2).
    ///
    /// # Errors
    /// As [`Self::provision_definitions`], plus a riding revision that is not
    /// the first of its id; any of them provisions nothing.
    pub fn provision_definitions_riding(
        conn: E,
        model: Model,
        input: &InstalledDefinitionInput,
        scope: &str,
        riding: &[crate::retained::RetainedDefinitionChange],
    ) -> Result<Self, CellError> {
        Self::provision_inner(
            conn,
            model,
            input,
            scope,
            crate::cell_identity::generate,
            riding,
        )
    }

    fn provision_inner(
        conn: E,
        model: Model,
        input: &InstalledDefinitionInput,
        scope: &str,
        mut source: impl FnMut(&E) -> Result<norn_ir::cell_id::CellId, CellError>,
        riding: &[crate::retained::RetainedDefinitionChange],
    ) -> Result<Self, CellError> {
        let identity = hash_json(&(scope, model.model_hash(), model.ddl_hash(), input))?;
        let mut store = Self::unverified(conn, model);
        // ENGINE-UPGRADE-1: nothing of a cell this engine cannot serve is
        // read. The provisioning transaction checks again before it writes.
        validate_store_format(&store.conn)?;
        // FORK-PIN-1: a fork reopened through provisioning stays a fork.
        if !Self::engine_is_fresh(&store.conn)? {
            store.fork = crate::fork::load_pin(&store.conn)?;
        }
        if let Some(active) = Self::read_active_definitions(&store.conn)? {
            let installation = store
                .local_export_record(active.commit_seq)?
                .and_then(|record| record.definition_install)
                .ok_or_else(|| CellError::Engine("missing active definition model".to_owned()))?;
            store.model = Model::from_snapshot(&installation.model)?;
            store
                .transparency
                .replace(crate::transparency::load(&store.conn)?);
        }
        let batch = CommitBatch {
            world: MAIN_WORLD.to_owned(),
            scope: scope.to_owned(),
            logical_time: input.installed_at,
            ..CommitBatch::default()
        };
        let installation = DefinitionInstallContext {
            candidate_model: &store.model,
            input,
            expected_version: Some(0),
            retained: None,
            riding,
            committed: None,
            deferred_law_check: false,
        };
        let fresh_identity = RefCell::new(|| source(&store.conn));
        store
            .commit_guarded_inner(
                &batch,
                Some(installation),
                None,
                CommitOrigin::Provisioning(&identity, &fresh_identity),
                |_reader| Ok::<_, CellError>(((), None)),
                &mut |_point| Ok(()),
            )
            .map_err(|error| match error {
                GuardedError::Guard(error) | GuardedError::Store(error) => error,
            })?;
        store.conn.admitted()?;
        Ok(store)
    }

    /// The value a file is bound to under `key` ([`Self::bind`]), read
    /// without opening the store under a model: a host checks which tenant a
    /// file belongs to before trusting its layout. `None` when unbound.
    ///
    /// # Errors
    /// Store-format or engine failures.
    pub fn read_binding(engine: &E, key: &str) -> Result<Option<String>, CellError> {
        validate_store_format(engine)?;
        engine.query_optional(
            &format!("SELECT \"value\" FROM \"{META}\" WHERE \"key\" = ?1"),
            params![format!("binding:{key}")],
            |row| row.get::<String>(0),
        )
    }

    /// Read the installed active set before constructing the model used to
    /// open this cell. A missing system table means this is a fresh or
    /// pre-install file and the host may use its seed.
    ///
    /// # Errors
    ///
    /// SQL, decoding, or a corrupt/dangling definitions pointer.
    pub fn read_active_definitions(
        engine: &E,
    ) -> Result<Option<InstalledDefinitionSet>, CellError> {
        validate_store_format(engine)?;
        let has_versions = engine
            .query_optional(
                "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1",
                params![DEFINITION_VERSION],
                |row| row.get::<i64>(0),
            )?
            .is_some();
        let has_active = engine
            .query_optional(
                "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1",
                params![DEFINITION_ACTIVE],
                |row| row.get::<i64>(0),
            )?
            .is_some();
        match (has_versions, has_active) {
            (false, false) => Ok(None),
            (true, true) => {
                if let Some(version) = validate_active_definition_pointer(engine)? {
                    definition_by_version(engine, version)?.map_or_else(
                        || {
                            Err(CellError::LedgerCorrupt {
                                seq: version,
                                reason: "active definitions pointer has no retained version"
                                    .to_owned(),
                            })
                        },
                        |installed| Ok(Some(installed)),
                    )
                } else {
                    let has_history = engine
                        .query_optional(
                            &format!("SELECT 1 FROM \"{DEFINITION_VERSION}\" LIMIT 1"),
                            params![],
                            |row| row.get::<i64>(0),
                        )?
                        .is_some();
                    if has_history {
                        Err(CellError::LedgerCorrupt {
                            seq: 0,
                            reason: "retained definitions have no active pointer".to_owned(),
                        })
                    } else {
                        Ok(None)
                    }
                }
            }
            _ => Err(CellError::LedgerCorrupt {
                seq: 0,
                reason: "definitions system tables are incomplete".to_owned(),
            }),
        }
    }

    fn unverified(conn: E, model: Model) -> Self {
        Self {
            conn,
            transparency: RefCell::new(crate::transparency::ReceiptLog::new()),
            instance_identity: Arc::new(()),
            model,
            candidate_validator: Cell::new(None),
            commit_precondition: RefCell::default(),
            #[cfg(feature = "native")]
            export_notify: Arc::new(Notify::new()),
            verified: RefCell::new(LedgerHead::genesis()),
            source_disputes: RefCell::default(),
            mapping_plans: RefCell::default(),
            verified_receipts: RefCell::default(),
            quantity_boundary: Cell::new(None),
            fork: None,
            fork_state: Cell::new(None),
            law_checked: Cell::new(0),
            scrub: RefCell::default(),
        }
    }

    /// FORK-PIN-1: a fork over `engine`, whose contents equal this store's
    /// at its verified head plus `pin`. Verification state is inherited:
    /// the [`crate::fork::ForkEngine`] contract guarantees equal contents.
    pub(crate) fn forked(&self, engine: E, pin: crate::fork::ForkPin) -> Self {
        let mut store = Self::unverified(engine, self.model.clone());
        store.verified.replace(self.verified.borrow().clone());
        store.quantity_boundary.set(self.quantity_boundary.get());
        store
            .candidate_validator
            .set(self.candidate_validator.get());
        store
            .transparency
            .replace(self.transparency.borrow().clone());
        // A fork serves what its base serves: the same reads wait, and it
        // records no checkpoint of its own.
        store.scrub.replace(self.scrub.borrow().for_fork());
        store.fork = Some(pin);
        store.fork_state.set(Some(crate::fork::ForkState::Open));
        store
    }

    fn backfill_verified_claim_endpoints(conn: &E, model: &Model) -> Result<(), CellError> {
        const BATCH_LIMIT: usize = 16;
        let table = crate::system::CLAIM_ENDPOINT;
        let plans = RefCell::default();
        let _pinned = crate::mapping_bundle::PinnedPlans::open(&plans);
        plans.borrow_mut().enable_one_pass_backfill();
        let reader = StoreReader::new(conn, model).with_mapping_plans(&plans);
        let mut after: Option<String> = None;
        loop {
            let (cmp, bound) = match after.as_deref() {
                None => (">=", "mapping-bundle:"),
                Some(prev) => (">", prev),
            };
            let missing = conn.query(
                &format!(
                    "SELECT i.\"observation_id\", i.\"observed\" FROM \"{INBOX}\" i \
                     WHERE i.\"observation_id\" {cmp} ?1 \
                     AND i.\"observation_id\" < 'mapping-bundle;' \
                     AND i.\"consumed_commit_seq\" IS NOT NULL \
                     AND NOT EXISTS ( \
                         SELECT 1 FROM \"{table}\" e \
                         WHERE e.\"side\" = 'bundle' \
                           AND e.\"key\" = i.\"observation_id\" \
                           AND e.\"observation_id\" = i.\"observation_id\" \
                     ) \
                     ORDER BY i.\"observation_id\" \
                     LIMIT {BATCH_LIMIT}"
                ),
                params![bound],
            )?;
            if missing.is_empty() {
                break;
            }
            for values in missing {
                let row = crate::engine::SqlRow(values);
                let observation_id: String = row.get(0)?;
                let encoded: String = row.get(1)?;
                let observed: norn_kernel::Observed<norn_ir::RuntimeValue> =
                    serde_json::from_str(&encoded)
                        .map_err(|_err| CellError::MappingBundleMismatch)?;
                let bundle: crate::mapping_bundle::MappingBundle =
                    norn_ir::runtime::decode(&observed.input)
                        .map_err(|_err| CellError::MappingBundleMismatch)?;
                if observed.id.0 != observation_id
                    || observation_id != format!("mapping-bundle:{}", bundle.digest)
                {
                    return Err(CellError::MappingBundleMismatch);
                }
                reader.recheck_mapping_bundle(&bundle)?;
                plans.borrow_mut().trim_backfill_plans();
                let keys = crate::mapping_identity::keys(&bundle.raw, &bundle.input)?;
                if keys.iter().any(|k| norn_ir::canonical::nfc(k) != *k) {
                    return Err(CellError::MappingBundleMismatch);
                }
                conn.execute(
                    &crate::system::claim_endpoints_of("i.\"observation_id\" = ?1"),
                    params![&observation_id],
                )?;
                after = Some(observation_id);
            }
        }
        Ok(())
    }

    fn init_schema(
        conn: &E,
        model: &Model,
        source: &mut impl FnMut(&E) -> Result<norn_ir::cell_id::CellId, CellError>,
    ) -> Result<(), CellError> {
        validate_store_format(conn)?;
        // Ordered migrations see the layout they were written for: before
        // this engine's schema statements, inside the open transaction.
        crate::engine_release::upgrade(conn)?;
        crate::system::init_core_tables(conn)?;
        crate::system::intern_marking_subjects(conn)?;
        export_journal::init(conn)?;
        crate::retained::init(conn)?;
        crate::compute::materialize::init(conn)?;
        crate::payload_storage::init(conn)?;
        // Claim endpoints and durable event/subject bindings of bundles consumed
        // before the bindings existed; a no-op once indexed. Recheck retained bundle
        // identity and derivation before creating any legacy binding.
        Self::backfill_verified_claim_endpoints(conn, model)?;
        // Before the model's indexes name `p:` columns of an older file.
        crate::migration::upgrade_raw_property_columns(conn, model)?;
        for statement in model.schema().statements() {
            conn.execute_batch(statement)?;
        }
        let meta = |key: &str| {
            conn.query_optional(
                &format!("SELECT \"value\" FROM \"{META}\" WHERE \"key\" = ?1"),
                params![key],
                |row| row.get::<String>(0),
            )
        };
        match (meta("format")?, meta("ddl_hash")?) {
            (None, None) => {
                let insert = format!("INSERT INTO \"{META}\" (\"key\", \"value\") VALUES (?1, ?2)");
                let cell_id = source(conn)?;
                conn.execute(&insert, params!["binding:cell_id", cell_id.as_str()])?;
                conn.execute(
                    &insert,
                    params!["binding:cell_identity_format", crate::cell_identity::FORMAT],
                )?;
                conn.execute(&insert, params!["format", STORE_FORMAT])?;
                conn.execute(&insert, params!["ddl_hash", model.ddl_hash()])?;
                crate::engine_release::stamp_fresh(conn)?;
            }
            (Some(format), Some(found)) if format == STORE_FORMAT && found == model.ddl_hash() => {}
            // Older formats lack exact encoding or durable marking coverage.
            // Refuse atomically rather than serve partially classified facts.
            (Some(format), _) if format != STORE_FORMAT => {
                return Err(CellError::StoreFormat {
                    found: format,
                    expected: STORE_FORMAT.to_owned(),
                });
            }
            (format, found) => {
                return Err(CellError::SchemaMismatch {
                    expected: format!("{STORE_FORMAT} {}", model.ddl_hash()),
                    found: format!(
                        "{} {}",
                        format.unwrap_or_default(),
                        found.unwrap_or_default()
                    ),
                });
            }
        }
        if let Some(active) = Self::read_active_definitions(conn)? {
            crate::definition_scope::check_active_model(model, &active)?;
        }
        Ok(())
    }

    /// Open with an injectable identity source, called only for a fresh store.
    /// CELL-ID-1: existing identities and legacy unqualified histories are retained.
    ///
    /// # Errors
    /// Store admission or identity source failure.
    pub fn from_engine_with_identity_source(
        conn: E,
        model: Model,
        mut source: impl FnMut(&E) -> Result<norn_ir::cell_id::CellId, CellError>,
    ) -> Result<Self, CellError> {
        Self::open_admitted(conn, model, &mut source, None)
    }

    /// Open, and commit the schema step and any storage upgrade only once
    /// every check that can refuse the file has passed: the format and
    /// storage version, the ledger, receipts and definition history, the
    /// fork pin and, when `expected` is given, the cell identity. A refused
    /// open rolls everything back (ENGINE-UPGRADE-1, #1494).
    pub(crate) fn open_admitted(
        conn: E,
        model: Model,
        source: &mut impl FnMut(&E) -> Result<norn_ir::cell_id::CellId, CellError>,
        expected: Option<&norn_ir::cell_id::CellId>,
    ) -> Result<Self, CellError> {
        model.validate_identity_profile()?;
        // Refuse a cell this engine cannot serve before taking its write lock;
        // the transaction checks again before its first statement.
        validate_store_format(&conn)?;
        let mut store = Self::unverified(conn, model);
        // An existing file is admitted only if its ledger and receipts verify.
        // Chain, receipts and all quantity caches share one open snapshot.
        // Successful verification is retained by this store's head/boundary
        // caches; ordinary admission does not repeat the startup fold.
        // One proof cache for this read-only pass (#1423): receipts and the
        // retained writer models are proven once per pass, not once per event.
        let pass = RefCell::default();
        let upgrading = matches!(
            crate::engine_release::admission(&store.conn)?,
            crate::engine_release::Admission::Upgrade { .. }
        );
        let (verified, fork) = store.conn.transaction(|| {
            Self::init_schema(&store.conn, &store.model, source)?;
            if let Some(expected) = expected {
                store.require_cell_id(expected)?;
            }
            let verified = store.verify_history(&pass)?;
            if let Some(active) = Self::read_active_definitions(&store.conn)? {
                crate::definition_scope::verify_active(&store.conn, &store.model, &active)?;
            }
            let fork = crate::fork::load_pin(&store.conn)?;
            refuse_pin_past(fork.as_ref(), verified.head.commits)?;
            // An upgrading open verified from genesis, so record its checkpoint inside this tx.
            store.finish_open_scrub(upgrading, &verified)?;
            Ok::<_, CellError>((verified, fork))
        })?;
        store.verified.replace(verified.head);
        store.quantity_boundary.set(verified.boundary);
        store.transparency.replace(verified.transparency);
        store
            .fork_state
            .set(fork.as_ref().map(|_| crate::fork::ForkState::Open));
        store.fork = fork;
        // Only an accepted file takes the requested journal mode (#1504).
        store.conn.admitted()?;
        Ok(store)
    }
}

/// FORK-PIN-1: a fork's base is never past its store's head.
fn refuse_pin_past(
    fork: Option<&crate::fork::ForkPin>,
    head_commits: u64,
) -> Result<(), CellError> {
    if fork.is_some_and(|pin| pin.base.commits > head_commits) {
        return Err(CellError::Encoding(
            "fork pin: the base is past the store's head".to_owned(),
        ));
    }
    Ok(())
}

impl<E: SqlEngine> CellStore<E> {
    pub(crate) fn quantity_boundary_cached(&self) -> Option<crate::quantity::FormatBoundary> {
        self.quantity_boundary.get()
    }

    /// The typed install proof of retained definition version
    /// `versions[index]`, installed by `receipt`: its export record, admission
    /// receipt, readmission against the version before it, ledger event,
    /// retained model and governing laws all agree with the retained row.
    /// Run for every install after an open checkpoint and, on every open,
    /// for the version active at the checkpoint (S6, #1551 round 2): live
    /// catalog reads consume its retained set.
    #[allow(
        clippy::too_many_lines,
        reason = "startup validates every retained install before serving the cell"
    )]
    pub(crate) fn verify_definition_install(
        versions: &[InstalledDefinitionSet],
        version_index: usize,
        receipt: &Receipt,
        record: &crate::export::ExportRecord,
        entries: &[crate::read::LedgerEntry],
    ) -> Result<(), CellError> {
        let version = versions
            .get(version_index)
            .ok_or(CellError::OutOfRange("definition history index"))?;
        let installation =
            record
                .definition_install
                .as_ref()
                .ok_or_else(|| CellError::LedgerCorrupt {
                    seq: version.commit_seq,
                    reason: "installed definitions have no typed export record".to_owned(),
                })?;
        if let Some(receipt_text) = &version.admission_receipt {
            verify_admission_receipt(receipt_text, &version.receipt_sha256)?;
        }
        if let Some(readmission) = &installation.readmission {
            let previous = version_index
                .checked_sub(1)
                .and_then(|index| versions.get(index))
                .ok_or_else(|| CellError::LedgerCorrupt {
                    seq: version.commit_seq,
                    reason: "definition readmission has no prior version".to_owned(),
                })?;
            if readmission.previous_receipt_sha256 != previous.receipt_sha256
                || !readmission_canonical_set_matches(
                    &previous.canonical_set,
                    &version.canonical_set,
                    previous.layout.as_deref(),
                    version.layout.as_deref(),
                    previous.layout_revision,
                    readmission.layout_migration,
                )?
                || previous.registry != version.registry
                || previous.model_hash != version.model_hash
                || previous.ddl_hash != version.ddl_hash
                || version.admission_receipt.is_none()
            {
                return Err(CellError::LedgerCorrupt {
                    seq: version.commit_seq,
                    reason:
                        "definition readmission changed its definitions or lost receipt evidence"
                            .to_owned(),
                });
            }
            validate_readmission_transition(previous, version, readmission)?;
        }
        let event = definition_event(
            version.version,
            (version.version > 1).then_some(version.version.saturating_sub(1)),
            &version.receipt_sha256,
            &version.registry,
            &installation.diff,
            installation.readmission.as_ref(),
        )?;
        let installed_model = Model::from_retained_snapshot(&installation.model)?;
        installed_model.check_governing_laws(&version.canonical_set)?;
        if installation.installed != *version
            || record.receipt != *receipt
            || installed_model.model_hash() != version.model_hash
            || installed_model.ddl_hash() != version.ddl_hash
            || record.model_hash != version.model_hash
            || record.ddl_hash != version.ddl_hash
            || receipt.body.event_count != 1
            || record.batch.events.len() != 1
            || record.batch.events.first() != Some(&event)
            || record.entries != entries
        {
            return Err(CellError::LedgerCorrupt {
                seq: version.commit_seq,
                reason: "definition history disagrees with its typed export record".to_owned(),
            });
        }
        Ok(())
    }

    /// Bind the file to `value` under the identity key `key` (for example
    /// the tenant scope it serves): recorded on first use, and checked on
    /// every later open, so a file is never served under another identity.
    /// Logical cell keys only validate an existing versioned binding; they
    /// cannot add an identity or format marker to a legacy file.
    ///
    /// # Errors
    ///
    /// [`CellError::BindingMismatch`] when the file is bound to another value.
    pub fn bind(&mut self, key: &str, value: &str) -> Result<(), CellError> {
        self.check_writable()?;
        if key == crate::cell_identity::FORMAT_KEY {
            if value == crate::cell_identity::FORMAT && self.cell_id()?.is_some() {
                return Ok(());
            }
            return Err(CellError::BindingMismatch {
                key: key.to_owned(),
                expected: crate::cell_identity::FORMAT.to_owned(),
                found: value.to_owned(),
            });
        }
        if key == crate::cell_identity::KEY {
            let id = norn_ir::cell_id::CellId::try_from(value.to_owned())
                .map_err(|reason| CellError::Encoding(reason.to_owned()))?;
            return self.require_cell_id(&id);
        }
        let meta_key = format!("binding:{key}");
        self.write_tx(|| {
            let found: Option<String> = self.conn.query_optional(
                &format!("SELECT \"value\" FROM \"{META}\" WHERE \"key\" = ?1"),
                params![meta_key],
                |row| row.get::<String>(0),
            )?;
            match found {
                Some(found) if found == value => {}
                Some(found) => {
                    return Err(CellError::BindingMismatch {
                        key: key.to_owned(),
                        expected: value.to_owned(),
                        found,
                    });
                }
                None => {
                    self.conn.execute(
                        &format!("INSERT INTO \"{META}\" (\"key\", \"value\") VALUES (?1, ?2)"),
                        params![meta_key, value],
                    )?;
                }
            }
            Ok(())
        })?;
        Ok(())
    }

    /// The object model.
    #[must_use]
    pub const fn model(&self) -> &Model {
        &self.model
    }

    /// Committed-state reads.
    #[must_use]
    pub fn read(&self) -> StoreReader<'_, E> {
        self.served_reader()
    }

    /// [`Self::read`] without the scrub's history gate: for the
    /// verification passes themselves.
    pub(crate) fn verifier(&self) -> StoreReader<'_, E> {
        StoreReader::new(&self.conn, &self.model)
            .with_source_disputes(&self.source_disputes)
            .with_mapping_plans(&self.mapping_plans)
            .with_verified_receipts(&self.verified_receipts)
            .with_quantity_boundary(self.quantity_boundary.get())
    }

    /// Configure a host-owned, read-only check of the candidate transaction.
    /// It runs after all facts and links are applied and before ledger writes.
    pub fn set_candidate_validator(&self, validator: Option<CandidateValidator<E>>) {
        self.candidate_validator.set(validator);
    }

    /// The verified ledger head, verifying only what was committed since the
    /// last verification (#2975): the whole file is verified at open, and
    /// each call extends the remembered head over the new suffix with
    /// [`StoreReader::verify_ledger_from`], so a reader that reports the head
    /// on every page does not re-read the whole ledger.
    ///
    /// When the remembered head no longer anchors the file (for example a
    /// transaction that was observed and then rolled back), the whole ledger
    /// is verified again, so a stale cache can cost time but never pass a
    /// ledger a full verification would refuse.
    ///
    /// # Errors
    ///
    /// [`CellError::LedgerCorrupt`] when the ledger does not verify.
    pub fn verified_head(&self) -> Result<LedgerHead, CellError> {
        self.check_writable()?;
        let checkpoint = self.verified.borrow().clone();
        let (head, boundary) = match self.read().verify_ledger_with_boundary(&checkpoint) {
            Ok(verified) => verified,
            Err(_) => self
                .read()
                .verify_ledger_with_boundary(&LedgerHead::genesis())?,
        };
        self.verified.replace(head.clone());
        self.quantity_boundary.set(boundary);
        Ok(head)
    }

    /// A raw commit with no law check, for this crate's own suites only
    /// (`crate::test_door`); production writes go through
    /// [`Self::commit_guarded_submitted`] or a [`system_write::SystemWrite`].
    ///
    /// # Errors
    /// Any [`CellError`], including the probe's.
    #[cfg(test)]
    pub(crate) fn commit_probed_unchecked(
        &mut self,
        batch: &CommitBatch,
        probe: &mut dyn FnMut(CommitPoint) -> Result<(), CellError>,
    ) -> Result<CommitOutcome, CellError> {
        match self.commit_guarded_unchecked(batch, |_reader| Ok::<(), CellError>(()), probe) {
            Ok(((), outcome)) => Ok(outcome),
            Err(GuardedError::Guard(error) | GuardedError::Store(error)) => Err(error),
        }
    }

    /// Commit `batch` after `guard` admits it in the same transaction; this
    /// crate's own suites only, as [`Self::commit_probed_unchecked`].
    ///
    /// # Errors
    /// [`GuardedError::Guard`] on refusal; otherwise as [`Self::commit_probed_unchecked`].
    #[cfg(test)]
    pub(crate) fn commit_guarded_unchecked<T: Default, X>(
        &mut self,
        batch: &CommitBatch,
        guard: impl FnOnce(&StoreReader<'_, E>) -> Result<T, X>,
        probe: &mut dyn FnMut(CommitPoint) -> Result<(), CellError>,
    ) -> Result<(T, CommitOutcome), GuardedError<X>> {
        self.commit_guarded_inner(
            batch,
            None,
            None,
            CommitOrigin::Current,
            |reader| guard(reader).map(|value| (value, None)),
            probe,
        )
    }

    /// P3: the one business write door. `guard` runs inside the commit
    /// transaction and must return the [`norn_kernel::CommitSeal`] the
    /// kernel's admission check minted there; `settlement` records a parked
    /// command's result in that same transaction, before the guard reads it.
    /// Driver-only input; verified replay uses record-bound input.
    pub(crate) fn commit_guarded_submitted<T: Default, X>(
        &mut self,
        batch: &CommitBatch,
        submitted: Option<&Value>,
        settlement: Option<&ParkedSettlement>,
        guard: impl FnOnce(
            &StoreReader<'_, E>,
        ) -> Result<
            (
                norn_kernel::CommitSeal,
                T,
                Option<crate::link_guard::VerifiedMappingProof>,
            ),
            X,
        >,
        probe: &mut dyn FnMut(CommitPoint) -> Result<(), CellError>,
    ) -> Result<(T, CommitOutcome), GuardedError<X>> {
        let guard = |reader: &StoreReader<'_, E>| {
            guard(reader).map(|(_seal, admitted, proof)| (admitted, proof))
        };
        let origin = CommitOrigin::Host(settlement);
        self.commit_guarded_inner(batch, None, submitted, origin, guard, probe)
    }

    /// The verified-prefix callers compare the full resulting receipt and journal.
    pub(crate) fn commit_retained_batch(
        &mut self,
        record: &crate::export::ExportRecord,
    ) -> Result<CommitOutcome, CellError> {
        match self.commit_guarded_inner(
            &record.batch,
            None,
            record.quantity_input.as_ref(),
            CommitOrigin::Retained(record),
            |_reader| Ok::<_, CellError>(((), None)),
            &mut |_point| Ok(()),
        ) {
            Ok(((), outcome)) => Ok(outcome),
            Err(GuardedError::Guard(error) | GuardedError::Store(error)) => Err(error),
        }
    }

    pub(crate) fn install_retained_definitions(
        &mut self,
        record: &crate::export::ExportRecord,
    ) -> Result<InstalledDefinitionSet, CellError> {
        let install = record.definition_install.as_ref().ok_or_else(|| {
            CellError::HistoricalValueUnproven("missing retained definitions".to_owned())
        })?;
        let input = InstalledDefinitionInput {
            canonical_set: install.installed.canonical_set.clone(),
            registry: install.installed.registry.clone(),
            receipt_sha256: install.installed.receipt_sha256.clone(),
            admission_receipt: install.installed.admission_receipt.clone(),
            readmission: install.readmission.clone(),
            installed_at: install.installed.installed_at,
            diff: install.diff.clone(),
            layout: install.installed.layout.clone(),
        };
        self.install_definitions_inner(
            Model::from_retained_snapshot(&install.model)?,
            &input,
            Some(install.installed.version.saturating_sub(1)),
            &record.batch.scope,
            (install.retained.as_ref(), &install.riding),
            CommitOrigin::Retained(record),
        )
    }

    /// Install an already-admitted projected model and its canonical full
    /// definition set. The route performs checker admission; this method owns
    /// the version CAS, orphan checks, DDL, active pointer, ledger event,
    /// receipt, and export journal entry in one transaction.
    ///
    /// # Errors
    ///
    /// A version conflict, unsafe live-data migration, or store error.
    #[allow(
        clippy::needless_pass_by_value,
        reason = "the owned input is retained by the atomic definition-install transaction"
    )]
    pub fn install_definitions(
        &mut self,
        candidate_model: Model,
        input: InstalledDefinitionInput,
        expected_version: Option<u64>,
        scope: &str,
    ) -> Result<InstalledDefinitionSet, CellError> {
        self.install_definitions_from_origin(
            candidate_model,
            &input,
            expected_version,
            scope,
            None,
            CommitOrigin::Current,
        )
    }

    /// Install one retained definition revision through the governed
    /// definitions install: the commit installs `input`'s kernel set and
    /// receipt with `candidate_model` (the active ones, unchanged, for a
    /// definition that is not a kernel artifact; a flow's admitted set and
    /// projected model otherwise), and appends the revision, a new
    /// definitions version and its ledger event atomically. The revision is
    /// compare-and-set on the id's current revision.
    ///
    /// # Errors
    ///
    /// A definitions-version or retained-revision conflict, or a store error.
    pub fn install_retained_definition(
        &mut self,
        candidate_model: Model,
        input: &InstalledDefinitionInput,
        expected_version: Option<u64>,
        scope: &str,
        change: &crate::retained::RetainedDefinitionChange,
    ) -> Result<InstalledDefinitionSet, CellError> {
        self.install_definitions_from_origin(
            candidate_model,
            input,
            expected_version,
            scope,
            Some(change),
            CommitOrigin::Current,
        )
    }

    /// Install `input`'s kernel set with `candidate_model`, and append every
    /// `riding` retained revision, in one transaction: the set and its
    /// retained revisions (a pack's approvals) are published together or not
    /// at all. Each revision is compare-and-set on its id's current revision.
    ///
    /// # Errors
    ///
    /// A definitions-version or retained-revision conflict, unsafe live-data
    /// migration, or a store error; any of them installs nothing.
    pub fn install_definitions_riding(
        &mut self,
        candidate_model: Model,
        input: &InstalledDefinitionInput,
        expected_version: Option<u64>,
        scope: &str,
        riding: &[crate::retained::RetainedDefinitionChange],
    ) -> Result<InstalledDefinitionSet, CellError> {
        self.install_definitions_inner(
            candidate_model,
            input,
            expected_version,
            scope,
            (None, riding),
            CommitOrigin::Current,
        )
    }

    fn install_definitions_from_origin(
        &mut self,
        candidate_model: Model,
        input: &InstalledDefinitionInput,
        expected_version: Option<u64>,
        scope: &str,
        retained: Option<&crate::retained::RetainedDefinitionChange>,
        origin: CommitOrigin<'_>,
    ) -> Result<InstalledDefinitionSet, CellError> {
        self.install_definitions_inner(
            candidate_model,
            input,
            expected_version,
            scope,
            (retained, &[]),
            origin,
        )
    }

    fn install_definitions_inner(
        &mut self,
        candidate_model: Model,
        input: &InstalledDefinitionInput,
        expected_version: Option<u64>,
        scope: &str,
        (retained, riding): (
            Option<&crate::retained::RetainedDefinitionChange>,
            &[crate::retained::RetainedDefinitionChange],
        ),
        origin: CommitOrigin<'_>,
    ) -> Result<InstalledDefinitionSet, CellError> {
        let batch = if let CommitOrigin::Retained(record) = origin {
            record.batch.clone()
        } else {
            CommitBatch {
                world: MAIN_WORLD.to_owned(),
                scope: scope.to_owned(),
                logical_time: input.installed_at,
                ..CommitBatch::default()
            }
        };
        let committed = RefCell::new(None);
        let install = DefinitionInstallContext {
            candidate_model: &candidate_model,
            input,
            expected_version,
            retained,
            riding,
            committed: Some(&committed),
            deferred_law_check: matches!(origin, CommitOrigin::Retained(r) if r.receipt.body.is_incomplete_atomic_frontier()),
        };
        let result = self.commit_guarded_inner(
            &batch,
            Some(install),
            None,
            origin,
            |_reader| Ok::<_, CellError>(((), None)),
            &mut |_point| Ok(()),
        );
        match result {
            Ok(((), CommitOutcome::Committed(receipt))) => {
                self.model = candidate_model;
                // #1469 S1: the revision the transaction wrote, never a
                // readback that could fail after the commit and report a
                // committed install as refused.
                committed
                    .into_inner()
                    .ok_or_else(|| CellError::LedgerCorrupt {
                        seq: receipt.body.definitions_version,
                        reason: "committed definitions version has no retained set".to_owned(),
                    })
            }
            Ok(((), CommitOutcome::Replayed(_))) => Err(CellError::Engine(
                "definition installation unexpectedly replayed".to_owned(),
            )),
            Err(GuardedError::Guard(error) | GuardedError::Store(error)) => Err(error),
        }
    }

    pub(crate) fn check_definitions_inner(
        &self,
        candidate_model: &Model,
        input: &InstalledDefinitionInput,
        expected_version: Option<u64>,
        scope: Option<&str>,
    ) -> Result<InstalledDefinitionSet, CellError> {
        self.read().check_live()?;
        let install = DefinitionInstallContext {
            candidate_model,
            input,
            expected_version,
            retained: None,
            riding: &[],
            committed: None,
            deferred_law_check: false,
        };
        let actual_version = active_definition_version(&self.conn)?;
        let preflight = preflight_definition_install(
            &self.conn,
            &self.model,
            &install,
            actual_version,
            None,
            scope,
        )?;
        self.law_checked.set(preflight.migration.law_checked);
        Ok(preflight.installed)
    }

    /// HOST-INSTALL-LIVE-1: how many live objects the last definitions check
    /// or install on this store evaluated under the candidate's governing
    /// laws (every install checks them; a violation refuses it).
    #[must_use]
    pub fn live_law_checked(&self) -> u64 {
        self.law_checked.get()
    }

    #[allow(
        clippy::too_many_lines,
        reason = "the shared atomic commit transaction keeps receipt, ledger and install writes together"
    )]
    fn commit_guarded_inner<T: Default, X>(
        &self,
        batch: &CommitBatch,
        installation: Option<DefinitionInstallContext<'_>>,
        submitted: Option<&Value>,
        origin: CommitOrigin<'_>,
        guard: impl FnOnce(
            &StoreReader<'_, E>,
        ) -> Result<(T, Option<crate::link_guard::VerifiedMappingProof>), X>,
        probe: &mut dyn FnMut(CommitPoint) -> Result<(), CellError>,
    ) -> Result<(T, CommitOutcome), GuardedError<X>> {
        // A fenced cell commits nothing (#1551 round 4).
        self.persist_pending_fence();
        self.scrub.borrow().refuse_fenced()?;
        self.refuse_fork_write()?;
        if batch.effects.iter().any(|effect| {
            matches!(
                effect,
                EffectRow::ClaimPerform { .. }
                    | EffectRow::ReconcileOutbox { .. }
                    | EffectRow::RecordCompensation { .. }
                    | EffectRow::RecordLateOutcome { .. }
            )
        }) {
            self.refuse_perform_in_fork()?;
        }
        let admitted_boundary = Cell::new(self.quantity_boundary.get());
        let result = self.conn.transaction(|| -> Result<_, GuardedError<X>> {
            probe(CommitPoint::Begun)?;
            if let CommitOrigin::Provisioning(identity, fresh_identity) = origin {
                if Self::engine_is_fresh(&self.conn)? {
                    Self::init_schema(&self.conn, &self.model, &mut |_| {
                        let mut source = fresh_identity.try_borrow_mut().map_err(|error| {
                            CellError::Engine(format!("cell identity source re-entered: {error}"))
                        })?;
                        (*source)()
                    })?;
                    for (key, value) in [("binding:scope", batch.scope.as_str()), ("binding:provision", identity)] {
                        self.conn.execute(
                            &format!("INSERT INTO \"{META}\" (\"key\", \"value\") VALUES (?1, ?2)"),
                            params![key, value],
                        )?;
                    }
                } else {
                    // ENGINE-UPGRADE-1: another opener may have changed the
                    // cell since the reads before this transaction; admit it
                    // and bring it to this engine's storage version before
                    // any statement below touches it.
                    validate_store_format(&self.conn)?;
                    let upgrading = matches!(
                        crate::engine_release::admission(&self.conn)?,
                        crate::engine_release::Admission::Upgrade { .. }
                    );
                    crate::engine_release::upgrade(&self.conn)?;
                    // A file provisioned before a system table existed gains it here,
                    // so the next run start or write finds it (idempotent DDL).
                    crate::system::init_core_tables(&self.conn)?;
                    crate::retained::init(&self.conn)?;
                    crate::compute::materialize::init(&self.conn)?;
                    let binding = |key: &str| self.conn.query_optional(
                        &format!("SELECT \"value\" FROM \"{META}\" WHERE \"key\" = ?1"),
                        params![key], |row| row.get::<String>(0),
                    );
                    let active = Self::read_active_definitions(&self.conn)?.filter(|set| {
                        set.model_hash == self.model.model_hash() && set.ddl_hash == self.model.ddl_hash()
                    });
                    let (Some(active), true) = (active, binding("binding:provision")?.as_deref() == Some(identity)
                        && binding("binding:scope")?.as_deref() == Some(batch.scope.as_str()))
                    else {
                        return Err(CellError::IdempotencyConflict("tenant provisioning".to_owned()).into());
                    };
                    let pass = RefCell::default();
                    let verified = self.verify_history(&pass)?;
                    crate::definition_scope::verify_active(&self.conn, &self.model, &active)?;
                    refuse_pin_past(self.fork.as_ref(), verified.head.commits)?;
                    self.finish_open_scrub(upgrading, &verified)?;
                    self.transparency.replace(verified.transparency);
                    self.verified.replace(verified.head);
                    admitted_boundary.set(verified.boundary);
                    let receipt = self.verifier().receipt_at(1)?.ok_or_else(|| CellError::Engine("missing provisioning receipt".to_owned()))?;
                    return Ok((T::default(), CommitOutcome::Replayed(receipt)));
                }
            }
            // S12: sibling handles fail closed on a durable fence.
            crate::open_checkpoint::check_fence(&self.conn)?;
            // FORK-LIFE-1: closed or promoting forks accept no commits.
            self.refuse_fork_write()?;
            let retained = match origin {
                CommitOrigin::Retained(record) => Some(record),
                CommitOrigin::Host(_) | CommitOrigin::Current | CommitOrigin::Provisioning(..) => None,
            };
            let actual_version = active_definition_version(&self.conn)?;
            if let Some(pre) = self.commit_precondition.borrow().as_ref() {
                if actual_version != pre.expected_definitions_version {
                    return Err(CellError::ForkMergeRefused {
                        reason: Box::new(
                            crate::fork_merge::ForkMergeRefusalReason::ReplayRejected {
                                action_id: String::new(),
                                idempotency_key: String::new(),
                                code: "core.world.definition_mismatch".to_owned(),
                                detail: format!(
                                    "active definitions version moved from {:?} to {:?} before commit",
                                    pre.expected_definitions_version, actual_version
                                ),
                            },
                        ),
                    }
                    .into());
                }
                let tx_head = crate::fork::copied_head(&self.conn, &self.model)?;
                if tx_head != (pre.expected_head.commits, pre.expected_head.hash.clone()) {
                    return Err(CellError::ForkMergeRefused {
                        reason: Box::new(
                            crate::fork_merge::ForkMergeRefusalReason::ReplayRejected {
                                action_id: String::new(),
                                idempotency_key: String::new(),
                                code: "core.world.main_moved".to_owned(),
                                detail: format!(
                                    "main head moved from commit {} to {} before commit",
                                    pre.expected_head.commits, tx_head.0
                                ),
                            },
                        ),
                    }
                    .into());
                }
            }
            let (version, install_record, synthetic_batch) =
                if let Some(install) = &installation {
                    let preflight = preflight_definition_install(
                        &self.conn,
                        &self.model,
                        install,
                        actual_version,
                        retained,
                        Some(batch.scope.as_str()),
                    )?;
                    crate::definition_scope::bind_cell_scope(&self.conn, batch.scope.as_str())?;
                    self.law_checked.set(preflight.migration.law_checked);
                    crate::migration::apply_model_migration(
                        &self.conn,
                        &self.model,
                        install.candidate_model,
                        &preflight.migration,
                    )?;
                    apply_marking_definition_changes(
                        &self.conn,
                        &self.model,
                        install.candidate_model,
                    )?;
                    let version = preflight.installed.version;
                    let mut event_batch = batch.clone();
                    if !matches!(origin, CommitOrigin::Retained(_)) {
                        event_batch.events = vec![definition_event(
                            version,
                            actual_version,
                            &install.input.receipt_sha256,
                            &install.input.registry,
                            &install.input.diff,
                            install.input.readmission.as_ref(),
                        )?];
                    }
                    let record = DefinitionInstallRecord {
                        installed: preflight.installed,
                        model: install.candidate_model.definitions_snapshot(),
                        diff: install.input.diff.clone(),
                        readmission: install.input.readmission.clone(),
                        retained: install.retained.cloned(),
                        riding: install.riding.to_vec(),
                    };
                    (version, Some(record), Some(event_batch))
                } else {
                    (actual_version.unwrap_or(0), None, None)
                };
            let effective_batch = synthetic_batch.as_ref().unwrap_or(batch);
            let prior_receipt = effective_batch.idempotency_key.as_ref()
                .map(|key| receipt_by_key(&self.conn, &effective_batch.world, key))
                .transpose()?.flatten();
            // S4 (#1551 round 4): a miss is proof of a first commit only once
            // the scrub has checked every covered receipt's lookup columns
            // against its hashed body; until then a retry may be hidden, so
            // the write is refused as retryable rather than committed twice.
            if prior_receipt.is_none() && effective_batch.idempotency_key.is_some() {
                self.scrub.borrow().refuse_unproven_miss()?;
            }
            let floor = crate::quantity::clock_floor(&self.conn)?;
            // Reconcile host time only after the transaction-local retry lookup.
            let mut reconciled = effective_batch.clone();
            // RECEIPT-CONSUME-1: a host commit consuming a Function result follows the floor.
            if matches!(origin, CommitOrigin::Host(_)) && prior_receipt.is_none() && crate::function_receipt::follows_floor(&self.conn, &reconciled)? {
                reconciled.logical_time = reconciled.logical_time.max(floor);
            }
            if let Some(prior) = &prior_receipt
                && prior.body.quantity.is_some() != reconciled.quantity.is_some()
            {
                return Err(CellError::IdempotencyConflict(reconciled.idempotency_key.unwrap_or_default()).into());
            }
            if let Some(prior) = &prior_receipt && let Some(request) = &reconciled.quantity {
                reconciled.logical_time = prior.body.logical_time;
                for request in request.iter() { crate::quantity::check_request(&self.conn, &reconciled, request)?; }
            }
            let quantity_input = if reconciled.quantity.is_some() {
                Some(match submitted {
                    Some(input) => input.clone(),
                    None => crate::quantity::retry_input(effective_batch)?,
                })
            } else {
                None
            };
            if let Some(input) = &quantity_input {
                let pinned_version = prior_receipt.as_ref()
                    .map_or(version, |prior| prior.body.definitions_version);
                reconciled.quantity_intent = Some(crate::quantity::retry_identity(input, pinned_version)?);
            }
            if let Some(prior) = &prior_receipt && reconciled.quantity.is_some() {
                reconciled.logical_time = prior.body.logical_time;
                if reconciled.quantity_intent != prior.body.quantity_intent || reconciled.quantity != prior.body.quantity {
                    return Err(CellError::IdempotencyConflict(reconciled.idempotency_key.unwrap_or_default()).into());
                }
                let request = reconciled.quantity.as_ref().ok_or(CellError::Quantity(norn_kernel::quantity::QuantityError::Corrupt))?;
                crate::quantity::verify_replay(&self.conn, &reconciled, request)?;
                return Ok((T::default(), CommitOutcome::Replayed(prior.clone())));
            }
            let effective_batch = &reconciled;
            let boundary = crate::quantity::admission_boundary(&self.conn, self.quantity_boundary.get())?;
            let (mut quantity_batch, new_boundary) = crate::quantity::admit_events(
                &self.conn, &self.model, effective_batch, boundary, prior_receipt.as_ref(),
            )?;
            admitted_boundary.set(boundary.or(new_boundary));
            let quality_disputes = RefCell::default();
            let quality_reader = StoreReader::new(&self.conn, &self.model)
                .with_mapping_plans(&self.mapping_plans).with_transaction_source_disputes(&quality_disputes);
            let quality_cutoff = prior_receipt.as_ref().map_or_else(|| quality_reader.next_commit_seq(), |receipt| Ok(receipt.body.commit_seq))?;
            crate::observation_quality::deduplicate(&quality_reader, &mut quantity_batch, quality_cutoff)?;
            let effective_batch = &quantity_batch;
            let request_hash = hash_json(effective_batch)?;
            if let Some(key) = &batch.idempotency_key
                && let Some(receipt) = prior_receipt
            {
                if receipt.body.request_hash == request_hash {
                    if let Some(request) = &effective_batch.quantity {
                        crate::quantity::verify_replay(&self.conn, effective_batch, request)?;
                    }
                    return Ok((T::default(), CommitOutcome::Replayed(receipt)));
                }
                return Err(CellError::IdempotencyConflict(key.clone()).into());
            }
            let transaction_disputes = RefCell::default();
            let commit_model = installation
                .as_ref()
                .map_or(&self.model, |install| install.candidate_model);
            let reader = StoreReader::new(&self.conn, commit_model)
                .with_mapping_plans(&self.mapping_plans).with_transaction_source_disputes(&transaction_disputes);
            if effective_batch.logical_time < reader.clock_floor()? {
                return Err(CellError::Quantity(norn_kernel::quantity::QuantityError::ClockRegression).into());
            }
            if let CommitOrigin::Host(Some(settle)) = origin
                && !self.record_parked_in_tx(&settle.command_id, settle.generation, &settle.outcome)?
            {
                let (command_id, generation) = (settle.command_id.clone(), settle.generation);
                return Err(CellError::NotPending(Consumption::Result { command_id, generation }).into());
            }
            let (admitted, mapping_proof) = {
                // The guard only reads: a plan it proves holds for every
                // bundle it checks (INGEST-DERIVE-ONCE-1).
                let _pinned = crate::mapping_bundle::PinnedPlans::open(&self.mapping_plans);
                guard(&reader).map_err(GuardedError::Guard)?
            };
            let consumed_input = export_journal::consumed_input(&reader, effective_batch.consumes.as_ref())?;
            let commit_seq = reader.next_commit_seq()?;
            if let CommitOrigin::Retained(record) = origin
                && (record.batch != *effective_batch
                    || record.model_hash != commit_model.model_hash()
                    || record.ddl_hash != commit_model.ddl_hash()
                    || record.ddl_sql != commit_model.ddl_sql()
                    || record.receipt.body.commit_seq != commit_seq)
            {
                return Err(CellError::HistoricalValueUnproven("retained replay input differs".to_owned()).into());
            }
            let legacy_outbox = matches!(
                origin,
                CommitOrigin::Retained(record) if record.storage_version.unwrap_or(1) < 11
            );
            let mut writer = Writer::new(&self.conn, commit_model, effective_batch, commit_seq)
                .with_legacy_outbox(legacy_outbox);

            let install_record = if let (Some(install), Some(mut record)) =
                (installation.as_ref(), install_record)
            {
                record.installed.commit_seq = commit_seq;
                // S1 (#1547): the one place the retained definitions are
                // written; the engine refuses every other write to them.
                self.conn.definition_writes(|| {
                    self.conn.execute(
                        &format!(
                            "INSERT INTO \"{DEFINITION_VERSION}\" (\"version\", \"receipt_sha256\", \"canonical_set\", \"model_hash\", \"ddl_hash\", \"installed_at\", \"commit_seq\") VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)"
                        ),
                        params![
                            to_i64(version, "definitions version")?,
                            record.installed.receipt_sha256,
                            record.installed.canonical_set,
                            record.installed.model_hash,
                            record.installed.ddl_hash,
                            to_i64(record.installed.installed_at, "definitions installed_at")?,
                            to_i64(commit_seq, "commit_seq")?,
                        ],
                    )?;
                    let registry_json = serde_json::to_string(&record.installed.registry)
                        .map_err(CellError::Json)?;
                    self.conn.execute(
                        &format!(
                            "INSERT INTO \"{DEFINITION_REGISTRY}\" (\"version\", \"registry\") VALUES (?1, ?2)"
                        ),
                        params![to_i64(version, "definitions version")?, registry_json],
                    )?;
                    if let Some(receipt) = &record.installed.admission_receipt {
                        self.conn.execute(
                            &format!(
                                "INSERT INTO \"{DEFINITION_ADMISSION_RECEIPT}\" (\"version\", \"receipt\") VALUES (?1, ?2)"
                            ),
                            params![to_i64(version, "definitions version")?, receipt],
                        )?;
                    }
                    if let Some(layout) = &record.installed.layout {
                        self.conn.execute(
                            &format!(
                                "INSERT INTO \"{DEFINITION_LAYOUT}\" (\"version\", \"layout_revision\", \"sidecar\") VALUES (?1, ?2, ?3)"
                            ),
                            params![
                                to_i64(version, "definitions version")?,
                                to_i64(record.installed.layout_revision, "layout revision")?,
                                layout,
                            ],
                        )?;
                    }
                    for change in record.retained.iter().chain(&record.riding) {
                        crate::retained::insert(
                            &self.conn,
                            install.candidate_model,
                            &change.definition,
                            version,
                            commit_seq,
                            record.installed.installed_at,
                        )?;
                    }
                    self.conn.execute(
                        &format!("DELETE FROM \"{DEFINITION_ACTIVE}\" WHERE \"id\" = 1"),
                        params![],
                    )?;
                    self.conn.execute(
                        &format!(
                            "INSERT INTO \"{DEFINITION_ACTIVE}\" (\"id\", \"version\") VALUES (1, ?1)"
                        ),
                        params![to_i64(version, "definitions version")?],
                    )?;
                    Ok(())
                })?;
                automation_outbox::void_retired(&self.conn, record.retained.iter().chain(&record.riding), commit_seq)?;
                self.conn.execute(
                    &format!("UPDATE \"{META}\" SET \"value\" = ?1 WHERE \"key\" = 'ddl_hash'"),
                    params![install.candidate_model.ddl_hash()],
                )?;
                if let Some(committed) = install.committed {
                    committed.replace(Some(record.installed.clone()));
                }
                Some(record)
            } else {
                None
            };

            if !matches!(origin, CommitOrigin::Retained(_)) {
                // Verified-prefix reconstruction retains the original admission semantics.
                writer.admit_created_identities()?;
            }
            crate::flow_run::check_starts(&writer.reader(), effective_batch)?;
            crate::decision_ledger::check(&writer.reader(), effective_batch)?;
            let watch = automation_outbox::capture_before(
                &writer.reader(), effective_batch, automation_outbox::preimage_limit(retained),
            )?;
            let mut written = writer.apply_writes()?;
            crate::fork_evidence::tag_written_for_fork(&mut written, self.fork.as_ref());
            crate::flow_run::apply(&writer.reader(), effective_batch, &written, commit_seq)?;
            crate::decision_ledger::apply(&writer.reader(), effective_batch, commit_seq)?;
            let automation = automation_outbox::record(
                &writer.reader(), effective_batch, &written, commit_seq, version, &watch, retained,
            )?;
            let quantity_result = writer.apply_quantity()?;
            probe(CommitPoint::FactsApplied)?;
            let linked = writer.apply_links(crate::link_guard::LinkGuardMode::from_origin(
                matches!(origin, CommitOrigin::Retained(_)),
                matches!(origin, CommitOrigin::Host(_)),
                mapping_proof,
            ))?;
            probe(CommitPoint::LinksApplied)?;
            crate::install_backfill::run_candidate_validator(
                self.candidate_validator.get(), &writer, &self.mapping_plans,
                effective_batch, installation.is_some(),
            )?;
            if !matches!(origin, CommitOrigin::Retained(_)) {
                crate::identity::validate(&writer.reader())?;
            }
            let (first_event_seq, ledger_head, entries) =
                writer.append_events(self.fork.as_ref())?;
            if let Some(boundary) = new_boundary {
                crate::quantity::establish_boundary(&self.conn, boundary)?;
            }
            probe(CommitPoint::EventsAppended)?;
            writer.apply_effects()?;
            probe(CommitPoint::EffectsEnqueued)?;

            let mut body = ReceiptBody {
                commit_seq,
                definitions_version: version,
                world: effective_batch.world.clone(),
                logical_time: effective_batch.logical_time,
                idempotency_key: effective_batch.idempotency_key.clone(),
                request_hash,
                quantity: effective_batch.quantity.clone(),
                quantity_result,
                quantity_intent: effective_batch.quantity_intent.clone(),
                consumed: effective_batch.consumes.clone(),
                written,
                linked,
                first_event_seq,
                event_count: u64::try_from(effective_batch.events.len())
                    .map_err(|_overflow| CellError::OutOfRange("event count"))?,
                ledger_head,
                enqueued: effective_batch
                    .effects
                    .iter()
                    .filter_map(|effect| match effect {
                        EffectRow::Enqueue { command } => Some(command.command_id.clone()),
                        EffectRow::ClaimPerform { .. }
                        | EffectRow::ReconcileOutbox { .. }
                        | EffectRow::RecordCompensation { .. }
                        | EffectRow::RecordLateOutcome { .. }
                        | EffectRow::Schedule { .. }
                        | EffectRow::CancelTimer { .. } => None,
                    })
                    .collect(),
                scheduled: effective_batch
                    .effects
                    .iter()
                    .filter_map(|effect| match effect {
                        EffectRow::Schedule { timer } => Some(timer.timer_id.clone()),
                        EffectRow::Enqueue { .. }
                        | EffectRow::ClaimPerform { .. }
                        | EffectRow::ReconcileOutbox { .. }
                        | EffectRow::RecordCompensation { .. }
                        | EffectRow::RecordLateOutcome { .. }
                        | EffectRow::CancelTimer { .. } => None,
                    })
                    .collect(),
                fork_pin: self.fork.clone(),
                atomic_through: if let CommitOrigin::Retained(r) = origin { r.receipt.body.atomic_through } else { None },
            };
            if let (Some(requests), Some(results)) = (&body.quantity, &body.quantity_result) {
                for (request, result) in requests.iter().zip(results.iter()) {
                    if let Some((id, reservation)) = &result.reservation
                        && reservation.status.is_open() {
                        body.scheduled.push(crate::quantity::expiry_timer_id(&effective_batch.world, &request.ledger_id, id)?);
                    }
                }
            }
            let receipt = writer.write_receipt(body)?;
            self.conn.execute(r#"UPDATE "_norn_clock" SET logical_time=?1,commit_seq=?2,receipt_hash=?3 WHERE id=1"#,
                params![to_i64(receipt.body.logical_time, "cell clock")?, to_i64(receipt.body.commit_seq, "clock commit")?, receipt.hash])?;
            export_journal::record(
                &self.conn,
                commit_model,
                effective_batch,
                quantity_input.as_ref(),
                &receipt,
                consumed_input.as_ref(),
                install_record.as_ref(),
                // A replayed record keeps the version that first wrote it.
                match origin {
                    CommitOrigin::Retained(record) => record.storage_version,
                    CommitOrigin::Host(_) | CommitOrigin::Current | CommitOrigin::Provisioning(..) => {
                        Some(crate::engine_release::STORAGE_VERSION)
                    }
                },
                &automation,
                &entries,
            )?;
            probe(CommitPoint::ReceiptWritten)?;
            Ok((admitted, CommitOutcome::Committed(receipt)))
        })?;
        self.quantity_boundary.set(admitted_boundary.get());
        match result {
            (admitted, CommitOutcome::Replayed(receipt)) => {
                Ok((admitted, CommitOutcome::Replayed(receipt)))
            }
            (admitted, CommitOutcome::Committed(receipt)) => {
                if self.transparency.borrow().len().checked_add(1) == Some(receipt.body.commit_seq)
                {
                    self.transparency.borrow_mut().push(receipt.hash.clone());
                } else if let Err(error) = self.refresh_transparency() {
                    tracing::warn!(%error, "committed receipt; transparency cache refresh deferred");
                }
                self.checkpoint_after_commit(&receipt);
                #[cfg(feature = "native")]
                self.export_notify.notify_one();
                tracing::debug!(
                    commit_seq = receipt.body.commit_seq,
                    events = receipt.body.event_count,
                    writes = batch.writes.len(),
                    facts = batch.facts.len(),
                    "cell store commit"
                );
                probe(CommitPoint::Committed).map_err(GuardedError::Store)?;
                Ok((admitted, CommitOutcome::Committed(receipt)))
            }
        }
    }

    /// Record the result of performing the outbox head command `command_id`
    /// at `generation`, in its own transaction, so a crash before the result
    /// is consumed never executes the command again.
    ///
    /// Returns `true` when it settled the active unperformed head. If
    /// `(command_id, generation)` is a superseded prior generation that was
    /// durably claimed, attaches the late evidence immutably to that original
    /// generation via its [`norn_kernel::world::outbox_ledger::DispatchProof`]
    /// without altering the active head, and returns `false`.
    ///
    /// # Errors
    ///
    /// `core.world.perform_forbidden` in a fork (WORLD-ISOLATE-1); SQL engine
    /// errors otherwise.
    pub fn record_performed(
        &mut self,
        command_id: &str,
        generation: u64,
        outcome: &Value,
    ) -> Result<bool, CellError> {
        self.refuse_perform_in_fork()?;
        self.record_head_result(command_id, generation, outcome)
    }

    /// Ingest one external observation into the inbox, in its own
    /// transaction. An id ingested before (pending or consumed) is ignored;
    /// returns whether it was accepted. The canonical payload, including
    /// provenance, is bounded by [`MAX_OBSERVATION_BYTES`].
    ///
    /// # Errors
    ///
    /// Serialization, observation-size or queue-position limits, or SQL errors.
    pub fn inject(&mut self, observation_id: &str, observed: &Value) -> Result<bool, CellError> {
        self.write_tx(|| inject_observation(&self.conn, observation_id, observed))
    }
}

/// Insert bounded inbox evidence inside the caller's immediate transaction.
pub(crate) fn inject_observation<E: SqlEngine>(
    conn: &E,
    observation_id: &str,
    observed: &Value,
) -> Result<bool, CellError> {
    let seen: Option<i64> = conn.query_optional(
        &format!("SELECT 1 FROM \"{INBOX}\" WHERE \"observation_id\" = ?1"),
        params![observation_id],
        |row| row.get::<i64>(0),
    )?;
    if seen.is_some() {
        return Ok(false);
    }
    let serialized = canonical_json(observed)?;
    if serialized.len() > MAX_OBSERVATION_BYTES {
        return Err(CellError::OutOfRange("observation bytes"));
    }
    let maximum: i64 = conn.query_row(
        &format!("SELECT COALESCE(MAX(\"position\"), 0) FROM \"{INBOX}\""),
        params![],
        |row| row.get::<i64>(0),
    )?;
    let position = to_i64(
        next(to_u64(maximum, "inbox position")?, "inbox position")?,
        "inbox position",
    )?;
    conn.execute(
        &format!(
            "INSERT INTO \"{INBOX}\" (\"position\", \"observation_id\", \"observed\", \"consumed_commit_seq\") VALUES (?1, ?2, ?3, NULL)"
        ),
        params![position, observation_id, serialized],
    )?;
    Ok(true)
}

#[cfg(all(test, feature = "native"))]
#[allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "retained identity conformance fixtures"
)]
mod identity_history_tests {
    use super::{
        CellError, CellStore, CommitBatch, FactWriteRow, InstalledDefinitionInput, MAIN_WORLD,
        Model, NativeEngine, StoreOptions, Value,
    };
    use crate::model::ModelDefinitionSnapshot;
    use crate::test_door::TestCommit as _;
    use norn_ir::{
        ComponentNormalization, IdentityRule, KeyName, KeySpec, Normalization, ObjectTypeDef,
        ObjectTypeName, PropertyId, PropertyType,
    };
    use std::{collections::BTreeMap, path::Path};

    fn snapshot(steps: usize) -> ModelDefinitionSnapshot {
        ModelDefinitionSnapshot {
            object_types: vec![ObjectTypeDef {
                immutable: false,
                name: ObjectTypeName("identity.Legacy".into()),
                role: None,
                description: None,
                status: norn_ir::ResourceStatus::default(),
                extends: None,
                implements: vec![],
                properties: vec![norn_ir::entity_v2::object::Property {
                    protected: false,
                    origin: None,
                    immutable_after_create: false,
                    id: PropertyId("code".into()),
                    description: None,
                    property_type: PropertyType::Text { format: None },
                    constraints: norn_ir::PropertyConstraints::default(),
                    default: None,
                    markings: vec![],
                    computed: None,
                }],
                links: vec![],
                owned_collections: vec![],
                identity: vec![KeySpec {
                    name: KeyName("primary".into()),
                    properties: vec![PropertyId("code".into())],
                    naming_series: None,
                    rule: Some(IdentityRule {
                        normalize: vec![ComponentNormalization {
                            property: PropertyId("code".into()),
                            steps: vec![Normalization::Uppercase; steps],
                        }],
                        match_policy: None,
                    }),
                }],
                invariants: vec![],
                lifecycles: vec![],
                markings: vec![],
                accounting_leg: None,
            }],
            property_types: vec![],
            interfaces: vec![],
            binding_indexes: vec![],
            law_artifacts: vec![],
        }
    }

    fn put(key: &str, code: &str) -> FactWriteRow {
        FactWriteRow::Put {
            object_type: "identity.Legacy".into(),
            key: key.into(),
            values: BTreeMap::from([("code".into(), Value::from(code))]),
        }
    }

    fn batch(writes: Vec<FactWriteRow>) -> CommitBatch {
        CommitBatch {
            world: MAIN_WORLD.into(),
            scope: "s".into(),
            writes,
            ..CommitBatch::default()
        }
    }

    fn definition_input(model: &Model) -> InstalledDefinitionInput {
        let root = norn_ir::entity::EntityRootV2 {
            entity_version: norn_ir::EntityIrVersion::default(),
            object_type: model.object_types().next().expect("type").clone(),
            mutation_authority: None,
            extensions: None,
        };
        let artifact = norn_ir::ArtifactEnvelope {
            ir_version: "0.1".into(),
            artifact_id: "identity.Legacy.entity".into(),
            namespace: "identity".into(),
            name: "Legacy".into(),
            version: "0.1.0".into(),
            lifecycle: norn_ir::ArtifactLifecycle::Draft,
            scope: norn_ir::ScopeRef::default(),
            dependencies: vec![],
            provenance: norn_ir::ArtifactProvenance {
                source: norn_ir::ProvenanceSource::AuthoringSdk,
                source_path: None,
                actor_id: None,
                created_at: None,
            },
            payload: norn_ir::ArtifactPayload::from_kind_json(
                &norn_ir::ArtifactKind::Entity,
                serde_json::from_value(serde_json::to_value(root).expect("typed entity"))
                    .expect("IR value"),
            )
            .expect("typed payload"),
        };
        InstalledDefinitionInput {
            canonical_set: String::from_utf8(
                norn_ir::canonical::canonical_json_of(&[artifact]).expect("artifact set"),
            )
            .expect("UTF-8"),
            registry: vec![],
            receipt_sha256: "a".repeat(64),
            admission_receipt: None,
            readmission: None,
            diff: serde_json::Value::Null,
            installed_at: 0,
            layout: None,
        }
    }

    // Reproduce the pre-profile writer's accepted states through the shared
    // writer, then test the PUBLIC verified-prefix boundaries with real records.
    fn legacy_fixture(path: &Path, steps: usize) -> (CellStore, Model) {
        let current = Model::from_snapshot(&snapshot(1)).expect("current model");
        let mut template = CellStore::open_in_memory(current.clone()).expect("template");
        template.commit(&batch(vec![])).expect("template receipt");
        let cell_id = template.cell_id().expect("cell id").expect("bound cell id");
        let template = template.export_record(1).expect("export").expect("record");
        let retained =
            Model::from_retained_snapshot(&snapshot(steps)).expect("retained projection");
        assert_eq!(retained.definitions_snapshot(), snapshot(steps));
        let mut store = CellStore::from_retained_engine(
            NativeEngine::open(path, StoreOptions::default()).expect("engine"),
            retained,
            &cell_id,
        )
        .expect("fresh staging engine");
        store.bind("scope", "s").expect("scope");
        for writes in [
            vec![put("first", "abc"), put("second", "ABC")],
            vec![FactWriteRow::Delete {
                object_type: "identity.Legacy".into(),
                key: "second".into(),
            }],
        ] {
            let mut input = template.clone();
            input.batch = batch(writes);
            input.model_hash = store.model().model_hash().to_owned();
            input.ddl_hash = store.model().ddl_hash().to_owned();
            input.ddl_sql = store.model().ddl_sql().to_owned();
            input.receipt.body.commit_seq = store.read().next_commit_seq().expect("sequence");
            store
                .commit_retained_batch(&input)
                .expect("legacy-shaped fixture");
        }
        store
            .install_definitions(current.clone(), definition_input(&current), Some(0), "s")
            .expect("current admission after removing the collision");
        (store, current)
    }

    /// FORK-PIN-1 (Fable S1): provisioning a fork's engine again (the
    /// identical-request reopen path) keeps the pin, and the reopened fork
    /// still refuses to perform.
    #[test]
    fn a_fork_reopened_through_provisioning_keeps_its_pin() {
        let current = Model::from_snapshot(&snapshot(1)).expect("current model");
        let input = definition_input(&current);
        let main = CellStore::provision_definitions(
            NativeEngine::open_in_memory().expect("engine"),
            current.clone(),
            &input,
            "s",
        )
        .expect("public provisioning");
        let base = main.verified_head().expect("head");
        let fork = main.fork("what-if", &base).expect("forks");
        let pin = fork.fork_pin().cloned();
        let mut reopened =
            CellStore::provision_definitions(fork.conn, current, &input, "s").expect("reopens");
        assert_eq!(reopened.fork_pin(), pin.as_ref());
        assert!(pin.is_some());
        assert!(matches!(
            reopened.record_performed("c", 0, &Value::Null),
            Err(CellError::WorldPerformForbidden)
        ));
    }

    /// FORK-PIN-1: provisioning refuses a fork whose pinned base is past
    /// its store's head, as `open` does.
    #[test]
    fn provisioning_refuses_a_fork_pinned_past_its_head() {
        let current = Model::from_snapshot(&snapshot(1)).expect("current model");
        let input = definition_input(&current);
        let main = CellStore::provision_definitions(
            NativeEngine::open_in_memory().expect("engine"),
            current.clone(),
            &input,
            "s",
        )
        .expect("public provisioning");
        let base = main.verified_head().expect("head");
        let fork = main.fork("what-if", &base).expect("forks");
        let mut pin = fork.fork_pin().cloned().expect("pin");
        pin.base.commits += 1;
        crate::fork::write_pin(&fork.conn, &pin).expect("rewrites the pin");
        assert!(matches!(
            CellStore::provision_definitions(fork.conn, current, &input, "s"),
            Err(CellError::Encoding(message)) if message.contains("past the store's head")
        ));
    }

    #[test]
    fn retained_identity_lookup_and_provision_retry_preserve_inactive_profiles() {
        let dir = tempfile::tempdir().expect("directory");
        let path = dir.path().join("provisioned.sqlite");
        let current = Model::from_snapshot(&snapshot(1)).expect("current model");
        let input = definition_input(&current);
        let mut store = CellStore::provision_definitions(
            NativeEngine::open(&path, StoreOptions::default()).expect("engine"),
            current.clone(),
            &input,
            "s",
        )
        .expect("public provisioning");
        store
            .commit(&batch(vec![put("first", "abc")]))
            .expect("live fact");
        let legacy = Model::from_retained_snapshot(&snapshot(17)).expect("legacy projection");
        let legacy_input = definition_input(&legacy);
        let mut retained = store.export_record(1).expect("export").expect("record");
        retained.batch = batch(vec![]);
        retained.batch.events = vec![
            super::definition_event(
                2,
                Some(1),
                &legacy_input.receipt_sha256,
                &legacy_input.registry,
                &legacy_input.diff,
                None,
            )
            .expect("retained install event"),
        ];
        retained.model_hash = legacy.model_hash().to_owned();
        retained.ddl_hash = legacy.ddl_hash().to_owned();
        retained.ddl_sql = legacy.ddl_sql().to_owned();
        retained.receipt.body.commit_seq = 3;
        store
            .install_definitions_from_origin(
                legacy.clone(),
                &legacy_input,
                Some(1),
                "s",
                None,
                super::CommitOrigin::Retained(&retained),
            )
            .expect("legacy-shaped install through the shared writer");
        store
            .install_definitions(current.clone(), input.clone(), Some(2), "s")
            .expect("current active profile");
        let lookup = store
            .read()
            .retained_definition_model(2)
            .expect("inactive metadata lookup");
        assert_eq!(lookup.definitions_snapshot(), snapshot(17));
        assert_eq!(lookup.model_hash(), legacy.model_hash());
        assert_eq!(
            store
                .read()
                .governing_laws_at(2, "identity.Legacy")
                .expect("public retained lookup"),
            []
        );
        let expected = store.read().dump().expect("before retry");
        drop(store);
        let retried = CellStore::provision_definitions(
            NativeEngine::open(&path, StoreOptions::default()).expect("engine"),
            current.clone(),
            &input,
            "s",
        )
        .expect("public provisioning retry preserves inactive metadata");
        assert_eq!(retried.model().model_hash(), current.model_hash());
        assert_eq!(retried.read().dump().expect("after retry"), expected);
        assert_eq!(
            retried.read().receipts().expect("unchanged receipts").len(),
            4
        );
    }

    #[tokio::test]
    async fn retained_identity_profiles_reopen_rebuild_restore_and_do_not_escape_admission() {
        for steps in [1, 17] {
            let dir = tempfile::tempdir().expect("directory");
            let path = dir.path().join("source.sqlite");
            let (store, current) = legacy_fixture(&path, steps);
            let records = (1..=3)
                .map(|seq| store.export_record(seq).expect("export").expect("record"))
                .collect::<Vec<_>>();
            let expected = store.read().dump().expect("source state");
            drop(store);
            let store = CellStore::open(&path, current.clone(), StoreOptions::default())
                .expect("inactive legacy metadata reopens");
            assert_eq!(store.read().dump().expect("reopen state"), expected);
            let head = records[2].hash().expect("head");
            let mut rebuilt = CellStore::rebuild_export_history(
                NativeEngine::open_in_memory().expect("engine"),
                &records,
                &head,
            )
            .expect("verified retained prefix");
            assert_eq!(rebuilt.read().dump().expect("rebuilt state"), expected);
            let before = rebuilt.read().dump().expect("before refusal");
            assert!(matches!(
                rebuilt.commit(&batch(vec![put("third", "Abc")])),
                Err(CellError::IdentityCollision { .. })
            ));
            assert_eq!(rebuilt.read().dump().expect("atomic refusal"), before);
            let mut exporter = crate::export::Exporter::new(std::sync::Arc::new(
                object_store::memory::InMemory::new(),
            ));
            for record in &records {
                exporter.append(record).await.expect("publish record");
            }
            let target = dir.path().join("restored.sqlite");
            CellStore::restore_from(
                &mut exporter,
                &target,
                current.clone(),
                "s",
                // CELL-ID-RESTORE: restore names the source's logical identity.
                &BTreeMap::from([
                    ("scope".into(), "s".into()),
                    ("cell_id".into(), records[0].bindings["cell_id"].clone()),
                    (
                        "cell_identity_format".into(),
                        crate::cell_identity::FORMAT.into(),
                    ),
                ]),
                StoreOptions::default(),
            )
            .await
            .expect("verified file restore");
            let restored = CellStore::open(&target, current, StoreOptions::default())
                .expect("restored cell opens");
            assert_eq!(restored.read().dump().expect("restored state"), expected);
            let incomplete = CellStore::rebuild_export_history(
                NativeEngine::open_in_memory().expect("engine"),
                &records[..1],
                &records[0].hash().expect("prefix hash"),
            );
            if steps == 1 {
                assert!(matches!(
                    incomplete,
                    Err(CellError::IdentityCollision { .. })
                ));
            } else {
                assert!(matches!(incomplete, Err(CellError::Encoding(_))));
                assert!(matches!(
                    Model::from_snapshot(&snapshot(steps)),
                    Err(CellError::Encoding(_))
                ));
            }
        }
    }
}

#[cfg(all(test, feature = "native"))]
#[allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "journal proof fixture"
)]
mod journal_proof_tests {
    use super::{
        CellError, CellStore, CommitBatch, CommitOrigin, CommitPoint, FactWriteRow, MAIN_WORLD,
        Model, Value,
    };
    use crate::engine::{SqlEngine as _, SqlRow, params};
    use crate::history::FactSnapshot;
    use std::collections::BTreeMap;

    fn store() -> CellStore {
        let item = serde_json::from_value(serde_json::json!({
            "name": "proof.Item",
            "properties": [{"id": "value", "type": {"kind": "text"}}]
        }))
        .expect("definition");
        CellStore::open_in_memory(Model::from_definitions(&[item], &[]).expect("model"))
            .expect("store")
    }

    fn created() -> CommitBatch {
        CommitBatch {
            world: MAIN_WORLD.to_owned(),
            scope: "org/dev".to_owned(),
            writes: vec![FactWriteRow::Put {
                object_type: "proof.Item".to_owned(),
                key: "item".to_owned(),
                values: BTreeMap::from([("value".to_owned(), Value::from("one"))]),
            }],
            events: vec![
                Value::from_json(serde_json::json!({
                    "op": "created",
                    "key": {"objectType": "proof.Item", "key": "item"},
                    "values": {"value": "one"}
                }))
                .expect("event"),
            ],
            ..CommitBatch::default()
        }
    }

    /// #1527 S1: a stored `created` event is bound to the receipt its commit
    /// persists, in every build. Here the event's snapshot changes after the
    /// writer proved the event (against its pending digests) and before the
    /// receipt is written: same values, rehashed, so the snapshot is
    /// self-consistent but not the one the receipt commits to. The commit
    /// must refuse and write nothing; the exporter's own check would only
    /// find it once the commit can no longer roll back.
    #[test]
    fn a_created_event_is_proven_against_the_persisted_receipt() {
        let store = store();
        let conn = &store.conn;
        let mut rebind = |point: CommitPoint| -> Result<(), CellError> {
            if point == CommitPoint::EffectsEnqueued {
                let rows = conn.query(
                    "SELECT \"snapshot\" FROM \"_norn_fact_values\" WHERE \"id\" = 'item' AND \"version\" = 1",
                    &[],
                )?;
                let text: String = SqlRow(rows[0].clone()).get(0)?;
                let mut snapshot: FactSnapshot = serde_json::from_str(&text)?;
                snapshot.scope = "org/other".to_owned();
                conn.execute(
                    "UPDATE \"_norn_fact_values\" SET \"snapshot\" = ?1, \"hash\" = ?2 WHERE \"id\" = 'item' AND \"version\" = 1",
                    params![
                        crate::codec::canonical_json(&snapshot)?,
                        crate::codec::hash_json(&snapshot)?
                    ],
                )?;
            }
            Ok(())
        };
        let outcome = store.commit_guarded_inner(
            &created(),
            None,
            None,
            CommitOrigin::Current,
            |_reader| Ok::<_, CellError>(((), None)),
            &mut rebind,
        );
        assert!(
            matches!(
                outcome,
                Err(super::GuardedError::Store(
                    CellError::HistoricalValueUnproven(_)
                ))
            ),
            "{outcome:?}"
        );
        assert_eq!(store.export_commit_count().expect("journal head"), 0);
        assert_eq!(store.read().ledger(0).expect("ledger"), []);

        // Untouched, the same commit lands and its record exports.
        let store = self::store();
        store
            .commit_guarded_inner(
                &created(),
                None,
                None,
                CommitOrigin::Current,
                |_reader| Ok::<_, CellError>(((), None)),
                &mut |_point| Ok(()),
            )
            .expect("authentic commit");
        let record = store
            .export_record(1)
            .expect("record reads")
            .expect("record");
        assert_eq!(record.entries.len(), 1);
    }
    /// #1527 S1: an event both classifiers claim, an `observed_fact` whose
    /// nested event is a proven `created` and whose outer `type` is
    /// `command.result` with a result of at least 1 KiB, is stored with its
    /// result apart. The journal must record the full event a ledger reader
    /// decodes, not the placeholder the ledger row holds, in every build.
    #[test]
    fn an_observed_created_command_result_journals_its_full_result() {
        let store = store();
        let mut batch = created();
        let event = Value::from_json(serde_json::json!({
            "op": "observed_fact",
            "type": "command.result",
            "result": {"blob": "x".repeat(2048)},
            "event": {
                "op": "created",
                "key": {"objectType": "proof.Item", "key": "item"},
                "values": {"value": "one"}
            }
        }))
        .expect("event");
        batch.events = vec![event.clone()];
        store
            .commit_guarded_inner(
                &batch,
                None,
                None,
                CommitOrigin::Current,
                |_reader| Ok::<_, CellError>(((), None)),
                &mut |_point| Ok(()),
            )
            .expect("the overlapping event commits");
        let stored: i64 = store
            .conn
            .query_row(
                "SELECT COUNT(*) FROM \"_norn_ledger_payload\"",
                &[],
                |row| row.get(0),
            )
            .expect("payload rows");
        assert_eq!(stored, 1, "the result is stored apart");
        let ledger = store.read().ledger(0).expect("ledger");
        assert_eq!(ledger.len(), 1);
        assert_eq!(ledger[0].event, event);
        let record = store
            .export_record(1)
            .expect("record reads")
            .expect("record");
        assert_eq!(record.entries.len(), 1);
        assert_eq!(record.entries[0].event, event);
    }
}
