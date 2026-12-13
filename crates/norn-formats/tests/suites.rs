//! `norn-formats`'s integration tests, built as one test binary.
//!
//! Each `tests/<name>.rs` is the module `<name>` here, so nextest names a test
//! `binary_id(norn-formats::suites)` and `test(=<name>::<test>)`, and
//! `cargo test -p norn-formats --test suites <name>::` runs one former binary.
//! A `#[path]` module owns its directory as a crate root does, so each suite's
//! own `mod` and `#[path]` helpers resolve as they did when it was a binary.
//! Register each new suite here and use its module path in test filters.
#![allow(
    dead_code,
    unreachable_pub,
    reason = "each suite keeps the visibility it had as its own test binary"
)]

#[allow(
    clippy::expect_used,
    clippy::panic,
    reason = "shared importer conformance harness uses test-only expect/panic"
)]
mod support;

fn assert_hegel(cases: u64, property: impl FnMut(norn_testkit::hegel::TestCase)) {
    use norn_testkit::hegel::{Database, HealthCheck, Hegel, Settings};
    let settings = Settings::new()
        .test_cases(cases)
        .database(Database::Disabled);
    Hegel::new(property)
        .settings(settings.suppress_health_check([HealthCheck::TooSlow]))
        .run();
}

#[path = "owl.rs"]
mod owl;
#[path = "owl_align.rs"]
mod owl_align;
#[path = "pack.rs"]
mod pack;
#[path = "xsd.rs"]
mod xsd;
