#![doc = " Local closed-world assumption policies: how complete each source and"]
#![doc = " property is, and how questions and write laws treat what was not observed."]

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[doc = " How complete a source or property is. Absence means `false` or `0` only"]
#[doc = " under [`ClosureMode::Closed`]."]
#[derive(
    Debug,
    Clone,
    Copy,
    Default,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Hash,
    Serialize,
    Deserialize,
    JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum ClosureMode {
    #[doc = " Every fact is observed: absence is false."]
    #[default]
    Closed,
    #[doc = " Absence is unobserved."]
    Open,
    #[doc = " Complete only inside a declared envelope."]
    Partial,
}

#[doc = " An unfiltered source assertion. Freshness is checked at commit time."]
#[derive(Clone, Copy, Debug, Deserialize, Serialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Watermark {
    pub as_of: u64,
    pub max_lag_ms: u64,
}

#[doc = " The slice a federated source is complete for, and how stale it may get."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CompletenessEnvelope {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filter_expr: Option<String>,
    pub max_lag_ms: u64,
}

#[doc = " What one connector covers of one object type."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ConnectorCoverage {
    pub connector_id: String,
    pub object_type: String,
    #[serde(default)]
    pub mode: ClosureMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub envelope: Option<CompletenessEnvelope>,
}

#[doc = " The closure of one property or link."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PropertyClosure {
    pub object_type: String,
    pub property: String,
    #[serde(default)]
    pub mode: ClosureMode,
}

#[doc = " How a question answers over an open slice."]
#[derive(
    Debug,
    Clone,
    Copy,
    Default,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Hash,
    Serialize,
    Deserialize,
    JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum QueryClosurePolicy {
    #[doc = " Answers `Unknown` when the slice is open."]
    #[default]
    Strict,
    #[doc = " Answers over the observed rows, stamped with their scope and watermark."]
    KnownOnly,
}

#[doc = " What a write law does when its guard is `Unknown`."]
#[derive(
    Debug,
    Clone,
    Copy,
    Default,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Hash,
    Serialize,
    Deserialize,
    JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum UnknownPolicy {
    #[default]
    Refuse,
    RequireApproval,
}

#[doc = " A default refusal is safe at runtime, but only an explicit choice"]
#[doc = " acknowledges an open slice during admission."]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum LawPolicy {
    #[default]
    #[serde(skip)]
    ImplicitRefusal,
    Explicit(UnknownPolicy),
}

impl LawPolicy {
    #[must_use]
    pub const fn is_implicit(&self) -> bool {
        matches!(self, Self::ImplicitRefusal)
    }

    #[must_use]
    pub const fn effective(self) -> UnknownPolicy {
        match self {
            Self::ImplicitRefusal => UnknownPolicy::Refuse,
            Self::Explicit(policy) => policy,
        }
    }
}

#[doc = " Why a value is `Unknown`."]
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum UnknownReason {
    IncompleteScope,
    StaleWatermark,
    OpenProperty,
    RedactedSlice,
}

#[doc = " A three-valued (Kleene) truth value, tagged by `kind`."]
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(
    tag = "kind",
    content = "reason",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum KleeneVal {
    KnownTrue,
    KnownFalse,
    Unknown(UnknownReason),
}

#[doc = " Explicitly unsupported semantic coverage. Never interpret these as success."]
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum CoverageGap {
    #[doc = " No base registry, extensions, interfaces, or inherited effective closure."]
    EffectiveDefinitions,
    #[doc = " No record counts or record graph edges, so no record cardinality checks."]
    RecordCardinality,
    #[doc = " Typed IR has no general disjoint-type declaration in this projection."]
    TypeDisjointness,
    #[doc = " `role_can` cannot be inferred from roles without all policy conjuncts."]
    RoleCan,
    #[doc = " `law_forbids` requires scoped temporal/predicate interpretation."]
    LawForbids,
    #[doc = " Guards and expression satisfiability are not interpreted."]
    Expressions,
    #[doc = " Field write inventories are incomplete for general effects/commands."]
    FieldWrites,
    #[doc = " Mapping conditions, transforms, joins, and exact/lossless claims."]
    MappingSemantics,
}

#[doc = " The closure policy of one program: source coverage, property closure,"]
#[doc = " and the unknown handling of questions and write laws by id."]
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LcwaPolicySpec {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub connectors: Vec<ConnectorCoverage>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub properties: Vec<PropertyClosure>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub query_policies: BTreeMap<String, QueryClosurePolicy>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub law_policies: BTreeMap<String, UnknownPolicy>,
}
