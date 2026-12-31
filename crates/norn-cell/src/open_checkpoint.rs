use std::collections::VecDeque;

use serde::{Deserialize, Serialize};
use subtle::ConstantTimeEq as _;
use transparency_sha2::{Digest as _, Sha256};

use crate::CellError;
use crate::codec::canonical_json;
use crate::engine::{SqlEngine, params_ref};
use crate::model::Model;
use crate::read::{LedgerHead, active_definition_version};
use crate::system::{META, STORE_FORMAT};
use crate::transparency::ReceiptLog;

pub(crate) const CHECKPOINT_META_KEY: &str = "open:checkpoint";
const CHECKPOINT_FORMAT: &str = "norn.open.checkpoint/1";
const HMAC_DOMAIN: &[u8] = b"norn.open.checkpoint.hmac/v1\0";

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct CheckpointKey([u8; 32]);

impl std::fmt::Debug for CheckpointKey {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("CheckpointKey(<redacted>)")
    }
}

impl CheckpointKey {
    #[must_use]
    pub const fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    pub fn from_hex(text: &str) -> Result<Self, CellError> {
        let bytes = decode_hex_bytes(text.trim())
            .filter(|bytes| bytes.len() == 32)
            .ok_or_else(|| {
                CellError::Encoding("an open-checkpoint key is 64 hexadecimal digits".to_owned())
            })?;
        let mut key = [0_u8; 32];
        key.copy_from_slice(&bytes);
        Ok(Self(key))
    }

    pub(crate) fn mac(&self, payload: &[u8]) -> [u8; 32] {
        let mut ipad = [0x36_u8; 64];
        let mut opad = [0x5c_u8; 64];
        for (i, &b) in self.0.iter().enumerate() {
            if let Some(slot) = ipad.get_mut(i) {
                *slot ^= b;
            }
            if let Some(slot) = opad.get_mut(i) {
                *slot ^= b;
            }
        }
        let mut inner = Sha256::new();
        inner.update(ipad);
        inner.update(HMAC_DOMAIN);
        inner.update(payload);
        let inner_digest = inner.finalize();

        let mut outer = Sha256::new();
        outer.update(opad);
        outer.update(inner_digest);
        outer.finalize().into()
    }
}

pub(crate) fn decode_hex_bytes(text: &str) -> Option<Vec<u8>> {
    hex::decode(text).ok()
}

#[allow(
    clippy::unnecessary_wraps,
    reason = "called with `?` by SHA-256 pinned due_retry.rs"
)]
pub(crate) const fn check_fence<E: SqlEngine>(_conn: &E) -> Result<(), CellError> {
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct CheckpointPayload {
    format: String,
    cell_id: Option<String>,
    store_format: String,
    storage_version: u32,
    ddl_hash: String,
    model_hash: String,
    active_definitions_version: Option<u64>,
    head_commit_seq: u64,
    head_ledger_seq: u64,
    head_ledger_hash: String,
    export_head_hash: Option<String>,
    merkle_root: String,
    merkle_peaks: Vec<(u8, String)>,
    quantity_boundary: Option<crate::quantity::FormatBoundary>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct StoredCheckpoint {
    payload: CheckpointPayload,
    tag: String,
}

pub(crate) struct ResumedCheckpoint {
    pub(crate) head: LedgerHead,
    pub(crate) boundary: Option<crate::quantity::FormatBoundary>,
    pub(crate) transparency: ReceiptLog,
    pub(crate) last: Option<crate::export::ExportRecord>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckedHistory(CheckpointPayload);

impl CheckedHistory {
    pub(crate) const fn commits(&self) -> u64 {
        self.0.head_commit_seq
    }

    pub(crate) fn resume<E: SqlEngine>(
        self,
        conn: &E,
        model: &Model,
    ) -> Result<Option<ResumedCheckpoint>, CellError> {
        resume(conn, model, self.0)
    }
}

#[derive(Debug)]
pub struct CheckedHistories {
    most: usize,
    kept: VecDeque<(String, CheckedHistory)>,
}

impl CheckedHistories {
    #[must_use]
    pub const fn at_most(most: usize) -> Self {
        Self {
            most,
            kept: VecDeque::new(),
        }
    }

    pub fn keep(&mut self, store: String, history: CheckedHistory) {
        let _older = self.take(&store);
        self.kept.push_back((store, history));
        while self.kept.len() > self.most {
            self.kept.pop_front();
        }
    }

    pub fn take(&mut self, store: &str) -> Option<CheckedHistory> {
        let at = self.kept.iter().position(|(kept, _)| kept == store)?;
        self.kept.remove(at).map(|(_, history)| history)
    }
}

fn encode_peaks(log: &ReceiptLog) -> Vec<(u8, String)> {
    log.peaks()
        .iter()
        .map(|(h, d)| (*h, hex::encode(d)))
        .collect()
}

fn decode_peaks(raw: &[(u8, String)]) -> Option<Vec<(u8, [u8; 32])>> {
    let mut out = Vec::with_capacity(raw.len());
    for (h, hex_str) in raw {
        let bytes = decode_hex_bytes(hex_str)?;
        if bytes.len() != 32 {
            return None;
        }
        let mut digest = [0_u8; 32];
        digest.copy_from_slice(&bytes);
        out.push((*h, digest));
    }
    Some(out)
}

pub(crate) fn checked<E: SqlEngine>(
    conn: &E,
    model: &Model,
    head: &LedgerHead,
    export_head_hash: Option<String>,
    boundary: Option<crate::quantity::FormatBoundary>,
    transparency: &ReceiptLog,
) -> Result<CheckedHistory, CellError> {
    let active_definitions_version = active_definition_version(conn)?;
    Ok(CheckedHistory(CheckpointPayload {
        format: CHECKPOINT_FORMAT.to_owned(),
        cell_id: crate::cell_identity::read(conn)?.map(String::from),
        store_format: STORE_FORMAT.to_owned(),
        storage_version: crate::engine_release::LAYOUT_VERSION,
        ddl_hash: model.ddl_hash().to_owned(),
        model_hash: model.model_hash().to_owned(),
        active_definitions_version,
        head_commit_seq: head.commits,
        head_ledger_seq: head.seq,
        head_ledger_hash: head.hash.clone(),
        export_head_hash,
        merkle_root: hex::encode(transparency.root_digest()),
        merkle_peaks: encode_peaks(transparency),
        quantity_boundary: boundary,
    }))
}

pub(crate) fn persist<E: SqlEngine>(
    conn: &E,
    key: CheckpointKey,
    history: CheckedHistory,
) -> Result<(), CellError> {
    let CheckedHistory(payload) = history;
    let canonical = canonical_json(&payload)?;
    let tag = hex::encode(key.mac(canonical.as_bytes()));
    let encoded = canonical_json(&StoredCheckpoint { payload, tag })?;
    conn.execute_ref(
        &format!("INSERT OR REPLACE INTO \"{META}\" (\"key\",\"value\") VALUES (?1,?2)"),
        params_ref![CHECKPOINT_META_KEY, encoded],
    )
}

pub(crate) fn try_load_verified<E: SqlEngine>(
    conn: &E,
    model: &Model,
    key: CheckpointKey,
) -> Result<Option<ResumedCheckpoint>, CellError> {
    let Some(raw): Option<String> = conn.query_optional_ref(
        &format!("SELECT \"value\" FROM \"{META}\" WHERE \"key\"=?1"),
        params_ref![CHECKPOINT_META_KEY],
        |r| r.get(0),
    )?
    else {
        return Ok(None);
    };
    let Ok(stored) = serde_json::from_str::<StoredCheckpoint>(&raw) else {
        return Ok(None);
    };
    let Ok(canonical) = canonical_json(&stored.payload) else {
        return Ok(None);
    };
    let expected_tag = key.mac(canonical.as_bytes());
    let Some(found_tag) = decode_hex_bytes(&stored.tag).filter(|b| b.len() == 32) else {
        return Ok(None);
    };
    if !bool::from(expected_tag.ct_eq(found_tag.as_slice())) {
        return Ok(None);
    }
    resume(conn, model, stored.payload)
}

fn resume<E: SqlEngine>(
    conn: &E,
    model: &Model,
    p: CheckpointPayload,
) -> Result<Option<ResumedCheckpoint>, CellError> {
    let current_cell_id = crate::cell_identity::read(conn)?.map(String::from);
    let current_def_ver = active_definition_version(conn)?;
    if p.format != CHECKPOINT_FORMAT
        || p.store_format != STORE_FORMAT
        || p.storage_version != crate::engine_release::LAYOUT_VERSION
        || p.cell_id != current_cell_id
        || p.ddl_hash != model.ddl_hash()
        || p.model_hash != model.model_hash()
        || p.active_definitions_version != current_def_ver
    {
        return Ok(None);
    }
    let Some(peaks) = decode_peaks(&p.merkle_peaks) else {
        return Ok(None);
    };
    let Some(transparency) = ReceiptLog::from_peaks(p.head_commit_seq, peaks) else {
        return Ok(None);
    };
    if hex::encode(transparency.root_digest()) != p.merkle_root {
        return Ok(None);
    }
    let mut last = None;
    if p.head_commit_seq > 0 {
        let Ok(Some(record)) = crate::export_journal::read_record(conn, p.head_commit_seq) else {
            return Ok(None);
        };
        if Some(record.hash()?) != p.export_head_hash {
            return Ok(None);
        }
        last = Some(record);
    }
    Ok(Some(ResumedCheckpoint {
        head: LedgerHead {
            seq: p.head_ledger_seq,
            hash: p.head_ledger_hash,
            commits: p.head_commit_seq,
        },
        boundary: p.quantity_boundary,
        transparency,
        last,
    }))
}
