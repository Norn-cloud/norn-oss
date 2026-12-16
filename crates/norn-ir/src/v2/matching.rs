#![doc = " Match tables over typed scrutinees, their patterns, and the coverage"]
#![doc = " report the checker computes for them."]

use std::collections::BTreeSet;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::core::Block;
use super::idx::{ArmId, IdxVec, TableId};
use super::ty::{CoreType, IntRange};
use crate::entity_v2::property::DecimalLiteral;

#[doc = " Which matching arms a table evaluates."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum HitPolicyV3 {
    #[doc = " Exactly one arm may match; an overlap is a checker error."]
    Unique,
    #[doc = " The first matching arm in arm order."]
    First,
    #[doc = " Every matching arm, in arm order."]
    Collect,
}

#[doc = " A pattern over one scrutinee, tagged by `kind`."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum Pat {
    Bool {
        value: bool,
    },
    IntRange(IntRange),
    #[doc = " An inclusive decimal interval with both bounds at `scale` digits."]
    DecInterval {
        scale: u8,
        lo: DecimalLiteral,
        hi: DecimalLiteral,
    },
    EnumIn {
        values: BTreeSet<String>,
    },
    TextIn {
        values: BTreeSet<String>,
    },
    #[doc = " An absent optional value."]
    None,
    #[doc = " A present optional value matching `inner`."]
    Some {
        inner: Box<Pat>,
    },
    Wild,
}

#[doc = " One row of a match table: a pattern per column, an optional guard, and the body it selects."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Arm {
    pub pats: Vec<Pat>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub guard: Option<Block>,
    pub body: Block,
}

#[doc = " A match table: typed columns, a hit policy and arms in order."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MatchTable {
    pub hit_policy: HitPolicyV3,
    pub columns: Vec<CoreType>,
    pub arms: IdxVec<ArmId, Arm>,
}

#[doc = " Whether the arms cover every scrutinee value."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum Exhaustiveness {
    Exhaustive,
    #[doc = " Uncovered rows, one pattern per column each."]
    Missing {
        rows: Vec<Vec<Pat>>,
    },
    #[doc = " The scrutinee space exceeds the checker's enumeration bound."]
    TooLarge {
        bound: u64,
    },
}

#[doc = " The coverage report of one match table."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MatchReport {
    pub exhaustiveness: Exhaustiveness,
    #[doc = " Arms no value reaches."]
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unreachable: Vec<ArmId>,
    #[doc = " Pairs of arms some value matches both of, earlier arm first."]
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub overlaps: Vec<[ArmId; 2]>,
}

#[doc = " One evaluated match: the table and the arm it selected, if any."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MatchStep {
    pub table: TableId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub arm: Option<ArmId>,
}
