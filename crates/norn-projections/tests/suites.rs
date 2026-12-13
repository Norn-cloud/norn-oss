//! One integration binary. Run a module with `cargo test -p norn-projections --test suites <name>::`.
#![allow(
    dead_code,
    unreachable_pub,
    reason = "each suite keeps the visibility it had as its own test binary"
)]

mod brownfield_match;
mod cedar;
#[cfg(feature = "data-science")]
mod data_science;
mod entity_resolution;
#[cfg(feature = "data-science")]
mod intelligence;
mod interop_exports;
mod lifecycle_diagram;
mod lineage;
mod lineage_world;
mod mcp_action_tool;
mod optimization_solver;
mod sqlite_ddl;
mod tool_manifest;

use norn_testkit::hegel::{TestCase, generators as gs};
type TestResult = Result<(), Box<dyn std::error::Error>>;
fn int(tc: &TestCase, lo: i32, hi: i32) -> i32 {
    tc.draw(gs::integers::<i32>().min_value(lo).max_value(hi))
}
fn check_property<T>(domain: impl IntoIterator<Item = T>, law: impl FnMut(T)) {
    let mut cases = domain.into_iter().peekable();
    assert!(cases.peek().is_some(), "empty property domain");
    cases.for_each(law);
}
fn check_oracle<T, E>(
    domain: impl IntoIterator<Item = T>,
    law: impl FnMut(T) -> Result<(), E>,
) -> Result<(), E> {
    let mut cases = domain.into_iter().peekable();
    assert!(cases.peek().is_some(), "empty oracle domain");
    cases.try_for_each(law)
}
