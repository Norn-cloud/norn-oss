use super::super::common::{SeededStore, open_unsynced_store};
use super::{
    storage::{CountedEngine, WriteCounter},
    *,
};
use crate::hegel_support::{assert_hegel, draw, gs};
use norn_cell::MappingConflict;
use norn_cell::mapping_bundle::{MappingBundle, MappingInput};
use norn_cell::{Consumption, SqliteCell};
use norn_ir::canonical::{HashProfile, canonical_json_of};
use norn_ir::provenance::UtcTimestamp;
use norn_ir::runtime::{decode as rdec, encode as renc};
use norn_ir::{
    ActionRoot, ArtifactEnvelope, DataQualityFinding, DataQualityFindingStatus as FStatus,
    DataQualityRuleRef, DataQualitySeverity as FSev, FactRef, InstanceProvenance,
    ResourceLimitProfile, RuntimeObject, runtime_object,
};
use norn_kernel::cell_host::JsonObject;
use norn_kernel::snapshot_observe::{
    ObservationCommitRefusal, ObservedSnapshot, commit_observed_snapshot,
};
use norn_kernel::{
    ACTION_CALL_TYPE, ActionAuthorizer, ActionAuthzRequest, ActionCall, ActionDenial,
    ActionReadAuthzRequest, ActionReadTypeAuthzRequest, ActionRefusal, BoundedFact, CellCommit,
    CellHost, Command, CommitError, CommitReceipt, DecisionRefusal, DecisionTurn, DueTimer,
    FactEvent, FactExpectation, FactKey, FactMutation, FactState, FactVersion, FactWrite, LinkKey,
    LinkState, LogicalTime, ObservationEvent, ObservationId, Observed, Performed,
    PredicateActionRead, PredicateObject, PredicateQuery, PredicateReadExpectation,
    PredicateReadMember, Provenance, TypeCatalog, World, commit_action, load_slice,
};
use serde_json::{from_str, from_value};

const MEAS: &str = "quality.Measurement";
const MID: &str = "MEAS-1";
const T0: u64 = 1_793_527_260_000;
const CM: &str = "(SELECT \"commit_seq\" FROM \"_norn_definition_version\" WHERE \"version\" = ?V)";
type QCell = SqliteCell<ObservationEvent, RuntimeObject, RuntimeObject>;
type FCell = SqliteCell<FactEvent, JsonObject, JsonObject>;
type Delivery = Observed<Value>;

#[rustfmt::skip]
mod helpers {
    use super::*;
    pub fn qc(s: HostStore) -> QCell { QCell::new(s, SCOPE, |_| BTreeMap::new()).expect("h") }
    pub fn ost(p: &Path, m: Model) -> HostStore { HostStore::open(p, m, StoreOptions::default()).expect("o") }
    pub fn vj(s: &str) -> Value { Value::from_json_text(s).expect("v") }
    pub fn mk(id: &str) -> FactKey { FactKey::new(MEAS, id) }
    pub fn sraw(r: &mut Delivery, k: &str, v: Value) { r.input.as_object_mut().expect("r").insert(k.into(), v); }
    pub fn assert_hegel(n: u64, f: impl Fn(hegel::TestCase) + Send + Sync + 'static) { hegel::Hegel::new(f).settings(hegel::Settings::new().test_cases(n).derandomize(true).database(None)).run(); }
    pub fn fnd(st: &HostStore, id: &str) -> Vec<DataQualityFinding> { st.read().observation_findings(MAIN_WORLD, MEAS, id).expect("f") }
    pub fn auth(st: &HostStore, id: &str) -> Option<norn_cell::read::ObjectRecord> { st.read().authoritative_object(MAIN_WORLD, MEAS, id).expect("a") }
    pub fn pg(st: &HostStore, w: &str) -> crate::AuthoritativePage { st.read().authoritative_page(w, MEAS, None, 10).expect("p") }
    pub fn pend<E: SqlEngine>(st: &HostStore<E>) -> Vec<norn_cell::read::PendingObservation> { st.read().pending_observations().expect("q") }
    pub fn fstr<'a>(v: &'a Value, k: &str) -> Option<&'a str> { v.get("fact").and_then(|f| f.get(k)).and_then(Value::as_str) }
    pub fn fevs(st: &HostStore) -> Vec<norn_cell::read::LedgerEntry> { st.read().ledger_page(0, 200).expect("l").into_iter().filter(|e| e.event.get("op").and_then(Value::as_str) == Some("data_quality_finding")).collect() }
    pub fn inst(st: &mut HostStore, tag: &str, ts: u64, m: Model, arts: &[ArtifactEnvelope], prev: Option<u64>) { let mut i = install_input(tag, ts, &m); i.canonical_set = String::from_utf8(canonical_json_of(arts).expect("c")).expect("u"); st.install_definitions(m, i, prev, SCOPE).expect("i"); }
    pub fn fw_p(id: &str, v: u64, p: &str) -> FactWrite { FactWrite { key: mk(id), expected: FactVersion(v), mutation: FactMutation::Put { values: [("purity".into(), vj(p))].into() } } }
    pub fn binp() -> MappingInput { MappingInput { mapping: "quality.mapping".into(), dataset: "Rows".into(), connector_instance: "demo".into(), partition: "measurements".into(), recorded_at: UtcTimestamp("2026-11-01T10:01:00Z".into()) } }
    pub fn bsrc(name: &str, purity: &str, src: &str) -> Delivery { let mut r = braw(name, purity); sraw(&mut r, "source_id", Value::from(src)); r }
    pub fn pbundle(st: &HostStore) -> (Delivery, MappingBundle) { let q = pend(st); assert_eq!(q.len(), 1); let o: Delivery = rdec(&q[0].observed).expect("o"); (o.clone(), rdec(&o.input).expect("b")) }
    pub fn inj(st: &mut HostStore, r: &Delivery, i: &MappingInput) -> (String, bool) { st.inject_mapping_bundle(r, i).expect("i") }
    pub fn perr(c: &mut QCell, id: &str) -> &'static str { etag(&c.process_mapping_bundle(id).expect_err("e")) }
    pub fn inj_proc(p: &Path, mut st: HostStore, raw: &Delivery, inp: &MappingInput) -> (HostStore, String) { let (id, _) = inj(&mut st, raw, inp); let m = st.model().clone(); let mut c = qc(st); assert!(c.process_mapping_bundle(&id).expect("p")); drop(c); (ost(p, m), id) }
    pub fn cstore(p: &Path, m: Model, ctr: &WriteCounter) -> HostStore<CountedEngine> { HostStore::from_engine(CountedEngine { inner: NativeEngine::open(p, StoreOptions::default()).expect("e"), counter: ctr.clone() }, m).expect("s") }
    pub fn prov(st: &HostStore, w: &str, f: &FactRef, b: u64, ok: bool) -> Result<Option<crate::source_provenance::InstanceSourceProvenance>, CellError> { let lim = ReactiveLimits { max_scan: 100, max_candidate_bytes_per_commit: b, ..ReactiveLimits::from_profile(&ResourceLimitProfile::norn_limits_v1()) }; st.read().instance_source_provenance(w, f, &mut DecodeBudget::new(&lim), |_| Ok(ok)) }
    #[allow(clippy::wildcard_enum_match_arm, reason = "test classifier")]
    pub fn etag(e: &CellError) -> &'static str {
        match e {
            CellError::MappingBundleMismatch => "mismatch", CellError::UnsupportedMappingProfile => "unsupported",
            CellError::SourceIdentityDisputed => "disputed", CellError::SourceDisputeWorldUnqualified => "unqualified",
            CellError::SourceEvidenceChanged => "changed", CellError::LegacyLawSnapshot => "legacy",
            CellError::UnpinnedFinding => "unpinned", CellError::ComputeRefused(c) => c,
            CellError::UnknownLink { .. } => "unknown_link", _ => "other",
        }
    }
    pub fn braw(name: &str, purity: &str) -> Delivery {
        let pay = vj(&format!(r#"{{"name":"{name}","purity":{purity}}}"#));
        let h = HashProfile::Norn1.hash_json(serde_json::to_string(&pay).expect("j")).expect("h");
        Observed { id: ObservationId("delivery".into()), provenance: Provenance { source: "synthetic-erpnext".into(), source_id: name.into(), mapping_version: "pipeline/1".into(), observed_at: LogicalTime::from_millis(T0) }, input: runtime_object! {"contract"=>"norn.raw_observation/v1","source"=>"synthetic-erpnext","source_id"=>name,"event_id"=>"1","source_version"=>"1","pipeline_version"=>"pipeline/1","kind"=>"upsert","extracted_at"=>T0,"payload"=>pay,"payload_digest"=>h} }
    }
    pub fn purity_expr(hi: &str) -> serde_json::Value {
        from_str(&format!(r#"{{"params":[],"body":{{"lets":[{{"id":0,"ty":{{"kind":"decimal","scale":6,"lo":"-79228162514264337593543.950335","hi":"79228162514264337593543.950335"}},"op":{{"kind":"read","path":{{"alias":"self","property":"purity"}}}}}},{{"id":1,"ty":{{"kind":"decimal","scale":6,"lo":"0.000000","hi":"0.000000"}},"op":{{"kind":"const","value":{{"kind":"decimal","value":"0.000000"}}}}}},{{"id":2,"ty":{{"kind":"bool"}},"op":{{"kind":"bin","fun":"ge","lhs":0,"rhs":1}}}},{{"id":3,"ty":{{"kind":"decimal","scale":6,"lo":"{hi}","hi":"{hi}"}},"op":{{"kind":"const","value":{{"kind":"decimal","value":"{hi}"}}}}}},{{"id":4,"ty":{{"kind":"bool"}},"op":{{"kind":"bin","fun":"le","lhs":0,"rhs":3}}}},{{"id":5,"ty":{{"kind":"bool"}},"op":{{"kind":"bin","fun":"and","lhs":2,"rhs":4}}}}],"result":5}}}}"#)).expect("law")
    }
    pub fn purity_host(path: &Path, warn: bool) -> QCell {
        static SEEDS: [OnceLock<SeededStore>; 2] = [const { OnceLock::new() }; 2];
        let sev = if warn { "warning" } else { "error" };
        qc(SEEDS[usize::from(warn)].get_or_init(|| SeededStore::capture(|p| {
            let obj: serde_json::Value = from_str(r#"{"name":"quality.Measurement","properties":[{"id":"purity","type":{"kind":"decimal","scale":6}}]}"#).expect("o");
            let arts: Vec<ArtifactEnvelope> = from_value(json!([
                {"irVersion":"0.1","artifactId":"quality.Measurement.entity","kind":"entity","namespace":"quality","name":"Measurement","version":"0.1.0","lifecycle":"draft","scope":{"orgId":"org_demo","environmentId":"dev"},"dependencies":[],"provenance":{"source":"authoring_sdk"},"payload":{"entityVersion":"2.0","objectType":obj}},
                {"irVersion":"0.1","artifactId":"quality.purity.law","kind":"law","namespace":"quality","name":"purity","version":"0.1.0","lifecycle":"draft","scope":{"orgId":"org_demo","environmentId":"dev"},"dependencies":[{"artifactId":"quality.Measurement.entity","kind":"entity","version":"0.1.0","required":true}],"provenance":{"source":"authoring_sdk"},"payload":{"lawVersion":"0.1","id":"purity_in_range","owner":"quality.controls","severity":sev,"rationale":"Purity must be within zero and one","provenance":{"source":"authoring_sdk"},"subject":MEAS,"scope":{"root":{"kind":"entity","id":MEAS},"objectTypes":[MEAS]},"modality":{"kind":"always"},"response":{"kind":"predicate","expression":purity_expr("1.000000")}}}
            ])).expect("a");
            assert_eq!(norn_checker::check_artifact_set(&arts, &norn_checker::EntityArtifactSetContext { registry: &std::collections::BTreeSet::new(), base: &[], tenant: None }), []);
            let m = Model::from_definitions(&[from_value(obj).expect("o")], &[]).expect("m").with_governing_laws(&arts).expect("l");
            let mut st = ost(p, m.clone());
            inst(&mut st, "quality", T0, m, &arts, Some(0));
            st
        })).open_unsynced(path))
    }
    pub fn capture(cell: &mut QCell, del: &str, purity: &str, retry: bool) {
        let vals = BTreeMap::from([("purity".into(), vj(purity))]);
        let prov: InstanceProvenance = from_str(r#"{"source":{"system":"synthetic-erpnext","record":"Stock Entry Measurement/MEAS-1"},"mappingVersion":"synthetic.measurements@1","recordedAt":"2026-11-01T10:01:00Z","sourceFields":["purity"]}"#).expect("p");
        let obs = Observed { id: ObservationId(del.into()), provenance: Provenance { source: "synthetic-erpnext".into(), source_id: "Stock Entry Measurement/MEAS-1".into(), observed_at: cell.now(), mapping_version: "synthetic.measurements@1".into() }, input: BTreeMap::from([("values".into(), Value::Object(vals.clone())), ("provenance".into(), renc(&prov).expect("e"))]) };
        assert!(cell.inject(&obs).expect("c") && !cell.inject(&obs).expect("d"));
        let pd = cell.observe().expect("o").expect("p");
        let m = cell.owner().model().clone();
        let cat = TypeCatalog::new(m.object_types()).with_governing_laws(m.law_artifacts());
        let key = mk(MID);
        let sl = load_slice(cell, [key.clone()]).expect("s");
        let turn = DecisionTurn { id: del.into(), now: cell.now(), world: World::Main, consumes: Some(pd.consumed()) };
        let snap = ObservedSnapshot { key: &key, values: &vals, lifecycles: &[], provenance: &prov };
        commit_observed_snapshot(cell, &cat, &sl, &turn, snap).expect("cap");
        if retry { assert!(matches!(commit_observed_snapshot(cell, &cat, &sl, &turn, snap), Err(ObservationCommitRefusal::Commit(CommitError::NotPending { .. })))); }
    }
    pub fn bundle_store(path: &Path) -> HostStore {
        static SEED: OnceLock<SeededStore> = OnceLock::new();
        SEED.get_or_init(|| SeededStore::capture(|p| {
            let c = purity_host(p, false);
            let prev = c.owner().defs(None).expect("d");
            let mut arts: Vec<ArtifactEnvelope> = from_str(&prev.canonical_set).expect("a");
            let mut ent = serde_json::to_value(&arts[0]).expect("e");
            ent["payload"]["objectType"]["implements"] = json!(["quality.Measured"]);
            ent["dependencies"] = from_str(r#"[{"artifactId":"quality.Measured.interface","kind":"entity","version":"0.1.0","required":true}]"#).expect("d");
            arts[0] = from_value(ent.clone()).expect("e");
            let iface: serde_json::Value = from_str(r#"{"name":"quality.Measured","properties":[{"id":"purity","type":{"kind":"decimal","scale":6}}]}"#).expect("i");
            ent["dependencies"] = json!([]); ent["artifactId"] = json!("quality.Measured.interface"); ent["payload"] = json!({"entityVersion":"2.0","interface":iface});
            arts.push(from_value(ent).expect("i"));
            let mut src: serde_json::Value = from_str(include_str!("../../../../fixtures/ir/synthetic-contact.source_schema.json")).expect("s");
            src["artifactId"] = json!("quality.source"); src["payload"]["source"] = json!({"system":"synthetic-erpnext","instance":"demo"});
            src["payload"]["fields"] = from_str(r#"[{"dataset":"Rows","name":"name","ordinal":0,"nativeType":"text","typeCandidate":{"type":"string","origin":"declared"},"required":true},{"dataset":"Rows","name":"purity","ordinal":1,"nativeType":"decimal","typeCandidate":{"type":"decimal","origin":"declared"},"required":true}]"#).expect("f");
            let senv: ArtifactEnvelope = from_value(src).expect("s");
            let mut map: serde_json::Value = from_str(include_str!("../../../../fixtures/ir/synthetic-rows.mapping.json")).expect("m");
            map["artifactId"] = json!("quality.mapping");
            map["dependencies"] = from_str(r#"[{"artifactId":"quality.source","kind":"source_schema","version":"1.0.0","required":true},{"artifactId":"quality.Measurement.entity","kind":"entity","version":"0.1.0","required":true},{"artifactId":"quality.Measured.interface","kind":"entity","version":"0.1.0","required":true}]"#).expect("d");
            map["payload"]["source"] = json!({"schemaId":"quality.source","version":"1.0.0","sha256":norn_checker::ArtifactRef::of(&senv).expect("p").sha256});
            map["payload"]["interfaces"] = json!(["quality.Measured.interface"]);
            map["payload"]["maps"] = from_str(r#"[{"id":"measurement","source":{"dataset":"Rows"},"target":{"entity":"quality.Measurement.entity","interface":"quality.Measured.interface"},"subject":"input.name","sourceRecord":"input.name","properties":[{"property":"purity","value":"input.purity"}]}]"#).expect("m");
            arts.push(senv);
            let mut alt = map.clone(); alt["artifactId"] = json!("quality.alternate"); alt["payload"]["maps"][0]["subject"] = json!("input.name + '-ALT'");
            arts.extend([from_value(alt).expect("a"), from_value(map).expect("m")]);
            let obj = serde_json::to_value(&arts[0]).expect("o")["payload"]["objectType"].clone();
            let m = Model::from_definitions_with_interfaces(&[from_value(obj).expect("o"), norn_cell::observed_tombstone_record_type()], &[], &[from_value(iface).expect("i")]).expect("m").with_governing_laws(&arts).expect("l");
            let old = c.owner().model().clone(); drop(c);
            let mut st = ost(p, old);
            inst(&mut st, "bundle", prev.installed_at.saturating_add(1), m, &arts, Some(prev.version));
            st
        })).open(path)
    }
}
use helpers::*;

#[rustfmt::skip]
#[test]
fn obs_recovery_upgrade_idempotent_cutoff_and_legacy_candidates() {
    assert_hegel(4, |tc| {
        let fraction = draw(&tc, 1u32..80);
        let (seed, orig_id) = SeededStore::capture_with(|p| {
            let mut c = purity_host(p, false);
            capture(&mut c, "original", "1.20", true);
            let orig = fnd(c.owner(), MID)[0].id.clone();
            let prev = c.owner().defs(None).expect("d");
            let mut arts: Vec<ArtifactEnvelope> = from_str(&prev.canonical_set).expect("a");
            let mut snap = c.owner().model().definitions_snapshot();
            let mut law = serde_json::to_value(&arts[1]).expect("l");
            law["version"] = json!("0.2.0");
        law["payload"]["response"]["expression"] = purity_expr("0.500000");
            arts[1] = from_value(law).expect("l");
            snap.law_artifacts = vec![arts[1].clone()];
            let (m, old) = (Model::from_snapshot(&snap).expect("m"), c.owner().model().clone());
            drop(c);
            let mut st = ost(p, old);
            inst(&mut st, "tight", prev.installed_at.saturating_add(1), m, &arts, Some(prev.version));
            let mut c = qc(st);
            capture(&mut c, "still-bad", &format!("1.{fraction:02}"), true);
            assert!(fnd(c.owner(), MID).iter().all(|f| f.status == FStatus::Open));
            (c.into_store(), orig)
        });
        assert_hegel(16, move |tc| {
            let frac = tc.draw(gs::integers::<u16>().min_value(501).max_value(999));
            let d = tempfile::tempdir().expect("d");
            let p = d.path().join("up.sqlite");
            let mut c = qc(seed.open(&p));
            capture(&mut c, "old-ok", &format!("0.{frac:03}"), true);
            let fs = fnd(c.owner(), MID);
            assert_eq!(fs.iter().find(|f| f.id == orig_id).expect("o").status, FStatus::Resolved);
            assert!(fs.iter().any(|f| f.status == FStatus::Open) && auth(c.owner(), MID).is_none());
            capture(&mut c, "both-ok", "0.40", true);
            assert!(fnd(c.owner(), MID).iter().all(|f| f.status == FStatus::Resolved));
            assert!(auth(c.owner(), MID).is_some());
            let ev = fevs(c.owner()).into_iter().find(|e| fstr(&e.event, "id") == Some(&orig_id)).expect("ev");
            assert_eq!(fstr(&ev.event, "status"), Some("open"));
            let sql = format!("UPDATE {} SET {} = {} + 1", quote_identifier("o:quality.Measurement"), quote_identifier(VERSION_COLUMN), quote_identifier(VERSION_COLUMN));
            NativeEngine::open(&p, StoreOptions::default()).expect("e").execute(&sql, &[]).expect("t");
            assert!(c.owner().read().observation_findings(MAIN_WORLD, MEAS, MID).is_err());
        });

        let dir = tempfile::tempdir().expect("d");
        let path = dir.path().join("cut.sqlite");
        let mut cell = purity_host(&path, false);
        capture(&mut cell, "init", "1.20", true);
        let (model, ev) = (cell.owner().model().clone(), fevs(cell.owner())[0].event.clone());
        let orig: DataQualityFinding = rdec(ev.get("fact").expect("f")).expect("d");
        let rule = DataQualityRuleRef::Builtin { id: "test.capture.retry".into(), version: "1".into() };
        let finding = DataQualityFinding::v2(rule, orig.subjects, orig.severity, orig.message, orig.outcome, orig.provenance, orig.first_seen, orig.last_seen, orig.status).expect("f").with_evidence_digest(orig.evidence_digest.expect("d")).expect("id");
        drop(cell);
        let mut st = ost(&path, model);
        let fact = renc(&finding).expect("e");
        st.inject("retry-prod", &fact).expect("i");
        let batch = CommitBatch {
            world: MAIN_WORLD.into(), scope: SCOPE.into(), logical_time: st.read().clock_floor().expect("c"),
            idempotency_key: Some("f-req".into()), consumes: Some(Consumption::Observation { observation_id: "retry-prod".into() }),
            events: vec![runtime_object! {"op"=>"data_quality_finding","fact"=>fact}], ..CommitBatch::default()
        };
        assert!(matches!(st.commit(&batch).expect("1"), CommitOutcome::Committed(_)));
        assert!(matches!(st.commit(&batch).expect("2"), CommitOutcome::Replayed(_)));
        assert_eq!(fevs(&st).iter().filter(|e| fstr(&e.event, "id") == Some(&finding.id)).count(), 1);

        let lp = dir.path().join("leg.sqlite");
        let mut lst = ost(&lp, purity_host(&lp, false).owner().model().clone());
        for i in 0..65 {
            let cb = CommitBatch { world: MAIN_WORLD.into(), scope: SCOPE.into(), logical_time: lst.read().clock_floor().expect("c"), idempotency_key: Some(format!("l-{i}")), events: vec![ev.clone()], ..CommitBatch::default() };
            lst.commit(&cb).expect("l");
        }
        let mut lc = qc(lst);
        capture(&mut lc, "first", "1.20", true);
        capture(&mut lc, "redel", "1.20", true);
        let rd = lc.owner().read();
        let vcnt = fevs(lc.owner()).iter().filter(|e| rd.verified_history_event(e).expect("p").is_some()).count();
        assert_eq!((vcnt, fnd(lc.owner(), MID).len()), (1, 1));
        assert!(rd.object(MAIN_WORLD, MEAS, MID).expect("o").is_some());
    });
}

#[rustfmt::skip]
#[test]
fn mapping_bundle_identity_replay_mode_tamper_and_plan_parity() {
    assert_hegel(20, |tc| {
        let sfx = tc.draw(gs::integers::<u16>());
        let frac = tc.draw(gs::integers::<u16>().min_value(1).max_value(999));
        let dels = tc.draw(gs::integers::<usize>().min_value(2).max_value(4));
        let d = tempfile::tempdir().expect("d");
        let mut st = bundle_store(&d.path().join("b.sqlite"));
        let (raw, inp) = (braw(&format!("M{sfx}"), &format!("1.{frac:03}")), binp());
        let (id, ins) = inj(&mut st, &raw, &inp);
        assert!(ins);
        for k in 1..dels {
            let mut rd = raw.clone();
            rd.id.0 = format!("l-{k}");
            rd.provenance.observed_at = LogicalTime::from_millis(u64::try_from(k).expect("u"));
            assert_eq!(inj(&mut st, &rd, &inp), (id.clone(), false));
        }
        let (_, b) = pbundle(&st);
        assert!(b.raw == raw.input && b.records.len() == 1);
        st.read().recheck_mapping_bundle(&b).expect("ok");
        let (mut u, mut a) = (b.clone(), b);
        u.definitions_version = u64::MAX;
        a.records.clear();
        assert_eq!(etag(&st.read().recheck_mapping_bundle(&u).expect_err("u")), "mismatch");
        assert_eq!(etag(&st.read().recheck_mapping_bundle(&a).expect_err("a")), "mismatch");
        let mut ch = inp;
        ch.partition.push('x');
        assert_ne!(inj(&mut st, &raw, &ch).0, id);
    });

    let dir = tempfile::tempdir().expect("d");
    let path = dir.path().join("m.sqlite");
    let mut st = bundle_store(&path);
    let (raw, inp, model) = (braw(MID, "1.20"), binp(), st.model().clone());
    for idx in 0..4 {
        let (id, ins) = inj(&mut st, &raw, &inp);
        let mut cell = qc(st);
        assert_eq!((ins, cell.process_mapping_bundle(&id).expect("p")), (idx == 0, idx == 0));
        assert!(fnd(cell.owner(), MID).len() == 1 && auth(cell.owner(), MID).is_none());
        assert!(cell.owner().obj(MAIN_WORLD, MEAS, MID).is_some() && fevs(cell.owner()).len() == 1);
        drop(cell);
        st = ost(&path, model.clone());
    }

    for del in [false, true] {
        let mut st = bundle_store(&dir.path().join(format!("md-{del}.sqlite")));
        let mut deliv = braw(MID, if del { "1.20" } else { "\"invalid decimal\"" });
        if del { sraw(&mut deliv, "kind", Value::from("delete")); }
        let (id, _) = inj(&mut st, &deliv, &binp());
        if !del {
            let (_, bdl) = pbundle(&st);
            assert!(bdl.raw == deliv.input && bdl.records.is_empty() && !bdl.diagnostics.is_empty());
            assert!(bdl.diagnostics.iter().all(|dg| ["code", "span", "severity"].iter().all(|f| dg.get(f).is_some())));
            st.read().recheck_mapping_bundle(&bdl).expect("r");
        }
        let bef = st.read().dump().expect("d");
        let mut cell = qc(st);
        if del { assert!(cell.process_mapping_bundle(&id).expect("ok")); }
        else { assert_eq!(perr(&mut cell, &id), "unsupported"); assert_eq!(cell.owner().read().dump().expect("a"), bef); }
        assert_eq!(pend(cell.owner()).len(), usize::from(!del));
    }
}

#[rustfmt::skip]
#[test]
fn mapping_bundle_tamper_and_plan_parity() {
    assert_hegel(4, |tc| {
        let fraction = draw(&tc, 1u32..80);
        let dir = tempfile::tempdir().expect("d");
        for alt_out in [false, true] {
            let mut st = bundle_store(&dir.path().join(format!("s-{alt_out}.sqlite")));
            let (id, _) = inj(&mut st, &braw(MID, "1.20"), &binp());
            let (mut obs, mut bdl) = pbundle(&st);
            obs.id.0 = "other-del".into();
            let req = if alt_out {
                bdl.records[0].invocations[0].input.insert("purity".into(), vj(&format!("0.{fraction:02}")));
                obs.input = renc(&bdl).expect("e");
                "other-del"
            } else {
                st = bundle_store(&dir.path().join("t.sqlite"));
                st.inject(&id, &renc(&obs).expect("e")).expect("s");
                &id
            };
            st.inject("other-del", &renc(&obs).expect("e")).expect("s2");
            let bef = st.read().dump().expect("b");
            let mut cell = qc(st);
            assert_eq!(perr(&mut cell, req), "mismatch");
            assert_eq!((cell.owner().read().dump().expect("a") == bef, pend(cell.owner()).len()), (true, 2));
            assert!(cell.owner().obj(MAIN_WORLD, MEAS, MID).is_none());
            if alt_out { assert!(cell.process_mapping_bundle(&id).expect("orig")); }
        }

        let run_tamp = |f: &dyn Fn(&HostStore, &NativeEngine, u64)| -> (String, String) {
            let td = tempfile::tempdir().expect("d");
            let tp = td.path().join("p.sqlite");
            let mut st = bundle_store(&tp);
            inj(&mut st, &braw("WARM", "1.250"), &binp());
            let (_, b) = pbundle(&st);
            st.read().recheck_mapping_bundle(&b).expect("w");
            let cold = ost(&tp, st.model().clone());
            let e = NativeEngine::open(&tp, StoreOptions::default()).expect("e");
            f(&st, &e, b.definitions_version);
            drop(e);
            let w = st.read().recheck_mapping_bundle(&b).expect_err("w");
            let c = cold.read().recheck_mapping_bundle(&b).expect_err("c");
            if let Ok(re) = HostStore::open(&tp, st.model().clone(), StoreOptions::default()) {
                assert!(re.read().recheck_mapping_bundle(&b).is_err());
            }
            (format!("{w:?}"), format!("{c:?}"))
        };
        #[rustfmt::skip]
        let sqls = [
            "UPDATE \"_norn_definition_version\" SET \"canonical_set\" = '[]' WHERE \"version\" = ?V".into(),
            "UPDATE \"_norn_definition_version\" SET \"model_hash\" = 'f' || \"model_hash\" WHERE \"version\" = ?V".into(),
            "UPDATE \"_norn_definition_version\" SET \"receipt_sha256\" = 'f' || \"receipt_sha256\" WHERE \"version\" = ?V".into(),
            "UPDATE \"_norn_definition_version\" SET \"ddl_hash\" = 'f' || \"ddl_hash\" WHERE \"version\" = ?V".into(),
            format!("UPDATE \"_norn_receipt\" SET \"receipt_hash\" = 'f' || \"receipt_hash\" WHERE \"commit_seq\" = {CM}"),
            format!("DELETE FROM \"_norn_receipt\" WHERE \"commit_seq\" = {CM}"),
            format!("DELETE FROM \"_norn_export_journal\" WHERE \"commit_seq\" = {CM}"),
        ];
        for sql in sqls {
            let (w, c) = run_tamp(&|_, e, v| { e.definition_writes(|| e.execute(&sql.replace("?V", &v.to_string()), &[])).expect("t"); });
            assert_eq!(w, c);
        }
        let (w, c) = run_tamp(&|st, e, v| {
            let seq = st.read().installed_definitions(Some(v)).expect("d").expect("i").commit_seq;
            let mut val = serde_json::to_value(st.export_record(seq).expect("j").expect("r")).expect("j");
            assert!(val["definitionInstall"]["model"]["objectTypes"][0]["properties"].as_array_mut().expect("p").pop().is_some());
            let tp: norn_cell::export::ExportRecord = from_value(val).expect("t");
            let ps = [SqlValue::from(serde_json::to_string(&tp).expect("s")), SqlValue::from(tp.hash().expect("h")), SqlValue::from(i64::try_from(seq).expect("i"))];
            e.execute("UPDATE \"_norn_export_journal\" SET \"record\" = ?1, \"hash\" = ?2 WHERE \"commit_seq\" = ?3", &ps).expect("u");
        });
        assert_eq!(w, c);
    });
}

#[rustfmt::skip]
#[test]
fn provenance_legacy_boundary_feed_conflict_and_unicode_lookup() {
    assert_hegel(5, |tc| {
        let padding = draw(&tc, 450_000usize..510_000);
        let d = tempfile::tempdir().expect("d");
        let p1 = d.path().join("lin.sqlite");
        let raw = braw(MID, "1.20");
        let (st, id) = inj_proc(&p1, bundle_store(&p1), &raw, &binp());
        let fact = FactRef::new(MEAS, MID, st.obj(MAIN_WORLD, MEAS, MID).expect("i").version);
        assert!(prov(&st, MAIN_WORLD, &fact, 10_000_000, false).expect("w").is_none());
        let ev = prov(&st, MAIN_WORLD, &fact, 10_000_000, true).expect("ok").expect("ev");
        assert_eq!(id, format!("mapping-bundle:{}", ev.bundle_digest.as_deref().expect("d")));
        assert_eq!((ev.source_record_ref.record.as_str(), ev.document_ref.record.as_str()), ("Rows/MEAS-1", MID));
        assert_eq!((ev.document_digest.as_deref(), ev.mapping_pin.artifact_id.as_str()), (raw.input.get("payload_digest").and_then(Value::as_str), "quality.mapping"));
        assert!(ev.field_provenance.keys().any(|p| p.as_str() == "purity"));
        assert!(prov(&st, "other-world", &fact, 10_000_000, true).is_err());
        assert!(prov(&st, MAIN_WORLD, &FactRef { version: fact.version.checked_add(1).expect("next version"), ..fact }, 10_000_000, true).is_err());

        let p2 = d.path().join("bg.sqlite");
        let mut big = braw(MID, "1.20");
        let h = {
            let pay = big.input.as_object_mut().expect("r").get_mut("payload").expect("p");
            pay.as_object_mut().expect("o").insert("ddlSql".into(), Value::from("x".repeat(padding)));
            HashProfile::Norn1.hash_json(serde_json::to_string(pay).expect("j")).expect("h")
        };
        sraw(&mut big, "payload_digest", Value::from(h));
        let (bst, _) = inj_proc(&p2, bundle_store(&p2), &big, &binp());
        let bf = FactRef::new(MEAS, MID, bst.obj(MAIN_WORLD, MEAS, MID).expect("i").version);
        assert_eq!(etag(&prov(&bst, MAIN_WORLD, &bf, 100_000, true).expect_err("e")), "core.compute.bound_exceeded");
        assert!(prov(&bst, MAIN_WORLD, &bf, 10_000_000, true).expect("ok").is_some());

        let mut oc = purity_host(&d.path().join("ord.sqlite"), false);
        capture(&mut oc, "ord", "0.80", true);
        let of = FactRef::new(MEAS, MID, oc.owner().obj(MAIN_WORLD, MEAS, MID).expect("i").version);
        assert!(prov(oc.owner(), MAIN_WORLD, &of, 10_000_000, true).expect("ok").is_none());

        let (ret, inp) = governing_law_input("self.name != 'bad'", 1);
        let mut leg = serde_json::to_value(ret.definitions_snapshot()).expect("s");
        leg.as_object_mut().expect("o").remove("lawArtifacts");
        let lm = Model::from_snapshot(&from_value(leg).expect("d")).expect("m");
        let err = HostStore::open_in_memory(lm.clone()).expect("s").install_definitions(lm, inp, Some(0), SCOPE).expect_err("r");
        assert_eq!(etag(&err), "legacy");
        insta::allow_duplicates! { insta::assert_snapshot!(err.to_string(), @"core.boundary.legacy_law_snapshot: legacy stores must be recreated; migration is out of scope"); }

        let um = purity_host(&d.path().join("adm.sqlite"), false).owner().model().clone();
        let mut uc = qc(HostStore::open_in_memory(um).expect("s"));
        capture(&mut uc, "unseeded", "1.20", false);
        let urd = uc.owner().read();
        let (uraw, uf) = (urd.object(MAIN_WORLD, MEAS, MID).expect("r").expect("i"), fevs(uc.owner())[0].clone());
        assert_eq!(urd.receipt_at(uf.commit_seq).expect("r").expect("x").body.definitions_version, 0);
        #[rustfmt::skip]
        let unp = [urd.observation_findings(MAIN_WORLD, MEAS, MID).expect_err("f"), urd.observation_is_quarantined(MAIN_WORLD, &uraw).expect_err("q"), urd.authoritative_object(MAIN_WORLD, MEAS, MID).expect_err("o"), urd.authoritative_page(MAIN_WORLD, MEAS, None, 10).expect_err("p"), urd.verified_history_event(&uf).expect_err("v")];
        for e in unp {
            assert_eq!(etag(&e), "unpinned");
            insta::allow_duplicates! { insta::assert_snapshot!(e.to_string(), @"core.boundary.unpinned_finding: legacy stores must be recreated; migration is out of scope"); }
        }

        let mut fst = bundle_store(&d.path().join("fc.sqlite"));
        let (fr, fi) = (braw(MID, "0.90"), binp());
        inj(&mut fst, &fr, &fi);
        let mut meta = fr.clone();
        sraw(&mut meta, "cursor", Value::from("c2"));
        sraw(&mut meta, "pipeline_version", Value::from("p2"));
        assert!(inj(&mut fst, &meta, &fi).0.starts_with("mapping-bundle:"));
        let red = runtime_object! {"policy_id"=>"s","policy_version"=>"1","redacted"=>Value::Array(Vec::new())};
        for (k, v) in [("source_version", Value::from("2")), ("kind", Value::from("delete")), ("redaction", red)] {
            let mut ch = fr.clone();
            sraw(&mut ch, k, v);
            assert!(inj(&mut fst, &ch, &fi).0.starts_with("mapping-conflict:"));
        }
        let mut pt = fi;
        pt.partition.push('x');
        assert!(inj(&mut fst, &braw(MID, "1.20"), &pt).0.starts_with("mapping-bundle:"));

        let mut ust = bundle_store(&d.path().join("uni.sqlite"));
        let mut ur = bsrc(MID, "0.90", "é");
        sraw(&mut ur, "event_id", Value::from("é"));
        let mut ui = binp();
        ui.partition = "é".into();
        inj(&mut ust, &ur, &ui);
        let found = ust.read().source_event_mapping_bundles("demo", "e\u{301}", "synthetic-erpnext", "e\u{301}", "e\u{301}").expect("f");
        assert_eq!(found.len(), 1);
        assert_eq!(ust.read().retained_mapping_root(found[0].definitions_version, MEAS).expect("r"), MEAS);
        let prev = ust.defs(None).expect("d");
        let nm = model_from_json(vec![item_type(vec![json!({"id":"name","type":{"kind":"text"}})])]);
        ust.install_definitions(nm.clone(), install_input("noq", prev.installed_at.checked_add(1).expect("next installation timestamp"), &nm), Some(prev.version), SCOPE).expect("rm");
        assert!(ust.read().object(MAIN_WORLD, MEAS, MID).is_err());
        assert_eq!(ust.read().retained_mapping_root(prev.version, MEAS).expect("r"), MEAS);
    });
}

struct R2Authz(bool);
#[rustfmt::skip]
impl ActionAuthorizer for R2Authz {
    fn authorize(&self, _: &ActionAuthzRequest<'_>) -> Result<(), ActionDenial> { Ok(()) }
    fn authorize_read(&self, r: &ActionReadAuthzRequest<'_>) -> Result<(), ActionDenial> { if !self.0 && r.target.key == MID { Err(ActionDenial::Invisible) } else { Ok(()) } }
    fn authorize_read_type(&self, _: &ActionReadTypeAuthzRequest<'_>) -> Result<(), ActionDenial> { Ok(()) }
}

struct R2Host(FCell);
#[rustfmt::skip]
impl CellHost for R2Host {
    type Event = FactEvent; type Command = JsonObject; type Input = JsonObject; type Error = CellError;
    fn load(&self, k: &FactKey) -> Result<FactState, CellError> { if k.object_type.as_str() == ACTION_CALL_TYPE { Ok(FactState::default()) } else { self.0.load(k) } }
    fn load_bounded(&self, k: &FactKey, mb: u64) -> Result<Option<BoundedFact>, CellError> { if k.object_type.as_str() == ACTION_CALL_TYPE { Ok(Some(BoundedFact { state: FactState::default(), concrete_type: None })) } else { self.0.load_bounded(k, mb) } }
    fn load_link(&self, k: &LinkKey) -> Result<LinkState, CellError> { self.0.load_link(k) }
    fn read_predicate(&self, p: &PredicateQuery, m: usize, b: u64) -> Result<Option<Vec<PredicateObject>>, CellError> { self.0.read_predicate(p, m, b) }
    fn read_predicate_for_action(&self, p: &PredicateQuery, m: usize, b: u64, a: &mut dyn FnMut(&PredicateObject) -> bool) -> Result<PredicateActionRead, CellError> { self.0.read_predicate_for_action(p, m, b, a) }
    fn commit(&mut self, c: CellCommit<FactEvent, JsonObject, JsonObject>) -> Result<CommitReceipt, CommitError<CellError>> { self.0.commit(c) }
    fn perform(&mut self) -> Result<Option<Performed<JsonObject>>, CellError> { self.0.perform() }
    fn observe(&mut self) -> Result<Option<Observed<JsonObject>>, CellError> { self.0.observe() }
    fn clock(&mut self) -> Result<Option<DueTimer<JsonObject>>, CellError> { self.0.clock() }
    fn publish(&mut self, r: &CommitReceipt) -> Result<(), CellError> { self.0.publish(r) }
}

#[rustfmt::skip]
#[test]
fn identity_dispute_guard_worlds_and_predicate_authz() {
    assert_hegel(14, |tc| {
        let first_nfc = tc.draw(gs::booleans());
        let dels = tc.draw(gs::integers::<i64>().min_value(2).max_value(3));
        let pfx = format!("p{}", tc.draw(gs::integers::<u8>()));
        let d = tempfile::tempdir().expect("d");
        let p = d.path().join("id.sqlite");
        let mut st = bundle_store(&p);
        let (inp, m) = (binp(), st.model().clone());
        let (canon, decomp) = (bsrc(MID, "0.90", &format!("{pfx}é")), bsrc(MID, "0.90", &format!("{pfx}e\u{301}")));
        if first_nfc { (st, _) = inj_proc(&p, st, &canon, &inp); }
        let exp = FactVersion(st.read().version(MAIN_WORLD, MEAS, MID).expect("v"));
        let (gid, ins) = inj(&mut st, &decomp, &inp);
        let (cid, _) = inj(&mut st, &canon, &inp);
        assert!(ins && gid.starts_with("mapping-identity:"));
        let mut cell = qc(st);
        assert_eq!(perr(&mut cell, &gid), "unsupported");
        if !first_nfc { assert_eq!(perr(&mut cell, &cid), "unsupported"); }
        let key = mk(MID);
        assert!(cell.load(&key).is_err() && cell.load_bounded(&key, 4096).is_err());
        assert!(cell.load_reference(&key, 4096).is_err());
        assert_eq!(etag(&cell.load_link(&LinkKey::new(mk("MEAS-2"), "u", key.clone())).expect_err("l")), "disputed");
        assert_eq!(etag(&cell.read_link_targets(&key, "u", 1, 64).expect_err("t")), "disputed");
        let pred: PredicateQuery = from_str(r#"{"objectType":"quality.Measurement"}"#).expect("p");
        let pr = cell.read_predicate(&pred, 4, u64::MAX);
        if first_nfc { assert_eq!(etag(&pr.expect_err("p")), "disputed"); }
        else { assert!(matches!(pr, Ok(Some(ref o)) if o.is_empty())); }
        let pm = PredicateReadMember { key: key.clone(), version: exp };
        let mut cms = vec![
            CellCommit { reads: vec![FactExpectation { key, expected: exp }], ..CellCommit::empty() },
            CellCommit { predicate_reads: vec![PredicateReadExpectation { predicate: pred.clone(), members: vec![pm] }], ..CellCommit::empty() },
            CellCommit { writes: vec![fw_p(MID, exp.0, "0.90")], ..CellCommit::empty() },
        ];
        if first_nfc {
            cms.push(CellCommit { predicate_reads: vec![PredicateReadExpectation { predicate: pred, members: Vec::new() }], ..CellCommit::empty() });
        }
        for c in cms { assert!(matches!(cell.commit(c), Err(CommitError::Host(CellError::SourceIdentityDisputed)))); }
        drop(cell);
        for k in 1..dels {
            st = ost(&p, m.clone());
            let mut rep = decomp.clone();
            rep.id.0 = format!("d-{k}");
            sraw(&mut rep, "extracted_at", Value::from(i64::try_from(T0).expect("t") + k));
            assert_eq!(inj(&mut st, &rep, &inp), (gid.clone(), false));
            let fs = fnd(&st, MID);
            assert_eq!((fs.len(), fs[0].message.as_str()), (1, "identity normalized; possible collision"));
            assert!(auth(&st, MID).is_none());
            if first_nfc {
                let pgr = pg(&st, MAIN_WORLD);
                assert!(pgr.quarantine_count == 1 && pgr.records.is_empty() && st.obj(MAIN_WORLD, MEAS, MID).is_some());
            }
        }
    });

    let d = tempfile::tempdir().expect("d");
    let mut gst = bundle_store(&d.path().join("g.sqlite"));
    let mut gi = binp();
    gi.partition = "e\u{301}".into();
    assert!(inj(&mut gst, &braw(MID, "0.90"), &gi).0.starts_with("mapping-identity:"));
    let mut cap: Delivery = rdec(&pend(&gst)[0].observed).expect("d");
    let pf = serde_json::to_value(&cap.input).expect("j");
    assert_eq!((&pf["identity"][1], &pf["bundle"]["input"]["partition"]), (&json!([101, 204, 129]), &json!("é")));
    cap.id.0.push_str("-forged");
    cap.input.as_object_mut().expect("i").get_mut("finding").expect("f").as_object_mut().expect("o").insert("status".into(), Value::from("resolved"));
    gst.inject(&cap.id.0, &renc(&cap).expect("e")).expect("i");
    assert_eq!(etag(&gst.read().observation_findings(MAIN_WORLD, MEAS, MID).expect_err("e")), "mismatch");

    for norm in [false, true] {
        let p = d.path().join(format!("w-{norm}.sqlite"));
        let (mut st, _) = inj_proc(&p, bundle_store(&p), &bsrc(MID, "0.90", "é"), &binp());
        let bef = auth(&st, MID).expect("r");
        let cb = CommitBatch { world: "fork/test".into(), scope: SCOPE.into(), logical_time: st.read().clock_floor().expect("c"), writes: vec![put_row(MEAS, MID, bef.values.clone())], ..CommitBatch::default() };
        st.commit(&cb).expect("fk");
        let fork = st.obj("fork/test", MEAS, MID).expect("f");
        inj(&mut st, &if norm { bsrc(MID, "0.90", "e\u{301}") } else { bsrc(MID, "1.20", "é") }, &binp());
        let rd = st.read();
        #[rustfmt::skip]
        let errs = [rd.authoritative_object("fork/test", MEAS, MID).expect_err("o"), rd.authoritative_page("fork/test", MEAS, None, 10).expect_err("p"), rd.observation_findings("fork/test", MEAS, MID).expect_err("f"), rd.observation_is_quarantined("fork/test", &fork).expect_err("q")];
        for e in errs { assert_eq!(etag(&e), "unqualified"); insta::allow_duplicates! { insta::assert_snapshot!(e.to_string(), @"core.world.source_dispute_unqualified"); } }
        assert!(auth(&st, MID).is_none() && rd.authoritative_object("fork/test", MEAS, "OTHER").expect("o").is_none());
        let mut qc_h = qc(st);
        let fw = FactWrite { key: mk(MID), expected: FactVersion(bef.version), mutation: FactMutation::Put { values: bef.values } };
        assert!(matches!(qc_h.commit(CellCommit { writes: vec![fw], ..CellCommit::empty() }), Err(CommitError::Host(CellError::SourceIdentityDisputed))));
    }
}

#[rustfmt::skip]
#[test]
fn identity_dispute_predicate_authz() {
    assert_hegel(5, |tc| {
        let other = draw(&tc, "MEAS-2[a-z]{1,14}");
        let d = tempfile::tempdir().expect("d");
        let r2p = d.path().join("r2.sqlite");
        let (mut r2s, _) = inj_proc(&r2p, bundle_store(&r2p), &bsrc(MID, "0.90", "é"), &binp());
        let m = r2s.model().clone();
        let (g1, _) = inj(&mut r2s, &bsrc(MID, "0.90", "e\u{301}"), &binp());
        assert_eq!(perr(&mut qc(r2s), &g1), "unsupported");
        let mut fc: FCell = SqliteCell::new(ost(&r2p, m.clone()), SCOPE, |c: &Command<JsonObject>| c.payload.clone()).expect("fc");
        let w2 = FactWrite { key: mk(other.as_str()), expected: FactVersion(0), mutation: FactMutation::Put { values: from_str(r#"{"purity":"0.95"}"#).expect("v") } };
        fc.commit(CellCommit { writes: vec![w2], ..CellCommit::empty() }).expect("s");
        let mut host = R2Host(fc);
        let act: ActionRoot = from_str(r#"{"actionId":"quality.measurement.check","scopeRequired":["orgId","environmentId"],"idempotent":true,"ledgered":true,"inputSchema":{"type":"object","additionalProperties":false,"properties":{"target_id":{"type":"string"},"purity":{"type":"string"}},"required":["target_id","purity"]},"outputSchema":{"type":"object","additionalProperties":false,"properties":{}},"slice":[{"name":"all_measurements","objectType":"quality.Measurement","key":{"predicate":{"maxItems":10}}}],"preconditions":["len(slice.all_measurements) >= 0"],"writes":[{"entityKind":"quality.Measurement","change":"modified"}],"effectProgram":{"kind":"upsert_input_object","objectIdField":"target_id","objectKind":"quality.Measurement","entityArtifactId":"quality.Measurement.entity","entityArtifactVersion":"1.0.0"}}"#).expect("a");
        let req = ActionCall {
            action: &act, action_artifact_id: "quality.measurement.check.action", action_version: "1.0.0",
            scope: BTreeMap::from([("orgId".into(), "org_demo".into()), ("environmentId".into(), "dev".into())]),
            actor: "auditor".into(), approved_intent: None, input: from_value(json!({"target_id":other,"purity":"0.96"})).expect("i"),
            idempotency_key: "dp1".into(), object_type: None, trace: None,
            turn: DecisionTurn { id: "t".into(), now: LogicalTime::from_millis(2_000), world: World::Main, consumes: None },
        };
        let cat = m.type_catalog();
        assert!(matches!(commit_action(&mut host, &cat, &req, &R2Authz(false)), Err(ActionRefusal::TargetNotFound)));
        assert!(matches!(commit_action(&mut host, &cat, &req, &R2Authz(true)), Err(ActionRefusal::Decision(DecisionRefusal::Host(CellError::SourceIdentityDisputed)))));
    });
}

#[rustfmt::skip]
#[test]
fn source_dispute_index_caching_churn_and_arrival_race() {
    assert_hegel(3, |tc| {
        let unrelated = draw(&tc, 16usize..32);
        let d = tempfile::tempdir().expect("d");
        let p = d.path().join("idx.sqlite");
        let (mut st, _) = inj_proc(&p, bundle_store(&p), &braw(MID, "0.90"), &binp());
        let (inp, m) = (binp(), st.model().clone());
        for n in 0..unrelated {
            let nm = format!("MEAS-{n}");
            inj(&mut st, &braw(&nm, "0.90"), &inp);
            inj(&mut st, &braw(&nm, "1.20"), &inp);
        }
        drop(st);
        let ctr = WriteCounter::default();
        let cc: SqliteCell<Value, Value, RuntimeObject, CountedEngine> = SqliteCell::new(cstore(&p, m, &ctr), SCOPE, |_| BTreeMap::new()).expect("h");
        let (clean, disp) = (mk("unrelated"), mk(MID));
        ctr.evidence_reads.set(0);
        assert!(cc.load_reference(&disp, 0).expect("b").is_none() && ctr.evidence_reads.get() == 0);
        cc.load(&clean).expect("warm");
        assert_eq!(ctr.evidence_reads.get(), 2);
        for _ in 0..32 { cc.load(&clean).expect("n"); assert_eq!(etag(&cc.load(&disp).expect_err("d")), "disputed"); }
        assert_eq!(ctr.evidence_reads.get(), 2);
        for (t, exp) in [(MID, "disputed"), ("MEAS-0", "disputed"), ("clean", "unknown_link")] {
            let k = LinkKey::new(clean.clone(), "u", FactKey::new("quality.Measured", t));
            assert_eq!(etag(&cc.load_link(&k).expect_err("l")), exp);
        }
        NativeEngine::open(&p, StoreOptions::default()).expect("e").execute("UPDATE _norn_inbox SET observed = json_set(observed, '$.input.finding.message', 'forged') WHERE observation_id LIKE 'mapping-conflict:%'", &[]).expect("t");
        assert!(cc.load_bounded(&disp, 0).expect("b").is_none() && ctr.evidence_reads.get() == 2);
        assert_eq!(etag(&cc.load(&clean).expect_err("e")), "mismatch");
        assert!(ctr.evidence_reads.get() > 2);

        assert_hegel(14, |tc| {
            let pfx = format!("P{}", tc.draw(gs::integers::<u8>()));
            let dels = tc.draw(gs::integers::<usize>().min_value(1).max_value(3));
            let td = tempfile::tempdir().expect("d");
            let mut st = bundle_store(&td.path().join("l.sqlite"));
            let (inp, orig) = (binp(), braw(&pfx, "0.90"));
            inj(&mut st, &orig, &inp);
            inj(&mut st, &braw(&pfx, "1.20"), &inp);
            let ak = format!("{pfx}-ALT");
            assert_eq!(fnd(&st, &ak), []);
            let mut alt = inp;
            alt.mapping = "quality.alternate".into();
            for _ in 0..dels { inj(&mut st, &orig, &alt); assert_eq!(fnd(&st, &ak).len(), 1); }
        });
    });
}

#[rustfmt::skip]
#[test]
fn source_dispute_churn_and_arrival_race() {
    assert_hegel(4, |tc| {
        let fraction = draw(&tc, 1u32..80);
        let d = tempfile::tempdir().expect("d");
        let mem = NativeEngine::open_in_memory().expect("e");
        mem.execute("CREATE TABLE cache_test (value INTEGER)", &[]).expect("t");
        let bef = mem.read_cache_revision().expect("r").expect("c");
        let rb = mem.transaction::<(), CellError>(|| {
            mem.execute("INSERT INTO cache_test VALUES (1)", &[])?;
            assert_eq!(mem.read_cache_revision()?, None);
            Err(CellError::Engine("rb".into()))
        });
        assert!(rb.is_err() && bef != mem.read_cache_revision().expect("r").expect("c"));
        assert_eq!(mem.query_row("SELECT COUNT(*) FROM cache_test", &[], |r| r.get::<i64>(0)).expect("c"), 0);

        let churn_p = d.path().join("ch.sqlite");
        let churn_ctr = WriteCounter::default();
        let churn_st = cstore(&churn_p, bundle_store(&churn_p).model().clone(), &churn_ctr);
        for ch in 1..=8 {
            churn_ctr.revision_bumps.set(ch);
            churn_ctr.evidence_reads.set(0);
            let res = churn_st.read().observation_findings(MAIN_WORLD, MEAS, "clean");
            assert!(churn_ctr.evidence_reads.get() <= 6);
            if ch < 7 { assert_eq!(res.expect("ok"), []); } else { assert_eq!(etag(&res.expect_err("e")), "changed"); }
        }

        for ident in [false, true] {
            let ap = d.path().join(format!("arr-{ident}.sqlite"));
            let mut st = bundle_store(&ap);
            let (inp, m) = (binp(), st.model().clone());
            let orig = if ident { bsrc(MID, "0.90", "é") } else { braw(MID, "0.90") };
            let (aid, _) = inj(&mut st, &orig, &inp);
            drop(st);
            let (mut ext, actr) = (ost(&ap, m.clone()), WriteCounter::default());
            let mut ac = SqliteCell::new(cstore(&ap, m.clone(), &actr), SCOPE, |_| BTreeMap::new()).expect("c");
            let conf = if ident { bsrc(MID, "0.90", "e\u{301}") } else { braw(MID, "1.20") };
            let fired = std::rc::Rc::new(std::cell::Cell::new(false));
            let sig = std::rc::Rc::clone(&fired);
            *actr.before_transaction.borrow_mut() = Some(Box::new(move || { ext.inject_mapping_bundle(&conf, &inp)?; sig.set(true); Ok(()) }));
            assert!(matches!(ac.process_mapping_bundle(&aid), Err(CellError::ObservationCommit(ref e)) if matches!(e.as_ref(), CommitError::Host(CellError::UnsupportedMappingProfile))));
            assert!(fired.get() && ac.owner().obj(MAIN_WORLD, MEAS, MID).is_none());
            assert!(pend(ac.owner()).iter().any(|r| r.observation_id == aid));
            let mut corr = if ident { bsrc(MID, &format!("0.{fraction:02}"), "é") } else { braw(MID, &format!("0.{fraction:02}")) };
            sraw(&mut corr, "event_id", Value::from("next-event"));
            let (cid, _) = inj(&mut ost(&ap, m), &corr, &binp());
            assert!(ac.process_mapping_bundle(&cid).expect("corr"));
        }
    });
}

#[rustfmt::skip]
#[test]
fn observed_law_failures_and_feed_conflict_replay() {
    let check_law = |mut c: QCell, p: &Path, pur: &str, dels: usize, sev: FSev, corr: &str| {
        let err = c.commit(CellCommit { writes: vec![fw_p(MID, 0, pur)], ..CellCommit::empty() }).expect_err("r");
        insta::allow_duplicates! { insta::assert_snapshot!(err.code(), @"core.laws.violated"); }
        let mut pid = None;
        for k in 0..dels {
            capture(&mut c, &format!("d-{k}"), pur, true);
            let m = c.owner().model().clone();
            drop(c);
            c = qc(open_unsynced_store(p, m));
            let rd = c.owner().read();
            let raw = rd.object(MAIN_WORLD, MEAS, MID).expect("r").expect("c");
            let (pgr, fs, evs) = (pg(c.owner(), MAIN_WORLD), fnd(c.owner(), MID), fevs(c.owner()));
            assert!(rd.observation_is_quarantined(MAIN_WORLD, &raw).expect("q") && auth(c.owner(), MID).is_none());
            assert!(pgr.records.is_empty() && pgr.quarantine_count == 1 && fs.len() == 1 && evs.len() == 1);
            assert_eq!((fs[0].status, fs[0].severity), (FStatus::Open, sev));
            let ev_val = rd.verified_history_event(&evs[0]).expect("p").expect("r");
            let f: DataQualityFinding = rdec(ev_val.get("fact").expect("f")).expect("f");
            assert!(matches!(f.rule_ref, DataQualityRuleRef::Law { law_id, .. } if law_id == "purity_in_range"));
            assert_eq!(f.id, fs[0].id);
            if let Some(prev) = pid.replace(f.id.clone()) { assert_eq!(prev, f.id); }
        }
        capture(&mut c, "corr", corr, true);
        let fs = fnd(c.owner(), MID);
        assert!(auth(c.owner(), MID).is_some() && fs.len() == 1 && fs[0].status == FStatus::Resolved);
        assert_eq!(fstr(&fevs(c.owner())[0].event, "status"), Some("open"));
    };
    assert_hegel(10, move |tc| {
        let frac = tc.draw(gs::integers::<u16>().min_value(1).max_value(999));
        let dels = tc.draw(gs::integers::<usize>().min_value(2).max_value(5));
        let d = tempfile::tempdir().expect("d");
        let (p1, p2) = (d.path().join("e.sqlite"), d.path().join("w.sqlite"));
        check_law(purity_host(&p1, false), &p1, &format!("1.{frac:03}"), dels, FSev::Error, "0.80");
        check_law(purity_host(&p2, true), &p2, &format!("1.{frac:03}"), dels, FSev::Warning, "0.50");
    });

    let (seed, (acc_id, bef_rec)) = SeededStore::capture_with(|p| {
        let (orig, mut inp) = (braw(MID, "0.90"), binp());
        let (st, id1) = inj_proc(p, bundle_store(p), &orig, &inp);
        inp.mapping = "quality.alternate".into();
        let (st, _) = inj_proc(p, st, &orig, &inp);
        let bef = st.obj(MAIN_WORLD, MEAS, MID).expect("o");
        (st, (id1, bef))
    });
    assert_hegel(10, move |tc| {
        let frac = tc.draw(gs::integers::<u16>().min_value(1).max_value(999));
        let dels = tc.draw(gs::integers::<i64>().min_value(2).max_value(4));
        let d = tempfile::tempdir().expect("d");
        let p = d.path().join("cf.sqlite");
        let mut st = seed.open_unsynced(&p);
        let (inp, m) = (binp(), st.model().clone());
        let mut eid = None;
        for att in 0..dels {
            let mut raw = braw(MID, &format!("1.{frac:03}"));
            sraw(&mut raw, "extracted_at", Value::from(100_i64.checked_add(att).expect("extraction timestamp")));
            let (id, ins) = inj(&mut st, &raw, &inp);
            assert!(ins == (att == 0) && eid.as_ref().is_none_or(|e| e == &id));
            eid = Some(id.clone());
            let obs: Delivery = rdec(&pend(&st)[0].observed).expect("o");
            let conf: MappingConflict = rdec(&obs.input).expect("c");
            st.read().recheck_mapping_conflict(&conf).expect("rc");
            assert!(conf.accepted_bundle_id == acc_id && conf.finding.status == FStatus::Open);
            let mut fg = conf.clone();
            fg.finding.message.push('!');
            assert_eq!(etag(&st.read().recheck_mapping_conflict(&fg).expect_err("e")), "mismatch");
            let byp = format!("mapping-bundle:{}", conf.incoming.digest);
            if att == dels.saturating_sub(1) {
                let fo = Observed { id: ObservationId(byp.clone()), provenance: raw.provenance.clone(), input: renc(&conf.incoming).expect("e") };
                st.inject(&byp, &renc(&fo).expect("e")).expect("i");
            }
            let mut c = qc(st);
            assert_eq!(perr(&mut c, &id), "unsupported");
            if att == dels.saturating_sub(1) {
                let del = c.observe().expect("q").expect("c");
                assert!(matches!(c.commit(CellCommit::empty().consuming(del.consumed())), Err(CommitError::Host(CellError::UnsupportedMappingProfile))));
                assert_eq!(perr(&mut c, &byp), "unsupported");
            }
            let pgr = pg(c.owner(), MAIN_WORLD);
            assert!(auth(c.owner(), MID).is_none() && auth(c.owner(), "MEAS-1-ALT").is_none());
            assert_eq!(c.owner().obj(MAIN_WORLD, MEAS, MID), Some(bef_rec.clone()));
            assert!(c.load(&mk(MID)).is_err() && pgr.quarantine_count == 2 && pgr.records.is_empty());
            assert_eq!(fnd(c.owner(), MID).len(), 1);
            drop(c);
            st = open_unsynced_store(&p, m.clone());
        }
        let mut corr = braw(MID, "0.80");
        sraw(&mut corr, "event_id", Value::from("2"));
        let (id, _) = inj(&mut st, &corr, &inp);
        let mut c = qc(st);
        c.process_mapping_bundle(&id).expect("c");
        assert!(auth(c.owner(), MID).is_none());
        assert_eq!(c.owner().read().object_at_version(MAIN_WORLD, MEAS, MID, bef_rec.version).expect("v"), Some(bef_rec.clone()));
    });
}
