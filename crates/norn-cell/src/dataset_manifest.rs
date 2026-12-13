//! MANIFEST-1: a bulk dataset is governed as one manifest, not row by row.
//!
//! A load lands as columnar files in object storage (the data file and the
//! held-set file, MANIFEST-LAND-1). The cell commits one [`DatasetManifest`]
//! naming those files by content hash, together with what typed them:
//! the source upload, the column binding, the definitions version, model,
//! table and law-set pins, the counts and the valid-time range. That is one
//! governed command with one receipt per dataset. Per-row writes are
//! unchanged and stay the path for actions and corrections.
//!
//! - MANIFEST-COMMIT-1: a manifest commits as exactly one ledger event
//!   ([`MANIFEST_EVENT`]). A load that names a request key commits under the
//!   idempotency key `dataset.load:<key>`, bound in the same commit to the
//!   request's fingerprint ([`DatasetRequest`]): a retry of that request
//!   returns the first receipt and writes nothing, and the same key with
//!   another request is refused. A load without a key always commits.
//! - MANIFEST-PIN-1: a manifest whose pins are not the cell's current
//!   definitions version, model, table typing and law set is refused
//!   (`dataset.stale_pins`). The pins are the ones the landing was typed and
//!   checked by, carried from its first step, never recomputed at commit:
//!   a dataset is never admitted under definitions it was not checked by.
//! - MANIFEST-CURRENT-1: the current dataset of a type in a world is the
//!   latest manifest event committed to that world. It is read from the
//!   ledger, so export, restore and replay reproduce it with no side table.
//! - MANIFEST-CACHE-1: the engine table that answers questions is a cache of
//!   the data file. Its identity (the manifest's `load`) is made of the
//!   table and the two files' digests ([`crate::analytics::dataset_cache_id`]); the engine
//!   rebuilds it from files of exactly those digests on a miss.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::analytics::{
    ColumnarFormat, FileFormat, RuleCount, TableSchema, ValidRange, dataset_cache_id_for_format,
};
use crate::engine::{SqlEngine, params};
use crate::system::{LEDGER, META};
use crate::{CellError, HostReader, HostStore, Receipt};

/// The ledger event type of a committed manifest.
pub const MANIFEST_EVENT: &str = "dataset.manifest";
/// Prefix for O(1) live-state `_norn_meta` markers tracking loaded datasets.
const LOADED_META_PREFIX: &str = "dataset:loaded:";

fn loaded_meta_key(world: &str, object_type: &str) -> String {
    format!("{LOADED_META_PREFIX}{world}:{object_type}")
}

/// Record a live-state `_norn_meta` presence marker whenever a `dataset.manifest`
/// event is committed or replayed into `_norn_ledger`, allowing live exact-path
/// dataset guards to run in O(1) without scanning `_norn_ledger` or blocking on
/// background history verification.
pub(crate) fn record_loaded_event<E: SqlEngine>(
    conn: &E,
    world: &str,
    event: &norn_ir::RuntimeValue,
) -> Result<(), CellError> {
    if event.get("type").and_then(norn_ir::RuntimeValue::as_str) != Some(MANIFEST_EVENT) {
        return Ok(());
    }
    let Some(object_type) = event
        .get("objectType")
        .and_then(norn_ir::RuntimeValue::as_str)
    else {
        return Ok(());
    };
    conn.execute(
        &format!("INSERT OR REPLACE INTO \"{META}\" (\"key\", \"value\") VALUES (?1, '1')"),
        params![loaded_meta_key(world, object_type)],
    )?;
    Ok(())
}
/// The manifest format.
pub const MANIFEST_VERSION: &str = "norn.dataset-manifest/1";
/// The commitment domain of a manifest's identity.
const DOMAIN: &[u8] = b"norn.dataset-manifest.v1\0";
/// The commitment domain of a type's law-set pin.
const LAWS_DOMAIN: &[u8] = b"norn.dataset-manifest.laws.v1\0";
/// The commitment domain of a column binding's pin.
const BINDING_DOMAIN: &[u8] = b"norn.dataset-manifest.binding.v1\0";

/// The source file a dataset was loaded from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ManifestSource {
    /// The upload's durable URI.
    pub uri: String,
    /// The original upload SHA-256, verified at completion.
    pub sha256: String,
    /// The format the analytical engine read. A worker may normalize the
    /// original upload into Parquet before the analytical landing.
    pub format: FileFormat,
    /// Its size in bytes.
    pub bytes: u64,
}

/// One landed file, named by content.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ManifestFile {
    /// The object's durable URI.
    pub uri: String,
    /// Its SHA-256.
    pub sha256: String,
    /// Rows in it.
    pub rows: u64,
    /// Bytes in it.
    pub bytes: u64,
    /// Columnar file format (defaults to Parquet; omitted when Parquet so
    /// existing manifest JSON and canonical hashes remain byte-identical).
    #[serde(default, skip_serializing_if = "ColumnarFormat::is_parquet")]
    pub format: ColumnarFormat,
}

impl ManifestFile {
    /// Construct a Parquet [`ManifestFile`].
    #[must_use]
    pub const fn parquet(uri: String, sha256: String, rows: u64, bytes: u64) -> Self {
        Self {
            uri,
            sha256,
            rows,
            bytes,
            format: ColumnarFormat::Parquet,
        }
    }

    /// Construct a Vortex [`ManifestFile`].
    #[must_use]
    pub const fn vortex(uri: String, sha256: String, rows: u64, bytes: u64) -> Self {
        Self {
            uri,
            sha256,
            rows,
            bytes,
            format: ColumnarFormat::Vortex,
        }
    }
}

/// What a dataset was typed and checked by (MANIFEST-PIN-1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ManifestPins {
    /// The admitted definitions version.
    pub definitions_version: u64,
    /// The model's Norn1 hash.
    pub model_hash: String,
    /// The column binding's pin (its mapping onto the type).
    pub binding: String,
    /// MANIFEST-03: the admitted mapping the rows are bound by
    /// (`<artifact id>@<sha256>`).
    pub mapping: String,
    /// The pin of the laws and invariants that govern the type.
    pub laws: String,
}

/// Row counts of a dataset.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ManifestCounts {
    /// Rows the source file holds.
    pub source: u64,
    /// Rows in the data file: typed, and held back by no rule (LAW-02).
    pub admitted: u64,
    /// Rows held back before admission (not typed), by reason.
    pub held: BTreeMap<String, u64>,
    /// MANIFEST-LAWS-1: findings by rule, over the typed rows.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub findings: BTreeMap<String, RuleCount>,
    /// Typed rows a rule holds back: in the held-set file, not the data file.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub held_by_rules: u64,
}

#[allow(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde's skip_serializing_if passes a reference"
)]
const fn is_zero(value: &u64) -> bool {
    *value == 0
}

/// MANIFEST-1: one dataset, governed as a whole.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DatasetManifest {
    /// [`MANIFEST_VERSION`].
    pub version: String,
    /// The admitted object type the rows are typed by.
    pub object_type: String,
    /// The cache identity: [`crate::analytics::dataset_cache_id`] of the table and the two
    /// files' digests (MANIFEST-CACHE-1).
    pub load: String,
    /// The source upload.
    pub source: ManifestSource,
    /// The file column for each property named differently; any other
    /// property is read by its id.
    pub binding: BTreeMap<String, String>,
    /// The typing: the type's columns and their pointwise constraints.
    pub table: TableSchema,
    /// The pins it was typed and checked by.
    pub pins: ManifestPins,
    /// The data file: every admitted row and its source row offset.
    pub data: ManifestFile,
    /// The held-set file: each held-back source row and its reason.
    pub held: ManifestFile,
    /// Row counts.
    pub counts: ManifestCounts,
    /// Each temporal column's range over the admitted rows.
    pub valid_time: Vec<ValidRange>,
    /// MANIFEST-MARK-1: the declared markings of each marked column; every
    /// read of the dataset projects those columns as the reader's masks say.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub markings: BTreeMap<String, Vec<String>>,
}

impl DatasetManifest {
    /// The manifest's identity: SHA-256 over its canonical JSON.
    ///
    /// # Errors
    /// The manifest cannot be canonicalized.
    pub fn hash(&self) -> Result<String, CellError> {
        norn_ir::canonical::domain_hash_hex(DOMAIN, self)
            .map_err(|error| CellError::Encoding(error.to_string()))
    }
}

/// MANIFEST-04: the request a manifest was committed for: the caller's key
/// and the request's fingerprint (what was asked, not what was landed).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DatasetRequest {
    /// The caller's request key.
    pub key: String,
    /// The fingerprint of the request.
    pub fingerprint: String,
}

impl DatasetRequest {
    /// The idempotency key a request commits under: scoped to the operation.
    #[must_use]
    pub fn idempotency_key(&self) -> String {
        format!("dataset.load:{}", self.key)
    }
}

/// The ledger event of a committed manifest.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ManifestEvent<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    object_type: &'a str,
    hash: &'a str,
    manifest: &'a DatasetManifest,
    #[serde(skip_serializing_if = "Option::is_none")]
    request: Option<&'a DatasetRequest>,
}

/// A manifest as committed: its identity and where it sits in the ledger.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommittedManifest {
    /// The manifest.
    pub manifest: DatasetManifest,
    /// Its identity.
    pub hash: String,
    /// The commit that admitted it.
    pub commit_seq: u64,
}

/// The pin of a column binding.
///
/// # Errors
/// The binding cannot be canonicalized.
pub fn binding_pin(binding: &BTreeMap<String, String>) -> Result<String, CellError> {
    norn_ir::canonical::domain_hash_hex(BINDING_DOMAIN, binding)
        .map_err(|error| CellError::Encoding(error.to_string()))
}

fn refused(code: &'static str, detail: impl Into<String>) -> CellError {
    CellError::DatasetRefused {
        code,
        detail: detail.into(),
    }
}

fn checked_sum<'a>(values: impl IntoIterator<Item = &'a u64>) -> Option<u64> {
    values
        .into_iter()
        .try_fold(0_u64, |acc, &value| acc.checked_add(value))
}

/// LAW-02: row counts must reconcile without overflow or saturation.
fn counts_reconcile(manifest: &DatasetManifest) -> bool {
    let Some(held_total) = checked_sum(manifest.counts.held.values()) else {
        return false;
    };
    let Some(findings_total) =
        checked_sum(manifest.counts.findings.values().map(|count| &count.rows))
    else {
        return false;
    };
    let Some(held_and_findings) = held_total.checked_add(findings_total) else {
        return false;
    };
    let Some(source_total) = manifest
        .counts
        .admitted
        .checked_add(manifest.counts.held_by_rules)
        .and_then(|total| total.checked_add(held_total))
    else {
        return false;
    };
    manifest.counts.admitted == manifest.data.rows
        && held_and_findings == manifest.held.rows
        && source_total == manifest.counts.source
}

impl<E: SqlEngine> HostStore<E> {
    /// MANIFEST-PIN-1: the pin of every law and invariant that governs
    /// `object_type` under the current definitions.
    ///
    /// # Errors
    /// An unknown type, or a law whose scope cannot be resolved.
    pub fn dataset_laws_pin(&self, object_type: &str) -> Result<String, CellError> {
        let laws = self.model().governing_laws(object_type)?;
        let invariants = self.model().effective_invariants(object_type)?;
        norn_ir::canonical::domain_hash_hex(LAWS_DOMAIN, &(laws, invariants))
            .map_err(|error| CellError::Encoding(error.to_string()))
    }

    /// The pins a dataset of `object_type` is typed and checked by now.
    ///
    /// # Errors
    /// As [`Self::dataset_laws_pin`], or a store error.
    pub fn dataset_pins(
        &self,
        object_type: &str,
        binding: &BTreeMap<String, String>,
        mapping: &str,
    ) -> Result<ManifestPins, CellError> {
        Ok(ManifestPins {
            definitions_version: self.read().active_definitions_version()?.unwrap_or(0),
            model_hash: self.model().model_hash().to_owned(),
            binding: binding_pin(binding)?,
            mapping: mapping.to_owned(),
            laws: self.dataset_laws_pin(object_type)?,
        })
    }

    /// MANIFEST-MARK-1: the declared markings of each marked column of `table`.
    ///
    /// # Errors
    /// An unknown type.
    pub fn dataset_markings(
        &self,
        object_type: &str,
        table: &TableSchema,
    ) -> Result<BTreeMap<String, Vec<String>>, CellError> {
        Ok(self
            .model()
            .effective_property_markings(object_type)?
            .into_iter()
            .filter(|(column, markings)| {
                !markings.is_empty() && table.columns.iter().any(|c| c.id == *column)
            })
            .collect())
    }

    /// MANIFEST-COMMIT-1: commit `manifest` to `world` as one governed
    /// command and return its identity and receipt. The pins must be the
    /// current ones (MANIFEST-PIN-1); the definitions version is read again
    /// inside the commit. With a `request`, the commit binds its key to its
    /// fingerprint (MANIFEST-04).
    ///
    /// # Errors
    /// `dataset.invalid` for a manifest that is not well formed,
    /// `dataset.stale_pins` for pins that are not current,
    /// [`CellError::IdempotencyConflict`] for a key committed with another
    /// manifest, or a store error.
    pub fn commit_dataset_manifest(
        &mut self,
        world: &str,
        scope: &str,
        logical_time: u64,
        manifest: &DatasetManifest,
        request: Option<&DatasetRequest>,
    ) -> Result<(String, Receipt), CellError> {
        if manifest.version != MANIFEST_VERSION
            || manifest.table.name != manifest.object_type
            || !counts_reconcile(manifest)
            || manifest.load
                != dataset_cache_id_for_format(
                    &manifest.table,
                    &manifest.data.sha256,
                    &manifest.held.sha256,
                    manifest.data.format,
                )
            || binding_pin(&manifest.binding)? != manifest.pins.binding
        {
            return Err(refused(
                "dataset.invalid",
                "the manifest is not well formed",
            ));
        }
        let current_table = self.analytics_table(&manifest.object_type)?;
        let current = self.dataset_pins(
            &manifest.object_type,
            &manifest.binding,
            &manifest.pins.mapping,
        )?;
        let markings = self.dataset_markings(&manifest.object_type, &manifest.table)?;
        if current_table != manifest.table
            || markings != manifest.markings
            || current.model_hash != manifest.pins.model_hash
            || current.laws != manifest.pins.laws
        {
            return Err(refused(
                "dataset.stale_pins",
                "the definitions changed since the dataset was typed",
            ));
        }
        let hash = manifest.hash()?;
        let event = norn_ir::runtime::encode(&ManifestEvent {
            kind: MANIFEST_EVENT,
            object_type: &manifest.object_type,
            hash: &hash,
            manifest,
            request,
        })
        .map_err(CellError::Encoding)?;
        let at = crate::store::At {
            world,
            scope,
            logical_time,
        };
        let write = crate::store::SystemWrite::DatasetManifest {
            idempotency_key: request.map(DatasetRequest::idempotency_key),
            event,
        };
        let pinned = manifest.pins.definitions_version;
        let outcome = self.apply_system_guarded(
            &at,
            write,
            |reader| {
                if reader.active_definitions_version()?.unwrap_or(0) == pinned {
                    Ok(())
                } else {
                    Err(refused(
                        "dataset.stale_pins",
                        "the definitions changed since the dataset was typed",
                    ))
                }
            },
            &mut |_point| Ok(()),
        )?;
        Ok((hash, outcome.receipt().clone()))
    }

    /// MANIFEST-04: the manifest a request key committed, with the
    /// fingerprint it was committed for and its receipt.
    ///
    /// # Errors
    /// A store error or an undecodable manifest event.
    pub fn dataset_request(
        &self,
        world: &str,
        key: &str,
    ) -> Result<Option<(CommittedManifest, DatasetRequest, Receipt)>, CellError> {
        self.read().check_history("dataset requests")?;
        let probe = DatasetRequest {
            key: key.to_owned(),
            fingerprint: String::new(),
        };
        let Some(receipt) = self
            .read()
            .receipt_by_idempotency_key(world, &probe.idempotency_key())?
        else {
            return Ok(None);
        };
        let found = self.conn.query_optional(
            &format!(
                "SELECT \"event\" FROM \"{LEDGER}\" WHERE \"world\" = ?1 AND \"commit_seq\" = ?2 \
                 AND json_extract(\"event\", '$.type') = ?3 ORDER BY \"seq\" LIMIT 1"
            ),
            params![
                world,
                i64::try_from(receipt.body.commit_seq).unwrap_or(i64::MAX),
                MANIFEST_EVENT
            ],
            |row| row.get::<String>(0),
        )?;
        let Some(text) = found else {
            return Ok(None);
        };
        let (manifest, hash, event) = decode_event(receipt.body.commit_seq, &text)?;
        let request: DatasetRequest =
            serde_json::from_value(event.get("request").cloned().unwrap_or(Value::Null))?;
        Ok(Some((
            CommittedManifest {
                manifest,
                hash,
                commit_seq: receipt.body.commit_seq,
            },
            request,
            receipt,
        )))
    }

    /// Live-safe O(1) presence check for whether `object_type` in `world` has a
    /// committed dataset manifest.
    ///
    /// # Errors
    /// A durable fence or SQL engine failure.
    pub fn has_dataset_manifest(&self, world: &str, object_type: &str) -> Result<bool, CellError> {
        self.read().has_dataset_manifest(world, object_type)
    }

    /// MANIFEST-CURRENT-1: the current dataset of `object_type` in `world`.
    ///
    /// # Errors
    /// A store error or an undecodable manifest event.
    pub fn dataset_manifest(
        &self,
        world: &str,
        object_type: &str,
    ) -> Result<Option<CommittedManifest>, CellError> {
        self.read().dataset_manifest(world, object_type)
    }

    /// MANIFEST-MARK-1: the effective markings of every marked column of a
    /// committed dataset: the monotone union of the markings stamped into its
    /// manifest at load time and the type's currently declared property
    /// markings. Adding a marking in a later definitions version immediately
    /// governs every read of an already-loaded dataset, and removing one never
    /// unmarks columns already stamped in the manifest.
    ///
    /// # Errors
    /// An unknown type or model error (fails closed).
    pub fn effective_dataset_markings(
        &self,
        manifest: &DatasetManifest,
    ) -> Result<BTreeMap<String, Vec<String>>, CellError> {
        self.read().effective_dataset_markings(manifest)
    }
}

impl<E: SqlEngine> HostReader<'_, E> {
    /// Live-safe O(1) presence check for whether `object_type` in `world` has a
    /// committed dataset manifest. Checks the live `_norn_meta` marker first
    /// (without requiring completed history scrub), and falls back to the
    /// partial index `_norn_ledger/dataset_manifest` only when history is
    /// already verified (for legacy pre-marker databases).
    ///
    /// # Errors
    /// A durable fence or SQL engine failure.
    pub fn has_dataset_manifest(&self, world: &str, object_type: &str) -> Result<bool, CellError> {
        self.check_live()?;
        if self
            .conn
            .query_optional(
                &format!("SELECT 1 FROM \"{META}\" WHERE \"key\" = ?1"),
                params![loaded_meta_key(world, object_type)],
                |row| row.get::<i64>(0),
            )?
            .is_some()
        {
            return Ok(true);
        }
        match self.check_history("dataset manifests") {
            Ok(()) => {}
            Err(CellError::Verifying(_)) => return Ok(false),
            Err(err) => return Err(err),
        }
        let indexed = self.conn.query_optional(
            &format!(
                "SELECT 1 FROM \"{LEDGER}\" \
                 WHERE \"world\" = ?1 AND json_extract(\"event\", '$.type') = '{MANIFEST_EVENT}' \
                 AND json_extract(\"event\", '$.objectType') = ?2 \
                 ORDER BY \"seq\" DESC LIMIT 1"
            ),
            params![world, object_type],
            |row| row.get::<i64>(0),
        )?;
        Ok(indexed.is_some())
    }

    /// MANIFEST-CURRENT-1: the current dataset of `object_type` in `world`.
    ///
    /// # Errors
    /// A store error or an undecodable manifest event.
    pub fn dataset_manifest(
        &self,
        world: &str,
        object_type: &str,
    ) -> Result<Option<CommittedManifest>, CellError> {
        self.check_history("dataset manifests")?;
        let found = self.conn.query_optional(
            &format!(
                "SELECT \"event\", \"commit_seq\" FROM \"{LEDGER}\" \
                 WHERE \"world\" = ?1 AND json_extract(\"event\", '$.type') = '{MANIFEST_EVENT}' \
                 AND json_extract(\"event\", '$.objectType') = ?2 \
                 ORDER BY \"seq\" DESC LIMIT 1"
            ),
            params![world, object_type],
            |row| Ok((row.get::<String>(0)?, row.get::<i64>(1)?)),
        )?;
        let Some((text, commit_seq)) = found else {
            return Ok(None);
        };
        let commit_seq =
            u64::try_from(commit_seq).map_err(|_negative| CellError::LedgerCorrupt {
                seq: 0,
                reason: "a negative commit sequence".to_owned(),
            })?;
        let (manifest, hash, _event) = decode_event(commit_seq, &text)?;
        Ok(Some(CommittedManifest {
            manifest,
            hash,
            commit_seq,
        }))
    }

    /// MANIFEST-MARK-1: the effective markings of every marked column of a
    /// committed dataset: the monotone union of `manifest.markings` and the
    /// type's current `effective_property_markings`.
    ///
    /// # Errors
    /// An unknown type or model error (fails closed).
    pub fn effective_dataset_markings(
        &self,
        manifest: &DatasetManifest,
    ) -> Result<BTreeMap<String, Vec<String>>, CellError> {
        let mut merged: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for (column, ids) in &manifest.markings {
            if !ids.is_empty() {
                merged
                    .entry(column.clone())
                    .or_default()
                    .extend(ids.iter().cloned());
            }
        }
        for (column, ids) in self
            .model()
            .effective_property_markings(&manifest.object_type)?
        {
            if !ids.is_empty() {
                merged.entry(column).or_default().extend(ids);
            }
        }
        Ok(merged
            .into_iter()
            .filter(|(_, ids)| !ids.is_empty())
            .map(|(column, ids)| (column, ids.into_iter().collect()))
            .collect())
    }
}

/// A manifest event's manifest and identity, checked against the hash it records.
fn decode_event(
    commit_seq: u64,
    text: &str,
) -> Result<(DatasetManifest, String, Value), CellError> {
    let event: Value = serde_json::from_str(text)?;
    let manifest: DatasetManifest =
        serde_json::from_value(event.get("manifest").cloned().unwrap_or(Value::Null))?;
    let hash = manifest.hash()?;
    if event.get("hash").and_then(Value::as_str) != Some(hash.as_str()) {
        return Err(CellError::LedgerCorrupt {
            seq: commit_seq,
            reason: "a dataset manifest event does not match its hash".to_owned(),
        });
    }
    Ok((manifest, hash, event))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::{
        DatasetManifest, MANIFEST_EVENT, MANIFEST_VERSION, ManifestCounts, ManifestFile,
        ManifestPins, ManifestSource, counts_reconcile,
    };
    use crate::HostStore;
    use crate::analytics::{FileFormat, RuleCount, TableSchema, dataset_cache_id};
    use crate::engine::{SqlEngine as _, params};
    use crate::system::LEDGER;

    fn sample_manifest() -> DatasetManifest {
        DatasetManifest {
            version: MANIFEST_VERSION.to_owned(),
            object_type: "shop.Sale".to_owned(),
            load: "load".to_owned(),
            source: ManifestSource {
                uri: "s3://src".to_owned(),
                sha256: "a".repeat(64),
                format: FileFormat::Csv,
                bytes: 10,
            },
            binding: BTreeMap::new(),
            table: TableSchema {
                name: "shop.Sale".to_owned(),
                columns: Vec::new(),
                pin: "p".to_owned(),
            },
            pins: ManifestPins {
                definitions_version: 1,
                model_hash: "m".to_owned(),
                binding: "b".to_owned(),
                mapping: "map@sha".to_owned(),
                laws: "l".to_owned(),
            },
            data: ManifestFile::parquet("s3://data".to_owned(), "b".repeat(64), 3, 10),
            held: ManifestFile::parquet("s3://held".to_owned(), "c".repeat(64), 2, 10),
            counts: ManifestCounts {
                source: 5,
                admitted: 3,
                held: BTreeMap::from([("type".to_owned(), 2)]),
                findings: BTreeMap::new(),
                held_by_rules: 0,
            },
            valid_time: Vec::new(),
            markings: BTreeMap::new(),
        }
    }

    proptest::proptest! {
        #![proptest_config(proptest::test_runner::Config::with_cases(5))]
        #[test]
            fn counts_reconcile_rejects_overflow_and_u64_max_saturation(overflow in 1u64..=u64::MAX) {
                assert!(counts_reconcile(&sample_manifest()));

                let mut saturation = sample_manifest();
                saturation.counts.admitted = u64::MAX;
                saturation.data.rows = u64::MAX;
                saturation.counts.held_by_rules = overflow;
                saturation.counts.held = BTreeMap::new();
                saturation.held.rows = 0;
                saturation.counts.source = u64::MAX;
                assert!(!counts_reconcile(&saturation));

                let mut held_overflow = sample_manifest();
                held_overflow.counts.admitted = 0;
                held_overflow.data.rows = 0;
                held_overflow.counts.held =
                    BTreeMap::from([("a".to_owned(), u64::MAX), ("b".to_owned(), overflow)]);
                held_overflow.held.rows = 0;
                held_overflow.counts.source = 0;
                assert!(!counts_reconcile(&held_overflow));

                let mut findings_overflow = sample_manifest();
                findings_overflow.counts.held = BTreeMap::from([("a".to_owned(), u64::MAX)]);
                findings_overflow.counts.findings = BTreeMap::from([(
                    "r1".to_owned(),
                    RuleCount {
                        label: "r1".to_owned(),
                        rows: overflow,
                        holds: true,
                    },
                )]);
                findings_overflow.held.rows = 0;
                findings_overflow.counts.admitted = 0;
                findings_overflow.data.rows = 0;
                findings_overflow.counts.source = u64::MAX;
                assert!(!counts_reconcile(&findings_overflow));
            }
    }

    #[cfg(feature = "native")]
    proptest::proptest! {
        #![proptest_config(proptest::test_runner::Config::with_cases(5))]
        #[test]
            fn dataset_manifest_uses_partial_index_and_live_meta_presence(digest in "[0-9a-f]{64}") {
                let def: norn_ir::ObjectTypeDef = serde_json::from_value(serde_json::json!({
                    "name": "shop.Sale",
                    "properties": [
                        {"id": "amount", "type": {"kind": "integer"}}
                    ]
                }))
                .expect("object def");
                let mut store =
                    HostStore::open_in_memory(crate::Model::from_definitions(&[def], &[]).expect("model"))
                        .expect("store");
                assert!(
                    !store
                        .has_dataset_manifest(crate::MAIN_WORLD, "shop.Sale")
                        .expect("before load")
                );

                let mut manifest = sample_manifest();manifest.data.sha256=digest;
                manifest.table = store.analytics_table("shop.Sale").expect("table schema");
                manifest.load = dataset_cache_id(
                    &manifest.table,
                    &manifest.data.sha256,
                    &manifest.held.sha256,
                );
                manifest.pins = store
                    .dataset_pins("shop.Sale", &manifest.binding, &manifest.pins.mapping)
                    .expect("dataset pins");
                manifest.markings = store
                    .dataset_markings("shop.Sale", &manifest.table)
                    .expect("dataset markings");
                store
                    .commit_dataset_manifest(crate::MAIN_WORLD, "org_demo/dev", 1_000, &manifest, None)
                    .expect("commit dataset manifest");

                assert!(
                    store
                        .has_dataset_manifest(crate::MAIN_WORLD, "shop.Sale")
                        .expect("after load")
                );
                assert!(
                    store
                        .dataset_manifest(crate::MAIN_WORLD, "shop.Sale")
                        .expect("read manifest")
                        .is_some()
                );

                let rows = store
                    .conn
                    .query(
                        &format!(
                            "EXPLAIN QUERY PLAN SELECT \"event\", \"commit_seq\" FROM \"{LEDGER}\" \
                             WHERE \"world\" = ?1 AND json_extract(\"event\", '$.type') = '{MANIFEST_EVENT}' \
                             AND json_extract(\"event\", '$.objectType') = ?2 \
                             ORDER BY \"seq\" DESC LIMIT 1"
                        ),
                        params![crate::MAIN_WORLD, "shop.Sale"],
                    )
                    .expect("explain query plan");
                let plan_text = rows
                    .into_iter()
                    .filter_map(|row| {
                        if let Some(crate::engine::SqlValue::Text(detail)) = row.get(3) {
                            Some(detail.clone())
                        } else {
                            None
                        }
                    })
                    .collect::<Vec<_>>()
                    .join(" | ");
                assert!(
                    plan_text.contains("_norn_ledger/dataset_manifest"),
                    "expected partial index lookup, got plan: {plan_text}"
                );
                assert!(
                    !plan_text.contains("SCAN _norn_ledger"),
                    "manifest lookup must not table-scan _norn_ledger: {plan_text}"
                );
            }
    }
}
