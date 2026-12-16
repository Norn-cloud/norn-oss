#![doc = " The versioned resource-limit profile."]
#![doc = ""]
#![doc = " A [`ResourceLimitProfile`] is declarative data: the synchronous budget a"]
#![doc = " cell turn is admitted under. It is versioned, content-addressed with"]
#![doc = " `norn-canonical` (Norn1 canonical JSON, domain-tagged SHA-256), and its"]
#![doc = " [`LimitProfileRef`] (id + version + hash) is recorded in receipts so a"]
#![doc = " receipt names the exact limits it was admitted under."]
#![doc = ""]
#![doc = " **Every number here is a v1 qualification target pending measurement**,"]
#![doc = " not a benchmark result. Changes to fuel budgets or per-turn aggregate caps"]
#![doc = " require a new profile version and hash, never an edit of `norn.limits/1`."]
#![doc = ""]
#![doc = " This module only defines and hashes the data. `norn-kernel` enforces"]
#![doc = " envelope counts and slice/byte ingress limits. Expression evaluation"]
#![doc = " charges fuel; CPU calibration and memory allocation metering remain targets."]
#![doc = ""]
#![doc = " Units: durations are integer microseconds, sizes are bytes (`u64`), counts"]
#![doc = " are `u32`, and fuel is the Norn ZEN metering unit (`zen_expression::meter`"]
#![doc = " cost units: one per executed VM opcode, graph-node visit, and decision-table"]
#![doc = " row, plus data-proportional builtin charges)."]

use std::collections::BTreeMap;
use std::fmt;

use norn_canonical::{CanonicalJsonError, HashProfile, JsonValue};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::RuntimeValue;

#[doc = " Identifier of the shipped default profile family."]
pub const NORN_LIMITS_PROFILE_ID: &str = "norn.limits";

#[doc = " Version of the shipped default profile."]
pub const NORN_LIMITS_V1_VERSION: u32 = 1;

#[doc = " Pinned content hash of `norn.limits/1`: lower-case hex SHA-256 of"]
#[doc = " `NORN1_DOMAIN_TAG || canonical_json(ResourceLimitProfile::norn_limits_v1())`."]
#[doc = ""]
#[doc = " Golden value. A change here means the profile's bytes changed, which must"]
#[doc = " be a new profile version instead (tested in `tests/limit_profile.rs`)."]
pub const NORN_LIMITS_V1_SHA256: &str =
    "1f0296b10aa2d862ce777ad83183c7e184e69be9891ef0a4c442df36e53c6f05";

#[doc = " The hash profile the limit-profile content hash is computed under."]
pub const LIMIT_PROFILE_HASH_PROFILE: HashProfile = HashProfile::Norn1;

#[doc = " Host storage limit: maximum physical `SQLite` columns per projected object"]
#[doc = " or link table."]
#[doc = ""]
#[doc = " Projected tables keep their system columns and earliest stored properties"]
#[doc = " as physical columns within this budget and spill any remaining stored"]
#[doc = " properties into `_overflow`. Both `norn-projections::sqlite_ddl` (table"]
#[doc = " DDL emission) and `norn-checker::widget_ux` (rejecting query filter/sort"]
#[doc = " properties that spill into `_overflow`) consume this single canonical"]
#[doc = " constant."]
pub const MAX_SQLITE_COLUMNS_PER_TABLE: usize = 100;

const KIB: u64 = 1024;
const MIB: u64 = 1024 * 1024;

#[doc = " A versioned resource-limit profile."]
#[doc = ""]
#[doc = " All values are v1 qualification targets pending measurement."]
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ResourceLimitProfile {
    #[doc = " Profile family identifier, e.g. `norn.limits`."]
    pub id: String,
    #[doc = " Profile version within the family. Any changed value is a new version."]
    pub version: u32,
    #[doc = " One warm `decide`."]
    pub decide: DecideBudget,
    #[doc = " The whole synchronous cell turn: one aggregate budget."]
    pub turn: TurnBudget,
    #[doc = " The declared input slice."]
    pub slice: SliceLimits,
    #[doc = " Working memory."]
    pub memory: MemoryLimits,
    #[doc = " The per-decision output envelope."]
    pub envelope: EnvelopeLimits,
    #[doc = " An inline custom helper, only if ever admits one."]
    pub helper: HelperLimits,
    #[doc = " Bounds on an analytical question. Absent from `norn.limits/1`, whose"]
    #[doc = " bytes and hash are unchanged; a profile without them bounds questions"]
    #[doc = " by [`QuestionLimits::DEFAULT`] (see"]
    #[doc = " [`ResourceLimitProfile::question_limits`])."]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub question: Option<QuestionLimits>,
    #[doc = " Default and hard-ceiling bounds on runtime string and collection field"]
    #[doc = " values. Absent from `norn.limits/1`, whose bytes and hash are unchanged;"]
    #[doc = " a profile without them bounds values by [`ValueLimits::DEFAULT`] (see"]
    #[doc = " [`ResourceLimitProfile::value_limits`])."]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<ValueLimits>,
}

#[doc = " Default maximum Unicode scalar values for an unannotated string field."]
pub const DEFAULT_STRING_MAX_CHARS: u32 = 65_536;
#[doc = " Default maximum UTF-8 bytes for an unannotated string field (64 KiB)."]
pub const DEFAULT_STRING_MAX_BYTES: u64 = 64 * KIB;
#[doc = " Hard profile ceiling on Unicode scalar values for an explicitly annotated"]
#[doc = " string field."]
pub const HARD_STRING_MAX_CHARS: u32 = 1_048_576;
#[doc = " Hard profile ceiling on UTF-8 bytes for an explicitly annotated string field"]
#[doc = " (1 MiB)."]
pub const HARD_STRING_MAX_BYTES: u64 = MIB;
#[doc = " Default maximum element count for an unannotated collection or array field."]
pub const DEFAULT_COLLECTION_MAX_ITEMS: u32 = 1_000;
#[doc = " Default maximum canonical JSON bytes for an unannotated collection or array"]
#[doc = " field (256 KiB)."]
pub const DEFAULT_COLLECTION_MAX_CANONICAL_BYTES: u64 = 256 * KIB;
#[doc = " Hard profile ceiling on element count for an explicitly annotated collection"]
#[doc = " or array field."]
pub const HARD_COLLECTION_MAX_ITEMS: u32 = 10_000;
#[doc = " Hard profile ceiling on canonical JSON bytes for an explicitly annotated"]
#[doc = " collection or array field (1 MiB)."]
pub const HARD_COLLECTION_MAX_CANONICAL_BYTES: u64 = MIB;

#[doc = " Default and hard-ceiling bounds for runtime string and collection/array"]
#[doc = " field values, distinguishing element counts (`u32`) from canonical/UTF-8"]
#[doc = " byte sizes (`u64`)."]
#[doc = ""]
#[doc = " Unannotated fields inherit the `default_*` caps. Explicit author bounds"]
#[doc = " (`maxLength`, `maxItems`, `maxBytes`, `maxLen`) override the default when"]
#[doc = " tighter or higher, up to the `hard_*` profile ceiling:"]
#[doc = " `min(explicit_author_bound, hard_ceiling)`. Overflow is always refused"]
#[doc = " without silent truncation."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ValueLimits {
    #[doc = " Default maximum Unicode scalar values for an unannotated string field."]
    pub default_string_max_chars: u32,
    #[doc = " Default maximum UTF-8 bytes for an unannotated string field."]
    pub default_string_max_bytes: u64,
    #[doc = " Hard ceiling on Unicode scalar values for an explicitly annotated string field."]
    pub hard_string_max_chars: u32,
    #[doc = " Hard ceiling on UTF-8 bytes for an explicitly annotated string field."]
    pub hard_string_max_bytes: u64,
    #[doc = " Default maximum element count for an unannotated collection or array field."]
    pub default_collection_max_items: u32,
    #[doc = " Default maximum canonical JSON bytes for an unannotated collection or array field."]
    pub default_collection_max_canonical_bytes: u64,
    #[doc = " Hard ceiling on element count for an explicitly annotated collection or array field."]
    pub hard_collection_max_items: u32,
    #[doc = " Hard ceiling on canonical JSON bytes for an explicitly annotated collection or array field."]
    pub hard_collection_max_canonical_bytes: u64,
}

#[doc = " Reason a runtime string or collection value exceeded its effective"]
#[doc = " [`ValueLimits`] bound."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ValueBoundViolation {
    #[doc = " String Unicode scalar count exceeded its effective character bound."]
    StringChars {
        #[doc = " Actual Unicode scalar count."]
        actual: u64,
        #[doc = " Effective character bound."]
        limit: u64,
    },
    #[doc = " String UTF-8 byte length exceeded its effective byte bound."]
    StringBytes {
        #[doc = " Actual UTF-8 byte length."]
        actual: u64,
        #[doc = " Effective byte bound."]
        limit: u64,
    },
    #[doc = " Collection or object entry count exceeded its effective item bound."]
    CollectionItems {
        #[doc = " Actual item count."]
        actual: usize,
        #[doc = " Effective item bound."]
        limit: u32,
    },
    #[doc = " Collection canonical JSON byte size exceeded its effective byte bound."]
    CollectionBytes {
        #[doc = " Actual canonical JSON byte length."]
        actual: u64,
        #[doc = " Effective canonical byte bound."]
        limit: u64,
    },
    #[doc = " Collection could not be canonically encoded for byte-size verification."]
    CollectionEncoding {
        #[doc = " Why canonical encoding failed."]
        reason: String,
    },
}

impl fmt::Display for ValueBoundViolation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::StringChars { actual, limit } => {
                write!(f, "has {actual} characters, more than maxLength {limit}")
            }
            Self::StringBytes { actual, limit } => {
                write!(
                    f,
                    "has {actual} UTF-8 bytes, more than string byte limit {limit}"
                )
            }
            Self::CollectionItems { actual, limit } => {
                write!(
                    f,
                    "has {actual} items, more than collection item limit {limit}"
                )
            }
            Self::CollectionBytes { actual, limit } => {
                write!(
                    f,
                    "has {actual} canonical bytes, more than collection byte limit {limit}"
                )
            }
            Self::CollectionEncoding { reason } => {
                write!(f, "collection cannot be canonically encoded: {reason}")
            }
        }
    }
}

impl std::error::Error for ValueBoundViolation {}

impl ValueLimits {
    #[doc = " The safe default bounds applied when a profile omits `value`."]
    pub const DEFAULT: Self = Self {
        default_string_max_chars: DEFAULT_STRING_MAX_CHARS,
        default_string_max_bytes: DEFAULT_STRING_MAX_BYTES,
        hard_string_max_chars: HARD_STRING_MAX_CHARS,
        hard_string_max_bytes: HARD_STRING_MAX_BYTES,
        default_collection_max_items: DEFAULT_COLLECTION_MAX_ITEMS,
        default_collection_max_canonical_bytes: DEFAULT_COLLECTION_MAX_CANONICAL_BYTES,
        hard_collection_max_items: HARD_COLLECTION_MAX_ITEMS,
        hard_collection_max_canonical_bytes: HARD_COLLECTION_MAX_CANONICAL_BYTES,
    };

    #[doc = " Effective Unicode scalar limit: `min(explicit, hard_string_max_chars)`"]
    #[doc = " when annotated, else `default_string_max_chars`."]
    #[must_use]
    pub fn effective_string_max_chars(&self, explicit: Option<u64>) -> u64 {
        match explicit {
            Some(bound) => bound.min(u64::from(self.hard_string_max_chars)),
            None => u64::from(self.default_string_max_chars),
        }
    }

    #[doc = " Effective UTF-8 byte limit for a text property whose author bound is in"]
    #[doc = " Unicode scalars: `min(min(explicit, hard_chars) * 4, hard_bytes)` when"]
    #[doc = " annotated, else `default_string_max_bytes`."]
    #[must_use]
    pub fn effective_string_max_bytes(&self, explicit_chars: Option<u64>) -> u64 {
        match explicit_chars {
            Some(chars) => chars
                .min(u64::from(self.hard_string_max_chars))
                .saturating_mul(4)
                .min(self.hard_string_max_bytes),
            None => self.default_string_max_bytes,
        }
    }

    #[doc = " Effective UTF-8 byte limit when an explicit author bound is already in"]
    #[doc = " UTF-8 bytes (e.g. `CoreType::Text { max_bytes }`)."]
    #[must_use]
    pub fn effective_string_byte_bound(&self, explicit_bytes: Option<u32>) -> u64 {
        match explicit_bytes {
            Some(bytes) => u64::from(bytes).min(self.hard_string_max_bytes),
            None => self.default_string_max_bytes,
        }
    }

    #[doc = " Effective collection element count limit: `min(explicit, hard_collection_max_items)`"]
    #[doc = " when annotated, else `default_collection_max_items`."]
    #[must_use]
    pub fn effective_collection_max_items(&self, explicit: Option<u32>) -> u32 {
        match explicit {
            Some(items) => items.min(self.hard_collection_max_items),
            None => self.default_collection_max_items,
        }
    }

    #[doc = " Effective collection canonical byte limit:"]
    #[doc = " `min(explicit, hard_collection_max_canonical_bytes)` when annotated,"]
    #[doc = " else `default_collection_max_canonical_bytes`."]
    #[must_use]
    pub fn effective_collection_max_canonical_bytes(&self, explicit: Option<u64>) -> u64 {
        match explicit {
            Some(bytes) => bytes.min(self.hard_collection_max_canonical_bytes),
            None => self.default_collection_max_canonical_bytes,
        }
    }

    #[doc = " Check `text` against effective character and UTF-8 byte bounds without"]
    #[doc = " truncation."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " Returns [`ValueBoundViolation::StringChars`] or"]
    #[doc = " [`ValueBoundViolation::StringBytes`] when `text` exceeds the effective"]
    #[doc = " bound."]
    pub fn check_text(
        &self,
        text: &str,
        explicit_max_chars: Option<u64>,
    ) -> Result<(), ValueBoundViolation> {
        let bytes = u64::try_from(text.len()).unwrap_or(u64::MAX);
        let max_chars = self.effective_string_max_chars(explicit_max_chars);
        if bytes > max_chars {
            let chars = u64::try_from(text.chars().count()).unwrap_or(u64::MAX);
            if chars > max_chars {
                return Err(ValueBoundViolation::StringChars {
                    actual: chars,
                    limit: max_chars,
                });
            }
        }
        let max_bytes = self.effective_string_max_bytes(explicit_max_chars);
        if bytes > max_bytes {
            return Err(ValueBoundViolation::StringBytes {
                actual: bytes,
                limit: max_bytes,
            });
        }
        Ok(())
    }

    #[doc = " Check a collection's item count against its effective bound."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " Returns [`ValueBoundViolation::CollectionItems`] when `actual` exceeds"]
    #[doc = " the effective element count limit."]
    pub fn check_collection_items(
        &self,
        actual: usize,
        explicit_max_items: Option<u32>,
    ) -> Result<(), ValueBoundViolation> {
        let limit = self.effective_collection_max_items(explicit_max_items);
        if u64::try_from(actual).unwrap_or(u64::MAX) > u64::from(limit) {
            return Err(ValueBoundViolation::CollectionItems { actual, limit });
        }
        Ok(())
    }

    #[doc = " Check a collection's canonical byte length against its effective bound."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " Returns [`ValueBoundViolation::CollectionBytes`] when `actual` exceeds"]
    #[doc = " the effective canonical byte limit."]
    pub fn check_collection_bytes(
        &self,
        actual: u64,
        explicit_max_bytes: Option<u64>,
    ) -> Result<(), ValueBoundViolation> {
        let limit = self.effective_collection_max_canonical_bytes(explicit_max_bytes);
        if actual > limit {
            return Err(ValueBoundViolation::CollectionBytes { actual, limit });
        }
        Ok(())
    }

    #[doc = " Recursively enforce default string and collection bounds on an arbitrary"]
    #[doc = " [`RuntimeValue`] (for `json-ext` and dynamic payload fields), checking"]
    #[doc = " item counts, nested strings, and outermost canonical JSON bytes without"]
    #[doc = " truncation."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " Returns the first [`ValueBoundViolation`] encountered."]
    pub fn check_runtime_value(&self, value: &RuntimeValue) -> Result<(), ValueBoundViolation> {
        self.check_runtime_value_inner(value, true)
    }

    fn check_runtime_value_inner(
        &self,
        value: &RuntimeValue,
        measure_collection_bytes: bool,
    ) -> Result<(), ValueBoundViolation> {
        match value {
            RuntimeValue::Null | RuntimeValue::Bool(_) | RuntimeValue::Number(_) => Ok(()),
            RuntimeValue::String(text) => self.check_text(text, None),
            RuntimeValue::Array(items) => {
                self.check_collection_items(items.len(), None)?;
                for item in items {
                    self.check_runtime_value_inner(item, false)?;
                }
                if measure_collection_bytes {
                    let byte_len = value.canonical_byte_len().map_err(|error| {
                        ValueBoundViolation::CollectionEncoding {
                            reason: error.to_string(),
                        }
                    })?;
                    self.check_collection_bytes(u64::try_from(byte_len).unwrap_or(u64::MAX), None)?;
                }
                Ok(())
            }
            RuntimeValue::Object(entries) => {
                self.check_collection_items(entries.len(), None)?;
                for (key, entry) in entries {
                    self.check_text(key, None)?;
                    self.check_runtime_value_inner(entry, false)?;
                }
                if measure_collection_bytes {
                    let byte_len = value.canonical_byte_len().map_err(|error| {
                        ValueBoundViolation::CollectionEncoding {
                            reason: error.to_string(),
                        }
                    })?;
                    self.check_collection_bytes(u64::try_from(byte_len).unwrap_or(u64::MAX), None)?;
                }
                Ok(())
            }
        }
    }
}

impl Default for ValueLimits {
    fn default() -> Self {
        Self::DEFAULT
    }
}

const _: () = assert!(DEFAULT_STRING_MAX_CHARS <= HARD_STRING_MAX_CHARS);
const _: () = assert!(DEFAULT_STRING_MAX_BYTES <= HARD_STRING_MAX_BYTES);
const _: () = assert!(DEFAULT_COLLECTION_MAX_ITEMS <= HARD_COLLECTION_MAX_ITEMS);
const _: () =
    assert!(DEFAULT_COLLECTION_MAX_CANONICAL_BYTES <= HARD_COLLECTION_MAX_CANONICAL_BYTES);

#[doc = " Bounds on an analytical question. A question returns a"]
#[doc = " handful of aggregate rows but scans many source records, so the records it"]
#[doc = " scans are bounded apart from [`SliceLimits::max_records`], which bounds the"]
#[doc = " records a read returns. Over the bound a question is refused"]
#[doc = " (`core.compute.bound_exceeded`), never truncated."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct QuestionLimits {
    #[doc = " Maximum source records one evaluation of a question may scan."]
    pub max_scanned_records: u32,
    #[doc = " Maximum stored bytes those records may decode to: the scan's memory"]
    #[doc = " bound."]
    pub max_scanned_bytes: u64,
}

impl QuestionLimits {
    #[doc = " The bound a profile without question limits applies. Measured on the"]
    #[doc = " exact native engine (release build, one evaluation of a keyed sum, a"]
    #[doc = " 4-vCPU sandbox): 10,000 rows in ~0.6 s and +6.5 MB, 100,000 in 6-8 s"]
    #[doc = " and +170 MB, 1,000,000 in 55-82 s and +1.9 GB, linear at ~70 µs and"]
    #[doc = " ~1.7 KB held per row (each row's contribution and member lineage are"]
    #[doc = " kept until the answer is built). The bound is the ruling's floor,"]
    #[doc = " 100,000 rows; past it an analytical engine answers or the question"]
    #[doc = " narrows."]
    pub const DEFAULT: Self = Self {
        max_scanned_records: QUESTION_MAX_SCANNED_RECORDS,
        max_scanned_bytes: QUESTION_MAX_SCANNED_BYTES,
    };
}

#[doc = " [`QuestionLimits::DEFAULT`]'s scan bound."]
const QUESTION_MAX_SCANNED_RECORDS: u32 = 100_000;

#[doc = " [`QuestionLimits::DEFAULT`]'s decoded-bytes bound."]
const QUESTION_MAX_SCANNED_BYTES: u64 = 64 * MIB;

const _: () = assert!(QUESTION_MAX_SCANNED_RECORDS >= 100_000);

#[doc = " Budget for one warm `decide` (§1 row 1)."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DecideBudget {
    #[doc = " Target p99 CPU per decision, in microseconds (qualification target;"]
    #[doc = " not enforceable by a clock inside the kernel)."]
    pub cpu_p99_micros: u64,
    #[doc = " The CPU envelope the fuel budget is calibrated against, in"]
    #[doc = " microseconds."]
    pub fuel_envelope_micros: u64,
    #[doc = " Deterministic fuel per decision, in Norn ZEN metering units."]
    #[doc = " Provisional and uncalibrated."]
    pub fuel_units: u64,
}

#[doc = " Budget for one synchronous cell turn (§1 row 2): one aggregate budget that"]
#[doc = " every triggered decision, validation, and helper debits."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TurnBudget {
    #[doc = " Target p99 active CPU per turn, in microseconds."]
    pub cpu_p99_micros: u64,
    #[doc = " Deterministic fuel per turn, in Norn ZEN metering units, shared by every"]
    #[doc = " decision in the turn. Provisional and uncalibrated."]
    pub fuel_units: u64,
}

#[doc = " Bounds on the declared input slice (§1 row 3), enforced while reading."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SliceLimits {
    #[doc = " Maximum canonical input bytes of the slice."]
    pub max_canonical_bytes: u64,
    #[doc = " Maximum selected records."]
    pub max_records: u32,
    #[doc = " Maximum relation depth."]
    pub max_relation_depth: u32,
    #[doc = " The byte ceiling a later, measured profile may raise"]
    #[doc = " `max_canonical_bytes` to. Informational: never enforced in place of"]
    #[doc = " `max_canonical_bytes`."]
    pub qualification_ceiling_bytes: u64,
}

#[doc = " Working-memory targets (§1 row 4). Allocation metering."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MemoryLimits {
    #[doc = " Maximum incremental working allocation per admitted turn, in bytes."]
    pub max_turn_working_bytes: u64,
    #[doc = " Integrated live-footprint target under the concurrency fixture, in"]
    #[doc = " bytes."]
    pub live_footprint_target_bytes: u64,
}

#[doc = " Per-decision envelope caps (§1 row 5)."]
#[doc = ""]
#[doc = " Counts are `u32` and sizes `u64` so the serialized profile is identical on"]
#[doc = " native and `wasm32` hosts. `norn-kernel`'s `step` enforces the counts; the"]
#[doc = " host checks `max_output_bytes` against the bytes it serializes."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EnvelopeLimits {
    #[doc = " Maximum serialized metadata/output bytes per decision."]
    pub max_output_bytes: u64,
    #[doc = " Maximum events (facts) per decision."]
    pub max_events: u32,
    #[doc = " Maximum `perform` effects per decision."]
    pub max_commands: u32,
    #[doc = " Maximum timer effects (schedule + cancel) per decision."]
    pub max_timers: u32,
}

impl EnvelopeLimits {
    #[doc = " The `norn.limits/1` envelope: 32 KiB output and at most 32 of each per"]
    #[doc = " decision."]
    pub const V1: Self = Self {
        max_output_bytes: 32 * KIB,
        max_events: 32,
        max_commands: 32,
        max_timers: 32,
    };
}

impl Default for EnvelopeLimits {
    fn default() -> Self {
        Self::V1
    }
}

#[doc = " Limits for an inline custom helper (§1 row 6). admits none in v1, so"]
#[doc = " these only bind a future admission; the helper's fuel is charged to the"]
#[doc = " enclosing decision and turn budget."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HelperLimits {
    #[doc = " Target p99 CPU per helper call, in microseconds."]
    pub cpu_p99_micros: u64,
    #[doc = " Aggregate helper CPU per decision, in microseconds."]
    pub aggregate_micros_per_decision: u64,
    #[doc = " Maximum guest memory, in bytes."]
    pub max_guest_memory_bytes: u64,
}

impl ResourceLimitProfile {
    #[doc = " The shipped default profile `norn.limits/1`: v1"]
    #[doc = " qualification targets, pending measurement."]
    #[must_use]
    pub fn norn_limits_v1() -> Self {
        Self {
            id: NORN_LIMITS_PROFILE_ID.to_owned(),
            version: NORN_LIMITS_V1_VERSION,
            decide: DecideBudget {
                cpu_p99_micros: 2_000,
                fuel_envelope_micros: 5_000,
                fuel_units: 1_000_000,
            },
            turn: TurnBudget {
                cpu_p99_micros: 10_000,
                fuel_units: 5_000_000,
            },
            slice: SliceLimits {
                max_canonical_bytes: 256 * KIB,
                max_records: 1_000,
                max_relation_depth: 3,
                qualification_ceiling_bytes: MIB,
            },
            memory: MemoryLimits {
                max_turn_working_bytes: 16 * MIB,
                live_footprint_target_bytes: 64 * MIB,
            },
            envelope: EnvelopeLimits::V1,
            helper: HelperLimits {
                cpu_p99_micros: 100,
                aggregate_micros_per_decision: 500,
                max_guest_memory_bytes: MIB,
            },
            question: None,
            value: None,
        }
    }

    #[doc = " The question bounds this profile applies: its own, or"]
    #[doc = " [`QuestionLimits::DEFAULT`] when it declares none."]
    #[must_use]
    pub fn question_limits(&self) -> QuestionLimits {
        self.question.unwrap_or(QuestionLimits::DEFAULT)
    }

    #[doc = " The runtime string and collection value bounds this profile applies:"]
    #[doc = " its own, or [`ValueLimits::DEFAULT`] when it declares none."]
    #[must_use]
    pub fn value_limits(&self) -> ValueLimits {
        self.value.unwrap_or(ValueLimits::DEFAULT)
    }

    #[doc = " The profile as a Norn1 canonical JSON value. Field names equal the"]
    #[doc = " serde field names, so this is the same document `serde_json` produces,"]
    #[doc = " in canonical form (tested)."]
    #[must_use]
    pub fn to_canonical_value(&self) -> JsonValue {
        let Self {
            id,
            version,
            decide,
            turn,
            slice,
            memory,
            envelope,
            helper,
            question,
            value: value_limits,
        } = self;
        let mut value = object([
            ("id", JsonValue::String(id.clone())),
            ("version", number(u64::from(*version))),
            (
                "decide",
                object([
                    ("cpu_p99_micros", number(decide.cpu_p99_micros)),
                    ("fuel_envelope_micros", number(decide.fuel_envelope_micros)),
                    ("fuel_units", number(decide.fuel_units)),
                ]),
            ),
            (
                "turn",
                object([
                    ("cpu_p99_micros", number(turn.cpu_p99_micros)),
                    ("fuel_units", number(turn.fuel_units)),
                ]),
            ),
            (
                "slice",
                object([
                    ("max_canonical_bytes", number(slice.max_canonical_bytes)),
                    ("max_records", number(u64::from(slice.max_records))),
                    (
                        "max_relation_depth",
                        number(u64::from(slice.max_relation_depth)),
                    ),
                    (
                        "qualification_ceiling_bytes",
                        number(slice.qualification_ceiling_bytes),
                    ),
                ]),
            ),
            (
                "memory",
                object([
                    (
                        "max_turn_working_bytes",
                        number(memory.max_turn_working_bytes),
                    ),
                    (
                        "live_footprint_target_bytes",
                        number(memory.live_footprint_target_bytes),
                    ),
                ]),
            ),
            (
                "envelope",
                object([
                    ("max_output_bytes", number(envelope.max_output_bytes)),
                    ("max_events", number(u64::from(envelope.max_events))),
                    ("max_commands", number(u64::from(envelope.max_commands))),
                    ("max_timers", number(u64::from(envelope.max_timers))),
                ]),
            ),
            (
                "helper",
                object([
                    ("cpu_p99_micros", number(helper.cpu_p99_micros)),
                    (
                        "aggregate_micros_per_decision",
                        number(helper.aggregate_micros_per_decision),
                    ),
                    (
                        "max_guest_memory_bytes",
                        number(helper.max_guest_memory_bytes),
                    ),
                ]),
            ),
        ]);
        if let (Some(question), JsonValue::Object(fields)) = (question, &mut value) {
            fields.insert(
                "question".to_owned(),
                object([
                    (
                        "max_scanned_records",
                        number(u64::from(question.max_scanned_records)),
                    ),
                    ("max_scanned_bytes", number(question.max_scanned_bytes)),
                ]),
            );
        }
        if let (Some(limits), JsonValue::Object(fields)) = (value_limits, &mut value) {
            fields.insert("value".to_owned(), value_limits_canonical(limits));
        }
        value
    }

    #[doc = " Norn1 canonical JSON bytes of the profile."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = ""]
    #[doc = " Returns [`CanonicalJsonError`] if `norn-canonical` rejects the value"]
    #[doc = " (not expected: the profile is integers and one string)."]
    pub fn canonical_json(&self) -> Result<Vec<u8>, CanonicalJsonError> {
        norn_canonical::serialize(&self.to_canonical_value())
    }

    #[doc = " Lower-case hex content hash under [`LIMIT_PROFILE_HASH_PROFILE`]."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = ""]
    #[doc = " As [`ResourceLimitProfile::canonical_json`]."]
    pub fn content_sha256(&self) -> Result<String, CanonicalJsonError> {
        let bytes = self.canonical_json()?;
        Ok(LIMIT_PROFILE_HASH_PROFILE.hash_canonical_bytes(&bytes))
    }

    #[doc = " The reference receipts record: id, version, and content hash."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = ""]
    #[doc = " As [`ResourceLimitProfile::canonical_json`]."]
    pub fn reference(&self) -> Result<LimitProfileRef, CanonicalJsonError> {
        Ok(LimitProfileRef {
            id: self.id.clone(),
            version: self.version,
            sha256: self.content_sha256()?,
        })
    }
}

#[doc = " The identity of the limit profile a turn or transition was admitted under,"]
#[doc = " as recorded in receipts."]
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LimitProfileRef {
    #[doc = " Profile family identifier."]
    pub id: String,
    #[doc = " Profile version."]
    pub version: u32,
    #[doc = " Lower-case hex Norn1 content hash of the profile."]
    pub sha256: String,
}

impl LimitProfileRef {
    #[doc = " The pinned reference of the shipped default `norn.limits/1`, without"]
    #[doc = " hashing at runtime (the pin is checked against the computed hash in"]
    #[doc = " tests)."]
    #[must_use]
    pub fn norn_limits_v1() -> Self {
        Self {
            id: NORN_LIMITS_PROFILE_ID.to_owned(),
            version: NORN_LIMITS_V1_VERSION,
            sha256: NORN_LIMITS_V1_SHA256.to_owned(),
        }
    }
}

fn value_limits_canonical(limits: &ValueLimits) -> JsonValue {
    object([
        (
            "default_string_max_chars",
            number(u64::from(limits.default_string_max_chars)),
        ),
        (
            "default_string_max_bytes",
            number(limits.default_string_max_bytes),
        ),
        (
            "hard_string_max_chars",
            number(u64::from(limits.hard_string_max_chars)),
        ),
        (
            "hard_string_max_bytes",
            number(limits.hard_string_max_bytes),
        ),
        (
            "default_collection_max_items",
            number(u64::from(limits.default_collection_max_items)),
        ),
        (
            "default_collection_max_canonical_bytes",
            number(limits.default_collection_max_canonical_bytes),
        ),
        (
            "hard_collection_max_items",
            number(u64::from(limits.hard_collection_max_items)),
        ),
        (
            "hard_collection_max_canonical_bytes",
            number(limits.hard_collection_max_canonical_bytes),
        ),
    ])
}

fn number(value: u64) -> JsonValue {
    JsonValue::Number(value.to_string())
}

fn object<const N: usize>(entries: [(&str, JsonValue); N]) -> JsonValue {
    JsonValue::Object(
        entries
            .into_iter()
            .map(|(key, value)| (key.to_owned(), value))
            .collect::<BTreeMap<_, _>>(),
    )
}
