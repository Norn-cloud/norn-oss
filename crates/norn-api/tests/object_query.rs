//! HOST-READ-3 correspondences: grid query grammar v1 under withholding.
//! A Population-only caller sees a withheld row's id and nothing derived from
//! its values: filters never match it, sorts put it in the id-ordered tail,
//! and counts and cursors are the same whatever its values are.
#![cfg(not(target_arch = "wasm32"))]
#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    missing_docs,
    reason = "object query correspondence"
)]

use super::hosted_read::Mapping;
use super::query_support::governed::GovernedCommit as _;
use super::query_support::{CLOCK, TYPE, object_type};
use norn_api::authz::{AccessRequest, Authorizer, ReadCapability, ReadRequest};
use norn_api::host::DevHost;
use norn_api::object_query::{MAX_CURSOR_BYTES, ObjectQueryParams};
use norn_api::object_routes::{
    ObjectAccess, get_object_query, get_object_query_within, get_queried_object,
};
use norn_api::privacy::DisclosedObjectQueryPage as Page;
use norn_api::refusal::Refusal;
use norn_api::scope::CellScope;
use norn_api::{object_facets as facets, object_profile as profile};
use norn_cell::engine::{NativeEngine, SqlEngine, SqlValue};
use norn_cell::{BindingIndexSpec, CellError, FactWriteRow, HostStore, ObjectRecord, StoreOptions};
use norn_ir::{Decimal, RuntimeValue as V};
use norn_kernel::authz::AccessRequest as PdpRequest;
use norn_testkit::hegel::generators as gs;
use serde_json::json;
use std::collections::BTreeMap;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

/// Rows `pop` holds Population on but not Values.
const WITHHELD: [&str; 2] = ["R-03", "R-06"];

use crate::cell_fixture::demo_query as scope;
use crate::cell_fixture::demo_scope as physical;

/// `full` reads everything; `pop` reads every row's existence and the values
/// of every row but [`WITHHELD`]; `few` reads only the `R-` rows.
struct Policy;
impl Authorizer for Policy {
    fn authorize(&self, _: &AccessRequest<'_>) -> Result<(), Refusal> {
        Ok(())
    }
    fn read(&self, request: &ReadRequest<'_>) -> Result<(), Refusal> {
        let resource = request.access.resource().id.as_str();
        let allowed = match request.access.principal().subject_id.as_str() {
            "full" => true,
            "few" => resource == TYPE || resource.starts_with("R-"),
            "pop" => {
                request.capability == ReadCapability::Population || !WITHHELD.contains(&resource)
            }
            _ => false,
        };
        let deny = || Err(Refusal::invalid("private policy diagnostic"));
        if allowed { Ok(()) } else { deny() }
    }
}

/// One conversion; `None` leaves the property missing.
fn row(key: &str, input: Option<&str>, metal: Option<&str>) -> FactWriteRow {
    let mut values = BTreeMap::from([("occurred_at".to_owned(), V::from("2026-07-10T12:00:00Z"))]);
    if let Some(input) = input {
        values.insert("input".into(), V::from(Decimal::parse(input).unwrap()));
    }
    if let Some(metal) = metal {
        values.insert("metal".into(), V::from(metal));
    }
    FactWriteRow::Put {
        object_type: TYPE.into(),
        key: key.into(),
        values,
    }
}

/// Six readable conversions and the two [`WITHHELD`] ones, whose values are
/// `secret`'s.
fn writes(secret: [(Option<&str>, Option<&str>); 2]) -> Vec<FactWriteRow> {
    vec![
        row("R-01", Some("100.5"), Some("gold")),
        row("R-02", Some("20"), Some("silver")),
        row("R-03", secret[0].0, secret[0].1),
        row("R-04", None, Some("gold")),
        row("R-05", Some("100.50"), None),
        row("R-06", secret[1].0, secret[1].1),
        row("R-07", Some("7"), Some("copper")),
        row("R-08", Some("999"), Some("gold")),
    ]
}

/// The conversion type with every property optional, so a value may be missing.
fn nullable_type() -> norn_ir::ObjectTypeDef {
    let mut encoded = serde_json::to_value(object_type()).unwrap();
    for property in encoded["properties"].as_array_mut().unwrap() {
        property["constraints"] = json!({"nullable": true});
    }
    serde_json::from_value(encoded).unwrap()
}

fn query_model() -> norn_cell::Model {
    norn_cell::Model::from_definitions_with_binding_indexes(
        &[nullable_type()],
        &[],
        &[],
        &[BindingIndexSpec::sort_and_filter(TYPE, "metal")],
    )
    .unwrap()
}

struct CountedEngine(NativeEngine, Arc<AtomicUsize>);
type Host = DevHost<CountedEngine>;

impl SqlEngine for CountedEngine {
    fn execute(&self, sql: &str, values: &[SqlValue]) -> Result<(), CellError> {
        self.0.execute(sql, values)
    }
    fn query(&self, sql: &str, values: &[SqlValue]) -> Result<Vec<Vec<SqlValue>>, CellError> {
        self.1.fetch_add(1, Ordering::Relaxed);
        self.0.query(sql, values)
    }
    fn execute_batch(&self, sql: &str) -> Result<(), CellError> {
        self.0.execute_batch(sql)
    }
    fn transaction<T, X: From<CellError>>(&self, f: impl FnOnce() -> Result<T, X>) -> Result<T, X> {
        self.0.transaction(f)
    }
    norn_cell::forward_sql_read_isolation!(0);
    fn external_data_version(&self) -> Result<Option<u64>, CellError> {
        self.0.external_data_version()
    }
    fn read_cache_revision(&self) -> Result<Option<(u64, u64)>, CellError> {
        self.0.read_cache_revision()
    }
}

fn host_of(rows: &[FactWriteRow]) -> (Host, tempfile::TempDir) {
    counted_host(rows, Arc::default())
}

fn counted_host(rows: &[FactWriteRow], calls: Arc<AtomicUsize>) -> (Host, tempfile::TempDir) {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("cell.sqlite");
    let object = nullable_type();
    let model = query_model();
    let artifact = crate::cell_fixture::conversion_entity(&object);
    let key = physical().key();
    {
        let mut store = HostStore::open(&path, model.clone(), StoreOptions::default()).unwrap();
        crate::cell_fixture::install_fixture(
            &mut store,
            &model,
            &key,
            serde_json::to_string(&vec![artifact]).unwrap(),
            "synthetic-query-v1",
            CLOCK,
        )
        .unwrap();
        for (index, writes) in rows.chunks(48).enumerate() {
            let at = CLOCK + u64::try_from(index).unwrap();
            let batch = crate::cell_fixture::writes(key.clone(), at, writes.to_vec());
            store.commit(&batch).unwrap();
        }
    }
    let engine = CountedEngine(
        NativeEngine::open_unsynced(&path, StoreOptions::default()).unwrap(),
        calls,
    );
    let store = HostStore::from_engine(engine, model).unwrap();
    let host = DevHost::from_store(store, physical(), |command| command.payload.clone())
        .unwrap()
        .with_authorizer(Policy);
    (host, directory)
}

fn params(limit: Option<&str>, sort: Option<&str>, filter: Option<&str>) -> ObjectQueryParams {
    ObjectQueryParams {
        limit: limit.map(str::to_owned),
        sort: sort.map(str::to_owned),
        filter: filter.map(str::to_owned),
        after: None,
    }
}

fn query(host: &Host, actor: &str, params: &ObjectQueryParams) -> Result<Page, Refusal> {
    get_object_query(host, &scope(), Some(actor), TYPE, params, &Mapping)
}

fn pages(host: &Host, actor: &str, params: &ObjectQueryParams) -> Vec<Page> {
    let mut all = Vec::new();
    let mut params = params.clone();
    loop {
        let page = query(host, actor, &params).unwrap();
        params.after.clone_from(&page.next);
        all.push(page);
        if params.after.is_none() {
            return all;
        }
    }
}

fn ids(pages: &[Page]) -> Vec<String> {
    pages
        .iter()
        .flat_map(|page| page.records.iter().map(|record| record.id.clone()))
        .collect()
}

fn filter(clauses: &serde_json::Value) -> String {
    json!({ "all": clauses }).to_string()
}

/// The queries a grid issues, sorted, filtered and paged.
fn grid_queries() -> Vec<ObjectQueryParams> {
    let gold = filter(&json!([{"property":"metal","op":"eq","value":"gold"}]));
    let mut queries = vec![
        params(None, None, None),
        params(Some("2"), None, None),
        params(None, Some("input:desc"), None),
        params(Some("3"), Some("input:asc"), None),
        params(None, Some("metal:asc,input:desc"), None),
        params(Some("1"), Some("metal:desc"), None),
        params(Some("1"), Some("metal:asc"), Some(&gold)),
    ];
    for clause in [
        json!({"property":"input","op":"gt","value":"50"}),
        json!({"property":"input","op":"lte","value":"100.5"}),
        json!({"property":"input","op":"between","value":["0","1000"]}),
        json!({"property":"metal","op":"eq","value":"gold"}),
        json!({"property":"metal","op":"ne","value":"gold"}),
        json!({"property":"metal","op":"in","value":["gold","silver"]}),
        json!({"property":"metal","op":"prefix","value":"go"}),
        json!({"property":"metal","op":"empty"}),
        json!({"property":"metal","op":"present"}),
        json!({"property":"input","op":"empty"}),
    ] {
        let filter = filter(&json!([clause]));
        queries.push(params(None, None, Some(&filter)));
        queries.push(params(Some("2"), Some("input:desc"), Some(&filter)));
    }
    queries
}

/// Two cells that differ only in the withheld rows' values give a
/// Population-only caller byte-identical responses, page by page.
#[test]
fn oracle_withheld_values_never_change_a_population_only_response() {
    let (low, _low) = host_of(&writes([(Some("1"), Some("gold")), (None, None)]));
    let (high, _high) = host_of(&writes([
        (Some("5000"), None),
        (Some("60"), Some("silver")),
    ]));
    norn_testkit::finite::check_property(grid_queries(), |params| {
        let one = serde_json::to_string(&pages(&low, "pop", &params)).unwrap();
        let other = serde_json::to_string(&pages(&high, "pop", &params)).unwrap();
        assert_eq!(one, other, "{params:?}");
    });
}

#[test]
#[rustfmt::skip]
fn grid_filters_values_sort_and_cursors_follow_disclosure() {
    crate::assert_hegel(6, |tc| {
        let secret = tc.draw(gs::integers::<u32>().min_value(1).max_value(99_999));
        let probe = tc.draw(gs::integers::<u32>().min_value(1).max_value(99_999));
        let generated = secret.to_string();
        let fallback = probe.to_string();
        let (host, dir) = host_of(&writes([(Some(generated.as_str()), Some("gold")), (Some("8"), None)]));
        let numeric = ["0", "8", generated.as_str(), fallback.as_str(), "511", "512", "513", "100000"].into_iter().flat_map(|value| {
                ["lt", "lte", "gt", "gte", "eq", "ne"].map(|op| json!({"property":"input","op":op,"value":value}))
        });
        let missing = ["empty", "present"].map(|op| json!({"property":"metal","op":op}));
        for clause in numeric.chain(missing) {
            let p = params(None, None, Some(&filter(&json!([clause]))));
            let all = pages(&host, "pop", &p);
            let seen = ids(&all);
            assert!(seen.iter().all(|id| !WITHHELD.contains(&id.as_str())));
            assert_eq!(all[0].total.as_ref().unwrap().count, u64::try_from(seen.len()).unwrap());
        }
        let page = query(&host, "pop", &params(None, None, None)).unwrap();
        let rows = &page.records;
        let no_withheld: &[String] = &[];
        let withheld = rows.iter().filter(|row| row.withheld);
        assert_eq!(withheld.clone().count(), 2);
        for row in withheld {
            assert_eq!((&row.values, row.version), (&None, None));
            assert_eq!(row.withheld_properties.as_slice(), no_withheld);
        }
        assert!(!rows[0].withheld);
        assert_eq!(rows[0].withheld_properties.as_slice(), no_withheld);
        let point = |actor| get_queried_object(&host, &scope(), Some(actor), TYPE, WITHHELD[0], &Mapping).unwrap();
        let row = point("pop");
        assert!(row.withheld && row.values.is_none() && row.version.is_none());
        let row = point("full");
        assert!(!row.withheld && row.values.is_some());
        for limit in ["1", "3", "8", "50"] {
            let all = pages(&host, "pop", &params(Some(limit), None, None));
            let expected = (1..=8).map(|id| format!("R-{id:02}")).collect::<Vec<_>>();
            assert_eq!(ids(&all), expected, "{limit}");
            let total = all[0].total.as_ref().unwrap();
            assert_eq!((total.count, total.approximate), (8, false), "{limit}");
            assert!(all.iter().skip(1).all(|p| p.total.is_none()), "{limit}");
        }
        for actor in ["pop","full"] {
            let full = actor == "full";
            let inputs = [Some(1005), Some(200), full.then_some(secret.saturating_mul(10)), None,
                Some(1005), full.then_some(80), Some(70), Some(9990)];
            for (sort,limit) in [("asc","2"),("desc","3"),("asc","50")] {
                let mut expected = inputs.into_iter().enumerate().collect::<Vec<_>>();
                expected.sort_by_key(|(_, value)| (value.is_none(), value.map(|n| if sort=="asc" {n} else {!n})));
                let ids_in_order = expected.iter().map(|(i,_)| format!("R-{:02}",i.saturating_add(1))).collect::<Vec<_>>();
                let p = params(Some(limit), Some(&format!("input:{sort}")), None);
                assert_eq!(ids(&pages(&host, actor, &p)), ids_in_order);
            }
        }
        let page = query(&host, "pop", &params(None, Some("input:desc"), None)).unwrap();
        assert_eq!(page.query.sort[0].property, "input");
        assert_eq!(page.query.sort[0].direction.as_str(), "desc");
        let total = page.total.unwrap();
        assert_eq!((total.count, total.approximate), (8, false));
        let sorted = params(Some("2"), Some("input:desc"), None);
        let first = query(&host, "full", &sorted).unwrap();
        let next = first.next.clone().unwrap();
        let with =
        |base: &ObjectQueryParams, after: &str| ObjectQueryParams { after: Some(after.to_owned()), ..base.clone() };
        let ascending = params(Some("2"), Some("input:asc"), None);
        let corrupted = format!("{next}x");
        for (actor, base, after) in [
            ("pop", &sorted, next.as_str()),
            ("full", &ascending, next.as_str()),
            ("full", &sorted, "not-a-cursor"),
            ("full", &sorted, &corrupted),
        ] {
            let refused = query(&host, actor, &with(base, after)).unwrap_err();
            let diag = &refused.diagnostics[0];
            assert_eq!((refused.status, diag.code.as_str()), (400, "query.cursor_invalid"));
            assert_eq!(diag.span.as_ref().unwrap().pointer, "/after");
        }
        let resized = params(Some("5"), Some("input:desc"), None);
        assert!(query(&host, "full", &with(&resized, &next)).is_ok());
        let plain = params(Some("2"), None, None);
        let plain_next = query(&host, "full", &plain).unwrap().next.clone().unwrap();
        let cell = dir.path().join("cell.sqlite");
        write_elsewhere(&cell, self::row("R-09", Some("1"), Some("gold")));
        for (base, after) in [(&sorted, &next), (&plain, &plain_next)] {
            let moved = query(&host, "full", &with(base, after)).unwrap_err();
            assert_eq!((moved.status, moved.code.as_str(), moved.retryable), (409, "object.snapshot_moved", true));
        }
        assert_eq!(ids(&pages(&host, "full", &sorted)).len(), 9);
    });
}

#[test]
#[rustfmt::skip]
fn an_invalid_query_lists_every_violation() {
    crate::assert_hegel(6, |tc| {
        let generated = tc.draw(gs::from_regex("unknown[a-z]{3,8}"));
        let (host, _dir) = host_of(&writes([(None, None), (None, None)]));
        let bad = filter(&json!([
                    {"property":"ghost","op":"eq","value":generated.as_str()},
                    {"property":"input","op":"contains","value":"1"},
                    {"property":"input","op":"gt","value":"1,5"},
                    {"property":"metal","op":"in","value":[]},
        ]));
        let invalid = "input:up,ghost:asc,metal:asc,input:desc";
        let refused = query(&host, "full", &params(Some("0"), Some(invalid), Some(&bad))).unwrap_err();
        assert_eq!((refused.status, refused.code.as_str()), (400, "query.invalid"));
        let expected = [
            ("query.limit_invalid", "/limit"),
            ("query.too_many", "/sort"),
            ("query.sort_invalid", "/sort/0"),
            ("query.property_unknown", "/sort/1"),
            ("query.property_unknown", "/filter/all/0/property"),
            ("query.op_invalid", "/filter/all/1/op"),
            ("query.value_invalid", "/filter/all/2/value"),
            ("query.value_invalid", "/filter/all/3/value"),
        ];
        for (code, pointer) in expected {
            assert!(
                refused
                    .diagnostics
                    .iter()
                    .any(|diag| diag.code == code && diag.span.as_ref().is_some_and(|span| span.pointer == pointer)),
                "{code} at {pointer}: {refused:?}"
            );
        }
        for limit in ["201", "-1", "1.0", ""] {
            let refused = query(&host, "full", &params(Some(limit), None, None)).unwrap_err();
            assert_eq!(refused.diagnostics[0].code, "query.limit_invalid", "{limit}");
        }
        assert!(query(&host, "full", &params(Some("200"), None, None)).is_ok());
    });
}

#[test]
#[rustfmt::skip]
fn the_collection_gate_comes_first() {
    crate::assert_hegel(6, |tc| {
        let generated = tc.draw(gs::from_regex("demo[.]Ghost[a-z]{4}"));
        let (host, _dir) = host_of(&writes([(None, None), (None, None)]));
        let at = scope();
        let query = ObjectQueryParams::default();
        for (actor, ty, status) in [(None, TYPE, 403), (Some("full"), generated.as_str(), 404)] {
            let refused = get_object_query(&host, &at, actor, ty, &query, &Mapping).unwrap_err();
            assert_eq!(refused.status, status);
        }
    });
}

#[test]
#[rustfmt::skip]
fn rows_hidden_from_the_caller_never_count_toward_the_scan_bound() {
    crate::assert_hegel(3, |tc| {
        let generated = tc.draw(gs::from_regex("[1-9][0-9]{0,4}"));
        const BOUND: usize = 100;
        let mut rows = writes([(Some(generated.as_str()), Some("gold")), (Some("8"), None)]);
        rows.extend((0..BOUND + 50).map(|index| row(&format!("H-{index:05}"), Some("1"), Some("gold"))));
        let (host, _dir) = host_of(&rows);
        let sorted = params(None, Some("input:desc"), None);
        let at = scope();
        let within = |actor| get_object_query_within(&host, (&at, Some(actor)), TYPE, &sorted, &Mapping, BOUND);
        let page = within("few").unwrap();
        assert_eq!(page.records.len(), 8);
        let total = page.total.unwrap();
        assert_eq!((total.count, total.approximate), (8, false));
        let refused = within("full").unwrap_err();
        assert_eq!((refused.status, refused.code.as_str()), (413, "object.scan_bound_exceeded"));
    });
}

#[test]
#[rustfmt::skip]
fn long_ids_page_through_plain_and_sorted() {
    crate::assert_hegel(6, |tc| {
        let generated = tc.draw(gs::integers::<usize>().min_value(950).max_value(1000));
        let long = format!("L-{}", "\"\\é".repeat(generated));
        let mut rows = writes([(Some("512"), Some("gold")), (Some("8"), None)]);
        rows.push(row(&long, Some("300"), Some("gold")));
        let (host, _dir) = host_of(&rows);
        for base in [params(Some("1"), None, None), params(Some("1"), Some("input:desc"), None)] {
            let all = pages(&host, "full", &base);
            let seen = ids(&all);
            assert_eq!(seen.len(), 9, "{base:?}");
            assert_eq!(seen.iter().filter(|id| **id == long).count(), 1, "{base:?}");
            let cursors = all.iter().filter_map(|page| page.next.as_ref());
            assert!(cursors.map(String::len).all(|len| len <= MAX_CURSOR_BYTES));
        }
    });
}

/// Commits once, through a second connection, the first time a row is
/// authorized: between a read's locked sections.
struct CommitsOnRowAccess {
    path: std::path::PathBuf,
    committed: std::sync::atomic::AtomicBool,
}
impl ObjectAccess for CommitsOnRowAccess {
    fn access(
        &self,
        scope: &CellScope,
        actor: &str,
        capability: ReadCapability,
        object_type: &str,
        candidate: Option<&ObjectRecord>,
    ) -> Result<PdpRequest, Refusal> {
        if candidate.is_some() && !self.committed.swap(true, Ordering::SeqCst) {
            write_elsewhere(&self.path, row("R-99", Some("1"), Some("gold")));
        }
        Mapping.access(scope, actor, capability, object_type, candidate)
    }
}

/// Commit one row through a second connection to the cell at `path`.
fn write_elsewhere(path: &std::path::Path, write: FactWriteRow) {
    let mut store = HostStore::open(path, query_model(), StoreOptions::default()).unwrap();
    let batch = crate::cell_fixture::writes(physical().key(), CLOCK + 5_000, vec![write]);
    store.commit(&batch).unwrap();
}

#[test]
#[rustfmt::skip]
fn a_withheld_object_read_detects_a_commit_during_authorization() {
    crate::assert_hegel(6, |tc| {
        let generated = tc.draw(gs::from_regex("[1-9][0-9]{0,4}"));
        let (host, dir) = host_of(&writes([(Some(generated.as_str()), Some("gold")), (Some("8"), None)]));
        let commits = CommitsOnRowAccess {
            path: dir.path().join("cell.sqlite"),
            committed: std::sync::atomic::AtomicBool::new(false),
        };
        let moved = get_queried_object(&host, &scope(), Some("pop"), TYPE, WITHHELD[0], &commits).unwrap_err();
        assert_eq!((moved.status, moved.code.as_str(), moved.retryable), (409, "object.snapshot_moved", true));
    });
}

#[test]
fn one_denied_row_before_the_batch_cutoff_does_not_change_visible_summaries() {
    const BOUND: usize = 255;
    let rows = (0..257)
        .map(|index| row(&format!("R-{index:05}"), Some("1"), Some("gold")))
        .collect::<Vec<_>>();
    let (host, dir) = host_of(&rows);
    let at = scope();
    let response = || {
        let actor = Some("few");
        let p = ObjectQueryParams::default();
        let grid = get_object_query_within(&host, (&at, actor), TYPE, &p, &Mapping, BOUND).unwrap();
        let f = facets::ObjectFacetParams::default();
        let facets =
            facets::get_object_facets_within(&host, (&at, actor), TYPE, &f, &Mapping, BOUND)
                .unwrap();
        let profile =
            profile::get_object_profile_within(&host, &at, actor, TYPE, &Mapping, BOUND).unwrap();
        let mut wire = json!([grid, facets, profile]);
        wire[0].as_object_mut().unwrap().remove("next");
        wire
    };
    let cell = dir.path().join("cell.sqlite");
    crate::assert_hegel(3, |tc| {
        let key = tc.draw(gs::from_regex("H-[a-z]{4,12}"));
        let input = tc.draw(gs::integers::<u32>().min_value(1).max_value(99_999));
        let metal = tc.draw(gs::sampled_from(vec!["gold", "silver"]));
        let before = response();
        assert_eq!(
            before[0]["total"],
            json!({"count": 256, "approximate": true})
        );
        write_elsewhere(&cell, row(&key, Some(&input.to_string()), Some(metal)));
        assert_eq!(before, response());
    });
}

#[test]
#[rustfmt::skip]
fn selective_grid_and_inbox_reads_use_bounded_sql_batches() {
    crate::assert_hegel(3, |tc| {
        let generated = tc.draw(gs::from_regex("b[a-z]{4,10}"));
        let calls = Arc::new(AtomicUsize::new(0));
        let mut rows = writes([(Some("512"), Some("gold")), (Some("8"), None)]);
        rows.extend((0..10_010).map(|index| row(&format!("Z-{index:05}"), Some("1"), Some(generated.as_str()))));
        let (host, _dir) = counted_host(&rows, Arc::clone(&calls));
        let gold = filter(&json!([{"property":"metal","op":"eq","value":"gold"}]));
        let filtered = ["R-01", "R-04", "R-08"];
        let sorted = ["R-02", "R-01", "R-04", "R-08", "R-07", "Z-00000"];
        for (predicate, expected) in [(Some(gold.as_str()), filtered.as_slice()), (None, sorted.as_slice())] {
            let mut query_params = params(Some("1"), Some("metal:desc"), predicate);
            for id in expected {
                calls.store(0, Ordering::Relaxed);
                let page = query(&host, "pop", &query_params).unwrap();
                assert_eq!(page.records.len(), 1);
                assert_eq!(page.records[0].id.as_str(), *id);
                let queries = calls.load(Ordering::Relaxed);
                assert!(queries < 160, "{queries} queries for {id}");
                query_params.after.clone_from(&page.next);
            }
            if predicate.is_some() {
                assert_eq!(query_params.after, None);
            }
        }
        calls.store(0, Ordering::Relaxed);
        let at = scope();
        let inbox = norn_api::inbox::get_inbox(
            &host,
            &norn_api::inbox::InboxQuery { org_id: at.org_id, environment_id: at.environment_id },
            Some("full"),
            &Mapping,
            (false, norn_kernel::LogicalTime::from_millis(CLOCK)),
        )
            .unwrap();
        assert_eq!(inbox.items.as_slice(), []);
        assert!(inbox.sections[0].approximate);
        assert!(calls.load(Ordering::Relaxed) < 1_000);
    });
}
