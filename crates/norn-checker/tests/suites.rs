//! `norn-checker`'s integration tests, built as one test binary.
//!
//! Each `tests/<name>.rs` is the module `<name>` here, so nextest names a test
//! `binary_id(norn-checker::suites)` and `test(=<name>::<test>)`, and
//! `cargo test -p norn-checker --test suites <name>::` runs one former binary.
//! A `#[path]` module owns its directory as a crate root does, so each suite's
//! own `mod` and `#[path]` helpers resolve as they did when it was a binary.
//! Use a plain module declaration for suites without nested modules.
#![allow(
    dead_code,
    unreachable_pub,
    clippy::duplicate_mod,
    reason = "each suite keeps the visibility and the shared helpers it had as its own test binary"
)]
#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    clippy::unwrap_used,
    missing_docs,
    reason = "integration fixtures fail loudly"
)]

mod artifact_set;
mod check_receipt;
#[path = "core_units.rs"]
mod core_units;
mod defined_concepts;
mod definitions_diff;
mod deontic;
mod diagnosis;
mod diagnosis_report;
mod entity_instance;
#[path = "entity_model.rs"]
mod entity_model;
mod evidence_pins;
mod explain;
mod extension_scope;
mod function_admission;
#[path = "incremental.rs"]
mod incremental;
mod labels;
mod law_ir;
mod lifecycle;
mod lifecycle_writes;
mod mapping;
mod metric;
mod object_types;
mod ontology_pack;
mod ontology_registry;
mod principal_inputs;
mod property_types;
mod quantity_ledger;
mod quantity_ledger_boundary;
mod quantity_ledger_expression;
mod quantity_ledger_properties;
mod restatement;
mod transform;
mod v2_extension;

#[path = "support/checker_fixture.rs"]
mod checker_fixture;
#[path = "support/core_preservation_fixtures.rs"]
mod core_preservation_fixtures;
#[path = "support/ir_fixture.rs"]
mod ir_fixture;
