mod checked;
#[allow(
    unreachable_pub,
    reason = "Verus needs a public type for the open specification; the module stays crate-private"
)]
pub(crate) mod decision;
pub use checked::CheckedBatch;

#[cfg(test)]
pub(crate) fn probe_batch_admission(
    submitted: &CommitBatch,
    ops: CommitBatch,
    proof: Option<crate::host::VerifiedSubmission>,
    base: u64,
) -> Result<(), CellError> {
    let (origin, evidence) = match proof {
        Some(proof) => (
            CommitOrigin::Host {
                settlement: None,
                auto_fence: false,
                link_reads: &[],
            },
            checked::Evidence::Submitted(proof),
        ),
        None => (CommitOrigin::Current, checked::Evidence::Internal),
    };
    CheckedBatch::verify(origin, submitted, ops, base, evidence, BTreeSet::new()).map(drop)
}
pub(crate) use checked::{KeptValues, WritePermit};
mod copied_values;
pub(crate) mod guest;
mod held_records;
mod held_texts;
mod install;
mod marking_changes;
mod optional_fields;
mod system_write;

pub use copied_values::{CopiedMarkings, EarlierSet, FlowWalk, NewlyMarked};
pub use held_records::{HeldRecords, HeldSoFar};
pub use held_texts::HeldTexts;
pub(crate) use install::preflight_definition_install;
pub use install::{DefinitionSnapshot, readable_dates};
pub use marking_changes::{DroppedMarking, MOST_LINKS_COUNTED, MarkingChanges, SavesGoal};
pub(crate) use marking_changes::{EarlierMarkings, definitions_in_force, last_version};
pub(crate) use marking_changes::{
    active_model, links_marked_by_this_release, markings_to_state_again,
};
use marking_changes::{check_returning_types, marked_after_saving};
pub(crate) use optional_fields::is_zero;
pub use optional_fields::{
    AtomicBackfillSpan, QuantityIntentPin, ReceiptQuantityRequests, ReceiptQuantityResults,
};
pub(crate) use system_write::{At, SystemWrite};

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
#[cfg(feature = "native")]
use std::path::Path;
use std::sync::{Arc, Mutex};

use norn_ir::{FactChange, RuntimeValue as Value};
use serde::{Deserialize, Serialize};
#[cfg(feature = "native")]
use tokio::sync::Notify;

use crate::codec::{canonical_json, hash_json};
#[cfg(feature = "native")]
use crate::engine::NativeEngine;
use crate::engine::{DefaultEngine, SqlEngine, SqlValue, params};
use crate::engine_release::{
    JOINED_MARKINGS_VERSION, KEPT_VALUES_VERSION, LINK_ORDER_VERSION, MEMBERSHIP_VERSION,
    OPENED_REPORTS_VERSION, RESULT_SOURCES_VERSION,
};
use crate::error::CellError;
use crate::export_journal;
use crate::model::{Model, ModelDefinitionSnapshot};
use crate::read::{
    HostReader, LedgerHead, active_definition_version, definition_by_version, next, receipt_by_key,
    to_i64, to_u64, validate_active_definition_pointer,
};
use crate::system::{
    DEFINITION_ACTIVE, DEFINITION_ADMISSION_RECEIPT, DEFINITION_REGISTRY, DEFINITION_VERSION,
    INBOX, LEGACY_STORE_FORMAT, MARKING_ADOPTION_META, MARKING_CURRENT, MARKING_VERSION, META,
    STORE_FORMAT,
};
use crate::write::Writer;

pub const MAIN_WORLD: &str = "main";
pub const DEFAULT_CACHE_KIB: u32 = 2_000;
pub const MAX_OBSERVATION_BYTES: usize = 2 * 1024 * 1024;

#[allow(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde skip_serializing_if requires &bool"
)]
fn is_false(value: &bool) -> bool {
    !value
}

macro_rules! store_dto {
    ($(
        $(#[derive($($extra:path),*)])?
        $(#[serde($($smeta:meta),*)])?
        pub struct $name:ident {
            $($(#[$fmeta:meta])* pub $field:ident : $ty:ty),* $(,)?
        }
    )*) => {
        $(
            #[derive(Debug, Clone, PartialEq, Serialize, Deserialize $(, $($extra),*)?)]
            #[serde(rename_all = "camelCase" $(, $($smeta),*)?)]
            pub struct $name { $($(#[$fmeta])* pub $field: $ty,)* }
        )*
    };
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum JournalMode {
    Delete,
    #[default]
    Wal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct StoreOptions {
    pub journal_mode: JournalMode,
    pub cache_pages: Option<u32>,
    pub checkpoint_key: Option<crate::open_checkpoint::CheckpointKey>,
    pub payload_limit: crate::PayloadLimit,
}

store_dto! {
    #[derive(Eq)]
    #[serde(deny_unknown_fields)]
    pub struct InstalledDefinitionSet {
        pub version: u64, pub receipt_sha256: String,
        #[serde(default, skip_serializing_if = "Option::is_none")] pub admission_receipt: Option<String>,
        pub canonical_set: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")] pub registry: Vec<String>,
        pub model_hash: String, pub ddl_hash: String, pub installed_at: u64, pub commit_seq: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")] pub layout: Option<String>,
        #[serde(default, skip_serializing_if = "is_zero")] pub layout_revision: u64,
    }
    #[serde(deny_unknown_fields)]
    pub struct InstalledDefinitionInput {
        pub canonical_set: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")] pub registry: Vec<String>,
        pub receipt_sha256: String,
        #[serde(default, skip_serializing_if = "Option::is_none")] pub admission_receipt: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")] pub readmission: Option<DefinitionReadmission>,
        pub diff: serde_json::Value, pub installed_at: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")] pub layout: Option<String>,
    }
    #[derive(Eq)]
    #[serde(deny_unknown_fields)]
    pub struct DefinitionReadmission {
        pub previous_receipt_sha256: String, pub previous_checker_version: String,
        pub previous_expr_profile: String, pub checker_version: String, pub expr_profile: String,
        #[serde(default, skip_serializing_if = "is_false")] pub layout_migration: bool,
    }
    #[serde(deny_unknown_fields)]
    pub struct DefinitionInstallRecord {
        pub installed: InstalledDefinitionSet, pub model: ModelDefinitionSnapshot,
        pub diff: serde_json::Value,
        #[serde(default, skip_serializing_if = "Option::is_none")] pub readmission: Option<DefinitionReadmission>,
        #[serde(default, skip_serializing_if = "Option::is_none")] pub retained: Option<crate::retained::RetainedDefinitionChange>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")] pub riding: Vec<crate::retained::RetainedDefinitionChange>,
    }
    #[derive(Eq)]
    #[serde(deny_unknown_fields)]
    pub struct LinkedRow {
        pub object_type: String, pub link: String, pub source: String,
        pub target_type: String, pub target: String, pub version: u64,
    }
    pub struct OutboxCommand {
        #[serde(default, skip_serializing_if = "Option::is_none")] pub enqueue_position: Option<u64>,
        pub command_id: String, pub generation: u64, pub idempotency_key: String,
        pub deadline: Option<u64>, pub command: Value,
    }
    pub struct TimerEntry { pub timer_id: String, pub due: u64, pub timer: Value }
    #[derive(Default)]
    pub struct CommitBatch {
        pub world: String, pub scope: String, pub logical_time: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")] pub idempotency_key: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")] pub consumes: Option<Consumption>,
        #[serde(default, skip_serializing_if = "Option::is_none")] pub quantity: Option<QuantityBatch<norn_ir::quantity_ledger::QuantityRequest>>,
        #[serde(default, skip_serializing_if = "QuantityIntentPin::is_none")] pub quantity_intent: QuantityIntentPin,
        #[serde(default)] pub writes: Vec<FactWriteRow>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")] pub marking_reads: Vec<norn_kernel::FactExpectation>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")] pub marking_reference_reads: Vec<norn_kernel::FactExpectation>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")] pub marking_property_reads: Vec<(norn_kernel::FactExpectation, Vec<String>)>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")] pub marking_write_reads: Vec<WriteRead>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")] pub marking_predicate_reads: Vec<(norn_ir::ObjectTypeName, Vec<String>)>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")] pub marking_historical_reads: Vec<norn_kernel::FactExpectation>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")] pub marking_derived_properties: Vec<(norn_kernel::FactKey, Vec<String>)>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")] pub marking_value_reads: Vec<norn_kernel::FactExpectation>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")] pub marking_events: Vec<u64>,
        #[serde(default, skip_serializing_if = "BTreeSet::is_empty")] pub marking_action_call_labels: BTreeSet<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")] pub result_sources: Option<norn_kernel::action_commit::v2_exec::ResultSources>,
        #[serde(default)] pub facts: Vec<FactChange>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")] pub marking_declassifications: Vec<MarkingDeclassification>,
        #[serde(default)] pub links: Vec<LinkChange>,
        #[serde(default)] pub events: Vec<Value>,
        #[serde(default)] pub effects: Vec<EffectRow>,
    }
    #[derive(Eq)]
    #[serde(deny_unknown_fields)]
    pub struct MarkingDeclassification {
        pub object_type: String, pub key: String, pub property: String,
        pub expected_version: u64, pub markings: Vec<String>, pub actor: String, pub reason: String,
    }
    #[derive(Eq)]
    #[serde(deny_unknown_fields)]
    pub struct MarkingReveal {
        pub object_type: String, pub key: String, pub property: String,
        pub version: u64, pub markings: Vec<String>, pub actor: String, pub purpose: String,
        #[serde(default, skip_serializing_if = "Option::is_none")] pub revealed_at: Option<u64>,
    }
    #[derive(Eq)]
    #[serde(deny_unknown_fields)]
    pub struct OpenedReport {
        pub view_id: String, pub limit: u32,
        #[serde(default, skip_serializing_if = "Vec::is_empty")] pub key_fields: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")] pub found: Option<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")] pub markings: Vec<String>,
    }
    #[derive(Eq)]
    #[serde(deny_unknown_fields)]
    pub struct OpenedReports {
        pub reports: Vec<OpenedReport>, pub snapshot_version: u64,
        pub actor: String, pub purpose: String, pub revealed_at: u64,
    }
    #[derive(Eq)]
    #[serde(deny_unknown_fields)]
    pub struct EmergencyAccess {
        pub person: String, pub operator: String, pub reason: String,
        pub from: u64, pub until: u64,
    }
    #[derive(Eq)]
    #[serde(deny_unknown_fields)]
    pub struct SignInsEnded {
        pub person: String, pub operator: String, pub reason: String,
        pub at_secs: u64, pub revocation_epoch: u64,
    }
    #[derive(Eq)]
    #[serde(deny_unknown_fields)]
    pub struct RefusedAcceptance {
        pub action_id: String, pub object_type: String, pub key: String,
        pub version: u64, pub actor: String,
    }
    #[derive(Eq)]
    #[serde(deny_unknown_fields)]
    pub struct WrittenRow {
        pub object_type: String, pub key: String, pub version: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")] pub snapshot_sha256: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")] pub fork_world: Option<String>,
    }
    #[derive(Eq)]
    #[serde(deny_unknown_fields)]
    pub struct ReceiptBody {
        pub commit_seq: u64,
        #[serde(default, skip_serializing_if = "is_zero")] pub definitions_version: u64,
        pub world: String, pub logical_time: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")] pub idempotency_key: Option<String>,
        pub request_hash: String,
        #[serde(default, skip_serializing_if = "ReceiptQuantityRequests::is_none")] pub quantity: ReceiptQuantityRequests,
        #[serde(default, skip_serializing_if = "ReceiptQuantityResults::is_none")] pub quantity_result: ReceiptQuantityResults,
        #[serde(default, skip_serializing_if = "QuantityIntentPin::is_none")] pub quantity_intent: QuantityIntentPin,
        #[serde(default, skip_serializing_if = "Option::is_none")] pub consumed: Option<Consumption>,
        pub written: Vec<WrittenRow>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")] pub linked: Vec<LinkedRow>,
        pub first_event_seq: u64, pub event_count: u64, pub ledger_head: String,
        pub enqueued: Vec<String>, pub scheduled: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")] pub fork_pin: Option<crate::fork::ForkPin>,
        #[serde(default, skip_serializing_if = "AtomicBackfillSpan::is_none_ref")] pub atomic_through: AtomicBackfillSpan,
    }
    #[derive(Eq)]
    #[serde(deny_unknown_fields)]
    pub struct Receipt { pub body: ReceiptBody, pub hash: String }
}

pub type WriteRead = (
    norn_kernel::FactKey,
    String,
    Vec<(norn_kernel::FactExpectation, Vec<String>)>,
);

macro_rules! store_enum {
    ($( pub enum $name:ident { $( $var:ident { $( $(#[$fm:meta])* $f:ident : $t:ty ),* $(,)? } ),* $(,)? } )*) => {$(
        #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
        #[serde(rename_all = "snake_case", rename_all_fields = "camelCase")]
        pub enum $name { $( $var { $( $(#[$fm])* $f: $t ),* } ),* }
    )*};
}

store_enum! {
    pub enum FactWriteRow {
        Put { object_type: String, key: String, values: BTreeMap<String, Value> },
        Delete { object_type: String, key: String },
    }
    pub enum LinkChange {
        Add {
            object_type: String, link: String, source: String, target: String,
            #[serde(default)] values: BTreeMap<String, Value>,
            #[serde(default, skip_serializing_if = "Option::is_none")] target_type: Option<String>,
        },
        Remove {
            object_type: String, link: String, source: String, target: String,
            #[serde(default, skip_serializing_if = "Option::is_none")] target_type: Option<String>,
        },
    }
    pub enum EffectRow {
        Enqueue { command: OutboxCommand },
        ClaimPerform { command_id: String, generation: u64 },
        ReconcileOutbox {
            command_id: String, generation: u64,
            decision: norn_kernel::world::outbox_ledger::ReconciliationDecision,
            #[serde(default, skip_serializing_if = "Option::is_none")] confirmed_outcome: Option<Value>,
            #[serde(default, skip_serializing_if = "Option::is_none")] fenced_at: Option<u64>,
        },
        RecordCompensation {
            command_id: String, generation: u64, ok: bool,
            #[serde(default, skip_serializing_if = "Option::is_none")] fenced_at: Option<u64>,
        },
        RecordLateOutcome { command_id: String, proof: norn_kernel::world::outbox_ledger::DispatchProof, ok: bool, outcome: Value },
        Schedule { timer: TimerEntry },
        CancelTimer { timer_id: String },
    }
}

impl FactWriteRow {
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

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum Consumption {
    Timer { timer_id: String, incarnation: u64 },
    Result { command_id: String, generation: u64 },
    Observation { observation_id: String },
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

fn tagged_event<T: Serialize>(kind: &'static str, body: &T) -> Result<Value, CellError> {
    #[derive(Serialize)]
    struct Event<'a, T: Serialize> {
        #[serde(rename = "type")]
        kind: &'static str,
        #[serde(flatten)]
        body: &'a T,
    }
    norn_ir::runtime::encode(&Event { kind, body }).map_err(CellError::Encoding)
}

impl MarkingDeclassification {
    pub fn ledger_event(&self) -> Result<Value, CellError> {
        tagged_event("marking.declassified", self)
    }
}

impl MarkingReveal {
    pub fn ledger_event(&self) -> Result<Value, CellError> {
        tagged_event("marking.revealed", self)
    }

    #[must_use]
    pub fn from_ledger_event(event: &Value) -> Option<Self> {
        let mut fields = event.as_object()?.clone();
        if fields.remove("type")?.as_str() != Some("marking.revealed") {
            return None;
        }
        norn_ir::runtime::decode(&Value::Object(fields)).ok()
    }
}

const REPORTS_OPENED: &str = "reports.revealed";

impl OpenedReports {
    pub fn ledger_event(&self) -> Result<Value, CellError> {
        tagged_event(REPORTS_OPENED, self)
    }

    fn records(event: &Value) -> bool {
        let kind = event.as_object().and_then(|fields| fields.get("type"));
        kind.and_then(Value::as_str) == Some(REPORTS_OPENED)
    }

    #[must_use]
    pub fn from_ledger_event(event: &Value) -> Option<Self> {
        if !Self::records(event) {
            return None;
        }
        let mut fields = event.as_object()?.clone();
        fields.remove("type");
        norn_ir::runtime::decode(&Value::Object(fields)).ok()
    }
}

const EMERGENCY_ACCESS: &str = "access.emergency";

impl EmergencyAccess {
    pub fn ledger_event(&self) -> Result<Value, CellError> {
        tagged_event(EMERGENCY_ACCESS, self)
    }

    #[must_use]
    pub fn from_ledger_event(event: &Value) -> Option<Self> {
        let mut fields = event.as_object()?.clone();
        if fields.remove("type")?.as_str() != Some(EMERGENCY_ACCESS) {
            return None;
        }
        norn_ir::runtime::decode(&Value::Object(fields)).ok()
    }
}

pub(crate) const SIGN_INS_ENDED: &str = "access.sign_ins_ended";

impl SignInsEnded {
    pub fn ledger_event(&self) -> Result<Value, CellError> {
        tagged_event(SIGN_INS_ENDED, self)
    }

    #[must_use]
    pub fn from_ledger_event(event: &Value) -> Option<Self> {
        let mut fields = event.as_object()?.clone();
        if fields.remove("type")?.as_str() != Some(SIGN_INS_ENDED) {
            return None;
        }
        norn_ir::runtime::decode(&Value::Object(fields)).ok()
    }
}

impl RefusedAcceptance {
    pub fn ledger_event(&self) -> Result<Value, CellError> {
        tagged_event("review.acceptance_refused", self)
    }
}

impl WrittenRow {
    pub(crate) const fn new(object_type: String, key: String, version: u64) -> Self {
        Self {
            object_type,
            key,
            version,
            snapshot_sha256: None,
            fork_world: None,
        }
    }
}

macro_rules! store_meta_types { ($($item:item)*) => {$($item)*}; }

store_meta_types! {
    #[derive(Debug, Clone, PartialEq, Eq)] pub struct QuantityBatch<T>(pub Vec<T>);
    #[derive(Debug, Clone, PartialEq, Eq)] pub enum CommitOutcome { Committed(Receipt), Replayed(Receipt) }
    #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
    pub enum CommitPoint { Begun, FactsApplied, LinksApplied, EventsAppended, EffectsEnqueued, ReceiptWritten, Committed }
    #[derive(Debug)] pub enum GuardedError<X> { Guard(X), Store(CellError) }
    impl<X> From<CellError> for GuardedError<X> { fn from(e: CellError) -> Self { Self::Store(e) } }
    #[cfg(feature = "native")] impl<X> From<rusqlite::Error> for GuardedError<X> { fn from(e: rusqlite::Error) -> Self { Self::Store(CellError::from(e)) } }
}

impl ReceiptBody {
    pub(crate) fn is_incomplete_atomic_frontier(&self) -> bool {
        self.atomic_through
            .as_option()
            .is_some_and(|through| self.commit_seq < through)
    }
}
impl CommitOutcome {
    #[must_use]
    pub const fn receipt(&self) -> &Receipt {
        match self {
            Self::Committed(receipt) | Self::Replayed(receipt) => receipt,
        }
    }
}
impl CommitPoint {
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

fn preflight_marking_definition_changes(
    previous: &Model,
    candidate: &Model,
) -> Result<(), CellError> {
    for old_type in previous.object_types() {
        let name = old_type.name.as_str();
        if !candidate.has_type(name) {
            continue;
        }
        let new = candidate.definition_markings(name)?;
        for (prop, old_markings) in previous.definition_markings(name)? {
            let new_markings = new.get(&prop).map_or_default(Vec::as_slice);
            for marking in &old_markings {
                if !new_markings.contains(marking)
                    && !previous.is_loose_marking(name, &prop, marking)
                {
                    return Err(CellError::DefinitionMigrationRefused(format!(
                        "install removes effective marking `{marking}` from `{name}.{prop}`; declassify the exact fact versions instead"
                    )));
                }
            }
        }
    }
    Ok(())
}

fn reveal_roles(artifacts: &[norn_ir::ArtifactEnvelope]) -> BTreeMap<String, BTreeSet<String>> {
    let mut roles = BTreeMap::<String, BTreeSet<String>>::new();
    for entry in artifacts
        .iter()
        .filter_map(|a| a.payload.as_object_map().get("markingReveals")?.as_array())
        .flatten()
        .filter_map(norn_ir::JsonValue::as_object)
    {
        if let (Some(m), Some(list)) = (
            entry.get("marking").and_then(norn_ir::JsonValue::as_str),
            entry.get("roles").and_then(norn_ir::JsonValue::as_array),
        ) {
            roles.entry(m.to_owned()).or_default().extend(
                list.iter()
                    .filter_map(norn_ir::JsonValue::as_str)
                    .map(str::to_owned),
            );
        }
    }
    roles
}

fn preflight_reveal_policy_changes<E: SqlEngine>(
    engine: &E,
    previous_model: &Model,
    candidate_model: &Model,
    previous: Option<&[norn_ir::ArtifactEnvelope]>,
    candidate: &[norn_ir::ArtifactEnvelope],
) -> Result<(), CellError> {
    let prior = previous
        .map(crate::observation_quality::fields)
        .transpose()?
        .unwrap_or_default();
    let next = crate::observation_quality::fields(candidate)?;
    let prior_effective = crate::observation_quality::effective_fields(previous_model, &prior);
    let next_effective = crate::observation_quality::effective_fields(candidate_model, &next);
    let loses_fields = |old: &crate::observation_quality::EvidenceFields,
                        new: &crate::observation_quality::EvidenceFields| {
        old.iter().any(|(ty, properties)| {
            new.get(ty)
                .is_none_or(|current| !properties.is_subset(current))
        })
    };
    if loses_fields(&prior, &next) || loses_fields(&prior_effective, &next_effective) {
        return Err(CellError::DefinitionMigrationRefused(
            "cannot remove the quarantine of a review evidence type".into(),
        ));
    }
    if let Some(prev) = previous {
        check_reveal_roles(previous_model, prev, candidate)?;
    }
    preflight_new_evidence_values(engine, previous_model, &prior_effective, next_effective)
}

const MAX_REVEAL_ASSIGNMENTS: usize = 4096;

enum RevealTarget {
    All,
    Specific(BTreeSet<String>),
}

struct RevealRuleClause {
    target: RevealTarget,
    role_clauses: Vec<BTreeSet<String>>,
}

impl RevealRuleClause {
    fn matches_marking(&self, marking: &str) -> bool {
        match &self.target {
            RevealTarget::All => true,
            RevealTarget::Specific(markings) => markings.contains(marking),
        }
    }
}

fn simplify_role_clauses(mut clauses: Vec<BTreeSet<String>>) -> Vec<BTreeSet<String>> {
    clauses.sort_by_key(BTreeSet::len);
    let mut kept: Vec<BTreeSet<String>> = Vec::with_capacity(clauses.len());
    for clause in clauses {
        if !kept.iter().any(|prior| prior.is_subset(&clause)) {
            kept.push(clause);
        }
    }
    kept
}

fn decode_active_reveal_rule(rule: &norn_ir::access::AccessRule) -> Option<RevealRuleClause> {
    if !rule
        .actions
        .iter()
        .any(|action| action == norn_ir::access::REVEAL_ACTION)
    {
        return None;
    }
    let mut marking_filter: Option<BTreeSet<String>> = None;
    let mut role_clauses: Vec<BTreeSet<String>> = Vec::new();
    for condition in &rule.all_of {
        match condition {
            norn_ir::access::AccessCondition::Role(cond) => {
                let set: BTreeSet<String> = cond.any_of.iter().cloned().collect();
                if set.is_empty() {
                    return None;
                }
                role_clauses.push(set);
            }
            norn_ir::access::AccessCondition::Marking(cond) => {
                let set: BTreeSet<String> = cond
                    .any_of
                    .iter()
                    .map(|id| id.as_str().to_owned())
                    .collect();
                let next = match marking_filter {
                    Some(existing) => existing.intersection(&set).cloned().collect(),
                    None => set,
                };
                if next.is_empty() {
                    return None;
                }
                marking_filter = Some(next);
            }
            norn_ir::access::AccessCondition::Rel(_)
            | norn_ir::access::AccessCondition::Context(_)
            | norn_ir::access::AccessCondition::Resource(_)
            | norn_ir::access::AccessCondition::Entitlement(_) => return None,
        }
    }
    let rt = rule.resource_type.as_str();
    let target = if rt == norn_ir::access::MARKING_RESOURCE_TYPE {
        let dims = &rule.scope.dimensions;
        let scope_ok = dims.contains(&norn_ir::access::ScopeDimension::Org)
            && dims.iter().all(|dim| {
                matches!(
                    dim,
                    norn_ir::access::ScopeDimension::Org
                        | norn_ir::access::ScopeDimension::Environment
                )
            });
        if !scope_ok || role_clauses.is_empty() {
            return None;
        }
        RevealTarget::Specific(marking_filter?)
    } else if rt == "*" {
        match marking_filter {
            Some(set) => RevealTarget::Specific(set),
            None => RevealTarget::All,
        }
    } else {
        if let Some(set) = &marking_filter
            && !set.contains(rt)
        {
            return None;
        }
        RevealTarget::Specific(BTreeSet::from([rt.to_owned()]))
    };
    Some(RevealRuleClause {
        target,
        role_clauses: simplify_role_clauses(role_clauses),
    })
}

fn access_reveal_rules(
    artifacts: &[norn_ir::ArtifactEnvelope],
    fail_on_decode_error: bool,
) -> Result<Vec<RevealRuleClause>, CellError> {
    let mut clauses = Vec::new();
    for artifact in artifacts {
        let norn_ir::ArtifactPayload::Policy(policy) = &artifact.payload else {
            continue;
        };
        if policy.access_version.is_absent() {
            continue;
        }
        let access = match policy.to_json_value().decode::<norn_ir::access::AccessIr>() {
            Ok(access) => access,
            Err(error) if fail_on_decode_error => {
                return Err(CellError::DefinitionMigrationRefused(format!(
                    "cannot decode access policy `{}` for reveal role check: {error}",
                    artifact.artifact_id
                )));
            }
            Err(_) => continue,
        };
        for rule in &access.rules {
            if let Some(clause) = decode_active_reveal_rule(rule) {
                clauses.push(clause);
            }
        }
    }
    Ok(clauses)
}

fn v1_reveal_clauses(legacy: &BTreeMap<String, BTreeSet<String>>) -> Vec<RevealRuleClause> {
    legacy
        .iter()
        .filter(|(_, allowed)| !allowed.is_empty())
        .map(|(marking, allowed)| RevealRuleClause {
            target: RevealTarget::Specific(BTreeSet::from([marking.clone()])),
            role_clauses: vec![allowed.clone()],
        })
        .collect()
}

fn clause_permits(role_clauses: &[BTreeSet<String>], held: &BTreeSet<String>) -> bool {
    role_clauses
        .iter()
        .all(|any_of| any_of.iter().any(|role| held.contains(role)))
}

fn subsumed_dfs(
    candidate: &[BTreeSet<String>],
    index: usize,
    prior: &[&[BTreeSet<String>]],
    held: &mut BTreeSet<String>,
    visited: &mut usize,
) -> bool {
    if prior.iter().any(|rule| clause_permits(rule, held)) {
        return true;
    }
    let Some(clause) = candidate.get(index) else {
        return false;
    };
    for role in clause {
        if *visited >= MAX_REVEAL_ASSIGNMENTS {
            return false;
        }
        *visited = visited.saturating_add(1);
        let inserted = held.insert(role.clone());
        let ok = subsumed_dfs(candidate, index.saturating_add(1), prior, held, visited);
        if inserted {
            held.remove(role);
        }
        if !ok {
            return false;
        }
    }
    true
}

fn candidate_rule_subsumed(candidate: &[BTreeSet<String>], prior: &[&[BTreeSet<String>]]) -> bool {
    if prior.is_empty() {
        return false;
    }
    let mut held = BTreeSet::new();
    let mut visited = 0_usize;
    subsumed_dfs(candidate, 0, prior, &mut held, &mut visited)
}

fn existing_markings(
    previous_model: &Model,
    previous: &[norn_ir::ArtifactEnvelope],
    old_legacy: &BTreeMap<String, BTreeSet<String>>,
    old_access: &[RevealRuleClause],
) -> Result<BTreeSet<String>, CellError> {
    let mut markings: BTreeSet<String> = norn_checker::marking_catalog_from_artifacts(previous)
        .into_keys()
        .map(|id| id.as_str().to_owned())
        .collect();
    for object_type in previous_model.object_types() {
        for listed in previous_model
            .definition_markings(object_type.name.as_str())?
            .into_values()
        {
            markings.extend(listed);
        }
    }
    markings.extend(old_legacy.keys().cloned());
    for clause in old_access {
        if let RevealTarget::Specific(targets) = &clause.target {
            markings.extend(targets.iter().cloned());
        }
    }
    Ok(markings)
}

fn check_reveal_roles(
    previous_model: &Model,
    previous: &[norn_ir::ArtifactEnvelope],
    candidate: &[norn_ir::ArtifactEnvelope],
) -> Result<(), CellError> {
    let old_legacy = reveal_roles(previous);
    let new_legacy = reveal_roles(candidate);
    let old_access = access_reveal_rules(previous, false)?;
    let new_access = access_reveal_rules(candidate, true)?;

    let mut prior_all = v1_reveal_clauses(&old_legacy);
    prior_all.extend(old_access);
    let mut cand_all = v1_reveal_clauses(&new_legacy);
    cand_all.extend(new_access);

    let mut checked_markings =
        existing_markings(previous_model, previous, &old_legacy, &prior_all)?;
    checked_markings.extend(new_legacy.keys().cloned());

    for marking in &checked_markings {
        let prior_for: Vec<&[BTreeSet<String>]> = prior_all
            .iter()
            .filter(|clause| clause.matches_marking(marking))
            .map(|clause| clause.role_clauses.as_slice())
            .collect();
        for clause in cand_all.iter().filter(|c| c.matches_marking(marking)) {
            if !candidate_rule_subsumed(&clause.role_clauses, &prior_for) {
                return Err(CellError::DefinitionMigrationRefused(format!(
                    "install widens reveal roles for marking `{marking}`"
                )));
            }
        }
    }

    let prior_wildcards: Vec<&[BTreeSet<String>]> = prior_all
        .iter()
        .filter(|clause| matches!(clause.target, RevealTarget::All))
        .map(|clause| clause.role_clauses.as_slice())
        .collect();
    for clause in cand_all
        .iter()
        .filter(|clause| matches!(clause.target, RevealTarget::All))
    {
        if !candidate_rule_subsumed(&clause.role_clauses, &prior_wildcards) {
            return Err(CellError::DefinitionMigrationRefused(
                "install widens reveal roles for marking `*`".to_owned(),
            ));
        }
    }
    Ok(())
}

fn check_marking_mask_weakening<E: SqlEngine>(
    engine: &E,
    previous_model: &Model,
    previous: Option<&[norn_ir::ArtifactEnvelope]>,
    candidate: &[norn_ir::ArtifactEnvelope],
) -> Result<(), CellError> {
    let mut baseline = BTreeMap::<norn_ir::MarkingId, norn_ir::MaskPolicy>::new();
    let mut record = |artifacts: &[norn_ir::ArtifactEnvelope]| {
        for (id, marking) in norn_checker::marking_catalog_from_artifacts(artifacts) {
            baseline.insert(id, marking.mask);
        }
    };
    for installed in HostReader::new(engine, previous_model).installed_definition_versions()? {
        if let Ok(artifacts) =
            serde_json::from_str::<Vec<norn_ir::ArtifactEnvelope>>(&installed.canonical_set)
        {
            record(&artifacts);
        }
    }
    if let Some(prev) = previous {
        record(prev);
    }
    let new = norn_checker::marking_catalog_from_artifacts(candidate);
    for (id, new_marking) in &new {
        if let Some(old_mask) = baseline.get(id)
            && old_mask.weakened_by(&new_marking.mask)
        {
            return Err(CellError::DefinitionMigrationRefused(format!(
                "install weakens mask policy for marking `{}`",
                id.as_str()
            )));
        }
    }
    Ok(())
}

fn preflight_new_evidence_values<E: SqlEngine>(
    engine: &E,
    previous_model: &Model,
    prior: &crate::observation_quality::EvidenceFields,
    candidate: crate::observation_quality::EvidenceFields,
) -> Result<(), CellError> {
    let reader = crate::HostReader::new(engine, previous_model);
    for (object_type, properties) in candidate {
        if !previous_model.has_type(object_type.as_str()) {
            continue;
        }
        let newly_quarantined: Vec<_> = properties
            .into_iter()
            .filter(|property| {
                !prior
                    .get(&object_type)
                    .is_some_and(|existing| existing.contains(property))
            })
            .collect();
        if newly_quarantined.is_empty() {
            continue;
        }
        let table = previous_model.table(object_type.as_str())?;
        let worlds = engine
            .query(
                &format!(
                    "SELECT DISTINCT {} FROM {} ORDER BY {}",
                    norn_projections::sqlite_ddl::quote_identifier(
                        norn_projections::sqlite_ddl::WORLD_COLUMN,
                    ),
                    norn_projections::sqlite_ddl::quote_identifier(&table.table),
                    norn_projections::sqlite_ddl::quote_identifier(
                        norn_projections::sqlite_ddl::WORLD_COLUMN,
                    ),
                ),
                &[],
            )?
            .into_iter()
            .map(|row| crate::engine::SqlRow(row).get::<String>(0))
            .collect::<Result<Vec<_>, _>>()?;
        for world in &worlds {
            let mut after = None;
            loop {
                let rows = reader.list_after(world, object_type.as_str(), after.as_deref(), 128)?;
                if rows.is_empty() {
                    break;
                }
                for row in &rows {
                    for property in &newly_quarantined {
                        if let Some(value) = row.values.get(property.as_str())
                            && norn_kernel::action_commit::v2_exec::review::validate_evidence_value(
                                value,
                                &row.id,
                                &norn_ir::ObjectTypeName(row.object_type.clone()),
                            )
                            .is_err()
                        {
                            return Err(CellError::DefinitionMigrationRefused(
                                "existing rows contain invalid review evidence; repair them before installing this mapping".into(),
                            ));
                        }
                    }
                }
                after = rows.last().map(|row| row.id.clone());
                if rows.len() < 128 {
                    break;
                }
            }
        }
    }
    Ok(())
}

fn validate_marking_json<E: SqlEngine>(conn: &E) -> Result<(), CellError> {
    for table in [MARKING_CURRENT, MARKING_VERSION] {
        for raw in conn.query(&format!("SELECT \"markings\" FROM \"{table}\""), params![])? {
            let text: String = crate::engine::SqlRow(raw).get(0)?;
            let _: Vec<String> = serde_json::from_str(&text)?;
        }
    }
    Ok(())
}

pub(crate) fn definition_event(
    version: u64,
    previous_version: Option<u64>,
    receipt_sha256: &str,
    registry: &[String],
    diff: &serde_json::Value,
    readmission: Option<&DefinitionReadmission>,
) -> Result<Value, CellError> {
    let mut obj = serde_json::Map::from_iter([
        (
            "type".into(),
            if readmission.is_some() {
                "definitions.readmitted"
            } else {
                "definitions.installed"
            }
            .into(),
        ),
        ("version".into(), version.into()),
        (
            "previousVersion".into(),
            previous_version.map_or(serde_json::Value::Null, Into::into),
        ),
        ("receiptSha256".into(), receipt_sha256.into()),
    ]);
    if let Some(r) = readmission {
        obj.extend([
            (
                "previousReceiptSha256".into(),
                r.previous_receipt_sha256.clone().into(),
            ),
            (
                "previousCheckerVersion".into(),
                r.previous_checker_version.clone().into(),
            ),
            (
                "previousExprProfile".into(),
                r.previous_expr_profile.clone().into(),
            ),
            ("checkerVersion".into(), r.checker_version.clone().into()),
            ("exprProfile".into(), r.expr_profile.clone().into()),
        ]);
    } else if !registry.is_empty() {
        obj.insert("registry".into(), serde_json::to_value(registry)?);
    }
    obj.insert("diff".into(), diff.clone());
    norn_ir::runtime::encode(&serde_json::Value::Object(obj)).map_err(CellError::Encoding)
}

pub(crate) fn verify_admission_receipt(
    receipt: &str,
    expected_sha256: &str,
) -> Result<(), CellError> {
    let found = norn_checker::admission_receipt_sha256(receipt)
        .map_err(|e| CellError::DefinitionReceiptInvalid(e.to_string()))?;
    if found != expected_sha256 {
        return Err(CellError::DefinitionReceiptInvalid(format!(
            "stored receipt digest {found} does not match recorded digest {expected_sha256}"
        )));
    }
    Ok(())
}

fn verify_receipt_profile(receipt: &str, checker: &str, profile: &str) -> Result<(), CellError> {
    let v: serde_json::Value = serde_json::from_str(receipt)
        .map_err(|e| CellError::DefinitionReceiptInvalid(e.to_string()))?;
    if v.pointer("/checker/version")
        .and_then(serde_json::Value::as_str)
        != Some(checker)
        || v.get("exprProfile").and_then(serde_json::Value::as_str) != Some(profile)
    {
        return Err(CellError::DefinitionReceiptInvalid(
            "receipt checker/profile does not match the readmission metadata".to_owned(),
        ));
    }
    Ok(())
}

fn check_readmission_common(
    prev: &InstalledDefinitionSet,
    (set, reg, mh, dh, sha, receipt): (&str, &[String], &str, &str, &str, Option<&str>),
    r: &DefinitionReadmission,
) -> Result<(), CellError> {
    if r.previous_checker_version.is_empty()
        || r.previous_expr_profile.is_empty()
        || r.checker_version.is_empty()
        || r.expr_profile.is_empty()
        || prev.receipt_sha256 != r.previous_receipt_sha256
        || prev.canonical_set != set
        || prev.registry != reg
        || prev.model_hash != mh
        || prev.ddl_hash != dh
    {
        return Err(CellError::DefinitionReceiptInvalid(
            "readmission must preserve the active definition set and model and name its prior and current checker profiles".to_owned(),
        ));
    }
    let Some(receipt) = receipt else {
        return Err(CellError::DefinitionReceiptInvalid(
            "readmission must retain the new canonical admission receipt".to_owned(),
        ));
    };
    verify_admission_receipt(receipt, sha)?;
    verify_receipt_profile(receipt, &r.checker_version, &r.expr_profile)
}

fn validate_readmission_transition(
    previous: &InstalledDefinitionSet,
    installed: &InstalledDefinitionSet,
    readmission: &DefinitionReadmission,
) -> Result<(), CellError> {
    check_readmission_common(
        previous,
        (
            &installed.canonical_set,
            &installed.registry,
            &installed.model_hash,
            &installed.ddl_hash,
            &installed.receipt_sha256,
            installed.admission_receipt.as_deref(),
        ),
        readmission,
    )?;
    if let Some(prev_receipt) = &previous.admission_receipt {
        verify_admission_receipt(prev_receipt, &previous.receipt_sha256)?;
        verify_receipt_profile(
            prev_receipt,
            &readmission.previous_checker_version,
            &readmission.previous_expr_profile,
        )?;
    }
    Ok(())
}

pub(crate) fn validate_readmission(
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
    if expected_version != Some(previous.version) {
        return Err(CellError::DefinitionReceiptInvalid(
            "readmission must name the active definitions version".to_owned(),
        ));
    }
    check_readmission_common(
        previous,
        (
            &input.canonical_set,
            &input.registry,
            candidate_model.model_hash(),
            candidate_model.ddl_hash(),
            &input.receipt_sha256,
            input.admission_receipt.as_deref(),
        ),
        readmission,
    )
}

type BoundaryValidationStamp = ((u64, u64), Option<u64>);

#[derive(Debug)]
pub struct HostStore<E: SqlEngine = DefaultEngine> {
    pub(crate) conn: E,
    pub(crate) transparency: RefCell<crate::transparency::ReceiptLog>,
    pub(crate) instance_identity: Arc<()>,
    pub(crate) model: Model,
    pub(crate) action_definitions_version: Arc<Mutex<Option<u64>>>,
    pub(crate) action_sight: crate::action_sight::SightSlot,
    #[cfg(feature = "native")]
    pub(crate) export_notify: Arc<Notify>,
    #[cfg(feature = "native")]
    pub(crate) replayed: Option<crate::added_fields::ReplayedDefaults>,
    #[cfg(feature = "native")]
    pub(crate) restored_sights: BTreeMap<u64, (String, String)>,
    verified: RefCell<LedgerHead>,
    tail: RefCell<Option<LedgerHead>>,
    pub(crate) verified_receipts: RefCell<crate::history::VerifiedReceipts>,
    pub(crate) record_proofs: RefCell<crate::record_proof::RecordProofs>,
    pub(crate) shared_reads: RefCell<crate::read::SharedReads>,
    pub(crate) kept_counts: RefCell<crate::kept_count::KeptCounts>,
    pub(crate) kept_tallies: RefCell<crate::kept_tally::KeptTallies>,
    pub(crate) earlier_markings: RefCell<EarlierMarkings>,
    pub(crate) quantity_boundary: Cell<Option<crate::quantity::FormatBoundary>>,
    boundary_validated: Cell<Option<BoundaryValidationStamp>>,
    pub(crate) fork: Option<crate::fork::ForkPin>,
    pub(crate) fork_state: Cell<Option<crate::fork::ForkState>>,
    pub(crate) law_checked: Cell<u64>,
    pub(crate) disclosure_catalog: RefCell<Option<crate::disclosure::CachedCatalog>>,
    pub(crate) scrub: RefCell<crate::scrub::Scrub>,
}

pub(crate) struct VerifiedHistory {
    pub(crate) head: LedgerHead,
    pub(crate) boundary: Option<crate::quantity::FormatBoundary>,
    pub(crate) transparency: crate::transparency::ReceiptLog,
}

#[derive(Clone, Copy)]
pub(crate) struct DefinitionInstallContext<'a> {
    pub(crate) candidate_model: &'a Model,
    pub(crate) input: &'a InstalledDefinitionInput,
    pub(crate) expected_version: Option<u64>,
    pub(crate) snapshot: Option<&'a DefinitionSnapshot>,
    pub(crate) retained: Option<&'a crate::retained::RetainedDefinitionChange>,
    pub(crate) riding: &'a [crate::retained::RetainedDefinitionChange],
    pub(crate) committed: Option<&'a RefCell<Option<InstalledDefinitionSet>>>,
    pub(crate) deferred_law_check: bool,
}

pub(crate) struct DefinitionPreflight {
    pub(crate) quantity: Option<QuantityBatch<norn_ir::quantity_ledger::QuantityRequest>>,
    pub(crate) installed: InstalledDefinitionSet,
    pub(crate) migration: crate::migration::MigrationPlan,
}

type ProvisionIdentity<'a> =
    RefCell<dyn FnMut() -> Result<norn_ir::cell_id::CellId, CellError> + 'a>;

#[derive(Debug)]
pub(crate) struct ParkedSettlement {
    pub(crate) command_id: String,
    pub(crate) generation: u64,
    pub(crate) outcome: Value,
}

#[derive(Clone, Copy)]
enum CommitOrigin<'a> {
    Host {
        settlement: Option<&'a ParkedSettlement>,
        auto_fence: bool,
        link_reads: &'a [norn_kernel::LinkReadExpectation],
    },
    Current,
    Provisioning(&'a str, &'a ProvisionIdentity<'a>),
    Retained(&'a crate::export::ExportRecord),
}

#[cfg(feature = "native")]
impl HostStore<NativeEngine> {
    pub fn open(path: &Path, model: Model, options: StoreOptions) -> Result<Self, CellError> {
        Self::from_engine(NativeEngine::open(path, options)?, model)
    }
    pub fn open_in_memory(model: Model) -> Result<Self, CellError> {
        Self::from_engine(NativeEngine::open_in_memory()?, model)
    }
    pub fn checkpoint_wal(&self) -> Result<(), CellError> {
        self.conn.checkpoint_wal()
    }
    pub fn checkpoint_wal_passive(&self) -> Result<crate::engine::WalCheckpoint, CellError> {
        self.conn.checkpoint_wal_passive()
    }
    pub fn checkpoint_wal_truncate(&self) -> Result<crate::engine::WalCheckpoint, CellError> {
        self.conn.checkpoint_wal_truncate()
    }
}

pub(crate) fn meta_get<E: SqlEngine>(engine: &E, key: &str) -> Result<Option<String>, CellError> {
    engine.query_optional(
        &format!("SELECT \"value\" FROM \"{META}\" WHERE \"key\" = ?1"),
        params![key],
        |row| row.get::<String>(0),
    )
}

pub(crate) fn meta_insert<E: SqlEngine>(
    engine: &E,
    key: &str,
    value: &str,
) -> Result<(), CellError> {
    engine.execute(
        &format!("INSERT INTO \"{META}\" (\"key\", \"value\") VALUES (?1, ?2)"),
        params![key, value],
    )
}

pub(crate) fn has_table<E: SqlEngine>(engine: &E, name: &str) -> Result<bool, CellError> {
    Ok(engine
        .query_optional(
            "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1",
            params![name],
            |row| row.get::<i64>(0),
        )?
        .is_some())
}

fn validate_store_format<E: SqlEngine>(engine: &E) -> Result<(), CellError> {
    crate::engine_release::admission(engine)?;
    if has_table(engine, META)?
        && let Some(found) = meta_get(engine, "format")?
        && found != STORE_FORMAT
        && found != LEGACY_STORE_FORMAT
    {
        return Err(CellError::StoreFormat {
            found,
            expected: STORE_FORMAT.to_owned(),
        });
    }
    Ok(())
}

fn persist_definition_rows<E: SqlEngine>(
    conn: &E,
    version: u64,
    commit_seq: u64,
    record: &DefinitionInstallRecord,
    ddl_hash: &str,
) -> Result<(), CellError> {
    let ver_sql = to_i64(version, "definitions version")?;
    let stored_canonical =
        crate::compression::encode_payload_with_conn(conn, &record.installed.canonical_set, None)?;
    let installed_at_sql = to_i64(record.installed.installed_at, "definitions installed_at")?;
    let commit_seq_sql = to_i64(commit_seq, "commit_seq")?;
    conn.definition_writes(|| {
        conn.execute_ref(
            &format!("INSERT INTO \"{DEFINITION_VERSION}\" (\"version\", \"receipt_sha256\", \"canonical_set\", \"model_hash\", \"ddl_hash\", \"installed_at\", \"commit_seq\") VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)"),
            crate::engine::params_ref![
                ver_sql, record.installed.receipt_sha256, stored_canonical,
                record.installed.model_hash, record.installed.ddl_hash,
                installed_at_sql, commit_seq_sql,
            ],
        )?;
        conn.execute(
            &format!("INSERT INTO \"{DEFINITION_REGISTRY}\" (\"version\", \"registry\") VALUES (?1, ?2)"),
            params![ver_sql, serde_json::to_string(&record.installed.registry)?],
        )?;
        if let Some(receipt) = &record.installed.admission_receipt {
            conn.execute(
                &format!("INSERT INTO \"{DEFINITION_ADMISSION_RECEIPT}\" (\"version\", \"receipt\") VALUES (?1, ?2)"),
                params![ver_sql, receipt],
            )?;
        }
        conn.execute(&format!("DELETE FROM \"{DEFINITION_ACTIVE}\" WHERE \"id\" = 1"), params![])?;
        conn.execute(&format!("INSERT INTO \"{DEFINITION_ACTIVE}\" (\"id\", \"version\") VALUES (1, ?1)"), params![ver_sql])
    })?;
    conn.execute(
        &format!("UPDATE \"{META}\" SET \"value\" = ?1 WHERE \"key\" = 'ddl_hash'"),
        params![ddl_hash],
    )
}

impl<E: SqlEngine> HostStore<E> {
    const RECEIPT_KEY_SLOT: &str = "private:receipt-handle:v1";

    pub(crate) fn read_receipt_key(
        engine: &E,
    ) -> Result<Option<zeroize::Zeroizing<[u8; 32]>>, CellError> {
        let Some(value) = meta_get(engine, Self::RECEIPT_KEY_SLOT)? else {
            return Ok(None);
        };
        let encoded = zeroize::Zeroizing::new(value);
        let mut key = zeroize::Zeroizing::new([0_u8; 32]);
        hex::decode_to_slice(encoded.as_bytes(), key.as_mut_slice())
            .map_err(|_decode_error| CellError::Encoding("invalid receipt handle key".into()))?;
        Ok(Some(key))
    }

    pub(crate) fn insert_receipt_key(&self, key: &[u8; 32]) -> Result<(), CellError> {
        let encoded = zeroize::Zeroizing::new(hex::encode(key));
        meta_insert(&self.conn, Self::RECEIPT_KEY_SLOT, &encoded)
    }

    pub fn receipt_handle_key(
        &self,
        generate: impl FnOnce(&mut [u8; 32]) -> Result<(), CellError>,
    ) -> Result<zeroize::Zeroizing<[u8; 32]>, CellError> {
        self.check_writable()?;
        if let Some(key) = Self::read_receipt_key(&self.conn)? {
            return Ok(key);
        }
        self.write_tx(|| {
            if let Some(key) = Self::read_receipt_key(&self.conn)? {
                return Ok(key);
            }
            let mut key = zeroize::Zeroizing::new([0_u8; 32]);
            generate(&mut key)?;
            self.insert_receipt_key(&key)?;
            Ok(key)
        })
    }

    pub fn engine_is_fresh(engine: &E) -> Result<bool, CellError> {
        let platform = engine.platform_table_globs();
        let filter = " AND (CASE WHEN type = 'index' THEN tbl_name ELSE name END) NOT GLOB ?"
            .repeat(platform.len());
        let sql = format!(
            "SELECT name FROM sqlite_master WHERE name NOT GLOB 'sqlite_*'{filter} LIMIT 1"
        );
        let globs: Vec<SqlValue> = platform.iter().map(|g| SqlValue::from(*g)).collect();
        engine.query(&sql, &globs).map(|schema| schema.is_empty())
    }

    pub fn from_engine(conn: E, model: Model) -> Result<Self, CellError> {
        Self::from_engine_with_identity_source(conn, model, crate::cell_identity::generate)
    }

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

    pub(crate) fn admit_reconstructed_model(&mut self) -> Result<(), CellError> {
        let model = Model::from_snapshot(
            &self.model.definitions_snapshot(),
            self.model.stated_markings(),
        )?
        .recorded_as(self.model.model_hash())?;
        crate::identity::validate(&HostReader::new(&self.conn, &model))?;
        self.model = model;
        *self.disclosure_catalog.borrow_mut() = None;
        Ok(())
    }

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

    pub fn provision_definitions_with_identity_source(
        conn: E,
        model: Model,
        input: &InstalledDefinitionInput,
        scope: &str,
        mut source: impl FnMut(&E) -> Result<norn_ir::cell_id::CellId, CellError>,
    ) -> Result<Self, CellError> {
        let model = match Self::read_active_definitions(&conn)? {
            Some(_) => match definition_by_version(&conn, 1)? {
                Some(provisioned) => model.recorded_as(&provisioned.model_hash)?,
                None => model,
            },
            None => model,
        };
        let identity = hash_json(&(scope, model.model_hash(), model.ddl_hash(), input))?;
        let mut store = Self::unverified(conn, model);
        validate_store_format(&store.conn)?;
        if !Self::engine_is_fresh(&store.conn)? {
            store.fork = crate::fork::load_pin(&store.conn)?;
        }
        if let Some(active) = Self::read_active_definitions(&store.conn)? {
            let install = store
                .local_export_record(active.commit_seq)?
                .and_then(|r| r.definition_install)
                .ok_or_else(|| CellError::Engine("missing active definition model".to_owned()))?;
            let stated = crate::model::StatedMarkings::of_installed(&install.installed)?;
            store.model = Model::from_snapshot(&install.model, &stated)?
                .recorded_as(&install.installed.model_hash)?;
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
        let deferred_law_check = false;
        #[cfg(test)]
        let deferred_law_check = deferred_law_check || crate::test_door::earlier_install_checks();
        let install = DefinitionInstallContext {
            candidate_model: &store.model,
            input,
            expected_version: Some(0),
            snapshot: None,
            retained: None,
            riding: &[],
            committed: None,
            deferred_law_check,
        };
        let fresh_identity = RefCell::new(|| source(&store.conn));
        store
            .commit_internal(
                &batch,
                Some(install),
                None,
                CommitOrigin::Provisioning(&identity, &fresh_identity),
                |_| Ok::<_, CellError>(()),
                &mut |_| Ok(()),
            )
            .map_err(|e| match e {
                GuardedError::Guard(e) | GuardedError::Store(e) => e,
            })?;
        store.conn.admitted()?;
        Ok(store)
    }

    pub fn read_binding(engine: &E, key: &str) -> Result<Option<String>, CellError> {
        validate_store_format(engine)?;
        meta_get(engine, &format!("binding:{key}"))
    }

    pub fn read_active_definitions(
        engine: &E,
    ) -> Result<Option<InstalledDefinitionSet>, CellError> {
        validate_store_format(engine)?;
        match (
            has_table(engine, DEFINITION_VERSION)?,
            has_table(engine, DEFINITION_ACTIVE)?,
        ) {
            (false, false) => Ok(None),
            (true, true) => {
                if let Some(v) = validate_active_definition_pointer(engine)? {
                    definition_by_version(engine, v)?.map(Some).ok_or_else(|| {
                        CellError::LedgerCorrupt {
                            seq: v,
                            reason: "active definitions pointer has no retained version".to_owned(),
                        }
                    })
                } else if engine
                    .query_optional(
                        &format!("SELECT 1 FROM \"{DEFINITION_VERSION}\" LIMIT 1"),
                        params![],
                        |r| r.get::<i64>(0),
                    )?
                    .is_some()
                {
                    Err(CellError::LedgerCorrupt {
                        seq: 0,
                        reason: "retained definitions have no active pointer".to_owned(),
                    })
                } else {
                    Ok(None)
                }
            }
            (true, false) | (false, true) => Err(CellError::LedgerCorrupt {
                seq: 0,
                reason: "definitions system tables are incomplete".to_owned(),
            }),
        }
    }

    #[allow(clippy::unused_self, reason = "called by SHA-256 pinned due_retry.rs")]
    pub(crate) const fn persist_pending_fence(&self) {}

    #[cfg(feature = "native")]
    fn added_defaults(store: &Self) -> &dyn crate::migration::AddedDefaults {
        match &store.replayed {
            Some(replayed) => replayed,
            None => &crate::migration::AsDefined,
        }
    }

    #[cfg(not(feature = "native"))]
    fn added_defaults(_: &Self) -> &dyn crate::migration::AddedDefaults {
        &crate::migration::AsDefined
    }

    fn unverified(conn: E, model: Model) -> Self {
        Self {
            conn,
            transparency: RefCell::new(crate::transparency::ReceiptLog::new()),
            instance_identity: Arc::new(()),
            model: model.for_store(),
            action_definitions_version: Arc::default(),
            action_sight: Arc::default(),
            #[cfg(feature = "native")]
            export_notify: Arc::new(Notify::new()),
            #[cfg(feature = "native")]
            replayed: None,
            #[cfg(feature = "native")]
            restored_sights: BTreeMap::new(),
            verified: RefCell::new(LedgerHead::genesis()),
            tail: RefCell::new(Some(LedgerHead::genesis())),
            verified_receipts: RefCell::default(),
            record_proofs: RefCell::default(),
            shared_reads: RefCell::default(),
            kept_counts: RefCell::default(),
            kept_tallies: RefCell::default(),
            earlier_markings: RefCell::default(),
            quantity_boundary: Cell::new(None),
            boundary_validated: Cell::new(None),
            fork: None,
            fork_state: Cell::new(None),
            law_checked: Cell::new(0),
            disclosure_catalog: RefCell::default(),
            scrub: RefCell::new(crate::scrub::Scrub),
        }
    }

    pub(crate) fn check_writable(&self) -> Result<(), CellError> {
        self.scrub.borrow().refuse_fenced()?;
        crate::open_checkpoint::check_fence(&self.conn)?;
        self.refuse_closed_fork()
    }

    pub(crate) fn write_tx<T>(
        &self,
        f: impl FnOnce() -> Result<T, CellError>,
    ) -> Result<T, CellError> {
        self.check_writable()?;
        self.conn.transaction(|| {
            crate::open_checkpoint::check_fence(&self.conn)?;
            self.refuse_fork_write()?;
            f()
        })
    }

    pub(crate) fn verify_history(
        &self,
        pass: &RefCell<crate::history::VerifiedReceipts>,
    ) -> Result<VerifiedHistory, CellError> {
        crate::open_checkpoint::check_fence(&self.conn)?;
        validate_marking_json(&self.conn)?;
        crate::cell_identity::verify_all_records(&self.conn)?;
        let mut transparency = crate::transparency::ReceiptLog::new();
        let (head, boundary) = self
            .verifier()
            .with_transaction_verified_receipts(pass)
            .verify_ledger_streaming(&LedgerHead::genesis(), Some(&mut transparency))?;
        let versions = self.verifier().installed_definition_versions()?;
        for (i, ver) in versions.iter().enumerate() {
            let receipt = self.verifier().receipt_at(ver.commit_seq)?.ok_or_else(|| {
                CellError::LedgerCorrupt {
                    seq: ver.commit_seq,
                    reason: "installed definitions version has no receipt".to_owned(),
                }
            })?;
            let record =
                export_journal::read_record(&self.conn, ver.commit_seq)?.ok_or_else(|| {
                    CellError::LedgerCorrupt {
                        seq: ver.commit_seq,
                        reason: "installed definitions version has no export record".to_owned(),
                    }
                })?;
            Self::verify_definition_install(&versions, i, &receipt, &record)?;
        }
        crate::identity::validate(&self.verifier())?;
        if transparency.len() != head.commits {
            return Err(CellError::LedgerCorrupt {
                seq: head.commits,
                reason: "the receipt log and the ledger disagree on the commit count".to_owned(),
            });
        }
        Ok(VerifiedHistory {
            head,
            boundary,
            transparency,
        })
    }

    pub(crate) fn forget_checked_history(&self) {
        self.tail.replace(None);
    }

    pub fn checked_history(&self) -> Result<Option<crate::CheckedHistory>, CellError> {
        let Some(head) = self.tail.borrow().clone() else {
            return Ok(None);
        };
        let transparency = self.transparency.borrow();
        if self.fork.is_some() || head.commits != transparency.len() {
            return Ok(None);
        }
        let Some((commits, export_hash)) = export_journal::head_hash(&self.conn)? else {
            return Ok(None);
        };
        let stored = crate::transparency::load_frontier_fast(&self.conn, commits)?;
        if stored.is_none_or(|stored| stored.root_digest() != transparency.root_digest()) {
            return Ok(None);
        }
        crate::open_checkpoint::checked(
            &self.conn,
            &self.model,
            &head,
            Some(export_hash),
            self.quantity_boundary.get(),
            &transparency,
        )
        .map(Some)
    }

    fn resume_history(
        &self,
        pass: &RefCell<crate::history::VerifiedReceipts>,
    ) -> Result<Option<VerifiedHistory>, CellError> {
        if let Some(checked) = self.conn.take_checked_history()
            && self.verifier().head_commit_seq()? == checked.commits()
            && let Some(resumed) = checked.resume(&self.conn, &self.model)?
            && let Some(history) = self.verify_after(resumed, pass)
        {
            return Ok(Some(history));
        }
        let Some(key) = self.conn.checkpoint_key() else {
            return Ok(None);
        };
        let resumed = crate::open_checkpoint::try_load_verified(&self.conn, &self.model, key)?;
        Ok(resumed.and_then(|resumed| self.verify_after(resumed, pass)))
    }

    fn verify_after(
        &self,
        mut resumed: crate::open_checkpoint::ResumedCheckpoint,
        pass: &RefCell<crate::history::VerifiedReceipts>,
    ) -> Option<VerifiedHistory> {
        let suffix_reader = self
            .verifier()
            .with_transaction_verified_receipts(pass)
            .with_quantity_boundary(resumed.boundary);
        if let Some(last) = &resumed.last
            && !suffix_reader.holds_save(last).ok()?
        {
            return None;
        }
        let (head, boundary) = suffix_reader
            .verify_ledger_streaming(&resumed.head, Some(&mut resumed.transparency))
            .ok()?;
        crate::cell_identity::verify_records_after(&self.conn, resumed.head.commits).ok()?;
        if resumed.transparency.len() != head.commits {
            return None;
        }
        Some(VerifiedHistory {
            head,
            boundary,
            transparency: resumed.transparency,
        })
    }

    pub(crate) fn forked(&self, engine: E, pin: crate::fork::ForkPin) -> Self {
        let mut store = Self::unverified(engine, self.model.clone());
        store.verified.replace(self.verified.borrow().clone());
        store.quantity_boundary.set(self.quantity_boundary.get());
        store
            .transparency
            .replace(self.transparency.borrow().clone());
        store.fork = Some(pin);
        store.fork_state.set(Some(crate::fork::ForkState::Open));
        store
    }

    fn init_schema(
        conn: &E,
        model: &Model,
        source: &mut impl FnMut(&E) -> Result<norn_ir::cell_id::CellId, CellError>,
    ) -> Result<(), CellError> {
        validate_store_format(conn)?;
        crate::engine_release::upgrade(conn)?;
        crate::system::init_core_tables(conn)?;
        export_journal::init(conn)?;
        crate::migration::upgrade_raw_property_columns(conn, model)?;
        let forget = crate::identity::forget_other_rules(model)?;
        for statement in model.schema().statements().chain([forget.as_str()]) {
            conn.execute_batch(statement)?;
        }
        let current_seq = conn
            .query_optional(
                "SELECT \"commit_seq\" FROM \"_norn_clock\" WHERE \"id\"=1",
                params![],
                |row| row.get::<i64>(0),
            )?
            .unwrap_or(0);
        if !crate::marking_evidence::watermark_admissible(current_seq, current_seq) {
            return Err(CellError::StoreFormat {
                found: "invalid current commit sequence for marking snapshot cutoff".to_owned(),
                expected: STORE_FORMAT.to_owned(),
            });
        }
        let mut adopt_marking_watermark = false;
        match (meta_get(conn, "format")?, meta_get(conn, "ddl_hash")?) {
            (None, None) => {
                let cell_id = source(conn)?;
                for (k, v) in [
                    ("binding:cell_id", cell_id.as_str()),
                    ("binding:cell_identity_format", crate::cell_identity::FORMAT),
                    ("format", STORE_FORMAT),
                    ("ddl_hash", model.ddl_hash()),
                ] {
                    meta_insert(conn, k, v)?;
                }
                crate::engine_release::stamp_fresh(conn)?;
                adopt_marking_watermark = true;
            }
            (Some(fmt), Some(found)) if fmt == STORE_FORMAT && found == model.ddl_hash() => {}
            (Some(fmt), Some(found)) if fmt == LEGACY_STORE_FORMAT && found == model.ddl_hash() => {
                conn.execute(
                    &format!("UPDATE \"{META}\" SET \"value\"=?1 WHERE \"key\"='format'"),
                    params![STORE_FORMAT],
                )?;
                adopt_marking_watermark = true;
            }
            (Some(fmt), _) if fmt != STORE_FORMAT => {
                return Err(CellError::StoreFormat {
                    found: fmt,
                    expected: STORE_FORMAT.to_owned(),
                });
            }
            (fmt, found) => {
                return Err(CellError::SchemaMismatch {
                    expected: format!("{STORE_FORMAT} {}", model.ddl_hash()),
                    found: format!("{} {}", fmt.unwrap_or_default(), found.unwrap_or_default()),
                });
            }
        }
        if adopt_marking_watermark {
            meta_insert(conn, MARKING_ADOPTION_META, &current_seq.to_string())?;
        } else {
            let adopted_through =
                meta_get(conn, MARKING_ADOPTION_META)?.and_then(|value| value.parse::<i64>().ok());
            if adopted_through.is_none_or(|value| {
                !crate::marking_evidence::watermark_admissible(value, current_seq)
            }) {
                return Err(CellError::StoreFormat {
                    found: "norn.cell.store/9 without a valid marking snapshot cutoff".to_owned(),
                    expected: STORE_FORMAT.to_owned(),
                });
            }
        }
        if let Some(active) = Self::read_active_definitions(conn)? {
            crate::definition_scope::check_active_model(model, &active)?;
        }
        Ok(())
    }

    pub fn from_engine_with_identity_source(
        conn: E,
        model: Model,
        mut source: impl FnMut(&E) -> Result<norn_ir::cell_id::CellId, CellError>,
    ) -> Result<Self, CellError> {
        Self::open_admitted(conn, model, &mut source, None, None)
    }

    pub fn from_engine_for_install(
        conn: E,
        model: Model,
        selected: &InstalledDefinitionSet,
    ) -> Result<Self, CellError> {
        Self::open_admitted(
            conn,
            model,
            &mut crate::cell_identity::generate,
            None,
            Some(selected),
        )
    }

    fn as_recorded(conn: &E, model: Model) -> Result<Model, CellError> {
        if model.hash_without_interface_lifecycles().is_none() {
            return Ok(model);
        }
        match Self::read_active_definitions(conn)? {
            Some(active) => model.recorded_as(&active.model_hash),
            None => Ok(model),
        }
    }

    pub(crate) fn open_admitted(
        conn: E,
        model: Model,
        source: &mut impl FnMut(&E) -> Result<norn_ir::cell_id::CellId, CellError>,
        expected: Option<&norn_ir::cell_id::CellId>,
        selected: Option<&InstalledDefinitionSet>,
    ) -> Result<Self, CellError> {
        model.validate_identity_profile()?;
        validate_store_format(&conn)?;
        let model = Self::as_recorded(&conn, model)?;
        let mut store = Self::unverified(conn, model);
        let pass = RefCell::default();
        let (verified, fork, installed) = store.conn.transaction(|| {
            Self::init_schema(&store.conn, &store.model, source)?;
            if let Some(expected) = expected {
                store.require_cell_id(expected)?;
            }
            let verified = match store.resume_history(&pass)? {
                Some(resumed) => resumed,
                None => store.verify_history(&pass)?,
            };
            let active = Self::read_active_definitions(&store.conn)?;
            if selected.is_some() && selected != active.as_ref() {
                return Err(CellError::ComputeRefused("object.snapshot_moved"));
            }
            let installed = match active {
                Some(active) => {
                    crate::definition_scope::open_active(&store.conn, &store.model, &active)?
                }
                None => None,
            };
            let fork = crate::fork::load_pin(&store.conn)?;
            crate::invariant::check_open(&store, verified.head.commits)?;
            if let Some(key) = store.conn.checkpoint_key() {
                let exp_head = export_journal::head_hash(&store.conn)?.map(|(_, h)| h);
                let checked = crate::open_checkpoint::checked(
                    &store.conn,
                    &store.model,
                    &verified.head,
                    exp_head,
                    verified.boundary,
                    &verified.transparency,
                )?;
                crate::open_checkpoint::persist(&store.conn, key, checked)?;
            }
            Ok::<_, CellError>((verified, fork, installed))
        })?;
        if let Some(model) = installed {
            store.model = model;
        }
        store.tail.replace(Some(verified.head.clone()));
        store.verified.replace(verified.head);
        store.quantity_boundary.set(verified.boundary);
        store.transparency.replace(verified.transparency);
        store
            .fork_state
            .set(fork.as_ref().map(|_| crate::fork::ForkState::Open));
        store.fork = fork;
        store.conn.admitted()?;
        Ok(store)
    }

    pub fn bind(&mut self, key: &str, value: &str) -> Result<(), CellError> {
        self.check_writable()?;
        if key == crate::cell_identity::FORMAT_KEY {
            return if value == crate::cell_identity::FORMAT && self.cell_id()?.is_some() {
                Ok(())
            } else {
                Err(CellError::BindingMismatch {
                    key: key.to_owned(),
                    expected: crate::cell_identity::FORMAT.to_owned(),
                    found: value.to_owned(),
                })
            };
        }
        if key == crate::cell_identity::KEY {
            let id = norn_ir::cell_id::CellId::try_from(value.to_owned())
                .map_err(|r| CellError::Encoding(r.to_owned()))?;
            return self.require_cell_id(&id);
        }
        let meta_key = format!("binding:{key}");
        match meta_get(&self.conn, &meta_key)? {
            Some(found) if found == value => return Ok(()),
            Some(found) => {
                return Err(CellError::BindingMismatch {
                    key: key.to_owned(),
                    expected: value.to_owned(),
                    found,
                });
            }
            None => {}
        }
        self.write_tx(|| match meta_get(&self.conn, &meta_key)? {
            Some(found) if found == value => Ok(()),
            Some(found) => Err(CellError::BindingMismatch {
                key: key.to_owned(),
                expected: value.to_owned(),
                found,
            }),
            None => meta_insert(&self.conn, &meta_key, value),
        })
    }

    #[must_use]
    pub const fn model(&self) -> &Model {
        &self.model
    }

    pub fn reuse_compilation(&mut self, shared: &Model) {
        self.model.reuse_compilation(shared);
    }

    pub fn refuse_writes(&self, refuse: bool) {
        self.conn.refuse_writes(refuse);
    }

    #[must_use]
    pub fn read(&self) -> HostReader<'_, E> {
        self.served_reader()
    }
    pub(crate) fn verifier(&self) -> HostReader<'_, E> {
        HostReader::new(&self.conn, &self.model)
            .with_verified_receipts(&self.verified_receipts)
            .with_quantity_boundary(self.quantity_boundary.get())
    }
    pub(crate) fn served_reader(&self) -> HostReader<'_, E> {
        self.unshared_reader().with_shared_reads(&self.shared_reads)
    }
    pub(crate) fn unshared_reader(&self) -> HostReader<'_, E> {
        self.verifier()
            .with_record_proofs(&self.record_proofs)
            .with_liveness(self.fork.as_ref(), &self.fork_state)
    }
    #[must_use]
    pub fn scrub_status(&self) -> crate::ScrubStatus {
        crate::ScrubStatus::Idle
    }
    #[must_use]
    pub fn live_law_checked(&self) -> u64 {
        self.law_checked.get()
    }
    pub fn shrink_memory(&self) {
        self.shared_reads.take();
        self.conn.shrink_memory();
    }

    pub fn verified_head(&self) -> Result<LedgerHead, CellError> {
        self.check_writable()?;
        let checkpoint = self.verified.borrow().clone();
        let (head, boundary) = match self.read().verify_ledger_with_boundary(&checkpoint) {
            Ok(v) => v,
            Err(_) => self
                .read()
                .verify_ledger_with_boundary(&LedgerHead::genesis())?,
        };
        self.verified.replace(head.clone());
        self.quantity_boundary.set(boundary);
        Ok(head)
    }

    #[cfg(test)]
    pub(crate) fn commit_probed_unchecked(
        &mut self,
        batch: &CommitBatch,
        probe: &mut dyn FnMut(CommitPoint) -> Result<(), CellError>,
    ) -> Result<CommitOutcome, CellError> {
        match self.commit_guarded_unchecked(batch, |_| Ok::<(), CellError>(()), probe) {
            Ok(((), o)) => Ok(o),
            Err(GuardedError::Guard(e) | GuardedError::Store(e)) => Err(e),
        }
    }

    #[cfg(test)]
    pub(crate) fn commit_guarded_unchecked<T: Default, X>(
        &mut self,
        batch: &CommitBatch,
        guard: impl FnOnce(&HostReader<'_, E>) -> Result<T, X>,
        probe: &mut dyn FnMut(CommitPoint) -> Result<(), CellError>,
    ) -> Result<(T, CommitOutcome), GuardedError<X>> {
        self.commit_guarded_inner(
            batch,
            None,
            None,
            CommitOrigin::Current,
            |reader| guard(reader).map(|result| (result, checked::Evidence::Fixture)),
            probe,
        )
    }

    pub(crate) fn commit_guarded_submitted<X>(
        &mut self,
        batch: &CommitBatch,
        submitted: Option<&Value>,
        settlement: Option<&ParkedSettlement>,
        guard: impl FnOnce(&HostReader<'_, E>) -> Result<crate::host::VerifiedSubmission, X>,
        probe: &mut dyn FnMut(CommitPoint) -> Result<(), CellError>,
    ) -> Result<(norn_kernel::CommitVersions, CommitOutcome), GuardedError<X>> {
        self.commit_guarded_submitted_with_fence(
            batch,
            submitted,
            settlement,
            false,
            &[],
            guard,
            probe,
        )
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "internal commit seam with fence and link reads"
    )]
    pub(crate) fn commit_guarded_submitted_with_fence<X>(
        &mut self,
        batch: &CommitBatch,
        submitted: Option<&Value>,
        settlement: Option<&ParkedSettlement>,
        auto_fence: bool,
        link_reads: &[norn_kernel::LinkReadExpectation],
        guard: impl FnOnce(&HostReader<'_, E>) -> Result<crate::host::VerifiedSubmission, X>,
        probe: &mut dyn FnMut(CommitPoint) -> Result<(), CellError>,
    ) -> Result<(norn_kernel::CommitVersions, CommitOutcome), GuardedError<X>> {
        let origin = CommitOrigin::Host {
            settlement,
            auto_fence,
            link_reads,
        };
        self.commit_guarded_inner(
            batch,
            None,
            submitted,
            origin,
            |r| guard(r).map(|proof| (proof.versions(), checked::Evidence::Submitted(proof))),
            probe,
        )
    }

    pub(crate) fn commit_retained_batch(
        &mut self,
        record: &crate::export::ExportRecord,
    ) -> Result<CommitOutcome, CellError> {
        match self.commit_internal(
            &record.batch,
            None,
            record.quantity_input.as_ref(),
            CommitOrigin::Retained(record),
            |_| Ok::<_, CellError>(()),
            &mut |_| Ok(()),
        ) {
            Ok(((), o)) => Ok(o),
            Err(GuardedError::Guard(e) | GuardedError::Store(e)) => Err(e),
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
            Model::from_retained_install(install)?,
            &input,
            (Some(install.installed.version.saturating_sub(1)), None),
            &record.batch.scope,
            (install.retained.as_ref(), &install.riding),
            CommitOrigin::Retained(record),
        )
    }

    #[allow(
        clippy::needless_pass_by_value,
        reason = "owned input is retained by install transaction"
    )]
    pub fn install_definitions(
        &mut self,
        candidate_model: Model,
        input: InstalledDefinitionInput,
        expected_version: Option<u64>,
        scope: &str,
    ) -> Result<InstalledDefinitionSet, CellError> {
        self.install_definitions_at(candidate_model, &input, expected_version, scope, None)
    }

    pub(crate) fn install_definitions_at(
        &mut self,
        candidate_model: Model,
        input: &InstalledDefinitionInput,
        expected_version: Option<u64>,
        scope: &str,
        snapshot: Option<&DefinitionSnapshot>,
    ) -> Result<InstalledDefinitionSet, CellError> {
        self.install_definitions_inner(
            candidate_model,
            input,
            (expected_version, snapshot),
            scope,
            (None, &[]),
            CommitOrigin::Current,
        )
    }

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
            (expected_version, None),
            scope,
            (None, riding),
            CommitOrigin::Current,
        )
    }

    fn install_definitions_inner(
        &mut self,
        candidate_model: Model,
        input: &InstalledDefinitionInput,
        (expected_version, snapshot): (Option<u64>, Option<&DefinitionSnapshot>),
        scope: &str,
        (retained, riding): (
            Option<&crate::retained::RetainedDefinitionChange>,
            &[crate::retained::RetainedDefinitionChange],
        ),
        origin: CommitOrigin<'_>,
    ) -> Result<InstalledDefinitionSet, CellError> {
        let batch = CommitBatch {
            world: MAIN_WORLD.to_owned(),
            scope: scope.to_owned(),
            logical_time: input.installed_at,
            ..CommitBatch::default()
        };
        let candidate_model = self.readmitted(candidate_model, input)?;
        let deferred_law_check = matches!(origin, CommitOrigin::Retained(_));
        #[cfg(test)]
        let deferred_law_check = deferred_law_check || crate::test_door::earlier_install_checks();
        let committed = RefCell::new(None);
        let install = DefinitionInstallContext {
            candidate_model: &candidate_model,
            input,
            expected_version,
            snapshot,
            retained,
            riding,
            committed: Some(&committed),
            deferred_law_check,
        };
        match self.commit_internal(&batch, Some(install), None, origin, |_| Ok(()), &mut |_| {
            Ok(())
        }) {
            Ok(((), CommitOutcome::Committed(receipt))) => {
                self.model = candidate_model.for_store();
                *self.disclosure_catalog.borrow_mut() = None;
                self.conn.shrink_memory();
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
            Err(GuardedError::Guard(e) | GuardedError::Store(e)) => Err(e),
        }
    }

    fn readmitted(
        &self,
        candidate: Model,
        input: &InstalledDefinitionInput,
    ) -> Result<Model, CellError> {
        if input.readmission.is_some() {
            Self::as_recorded(&self.conn, candidate)
        } else {
            Ok(candidate)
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
        let candidate_model = &self.readmitted(candidate_model.clone(), input)?;
        let install = DefinitionInstallContext {
            candidate_model,
            input,
            expected_version,
            snapshot: None,
            retained: None,
            riding: &[],
            committed: None,
            deferred_law_check: false,
        };
        let preflight = preflight_definition_install(
            &self.conn,
            &self.model,
            &install,
            active_definition_version(&self.conn)?,
            None,
            (scope, &self.earlier_markings),
        )?;
        self.law_checked.set(preflight.migration.law_checked);
        Ok(preflight.installed)
    }

    fn provision_in_tx(
        &self,
        scope: &str,
        identity: &str,
        fresh_identity: &ProvisionIdentity<'_>,
        admitted_boundary: &Cell<Option<crate::quantity::FormatBoundary>>,
        provisioned_history: &RefCell<Option<(crate::transparency::ReceiptLog, LedgerHead)>>,
    ) -> Result<Option<Receipt>, CellError> {
        if Self::engine_is_fresh(&self.conn)? {
            Self::init_schema(&self.conn, &self.model, &mut |_| {
                let mut source = fresh_identity.try_borrow_mut().map_err(|e| {
                    CellError::Engine(format!("cell identity source re-entered: {e}"))
                })?;
                (*source)()
            })?;
            meta_insert(&self.conn, "binding:scope", scope)?;
            meta_insert(&self.conn, "binding:provision", identity)?;
            return Ok(None);
        }
        validate_store_format(&self.conn)?;
        crate::engine_release::upgrade(&self.conn)?;
        crate::system::init_core_tables(&self.conn)?;
        let active = Self::read_active_definitions(&self.conn)?.filter(|set| {
            set.model_hash == self.model.model_hash() && set.ddl_hash == self.model.ddl_hash()
        });
        let matched = meta_get(&self.conn, "binding:provision")?.as_deref() == Some(identity)
            && meta_get(&self.conn, "binding:scope")?.as_deref() == Some(scope);
        let (Some(active), true) = (active, matched) else {
            return Err(CellError::IdempotencyConflict(
                "tenant provisioning".to_owned(),
            ));
        };
        let pass = RefCell::default();
        let verified = self.verify_history(&pass)?;
        crate::definition_scope::verify_active(&self.conn, &self.model, &active)?;
        provisioned_history.replace(Some((verified.transparency, verified.head)));
        admitted_boundary.set(verified.boundary);
        self.verifier()
            .receipt_at(1)?
            .ok_or_else(|| CellError::Engine("missing provisioning receipt".to_owned()))
            .map(Some)
    }

    fn commit_internal<T: Default, X>(
        &self,
        batch: &CommitBatch,
        installation: Option<DefinitionInstallContext<'_>>,
        submitted: Option<&Value>,
        origin: CommitOrigin<'_>,
        guard: impl FnOnce(&HostReader<'_, E>) -> Result<T, X>,
        probe: &mut dyn FnMut(CommitPoint) -> Result<(), CellError>,
    ) -> Result<(T, CommitOutcome), GuardedError<X>> {
        self.commit_guarded_inner(
            batch,
            installation,
            submitted,
            origin,
            |reader| guard(reader).map(|result| (result, checked::Evidence::Internal)),
            probe,
        )
    }

    #[allow(
        clippy::too_many_lines,
        reason = "shared atomic commit transaction keeps receipt, ledger and install writes together"
    )]
    fn commit_guarded_inner<T: Default, X>(
        &self,
        batch: &CommitBatch,
        installation: Option<DefinitionInstallContext<'_>>,
        submitted: Option<&Value>,
        origin: CommitOrigin<'_>,
        guard: impl FnOnce(&HostReader<'_, E>) -> Result<(T, checked::Evidence), X>,
        probe: &mut dyn FnMut(CommitPoint) -> Result<(), CellError>,
    ) -> Result<(T, CommitOutcome), GuardedError<X>> {
        self.refuse_fork_write()?;
        guest::check_origin(
            origin,
            batch,
            installation.as_ref().map(|install| install.input),
        )?;
        if batch.effects.iter().any(|e| {
            matches!(
                e,
                EffectRow::ClaimPerform { .. }
                    | EffectRow::ReconcileOutbox { .. }
                    | EffectRow::RecordCompensation { .. }
                    | EffectRow::RecordLateOutcome { .. }
            )
        }) {
            self.refuse_perform_in_fork()?;
        }
        if !matches!(origin, CommitOrigin::Retained(_))
            && batch.effects.iter().any(|e| matches!(e, EffectRow::Enqueue { command } if command.enqueue_position.is_some()))
        {
            return Err(CellError::ComputeRefused("outbox.enqueue_position_reserved").into());
        }
        let pre_tx_rev = self.conn.read_cache_revision()?;
        let admitted_boundary = Cell::new(self.quantity_boundary.get());
        let boundary_def_ver = Cell::new(None::<Option<u64>>);
        let installed_law_checked = Cell::new(None::<u64>);
        let provisioned_history = RefCell::new(None);
        let committed_install = RefCell::new(None);
        let moved_counts = RefCell::new(None);
        let moved_tallies = RefCell::new(None);
        let result = self.conn.transaction(|| -> Result<_, GuardedError<X>> {
            probe(CommitPoint::Begun)?;
            if let CommitOrigin::Provisioning(identity, fresh_identity) = origin
                && let Some(receipt) = self.provision_in_tx(
                    &batch.scope,
                    identity,
                    fresh_identity,
                    &admitted_boundary,
                    &provisioned_history,
                )?
            {
                return Ok((T::default(), CommitOutcome::Replayed(receipt)));
            }
            crate::open_checkpoint::check_fence(&self.conn)?;
            self.refuse_fork_write()?;
            let retained = match origin {
                CommitOrigin::Retained(record) => Some(record),
                CommitOrigin::Host { .. } | CommitOrigin::Current | CommitOrigin::Provisioning(..) => None,
            };
            let actual_version = active_definition_version(&self.conn)?;
            if let Some(expected) = *self.action_definitions_version.lock().map_err(|e| {
                CellError::Engine(format!("action definitions fence poisoned: {e}"))
            })? && actual_version != Some(expected)
            {
                return Err(CellError::DefinitionVersionConflict { expected: Some(expected), actual: actual_version }.into());
            }
            crate::read::refuse_stale_model(&self.conn, &self.model, actual_version)?;
            let joined_markings =
                Cell::new(installation.is_none() && self.model.saves_joined_markings(batch)?);
            if let Some(install) = &installation {
                let marks_saved = match retained {
                    Some(record) => record.storage_version.effective() >= JOINED_MARKINGS_VERSION,
                    None => !marked_after_saving(&self.conn, &self.model, install.candidate_model)?
                        .is_empty(),
                };
                if marks_saved {
                    crate::engine_release::raise_stamp(&self.conn, JOINED_MARKINGS_VERSION)?;
                    joined_markings.set(true);
                }
            }
            let had_members = installation.is_some()
                && retained.is_none()
                && HostReader::new(&self.conn, &self.model).has_had_members()?;
            let (version, install_record, synthetic_batch) = if let Some(install) = &installation {
                let preflight = preflight_definition_install(
                    &self.conn, &self.model, install, actual_version, retained,
                    (Some(batch.scope.as_str()), &self.earlier_markings),
                )?;
                crate::definition_scope::check_install_policy(&self.conn, install.input, matches!(origin, CommitOrigin::Provisioning(..)))?;
                crate::definition_scope::bind_cell_scope(&self.conn, batch.scope.as_str())?;
                installed_law_checked.set(Some(preflight.migration.law_checked));
                crate::migration::apply_model_migration(&self.conn, &self.model, install.candidate_model, &preflight.migration, Self::added_defaults(self))?;
                let version = preflight.installed.version;
                let mut event_batch = batch.clone();
                crate::quantity::install::attach(&mut event_batch, preflight.quantity, version);
                event_batch.events = vec![definition_event(
                    version, actual_version, &install.input.receipt_sha256,
                    &install.input.registry, &install.input.diff, install.input.readmission.as_ref(),
                )?];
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
            let prior_receipt = effective_batch
                .idempotency_key
                .as_ref()
                .map(|k| receipt_by_key(&self.conn, &effective_batch.world, k))
                .transpose()?
                .flatten();
            if install_record.is_some() && prior_receipt.is_some() {
                return Err(CellError::IdempotencyConflict(effective_batch.idempotency_key.clone().unwrap_or_default()).into());
            }
            let floor = crate::quantity::clock_floor(&self.conn)?;
            let mut reconciled = effective_batch.clone();
            if matches!(origin, CommitOrigin::Host { .. })
                && prior_receipt.is_none()
                && crate::function_receipt::follows_floor(&self.conn, &reconciled)?
            {
                reconciled.logical_time = reconciled.logical_time.max(floor);
            }
            if matches!(origin, CommitOrigin::Host { auto_fence: true, .. })
                && let Some(requests) = reconciled.quantity.as_mut()
            {
                if let Some(prior_requests) = prior_receipt.as_ref().and_then(|p| p.body.quantity.as_ref()) {
                    if requests.0.len() == prior_requests.0.len()
                        && requests.0.iter().zip(&prior_requests.0).all(|(r, p)| {
                            r.version == p.version && r.ledger_id == p.ledger_id && r.operation == p.operation
                        })
                    {
                        for (req, prev) in requests.0.iter_mut().zip(&prior_requests.0) {
                            req.balance_versions.clone_from(&prev.balance_versions);
                        }
                    }
                } else if prior_receipt.is_none() {
                    for request in &mut requests.0 {
                        request.balance_versions = crate::quantity::balance_versions(&self.conn, &reconciled.world, request)?;
                    }
                }
            }
            if let Some(prior) = &prior_receipt
                && prior.body.quantity.is_some() != reconciled.quantity.is_some()
            {
                return Err(CellError::IdempotencyConflict(reconciled.idempotency_key.unwrap_or_default()).into());
            }
            if let Some(prior) = &prior_receipt
                && let Some(requests) = &reconciled.quantity
            {
                reconciled.logical_time = prior.body.logical_time;
                for req in requests.iter() {
                    crate::quantity::check_request(&self.conn, &reconciled, req)?;
                }
            }
            let quantity_input = reconciled
                .quantity
                .is_some()
                .then(|| match submitted {
                    Some(input) => Ok(input.clone()),
                    None => crate::quantity::retry_input(effective_batch),
                })
                .transpose()?;
            if let Some(input) = &quantity_input {
                let pinned = prior_receipt.as_ref().map_or(version, |p| p.body.definitions_version);
                reconciled.quantity_intent = QuantityIntentPin::Pinned(crate::quantity::retry_identity(input, pinned)?);
            }
            if let Some(prior) = &prior_receipt
                && let Some(request) = &reconciled.quantity
            {
                reconciled.logical_time = prior.body.logical_time;
                let replay = prior.body.quantity_intent.as_ref().zip(reconciled.quantity_intent.as_ref())
                    .map(|(recorded, incoming)| decision::replay(recorded, incoming, prior));
                if !matches!(replay, Some(decision::Route::Reuse(_))) || reconciled.quantity != prior.body.quantity {
                    return Err(CellError::IdempotencyConflict(reconciled.idempotency_key.unwrap_or_default()).into());
                }
                crate::quantity::verify_replay(&self.conn, &reconciled, request)?;
                return Ok((T::default(), CommitOutcome::Replayed(prior.clone())));
            }
            let boundary = if installation.is_none()
                && reconciled.quantity.is_none()
                && let Some(rev) = pre_tx_rev
                && self.boundary_validated.get() == Some((rev, actual_version))
            {
                self.quantity_boundary.get()
            } else {
                crate::quantity::admission_boundary(&self.conn, self.quantity_boundary.get())?
            };
            boundary_def_ver.set(Some(if install_record.is_some() {
                Some(version)
            } else {
                actual_version
            }));
            let commit_store_format = match origin {
                CommitOrigin::Retained(record) => record.store_format.as_str(),
                CommitOrigin::Host { .. }
                | CommitOrigin::Current
                | CommitOrigin::Provisioning(..) => STORE_FORMAT,
            };
            let (quantity_batch, new_boundary) = crate::quantity::admit_events(
                &self.conn,
                &self.model,
                &reconciled,
                boundary,
                prior_receipt.as_ref(),
                commit_store_format,
            )?;
            admitted_boundary.set(boundary.or(new_boundary));
            let effective_batch = &quantity_batch;
            if let Some(key) = &batch.idempotency_key
                && let Some(receipt) = prior_receipt
            {
                let request_hash = hash_json(effective_batch)?;
                if let decision::Route::Reuse(receipt) = decision::replay(
                    &receipt.body.request_hash, &request_hash, &receipt,
                ) {
                    if let Some(request) = &effective_batch.quantity {
                        crate::quantity::verify_replay(&self.conn, effective_batch, request)?;
                    }
                    return Ok((T::default(), CommitOutcome::Replayed(receipt.clone())));
                }
                return Err(CellError::IdempotencyConflict(key.clone()).into());
            }
            let commit_model = installation.as_ref().map_or(&self.model, |i| i.candidate_model);
            let tx_verified_receipts = RefCell::default();
            let reader = HostReader::new(&self.conn, commit_model)
                .with_transaction_verified_receipts(&tx_verified_receipts);
            if effective_batch.logical_time < floor {
                return Err(CellError::Quantity(norn_kernel::quantity::QuantityError::ClockRegression).into());
            }
            if let CommitOrigin::Host { settlement: Some(s), .. } = origin
                && !self.record_parked_in_tx(&s.command_id, s.generation, &s.outcome)?
            {
                return Err(CellError::NotPending(Consumption::Result {
                    command_id: s.command_id.clone(),
                    generation: s.generation,
                }).into());
            }
            let (admitted, evidence) = guard(&reader).map_err(GuardedError::Guard)?;
            let traversed_link_markings = match origin {
                CommitOrigin::Host { link_reads, .. } => {
                    crate::link_lineage::traversed_link_markings(&reader, &effective_batch.world, link_reads)?
                }
                CommitOrigin::Current | CommitOrigin::Provisioning(..) | CommitOrigin::Retained(_) => BTreeSet::new(),
            };
            let consumed_input = export_journal::consumed_input(&reader, effective_batch.consumes.as_ref())?;
            let commit_seq = reader.next_commit_seq()?;
            let old_commits = commit_seq.saturating_sub(1);
            if let CommitOrigin::Retained(r) = origin
                && (r.batch != *effective_batch
                    || r.model_hash != commit_model.model_hash()
                    || r.ddl_hash != commit_model.ddl_hash()
                    || r.ddl_sql != commit_model.ddl_sql()
                    || r.receipt.body.commit_seq != commit_seq)
            {
                return Err(CellError::HistoricalValueUnproven("retained replay input differs".to_owned()).into());
            }
            let checked = CheckedBatch::verify(
                origin, batch, quantity_batch, old_commits, evidence, traversed_link_markings,
            )?;
            let request_hash = checked.digest().to_owned();
            let effective_batch = checked.operations();
            let counted = installation
                .is_none()
                .then(|| self.groups_before_write(&reader, effective_batch, old_commits))
                .flatten();
            let tallied = installation
                .is_none()
                .then(|| self.tallied_before_write(&reader, effective_batch, old_commits))
                .flatten();
            let saving_model = match origin {
                CommitOrigin::Retained(record)
                    if record.storage_version.effective() < JOINED_MARKINGS_VERSION =>
                {
                    commit_model.as_saved()?
                }
                CommitOrigin::Host { .. }
                | CommitOrigin::Current
                | CommitOrigin::Provisioning(..)
                | CommitOrigin::Retained(_) => commit_model,
            };
            let receipt = checked.apply(self, commit_model, |permit| {
                let mut writer = Writer::new(&self.conn, saving_model, permit)
                    .with_verified_receipts(&tx_verified_receipts)
                    .with_joined_markings(&joined_markings);
                let effective_batch = writer.batch();
                if let CommitOrigin::Retained(record) = origin {
                    writer.recorded = Some(&record.receipt.body.written);
                }
                let install_record = if let (Some(install), Some(mut record)) = (installation.as_ref(), install_record) {
                    record.installed.commit_seq = commit_seq;
                    persist_definition_rows(&self.conn, version, commit_seq, &record, install.candidate_model.ddl_hash())?;
                    committed_install.replace(Some(record.installed.clone()));
                    Some(record)
                } else {
                    None
                };
                if !matches!(origin, CommitOrigin::Retained(_)) {
                    writer.admit_created_identities()?;
                }
                let mut written = writer.apply_writes()?;
                if let Some(pin) = self.fork.as_ref() {
                    for row in &mut written {
                        row.fork_world = Some(pin.world.clone());
                    }
                }
                let quantity_result = writer.apply_quantity()?;
                probe(CommitPoint::FactsApplied)?;
                let linked = writer.apply_links(matches!(origin, CommitOrigin::Host { .. }))?;
                probe(CommitPoint::LinksApplied)?;
                crate::identity::validate_commit(
                    &writer.reader(),
                    effective_batch,
                    actual_version,
                    !matches!(origin, CommitOrigin::Retained(_)),
                )?;
                if !matches!(origin, CommitOrigin::Retained(_)) {
                    writer
                        .counting_reader(commit_model)
                        .keep_a_keeper(effective_batch, (installation.is_some(), had_members))?;
                }
                let (first_event_seq, ledger_head, entries) = writer.append_events(self.fork.as_ref())?;
                if matches!(origin, CommitOrigin::Retained(_)) {
                    writer.reader().recall_holds(&effective_batch.events, commit_seq)?;
                }
                if let Some(boundary) = new_boundary {
                    crate::quantity::establish_boundary(&self.conn, boundary)?;
                }
                probe(CommitPoint::EventsAppended)?;
                writer.apply_effects()?;
                probe(CommitPoint::EffectsEnqueued)?;
                let mut scheduled: Vec<String> = effective_batch
                    .effects
                    .iter()
                    .filter_map(|e| if let EffectRow::Schedule { timer } = e { Some(timer.timer_id.clone()) } else { None })
                    .collect();
                let quantity = ReceiptQuantityRequests::from_option(effective_batch.quantity.clone());
                let quantity_result = ReceiptQuantityResults::from_option(quantity_result);
                if let (Some(requests), Some(results)) = (quantity.as_ref(), quantity_result.as_ref()) {
                    for (req, res) in requests.iter().zip(results.iter()) {
                        if let Some((id, r)) = &res.reservation
                            && r.status.is_open()
                        {
                            scheduled.push(crate::quantity::expiry_timer_id(&effective_batch.world, &req.ledger_id, id)?);
                        }
                    }
                }
                let event_count = u64::try_from(effective_batch.events.len())
                    .map_err(|_overflow| CellError::OutOfRange("event count"))?;
                let next_ledger_seq =
                    crate::history_selection::receipt_last_sequence(first_event_seq, event_count)
                        .ok_or(CellError::OutOfRange("ledger head sequence"))?;
                let (receipt, charge) = writer.write_receipt(ReceiptBody {
                    commit_seq,
                    definitions_version: version,
                    world: effective_batch.world.clone(),
                    logical_time: effective_batch.logical_time,
                    idempotency_key: effective_batch.idempotency_key.clone(),
                    request_hash,
                    quantity,
                    quantity_result,
                    quantity_intent: effective_batch.quantity_intent.clone(),
                    consumed: effective_batch.consumes.clone(),
                    written,
                    linked,
                    first_event_seq,
                    event_count,
                    ledger_head,
                    enqueued: effective_batch
                        .effects
                        .iter()
                        .filter_map(|e| if let EffectRow::Enqueue { command } = e { Some(command.command_id.clone()) } else { None })
                        .collect(),
                    scheduled,
                    fork_pin: self.fork.clone(),
                    atomic_through: match origin {
                        CommitOrigin::Retained(r) => r.receipt.body.atomic_through,
                        CommitOrigin::Host { .. } | CommitOrigin::Current | CommitOrigin::Provisioning(..) => AtomicBackfillSpan::None,
                    },
                })?;
                let opens_reports = effective_batch.events.iter().any(OpenedReports::records);
                if opens_reports {
                    crate::engine_release::raise_stamp(&self.conn, OPENED_REPORTS_VERSION)?;
                }
                let names_sources = effective_batch.result_sources.is_some();
                if names_sources {
                    crate::engine_release::raise_stamp(&self.conn, RESULT_SOURCES_VERSION)?;
                }
                let installs_membership = installation.is_some() && commit_model.membership().is_some();
                if installs_membership {
                    crate::engine_release::raise_stamp(&self.conn, MEMBERSHIP_VERSION)?;
                }
                if writer.keeps_values {
                    crate::engine_release::raise_stamp(&self.conn, KEPT_VALUES_VERSION)?;
                }
                let record_storage_version = match origin {
                    CommitOrigin::Retained(r) => r.storage_version.as_option(),
                    CommitOrigin::Host { .. } | CommitOrigin::Current | CommitOrigin::Provisioning(..) => {
                        Some(crate::engine_release::record_version(&[
                            (joined_markings.get(), JOINED_MARKINGS_VERSION),
                            (writer.link_order_needed, LINK_ORDER_VERSION),
                            (opens_reports, OPENED_REPORTS_VERSION),
                            (names_sources, RESULT_SOURCES_VERSION),
                            (installs_membership, MEMBERSHIP_VERSION),
                            (writer.keeps_values, KEPT_VALUES_VERSION),
                        ]))
                    }
                };
                self.conn.execute(
                    r#"UPDATE "_norn_clock" SET logical_time=?1,commit_seq=?2,receipt_hash=?3 WHERE id=1"#,
                    params![to_i64(receipt.body.logical_time, "cell clock")?, to_i64(receipt.body.commit_seq, "clock commit")?, receipt.hash],
                )?;
                crate::transparency::persist_leaf_nodes(&self.conn, receipt.body.commit_seq, &receipt.hash)?;
                let sight = self.record_sight(effective_batch, commit_seq)?;
                let (export_head_hash, entry) = export_journal::record(
                    &self.conn, commit_model, commit_store_format, effective_batch, quantity_input.as_ref(),
                    (&receipt, charge), consumed_input.as_ref(), install_record.as_ref(), record_storage_version, &entries, &sight,
                )?;
                writer.check_versions(&entry)?;
                moved_counts.replace(counted.and_then(|before| {
                    let written = writer.counting_reader(commit_model);
                    self.groups_after_write(&written, before)
                }));
                moved_tallies.replace(tallied.and_then(|before| {
                    let written = writer.counting_reader(commit_model);
                    self.tallied_after_write(&written, before)
                }));
                if let Some(key) = self.conn.checkpoint_key() {
                    let mut next_log = self.transparency.borrow().clone();
                    if next_log.len().checked_add(1) == Some(receipt.body.commit_seq) {
                        next_log.push(&receipt.hash);
                    } else {
                        next_log = crate::transparency::load(&self.conn)?;
                    }
                    let next_head = LedgerHead {
                        seq: next_ledger_seq,
                        hash: receipt.body.ledger_head.clone(),
                        commits: receipt.body.commit_seq,
                    };
                    let checked = crate::open_checkpoint::checked(
                        &self.conn,
                        commit_model,
                        &next_head,
                        Some(export_head_hash),
                        admitted_boundary.get(),
                        &next_log,
                    )?;
                    crate::open_checkpoint::persist(&self.conn, key, checked)?;
                }
                Ok(receipt)
            })?;
            probe(CommitPoint::ReceiptWritten)?;
            Ok((admitted, CommitOutcome::Committed(receipt)))
        })?;
        self.quantity_boundary.set(admitted_boundary.get());
        if let Some((transparency, head)) = provisioned_history.into_inner() {
            self.transparency.replace(transparency);
            self.tail.replace(Some(head.clone()));
            self.verified.replace(head);
        }
        if let Some(law_checked) = installed_law_checked.get() {
            self.law_checked.set(law_checked);
        }
        if let (Some(install), Some(installed)) = (&installation, committed_install.into_inner())
            && let Some(committed) = install.committed
        {
            committed.replace(Some(installed));
        }
        if let Some(def_ver) = boundary_def_ver.get()
            && let Ok(Some(post_rev)) = self.conn.read_cache_revision()
        {
            self.boundary_validated.set(Some((post_rev, def_ver)));
        } else {
            self.boundary_validated.set(None);
        }
        match result {
            (admitted, CommitOutcome::Replayed(receipt)) => {
                Ok((admitted, CommitOutcome::Replayed(receipt)))
            }
            (admitted, CommitOutcome::Committed(receipt)) => {
                self.keep_counts(moved_counts.into_inner());
                self.keep_tallies(moved_tallies.into_inner());
                if self.transparency.borrow().len().checked_add(1) == Some(receipt.body.commit_seq)
                {
                    self.transparency.borrow_mut().push(&receipt.hash);
                    let held = self.tail.borrow().as_ref().map(|head| head.commits);
                    if held.and_then(|held| held.checked_add(1)) == Some(receipt.body.commit_seq)
                        && let Some(seq) = crate::history_selection::receipt_last_sequence(
                            receipt.body.first_event_seq,
                            receipt.body.event_count,
                        )
                    {
                        self.tail.replace(Some(LedgerHead {
                            seq,
                            hash: receipt.body.ledger_head.clone(),
                            commits: receipt.body.commit_seq,
                        }));
                    }
                } else if let Err(error) = self.refresh_transparency() {
                    tracing::warn!(%error, "committed receipt; transparency cache refresh deferred");
                }
                #[cfg(feature = "native")]
                self.export_notify.notify_one();
                probe(CommitPoint::Committed).map_err(GuardedError::Store)?;
                Ok((admitted, CommitOutcome::Committed(receipt)))
            }
        }
    }

    pub fn record_performed(
        &mut self,
        command_id: &str,
        generation: u64,
        outcome: &Value,
    ) -> Result<bool, CellError> {
        self.refuse_perform_in_fork()?;
        self.record_head_result(command_id, generation, outcome)
    }

    pub fn inject(&mut self, observation_id: &str, observed: &Value) -> Result<bool, CellError> {
        self.write_tx(|| inject_observation(&self.conn, observation_id, observed))
    }
}

pub(crate) fn inject_observation<E: SqlEngine>(
    conn: &E,
    observation_id: &str,
    observed: &Value,
) -> Result<bool, CellError> {
    if conn
        .query_optional(
            &format!("SELECT 1 FROM \"{INBOX}\" WHERE \"observation_id\" = ?1"),
            params![observation_id],
            |row| row.get::<i64>(0),
        )?
        .is_some()
    {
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
        &format!("INSERT INTO \"{INBOX}\" (\"position\", \"observation_id\", \"observed\", \"consumed_commit_seq\") VALUES (?1, ?2, ?3, NULL)"),
        params![position, observation_id, serialized],
    )?;
    Ok(true)
}
