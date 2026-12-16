#![doc = " Declarative business-numbering series attached to an entity key."]
#![doc = ""]
#![doc = " The IR records a pattern and its scoping/reset rules. It does not contain"]
#![doc = " allocation logic or tenant counter state; counters are facts owned by a"]
#![doc = " tenant cell and travel separately as [`NamingCounterSeed`] values."]

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::object::{KeyName, ObjectTypeName, PropertyId};

#[doc = " A naming-series declaration attached to one generated entity key."]
#[doc = ""]
#[doc = " `pattern` is a sequence of literal text and brace tokens: `{YYYY}`, `{YY}`,"]
#[doc = " `{MM}`, `{DD}`, `{#####}` (one to eighteen `#` characters), and"]
#[doc = " `{property_id}` for every property in `scope_fields`. The checker validates"]
#[doc = " the grammar and cross-field constraints."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NamingSeriesIR {
    #[doc = " Literal text and supported placeholders for the generated key value."]
    pub pattern: String,
    #[doc = " Explicit IANA timezone used to derive date tokens from the commit time."]
    pub timezone: String,
    #[doc = " Required text properties substituted by matching `{property_id}`"]
    #[doc = " tokens. Omitted when the series has no scope fields."]
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub scope_fields: Vec<PropertyId>,
    #[doc = " Counter reset boundary. Reset periods are rendered in `timezone`."]
    pub reset_policy: NamingResetPolicy,
    #[doc = " Whether committed counter allocations must be contiguous within one"]
    #[doc = " commit or may leave gaps under the runtime policy."]
    pub gap_policy: NamingGapPolicy,
}

#[doc = " The local calendar boundary at which a naming-series counter resets."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum NamingResetPolicy {
    #[doc = " Keep one counter for all time, regardless of date tokens in the pattern."]
    Never,
    #[doc = " Start a new counter for each local calendar year."]
    Year,
    #[doc = " Start a new counter for each local calendar month."]
    Month,
    #[doc = " Start a new counter for each local calendar day."]
    Day,
}

#[doc = " Whether allocations may leave gaps in the business numbering sequence."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum NamingGapPolicy {
    #[doc = " Counter advancement is committed only with the containing create"]
    #[doc = " transaction, so a refused or aborted commit consumes no number."]
    GaplessWithinCommit,
    #[doc = " The allocator may skip a candidate number already occupied by an"]
    #[doc = " imported or existing key while completing the same atomic create."]
    AllowGaps,
}

#[doc = " Tenant-owned counter state exported or restored independently from the"]
#[doc = " definition IR. `current` is the last committed counter value (`0` before"]
#[doc = " the first allocation). `period` is empty for `never`, otherwise the local"]
#[doc = " period key: `YYYY`, `YYYY-MM`, or `YYYY-MM-DD`."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NamingCounterSeed {
    #[doc = " Entity type that owns the generated key."]
    pub object_type: ObjectTypeName,
    #[doc = " Key declaration carrying the naming series."]
    pub key_name: KeyName,
    #[doc = " Exact scope values for this counter partition."]
    pub scope: BTreeMap<PropertyId, String>,
    #[doc = " Local reset period, or empty when `resetPolicy` is `never`."]
    pub period: String,
    #[doc = " Last committed counter value in this scope and period."]
    pub current: u64,
}
