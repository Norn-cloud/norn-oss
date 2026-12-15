//! Consolidated integration test binary for pure-Rust Ring-0 and lightweight workspace crates.

#[path = "../../norn-builtins/tests/suites.rs"]
mod norn_builtins;
#[path = "../../norn-core/tests/suites.rs"]
mod norn_core;
#[path = "../../norn-datalog/tests/suites.rs"]
mod norn_datalog;
#[path = "../../norn-formats/tests/suites.rs"]
mod norn_formats;
#[path = "../../norn-match/tests/suites.rs"]
mod norn_match;
#[path = "../../norn-mc/tests/suites.rs"]
mod norn_mc;
#[path = "../../norn-projections/tests/suites.rs"]
mod norn_projections;
