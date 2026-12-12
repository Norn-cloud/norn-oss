//! `norn-authoring`'s integration tests, built as one test binary.
//!
//! Each `tests/<name>.rs` is the module `<name>` here, so nextest names a test
//! `binary_id(norn-authoring::suites)` and `test(=<name>::<test>)`, and
//! `cargo test -p norn-authoring --test suites <name>::` runs one former binary.
//! A `#[path]` module owns its directory as a crate root does, so each suite's
//! own `mod` and `#[path]` helpers resolve as they did when it was a binary.
//! Register each new suite here and use its module path in test filters.

#[path = "compiler_parity.rs"]
mod compiler_parity;
#[path = "corpus_parity.rs"]
mod corpus_parity;
#[path = "program_smoke.rs"]
mod program_smoke;
#[path = "wave3_spec_eq_app.rs"]
mod wave3_spec_eq_app;

mod support;
