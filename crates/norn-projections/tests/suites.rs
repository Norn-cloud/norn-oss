//! Integration test suites for `norn-projections`.
#![allow(dead_code, unreachable_pub, reason = "consolidated test suites")]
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
