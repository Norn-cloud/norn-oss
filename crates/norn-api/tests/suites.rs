#![allow(
    dead_code,
    unreachable_pub,
    unused_macros,
    reason = "each suite keeps the visibility it had as its own test binary"
)]

macro_rules! forward_engine_metadata {
    () => {
        fn execute_batch(&self, sql: &str) -> Result<(), CellError> {
            self.inner.execute_batch(sql)
        }
        fn platform_table_globs(&self) -> &'static [&'static str] {
            self.inner.platform_table_globs()
        }
        norn_cell::forward_sql_read_isolation!(inner);
        fn read_cache_revision(&self) -> Result<Option<(u64, u64)>, CellError> {
            self.inner.read_cache_revision()
        }
        fn admitted(&self) -> Result<(), CellError> {
            self.inner.admitted()
        }
        fn payload_limit(&self) -> norn_cell::PayloadLimit {
            self.inner.payload_limit()
        }
        fn definition_writes<T>(
            &self,
            f: impl FnOnce() -> Result<T, CellError>,
        ) -> Result<T, CellError> {
            self.inner.definition_writes(f)
        }
    };
}

#[cfg(not(target_arch = "wasm32"))]
const LETTERS: [(&str, bool); 6] = [
    ("a", true),
    ("\u{e9}", true),
    ("e\u{301}", false),
    ("\u{c5}", true),
    ("\u{212b}", false),
    ("A\u{30a}", false),
];

#[cfg(not(target_arch = "wasm32"))]
fn letters() -> impl hegel::generators::PrintableGenerator<Vec<(&'static str, bool)>> {
    use hegel::generators as gs;
    gs::vecs(gs::sampled_from(LETTERS.to_vec()))
        .min_size(1)
        .max_size(3)
}

#[cfg(not(target_arch = "wasm32"))]
fn joined(letters: &[(&str, bool)]) -> String {
    let letters = letters.iter().map(|(letter, _)| *letter);
    letters.collect::<Vec<_>>().join("-")
}

#[cfg(not(target_arch = "wasm32"))]
fn hegel_cases(cases: u64) -> hegel::Settings {
    norn_testkit::hegel_settings(cases)
}
#[cfg(not(target_arch = "wasm32"))]
fn ints<T: hegel::generators::Integer>(lo: T, hi: T) -> hegel::generators::IntegerGenerator<T> {
    hegel::generators::integers().min_value(lo).max_value(hi)
}

#[cfg(not(target_arch = "wasm32"))]
#[path = "support/action_cell.rs"]
mod action_cell;
#[path = "support/cell_fixture.rs"]
mod cell_fixture;
#[path = "support/hosted_read.rs"]
mod hosted_read;
#[path = "support/query_support.rs"]
mod query_support;

#[cfg(not(target_arch = "wasm32"))]
mod active_person;
#[cfg(not(target_arch = "wasm32"))]
mod carried_markings;
#[cfg(not(target_arch = "wasm32"))]
mod carried_places;
mod catalog_counts;
#[cfg(not(target_arch = "wasm32"))]
mod connector_work;
#[cfg(not(target_arch = "wasm32"))]
mod earlier_reads;
#[cfg(all(feature = "native", not(target_arch = "wasm32")))]
mod fork_access;
mod fork_time;
mod host_perimeter;
#[cfg(all(feature = "datafusion", not(target_arch = "wasm32")))]
mod kept_reports;
#[cfg(not(target_arch = "wasm32"))]
mod later_markings;
#[cfg(not(target_arch = "wasm32"))]
mod live_batches;
#[cfg(all(feature = "http-server", not(target_arch = "wasm32")))]
mod live_budget;
#[cfg(all(feature = "http-server", not(target_arch = "wasm32")))]
mod live_frames;
#[cfg(all(feature = "http-server", not(target_arch = "wasm32")))]
mod live_room;
mod live_updates;
#[cfg(all(feature = "datafusion", not(target_arch = "wasm32")))]
mod marked_decisions;
#[cfg(not(target_arch = "wasm32"))]
mod marked_links;
#[cfg(not(target_arch = "wasm32"))]
mod mcp_access;
#[cfg(all(feature = "datafusion", not(target_arch = "wasm32")))]
mod opened_reports;
#[cfg(not(target_arch = "wasm32"))]
mod optional_links;
#[cfg(not(target_arch = "wasm32"))]
mod outcome_choice;
#[cfg(all(
    feature = "native",
    feature = "datafusion",
    not(target_arch = "wasm32")
))]
#[cfg(test)]
mod parallel_reads;
#[cfg(all(feature = "native", not(target_arch = "wasm32")))]
mod personal_text;
#[cfg(all(feature = "datafusion", not(target_arch = "wasm32")))]
mod plain_lists;
mod read_authority;
#[cfg(all(feature = "native", not(target_arch = "wasm32")))]
mod retired_drive_store;
#[cfg(not(target_arch = "wasm32"))]
mod reveal_expected_version;
#[cfg(not(target_arch = "wasm32"))]
mod saved_text_answers;
#[cfg(all(feature = "http-server", not(target_arch = "wasm32")))]
mod socket_host;
#[cfg(not(target_arch = "wasm32"))]
mod store_answers;
#[cfg(not(target_arch = "wasm32"))]
mod v2_actions;
#[cfg(not(target_arch = "wasm32"))]
mod woken_stores;
#[cfg(all(feature = "http-server", not(target_arch = "wasm32")))]
mod ws_relay;
