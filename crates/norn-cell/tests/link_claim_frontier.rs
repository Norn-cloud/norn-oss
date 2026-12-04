//! Durable indexed link-claim frontier, source `kind == "delete"` bundles,
//! and governed `mapping.dispute.resolve`.
#![cfg(feature = "native")]

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use norn_cell::DisputeDecision::{AcceptFirst, AcceptSecondAsCorrection, Reject};
use norn_cell::engine::NativeEngine;
use norn_cell::engine_release::{EngineStamp, STAMP_FORMAT, STAMP_KEY, STORAGE_VERSION};
use norn_cell::mapping_bundle::MappingInput;
use norn_cell::test_door::TestCommit as _;
use norn_cell::{
    CellError, CellStore, DisputeDecision, DisputeResolutionInput, DisputeResolutionOutcome,
    MAIN_WORLD, MappingOutcome, SqliteCell, StoreOptions,
};
use norn_ir::{ArtifactEnvelope, RuntimeObject, RuntimeValue};
use norn_kernel::{FactKey, LinkKey, ObservationEvent, ObservationId, Observed};
use rusqlite::{Connection, params};
use serde_json::{Value, json};

#[path = "support/mapped_cell.rs"]
mod mapped_cell;
use mapped_cell::root;

type Cell = SqliteCell<ObservationEvent, RuntimeObject, RuntimeObject>;

const PARTY: &str = "canon.Party";
const ORDER_LINE: &str = "canon.OrderLine";
const TOMBSTONE_TY: &str = norn_kernel::snapshot_observe::OBSERVED_TOMBSTONE_TYPE;

fn pkey(id: &str) -> String {
    format!("demo/party/{id}")
}

fn prow(name: &str, id: &str, label: &str, refers: Option<&str>) -> Value {
    json!({
        "dataset": "Party",
        "record": {
            "name": name, "custom_norn_ref": pkey(id), "label": label,
            "role": "customer", "refers_ref": refers.map(pkey),
        }
    })
}

fn ppatch(name: &str, id: &str, label: &str) -> Value {
    json!({
        "dataset": "Party",
        "record": { "name": name, "custom_norn_ref": pkey(id), "label": label, "role": "customer" }
    })
}

fn sq(path: &Path) -> Connection {
    Connection::open(path).expect("sqlite")
}

fn fixture(system: &str) -> Value {
    let p = root().join(format!("registry/packs/{system}/synthetic.json"));
    serde_json::from_str(&fs::read_to_string(p).expect("fixture")).expect("json")
}

fn edit_art(arts: &mut [ArtifactEnvelope], id: &str, edit: impl FnOnce(&mut Value)) {
    let art = arts.iter_mut().find(|a| a.artifact_id == id).expect("art");
    let mut wire = serde_json::to_value(&*art).expect("wire");
    edit(&mut wire);
    *art = serde_json::from_value(wire).expect("edited");
}

fn referring(arts: &mut [ArtifactEnvelope]) {
    edit_art(arts, "canon.Party.entity", |a| {
        a["payload"]["objectType"]["links"] = json!([{
            "id": "refers", "target": PARTY, "cardinality": { "from": "many", "to": "many" }
        }]);
    });
    edit_art(arts, "erpnext.three.source", |a| {
        a["payload"]["fields"]
            .as_array_mut()
            .expect("f")
            .push(json!({
                "dataset": "Party", "name": "refers_ref", "nativeType": "SyntheticText",
                "ordinal": 4, "required": false,
                "typeCandidate": { "origin": "declared", "type": "string" }
            }));
    });
    let src = arts
        .iter()
        .find(|a| a.artifact_id == "erpnext.three.source")
        .expect("src");
    let sha = norn_checker::ArtifactRef::of(src).expect("ref").sha256;
    edit_art(arts, "erpnext.three.mapping", |a| {
        a["payload"]["source"]["sha256"] = json!(sha);
        let maps = a["payload"]["maps"].as_array_mut().expect("maps");
        let party = maps.iter_mut().find(|m| m["id"] == "party").expect("party");
        party["links"] =
            json!([{ "key": "input.refers_ref", "link": "refers", "targetMap": "party" }]);
    });
}

fn referring_patch(arts: &mut [ArtifactEnvelope]) {
    referring(arts);
    edit_art(arts, "erpnext.three.mapping", |a| {
        a["payload"]["extensions"] = json!({
            "norn.feed/1": { "feeds": { "Party": { "mode": "patch", "versionKind": "uint64" } } }
        });
    });
}

fn linkless(arts: &mut [ArtifactEnvelope]) {
    edit_art(arts, "erpnext.three.mapping", |a| {
        if let Some(maps) = a["payload"]["maps"].as_array_mut() {
            maps.retain(|m| m["id"] != "party_role");
            for m in maps.iter_mut().filter(|m| m["id"] == "party") {
                m["links"] = json!([]);
            }
        }
    });
}

fn setup_with(path: &Path, edit: impl FnOnce(&mut [ArtifactEnvelope])) -> Cell {
    norn_cell::check_link_plans_against_wide_scope(true);
    let store = mapped_cell::store(path, |arts| edit(arts));
    SqliteCell::new(store, "org_demo/dev", |_| BTreeMap::new()).expect("cell")
}

fn open_cell(path: &Path, model: norn_cell::Model) -> Cell {
    let store = CellStore::open(path, model, StoreOptions::default()).expect("reopen");
    SqliteCell::new(store, "org_demo/dev", |_| BTreeMap::new()).expect("cell")
}

fn new_cell(edit: impl FnOnce(&mut [ArtifactEnvelope])) -> (tempfile::TempDir, PathBuf, Cell) {
    let dir = tempfile::tempdir().expect("dir");
    let path = dir.path().join("cell.sqlite");
    let cell = setup_with(&path, edit);
    (dir, path, cell)
}

fn raw_ev(
    cell: &Cell,
    row: &Value,
    ev: &str,
    ver: &str,
    kind: &str,
    part: &str,
) -> (Observed<RuntimeValue>, MappingInput) {
    let rec = &row["record"];
    let alias = rec
        .get("name")
        .or_else(|| rec.get("id"))
        .expect("alias")
        .as_str()
        .map_or_else(|| rec["id"].to_string(), str::to_owned);
    let payload = RuntimeValue::from_json(rec.clone()).expect("payload");
    let digest = norn_ir::canonical::HashProfile::Norn1
        .hash_json(serde_json::to_string(&payload).expect("json"))
        .expect("digest");
    let deliv = cell.store().export_commit_count().expect("deliv");
    let source = "synthetic-erpnext".to_owned();
    let raw = Observed {
        id: ObservationId(format!("delivery-{kind}-{ev}-{deliv}")),
        provenance: norn_kernel::Provenance {
            source: source.clone(),
            source_id: alias.clone(),
            mapping_version: "synthetic/1".into(),
            observed_at: norn_kernel::LogicalTime::from_millis(
                1_793_702_400_000u64.saturating_add(deliv),
            ),
        },
        input: norn_ir::runtime_object! {
            "contract" => "norn.raw_observation/v1", "source" => source, "source_id" => alias,
            "event_id" => ev, "source_version" => ver, "pipeline_version" => "synthetic/1",
            "kind" => kind, "extracted_at" => 1_793_702_400_000u64,
            "payload" => payload, "payload_digest" => digest,
        },
    };
    let input = MappingInput {
        mapping: "erpnext.three.mapping".into(),
        dataset: row["dataset"].as_str().expect("ds").into(),
        connector_instance: "demo".into(),
        partition: part.into(),
        recorded_at: norn_ir::provenance::UtcTimestamp("2026-11-03T00:00:00Z".into()),
    };
    (raw, input)
}

fn raw_patch(
    c: &Cell,
    row: &Value,
    ev: &str,
    ver: &str,
    kind: &str,
    part: &str,
) -> (Observed<RuntimeValue>, MappingInput) {
    let (mut raw, input) = raw_ev(c, row, ev, ver, kind, part);
    if let Some(obj) = raw.input.as_object_mut() {
        obj.insert("feed_mode".into(), RuntimeValue::from("patch"));
        obj.insert("version_kind".into(), RuntimeValue::from("uint64"));
    }
    (raw, input)
}

fn cap(c: &mut Cell, row: &Value, ev: &str, ver: &str, kind: &str, part: &str) -> String {
    let (raw, input) = raw_ev(c, row, ev, ver, kind, part);
    let (id, _) = c.inject_mapping_bundle(&raw, &input).expect("inject");
    c.process_mapping_bundle(&id).expect("process");
    id
}

fn cap_p(c: &mut Cell, row: &Value, ev: &str, ver: &str, kind: &str) -> String {
    let (raw, input) = raw_patch(c, row, ev, ver, kind, "p1");
    let (id, _) = c.inject_mapping_bundle(&raw, &input).expect("inject");
    c.process_mapping_bundle(&id).expect("process");
    id
}

fn up(c: &mut Cell, id: &str, to: Option<&str>, ev: &str, ver: &str) -> String {
    let name = format!("P-{}", id.to_ascii_uppercase());
    let row = prow(&name, id, &format!("{id}-{ev}"), to);
    cap(c, &row, ev, ver, "upsert", "p1")
}

fn del(c: &mut Cell, id: &str, ev: &str, ver: &str, part: &str) -> String {
    let name = format!("P-{}", id.to_ascii_uppercase());
    let row = prow(&name, id, &format!("{id}-del"), None);
    cap(c, &row, ev, ver, "delete", part)
}

fn inj(c: &mut Cell, row: &Value, ev: &str, ver: &str, kind: &str) -> (String, String) {
    let (raw, input) = raw_ev(c, row, ev, ver, kind, "p1");
    let map = input.mapping.clone();
    let (id, _) = c.inject_mapping_bundle(&raw, &input).expect("inject");
    (id, map)
}

fn bad(c: &mut Cell, id: &str, lbl: &str, to: Option<&str>, ev: &str, ver: &str) -> String {
    let name = format!("P-{}", id.to_ascii_uppercase());
    let row = prow(&name, id, lbl, to);
    let (raw, input) = raw_ev(c, &row, ev, ver, "upsert", "p1");
    let (cid, ins) = c.inject_mapping_bundle(&raw, &input).expect("conflict");
    assert!(ins && cid.starts_with("mapping-conflict:"));
    cid
}

fn seed(c: &mut Cell, ids: &[&str]) {
    for id in ids {
        up(c, id, None, &format!("e{id}"), "1");
    }
}

fn seed_snap(c: &mut Cell) -> Vec<Value> {
    let rows = fixture("erpnext")["snapshot"]
        .as_array()
        .expect("rows")
        .clone();
    for r in &rows {
        cap(c, r, "snapshot", "0", "upsert", "snapshot");
    }
    rows
}

fn res_as(
    c: &mut Cell,
    id: &str,
    d: DisputeDecision,
    actor: &str,
    reason: &str,
) -> DisputeResolutionOutcome {
    c.resolve_mapping_dispute(DisputeResolutionInput {
        dispute_id: id.to_owned(),
        decision: d,
        actor: actor.to_owned(),
        reason: reason.to_owned(),
    })
    .expect("resolve")
}

fn res(c: &mut Cell, id: &str, d: DisputeDecision) -> DisputeResolutionOutcome {
    res_as(c, id, d, "ops:tester", "resolved")
}

fn prov_targets(c: &Cell) -> BTreeSet<String> {
    c.store()
        .read()
        .links(MAIN_WORLD, ORDER_LINE, "provider", "demo/order/1/line/1")
        .expect("links")
        .into_iter()
        .map(|l| l.target)
        .collect()
}

fn assert_refers(c: &Cell, src: &str, want: &[&str]) {
    let got: BTreeSet<String> = c
        .store()
        .read()
        .links(MAIN_WORLD, PARTY, "refers", &pkey(src))
        .expect("refers")
        .into_iter()
        .map(|l| l.target)
        .collect();
    let exp: BTreeSet<String> = want.iter().map(|t| pkey(t)).collect();
    assert_eq!(got, exp);
}

fn has_tombstone(c: &Cell, ty: &str, key: &str) -> bool {
    let ts = norn_kernel::snapshot_observe::tombstone_key(&FactKey::new(ty, key));
    let r = c.store().read();
    r.object(MAIN_WORLD, ts.object_type.as_str(), &ts.key)
        .expect("ts")
        .is_some()
}

fn has_op(c: &Cell, op: &str) -> bool {
    c.store()
        .read()
        .ledger(0)
        .expect("ledger")
        .iter()
        .any(|e| e.event.get("op").and_then(RuntimeValue::as_str) == Some(op))
}

fn party_name(c: &Cell, id: &str) -> Option<String> {
    let r = c.store().read();
    let obj = r.object(MAIN_WORLD, PARTY, &pkey(id)).expect("party")?;
    obj.values
        .get("display_name")
        .and_then(RuntimeValue::as_str)
        .map(str::to_owned)
}

fn qcount(c: &Cell) -> usize {
    c.store()
        .read()
        .authoritative_page(MAIN_WORLD, PARTY, None, 100)
        .expect("page")
        .quarantine_count
}

fn held_for(c: &Cell, id: &str) -> Vec<norn_ir::DataQualityFinding> {
    c.store()
        .read()
        .observation_findings(MAIN_WORLD, PARTY, &pkey(id))
        .expect("findings")
        .into_iter()
        .filter(|f| {
            matches!(
                &f.rule_ref,
                norn_ir::DataQualityRuleRef::Builtin { id, .. } if id == norn_cell::LINK_HELD_RULE
            )
        })
        .collect()
}

fn is_pend(store: &CellStore<NativeEngine>, id: &str) -> bool {
    store
        .read()
        .pending_observation(id)
        .expect("pend")
        .is_some()
}

fn assert_corrupt<T: std::fmt::Debug>(r: Result<T, CellError>) {
    let err = r.expect_err("expected LedgerCorrupt");
    assert!(
        matches!(err, CellError::LedgerCorrupt { .. }),
        "got {err:?}"
    );
}

fn export_all(c: &Cell) -> (Vec<norn_cell::export::ExportRecord>, String) {
    let n = c.store().export_commit_count().expect("head");
    let recs: Vec<_> = (1..=n)
        .map(|s| c.store().export_record(s).expect("r").expect("some"))
        .collect();
    let head = recs.last().expect("last").hash().expect("hash");
    (recs, head)
}

fn rebuild_mem(recs: &[norn_cell::export::ExportRecord], head: &str) -> CellStore<NativeEngine> {
    let mem = NativeEngine::open_in_memory().expect("mem");
    CellStore::rebuild_export_history(mem, recs, head).expect("rebuild")
}

fn assert_equiv(c: &Cell) {
    c.store()
        .read()
        .verify_frontier_equivalence()
        .expect("equiv");
}

fn assert_rebuild(c: &Cell) -> CellStore<NativeEngine> {
    assert_equiv(c);
    let (recs, head) = export_all(c);
    let rebuilt = rebuild_mem(&recs, &head);
    rebuilt
        .read()
        .verify_frontier_equivalence()
        .expect("rebuilt equiv");
    rebuilt
}

fn decode_pend(c: &Cell, obs_id: &str) -> norn_cell::mapping_bundle::MappingBundle {
    let p = c
        .store()
        .read()
        .pending_observation(obs_id)
        .expect("p")
        .expect("some");
    let obs: Observed<RuntimeValue> = norn_ir::runtime::decode(&p.observed).expect("obs");
    norn_ir::runtime::decode(&obs.input).expect("bundle")
}

fn stale_del(c: &Cell, b: &norn_cell::mapping_bundle::MappingBundle) -> Result<bool, CellError> {
    norn_cell::mapping_delete::has_newer_or_incomparable_landed_source_version(&c.store().read(), b)
}

fn rewrite_inbox(path: &Path, obs_id: &str, from: &str, to: &str) {
    let conn = sq(path);
    let sql = "SELECT \"observed\" FROM \"_norn_inbox\" WHERE \"observation_id\" = ?1";
    let text: String = conn
        .query_row(sql, params![obs_id], |r| r.get(0))
        .expect("read");
    let next = text.replace(from, to);
    assert_ne!(next, text);
    let upd = "UPDATE \"_norn_inbox\" SET \"observed\" = ?1 WHERE \"observation_id\" = ?2";
    conn.execute(upd, params![&next, obs_id]).expect("upd");
}

fn next_time(store: &CellStore<NativeEngine>) -> u64 {
    let seq = store.export_commit_count().expect("seq");
    store
        .read()
        .receipt_at(seq)
        .expect("rec")
        .map_or(1, |r| r.body.logical_time.saturating_add(1))
}

fn read_inbox(path: &Path, ids: &[&str]) -> Vec<(i64, String, String)> {
    let conn = sq(path);
    let sql = "SELECT \"position\", \"observation_id\", \"observed\" \
               FROM \"_norn_inbox\" WHERE \"observation_id\" = ?1";
    ids.iter()
        .map(|id| {
            conn.query_row(sql, params![id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
                .expect("row")
        })
        .collect()
}

fn restore_inbox(path: &Path, rows: &[(i64, String, String)]) {
    let conn = sq(path);
    let sql = "INSERT OR IGNORE INTO \"_norn_inbox\" \
               (\"position\", \"observation_id\", \"observed\", \"consumed_commit_seq\") \
               VALUES (?1, ?2, ?3, NULL)";
    for (pos, id, obs) in rows {
        conn.execute(sql, params![pos, id, obs]).expect("restore");
    }
}

fn replay_pre_v13(
    src: &Path,
    up_path: &Path,
    model: &norn_cell::Model,
    strip: &[&str],
    restore: &[&str],
    consume_id: &str,
) -> u64 {
    {
        let conn = sq(src);
        let sql = "DELETE FROM \"_norn_source_evidence\" WHERE \"observation_id\" = ?1";
        for id in strip {
            conn.execute(sql, params![id]).expect("strip");
        }
    }
    let rows = read_inbox(src, restore);
    let mut store = CellStore::open(src, model.clone(), StoreOptions::default()).expect("open");
    let t = next_time(&store);
    store
        .commit(&norn_cell::CommitBatch {
            world: MAIN_WORLD.into(),
            scope: "org_demo/dev".into(),
            logical_time: t,
            consumes: Some(norn_cell::Consumption::Observation {
                observation_id: consume_id.to_owned(),
            }),
            ..norn_cell::CommitBatch::default()
        })
        .expect("consume");
    let cell = SqliteCell::new(store, "org_demo/dev", |_| BTreeMap::new()).expect("cell");
    let (mut recs, _) = export_all(&cell);
    drop(cell);
    let last = recs.last_mut().expect("last");
    let seq = last.receipt.body.commit_seq;
    last.storage_version = Some(12);
    last.pending_observations.clear();
    let head = last.hash().expect("head");
    let eng = NativeEngine::open(up_path, StoreOptions::default()).expect("up");
    drop(CellStore::rebuild_export_history(eng, &recs, &head).expect("replay"));
    restore_inbox(up_path, &rows);
    seq
}

fn rebuild_pre_v13_consumes(
    mut cell: Cell,
    path: &Path,
    out_path: &Path,
    consume_ids: &[&str],
    restore_ids: &[&str],
) -> Cell {
    let model = cell.store().model().clone();
    let rows = read_inbox(path, restore_ids);
    let mut t = next_time(cell.store());
    let mut pre_seqs = BTreeSet::new();
    for id in consume_ids {
        let out = cell
            .store_mut()
            .commit(&norn_cell::CommitBatch {
                world: MAIN_WORLD.into(),
                scope: "org_demo/dev".into(),
                logical_time: t,
                consumes: Some(norn_cell::Consumption::Observation {
                    observation_id: (*id).to_owned(),
                }),
                ..norn_cell::CommitBatch::default()
            })
            .expect("consume");
        pre_seqs.insert(out.receipt().body.commit_seq);
        t = t.saturating_add(1);
    }
    let (mut recs, _) = export_all(&cell);
    drop(cell);
    let mut prev = String::new();
    for rec in &mut recs {
        if !prev.is_empty() {
            rec.previous.clone_from(&prev);
        }
        if pre_seqs.contains(&rec.receipt.body.commit_seq) {
            rec.storage_version = Some(12);
        }
        prev = rec.hash().expect("hash");
    }
    let eng = NativeEngine::open(out_path, StoreOptions::default()).expect("eng");
    drop(CellStore::rebuild_export_history(eng, &recs, &prev).expect("rebuild"));
    restore_inbox(out_path, &rows);
    open_cell(out_path, model)
}

fn pend_count(recs: &[norn_cell::export::ExportRecord], seq: u64, obs_id: &str) -> usize {
    recs.iter()
        .find(|r| r.receipt.body.commit_seq == seq)
        .expect("rec")
        .pending_observations
        .iter()
        .filter(|p| p.observation_id == obs_id)
        .count()
}

fn rewrite_claim_nfd(cell: &Cell, conn: &Connection, obs_id: &str) -> (String, String, String) {
    let q = "SELECT \"claim_id\" FROM \"_norn_link_claim_frontier\" WHERE \"observation_id\" = ?1";
    let cid: String = conn
        .query_row(q, params![obs_id], |r| r.get(0))
        .expect("cid");
    let tbl = cell
        .store()
        .model()
        .tables(norn_ir::mapping::OBSERVED_LINK_CLAIM_TYPE)
        .expect("t")[0];
    let live = tbl.table.clone();
    let id_col =
        norn_projections::sqlite_ddl::quote_identifier(norn_projections::sqlite_ddl::ID_COLUMN);
    let ev_name = tbl
        .columns
        .iter()
        .find(|c| c.property.as_str() == "evidence")
        .and_then(|c| c.column.as_deref())
        .expect("ev");
    let ev_col = norn_projections::sqlite_ddl::quote_identifier(ev_name);
    let nfc: String = conn
        .query_row(
            &format!("SELECT {ev_col} FROM \"{live}\" WHERE {id_col} = ?1"),
            params![&cid],
            |r| r.get(0),
        )
        .expect("ev");
    let nfd = nfc.replace("P-Caf\u{00e9}", "P-Cafe\u{0301}");
    assert!(nfd.contains("P-Cafe\u{0301}") && !nfd.contains("P-Caf\u{00e9}"));
    let u = format!("UPDATE \"{live}\" SET {ev_col} = ?1 WHERE {id_col} = ?2");
    assert_eq!(conn.execute(&u, params![&nfd, &cid]).expect("nfd"), 1);
    (cid, live, id_col)
}

fn install_defs(
    path: &Path,
    model: &norn_cell::Model,
    arts: &[ArtifactEnvelope],
    tag: &str,
) -> CellStore<NativeEngine> {
    let mut store = CellStore::open(path, model.clone(), StoreOptions::default()).expect("open");
    store.bind("scope", "org_demo/dev").expect("scope");
    let canonical =
        String::from_utf8(norn_ir::canonical::canonical_json_of(arts).expect("c")).expect("u");
    let sha = norn_ir::canonical::domain_hash_hex(b"norn.test.receipt\0", &tag).expect("h");
    let input = norn_cell::InstalledDefinitionInput {
        canonical_set: canonical,
        registry: vec![],
        receipt_sha256: sha,
        admission_receipt: None,
        readmission: None,
        diff: json!({}),
        installed_at: 1_793_702_400_000,
        layout: None,
    };
    store
        .install_definitions(model.clone(), input, None, "org_demo/dev")
        .expect("install");
    store
}

/// #1028: >1,000 monotonic link updates on one `(source, role)` keep O(1) frontier.
#[test]
fn link_claim_frontier_scales_past_1000_monotonic_updates_on_one_source() {
    let dir = tempfile::tempdir().expect("dir");
    let path = dir.path().join("cell.sqlite");
    let fixture = mapped_cell::Fixture::new(|_| {});
    let store = fixture.open_with(&path, super::common::open_unsynced_store);
    let mut c = SqliteCell::new(store, "org_demo/dev", |_| BTreeMap::new()).expect("cell");
    norn_cell::check_link_plans_against_wide_scope(false);
    let mut row = seed_snap(&mut c)[6].clone();
    // The first even count past 1,000 also keeps the final target fixed.
    for step in 1..=1_002_u32 {
        let tgt = if step % 2 == 1 {
            "demo/party/custodian"
        } else {
            "demo/party/customer"
        };
        row["record"]["provider_ref"] = json!(tgt);
        let ver = format!("{step:06}");
        cap(&mut c, &row, &ver, &ver, "upsert", "snapshot");
    }
    assert_eq!(
        prov_targets(&c),
        BTreeSet::from(["demo/party/customer".to_owned()])
    );
    assert_equiv(&c);
    let conn = sq(&path);
    let w =
        "WHERE \"source_key\" = 'demo/order/1/line/1' AND \"role\" = 'provider' AND \"active\" = 1";
    let cnt: i64 = conn
        .query_row(
            &format!("SELECT COUNT(*) FROM \"_norn_link_claim_frontier\" {w}"),
            [],
            |r| r.get(0),
        )
        .expect("c");
    assert_eq!(cnt, 1);
    let json_s: String = conn
        .query_row(
            &format!("SELECT \"claim_json\" FROM \"_norn_link_claim_frontier\" {w}"),
            [],
            |r| r.get(0),
        )
        .expect("j");
    let latest: norn_ir::mapping::ObservedLinkClaim = serde_json::from_str(&json_s).expect("dec");
    assert_eq!(latest.supersedes.len(), 1);
}

/// #1028: v12 -> v13 upgrade backfills frontier idempotently; export rebuild matches.
#[test]
fn link_claim_frontier_upgrades_from_v12_and_rebuilds_from_export() {
    let (_dir, path, mut c) = new_cell(|_| {});
    let rows = seed_snap(&mut c);
    let mut upd = rows[6].clone();
    upd["record"]["provider_ref"] = json!("demo/party/custodian");
    cap(&mut c, &upd, "0001", "0001", "upsert", "snapshot");
    let claims_before = c.store().read().observed_link_claims().expect("claims");
    let (recs, head) = export_all(&c);
    let model = c.store().model().clone();
    drop(c);

    let conn = sq(&path);
    conn.execute_batch(
        "DROP TABLE \"_norn_link_claim_frontier\"; DROP TABLE \"_norn_dispute_resolution\";",
    )
    .expect("drop");
    let v12 = serde_json::to_string(&EngineStamp {
        format: STAMP_FORMAT.to_owned(),
        storage: 12,
        writer: "v12-sim".to_owned(),
    })
    .expect("s");
    conn.execute(
        "UPDATE \"_norn_meta\" SET \"value\" = ?1 WHERE \"key\" = ?2",
        params![v12, STAMP_KEY],
    )
    .expect("v12");
    drop(conn);

    assert_eq!(STORAGE_VERSION, 13);
    let mut up_c = open_cell(&path, model);
    assert_equiv(&up_c);
    assert_eq!(
        up_c.store().read().observed_link_claims().expect("c"),
        claims_before
    );
    assert_eq!(
        prov_targets(&up_c),
        BTreeSet::from(["demo/party/custodian".to_owned()])
    );
    let mut next = rows[6].clone();
    next["record"]["provider_ref"] = json!("demo/party/customer");
    cap(&mut up_c, &next, "0002", "0002", "upsert", "snapshot");
    assert_eq!(
        prov_targets(&up_c),
        BTreeSet::from(["demo/party/customer".to_owned()])
    );
    assert_equiv(&up_c);

    let rebuilt = rebuild_mem(&recs, &head);
    rebuilt
        .read()
        .verify_frontier_equivalence()
        .expect("rebuilt");
    assert_eq!(
        rebuilt.read().observed_link_claims().expect("c"),
        claims_before
    );
}

/// #1028 / #1931: `kind == "delete"` tombstones, withdraws only its own claims,
/// recreation lifts tombstone, `to: one` converges, and late upsert stays blocked.
#[test]
fn source_delete_tombstones_recreation_and_late_upsert_blocking() {
    let (_d1, _, mut c) = new_cell(referring);
    seed(&mut c, &["target"]);
    let src = prow("P-SRC", "src", "Source", Some("target"));
    cap(&mut c, &src, "e1", "1", "upsert", "p1");
    cap(&mut c, &src, "e1", "1", "upsert", "p2");
    assert_refers(&c, "src", &["target"]);
    cap(&mut c, &src, "e2", "2", "delete", "p1");
    assert_refers(&c, "src", &["target"]);
    assert!(has_tombstone(&c, PARTY, &pkey("src")) && has_op(&c, "observed_deleted"));
    cap(&mut c, &src, "e2", "2", "delete", "p2");
    assert_refers(&c, "src", &[]);
    assert_equiv(&c);

    let (_d2, _, mut c2) = new_cell(|_| {});
    let mut line = seed_snap(&mut c2)[6].clone();
    line["record"]["provider_ref"] = json!("demo/party/custodian");
    cap(&mut c2, &line, "e1", "1", "upsert", "snapshot");
    cap(&mut c2, &line, "e1", "1", "upsert", "p2");
    let cust = BTreeSet::from(["demo/party/custodian".to_owned()]);
    assert_eq!(prov_targets(&c2), cust);
    cap(&mut c2, &line, "e2", "2", "delete", "snapshot");
    assert_eq!(prov_targets(&c2), cust);
    assert!(has_tombstone(&c2, ORDER_LINE, "demo/order/1/line/1"));
    cap(&mut c2, &line, "e3", "3", "upsert", "snapshot");
    assert!(!has_tombstone(&c2, ORDER_LINE, "demo/order/1/line/1"));
    assert!(has_op(&c2, "observed_recreated"));

    let (_d3, _, mut c3) = new_cell(referring);
    up(&mut c3, "a", None, "e1", "1");
    del(&mut c3, "a", "e3", "3", "p1");
    assert!(has_tombstone(&c3, PARTY, &pkey("a")));
    up(&mut c3, "a", None, "e2", "2");
    assert!(has_tombstone(&c3, PARTY, &pkey("a")) && !has_op(&c3, "observed_recreated"));
}

/// #1549: `accept-first` releases held edges, unquarantines, resists redelivery & double-resolve.
#[test]
fn dispute_resolve_accept_first_releases_held_edge_and_replays() {
    let (_dir, _, mut c) = new_cell(referring);
    up(&mut c, "a", Some("b"), "e1", "1");
    let src_c = prow("P-A", "a", "A CONFLICT", Some("c"));
    let (raw_c, in_c) = raw_ev(&c, &src_c, "e1", "1", "upsert", "p1");
    let (cid, ins) = c.inject_mapping_bundle(&raw_c, &in_c).expect("c");
    assert!(ins && cid.starts_with("mapping-conflict:"));
    seed(&mut c, &["b", "c"]);
    assert_refers(&c, "a", &[]);
    assert_eq!((held_for(&c, "a").len(), qcount(&c)), (1, 1));

    let blank = DisputeResolutionInput {
        dispute_id: cid.clone(),
        decision: AcceptFirst,
        actor: "   ".into(),
        reason: "valid".into(),
    };
    assert!(c.resolve_mapping_dispute(blank).is_err());

    let out = res_as(&mut c, &cid, AcceptFirst, "ops:alice", "audit");
    assert_eq!(out.decision, AcceptFirst);
    assert_refers(&c, "a", &["b"]);
    assert!(held_for(&c, "a").is_empty() && qcount(&c) == 0);

    let r = c.store().read();
    let ret = r.retained_source_conflicts().expect("ret");
    assert_eq!((ret.len(), ret[0].2), (1, Some(out.commit_seq)));
    let rec = r.dispute_resolution(&cid).expect("r").expect("some");
    assert_eq!(
        (rec.actor.as_str(), rec.decision.as_str()),
        ("ops:alice", "accept-first")
    );
    assert_eq!(rec.receipt_hash, out.receipt_hash);

    let repeat = DisputeResolutionInput {
        dispute_id: cid.clone(),
        decision: AcceptFirst,
        actor: "ops:alice".into(),
        reason: "repeat".into(),
    };
    assert!(matches!(
        c.resolve_mapping_dispute(repeat),
        Err(CellError::NotPending(_))
    ));
    let (rid, rins) = c.inject_mapping_bundle(&raw_c, &in_c).expect("redeliv");
    assert_eq!((rid, rins, qcount(&c)), (cid.clone(), false, 0));
    assert_ne!(bad(&mut c, "a", "A CONFLICT 2", Some("c"), "e1", "1"), cid);
    assert_eq!(qcount(&c), 1);

    let rebuilt = assert_rebuild(&c);
    assert_eq!(
        rebuilt.read().dispute_resolutions().expect("res"),
        vec![rec]
    );
}

#[test]
fn dispute_resolve_accept_second_reject_and_identity_dispute() {
    let (_d1, _, mut c) = new_cell(referring);
    seed(&mut c, &["b", "c"]);
    up(&mut c, "a", Some("b"), "e1", "1");
    assert_refers(&c, "a", &["b"]);
    let ca = bad(&mut c, "a", "Label Corrected", Some("c"), "e1", "1");
    res(&mut c, &ca, AcceptSecondAsCorrection);
    assert_refers(&c, "a", &["c"]);
    assert_eq!(party_name(&c, "a").as_deref(), Some("Label Corrected"));

    let d_b = prow("P-D", "d", "D", Some("b"));
    cap(&mut c, &d_b, "ed1", "1", "upsert", "p1");
    cap(&mut c, &d_b, "ed1", "1", "upsert", "p2");
    cap(
        &mut c,
        &prow("P-D-EXTRA", "d", "D", Some("c")),
        "ed_only",
        "1",
        "upsert",
        "p1",
    );
    assert_refers(&c, "d", &["b", "c"]);
    let d_bad = prow("P-D-EXTRA", "d", "D BAD", Some("b"));
    let (cd, _) = inj(&mut c, &d_bad, "ed_only", "1", "upsert");
    assert!(cd.starts_with("mapping-conflict:"));
    res(&mut c, &cd, Reject);
    assert_refers(&c, "d", &["b"]);
    assert_eq!(qcount(&c), 0);
    assert_equiv(&c);
    let lk = LinkKey::new(
        FactKey::new(PARTY, pkey("a")),
        "refers",
        FactKey::new(PARTY, pkey("c")),
    );
    let prov = c
        .store()
        .read()
        .observed_link_provenance(&lk)
        .expect("prov");
    assert_eq!(prov.len(), 1);
    assert!(prov[0].observation_id.starts_with("mapping-conflict:"));

    let (_d2, _, mut ic) = new_cell(referring);
    seed(&mut ic, &["b"]);
    let nfc = prow("P-CAF\u{00C9}", "cafe", "Cafe", Some("b"));
    let nfd = prow("P-CAFE\u{0301}", "cafe", "Cafe NFD", Some("b"));
    cap(&mut ic, &nfc, "ec1", "1", "upsert", "p1");
    let (id_d, _) = inj(&mut ic, &nfd, "ec1", "1", "upsert");
    assert!(id_d.starts_with("mapping-identity:") && qcount(&ic) == 1);
    let out = res(&mut ic, &id_d, AcceptFirst);
    assert_eq!((out.decision, qcount(&ic)), (AcceptFirst, 0));
    assert_refers(&ic, "cafe", &["b"]);
    assert!(
        ic.store()
            .read()
            .dispute_resolution(&id_d)
            .expect("r")
            .is_some()
    );
}

/// #1549 + MAP-DERIVATION-1: legacy derivation-2 quarantined delete rechecks & promotes to v3.
#[test]
fn legacy_derivation_2_delete_bundle_rechecks_and_reprocesses_to_derivation_3() {
    let (_dir, path, mut c) = new_cell(referring);
    seed(&mut c, &["b"]);
    let a = prow("P-A", "a", "A", Some("b"));
    cap(&mut c, &a, "ea", "1", "upsert", "p1");
    let (del_id, _) = inj(&mut c, &a, "ea-del", "2", "delete");
    {
        let conn = sq(&path);
        let q = "SELECT observed FROM _norn_inbox WHERE observation_id = ?1";
        let text: String = conn.query_row(q, [&del_id], |r| r.get(0)).expect("read");
        let mut obs: Value = serde_json::from_str(&text).expect("json");
        obs["input"]["derivation"] = json!(2);
        obs["input"].as_object_mut().expect("obj").remove("deletes");
        obs["input"]["diagnostics"] = json!([{
            "code": norn_checker::mapping::codes::EVALUATION_FAILED,
            "message": "CP2 mapping bundle does not apply source deletes"
        }]);
        let enc = serde_json::to_string(&obs).expect("enc");
        conn.execute(
            "UPDATE _norn_inbox SET observed = ?1 WHERE observation_id = ?2",
            params![enc, &del_id],
        )
        .expect("u");
    }
    assert!(matches!(
        c.process_mapping_outcome(&del_id).expect("o"),
        MappingOutcome::Quarantined(_)
    ));
    assert_eq!(
        c.reprocess_quarantined_bundle(&del_id).expect("rep"),
        MappingOutcome::Landed
    );
    assert_refers(&c, "a", &[]);
    assert_equiv(&c);
}

/// #1028 / OBS-PAGE-EQUIV: paged deletes equal one-by-one; target arrival + delete splits runs;
/// wiped frontier heals on reopen.
#[test]
fn source_delete_obs_page_equiv_and_frontier_heal_on_open() {
    let dir = tempfile::tempdir().expect("dir");
    let mut s = setup_with(&dir.path().join("single.sqlite"), referring);
    let mut p = setup_with(&dir.path().join("paged.sqlite"), referring);
    let (tgt, s1, s2) = (
        prow("P-T", "t", "T", None),
        prow("P-1", "1", "1", Some("t")),
        prow("P-2", "2", "2", Some("t")),
    );
    for cell in [&mut s, &mut p] {
        for (r, ev, v) in [(&tgt, "e0", "0"), (&s1, "e1", "1"), (&s2, "e1", "1")] {
            cap(cell, r, ev, v, "upsert", "p1");
        }
    }
    cap(&mut s, &s1, "e2", "2", "delete", "p1");
    cap(&mut s, &s2, "e2", "2", "delete", "p1");
    let (r1, input) = raw_ev(&p, &s1, "e2", "2", "delete", "p1");
    let (r2, _) = raw_ev(&p, &s2, "e2", "2", "delete", "p1");
    let pg = p.inject_mapping_page(&[r1, r2], &input).expect("page");
    assert_eq!(pg.pages.len(), 2);
    let outs: Vec<_> = pg
        .pages
        .iter()
        .flat_map(|(id, _)| p.process_mapping_page(id).expect("p").expect("s"))
        .collect();
    assert!(outs.len() == 2 && outs.iter().all(|(_, o)| *o == MappingOutcome::Landed));
    for k in ["1", "2"] {
        assert_refers(&s, k, &[]);
        assert_refers(&p, k, &[]);
    }
    assert_eq!(
        s.store().read().observed_link_claims().expect("s"),
        p.store().read().observed_link_claims().expect("p")
    );
    assert_equiv(&p);

    let (p_s, p_p) = (
        dir.path().join("s_td.sqlite"),
        dir.path().join("p_td.sqlite"),
    );
    let (mut std_c, mut ptd_c) = (setup_with(&p_s, referring), setup_with(&p_p, referring));
    let src = prow("P-S", "s", "S", Some("t"));
    cap(&mut std_c, &src, "e1", "1", "upsert", "p1");
    cap(&mut ptd_c, &src, "e1", "1", "upsert", "p1");
    cap(&mut std_c, &tgt, "et", "1", "upsert", "p1");
    cap(&mut std_c, &src, "e2", "2", "delete", "p1");
    let (rt, in_td) = raw_ev(&ptd_c, &tgt, "et", "1", "upsert", "p1");
    let (rd, _) = raw_ev(&ptd_c, &src, "e2", "2", "delete", "p1");
    let pg2 = ptd_c.inject_mapping_page(&[rt, rd], &in_td).expect("page");
    assert_eq!(pg2.pages.len(), 2);
    for (id, _) in &pg2.pages {
        ptd_c.process_mapping_page(id).expect("proc");
    }
    let lv = |c: &Cell| {
        c.store()
            .read()
            .link_version(MAIN_WORLD, PARTY, "refers", &pkey("s"), PARTY, &pkey("t"))
            .expect("v")
    };
    assert_eq!((lv(&std_c), lv(&ptd_c)), (2, 2));
    let model = ptd_c.store().model().clone();
    drop(ptd_c);
    sq(&p_p)
        .execute("DELETE FROM \"_norn_link_claim_frontier\"", [])
        .expect("wipe");
    let healed = CellStore::open(&p_p, model, StoreOptions::default()).expect("heal");
    healed.read().verify_frontier_equivalence().expect("healed");
    assert_eq!(
        healed.read().observed_link_claims().expect("h").len(),
        std_c
            .store()
            .read()
            .observed_link_claims()
            .expect("s")
            .len()
    );
}

/// #1549: Pending first capture handling for correction (consumed) & accept-first (retained).
#[test]
fn dispute_resolve_pending_first_capture_correction_and_accept_first_replay() {
    let (_d1, _, mut c1) = new_cell(referring);
    seed(&mut c1, &["b", "c"]);
    let a1 = prow("P-A", "a", "First Pending", Some("b"));
    let (first1, _) = inj(&mut c1, &a1, "e1", "1", "upsert");
    let cid1 = bad(&mut c1, "a", "Second Auth", Some("c"), "e1", "1");
    res(&mut c1, &cid1, AcceptSecondAsCorrection);
    assert!(!c1.process_mapping_bundle(&first1).expect("no-op"));
    assert_refers(&c1, "a", &["c"]);
    assert_eq!(party_name(&c1, "a").as_deref(), Some("Second Auth"));
    assert!(!is_pend(&assert_rebuild(&c1), &first1));

    let (_d2, _, mut c2) = new_cell(referring);
    seed(&mut c2, &["b"]);
    let (first2, _) = inj(&mut c2, &a1, "e1", "1", "upsert");
    let cid2 = bad(&mut c2, "a", "Second Conflict", None, "e1", "1");
    res(&mut c2, &cid2, AcceptFirst);
    assert!(is_pend(&assert_rebuild(&c2), &first2));
}

/// #1028 / #1549: In-place tamper heals on reopen; `commit_observed` cannot forge;
/// sibling dispute keeps correction frozen; NFD audit normalizes to NFC; neg seq heals.
#[test]
fn frontier_audit_tamper_heals_and_sibling_conflict_freezes_claim_with_nfc() {
    let (_d1, p1, mut c1) = new_cell(referring);
    seed(&mut c1, &["b"]);
    up(&mut c1, "a", Some("b"), "e1", "1");
    let cid = bad(&mut c1, "a", "A2", Some("b"), "e1", "1");
    let mut forged =
        norn_kernel::CellCommit::<ObservationEvent, RuntimeObject, RuntimeObject>::empty()
            .consuming(norn_kernel::Consumed::Observation {
                id: ObservationId(cid.clone()),
            });
    forged.events.push(ObservationEvent::DisputeResolved {
        dispute_id: cid.clone(),
        decision: "accept-first".into(),
        actor: "forger".into(),
        reason: "forged".into(),
    });
    assert!(
        norn_kernel::CellHost::commit_observed(
            &mut c1,
            forged,
            norn_kernel::ObservationAuthorization::empty()
        )
        .is_err()
    );
    res_as(&mut c1, &cid, AcceptFirst, "ops:grace", "verified");
    let m1 = c1.store().model().clone();
    drop(c1);
    sq(&p1)
        .execute_batch(
            "UPDATE \"_norn_link_claim_frontier\" SET \"active\" = 'not-an-integer'; \
         UPDATE \"_norn_dispute_resolution\" SET \"actor\" = 'tampered';",
        )
        .expect("tamper");
    let re1 = CellStore::open(&p1, m1, StoreOptions::default()).expect("heal");
    re1.read().verify_frontier_equivalence().expect("healed");
    assert_eq!(
        re1.read()
            .dispute_resolution(&cid)
            .expect("r")
            .expect("s")
            .actor,
        "ops:grace"
    );

    let (_d2, p2, mut c2) = new_cell(referring);
    seed(&mut c2, &["b", "c", "d"]);
    up(&mut c2, "a", Some("b"), "e1", "1");
    let d1 = bad(&mut c2, "a", "A2", Some("c"), "e1", "1");
    let d2 = bad(&mut c2, "a", "A3", Some("d"), "e1", "1");
    assert_ne!(d1, d2);
    res_as(
        &mut c2,
        &d1,
        AcceptSecondAsCorrection,
        "ops:e\u{0301}rin",
        "cafe\u{0301} correction",
    );
    assert_refers(&c2, "a", &[]);
    assert_equiv(&c2);
    let a = c2
        .store()
        .read()
        .dispute_resolution(&d1)
        .expect("r")
        .expect("s");
    assert_eq!(
        (a.actor.as_str(), a.reason.as_str()),
        ("ops:\u{00e9}rin", "caf\u{00e9} correction")
    );
    let m2 = c2.store().model().clone();
    drop(c2);
    sq(&p2)
        .execute(
            "UPDATE \"_norn_dispute_resolution\" SET \"commit_seq\" = 'not-an-integer'",
            [],
        )
        .expect("seq");
    CellStore::open(&p2, m2, StoreOptions::default())
        .expect("heal")
        .read()
        .verify_frontier_equivalence()
        .expect("ok");
}

/// #1549: Contribution/ordering reject cases (late v2, contested clear, two disputed, 3-way).
#[test]
fn dispute_resolve_contribution_reject_and_contested_survivor_cases() {
    let (_d1, _, mut c) = new_cell(referring);
    seed(&mut c, &["b", "c"]);
    up(&mut c, "a", Some("b"), "e3", "3");
    up(&mut c, "a", Some("c"), "e2", "2");
    let cid = bad(&mut c, "a", "A v2 BAD", Some("c"), "e2", "2");
    res(&mut c, &cid, Reject);
    assert_refers(&c, "a", &["b"]);
    assert_equiv(&c);

    let (_d2, _, mut c) = new_cell(referring);
    seed(&mut c, &["b"]);
    up(&mut c, "a", Some("b"), "e1", "1");
    up(&mut c, "a", None, "e0", "0");
    let cid = bad(&mut c, "a", "A alt", None, "e0", "0");
    res(&mut c, &cid, Reject);
    assert_refers(&c, "a", &["b"]);
    assert_equiv(&c);

    let (_d3, _, mut c) = new_cell(referring);
    up(&mut c, "a", Some("c"), "e2", "2");
    up(&mut c, "a", Some("b"), "e1", "1");
    let d1 = bad(&mut c, "a", "e1 bad", Some("b"), "e1", "1");
    let d2 = bad(&mut c, "a", "e2 bad", Some("c"), "e2", "2");
    seed(&mut c, &["b", "c"]);
    assert_refers(&c, "a", &[]);
    res(&mut c, &d2, Reject);
    assert_refers(&c, "a", &[]);
    res(&mut c, &d1, Reject);
    assert_refers(&c, "a", &[]);
    assert_equiv(&c);

    let (_d4, _, mut c) = new_cell(referring);
    up(&mut c, "a", Some("b"), "e3", "3");
    up(&mut c, "a", Some("c"), "e2", "2");
    up(&mut c, "a", Some("d"), "e1", "1");
    seed(&mut c, &["b", "c", "d"]);
    assert_refers(&c, "a", &[]);
    let d2 = bad(&mut c, "a", "A2 bad", Some("c"), "e2", "2");
    let d1 = bad(&mut c, "a", "A1 bad", Some("d"), "e1", "1");
    res(&mut c, &d1, Reject);
    res(&mut c, &d2, Reject);
    assert_refers(&c, "a", &["b"]);
    assert_equiv(&c);
}

/// #1549 / OBS-LINK-CONTRIBUTION-1: Delete corrections & version-ordering guards.
#[test]
fn dispute_resolve_delete_correction_and_version_ordering_cases() {
    for (version, links) in [("1", &[][..]), ("3", &["b"][..])] {
        let (_dir, _, mut c) = new_cell(referring);
        seed(&mut c, &["b"]);
        up(&mut c, "a", Some("b"), "original", version);
        let v2 = prow("P-A", "a", "A v2", Some("b"));
        inj(&mut c, &v2, "e2", "2", "upsert");
        let (cid, _) = inj(&mut c, &v2, "e2", "2", "delete");
        assert!(cid.starts_with("mapping-conflict:"));
        res(&mut c, &cid, AcceptSecondAsCorrection);
        assert_refers(&c, "a", links);
        assert_eq!(has_op(&c, "observed_delete_superseded"), version == "3");
        if version == "3" {
            assert!(!has_tombstone(&c, PARTY, &pkey("a")));
            let pg = c
                .store()
                .read()
                .authoritative_page(MAIN_WORLD, PARTY, None, 100)
                .expect("pg");
            assert!(pg.records.iter().any(|r| r.id == pkey("a")));
        }
        assert_equiv(&c);
    }

    let (_d3, _, mut c) = new_cell(referring);
    seed(&mut c, &["b", "c", "d"]);
    up(&mut c, "a", Some("c"), "e3", "3");
    up(&mut c, "a", Some("b"), "e1", "1");
    let d3 = bad(&mut c, "a", "A v3 bad", Some("c"), "e3", "3");
    res(&mut c, &d3, Reject);
    assert_refers(&c, "a", &["b"]);
    up(&mut c, "a", Some("d"), "e2", "2");
    assert_refers(&c, "a", &["d"]);
    assert_equiv(&c);

    let (_d4, _, mut c) = new_cell(referring);
    seed(&mut c, &["b", "c"]);
    up(&mut c, "a", Some("b"), "e_shared", "3");
    let cid = bad(&mut c, "a", "A v2", Some("c"), "e_shared", "2");
    res(&mut c, &cid, AcceptSecondAsCorrection);
    assert_refers(&c, "a", &["b"]);
    assert_equiv(&c);
}

/// #1549: Pre-v13 generically-consumed conflicts resolve for all three decisions &
/// unattributed sibling conflicts export pending first capture once.
#[test]
fn legacy_consumed_and_unattributed_conflicts_resolve_and_replay() {
    let dir = tempfile::tempdir().expect("dir");
    let path = dir.path().join("legacy_consumed.sqlite");
    let mut c = setup_with(&path, referring);
    seed(&mut c, &["b", "c"]);
    let a1 = prow("P-A", "a", "First Pending", Some("b"));
    let (fa, map_id) = inj(&mut c, &a1, "ea", "1", "upsert");
    let ca = bad(&mut c, "a", "Corrected", Some("c"), "ea", "1");
    let (fd, _) = inj(&mut c, &prow("P-D", "d", "D1", None), "ed", "1", "upsert");
    let cd = bad(&mut c, "d", "D2", None, "ed", "1");
    up(&mut c, "e", None, "ee", "1");
    let ce = bad(&mut c, "e", "E2", None, "ee", "1");

    let reb = dir.path().join("legacy_rebuilt.sqlite");
    let mut c = rebuild_pre_v13_consumes(c, &path, &reb, &[&ca, &cd, &ce], &[&fa, &fd]);
    assert!(
        !c.store()
            .read()
            .unresolved_quarantined_datasets(&map_id, None)
            .expect("q")
            .is_empty()
    );
    res(&mut c, &ca, AcceptSecondAsCorrection);
    res(&mut c, &cd, Reject);
    res(&mut c, &ce, AcceptFirst);
    for f in [&fa, &fd] {
        assert!(!is_pend(c.store(), f) && !c.process_mapping_bundle(f).expect("no-op"));
    }
    assert!(
        c.store()
            .read()
            .unresolved_quarantined_datasets(&map_id, None)
            .expect("q")
            .is_empty()
    );
    assert_refers(&c, "a", &["c"]);
    assert_equiv(&c);

    let p2 = dir.path().join("two_legacy_af.sqlite");
    let mut c2 = setup_with(&p2, referring);
    seed(&mut c2, &["b"]);
    let (fid, _) = inj(&mut c2, &a1, "e1", "1", "upsert");
    let cf1 = bad(&mut c2, "a", "C1", None, "e1", "1");
    let cf2 = bad(&mut c2, "a", "C2", None, "e1", "1");
    assert_ne!(cf1, cf2);
    let m2 = c2.store().model().clone();
    drop(c2);
    let conn = sq(&p2);
    for id in [&fid, &cf1, &cf2] {
        conn.execute(
            "DELETE FROM \"_norn_source_evidence\" WHERE \"observation_id\" = ?1",
            params![id],
        )
        .expect("d");
    }
    let mut c2 = open_cell(&p2, m2);
    let r1 = res(&mut c2, &cf1, AcceptFirst);
    let r2 = res(&mut c2, &cf2, AcceptFirst);
    let (recs, head) = export_all(&c2);
    assert_eq!(
        (
            pend_count(&recs, r1.commit_seq, &fid),
            pend_count(&recs, r2.commit_seq, &fid)
        ),
        (1, 0)
    );
    assert!(is_pend(&rebuild_mem(&recs, &head), &fid));
}

/// #1549: Neither `SqliteCell::attributed` nor direct `CellStore::commit` may forge resolution.
#[test]
fn attached_and_direct_store_cannot_forge_dispute_resolution() {
    let (_dir, path, mut c) = new_cell(referring);
    seed(&mut c, &["b"]);
    let (fa, map_id) = inj(
        &mut c,
        &prow("P-A", "a", "A1", Some("b")),
        "ea",
        "1",
        "upsert",
    );
    let ca = bad(&mut c, "a", "A2", None, "ea", "1");
    up(&mut c, "d", None, "ed", "1");
    let cd = bad(&mut c, "d", "D2", None, "ed", "1");
    let model = c.store().model().clone();
    drop(c);
    sq(&path)
        .execute(
            "UPDATE \"_norn_inbox\" SET \"consumed_commit_seq\" = 1 WHERE \"observation_id\" = ?1",
            params![&ca],
        )
        .expect("mark");
    let mut c = open_cell(&path, model);

    let forged = norn_ir::runtime_object! {
        "op" => "dispute_resolved", "disputeId" => ca.as_str(),
        "decision" => "reject", "actor" => "attacker", "reason" => "forged",
    };
    assert!(
        c.attributed(vec![forged.clone()], |x| norn_kernel::CellHost::commit(
            x,
            norn_kernel::CellCommit::empty()
        ))
        .is_err()
    );
    assert!(
        c.attributed(vec![forged.clone()], |x| {
            x.resolve_mapping_dispute(DisputeResolutionInput {
                dispute_id: cd.clone(),
                decision: AcceptFirst,
                actor: "ops:ravi".into(),
                reason: "legit d".into(),
            })
        })
        .is_err()
    );
    let t = next_time(c.store());
    let err = c.store_mut().commit(&norn_cell::CommitBatch {
        world: MAIN_WORLD.into(),
        scope: "org_demo/dev".into(),
        logical_time: t,
        events: vec![forged],
        ..norn_cell::CommitBatch::default()
    });
    assert!(matches!(err, Err(CellError::UnsupportedMappingProfile)));
    let r = c.store().read();
    assert!(
        r.dispute_resolution(&ca).expect("a").is_none()
            && r.dispute_resolution(&cd).expect("d").is_none()
    );
    assert!(r.pending_observation(&fa).expect("fa").is_some());
    assert!(
        !r.unresolved_quarantined_datasets(&map_id, None)
            .expect("q")
            .is_empty()
    );
}

/// #1549: Pre-v13 generic conflict consumption accept-first export/replay variants.
#[test]
fn pre_v13_accept_first_export_replay_variants() {
    let dir = tempfile::tempdir().expect("dir");
    let a1 = prow("P-A", "a", "First", Some("b"));

    let (src, up_p) = (
        dir.path().join("v1_s.sqlite"),
        dir.path().join("v1_u.sqlite"),
    );
    let mut cell = setup_with(&src, referring);
    seed(&mut cell, &["b"]);
    let (fid, _) = inj(&mut cell, &a1, "e1", "1", "upsert");
    let (c1, c2, c3) = (
        bad(&mut cell, "a", "C1", None, "e1", "1"),
        bad(&mut cell, "a", "C2", None, "e1", "1"),
        bad(&mut cell, "a", "C3", None, "e1", "1"),
    );
    let model = cell.store().model().clone();
    drop(cell);
    let pre = replay_pre_v13(
        &src,
        &up_p,
        &model,
        &[&fid, &c1, &c2, &c3],
        &[&fid, &c2, &c3],
        &c1,
    );
    let mut uc = open_cell(&up_p, model);
    let (r2, r3, r1) = (
        res(&mut uc, &c2, AcceptFirst),
        res(&mut uc, &c3, AcceptFirst),
        res(&mut uc, &c1, AcceptFirst),
    );
    let (recs, head) = export_all(&uc);
    assert_eq!(
        (
            pend_count(&recs, pre, &fid),
            pend_count(&recs, r2.commit_seq, &fid),
            pend_count(&recs, r3.commit_seq, &fid)
        ),
        (0, 1, 0)
    );
    let reb = rebuild_mem(&recs, &head);
    assert!(is_pend(&reb, &fid));
    assert_eq!(
        reb.read()
            .dispute_resolution(&c1)
            .expect("r")
            .expect("s")
            .commit_seq,
        r1.commit_seq
    );

    for (tag, keep_c1, with_c2) in [("v2", false, false), ("v3", true, true)] {
        let (src_p, up_path) = (
            dir.path().join(format!("{tag}s.sqlite")),
            dir.path().join(format!("{tag}u.sqlite")),
        );
        let mut cell = setup_with(&src_p, referring);
        seed(&mut cell, &["b"]);
        let (first_id, _) = inj(&mut cell, &a1, "e1", "1", "upsert");
        let x1 = bad(&mut cell, "a", "C1", None, "e1", "1");
        let x2 = with_c2.then(|| bad(&mut cell, "a", "C2", None, "e1", "1"));
        let model = cell.store().model().clone();
        drop(cell);
        let mut strip = vec![first_id.as_str()];
        if !keep_c1 {
            strip.push(x1.as_str());
        }
        let mut rest = vec![first_id.as_str()];
        if let Some(ref id2) = x2 {
            strip.push(id2.as_str());
            rest.push(id2.as_str());
        }
        replay_pre_v13(&src_p, &up_path, &model, &strip, &rest, &x1);
        let mut uc = open_cell(&up_path, model);
        let out = res(&mut uc, x2.as_deref().unwrap_or(&x1), AcceptFirst);
        let (recs, head) = export_all(&uc);
        assert_eq!(pend_count(&recs, out.commit_seq, &first_id), 1);
        assert!(is_pend(&rebuild_mem(&recs, &head), &first_id));
    }
}

/// #1549: Pre-v13 legacy retirement via `reject` / `accept-second-as-correction` &
/// prior pending conflict with same-window named attribution.
#[test]
fn pre_v13_legacy_retirement_and_same_window_attribution_replay() {
    let dir = tempfile::tempdir().expect("dir");
    let a1 = prow("P-A", "a", "First", Some("b"));
    for (idx, dec) in [Reject, AcceptSecondAsCorrection].into_iter().enumerate() {
        let (s, u) = (
            dir.path().join(format!("r{idx}s.sqlite")),
            dir.path().join(format!("r{idx}u.sqlite")),
        );
        let mut c = setup_with(&s, referring);
        seed(&mut c, &["b", "c"]);
        let (fid, _) = inj(&mut c, &a1, "e1", "1", "upsert");
        let c1 = bad(&mut c, "a", "Second", Some("c"), "e1", "1");
        let m = c.store().model().clone();
        drop(c);
        replay_pre_v13(&s, &u, &m, &[&fid, &c1], &[&fid], &c1);
        let mut uc = open_cell(&u, m);
        let r1 = res(&mut uc, &c1, dec);
        assert!(!is_pend(uc.store(), &fid));
        let c2 = bad(&mut uc, "a", "Third", None, "e1", "1");
        res(&mut uc, &c2, Reject);
        let (recs, head) = export_all(&uc);
        assert_eq!(pend_count(&recs, r1.commit_seq, &fid), 1);
        let reb = rebuild_mem(&recs, &head);
        assert!(!is_pend(&reb, &fid) && reb.read().dispute_resolution(&c2).expect("r").is_some());
    }

    let (s, u) = (
        dir.path().join("r17s.sqlite"),
        dir.path().join("r17u.sqlite"),
    );
    let mut c = setup_with(&s, referring);
    seed(&mut c, &["b"]);
    let (fid, _) = inj(&mut c, &a1, "e1", "1", "upsert");
    let c1 = bad(&mut c, "a", "Legacy", None, "e1", "1");
    let m = c.store().model().clone();
    drop(c);
    let pre = replay_pre_v13(&s, &u, &m, &[&fid, &c1], &[&fid], &c1);
    sq(&u)
        .execute(
            "INSERT INTO \"_norn_source_evidence\" (\"observation_id\", \"connection_id\", \"captured_commit_seq\") \
             VALUES (?1, 'conn.named', ?2), (?1, '', -1)",
            params![&fid, i64::try_from(pre).expect("seq")],
        )
        .expect("attr");
    let mut uc = open_cell(&u, m);
    let c2 = bad(&mut uc, "a", "Prior", None, "e1", "1");
    let r1 = res(&mut uc, &c1, Reject);
    let (recs, head) = export_all(&uc);
    assert_eq!(pend_count(&recs, r1.commit_seq, &fid), 1);
    let acceptance = recs
        .iter()
        .find(|r| r.receipt.body.commit_seq == r1.commit_seq)
        .expect("acceptance");
    assert!(
        acceptance
            .source_evidence
            .iter()
            .any(|e| e.observation_id == fid && e.connection_id == "conn.named")
    );
    assert!(
        acceptance
            .source_evidence
            .iter()
            .any(|e| e.observation_id == fid
                && e.connection_id.is_empty()
                && e.captured_commit_seq == -1)
    );
    let reb = rebuild_mem(&recs, &head);
    assert!(!is_pend(&reb, &fid) && is_pend(&reb, &c2));
}

/// #1549 / OBS-DISPUTE-LOOKUP-1: Tampered `_norn_dispute_resolution` fails closed on readers &
/// stale-delete guard.
#[test]
fn tampered_dispute_resolution_and_forged_stale_delete_guard_fail_closed() {
    let (_d1, p1, mut c) = new_cell(referring);
    seed(&mut c, &["b"]);
    up(&mut c, "a", Some("b"), "e1", "1");
    let (cid, map_id) = inj(
        &mut c,
        &prow("P-A", "a", "A2 Conflict", None),
        "e1",
        "1",
        "upsert",
    );
    assert!(cid.starts_with("mapping-conflict:"));
    let raw = sq(&p1);
    let ins_sql = "INSERT INTO \"_norn_dispute_resolution\" \
                   (\"dispute_id\", \"decision\", \"actor\", \"reason\", \"commit_seq\", \"receipt_hash\") \
                   VALUES (?1, 'accept-first', 'attacker', 'forged', 1, '0000')";
    raw.execute(ins_sql, params![&cid]).expect("tamper");
    let r = c.store().read();
    assert!(r.authoritative_page(MAIN_WORLD, PARTY, None, 100).is_err());
    assert!(r.unresolved_quarantined_datasets(&map_id, None).is_err());
    assert!(r.retained_source_conflicts().is_err() && r.dispute_resolution(&cid).is_err());
    assert_corrupt(r.dispute_resolutions());
    raw.execute(
        "UPDATE \"_norn_dispute_resolution\" SET \"commit_seq\" = -1 WHERE \"dispute_id\" = ?1",
        params![&cid],
    )
    .expect("neg");
    assert_corrupt(c.store().read().dispute_resolution(&cid));
    raw.execute(
        "DELETE FROM \"_norn_dispute_resolution\" WHERE \"dispute_id\" = ?1",
        params![&cid],
    )
    .expect("clr");
    res(&mut c, &cid, AcceptFirst);
    raw.execute(
        "DELETE FROM \"_norn_dispute_resolution\" WHERE \"dispute_id\" = ?1",
        params![&cid],
    )
    .expect("del");
    assert_corrupt(c.resolve_mapping_dispute(DisputeResolutionInput {
        dispute_id: cid,
        decision: Reject,
        actor: "ops@demo".into(),
        reason: "retry".into(),
    }));
}

#[test]
fn forged_dispute_resolution_cannot_bypass_stale_delete_guard() {
    let (_d2, p2, mut c2) = new_cell(linkless);
    let lid = up(&mut c2, "a", None, "e2", "2");
    let conn2 = sq(&p2);
    let fc: i64 = conn2
        .query_row(
            "SELECT COUNT(*) FROM \"_norn_link_claim_frontier\"",
            [],
            |r| r.get(0),
        )
        .expect("fc");
    assert_eq!(fc, 0);
    let seq: i64 = conn2
        .query_row(
            "SELECT \"consumed_commit_seq\" FROM \"_norn_inbox\" WHERE \"observation_id\" = ?1",
            params![&lid],
            |r| r.get(0),
        )
        .expect("seq");
    conn2.execute("INSERT INTO \"_norn_dispute_resolution\" (\"dispute_id\", \"decision\", \"actor\", \"reason\", \"commit_seq\", \"receipt_hash\") VALUES ('mapping-conflict:forged', 'accept-first', 'attacker', 'forged', ?1, '0000')", params![seq]).expect("forged");
    let (did, _) = inj(
        &mut c2,
        &prow("P-A", "a", "A v1", None),
        "edel",
        "1",
        "delete",
    );
    let db = decode_pend(&c2, &did);
    assert_corrupt(stale_del(&c2, &db));
    assert_corrupt(c2.process_mapping_bundle(&did));
    conn2.execute("DELETE FROM \"_norn_dispute_resolution\" WHERE \"dispute_id\" = 'mapping-conflict:forged'", []).expect("clr");
    rewrite_inbox(
        &p2,
        &lid,
        "\"source_version\":\"2\"",
        "\"source_version\":\"0\"",
    );
    assert!(stale_del(&c2, &db).expect("blocked"));
    let (d3, _) = inj(
        &mut c2,
        &prow("P-A", "a", "A v3", None),
        "edel3",
        "3",
        "delete",
    );
    assert_corrupt(stale_del(&c2, &decode_pend(&c2, &d3)));
    rewrite_inbox(
        &p2,
        &lid,
        "\"source_id\":\"P-A\"",
        "\"source_id\":\"P-OTHER\"",
    );
    assert!(stale_del(&c2, &db).expect("subject history"));
}

/// #1549 / #1028: Hidden inbox rows & open-cell frontier tampering fail closed.
#[test]
fn hidden_inbox_rows_and_open_cell_frontier_tampering_fail_closed() {
    let (_d1, p1, mut c1) = new_cell(linkless);
    let same = prow("P-A", "a", "Same", None);
    cap(&mut c1, &same, "e1", "1", "upsert", "p1");
    let obs2 = cap(&mut c1, &same, "e2", "2", "upsert", "p1");
    let fc: i64 = sq(&p1)
        .query_row(
            "SELECT COUNT(*) FROM \"_norn_link_claim_frontier\"",
            [],
            |r| r.get(0),
        )
        .expect("fc");
    assert_eq!(fc, 0);
    rewrite_inbox(
        &p1,
        &obs2,
        "\"source_id\":\"P-A\"",
        "\"source_id\":\"P-HIDE\"",
    );
    let (d1, _) = inj(&mut c1, &same, "edel1", "1", "delete");
    assert!(stale_del(&c1, &decode_pend(&c1, &d1)).expect("noop"));
    let od3 = cap(&mut c1, &same, "edel3", "3", "delete", "p1");
    rewrite_inbox(
        &p1,
        &od3,
        "\"source_id\":\"P-A\"",
        "\"source_id\":\"P-HIDE\"",
    );
    let (u2, _) = inj(
        &mut c1,
        &prow("P-A", "a", "Res", None),
        "eup2",
        "2",
        "upsert",
    );
    assert!(stale_del(&c1, &decode_pend(&c1, &u2)).expect("tombstone"));

    let (_d2, p2, mut c2) = new_cell(referring);
    seed(&mut c2, &["b", "c"]);
    up(&mut c2, "a", Some("b"), "ea5", "5");
    let u_sql = "UPDATE \"_norn_link_claim_frontier\" SET \"source_version\" = '1' \
                 WHERE \"source_key\" = 'demo/party/a' AND \"role\" = 'refers'";
    assert_eq!(sq(&p2).execute(u_sql, []).expect("u"), 1);
    let (id2, _) = inj(
        &mut c2,
        &prow("P-A", "a", "A v2", Some("c")),
        "ea2",
        "2",
        "upsert",
    );
    assert_corrupt(c2.process_mapping_bundle(&id2));
    assert_refers(&c2, "a", &["b"]);

    let (_d3, p3, mut c3) = new_cell(referring);
    seed(&mut c3, &["b", "c"]);
    let ap = prow("P-A", "a", "A", Some("b"));
    cap(&mut c3, &ap, "ea1", "1", "upsert", "p1");
    let obs_p2 = cap(&mut c3, &ap, "ea1", "1", "upsert", "p2");
    let (ret_id, _) = inj(
        &mut c3,
        &prow("P-A", "a", "Ret", Some("c")),
        "ea2",
        "2",
        "upsert",
    );
    let conn3 = sq(&p3);
    for sql in [
        "UPDATE \"_norn_link_claim_frontier\" SET \"active\" = 0 \
         WHERE \"observation_id\" = ?1 AND \"role\" = 'refers'",
        "DELETE FROM \"_norn_link_claim_frontier\" \
         WHERE \"observation_id\" = ?1 AND \"role\" = 'refers'",
    ] {
        assert_eq!(conn3.execute(sql, params![&obs_p2]).expect("t"), 1);
        assert_corrupt(c3.process_mapping_bundle(&ret_id));
        assert_refers(&c3, "a", &["b"]);
    }
}

/// #1028: NFD Unicode claim provenance survives reopen/heal/resealing; missing live claim &
/// NFD-tampered zero-write delete fail closed.
#[test]
fn nfd_unicode_claim_provenance_and_nfd_zero_write_delete_tamper() {
    let (_d1, p1, mut c) = new_cell(referring);
    seed(&mut c, &["b", "c"]);
    let a_nfc = prow("P-Caf\u{00e9}", "a", "A NFD", Some("b"));
    let obs_a = cap(&mut c, &a_nfc, "e1", "1", "upsert", "p1");
    assert_refers(&c, "a", &["b"]);

    let conn = sq(&p1);
    let (cid, live_tbl, id_col) = rewrite_claim_nfd(&c, &conn, &obs_a);
    let cty = norn_ir::mapping::OBSERVED_LINK_CLAIM_TYPE;
    let live = c
        .store()
        .read()
        .object(MAIN_WORLD, cty, &cid)
        .expect("r")
        .expect("l");
    let live_j = serde_json::to_string(&live.values).expect("j");
    let snap_q =
        "SELECT \"snapshot\" FROM \"_norn_fact_values\" WHERE \"object_type\" = ?1 AND \"id\" = ?2";
    let snap_j: String = conn
        .query_row(snap_q, params![cty, &cid], |r| r.get(0))
        .expect("s");
    assert!(live_j.contains("P-Cafe\u{0301}") && !live_j.contains("P-Caf\u{00e9}"));
    assert!(snap_j.contains("P-Caf\u{00e9}") && !snap_j.contains("P-Cafe\u{0301}"));

    let m1 = c.store().model().clone();
    drop(c);
    conn.execute("DELETE FROM \"_norn_link_claim_frontier\"", [])
        .expect("w");
    let mut c = open_cell(&p1, m1);
    let h_q = "SELECT \"claim_json\" FROM \"_norn_link_claim_frontier\" WHERE \"claim_id\" = ?1";
    let healed: String = conn.query_row(h_q, params![&cid], |r| r.get(0)).expect("h");
    assert!(healed.contains("P-Cafe\u{0301}") && !healed.contains("P-Caf\u{00e9}"));

    cap(
        &mut c,
        &prow("P-ASCII", "a", "A P2", Some("c")),
        "e2",
        "1",
        "upsert",
        "p2",
    );
    assert_refers(&c, "a", &["b", "c"]);
    assert_equiv(&c);
    assert_eq!(
        conn.execute(
            &format!("DELETE FROM \"{live_tbl}\" WHERE {id_col} = ?1"),
            params![&cid]
        )
        .expect("d"),
        1
    );
    assert_corrupt(c.store().read().verify_frontier_equivalence());

    let (_d2, p2, mut c2) = new_cell(referring);
    seed(&mut c2, &["b"]);
    let obs_del = cap(
        &mut c2,
        &prow("P-caf\u{00e9}", "cafe", "Cafe", None),
        "ed3",
        "3",
        "delete",
        "p1",
    );
    let m2 = c2.store().model().clone();
    drop(c2);
    let raw = sq(&p2);
    let nfd_sql = "UPDATE \"_norn_inbox\" SET \"observed\" = replace(\"observed\", 'P-caf\u{00e9}', 'P-cafe\u{0301}') WHERE \"observation_id\" = ?1";
    assert_eq!(raw.execute(nfd_sql, [&obs_del]).expect("t"), 1);
    raw.execute("DELETE FROM \"_norn_link_claim_frontier\"", [])
        .expect("clr");
    drop(raw);
    assert_corrupt(CellStore::open(&p2, m2, StoreOptions::default()));
}

/// #1549 / #1028: Patch stale deletes, stale-delete conflict correction, delete-before-create,
/// and physical-removal non-resurrection.
#[test]
fn stale_delete_patch_and_delete_before_create_guards() {
    let active_v = |p: &Path| -> String {
        let q = "SELECT \"source_version\" FROM \"_norn_link_claim_frontier\" \
                 WHERE \"source_key\" = 'demo/party/a' AND \"role\" = 'refers' AND \"active\" = 1";
        sq(p).query_row(q, [], |r| r.get(0)).expect("ver")
    };
    for correction in [false, true] {
        let (_dir, path, mut cell) = new_cell(referring_patch);
        let b = prow("P-B", "b", "B", None);
        let a = prow("P-A", "a", "A v1", Some("b"));
        let patched = ppatch("P-A", "a", "A v3 patched");
        for (row, event, version) in [(&b, "eb", "1"), (&a, "ea1", "1"), (&patched, "ea3", "3")] {
            cap_p(&mut cell, row, event, version, "upsert");
        }
        assert_eq!(active_v(&path), "1");
        let deletion = ppatch("P-A", "a", "A v2");
        if correction {
            let (raw, input) = raw_patch(&cell, &deletion, "ea1", "2", "delete", "p1");
            let (id, inserted) = cell.inject_mapping_bundle(&raw, &input).expect("capture");
            assert!(inserted && id.starts_with("mapping-conflict:"));
            res(&mut cell, &id, AcceptSecondAsCorrection);
            assert_eq!(qcount(&cell), 0);
        } else {
            cap_p(&mut cell, &deletion, "eadel2", "2", "delete");
        }
        assert_refers(&cell, "a", &["b"]);
        assert_eq!(party_name(&cell, "a").as_deref(), Some("A v3 patched"));
        assert!(has_op(&cell, "observed_delete_superseded"));
        assert_equiv(&cell);
    }
}

#[test]
fn delete_before_create_and_physical_removal_block_stale_upserts() {
    let (_d3, p3, mut c3) = new_cell(referring);
    seed(&mut c3, &["b", "c"]);
    let row = prow("P-A", "a", "A", None);
    inj(&mut c3, &row, "ed3", "3", "upsert");
    let (od3, _) = inj(&mut c3, &row, "ed3", "3", "delete");
    res(&mut c3, &od3, AcceptSecondAsCorrection);
    assert!(party_name(&c3, "a").is_none());
    up(&mut c3, "other", None, "ed3", "2");
    assert!(party_name(&c3, "other").is_some());
    up(&mut c3, "a", Some("b"), "eu2", "2");
    assert!(party_name(&c3, "a").is_none());
    assert_refers(&c3, "a", &[]);
    cap(
        &mut c3,
        &prow("P-A", "a", "A fresh v4", Some("c")),
        "eu4",
        "4",
        "upsert",
        "p1",
    );
    assert_eq!(party_name(&c3, "a").as_deref(), Some("A fresh v4"));
    assert_refers(&c3, "a", &["c"]);
    rewrite_inbox(
        &p3,
        &od3,
        "\"source_id\":\"P-A\"",
        "\"source_id\":\"P-HIDE\"",
    );
    let (v1_id, _) = inj(
        &mut c3,
        &prow("P-A", "a", "A v1", Some("b")),
        "eu1",
        "1",
        "upsert",
    );
    assert_corrupt(c3.process_mapping_bundle(&v1_id));
    let m3 = c3.store().model().clone();
    drop(c3);
    assert_corrupt(CellStore::open(&p3, m3, StoreOptions::default()));

    let (_d4, _, mut c4) = new_cell(linkless);
    up(&mut c4, "a", None, "e1", "1");
    let mut dc = norn_kernel::CellCommit::empty();
    dc.writes.push(norn_kernel::FactWrite {
        key: FactKey::new(PARTY, pkey("a")),
        expected: norn_kernel::FactVersion(1),
        mutation: norn_kernel::FactMutation::Delete,
    });
    norn_kernel::CellHost::commit(&mut c4, dc).expect("phys del");
    assert!(
        party_name(&c4, "a").is_none()
            && c4
                .store()
                .read()
                .version(MAIN_WORLD, PARTY, &pkey("a"))
                .expect("v")
                > 0
    );
    del(&mut c4, "a", "ed3", "3", "p1");
    up(&mut c4, "a", None, "eu2", "2");
    assert!(party_name(&c4, "a").is_none());
}

/// #1549: Rejecting v2 restores predecessor v1, v3 supersedes cleanly, and rejecting v1 removes it.
#[test]
fn dispute_resolve_reject_predecessor_restore_and_subsequent_reject() {
    let (_d1, _, mut c1) = new_cell(referring);
    seed(&mut c1, &["b", "c"]);
    up(&mut c1, "a", Some("b"), "e1", "1");
    up(&mut c1, "a", Some("c"), "e2", "2");
    assert_refers(&c1, "a", &["c"]);
    let cv2 = bad(&mut c1, "a", "v2 bad", Some("c"), "e2", "2");
    res(&mut c1, &cv2, Reject);
    assert_refers(&c1, "a", &["b"]);
    up(&mut c1, "a", Some("c"), "e3", "3");
    assert_refers(&c1, "a", &["c"]);
    assert_rebuild(&c1);

    let (_d2, _, mut c2) = new_cell(referring);
    seed(&mut c2, &["b", "c"]);
    up(&mut c2, "a", Some("b"), "e1", "1");
    up(&mut c2, "a", Some("c"), "e2", "2");
    let cv2 = bad(&mut c2, "a", "v2 bad", Some("c"), "e2", "2");
    res(&mut c2, &cv2, Reject);
    assert_refers(&c2, "a", &["b"]);
    let cv1 = bad(&mut c2, "a", "v1 bad", Some("b"), "e1", "1");
    res(&mut c2, &cv1, Reject);
    assert_refers(&c2, "a", &[]);
    assert_rebuild(&c2);
}

/// #1549 (OBS-LINK-DISPUTE-1): Restored disputed predecessor edge cases (carry version,
/// pending arrival hold, multi-predecessor lineage).
#[test]
fn dispute_resolve_held_predecessor_carry_version_pending_and_multi_lineage() {
    let held_obs = |c: &Cell| -> BTreeSet<String> {
        let h = held_for(c, "a");
        assert_eq!(h.len(), 1);
        h[0].provenance
            .iter()
            .flat_map(|p| p.observation_ids.iter().cloned())
            .collect()
    };

    let (_d1, _, mut c1) = new_cell(referring);
    seed(&mut c1, &["b", "c", "d"]);
    up(&mut c1, "a", Some("b"), "e1", "1");
    let cv1 = bad(&mut c1, "a", "v9 bad", Some("d"), "e1", "9");
    up(&mut c1, "a", Some("c"), "e2", "2");
    let cv2 = bad(&mut c1, "a", "v2 bad", Some("c"), "e2", "2");
    res(&mut c1, &cv2, Reject);
    assert_refers(&c1, "a", &[]);
    assert!(held_obs(&c1).contains(&cv1));
    res(&mut c1, &cv1, AcceptFirst);
    assert_refers(&c1, "a", &["b"]);
    assert_eq!(held_for(&c1, "a"), Vec::new());
    up(&mut c1, "a", Some("d"), "e3", "3");
    assert_refers(&c1, "a", &["d"]);

    let (_d2, _, mut c2) = new_cell(referring);
    seed(&mut c2, &["c"]);
    up(&mut c2, "a", Some("b"), "e1", "1");
    up(&mut c2, "a", Some("c"), "e2", "2");
    let cv2 = bad(&mut c2, "a", "v2 bad", Some("c"), "e2", "2");
    res(&mut c2, &cv2, Reject);
    let cv1 = bad(&mut c2, "a", "v1 bad", Some("c"), "e1", "1");
    seed(&mut c2, &["b"]);
    assert_refers(&c2, "a", &[]);
    assert!(held_obs(&c2).contains(&cv1));
    res(&mut c2, &cv1, AcceptFirst);
    assert_refers(&c2, "a", &["b"]);
    assert_eq!(held_for(&c2, "a"), Vec::new());

    let (_d3, _, mut c3) = new_cell(referring);
    seed(&mut c3, &["b", "c"]);
    up(&mut c3, "a", Some("b"), "e1a", "1");
    up(&mut c3, "a", Some("b"), "e1b", "1");
    let c1a = bad(&mut c3, "a", "1a bad", Some("c"), "e1a", "1");
    let c1b = bad(&mut c3, "a", "1b bad", Some("c"), "e1b", "1");
    up(&mut c3, "a", Some("c"), "e2", "2");
    let cv2 = bad(&mut c3, "a", "v2 bad", Some("c"), "e2", "2");
    res(&mut c3, &cv2, Reject);
    assert_refers(&c3, "a", &[]);
    let both = held_obs(&c3);
    assert!(both.contains(&c1a) && both.contains(&c1b));
    res(&mut c3, &c1a, AcceptFirst);
    assert_refers(&c3, "a", &[]);
    assert!(held_obs(&c3).contains(&c1b));
    res(&mut c3, &c1b, AcceptFirst);
    assert_refers(&c3, "a", &["b"]);
    assert_eq!(held_for(&c3, "a"), Vec::new());
}

fn legacy_model_without_tombstone(arts: &[ArtifactEnvelope]) -> norn_cell::Model {
    let (mut tys, mut ifaces, mut props) = (Vec::new(), Vec::new(), Vec::new());
    for a in arts {
        let p = serde_json::to_value(a).expect("art")["payload"].clone();
        if let Some(v) = p.get("objectType") {
            tys.push(serde_json::from_value(v.clone()).expect("obj"));
        }
        if let Some(v) = p.get("interface") {
            ifaces.push(serde_json::from_value(v.clone()).expect("iface"));
        }
        if let Some(v) = p.get("propertyTypes") {
            props.extend(
                serde_json::from_value::<Vec<norn_ir::PropertyTypeDef>>(v.clone()).expect("p"),
            );
        }
    }
    tys.extend(norn_cell::kernel_record_types());
    norn_cell::Model::from_definitions_with_interfaces(&tys, &props, &ifaces)
        .expect("legacy")
        .with_governing_laws(arts)
        .expect("laws")
}

/// #1028 / #1931: `AdmittedDefinitions` includes `norn.ObservedTombstone` & reopens cleanly;
/// legacy model without tombstone supports absent & `onDelete` lifecycle and refuses tombstone.
#[test]
fn admitted_definitions_and_legacy_model_without_tombstone_delete_behavior() {
    let dir = tempfile::tempdir().expect("dir");
    let p1 = dir.path().join("admitted_del.sqlite");
    let mut arts = mapped_cell::fixture_artifacts();
    referring(&mut arts);
    arts.sort_by(|a, b| a.artifact_id.cmp(&b.artifact_id));
    let defs = norn_cell::AdmittedDefinitions::from_envelopes(&arts).expect("defs");
    assert!(defs.model().has_type(TOMBSTONE_TY));
    let store = install_defs(&p1, defs.model(), &arts, "admitted-normal-delete");
    let mut c = SqliteCell::new(store, "org_demo/dev", |_| BTreeMap::new()).expect("cell");
    seed(&mut c, &["b"]);
    up(&mut c, "a", Some("b"), "ea1", "1");
    assert_refers(&c, "a", &["b"]);
    del(&mut c, "a", "ea2", "2", "p1");
    assert_refers(&c, "a", &[]);
    assert!(has_tombstone(&c, PARTY, &pkey("a")));
    drop(c);
    let re = CellStore::open(&p1, defs.model().clone(), StoreOptions::default()).expect("reopen");
    re.read().verify_frontier_equivalence().expect("equiv");
    let ts = norn_kernel::snapshot_observe::tombstone_key(&FactKey::new(PARTY, pkey("a")));
    assert!(
        re.read()
            .object(MAIN_WORLD, ts.object_type.as_str(), &ts.key)
            .expect("ts")
            .is_some()
    );

    let p2 = dir.path().join("legacy_no_ts.sqlite");
    let mut larts = mapped_cell::fixture_artifacts();
    edit_art(&mut larts, "erpnext.three.mapping", |a| {
        let maps = a["payload"]["maps"].as_array_mut().expect("maps");
        let ord = maps.iter_mut().find(|m| m["id"] == "order").expect("order");
        ord["lifecycles"][0]["onDelete"] = json!("cancelled");
    });
    larts.sort_by(|a, b| a.artifact_id.cmp(&b.artifact_id));
    let lm = legacy_model_without_tombstone(&larts);
    assert!(!lm.has_type(TOMBSTONE_TY));
    drop(install_defs(&p2, &lm, &larts, "legacy-no-tombstone"));
    let mut c2 = open_cell(&p2, lm);
    let (abs_id, _) = inj(
        &mut c2,
        &prow("P-ABSENT", "absent", "Abs", None),
        "e-abs",
        "1",
        "delete",
    );
    assert!(c2.process_mapping_bundle(&abs_id).expect("absent"));

    let snap = fixture("erpnext")["snapshot"]
        .as_array()
        .expect("snap")
        .clone();
    let orow = snap
        .iter()
        .find(|r| r["dataset"] == "Sales Order Item")
        .expect("order");
    let okey = orow["record"]["custom_norn_ref"].as_str().expect("key");
    cap(&mut c2, orow, "eo1", "1", "upsert", "p1");
    cap(&mut c2, orow, "eo2", "2", "delete", "p1");
    let o = c2
        .store()
        .read()
        .object(MAIN_WORLD, ORDER_LINE, okey)
        .expect("r")
        .expect("some");
    assert_eq!(
        o.values.get("status").and_then(RuntimeValue::as_str),
        Some("cancelled")
    );

    let live = prow("P-LIVE", "live", "Live", None);
    cap(&mut c2, &live, "ep1", "1", "upsert", "p1");
    let (did, _) = inj(&mut c2, &live, "ep2", "2", "delete");
    let err = c2.process_mapping_bundle(&did).expect_err("must fail");
    assert!(matches!(err, CellError::UnknownObjectType(ref ty) if ty == TOMBSTONE_TY));
}
