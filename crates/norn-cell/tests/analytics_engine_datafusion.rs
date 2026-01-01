//! The `analytics_engine` parity suite on `datafusion`.

use super::query_support;
#[path = "backends/datafusion.rs"]
mod analytics_backend;
#[path = "analytics_engine.rs"]
mod suite;
