#![doc = " `norn-datalog`'s integration tests, built as one test binary."]
#![doc = ""]
#![doc = " Each `tests/<name>.rs` is the module `<name>` here, so nextest names a test"]
#![doc = " `binary_id(norn-datalog::suites)` and `test(=<name>::<test>)`, and"]
#![doc = " `cargo test -p norn-datalog --test suites <name>::` runs one former binary."]
#![doc = " A `#[path]` module owns its directory as a crate root does, so each suite's"]
#![doc = " own `mod` and `#[path]` helpers resolve as they did when it was a binary."]
#![doc = " Register each new suite here and use its module path in test filters."]

#[cfg(not(target_arch = "wasm32"))]
#[path = "contract.rs"]
mod contract;
#[path = "exec.rs"]
mod exec;
