#![cfg(feature = "native")]
#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    clippy::print_stdout,
    missing_docs,
    reason = "synthetic mapped-link correspondence"
)]

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;
use std::sync::OnceLock;

use norn_cell::mapping_bundle::{MappingBundle, MappingInput};
use norn_cell::reactive::{DecodeBudget, ReactiveLimits};
use norn_cell::{CellError, HostStore, LedgerEntry, MAIN_WORLD, SqliteCell, StoreOptions};
use norn_ir::mapping::OBSERVED_LINK_CLAIM_TYPE;
use norn_ir::{
    ArtifactEnvelope, DataQualityFinding, DataQualityRuleRef, FactRef, ResourceLimitProfile,
    RuntimeObject, RuntimeValue,
};
use norn_kernel::{LogicalTime, ObservationEvent, ObservationId, Observed, Provenance};
use serde_json::{Value, json};

use super::common::SeededStore;

#[path = "support/mapped_cell.rs"]
mod mapped_cell;
use mapped_cell::{Fixture, root};

type Cell = SqliteCell<ObservationEvent, RuntimeObject, RuntimeObject>;
type Step = (u8, u8, u8);
type Edge = (String, String, String, String, String);
const ORDER_LINE: &str = "demo/order/1/line/1";
const CUSTODIAN: &str = "demo/party/custodian";
const CUSTOMER: &str = "demo/party/customer";

const SCOPE: &str = "org_demo/dev";
const NORTH: &str = "demo/holding/owner/north/gold";
const SOUTH: &str = "demo/holding/owner/south/gold";
const OWNER: &str = "demo/party/owner";
const REFERRED: &str = "demo/party/referred";
fn setup_store(open: impl FnOnce() -> HostStore) -> Cell {
    norn_cell::check_link_plans_against_wide_scope(true);
    SqliteCell::new(open(), SCOPE, |_| BTreeMap::new()).expect("cell")
}

fn variant_seed(many: bool) -> &'static SeededStore {
    static BASE: OnceLock<SeededStore> = OnceLock::new();
    static MANY: OnceLock<SeededStore> = OnceLock::new();
    if many {
        MANY.get_or_init(|| {
            SeededStore::capture(|p| Fixture::new(|artifacts| many_holding(artifacts)).open(p))
        })
    } else {
        BASE.get_or_init(|| SeededStore::capture(|p| Fixture::new(|_| {}).open(p)))
    }
}

fn setup(path: &Path) -> Cell {
    setup_store(|| variant_seed(false).open(path))
}

fn setup_variant(path: &Path, many: bool) -> Cell {
    setup_store(|| variant_seed(many).open(path))
}

fn fixture(system: &str) -> Value {
    serde_json::from_str(
        &fs::read_to_string(root().join(format!("registry/packs/{system}/synthetic.json")))
            .expect("fix"),
    )
    .expect("json")
}

fn edit_artifact(arts: &mut [ArtifactEnvelope], id: &str, edit: impl FnOnce(&mut Value)) {
    let a = arts.iter_mut().find(|a| a.artifact_id == id).expect("art");
    let mut w = serde_json::to_value(&*a).expect("w");
    edit(&mut w);
    *a = serde_json::from_value(w).expect("edited");
}

fn entries<'a>(value: &'a mut Value, key: &str) -> &'a mut Vec<Value> {
    value[key].as_array_mut().expect("fixture array")
}

fn named_entry<'a>(array: &'a mut [Value], field: &str, name: &str) -> &'a mut Value {
    array
        .iter_mut()
        .find(|value| value[field] == name)
        .expect("fixture entry")
}

fn many_holding(arts: &mut [ArtifactEnvelope]) {
    edit_artifact(arts, "canon.Holding.entity", |a| {
        entries(&mut a["payload"]["objectType"], "links").push(
            json!({"id":"peers","target":"canon.Party","cardinality":{"to":"many","from":"many"}}),
        );
    });
    for sys in ["erpnext", "odoo", "shopify"] {
        edit_artifact(arts, &format!("{sys}.three.mapping"), |a| {
            let map = named_entry(entries(&mut a["payload"], "maps"), "id", "holding");
            let l = named_entry(entries(map, "links"), "link", "owner");
            l["link"] = json!("peers");
            l["key"] = json!("input.owner_ref == 'clear' ? null : input.owner_ref");
        });
    }
}

fn observed_row(
    system: &str,
    row: &Value,
    event: &str,
    partition: &str,
    delivery: Option<u64>,
) -> (Observed<RuntimeValue>, MappingInput) {
    let record = &row["record"];
    let alias = record
        .get("name")
        .or_else(|| record.get("id"))
        .expect("source alias");
    let alias = alias
        .as_str()
        .map_or_else(|| record["id"].to_string(), str::to_owned);
    let payload = RuntimeValue::from_json(record.clone()).expect("payload");
    let encoded = serde_json::to_string(&payload).expect("encode payload");
    let digest = norn_ir::canonical::HashProfile::Norn1
        .hash_json(encoded)
        .expect("payload digest");
    let source = format!("synthetic-{system}");
    let id = match delivery {
        Some(seq) => format!("delivery-{event}-{seq}"),
        None if partition == "snapshot" => format!("delivery-{event}-{alias}"),
        None => format!("delivery-{partition}-{event}-{alias}"),
    };
    let version = if delivery.is_some() && event == "snapshot" {
        "0"
    } else {
        event
    };
    let time = 1_793_702_400_000u64;
    let raw = Observed {
        id: ObservationId(id),
        provenance: Provenance {
            source: source.clone(),
            source_id: alias.clone(),
            mapping_version: "synthetic/1".into(),
            observed_at: LogicalTime::from_millis(
                time.checked_add(delivery.unwrap_or(0)).expect("test clock"),
            ),
        },
        input: norn_ir::runtime_object! {
            "contract" => "norn.raw_observation/v1", "source" => source, "source_id" => alias,
            "event_id" => event, "source_version" => version, "pipeline_version" => "synthetic/1",
            "kind" => "upsert", "extracted_at" => time, "payload" => payload, "payload_digest" => digest,
        },
    };
    let input = MappingInput {
        mapping: format!("{system}.three.mapping"),
        dataset: row["dataset"].as_str().expect("dataset").into(),
        connector_instance: "demo".into(),
        partition: partition.into(),
        recorded_at: norn_ir::provenance::UtcTimestamp("2026-11-03T00:00:00Z".into()),
    };
    (raw, input)
}

/// Source versions order lexicographically and the snapshot precedes numbered events.
pub(crate) fn retain_in(
    cell: &mut Cell,
    system: &str,
    row: &Value,
    event: &str,
    partition: &str,
) -> String {
    let delivery = cell
        .owner()
        .export_commit_count()
        .expect("delivery sequence");
    let (raw, input) = observed_row(system, row, event, partition, Some(delivery));
    cell.inject_mapping_bundle(&raw, &input).expect("capture").0
}

fn capture(cell: &mut Cell, system: &str, row: &Value, event: &str) -> String {
    let id = retain_in(cell, system, row, event, "snapshot");
    cell.process_mapping_bundle(&id).expect("process bundle");
    id
}

fn raw_in(row: &Value, event: &str, partition: &str) -> (Observed<RuntimeValue>, MappingInput) {
    observed_row("erpnext", row, event, partition, None)
}

fn raw_of(row: &Value, event: &str) -> (Observed<RuntimeValue>, MappingInput) {
    raw_in(row, event, "snapshot")
}

fn retain(cell: &mut Cell, row: &Value, event: &str, partition: &str) -> String {
    let (raw, input) = raw_in(row, event, partition);
    cell.inject_mapping_bundle(&raw, &input).expect("capture").0
}

fn targets(cell: &Cell, ty: &str, role: &str, source: &str) -> BTreeSet<String> {
    cell.owner()
        .read()
        .links(MAIN_WORLD, ty, role, source)
        .expect("links")
        .into_iter()
        .map(|link| link.target)
        .collect()
}

fn claims(cell: &Cell) -> Vec<norn_ir::mapping::ObservedLinkClaim> {
    cell.owner()
        .read()
        .observed_link_claims()
        .expect("link claims")
}

fn commit_count(cell: &Cell) -> u64 {
    cell.owner().export_commit_count().expect("commit count")
}

fn graph(cell: &Cell) -> BTreeSet<Edge> {
    let rd = cell.owner().read();
    let mut g = BTreeSet::new();
    for c in rd.observed_link_claims().expect("claims") {
        for l in rd
            .links_touching(MAIN_WORLD, c.source_type.as_str(), &c.source_key)
            .expect("links")
        {
            g.insert((l.source_type, l.source, l.link, l.target_type, l.target));
        }
    }
    g
}

fn count_snapshot(cell: &Cell) -> (usize, usize) {
    let rd = cell.owner().read();
    [
        "canon.Item",
        "canon.Party",
        "canon.PartyRole",
        "canon.Holding",
        "canon.OrderLine",
    ]
    .into_iter()
    .fold((0usize, 0usize), |(cap, q), ty| {
        let p = rd
            .authoritative_page(MAIN_WORLD, ty, None, 100)
            .expect("page");
        (
            cap.checked_add(p.records.len()).expect("record count"),
            q.checked_add(p.quarantine_count).expect("quarantine count"),
        )
    })
}

fn ledger(cell: &Cell) -> Vec<LedgerEntry> {
    cell.owner().read().ledger(0).expect("ledger")
}

fn end_state(cell: &Cell, entries: &[LedgerEntry]) -> Vec<String> {
    let rd = cell.owner().read();
    let mut st = Vec::new();
    let lim = ReactiveLimits {
        max_scan: 10_000,
        max_candidate_bytes_per_commit: 100_000_000,
        ..ReactiveLimits::from_profile(&ResourceLimitProfile::norn_limits_v1())
    };
    for ty in [
        "canon.Item",
        "canon.Party",
        "canon.PartyRole",
        "canon.Holding",
        "canon.OrderLine",
    ] {
        let p = rd
            .authoritative_page(MAIN_WORLD, ty, None, 1_000)
            .expect("page");
        st.push(format!("{ty} quarantine {}", p.quarantine_count));
        for rec in p.records {
            let o = rd.object(MAIN_WORLD, ty, &rec.id).expect("o").expect("p");
            let lin = rd
                .instance_source_provenance(
                    MAIN_WORLD,
                    &FactRef::new(ty, &o.id, o.version),
                    &mut DecodeBudget::new(&lim),
                    |_| Ok(true),
                )
                .expect("lin");
            st.push(format!(
                "{ty} {} v{} {:?} {:?}",
                o.id, o.version, o.values, lin
            ));
        }
    }
    st.extend(graph(cell).into_iter().map(|l| format!("link {l:?}")));
    st.extend(
        rd.observed_link_claims()
            .expect("c")
            .into_iter()
            .map(|c| format!("claim {c:?}")),
    );
    let mut evs: Vec<_> = entries
        .iter()
        .map(|e| format!("event {:?}", e.event))
        .collect();
    evs.sort();
    st.extend(evs);
    st.extend(
        rd.pending_observations()
            .expect("p")
            .into_iter()
            .filter(|p| !p.observation_id.starts_with("mapping-page:"))
            .map(|p| format!("pending {}", p.observation_id)),
    );
    st
}

fn claims_follow_their_referents(entries: &[LedgerEntry]) -> Result<(), String> {
    fn text<'a>(mut at: &'a RuntimeValue, path: &[&str]) -> Option<&'a str> {
        for s in path {
            at = at.get(s)?;
        }
        at.as_str()
    }
    let is_claim = |e: &LedgerEntry| {
        text(&e.event, &["event", "key", "objectType"]) == Some(OBSERVED_LINK_CLAIM_TYPE)
    };
    let mut last = BTreeMap::new();
    for (i, e) in entries.iter().enumerate() {
        if !is_claim(e)
            && let Some(k) = text(&e.event, &["event", "key", "key"])
        {
            last.insert((e.commit_seq, k), i);
        }
    }
    for (i, e) in entries.iter().enumerate() {
        if !is_claim(e) {
            continue;
        }
        for side in ["source_key", "target_key"] {
            if let Some(k) = text(&e.event, &["event", "values", side])
                && last.get(&(e.commit_seq, k)).is_some_and(|&l| l > i)
            {
                return Err(format!(
                    "commit {}: claim at {i} precedes an event of {k}",
                    e.commit_seq
                ));
            }
        }
    }
    Ok(())
}

fn same_end_state(single: &Cell, paged: &Cell) -> Result<(), String> {
    let pl = ledger(paged);
    claims_follow_their_referents(&pl)?;
    let (s, p) = (end_state(single, &ledger(single)), end_state(paged, &pl));
    if s == p {
        return Ok(());
    }
    let only = |a: &[String], b: &[String]| {
        a.iter()
            .filter(|l| !b.contains(l))
            .cloned()
            .collect::<Vec<_>>()
    };
    Err(format!(
        "one by one only: {:#?}\npaged only: {:#?}",
        only(&s, &p),
        only(&p, &s)
    ))
}

fn equiv_cells(dir: &Path, many: bool) -> (Cell, Cell) {
    fs::create_dir_all(dir).expect("equivalence fixture directory");
    let seed = variant_seed(many);
    (
        setup_store(|| seed.open_unsynced(&dir.join("single.sqlite"))),
        setup_store(|| seed.open_unsynced(&dir.join("paged.sqlite"))),
    )
}

fn deliver_page(cell: &mut Cell, raws: &[Observed<RuntimeValue>], input: &MappingInput) {
    match cell.inject_mapping_page(raws, input) {
        Ok(ids) => {
            for (id, _) in ids.pages {
                cell.process_mapping_page(&id).expect("page");
            }
        }
        Err(CellError::MappingPageSpansDispute) if raws.len() > 1 => {
            for r in raws {
                deliver_page(cell, std::slice::from_ref(r), input);
            }
        }
        Err(e) => panic!("page capture: {e}"),
    }
}

fn deliver_rows(single: &mut Cell, by_page: &mut Cell, batch: &[(Value, String)]) {
    let mut pages: Vec<Vec<(Observed<RuntimeValue>, MappingInput)>> = Vec::new();
    let mut seen = BTreeSet::new();
    for (row, ver) in batch {
        let (raw, inp) = raw_of(row, ver);
        let id = raw.provenance.source_id.clone();
        if pages
            .last()
            .is_none_or(|p| !seen.insert(id.clone()) || p[0].1.dataset != inp.dataset)
        {
            seen = BTreeSet::from([id]);
            pages.push(Vec::new());
        }
        pages.last_mut().expect("p").push((raw, inp));
    }
    for page in pages {
        for (raw, inp) in &page {
            let (id, _) = single.inject_mapping_bundle(raw, inp).expect("cap");
            single.process_mapping_outcome(&id).expect("one");
        }
        let raws: Vec<_> = page.iter().map(|(r, _)| r.clone()).collect();
        deliver_page(by_page, &raws, &page[0].1);
    }
}

fn snapshot_rows() -> Vec<Value> {
    fixture("erpnext")["snapshot"]
        .as_array()
        .expect("snapshot rows")
        .clone()
}

fn dataset_row<'a>(rows: &'a [Value], dataset: &str) -> &'a Value {
    rows.iter()
        .find(|row| row["dataset"] == dataset)
        .expect("dataset row")
}

fn authoritative(cell: &Cell, ty: &str, key: &str) -> norn_cell::ObjectRecord {
    cell.owner()
        .read()
        .authoritative_object(MAIN_WORLD, ty, key)
        .expect("read")
        .expect("landed")
}

fn row_for_step(rows: &[Value], many: bool, (row, party, _): Step) -> Value {
    let mut row = rows[usize::from(row)].clone();
    let record = row["record"].as_object_mut().expect("record");
    let party = [OWNER, CUSTODIAN, CUSTOMER, "clear"][usize::from(party)];
    if record.contains_key("provider_ref") && party != "clear" {
        record.insert("provider_ref".into(), json!(party));
    }
    if many && record.contains_key("owner_ref") {
        record.insert("owner_ref".into(), json!(party));
    }
    row
}

fn deliver(single: &mut Cell, by_page: &mut Cell, many: bool, batches: &[Vec<Step>]) {
    let rows = snapshot_rows();
    for batch in batches {
        let mapped: Vec<_> = batch
            .iter()
            .map(|&step| (row_for_step(&rows, many, step), step.2.to_string()))
            .collect();
        deliver_rows(single, by_page, &mapped);
    }
}

fn party_row(name: &str, label: &str) -> Value {
    let mut row = fixture("erpnext")["snapshot"][2].clone();
    let rec = row["record"].as_object_mut().expect("rec");
    rec.insert("name".into(), json!(format!("SYN-ERPNEXT-{name}")));
    rec.insert(
        "custom_norn_ref".into(),
        json!(format!("demo/party/{name}")),
    );
    rec.insert("label".into(), json!(label));
    row
}

fn refers(cell: &Cell) -> BTreeSet<(String, String)> {
    graph(cell)
        .into_iter()
        .filter(|(_, _, l, _, _)| l == "refers")
        .map(|(_, s, _, _, t)| (s, t))
        .collect()
}

fn held(cell: &Cell) -> Vec<DataQualityFinding> {
    cell.owner().read().observation_findings(MAIN_WORLD, "canon.Party", REFERRED).expect("f").into_iter()
        .filter(|f| matches!(&f.rule_ref, DataQualityRuleRef::Builtin { id, .. } if id == norn_cell::LINK_HELD_RULE))
        .collect()
}

fn page_row(cell: &mut Cell, members: &[String], prov: Provenance) -> String {
    let page = format!(
        "mapping-page:{}",
        norn_ir::canonical::domain_hash_hex(b"norn.mapping.page.v1\0", members).expect("h")
    );
    cell.inject(&Observed {
        id: ObservationId(page.clone()),
        provenance: prov,
        input: RuntimeObject::from([
            (
                "contract".to_owned(),
                RuntimeValue::from("norn.mapping_page/v1".to_owned()),
            ),
            (
                "members".to_owned(),
                RuntimeValue::Array(members.iter().cloned().map(RuntimeValue::from).collect()),
            ),
        ]),
    })
    .expect("page");
    page
}

fn provider(cell: &Cell) -> BTreeSet<String> {
    targets(cell, "canon.OrderLine", "provider", ORDER_LINE)
}

#[tokio::test]
async fn obs_page_commits_export_and_restore_with_their_members() {
    let dir = tempfile::tempdir().expect("dir");
    let mut cell = setup(&dir.path().join("paged.sqlite"));
    let rows = snapshot_rows();
    let mut pages: Vec<(MappingInput, Vec<Observed<RuntimeValue>>)> = Vec::new();
    for r in rows.iter().rev() {
        let (raw, inp) = raw_of(r, "1");
        match pages.last_mut() {
            Some((cur, ms)) if cur.dataset == inp.dataset => ms.push(raw),
            _ => pages.push((inp, vec![raw])),
        }
    }
    for (inp, raws) in &pages {
        for (id, _) in cell.inject_mapping_page(raws, inp).expect("cap").pages {
            cell.process_mapping_page(&id).expect("pg");
        }
    }
    let mut exp = norn_cell::export::Exporter::local(&dir.path().join("export")).expect("exp");
    for seq in 1..=commit_count(&cell) {
        exp.append(&cell.owner().export_record(seq).expect("j").expect("r"))
            .await
            .expect("a");
    }
    let manifest = exp.verify().await.expect("v");
    let target = dir.path().join("restored.sqlite");
    let model = cell.owner().model().clone();
    HostStore::restore_from(
        &mut exp,
        &target,
        model.clone(),
        SCOPE,
        &manifest.bindings,
        StoreOptions::default(),
    )
    .await
    .expect("res");
    let restored = SqliteCell::new(
        HostStore::open(&target, model, StoreOptions::default()).expect("o"),
        SCOPE,
        |_| BTreeMap::new(),
    )
    .expect("c");
    assert_eq!(
        end_state(&restored, &ledger(&restored)),
        end_state(&cell, &ledger(&cell))
    );
    assert_eq!(
        restored.owner().read().dump().expect("d"),
        cell.owner().read().dump().expect("d")
    );
}

#[test]
fn obs_page_members_trace_under_the_default_budget() {
    let dir = tempfile::tempdir().expect("dir");
    let mut cell = setup(&dir.path().join("traced.sqlite"));
    let rows = snapshot_rows();
    let order = dataset_row(&rows, "Sales Order Item").clone();
    for r in rows.iter().filter(|r| r["dataset"] != "Sales Order Item") {
        let (raw, inp) = raw_of(r, "1");
        for (id, _) in cell.inject_mapping_page(&[raw], &inp).expect("c").pages {
            cell.process_mapping_page(&id).expect("p");
        }
    }
    let (mut lines, mut inp) = (Vec::new(), None);
    for n in 1..=500 {
        let mut l = order.clone();
        l["record"]["name"] = json!(format!("SYN-ERPNEXT-order-{n:05}"));
        l["record"]["custom_norn_ref"] = json!(format!("demo/order/{n:05}/line/1"));
        let (raw, pi) = raw_of(&l, "1");
        lines.push(raw);
        inp = Some(pi);
    }
    for (id, _) in cell
        .inject_mapping_page(&lines, &inp.expect("i"))
        .expect("c")
        .pages
    {
        cell.process_mapping_page(&id).expect("p");
    }
    let rd = cell.owner().read();
    let obj = rd
        .object(MAIN_WORLD, "canon.OrderLine", "demo/order/00042/line/1")
        .expect("r")
        .expect("l");
    let mut bud = DecodeBudget::new(&ReactiveLimits::from_profile(
        &ResourceLimitProfile::norn_limits_v1(),
    ));
    let traced = rd
        .instance_source_provenance(
            MAIN_WORLD,
            &FactRef::new("canon.OrderLine", &obj.id, obj.version),
            &mut bud,
            |_| Ok(true),
        )
        .expect("t")
        .expect("s");
    assert!(format!("{traced:?}").contains("SYN-ERPNEXT-order-00042"));
}

fn rewrite_inbox(path: &Path, id: &str, input: Value) {
    let db = rusqlite::Connection::open(path).expect("fixture database");
    let stored: String = db
        .query_row(
            "SELECT observed FROM _norn_inbox WHERE observation_id = ?1",
            [id],
            |r| r.get(0),
        )
        .expect("stored observation");
    let mut observation: Value = serde_json::from_str(&stored).expect("observation");
    observation["input"] = input;
    db.execute(
        "UPDATE _norn_inbox SET observed = ?1 WHERE observation_id = ?2",
        rusqlite::params![observation.to_string(), id],
    )
    .expect("rewrite observation");
}

fn bundles(cell: &Cell, alias: &str) -> Vec<MappingBundle> {
    cell.owner()
        .read()
        .source_event_mapping_bundles("demo", "snapshot", "synthetic-erpnext", alias, "snapshot")
        .expect("retained mapping bundles")
}

proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(12))]
    #[test]
    fn obs_link_pending_order_and_redelivery_independence(priorities in proptest::collection::vec(0u8..=255, 7), repeat in 1usize..4) {
        let dir = tempfile::tempdir().expect("dir");
        let mut cell = setup(&dir.path().join("gen.sqlite"));
        let rows = snapshot_rows();
        let mut order: Vec<_> = (0..7).collect();
        order.sort_by_key(|i| (priorities[*i], *i));
        for i in order { for _ in 0..repeat { capture(&mut cell, "erpnext", &rows[i], "snapshot"); } }
        proptest::prop_assert_eq!(count_snapshot(&cell), (10, 0));
        let exp: BTreeSet<_> = claims(&cell).into_iter().filter_map(|c| c.target.map(|t| (c.source_type.0, c.source_key, c.role.0, t.object_type.0, t.key))).collect();
        proptest::prop_assert_eq!(graph(&cell), exp);
        proptest::prop_assert_eq!(claims(&cell).len(), 12);
    }
}

proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(
        std::env::var("PROPTEST_CASES").ok().and_then(|c| c.parse().ok()).unwrap_or(24)
    ))]
    #[test]
    fn obs_link_narrowed_plans_equal_wide_plans(
        many in proptest::bool::ANY,
        steps in proptest::collection::vec((0u8..7, 0u8..4, 1u8..6), 1..18),
    ) {
        let dir = tempfile::tempdir().expect("dir");
        let mut cell = setup_variant(&dir.path().join("shadow.sqlite"), many);
        let rows = snapshot_rows();
        for step in steps {
            let row = row_for_step(&rows, many, step);
            let ev = step.2.to_string();
            if let Err(panic) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| capture(&mut cell, "erpnext", &row, &ev))) {
                let msg = panic.downcast_ref::<String>().cloned().or_else(|| panic.downcast_ref::<&str>().map(|s| (*s).to_owned())).unwrap_or_default();
                proptest::prop_assert!(!msg.contains("narrowed link plan differs"), "{msg}");
                break;
            }
        }
    }

    #[test]
    fn obs_page_equiv_pages_equal_one_by_one(
        many in proptest::bool::ANY,
        batches in proptest::collection::vec(proptest::collection::vec((0u8..7, 0u8..4, 1u8..6), 1..9), 1..4),
    ) {
        let dir = tempfile::tempdir().expect("dir");
        let (mut single, mut paged) = equiv_cells(dir.path(), many);
        deliver(&mut single, &mut paged, many, &batches);
        let same = same_end_state(&single, &paged);
        proptest::prop_assert!(same.is_ok(), "{}", same.err().unwrap_or_default());
    }
}
