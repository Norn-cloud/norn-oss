//! Durable indexed link-claim frontier, source `kind == "delete"` bundles,
//! and governed `mapping.dispute.resolve`.
#![cfg(feature = "native")]
#![allow(
    clippy::arithmetic_side_effects,
    clippy::too_many_lines,
    reason = "link-claim frontier regression suite"
)]

use std::collections::{BTreeMap, BTreeSet};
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
type Cell = SqliteCell<ObservationEvent, RuntimeObject, RuntimeObject>;
const PARTY: &str = "canon.Party";
const ORDER_LINE: &str = "canon.OrderLine";
const TOMBSTONE_TY: &str = norn_kernel::snapshot_observe::OBSERVED_TOMBSTONE_TYPE;
const MAPPING: &str = "erpnext.three.mapping";
const SCOPE: &str = "org_demo/dev";
const ORDER_KEY: &str = "demo/order/1/line/1";
type Model = norn_cell::Model;
type Store = CellStore<NativeEngine>;
type Export = norn_cell::export::ExportRecord;
type Capture = (Observed<RuntimeValue>, MappingInput);
type InboxRow = (i64, String, String);

#[rustfmt::skip]
mod fixture {
    use super::*;
    pub(super) fn capture_provider(cell: &mut Harness, order: &mut Value, target: &str, version: &str) { order["record"]["provider_ref"] = json!(party_key(target)); cell.cap(order, version, version, "upsert", "snapshot"); }
    pub(super) fn party_key(id: &str) -> String { format!("demo/party/{id}") }
    pub(super) fn prow(name: &str, id: &str, label: &str, target: Option<&str>) -> Value {
        json!({"dataset":"Party","record":{"name":name,"custom_norn_ref":party_key(id),"label":label,"role":"customer","refers_ref":target.map(party_key)}})
    }
    pub(super) fn patch_row(label: &str) -> Value {
        let mut row = party_row("a", label, None); row["record"].as_object_mut().expect("patch record").remove("refers_ref");
        row
    }
    pub(super) fn party_row(id: &str, label: &str, target: Option<&str>) -> Value { prow(&format!("P-{}", id.to_ascii_uppercase()), id, label, target) }
    pub(super) fn snapshot() -> Vec<Value> {
        const SNAPSHOT: &[u8] = include_bytes!("../../../registry/packs/erpnext/synthetic.json");
        serde_json::from_slice::<Value>(SNAPSHOT).expect("synthetic pack")["snapshot"].as_array().expect("snapshot rows").clone()
    }
    pub(super) fn edit_art(arts: &mut [ArtifactEnvelope], id: &str, edit: impl FnOnce(&mut Value)) {
        let art = arts.iter_mut().find(|art| art.artifact_id == id).expect("fixture artifact"); let mut wire = serde_json::to_value(&*art).expect("artifact JSON");
        edit(&mut wire["payload"]);
        *art = serde_json::from_value(wire).expect("edited artifact");
    }
    pub(super) fn referring(arts: &mut [ArtifactEnvelope]) {
        edit_art(arts, "canon.Party.entity", |payload| { payload["objectType"]["links"] = json!([{"id":"refers","target":"canon.Party","cardinality":{"from":"many","to":"many"}}]); });
        let source = "erpnext.three.source"; edit_art(arts, source, |payload| {
            payload["fields"].as_array_mut().expect("source fields").push(json!({
                "dataset":"Party","name":"refers_ref","nativeType":"SyntheticText","ordinal":4,
                "required":false,"typeCandidate":{"origin":"declared","type":"string"},
            }));
        });
        let sha = norn_checker::ArtifactRef::of(arts.iter().find(|art| art.artifact_id == source).expect("source artifact")).expect("source ref").sha256;
        edit_art(arts, MAPPING, |payload| {
            payload["source"]["sha256"] = json!(sha);
            mapping(payload, "party")["links"] = json!([{"key":"input.refers_ref","link":"refers","targetMap":"party"}]);
        });
    }
    pub(super) fn mapping<'a>(payload: &'a mut Value, id: &str) -> &'a mut Value { payload["maps"].as_array_mut().expect("maps").iter_mut().find(|map| map["id"] == id).expect("map") }
    pub(super) fn referring_patch(arts: &mut [ArtifactEnvelope]) {
        referring(arts);
        edit_art(arts, MAPPING, |payload| payload["extensions"] = json!({"norn.feed/1":{"feeds":{"Party":{"mode":"patch","versionKind":"uint64"}}}}));
    }
    pub(super) fn linkless(arts: &mut [ArtifactEnvelope]) {
        edit_art(arts, MAPPING, |payload| {
            payload["maps"].as_array_mut().expect("maps").retain(|map| map["id"] != "party_role"); mapping(payload, "party")["links"] = json!([]);
        });
    }
    pub(super) fn sqlite(path: &Path) -> Connection { Connection::open(path).expect("SQLite connection") }
    pub(super) fn query<T: rusqlite::types::FromSql>(db: &Connection, sql: &str, params: impl rusqlite::Params) -> T { db.query_row(sql, params, |row| row.get(0)).expect(sql) }
    pub(super) fn execute(db: &Connection, sql: &str, params: impl rusqlite::Params) -> usize { db.execute(sql, params).expect(sql) }
    pub(super) fn open(path: &Path, model: Model) -> Result<Store, CellError> { CellStore::open(path, model, StoreOptions::default()) }
    pub(super) fn wrap(store: Store) -> Cell { SqliteCell::new(store, SCOPE, |_| BTreeMap::new()).expect("mapping cell") }
    pub(super) fn is_pend(store: &Store, id: &str) -> bool { store.read().pending_observation(id).expect("inbox").is_some() }
    pub(super) fn corrupt<T: std::fmt::Debug>(result: Result<T, CellError>) { assert!(matches!(result.expect_err("corrupt store"), CellError::LedgerCorrupt { .. })); }
    pub(super) fn rebuild_mem(records: &[Export], head: &str) -> Store { CellStore::rebuild_export_history(NativeEngine::open_in_memory().expect("memory store"), records, head).expect("replay") }
    pub(super) fn rewrite_inbox(path: &Path, id: &str, before: &str, after: &str) {
        let db = sqlite(path); let original: String = query(&db, "SELECT observed FROM _norn_inbox WHERE observation_id=?1", [id]);
        let changed = original.replace(before, after); assert_ne!(changed, original);
        execute(&db, "UPDATE _norn_inbox SET observed=?1 WHERE observation_id=?2", params![changed, id]);
    }
    pub(super) fn hide_party(cell: &Harness, id: &str) { rewrite_inbox(&cell.p, id, "\"source_id\":\"P-A\"", "\"source_id\":\"P-HIDE\""); }
    pub(super) fn pend_cnt(records: &[Export], seq: u64, id: &str) -> usize { records.iter().find(|r| r.receipt.body.commit_seq == seq).expect("commit").pending_observations.iter().filter(|row| row.observation_id == id).count() }
    pub(super) fn batch(store: &Store) -> norn_cell::CommitBatch {
        let seq = store.export_commit_count().expect("export count"); let time = store.read().receipt_at(seq).expect("receipt").map_or(1, |r| r.body.logical_time.saturating_add(1));
        norn_cell::CommitBatch { world: MAIN_WORLD.into(), scope: SCOPE.into(), logical_time: time, ..norn_cell::CommitBatch::default() }
    }
    pub(super) fn payload_values<T: serde::de::DeserializeOwned>(docs: &[Value], key: &str) -> Vec<T> { docs.iter().filter_map(|doc| doc["payload"].get(key)).map(|value| serde_json::from_value(value.clone()).expect(key)).collect() }
    pub(super) fn install_defs(path: &Path, model: &Model, arts: &[ArtifactEnvelope], tag: &str) -> Store {
        let mut store = open(path, model.clone()).expect("definition store"); store.bind("scope", SCOPE).expect("scope");
        store.install_definitions(model.clone(), norn_cell::InstalledDefinitionInput {
            canonical_set: String::from_utf8(norn_ir::canonical::canonical_json_of(arts).expect("canonical set")).expect("UTF-8"),
            registry: vec![], receipt_sha256: norn_ir::canonical::domain_hash_hex(b"norn.test.receipt\0", &tag).expect("receipt digest"),
            admission_receipt: None, readmission: None, diff: json!({}), installed_at: 1_793_702_400_000, layout: None,
        }, None, SCOPE).expect("install definitions");
        store
    }
    pub(super) struct Harness { pub(super) c: Cell, pub(super) p: PathBuf, pub(super) dir: Option<tempfile::TempDir> }
    impl Harness {
        pub(super) fn new(edit: fn(&mut [ArtifactEnvelope])) -> Self {
            let dir = tempfile::tempdir().expect("cell directory"); let path = dir.path().join("cell.sqlite");
            norn_cell::check_link_plans_against_wide_scope(true);
            Self { c: wrap(mapped_cell::store(&path, |arts| edit(arts))), p: path, dir: Some(dir) }
        }
        pub(super) fn open(p: PathBuf, model: Model) -> Self { Self { c: wrap(open(&p, model).expect("reopen cell")), p, dir: None } }
        pub(super) fn read(&self) -> norn_cell::StoreReader<'_, NativeEngine> { self.c.store().read() }
        pub(super) fn db(&self) -> Connection { sqlite(&self.p) }
        pub(super) fn reopen(self, edit: impl FnOnce(&Connection)) -> Result<Self, CellError> {
            let (p, model, dir) = self.close();
            edit(&sqlite(&p));
            Ok(Self { c: wrap(open(&p, model)?), p, dir })
        }
        pub(super) fn close(self) -> (PathBuf, Model, Option<tempfile::TempDir>) { (self.p, self.c.store().model().clone(), self.dir) }
        pub(super) fn raw(&self, row: &Value, event: &str, version: &str, kind: &str, partition: &str) -> Capture {
            let record = &row["record"];
            let alias = record.get("name").or_else(|| record.get("id")).expect("source identifier")
                .as_str().map_or_else(|| record["id"].to_string(), str::to_owned);
            let payload = RuntimeValue::from_json(record.clone()).expect("payload");
            let digest = norn_ir::canonical::HashProfile::Norn1.hash_json(serde_json::to_string(&payload).expect("JSON")).expect("payload digest");
            let (seq, source) = (self.c.store().export_commit_count().expect("export count"), "synthetic-erpnext");
            (Observed {
                id: ObservationId(format!("delivery-{kind}-{event}-{seq}")),
                provenance: norn_kernel::Provenance {
                    source: source.into(), source_id: alias.clone(), mapping_version: "synthetic/1".into(),
                    observed_at: norn_kernel::LogicalTime::from_millis(1_793_702_400_000u64.saturating_add(seq)) },
                input: norn_ir::runtime_object! {
                    "contract" => "norn.raw_observation/v1", "source" => source, "source_id" => alias,
                    "event_id" => event, "source_version" => version, "pipeline_version" => "synthetic/1",
                    "kind" => kind, "extracted_at" => 1_793_702_400_000u64, "payload" => payload, "payload_digest" => digest,
                },
            }, MappingInput {
                mapping: MAPPING.into(), dataset: row["dataset"].as_str().expect("dataset").into(),
                connector_instance: "demo".into(), partition: partition.into(),
                recorded_at: norn_ir::provenance::UtcTimestamp("2026-11-03T00:00:00Z".into()) })
        }
        pub(super) fn patch(&self, row: &Value, event: &str, version: &str, kind: &str) -> Capture {
            let (mut raw, input) = self.raw(row, event, version, kind, "p1");
            raw.input.as_object_mut().expect("observation body").extend(
                [("feed_mode", "patch"), ("version_kind", "uint64")].map(|(key, value)| (key.into(), RuntimeValue::from(value))));
            (raw, input)
        }
        pub(super) fn inject(&mut self, (raw, input): &Capture) -> (String, bool) { self.c.inject_mapping_bundle(raw, input).expect("inject bundle") }
        pub(super) fn land(&mut self, capture: &Capture) -> String {
            let (id, _) = self.inject(capture); self.c.process_mapping_bundle(&id).expect("process bundle");
            id
        }
        pub(super) fn cap(&mut self, row: &Value, event: &str, version: &str, kind: &str, part: &str) -> String { self.land(&self.raw(row, event, version, kind, part)) }
        pub(super) fn up(&mut self, id: &str, target: Option<&str>, event: &str, version: &str) -> String { self.cap(&party_row(id, &format!("{id}-{event}"), target), event, version, "upsert", "p1") }
        pub(super) fn del(&mut self, id: &str, event: &str, version: &str, part: &str) -> String { self.cap(&party_row(id, &format!("{id}-del"), None), event, version, "delete", part) }
        pub(super) fn inj(&mut self, row: &Value, event: &str, version: &str, kind: &str) -> String { self.inject(&self.raw(row, event, version, kind, "p1")).0 }
        pub(super) fn pending_first(&mut self) -> String { self.inj(&party_row("a", "First Pending", Some("b")), "e1", "1", "upsert") }
        pub(super) fn bad(&mut self, id: &str, label: &str, target: Option<&str>, event: &str, version: &str) -> String {
            let capture = self.raw(&party_row(id, label, target), event, version, "upsert", "p1"); let (id, inserted) = self.inject(&capture);
            assert!(inserted && id.starts_with("mapping-conflict:"));
            id
        }
            pub(super) fn seed(&mut self, ids: &[&str]) { for id in ids { self.up(id, None, &format!("e{id}"), "1"); } }
        pub(super) fn order_snapshot(&mut self) -> Value {
            let mut rows = snapshot();
            for row in &rows { self.cap(row, "snapshot", "0", "upsert", "snapshot"); }
            rows.swap_remove(6)
        }
        pub(super) fn resolution(id: &str, decision: DisputeDecision, actor: &str, reason: &str) -> DisputeResolutionInput { DisputeResolutionInput { dispute_id: id.into(), decision, actor: actor.into(), reason: reason.into() } }
        pub(super) fn res_as(&mut self, id: &str, decision: DisputeDecision, actor: &str, reason: &str) -> DisputeResolutionOutcome { self.c.resolve_mapping_dispute(Self::resolution(id, decision, actor, reason)).expect("resolve dispute") }
        pub(super) fn res(&mut self, id: &str, decision: DisputeDecision) -> DisputeResolutionOutcome { self.res_as(id, decision, "ops:tester", "resolved") }
        pub(super) fn targets(&self, ty: &str, role: &str, key: &str) -> BTreeSet<String> { self.read().links(MAIN_WORLD, ty, role, key).expect("observed links").into_iter().map(|link| link.target).collect() }
        pub(super) fn refers(&self, source: &str, want: &[&str]) { assert_eq!(self.targets(PARTY, "refers", &party_key(source)), want.iter().map(|id| party_key(id)).collect()); }
        pub(super) fn provider(&self, id: &str) { assert_eq!(self.targets(ORDER_LINE, "provider", ORDER_KEY), BTreeSet::from([party_key(id)])); }
        pub(super) fn tomb(&self, ty: &str, key: &str) -> bool {
            let tombstone = norn_kernel::snapshot_observe::tombstone_key(&FactKey::new(ty, key));
            self.read().object(MAIN_WORLD, TOMBSTONE_TY, &tombstone.key).expect("tombstone").is_some()
        }
        pub(super) fn op(&self, name: &str) -> bool { self.read().ledger(0).expect("ledger").iter().any(|entry| entry.event.get("op").and_then(RuntimeValue::as_str) == Some(name)) }
        pub(super) fn name(&self, id: &str) -> Option<String> { self.read().object(MAIN_WORLD, PARTY, &party_key(id)).expect("party")?.values.get("display_name").and_then(RuntimeValue::as_str).map(str::to_owned) }
        pub(super) fn qcount(&self) -> usize { self.read().authoritative_page(MAIN_WORLD, PARTY, None, 100).expect("party page").quarantine_count }
        pub(super) fn held(&self, id: &str) -> Vec<norn_ir::DataQualityFinding> {
            self.read().observation_findings(MAIN_WORLD, PARTY, &party_key(id)).expect("findings").into_iter()
                .filter(|f| matches!(&f.rule_ref, norn_ir::DataQualityRuleRef::Builtin { id, .. } if id == norn_cell::LINK_HELD_RULE)).collect()
        }
        pub(super) fn equiv(&self) { self.read().verify_frontier_equivalence().expect("live frontier"); }
        pub(super) fn export(&self) -> (Vec<Export>, String) {
            let store = self.c.store();
            let records: Vec<_> = (1..=store.export_commit_count().expect("export count"))
                .map(|seq| store.export_record(seq).expect("export lookup").expect("export record")).collect();
            let head = records.last().expect("export head").hash().expect("record hash"); (records, head)
        }
        pub(super) fn rebuild(&self) -> Store {
            self.equiv();
            let (records, head) = self.export(); let replayed = rebuild_mem(&records, &head);
            replayed.read().verify_frontier_equivalence().expect("replayed frontier");
            replayed
        }
        fn pending_bundle(&self, id: &str) -> norn_cell::mapping_bundle::MappingBundle {
            let item = self.read().pending_observation(id).expect("pending observation lookup").expect("pending observation");
            let observation: Observed<RuntimeValue> = norn_ir::runtime::decode(&item.observed).expect("observation envelope");
            norn_ir::runtime::decode(&observation.input).expect("mapping bundle")
        }
        pub(super) fn stale_del(&self, id: &str) -> Result<bool, CellError> {
            norn_cell::mapping_delete::has_newer_or_incomparable_landed_source_version(&self.read(), &self.pending_bundle(id))
        }
    }
    pub(super) fn without_attribution(cell: Harness, ids: &[&str]) -> Harness {
        cell.reopen(|db| {
            for id in ids { execute(db, "DELETE FROM _norn_source_evidence WHERE observation_id=?1", [id]); }
        }).expect("open legacy inbox")
    }
    pub(super) fn legacy_replay(mut harness: Harness, strip: &[&str], restore: &[&str], consume: &[&str]) -> (Harness, Vec<u64>) {
        if !strip.is_empty() { harness = without_attribution(harness, strip); }
        let db = harness.db();
        let rows: Vec<InboxRow> = restore.iter().map(|id|
            db.query_row("SELECT position, observation_id, observed FROM _norn_inbox WHERE observation_id=?1", [id], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?))).expect("inbox row")
        ).collect();
        let seqs: Vec<_> = consume.iter().map(|id| {
            let consume = norn_cell::CommitBatch { consumes: Some(norn_cell::Consumption::Observation { observation_id: (*id).into() }), ..batch(harness.c.store()) };
            harness.c.store_mut().commit(&consume).expect("consume observation").receipt().body.commit_seq
        }).collect();
        let (mut records, _) = harness.export(); let (path, model, dir) = harness.close();
        let mut head = String::new();
        for rec in &mut records {
            if !head.is_empty() { rec.previous.clone_from(&head); }
            if seqs.contains(&rec.receipt.body.commit_seq) { rec.storage_version = Some(12); if consume.len() == 1 { rec.pending_observations.clear(); } }
            head = rec.hash().expect("export hash");
        }
        let upgraded = path.with_extension("upgraded.sqlite"); let destination = NativeEngine::open(&upgraded, StoreOptions::default()).expect("replay database");
        drop(CellStore::rebuild_export_history(destination, &records, &head).expect("legacy replay"));
        let db = sqlite(&upgraded);
        for (pos, id, observed) in rows { execute(&db, "INSERT OR IGNORE INTO _norn_inbox (position,observation_id,observed,consumed_commit_seq) VALUES (?1,?2,?3,NULL)", params![pos, id, observed]); }
        (Harness { dir, ..Harness::open(upgraded, model) }, seqs)
    }
    pub(super) enum Op<'a> {
        Seed(&'a [&'a str]),
        Up(Option<&'a str>, &'a str, &'a str),
        Bad(&'a str, Option<&'a str>, &'a str, &'a str),
        Res(usize, DisputeDecision),
        Ref(&'a [&'a str]),
        Held(&'a [usize]),
        NoHeld, Equiv, Reb,
    }
    pub(super) fn run_ops(ops: &[Op<'_>]) {
        let mut h = Harness::new(referring); let mut cs: Vec<String> = Vec::new();
        for op in ops {
            match *op {
                Op::Seed(ids) => h.seed(ids),
                Op::Up(to, ev, v) => { h.up("a", to, ev, v); }
                Op::Bad(lbl, to, ev, v) => cs.push(h.bad("a", lbl, to, ev, v)),
                Op::Res(i, d) => { h.res(&cs[i], d); }
                Op::Ref(w) => h.refers("a", w),
                Op::Held(idxs) => {
                    let hs = h.held("a"); assert_eq!(hs.len(), 1);
                    for &i in idxs { assert!(hs[0].provenance.iter().any(|source| source.observation_ids.contains(&cs[i]))); }
                }
                Op::NoHeld => assert_eq!(h.held("a"), []),
                Op::Equiv => h.equiv(),
                Op::Reb => { h.rebuild(); }
            }
        }
    }
}
use fixture::*;
macro_rules! frontier_cases {
    ($($name:ident($($cell:ident: $fixture:ident $([$($seed:literal),*])?)?) $scenario:block)*) => {
        $(
            #[test]
            fn $name() {
                $(let mut $cell = Harness::new($fixture); $($cell.seed(&[$($seed),*]);)?)?
                $scenario
            }
        )*
    };
}

#[rustfmt::skip]
frontier_cases! {
    frontier_stays_bounded_after_thousand_updates() {
        let dir = tempfile::tempdir().expect("scale directory"); let p = dir.path().join("scale.sqlite");
        let c = wrap(mapped_cell::Fixture::new(|_| {}).open_with(&p, super::common::open_unsynced_store)); let mut cell = Harness { dir: Some(dir), p, c };
        norn_cell::check_link_plans_against_wide_scope(false);
        let mut order = cell.order_snapshot();
        for step in 1..=1_002_u32 { let target = if step % 2 == 1 { "custodian" } else { "customer" }; capture_provider(&mut cell, &mut order, target, &format!("{step:06}")); }
        cell.provider("customer"); cell.equiv();
        let db = cell.db(); let active = "FROM _norn_link_claim_frontier WHERE source_key=?1 AND role='provider' AND active=1";
        assert_eq!(query::<i64>(&db, &format!("SELECT COUNT(*) {active}"), [ORDER_KEY]), 1);
        let wire: String = query(&db, &format!("SELECT claim_json {active}"), [ORDER_KEY]);
        assert_eq!(serde_json::from_str::<norn_ir::mapping::ObservedLinkClaim>(&wire).expect("claim JSON").supersedes.len(), 1);
    }
    frontier_backfills_v12_and_replays() {
        let mut cell = Harness::new(|_| {});
        let mut order = cell.order_snapshot(); capture_provider(&mut cell, &mut order, "custodian", "0001");
        let claims = cell.read().observed_link_claims().expect("pre-upgrade claims"); let (records, head) = cell.export();
        let mut cell = cell.reopen(|db| {
            db.execute_batch("DROP TABLE _norn_link_claim_frontier; DROP TABLE _norn_dispute_resolution;").expect("remove derived tables");
            let stamp = serde_json::to_string(&EngineStamp { format: STAMP_FORMAT.into(), storage: 12, writer: "v12-sim".into() }).expect("engine stamp");
            execute(db, "UPDATE _norn_meta SET value=?1 WHERE key=?2", params![stamp, STAMP_KEY]);
        }).expect("upgrade to v13");
        assert_eq!(STORAGE_VERSION, 13);
        cell.equiv(); assert_eq!(cell.read().observed_link_claims().expect("upgraded claims"), claims);
        cell.provider("custodian"); capture_provider(&mut cell, &mut order, "customer", "0002");
        cell.provider("customer"); cell.equiv();
        let replayed = rebuild_mem(&records, &head); replayed.read().verify_frontier_equivalence().expect("replayed frontier");
        assert_eq!(replayed.read().observed_link_claims().expect("replayed claims"), claims);
    }
    source_deletes_retire_only_the_matching_claim(cell: referring["target"]) {
        let source = party_row("src", "Source", Some("target"));
        for (kind, partition, links) in [
            ("upsert", "p1", None), ("upsert", "p2", Some(&["target"][..])),
            ("delete", "p1", Some(&["target"][..])), ("delete", "p2", Some(&[][..])),
        ] {
            let (event, version) = if kind == "delete" { ("e2", "2") } else { ("e1", "1") };
            cell.cap(&source, event, version, kind, partition);
            if let Some(links) = links { cell.refers("src", links); }
            if kind == "delete" && partition == "p1" { assert!(cell.tomb(PARTY, &party_key("src")) && cell.op("observed_deleted")); }
        }
        cell.equiv();
        let mut order_cell = Harness::new(|_| {}); let mut line = order_cell.order_snapshot();
        line["record"]["provider_ref"] = json!(party_key("custodian"));
        for partition in ["snapshot", "p2"] { order_cell.cap(&line, "e1", "1", "upsert", partition); }
        order_cell.provider("custodian"); order_cell.cap(&line, "e2", "2", "delete", "snapshot");
        order_cell.provider("custodian"); assert!(order_cell.tomb(ORDER_LINE, ORDER_KEY));
        order_cell.cap(&line, "e3", "3", "upsert", "snapshot"); assert!(!order_cell.tomb(ORDER_LINE, ORDER_KEY) && order_cell.op("observed_recreated"));
        cell.up("a", None, "e1", "1"); cell.del("a", "e3", "3", "p1");
        assert!(cell.tomb(PARTY, &party_key("a")));
        cell.up("a", None, "e2", "2"); assert!(cell.tomb(PARTY, &party_key("a")) && !cell.op("observed_recreated"));
    }
    accept_first_releases_edge_and_prevents_double_resolution(h: referring) {
        h.up("a", Some("b"), "e1", "1");
        let capture = h.raw(&party_row("a", "A CONFLICT", Some("c")), "e1", "1", "upsert", "p1");
        let (cid, ins) = h.inject(&capture); assert!(ins && cid.starts_with("mapping-conflict:"));
        h.seed(&["b", "c"]); h.refers("a", &[]);
        assert_eq!((h.held("a").len(), h.qcount()), (1, 1)); assert!(h.c.resolve_mapping_dispute(Harness::resolution(&cid, AcceptFirst, "   ", "v")).is_err());
        let out = h.res_as(&cid, AcceptFirst, "ops:alice", "audit"); assert_eq!((out.decision, h.held("a").len(), h.qcount()), (AcceptFirst, 0, 0));
        h.refers("a", &["b"]);
        let r = h.read(); let (ret, rec) = (r.retained_source_conflicts().expect("r"), r.dispute_resolution(&cid).expect("r").expect("s"));
        assert_eq!((ret.len(), ret[0].2, rec.actor.as_str(), rec.decision.as_str(), rec.receipt_hash.as_str()), (1, Some(out.commit_seq), "ops:alice", "accept-first", out.receipt_hash.as_str()));
        assert!(matches!(h.c.resolve_mapping_dispute(Harness::resolution(&cid, AcceptFirst, "ops:alice", "rep")), Err(CellError::NotPending(_))));
        assert_eq!(h.inject(&capture), (cid.clone(), false)); assert_eq!(h.qcount(), 0);
        assert_ne!(h.bad("a", "A CONFLICT 2", Some("c"), "e1", "1"), cid);
        assert_eq!((h.qcount(), h.rebuild().read().dispute_resolutions().expect("r")), (1, vec![rec]));
    }
    correction_replaces_links_and_rejection_keeps_the_other_partition(h2: referring["b", "c"]) {
        h2.up("a", Some("b"), "e1", "1"); h2.refers("a", &["b"]);
        let correction = h2.bad("a", "Label Corrected", Some("c"), "e1", "1");
        h2.res(&correction, AcceptSecondAsCorrection); h2.refers("a", &["c"]);
        assert_eq!(h2.name("a").as_deref(), Some("Label Corrected"));
        let lk = LinkKey::new(FactKey::new(PARTY, party_key("a")), "refers", FactKey::new(PARTY, party_key("c"))); let pv = h2.read().observed_link_provenance(&lk).expect("p");
        assert!(pv.len() == 1 && pv[0].observation_id.starts_with("mapping-conflict:"));
        let db = prow("P-D", "d", "D", Some("b"));
        for p in ["p1", "p2"] { h2.cap(&db, "ed1", "1", "upsert", p); }
        let [first, second] = [("D", "c"), ("D BAD", "b")].map(|(label, target)| prow("P-D-EXTRA", "d", label, Some(target)));
        h2.cap(&first, "ed_only", "1", "upsert", "p1");
        let cd = h2.inj(&second, "ed_only", "1", "upsert"); h2.refers("d", &["b", "c"]);
        assert!(cd.starts_with("mapping-conflict:"));
        h2.res(&cd, Reject); h2.refers("d", &["b"]);
        assert_eq!(h2.qcount(), 0);
        h2.equiv();
    }
    identity_dispute_accepts_first(hi: referring["b"]) {
        hi.cap(&prow("P-CAF\u{00C9}", "cafe", "Cafe", Some("b")), "ec1", "1", "upsert", "p1");
        let id_d = hi.inj(&prow("P-CAFE\u{0301}", "cafe", "Cafe NFD", Some("b")), "ec1", "1", "upsert"); assert!(id_d.starts_with("mapping-identity:") && hi.qcount() == 1);
        assert_eq!((hi.res(&id_d, AcceptFirst).decision, hi.qcount()), (AcceptFirst, 0));
        hi.refers("cafe", &["b"]); assert!(hi.read().dispute_resolution(&id_d).expect("r").is_some());
    }
    legacy_derivation_two_delete_can_be_reprocessed(h4: referring["b"]) {
        let a = prow("P-A", "a", "A", Some("b")); h4.cap(&a, "ea", "1", "upsert", "p1");
        let did = h4.inj(&a, "ea-del", "2", "delete"); let db = h4.db();
        let mut obs: Value = serde_json::from_str(&query::<String>(&db, "SELECT observed FROM _norn_inbox WHERE observation_id=?1", [&did])).expect("bundle JSON");
        let body = obs["input"].as_object_mut().expect("mapping bundle"); body.remove("deletes");
        body.extend([("derivation".into(), json!(2)), ("diagnostics".into(), json!([{"code":norn_checker::mapping::codes::EVALUATION_FAILED,"message":"CP2 mapping bundle does not apply source deletes"}]))]);
        execute(&db, "UPDATE _norn_inbox SET observed=?1 WHERE observation_id=?2", params![serde_json::to_string(&obs).expect("v2 bundle"), &did]);
        drop(db);
        assert!(matches!(h4.c.process_mapping_outcome(&did).expect("o"), MappingOutcome::Quarantined(_))); assert_eq!(h4.c.reprocess_quarantined_bundle(&did).expect("r"), MappingOutcome::Landed);
        h4.refers("a", &[]); h4.equiv();
    }
    deleting_in_pages_matches_single_bundles_and_reopens() {
        let (target, source) = (party_row("t", "T", None), party_row("s", "S", Some("t")));
        let links = [party_row("1", "1", Some("t")), party_row("2", "2", Some("t"))]; let delete = |row| (row, "e2", "2", "delete");
        for (setup, inputs, simultaneous_target) in [
            (vec![(&target, "e0", "0", "upsert"), (&links[0], "e1", "1", "upsert"), (&links[1], "e1", "1", "upsert")], links.each_ref().map(delete), false),
            (vec![(&source, "e1", "1", "upsert")], [(&target, "et", "1", "upsert"), delete(&source)], true),
        ] {
            let (mut single, mut paged) = (Harness::new(referring), Harness::new(referring));
            for (row, event, version, kind) in setup { for cell in [&mut single, &mut paged] { cell.cap(row, event, version, kind, "p1"); } }
            for (row, event, version, kind) in inputs { single.cap(row, event, version, kind, "p1"); }
            let [(first, input_spec), (second, _)] = inputs.map(|(row, event, ver, kind)| paged.raw(row, event, ver, kind, "p1"));
            let page = paged.c.inject_mapping_page(&[first, second], &input_spec).expect("mapping page"); assert_eq!(page.pages.len(), 2);
            let outcomes: Vec<_> = page.pages.iter().flat_map(|(id, _)| paged.c.process_mapping_page(id).expect("process page").expect("page outcomes")).collect();
            let claims = single.read().observed_link_claims().expect("single capture claims");
            if simultaneous_target {
                let version = |cell: &Harness| cell.read().link_version(MAIN_WORLD, PARTY, "refers", &party_key("s"), PARTY, &party_key("t")).expect("link version");
                assert_eq!((version(&single), version(&paged)), (2, 2));
                let healed = paged.reopen(|db| { execute(db, "DELETE FROM _norn_link_claim_frontier", []); }).expect("heal frontier");
                healed.equiv(); assert_eq!(healed.read().observed_link_claims().expect("healed claims").len(), claims.len());
            } else {
                assert!(outcomes.len() == 2 && outcomes.iter().all(|(_, outcome)| *outcome == MappingOutcome::Landed));
                for (cell, id) in [(&single, "1"), (&single, "2"), (&paged, "1"), (&paged, "2")] { cell.refers(id, &[]); }
                assert_eq!(claims, paged.read().observed_link_claims().expect("paged capture claims")); paged.equiv();
            }
        }
    }
    ordered_disputes_keep_predecessors_and_surviving_claims() {
        use Op::{Bad, Equiv, Held, NoHeld, Reb, Ref, Res, Seed, Up};
        let scripts: &[&[Op<'_>]] = &[
            &[Seed(&["b", "c"]), Up(Some("b"), "e3", "3"), Up(Some("c"), "e2", "2"), Bad("v2b", Some("c"), "e2", "2"), Res(0, Reject), Ref(&["b"]), Equiv],
            &[Seed(&["b"]), Up(Some("b"), "e1", "1"), Up(None, "e0", "0"), Bad("alt", None, "e0", "0"), Res(0, Reject), Ref(&["b"]), Equiv],
            &[Up(Some("c"), "e2", "2"), Up(Some("b"), "e1", "1"), Bad("1b", Some("b"), "e1", "1"), Bad("2b", Some("c"), "e2", "2"), Seed(&["b", "c"]), Ref(&[]), Res(1, Reject), Ref(&[]), Res(0, Reject), Ref(&[]), Equiv],
            &[Up(Some("b"), "e3", "3"), Up(Some("c"), "e2", "2"), Up(Some("d"), "e1", "1"), Seed(&["b", "c", "d"]), Ref(&[]), Bad("2b", Some("c"), "e2", "2"), Bad("1b", Some("d"), "e1", "1"), Res(1, Reject), Res(0, Reject), Ref(&["b"]), Equiv],
            &[Seed(&["b", "c", "d"]), Up(Some("c"), "e3", "3"), Up(Some("b"), "e1", "1"), Bad("3b", Some("c"), "e3", "3"), Res(0, Reject), Ref(&["b"]), Up(Some("d"), "e2", "2"), Ref(&["d"]), Equiv],
            &[Seed(&["b", "c"]), Up(Some("b"), "e_s", "3"), Bad("v2", Some("c"), "e_s", "2"), Res(0, AcceptSecondAsCorrection), Ref(&["b"]), Equiv],
            &[Seed(&["b", "c"]), Up(Some("b"), "e1", "1"), Up(Some("c"), "e2", "2"), Ref(&["c"]), Bad("2b", Some("c"), "e2", "2"), Res(0, Reject), Ref(&["b"]), Up(Some("c"), "e3", "3"), Ref(&["c"]), Reb],
            &[Seed(&["b", "c"]), Up(Some("b"), "e1", "1"), Up(Some("c"), "e2", "2"), Bad("2b", Some("c"), "e2", "2"), Res(0, Reject), Ref(&["b"]), Bad("1b", Some("b"), "e1", "1"), Res(1, Reject), Ref(&[]), Reb],
            &[Seed(&["b", "c", "d"]), Up(Some("b"), "e1", "1"), Bad("9b", Some("d"), "e1", "9"), Up(Some("c"), "e2", "2"), Bad("2b", Some("c"), "e2", "2"), Res(1, Reject), Held(&[0]), Ref(&[]), Res(0, AcceptFirst), NoHeld, Ref(&["b"]), Up(Some("d"), "e3", "3"), Ref(&["d"])],
            &[Seed(&["c"]), Up(Some("b"), "e1", "1"), Up(Some("c"), "e2", "2"), Bad("2b", Some("c"), "e2", "2"), Res(0, Reject), Bad("1b", Some("c"), "e1", "1"), Seed(&["b"]), Held(&[1]), Ref(&[]), Res(1, AcceptFirst), NoHeld, Ref(&["b"])],
            &[Seed(&["b", "c"]), Up(Some("b"), "e1a", "1"), Up(Some("b"), "e1b", "1"), Bad("1ab", Some("c"), "e1a", "1"), Bad("1bb", Some("c"), "e1b", "1"), Up(Some("c"), "e2", "2"), Bad("2b", Some("c"), "e2", "2"), Res(2, Reject), Held(&[0, 1]), Res(0, AcceptFirst), Held(&[1]), Ref(&[]), Res(1, AcceptFirst), NoHeld, Ref(&["b"])],
        ];
        for s in scripts { run_ops(s); }
    }
    pending_first_capture_is_preserved_or_retired_by_resolution() {
        for (decision, targets, second) in [(AcceptFirst, &["b"][..], None), (AcceptSecondAsCorrection, &["b", "c"][..], Some("c"))] {
            let mut cell = Harness::new(referring); cell.seed(targets);
            let (first, conflict) = (cell.pending_first(), cell.bad("a", "Second Auth", second, "e1", "1"));
            cell.res(&conflict, decision);
            if decision == AcceptSecondAsCorrection {
                assert!(!cell.c.process_mapping_bundle(&first).expect("retired inbox item")); assert_eq!(cell.name("a").as_deref(), Some("Second Auth"));
                cell.refers("a", &["c"]);
            }
            assert_eq!(is_pend(&cell.rebuild(), &first), decision == AcceptFirst);
        }
    }
    frontier_and_resolution_audit_heal_on_open(h3: referring["b"]) {
        h3.up("a", Some("b"), "e1", "1"); let cid3 = h3.bad("a", "A2", Some("b"), "e1", "1");
        let mut fg = norn_kernel::CellCommit::<ObservationEvent, RuntimeObject, RuntimeObject>::empty().consuming(norn_kernel::Consumed::Observation { id: ObservationId(cid3.clone()) });
        fg.events.push(ObservationEvent::DisputeResolved { dispute_id: cid3.clone(), decision: "accept-first".into(), actor: "f".into(), reason: "f".into() });
        assert!(norn_kernel::CellHost::commit_observed(&mut h3.c, fg, norn_kernel::ObservationAuthorization::empty()).is_err());
        h3.res_as(&cid3, AcceptFirst, "ops:grace", "verified");
        let re3 = h3.reopen(|db| db.execute_batch("UPDATE _norn_link_claim_frontier SET active='x'; UPDATE _norn_dispute_resolution SET actor='tampered';").expect("tamper indexes")).expect("heal");
        re3.equiv(); assert_eq!(re3.read().dispute_resolution(&cid3).expect("r").expect("s").actor, "ops:grace");
        let mut h4 = Harness::new(referring); h4.seed(&["b", "c", "d"]);
        h4.up("a", Some("b"), "e1", "1"); let (x1, x2) = (h4.bad("a", "A2", Some("c"), "e1", "1"), h4.bad("a", "A3", Some("d"), "e1", "1"));
        assert_ne!(x1, x2);
        h4.res_as(&x1, AcceptSecondAsCorrection, "ops:e\u{0301}rin", "cafe\u{0301} correction"); h4.refers("a", &[]);
        h4.equiv();
        let a = h4.read().dispute_resolution(&x1).expect("r").expect("s"); assert_eq!((a.actor.as_str(), a.reason.as_str()), ("ops:\u{00e9}rin", "caf\u{00e9} correction"));
        h4.reopen(|db| { execute(db, "UPDATE _norn_dispute_resolution SET commit_seq='x'", []); }).expect("heal").equiv();
    }
    delete_correction_respects_landed_version() {
        for (ver, links) in [("1", &[][..]), ("3", &["b"][..])] {
            let mut h = Harness::new(referring); h.seed(&["b"]);
            h.up("a", Some("b"), "orig", ver);
            let v2 = prow("P-A", "a", "A v2", Some("b")); h.inj(&v2, "e2", "2", "upsert");
            let cid = h.inj(&v2, "e2", "2", "delete"); assert!(cid.starts_with("mapping-conflict:"));
            h.res(&cid, AcceptSecondAsCorrection); h.refers("a", links);
            assert_eq!(h.op("observed_delete_superseded"), ver == "3");
            if ver == "3" { assert!(!h.tomb(PARTY, &party_key("a")) && h.read().authoritative_page(MAIN_WORLD, PARTY, None, 100).expect("p").records.iter().any(|r| r.id == party_key("a"))); }
            h.equiv();
        }
    }
    legacy_conflict_consumption_replays_each_resolution(cell: referring["b", "c"]) {
        let a = cell.inj(&party_row("a", "First Pending", Some("b")), "ea", "1", "upsert");
        let (correct, d) = (cell.bad("a", "Corrected", Some("c"), "ea", "1"), cell.inj(&party_row("d", "D1", None), "ed", "1", "upsert"));
        let reject = cell.bad("d", "D2", None, "ed", "1"); cell.up("e", None, "ee", "1");
        let accept = cell.bad("e", "E2", None, "ee", "1"); let (mut cell, _) = legacy_replay(cell, &[], &[&a, &d], &[&correct, &reject, &accept]);
        assert!(!cell.read().unresolved_quarantined_datasets(MAPPING, None).expect("quarantine").is_empty());
        for (id, decision) in [(&correct, AcceptSecondAsCorrection), (&reject, Reject), (&accept, AcceptFirst)] { cell.res(id, decision); }
        for id in [&a, &d] { assert!(!is_pend(cell.c.store(), id) && !cell.c.process_mapping_bundle(id).expect("retired inbox item")); }
        assert!(cell.read().unresolved_quarantined_datasets(MAPPING, None).expect("quarantine").is_empty());
        cell.refers("a", &["c"]); cell.equiv();
    }
    legacy_accept_first_exports_pending_capture_once() {
        for (case, attributed, retained_siblings, order) in [
            ("live siblings", false, 1, &[0, 1][..]),
            ("replayed siblings", false, 2, &[1, 2, 0]),
            ("replayed single", false, 0, &[0]),
            ("replayed attributed conflict", true, 1, &[1]),
        ] {
            let mut cell = Harness::new(referring); cell.seed(&["b"]);
            let first = cell.pending_first();
            let conflicts: Vec<_> = (0..=retained_siblings)
                .map(|index| cell.bad("a", &format!("Alternative {index}"), None, "e1", "1")).collect();
            let restore: Vec<_> = std::iter::once(first.as_str()).chain(conflicts[1..].iter().map(String::as_str)).collect(); let mut strip = restore.clone();
            if !attributed { strip.push(&conflicts[0]); }
            if case == "live siblings" {
                assert_ne!(conflicts[0], conflicts[1]);
                cell = without_attribution(cell, &strip);
            } else {
                let (replayed, seqs) = legacy_replay(cell, &strip, &restore, &[&conflicts[0]]);
                cell = replayed;
                if retained_siblings == 2 { assert_eq!(pend_cnt(&cell.export().0, seqs[0], &first), 0); }
            }
            let seqs: Vec<_> = order.iter().map(|&idx| cell.res(&conflicts[idx], AcceptFirst).commit_seq).collect();
            let (records, head) = cell.export(); let replayed = rebuild_mem(&records, &head);
            assert!(is_pend(&replayed, &first), "{case}");
            for (index, (&conflict, seq)) in order.iter().zip(seqs).enumerate() {
                if index < 2 { assert_eq!(pend_cnt(&records, seq, &first), usize::from(index == 0), "{case}"); }
                if index == 2 { assert_eq!(replayed.read().dispute_resolution(&conflicts[conflict]).expect("resolution").expect("resolved").commit_seq, seq); }
            }
        }
    }
    legacy_retirement_and_same_window_attribution_replay() {
        for (decision, attributed) in [(Reject, false), (AcceptSecondAsCorrection, false), (Reject, true)] {
            let mut cell = Harness::new(referring); cell.seed(if attributed { &["b"] } else { &["b", "c"] });
            let (first, conflict) = (cell.pending_first(), cell.bad("a", "Second", (!attributed).then_some("c"), "e1", "1"));
            let (mut cell, seqs) = legacy_replay(cell, &[&first, &conflict], &[&first], &[&conflict]);
            if attributed {
                cell = cell.reopen(|db| {
                    execute(db, "INSERT INTO _norn_source_evidence (observation_id, connection_id, captured_commit_seq) VALUES (?1,'conn.named',?2),(?1,'',-1)", params![&first, i64::try_from(seqs[0]).expect("legacy sequence")]);
                }).expect("reopen attributed conflict");
            }
            let (prior_conflict, resolved) = (attributed.then(|| cell.bad("a", "Prior", None, "e1", "1")), cell.res(&conflict, decision));
            let later_conflict = (!attributed).then(|| {
                assert!(!is_pend(cell.c.store(), &first));
                let id = cell.bad("a", "Third", None, "e1", "1"); cell.res(&id, Reject);
                id
            });
            let (records, head) = cell.export(); let replayed = rebuild_mem(&records, &head);
            assert_eq!(pend_cnt(&records, resolved.commit_seq, &first), 1); assert!(!is_pend(&replayed, &first));
            if let Some(id) = prior_conflict {
                let evidence = &records.iter().find(|r| r.receipt.body.commit_seq == resolved.commit_seq).expect("resolution record").source_evidence;
                assert!(evidence.iter().any(|e| e.observation_id == first && e.connection_id == "conn.named"));
                assert!(evidence.iter().any(|e| e.observation_id == first && e.connection_id.is_empty() && e.captured_commit_seq == -1)); assert!(is_pend(&replayed, &id));
            }
            if let Some(id) = later_conflict { assert!(replayed.read().dispute_resolution(&id).expect("resolution").is_some()); }
        }
    }
    dispute_resolution_requires_an_authorized_commit(cell: referring["b"]) {
        let (first, a) = (cell.inj(&party_row("a", "First Pending", Some("b")), "ea", "1", "upsert"), cell.bad("a", "A2", None, "ea", "1"));
        cell.up("d", None, "ed", "1"); let d = cell.bad("d", "D2", None, "ed", "1");
        let mut cell = cell.reopen(|db| { execute(db, "UPDATE _norn_inbox SET consumed_commit_seq=1 WHERE observation_id=?1", [&a]); }).expect("legacy consumed conflict");
        let event = norn_ir::runtime_object! { "op" => "dispute_resolved", "disputeId" => a.as_str(), "decision" => "reject", "actor" => "att", "reason" => "fg" };
        assert!(cell.c.attributed(vec![event.clone()], |host| norn_kernel::CellHost::commit(host, norn_kernel::CellCommit::empty())).is_err());
        let resolution = DisputeResolutionInput { dispute_id: d.clone(), decision: AcceptFirst, actor: "ops:ravi".into(), reason: "legitimate resolution".into() };
        assert!(cell.c.attributed(vec![event.clone()], |host| host.resolve_mapping_dispute(resolution)).is_err());
        let batch = norn_cell::CommitBatch { events: vec![event], ..batch(cell.c.store()) }; assert!(matches!(cell.c.store_mut().commit(&batch), Err(CellError::UnsupportedMappingProfile)));
        let reader = cell.read();
        for id in [&a, &d] { assert!(reader.dispute_resolution(id).expect("resolution").is_none()); }
        assert!(reader.pending_observation(&first).expect("inbox").is_some()); assert!(!reader.unresolved_quarantined_datasets(MAPPING, None).expect("quarantine").is_empty());
    }
    tampered_resolution_audit_fails_closed(h1: referring["b"]) {
        h1.up("a", Some("b"), "e1", "1");
        let cid = h1.inj(&prow("P-A", "a", "A2 Conflict", None), "e1", "1", "upsert"); assert!(cid.starts_with("mapping-conflict:"));
        let cn1 = h1.db();
        execute(&cn1, "INSERT INTO \"_norn_dispute_resolution\" (\"dispute_id\",\"decision\",\"actor\",\"reason\",\"commit_seq\",\"receipt_hash\") VALUES (?1,'accept-first','att','fg',1,'0000')", params![&cid]);
        let r = h1.read();
        assert!(r.authoritative_page(MAIN_WORLD, PARTY, None, 100).is_err() && r.unresolved_quarantined_datasets(MAPPING, None).is_err() && r.retained_source_conflicts().is_err() && r.dispute_resolution(&cid).is_err());
        corrupt(r.dispute_resolutions()); execute(&cn1, "UPDATE \"_norn_dispute_resolution\" SET \"commit_seq\"=-1 WHERE \"dispute_id\"=?1", params![&cid]);
        corrupt(h1.read().dispute_resolution(&cid)); execute(&cn1, "DELETE FROM \"_norn_dispute_resolution\" WHERE \"dispute_id\"=?1", params![&cid]);
        h1.res(&cid, AcceptFirst);
        execute(&cn1, "DELETE FROM \"_norn_dispute_resolution\" WHERE \"dispute_id\"=?1", params![&cid]);
        corrupt(h1.c.resolve_mapping_dispute(DisputeResolutionInput { dispute_id: cid, decision: Reject, actor: "ops@d".into(), reason: "r".into() }));
    }
    stale_delete_checks_consumed_source_history(cell: linkless) {
        let (landed, db) = (cell.up("a", None, "e2", "2"), cell.db());
        assert_eq!(query::<i64>(&db, "SELECT COUNT(*) FROM _norn_link_claim_frontier", []), 0);
        let seq: i64 = query(&db, "SELECT consumed_commit_seq FROM _norn_inbox WHERE observation_id=?1", [&landed]);
        execute(&db, "INSERT INTO _norn_dispute_resolution (dispute_id,decision,actor,reason,commit_seq,receipt_hash) VALUES ('mapping-conflict:forged','accept-first','att','fg',?1,'0000')", [seq]);
        let deletion = cell.inj(&party_row("a", "A v1", None), "edel", "1", "delete"); corrupt(cell.stale_del(&deletion));
        corrupt(cell.c.process_mapping_bundle(&deletion)); execute(&db, "DELETE FROM _norn_dispute_resolution WHERE dispute_id='mapping-conflict:forged'", []);
        rewrite_inbox(&cell.p, &landed, "\"source_version\":\"2\"", "\"source_version\":\"0\"");
        assert!(cell.stale_del(&deletion).expect("blocked by landed version"));
        let newer = cell.inj(&party_row("a", "A v3", None), "edel3", "3", "delete"); corrupt(cell.stale_del(&newer));
        hide_party(&cell, &landed);
        assert!(cell.stale_del(&deletion).expect("blocked by subject history"));
        let (mut cell, same) = (Harness::new(linkless), party_row("a", "Same", None)); cell.cap(&same, "e1", "1", "upsert", "p1");
        for (event, version, kind, candidate_event, candidate_version, candidate_kind) in [
            ("e2", "2", "upsert", "edel1", "1", "delete"),
            ("edel3", "3", "delete", "eup2", "2", "upsert"),
        ] {
            let landed = cell.cap(&same, event, version, kind, "p1");
            assert_eq!(query::<i64>(&cell.db(), "SELECT COUNT(*) FROM _norn_link_claim_frontier", []), 0);
            hide_party(&cell, &landed);
            let candidate = cell.inj(&same, candidate_event, candidate_version, candidate_kind); assert!(cell.stale_del(&candidate).expect("blocked by hidden inbox item"));
        }
    }
    tampered_live_frontier_fails_closed() {
        for cross_partition in [false, true] {
            let mut cell = Harness::new(referring); cell.seed(&["b", "c"]);
            let first = party_row("a", "A", Some("b"));
            let observation = if cross_partition {
                cell.cap(&first, "ea1", "1", "upsert", "p1");
                cell.cap(&first, "ea1", "1", "upsert", "p2")
            } else {
                cell.cap(&first, "ea5", "5", "upsert", "p1")
            };
            let capture = |cell: &mut Harness| cell.inj(&party_row("a", "A v2", Some("c")), "ea2", "2", "upsert");
            let mut incoming = cross_partition.then(|| capture(&mut cell));
            let edits: &[&str] = if cross_partition {
                &["UPDATE _norn_link_claim_frontier SET active=0", "DELETE FROM _norn_link_claim_frontier"]
            } else { &["UPDATE _norn_link_claim_frontier SET source_version='1'"] };
            for edit in edits {
                assert_eq!(execute(&cell.db(), &format!("{edit} WHERE observation_id=?1 AND role='refers'"), [&observation]), 1);
                let candidate = incoming.get_or_insert_with(|| capture(&mut cell));
                corrupt(cell.c.process_mapping_bundle(candidate)); cell.refers("a", &["b"]);
            }
        }
    }
    reopened_frontier_preserves_verbatim_link_evidence(h6: referring["b", "c"]) {
        let oa = h6.cap(&prow("P-Caf\u{00e9}", "a", "A NFD", Some("b")), "e1", "1", "upsert", "p1"); h6.refers("a", &["b"]);
        let cn6 = h6.db(); let cid6: String = query(&cn6, "SELECT \"claim_id\" FROM \"_norn_link_claim_frontier\" WHERE \"observation_id\"=?1", params![&oa]);
        let cty = norn_ir::mapping::OBSERVED_LINK_CLAIM_TYPE; let tbl = h6.c.store().model().tables(cty).expect("t")[0];
        let (ltbl, icol) = (tbl.table.clone(), norn_projections::sqlite_ddl::quote_identifier(norn_projections::sqlite_ddl::ID_COLUMN));
        let ecol = norn_projections::sqlite_ddl::quote_identifier(tbl.columns.iter().find(|c| c.property.as_str() == "evidence").and_then(|c| c.column.as_deref()).expect("e"));
        let nfc: String = cn6.query_row(&format!("SELECT {ecol} FROM \"{ltbl}\" WHERE {icol}=?1"), params![&cid6], |r| r.get(0)).expect("e");
        let nfd = nfc.replace("P-Caf\u{00e9}", "P-Cafe\u{0301}"); assert_eq!(cn6.execute(&format!("UPDATE \"{ltbl}\" SET {ecol}=?1 WHERE {icol}=?2"), params![&nfd, &cid6]).expect("u"), 1);
        let live_j = serde_json::to_string(&h6.read().object(MAIN_WORLD, cty, &cid6).expect("r").expect("l").values).expect("j");
        let snap_j: String = query(&cn6, "SELECT \"snapshot\" FROM \"_norn_fact_values\" WHERE \"object_type\"=?1 AND \"id\"=?2", params![cty, &cid6]);
        assert!(live_j.contains("P-Cafe\u{0301}") && !live_j.contains("P-Caf\u{00e9}") && snap_j.contains("P-Caf\u{00e9}") && !snap_j.contains("P-Cafe\u{0301}"));
        let mut h6 = h6.reopen(|db| { execute(db, "DELETE FROM _norn_link_claim_frontier", []); }).expect("heal frontier");
        let healed: String = query(&cn6, "SELECT \"claim_json\" FROM \"_norn_link_claim_frontier\" WHERE \"claim_id\"=?1", params![&cid6]);
        assert!(healed.contains("P-Cafe\u{0301}") && !healed.contains("P-Caf\u{00e9}"));
        h6.cap(&prow("P-ASCII", "a", "A P2", Some("c")), "e2", "1", "upsert", "p2"); h6.refers("a", &["b", "c"]);
        h6.equiv();
        assert_eq!(cn6.execute(&format!("DELETE FROM \"{ltbl}\" WHERE {icol}=?1"), params![&cid6]).expect("d"), 1); corrupt(h6.read().verify_frontier_equivalence());
    }
    altering_zero_write_delete_evidence_fails_on_open(h7: referring["b"]) {
        let od = h7.cap(&prow("P-caf\u{00e9}", "cafe", "Cafe", None), "ed3", "3", "delete", "p1");
        assert!(matches!(h7.reopen(|db| {
            assert_eq!(execute(db, "UPDATE _norn_inbox SET observed=replace(observed,'P-caf\u{00e9}','P-cafe\u{0301}') WHERE observation_id=?1", [&od]), 1);
            execute(db, "DELETE FROM _norn_link_claim_frontier", []);
        }), Err(CellError::LedgerCorrupt { .. })));
    }
    patch_preserves_observed_link_when_older_delete_is_blocked() {
        for corr in [false, true] {
            let mut h = Harness::new(referring_patch);
            for (r, e, v) in [(&prow("P-B", "b", "B", None), "eb", "1"), (&prow("P-A", "a", "A v1", Some("b")), "ea1", "1"), (&patch_row("A v3 patched"), "ea3", "3")] { h.land(&h.patch(r, e, v, "upsert")); }
            assert_eq!(h.db().query_row("SELECT \"source_version\" FROM \"_norn_link_claim_frontier\" WHERE \"source_key\"='demo/party/a' AND \"role\"='refers' AND \"active\"=1", [], |r| r.get::<_, String>(0)).expect("v"), "1");
            let dr = patch_row("A v2");
            if corr {
                let (id, ins) = h.inject(&h.patch(&dr, "ea1", "2", "delete")); assert!(ins && id.starts_with("mapping-conflict:"));
                h.res(&id, AcceptSecondAsCorrection); assert_eq!(h.qcount(), 0);
            } else {
                h.land(&h.patch(&dr, "eadel2", "2", "delete"));
            }
            h.refers("a", &["b"]); assert!(h.name("a").as_deref() == Some("A v3 patched") && h.op("observed_delete_superseded"));
            h.equiv();
        }
    }
    delete_before_create_and_physical_remove_block_stale_upserts(h8: referring["b", "c"]) {
        let row = prow("P-A", "a", "A", None); h8.inj(&row, "ed3", "3", "upsert");
        let od3 = h8.inj(&row, "ed3", "3", "delete"); h8.res(&od3, AcceptSecondAsCorrection);
        assert!(h8.name("a").is_none());
        for (id, edge, event, expect_landed) in [("other", None, "ed3", true), ("a", Some("b"), "eu2", false)] { h8.up(id, edge, event, "2"); assert_eq!(h8.name(id).is_some(), expect_landed); }
        h8.refers("a", &[]); h8.cap(&prow("P-A", "a", "A fresh v4", Some("c")), "eu4", "4", "upsert", "p1");
        assert_eq!(h8.name("a").as_deref(), Some("A fresh v4"));
        h8.refers("a", &["c"]); hide_party(&h8, &od3);
        let v1_id = h8.inj(&prow("P-A", "a", "A v1", Some("b")), "eu1", "1", "upsert"); corrupt(h8.c.process_mapping_bundle(&v1_id));
        assert!(matches!(h8.reopen(|_| {}), Err(CellError::LedgerCorrupt { .. })));
        let mut h9 = Harness::new(linkless); h9.up("a", None, "e1", "1");
        let delete = norn_kernel::FactWrite { key: FactKey::new(PARTY, party_key("a")), expected: norn_kernel::FactVersion(1), mutation: norn_kernel::FactMutation::Delete };
        norn_kernel::CellHost::commit(&mut h9.c, norn_kernel::CellCommit { writes: vec![delete], ..norn_kernel::CellCommit::empty() }).expect("physical deletion");
        assert!(h9.name("a").is_none() && h9.read().version(MAIN_WORLD, PARTY, &party_key("a")).expect("v") > 0);
        h9.del("a", "ed3", "3", "p1"); h9.up("a", None, "eu2", "2");
        assert!(h9.name("a").is_none());
    }
    tombstone_models_admit_deletes_and_legacy_models_report_missing_type() {
        let dir = tempfile::tempdir().expect("model directory"); let (p1, mut arts) = (dir.path().join("admitted_del.sqlite"), mapped_cell::fixture_artifacts());
        referring(&mut arts);
        arts.sort_by(|a, b| a.artifact_id.cmp(&b.artifact_id));
        let defs = norn_cell::AdmittedDefinitions::from_envelopes(&arts).expect("d"); assert!(defs.model().has_type(TOMBSTONE_TY));
        let mut ha = Harness { dir: None, c: wrap(install_defs(&p1, defs.model(), &arts, "admitted-del")), p: p1.clone() }; ha.seed(&["b"]);
        ha.up("a", Some("b"), "ea1", "1"); ha.refers("a", &["b"]);
        ha.del("a", "ea2", "2", "p1"); ha.refers("a", &[]);
        assert!(ha.tomb(PARTY, &party_key("a")));
        let reopened = ha.reopen(|_| {}).expect("reopen admitted model"); reopened.equiv();
        assert!(reopened.tomb(PARTY, &party_key("a")));
        let (p2, mut larts) = (dir.path().join("legacy_no_ts.sqlite"), mapped_cell::fixture_artifacts());
        edit_art(&mut larts, MAPPING, |a| { mapping(a, "order")["lifecycles"][0]["onDelete"] = json!("cancelled"); });
        larts.sort_by(|a, b| a.artifact_id.cmp(&b.artifact_id));
        let payloads: Vec<_> = larts.iter().map(|art| serde_json::to_value(art).expect("artifact")).collect();
        let types = payload_values(&payloads, "objectType").into_iter().chain(norn_cell::kernel_record_types()).collect::<Vec<_>>();
        let properties: Vec<_> = payload_values::<Vec<norn_ir::PropertyTypeDef>>(&payloads, "propertyTypes").into_iter().flatten().collect();
        let lm = Model::from_definitions_with_interfaces(&types, &properties, &payload_values(&payloads, "interface"))
            .expect("legacy layout").with_governing_laws(&larts).expect("legacy laws"); assert!(!lm.has_type(TOMBSTONE_TY));
        drop(install_defs(&p2, &lm, &larts, "legacy-no-ts"));
        let mut hl = Harness::open(p2, lm); let abs_id = hl.inj(&prow("P-ABSENT", "absent", "Abs", None), "e-abs", "1", "delete");
        assert!(hl.c.process_mapping_bundle(&abs_id).expect("a"));
        let snap = snapshot(); let orow = snap.iter().find(|r| r["dataset"] == "Sales Order Item").expect("o");
        let okey = orow["record"]["custom_norn_ref"].as_str().expect("k"); hl.cap(orow, "eo1", "1", "upsert", "p1");
        hl.cap(orow, "eo2", "2", "delete", "p1"); assert_eq!(hl.read().object(MAIN_WORLD, ORDER_LINE, okey).expect("r").expect("s").values.get("status").and_then(RuntimeValue::as_str), Some("cancelled"));
        let live = prow("P-LIVE", "live", "Live", None); hl.cap(&live, "ep1", "1", "upsert", "p1");
        let did = hl.inj(&live, "ep2", "2", "delete"); assert!(matches!(hl.c.process_mapping_bundle(&did).expect_err("f"), CellError::UnknownObjectType(ref ty) if ty == TOMBSTONE_TY));
    }
}
