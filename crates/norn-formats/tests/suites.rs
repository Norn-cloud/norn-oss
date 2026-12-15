//! `norn-formats` integration test suites.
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
#[path = "support/mod.rs"]
mod support;

fn hegel_cases(cases: u64) -> hegel::Settings {
    norn_testkit::hegel_settings(cases)
}
#[path = "owl.rs"]
mod owl;
#[path = "owl_align.rs"]
mod owl_align;
#[path = "pack.rs"]
mod pack;
#[path = "xsd.rs"]
mod xsd;
