use std::collections::BTreeSet;
use std::fmt;

use norn_ir::canonical::HashProfile;
use norn_ir::runtime::hex;
use serde::{Deserialize, Serialize};

use crate::commitment_sync_core::{
    EdgeCommitment, IntentDisposition, PendingIntent, SyncDecision, SyncRefusal, SyncSuffixStep,
    verify_sync_advance, witness_edge_sync_admits,
};

pub const EDGE_COMMITMENT_DOMAIN: &str = "norn.edge.commitment/1";
pub const EDGE_CHAIN_STEP_DOMAIN: &str = "norn.edge.chain_step/1";
pub const EDGE_IDENTITY_DOMAIN: &str = "norn.edge.identity/1";
pub const EDGE_INTENT_DOMAIN: &str = "norn.edge.intent/1";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EdgeCommitmentWire {
    pub cell_id: String,
    pub scope_key: String,
    pub recipient: String,
    pub epoch: u64,
    pub commit_seq: u64,
    pub chain_root: String,
    pub state_root: String,
    pub policy_hash: String,
    pub commitment_digest: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SyncSuffixStepWire {
    pub commit_seq: u64,
    pub epoch: u64,
    pub prev_chain_root: String,
    pub next_chain_root: String,
    pub next_state_root: String,
    #[serde(default)]
    pub acked_intent_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StageIntentRequestWire {
    pub intent_id: String,
    pub action_id: String,
    pub payload_digest: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OptimisticIntentWire {
    pub intent_id: String,
    pub action_id: String,
    pub payload_digest: String,
    pub base_commit_seq: u64,
    pub base_epoch: u64,
    pub base_policy_hash: String,
    pub rebase_required: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SyncAdvanceRequestWire {
    pub suffix: Vec<SyncSuffixStepWire>,
    pub server_head: EdgeCommitmentWire,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SyncAdvanceReportWire {
    pub anchor: EdgeCommitmentWire,
    pub retired_intent_ids: Vec<String>,
    pub rebase_required_intent_ids: Vec<String>,
    pub carry_forward_intent_ids: Vec<String>,
    pub pending: Vec<OptimisticIntentWire>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EdgeSyncError {
    Unpinned,
    AlreadyPinned,
    EmptyField(&'static str),
    InvalidHexDigest(&'static str),
    CommitmentDigestMismatch,
    DuplicateIntent(String),
    CellMismatch,
    ScopeMismatch,
    RecipientMismatch,
    Rollback { pinned: u64, server: u64 },
    EpochRegression { pinned: u64, server: u64 },
    SuffixLengthMismatch { expected: u64, got: usize },
    BrokenChainLink { step_index: usize },
    HeadMismatch,
}

impl EdgeSyncError {
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::Unpinned => "edge_sync.unpinned",
            Self::AlreadyPinned => "edge_sync.already_pinned",
            Self::EmptyField(_) => "edge_sync.invalid_field",
            Self::InvalidHexDigest(_) => "edge_sync.invalid_digest",
            Self::CommitmentDigestMismatch => "edge_sync.commitment_digest_mismatch",
            Self::DuplicateIntent(_) => "edge_sync.duplicate_intent",
            Self::CellMismatch => "edge_sync.cell_mismatch",
            Self::ScopeMismatch => "edge_sync.scope_mismatch",
            Self::RecipientMismatch => "edge_sync.recipient_mismatch",
            Self::Rollback { .. } => "edge_sync.rollback",
            Self::EpochRegression { .. } => "edge_sync.epoch_regression",
            Self::SuffixLengthMismatch { .. } => "edge_sync.suffix_length_mismatch",
            Self::BrokenChainLink { .. } => "edge_sync.broken_chain_link",
            Self::HeadMismatch => "edge_sync.head_mismatch",
        }
    }
}

impl fmt::Display for EdgeSyncError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let code = self.code();
        match self {
            Self::Unpinned => write!(formatter, "{code}: no edge commitment anchor is pinned"),
            Self::AlreadyPinned => write!(
                formatter,
                "{code}: an edge commitment anchor is already pinned; clear session first"
            ),
            Self::EmptyField(field) => write!(formatter, "{code}: {field} must not be empty"),
            Self::InvalidHexDigest(field) => {
                write!(formatter, "{code}: {field} must be 64 lowercase hex chars")
            }
            Self::CommitmentDigestMismatch => {
                write!(formatter, "{code}: commitment digest does not match fields")
            }
            Self::DuplicateIntent(intent_id) => {
                write!(formatter, "{code}: duplicate pending intent {intent_id:?}")
            }
            Self::CellMismatch => write!(formatter, "{code}: server head cell_id mismatch"),
            Self::ScopeMismatch => write!(formatter, "{code}: server head scope_key mismatch"),
            Self::RecipientMismatch => {
                write!(formatter, "{code}: server head recipient mismatch")
            }
            Self::Rollback { pinned, server } => write!(
                formatter,
                "{code}: server commit_seq {server} regresses below pinned {pinned}"
            ),
            Self::EpochRegression { pinned, server } => write!(
                formatter,
                "{code}: server epoch {server} regresses below pinned {pinned}"
            ),
            Self::SuffixLengthMismatch { expected, got } => write!(
                formatter,
                "{code}: expected suffix length {expected}, got {got}"
            ),
            Self::BrokenChainLink { step_index } => write!(
                formatter,
                "{code}: broken cryptographic chain link at suffix step {step_index}"
            ),
            Self::HeadMismatch => {
                write!(
                    formatter,
                    "{code}: verified suffix tip does not match server head"
                )
            }
        }
    }
}

impl std::error::Error for EdgeSyncError {}

fn push_domain(buf: &mut Vec<u8>, domain: &str) {
    buf.extend_from_slice(domain.as_bytes());
    buf.push(0_u8);
}

fn push_lp_str(buf: &mut Vec<u8>, value: &str) {
    let len = u64::try_from(value.len()).unwrap_or(u64::MAX);
    buf.extend_from_slice(&len.to_be_bytes());
    buf.extend_from_slice(value.as_bytes());
}

fn push_opt_str(buf: &mut Vec<u8>, value: Option<&str>) {
    match value {
        Some(text) => {
            buf.push(1_u8);
            push_lp_str(buf, text);
        }
        None => buf.push(0_u8),
    }
}

fn sha256_bytes(bytes: &[u8]) -> [u8; 32] {
    HashProfile::Legacy0.digest_canonical_bytes(bytes)
}

const fn digest_prefix_u64(digest: &[u8; 32]) -> u64 {
    let [b0, b1, b2, b3, b4, b5, b6, b7, ..] = *digest;
    u64::from_be_bytes([b0, b1, b2, b3, b4, b5, b6, b7])
}

fn hash_label_u64(domain: &str, parts: &[&str]) -> u64 {
    let mut buf = Vec::new();
    push_domain(&mut buf, domain);
    for part in parts {
        push_lp_str(&mut buf, part);
    }
    digest_prefix_u64(&sha256_bytes(&buf))
}

#[must_use]
pub fn encode_digest_hex(digest: &[u8; 32]) -> String {
    hex::encode(digest)
}

#[must_use]
pub fn decode_digest_hex(text: &str) -> Option<[u8; 32]> {
    hex::decode::<32>(text)
}

#[must_use]
pub fn derive_chain_root(
    prev_chain_root: &[u8; 32],
    commit_seq: u64,
    epoch: u64,
    next_state_root: &[u8; 32],
    acked_intent_id: Option<&str>,
) -> [u8; 32] {
    let mut buf = Vec::with_capacity(128);
    push_domain(&mut buf, EDGE_CHAIN_STEP_DOMAIN);
    buf.extend_from_slice(prev_chain_root);
    buf.extend_from_slice(&commit_seq.to_be_bytes());
    buf.extend_from_slice(&epoch.to_be_bytes());
    buf.extend_from_slice(next_state_root);
    push_opt_str(&mut buf, acked_intent_id);
    sha256_bytes(&buf)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CommitmentHeader<'a> {
    pub cell_id: &'a str,
    pub scope_key: &'a str,
    pub recipient: &'a str,
    pub epoch: u64,
    pub commit_seq: u64,
    pub chain_root: &'a [u8; 32],
    pub state_root: &'a [u8; 32],
    pub policy_hash: &'a [u8; 32],
}

#[must_use]
pub fn derive_commitment_digest(header: &CommitmentHeader<'_>) -> [u8; 32] {
    let mut buf = Vec::with_capacity(256);
    push_domain(&mut buf, EDGE_COMMITMENT_DOMAIN);
    push_lp_str(&mut buf, header.cell_id);
    push_lp_str(&mut buf, header.scope_key);
    push_lp_str(&mut buf, header.recipient);
    buf.extend_from_slice(&header.epoch.to_be_bytes());
    buf.extend_from_slice(&header.commit_seq.to_be_bytes());
    buf.extend_from_slice(header.chain_root);
    buf.extend_from_slice(header.state_root);
    buf.extend_from_slice(header.policy_hash);
    sha256_bytes(&buf)
}

#[must_use]
pub fn verify_witness_non_vacuity() -> bool {
    witness_edge_sync_admits()
}

fn require_non_empty(field: &'static str, value: &str) -> Result<(), EdgeSyncError> {
    if value.is_empty() {
        return Err(EdgeSyncError::EmptyField(field));
    }
    Ok(())
}

fn parse_digest(field: &'static str, text: &str) -> Result<[u8; 32], EdgeSyncError> {
    decode_digest_hex(text).ok_or(EdgeSyncError::InvalidHexDigest(field))
}

#[derive(Debug, PartialEq, Eq)]
struct EdgeAnchorData {
    cell_id: String,
    scope_key: String,
    recipient: String,
    epoch: u64,
    commit_seq: u64,
    chain_root: [u8; 32],
    state_root: [u8; 32],
    policy_hash: [u8; 32],
    commitment_digest: [u8; 32],
}

#[doc = r"```compile_fail,E0451
use norn_cell_wasm::commitment_sync::VerifiedEdgeAnchor;
fn missing<T>() -> T { unreachable!() }
fn forge() -> VerifiedEdgeAnchor {
    VerifiedEdgeAnchor {
        data: missing(),
    }
}
```"]
#[doc = r"```compile_fail,E0616
use norn_cell_wasm::commitment_sync::VerifiedEdgeAnchor;
fn tamper(anchor: VerifiedEdgeAnchor) {
    let _ = anchor.data;
}
```"]
#[doc = r"```compile_fail,E0599
use norn_cell_wasm::commitment_sync::VerifiedEdgeAnchor;
fn duplicate(anchor: VerifiedEdgeAnchor) -> VerifiedEdgeAnchor {
    anchor.clone()
}
```"]
#[derive(Debug, PartialEq, Eq)]
pub struct VerifiedEdgeAnchor {
    data: Box<EdgeAnchorData>,
}

impl VerifiedEdgeAnchor {
    pub fn pin(wire: &EdgeCommitmentWire) -> Result<Self, EdgeSyncError> {
        require_non_empty("cellId", &wire.cell_id)?;
        require_non_empty("scopeKey", &wire.scope_key)?;
        require_non_empty("recipient", &wire.recipient)?;
        let chain_root = parse_digest("chainRoot", &wire.chain_root)?;
        let state_root = parse_digest("stateRoot", &wire.state_root)?;
        let policy_hash = parse_digest("policyHash", &wire.policy_hash)?;
        let commitment_digest = parse_digest("commitmentDigest", &wire.commitment_digest)?;
        let expected = derive_commitment_digest(&CommitmentHeader {
            cell_id: &wire.cell_id,
            scope_key: &wire.scope_key,
            recipient: &wire.recipient,
            epoch: wire.epoch,
            commit_seq: wire.commit_seq,
            chain_root: &chain_root,
            state_root: &state_root,
            policy_hash: &policy_hash,
        });
        if commitment_digest != expected {
            return Err(EdgeSyncError::CommitmentDigestMismatch);
        }
        Ok(Self {
            data: Box::new(EdgeAnchorData {
                cell_id: wire.cell_id.clone(),
                scope_key: wire.scope_key.clone(),
                recipient: wire.recipient.clone(),
                epoch: wire.epoch,
                commit_seq: wire.commit_seq,
                chain_root,
                state_root,
                policy_hash,
                commitment_digest,
            }),
        })
    }

    #[must_use]
    pub fn cell_id(&self) -> &str {
        &self.data.cell_id
    }

    #[must_use]
    pub fn scope_key(&self) -> &str {
        &self.data.scope_key
    }

    #[must_use]
    pub fn recipient(&self) -> &str {
        &self.data.recipient
    }

    #[must_use]
    pub fn epoch(&self) -> u64 {
        self.data.epoch
    }

    #[must_use]
    pub fn commit_seq(&self) -> u64 {
        self.data.commit_seq
    }

    #[must_use]
    pub fn chain_root(&self) -> &[u8; 32] {
        &self.data.chain_root
    }

    #[must_use]
    pub fn state_root(&self) -> &[u8; 32] {
        &self.data.state_root
    }

    #[must_use]
    pub fn policy_hash(&self) -> &[u8; 32] {
        &self.data.policy_hash
    }

    #[must_use]
    pub fn commitment_digest(&self) -> &[u8; 32] {
        &self.data.commitment_digest
    }

    #[must_use]
    pub fn to_wire(&self) -> EdgeCommitmentWire {
        EdgeCommitmentWire {
            cell_id: self.data.cell_id.clone(),
            scope_key: self.data.scope_key.clone(),
            recipient: self.data.recipient.clone(),
            epoch: self.data.epoch,
            commit_seq: self.data.commit_seq,
            chain_root: encode_digest_hex(&self.data.chain_root),
            state_root: encode_digest_hex(&self.data.state_root),
            policy_hash: encode_digest_hex(&self.data.policy_hash),
            commitment_digest: encode_digest_hex(&self.data.commitment_digest),
        }
    }

    fn to_core(&self) -> EdgeCommitment {
        EdgeCommitment {
            cell_hash: hash_label_u64(EDGE_IDENTITY_DOMAIN, &[&self.data.cell_id]),
            scope_hash: hash_label_u64(
                EDGE_IDENTITY_DOMAIN,
                &[&self.data.scope_key, &self.data.recipient],
            ),
            epoch: self.data.epoch,
            commit_seq: self.data.commit_seq,
            chain_root: digest_prefix_u64(&self.data.chain_root),
            state_root: digest_prefix_u64(&self.data.state_root),
            policy_hash: digest_prefix_u64(&self.data.policy_hash),
        }
    }
}

#[doc = r"```compile_fail,E0451
use norn_cell_wasm::commitment_sync::OptimisticIntentEntry;
fn missing<T>() -> T { unreachable!() }
fn forge() -> OptimisticIntentEntry {
    OptimisticIntentEntry {
        intent_id: missing(),
        action_id: missing(),
        payload_digest: [0; 32],
        base_commit_seq: 0,
        base_epoch: 0,
        base_policy_hash: [0; 32],
        rebase_required: false,
    }
}
```"]
#[doc = r"```compile_fail,E0616
use norn_cell_wasm::commitment_sync::OptimisticIntentEntry;
fn tamper(mut entry: OptimisticIntentEntry) {
    entry.rebase_required = false;
}
```"]
#[doc = r"```compile_fail,E0599
use norn_cell_wasm::commitment_sync::OptimisticIntentEntry;
fn duplicate(entry: OptimisticIntentEntry) -> OptimisticIntentEntry {
    entry.clone()
}
```"]
#[derive(Debug, PartialEq, Eq)]
pub struct OptimisticIntentEntry {
    intent_id: String,
    action_id: String,
    payload_digest: [u8; 32],
    base_commit_seq: u64,
    base_epoch: u64,
    base_policy_hash: [u8; 32],
    rebase_required: bool,
}

impl OptimisticIntentEntry {
    pub fn stage(
        anchor: &VerifiedEdgeAnchor,
        request: &StageIntentRequestWire,
    ) -> Result<Self, EdgeSyncError> {
        require_non_empty("intentId", &request.intent_id)?;
        require_non_empty("actionId", &request.action_id)?;
        let payload_digest = parse_digest("payloadDigest", &request.payload_digest)?;
        Ok(Self {
            intent_id: request.intent_id.clone(),
            action_id: request.action_id.clone(),
            payload_digest,
            base_commit_seq: anchor.data.commit_seq,
            base_epoch: anchor.data.epoch,
            base_policy_hash: anchor.data.policy_hash,
            rebase_required: false,
        })
    }

    #[must_use]
    pub fn intent_id(&self) -> &str {
        &self.intent_id
    }

    #[must_use]
    pub fn action_id(&self) -> &str {
        &self.action_id
    }

    #[must_use]
    pub const fn payload_digest(&self) -> &[u8; 32] {
        &self.payload_digest
    }

    #[must_use]
    pub const fn base_commit_seq(&self) -> u64 {
        self.base_commit_seq
    }

    #[must_use]
    pub const fn base_epoch(&self) -> u64 {
        self.base_epoch
    }

    #[must_use]
    pub const fn base_policy_hash(&self) -> &[u8; 32] {
        &self.base_policy_hash
    }

    #[must_use]
    pub const fn rebase_required(&self) -> bool {
        self.rebase_required
    }

    #[must_use]
    pub fn to_wire(&self) -> OptimisticIntentWire {
        OptimisticIntentWire {
            intent_id: self.intent_id.clone(),
            action_id: self.action_id.clone(),
            payload_digest: encode_digest_hex(&self.payload_digest),
            base_commit_seq: self.base_commit_seq,
            base_epoch: self.base_epoch,
            base_policy_hash: encode_digest_hex(&self.base_policy_hash),
            rebase_required: self.rebase_required,
        }
    }

    fn to_core(&self) -> PendingIntent {
        PendingIntent {
            intent_id: hash_label_u64(EDGE_INTENT_DOMAIN, &[&self.intent_id]),
            base_commit_seq: self.base_commit_seq,
            base_epoch: self.base_epoch,
            base_policy_hash: digest_prefix_u64(&self.base_policy_hash),
            rebase_required: self.rebase_required,
        }
    }
}

struct ParsedSuffixStep {
    commit_seq: u64,
    epoch: u64,
    prev_chain_root: [u8; 32],
    next_chain_root: [u8; 32],
    next_state_root: [u8; 32],
    acked_intent_id: Option<String>,
}

impl ParsedSuffixStep {
    fn parse(wire: &SyncSuffixStepWire) -> Result<Self, EdgeSyncError> {
        if let Some(acked) = wire.acked_intent_id.as_deref() {
            require_non_empty("ackedIntentId", acked)?;
        }
        Ok(Self {
            commit_seq: wire.commit_seq,
            epoch: wire.epoch,
            prev_chain_root: parse_digest("prevChainRoot", &wire.prev_chain_root)?,
            next_chain_root: parse_digest("nextChainRoot", &wire.next_chain_root)?,
            next_state_root: parse_digest("nextStateRoot", &wire.next_state_root)?,
            acked_intent_id: wire.acked_intent_id.clone(),
        })
    }

    fn to_core(&self) -> SyncSuffixStep {
        SyncSuffixStep {
            commit_seq: self.commit_seq,
            epoch: self.epoch,
            prev_chain_root: digest_prefix_u64(&self.prev_chain_root),
            next_chain_root: digest_prefix_u64(&self.next_chain_root),
            next_state_root: digest_prefix_u64(&self.next_state_root),
            acked_intent_id: self
                .acked_intent_id
                .as_deref()
                .map(|id| hash_label_u64(EDGE_INTENT_DOMAIN, &[id])),
        }
    }
}

#[doc = r"```compile_fail,E0451
use norn_cell_wasm::commitment_sync::VerifiedSyncAdvance;
fn missing<T>() -> T { unreachable!() }
fn forge() -> VerifiedSyncAdvance {
    VerifiedSyncAdvance {
        new_anchor: missing(),
        retired_intent_ids: Vec::new(),
        rebase_required_intent_ids: Vec::new(),
        carry_forward_intent_ids: Vec::new(),
    }
}
```"]
#[doc = r"```compile_fail,E0616
use norn_cell_wasm::commitment_sync::VerifiedSyncAdvance;
fn tamper(mut advance: VerifiedSyncAdvance) {
    advance.retired_intent_ids.clear();
}
```"]
#[doc = r"```compile_fail,E0599
use norn_cell_wasm::commitment_sync::VerifiedSyncAdvance;
fn duplicate(advance: VerifiedSyncAdvance) -> VerifiedSyncAdvance {
    advance.clone()
}
```"]
#[derive(Debug, PartialEq, Eq)]
pub struct VerifiedSyncAdvance {
    new_anchor: VerifiedEdgeAnchor,
    retired_intent_ids: Vec<String>,
    rebase_required_intent_ids: Vec<String>,
    carry_forward_intent_ids: Vec<String>,
}

fn verify_full_256bit_chain(
    pinned: &VerifiedEdgeAnchor,
    steps: &[ParsedSuffixStep],
    server_head: &VerifiedEdgeAnchor,
) -> Result<(), EdgeSyncError> {
    if server_head.data.cell_id != pinned.data.cell_id {
        return Err(EdgeSyncError::CellMismatch);
    }
    if server_head.data.scope_key != pinned.data.scope_key {
        return Err(EdgeSyncError::ScopeMismatch);
    }
    if server_head.data.recipient != pinned.data.recipient {
        return Err(EdgeSyncError::RecipientMismatch);
    }
    if server_head.data.commit_seq < pinned.data.commit_seq {
        return Err(EdgeSyncError::Rollback {
            pinned: pinned.data.commit_seq,
            server: server_head.data.commit_seq,
        });
    }
    if server_head.data.epoch < pinned.data.epoch {
        return Err(EdgeSyncError::EpochRegression {
            pinned: pinned.data.epoch,
            server: server_head.data.epoch,
        });
    }
    let delta = server_head
        .data
        .commit_seq
        .saturating_sub(pinned.data.commit_seq);
    if u64::try_from(steps.len()).ok() != Some(delta) {
        return Err(EdgeSyncError::SuffixLengthMismatch {
            expected: delta,
            got: steps.len(),
        });
    }
    let mut seq = pinned.data.commit_seq;
    let mut epoch = pinned.data.epoch;
    let mut chain_root = pinned.data.chain_root;
    let mut state_root = pinned.data.state_root;
    for (step_index, step) in steps.iter().enumerate() {
        let expected_seq = seq
            .checked_add(1)
            .ok_or(EdgeSyncError::BrokenChainLink { step_index })?;
        if step.commit_seq != expected_seq
            || step.epoch < epoch
            || step.prev_chain_root != chain_root
        {
            return Err(EdgeSyncError::BrokenChainLink { step_index });
        }
        let expected_next_chain_root = derive_chain_root(
            &chain_root,
            step.commit_seq,
            step.epoch,
            &step.next_state_root,
            step.acked_intent_id.as_deref(),
        );
        if step.next_chain_root != expected_next_chain_root {
            return Err(EdgeSyncError::BrokenChainLink { step_index });
        }
        seq = expected_seq;
        epoch = step.epoch;
        chain_root = step.next_chain_root;
        state_root = step.next_state_root;
    }
    if epoch != server_head.data.epoch
        || chain_root != server_head.data.chain_root
        || state_root != server_head.data.state_root
    {
        return Err(EdgeSyncError::HeadMismatch);
    }
    Ok(())
}

fn map_core_refusal(
    refusal: SyncRefusal,
    pinned: &VerifiedEdgeAnchor,
    server_head: &VerifiedEdgeAnchor,
    suffix_len: usize,
) -> EdgeSyncError {
    match refusal {
        SyncRefusal::CellMismatch => EdgeSyncError::CellMismatch,
        SyncRefusal::ScopeMismatch => EdgeSyncError::ScopeMismatch,
        SyncRefusal::Rollback => EdgeSyncError::Rollback {
            pinned: pinned.data.commit_seq,
            server: server_head.data.commit_seq,
        },
        SyncRefusal::EpochRegression => EdgeSyncError::EpochRegression {
            pinned: pinned.data.epoch,
            server: server_head.data.epoch,
        },
        SyncRefusal::SuffixLengthMismatch => EdgeSyncError::SuffixLengthMismatch {
            expected: server_head
                .data
                .commit_seq
                .saturating_sub(pinned.data.commit_seq),
            got: suffix_len,
        },
        SyncRefusal::BrokenChainLink => EdgeSyncError::BrokenChainLink { step_index: 0 },
        SyncRefusal::HeadMismatch => EdgeSyncError::HeadMismatch,
    }
}

fn reconcile_exact_intents(
    steps: &[ParsedSuffixStep],
    server_head: &VerifiedEdgeAnchor,
    pending: &[OptimisticIntentEntry],
    core_dispositions: &[IntentDisposition],
) -> (Vec<String>, Vec<String>, Vec<String>) {
    let acked_ids: BTreeSet<&str> = steps
        .iter()
        .filter_map(|step| step.acked_intent_id.as_deref())
        .collect();
    let mut retired = Vec::new();
    let mut rebase_required = Vec::new();
    let mut carry_forward = Vec::new();
    for (entry, core_disp) in pending.iter().zip(core_dispositions.iter()) {
        if acked_ids.contains(entry.intent_id.as_str()) {
            retired.push(entry.intent_id.clone());
        } else if entry.rebase_required
            || server_head.data.policy_hash != entry.base_policy_hash
            || server_head.data.epoch != entry.base_epoch
            || matches!(core_disp, IntentDisposition::RebaseNeeded { .. })
        {
            rebase_required.push(entry.intent_id.clone());
        } else {
            carry_forward.push(entry.intent_id.clone());
        }
    }
    (retired, rebase_required, carry_forward)
}

impl VerifiedSyncAdvance {
    pub fn verify(
        pinned: &VerifiedEdgeAnchor,
        suffix: &[SyncSuffixStepWire],
        server_head: &EdgeCommitmentWire,
        pending: &[OptimisticIntentEntry],
    ) -> Result<Self, EdgeSyncError> {
        let parsed_head = VerifiedEdgeAnchor::pin(server_head)?;
        let parsed_steps: Vec<ParsedSuffixStep> = suffix
            .iter()
            .map(ParsedSuffixStep::parse)
            .collect::<Result<Vec<_>, _>>()?;
        verify_full_256bit_chain(pinned, &parsed_steps, &parsed_head)?;
        let core_pinned = pinned.to_core();
        let core_head = parsed_head.to_core();
        let core_steps: Vec<SyncSuffixStep> =
            parsed_steps.iter().map(ParsedSuffixStep::to_core).collect();
        let core_pending: Vec<PendingIntent> =
            pending.iter().map(OptimisticIntentEntry::to_core).collect();
        let core_dispositions =
            match verify_sync_advance(&core_pinned, &core_steps, &core_head, &core_pending) {
                SyncDecision::Admitted { dispositions, .. } => dispositions,
                SyncDecision::Refused(refusal) => {
                    return Err(map_core_refusal(
                        refusal,
                        pinned,
                        &parsed_head,
                        parsed_steps.len(),
                    ));
                }
            };
        let (retired_intent_ids, rebase_required_intent_ids, carry_forward_intent_ids) =
            reconcile_exact_intents(&parsed_steps, &parsed_head, pending, &core_dispositions);
        Ok(Self {
            new_anchor: parsed_head,
            retired_intent_ids,
            rebase_required_intent_ids,
            carry_forward_intent_ids,
        })
    }

    #[must_use]
    pub const fn new_anchor(&self) -> &VerifiedEdgeAnchor {
        &self.new_anchor
    }

    #[must_use]
    pub fn retired_intent_ids(&self) -> &[String] {
        &self.retired_intent_ids
    }

    #[must_use]
    pub fn rebase_required_intent_ids(&self) -> &[String] {
        &self.rebase_required_intent_ids
    }

    #[must_use]
    pub fn carry_forward_intent_ids(&self) -> &[String] {
        &self.carry_forward_intent_ids
    }

    #[must_use]
    pub fn into_anchor(self) -> VerifiedEdgeAnchor {
        self.new_anchor
    }
}

#[derive(Debug, Default)]
pub struct EdgeCommitmentController {
    anchor: Option<VerifiedEdgeAnchor>,
    pending: Vec<OptimisticIntentEntry>,
}

impl EdgeCommitmentController {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            anchor: None,
            pending: Vec::new(),
        }
    }

    pub fn pin_commitment(
        &mut self,
        wire: &EdgeCommitmentWire,
    ) -> Result<EdgeCommitmentWire, EdgeSyncError> {
        let verified = VerifiedEdgeAnchor::pin(wire)?;
        if let Some(existing) = &self.anchor {
            if *existing == verified {
                return Ok(existing.to_wire());
            }
            return Err(EdgeSyncError::AlreadyPinned);
        }
        let encoded = verified.to_wire();
        self.anchor = Some(verified);
        Ok(encoded)
    }

    #[must_use]
    pub fn pinned_commitment(&self) -> Option<EdgeCommitmentWire> {
        self.anchor.as_ref().map(VerifiedEdgeAnchor::to_wire)
    }

    pub fn stage_optimistic_intent(
        &mut self,
        request: &StageIntentRequestWire,
    ) -> Result<OptimisticIntentWire, EdgeSyncError> {
        let anchor = self.anchor.as_ref().ok_or(EdgeSyncError::Unpinned)?;
        if self
            .pending
            .iter()
            .any(|entry| entry.intent_id == request.intent_id)
        {
            return Err(EdgeSyncError::DuplicateIntent(request.intent_id.clone()));
        }
        let entry = OptimisticIntentEntry::stage(anchor, request)?;
        let encoded = entry.to_wire();
        self.pending.push(entry);
        Ok(encoded)
    }

    #[must_use]
    pub fn pending_intents(&self) -> Vec<OptimisticIntentWire> {
        self.pending
            .iter()
            .map(OptimisticIntentEntry::to_wire)
            .collect()
    }

    pub fn verify_and_advance(
        &mut self,
        request: &SyncAdvanceRequestWire,
    ) -> Result<SyncAdvanceReportWire, EdgeSyncError> {
        let anchor = self.anchor.as_ref().ok_or(EdgeSyncError::Unpinned)?;
        let advance = VerifiedSyncAdvance::verify(
            anchor,
            &request.suffix,
            &request.server_head,
            &self.pending,
        )?;
        let retired: BTreeSet<String> = advance.retired_intent_ids.iter().cloned().collect();
        let rebase: BTreeSet<String> = advance.rebase_required_intent_ids.iter().cloned().collect();
        let mut next_pending = Vec::with_capacity(self.pending.len());
        for mut entry in self.pending.drain(..) {
            if retired.contains(&entry.intent_id) {
                continue;
            }
            if rebase.contains(&entry.intent_id) {
                entry.rebase_required = true;
            }
            next_pending.push(entry);
        }
        let report = SyncAdvanceReportWire {
            anchor: advance.new_anchor.to_wire(),
            retired_intent_ids: advance.retired_intent_ids,
            rebase_required_intent_ids: advance.rebase_required_intent_ids,
            carry_forward_intent_ids: advance.carry_forward_intent_ids,
            pending: next_pending
                .iter()
                .map(OptimisticIntentEntry::to_wire)
                .collect(),
        };
        self.anchor = Some(advance.new_anchor);
        self.pending = next_pending;
        Ok(report)
    }

    pub fn discard_pending_intent(&mut self, intent_id: &str) -> Result<bool, EdgeSyncError> {
        if self.anchor.is_none() {
            return Err(EdgeSyncError::Unpinned);
        }
        require_non_empty("intentId", intent_id)?;
        let before = self.pending.len();
        self.pending.retain(|entry| entry.intent_id != intent_id);
        Ok(self.pending.len() < before)
    }

    pub fn clear_on_session_switch(&mut self) {
        self.anchor = None;
        self.pending.clear();
    }
}
