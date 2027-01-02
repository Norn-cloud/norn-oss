#[path = "../tests/builders.rs"]
mod builders;
#[path = "../tests/common/mod.rs"]
mod common;
#[path = "../tests/quantity_support/mod.rs"]
mod quantity_support;

#[cfg(feature = "native")]
#[path = "../tests/added_fields.rs"]
mod added_fields;
#[path = "../tests/cell_identity.rs"]
mod cell_identity;
#[cfg(feature = "native")]
#[path = "../tests/change_rules.rs"]
mod change_rules;
#[cfg(feature = "native")]
#[path = "../tests/changed_keys.rs"]
mod changed_keys;
#[path = "../tests/companion.rs"]
mod companion;
#[path = "../tests/declared_members.rs"]
mod declared_members;
#[path = "../tests/exact_values.rs"]
mod exact_values;
#[cfg(feature = "native")]
#[path = "../tests/external_work.rs"]
mod external_work;
#[path = "../tests/fork_reopen.rs"]
mod fork_reopen;
#[path = "../tests/held_texts.rs"]
mod held_texts;
#[cfg(feature = "native")]
#[path = "../tests/interrupted_saves.rs"]
mod interrupted_saves;
#[path = "../tests/kept_counts.rs"]
mod kept_counts;
#[path = "../tests/kept_tallies.rs"]
mod kept_tallies;
#[path = "../tests/ledger_export.rs"]
mod ledger_export;
#[cfg(feature = "native")]
#[path = "../tests/link_fields.rs"]
mod link_fields;
#[cfg(feature = "native")]
#[path = "../tests/linked_laws.rs"]
mod linked_laws;
#[cfg(feature = "native")]
#[path = "../tests/list_laws.rs"]
mod list_laws;
#[path = "../tests/marked_links.rs"]
mod marked_links;
#[path = "../tests/markings.rs"]
mod markings;
#[path = "../tests/normalized_keys.rs"]
mod normalized_keys;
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
#[cfg(feature = "native")]
#[path = "../tests/saved_text_limit.rs"]
mod saved_text_limit;
#[cfg(feature = "native")]
#[path = "../tests/saved_values.rs"]
mod saved_values;
#[cfg(feature = "native")]
#[path = "../tests/search_follow.rs"]
mod search_follow;
#[cfg(feature = "native")]
#[path = "../tests/setting_dates.rs"]
mod setting_dates;
#[path = "../tests/sql_engine.rs"]
mod sql_engine;
#[path = "../tests/transparency.rs"]
mod transparency;
#[path = "../tests/value_commitments.rs"]
mod value_commitments;
#[cfg(feature = "native")]
#[path = "../tests/write_laws.rs"]
mod write_laws;
