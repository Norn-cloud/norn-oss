pub mod lineage;

use serde::{Deserialize, Serialize};

pub const ALL_MEMBERS: &str = ":all";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Freshness {
    Exact,
    Stale,
}
