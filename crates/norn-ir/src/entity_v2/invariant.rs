use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::object::MEMBER_ID_PATTERN;
use crate::members::present_non_null;
use crate::v2::core::RulePayloadV3;

/// How a declared invariant is applied at a write boundary.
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
pub enum ConstraintClass {
    /// A command that would violate the invariant is refused atomically.
    /// Observations still record the external state and emit a finding.
    #[default]
    Integrity,
    /// A violation does not refuse a command or observation. Observed
    /// violations produce expectation findings.
    Quality,
}

impl ConstraintClass {
    /// Whether this is the historical integrity default.
    #[must_use]
    pub const fn is_integrity(&self) -> bool {
        matches!(self, Self::Integrity)
    }
}

/// Id of an [`Invariant`], unique within its owner's effective invariant
/// contract. Same grammar as a property id ([`MEMBER_ID_PATTERN`]); invariants
/// have their own name space.
#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(transparent)]
pub struct InvariantId(#[schemars(regex(pattern = MEMBER_ID_PATTERN))] pub String);

impl InvariantId {
    /// The id as a string slice.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// One declared invariant of an object type or interface.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Invariant {
    /// Unique id among the type's invariants, inherited ones included.
    pub id: InvariantId,
    /// Whether violations reject commands (`integrity`) or remain findings
    /// (`quality`). Both require an explicit classification.
    pub classification: ConstraintClass,
    #[serde(
        default,
        deserialize_with = "present_non_null",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "String")]
    pub description: Option<String>,
    /// The typed core rule over the object's or interface's properties.
    /// The rule id must equal this invariant's id.
    pub rule: RulePayloadV3,
    /// What a commit that violates the invariant reports; non-blank.
    pub message: String,
}

impl Invariant {
    /// An embedded rule may omit the owner inferred from its enclosing object.
    /// Explicit slices must name exactly that same required snapshot.
    #[must_use]
    pub fn binds_owner(&self, owner: &str) -> bool {
        match self.rule.slice.as_slice() {
            [] => true,
            [entry] => {
                !entry.optional
                    && entry.name == "self"
                    && entry.object_type.as_str() == owner
                    && matches!(entry.key, crate::SliceKey::TriggerObject)
            }
            _ => false,
        }
    }

    /// Qualified identity used when an object-local rule joins standalone laws.
    #[must_use]
    pub fn law_id(owner: &str, id: &str) -> String {
        let (prefix, name) = owner.rsplit_once('.').unwrap_or(("", owner));
        let mut output = prefix.to_owned();
        if !prefix.is_empty() {
            output.push('.');
        }
        for (index, ch) in name.chars().enumerate() {
            if index != 0 && ch.is_ascii_uppercase() {
                output.push('_');
            }
            output.push(ch.to_ascii_lowercase());
        }
        output.push('.');
        output.push_str(id);
        output
    }

    /// The implicit binding passed to standalone law evaluators.
    #[must_use]
    pub fn snapshot(owner: crate::ObjectTypeName) -> crate::SliceDeclaration {
        crate::SliceDeclaration {
            name: "self".to_owned(),
            object_type: owner,
            key: crate::SliceKey::TriggerObject,
            optional: false,
        }
    }
}
