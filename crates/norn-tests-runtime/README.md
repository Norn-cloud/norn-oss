# norn-tests-runtime

Consolidated integration test binary for `norn-authoring` and `norn-testkit`.

Links those suites into one ELF test binary (`tests/suites.rs`) via `#[path]` without moving test sources out of their owning crates.
