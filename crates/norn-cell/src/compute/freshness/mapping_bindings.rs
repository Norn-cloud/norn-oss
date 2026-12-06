//! Per-definition-version mapping binding index and bounded process cache so
//! `active_mapping_binding` and `mapping_binding_valid_since` run in O(versions)
//! metadata reads without deserializing full `canonical_set` blobs.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, OnceLock};

use norn_ir::{ArtifactEnvelope, ArtifactKind, RuntimeValue};

use super::{CONNECTION_TYPE, mapping_binding_key};
use crate::engine::{SqlEngine, SqlRow, params};
use crate::{CellError, InstalledDefinitionSet, MAIN_WORLD, ObjectRecord, StoreReader};

const MAPPING_BINDING_TABLE: &str = "_norn_definition_mapping_binding";

const MAPPING_BINDING_DDL: &str = r#"CREATE TABLE IF NOT EXISTS "_norn_definition_mapping_binding" (
  "version" INTEGER NOT NULL PRIMARY KEY,
  "receipt_sha256" TEXT NOT NULL,
  "bindings_json" TEXT NOT NULL,
  "mac" TEXT
)"#;

const MAPPING_BINDING_CACHE_CAP: usize = 256;

type MappingBindingMap = BTreeMap<String, String>;
type MappingBindingCache = Mutex<BTreeMap<String, Arc<MappingBindingMap>>>;

fn mapping_binding_cache() -> &'static MappingBindingCache {
    static CACHE: OnceLock<MappingBindingCache> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(BTreeMap::new()))
}

fn cache_mapping_bindings(receipt_sha256: &str, bindings: &Arc<BTreeMap<String, String>>) {
    if let Ok(mut cache) = mapping_binding_cache().lock() {
        if cache.len() >= MAPPING_BINDING_CACHE_CAP {
            cache.clear();
        }
        cache.insert(receipt_sha256.to_owned(), Arc::clone(bindings));
    }
}

fn extract_mapping_bindings(canonical_set: &str) -> Result<BTreeMap<String, String>, CellError> {
    let artifacts: Vec<ArtifactEnvelope> = serde_json::from_str(canonical_set)?;
    let mut bindings = BTreeMap::new();
    for artifact in &artifacts {
        if artifact.kind() == ArtifactKind::Mapping {
            bindings.insert(artifact.artifact_id.clone(), mapping_binding_key(artifact)?);
        }
    }
    Ok(bindings)
}

fn mapping_binding_mac(
    key: &crate::open_checkpoint::CheckpointKey,
    cell_id: &str,
    fork_pin: Option<&crate::fork::ForkPin>,
    version: u64,
    receipt_sha256: &str,
    bindings_json: &str,
) -> Result<hmac::Hmac<transparency_sha2::Sha256>, CellError> {
    use hmac::{KeyInit as _, Mac as _};
    let message = match fork_pin {
        None => norn_ir::canonical::canonical_json_of(&(
            "norn.definition-mapping-binding.mac/1",
            cell_id,
            version,
            receipt_sha256,
            bindings_json,
        ))?,
        Some(pin) => norn_ir::canonical::canonical_json_of(&(
            "norn.definition-mapping-binding.fork.mac/1",
            cell_id,
            pin,
            version,
            receipt_sha256,
            bindings_json,
        ))?,
    };
    let mut mac = hmac::Hmac::<transparency_sha2::Sha256>::new_from_slice(key.as_bytes())
        .map_err(|_length| CellError::Encoding("mapping binding key length".to_owned()))?;
    mac.update(&message);
    Ok(mac)
}

/// Create the additive per-definition-version mapping binding index table.
pub(crate) fn init_mapping_binding_table<E: SqlEngine>(conn: &E) -> Result<(), CellError> {
    conn.execute_batch(MAPPING_BINDING_DDL)
}

/// Index all mapping bindings for newly installed `installed` definitions so
/// historical freshness checks never re-decode full `canonical_set` blobs.
pub(crate) fn record_mapping_bindings<E: SqlEngine>(
    conn: &E,
    installed: &InstalledDefinitionSet,
) -> Result<(), CellError> {
    use hmac::Mac as _;
    let version = installed.version;
    let receipt_sha256 = installed.receipt_sha256.as_str();
    let bindings = Arc::new(extract_mapping_bindings(&installed.canonical_set)?);
    let bindings_json = serde_json::to_string(bindings.as_ref())?;
    let mac = if let (Some(key), Some(cell_id)) =
        (conn.checkpoint_key(), crate::cell_identity::read(conn)?)
    {
        let fork_pin = crate::fork::read_pin_unvalidated_state(conn)?;
        Some(crate::open_checkpoint::root_hex(
            &mapping_binding_mac(
                &key,
                cell_id.as_str(),
                fork_pin.as_ref(),
                version,
                receipt_sha256,
                &bindings_json,
            )?
            .finalize()
            .into_bytes(),
        ))
    } else {
        None
    };
    conn.execute(
        &format!(
            "INSERT INTO \"{MAPPING_BINDING_TABLE}\" (\"version\", \"receipt_sha256\", \"bindings_json\", \"mac\") \
             VALUES (?1, ?2, ?3, ?4) \
             ON CONFLICT (\"version\") DO UPDATE SET \
             \"receipt_sha256\" = excluded.\"receipt_sha256\", \
             \"bindings_json\" = excluded.\"bindings_json\", \
             \"mac\" = excluded.\"mac\""
        ),
        params![
            crate::read::to_i64(version, "definitions version")?,
            receipt_sha256,
            bindings_json,
            mac,
        ],
    )?;
    cache_mapping_bindings(receipt_sha256, &bindings);
    Ok(())
}

fn indexed_bindings_valid<E: SqlEngine>(
    conn: &E,
    version: u64,
    receipt_sha256: &str,
    indexed_receipt: Option<&str>,
    bindings_json: Option<&str>,
    mac_hex: Option<&str>,
) -> Result<Option<Arc<BTreeMap<String, String>>>, CellError> {
    use hmac::Mac as _;
    let (Some(idx_receipt), Some(json)) = (indexed_receipt, bindings_json) else {
        return Ok(None);
    };
    if idx_receipt != receipt_sha256 {
        return Ok(None);
    }
    let (Some(key), Some(cell_id)) = (conn.checkpoint_key(), crate::cell_identity::read(conn)?)
    else {
        return Ok(None);
    };
    let Some(tag_bytes) = mac_hex.and_then(crate::open_checkpoint::decode_hex_bytes) else {
        return Ok(None);
    };
    let Ok(tag): Result<[u8; 32], _> = tag_bytes.try_into() else {
        return Ok(None);
    };
    let fork_pin = crate::fork::read_pin_unvalidated_state(conn)?;
    let verified = mapping_binding_mac(
        &key,
        cell_id.as_str(),
        fork_pin.as_ref(),
        version,
        receipt_sha256,
        json,
    )
    .is_ok_and(|mac| mac.verify_slice(&tag).is_ok());
    if !verified {
        return Ok(None);
    }
    let Ok(parsed): Result<BTreeMap<String, String>, _> = serde_json::from_str(json) else {
        return Ok(None);
    };
    let bindings = Arc::new(parsed);
    cache_mapping_bindings(receipt_sha256, &bindings);
    Ok(Some(bindings))
}

fn resolve_version_mapping_bindings<E: SqlEngine>(
    reader: &StoreReader<'_, E>,
    def_ver: u64,
    receipt_sha256: &str,
    indexed_receipt: Option<&str>,
    bindings_json: Option<&str>,
    mac_hex: Option<&str>,
) -> Result<Option<Arc<BTreeMap<String, String>>>, CellError> {
    if let Ok(cache) = mapping_binding_cache().lock()
        && let Some(bindings) = cache.get(receipt_sha256)
    {
        return Ok(Some(Arc::clone(bindings)));
    }
    if let Some(bindings) = indexed_bindings_valid(
        reader.conn,
        def_ver,
        receipt_sha256,
        indexed_receipt,
        bindings_json,
        mac_hex,
    )? {
        return Ok(Some(bindings));
    }
    let Some(installed) = reader.installed_definitions(Some(def_ver))? else {
        return Ok(None);
    };
    let bindings = Arc::new(extract_mapping_bindings(&installed.canonical_set)?);
    cache_mapping_bindings(&installed.receipt_sha256, &bindings);
    Ok(Some(bindings))
}

impl<E: SqlEngine> StoreReader<'_, E> {
    /// Resolve the active definition set's revision-pinned mapping binding
    /// (`<artifact_id>@<version>#<sha256>`) for `mapping_id`, if installed.
    ///
    /// # Errors
    /// Active definitions cannot be read or decoded.
    pub fn active_mapping_binding(&self, mapping_id: &str) -> Result<Option<String>, CellError> {
        let Some((active_ver, receipt_sha256)) = self.active_definitions_identity()? else {
            return Ok(None);
        };
        if let Ok(cache) = mapping_binding_cache().lock()
            && let Some(bindings) = cache.get(&receipt_sha256)
        {
            return Ok(bindings.get(mapping_id).cloned());
        }
        let indexed: Option<(String, String, Option<String>)> = self
            .conn
            .query(
                &format!(
                    "SELECT \"receipt_sha256\", \"bindings_json\", \"mac\" \
                     FROM \"{MAPPING_BINDING_TABLE}\" WHERE \"version\" = ?1"
                ),
                params![crate::read::to_i64(active_ver, "definitions version")?],
            )?
            .into_iter()
            .next()
            .map(|row| {
                let row = SqlRow(row);
                Ok::<_, CellError>((row.get(0)?, row.get(1)?, row.get(2)?))
            })
            .transpose()?;
        let (idx_receipt, bindings_json, mac_hex) = match indexed {
            Some((r, j, m)) => (Some(r), Some(j), m),
            None => (None, None, None),
        };
        let Some(bindings) = resolve_version_mapping_bindings(
            self,
            active_ver,
            &receipt_sha256,
            idx_receipt.as_deref(),
            bindings_json.as_deref(),
            mac_hex.as_deref(),
        )?
        else {
            return Ok(None);
        };
        Ok(bindings.get(mapping_id).cloned())
    }

    pub(crate) fn connection_history_proves_cursors(
        &self,
        world: &str,
        source_id: &str,
        binding: (&str, &str),
        required: &BTreeMap<String, String>,
    ) -> Result<bool, CellError> {
        if !self.model().has_type(CONNECTION_TYPE) {
            return Ok(false);
        }
        let Some(conn) = self.object(world, CONNECTION_TYPE, source_id)? else {
            return Ok(false);
        };
        crate::compute::as_of::connection_history_proves_cursors_at(
            self, world, &conn, binding, required, false,
        )
    }
}

fn definition_version_matches_mapping<E: SqlEngine>(
    reader: &StoreReader<'_, E>,
    def_ver: u64,
    mapping_id: &str,
    expected_binding: &str,
) -> Result<bool, CellError> {
    reader.check_live()?;
    let Some(row) = reader
        .conn
        .query(
            &format!(
                "SELECT dv.\"receipt_sha256\", mb.\"receipt_sha256\", mb.\"bindings_json\", mb.\"mac\" \
                 FROM \"_norn_definition_version\" dv \
                 LEFT JOIN \"{MAPPING_BINDING_TABLE}\" mb ON mb.\"version\" = dv.\"version\" \
                 WHERE dv.\"version\" = ?1"
            ),
            params![crate::read::to_i64(def_ver, "definitions version")?],
        )?
        .into_iter()
        .next()
    else {
        return Ok(false);
    };
    let row = SqlRow(row);
    let receipt_sha256: String = row.get(0)?;
    let indexed_receipt: Option<String> = row.get(1)?;
    let bindings_json: Option<String> = row.get(2)?;
    let mac_hex: Option<String> = row.get(3)?;
    let Some(bindings) = resolve_version_mapping_bindings(
        reader,
        def_ver,
        &receipt_sha256,
        indexed_receipt.as_deref(),
        bindings_json.as_deref(),
        mac_hex.as_deref(),
    )?
    else {
        return Ok(false);
    };
    Ok(bindings.get(mapping_id).map(String::as_str) == Some(expected_binding))
}

fn commit_seq_matches_mapping_binding<E: SqlEngine>(
    reader: &StoreReader<'_, E>,
    commit_seq: u64,
    mapping_id: &str,
    expected_binding: &str,
) -> Result<bool, CellError> {
    let Some(def_ver) = reader.definitions_version_at(commit_seq)? else {
        return Ok(false);
    };
    definition_version_matches_mapping(reader, def_ver, mapping_id, expected_binding)
}

/// Earliest `commit_seq` of the contiguous tail of `_norn_definition_version`
/// rows up to `conn_seq` where `mapping_id` had `expected_binding`.
pub(in crate::compute) fn mapping_binding_valid_since<E: SqlEngine>(
    reader: &StoreReader<'_, E>,
    conn_seq: u64,
    mapping_id: &str,
    expected_binding: &str,
) -> Result<Option<u64>, CellError> {
    reader.check_live()?;
    let max_seq = i64::try_from(conn_seq).map_err(|_err| CellError::OutOfRange("commit_seq"))?;
    let defs = reader.conn.query(
        &format!(
            "SELECT dv.\"version\", dv.\"commit_seq\", dv.\"receipt_sha256\", \
                    mb.\"receipt_sha256\", mb.\"bindings_json\", mb.\"mac\" \
             FROM \"_norn_definition_version\" dv \
             LEFT JOIN \"{MAPPING_BINDING_TABLE}\" mb ON mb.\"version\" = dv.\"version\" \
             WHERE dv.\"commit_seq\" <= ?1 ORDER BY dv.\"commit_seq\" DESC"
        ),
        params![max_seq],
    )?;
    let mut valid_since: Option<u64> = None;
    for values in defs {
        let row = SqlRow(values);
        let (Ok(def_ver), Ok(seq)) = (
            u64::try_from(row.get::<i64>(0)?),
            u64::try_from(row.get::<i64>(1)?),
        ) else {
            break;
        };
        let receipt_sha256: String = row.get(2)?;
        let indexed_receipt: Option<String> = row.get(3)?;
        let bindings_json: Option<String> = row.get(4)?;
        let mac_hex: Option<String> = row.get(5)?;
        let matches = resolve_version_mapping_bindings(
            reader,
            def_ver,
            &receipt_sha256,
            indexed_receipt.as_deref(),
            bindings_json.as_deref(),
            mac_hex.as_deref(),
        )?
        .is_some_and(|bindings| {
            bindings.get(mapping_id).map(String::as_str) == Some(expected_binding)
        });
        if matches {
            valid_since = Some(seq);
        } else {
            break;
        }
    }
    Ok(valid_since)
}

pub(in crate::compute) fn connection_world_and_commit_seq<E: SqlEngine>(
    reader: &StoreReader<'_, E>,
    world: &str,
    conn: &ObjectRecord,
) -> Result<Option<(String, u64)>, CellError> {
    let ver =
        i64::try_from(conn.version).map_err(|_err| CellError::OutOfRange("connection version"))?;
    let mut chosen = world;
    let mut seq: Option<i64> = reader.conn.query_optional(
        "SELECT commit_seq FROM _norn_fact_values \
         WHERE world=?1 AND root_type=?2 AND id=?3 AND version=?4",
        params![world, CONNECTION_TYPE, conn.id.as_str(), ver],
        |row| row.get(0),
    )?;
    if seq.is_none() && world != MAIN_WORLD {
        chosen = MAIN_WORLD;
        seq = reader.conn.query_optional(
            "SELECT commit_seq FROM _norn_fact_values \
             WHERE world=?1 AND root_type=?2 AND id=?3 AND version=?4",
            params![MAIN_WORLD, CONNECTION_TYPE, conn.id.as_str(), ver],
            |row| row.get(0),
        )?;
    }
    Ok(seq
        .and_then(|s| u64::try_from(s).ok())
        .map(|s| (chosen.to_owned(), s)))
}

pub(super) fn conn_matches_mapping_binding<E: SqlEngine>(
    reader: &StoreReader<'_, E>,
    world: &str,
    conn: &ObjectRecord,
    mapping_id: &str,
    expected_binding: &str,
) -> Result<bool, CellError> {
    if conn.values.get("mapping_id").and_then(RuntimeValue::as_str) != Some(mapping_id) {
        return Ok(false);
    }
    let Some((_, commit_seq)) = connection_world_and_commit_seq(reader, world, conn)? else {
        return Ok(false);
    };
    commit_seq_matches_mapping_binding(reader, commit_seq, mapping_id, expected_binding)
}
