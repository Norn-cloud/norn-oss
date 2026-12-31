use std::collections::BTreeMap;
use std::fmt::{self, Display, Formatter};

use norn_canonical::{CanonicalJsonError, domain_hash_hex, nfc};
use schemars::JsonSchema;
use serde::{Deserialize, Deserializer, Serialize};

use crate::qualified_ref::{CellId, NormalizedFactRef, QualifiedFactRef};
use crate::{
    ArtifactKind, Decimal, LinkId, MarkingId, PropertyId, RuntimeObject, RuntimeValue,
    TransitionId, UtcTimestamp,
};

pub const FORMAT_TAG_V14: &str = "norn.commit/1";
pub const FORMAT_TAG: &str = "norn.commit/2";
pub const FORMAT_TAG_NEXT: &str = "norn.commit/3-next";

pub const DOMAIN_LOGICAL_EFFECT: &[u8] = b"norn.logical_effect/2\0";
pub const DOMAIN_COMMIT_ENVELOPE_V2: &[u8] = b"norn.commit_envelope/2\0";
pub const DOMAIN_COMMIT_ENVELOPE_NEXT: &[u8] = b"norn.commit_envelope/3-next\0";
pub const DOMAIN_RECEIPT_V2: &[u8] = b"norn.receipt/2\0";
pub const DOMAIN_RECEIPT_ENVELOPE_V2: &[u8] = b"norn.receipt_envelope/2\0";
pub const DOMAIN_EPOCH_HEADER: &[u8] = b"norn.epoch_header/2\0";
pub const DOMAIN_EPOCH_TRANSITION: &[u8] = b"norn.epoch_transition/2\0";
pub const DOMAIN_MIGRATION: &[u8] = b"norn.migration/2\0";
pub const DOMAIN_SPLIT_FORWARD: &[u8] = b"norn.split_forward/2\0";
pub const DOMAIN_DEFINITION_CONTENT: &[u8] = b"norn.definition_content/2\0";
pub const DOMAIN_STATE_ROOT: &[u8] = b"norn.state_root/2\0";
pub const DOMAIN_DECISION_INPUT: &[u8] = b"norn.decision_input/2\0";

pub const FORBIDDEN_STORAGE_KEYS: &[&str] = &[
    "ddlSql", "ddlHash", "world", "lineage", "ddl_sql", "ddl_hash",
];

fn is_forbidden_storage_key(key: &str) -> bool {
    FORBIDDEN_STORAGE_KEYS.contains(&key)
}

pub(crate) fn check_no_forbidden_keys(value: &RuntimeValue) -> Result<(), LogicalStateError> {
    normalize_runtime_value(value).map(|_| ())
}

pub(crate) fn check_epoch_format(format: &str) -> Result<(), LogicalStateError> {
    match format {
        FORMAT_TAG_V14 | FORMAT_TAG | FORMAT_TAG_NEXT => Ok(()),
        other => Err(LogicalStateError::UnsupportedFormat {
            format: other.to_owned(),
        }),
    }
}

pub(crate) fn check_v2_format(format: &str) -> Result<(), LogicalStateError> {
    match format {
        FORMAT_TAG | FORMAT_TAG_NEXT => Ok(()),
        other => Err(LogicalStateError::UnsupportedFormat {
            format: other.to_owned(),
        }),
    }
}

fn parse_ascii_digit(byte: Option<&u8>) -> Option<u32> {
    let b = *byte?;
    if b.is_ascii_digit() {
        b.checked_sub(b'0').map(u32::from)
    } else {
        None
    }
}

fn parse_u32_2(bytes: &[u8], i0: usize, i1: usize) -> Option<u32> {
    let d0 = parse_ascii_digit(bytes.get(i0))?;
    let d1 = parse_ascii_digit(bytes.get(i1))?;
    d0.checked_mul(10)?.checked_add(d1)
}

fn parse_u32_4(bytes: &[u8], i0: usize, i1: usize, i2: usize, i3: usize) -> Option<u32> {
    let hi = parse_u32_2(bytes, i0, i1)?;
    let lo = parse_u32_2(bytes, i2, i3)?;
    hi.checked_mul(100)?.checked_add(lo)
}

fn is_valid_utc_timestamp_bytes(bytes: &[u8]) -> Option<()> {
    let len = bytes.len();
    if len != 20 && !(22..=30).contains(&len) {
        return None;
    }
    if bytes.last() != Some(&b'Z') {
        return None;
    }
    if bytes.get(4) != Some(&b'-')
        || bytes.get(7) != Some(&b'-')
        || bytes.get(10) != Some(&b'T')
        || bytes.get(13) != Some(&b':')
        || bytes.get(16) != Some(&b':')
    {
        return None;
    }
    if len > 20 {
        if bytes.get(19) != Some(&b'.') {
            return None;
        }
        let frac_len = len.saturating_sub(21);
        if !bytes.iter().skip(20).take(frac_len).all(u8::is_ascii_digit) {
            return None;
        }
    }
    let year = parse_u32_4(bytes, 0, 1, 2, 3)?;
    let month = parse_u32_2(bytes, 5, 6)?;
    let day = parse_u32_2(bytes, 8, 9)?;
    let hour = parse_u32_2(bytes, 11, 12)?;
    let minute = parse_u32_2(bytes, 14, 15)?;
    let second = parse_u32_2(bytes, 17, 18)?;
    if year == 0 || hour > 23 || minute > 59 || second > 59 {
        return None;
    }
    let is_leap = (year.checked_rem(4) == Some(0) && year.checked_rem(100) != Some(0))
        || year.checked_rem(400) == Some(0);
    let max_day = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if is_leap => 29,
        2 => 28,
        _ => return None,
    };
    if day == 0 || day > max_day {
        return None;
    }
    Some(())
}

pub fn check_utc_timestamp(ts: &str) -> Result<(), LogicalStateError> {
    if is_valid_utc_timestamp_bytes(ts.as_bytes()).is_some() {
        Ok(())
    } else {
        Err(LogicalStateError::InvalidUtcTimestamp {
            value: ts.to_owned(),
        })
    }
}

fn normalize_runtime_value(value: &RuntimeValue) -> Result<RuntimeValue, LogicalStateError> {
    match value {
        RuntimeValue::Null | RuntimeValue::Bool(_) | RuntimeValue::Number(_) => Ok(value.clone()),
        RuntimeValue::String(text) => Ok(RuntimeValue::String(nfc(text))),
        RuntimeValue::Array(items) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                out.push(normalize_runtime_value(item)?);
            }
            Ok(RuntimeValue::Array(out))
        }
        RuntimeValue::Object(entries) => {
            normalize_runtime_object(entries).map(RuntimeValue::Object)
        }
    }
}

fn normalize_runtime_object(entries: &RuntimeObject) -> Result<RuntimeObject, LogicalStateError> {
    let mut out = BTreeMap::new();
    for (key, item) in entries {
        let nfc_key = nfc(key);
        if is_forbidden_storage_key(&nfc_key) {
            return Err(LogicalStateError::ForbiddenStorageKey { key: nfc_key });
        }
        out.insert(nfc_key, normalize_runtime_value(item)?);
    }
    Ok(out)
}

pub fn required_nullable<'de, T, D>(deserializer: D) -> Result<Option<T>, D::Error>
where
    T: Deserialize<'de>,
    D: Deserializer<'de>,
{
    Option::<T>::deserialize(deserializer)
}

pub fn canonical_commitment_hex<T: Serialize + ?Sized>(
    domain: &[u8],
    value: &T,
) -> Result<String, CanonicalJsonError> {
    domain_hash_hex(domain, value)
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CanonicalDefinitionPreimage {
    pub kind: ArtifactKind,
    pub permanent_id: String,
    pub semantic_ir: BTreeMap<String, RuntimeValue>,
}

impl CanonicalDefinitionPreimage {
    pub fn validate(&self) -> Result<(), LogicalStateError> {
        let permanent_id = nfc(&self.permanent_id);
        if is_forbidden_storage_key(&permanent_id) {
            return Err(LogicalStateError::ForbiddenStorageKey { key: permanent_id });
        }
        normalize_runtime_object(&self.semantic_ir)?;
        Ok(())
    }

    pub fn definition_content_hash(&self) -> Result<String, LogicalStateError> {
        self.validate()?;
        canonical_commitment_hex(DOMAIN_DEFINITION_CONTENT, self)
            .map_err(|err| LogicalStateError::CanonicalJson(err.to_string()))
    }
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum LogicalFactOp {
    Create,
    Set,
    Delete,
    Transition,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LogicalFactMutation {
    pub op: LogicalFactOp,
    pub target: QualifiedFactRef,
    #[serde(deserialize_with = "required_nullable")]
    pub property: Option<PropertyId>,
    #[serde(deserialize_with = "required_nullable")]
    pub value: Option<RuntimeValue>,
    #[serde(deserialize_with = "required_nullable")]
    pub values: Option<RuntimeObject>,
    #[serde(deserialize_with = "required_nullable")]
    pub lifecycle: Option<PropertyId>,
    #[serde(deserialize_with = "required_nullable")]
    pub transition: Option<TransitionId>,
}

impl LogicalFactMutation {
    #[must_use]
    pub fn normalize_for_hash(&self, recording_cell: &CellId) -> NormalizedLogicalFactMutation {
        NormalizedLogicalFactMutation {
            op: self.op,
            target: self.target.normalize_for_hash(recording_cell),
            property: self.property.as_ref().map(|p| PropertyId(nfc(p.as_str()))),
            value: self.value.clone(),
            values: self.values.clone(),
            lifecycle: self.lifecycle.as_ref().map(|p| PropertyId(nfc(p.as_str()))),
            transition: self
                .transition
                .as_ref()
                .map(|t| TransitionId(nfc(t.as_str()))),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NormalizedLogicalFactMutation {
    pub op: LogicalFactOp,
    pub target: NormalizedFactRef,
    #[serde(deserialize_with = "required_nullable")]
    pub property: Option<PropertyId>,
    #[serde(deserialize_with = "required_nullable")]
    pub value: Option<RuntimeValue>,
    #[serde(deserialize_with = "required_nullable")]
    pub values: Option<RuntimeObject>,
    #[serde(deserialize_with = "required_nullable")]
    pub lifecycle: Option<PropertyId>,
    #[serde(deserialize_with = "required_nullable")]
    pub transition: Option<TransitionId>,
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum LogicalLinkOp {
    Create,
    Delete,
}

#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LogicalLinkMutation {
    pub op: LogicalLinkOp,
    pub link_id: LinkId,
    pub from: QualifiedFactRef,
    pub to: QualifiedFactRef,
}

impl LogicalLinkMutation {
    #[must_use]
    pub fn normalize_for_hash(&self, recording_cell: &CellId) -> NormalizedLogicalLinkMutation {
        NormalizedLogicalLinkMutation {
            op: self.op,
            link_id: LinkId(nfc(self.link_id.as_str())),
            from: self.from.normalize_for_hash(recording_cell),
            to: self.to.normalize_for_hash(recording_cell),
        }
    }
}

#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NormalizedLogicalLinkMutation {
    pub op: LogicalLinkOp,
    pub link_id: LinkId,
    pub from: NormalizedFactRef,
    pub to: NormalizedFactRef,
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum LogicalMarkingOp {
    Apply,
    Revoke,
}

#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LogicalMarkingAssignment {
    pub op: LogicalMarkingOp,
    pub target: QualifiedFactRef,
    #[serde(deserialize_with = "required_nullable")]
    pub property: Option<PropertyId>,
    pub marking_id: MarkingId,
}

impl LogicalMarkingAssignment {
    #[must_use]
    pub fn normalize_for_hash(
        &self,
        recording_cell: &CellId,
    ) -> NormalizedLogicalMarkingAssignment {
        NormalizedLogicalMarkingAssignment {
            op: self.op,
            target: self.target.normalize_for_hash(recording_cell),
            property: self.property.as_ref().map(|p| PropertyId(nfc(p.as_str()))),
            marking_id: MarkingId(nfc(self.marking_id.as_str())),
        }
    }
}

#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NormalizedLogicalMarkingAssignment {
    pub op: LogicalMarkingOp,
    pub target: NormalizedFactRef,
    #[serde(deserialize_with = "required_nullable")]
    pub property: Option<PropertyId>,
    pub marking_id: MarkingId,
}

#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LogicalConsumedClaim {
    pub target: QualifiedFactRef,
    pub claim_id: String,
    pub mode: String,
}

impl LogicalConsumedClaim {
    #[must_use]
    pub fn normalize_for_hash(&self, recording_cell: &CellId) -> NormalizedLogicalConsumedClaim {
        NormalizedLogicalConsumedClaim {
            target: self.target.normalize_for_hash(recording_cell),
            claim_id: nfc(&self.claim_id),
            mode: nfc(&self.mode),
        }
    }
}

#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NormalizedLogicalConsumedClaim {
    pub target: NormalizedFactRef,
    pub claim_id: String,
    pub mode: String,
}

#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LogicalQuantityDelta {
    pub target: QualifiedFactRef,
    pub pool_id: String,
    pub property: PropertyId,
    pub delta: Decimal,
    #[serde(deserialize_with = "required_nullable")]
    pub unit: Option<String>,
}

impl LogicalQuantityDelta {
    #[must_use]
    pub fn normalize_for_hash(&self, recording_cell: &CellId) -> NormalizedLogicalQuantityDelta {
        NormalizedLogicalQuantityDelta {
            target: self.target.normalize_for_hash(recording_cell),
            pool_id: nfc(&self.pool_id),
            property: PropertyId(nfc(self.property.as_str())),
            delta: self.delta,
            unit: self.unit.as_deref().map(nfc),
        }
    }
}

#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NormalizedLogicalQuantityDelta {
    pub target: NormalizedFactRef,
    pub pool_id: String,
    pub property: PropertyId,
    pub delta: Decimal,
    #[serde(deserialize_with = "required_nullable")]
    pub unit: Option<String>,
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum LogicalTimerOp {
    Schedule,
    Cancel,
    Fire,
}

#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LogicalTimerEffect {
    pub op: LogicalTimerOp,
    pub timer_id: String,
    pub target: QualifiedFactRef,
    #[serde(deserialize_with = "required_nullable")]
    pub due_at_utc: Option<UtcTimestamp>,
    pub action_id: String,
}

impl LogicalTimerEffect {
    #[must_use]
    pub fn normalize_for_hash(&self, recording_cell: &CellId) -> NormalizedLogicalTimerEffect {
        NormalizedLogicalTimerEffect {
            op: self.op,
            timer_id: nfc(&self.timer_id),
            target: self.target.normalize_for_hash(recording_cell),
            due_at_utc: self.due_at_utc.clone(),
            action_id: nfc(&self.action_id),
        }
    }
}

#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NormalizedLogicalTimerEffect {
    pub op: LogicalTimerOp,
    pub timer_id: String,
    pub target: NormalizedFactRef,
    #[serde(deserialize_with = "required_nullable")]
    pub due_at_utc: Option<UtcTimestamp>,
    pub action_id: String,
}

#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LogicalOutboxIntent {
    pub intent_id: String,
    pub target: QualifiedFactRef,
    pub connector_id: String,
    pub payload_digest: String,
}

impl LogicalOutboxIntent {
    #[must_use]
    pub fn normalize_for_hash(&self, recording_cell: &CellId) -> NormalizedLogicalOutboxIntent {
        NormalizedLogicalOutboxIntent {
            intent_id: nfc(&self.intent_id),
            target: self.target.normalize_for_hash(recording_cell),
            connector_id: nfc(&self.connector_id),
            payload_digest: self.payload_digest.clone(),
        }
    }
}

#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NormalizedLogicalOutboxIntent {
    pub intent_id: String,
    pub target: NormalizedFactRef,
    pub connector_id: String,
    pub payload_digest: String,
}

#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LogicalDefinitionVersion {
    pub permanent_id: String,
    pub kind: ArtifactKind,
    pub version: String,
    pub definition_content_hash: String,
    pub model_hash: String,
}

#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LogicalReceiptRef {
    pub receipt_id: String,
    pub receipt_digest: String,
    pub action_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LogicalEffectRecord {
    pub facts: Vec<LogicalFactMutation>,
    pub links: Vec<LogicalLinkMutation>,
    pub markings: Vec<LogicalMarkingAssignment>,
    pub consumed_claims: Vec<LogicalConsumedClaim>,
    pub quantity_deltas: Vec<LogicalQuantityDelta>,
    pub timers: Vec<LogicalTimerEffect>,
    pub outbox_intents: Vec<LogicalOutboxIntent>,
    pub definitions: Vec<LogicalDefinitionVersion>,
    pub receipts: Vec<LogicalReceiptRef>,
}

impl LogicalEffectRecord {
    #[must_use]
    pub fn normalize_for_hash(&self, recording_cell: &CellId) -> NormalizedLogicalEffectRecord {
        NormalizedLogicalEffectRecord {
            facts: self
                .facts
                .iter()
                .map(|item| item.normalize_for_hash(recording_cell))
                .collect(),
            links: self
                .links
                .iter()
                .map(|item| item.normalize_for_hash(recording_cell))
                .collect(),
            markings: self
                .markings
                .iter()
                .map(|item| item.normalize_for_hash(recording_cell))
                .collect(),
            consumed_claims: self
                .consumed_claims
                .iter()
                .map(|item| item.normalize_for_hash(recording_cell))
                .collect(),
            quantity_deltas: self
                .quantity_deltas
                .iter()
                .map(|item| item.normalize_for_hash(recording_cell))
                .collect(),
            timers: self
                .timers
                .iter()
                .map(|item| item.normalize_for_hash(recording_cell))
                .collect(),
            outbox_intents: self
                .outbox_intents
                .iter()
                .map(|item| item.normalize_for_hash(recording_cell))
                .collect(),
            definitions: self
                .definitions
                .iter()
                .map(|item| LogicalDefinitionVersion {
                    permanent_id: nfc(&item.permanent_id),
                    kind: item.kind.clone(),
                    version: nfc(&item.version),
                    definition_content_hash: item.definition_content_hash.clone(),
                    model_hash: item.model_hash.clone(),
                })
                .collect(),
            receipts: self
                .receipts
                .iter()
                .map(|item| LogicalReceiptRef {
                    receipt_id: nfc(&item.receipt_id),
                    receipt_digest: item.receipt_digest.clone(),
                    action_id: nfc(&item.action_id),
                })
                .collect(),
        }
    }

    pub fn normalize_for_cell(
        &self,
        recording_cell: &CellId,
    ) -> Result<NormalizedLogicalEffectRecord, LogicalStateError> {
        let normalized = self.normalize_for_hash(recording_cell);
        normalized.check_for_cell(recording_cell)?;
        Ok(normalized)
    }

    pub fn commitment_hex(&self, recording_cell: &CellId) -> Result<String, LogicalStateError> {
        let normalized = self.normalize_for_cell(recording_cell)?;
        normalized.canonical_hash_for_cell(recording_cell)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NormalizedLogicalEffectRecord {
    pub facts: Vec<NormalizedLogicalFactMutation>,
    pub links: Vec<NormalizedLogicalLinkMutation>,
    pub markings: Vec<NormalizedLogicalMarkingAssignment>,
    pub consumed_claims: Vec<NormalizedLogicalConsumedClaim>,
    pub quantity_deltas: Vec<NormalizedLogicalQuantityDelta>,
    pub timers: Vec<NormalizedLogicalTimerEffect>,
    pub outbox_intents: Vec<NormalizedLogicalOutboxIntent>,
    pub definitions: Vec<LogicalDefinitionVersion>,
    pub receipts: Vec<LogicalReceiptRef>,
}

impl NormalizedLogicalEffectRecord {
    pub fn check_single_writer(&self, recording_cell: &CellId) -> Result<(), LogicalStateError> {
        let check_owner = |owner: &CellId| {
            if owner != recording_cell {
                return Err(LogicalStateError::ForeignCellMutation {
                    recording_cell: recording_cell.as_str().to_owned(),
                    target_cell: owner.as_str().to_owned(),
                });
            }
            Ok(())
        };
        for fact in &self.facts {
            check_owner(&fact.target.owner_cell)?;
        }
        for link in &self.links {
            check_owner(&link.from.owner_cell)?;
        }
        for mark in &self.markings {
            check_owner(&mark.target.owner_cell)?;
        }
        for claim in &self.consumed_claims {
            check_owner(&claim.target.owner_cell)?;
        }
        for qty in &self.quantity_deltas {
            check_owner(&qty.target.owner_cell)?;
        }
        for timer in &self.timers {
            check_owner(&timer.target.owner_cell)?;
        }
        for outbox in &self.outbox_intents {
            check_owner(&outbox.target.owner_cell)?;
        }
        Ok(())
    }

    pub fn check_forbidden_keys(&self) -> Result<(), LogicalStateError> {
        for fact in &self.facts {
            if let Some(prop) = &fact.property {
                let prop_nfc = nfc(prop.as_str());
                if is_forbidden_storage_key(&prop_nfc) {
                    return Err(LogicalStateError::ForbiddenStorageKey { key: prop_nfc });
                }
            }
            if let Some(lifecycle) = &fact.lifecycle {
                let lc_nfc = nfc(lifecycle.as_str());
                if is_forbidden_storage_key(&lc_nfc) {
                    return Err(LogicalStateError::ForbiddenStorageKey { key: lc_nfc });
                }
            }
            if let Some(value) = &fact.value {
                check_no_forbidden_keys(value)?;
            }
            if let Some(values) = &fact.values {
                normalize_runtime_object(values)?;
            }
        }
        for mark in &self.markings {
            if let Some(prop) = &mark.property {
                let prop_nfc = nfc(prop.as_str());
                if is_forbidden_storage_key(&prop_nfc) {
                    return Err(LogicalStateError::ForbiddenStorageKey { key: prop_nfc });
                }
            }
        }
        for qty in &self.quantity_deltas {
            let prop_nfc = nfc(qty.property.as_str());
            if is_forbidden_storage_key(&prop_nfc) {
                return Err(LogicalStateError::ForbiddenStorageKey { key: prop_nfc });
            }
        }
        for outbox in &self.outbox_intents {
            let intent_id = nfc(&outbox.intent_id);
            if is_forbidden_storage_key(&intent_id) {
                return Err(LogicalStateError::ForbiddenStorageKey { key: intent_id });
            }
        }
        for defn in &self.definitions {
            let permanent_id = nfc(&defn.permanent_id);
            if is_forbidden_storage_key(&permanent_id) {
                return Err(LogicalStateError::ForbiddenStorageKey { key: permanent_id });
            }
        }
        for rcpt in &self.receipts {
            let receipt_id = nfc(&rcpt.receipt_id);
            if is_forbidden_storage_key(&receipt_id) {
                return Err(LogicalStateError::ForbiddenStorageKey { key: receipt_id });
            }
        }
        Ok(())
    }

    pub fn check_fact_op_shapes(&self) -> Result<(), LogicalStateError> {
        let forbid = |present: bool, op: &'static str, field: &'static str| {
            if present {
                Err(LogicalStateError::UnexpectedField { op, field })
            } else {
                Ok(())
            }
        };
        for fact in &self.facts {
            match fact.op {
                LogicalFactOp::Create => {
                    forbid(fact.property.is_some(), "create", "property")?;
                    forbid(fact.value.is_some(), "create", "value")?;
                    forbid(fact.lifecycle.is_some(), "create", "lifecycle")?;
                    forbid(fact.transition.is_some(), "create", "transition")?;
                    if fact.values.is_none() {
                        return Err(LogicalStateError::MissingField {
                            op: "create",
                            field: "values",
                        });
                    }
                }
                LogicalFactOp::Set => {
                    forbid(fact.values.is_some(), "set", "values")?;
                    forbid(fact.lifecycle.is_some(), "set", "lifecycle")?;
                    forbid(fact.transition.is_some(), "set", "transition")?;
                    if fact.property.as_ref().is_none_or(|p| p.as_str().is_empty()) {
                        return Err(LogicalStateError::MissingField {
                            op: "set",
                            field: "property",
                        });
                    }
                    if fact.value.as_ref().is_none_or(|v| *v == RuntimeValue::Null) {
                        return Err(LogicalStateError::MissingField {
                            op: "set",
                            field: "value",
                        });
                    }
                }
                LogicalFactOp::Delete => {
                    forbid(fact.property.is_some(), "delete", "property")?;
                    forbid(fact.value.is_some(), "delete", "value")?;
                    forbid(fact.values.is_some(), "delete", "values")?;
                    forbid(fact.lifecycle.is_some(), "delete", "lifecycle")?;
                    forbid(fact.transition.is_some(), "delete", "transition")?;
                }
                LogicalFactOp::Transition => {
                    forbid(fact.property.is_some(), "transition", "property")?;
                    forbid(fact.value.is_some(), "transition", "value")?;
                    forbid(fact.values.is_some(), "transition", "values")?;
                    if fact
                        .lifecycle
                        .as_ref()
                        .is_none_or(|l| l.as_str().is_empty())
                    {
                        return Err(LogicalStateError::MissingField {
                            op: "transition",
                            field: "lifecycle",
                        });
                    }
                    if fact
                        .transition
                        .as_ref()
                        .is_none_or(|t| t.as_str().is_empty())
                    {
                        return Err(LogicalStateError::MissingField {
                            op: "transition",
                            field: "transition",
                        });
                    }
                }
            }
        }
        Ok(())
    }

    pub fn check_timer_op_shapes(&self) -> Result<(), LogicalStateError> {
        for timer in &self.timers {
            match timer.op {
                LogicalTimerOp::Schedule => {
                    let due_at =
                        timer
                            .due_at_utc
                            .as_ref()
                            .ok_or(LogicalStateError::MissingField {
                                op: "schedule",
                                field: "dueAtUtc",
                            })?;
                    check_utc_timestamp(due_at.as_str())?;
                }
                LogicalTimerOp::Cancel | LogicalTimerOp::Fire => {
                    if let Some(due_at) = &timer.due_at_utc {
                        check_utc_timestamp(due_at.as_str())?;
                    }
                }
            }
        }
        Ok(())
    }

    pub fn check_op_shapes(&self) -> Result<(), LogicalStateError> {
        self.check_fact_op_shapes()?;
        self.check_timer_op_shapes()
    }

    pub fn check_for_cell(&self, recording_cell: &CellId) -> Result<(), LogicalStateError> {
        self.check_single_writer(recording_cell)?;
        self.check_forbidden_keys()?;
        self.check_op_shapes()
    }

    pub fn canonical_hash_for_cell(
        &self,
        recording_cell: &CellId,
    ) -> Result<String, LogicalStateError> {
        self.check_for_cell(recording_cell)?;
        canonical_commitment_hex(DOMAIN_LOGICAL_EFFECT, self)
            .map_err(|err| LogicalStateError::CanonicalJson(err.to_string()))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LogicalStateError {
    MissingField {
        op: &'static str,
        field: &'static str,
    },
    UnexpectedField {
        op: &'static str,
        field: &'static str,
    },
    QuantityOverflow {
        pool_id: String,
        property: String,
    },
    ForbiddenStorageKey {
        key: String,
    },
    ForeignCellMutation {
        recording_cell: String,
        target_cell: String,
    },
    UnsupportedFormat {
        format: String,
    },
    InvalidUtcTimestamp {
        value: String,
    },
    CanonicalJson(String),
}

impl Display for LogicalStateError {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingField { op, field } => {
                write!(
                    formatter,
                    "logical effect op '{op}' missing field '{field}'"
                )
            }
            Self::UnexpectedField { op, field } => {
                write!(
                    formatter,
                    "logical effect op '{op}' forbids field '{field}'"
                )
            }
            Self::QuantityOverflow { pool_id, property } => {
                write!(
                    formatter,
                    "exact decimal quantity overflow for pool '{pool_id}' property '{property}'"
                )
            }
            Self::ForbiddenStorageKey { key } => {
                write!(
                    formatter,
                    "forbidden storage or lineage key '{key}' in logical state"
                )
            }
            Self::ForeignCellMutation {
                recording_cell,
                target_cell,
            } => {
                write!(
                    formatter,
                    "cell '{recording_cell}' cannot mutate foreign owner cell '{target_cell}'"
                )
            }
            Self::UnsupportedFormat { format } => {
                write!(formatter, "unsupported commit envelope format '{format}'")
            }
            Self::InvalidUtcTimestamp { value } => {
                write!(formatter, "invalid RFC 3339 UTC timestamp '{value}'")
            }
            Self::CanonicalJson(message) => {
                write!(formatter, "canonical json error: {message}")
            }
        }
    }
}

impl std::error::Error for LogicalStateError {}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LogicalStateFactEntry {
    pub target: NormalizedFactRef,
    pub values: RuntimeObject,
}

#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LogicalStateLink {
    pub link_id: LinkId,
    pub from: NormalizedFactRef,
    pub to: NormalizedFactRef,
}

#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LogicalStateMarkingEntry {
    pub target: NormalizedFactRef,
    #[serde(deserialize_with = "required_nullable")]
    pub property: Option<PropertyId>,
    pub marking_id: MarkingId,
}

#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LogicalStateClaimEntry {
    pub target: NormalizedFactRef,
    pub claim_id: String,
    pub mode: String,
}

#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LogicalStateQuantityEntry {
    pub target: NormalizedFactRef,
    pub pool_id: String,
    pub property: PropertyId,
    #[serde(deserialize_with = "required_nullable")]
    pub unit: Option<String>,
    pub amount: Decimal,
}

#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LogicalStateTimerEntry {
    pub target: NormalizedFactRef,
    pub timer_id: String,
    #[serde(deserialize_with = "required_nullable")]
    pub due_at_utc: Option<UtcTimestamp>,
    pub action_id: String,
}

#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LogicalStateOutbox {
    pub target: NormalizedFactRef,
    pub connector_id: String,
    pub payload_digest: String,
}

#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LogicalStateDefinition {
    pub kind: ArtifactKind,
    pub version: String,
    pub definition_content_hash: String,
    pub model_hash: String,
}

#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LogicalStateReceipt {
    pub receipt_digest: String,
    pub action_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LogicalStateSnapshot {
    pub facts: Vec<LogicalStateFactEntry>,
    pub links: Vec<LogicalStateLink>,
    pub markings: Vec<LogicalStateMarkingEntry>,
    pub consumed_claims: Vec<LogicalStateClaimEntry>,
    pub quantities: Vec<LogicalStateQuantityEntry>,
    pub timers: Vec<LogicalStateTimerEntry>,
    pub outbox_intents: BTreeMap<String, LogicalStateOutbox>,
    pub definitions: BTreeMap<String, LogicalStateDefinition>,
    pub receipts: BTreeMap<String, LogicalStateReceipt>,
}

impl LogicalStateSnapshot {
    #[must_use]
    pub fn empty() -> Self {
        Self::default()
    }

    pub fn apply_normalized_effect(
        &self,
        recording_cell: &CellId,
        effect: &NormalizedLogicalEffectRecord,
    ) -> Result<Self, LogicalStateError> {
        effect.check_for_cell(recording_cell)?;
        let mut facts_map: BTreeMap<NormalizedFactRef, RuntimeObject> = BTreeMap::new();
        for entry in &self.facts {
            facts_map.insert(
                entry.target.normalize_nfc(),
                normalize_runtime_object(&entry.values)?,
            );
        }
        let mut links_map: BTreeMap<(LinkId, NormalizedFactRef, NormalizedFactRef), ()> = self
            .links
            .iter()
            .map(|entry| {
                (
                    (
                        LinkId(nfc(entry.link_id.as_str())),
                        entry.from.normalize_nfc(),
                        entry.to.normalize_nfc(),
                    ),
                    (),
                )
            })
            .collect();
        let mut markings_map: BTreeMap<(NormalizedFactRef, Option<PropertyId>, MarkingId), ()> =
            BTreeMap::new();
        for entry in &self.markings {
            let prop = match &entry.property {
                Some(p) => {
                    let prop_nfc = nfc(p.as_str());
                    if is_forbidden_storage_key(&prop_nfc) {
                        return Err(LogicalStateError::ForbiddenStorageKey { key: prop_nfc });
                    }
                    Some(PropertyId(prop_nfc))
                }
                None => None,
            };
            markings_map.insert(
                (
                    entry.target.normalize_nfc(),
                    prop,
                    MarkingId(nfc(entry.marking_id.as_str())),
                ),
                (),
            );
        }
        let mut claims_map: BTreeMap<(NormalizedFactRef, String), String> = self
            .consumed_claims
            .iter()
            .map(|entry| {
                (
                    (entry.target.normalize_nfc(), nfc(&entry.claim_id)),
                    nfc(&entry.mode),
                )
            })
            .collect();
        let mut quantities_map: BTreeMap<
            (NormalizedFactRef, String, PropertyId, Option<String>),
            Decimal,
        > = BTreeMap::new();
        for entry in &self.quantities {
            let prop_nfc = nfc(entry.property.as_str());
            if is_forbidden_storage_key(&prop_nfc) {
                return Err(LogicalStateError::ForbiddenStorageKey { key: prop_nfc });
            }
            quantities_map.insert(
                (
                    entry.target.normalize_nfc(),
                    nfc(&entry.pool_id),
                    PropertyId(prop_nfc),
                    entry.unit.as_deref().map(nfc),
                ),
                entry.amount,
            );
        }
        let mut timers_map: BTreeMap<(NormalizedFactRef, String), (Option<UtcTimestamp>, String)> =
            BTreeMap::new();
        for entry in &self.timers {
            if let Some(due_at) = &entry.due_at_utc {
                check_utc_timestamp(due_at.as_str())?;
            }
            timers_map.insert(
                (entry.target.normalize_nfc(), nfc(&entry.timer_id)),
                (entry.due_at_utc.clone(), nfc(&entry.action_id)),
            );
        }
        let mut outbox_intents: BTreeMap<String, LogicalStateOutbox> = BTreeMap::new();
        for (k, v) in &self.outbox_intents {
            let intent_id = nfc(k);
            if is_forbidden_storage_key(&intent_id) {
                return Err(LogicalStateError::ForbiddenStorageKey { key: intent_id });
            }
            outbox_intents.insert(
                intent_id,
                LogicalStateOutbox {
                    target: v.target.normalize_nfc(),
                    connector_id: nfc(&v.connector_id),
                    payload_digest: v.payload_digest.clone(),
                },
            );
        }
        let mut definitions: BTreeMap<String, LogicalStateDefinition> = BTreeMap::new();
        for (k, v) in &self.definitions {
            let permanent_id = nfc(k);
            if is_forbidden_storage_key(&permanent_id) {
                return Err(LogicalStateError::ForbiddenStorageKey { key: permanent_id });
            }
            definitions.insert(
                permanent_id,
                LogicalStateDefinition {
                    kind: v.kind.clone(),
                    version: nfc(&v.version),
                    definition_content_hash: v.definition_content_hash.clone(),
                    model_hash: v.model_hash.clone(),
                },
            );
        }
        let mut receipts: BTreeMap<String, LogicalStateReceipt> = BTreeMap::new();
        for (k, v) in &self.receipts {
            let receipt_id = nfc(k);
            if is_forbidden_storage_key(&receipt_id) {
                return Err(LogicalStateError::ForbiddenStorageKey { key: receipt_id });
            }
            receipts.insert(
                receipt_id,
                LogicalStateReceipt {
                    receipt_digest: v.receipt_digest.clone(),
                    action_id: nfc(&v.action_id),
                },
            );
        }

        for fact in &effect.facts {
            let target = fact.target.normalize_nfc();
            match fact.op {
                LogicalFactOp::Create => {
                    if fact.property.is_some() {
                        return Err(LogicalStateError::UnexpectedField {
                            op: "create",
                            field: "property",
                        });
                    }
                    if fact.value.is_some() {
                        return Err(LogicalStateError::UnexpectedField {
                            op: "create",
                            field: "value",
                        });
                    }
                    if fact.lifecycle.is_some() {
                        return Err(LogicalStateError::UnexpectedField {
                            op: "create",
                            field: "lifecycle",
                        });
                    }
                    if fact.transition.is_some() {
                        return Err(LogicalStateError::UnexpectedField {
                            op: "create",
                            field: "transition",
                        });
                    }
                    let values = fact
                        .values
                        .as_ref()
                        .ok_or(LogicalStateError::MissingField {
                            op: "create",
                            field: "values",
                        })?;
                    facts_map.insert(target, normalize_runtime_object(values)?);
                }
                LogicalFactOp::Set => {
                    if fact.values.is_some() {
                        return Err(LogicalStateError::UnexpectedField {
                            op: "set",
                            field: "values",
                        });
                    }
                    if fact.lifecycle.is_some() {
                        return Err(LogicalStateError::UnexpectedField {
                            op: "set",
                            field: "lifecycle",
                        });
                    }
                    if fact.transition.is_some() {
                        return Err(LogicalStateError::UnexpectedField {
                            op: "set",
                            field: "transition",
                        });
                    }
                    let prop = fact
                        .property
                        .as_ref()
                        .ok_or(LogicalStateError::MissingField {
                            op: "set",
                            field: "property",
                        })?;
                    let prop_nfc = nfc(prop.as_str());
                    if is_forbidden_storage_key(&prop_nfc) {
                        return Err(LogicalStateError::ForbiddenStorageKey { key: prop_nfc });
                    }
                    let value = fact.value.as_ref().ok_or(LogicalStateError::MissingField {
                        op: "set",
                        field: "value",
                    })?;
                    let clean_value = normalize_runtime_value(value)?;
                    facts_map
                        .entry(target)
                        .or_default()
                        .insert(prop_nfc, clean_value);
                }
                LogicalFactOp::Delete => {
                    if fact.property.is_some() {
                        return Err(LogicalStateError::UnexpectedField {
                            op: "delete",
                            field: "property",
                        });
                    }
                    if fact.value.is_some() {
                        return Err(LogicalStateError::UnexpectedField {
                            op: "delete",
                            field: "value",
                        });
                    }
                    if fact.values.is_some() {
                        return Err(LogicalStateError::UnexpectedField {
                            op: "delete",
                            field: "values",
                        });
                    }
                    if fact.lifecycle.is_some() {
                        return Err(LogicalStateError::UnexpectedField {
                            op: "delete",
                            field: "lifecycle",
                        });
                    }
                    if fact.transition.is_some() {
                        return Err(LogicalStateError::UnexpectedField {
                            op: "delete",
                            field: "transition",
                        });
                    }
                    facts_map.remove(&target);
                }
                LogicalFactOp::Transition => {
                    if fact.property.is_some() {
                        return Err(LogicalStateError::UnexpectedField {
                            op: "transition",
                            field: "property",
                        });
                    }
                    if fact.value.is_some() {
                        return Err(LogicalStateError::UnexpectedField {
                            op: "transition",
                            field: "value",
                        });
                    }
                    if fact.values.is_some() {
                        return Err(LogicalStateError::UnexpectedField {
                            op: "transition",
                            field: "values",
                        });
                    }
                    let lifecycle =
                        fact.lifecycle
                            .as_ref()
                            .ok_or(LogicalStateError::MissingField {
                                op: "transition",
                                field: "lifecycle",
                            })?;
                    let lifecycle_nfc = nfc(lifecycle.as_str());
                    if is_forbidden_storage_key(&lifecycle_nfc) {
                        return Err(LogicalStateError::ForbiddenStorageKey { key: lifecycle_nfc });
                    }
                    let transition =
                        fact.transition
                            .as_ref()
                            .ok_or(LogicalStateError::MissingField {
                                op: "transition",
                                field: "transition",
                            })?;
                    facts_map.entry(target).or_default().insert(
                        lifecycle_nfc,
                        RuntimeValue::String(nfc(transition.as_str())),
                    );
                }
            }
        }

        for link in &effect.links {
            let key = (
                LinkId(nfc(link.link_id.as_str())),
                link.from.normalize_nfc(),
                link.to.normalize_nfc(),
            );
            match link.op {
                LogicalLinkOp::Create => {
                    links_map.insert(key, ());
                }
                LogicalLinkOp::Delete => {
                    links_map.remove(&key);
                }
            }
        }

        for mark in &effect.markings {
            let key = (
                mark.target.normalize_nfc(),
                mark.property.as_ref().map(|p| PropertyId(nfc(p.as_str()))),
                MarkingId(nfc(mark.marking_id.as_str())),
            );
            match mark.op {
                LogicalMarkingOp::Apply => {
                    markings_map.insert(key, ());
                }
                LogicalMarkingOp::Revoke => {
                    markings_map.remove(&key);
                }
            }
        }

        for claim in &effect.consumed_claims {
            claims_map.insert(
                (claim.target.normalize_nfc(), nfc(&claim.claim_id)),
                nfc(&claim.mode),
            );
        }

        for qty in &effect.quantity_deltas {
            let pool_id = nfc(&qty.pool_id);
            let property = PropertyId(nfc(qty.property.as_str()));
            let key = (
                qty.target.normalize_nfc(),
                pool_id.clone(),
                property.clone(),
                qty.unit.as_deref().map(nfc),
            );
            let current = quantities_map.get(&key).copied().unwrap_or(Decimal::ZERO);
            let updated = current.checked_add(qty.delta).ok_or_else(|| {
                LogicalStateError::QuantityOverflow {
                    pool_id,
                    property: property.as_str().to_owned(),
                }
            })?;
            quantities_map.insert(key, updated);
        }

        for timer in &effect.timers {
            let key = (timer.target.normalize_nfc(), nfc(&timer.timer_id));
            match timer.op {
                LogicalTimerOp::Schedule => {
                    if timer.due_at_utc.is_none() {
                        return Err(LogicalStateError::MissingField {
                            op: "schedule",
                            field: "dueAtUtc",
                        });
                    }
                    timers_map.insert(key, (timer.due_at_utc.clone(), nfc(&timer.action_id)));
                }
                LogicalTimerOp::Cancel | LogicalTimerOp::Fire => {
                    timers_map.remove(&key);
                }
            }
        }

        for outbox in &effect.outbox_intents {
            outbox_intents.insert(
                nfc(&outbox.intent_id),
                LogicalStateOutbox {
                    target: outbox.target.normalize_nfc(),
                    connector_id: nfc(&outbox.connector_id),
                    payload_digest: outbox.payload_digest.clone(),
                },
            );
        }

        for defn in &effect.definitions {
            definitions.insert(
                nfc(&defn.permanent_id),
                LogicalStateDefinition {
                    kind: defn.kind.clone(),
                    version: nfc(&defn.version),
                    definition_content_hash: defn.definition_content_hash.clone(),
                    model_hash: defn.model_hash.clone(),
                },
            );
        }

        for rcpt in &effect.receipts {
            receipts.insert(
                nfc(&rcpt.receipt_id),
                LogicalStateReceipt {
                    receipt_digest: rcpt.receipt_digest.clone(),
                    action_id: nfc(&rcpt.action_id),
                },
            );
        }

        Ok(Self {
            facts: facts_map
                .into_iter()
                .map(|(target, values)| LogicalStateFactEntry { target, values })
                .collect(),
            links: links_map
                .into_keys()
                .map(|(link_id, from, to)| LogicalStateLink { link_id, from, to })
                .collect(),
            markings: markings_map
                .into_keys()
                .map(|(target, property, marking_id)| LogicalStateMarkingEntry {
                    target,
                    property,
                    marking_id,
                })
                .collect(),
            consumed_claims: claims_map
                .into_iter()
                .map(|((target, claim_id), mode)| LogicalStateClaimEntry {
                    target,
                    claim_id,
                    mode,
                })
                .collect(),
            quantities: quantities_map
                .into_iter()
                .map(
                    |((target, pool_id, property, unit), amount)| LogicalStateQuantityEntry {
                        target,
                        pool_id,
                        property,
                        unit,
                        amount,
                    },
                )
                .collect(),
            timers: timers_map
                .into_iter()
                .map(
                    |((target, timer_id), (due_at_utc, action_id))| LogicalStateTimerEntry {
                        target,
                        timer_id,
                        due_at_utc,
                        action_id,
                    },
                )
                .collect(),
            outbox_intents,
            definitions,
            receipts,
        })
    }

    pub fn compute_state_root(&self) -> Result<String, CanonicalJsonError> {
        canonical_commitment_hex(DOMAIN_STATE_ROOT, self)
    }
}

#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CommitEnvelopeV2 {
    pub format: String,
    pub cell_id: CellId,
    pub epoch: u64,
    pub generation: u64,
    pub commit_seq: u64,
    pub prev_commit_hash: String,
    pub model_hash: String,
    pub effect_digest: String,
    pub state_root: String,
    #[serde(deserialize_with = "required_nullable")]
    pub receipt_digest: Option<String>,
    #[serde(deserialize_with = "required_nullable")]
    pub migration_digest: Option<String>,
    #[serde(deserialize_with = "required_nullable")]
    pub change_id: Option<String>,
    #[serde(deserialize_with = "required_nullable")]
    pub intent_digest: Option<String>,
    #[serde(deserialize_with = "required_nullable")]
    pub authority_digest: Option<String>,
    #[serde(deserialize_with = "required_nullable")]
    pub trace_digest: Option<String>,
    #[serde(deserialize_with = "required_nullable")]
    pub decision_input_digest: Option<String>,
    pub recorded_at_utc: UtcTimestamp,
}

impl CommitEnvelopeV2 {
    pub fn commit_hash(&self) -> Result<String, LogicalStateError> {
        let domain = match self.format.as_str() {
            FORMAT_TAG => DOMAIN_COMMIT_ENVELOPE_V2,
            FORMAT_TAG_NEXT => DOMAIN_COMMIT_ENVELOPE_NEXT,
            other => {
                return Err(LogicalStateError::UnsupportedFormat {
                    format: other.to_owned(),
                });
            }
        };
        check_utc_timestamp(self.recorded_at_utc.as_str())?;
        canonical_commitment_hex(domain, self)
            .map_err(|err| LogicalStateError::CanonicalJson(err.to_string()))
    }
}

#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NormalizedReceiptCore {
    pub format: String,
    pub receipt_id: String,
    pub cell_id: CellId,
    pub epoch: u64,
    pub generation: u64,
    pub commit_seq: u64,
    pub action_id: String,
    pub subject: NormalizedFactRef,
    pub model_hash: String,
    pub effect_digest: String,
    #[serde(deserialize_with = "required_nullable")]
    pub change_id: Option<String>,
    #[serde(deserialize_with = "required_nullable")]
    pub intent_digest: Option<String>,
    #[serde(deserialize_with = "required_nullable")]
    pub authority_digest: Option<String>,
    #[serde(deserialize_with = "required_nullable")]
    pub trace_digest: Option<String>,
    pub recorded_at_utc: UtcTimestamp,
}

#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReceiptEnvelopeV2 {
    pub format: String,
    pub receipt_id: String,
    pub cell_id: CellId,
    pub epoch: u64,
    pub generation: u64,
    pub commit_seq: u64,
    pub commit_hash: String,
    pub action_id: String,
    pub subject: QualifiedFactRef,
    pub model_hash: String,
    pub effect_digest: String,
    #[serde(deserialize_with = "required_nullable")]
    pub change_id: Option<String>,
    #[serde(deserialize_with = "required_nullable")]
    pub intent_digest: Option<String>,
    #[serde(deserialize_with = "required_nullable")]
    pub authority_digest: Option<String>,
    #[serde(deserialize_with = "required_nullable")]
    pub trace_digest: Option<String>,
    pub recorded_at_utc: UtcTimestamp,
}

impl ReceiptEnvelopeV2 {
    #[must_use]
    pub fn normalized_core(&self) -> NormalizedReceiptCore {
        NormalizedReceiptCore {
            format: self.format.clone(),
            receipt_id: nfc(&self.receipt_id),
            cell_id: self.cell_id.clone(),
            epoch: self.epoch,
            generation: self.generation,
            commit_seq: self.commit_seq,
            action_id: nfc(&self.action_id),
            subject: self.subject.normalize_for_hash(&self.cell_id),
            model_hash: self.model_hash.clone(),
            effect_digest: self.effect_digest.clone(),
            change_id: self.change_id.as_deref().map(nfc),
            intent_digest: self.intent_digest.clone(),
            authority_digest: self.authority_digest.clone(),
            trace_digest: self.trace_digest.clone(),
            recorded_at_utc: self.recorded_at_utc.clone(),
        }
    }

    pub fn check_forbidden_keys(&self) -> Result<(), LogicalStateError> {
        check_v2_format(&self.format)?;
        let receipt_id = nfc(&self.receipt_id);
        if is_forbidden_storage_key(&receipt_id) {
            return Err(LogicalStateError::ForbiddenStorageKey { key: receipt_id });
        }
        check_utc_timestamp(self.recorded_at_utc.as_str())?;
        Ok(())
    }

    pub fn core_digest(&self) -> Result<String, LogicalStateError> {
        self.check_forbidden_keys()?;
        let core = self.normalized_core();
        canonical_commitment_hex(DOMAIN_RECEIPT_V2, &core)
            .map_err(|err| LogicalStateError::CanonicalJson(err.to_string()))
    }

    #[must_use]
    pub fn normalize_for_hash(&self) -> NormalizedReceiptEnvelopeV2 {
        NormalizedReceiptEnvelopeV2 {
            format: self.format.clone(),
            receipt_id: nfc(&self.receipt_id),
            cell_id: self.cell_id.clone(),
            epoch: self.epoch,
            generation: self.generation,
            commit_seq: self.commit_seq,
            commit_hash: self.commit_hash.clone(),
            action_id: nfc(&self.action_id),
            subject: self.subject.normalize_for_hash(&self.cell_id),
            model_hash: self.model_hash.clone(),
            effect_digest: self.effect_digest.clone(),
            change_id: self.change_id.as_deref().map(nfc),
            intent_digest: self.intent_digest.clone(),
            authority_digest: self.authority_digest.clone(),
            trace_digest: self.trace_digest.clone(),
            recorded_at_utc: self.recorded_at_utc.clone(),
        }
    }

    pub fn receipt_hash(&self) -> Result<String, LogicalStateError> {
        self.check_forbidden_keys()?;
        let normalized = self.normalize_for_hash();
        canonical_commitment_hex(DOMAIN_RECEIPT_ENVELOPE_V2, &normalized)
            .map_err(|err| LogicalStateError::CanonicalJson(err.to_string()))
    }
}

#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NormalizedReceiptEnvelopeV2 {
    pub format: String,
    pub receipt_id: String,
    pub cell_id: CellId,
    pub epoch: u64,
    pub generation: u64,
    pub commit_seq: u64,
    pub commit_hash: String,
    pub action_id: String,
    pub subject: NormalizedFactRef,
    pub model_hash: String,
    pub effect_digest: String,
    #[serde(deserialize_with = "required_nullable")]
    pub change_id: Option<String>,
    #[serde(deserialize_with = "required_nullable")]
    pub intent_digest: Option<String>,
    #[serde(deserialize_with = "required_nullable")]
    pub authority_digest: Option<String>,
    #[serde(deserialize_with = "required_nullable")]
    pub trace_digest: Option<String>,
    pub recorded_at_utc: UtcTimestamp,
}
