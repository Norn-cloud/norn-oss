//! The `analytics_engine` parity suite on `datafusion`.

use super::query_support;
#[path = "backends/datafusion.rs"]
mod analytics_backend;
#[path = "../../norn-cell/tests/analytics_engine.rs"]
mod suite;
