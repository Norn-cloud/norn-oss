#![doc = " MANIFEST-LAWS-1 rule-check definitions and bool-compatible wire codecs."]

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use super::RowPredicate;

macro_rules! bool_wire_enum {
    ($name:ident, $t_var:ident, $f_var:ident, $from:ident, $to:ident, $wire:ident) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub enum $name {
            $t_var,
            $f_var,
        }
        impl $name {
            #[must_use]
            pub const fn $from(v: bool) -> Self {
                if v { Self::$t_var } else { Self::$f_var }
            }
            #[must_use]
            pub const fn $to(self) -> bool {
                matches!(self, Self::$t_var)
            }
        }
        mod $wire {
            use super::{Deserialize, Deserializer, Serializer, $name};
            #[allow(
                clippy::trivially_copy_pass_by_ref,
                reason = "serde with-module serialize requires &T"
            )]
            pub(super) fn serialize<S: Serializer>(v: &$name, s: S) -> Result<S::Ok, S::Error> {
                s.serialize_bool(v.$to())
            }
            pub(super) fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<$name, D::Error> {
                Ok($name::$from(bool::deserialize(d)?))
            }
        }
    };
}

bool_wire_enum!(
    RuleDisposition,
    Hold,
    Report,
    from_holds,
    holds,
    disposition_wire
);
bool_wire_enum!(
    RuleExpectation,
    Always,
    Never,
    from_bool,
    as_bool,
    expectation_wire
);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RuleCheck {
    pub rule: String,
    pub label: String,
    #[serde(rename = "holds", with = "disposition_wire")]
    pub disposition: RuleDisposition,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub condition: Option<RowPredicate>,
    pub predicate: Option<RowPredicate>,
    #[serde(with = "expectation_wire")]
    pub expect: RuleExpectation,
    pub fuel: u64,
}

impl RuleCheck {
    #[must_use]
    pub const fn holds(&self) -> bool {
        self.disposition.holds()
    }
}
