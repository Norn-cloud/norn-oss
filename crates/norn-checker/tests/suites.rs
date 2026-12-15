#![allow(
    dead_code,
    unreachable_pub,
    clippy::duplicate_mod,
    reason = "each suite keeps the visibility and the shared helpers it had as its own test binary"
)]
#[path = "support/checker_fixture.rs"]
mod checker_fixture;
mod code_registry;
#[path = "support/core_preservation_fixtures.rs"]
mod core_preservation_fixtures;
#[path = "core_units.rs"]
mod core_units;
#[path = "incremental.rs"]
mod incremental;
#[path = "support/ir_fixture.rs"]
mod ir_fixture;
mod metric;
mod quantity_ledger;
mod quantity_ledger_expression;
mod quantity_ledger_properties;
mod restatement;
mod transform;
mod v2_extension;
