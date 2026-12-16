#![doc = " Governed multi-view SQL post-processing DTOs and refusal codes."]

use std::collections::BTreeMap;
use std::fmt;

use serde::{Deserialize, Serialize};

pub const COMPOSE_SNAPSHOT_SKEW: &str = "compose.snapshot.skew";
pub const COMPOSE_SQL_NOT_READ_ONLY: &str = "compose.sql.not_read_only";
pub const COMPOSE_SEMANTIC_UNIT_MISMATCH: &str = "compose.semantic.unit_mismatch";
pub const COMPOSE_SEMANTIC_NON_ADDITIVE_SUM: &str = "compose.semantic.non_additive_sum";
pub const COMPOSE_SEMANTIC_FAN_OUT_JOIN: &str = "compose.semantic.fan_out_join";
#[doc = " Refusal code when an aggregate joins two independent `1:N` child branches onto a shared parent key (chasm trap)."]
pub const COMPOSE_SEMANTIC_CHASM_TRAP: &str = "compose.semantic.chasm_trap";
pub const COMPOSE_LIMITS_EXCEEDED: &str = "compose.limits.exceeded";
pub const COMPOSE_INVALID_INPUT: &str = "compose.input.invalid";
pub const COMPOSE_INTERNAL: &str = "compose.internal";
pub const DEFAULT_MAX_INPUT_ROWS: usize = 100_000;
pub const DEFAULT_MAX_OUTPUT_ROWS: usize = 10_000;
pub const DEFAULT_MAX_MEMORY_BYTES: usize = 64 * 1024 * 1024;

#[derive(
    Debug, Default, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum ComposeAdditivity {
    Additive,
    SemiAdditive,
    #[default]
    NonAdditive,
}

impl ComposeAdditivity {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Additive => "additive",
            Self::SemiAdditive => "semi_additive",
            Self::NonAdditive => "non_additive",
        }
    }
}

macro_rules! compose_dto {
    ($( $(#[derive($($extra:path),*)])? pub struct $n:ident { $( $(#[$fm:meta])* pub $f:ident : $t:ty ),* $(,)? } )*) => {$(
        #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize $(, $($extra),*)?)]
        pub struct $n { $( $(#[$fm])* pub $f: $t ),* }
    )*};
}

compose_dto! {
    pub struct ComposeColumnMeta {
        pub name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")] pub currency: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")] pub unit: Option<String>,
        #[serde(default)] pub additivity: ComposeAdditivity,
        #[serde(default)] pub is_key: bool,
    }
    pub struct ComposeInputView {
        pub view_name: String, pub snapshot_seq: u64, pub read_receipt_sha256: String,
        pub columns: Vec<ComposeColumnMeta>, pub rows: Vec<BTreeMap<String, serde_json::Value>>,
    }
    #[derive(Copy)]
    pub struct ComposeLimits { pub max_input_rows: usize, pub max_output_rows: usize, pub max_memory_bytes: usize }
    pub struct ComposeRefusal { pub code: String, pub message: String, pub remediation: String }
    pub struct ComposeReceipt {
        pub snapshot_seq: u64, pub input_receipt_digests: BTreeMap<String, String>, pub derived_sql: bool,
        pub plan_sha256: String, pub row_count: usize, pub columns: Vec<String>,
        pub rows: Vec<BTreeMap<String, serde_json::Value>>,
    }
}

impl Default for ComposeLimits {
    fn default() -> Self {
        Self {
            max_input_rows: DEFAULT_MAX_INPUT_ROWS,
            max_output_rows: DEFAULT_MAX_OUTPUT_ROWS,
            max_memory_bytes: DEFAULT_MAX_MEMORY_BYTES,
        }
    }
}

impl ComposeRefusal {
    #[must_use]
    pub fn new(
        code: impl Into<String>,
        message: impl Into<String>,
        remediation: impl Into<String>,
    ) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            remediation: remediation.into(),
        }
    }
}

impl fmt::Display for ComposeRefusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "[{}] {} (remediation: {})",
            self.code, self.message, self.remediation
        )
    }
}

impl std::error::Error for ComposeRefusal {}
