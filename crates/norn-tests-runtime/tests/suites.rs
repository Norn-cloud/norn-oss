#![doc = " Consolidated integration test binary for runtime, IO, and authoring crates."]

#[path = "../../norn-authoring/tests/suites.rs"]
mod norn_authoring;
#[path = "../../norn-testkit/tests/suites.rs"]
mod norn_testkit;
