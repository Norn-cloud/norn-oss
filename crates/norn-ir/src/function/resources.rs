//! Resource bounds and runtime budget evidence for function execution.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Resource bounds. Every bound is required and positive; a `null` is an
/// unbounded resource and is refused at admission.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ResourceBounds {
    /// Execution resource ceilings.
    #[serde(flatten)]
    pub execution: ExecutionBounds,
    /// Input, working data, and output byte ceilings.
    #[serde(flatten)]
    pub data: DataBounds,
}

/// Input, working data, and output byte ceilings.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DataBounds {
    /// Staged input bytes (canonical scalar inputs plus blobs).
    pub max_input_bytes: Option<u64>,
    /// Decoded working size (for example a decoded image), in bytes.
    pub max_decoded_bytes: Option<u64>,
    /// Output bytes (every output object together).
    pub max_output_bytes: Option<u64>,
}

/// Execution resource ceilings.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ExecutionBounds {
    /// CPU time, in milliseconds.
    pub max_cpu_millis: Option<u64>,
    /// Wall time, in milliseconds.
    pub max_wall_millis: Option<u64>,
    /// Memory, in bytes.
    pub max_memory_bytes: Option<u64>,
}

/// Deterministic instruction, stack, and module ceilings.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct WasmResourceEvidence {
    /// The deterministic fuel budget.
    pub fuel: Option<u64>,
    /// The maximum guest stack, in bytes.
    pub max_stack_bytes: Option<u64>,
    /// The maximum module size, in bytes.
    pub max_module_bytes: Option<u64>,
}

/// Instance and instruction-set evidence.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct WasmExecutionEvidence {
    /// A fresh or reset instance per invocation.
    pub fresh_instance: Option<bool>,
    /// Threads or shared mutable state enabled (must be `false`).
    pub threads: Option<bool>,
    /// SIMD enabled (permitted only with a defined float policy).
    pub simd: Option<bool>,
}
