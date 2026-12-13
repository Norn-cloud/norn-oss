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

mod action_compensation;
mod action_effect_program;
mod action_interval;
mod action_slice_set;
mod analytics_and_units;
mod artifact_set;
mod check_receipt;
#[path = "code_registry.rs"]
mod code_registry;
mod completeness;
mod consistency;
mod consistency_divergence;
mod consumption;
mod core_preservation;
#[path = "core_time.rs"]
mod core_time;
#[path = "core_units.rs"]
mod core_units;
#[path = "core_value_types.rs"]
mod core_value_types;
mod defined_concepts;
mod definition_catalog;
mod definitions_diff;
mod deontic;
mod diagnosis;
mod diagnosis_report;
mod entity_artifact_set;
mod entity_instance;
mod entity_lowering;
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
mod layout_admission;
mod lifecycle;
mod lifecycle_writes;
mod mapping;
mod metric;
mod model;
mod norm_precedence;
#[path = "object_types.rs"]
mod object_types;
mod obligations;
mod ontology_link;
mod ontology_lint;
mod ontology_pack;
mod ontology_refusals;
mod ontology_registry;
mod owned_collections;
mod path_mapping;
mod predicate_slice_and_links;
mod principal_inputs;
mod property_types;
mod quantity_ledger;
mod quantity_ledger_boundary;
mod quantity_ledger_expression;
mod quantity_ledger_properties;
mod ref_additivity;
mod restatement;
mod ripple;
mod source_schema;
mod tool_effect;
mod transform;
mod transform_sql;
mod v2_extension;
mod vendor_mapping_install;

#[path = "support/checker_fixture.rs"]
mod checker_fixture;
#[path = "support/core_preservation_fixtures.rs"]
mod core_preservation_fixtures;
#[path = "support/ir_fixture.rs"]
mod ir_fixture;
