//! MANIFEST-LAWS-1 rule-check definitions and bool-compatible wire codecs.

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use super::RowPredicate;

/// DATA-QUARANTINE: disposition of a row that fails a [`RuleCheck`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuleDisposition {
    /// Hold the failing row back in quarantine.
    Hold,
    /// Record a finding without quarantining the row.
    Report,
}

impl RuleDisposition {
    /// Construct from a legacy boolean flag (`true` = [`Self::Hold`]).
    #[must_use]
    pub const fn from_holds(holds: bool) -> Self {
        if holds { Self::Hold } else { Self::Report }
    }

    /// Whether a failing row is held back.
    #[must_use]
    pub const fn holds(self) -> bool {
        matches!(self, Self::Hold)
    }
}

/// Truth value a [`RuleCheck`]'s predicate must evaluate to when active.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuleExpectation {
    /// Predicate must evaluate to `true` (`always`).
    Always,
    /// Predicate must evaluate to `false` (`never`).
    Never,
}

impl RuleExpectation {
    /// Construct from a boolean target (`true` = [`Self::Always`]).
    #[must_use]
    pub const fn from_bool(expected: bool) -> Self {
        if expected { Self::Always } else { Self::Never }
    }

    /// The expected boolean outcome of the predicate.
    #[must_use]
    pub const fn as_bool(self) -> bool {
        matches!(self, Self::Always)
    }

    /// SQL boolean literal corresponding to this expectation (`"TRUE"` or `"FALSE"`).
    #[must_use]
    pub const fn as_sql_bool(self) -> &'static str {
        match self {
            Self::Always => "TRUE",
            Self::Never => "FALSE",
        }
    }
}

mod disposition_wire {
    use super::{Deserialize, Deserializer, RuleDisposition, Serializer};

    #[allow(
        clippy::trivially_copy_pass_by_ref,
        reason = "serde with-module serialize requires &T"
    )]
    pub(super) fn serialize<S: Serializer>(
        value: &RuleDisposition,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        serializer.serialize_bool(value.holds())
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<RuleDisposition, D::Error> {
        Ok(RuleDisposition::from_holds(bool::deserialize(
            deserializer,
        )?))
    }
}

mod expectation_wire {
    use super::{Deserialize, Deserializer, RuleExpectation, Serializer};

    #[allow(
        clippy::trivially_copy_pass_by_ref,
        reason = "serde with-module serialize requires &T"
    )]
    pub(super) fn serialize<S: Serializer>(
        value: &RuleExpectation,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        serializer.serialize_bool(value.as_bool())
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<RuleExpectation, D::Error> {
        Ok(RuleExpectation::from_bool(bool::deserialize(deserializer)?))
    }
}

/// MANIFEST-LAWS-1: one law or invariant, as the engine checks it over a
/// landing. Where the condition holds, the predicate must match `expect`;
/// a row where it does not fails the rule.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RuleCheck {
    /// The rule identity findings carry: canonical JSON of its reference.
    pub rule: String,
    /// The law or invariant id, for people.
    pub label: String,
    /// DATA-QUARANTINE: whether a failing row is held back.
    #[serde(rename = "holds", with = "disposition_wire")]
    pub disposition: RuleDisposition,
    /// The activation condition, if the rule has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub condition: Option<RowPredicate>,
    /// The predicate, or `None` for a rule outside the lowered subset: every
    /// row is then left to the per-row evaluator.
    pub predicate: Option<RowPredicate>,
    /// The value the predicate must have (`always`: true, `never`: false).
    #[serde(with = "expectation_wire")]
    pub expect: RuleExpectation,
    /// MANIFEST-LAWS-1: static rule fuel bound ([`super::rule_fuel`]); rows exceeding
    /// [`super::row_fuel`] fall back per-row.
    pub fuel: u64,
}

impl RuleCheck {
    /// Whether a failing row is held back.
    #[must_use]
    pub const fn holds(&self) -> bool {
        self.disposition.holds()
    }
}
