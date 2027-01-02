#![allow(
    dead_code,
    unreachable_pub,
    clippy::duplicate_mod,
    reason = "each suite keeps the visibility and the shared helpers it had as its own test binary"
)]
mod admitted_world;
mod agg_rev;
mod carried_markings;
#[path = "support/checker_fixture.rs"]
mod checker_fixture;
mod code_registry;
mod concept_ownership;
mod conservation_balance;
#[path = "support/core_preservation_fixtures.rs"]
mod core_preservation_fixtures;
mod core_units;
mod created_links;
mod decision;
mod extension_scope;
#[path = "incremental.rs"]
mod incremental;
mod inherited_rules;
mod interface_links;
#[path = "support/ir_fixture.rs"]
mod ir_fixture;
mod law_preservation;
mod law_proofs;
mod osi_interchange;
mod presence_reads;
mod quantity_ledger;
mod quantity_ledger_properties;
mod refused_changes;
mod reversal_states;
mod sod_typed_paths;
mod standing_laws;
mod v2_extension;
mod value_flows;
mod weighted_goal;
mod written_values;
