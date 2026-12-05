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
use norn_cell::{
    CellError, CellStore, LedgerEntry, MAIN_WORLD, MappingOutcome, SqliteCell, StoreOptions,
};
use norn_ir::mapping::OBSERVED_LINK_CLAIM_TYPE;
use norn_ir::{
    ArtifactEnvelope, DataQualityFinding, DataQualityRuleRef, FactRef, ResourceLimitProfile,
    RuntimeObject, RuntimeValue,
};
use norn_kernel::{
    CellCommit, CellHost, FactKey, FactMutation, FactVersion, FactWrite, LinkKey, LinkMutation,
    LinkWrite, LogicalTime, ObservationEvent, ObservationId, Observed, Provenance,
};
use serde_json::{Value, json};

use super::common::SeededStore;

#[path = "support/mapped_cell.rs"]
mod mapped_cell;
use mapped_cell::{Fixture, fixture_artifacts, root};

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
const ZED: &str = "demo/party/zed";

fn setup_store(open: impl FnOnce() -> CellStore) -> Cell {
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

fn setup_with(path: &Path, edit: impl FnOnce(&mut Vec<ArtifactEnvelope>)) -> Cell {
    setup_store(|| mapped_cell::store(path, edit))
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
        .store()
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

fn capture_snapshot(cell: &mut Cell, rows: &[Value]) {
    for row in rows {
        capture(cell, "erpnext", row, "snapshot");
    }
}

fn raw_in(row: &Value, event: &str, partition: &str) -> (Observed<RuntimeValue>, MappingInput) {
    observed_row("erpnext", row, event, partition, None)
}

fn raw_of(row: &Value, event: &str) -> (Observed<RuntimeValue>, MappingInput) {
    raw_in(row, event, "snapshot")
}

fn one_by_one(cell: &mut Cell, (row, event, partition): (&Value, &str, &str)) -> String {
    let (raw, input) = raw_in(row, event, partition);
    let (id, _) = cell.inject_mapping_bundle(&raw, &input).expect("cap");
    cell.process_mapping_outcome(&id).expect("proc");
    id
}

fn targets(cell: &Cell, ty: &str, role: &str, source: &str) -> BTreeSet<String> {
    cell.store()
        .read()
        .links(MAIN_WORLD, ty, role, source)
        .expect("links")
        .into_iter()
        .map(|link| link.target)
        .collect()
}

fn claims(cell: &Cell) -> Vec<norn_ir::mapping::ObservedLinkClaim> {
    cell.store()
        .read()
        .observed_link_claims()
        .expect("link claims")
}

fn commit_count(cell: &Cell) -> u64 {
    cell.store().export_commit_count().expect("commit count")
}

fn graph(cell: &Cell) -> BTreeSet<Edge> {
    let rd = cell.store().read();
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
    let rd = cell.store().read();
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
    cell.store().read().ledger(0).expect("ledger")
}

fn end_state(cell: &Cell, entries: &[LedgerEntry]) -> Vec<String> {
    let rd = cell.store().read();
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
    cell.store()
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

fn referring_cell(dir: &Path, name: &str) -> Cell {
    setup_with(&dir.join(name), |arts| {
        edit_artifact(arts, "canon.Party.entity", |a| {
            a["payload"]["objectType"]["links"] = json!([{"id":"refers","target":"canon.Party","cardinality":{"to":"many","from":"many"}}]);
        });
        edit_artifact(arts, "erpnext.three.mapping", |a| {
            let m = named_entry(entries(&mut a["payload"], "maps"), "id", "party");
            m["links"] = json!([{"key":"input.name == 'SYN-ERPNEXT-referred' ? 'demo/party/zed' : null","link":"refers","targetMap":"party"}]);
        });
    })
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

fn alias_row(name: &str, of: &str, label: &str) -> Value {
    let mut row = party_row(name, label);
    row["record"]["custom_norn_ref"] = json!(format!("demo/party/{of}"));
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
    cell.store().read().observation_findings(MAIN_WORLD, "canon.Party", REFERRED).expect("f").into_iter()
        .filter(|f| matches!(&f.rule_ref, DataQualityRuleRef::Builtin { id, .. } if id == norn_cell::LINK_HELD_RULE))
        .collect()
}

fn capture_members(cell: &mut Cell, batch: &[Value]) -> (Vec<String>, Provenance) {
    let mut ids = Vec::new();
    let mut provenance = None;
    for row in batch {
        let (raw, input) = raw_of(row, "1");
        let (id, _) = cell.inject_mapping_bundle(&raw, &input).expect("capture");
        if id.starts_with("mapping-bundle:") {
            provenance.get_or_insert(raw.provenance);
            ids.push(id);
        }
    }
    (ids, provenance.expect("member provenance"))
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

#[test]
fn snapshots_and_incremental_deliveries_converge() {
    let dir = tempfile::tempdir().expect("dir");
    let mut cell = setup(&dir.path().join("three.sqlite"));
    for sys in ["erpnext", "shopify", "odoo"] {
        let src = fixture(sys);
        for r in src["snapshot"].as_array().expect("rows") {
            capture(&mut cell, sys, r, "snapshot");
        }
        assert_eq!((count_snapshot(&cell), graph(&cell).len()), ((10, 0), 12));
    }
    let prov = cell
        .store()
        .read()
        .observed_link_provenance(&LinkKey::new(
            FactKey::new("canon.OrderLine", ORDER_LINE),
            "provider",
            FactKey::new("canon.Party", OWNER),
        ))
        .expect("p");
    assert_eq!(
        (
            prov.len(),
            prov.iter()
                .map(|c| c.provenance.source.system.as_str())
                .collect::<BTreeSet<_>>()
                .len()
        ),
        (3, 3)
    );
    assert_eq!(claims(&cell).len(), 36);
    assert_eq!(
        cell.store()
            .read()
            .list_after(MAIN_WORLD, OBSERVED_LINK_CLAIM_TYPE, None, 100)
            .expect("l")
            .len(),
        36
    );

    for sys in ["erpnext", "shopify", "odoo"] {
        for r in fixture(sys)["incremental"].as_array().expect("inc") {
            capture(&mut cell, sys, r, &r["sequence"].to_string());
        }
    }
    let dk = LinkKey::new(
        FactKey::new("canon.Delivery", "demo/delivery/1/line/1"),
        "fulfils",
        FactKey::new("canon.OrderLine", ORDER_LINE),
    );
    assert_eq!(
        cell.store()
            .read()
            .observed_link_provenance(&dk)
            .expect("p")
            .len(),
        3
    );
    assert_eq!(
        authoritative(&cell, "canon.Delivery", "demo/delivery/1/line/1").version,
        1
    );
    assert_eq!(
        cell.store()
            .read()
            .list_after(MAIN_WORLD, "canon.Delivery", None, 100)
            .expect("l")
            .len(),
        1
    );
}

#[test]
fn pending_links_converge_after_reopen_replay_and_redelivery() {
    let dir = tempfile::tempdir().expect("directory");
    let path = dir.path().join("pending.sqlite");
    let mut cell = setup(&path);
    let rows = snapshot_rows();
    capture(&mut cell, "erpnext", &rows[6], "snapshot");
    assert_eq!((graph(&cell).len(), claims(&cell).len()), (0, 3));
    for r in rows[..6].iter().rev() {
        capture(&mut cell, "erpnext", r, "snapshot");
    }
    assert_eq!(graph(&cell).len(), 12);
    let (gb, cb, dump, model) = (
        graph(&cell),
        claims(&cell),
        cell.store().read().dump().expect("d"),
        cell.store().model().clone(),
    );
    drop(cell);
    let st = CellStore::open(&path, model, StoreOptions::default()).expect("reopen");
    assert_eq!(st.read().dump().expect("d"), dump);
    let mut cell = SqliteCell::new(st, SCOPE, |_| BTreeMap::new()).expect("c");
    assert_eq!((graph(&cell), claims(&cell)), (gb.clone(), cb.clone()));
    let recs: Vec<_> = (1..=commit_count(&cell))
        .map(|s| cell.store().export_record(s).expect("r").expect("p"))
        .collect();
    let rep = SqliteCell::new(
        CellStore::rebuild_export_history(
            norn_cell::engine::NativeEngine::open_in_memory().expect("e"),
            &recs,
            &recs.last().expect("l").hash().expect("h"),
        )
        .expect("rep"),
        SCOPE,
        |_| BTreeMap::new(),
    )
    .expect("c");
    assert_eq!(
        (
            rep.store().read().dump().expect("d"),
            graph(&rep),
            claims(&rep)
        ),
        (dump, gb.clone(), cb)
    );
    let before = commit_count(&cell);
    capture_snapshot(&mut cell, &rows);
    assert_eq!((commit_count(&cell), graph(&cell)), (before, gb));
}

#[test]
fn link_retargeting_and_withdrawal_preserve_unrelated_contributors() {
    let dir = tempfile::tempdir().expect("dir");
    let rows = snapshot_rows();

    let mut cell = setup(&dir.path().join("retarget.sqlite"));
    capture_snapshot(&mut cell, &rows);
    let ch = provider_row(&rows, CUSTODIAN);
    capture(&mut cell, "erpnext", &ch, "2");
    assert_eq!(
        (provider(&cell), graph(&cell).len()),
        (BTreeSet::from([CUSTODIAN.into()]), 12)
    );
    capture(&mut cell, "erpnext", &rows[6], "3");
    let before = commit_count(&cell);
    capture(&mut cell, "erpnext", &ch, "2");
    assert_eq!(
        (commit_count(&cell), provider(&cell)),
        (before, BTreeSet::from([OWNER.into()]))
    );

    let mut cell = setup_variant(&dir.path().join("authored.sqlite"), true);
    capture_snapshot(&mut cell, &rows);
    CellHost::commit(
        &mut cell,
        CellCommit {
            links: vec![LinkWrite {
                key: LinkKey::new(
                    FactKey::new("canon.Holding", NORTH),
                    "peers",
                    FactKey::new("canon.Party", CUSTODIAN),
                ),
                expected: FactVersion(0),
                mutation: LinkMutation::Add {
                    values: RuntimeObject::new(),
                },
            }],
            ..CellCommit::empty()
        },
    )
    .expect("auth");
    let mut h = rows[4].clone();
    h["record"]["owner_ref"] = json!(CUSTOMER);
    capture(&mut cell, "erpnext", &h, "2");
    assert_eq!(
        targets(&cell, "canon.Holding", "peers", NORTH),
        BTreeSet::from([CUSTOMER.into(), CUSTODIAN.into()])
    );

    let mut cell = setup_variant(&dir.path().join("clear.sqlite"), true);
    capture_snapshot(&mut cell, &rows);
    capture(
        &mut cell,
        "odoo",
        &fixture("odoo")["snapshot"][4],
        "snapshot",
    );
    let exp = graph(&cell);
    let mut clr = rows[4].clone();
    clr["record"]["owner_ref"] = json!("clear");
    for ev in ["2", "3", "4"] {
        capture(&mut cell, "erpnext", &clr, ev);
        assert_eq!(graph(&cell), exp);
    }

    let mut cell = setup(&dir.path().join("part.sqlite"));
    capture_snapshot(&mut cell, &rows);
    let id = retain_in(&mut cell, "erpnext", &rows[6], "snapshot", "second");
    cell.process_mapping_bundle(&id).expect("2nd");
    let cls: Vec<_> = claims(&cell)
        .into_iter()
        .filter(|c| c.source_key == ORDER_LINE && c.role.as_str() == "provider")
        .collect();
    assert!(cls.len() == 2 && cls[0].source_scope != cls[1].source_scope);
    let id = retain_in(&mut cell, "erpnext", &ch, "2", "snapshot");
    assert!(matches!(
        cell.process_mapping_bundle(&id),
        Err(CellError::UnsupportedMappingProfile)
    ));
    assert_eq!(provider(&cell), BTreeSet::from([OWNER.into()]));
}

fn provider(cell: &Cell) -> BTreeSet<String> {
    targets(cell, "canon.OrderLine", "provider", ORDER_LINE)
}

fn provider_row(rows: &[Value], party: &str) -> Value {
    let mut row = rows[6].clone();
    row["record"]["provider_ref"] = json!(party);
    row
}

#[test]
fn older_claims_and_late_targets_follow_the_current_provider() {
    let dir = tempfile::tempdir().expect("directory");
    let rows = snapshot_rows();
    let ch = provider_row(&rows, CUSTODIAN);
    let mut cell = setup(&dir.path().join("late.sqlite"));
    capture_snapshot(&mut cell, &rows);
    let cust = provider_row(&rows, CUSTOMER);
    capture(&mut cell, "erpnext", &ch, "3");
    assert_eq!(provider(&cell), BTreeSet::from([CUSTODIAN.into()]));
    capture(&mut cell, "erpnext", &cust, "2");
    assert_eq!(provider(&cell), BTreeSet::from([CUSTODIAN.into()]));
    let late = claims(&cell)
        .into_iter()
        .find(|c| {
            c.role.as_str() == "provider" && c.target.as_ref().is_some_and(|t| t.key == CUSTOMER)
        })
        .expect("late");
    assert_eq!(late.supersedes.len(), 1);
    capture(&mut cell, "erpnext", &cust, "4");
    assert_eq!(provider(&cell), BTreeSet::from([CUSTOMER.into()]));

    let mut cell = setup(&dir.path().join("closure.sqlite"));
    capture(&mut cell, "erpnext", &rows[6], "snapshot");
    capture(&mut cell, "erpnext", &ch, "1");
    capture(&mut cell, "erpnext", &rows[0], "snapshot");
    assert_eq!(provider(&cell), BTreeSet::new());
    capture(&mut cell, "erpnext", &rows[1], "snapshot");
    assert_eq!(provider(&cell), BTreeSet::from([CUSTODIAN.into()]));

    let mut cell = setup(&dir.path().join("nulls.sqlite"));
    capture_snapshot(&mut cell, &rows);
    assert_eq!(count_snapshot(&cell), (10, 0));
    let line = authoritative(&cell, "canon.OrderLine", ORDER_LINE);
    assert!(
        line.values
            .get("currency")
            .is_none_or(|v| matches!(v, RuntimeValue::Null))
    );
    assert!(
        line.values
            .get("unit")
            .is_some_and(|v| !matches!(v, RuntimeValue::Null))
    );
    let mut bad = dataset_row(&rows, "Sales Order Item").clone();
    bad["record"]["unit"] = Value::Null;
    let id = retain_in(&mut cell, "erpnext", &bad, "1", "snapshot");
    assert!(cell.process_mapping_bundle(&id).is_err());
    assert_eq!(
        authoritative(&cell, "canon.OrderLine", ORDER_LINE).version,
        line.version
    );
}

#[test]
fn obs_link_subtype_defaults_admission_and_claim_budget() {
    let add_sub = |arts: &mut Vec<ArtifactEnvelope>, redeclare: bool| {
        let mut sub = serde_json::to_value(
            arts.iter()
                .find(|a| a.artifact_id == "canon.Holding.entity")
                .expect("h"),
        )
        .expect("w");
        sub["artifactId"] = json!("canon.SpecialHolding.entity");
        let mut obj = json!({"name":"canon.SpecialHolding","extends":"canon.Holding"});
        if redeclare {
            obj["links"] = json!([{"id":"owner","target":"canon.Party","cardinality":{"to":"one","from":"many"},"properties":[{"id":"marker","type":{"kind":"text"},"default":"different"}]}]);
        }
        sub["payload"] = json!({"entityVersion":"2.0","objectType":obj});
        arts.push(serde_json::from_value(sub).expect("sub"));
    };
    let dir = tempfile::tempdir().expect("dir");
    let mut cell = setup_with(&dir.path().join("sub.sqlite"), |arts| {
        edit_artifact(arts, "canon.Holding.entity", |a| {
            named_entry(
                entries(&mut a["payload"]["objectType"], "links"),
                "id",
                "owner",
            )["properties"] = json!([{"id":"marker","type":{"kind":"text"},"default":"special"}]);
        });
        add_sub(arts, false);
        edit_artifact(arts, "erpnext.three.mapping", |a| {
            entries(a, "dependencies").push(json!({"artifactId":"canon.SpecialHolding.entity","kind":"entity","required":true,"version":"0.1.0"}));
            for m in entries(&mut a["payload"], "maps") {
                if m["target"]["entity"] == "canon.Holding.entity" {
                    m["target"]["entity"] = json!("canon.SpecialHolding.entity");
                }
            }
        });
    });
    let rows = snapshot_rows();
    for i in [3, 4, 0] {
        capture(&mut cell, "erpnext", &rows[i], "snapshot");
    }
    assert_eq!(
        cell.store()
            .read()
            .link(MAIN_WORLD, "canon.SpecialHolding", "owner", NORTH, OWNER)
            .expect("r")
            .expect("l")
            .values
            .get("marker"),
        Some(&RuntimeValue::from("special"))
    );

    let mut arts = fixture_artifacts();
    add_sub(&mut arts, true);
    let (base, cand): (Vec<_>, Vec<_>) = arts
        .into_iter()
        .partition(|a| a.artifact_id.starts_with("core.") || a.artifact_id.starts_with("std."));
    let diags = norn_checker::check_artifact_set(
        &cand,
        &norn_checker::EntityArtifactSetContext {
            registry: &BTreeSet::new(),
            base: &base,
            tenant: None,
        },
    );
    assert!(
        diags
            .iter()
            .any(|d| d.code.as_str() == "object_type.validation.link_override_redeclares")
    );

    let mut cell = setup(&dir.path().join("labels.sqlite"));
    let tmpl = dataset_row(&rows, "Item");
    for i in 0..33 {
        let mut r = tmpl.clone();
        r["record"]["name"] = json!(format!("SYN-OTHER-{i}"));
        r["record"]["custom_norn_ref"] = json!(format!("demo/item/other/{i}"));
        r["record"]["code"] = json!(format!("OTHER-{i}-{}", "x".repeat(160_000)));
        r["record"]["label"] = json!("demo/item/probe");
        capture(&mut cell, "erpnext", &r, "snapshot");
    }
    let mut probe = tmpl.clone();
    probe["record"]["name"] = json!("SYN-PROBE");
    probe["record"]["custom_norn_ref"] = json!("demo/item/probe");
    let id = retain_in(&mut cell, "erpnext", &probe, "snapshot", "snapshot");
    cell.process_mapping_bundle(&id).expect("probe");
}

#[test]
fn obs_page_framing_seed_1490_and_dispute_freezing() {
    let dir = tempfile::tempdir().expect("dir");
    let rows = snapshot_rows();
    let mut cell = setup(&dir.path().join("framing.sqlite"));
    let ((first, inp), (again, _), (other, _)) = (
        raw_of(&rows[0], "1"),
        raw_of(&rows[0], "2"),
        raw_of(&rows[1], "1"),
    );
    assert!(
        cell.inject_mapping_page(&[first, other, again], &inp)
            .is_err()
    );
    let pending = cell
        .store()
        .read()
        .pending_observations()
        .expect("pending observations");
    assert_eq!(pending, Vec::new());

    let (mut s, mut p) = equiv_cells(&dir.path().join("s1490"), true);
    deliver(
        &mut s,
        &mut p,
        true,
        &[
            vec![(5, 2, 1), (5, 0, 4)],
            vec![(0, 0, 1), (2, 0, 1), (5, 1, 4)],
            vec![(4, 0, 1), (5, 0, 1)],
        ],
    );
    same_end_state(&s, &p).expect("1490");

    let check_dispute = |name: &str, steps: &[Vec<Step>], expected: &[(&str, &str)]| {
        let (mut s, mut p) = equiv_cells(&dir.path().join(name), true);
        for st in steps {
            deliver(&mut s, &mut p, true, std::slice::from_ref(st));
        }
        let exp: BTreeSet<_> = expected
            .iter()
            .map(|(a, b)| ((*a).to_owned(), (*b).to_owned()))
            .collect();
        for c in [&s, &p] {
            let peers: BTreeSet<_> = graph(c)
                .into_iter()
                .filter(|(_, _, l, _, _)| l == "peers")
                .map(|(_, a, _, _, b)| (a, b))
                .collect();
            assert_eq!(peers, exp, "{name}");
            let pend: Vec<_> = c
                .store()
                .read()
                .pending_observations()
                .expect("p")
                .into_iter()
                .map(|p| p.observation_id)
                .filter(|i| !i.starts_with("mapping-page:"))
                .collect();
            assert!(
                pend.len() == 1 && pend[0].starts_with("mapping-conflict:"),
                "{name}: {pend:?}"
            );
        }
        same_end_state(&s, &p).expect(name);
    };
    let hist = [vec![(5, 2, 1)], vec![(5, 0, 4)]];
    let conf = vec![(5, 1, 4)];
    check_dispute(
        "issue",
        &[
            hist.to_vec(),
            vec![vec![(0, 0, 1), (2, 0, 1)]],
            vec![conf.clone(), vec![(4, 0, 1)]],
        ]
        .concat(),
        &[(NORTH, OWNER), (SOUTH, OWNER)],
    );
    check_dispute(
        "late",
        &[
            hist.to_vec(),
            vec![vec![(0, 0, 1)], conf.clone(), vec![(2, 0, 1)]],
        ]
        .concat(),
        &[(SOUTH, OWNER)],
    );
    check_dispute(
        "absent",
        &[hist.to_vec(), vec![conf, vec![(0, 0, 1)]]].concat(),
        &[],
    );
}

fn process_historical_page(
    cell: &mut Cell,
    path: &Path,
    page: &str,
    member: &str,
) -> Vec<(String, MappingOutcome)> {
    let db = rusqlite::Connection::open(path).expect("db");
    let cap_pos: i64 = db
        .query_row(
            "SELECT position FROM _norn_inbox WHERE observation_id = ?1",
            [member],
            |r| r.get(0),
        )
        .expect("p");
    let past: i64 = db
        .query_row("SELECT MAX(position) + 1 FROM _norn_inbox", [], |r| {
            r.get(0)
        })
        .expect("m");
    db.execute(
        "UPDATE _norn_inbox SET position = ?1 WHERE observation_id = ?2",
        rusqlite::params![past, member],
    )
    .expect("mv");
    let outcomes = cell.process_mapping_page(page).expect("pg").expect("p");
    db.execute(
        "UPDATE _norn_inbox SET position = ?1 WHERE observation_id = ?2",
        rusqlite::params![cap_pos, member],
    )
    .expect("mv");
    outcomes
}

#[test]
fn disputes_and_retries_agree_across_single_and_legacy_pages() {
    let dir = tempfile::tempdir().expect("dir");
    let (referred, resend, zed, other, update) = (
        party_row("referred", "Referred"),
        party_row("referred", "Referred, re-sent"),
        party_row("zed", "Zed"),
        party_row("other", "Other"),
        alias_row("referred-desk", "referred", "Referred desk"),
    );

    let (mut s, mut p) = (
        referring_cell(dir.path(), "split-s.sqlite"),
        referring_cell(dir.path(), "split-p.sqlite"),
    );
    for c in [&mut s, &mut p] {
        one_by_one(c, (&referred, "1", "snapshot"));
    }
    let batch = [other, resend.clone(), zed.clone()];
    for r in &batch {
        one_by_one(&mut s, (r, "1", "snapshot"));
    }
    let (members, provenance) = capture_members(&mut p, &batch);
    assert_eq!(members.len(), 2);
    let pg = page_row(&mut p, &members, provenance);
    p.process_mapping_page(&pg).expect("pg");
    same_end_state(&s, &p).expect("split");
    for c in [&s, &p] {
        assert!((refers(c).is_empty()) && held(c).len() == 1);
    }

    let mut pair = Vec::new();
    for (name, retried) in [("ra.sqlite", false), ("rt.sqlite", true)] {
        let mut c = referring_cell(dir.path(), name);
        one_by_one(&mut c, (&referred, "1", "snapshot"));
        let (raw, inp) = raw_in(&update, "2", "desk");
        let (pend, _) = c.inject_mapping_bundle(&raw, &inp).expect("cap");
        if !retried {
            c.process_mapping_outcome(&pend).expect("ra");
        }
        one_by_one(&mut c, (&resend, "1", "snapshot"));
        one_by_one(&mut c, (&zed, "1", "snapshot"));
        if retried {
            c.process_mapping_outcome(&pend).expect("rt");
        }
        assert!(refers(&c).is_empty() && held(&c).len() == 1);
        pair.push(c);
    }
    same_end_state(&pair[0], &pair[1]).expect("retry");

    let mut leg_pair = Vec::new();
    for (name, legacy) in [("obo.sqlite", false), ("leg.sqlite", true)] {
        let path = dir.path().join(name);
        let mut c = referring_cell(dir.path(), name);
        one_by_one(&mut c, (&referred, "1", "snapshot"));
        let (raw, inp) = raw_in(&update, "2", "desk");
        let (pend, _) = c.inject_mapping_bundle(&raw, &inp).expect("cap");
        if legacy {
            let (ms, provenance) = capture_members(&mut c, &batch);
            let pg = page_row(&mut c, &ms, provenance);
            let outs = process_historical_page(&mut c, &path, &pg, &ms[0]);
            assert!(outs.iter().all(|(_, o)| *o == MappingOutcome::Landed));
            assert!(refers(&c).is_empty());
        } else {
            for r in &batch {
                one_by_one(&mut c, (r, "1", "snapshot"));
            }
        }
        assert_eq!(
            c.process_mapping_outcome(&pend).expect("rt"),
            MappingOutcome::Landed
        );
        assert!(refers(&c).is_empty() && held(&c).len() == 1);
        leg_pair.push(c);
    }
    same_end_state(&leg_pair[0], &leg_pair[1]).expect("legacy");
}

#[test]
fn retries_after_an_action_creates_the_target_keep_the_edge_held() {
    let dir = tempfile::tempdir().expect("directory");
    let referred = party_row("referred", "Referred");
    let resend = party_row("referred", "Referred, re-sent");
    let zed = party_row("zed", "Zed");
    let update = alias_row("referred-desk", "referred", "Referred desk");
    let zed_key = FactKey::new("canon.Party", ZED);
    let vals = {
        let mut c = referring_cell(dir.path(), "vals.sqlite");
        one_by_one(&mut c, (&zed, "1", "snapshot"));
        CellHost::load(&c, &zed_key).expect("z").values.expect("v")
    };
    for (name, retried) in [("act-ra.sqlite", false), ("act-rt.sqlite", true)] {
        let mut c = referring_cell(dir.path(), name);
        one_by_one(&mut c, (&referred, "1", "snapshot"));
        let (raw, inp) = raw_in(&update, "2", "desk");
        let (pend, _) = c.inject_mapping_bundle(&raw, &inp).expect("cap");
        if !retried {
            c.process_mapping_outcome(&pend).expect("ra");
        }
        one_by_one(&mut c, (&resend, "1", "snapshot"));
        CellHost::commit(
            &mut c,
            CellCommit {
                writes: vec![FactWrite {
                    key: zed_key.clone(),
                    expected: FactVersion::ABSENT,
                    mutation: FactMutation::Put {
                        values: vals.clone(),
                    },
                }],
                ..CellCommit::empty()
            },
        )
        .expect("act");
        if retried {
            assert_eq!(
                c.process_mapping_outcome(&pend).expect("rt"),
                MappingOutcome::Landed
            );
        }
        assert!(refers(&c).is_empty() && held(&c).len() == 1);
    }
}

#[test]
fn dispute_order_controls_page_admission_and_held_edges() {
    let dir = tempfile::tempdir().expect("directory");
    let referred = party_row("referred", "Referred");
    let resend = party_row("referred", "Referred, re-sent");
    let zed = party_row("zed", "Zed");
    let mut c = referring_cell(dir.path(), "cap.sqlite");
    one_by_one(&mut c, (&referred, "1", "snapshot"));
    let ((zr, inp), (rr, _)) = (raw_of(&zed, "1"), raw_of(&resend, "1"));
    let before = c.store().read().dump().expect("d");
    assert!(matches!(
        c.inject_mapping_page(&[zr.clone(), rr.clone()], &inp),
        Err(CellError::MappingPageSpansDispute)
    ));
    assert_eq!(c.store().read().dump().expect("d"), before);
    let cap = c.inject_mapping_page(&[rr, zr], &inp).expect("ok");
    assert!(cap.records[0].starts_with("mapping-conflict:") && cap.pages.len() == 1);

    let mut c = referring_cell(dir.path(), "two.sqlite");
    for part in ["snapshot", "desk"] {
        one_by_one(&mut c, (&referred, "1", part));
    }
    for part in ["snapshot", "desk"] {
        one_by_one(&mut c, (&resend, "1", part));
    }
    one_by_one(&mut c, (&zed, "1", "snapshot"));
    let h = held(&c);
    assert!(
        refers(&c).is_empty()
            && h.len() == 1
            && h[0].provenance.len() == 2
            && h[0].message.matches("conflict ").count() == 2
    );

    let edge = BTreeSet::from([(REFERRED.to_owned(), ZED.to_owned())]);
    for (case, b, links, is_held) in [
        (
            "t-c",
            vec![(zed.clone(), "1".into()), (resend.clone(), "1".into())],
            edge,
            false,
        ),
        (
            "c-t",
            vec![(resend, "1".into()), (zed, "1".into())],
            BTreeSet::new(),
            true,
        ),
    ] {
        let (mut s, mut p) = (
            referring_cell(dir.path(), &format!("{case}-s.sqlite")),
            referring_cell(dir.path(), &format!("{case}-p.sqlite")),
        );
        for batch in [vec![(referred.clone(), "1".into())], b] {
            deliver_rows(&mut s, &mut p, &batch);
        }
        same_end_state(&s, &p).expect(case);
        for c in [&s, &p] {
            assert_eq!(refers(c), links);
            let hs = held(c);
            assert_eq!(hs.len(), usize::from(is_held));
            for f in hs {
                assert!(f.message.starts_with(&format!(
                    "link {REFERRED} -refers-> {ZED} held: record in dispute (conflict "
                )));
            }
        }
    }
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
        exp.append(&cell.store().export_record(seq).expect("j").expect("r"))
            .await
            .expect("a");
    }
    let manifest = exp.verify().await.expect("v");
    let target = dir.path().join("restored.sqlite");
    let model = cell.store().model().clone();
    CellStore::restore_from(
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
        CellStore::open(&target, model, StoreOptions::default()).expect("o"),
        SCOPE,
        |_| BTreeMap::new(),
    )
    .expect("c");
    assert_eq!(
        end_state(&restored, &ledger(&restored)),
        end_state(&cell, &ledger(&cell))
    );
    assert_eq!(
        restored.store().read().dump().expect("d"),
        cell.store().read().dump().expect("d")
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
    let rd = cell.store().read();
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
    cell.store()
        .read()
        .source_event_mapping_bundles("demo", "snapshot", "synthetic-erpnext", alias, "snapshot")
        .expect("retained mapping bundles")
}

#[test]
fn legacy_decimal_text_requires_explicit_reprocessing() {
    let dir = tempfile::tempdir().expect("directory");
    let rows = snapshot_rows();
    let alias = "SYN-ERPNEXT-legacy";

    let path = dir.path().join("legacy.sqlite");
    let mut cell = setup(&path);
    for r in rows
        .iter()
        .filter(|r| r["dataset"] != "Warehouse Lot Balance")
    {
        capture(&mut cell, "erpnext", r, "snapshot");
    }
    let mut holding = dataset_row(&rows, "Warehouse Lot Balance").clone();
    holding["record"]["quantity"] = json!("200.50");
    holding["record"]["name"] = json!(alias);
    let id = retain_in(&mut cell, "erpnext", &holding, "snapshot", "snapshot");
    let cur = bundles(&cell, alias).remove(0);
    assert!(cur.diagnostics.is_empty() && !cur.records.is_empty() && cur.derivation == 2);
    let mut arts = fixture_artifacts();
    arts.sort_by(|a, b| a.artifact_id.cmp(&b.artifact_id));
    let compiled = norn_checker::mapping::compile_mapping_artifact(
        arts.iter()
            .find(|a| a.artifact_id == "erpnext.three.mapping")
            .expect("m"),
        &arts,
        &[],
    )
    .expect("c");
    let doc = norn_checker::mapping::SourceDocument::from_json(
        "Warehouse Lot Balance",
        &serde_json::to_string(cur.raw.get("payload").expect("p")).expect("j"),
        None,
    )
    .expect("d");
    let diags: Vec<_> = compiled
        .apply_derived(
            &[doc],
            &cur.input.recorded_at,
            norn_checker::mapping::Derivation::V1,
        )
        .expect_err("v1")
        .iter()
        .map(|r| norn_ir::runtime::encode(&r.diagnostic().to_json()).expect("e"))
        .collect();
    let enc = serde_json::to_value(
        norn_ir::runtime::encode(&MappingBundle {
            records: vec![],
            diagnostics: diags,
            derivation: 1,
            ..cur
        })
        .expect("e"),
    )
    .expect("j");
    assert!(enc.get("derivation").is_none());
    rewrite_inbox(&path, &id, enc);
    assert_eq!(bundles(&cell, alias).len(), 1);
    assert_eq!(
        retain_in(&mut cell, "erpnext", &holding, "snapshot", "snapshot"),
        id
    );
    assert_eq!(
        cell.process_mapping_outcome(&id).expect("o").codes(),
        vec!["mapping.runtime.invalid_record".to_owned()]
    );
    assert!(
        cell.store()
            .read()
            .pending_observation(&id)
            .expect("r")
            .is_some()
    );
    assert_eq!(
        cell.reprocess_quarantined_bundle(&id).expect("rep"),
        MappingOutcome::Landed
    );
    assert!(
        cell.store()
            .read()
            .pending_observation(&id)
            .expect("r")
            .is_none()
    );
    let both = bundles(&cell, alias);
    assert!(both.len() == 2 && both[1].reprocesses.as_deref() == Some(id.as_str()));
    assert_eq!(
        cell.reprocess_quarantined_bundle(&id).expect("again"),
        MappingOutcome::AlreadyLanded
    );
    retain_in(&mut cell, "erpnext", &holding, "snapshot", "snapshot");
    assert_eq!(
        cell.process_mapping_outcome(&id).expect("rep"),
        MappingOutcome::AlreadyLanded
    );
}

#[test]
fn unversioned_decimal_text_rechecks_and_lands() {
    let dir = tempfile::tempdir().expect("directory");
    let rows = snapshot_rows();
    let alias = "SYN-ERPNEXT-main";
    let main_path = dir.path().join("main.sqlite");
    let mut holding = dataset_row(&rows, "Warehouse Lot Balance").clone();
    holding["record"]["quantity"] = json!("200.50");
    let mut cell = setup_with(&main_path, |a| {
        *a = serde_json::from_str(include_str!(
            "fixtures/mapping-bundle-main-definitions.json"
        ))
        .expect("defs");
    });
    for r in rows
        .iter()
        .filter(|r| r["dataset"] != "Warehouse Lot Balance")
    {
        capture(&mut cell, "erpnext", r, "snapshot");
    }
    holding["record"]["name"] = json!(alias);
    let id = retain_in(&mut cell, "erpnext", &holding, "snapshot", "snapshot");
    let main_bundle: Value = serde_json::from_str(include_str!(
        "fixtures/mapping-bundle-main-decimal-text.json"
    ))
    .expect("mb");
    assert!(main_bundle.get("derivation").is_none());
    rewrite_inbox(&main_path, &id, main_bundle);
    let bs = bundles(&cell, alias);
    assert!(
        bs.len() == 1
            && bs[0].derivation == 1
            && bs[0].diagnostics.is_empty()
            && !bs[0].records.is_empty()
    );
    assert_eq!(
        cell.process_mapping_outcome(&id).expect("o"),
        MappingOutcome::Landed
    );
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
