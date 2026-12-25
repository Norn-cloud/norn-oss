use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::object::MEMBER_ID_PATTERN;
use crate::v2::core::RulePayloadV3;

#[doc = " How a declared invariant is applied at a write boundary."]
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
    #[doc = " A command that would violate the invariant is refused atomically."]
    #[doc = " Observations still record the external state and emit a finding."]
    #[default]
    Integrity,
    #[doc = " A violation does not refuse a command or observation. Observed"]
    #[doc = " violations produce expectation findings."]
    Quality,
}

impl ConstraintClass {
    #[must_use]
    pub const fn is_integrity(&self) -> bool {
        matches!(self, Self::Integrity)
    }
}

#[doc = " Id of an [`Invariant`], unique within its owner's effective invariant"]
#[doc = " contract. Same grammar as a property id ([`MEMBER_ID_PATTERN`]); invariants"]
#[doc = " have their own name space."]
#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(transparent)]
pub struct InvariantId(#[schemars(regex(pattern = MEMBER_ID_PATTERN))] pub String);

impl InvariantId {
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

crate::members::ir_types! {
    #[doc = " One declared invariant of an object type or interface."]
    #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    pub struct Invariant {
        #[doc = " Unique id among the type's invariants, inherited ones included."]
        pub id: InvariantId,
        #[doc = " Whether violations reject commands (`integrity`) or remain findings"]
        #[doc = " (`quality`). Both require an explicit classification."]
        pub classification: ConstraintClass,
        opt pub description: String,
        #[doc = " The typed core rule over the object's or interface's properties."]
        #[doc = " The rule id must equal this invariant's id."]
        pub rule: RulePayloadV3,
        #[doc = " What a commit that violates the invariant reports; non-blank."]
        pub message: String,
    }
}

impl Invariant {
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

    #[must_use]
    pub fn governs(&self, owner: &str) -> bool {
        self.rule.rule_id == self.id.as_str() && self.binds_owner(owner)
    }

    pub fn integrity_on(
        &self,
        owner: &str,
        target: &crate::ObjectTypeName,
    ) -> Result<Option<RulePayloadV3>, String> {
        if !self.governs(owner) {
            return Err(format!(
                "invariant {} has an invalid snapshot binding",
                self.id.as_str()
            ));
        }
        Ok(self.classification.is_integrity().then(|| {
            let mut rule = self.rule.clone();
            rule.rule_id = Self::law_id(owner, self.id.as_str());
            rule.slice = vec![Self::snapshot(target.clone())];
            rule
        }))
    }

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
