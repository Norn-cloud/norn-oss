//! Integration test suites for `norn-projections`.
#![allow(
    dead_code,
    unreachable_pub,
    reason = "each suite keeps the visibility it had as its own test binary"
)]
#[path = "brownfield_match.rs"]
mod brownfield_match;
#[path = "cedar.rs"]
mod cedar;
#[cfg(feature = "data-science")]
#[path = "data_science.rs"]
mod data_science;
#[path = "entity_resolution.rs"]
mod entity_resolution;
#[cfg(feature = "data-science")]
#[path = "intelligence.rs"]
mod intelligence;
#[path = "interop_exports.rs"]
mod interop_exports;
#[path = "lifecycle_diagram.rs"]
mod lifecycle_diagram;
#[path = "lineage.rs"]
mod lineage;
#[path = "lineage_world.rs"]
mod lineage_world;
#[path = "mcp_action_tool.rs"]
mod mcp_action_tool;
#[path = "optimization_solver.rs"]
mod optimization_solver;
#[path = "sqlite_ddl.rs"]
mod sqlite_ddl;
#[path = "tool_manifest.rs"]
mod tool_manifest;
use norn_testkit::finite::{check_oracle, check_property};
use norn_testkit::hegel::{Hegel, Settings, TestCase, generators as gs};
type TestResult = Result<(), Box<dyn std::error::Error>>;
fn int(tc: &TestCase, lo: i32, hi: i32) -> i32 {
    tc.draw(gs::integers::<i32>().min_value(lo).max_value(hi))
}
fn hegel(cases: u64, test: impl FnMut(TestCase)) {
    Hegel::new(test)
        .settings(Settings::new().test_cases(cases))
        .run();
}
