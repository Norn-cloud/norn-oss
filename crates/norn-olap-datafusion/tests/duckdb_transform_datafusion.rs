//! The `duckdb_transform` VIEW-ENGINE-1 parity suite on `datafusion`.

use super::query_support;
#[path = "../../norn-cell/tests/duckdb_transform.rs"]
mod suite;
#[path = "backends/datafusion_transform.rs"]
mod transform_backend;
