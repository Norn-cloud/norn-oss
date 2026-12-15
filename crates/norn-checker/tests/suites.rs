#![allow(
    dead_code,
    unreachable_pub,
    clippy::duplicate_mod,
    reason = "each suite keeps the visibility and the shared helpers it had as its own test binary"
)]
mod artifact_set;
mod check_receipt;
#[path = "support/checker_fixture.rs"]
mod checker_fixture;
mod code_registry;
mod completeness;
#[path = "support/core_preservation_fixtures.rs"]
mod core_preservation_fixtures;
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
#[path = "support/ir_fixture.rs"]
mod ir_fixture;
mod labels;
mod law_ir;
mod lifecycle;
mod lifecycle_writes;
mod mapping;
mod metric;
mod object_types;
mod ontology_pack;
mod ontology_refusals;
mod ontology_registry;
mod ordered_fold_invalid;
mod principal_inputs;
mod property_types;
mod quantity_ledger;
mod quantity_ledger_boundary;
mod quantity_ledger_expression;
mod quantity_ledger_properties;
mod restatement;
mod sod_typed_paths;
mod transform;
mod transform_sql;
mod v2_extension;
