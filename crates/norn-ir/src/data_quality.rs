#![doc = " Minimal invariant-owner and refusal-outcome types shared with `norn-kernel`."]

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{InterfaceName, InvariantId, ObjectTypeName};

#[doc = " Which declaration owns an invariant."]
#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(tag = "kind", content = "name", rename_all = "snake_case")]
pub enum InvariantOwner {
    #[doc = " An object type or one of its supertypes."]
    Object(ObjectTypeName),
    #[doc = " An interface implemented by the object type or one of its supertypes."]
    Interface(InterfaceName),
}

#[doc = " A stable reference to the constraint or rule that produced a refusal or finding."]
#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum DataQualityRuleRef {
    #[doc = " A governing law declaration pinned by canonical content digest."]
    Law {
        artifact_id: String,
        law_id: String,
        version: String,
    },
    #[doc = " An EntityIR invariant pinned by artifact version or declaration digest."]
    Invariant {
        owner: InvariantOwner,
        invariant_id: InvariantId,
        version: String,
    },
    #[doc = " A built-in rule, whose version identifies its predicate semantics."]
    Builtin { id: String, version: String },
}

#[doc = " The result of evaluating an invariant or rule against data."]
#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum DataQualityOutcome {
    #[doc = " An invariant expression evaluated to `false`."]
    NotSatisfied,
    #[doc = " The expression produced a non-boolean value."]
    NonBoolean { actual: String },
    #[doc = " The expression could not be evaluated under the admitted runtime."]
    EvaluationFailed { reason: String },
}
