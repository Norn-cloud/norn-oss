//! PRIVACY-1/2/4 and GUARD-ORACLE-1 through the server read and action paths.
#![cfg(not(target_arch = "wasm32"))]
#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::indexing_slicing,
    missing_docs,
    reason = "privacy correspondence"
)]

use super::governed::GovernedCommit as _;
use hegel::generators as gs;

use super::hosted_read::Mapping;
use crate::cell_fixture::{retained as retained_input, writes};
use norn_api::analytics_routes::{
    EngineAnswer, EngineCall, ExportQuery, Transport, export_objects,
};
use norn_api::authz::{AccessRequest, Authorizer, ReadRequest};
use norn_api::host::DevHost;
use norn_api::object_query::ObjectQueryParams;
use norn_api::object_review::get_object_history;
use norn_api::object_routes::{get_object_query, get_queried_object};
use norn_api::privacy::{
    DisclosedObjectHistory, DisclosedObjectQueryPage, NornRevealRequest, NornRevealed, reveal,
};
use norn_api::privacy_guard::{NornGuardRef, NornGuardRequest, NornGuarded, guard};
use norn_api::refusal::Refusal;
use norn_api::scope::{CellScope, ScopeQuery as Sq};
use norn_cell::engine::{NativeEngine, SqlEngine as _, SqlValue};
use norn_cell::{CellError, CommitBatch, FactWriteRow, HostStore, Model};
use norn_ir::RuntimeValue as V;
use norn_testkit::hegel;
use serde_json::{Value as Json, json};

const TYPE: &str = "shop.Customer";
const ORG: &str = "org_a";
const ITEM: &str = "shop.Item";
const RUN: &str = "norn.RuleRun";
const SECRET: [u8; 32] = [42; 32];
const ENT: &str = r#"{"irVersion":"0.1","kind":"entity","version":"0.1.0","lifecycle":"draft","dependencies":[],"provenance":{"source":"authoring_sdk"}}"#;
const CUST_PROPS: &str = r#"[{"id":"name","type":{"kind":"text"}},{"id":"email","type":{"kind":"text"},"constraints":{"nullable":true},"markings":["pii.contact"]}]"#;

type Host = DevHost<NativeEngine>;
type Fixture = (Host, tempfile::TempDir);
type Opt<'a> = Option<&'a [u8]>;
type RevRes = Result<NornRevealed, Refusal>;

fn j(s: &str) -> Json {
    serde_json::from_str(s).unwrap()
}
fn from_v<T: serde::de::DeserializeOwned>(v: Json) -> T {
    serde_json::from_value(v).unwrap()
}
use crate::cell_fixture::{physical_scope as physical_in, query_scope};
fn physical(org: &str) -> CellScope {
    physical_in(org, "dev")
}
fn scope(org: &str) -> Sq {
    query_scope(Some(org), Some("dev"))
}

fn open_store(dir: &tempfile::TempDir, model: Model) -> HostStore {
    let opts = norn_cell::StoreOptions::default();
    HostStore::open(&dir.path().join("cell.sqlite"), model, opts).unwrap()
}

fn open_host(store: HostStore, at: CellScope, secret: Opt<'_>) -> Host {
    let h = DevHost::from_store(store, at, |c| c.payload.clone()).unwrap();
    h.with_authorizer(Policy).with_pseudonym_secret(secret)
}

fn fixture(
    at: CellScope,
    tys: &[Json],
    msk: &[Json],
    sec: Opt<'_>,
    bs: Vec<CommitBatch>,
) -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let objects: Vec<norn_ir::ObjectTypeDef> = tys.iter().cloned().map(from_v).collect();
    let model = Model::from_definitions(&objects, &[]).unwrap();
    let mut store = open_store(&dir, model.clone());
    if !msk.is_empty() {
        let (ns, name) = objects[0].name.as_str().split_once('.').unwrap();
        let ent = |id: &str, nm: &str, payload: Json| {
            let mut e = j(ENT);
            e["artifactId"] = json!(format!("{ns}.{id}.entity"));
            e["namespace"] = json!(ns);
            e["name"] = json!(nm);
            e["scope"] = json!({"orgId": at.org_id, "environmentId": at.environment_id});
            e["payload"] = payload;
            e
        };
        let pairs = [("pii.contact", "Contact"), ("pii.secondary", "Secondary")];
        let mut marks = vec![];
        for ((id, lb), m) in pairs.into_iter().zip(msk) {
            marks.push(json!({"id":id,"label":lb,"severity":"high","category":id,"mask":m}));
        }
        let ty = json!({"entityVersion": "2.0", "objectType": objects[0]});
        let mk = json!({"entityVersion": "2.0", "markings": marks});
        let set = json!([ent(name, name, ty), ent("markings", "Markings", mk)]);
        let tag = match (ns, msk.len()) {
            ("canon", _) => "privacy-demo",
            (_, 2) => "privacy-s6",
            _ => "privacy",
        };
        let inp = retained_input(set.to_string(), tag, 1);
        store
            .install_definitions(model.clone(), inp, Some(0), &at.key())
            .unwrap();
    }
    for batch in bs {
        store.commit(&batch).unwrap();
    }
    drop(store);
    (open_host(open_store(&dir, model), at, sec), dir)
}

fn put<const N: usize>(ty: &str, id: &str, fields: [(&str, V); N]) -> FactWriteRow {
    let values = fields.into_iter().map(|(k, v)| (k.into(), v)).collect();
    FactWriteRow::Put {
        object_type: ty.into(),
        key: id.into(),
        values,
    }
}

fn put_one(ty: &str, id: &str, field: &str, value: &str) -> FactWriteRow {
    put(ty, id, [(field, V::from(value))])
}

struct Policy;
impl Authorizer for Policy {
    fn authorize(&self, _: &AccessRequest<'_>) -> Result<(), Refusal> {
        Ok(())
    }
    fn read(&self, _: &ReadRequest<'_>) -> Result<(), Refusal> {
        Ok(())
    }
    fn reveal(&self, actor: &str, marking: &str) -> bool {
        actor == "auditor" && marking == "pii.contact"
    }
}

fn customer(id: &str, name: &str, email: &str) -> FactWriteRow {
    put(TYPE, id, [("name", name.into()), ("email", email.into())])
}

fn customer_type() -> Json {
    json!({"name": TYPE, "properties": j(CUST_PROPS)})
}

fn host(org: &str, mask: &Json, secret: Opt<'_>) -> Fixture {
    host_with(org, mask, secret, &[])
}

fn host_with(org: &str, mask: &Json, sec: Opt<'_>, later: &[Vec<FactWriteRow>]) -> Fixture {
    let at = physical(org);
    let init = [
        customer("c1", "Ada", "ada@example.com"),
        customer("c2", "Ada L.", "ada@example.com"),
        customer("c3", "Grace", "grace@example.com"),
    ];
    let all = std::iter::once(init.into()).chain(later.iter().cloned());
    let bs = all.zip(2..).map(|(r, t)| writes(at.key(), t, r)).collect();
    fixture(at, &[customer_type()], std::slice::from_ref(mask), sec, bs)
}

fn read(cell: &Host, at: &Sq, actor: &str, ty: &str, id: &str) -> Json {
    wire(&get_queried_object(cell, at, Some(actor), ty, id, &Mapping).unwrap())
}

fn wire(value: &impl serde::Serialize) -> Json {
    serde_json::to_value(value).unwrap()
}

fn serialized(value: &impl serde::Serialize) -> String {
    serde_json::to_string(value).unwrap()
}

fn reveal_for(c: &Host, at: &Sq, w: &str, tgt: (&str, &str, &str), why: &str, k: &str) -> RevRes {
    let (ty, id, prop) = tgt;
    let req = NornRevealRequest {
        property: prop.into(),
        purpose: Some(why.into()),
        idempotency_key: k.into(),
    };
    reveal(c, at, Some(w), (ty, id), &req, &Mapping)
}

fn page(c: &Host, at: &Sq, w: &str, ty: &str, f: Option<Json>) -> DisclosedObjectQueryPage {
    let p = ObjectQueryParams {
        filter: f.map(|v| v.to_string()),
        ..ObjectQueryParams::default()
    };
    get_object_query(c, at, Some(w), ty, &p, &Mapping).unwrap()
}

fn pseudonym() -> Json {
    json!({"kind": "pseudonym", "subject": "Customer"})
}

#[hegel::test(crate::hegel_cases(6))]
fn pseudonyms_are_equal_exactly_when_the_withheld_values_are(tc: hegel::TestCase) {
    let emails: Vec<String> = tc.draw(
        gs::vecs(gs::from_regex("[ab]{1,2}@x[.]com"))
            .min_size(2)
            .max_size(5),
    );
    let ids: Vec<String> = (0..emails.len()).map(|i| format!("c{i}")).collect();
    let at = physical(ORG);
    let rows = ids
        .iter()
        .zip(&emails)
        .map(|(i, e)| customer(i, "N", e))
        .collect();
    let batches = vec![writes(at.key(), 2, rows)];
    let mask = [pseudonym()];
    let (cell, _dir) = fixture(at, &[customer_type()], &mask, Some(&SECRET), batches);
    let at = scope(ORG);
    let shown: Vec<Json> = ids
        .iter()
        .map(|id| read(&cell, &at, "viewer", TYPE, id)["values"]["email"].clone())
        .collect();
    for (seen, email) in shown.iter().zip(&emails) {
        let text = seen.as_str().unwrap();
        assert!(text.starts_with("Customer #") && !text.contains('@'));
        for (other, other_email) in shown.iter().zip(&emails) {
            assert_eq!(seen == other, email == other_email);
        }
    }
    let count = |value: &Json| {
        let filter = json!({"all": [{"property": "email", "op": "eq", "value": value}]});
        page(&cell, &at, "viewer", TYPE, Some(filter))
            .total
            .unwrap()
            .count
    };
    let same = emails.iter().filter(|e| **e == emails[0]).count();
    assert_eq!(count(&shown[0]), u64::try_from(same).unwrap());
    assert_eq!(count(&json!(emails[0])), 0);
}

#[derive(Clone, Copy, Debug)]
enum RevealAttempt {
    First,
    Other,
    Viewer,
    Unmarked,
}

fn assert_reveal_sequence(attempts: &[RevealAttempt]) {
    let (cell, _dir) = host("org_a", &pseudonym(), Some(&SECRET));
    let at = scope(ORG);
    let doc = read(&cell, &at, "auditor", TYPE, "c1");
    assert_eq!(doc["masked"]["email"]["revealable"], true);
    assert_ne!(doc["values"]["email"], "ada@example.com");

    let mut committed = None;
    for attempt in attempts {
        use RevealAttempt::{First, Other, Unmarked, Viewer};
        let (actor, id, prop, expected) = match attempt {
            First => ("auditor", "c1", "email", "ada@example.com"),
            Other => ("auditor", "c3", "email", "grace@example.com"),
            Viewer => ("viewer", "c1", "email", ""),
            Unmarked => ("auditor", "c1", "name", ""),
        };
        let before = cell.verified_head().unwrap();
        let tgt = (TYPE, id, prop);
        let out = reveal_for(&cell, &at, actor, tgt, "refund dispute #12", "k1");
        let after = cell.verified_head().unwrap();
        match (attempt, committed) {
            (Viewer, _) => assert_eq!(out.unwrap_err().status, http::StatusCode::FORBIDDEN),
            (Unmarked, _) => assert_eq!(out.unwrap_err().status, http::StatusCode::NOT_FOUND),
            (_, Some((bound, _))) if id != bound => {
                let c = out.unwrap_err();
                assert_eq!(
                    (c.status, c.code.as_str()),
                    (409, "reveal.idempotency_conflict")
                );
            }
            (_, bound) => {
                let rev = out.unwrap();
                assert_eq!(rev.value, V::from(expected));
                let r = &rev.receipt;
                assert_eq!(
                    (r.actor.as_str(), r.property.as_str()),
                    ("auditor", "email")
                );
                assert_eq!(r.purpose, "refund dispute #12");
                assert_eq!(r.markings, ["pii.contact"]);
                assert_eq!(r.replayed, bound.is_some());
                if let Some((_, seq)) = bound {
                    assert_eq!(r.commit_seq, seq);
                } else {
                    assert_eq!(after.seq, before.seq.saturating_add(1));
                    assert_eq!(after.commits, before.commits.saturating_add(1));
                    committed = Some((id, r.commit_seq));
                    continue;
                }
            }
        }
        assert_eq!(after, before, "{attempt:?} must leave the ledger unchanged");
    }
}

#[test]
fn reveal_sequences_bind_the_first_allowed_request() {
    use RevealAttempt::{First, Other, Unmarked, Viewer};

    let attempts = [First, Other, Viewer, Unmarked];
    hegel::Hegel::new(|c: hegel::TestCase| {
        let g = gs::vecs(gs::sampled_from(attempts.to_vec()));
        assert_reveal_sequence(&c.draw(hegel::one_of![
            gs::just(vec![First, First, Other, Viewer, Unmarked]),
            gs::just(vec![Viewer, Unmarked, Other, First, Other]),
            g.min_size(1).max_size(12),
        ]));
    })
    .settings(crate::hegel_cases(24))
    .run();
}

fn raw_store(dir: &tempfile::TempDir) -> NativeEngine {
    let opts = norn_cell::StoreOptions::default();
    NativeEngine::open(&dir.path().join("cell.sqlite"), opts).unwrap()
}

fn prompt(c: &Host, at: &Sq, w: &str, s: &str, ctx: &[&str], why: &str, k: &str) -> NornGuarded {
    let to_ref = |id: &&str| NornGuardRef {
        object_type: TYPE.into(),
        id: (*id).into(),
    };
    let req = NornGuardRequest {
        text: s.into(),
        context: ctx.iter().map(to_ref).collect(),
        purpose: Some(why.into()),
        idempotency_key: k.into(),
    };
    guard(c, at, Some(w), &req, &Mapping).unwrap()
}

fn excludes(text: &str, secrets: &[&str]) {
    for secret in secrets {
        assert!(!text.contains(secret), "{secret} in {text}");
    }
}

fn guarded_in(writes: Vec<FactWriteRow>, actor: &str, text: &str, ids: &[&str]) -> NornGuarded {
    let (cell, _dir) = host_with(ORG, &pseudonym(), Some(&SECRET), &[writes]);
    prompt(&cell, &scope(ORG), actor, text, ids, "probe", "probe")
}

fn shown(g: &NornGuarded) -> (&str, String, &[String]) {
    (&g.safe_prompt, serialized(&g.tokens), &g.withheld)
}

#[test]
fn a_reader_who_may_not_reveal_a_context_field_cannot_probe_its_value() {
    let guard = |email: &str, actor: &str, text: &str| {
        guarded_in(vec![customer("c3", "Grace", email)], actor, text, &["c3"])
    };
    hegel::Hegel::new(|tc: hegel::TestCase| {
        let name = tc.draw(gs::from_regex("[a-z]{4,8}"));
        let vip = format!("vip-{name}");
        for (guess, other) in [
            (vip.clone(), format!("{vip}-2")),
            (format!("{name}@example.com"), format!("{name}@example.org")),
        ] {
            let text = format!("Is the contact on file {guess}?");
            let equal = guard(&guess, "viewer", &text);
            let different = guard(&other, "viewer", &text);
            assert_eq!(shown(&equal), shown(&different), "{guess}");
            excludes(&equal.safe_prompt, &[other.as_str()]);
            assert!(equal.safe_prompt.contains("- email: [CUSTOMER_1]"));
        }
        let text = format!("Is the contact on file {vip}?");
        for (actor, prefix) in [
            ("viewer", text.clone()),
            ("auditor", "Is the contact on file [CUSTOMER_1]?".to_owned()),
        ] {
            assert!(guard(&vip, actor, &text).safe_prompt.starts_with(&prefix));
        }
    })
    .settings(crate::hegel_cases(6))
    .run();
}

#[test]
fn a_hidden_context_field_reads_the_same_null_or_populated() {
    let guard = |email: Option<V>| {
        let mut row = put_one(TYPE, "c4", "name", "Grace");
        if let (FactWriteRow::Put { values, .. }, Some(email)) = (&mut row, email) {
            values.insert("email".into(), email);
        }
        guarded_in(vec![row], "viewer", "Summarize this customer.", &["c4"])
    };
    hegel::Hegel::new(|tc: hegel::TestCase| {
        let email = tc.draw(gs::from_regex("[a-z]{1,12}@example[.](com|org)"));
        let populated = guard(Some(email.as_str().into()));
        assert!(populated.safe_prompt.contains("- email: [CUSTOMER_1]"));
        assert_eq!(populated.withheld, ["shop.Customer/c4.email"]);
        for email in [Some(V::Null), None] {
            assert_eq!(shown(&guard(email)), shown(&populated));
        }
    })
    .settings(crate::hegel_cases(6))
    .run();
}

fn unmarked_types() -> [Json; 2] {
    [
        json!({"name": ITEM, "properties": [{"id": "name", "type": {"kind": "text"}}]}),
        json!({"name": RUN, "properties": [{"id": "detail", "type": {"kind": "text"}}]}),
    ]
}

struct Hooked {
    inner: NativeEngine,
    hook: std::sync::Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

impl Hooked {
    fn fire(&self, sql: &str, params: &[SqlValue]) {
        let m = norn_cell::dataset_manifest::MANIFEST_EVENT;
        let has = |p: &SqlValue| matches!(p, SqlValue::Text(t) if t == m);
        if (sql.contains(m) || params.iter().any(has))
            && let Some(hook) = self.hook.lock().unwrap().take()
        {
            hook();
        }
    }
}

impl norn_cell::engine::SqlEngine for Hooked {
    fn execute(&self, sql: &str, params: &[SqlValue]) -> Result<(), CellError> {
        self.fire(sql, params);
        self.inner.execute(sql, params)
    }
    fn query(&self, sql: &str, params: &[SqlValue]) -> Result<Vec<Vec<SqlValue>>, CellError> {
        self.fire(sql, params);
        self.inner.query(sql, params)
    }

    fn transaction<T, X: From<CellError>>(&self, f: impl FnOnce() -> Result<T, X>) -> Result<T, X> {
        self.inner.transaction(f)
    }
    forward_engine_metadata!();
}

#[derive(Default)]
struct Recording(std::sync::Mutex<Vec<String>>);
impl Transport for Recording {
    fn capabilities(&self) -> norn_cell::analytics::EngineCapabilities {
        norn_cell::analytics::EngineCapabilities::DUCKDB
    }
    fn resumed(&self) -> Option<EngineAnswer> {
        None
    }
    fn call(&self, call: &EngineCall) -> Option<EngineAnswer> {
        self.0.lock().unwrap().push(call.op.clone());
        None
    }
}

#[hegel::test(crate::hegel_cases(6))]
fn an_export_never_carries_a_row_committed_after_its_marking_decision(tc: hegel::TestCase) {
    let concurrent = tc.draw(gs::booleans());
    let dir = tempfile::tempdir().unwrap();
    let types = unmarked_types().map(from_v);
    let model = Model::from_definitions(&types, &[]).unwrap();
    let lathe = put_one(ITEM, "i1", "name", "Lathe");
    let init = writes(physical(ORG).key(), 2, vec![lathe]);
    open_store(&dir, model.clone()).commit(&init).unwrap();
    let at = scope(ORG);
    let query = ExportQuery {
        org_id: at.org_id,
        environment_id: at.environment_id,
        columns: "detail".into(),
        format: Some("jsonl".into()),
    };
    let path = dir.path().join("cell.sqlite");
    let wm = model.clone();
    let write = move || {
        let opts = norn_cell::StoreOptions::default();
        let mut s = HostStore::open(&path, wm, opts).unwrap();
        let row = put_one(RUN, "r1", "detail", "secret rule detail");
        s.commit(&writes(physical(ORG).key(), 3, vec![row]))
            .unwrap();
    };
    let hook = concurrent.then(|| -> Box<dyn FnOnce() + Send> { Box::new(write) });
    let engine = Hooked {
        inner: raw_store(&dir),
        hook: std::sync::Mutex::new(hook),
    };
    let store = HostStore::from_engine(engine, model).unwrap();
    let host = DevHost::from_store(store, physical(ORG), |c| c.payload.clone()).unwrap();
    let host = host.with_authorizer(Policy);
    let transport = Recording::default();
    let outcome = export_objects(&host, &query, Some("viewer"), RUN, &Mapping, &transport);
    assert_eq!(transport.0.into_inner().unwrap().is_empty(), concurrent);
    if concurrent {
        assert_eq!(outcome.unwrap_err().status, 403);
    }
}

fn history(host: &Host, ty: &str, id: &str) -> DisclosedObjectHistory {
    get_object_history(host, &scope(ORG), Some("viewer"), ty, id, &Mapping).unwrap()
}

fn history_versions(h: &DisclosedObjectHistory) -> Vec<u64> {
    h.versions.iter().map(|v| v.version).collect()
}

#[hegel::test(crate::hegel_cases(6))]
fn history_collapses_exactly_the_writes_that_change_only_withheld_values(tc: hegel::TestCase) {
    let count = tc.draw(crate::ints::<u64>(1, 81));
    let change_at = tc
        .draw(gs::booleans())
        .then(|| tc.draw(crate::ints::<u64>(0, count.saturating_sub(1))));
    let mask = json!({"kind": "refuse"});
    let (control, _control_dir) = host(ORG, &mask, Some(&SECRET));
    let baseline = serialized(&history(&control, TYPE, "c1"));
    let commits: Vec<_> = (0..count)
        .map(|s| {
            let changed = change_at.is_some_and(|at| s >= at);
            let name = if changed { "Ada B." } else { "Ada" };
            vec![customer("c1", name, &format!("hidden-{s}@example.com"))]
        })
        .collect();
    let (host, _dir) = host_with(ORG, &mask, Some(&SECRET), &commits);
    let observed = history(&host, TYPE, "c1");
    assert!(!observed.truncated);
    excludes(&serialized(&observed), &["example.com"]);
    match change_at {
        Some(at) => assert_eq!(history_versions(&observed), [at.saturating_add(2), 1]),
        None => assert_eq!(serialized(&observed), baseline),
    }
}
