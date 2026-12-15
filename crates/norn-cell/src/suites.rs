//! `norn-cell`'s own suites that commit raw.
//!
//! The raw, unchecked store commit ([`crate::test_door`]) exists only in this
//! crate's `#[cfg(test)]` build, so the suites that need it are compiled here,
//! inside the crate, from their files under `tests/` (as `suites::<name>`).

#[path = "../tests/builders.rs"]
mod builders;
#[path = "../tests/common/mod.rs"]
mod common;
#[path = "../tests/quantity_support/mod.rs"]
mod quantity_support;

#[path = "../tests/cell_identity.rs"]
mod cell_identity;
#[path = "../tests/exact_values.rs"]
mod exact_values;
#[path = "../tests/kernel_quint.rs"]
mod kernel_quint;
#[path = "../tests/ledger_export.rs"]
mod ledger_export;
#[path = "../tests/markings.rs"]
mod markings;
#[path = "../tests/quantity_refusal_boundary.rs"]
mod quantity_refusal_boundary;
#[path = "../tests/quantity_reservations.rs"]
mod quantity_reservations;
#[path = "../tests/reactive_query.rs"]
mod reactive_query;
#[path = "../tests/recovery.rs"]
mod recovery;
#[path = "../tests/restore.rs"]
mod restore;
#[path = "../tests/sql_engine.rs"]
mod sql_engine;
#[path = "../tests/transparency.rs"]
mod transparency;
#[path = "../tests/value_commitments.rs"]
mod value_commitments;
