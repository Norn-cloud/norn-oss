//! `norn-cell-do`'s integration tests, built as one test binary.
//!
//! Each `tests/<name>.rs` is the module `<name>` here, so nextest names a test
//! `binary_id(norn-cell-do::suites)` and `test(=<name>::<test>)`, and
//! `cargo test -p norn-cell-do --test suites <name>::` runs one former binary.
//! A `#[path]` module owns its directory as a crate root does, so each suite's
//! own `mod` and `#[path]` helpers resolve as they did when it was a binary.
//! Register each new suite here and use its module path in test filters.
#![allow(
    dead_code,
    unreachable_pub,
    clippy::duplicate_mod,
    reason = "each suite keeps the visibility and the shared helpers it had as its own test binary"
)]

#[cfg(feature = "datafusion")]
#[path = "backends/datafusion.rs"]
mod datafusion_backend;
#[path = "../../norn-cell/tests/support/governed.rs"]
mod governed;
#[path = "support/hosted.rs"]
mod hosted;
#[path = "support/property.rs"]
mod property;
#[allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    reason = "shared Quint ITF trace loader uses test-only expect/indexing/panic"
)]
#[path = "support/quint_itf.rs"]
mod quint_itf;
#[allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    reason = "the shared step cell's fixture setup unwraps"
)]
#[path = "support/step_cell.rs"]
mod step_cell;
#[path = "support/storage.rs"]
mod storage;

#[cfg(feature = "duckdb")]
#[path = "analytics_backend.rs"]
mod analytics_backend;
#[cfg(feature = "duckdb")]
#[path = "analytics_profile.rs"]
mod analytics_profile;
#[cfg(feature = "datafusion")]
#[path = "analytics_profile_datafusion.rs"]
mod analytics_profile_datafusion;

#[path = "approval_recovery.rs"]
mod approval_recovery;
#[path = "approvals.rs"]
mod approvals;
#[path = "definitions.rs"]
mod definitions;
#[path = "faults.rs"]
mod faults;
#[path = "federation.rs"]
mod federation;
#[path = "hosted_install.rs"]
mod hosted_install;
#[path = "hosted_timers_quint.rs"]
mod hosted_timers_quint;
#[path = "independent_approval.rs"]
mod independent_approval;
#[path = "journal_from_memory.rs"]
mod journal_from_memory;
#[path = "observations_load.rs"]
mod observations_load;
#[cfg(feature = "duckdb")]
#[path = "olapd_credentials.rs"]
mod olapd_credentials;
#[cfg(feature = "datafusion")]
#[path = "olapd_credentials_datafusion.rs"]
mod olapd_credentials_datafusion;
#[path = "question_steps.rs"]
mod question_steps;
#[path = "server.rs"]
mod server;
#[path = "source_freshness.rs"]
mod source_freshness;
#[path = "tenant_isolation.rs"]
mod tenant_isolation;
#[path = "timers.rs"]
mod timers;
#[path = "tokens.rs"]
mod tokens;
#[path = "v2_routes.rs"]
mod v2_routes;
