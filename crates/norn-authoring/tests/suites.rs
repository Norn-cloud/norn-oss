//! `norn-authoring`'s integration tests, built as one test binary.

#[path = "compiler_parity.rs"]
mod compiler_parity;
#[path = "corpus_parity.rs"]
mod corpus_parity;
#[path = "program_smoke.rs"]
mod program_smoke;
#[path = "support/mod.rs"]
mod support;
#[path = "wave3_spec_eq_app.rs"]
mod wave3_spec_eq_app;
