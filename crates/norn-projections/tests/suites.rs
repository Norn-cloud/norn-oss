//! One integration binary. Run a module with `cargo test -p norn-projections --test suites <name>::`.
#![allow(
    dead_code,
    unreachable_pub,
    reason = "each suite keeps the visibility it had as its own test binary"
)]

mod cedar;
mod lifecycle_diagram;
mod mcp_action_tool;
mod sqlite_ddl;
mod tool_manifest;

use norn_testkit::finite::check_property;
use norn_testkit::hegel::TestCase;

fn hegel(cases: u64, test: impl FnMut(TestCase)) {
    use norn_testkit::hegel::{Hegel, Settings};
    Hegel::new(test)
        .settings(Settings::new().test_cases(cases))
        .run();
}
