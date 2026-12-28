#[path = "../tests/builders.rs"]
mod builders;
#[path = "../tests/common/mod.rs"]
mod common;
#[path = "../tests/quantity_support/mod.rs"]
mod quantity_support;

#[path = "../tests/cell_identity.rs"]
mod cell_identity;
#[path = "../tests/companion.rs"]
mod companion;
#[path = "../tests/exact_values.rs"]
mod exact_values;
#[path = "../tests/kept_counts.rs"]
mod kept_counts;
#[path = "../tests/ledger_export.rs"]
mod ledger_export;
#[path = "../tests/marked_links.rs"]
mod marked_links;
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
#[path = "../tests/saved_input.rs"]
mod saved_input;
#[path = "../tests/sql_engine.rs"]
mod sql_engine;
#[path = "../tests/transparency.rs"]
mod transparency;
#[path = "../tests/value_commitments.rs"]
mod value_commitments;
#[cfg(feature = "native")]
#[path = "../tests/write_laws.rs"]
mod write_laws;
