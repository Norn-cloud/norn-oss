//! Integration test suites for `norn-olap-datafusion`.
#[path = "../../norn-cell/tests/builders.rs"]
#[allow(dead_code, unused_imports, reason = "shared builder helpers")]
pub(crate) mod builders;
pub(crate) mod suites {
    pub(crate) use super::builders;
}
#[path = "../../norn-cell/tests/support/hegel.rs"]
#[allow(dead_code, unused_imports, reason = "shared hegel helpers")]
pub(crate) mod hegel_support;
#[path = "../../norn-cell/tests/query_support/mod.rs"]
#[allow(unused_imports, reason = "shared fixture helpers")]
mod query_support;

#[cfg(all(feature = "native", feature = "duckdb"))]
#[path = "../../norn-cell/tests/support/dataset_cell.rs"]
#[allow(dead_code, unused_imports, reason = "shared dataset cell helpers")]
mod dataset_cell;

#[cfg(feature = "native")]
#[allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    clippy::redundant_clone,
    clippy::type_complexity,
    clippy::unwrap_used,
    reason = "shared integration test suites"
)]
#[path = "analytics_engine_datafusion.rs"]
mod analytics_engine_datafusion;

#[cfg(all(feature = "native", feature = "duckdb"))]
#[allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    clippy::unwrap_used,
    reason = "shared integration test suites"
)]
#[path = "dataset_laws_datafusion.rs"]
mod dataset_laws_datafusion;

#[cfg(feature = "native")]
#[allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    clippy::unwrap_used,
    reason = "shared integration test suites"
)]
#[path = "duckdb_transform_datafusion.rs"]
mod duckdb_transform_datafusion;
