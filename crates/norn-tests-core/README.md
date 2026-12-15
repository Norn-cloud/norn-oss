# norn-tests-core

Consolidated integration test binary for pure-Rust Ring-0 and lightweight workspace crates (`norn-builtins`, `norn-core`, `norn-datalog`, `norn-formats`, `norn-match`, `norn-mc`, `norn-projections`).

Links those suites into one ELF test binary (`tests/suites.rs`) via `#[path]` without moving test sources out of their owning crates.
