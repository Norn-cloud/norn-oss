#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    missing_docs,
    reason = "integration-test assertions"
)]

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::OnceLock;

use norn_cell::engine::{
    EngineFault, EngineFaultKind, FaultEngine, FaultSwitch, NativeEngine, SqlEngine, SqlValue,
};
use norn_cell::error::DefinitionInvariantBudget::{Fuel, Rows};
use norn_cell::reactive::{DecodeBudget, ReactiveLimits};
use norn_cell::test_door::TestCommit as _;
use norn_cell::{
    BindingIndexSpec, CellError, CommitBatch, CommitOutcome, DefinitionReadmission, FactWriteRow,
    HistoricalEvidence, HostStore, InstalledDefinitionInput, InstalledDefinitionSet,
    KnowledgeCutoff, LedgerHead, LinkChange, MAIN_WORLD, Model, StoreOptions,
};
use norn_ir::{
    ArtifactEnvelope, FactChange, ObjectTypeName, PropertyId, ResourceLimitProfile,
    RuntimeValue as Value, WholeNumber,
};
use norn_kernel::{LogicalTime, OWNED_ROWS_TYPE};
use norn_projections::sqlite_ddl::{VERSION_COLUMN, quote_identifier};
use norn_testkit::hegel;
use norn_testkit::insta;
use serde_json::{Value as Json, json};

use super::builders::{add_link, delete_row, put_row, writes_batch};
use super::common::delegate_sql_engine;

#[path = "definitions_install/observations.rs"]
mod observations;
#[path = "definitions_install/receipts.rs"]
mod receipts;
#[path = "definitions_install/storage.rs"]
mod storage;

const SCOPE: &str = "org_demo/dev";
const ITEM: &str = "defs.Item";
const NULL_TEXT: &str = r#"{"type":{"kind":"text"},"constraints":{"nullable":true}}"#;
const RECEIPT_TMPL: &str = r#"{"format":"norn-checker/receipt@1","checker":{"name":"norn-checker","version":""},"artifactSet":{"artifacts":[],"base":[],"sha256":""},"limitProfile":{"id":"norn.limits","version":1,"sha256":""},"exprProfile":"","diagnostics":{"count":0,"errors":0,"sha256":""},"admitted":true}"#;
const ENT_TMPL: &str = r#"{"irVersion":"0.1","kind":"entity","version":"0.1.0","lifecycle":"draft","dependencies":[],"provenance":{"source":"authoring_sdk"}}"#;
const LAW_TMPL: &str = r#"{"irVersion":"0.1","artifactId":"defs.name.law","kind":"law","namespace":"defs","name":"name","version":"0.1.0","lifecycle":"draft","scope":{"orgId":"org_demo","environmentId":"dev"},"dependencies":[{"artifactId":"defs.Item.entity","kind":"entity","version":"0.1.0","required":true}],"provenance":{"source":"authoring_sdk"},"payload":{"lawVersion":"0.1","id":"defs.name","owner":"defs.controls","severity":"error","rationale":"Observed names meet the declared contract","provenance":{"source":"authoring_sdk"},"subject":"defs.Item","scope":{"root":{"kind":"entity","id":"defs.Item"},"objectTypes":["defs.Item"]},"modality":{"kind":"always"},"response":{"kind":"predicate","expression":""}}}"#;
const LAYOUT_TMPL: &str = r#"{"layoutVersion":"0.1","artifacts":{"defs.Item.entity":{"nodes":{"node-1":{"position":{"x":0,"y":2}}}}}}"#;

type DefRes = Result<InstalledDefinitionSet, CellError>;

fn j(s: &str) -> Json {
    serde_json::from_str(s).expect("json")
}
fn from_v<T: serde::de::DeserializeOwned>(v: Json) -> T {
    serde_json::from_value(v).expect("decode")
}
fn canon_val(v: Json) -> String {
    let val = Value::from_json(v).expect("json");
    String::from_utf8(val.canonical_json().expect("canon")).expect("utf8")
}
fn canon_of(v: &impl serde::Serialize) -> String {
    String::from_utf8(norn_ir::canonical::canonical_json_of(v).expect("canon")).expect("utf8")
}
fn null_text(id: &str) -> Json {
    let mut p = j(NULL_TEXT);
    p["id"] = json!(id);
    p
}
fn open_at(path: &Path, m: Model) -> HostStore {
    HostStore::open(path, m, StoreOptions::default()).expect("store")
}
fn set_fact(ty: &str, key: &str, prop: &str, val: &str, at: u64) -> CommitBatch {
    CommitBatch {
        world: MAIN_WORLD.into(),
        scope: SCOPE.into(),
        logical_time: at,
        facts: vec![FactChange::Set {
            object_type: ObjectTypeName(ty.into()),
            key: key.into(),
            property: PropertyId(prop.into()),
            value: Value::from(val),
        }],
        ..CommitBatch::default()
    }
}

fn model(with_optional_property: bool) -> Model {
    static MODELS: [OnceLock<Model>; 2] = [const { OnceLock::new() }; 2];
    MODELS[usize::from(with_optional_property)]
        .get_or_init(|| {
            let mut props = vec![text_property("name")];
            props.extend(with_optional_property.then(|| null_text("note")));
            model_from_json(vec![item_type(props)])
        })
        .clone()
}
fn model_from_json(definitions: Vec<Json>) -> Model {
    let defs: Vec<norn_ir::entity_v2::object::ObjectTypeDef> =
        definitions.into_iter().map(from_v).collect();
    Model::from_definitions(&defs, &[]).expect("model projects")
}
fn item_type(properties: Vec<Json>) -> Json {
    json!({"name": ITEM, "properties": Json::Array(properties)})
}
fn item_fields(extra: usize) -> impl Iterator<Item = Json> {
    let rest = (0..extra).map(|i| null_text(&format!("field_{i}")));
    std::iter::once(text_property("name")).chain(rest)
}
fn admission_receipt(checker_version: &str, expr_profile: &str) -> (String, String) {
    let z = "0".repeat(64);
    let mut v = j(RECEIPT_TMPL);
    v["checker"]["version"] = json!(checker_version);
    v["exprProfile"] = json!(expr_profile);
    for k in ["artifactSet", "limitProfile", "diagnostics"] {
        v[k]["sha256"] = json!(z);
    }
    let receipt = canon_val(v);
    let digest = norn_checker::admission_receipt_sha256(&receipt).expect("hash");
    (receipt, digest)
}
fn integer_property(id: &str, default: Option<i64>) -> Json {
    let mut p = json!({"id": id, "type": {"kind": "integer"}});
    if let Some(v) = default {
        p["default"] = json!(v.to_string());
    }
    p
}
fn text_property(id: &str) -> Json {
    json!({"id": id, "type": {"kind": "text"}})
}
fn non_negative_total() -> Json {
    j(ADDED_INV)["invariants"].take()
}

fn total_invariant_model(include_total: bool, default_total: Option<i64>, with_inv: bool) -> Model {
    let mut props = vec![text_property("name")];
    props.extend(include_total.then(|| integer_property("total", default_total)));
    let mut def = item_type(props);
    if with_inv {
        def["invariants"] = non_negative_total();
    }
    model_from_json(vec![def])
}

fn overflow_model(add_bool: bool) -> Model {
    let mut props: Vec<_> = item_fields(110).collect();
    if add_bool {
        props.push(json!({"id": "enabled", "type": {"kind": "boolean"}, "default": true}));
    }
    model_from_json(vec![item_type(props)])
}

fn keyed_item(property: &str, key_name: &str) -> Model {
    let mut props = vec![text_property("name")];
    if property == "rank" {
        props.push(integer_property("rank", Some(5)));
    }
    let mut def = item_type(props);
    def["identity"] = json!([{"name": key_name, "properties": [property]}]);
    model_from_json(vec![def])
}

/// The canonical set of `model`'s definitions, declared at `scope`.
pub(crate) fn model_set(model: &Model, scope: &Json) -> String {
    let wrap = |tn: &str, suf: &str, field: &str, val: Json| {
        let (ns, n) = tn.rsplit_once('.').unwrap_or(("definitions_test", tn));
        let mut e = j(ENT_TMPL);
        e["artifactId"] = json!(format!("{tn}.{suf}"));
        e["namespace"] = json!(ns);
        e["name"] = json!(n);
        e["scope"] = scope.clone();
        e["payload"] = json!({"entityVersion": "2.0", field: val});
        e
    };
    let mut arts: Vec<Json> = model
        .object_types()
        .filter(|t| t.name.as_str() != OWNED_ROWS_TYPE)
        .map(|t| wrap(t.name.as_str(), "entity", "objectType", json!(t)))
        .collect();
    arts.extend(
        model
            .interfaces()
            .map(|i| wrap(i.name.as_str(), "interface", "interface", json!(i))),
    );
    canon_val(json!(arts))
}

fn install_input(label: &str, installed_at: u64, model: &Model) -> InstalledDefinitionInput {
    let set = model_set(model, &json!({"orgId": "org_demo", "environmentId": "dev"}));
    let diff = json!({"added": {"count": 1, "ids": [label]}});
    super::builders::install_input(set, format!("receipt-{label}"), diff, installed_at)
}

fn put(name: &str, note: Option<&str>) -> FactWriteRow {
    put_type(ITEM, "item-1", name, note)
}

fn put_type(ty: &str, key: &str, name: &str, note: Option<&str>) -> FactWriteRow {
    let mut vals = BTreeMap::from([("name".to_owned(), Value::String(name.to_owned()))]);
    if let Some(n) = note {
        vals.insert("note".to_owned(), Value::String(n.to_owned()));
    }
    put_row(ty, key, vals)
}

fn json_fact(ty: &str, key: &str, fields: Json) -> FactWriteRow {
    let Value::Object(values) = Value::from_json(fields).expect("fixture values") else {
        panic!("fixture fields must be an object");
    };
    put_row(ty, key, values)
}

fn total_fact(ty: &str, key: &str, total: i64) -> FactWriteRow {
    json_fact(ty, key, json!({"name": key, "total": total}))
}

fn batch(write: FactWriteRow, logical_time: u64) -> CommitBatch {
    writes_batch(SCOPE, logical_time, vec![write])
}

fn seed_batch(s: &mut HostStore, at: u64, w: &str, ws: Vec<FactWriteRow>, ls: Vec<LinkChange>) {
    let b = CommitBatch {
        world: w.into(),
        scope: SCOPE.into(),
        logical_time: at,
        writes: ws,
        links: ls,
        ..CommitBatch::default()
    };
    s.commit(&b).expect("fixture batch");
}

trait StoreExt {
    fn try_inst(&mut self, m: &Model, l: &str, at: u64, e: Option<u64>) -> DefRes;
    fn inst(&mut self, m: &Model, l: &str, at: u64, e: Option<u64>) -> InstalledDefinitionSet {
        self.try_inst(m, l, at, e).expect("install")
    }
    fn defs(&self, version: Option<u64>) -> Option<InstalledDefinitionSet>;
    fn put_at(&mut self, write: FactWriteRow, at: u64) -> CommitOutcome;
    fn ledger_ok(&self) -> LedgerHead;
    fn obj(&self, world: &str, ty: &str, key: &str) -> Option<norn_cell::ObjectRecord>;
}

impl<E: SqlEngine> StoreExt for HostStore<E> {
    fn try_inst(&mut self, m: &Model, l: &str, at: u64, e: Option<u64>) -> DefRes {
        self.install_definitions(m.clone(), install_input(l, at, m), e, SCOPE)
    }
    fn defs(&self, v: Option<u64>) -> Option<InstalledDefinitionSet> {
        self.read().installed_definitions(v).expect("defs")
    }
    fn put_at(&mut self, w: FactWriteRow, at: u64) -> CommitOutcome {
        self.commit(&batch(w, at)).expect("commit")
    }
    fn ledger_ok(&self) -> LedgerHead {
        self.read().verify_ledger().expect("ledger")
    }
    fn obj(&self, w: &str, ty: &str, k: &str) -> Option<norn_cell::ObjectRecord> {
        self.read().object(w, ty, k).expect("read")
    }
}

fn assert_mig_msg<T: std::fmt::Debug>(r: Result<T, CellError>, msg: &str) {
    let err = r.expect_err("expected migration refusal");
    assert!(
        matches!(&err, CellError::DefinitionMigrationRefused(m) if m.contains(msg)),
        "got {err:?}"
    );
}

fn assert_mig_refused<T: std::fmt::Debug>(r: Result<T, CellError>) {
    assert_mig_msg(r, "");
}

fn assert_sqlite_err(s: &mut HostStore, w: FactWriteRow, at: u64) {
    assert!(matches!(s.commit(&batch(w, at)), Err(CellError::Sqlite(_))));
}

fn seeded(model: &Model, label: &str) -> HostStore {
    let mut store = HostStore::open_in_memory(model.clone()).expect("store");
    store.inst(model, label, 1, Some(0));
    store
}

fn check_and_install<E: SqlEngine>(
    store: &mut HostStore<E>,
    cand: &Model,
    ver: u64,
    at: u64,
) -> DefRes {
    let (head, active) = (store.ledger_ok(), store.defs(None));
    let inp = install_input("candidate", at, cand);
    let checked = store.check_definitions_in_scope(cand, &inp, Some(ver), SCOPE);
    assert_eq!(
        (store.ledger_ok(), store.defs(None)),
        (head.clone(), active.clone())
    );
    let installed = store.install_definitions(cand.clone(), inp, Some(ver), SCOPE);
    match (&checked, &installed) {
        (Ok(prev), Ok(applied)) => {
            let (nv, nc) = (
                ver.checked_add(1).expect("v"),
                head.commits.checked_add(1).expect("c"),
            );
            assert_eq!(
                (prev, applied.version, store.ledger_ok().commits),
                (applied, nv, nc)
            );
            assert_eq!(store.defs(None).as_ref(), Some(applied));
        }
        (Err(prev), Err(applied)) => {
            assert_eq!(format!("{prev:?}"), format!("{applied:?}"));
            assert_eq!((store.ledger_ok(), store.defs(None)), (head, active));
        }
        _ => panic!("preview {checked:?} disagrees with install {installed:?}"),
    }
    installed
}

fn assert_migration<E: SqlEngine>(s: &mut HostStore<E>, c: &Model, v: u64, at: u64, ok: bool) {
    let before = s.read().dump().expect("before");
    let res = check_and_install(s, c, v, at);
    if ok {
        res.expect("allowed");
    } else {
        assert_mig_refused(res);
        assert_eq!(s.read().dump().expect("after"), before);
    }
}

fn governing_law_input(expression: &str, at: u64) -> (Model, InstalledDefinitionInput) {
    let plain = model(false);
    let mut input = install_input("governing-laws", at, &plain);
    let mut arts: Vec<ArtifactEnvelope> = serde_json::from_str(&input.canonical_set).expect("arts");
    let mut law = j(LAW_TMPL);
    law["payload"]["response"]["expression"] = json!(expression);
    arts.push(from_v(law));
    let ctx = norn_checker::EntityArtifactSetContext {
        registry: &BTreeSet::new(),
        base: &[],
        tenant: None,
    };
    let findings = norn_checker::check_artifact_set(&arts, &ctx);
    assert_eq!(findings, [], "{findings:?}");
    input.canonical_set = canon_of(&arts);
    (plain.with_governing_laws(&arts).expect("laws"), input)
}

fn typed_link(ty: &str, role: &str, src: &str, dst: &str, dst_ty: &str) -> LinkChange {
    LinkChange::Add {
        object_type: ty.into(),
        link: role.into(),
        source: src.into(),
        target: dst.into(),
        target_type: Some(dst_ty.into()),
        values: BTreeMap::new(),
    }
}

fn layout_sidecar(x: i64) -> String {
    let mut v = j(LAYOUT_TMPL);
    v["artifacts"]["defs.Item.entity"]["nodes"]["node-1"]["position"]["x"] = json!(x);
    canon_val(v)
}

#[derive(Debug, Clone, Copy)]
enum InstallStep {
    Install(Option<i64>),
    AddNote,
    Write,
    Delete,
    DropNote,
    StaleVersion,
    Fault(EngineFaultKind, u32),
    Reopen,
}

type FaultStore = HostStore<FaultEngine<NativeEngine>>;

struct InstallHistory {
    versions: Vec<InstalledDefinitionSet>,
    head: LedgerHead,
    layout: Option<String>,
    layout_revision: u64,
    item: Option<(String, Option<String>)>,
    with_note: bool,
}

impl InstallHistory {
    fn check(&self, store: &FaultStore) {
        assert_eq!(store.ledger_ok(), self.head);
        assert_eq!(store.defs(None).as_ref(), self.versions.last());
        let reader = store.read();
        let events = reader.ledger(0).expect("ledger");
        assert_eq!(events.len(), self.versions.len());
        for (idx, (ev, inst)) in events.iter().zip(&self.versions).enumerate() {
            assert_eq!(ev.commit_seq, inst.commit_seq);
            assert_eq!(store.defs(Some(inst.version)).as_ref(), Some(inst));
            let proof = reader.verified_history_event(ev).expect("v").expect("p");
            let prev = idx.checked_sub(1).map(|i| self.versions[i].version);
            let pv = Value::from_json(json!(prev)).expect("p");
            let iv = Value::from_json(json!(inst.version)).expect("v");
            assert_eq!(proof.get("previousVersion"), Some(&pv));
            assert_eq!(
                (ev.event.get("version"), proof.get("version")),
                (Some(&iv), Some(&iv))
            );
            assert_eq!(
                ev.event.get("type").and_then(Value::as_str),
                Some("definitions.installed")
            );
            let rc = Value::from(inst.receipt_sha256.as_str());
            assert_eq!(proof.get("receiptSha256"), Some(&rc));
            assert!(ev.event.get("diff").is_some() && proof.get("diff").is_none());
            let mut w = ev.clone();
            let raw = w.event.as_object_mut().expect("obj");
            for f in ["previousVersion", "version", "receiptSha256", "diff"] {
                raw.insert(f.to_owned(), Value::from("unproven"));
            }
            assert_eq!(reader.verified_history_event(&w).expect("w"), Some(proof));
            w.commit_seq = w.commit_seq.checked_add(1).expect("test commit");
            assert!(reader.verified_history_event(&w).expect("wrong").is_none());
        }
        let mut vers = self.versions.iter().peekable();
        let mut active = None;
        for seq in 1..=self.head.commits {
            if let Some(v) = vers.next_if(|v| v.commit_seq == seq) {
                active = Some(v.version);
            }
            assert_eq!(reader.definitions_version_at(seq).expect("ver"), active);
        }
        let row = store.obj(MAIN_WORLD, ITEM, "item-1");
        assert_eq!(row.is_some(), self.item.is_some());
        if let (Some(r), Some((name, note))) = (row, &self.item) {
            assert_eq!(
                r.values.get("name").and_then(Value::as_str),
                Some(name.as_str())
            );
            assert_eq!(
                r.values.get("note").and_then(Value::as_str),
                note.as_deref()
            );
        }
    }

    fn commit_ver(store: &mut FaultStore, w: FactWriteRow, at: u64, ver: u64) {
        let CommitOutcome::Committed(r) = store.put_at(w, at) else {
            panic!("commit")
        };
        assert_eq!(r.body.definitions_version, ver);
    }

    fn apply(&mut self, store: &mut FaultStore, faults: &FaultSwitch, at: u64, step: InstallStep) {
        let ver = self.versions.last().map_or(0, |i| i.version);
        match step {
            InstallStep::Write => {
                let name = format!("item-{at}");
                let note = self.with_note.then(|| format!("note-{at}"));
                Self::commit_ver(store, put(&name, note.as_deref()), at, ver);
                self.item = Some((name, note));
            }
            InstallStep::Delete => {
                if self.item.take().is_none() {
                    return;
                }
                Self::commit_ver(store, delete_row(ITEM, "item-1"), at, ver);
            }
            InstallStep::DropNote if self.item.as_ref().is_some_and(|(_, n)| n.is_some()) => {
                assert_mig_refused(store.try_inst(&model(false), "narrow", at, Some(ver)));
                return;
            }
            InstallStep::StaleVersion => {
                let stale = ver.checked_sub(1).expect("installed version");
                let res = store.try_inst(&model(false), "stale", at, Some(stale));
                assert!(matches!(
                    res,
                    Err(CellError::DefinitionVersionConflict {
                        expected: Some(e),
                        actual: Some(a),
                    }) if e == stale && a == ver
                ));
                return;
            }
            InstallStep::Fault(kind, stmt) => {
                faults.arm(EngineFault {
                    kind,
                    transaction: 0,
                    at_statement: stmt,
                });
                let r = store.try_inst(&model(true), "faulted", at, Some(ver));
                assert!(faults.disarm() && r.is_err());
                return;
            }
            InstallStep::Install(l) => self.install(store, at, ver, self.with_note, l),
            InstallStep::AddNote => self.install(store, at, ver, true, None),
            InstallStep::DropNote => self.install(store, at, ver, false, None),
            InstallStep::Reopen => return,
        }
        let head = store.ledger_ok();
        assert_eq!(head.commits, self.head.commits.checked_add(1).expect("c"));
        self.head = head;
    }

    fn install(&mut self, s: &mut FaultStore, at: u64, ver: u64, note: bool, lay: Option<i64>) {
        let cand = model(note);
        let mut input = install_input(&format!("v{at}"), at, &cand);
        if let Some(x) = lay {
            input.layout = Some(layout_sidecar(x));
            if input.layout != self.layout {
                self.layout.clone_from(&input.layout);
                self.layout_revision = self.layout_revision.checked_add(1).expect("rev");
            }
        }
        let rcpt = input.receipt_sha256.clone();
        let inst = s
            .install_definitions(cand, input, Some(ver), SCOPE)
            .expect("install");
        let nv = ver.checked_add(1).expect("v");
        let nc = self.head.commits.checked_add(1).expect("c");
        let exp = (nv, nc, self.layout_revision);
        assert_eq!((inst.version, inst.commit_seq, inst.layout_revision), exp);
        assert_eq!(
            (inst.receipt_sha256.as_str(), &inst.layout),
            (rcpt.as_str(), &self.layout)
        );
        self.versions.push(inst);
        self.with_note = note;
    }
}

#[test]
fn definition_history_matches_install_and_fact_transitions() {
    use EngineFaultKind::{Crash, Io};
    use InstallStep::{AddNote, Delete, DropNote, Fault, Install, Reopen, StaleVersion, Write};
    use hegel::generators as gs;
    let open = |path: &Path, faults: &FaultSwitch, with_note| {
        let eng = NativeEngine::open(path, StoreOptions::default()).expect("db");
        let fe = FaultEngine::new(eng, faults.clone());
        HostStore::from_engine(fe, model(with_note)).expect("reopen")
    };
    let cfg = hegel::Settings::new()
        .test_cases(24)
        .derandomize(true)
        .database(None);
    hegel::Hegel::new(|tc| {
        let dir = tempfile::tempdir().expect("dir");
        let path = dir.path().join("definitions.sqlite");
        let faults = FaultSwitch::default();
        let mut store = open(&path, &faults, false);
        let mut hist = InstallHistory {
            versions: vec![],
            head: LedgerHead::genesis(),
            layout: None,
            layout_revision: 0,
            item: None,
            with_note: false,
        };
        let stmt = tc.draw(gs::integers::<u32>().max_value(100));
        let mut choices = vec![Write, Delete, AddNote, DropNote, StaleVersion, Reopen];
        choices.extend([Install(None), Install(Some(10)), Install(Some(20))]);
        choices.extend([Fault(Io, stmt), Fault(Crash, stmt)]);
        let steps = tc.draw(gs::vecs(gs::sampled_from(choices)).max_size(10));
        let mut prefix = vec![Install(Some(10)), Write, AddNote, Install(Some(10))];
        prefix.extend([Install(Some(20)), Write, DropNote, StaleVersion]);
        prefix.extend([Fault(Io, 0), Fault(Crash, 0), Delete, DropNote, AddNote]);
        prefix.push(Reopen);
        for (at, step) in (1..).zip(prefix.into_iter().chain(steps)) {
            hist.apply(&mut store, &faults, at, step);
            if matches!(step, Reopen | Fault(Crash, _)) {
                drop(store);
                store = open(&path, &faults, hist.with_note);
            }
            hist.check(&store);
        }
        assert!(hist.versions.len() >= 4);
    })
    .settings(cfg)
    .run();
}

const PARENT_TY: &str = r#"{"name":"defs.Parent","properties":[{"id":"title","type":{"kind":"text"}}],"links":[{"id":"lines","target":"defs.Line","cardinality":{"to":"many","from":"one"}}]}"#;
const OWNED_COLL: &str = r#"[{"id":"lines","childType":"defs.Line","rowIdProperty":"row_id","orderingKey":"idx","cascadeOnParentDelete":true,"maxRows":10}]"#;
const LINE_TY: &str = r#"{"name":"defs.Line","properties":[{"id":"row_id","type":{"kind":"text"}},{"id":"idx","type":{"kind":"integer"}},{"id":"label","type":{"kind":"text"}}]}"#;
const LINE_FACT: &str = r#"{"row_id":"line-1","idx":1,"label":"line"}"#;
const MANIFEST_FACT: &str =
    r#"{"parentType":"defs.Parent","parentKey":"parent-1","collectionId":"lines","rowIds":[]}"#;

proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(5))]
    #[test]
    fn live_owned_collections_allow_only_bound_widening(wider in 11u64..100) {
        let kr = norn_cell::kernel_record_types();
        let owned_rec = json!(kr.into_iter().find(|r| r.name.as_str() == OWNED_ROWS_TYPE));
        let mk = |owned: bool| {
            let mut p = j(PARENT_TY);
            if owned {
                p["ownedCollections"] = j(OWNED_COLL);
            }
            model_from_json(vec![p, j(LINE_TY), owned_rec.clone()])
        };
        let (plain, owned) = (mk(false), mk(true));
        let changed = |max_rows, casc| {
            let mut snap = owned.definitions_snapshot();
            for t in &mut snap.object_types {
                for c in &mut t.owned_collections {
                    c.max_rows = WholeNumber(max_rows);
                    c.cascade_on_parent_delete = casc;
                }
            }
            Model::from_snapshot(&snap).expect("m")
        };
        let parent = || json_fact("defs.Parent", "parent-1", json!({"title": "order"}));
        let line = || json_fact("defs.Line", "line-1", j(LINE_FACT));
        let manifest = || json_fact(OWNED_ROWS_TYPE, "manifest", j(MANIFEST_FACT));
        for pre in [false, true] {
            let mut s = seeded(&plain, "plain");
            if pre {
                s.put_at(line(), 2);
            }
            assert_migration(&mut s, &owned, 1, 3, !pre);
        }
        for with_rows in [false, true] {
            let mut s = seeded(&owned, "owned");
            let links = if with_rows {
                vec![typed_link(
                    "defs.Parent",
                    "lines",
                    "parent-1",
                    "line-1",
                    "defs.Line",
                )]
            } else {
                vec![]
            };
            let child = if with_rows { line() } else { manifest() };
            seed_batch(&mut s, 2, MAIN_WORLD, vec![parent(), child], links);
            assert_migration(&mut s, &plain, 1, 3, false);
            assert_migration(&mut s, &changed(wider, true), 1, 4, true);
            assert_migration(&mut s, &changed(10, true), 2, 5, false);
            assert_migration(&mut s, &changed(wider, false), 2, 5, false);
            if with_rows {
                assert!(s.obj(MAIN_WORLD, "defs.Line", "line-1").is_some());
            }
        }
    }
}

const ADDED_INV: &str = r#"{"name":"defs.Added","extends":"defs.Item","invariants":[{"id":"non_negative_total","classification":"integrity","rule":{"ruleId":"non_negative_total","ruleVersion":"3","params":{},"output":{"kind":"bool"},"program":{"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"int","lo":"-9223372036854775808","hi":"9223372036854775807"},"op":{"kind":"read","path":{"alias":"self","property":"total"}}},{"id":1,"ty":{"kind":"int","lo":"-9223372036854775808","hi":"9223372036854775807"},"op":{"kind":"const","value":{"kind":"int","value":0}}},{"id":2,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"ge","lhs":0,"rhs":1}}],"result":2}}},"message":"total must be non-negative"}]}"#;
const QUAL_INV: &str = r#"{"name":"defs.Item","properties":[{"id":"name","type":{"kind":"text"}}],"invariants":[{"id":"name_invariant","classification":"quality","rule":{"ruleId":"name_invariant","ruleVersion":"3","params":{},"output":{"kind":"bool"},"program":{"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"bool"},"op":{"kind":"const","value":{"kind":"bool","value":false}}}],"result":0}}},"message":"q"}]}"#;

proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(3))]
    #[test]
    fn invariant_scans_skip_unaffected_types_and_enforce_budgets(population in 4097usize..4140) {
        use CellError::{
            DefinitionInvariantBudgetExceeded as Budget, DefinitionInvariantViolation as Viol,
        };
        let tm = |inv| total_invariant_model(true, None, inv);
        for unchanged in [false, true] {
            let base = tm(unchanged);
            let other = if unchanged {
                json!({"name": "defs.Added"})
            } else {
                j(ADDED_INV)
            };
            let mut objs = base.definitions_snapshot().object_types;
            objs.push(from_v(other));
            let mut s = seeded(&base, "old");
            s.put_at(total_fact(ITEM, "known-bad", -1), 2);
            let cand = Model::from_definitions(&objs, &[]).expect("m");
            assert_eq!(
                check_and_install(&mut s, &cand, 1, 3).expect("ok").version,
                2
            );
        }
        let row = |i, v: &str| put_type(ITEM, &format!("row-{i}"), v, None);
        let named = |n: usize, v: &str| (0..n).map(|i| row(i, v)).collect::<Vec<_>>();
        let mut s = seeded(&model(false), "old");
        seed_batch(&mut s, 2, MAIN_WORLD, named(population, "legacy"), vec![]);
        let qual = model_from_json(vec![j(QUAL_INV)]);
        assert_eq!(
            check_and_install(&mut s, &qual, 1, 3).expect("q").version,
            2
        );
        assert!(s.obj(MAIN_WORLD, ITEM, "row-0").is_some());

        let rules = j(include_str!("../../../fixtures/law-ir/name-scan.json"));
        for (rows, len, case) in [
            (35, 1, "reject"),
            (4_096, 1, "accept"),
            (4_097, 1, "accept"),
            (128, 10_000, "length"),
        ] {
            let mut s = seeded(&model(false), "u");
            seed_batch(&mut s, 2, MAIN_WORLD, named(rows, &"n".repeat(len)), vec![]);
            let mut def = item_type(vec![text_property("name")]);
            def["invariants"] = json!([{"id":"name_invariant","classification":"integrity","rule":rules[case],"message":"m"}]);
            match (
                rows,
                check_and_install(&mut s, &model_from_json(vec![def]), 1, 3),
            ) {
                (
                    35,
                    Err(Viol {
                        violations,
                        truncated: true,
                    }),
                ) => assert_eq!(violations.len(), 32),
                (4_096, Ok(inst)) => assert_eq!(inst.version, 2),
                (
                    4_097,
                    Err(Budget {
                        resource: Rows,
                        limit: 4_096,
                        scanned: 4_096,
                        object: None,
                    }),
                ) => {}
                (
                    128,
                    Err(Budget {
                        resource: Fuel,
                        limit: 1_000_000,
                        scanned,
                        object: Some(_),
                    }),
                ) => {
                    assert!(scanned <= 128);
                }
                other => panic!("unexpected {other:?}"),
            }
        }
    }
}

const EXTRA_COLS: &str = r#"[{"id":"occurred_at","type":{"kind":"timestamp","timezone":"utc"},"default":"2024-02-29T12:30:00+02:30"},{"id":"zz_record","type":{"kind":"record","members":[{"id":"amount","type":{"kind":"decimal","scale":2}}]},"constraints":{"nullable":true},"default":{"amount":"1.25"}},{"id":"tag","type":{"kind":"text"},"default":"backfilled"},{"id":"enabled","type":{"kind":"boolean"},"default":true}]"#;
const ROWID_COLS: &str = r#"[{"id":"rowid","type":{"kind":"text"},"default":"property-rowid"},{"id":"enabled","type":{"kind":"boolean"},"default":true},{"id":"extra","type":{"kind":"text"},"constraints":{"nullable":true}}]"#;

proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(5))]
    #[test]
    fn backfilled_values_preserve_defaults_and_rowid_aliases(original in "[a-z]{1,29}") {
        let extra_cols: Vec<Json> = from_v(j(EXTRA_COLS));
        for extra in [0, 110] {
            let orig = model_from_json(vec![item_type(item_fields(extra).collect())]);
            let props = item_fields(extra).chain(extra_cols.clone()).collect();
            let cand = model_from_json(vec![item_type(props)]);
            let tbl = cand.schema().object_table(ITEM).expect("t");
            let mut s = seeded(&orig, "before");
            s.put_at(put(original.as_str(), None), 2);
            check_and_install(&mut s, &cand, 1, 3).expect("ok");
            let row = s.obj(MAIN_WORLD, ITEM, "item-1").expect("r");
            let rec = Value::from_json_text(r#"{"amount":1.25}"#).expect("r");
            let exp = [
                ("occurred_at", Value::from("2024-02-29T10:00:00Z")),
                ("zz_record", rec),
                ("tag", Value::from("backfilled")),
                ("enabled", Value::Bool(true)),
            ];
            for (id, val) in exp {
                let cols = &tbl.columns;
                let col = cols.iter().find(|c| c.property.as_str() == id).expect("c");
                assert_eq!(
                    (col.column.is_none(), row.values.get(id)),
                    (extra > 0, Some(&val))
                );
            }
            let upd = json_fact(
                ITEM,
                "item-1",
                json!({"name": original.as_str(), "enabled": false}),
            );
            s.put_at(upd, 4);
            let got = s.obj(MAIN_WORLD, ITEM, "item-1").expect("r");
            assert_eq!(got.values.get("enabled"), Some(&Value::Bool(false)));
        }

        let rowid_m = |add: bool| {
            let mut p: Vec<_> = item_fields(92).collect();
            if add {
                p.extend(from_v::<Vec<Json>>(j(ROWID_COLS)));
            }
            model_from_json(vec![item_type(p)])
        };
        let mut s = seeded(&rowid_m(false), "b");
        s.put_at(put("rowid-shadow", None), 2);
        check_and_install(&mut s, &rowid_m(true), 1, 3).expect("ovf");
        let row = s.obj(MAIN_WORLD, ITEM, "item-1").expect("r");
        for (id, v) in [
            ("rowid", Value::from("property-rowid")),
            ("enabled", Value::Bool(true)),
            ("extra", Value::Null),
        ] {
            assert_eq!(row.values.get(id), Some(&v));
        }
    }
}

proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(3))]
    #[test]
    fn additivity_only_changes_skip_scanning_stored_values(population in 4097..4140) {
        let add_m = |int: bool, scale: u64, add: bool| {
            let mut snap = model(false).definitions_snapshot();
            let a = if add { "additive" } else { "undeclared" };
            let ty = if int {
                json!({"kind": "integer", "additivity": {"kind": a}})
            } else {
                json!({"kind": "decimal", "scale": scale, "additivity": {"kind": a}})
            };
            snap.object_types[0]
                .properties
                .push(from_v(json!({"id": "amount", "type": ty})));
            Model::from_snapshot(&snap).expect("m")
        };
        for (int, scale, ok) in [(true, 3, true), (false, 3, true), (false, 2, false)] {
            let mut s = seeded(&add_m(int, 3, false), "na");
            let mk = |i| {
                json_fact(
                    ITEM,
                    &format!("row-{i}"),
                    json!({"name": "item", "amount": 1}),
                )
            };
            seed_batch(&mut s, 2, MAIN_WORLD, (0..population).map(mk).collect(), vec![]);
            let r = check_and_install(&mut s, &add_m(int, scale, true), 1, 3);
            if ok {
                assert_eq!(r.expect("ok").version, 2);
            } else {
                assert_mig_msg(r, "4,096-row migration scan limit");
            }
        }
    }
}

#[test]
fn retained_law_history_rejects_substituted_models() {
    use hegel::generators as gs;
    hegel::hegel(|tc| {
        let nums = gs::vecs(gs::integers::<u16>().max_value(999));
        let vals = tc.draw(nums.min_size(2).max_size(5));
        let mut s = HostStore::open_in_memory(model(false)).expect("s");
        let mut retained = Vec::new();
        for (ver, val) in (1_u64..).zip(vals) {
            let expr = format!("self.name != 'bad-{ver}-{val}'");
            let (cand, input) = governing_law_input(&expr, ver);
            let laws = cand.governing_laws(ITEM).expect("laws");
            let bytes = serde_json::to_vec(&cand.definitions_snapshot()).expect("e");
            let dec = serde_json::from_slice(&bytes).expect("d");
            let restored = Model::from_snapshot(&dec).expect("r");
            assert_eq!(restored.model_hash(), cand.model_hash());
            assert_eq!(restored.governing_laws(ITEM).expect("l"), laws);
            let (sub, _) = governing_law_input(&format!("self.name != 'other-{val}'"), ver);
            assert_ne!(sub.model_hash(), cand.model_hash());
            assert_eq!(sub.ddl_hash(), cand.ddl_hash());
            let prev = ver.checked_sub(1).expect("installed version");
            let (before, active) = (s.ledger_ok(), s.defs(None));
            for wrong in [model(false), sub] {
                let res = s.install_definitions(wrong, input.clone(), Some(prev), SCOPE);
                assert!(matches!(
                    res,
                    Err(CellError::DefinitionReceiptInvalid(_) | CellError::LegacyLawSnapshot)
                ));
                assert_eq!(
                    (s.ledger_ok(), s.defs(None)),
                    (before.clone(), active.clone())
                );
            }
            let inst = s
                .install_definitions(cand, input, Some(prev), SCOPE)
                .expect("ok");
            assert_eq!(inst.version, ver);
            retained.push((ver, laws));
            for (p, exp) in &retained {
                assert_eq!(&s.read().governing_laws_at(*p, ITEM).expect("l"), exp);
            }
            assert!(s.read().governing_laws_at(99, ITEM).is_err());
        }
    });
}

proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(5))]
    #[test]
    fn law_scope_and_modality_are_checked_before_rows(at in 2u64..40) {
        let (base, base_in) = governing_law_input("self.name != 'bad'", 1);
        let mut snap = base.definitions_snapshot();
        snap.object_types
            .push(from_v(json!({"name": "defs.Child", "extends": ITEM})));
        let inh = Model::from_snapshot(&snap).expect("m");
        assert_eq!(
            inh.governing_laws("defs.Child").expect("c"),
            inh.governing_laws(ITEM).expect("i")
        );
        let with_law = |patch: fn(&mut Json)| {
            let mut ms = snap.clone();
            let mut l = serde_json::to_value(&ms.law_artifacts[0]).expect("l");
            patch(&mut l);
            ms.law_artifacts[0] = from_v(l);
            Model::from_snapshot(&ms).expect("m")
        };
        let app_root: fn(&mut Json) = |l| {
            l["payload"]["scope"]["root"] = json!({"kind": "app", "id": "defs"});
        };
        let mixed = with_law(|l| l["payload"]["scope"]["objectTypes"] = json!([ITEM, "defs.Child"]));
        let err = mixed.governing_laws("defs.Child").expect_err("mixed");
        let unsup = "core.laws.unsupported_semantics";
        assert!(matches!(err, CellError::UnsupportedLawScope { .. }));
        assert!(err.to_string().contains(unsup));
        assert!(matches!(
            with_law(app_root).governing_laws(ITEM),
            Err(CellError::UnsupportedLawScope { .. })
        ));

        let mut s = HostStore::open_in_memory(base.clone()).expect("s");
        s.install_definitions(base, base_in, Some(0), SCOPE)
            .expect("v1");
        let patches: [fn(&mut Json); 2] = [app_root, |l| {
            l["payload"]["modality"] = json!({"kind": "eventually"});
        }];
        for patch in patches {
            let (cand, mut inp) = governing_law_input("self.name != 'bad'", at);
            let mut arts: Vec<Json> = serde_json::from_str(&inp.canonical_set).expect("a");
            patch(arts.iter_mut().find(|a| a["kind"] == "law").expect("l"));
            let envs: Vec<ArtifactEnvelope> = from_v(Json::Array(arts));
            inp.canonical_set = canon_of(&envs);
            let m = cand.with_governing_laws(&envs).expect("m");
            match s.install_definitions(m, inp, Some(1), SCOPE) {
                Err(CellError::DefinitionLawRefused {
                    checked: 0,
                    findings,
                    ..
                }) => {
                    assert!(findings.iter().any(|f| f.message.contains(unsup)));
                }
                other => panic!("got {other:?}"),
            }
        }
    }
}

const CORRUPT_ROOT: &str = r"UPDATE _norn_fact_values SET root_type='defs.Child' WHERE object_type='defs.Child' AND version=1";

proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(5))]
    #[test]
    fn historical_identity_survives_type_removal_and_reparenting(unrelated in 1_u64..12) {
        let lim = ReactiveLimits::from_profile(&ResourceLimitProfile::norn_limits_v1());
        let mk = |parent: Option<&str>| {
            let mut d = vec![
                json!({"name": "defs.A", "properties": [text_property("name")]}),
                json!({"name": "defs.B", "properties": [text_property("name")]}),
            ];
            if let Some(p) = parent {
                d.push(json!({"name": "defs.Child", "extends": p}));
            }
            model_from_json(d)
        };
        let wr = |k: &str| json_fact(k, "same", json!({"name": "retained"}));
        for (old_r, new_r) in [("defs.B", "defs.A"), ("defs.A", "defs.B")] {
            {
                let orig = mk(Some(old_r));
                let dir = tempfile::tempdir().expect("dir");
                let path = dir.path().join("cell.sqlite");
                let mut s = open_at(&path, orig.clone());
                s.inst(&orig, "id-v1", 1, Some(0));
                for v in 1..=unrelated {
                    s.put_at(wr(new_r), v.saturating_add(1));
                }
                let at = unrelated.saturating_add(2);
                s.put_at(wr("defs.Child"), at);
                let cut = KnowledgeCutoff {
                    recorded_at: LogicalTime::from_millis(at),
                    frontier: at,
                };
                s.put_at(delete_row("defs.Child", "same"), at.saturating_add(1));
                let load_ev = |s: &HostStore, kind| {
                    let mut bud = DecodeBudget::new(&lim);
                    s.read()
                        .fact_evidence_known_at_with_budget(MAIN_WORLD, kind, "same", cut, &mut bud)
                };
                for (idx, parent) in (0_u64..).zip([None, Some(new_r)]) {
                    let cand = mk(parent);
                    let ts = at.saturating_add(idx).saturating_add(2);
                    s.inst(&cand, "id-next", ts, Some(idx.saturating_add(1)));
                    drop(s);
                    s = open_at(&path, cand);
                    for kind in ["defs.Child", old_r] {
                        let HistoricalEvidence::Found(p) = load_ev(&s, kind).expect("ok") else {
                            panic!("lost")
                        };
                        let snap = p.snapshot();
                        assert_eq!((snap.root_type.as_str(), snap.version), (old_r, 1));
                    }
                }
                let raw = rusqlite::Connection::open(&path).expect("c");
                raw.execute(CORRUPT_ROOT, []).expect("u");
                assert!(load_ev(&s, "defs.Child").is_err());
            }
        }
    }
}

const SUB_BASE: &str = r#"[{"name":"crm.Customer","properties":[{"id":"customer_number","type":{"kind":"text"}}]},{"name":"crm.KeyAccount","extends":"crm.Customer","properties":[{"id":"account_manager","type":{"kind":"text"}}]},{"name":"test.Sub","extends":"crm.KeyAccount","identity":[]},{"name":"test.Leaf","extends":"test.Sub"}]"#;

proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(5))]
    #[test]
    fn subtype_composite_keys_track_concrete_rows(manager in "mgr-[a-z]{1,20}") {
        let sub_m = |key: bool| {
            let mut defs: Vec<Json> = from_v(j(SUB_BASE));
            if key {
                let props = ["account_manager", "customer_number"];
                defs[2]["identity"] = json!([{"name": "by_manager", "properties": props}]);
            }
            model_from_json(defs)
        };
        let acc = |ty: &str, k: &str, mgr: &str, num: &str| {
            json_fact(
                ty,
                k,
                json!({"account_manager": mgr, "customer_number": num}),
            )
        };
        let mut s = HostStore::open_in_memory(sub_m(true)).expect("s");
        s.put_at(acc("test.Sub", "a", manager.as_str(), "123"), 1);
        s.put_at(acc("test.Sub", "b", manager.as_str(), "456"), 2);
        s.put_at(acc("crm.KeyAccount", "parent", manager.as_str(), "123"), 3);
        assert_sqlite_err(&mut s, acc("test.Sub", "c", manager.as_str(), "123"), 4);
        let set_mgr = |m: &str, t| set_fact("crm.KeyAccount", "a", "account_manager", m, t);
        s.commit(&set_mgr("Pat", 5)).expect("set");
        s.put_at(acc("test.Sub", "c", manager.as_str(), "123"), 6);
        for req in [
            set_mgr(manager.as_str(), 7),
            batch(acc("test.Sub", "c", "Pat", "123"), 7),
        ] {
            assert!(matches!(s.commit(&req), Err(CellError::Sqlite(_))));
        }
        s.put_at(acc("test.Sub", "c", "Lee", "123"), 8);
        s.put_at(acc("test.Sub", "d", manager.as_str(), "123"), 9);
        s.put_at(delete_row("test.Sub", "a"), 10);
        s.put_at(acc("test.Sub", "e", "Pat", "123"), 11);

        for (num, collides) in [("123", true), ("456", false)] {
            let mut s = seeded(&sub_m(false), "sv1");
            s.put_at(acc("test.Sub", "a", manager.as_str(), "123"), 2);
            s.put_at(acc("test.Leaf", "b", manager.as_str(), num), 3);
            assert_migration(&mut s, &sub_m(true), 1, 4, !collides);
            if !collides {
                assert_sqlite_err(&mut s, acc("test.Sub", "c", manager.as_str(), num), 5);
            }
        }
    }
}

const EXT_DESC: &str = r#"[{"name":"app.Rule","extends":"app.Policy","properties":[]},{"name":"app.Leaf","extends":"app.Rule","properties":[],"identity":[{"name":"title","properties":["title"]}]}]"#;
const EXT_ORIG: &str = r#"[{"name":"app.Owner","properties":[{"id":"name","type":{"kind":"text"}}]},{"name":"app.Policy","identity":[{"name":"primary","properties":["id"]}],"properties":[{"id":"id","type":{"kind":"text"}},{"id":"title","type":{"kind":"text"}},{"id":"body","type":{"kind":"text"}}],"links":[{"id":"owner","target":"app.Owner","cardinality":{"to":"one","from":"many"}}]}]"#;
const EXT_EXT: &str = r#"[{"name":"app.Owner","properties":[{"id":"name","type":{"kind":"text"}}]},{"name":"gov.Norm","identity":[{"name":"primary","properties":["id"]}],"properties":[{"id":"id","type":{"kind":"text"}},{"id":"title","type":{"kind":"text"}},{"id":"norm_kind","type":{"kind":"text"},"default":"policy"}]},{"name":"app.Policy","extends":"gov.Norm","properties":[{"id":"body","type":{"kind":"text"}}],"links":[{"id":"owner","target":"app.Owner","cardinality":{"to":"one","from":"many"}}]}]"#;
const EXT_REM: &str = r#"[{"name":"app.Owner","properties":[{"id":"name","type":{"kind":"text"}}]},{"name":"gov.Norm","identity":[{"name":"primary","properties":["id"]}],"properties":[{"id":"id","type":{"kind":"text"}},{"id":"title","type":{"kind":"text"}},{"id":"norm_kind","type":{"kind":"text"},"default":"policy"}]},{"name":"app.Policy","extends":"gov.Norm","properties":[],"links":[{"id":"owner","target":"app.Owner","cardinality":{"to":"one","from":"many"}}]}]"#;

proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(5))]
    #[test]
    fn adding_extends_preserves_live_rows_links_and_still_refuses_removed_properties(owner in "owner-[a-z]{1,20}") {
        let from_raw = |s: &str| {
            let mut d: Vec<Json> = from_v(j(s));
            d.extend(from_v::<Vec<Json>>(j(EXT_DESC)));
            model_from_json(d)
        };
        let [orig, extended, removed] = [EXT_ORIG, EXT_EXT, EXT_REM].map(from_raw);
        let mut s = seeded(&orig, "ext-v1");
        let policy = |ty: &str, key: &str, id: &str, title: &str, body: &str| {
            json_fact(ty, key, json!({"id": id, "title": title, "body": body}))
        };
        let rows = vec![
            json_fact("app.Owner", owner.as_str(), json!({"name": "Legal"})),
            policy("app.Leaf", "p-1", "POL-1", "Retention", "Keep 7y"),
            policy("app.Policy", "p-2", "POL-2", "Access", "Least priv"),
        ];
        seed_batch(
            &mut s,
            2,
            MAIN_WORLD,
            rows,
            vec![add_link("app.Policy", "owner", "p-1", owner.as_str())],
        );
        let orphan = "removing property `app.Policy.body` would orphan stored values";
        assert_mig_msg(check_and_install(&mut s, &removed, 1, 3), orphan);
        let mut big = seeded(&orig, "ext-big");
        let row = |i: u32| {
            let k = i.to_string();
            policy("app.Leaf", &k, &k, &k, "B")
        };
        seed_batch(
            &mut big,
            2,
            MAIN_WORLD,
            (0..2100).map(row).collect(),
            vec![],
        );
        let inp = install_input("ext-big-check", 3, &extended);
        let over = big.check_definitions_in_scope(&extended, &inp, Some(1), SCOPE);
        assert_mig_msg(over, "4,096-row");
        check_and_install(&mut s, &extended, 1, 4).expect("adding extends must migrate cleanly");
        for ty in ["app.Policy", "gov.Norm"] {
            let p = s.obj(MAIN_WORLD, ty, "p-1").expect("p-1 readable");
            let g = |k| p.values.get(k).and_then(Value::as_str);
            assert_eq!((p.object_type.as_str(), p.version), ("app.Leaf", 1));
            let got = [g("id"), g("title"), g("body"), g("norm_kind")];
            assert_eq!(got, ["POL-1", "Retention", "Keep 7y", "policy"].map(Some));
        }
        let link = s
            .read()
            .link(MAIN_WORLD, "app.Policy", "owner", "p-1", owner.as_str());
        assert!(link.expect("link").is_some());
        for ty in ["app.Policy", "app.Rule", "app.Leaf"] {
            let rd = s.read();
            assert_eq!(
                rd.version_as_of(MAIN_WORLD, ty, "p-1", 2).expect("as of"),
                1
            );
            let v = rd
                .object_at_version(MAIN_WORLD, ty, "p-1", 1)
                .expect("read");
            assert_eq!(v.expect("retained").object_type.as_str(), "app.Leaf");
        }
        assert_sqlite_err(
            &mut s,
            policy("app.Leaf", "p-3", "POL-3", "Retention", "dup"),
            5,
        );
        s.commit(&set_fact("app.Policy", "p-1", "body", "Keep 10y", 5))
            .expect("update");
        let updated = s.obj(MAIN_WORLD, "app.Policy", "p-1").expect("updated");
        assert_eq!(updated.version, 2);
        s.put_at(delete_row("app.Policy", "p-2"), 6);
        assert!(s.obj(MAIN_WORLD, "gov.Norm", "p-2").is_none());
    }
}

proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(5))]
    #[test]
    #[rustfmt::skip]
    fn live_upgrade_preserves_rows_and_refuses_tightening_and_stale_callers(minimum in 4i64..=7) {
        let v1 = total_invariant_model(true, None, false);
        let version = |minimum| {
            let mut row = item_type(vec![text_property("name"), integer_property("total", None), null_text("note")]);
            let mut inv=non_negative_total();
            inv[0]["id"]=json!("minimum");
            inv[0]["rule"]["ruleId"]=json!("minimum");
            inv[0]["rule"]["program"]["body"]["lets"][1]["op"]["value"]["value"]=json!(minimum);
            inv[0]["message"]=json!("minimum total");
            row["invariants"]=inv;
            model_from_json(vec![row])
        };
        let mut store = seeded(&v1, "v1");
        store.bind("scope", SCOPE).expect("scope");
        for (time, key, total) in [(2, "one", 3), (3, "two", 7)] {
            store.put_at(total_fact(ITEM, key, total), time);
        }
        let snapshot = |s: &HostStore| ["one", "two"].map(|key| s.obj(MAIN_WORLD, ITEM, key).expect("live row"));
        let before = snapshot(&store);
        let v2 = store.inst(&version(0), "v2", 4, Some(1));
        assert_eq!(v2.version, 2);
        let live = snapshot(&store);
        for (old, mut new) in before.into_iter().zip(live) {
            assert_eq!(new.values.remove("note"), Some(Value::Null));
            assert_eq!(new, old);
        }
        let state = store.read().dump().expect("state");
        assert!(matches!(store.try_inst(&version(minimum), "v3", 5, Some(2)), Err(CellError::DefinitionInvariantViolation { .. })));
        assert_eq!(store.defs(None), Some(v2));
        assert_eq!(store.read().dump().expect("state"), state);

        let mut host = norn_cell::SqliteCell::<(), (), ()>::new(store, SCOPE, |_| ()).expect("host");
        let refused = host.with_definitions_version(1, |host| host.commit_host_events_idempotently("stale", vec![()])).expect("version pin");
        assert!(matches!(refused, Err(CellError::DefinitionVersionConflict { expected: Some(1), actual: Some(2) })));
        assert_eq!(host.owner().read().dump().expect("state"), state);
    }
}

#[cfg(feature = "native")]
#[rustfmt::skip]
mod mitosis_split {
    use super::*;
    use norn_cell::cell_identity::CellId;
    use norn_cell::{EffectRow, MarkingDeclassification, MitosisReceipt, OutboxCommand, PartitionSide, SplitChild, SplitPlan, TimerEntry, mitosis, verify_mitosis};
    use norn_kernel::FactKey;
    use norn_kernel::cell_host::JsonObject;

    use super::super::builders::{install_input, links_batch};

    type Case = (bool, fn(&mut HostStore), &'static str);

    fn parent(identity: bool) -> (HostStore, SplitPlan) {
        let markings = if identity { "[]" } else { r#"["restricted"]"# };
        let mut def = item_type(vec![j(&format!(r#"{{"id":"name","type":{{"kind":"text"}},"markings":{markings}}}"#))]);
        def["links"] = json!([{"id":"children","target":ITEM,"cardinality":{"to":"many","from":"many"}}]);
        if identity { def["identity"] = json!([{"name": "by_name", "properties": ["name"]}]); }
        let (model, scope, mut catalog) = (model_from_json(vec![def]), json!({"orgId": "org_demo", "environmentId": "dev"}), j(ENT_TMPL));
        let (mut artifacts, marking) = (j(&model_set(&model, &scope)), json!({"id": "restricted", "label": "Restricted", "severity": "high", "category": "restricted", "mask": {"kind": "redacted"}}));
        for (field, value) in [("artifactId", json!("defs.labels.entity")), ("namespace", json!("defs")), ("name", json!("labels")), ("scope", scope), ("payload", json!({"entityVersion": "2.0", "markings": [marking]}))] { catalog[field] = value; }
        artifacts.as_array_mut().expect("artifacts").push(catalog);
        let (receipt, digest) = admission_receipt("0.1.0", "norn-zen/6");
        let input = InstalledDefinitionInput { admission_receipt: Some(receipt), ..install_input(canon_val(artifacts), digest, json!({}), 1) };
        let mut parent = HostStore::provision_definitions(NativeEngine::open_in_memory().expect("engine"), model, &input, SCOPE).expect("provision");
        let child = |id: &str| SplitChild { cell_id: CellId::try_from(id.repeat(32)).expect("child id"), scope: SCOPE.to_owned() };
        let (mut plan, mut batch) = (SplitPlan { left: child("a"), right: child("b"), command_owners: BTreeMap::new(), timer_owners: BTreeMap::new() }, writes_batch(SCOPE, 2, Vec::new()));
        for (from, to) in [("a-1", "a-2"), ("b-1", "b-2")] {
            batch.writes.extend([put_type(ITEM, from, from, None), put_type(ITEM, to, to, None)]); batch.links.push(add_link(ITEM, "children", from, to));
            for owners in [&mut plan.command_owners, &mut plan.timer_owners] { owners.insert(from.to_owned(), FactKey::new(ITEM, from)); }
            batch.effects.extend([EffectRow::Enqueue { command: command(from, None) }, EffectRow::Schedule { timer: TimerEntry { timer_id: from.to_owned(), due: 40, timer: Value::from(from) } }]);
        }
        parent.commit(&batch).expect("seed branches");
        (parent, plan)
    }

    fn command(id: &str, enqueue_position: Option<u64>) -> OutboxCommand { OutboxCommand { enqueue_position, command_id: id.to_owned(), generation: 0, idempotency_key: id.to_owned(), deadline: Some(50), command: Value::from(id) } }
    fn partition(key: &FactKey, _: &JsonObject) -> PartitionSide { if key.key.starts_with('a') { PartitionSide::Left } else { PartitionSide::Right } }
    fn commit(parent: &mut HostStore, batch: &CommitBatch) { parent.commit(batch).expect("parent commit"); }
    fn touch() -> CommitBatch { writes_batch(SCOPE, 3, vec![put_type(ITEM, "a-1", "touched", None)]) }

    fn lineage(pairs: [(&str, &str); 2]) -> CommitBatch {
        let (read, name) = (|key: &str| from_v::<norn_kernel::FactExpectation>(json!({"key": {"objectType": ITEM, "key": key}, "expected": 1})), || vec!["name".to_owned()]);
        let (writes, value_reads) = (pairs.map(|(to, _)| put_type(ITEM, to, "derived", None)).into(), pairs.map(|(to, _)| read(to)).into());
        let (write_reads, derived) = (pairs.map(|(to, from)| (FactKey::new(ITEM, to), "name".to_owned(), vec![(read(from), name())])).into(), pairs.map(|(to, _)| (FactKey::new(ITEM, to), name())).into());
        CommitBatch { marking_write_reads: write_reads, marking_derived_properties: derived, marking_value_reads: value_reads, ..writes_batch(SCOPE, 3, writes) }
    }

    type Forge = fn(&HostStore, &HostStore);
    fn forged(forge: Forge) -> Result<(), CellError> {
        let (mut parent, plan) = parent(false); commit(&mut parent, &touch());
        let (left, right, proof) = mitosis(&parent, &plan, partition)?; forge(&parent, &left); verify_mitosis(&parent, &left, &right, &proof)
    }

    proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(5))]
    #[test]
        fn mitosis_conserves_both_branches_and_binds_each_child_frontier(forgery in "[0-9a-f]{64}") {
            let (mut parent, plan) = parent(false);
            commit(&mut parent, &lineage([("a-1", "a-2"), ("b-1", "b-2")]));
            let (left, right, proof) = mitosis(&parent, &plan, partition).expect("partition");
            verify_mitosis(&parent, &left, &right, &proof).expect("conservation");
            let provisioned = [&parent, &left, &right].map(|s| s.conn.query_optional("SELECT 1 FROM _norn_meta WHERE key = 'binding:provision'", &[], |_| Ok(())).expect("meta").is_some());
            assert_eq!((provisioned, proof.left_count, proof.right_count), ([true, false, false], 2, 2));
            assert_eq!(proof.cross_boundary_links, Vec::<norn_kernel::LinkKey>::new());
            assert_eq!(mitosis(&parent, &plan, partition).expect("repeat").2, proof);
            let (hash, seq) = (forgery, proof.right_head_seq + 1);
            for forged in [MitosisReceipt { left_head_hash: hash.clone(), ..proof.clone() }, MitosisReceipt { right_head_seq: seq, ..proof.clone() },
                MitosisReceipt { logical_time: 9, ..proof.clone() }, MitosisReceipt { definition_history: hash.clone(), ..proof.clone() }, MitosisReceipt { parent_commits: hash, ..proof.clone() }] {
                assert!(matches!(verify_mitosis(&parent, &left, &right, &forged), Err(CellError::ComputeRefused("mitosis.receipt_mismatch"))), "{forged:?}");
            }
            let (mut advanced, right_copy, _) = mitosis(&parent, &plan, partition).expect("partition"); advanced.put_at(put_type(ITEM, "a-1", "advanced", None), 4);
            assert!(verify_mitosis(&parent, &advanced, &right_copy, &proof).is_err(), "an advanced child no longer matches");
            let edge = |p: &HostStore, l: &HostStore| for s in [p, l] { s.conn.execute_batch("INSERT INTO _norn_link_version SELECT world, link_table, source, 'b-2', link, source_type, target_type, 1 FROM _norn_link_version WHERE source = 'a-1'").expect("edge"); };
            let dangling = |p: &HostStore, l: &HostStore| for s in [p, l] { s.conn.execute_batch("INSERT INTO _norn_link_version SELECT world, link_table, source, 'ghost', link, source_type, target_type, 1 FROM _norn_link_version WHERE source = 'a-1'").expect("dangling"); };
            let retimed = |_: &HostStore, l: &HostStore| {
                let rec = serde_json::to_string(&l.export_record(2).expect("read").expect("record")).expect("text");
                l.conn.execute("UPDATE _norn_export_journal SET record = ?1 WHERE commit_seq = 2", &[SqlValue::Text(rec)]).expect("inline");
                let mut body = j(&l.conn.query_row("SELECT receipt FROM _norn_receipt WHERE commit_seq = 2", &[], |r| r.get::<String>(0)).expect("receipt")); body["logicalTime"] = json!(3);
                let bytes = norn_ir::canonical::canonical_json_of(&body).expect("canon"); let h = norn_ir::canonical::HashProfile::Norn1.hash_canonical_bytes(&bytes);
                l.conn.execute("UPDATE _norn_receipt SET receipt = ?1, receipt_hash = ?2 WHERE commit_seq = 2", &[SqlValue::Text(String::from_utf8(bytes).expect("utf8")), SqlValue::Text(h)]).expect("retime"); };
            let asof_child = |_: &HostStore, l: &HostStore| { l.conn.execute_batch("UPDATE _norn_fact_time_state SET commit_seq = commit_seq + 1 WHERE id = 1").expect("asof"); };
            let asof_parent = |p: &HostStore, _: &HostStore| { p.conn.execute_batch("UPDATE _norn_fact_time_state SET commit_seq = commit_seq + 1 WHERE id = 1").expect("asof"); };
            let forges: [(Forge, &str); 5] = [(edge, "mitosis.cross_boundary_link"), (dangling, "mitosis.fact_owner_missing"), (retimed, "mitosis.journal_mismatch"), (asof_child, "mitosis.receipt_mismatch"), (asof_parent, "mitosis.receipt_mismatch")];
            for (forge, code) in forges { assert!(matches!(forged(forge), Err(CellError::ComputeRefused(got)) if got == code), "{code}: {:?}", forged(forge)); }
            for (mut child, id) in [(left, "a-1"), (right, "b-1")] {
                assert_eq!((child.read().pending_commands().expect("outbox").len(), child.read().pending_timers().expect("timers").len()), (1, 1));
                let positioned = vec![EffectRow::Enqueue { command: command("late", Some(u64::MAX >> 11)) }];
                let refused = child.commit(&CommitBatch { effects: positioned, ..writes_batch(SCOPE, 4, Vec::new()) });
                assert!(matches!(refused, Err(CellError::ComputeRefused("outbox.enqueue_position_reserved"))), "{refused:?}"); child.put_at(put_type(ITEM, id, "updated", None), 4);
                for version in [None, Some(1)] { assert_eq!(child.read().effective_markings(MAIN_WORLD, ITEM, id, version).expect("markings").expect("lineage").get("name"), Some(&vec!["restricted".to_owned()])); }
            }
        }
}

    proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(3))]
    #[test]
        fn mitosis_refuses_state_that_no_single_child_can_own(child in "c[0-9a-f]{31}") {
            let cases: [Case; 9] = [
                (false, |p| commit(p, &links_batch(SCOPE, 3, vec![add_link(ITEM, "children", "a-1", "b-2")])), "mitosis.cross_boundary_link"),
                (false, |p| commit(p, &lineage([("a-1", "b-2"), ("b-1", "b-2")])), "mitosis.cross_boundary_lineage"),
                (false, |p| commit(p, &links_batch(SCOPE, 3, vec![norn_cell::LinkChange::Remove { object_type: ITEM.into(), link: "children".into(), source: "a-1".into(), target: "b-2".into(), target_type: None }])), "mitosis.cross_boundary_link"),
                (false, |p| commit(p, &CommitBatch { idempotency_key: Some("retry".to_owned()), ..touch() }), "mitosis.idempotency_fence"),
                (false, |p| commit(p, &CommitBatch { marking_predicate_reads: vec![(from_v(json!(ITEM)), vec!["name".to_owned()])], ..touch() }), "mitosis.cross_boundary_lineage"),
                (false, |p| {
                    let change: MarkingDeclassification = from_v(json!({"objectType": ITEM, "key": "a-1", "property": "name", "expectedVersion": 1,
                        "markings": ["restricted"], "actor": "officer", "reason": "approved disclosure"}));
                    let events = vec![change.ledger_event().expect("declassification event")];
                    commit(p, &CommitBatch { events, marking_declassifications: vec![change], ..writes_batch(SCOPE, 3, Vec::new()) });
                }, "mitosis.requires_declassification_evidence"),
                (false, |p| p.conn.execute_batch("CREATE TABLE stray (x); INSERT INTO stray VALUES (1)").expect("stray"), "mitosis.unsupported_cell_state"),
                (false, |p| p.conn.execute_batch("CREATE TABLE sqliteXnotes (x); INSERT INTO sqliteXnotes VALUES (1)").expect("stray"), "mitosis.unsupported_cell_state"),
                (true, |_| {}, "mitosis.cross_partition_invariant"),
            ];
            for (identity, mutate, code) in cases {
                let (mut parent, mut plan) = parent(identity); plan.left.cell_id=CellId::try_from(child.clone()).expect("generated child");
                mutate(&mut parent);
                let refused = mitosis(&parent, &plan, partition).map(|(_, _, proof)| proof);
                assert!(matches!(refused, Err(CellError::ComputeRefused(found)) if found == code), "{code}: {refused:?}");
            }
        }
}
}
