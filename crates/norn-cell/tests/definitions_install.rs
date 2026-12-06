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
    BindingIndexSpec, CellError, CellStore, CommitBatch, CommitOutcome, DefinitionReadmission,
    FactWriteRow, HistoricalEvidence, InstalledDefinitionInput, InstalledDefinitionSet,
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

fn model(with_optional_property: bool) -> Model {
    static MODELS: [OnceLock<Model>; 2] = [const { OnceLock::new() }; 2];
    MODELS[usize::from(with_optional_property)]
        .get_or_init(|| {
            let mut props = vec![text_property("name")];
            if with_optional_property {
                props.push(
                    json!({"id":"note","type":{"kind":"text"},"constraints":{"nullable":true}}),
                );
            }
            model_from_json(vec![item_type(props)])
        })
        .clone()
}
fn model_from_json(definitions: Vec<Json>) -> Model {
    let defs: Vec<norn_ir::entity_v2::object::ObjectTypeDef> = definitions
        .into_iter()
        .map(|d| serde_json::from_value(d).expect("object type decodes"))
        .collect();
    Model::from_definitions(&defs, &[]).expect("model projects")
}
fn item_type(properties: Vec<Json>) -> Json {
    json!({"name":ITEM,"properties":Json::Array(properties)})
}
fn item_fields(extra: usize) -> impl Iterator<Item = Json> {
    std::iter::once(text_property("name")).chain((0..extra).map(|i| json!({"id":format!("field_{i}"),"type":{"kind":"text"},"constraints":{"nullable":true}})))
}
fn admission_receipt(checker_version: &str, expr_profile: &str) -> (String, String) {
    let v = Value::from_json(json!({"format":"norn-checker/receipt@1","checker":{"name":"norn-checker","version":checker_version},"artifactSet":{"artifacts":[],"base":[],"sha256":"0".repeat(64)},"limitProfile":{"id":"norn.limits","version":1,"sha256":"0".repeat(64)},"exprProfile":expr_profile,"diagnostics":{"count":0,"errors":0,"sha256":"0".repeat(64)},"admitted":true})).expect("receipt");
    let receipt = String::from_utf8(v.canonical_json().expect("canon")).expect("utf8");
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
fn invariant(id: &str, expression: &str, message: &str) -> Json {
    json!([{"id": id, "expression": expression, "message": message}])
}
fn non_negative_total() -> Json {
    invariant(
        "non_negative_total",
        "self.total >= 0",
        "total must be non-negative",
    )
}

fn total_invariant_model(include_total: bool, default_total: Option<i64>, with_inv: bool) -> Model {
    let properties = std::iter::once(text_property("name"))
        .chain(include_total.then(|| integer_property("total", default_total)));
    let mut def = item_type(properties.collect());
    if with_inv {
        def["invariants"] = non_negative_total();
    }
    model_from_json(vec![def])
}

fn overflow_model(add_bool: bool) -> Model {
    let mut props: Vec<_> = item_fields(110).collect();
    if add_bool {
        props.push(json!({"id":"enabled","type":{"kind":"boolean"},"default":true}));
    }
    model_from_json(vec![item_type(props)])
}

fn keyed_item(property: &str, key_name: &str) -> Model {
    let mut def = json!({"name":ITEM,"properties":[{"id":"name","type":{"kind":"text"}}],"identity":[{"name":key_name,"properties":[property]}]});
    if property == "rank" {
        def["properties"]
            .as_array_mut()
            .expect("p")
            .push(json!({"id":"rank","type":{"kind":"integer"},"default":"5"}));
    }
    model_from_json(vec![def])
}

/// The canonical set of `model`'s definitions, declared at `scope`.
pub(crate) fn model_set(model: &Model, scope: &Json) -> String {
    let mut arts: Vec<Json> = model
        .object_types()
        .filter(|t| t.name.as_str() != OWNED_ROWS_TYPE)
        .map(|t| {
            let tn = t.name.as_str();
            let (ns, n) = tn.rsplit_once('.').unwrap_or(("definitions_test", tn));
            json!({"irVersion":"0.1","artifactId":format!("{tn}.entity"),"kind":"entity","namespace":ns,"name":n,"version":"0.1.0","lifecycle":"draft","scope":scope,"dependencies":[],"provenance":{"source":"authoring_sdk"},"payload":{"entityVersion":"2.0","objectType":t}})
        })
        .collect();
    arts.extend(model.interfaces().map(|i| {
        let tn = i.name.as_str();
        let (ns, n) = tn.rsplit_once('.').unwrap_or(("definitions_test", tn));
        json!({"irVersion":"0.1","artifactId":format!("{tn}.interface"),"kind":"entity","namespace":ns,"name":n,"version":"0.1.0","lifecycle":"draft","scope":scope,"dependencies":[],"provenance":{"source":"authoring_sdk"},"payload":{"entityVersion":"2.0","interface":i}})
    }));
    String::from_utf8(
        Value::from_json(json!(arts))
            .expect("json")
            .canonical_json()
            .expect("canon"),
    )
    .expect("utf8")
}

fn install_input(label: &str, installed_at: u64, model: &Model) -> InstalledDefinitionInput {
    let set = model_set(model, &json!({"orgId":"org_demo","environmentId":"dev"}));
    super::builders::install_input(
        set,
        format!("receipt-{label}"),
        json!({"added":{"count":1,"ids":[label]}}),
        installed_at,
    )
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
    json_fact(ty, key, json!({"name":key,"total":total}))
}

fn batch(write: FactWriteRow, logical_time: u64) -> CommitBatch {
    writes_batch(SCOPE, logical_time, vec![write])
}

fn seed_batch(
    s: &mut CellStore,
    at: u64,
    world: &str,
    writes: Vec<FactWriteRow>,
    links: Vec<LinkChange>,
) {
    let b = CommitBatch {
        world: world.into(),
        scope: SCOPE.into(),
        logical_time: at,
        writes,
        links,
        ..CommitBatch::default()
    };
    s.commit(&b).expect("fixture batch");
}

trait StoreExt {
    fn try_inst(
        &mut self,
        m: &Model,
        label: &str,
        at: u64,
        exp: Option<u64>,
    ) -> Result<InstalledDefinitionSet, CellError>;
    fn inst(
        &mut self,
        m: &Model,
        label: &str,
        at: u64,
        exp: Option<u64>,
    ) -> InstalledDefinitionSet {
        self.try_inst(m, label, at, exp).expect("install")
    }
    fn defs(&self, version: Option<u64>) -> Option<InstalledDefinitionSet>;
    fn put_at(&mut self, write: FactWriteRow, at: u64) -> CommitOutcome;
    fn ledger_ok(&self) -> LedgerHead;
    fn obj(&self, world: &str, ty: &str, key: &str) -> Option<norn_cell::ObjectRecord>;
}

impl<E: SqlEngine> StoreExt for CellStore<E> {
    fn try_inst(
        &mut self,
        m: &Model,
        label: &str,
        at: u64,
        exp: Option<u64>,
    ) -> Result<InstalledDefinitionSet, CellError> {
        self.install_definitions(m.clone(), install_input(label, at, m), exp, SCOPE)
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

fn assert_mig_refused<T: std::fmt::Debug>(r: Result<T, CellError>) {
    let err = r.expect_err("expected migration refusal");
    assert!(
        matches!(err, CellError::DefinitionMigrationRefused(_)),
        "got {err:?}"
    );
}

fn seeded(model: &Model, label: &str) -> CellStore {
    let mut store = CellStore::open_in_memory(model.clone()).expect("store");
    store.inst(model, label, 1, Some(0));
    store
}

fn check_and_install<E: SqlEngine>(
    store: &mut CellStore<E>,
    cand: &Model,
    ver: u64,
    at: u64,
) -> Result<InstalledDefinitionSet, CellError> {
    let (head, active) = (store.ledger_ok(), store.defs(None));
    let inp = install_input("candidate", at, cand);
    let checked = store.check_definitions_in_scope(cand, &inp, Some(ver), SCOPE);
    assert_eq!(
        (store.ledger_ok(), store.defs(None)),
        (head.clone(), active.clone())
    );
    let installed = store.install_definitions(cand.clone(), inp, Some(ver), SCOPE);
    match (&checked, &installed) {
        (Ok(p), Ok(a)) => {
            let next_v = ver.checked_add(1).expect("test version");
            let next_c = head.commits.checked_add(1).expect("test commit");
            assert_eq!(
                (
                    p,
                    a.version,
                    store.defs(None).as_ref(),
                    store.ledger_ok().commits
                ),
                (a, next_v, Some(a), next_c)
            );
        }
        (Err(p), Err(a)) => {
            assert_eq!(format!("{p:?}"), format!("{a:?}"));
            assert_eq!((store.ledger_ok(), store.defs(None)), (head, active));
        }
        _ => panic!("preview {checked:?} disagrees with install {installed:?}"),
    }
    installed
}

fn assert_migration<E: SqlEngine>(
    store: &mut CellStore<E>,
    candidate: &Model,
    version: u64,
    at: u64,
    allowed: bool,
) {
    let before = store.read().dump().expect("before");
    let res = check_and_install(store, candidate, version, at);
    if allowed {
        res.expect("allowed");
    } else {
        assert_mig_refused(res);
        assert_eq!(store.read().dump().expect("after"), before);
    }
}

fn governing_law_input(expression: &str, at: u64) -> (Model, InstalledDefinitionInput) {
    let plain = model(false);
    let mut input = install_input("governing-laws", at, &plain);
    let mut arts: Vec<ArtifactEnvelope> = serde_json::from_str(&input.canonical_set).expect("arts");
    arts.push(serde_json::from_value(json!({"irVersion":"0.1","artifactId":"defs.name.law","kind":"law","namespace":"defs","name":"name","version":"0.1.0","lifecycle":"draft","scope":{"orgId":"org_demo","environmentId":"dev"},"dependencies":[{"artifactId":"defs.Item.entity","kind":"entity","version":"0.1.0","required":true}],"provenance":{"source":"authoring_sdk"},"payload":{"lawVersion":"0.1","id":"defs.name","owner":"defs.controls","severity":"error","rationale":"Observed names meet the declared contract","provenance":{"source":"authoring_sdk"},"subject":"defs.Item","scope":{"root":{"kind":"entity","id":"defs.Item"},"objectTypes":["defs.Item"]},"modality":{"kind":"always"},"response":{"kind":"predicate","expression":expression}}})).expect("law"));
    let findings = norn_checker::check_artifact_set(
        &arts,
        &norn_checker::EntityArtifactSetContext {
            registry: &BTreeSet::new(),
            base: &[],
            tenant: None,
        },
    );
    assert_eq!(findings, [], "{findings:?}");
    input.canonical_set =
        String::from_utf8(norn_ir::canonical::canonical_json_of(&arts).expect("canon"))
            .expect("utf8");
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
    let v = Value::from_json(json!({"layoutVersion":"0.1","artifacts":{"defs.Item.entity":{"nodes":{"node-1":{"position":{"x":x,"y":2}}}}}})).expect("layout");
    String::from_utf8(v.canonical_json().expect("canon")).expect("utf8")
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

type FaultStore = CellStore<FaultEngine<NativeEngine>>;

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
        assert_eq!(
            (store.ledger_ok(), store.defs(None).as_ref()),
            (self.head.clone(), self.versions.last())
        );
        let reader = store.read();
        let events = reader.ledger(0).expect("ledger");
        assert_eq!(events.len(), self.versions.len());
        for (idx, (ev, inst)) in events.iter().zip(&self.versions).enumerate() {
            assert_eq!(
                (ev.commit_seq, store.defs(Some(inst.version)).as_ref()),
                (inst.commit_seq, Some(inst))
            );
            let proof = reader
                .verified_history_event(ev)
                .expect("v")
                .expect("proven");
            let prev = idx.checked_sub(1).map(|i| self.versions[i].version);
            let pv = Value::from_json(json!(prev)).expect("p");
            let iv = Value::from_json(json!(inst.version)).expect("v");
            assert_eq!(
                (proof.get("previousVersion"), ev.event.get("version")),
                (Some(&pv), Some(&iv))
            );
            assert_eq!(proof.get("version"), ev.event.get("version"));
            assert_eq!(
                ev.event.get("type").and_then(Value::as_str),
                Some("definitions.installed")
            );
            assert_eq!(
                proof.get("receiptSha256"),
                Some(&Value::from(inst.receipt_sha256.as_str()))
            );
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

    fn apply(&mut self, store: &mut FaultStore, faults: &FaultSwitch, at: u64, step: InstallStep) {
        let ver = self.versions.last().map_or(0, |i| i.version);
        match step {
            InstallStep::Write => {
                let (name, note) = (
                    format!("item-{at}"),
                    self.with_note.then(|| format!("note-{at}")),
                );
                let CommitOutcome::Committed(r) = store.put_at(put(&name, note.as_deref()), at)
                else {
                    panic!("commit")
                };
                assert_eq!(r.body.definitions_version, ver);
                self.item = Some((name, note));
            }
            InstallStep::Delete => {
                if self.item.take().is_none() {
                    return;
                }
                let CommitOutcome::Committed(r) = store.put_at(delete_row(ITEM, "item-1"), at)
                else {
                    panic!("del")
                };
                assert_eq!(r.body.definitions_version, ver);
            }
            InstallStep::DropNote if self.item.as_ref().is_some_and(|(_, n)| n.is_some()) => {
                assert_mig_refused(store.try_inst(&model(false), "narrow", at, Some(ver)));
                return;
            }
            InstallStep::StaleVersion => {
                let stale = ver.checked_sub(1).expect("installed version");
                assert!(matches!(
                    store.try_inst(&model(false), "stale", at, Some(stale)),
                    Err(CellError::DefinitionVersionConflict { expected: Some(e), actual: Some(a) }) if e == stale && a == ver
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
        assert_eq!(
            head.commits,
            self.head.commits.checked_add(1).expect("test commit")
        );
        self.head = head;
    }

    fn install(
        &mut self,
        store: &mut FaultStore,
        at: u64,
        ver: u64,
        with_note: bool,
        layout: Option<i64>,
    ) {
        let cand = model(with_note);
        let mut input = install_input(&format!("v{at}"), at, &cand);
        if let Some(x) = layout {
            input.layout = Some(layout_sidecar(x));
            if input.layout != self.layout {
                self.layout.clone_from(&input.layout);
                self.layout_revision = self.layout_revision.checked_add(1).expect("test revision");
            }
        }
        let rcpt = input.receipt_sha256.clone();
        let inst = store
            .install_definitions(cand, input, Some(ver), SCOPE)
            .expect("install");
        let next_v = ver.checked_add(1).expect("test version");
        let next_c = self.head.commits.checked_add(1).expect("test commit");
        assert_eq!(
            (inst.version, inst.commit_seq, inst.layout_revision),
            (next_v, next_c, self.layout_revision)
        );
        assert_eq!(
            (inst.receipt_sha256.as_str(), &inst.layout),
            (rcpt.as_str(), &self.layout)
        );
        self.versions.push(inst);
        self.with_note = with_note;
    }
}

#[test]
fn definition_history_matches_install_and_fact_transitions() {
    use InstallStep::{AddNote, Delete, DropNote, Fault, Install, Reopen, StaleVersion, Write};
    use hegel::generators as gs;
    let open = |path: &Path, faults: &FaultSwitch, with_note| {
        CellStore::from_engine(
            FaultEngine::new(
                NativeEngine::open(path, StoreOptions::default()).expect("db"),
                faults.clone(),
            ),
            model(with_note),
        )
        .expect("reopen")
    };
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
        let choices = [
            Write,
            Delete,
            AddNote,
            Install(None),
            Install(Some(10)),
            Install(Some(20)),
            DropNote,
            StaleVersion,
            Fault(EngineFaultKind::Io, stmt),
            Fault(EngineFaultKind::Crash, stmt),
            Reopen,
        ];
        let steps = tc.draw(gs::vecs(gs::sampled_from(choices.as_slice())).max_size(10));
        let prefix = [
            Install(Some(10)),
            Write,
            AddNote,
            Install(Some(10)),
            Install(Some(20)),
            Write,
            DropNote,
            StaleVersion,
            Fault(EngineFaultKind::Io, 0),
            Fault(EngineFaultKind::Crash, 0),
            Delete,
            DropNote,
            AddNote,
            Reopen,
        ];
        for (at, step) in (1..).zip(prefix.into_iter().chain(steps)) {
            hist.apply(&mut store, &faults, at, step);
            if matches!(step, Reopen | Fault(EngineFaultKind::Crash, _)) {
                drop(store);
                store = open(&path, &faults, hist.with_note);
            }
            hist.check(&store);
        }
        assert!(hist.versions.len() >= 4);
    })
    .settings(
        hegel::Settings::new()
            .test_cases(24)
            .derandomize(true)
            .database(None),
    )
    .run();
}

#[test]
fn live_owned_collections_allow_only_bound_widening() {
    let owned_rec = norn_cell::kernel_record_types()
        .into_iter()
        .find(|r| r.name.as_str() == OWNED_ROWS_TYPE)
        .map_or(Json::Null, |r| json!(r));
    let mk = |owned: bool| {
        let mut p = json!({"name":"defs.Parent","properties":[{"id":"title","type":{"kind":"text"}}],"links":[{"id":"lines","target":"defs.Line","cardinality":{"to":"many","from":"one"}}]});
        if owned {
            p["ownedCollections"] = json!([{"id":"lines","childType":"defs.Line","rowIdProperty":"row_id","orderingKey":"idx","cascadeOnParentDelete":true,"maxRows":10}]);
        }
        model_from_json(vec![
            p,
            json!({"name":"defs.Line","properties":[{"id":"row_id","type":{"kind":"text"}},{"id":"idx","type":{"kind":"integer"}},{"id":"label","type":{"kind":"text"}}]}),
            owned_rec.clone(),
        ])
    };
    let (plain, owned) = (mk(false), mk(true));
    let changed = |max_rows, casc| {
        let mut snap = owned.definitions_snapshot();
        let c = snap
            .object_types
            .iter_mut()
            .flat_map(|t| &mut t.owned_collections)
            .next()
            .expect("c");
        c.max_rows = WholeNumber(max_rows);
        c.cascade_on_parent_delete = casc;
        Model::from_snapshot(&snap).expect("m")
    };
    let parent = || json_fact("defs.Parent", "parent-1", json!({"title":"order"}));
    let line = || {
        json_fact(
            "defs.Line",
            "line-1",
            json!({"row_id":"line-1","idx":1,"label":"line"}),
        )
    };
    let manifest = || {
        json_fact(
            OWNED_ROWS_TYPE,
            "manifest",
            json!({"parentType":"defs.Parent","parentKey":"parent-1","collectionId":"lines","rowIds":[]}),
        )
    };
    for pre in [false, true] {
        let mut s = seeded(&plain, "plain");
        if pre {
            s.put_at(line(), 2);
        }
        assert_migration(&mut s, &owned, 1, 3, !pre);
    }
    for with_rows in [false, true] {
        let mut s = seeded(&owned, "owned");
        let (child, links) = if with_rows {
            (
                line(),
                vec![typed_link(
                    "defs.Parent",
                    "lines",
                    "parent-1",
                    "line-1",
                    "defs.Line",
                )],
            )
        } else {
            (manifest(), vec![])
        };
        seed_batch(&mut s, 2, MAIN_WORLD, vec![parent(), child], links);
        assert_migration(&mut s, &plain, 1, 3, false);
        assert_migration(&mut s, &changed(20, true), 1, 4, true);
        assert_migration(&mut s, &changed(10, true), 2, 5, false);
        assert_migration(&mut s, &changed(20, false), 2, 5, false);
        if with_rows {
            assert!(s.obj(MAIN_WORLD, "defs.Line", "line-1").is_some());
        }
    }
}

#[test]
fn invariant_scans_skip_unaffected_types_and_enforce_budgets() {
    let (plain_t, inv_t) = (
        total_invariant_model(true, None, false),
        total_invariant_model(true, None, true),
    );
    for unchanged in [false, true] {
        let (base, other) = if unchanged {
            (&inv_t, json!({"name":"defs.Added"}))
        } else {
            (
                &plain_t,
                json!({"name":"defs.Added","extends":ITEM,"invariants":[{"id":"non_negative_total","expression":"self.total >= 0","message":"nonnegative"}]}),
            )
        };
        let mut objs = base.definitions_snapshot().object_types;
        objs.push(serde_json::from_value(other).expect("o"));
        let mut s = seeded(base, "old");
        s.put_at(total_fact(ITEM, "known-bad", -1), 2);
        assert_eq!(
            check_and_install(
                &mut s,
                &Model::from_definitions(&objs, &[]).expect("m"),
                1,
                3
            )
            .expect("ok")
            .version,
            2
        );
    }
    let named = |n: usize, v: &str| {
        (0..n)
            .map(|i| put_type(ITEM, &format!("row-{i}"), v, None))
            .collect::<Vec<_>>()
    };
    let mut s = seeded(&model(false), "old");
    seed_batch(&mut s, 2, MAIN_WORLD, named(4097, "legacy"), vec![]);
    let qual = model_from_json(vec![
        json!({"name":ITEM,"properties":[{"id":"name","type":{"kind":"text"}}],"invariants":[{"id":"name_invariant","classification":"quality","expression":"false","message":"q"}]}),
    ]);
    assert_eq!(
        check_and_install(&mut s, &qual, 1, 3)
            .expect("quality")
            .version,
        2
    );
    assert!(s.obj(MAIN_WORLD, ITEM, "row-0").is_some());

    for (rows, len, expr) in [
        (35, 1, "false"),
        (4_096, 1, "true"),
        (4_097, 1, "true"),
        (128, 10_000, "len(self.name) >= 0"),
    ] {
        let mut s = seeded(&model(false), "u");
        seed_batch(&mut s, 2, MAIN_WORLD, named(rows, &"n".repeat(len)), vec![]);
        let cand = model_from_json(vec![
            json!({"name":ITEM,"properties":[{"id":"name","type":{"kind":"text"}}],"invariants":[{"id":"name_invariant","expression":expr,"message":"m"}]}),
        ]);
        let r = check_and_install(&mut s, &cand, 1, 3);
        match rows {
            35 => assert!(
                matches!(r, Err(CellError::DefinitionInvariantViolation { violations, truncated: true }) if violations.len() == 32)
            ),
            4_096 => assert_eq!(r.expect("ok").version, 2),
            4_097 => assert!(matches!(
                r,
                Err(CellError::DefinitionInvariantBudgetExceeded {
                    resource: Rows,
                    limit: 4_096,
                    scanned: 4_096,
                    object: None
                })
            )),
            _ => assert!(
                matches!(r, Err(CellError::DefinitionInvariantBudgetExceeded { resource: Fuel, limit: 1_000_000, scanned, object: Some(_) }) if scanned <= 128)
            ),
        }
    }
}

#[test]
fn backfilled_values_preserve_defaults_and_rowid_aliases() {
    let extra_cols = [
        json!({"id":"occurred_at","type":{"kind":"timestamp","timezone":"utc"},"default":"2024-02-29T12:30:00+02:30"}),
        json!({"id":"zz_record","type":{"kind":"record","members":[{"id":"amount","type":{"kind":"decimal","scale":2}}]},"constraints":{"nullable":true},"default":{"amount":"1.25"}}),
        json!({"id":"tag","type":{"kind":"text"},"default":"backfilled"}),
        json!({"id":"enabled","type":{"kind":"boolean"},"default":true}),
    ];
    for extra in [0, 110] {
        let orig = model_from_json(vec![item_type(item_fields(extra).collect())]);
        let cand = model_from_json(vec![item_type(
            item_fields(extra).chain(extra_cols.clone()).collect(),
        )]);
        let tbl = cand.schema().object_table(ITEM).expect("t");
        let mut s = seeded(&orig, "before");
        s.put_at(put("original", None), 2);
        check_and_install(&mut s, &cand, 1, 3).expect("ok");
        let row = s.obj(MAIN_WORLD, ITEM, "item-1").expect("r");
        let exp = [
            ("occurred_at", Value::from("2024-02-29T10:00:00Z")),
            (
                "zz_record",
                Value::from_json_text(r#"{"amount":1.25}"#).expect("r"),
            ),
            ("tag", Value::from("backfilled")),
            ("enabled", Value::Bool(true)),
        ];
        for (id, val) in exp {
            let col = tbl
                .columns
                .iter()
                .find(|c| c.property.as_str() == id)
                .expect("c");
            assert_eq!(
                (col.column.is_none(), row.values.get(id)),
                (extra > 0, Some(&val))
            );
        }
        let upd = json_fact(ITEM, "item-1", json!({"name":"original","enabled":false}));
        s.put_at(upd, 4);
        assert_eq!(
            s.obj(MAIN_WORLD, ITEM, "item-1")
                .expect("r")
                .values
                .get("enabled"),
            Some(&Value::Bool(false))
        );
    }

    let rowid_m = |add: bool| {
        let mut p: Vec<_> = item_fields(92).collect();
        if add {
            p.extend([
                json!({"id":"rowid","type":{"kind":"text"},"default":"property-rowid"}),
                json!({"id":"enabled","type":{"kind":"boolean"},"default":true}),
                json!({"id":"extra","type":{"kind":"text"},"constraints":{"nullable":true}}),
            ]);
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

#[test]
fn additivity_only_changes_skip_scanning_stored_values() {
    let add_m = |int: bool, scale: u64, add: bool| {
        let mut snap = model(false).definitions_snapshot();
        let a = if add {
            json!({"kind":"additive"})
        } else {
            json!({"kind":"undeclared"})
        };
        let ty = if int {
            json!({"kind":"integer","additivity":a})
        } else {
            json!({"kind":"decimal","scale":scale,"additivity":a})
        };
        let prop = serde_json::from_value(json!({"id":"amount","type":ty})).expect("prop");
        snap.object_types[0].properties.push(prop);
        Model::from_snapshot(&snap).expect("m")
    };
    for (int, scale, ok) in [(true, 3, true), (false, 3, true), (false, 2, false)] {
        let mut s = seeded(&add_m(int, 3, false), "na");
        let rows = (0..4097)
            .map(|i| json_fact(ITEM, &format!("row-{i}"), json!({"name":"item","amount":1})))
            .collect();
        seed_batch(&mut s, 2, MAIN_WORLD, rows, vec![]);
        let r = check_and_install(&mut s, &add_m(int, scale, true), 1, 3);
        if ok {
            assert_eq!(r.expect("ok").version, 2);
        } else {
            assert!(
                matches!(r, Err(CellError::DefinitionMigrationRefused(m)) if m.contains("4,096-row migration scan limit"))
            );
        }
    }
}

#[test]
fn retained_law_history_rejects_substituted_models() {
    use hegel::generators as gs;
    hegel::hegel(|tc| {
        let vals = tc.draw(
            gs::vecs(gs::integers::<u16>().max_value(999))
                .min_size(2)
                .max_size(5),
        );
        let mut s = CellStore::open_in_memory(model(false)).expect("s");
        let mut retained = Vec::new();
        for (ver, val) in (1_u64..).zip(vals) {
            let (cand, input) =
                governing_law_input(&format!("self.name != 'bad-{ver}-{val}'"), ver);
            let laws = cand.governing_laws(ITEM).expect("laws");
            let dec = serde_json::from_slice(
                &serde_json::to_vec(&cand.definitions_snapshot()).expect("e"),
            )
            .expect("d");
            let restored_model = Model::from_snapshot(&dec).expect("r");
            assert_eq!(
                (
                    restored_model.model_hash(),
                    restored_model.governing_laws(ITEM).expect("l")
                ),
                (cand.model_hash(), laws.clone())
            );
            let (sub, _) = governing_law_input(&format!("self.name != 'other-{val}'"), ver);
            assert_ne!(sub.model_hash(), cand.model_hash());
            assert_eq!(sub.ddl_hash(), cand.ddl_hash());
            let (prev, before, active) = (
                ver.checked_sub(1).expect("installed version"),
                s.ledger_ok(),
                s.defs(None),
            );
            for wrong in [model(false), sub] {
                assert!(matches!(
                    s.install_definitions(wrong, input.clone(), Some(prev), SCOPE),
                    Err(CellError::DefinitionReceiptInvalid(_) | CellError::LegacyLawSnapshot)
                ));
                assert_eq!(
                    (s.ledger_ok(), s.defs(None)),
                    (before.clone(), active.clone())
                );
            }
            assert_eq!(
                s.install_definitions(cand, input, Some(prev), SCOPE)
                    .expect("ok")
                    .version,
                ver
            );
            retained.push((ver, laws));
            for (p, exp) in &retained {
                assert_eq!(&s.read().governing_laws_at(*p, ITEM).expect("l"), exp);
            }
            assert!(s.read().governing_laws_at(99, ITEM).is_err());
        }
    });
}

#[test]
fn law_scope_and_modality_are_checked_before_rows() {
    let (base, base_in) = governing_law_input("self.name != 'bad'", 1);
    let mut snap = base.definitions_snapshot();
    snap.object_types
        .push(serde_json::from_value(json!({"name":"defs.Child","extends":ITEM})).expect("c"));
    let inh = Model::from_snapshot(&snap).expect("m");
    assert_eq!(
        inh.governing_laws("defs.Child").expect("c"),
        inh.governing_laws(ITEM).expect("i")
    );
    let mut mixed = serde_json::to_value(&snap.law_artifacts[0]).expect("l");
    mixed["payload"]["scope"]["objectTypes"] = json!([ITEM, "defs.Child"]);
    let mut ms = snap.clone();
    ms.law_artifacts[0] = serde_json::from_value(mixed).expect("l");
    let err = Model::from_snapshot(&ms)
        .expect("m")
        .governing_laws("defs.Child")
        .expect_err("mixed");
    assert!(
        matches!(err, CellError::UnsupportedLawScope { .. })
            && err.to_string().contains("core.laws.unsupported_semantics")
    );
    let mut art = serde_json::to_value(&snap.law_artifacts[0]).expect("l");
    art["payload"]["scope"]["root"] = json!({"kind":"app","id":"defs"});
    snap.law_artifacts[0] = serde_json::from_value(art).expect("l");
    assert!(matches!(
        Model::from_snapshot(&snap).expect("m").governing_laws(ITEM),
        Err(CellError::UnsupportedLawScope { .. })
    ));

    let mut s = CellStore::open_in_memory(base.clone()).expect("s");
    s.install_definitions(base, base_in, Some(0), SCOPE)
        .expect("v1");
    let patches: [fn(&mut Json); 2] = [
        |l| l["payload"]["scope"]["root"] = json!({"kind":"app","id":"defs"}),
        |l| l["payload"]["modality"] = json!({"kind":"eventually"}),
    ];
    for patch in patches {
        let (cand, mut inp) = governing_law_input("self.name != 'bad'", 2);
        let mut arts: Vec<Json> = serde_json::from_str(&inp.canonical_set).expect("a");
        patch(arts.iter_mut().find(|a| a["kind"] == "law").expect("l"));
        let envs: Vec<ArtifactEnvelope> = serde_json::from_value(Json::Array(arts)).expect("e");
        inp.canonical_set =
            String::from_utf8(norn_ir::canonical::canonical_json_of(&envs).expect("c")).expect("u");
        let err = s
            .install_definitions(
                cand.with_governing_laws(&envs).expect("m"),
                inp,
                Some(1),
                SCOPE,
            )
            .expect_err("refuse");
        let CellError::DefinitionLawRefused {
            checked: 0,
            findings,
            ..
        } = err
        else {
            panic!("got {err:?}")
        };
        assert!(
            findings
                .iter()
                .any(|f| f.message.contains("core.laws.unsupported_semantics"))
        );
    }
}

#[test]
fn historical_identity_survives_type_removal_and_reparenting() {
    let lim = ReactiveLimits::from_profile(&ResourceLimitProfile::norn_limits_v1());
    for first_a in [false, true] {
        for unrelated in 1_u64..=4 {
            let mk = |parent: Option<&str>| {
                let mut d = vec![
                    json!({"name":"defs.A","properties":[{"id":"name","type":{"kind":"text"}}]}),
                    json!({"name":"defs.B","properties":[{"id":"name","type":{"kind":"text"}}]}),
                ];
                if let Some(p) = parent {
                    d.push(json!({"name":"defs.Child","extends":p}));
                }
                model_from_json(d)
            };
            let (old_r, new_r) = if first_a {
                ("defs.A", "defs.B")
            } else {
                ("defs.B", "defs.A")
            };
            let orig = mk(Some(old_r));
            let dir = tempfile::tempdir().expect("dir");
            let path = dir.path().join("cell.sqlite");
            let mut s = CellStore::open(&path, orig.clone(), StoreOptions::default()).expect("s");
            s.inst(&orig, "id-v1", 1, Some(0));
            let wr =
                |k: &str| put_row(k, "same", [("name".into(), Value::from("retained"))].into());
            for v in 1..=unrelated {
                s.put_at(wr(new_r), v.checked_add(1).expect("test clock"));
            }
            let at = unrelated.checked_add(2).expect("test clock");
            s.put_at(wr("defs.Child"), at);
            let cut = KnowledgeCutoff {
                recorded_at: LogicalTime::from_millis(at),
                frontier: at,
            };
            s.put_at(
                delete_row("defs.Child", "same"),
                at.checked_add(1).expect("test clock"),
            );
            let load_ev = |s: &CellStore, kind| {
                let mut bud = DecodeBudget::new(&lim);
                s.read()
                    .fact_evidence_known_at_with_budget(MAIN_WORLD, kind, "same", cut, &mut bud)
            };
            for (idx, parent) in (0_u64..).zip([None, Some(new_r)]) {
                let cand = mk(parent);
                let ts = at
                    .checked_add(idx)
                    .and_then(|v| v.checked_add(2))
                    .expect("t");
                s.inst(&cand, "id-next", ts, Some(idx.checked_add(1).expect("v")));
                drop(s);
                s = CellStore::open(&path, cand, StoreOptions::default()).expect("reopen");
                for kind in ["defs.Child", old_r] {
                    let HistoricalEvidence::Found(p) = load_ev(&s, kind).expect("ok") else {
                        panic!("lost")
                    };
                    let snap = p.snapshot();
                    assert_eq!((snap.root_type.as_str(), snap.version), (old_r, 1));
                }
            }
            let raw = rusqlite::Connection::open(&path).expect("c");
            let sql = "UPDATE _norn_fact_values SET root_type='defs.Child' WHERE object_type='defs.Child' AND version=1";
            raw.execute(sql, []).expect("u");
            assert!(load_ev(&s, "defs.Child").is_err());
        }
    }
}

#[test]
fn subtype_composite_keys_track_concrete_rows() {
    let sub_m = |key: bool| {
        model_from_json(vec![
            json!({"name":"crm.Customer","properties":[{"id":"customer_number","type":{"kind":"text"}}]}),
            json!({"name":"crm.KeyAccount","extends":"crm.Customer","properties":[{"id":"account_manager","type":{"kind":"text"}}]}),
            json!({"name":"test.Sub","extends":"crm.KeyAccount","identity":if key {json!([{"name":"by_manager","properties":["account_manager","customer_number"]}])} else {json!([])}}),
            json!({"name":"test.Leaf","extends":"test.Sub"}),
        ])
    };
    let acc = |ty: &str, k: &str, mgr: &str, num: &str| {
        json_fact(ty, k, json!({"account_manager":mgr,"customer_number":num}))
    };
    let mut s = CellStore::open_in_memory(sub_m(true)).expect("s");
    s.put_at(acc("test.Sub", "a", "Sam", "123"), 1);
    s.put_at(acc("test.Sub", "b", "Sam", "456"), 2);
    s.put_at(acc("crm.KeyAccount", "parent", "Sam", "123"), 3);
    assert!(matches!(
        s.commit(&batch(acc("test.Sub", "c", "Sam", "123"), 4)),
        Err(CellError::Sqlite(_))
    ));
    let set_mgr = |m: &str, t| CommitBatch {
        world: MAIN_WORLD.into(),
        scope: SCOPE.into(),
        logical_time: t,
        facts: vec![FactChange::Set {
            object_type: ObjectTypeName("crm.KeyAccount".into()),
            key: "a".into(),
            property: PropertyId("account_manager".into()),
            value: Value::from(m),
        }],
        ..CommitBatch::default()
    };
    s.commit(&set_mgr("Pat", 5)).expect("set");
    s.put_at(acc("test.Sub", "c", "Sam", "123"), 6);
    for req in [
        set_mgr("Sam", 7),
        batch(acc("test.Sub", "c", "Pat", "123"), 7),
    ] {
        assert!(matches!(s.commit(&req), Err(CellError::Sqlite(_))));
    }
    s.put_at(acc("test.Sub", "c", "Lee", "123"), 8);
    s.put_at(acc("test.Sub", "d", "Sam", "123"), 9);
    s.put_at(delete_row("test.Sub", "a"), 10);
    s.put_at(acc("test.Sub", "e", "Pat", "123"), 11);

    for (num, collides) in [("123", true), ("456", false)] {
        let mut s = seeded(&sub_m(false), "sv1");
        s.put_at(acc("test.Sub", "a", "Sam", "123"), 2);
        s.put_at(acc("test.Leaf", "b", "Sam", num), 3);
        assert_migration(&mut s, &sub_m(true), 1, 4, !collides);
        if !collides {
            assert!(matches!(
                s.commit(&batch(acc("test.Sub", "c", "Sam", num), 5)),
                Err(CellError::Sqlite(_))
            ));
        }
    }
}
#[test]
fn adding_extends_preserves_live_rows_links_and_still_refuses_removed_properties() {
    let from_raw = |s: &str| {
        let d: Vec<norn_ir::entity_v2::object::ObjectTypeDef> = serde_json::from_str(s).expect("d");
        let children: [_; 2] = serde_json::from_value(json!([
            {"name":"app.Rule","extends":"app.Policy","properties":[]},
            {"name":"app.Leaf","extends":"app.Rule","properties":[],"identity":[{"name":"title","properties":["title"]}]}
        ])).expect("descendants");
        Model::from_definitions(&[d, children.into()].concat(), &[]).expect("model")
    };
    let orig = from_raw(
        r#"[{"name":"app.Owner","properties":[{"id":"name","type":{"kind":"text"}}]},{"name":"app.Policy","identity":[{"name":"primary","properties":["id"]}],"properties":[{"id":"id","type":{"kind":"text"}},{"id":"title","type":{"kind":"text"}},{"id":"body","type":{"kind":"text"}}],"links":[{"id":"owner","target":"app.Owner","cardinality":{"to":"one","from":"many"}}]}]"#,
    );
    let extended = from_raw(
        r#"[{"name":"app.Owner","properties":[{"id":"name","type":{"kind":"text"}}]},{"name":"gov.Norm","identity":[{"name":"primary","properties":["id"]}],"properties":[{"id":"id","type":{"kind":"text"}},{"id":"title","type":{"kind":"text"}},{"id":"norm_kind","type":{"kind":"text"},"default":"policy"}]},{"name":"app.Policy","extends":"gov.Norm","properties":[{"id":"body","type":{"kind":"text"}}],"links":[{"id":"owner","target":"app.Owner","cardinality":{"to":"one","from":"many"}}]}]"#,
    );
    let removed = from_raw(
        r#"[{"name":"app.Owner","properties":[{"id":"name","type":{"kind":"text"}}]},{"name":"gov.Norm","identity":[{"name":"primary","properties":["id"]}],"properties":[{"id":"id","type":{"kind":"text"}},{"id":"title","type":{"kind":"text"}},{"id":"norm_kind","type":{"kind":"text"},"default":"policy"}]},{"name":"app.Policy","extends":"gov.Norm","properties":[],"links":[{"id":"owner","target":"app.Owner","cardinality":{"to":"one","from":"many"}}]}]"#,
    );
    let mut s = seeded(&orig, "ext-v1");
    let policy = |ty: &str, key: &str, id: &str, title: &str, body: &str| {
        json_fact(ty, key, json!({ "id":id, "title":title, "body":body }))
    };
    let rows = vec![
        json_fact("app.Owner", "o-1", json!({"name":"Legal"})),
        policy("app.Leaf", "p-1", "POL-1", "Retention", "Keep 7y"),
        policy("app.Policy", "p-2", "POL-2", "Access", "Least priv"),
    ];
    let links = vec![add_link("app.Policy", "owner", "p-1", "o-1")];
    seed_batch(&mut s, 2, MAIN_WORLD, rows, links);
    let err = check_and_install(&mut s, &removed, 1, 3).expect_err("genuine removal must refuse");
    let orphan = "removing property `app.Policy.body` would orphan stored values";
    assert!(
        matches!(&err, CellError::DefinitionMigrationRefused(m) if m.contains(orphan)),
        "{err}"
    );
    let mut big = seeded(&orig, "ext-big");
    let row = |k: String| policy("app.Leaf", &k, &k, &k, "B");
    let big_rows = (0..2100_u32).map(|i| row(i.to_string())).collect();
    seed_batch(&mut big, 2, MAIN_WORLD, big_rows, vec![]);
    let inp = install_input("ext-big-check", 3, &extended);
    let over = big
        .check_definitions_in_scope(&extended, &inp, Some(1), SCOPE)
        .expect_err("preflight must refuse over-budget dependent tables");
    assert!(
        matches!(&over, CellError::DefinitionMigrationRefused(m) if m.contains("4,096-row")),
        "{over}"
    );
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
        .link(MAIN_WORLD, "app.Policy", "owner", "p-1", "o-1");
    assert!(link.expect("link").is_some());
    for ty in ["app.Policy", "app.Rule", "app.Leaf"] {
        let reader = s.read();
        assert_eq!(
            reader
                .version_as_of(MAIN_WORLD, ty, "p-1", 2)
                .expect("as of"),
            1
        );
        let v = reader.object_at_version(MAIN_WORLD, ty, "p-1", 1);
        assert_eq!(
            v.expect("read").expect("retained").object_type.as_str(),
            "app.Leaf"
        );
    }
    let duplicate = policy("app.Leaf", "p-3", "POL-3", "Retention", "dup");
    let conflict = s.commit(&batch(duplicate, 5));
    assert!(matches!(conflict, Err(CellError::Sqlite(_))));
    let mut update = writes_batch(SCOPE, 5, vec![]);
    update.facts.push(FactChange::Set {
        object_type: ObjectTypeName("app.Policy".into()),
        key: "p-1".into(),
        property: PropertyId("body".into()),
        value: Value::from("Keep 10y"),
    });
    s.commit(&update).expect("update");
    let updated = s.obj(MAIN_WORLD, "app.Policy", "p-1").expect("updated");
    assert_eq!(updated.version, 2);
    s.put_at(delete_row("app.Policy", "p-2"), 6);
    assert!(s.obj(MAIN_WORLD, "gov.Norm", "p-2").is_none());
}
