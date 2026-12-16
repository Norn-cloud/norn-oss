#![doc = " Integration test suites for `norn-projections`."]
#![allow(dead_code, unreachable_pub, reason = "consolidated test suites")]
mod cedar;
mod lifecycle_diagram;
mod mcp_action_tool;
mod sqlite_ddl;
mod tool_manifest;
use norn_testkit::finite::check_property;
use norn_testkit::hegel::{Hegel, Settings, TestCase};
fn hegel(cases: u64, test: impl FnMut(TestCase)) {
    Hegel::new(test)
        .settings(Settings::new().test_cases(cases))
        .run();
}
