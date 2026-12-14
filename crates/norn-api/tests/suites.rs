//! `norn-api`'s integration tests, built as one test binary.
//!
//! Each `tests/<name>.rs` is the module `<name>` here, so nextest names a test
//! `binary_id(norn-api::suites)` and `test(=<name>::<test>)`, and
//! `cargo test -p norn-api --test suites <name>::` runs one former binary.
//! A `#[path]` module owns its directory as a crate root does, so each suite's
//! own `mod` and `#[path]` helpers resolve as they did when it was a binary.
//! Register each new suite here and use its module path in test filters.
#![allow(
    dead_code,
    unreachable_pub,
    reason = "each suite keeps the visibility it had as its own test binary"
)]

macro_rules! forward_engine_metadata {
    () => {
        fn execute_batch(&self, sql: &str) -> Result<(), CellError> {
            self.inner.execute_batch(sql)
        }
        fn platform_table_globs(&self) -> &'static [&'static str] {
            self.inner.platform_table_globs()
        }
        norn_cell::forward_sql_read_isolation!(inner);
        fn read_cache_revision(&self) -> Result<Option<(u64, u64)>, CellError> {
            self.inner.read_cache_revision()
        }
        fn admitted(&self) -> Result<(), CellError> {
            self.inner.admitted()
        }
        fn definition_writes<T>(
            &self,
            f: impl FnOnce() -> Result<T, CellError>,
        ) -> Result<T, CellError> {
            self.inner.definition_writes(f)
        }
    };
}

#[cfg(not(target_arch = "wasm32"))]
fn hegel_cases(cases: u64) -> hegel::Settings {
    use hegel::{Database::Disabled, HealthCheck::TooSlow};
    let settings = hegel::Settings::new().test_cases(cases).database(Disabled);
    settings.suppress_health_check([TooSlow])
}
#[cfg(not(target_arch = "wasm32"))]
fn ints<T: hegel::generators::Integer>(lo: T, hi: T) -> hegel::generators::IntegerGenerator<T> {
    hegel::generators::integers().min_value(lo).max_value(hi)
}

#[cfg(not(target_arch = "wasm32"))]
#[path = "support/action_cell.rs"]
mod action_cell;
#[path = "support/cell_fixture.rs"]
mod cell_fixture;
#[cfg(not(target_arch = "wasm32"))]
#[path = "support/cursor_fault.rs"]
mod cursor_fault;
#[path = "support/hosted_read.rs"]
mod hosted_read;
#[path = "../../norn-cell/tests/query_support/mod.rs"]
mod query_support;
#[path = "support/rest.rs"]
mod rest;
use query_support::governed;

mod catalog_counts;

mod compartmented_disclosure;
#[cfg(not(target_arch = "wasm32"))]
mod concurrency_exhaustive;
mod feed_mode_patch;
mod host_perimeter;
mod jcs_rfc8785_corpus;
#[path = "link_held_findings.rs"]
mod link_held_findings;

mod object_query;
mod object_routes;
#[cfg(not(target_arch = "wasm32"))]
mod optimize_compose;
mod privacy;
mod pull_cursor_atomicity_quint;
mod pull_rest;
mod question_routes;
mod read_authority;
mod source_capture_atomicity;

#[cfg(not(target_arch = "wasm32"))]
mod action_timer;
mod transform_routes;
#[cfg(not(target_arch = "wasm32"))]
mod v2_actions;
