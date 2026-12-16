#![doc = " Minimal compute compatibility types and keyed lineage handles."]

pub mod lineage;

use serde::{Deserialize, Serialize};

#[doc = " Reserved aggregate member sentinel."]
pub const ALL_MEMBERS: &str = ":all";

#[doc = " Freshness grade reported by analytical reads."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Freshness {
    Exact,
    Stale,
}
