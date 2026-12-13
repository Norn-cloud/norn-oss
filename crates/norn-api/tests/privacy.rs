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
use std::collections::BTreeSet;

use super::hosted_read::Mapping;
use super::rest::{artifact, root};
use crate::cell_fixture::{main_batch, retained as retained_input, writes};
use norn_api::analytics_routes::{
    EngineAnswer, EngineCall, ExportQuery, Transport, export_objects,
};
use norn_api::authz::{AccessRequest, Authorizer, ReadRequest};
use norn_api::host::DevHost;
use norn_api::object_query::ObjectQueryParams;
use norn_api::object_review::{ValidTimeQuery, get_object_history, get_object_valid_at};
use norn_api::object_routes::{get_object_query, get_queried_object};
use norn_api::privacy::{
    DisclosedObjectHistory, DisclosedObjectQueryPage, NornRevealRequest, NornRevealed, reveal,
};
use norn_api::privacy_guard::{
    NornGuardRef, NornGuardRequest, NornGuarded, NornRestoreRequest, NornRestored, guard, restore,
};
use norn_api::refusal::Refusal;
use norn_api::scope::{CellScope, ScopeQuery as Sq};
use norn_cell::engine::{NativeEngine, SqlEngine as _, SqlValue};
use norn_cell::{CellError, CommitBatch, FactWriteRow, HostStore, Model};
use norn_checker::entity_scopes::ScopedView;
use norn_ir::{ArtifactEnvelope as Env, RuntimeValue as V};
use norn_testkit::hegel;
use serde_json::{Value as Json, json};

const TYPE: &str = "shop.Customer";
const PARTY: &str = "canon.Party";
const ORG: &str = "org_a";
const ITEM: &str = "shop.Item";
const RUN: &str = "norn.RuleRun";
const SECRET: [u8; 32] = [42; 32];
const ENT: &str = r#"{"irVersion":"0.1","kind":"entity","version":"0.1.0","lifecycle":"draft","dependencies":[],"provenance":{"source":"authoring_sdk"}}"#;
const CUST_PROPS: &str = r#"[{"id":"name","type":{"kind":"text"}},{"id":"email","type":{"kind":"text"},"constraints":{"nullable":true},"markings":["pii.contact"]}]"#;
const PARTY_TY: &str = r#"{"name":"canon.Party","properties":[{"id":"display_name","type":{"kind":"text"},"markings":["pii.contact"]},{"id":"kind","type":{"kind":"enum","values":[{"value":"person"},{"value":"organization"},{"value":"system"}]}}]}"#;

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
fn scope_in(org: &str, env: &str) -> Sq {
    query_scope(Some(org), Some(env))
}
fn scope(org: &str) -> Sq {
    scope_in(org, "dev")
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

fn party_row(id: &str, name: &str, kind: &str) -> FactWriteRow {
    put(
        PARTY,
        id,
        [("display_name", name.into()), ("kind", kind.into())],
    )
}

fn customer_type(extra: &[(Json, &str)]) -> Json {
    let mut props: Vec<Json> = from_v(j(CUST_PROPS));
    props.extend(extra.iter().map(|(p, _)| p.clone()));
    json!({"name": TYPE, "properties": props})
}

fn host(org: &str, mask: &Json, secret: Opt<'_>) -> Fixture {
    host_with(org, mask, secret, &[])
}

fn host_with(org: &str, mask: &Json, sec: Opt<'_>, later: &[Vec<FactWriteRow>]) -> Fixture {
    host_with_properties(org, mask, sec, later, &[])
}

fn with_initial(mut row: FactWriteRow, extra: &[(Json, &str)]) -> FactWriteRow {
    let FactWriteRow::Put { values, .. } = &mut row else {
        unreachable!()
    };
    for (p, v) in extra {
        values.insert(p["id"].as_str().unwrap().into(), V::from(*v));
    }
    row
}

fn host_with_properties(
    org: &str,
    mask: &Json,
    sec: Opt<'_>,
    later: &[Vec<FactWriteRow>],
    extra: &[(Json, &str)],
) -> Fixture {
    let at = physical(org);
    let init = [
        ("c1", "Ada", "ada@example.com"),
        ("c2", "Ada L.", "ada@example.com"),
        ("c3", "Grace", "grace@example.com"),
    ];
    let seed = init.map(|(i, n, e)| with_initial(customer(i, n, e), extra));
    let all = std::iter::once(seed.into()).chain(later.iter().cloned());
    let bs = all.zip(2..).map(|(r, t)| writes(at.key(), t, r)).collect();
    fixture(
        at,
        &[customer_type(extra)],
        std::slice::from_ref(mask),
        sec,
        bs,
    )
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

proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(6))]
    #[test]
    fn a_viewer_reads_stable_pseudonyms_that_keep_joins_and_counts(generated in "law_[a-z]{4,10}") {
        let (cell, _dir) = host(ORG, &pseudonym(), Some(&SECRET));
        let at = scope(ORG);
        let read = |id| read(&cell, &at, "viewer", TYPE, id);
        let first = get_queried_object(&cell, &at, Some("viewer"), TYPE, "c1", &Mapping).unwrap();
        let values = first.values.as_ref().unwrap();
        let text = values["email"].as_str().unwrap();
        assert!(text.starts_with("Customer #") && !text.contains("ada"));
        assert_eq!(wire(&first.masked["email"]),json!({"mode":"pseudonym","markings":["pii.contact"],"revealable":false}));
        assert_eq!(values["name"], V::from("Ada"));
        for id in ["c1", "c2"] {
            assert_eq!(read(id)["values"]["email"], text);
        }
        assert_ne!(read("c3")["values"]["email"], text);
        for (value, count) in [(text, 2), ("ada@example.com", 0)] {
            let filter = json!({"all": [{"property": "email", "op": "eq", "value": value}]});
            let total = page(&cell, &at, "viewer", TYPE, Some(filter)).total;
            assert_eq!(total.unwrap().count, count);
        }
        let mut distinct = BTreeSet::new();
        for r in &page(&cell, &at, "viewer", TYPE, None).records {
            let v = r.values.as_ref().unwrap();
            distinct.insert(v["email"].as_str().unwrap().to_owned());
        }
        assert_eq!(distinct.len(), 2);
        let (other, _dir) = host(generated.as_str(), &pseudonym(), Some(&SECRET));
        let other_email = &self::read(&other, &scope(generated.as_str()), "viewer", TYPE, "c1")["values"]["email"];
        assert_ne!(other_email, text);
    }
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
    use hegel::generators as gs;

    for prog in [
        [First, First, Other, Viewer, Unmarked],
        [Viewer, Unmarked, Other, First, Other],
    ] {
        assert_reveal_sequence(&prog);
    }
    let attempts = [First, Other, Viewer, Unmarked];
    let cfg = hegel::Settings::new()
        .test_cases(24)
        .database(hegel::Database::Disabled)
        .suppress_health_check([hegel::HealthCheck::TooSlow]);
    hegel::Hegel::new(|c: hegel::TestCase| {
        let g = gs::vecs(gs::sampled_from(attempts.to_vec()));
        assert_reveal_sequence(&c.draw(g.min_size(1).max_size(12)));
    })
    .settings(cfg)
    .run();
}

proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(6))]
    #[test]
    fn every_mode_is_applied_on_the_server_and_an_unkeyed_pseudonym_redacts(generated in "viewer_[a-z]{3,8}") {
        for (policy, secret, mode, value) in [
            (json!({"kind": "refuse"}), true, "refuse", None),
            (json!({"kind": "redacted"}), true, "redacted", Some("•••")),
            (json!({"kind": "last-n", "count": 4}), true, "last-n", Some("•••.com")),
            (pseudonym(), false, "redacted", Some("•••")),
        ] {
            let (cell, _dir) = host(ORG, &policy, secret.then_some(SECRET.as_slice()));
            let rec = read(&cell, &scope(ORG), generated.as_str(), TYPE, "c1");
            assert_eq!(rec["masked"]["email"]["mode"], mode);
            assert!(rec["values"].is_object());
            assert_eq!(rec["values"]["email"].as_str(), value);
            if value.is_none() {
                assert!(rec["values"].get("email").is_none());
                assert_eq!(rec["withheldProperties"], json!(["email"]));
            }
        }
    }
}

fn raw_store(dir: &tempfile::TempDir) -> NativeEngine {
    let opts = norn_cell::StoreOptions::default();
    NativeEngine::open(&dir.path().join("cell.sqlite"), opts).unwrap()
}

fn swap_retained_set(dir: &tempfile::TempDir, edit: impl FnOnce(&mut Json)) -> String {
    let raw = raw_store(dir);
    let sel = r#"SELECT "canonical_set" FROM "_norn_definition_version" WHERE "version" = 1"#;
    let held = raw.query_row(sel, &[], |r| r.get::<String>(0)).unwrap();
    let mut set = j(&held);
    edit(&mut set);
    let upd = r#"UPDATE "_norn_definition_version" SET "canonical_set" = ?1 WHERE "version" = 1"#;
    let val = SqlValue::Text(serialized(&set));
    raw.definition_writes(|| raw.execute(upd, &[val])).unwrap();
    held
}

proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(6))]
    #[test]
    fn a_marked_field_is_never_served_clear_from_an_empty_catalog(generated in "viewer_[a-z]{3,8}") {
        let (cell, dir) = host(ORG, &redacted(), Some(&SECRET));
        let read = || read(&cell, &scope(ORG), generated.as_str(), TYPE, "c1");
        let held = swap_retained_set(&dir, remove_contact_catalog);
        let doc = read();
        assert!(doc["values"].get("email").is_none());
        assert_eq!(doc["masked"]["email"]["mode"], "refuse");
        swap_retained_set(&dir, |set| *set = j(&held));
        assert_eq!(read()["values"]["email"], "•••");
    }
}

fn remove_contact_catalog(set: &mut Json) {
    let arr = set.as_array_mut().unwrap();
    arr.retain(|a| a["artifactId"] != "shop.markings.entity");
}

const PARTY_ROWS: [(&str, &str, &str); 6] = [
    ("demo/party/0001", "Amira Haddad", "person"),
    ("demo/party/0002", "River Gold Traders", "organization"),
    ("demo/party/0003", "Amira Haddad", "person"),
    ("demo/party/0004", "Karim Mansour", "person"),
    ("demo/party/0005", "Delta Refinery", "organization"),
    ("demo/party/0006", "Salma Farouk", "person"),
];

fn party_cell() -> Fixture {
    let at = physical_in("org_demo", "analytics");
    let rows = Vec::from(PARTY_ROWS.map(|(i, n, k)| party_row(i, n, k)));
    let batch = writes(at.key(), 1_793_620_800_000, rows);
    fixture(
        at,
        &[j(PARTY_TY)],
        &[pseudonym()],
        Some(&SECRET),
        vec![batch],
    )
}

fn retained(name: &str, document: &impl serde::Serialize) {
    let path = root().join("fixtures/privacy").join(name);
    let text = format!("{}\n", serde_json::to_string_pretty(document).unwrap());
    if std::env::var("NORN_BLESS").as_deref() == Ok("1") {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, &text).unwrap();
    }
    assert_eq!(std::fs::read_to_string(path).unwrap(), text, "{name}");
}

#[test]
fn oracle_retained_privacy_documents_are_the_servers_own() {
    let (cell, _dir) = party_cell();
    let at = scope_in("org_demo", "analytics");
    for actor in ["viewer", "auditor"] {
        let page = page(&cell, &at, actor, PARTY, None);
        if actor == "viewer" {
            for rec in &page.records {
                let vals = rec.values.as_ref().unwrap();
                let name = vals["display_name"].as_str().unwrap();
                assert!(name.starts_with("Customer #"));
                assert!(PARTY_ROWS.iter().all(|(_, raw, _)| !name.contains(raw)));
            }
        }
        retained(&format!("canon.Party.{actor}.page.json"), &page);
    }
    let tgt = (PARTY, "demo/party/0001", "display_name");
    let why = "KYC review for refund #4471";
    let rev = reveal_for(&cell, &at, "auditor", tgt, why, "demo-reveal-1").unwrap();
    assert_eq!(rev.value, V::from("Amira Haddad"));
    retained("canon.Party.reveal.json", &rev);
}

#[test]
fn oracle_retained_guard_documents_are_the_servers_own() {
    let (cell, _dir) = party_cell();
    let at = scope_in("org_demo", "analytics");
    let asked = "Show weekly refunds for Amira Haddad: she was charged twice on card 4111 1111 1111 1111. Reach her at amira.haddad@mail.example or +1 202 555 0132.";
    let g = prompt(
        &cell,
        &at,
        "auditor",
        asked,
        &[],
        "dashboard-assistant",
        "demo-guard-1",
    );
    excludes(&g.safe_prompt, &["Amira", "4111", "mail.example", "555"]);
    retained("guard.prompt.json", &g);
    let reply = "Weekly refunds for [CUSTOMER_1]: the duplicate charge on [CARD_1] shows in the October 24 week. The catalog holds no contact fields, so [EMAIL_1] and [PHONE_1] are not used.";
    let safe = g.safe_prompt.as_str();
    for (kind, actor, text, key, complete) in [
        ("reply", "auditor", reply, "reply-auditor", Some(true)),
        ("reply", "viewer", reply, "reply-viewer", Some(false)),
        ("original", "auditor", safe, "original", None),
    ] {
        let restored = restore_for(&cell, &at, &g, actor, text, &format!("demo-{key}"));
        if let Some(complete) = complete {
            assert_eq!(restored.complete, complete);
        }
        retained(&format!("guard.{kind}.{actor}.json"), &restored);
    }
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

fn restore_for(
    cell: &Host,
    at: &Sq,
    guarded: &NornGuarded,
    who: &str,
    text: &str,
    key: &str,
) -> NornRestored {
    let req = NornRestoreRequest {
        text: text.into(),
        idempotency_key: key.into(),
    };
    restore(cell, at, Some(who), guarded.guard_id, &req, &Mapping).unwrap()
}

fn excludes(text: &str, secrets: &[&str]) {
    for secret in secrets {
        assert!(!text.contains(secret), "{secret} in {text}");
    }
}

proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(6))]
    #[test]
    fn the_guard_tokenizes_marked_fields_and_detected_identifiers_and_restores_through_the_pdp(generated in "law_[a-z]{4,10}") {
        let (cell, _dir) = host(ORG, &pseudonym(), Some(&SECRET));
        let at = scope(ORG);
        let text = "Refund the duplicate charge for ada@example.com on card 4111 1111 1111 1111; call +1 415 555 0132.";
        let g = prompt(&cell, &at, "auditor", text, &["c3"], "test", generated.as_str());
        excludes(&g.safe_prompt, &["ada@example.com", "4111", "415 555", "grace@example.com"]);
        for f in "[CUSTOMER_1]|[CUSTOMER_2]|[CARD_1]|[PHONE_1]|- name: Grace".split('|') {
            assert!(g.safe_prompt.contains(f));
        }
        excludes(&serialized(&g), &["example.com", "4111"]);
        let reply = "Refunded [CARD_1] for [CUSTOMER_2]; we will call [PHONE_1].";
        for (actor, key, complete, expected) in [
            ("auditor", "r1", true, ["ada@example.com", "4111 1111 1111 1111"]),
            ("viewer", "r2", false, ["Customer #", "[CARD_1]"]),
        ] {
            let res = restore_for(&cell, &at, &g, actor, reply, key);
            let segs = &res.segments;
            let text: String = segs.iter().map(|s| s.text.as_str()).collect();
            assert!(expected.iter().all(|part| text.contains(part)));
            assert_eq!(res.complete, complete);
            assert_eq!(res.reveals.len(), usize::from(complete));
            if !complete {
                excludes(&text, &["ada@example.com"]);
            }
        }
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
fn oracle_a_reader_who_may_not_reveal_a_context_field_cannot_probe_its_value() {
    let guard = |email: &str, actor: &str, text: &str| {
        guarded_in(vec![customer("c3", "Grace", email)], actor, text, &["c3"])
    };
    for (guess, other) in [
        ("vip-grace", "vip-grace-2"),
        ("grace@example.com", "grace@example.org"),
    ] {
        let text = format!("Is the contact on file {guess}?");
        let equal = guard(guess, "viewer", &text);
        let different = guard(other, "viewer", &text);
        assert_eq!(shown(&equal), shown(&different), "{guess}");
        excludes(&equal.safe_prompt, &[other]);
        assert!(equal.safe_prompt.contains("- email: [CUSTOMER_1]"));
    }
    let text = "Is the contact on file vip-grace?";
    for (actor, prefix) in [
        ("viewer", text),
        ("auditor", "Is the contact on file [CUSTOMER_1]?"),
    ] {
        let safe = guard("vip-grace", actor, text).safe_prompt;
        assert!(safe.starts_with(prefix));
    }
}

#[test]
fn oracle_a_hidden_context_field_reads_the_same_null_or_populated() {
    let guard = |email: Option<V>| {
        let mut row = put_one(TYPE, "c4", "name", "Grace");
        if let (FactWriteRow::Put { values, .. }, Some(email)) = (&mut row, email) {
            values.insert("email".into(), email);
        }
        guarded_in(vec![row], "viewer", "Summarize this customer.", &["c4"])
    };
    let populated = guard(Some("grace@example.com".into()));
    assert!(populated.safe_prompt.contains("- email: [CUSTOMER_1]"));
    assert_eq!(populated.withheld, ["shop.Customer/c4.email"]);
    for email in [Some(V::Null), None] {
        assert_eq!(shown(&guard(email)), shown(&populated));
    }
}

proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(6))]
    #[test]
    fn case_distinct_records_never_share_a_sealed_token(generated in "law_[a-z]{4,10}") {
        let rows = vec![customer("cust-a", "Ana", "ana@example.com"), customer("cust-A", "Ann", "ann@example.com")];
        let g = guarded_in(rows, "viewer", generated.as_str(), &["cust-a", "cust-A"]);
        let exp = [("shop.Customer/cust-a.email", "[CUSTOMER_1]"), ("shop.Customer/cust-A.email", "[CUSTOMER_2]")];
        assert_eq!((g.tokens.len(), g.withheld.len()), (exp.len(), 2));
        for (t, (f, tok)) in g.tokens.iter().zip(exp) {
            assert_eq!((t.field.as_deref(), t.token.as_str()), (Some(f), tok));
        }
    }
}

fn privacy_catalog(add_reveal_policy: bool) -> (Vec<Env>, Env) {
    let mut arts = super::rest::rest_catalog(&[]).unwrap();
    let id = "canon.Party.entity";
    let c = arts.iter_mut().find(|a| a.artifact_id == id).unwrap();
    let art = |p| artifact(p).unwrap();
    let unmarked = std::mem::replace(c, art("registry/privacy/overlays/canon.Party.entity.json"));
    arts.push(art(
        "registry/privacy/artifacts/privacy.markings.entity.json",
    ));
    if add_reveal_policy {
        arts.push(art("registry/privacy/artifacts/privacy.reveal.policy.json"));
        arts.push(from_v(json!({"irVersion": "0.1", "artifactId": "canon.party.read.policy", "kind": "policy", "namespace": "canon", "name": "Party read", "version": "0.1.0", "lifecycle": "active", "scope": {}, "dependencies": [], "provenance": {"source": "system"}, "payload": {"accessVersion": "0.1", "policyId": "canon.party.read", "rules": [{"ruleId": "party_read", "actions": ["norn.read"], "resourceType": "canon.Party", "scope": {"dimensions": ["org", "environment"]}, "allOf": [{"role": {"anyOf": ["member", "admin", "owner"]}}]}]}})));
    }
    (arts, unmarked)
}

fn provisioned_party(artifacts: &[Env], receipt: bool) -> Fixture {
    let adm = norn_api::kernel_set::admit_kernel_set(artifacts).unwrap();
    let model = norn_api::kernel_set::serving_model(artifacts).unwrap();
    let (dir, at) = (tempfile::tempdir().unwrap(), physical("org_demo"));
    let mut store = open_store(&dir, model.clone());
    let mut inp = retained_input(adm.canonical_set, adm.receipt_sha256, 1);
    inp.admission_receipt = receipt.then_some(adm.receipt);
    store
        .install_definitions(model.clone(), inp, Some(0), &at.key())
        .unwrap();
    let row = party_row("p1", "Ada Lovelace", "person");
    store.commit(&writes(at.key(), 2, vec![row])).unwrap();
    drop(store);
    (open_host(open_store(&dir, model), at, Some(&SECRET)), dir)
}

fn assert_party_name_pseudonymized(host: &Host) {
    let rec = read(host, &scope("org_demo"), "member", PARTY, "p1");
    let name = rec["values"]["display_name"].as_str().unwrap_or_default();
    assert!(!name.contains("Ada"));
    let mask = &rec["masked"]["display_name"];
    assert_eq!(mask["mode"], "pseudonym");
    assert_eq!(mask["markings"], json!(["pii.contact"]));
}

const METRIC_JSON: &str = r#"{"name":"demo.holdings","label":"demo.holdings","type":"simple","type_params":{"expr":"resource_code","metric_aggregation_params":{"semantic_model":"canon.Holding","agg":"count","agg_time_dimension":"observed_at"}},"x-norn":{"irVersion":"0.1","additivity":{"kind":"additive"},"timeDimension":{"property":"observed_at"},"owner":"demo","certified":false}}"#;
const QUESTION_JSON: &str = r#"{"irVersion":"0.1","name":"adhoc.holdings_by_owner","objectSet":"canon.Holding","aggregate":[{"metric":"demo.holdings"}],"groupBy":[],"filter":[],"window":{"start":"2026-01-01T00:00:00Z","end":"2026-11-01T00:00:00Z"},"freshness":{"kind":"live","maxAgeMs":5000}}"#;

proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(6))]
    #[test]
    fn a_question_cannot_group_or_filter_by_a_marked_party_name(generated in "law_[a-z]{4,10}") {
        use norn_ir::{MetricDefinition, QuestionIR};
        let (artifacts, _) = privacy_catalog(false);
        let catalog = ScopedView::uniform(&artifacts, &BTreeSet::new()).into_catalog();
        let metric: MetricDefinition = from_v(j(METRIC_JSON));
        let question = |group: Json, filter: Json| -> QuestionIR {
            let mut q = j(QUESTION_JSON);
            q["groupBy"] = group;
            q["filter"] = filter;
            from_v(q)
        };
        let ms = std::slice::from_ref(&metric);
        let refused = |q: &QuestionIR| {
            let r = norn_checker::metric::compute::admit(ms, q, &catalog, 10_000);
            r.is_err_and(|fs| fs.iter().any(|f| f.code.as_str() == "question.validation.marked_field"))
        };
        let owner = |p: &str| json!({"links": ["owner"], "property": p});
        let by_kind = question(json!([{"path": owner("kind")}]), json!([]));
        let fs = norn_checker::check_metrics_and_questions(ms, &[by_kind], &catalog);
        assert_eq!(fs, [], "{fs:?}");
        let by_name = question(json!([{"path": owner("display_name")}]), json!([]));
        assert!(refused(&by_name));
        let filt = json!([{"path": owner("display_name"), "operator": "eq", "value": generated.as_str()}]);
        assert!(refused(&question(json!([{"path": owner("kind")}]), filt)));
    }
}

#[test]
#[allow(
    clippy::too_many_lines,
    reason = "one provisioned cell, one apply, one read"
)]
fn oracle_an_applied_pack_keeps_the_privacy_markings() {
    use norn_api::cell_definitions::{apply_definitions, plan_definitions};
    let (artifacts, canon) = privacy_catalog(true);
    assert!(!serialized(&canon).contains("pii.contact"));
    super::rest::admitted_input(&artifacts).expect("privacy set admitted");
    let (fresh, _fresh_directory) = provisioned_party(&artifacts, false);
    assert_party_name_pseudonymized(&fresh);
    let (cell, _directory) = provisioned_party(&artifacts, true);
    let scope = scope("org_demo");
    let ids = [
        "lab.Batch.entity",
        "lab.batch.access.policy",
        "lab.batch.mass_conserved.law",
        "lab.batch.record.action",
    ];
    let load = |id: &&str| {
        let p = root().join(format!("fixtures/packs/batches/artifacts/{id}.json"));
        j(&std::fs::read_to_string(p).unwrap())
    };
    let pack: Vec<Json> = ids.iter().map(load).collect();
    let kinds = norn_api::definition_routes::DefinitionKinds::default();
    let plan_body = json!({"artifacts": pack}).to_string();
    let plan = plan_definitions(&cell, &scope, Some("owner"), &kinds, &plan_body).unwrap();
    let apply_body = json!({"artifacts": pack, "expectedVersion": plan.base_version}).to_string();
    let applied = apply_definitions(&cell, &scope, Some("owner"), &kinds, &apply_body, 10).unwrap();
    assert_eq!(applied.definitions_version, plan.next_version);
    assert_party_name_pseudonymized(&cell);
}

fn unmarked_types() -> [Json; 2] {
    [
        json!({"name": ITEM, "properties": [{"id": "name", "type": {"kind": "text"}}]}),
        json!({"name": RUN, "properties": [{"id": "detail", "type": {"kind": "text"}}]}),
    ]
}

proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(6))]
    #[test]
    fn a_kernel_label_in_a_cell_without_markings_leaves_public_reads_served(generated in "law_[a-z]{4,10}") {
        let seed = vec![put_one(ITEM, "i1", "name", generated.as_str()), put_one(RUN, "r1", "detail", "rule detail")];
        let at = physical(ORG);
        let batch = writes(at.key(), 2, seed);
        let (cell, _dir) = fixture(at, &unmarked_types(), &[], Some(&SECRET), vec![batch]);
        let at = scope(ORG);
        let item = read(&cell, &at, "viewer", ITEM, "i1");
        assert_eq!(item["values"]["name"], generated.as_str());
        if let Ok(run) = get_queried_object(&cell, &at, Some("viewer"), RUN, "r1", &Mapping) {
            assert!(run.values.as_ref().unwrap().get("detail").is_none());
        }
    }
    #[test]
    fn a_declassified_history_is_never_served_clear_from_an_empty_catalog(generated in "ada@[a-z]{4}[.]example[.]com") {
        let later = [vec![customer("c1", "Ada B.", generated.as_str())]];
        let (cell, dir) = host_with(ORG, &redacted(), Some(&SECRET), &later);
        let sql = r#"DELETE FROM "_norn_marking_current"; UPDATE "_norn_marking_snapshot" SET "nonempty_slots" = 0 WHERE "is_current" = 1;"#;
        raw_store(&dir).execute_batch(sql).unwrap();
        swap_retained_set(&dir, remove_contact_catalog);
        let h = history(&cell, TYPE, "c1");
        excludes(&serialized(&h), &["ada@example.com"]);
        let first = h.versions.iter().find(|v| v.version == 1).unwrap();
        assert_eq!(wire(first)["values"]["name"], "Ada");
    }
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

proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(6))]
    #[test]
    fn an_export_never_carries_a_row_committed_after_its_marking_decision(generated in "law_[a-z]{4,10}") {
        let dir = tempfile::tempdir().unwrap();
        let types = unmarked_types().map(from_v);
        let model = Model::from_definitions(&types, &[]).unwrap();
        let lathe = put_one(ITEM, "i1", "name", generated.as_str());
        let init = writes(physical(ORG).key(), 2, vec![lathe]);
        open_store(&dir, model.clone()).commit(&init).unwrap();
        let at = scope(ORG);
        let query = ExportQuery {
            org_id: at.org_id,
            environment_id: at.environment_id,
            columns: "detail".into(),
            format: Some("jsonl".into()),
        };
        for concurrent in [false, true] {
            let path = dir.path().join("cell.sqlite");
            let wm = model.clone();
            let write = move || {
                let opts = norn_cell::StoreOptions::default();
                let mut s = HostStore::open(&path, wm, opts).unwrap();
                let row = put_one(RUN, "r1", "detail", "secret rule detail");
                s.commit(&writes(physical(ORG).key(), 3, vec![row])).unwrap();
            };
            let hook = concurrent.then(|| -> Box<dyn FnOnce() + Send> { Box::new(write) });
            let engine = Hooked { inner: raw_store(&dir), hook: std::sync::Mutex::new(hook) };
            let store = HostStore::from_engine(engine, model.clone()).unwrap();
            let host = DevHost::from_store(store, physical(ORG), |c| c.payload.clone()).unwrap();
            let host = host.with_authorizer(Policy);
            let transport = Recording::default();
            let outcome = export_objects(&host, &query, Some("viewer"), RUN, &Mapping, &transport);
            assert_eq!(transport.0.into_inner().unwrap().is_empty(), concurrent);
            if concurrent {
                assert_eq!(outcome.unwrap_err().status, 403);
            }
        }
    }
}

fn redacted() -> Json {
    json!({"kind": "redacted"})
}

fn history(host: &Host, ty: &str, id: &str) -> DisclosedObjectHistory {
    get_object_history(host, &scope(ORG), Some("viewer"), ty, id, &Mapping).unwrap()
}

fn history_versions(h: &DisclosedObjectHistory) -> Vec<u64> {
    h.versions.iter().map(|v| v.version).collect()
}

proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(6))]
    #[test]
    fn history_matrix_collapses_only_withheld_writes(generated in "hidden-[a-z]{4,10}") {
        let mask = json!({"kind": "refuse"});
        let (control, _dir) = host(ORG, &mask, Some(&SECRET));
        let baseline = history(&control, TYPE, "c1");
        let expected = serialized(&baseline);
        assert_eq!(history_versions(&baseline), [1]);
        assert_eq!(wire(&baseline)["versions"][0]["values"]["name"], "Ada");
        excludes(&expected, &["example.com", "\"version\":2,", "\"logicalTime\":3,"]);
        for count in [1, 63, 64, 65, 70, 81] {
            let change_at = (count == 81).then_some(70);
            let row = |s| {
                let changed = change_at.is_some_and(|at| s >= at);
                let name = if changed { "Ada B." } else { "Ada" };
                vec![customer("c1", name, &format!("{generated}-{s}@example.com"))]
            };
            let commits: Vec<_> = (0..count).map(row).collect();
            let (host, _dir) = host_with(ORG, &mask, Some(&SECRET), &commits);
            let observed = history(&host, TYPE, "c1");
            assert!(!observed.truncated);
            if change_at.is_some() {
                assert_eq!(history_versions(&observed), [72, 1]);
                excludes(&serialized(&observed), &["hidden-"]);
            } else {
                assert_eq!(serialized(&observed), expected, "{count} hidden writes");
            }
        }
    }
}

const MARK_EV: &str = r#"{"type":"observation.recorded","mapped":[{"objectType":"shop.Customer","key":"c1","propertyProvenance":{"email":{"markings":["pii.contact","pii.secondary"]}}}]}"#;
const CALL_TY: &str = r#"{"name":"norn.ActionCall","properties":[{"id":"actionId","type":{"kind":"text"}},{"id":"actor","type":{"kind":"text"}},{"id":"object","type":{"kind":"json-ext"}}]}"#;

proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(6))]
    #[test]
    fn history_keeps_equal_value_versions_when_marking_or_visible_writer_changes(generated in "law_[a-z]{4,10}") {
        let key = physical(ORG).key();
        let row = || customer("c1", "Ada", "ada@example.com");
        let event = V::from_json(j(MARK_EV)).unwrap();
        let marking = vec![
            writes(key.clone(), 2, vec![row()]),
            CommitBatch { writes: vec![row()], events: vec![event], ..main_batch(key.clone(), 3) },
        ];
        let (mks, types) = ([redacted(), redacted()], [customer_type(&[])]);
        let (marked, _marked_dir) = fixture(physical(ORG), &types, &mks, Some(&SECRET), marking);
        let [item, _] = unmarked_types();
        let row = || put_one(ITEM, "i1", "name", "Lathe");
        let obj = V::from_json(json!({"objectType": ITEM, "key": "i1"})).unwrap();
        let action = put(
            norn_kernel::ACTION_CALL_TYPE,
            generated.as_str(),
            [("actionId", "shop.item.confirm".into()), ("actor", "steward".into()), ("object", obj)],
        );
        let batches = vec![writes(key.clone(), 2, vec![row()]), writes(key, 3, vec![row(), action])];
        let (written, _dir) = fixture(physical(ORG), &[item, j(CALL_TY)], &[], None, batches);
        for (host, ty, id) in [(&marked, TYPE, "c1"), (&written, ITEM, "i1")] {
            assert_eq!(history_versions(&history(host, ty, id)), [2, 1], "{id}");
        }
        let h = history(&written, ITEM, "i1");
        for (version, writer) in h.versions.iter().zip(["action", "other"]) {
            assert_eq!(wire(&version.writer)["kind"], writer);
        }
    }
    #[test]
    fn an_as_of_read_never_surfaces_a_write_that_changed_only_withheld_values(generated in "hidden[a-z]{4}@example[.]com") {
        let prop = j(r#"{"id":"since","type":{"kind":"date"},"constraints":{"nullable":true}}"#);
        let since = [(prop, "2026-01-05")];
        let hidden = with_initial(customer("c1", "Ada", generated.as_str()), &since);
        let mask = json!({"kind": "refuse"});
        let (host, _dir) = host_with_properties(ORG, &mask, Some(&SECRET), &[vec![hidden]], &since);
        let h = history(&host, TYPE, "c1");
        let vis = h.versions.iter().find(|e| e.version == 1).unwrap();
        let q = ValidTimeQuery { valid_at: Some("2026-02-01".into()), valid_time: Some("since".into()) };
        let (at, who) = (scope(ORG), Some("viewer"));
        let as_of = get_object_valid_at(&host, &at, who, (TYPE, "c1"), &q, &Mapping).unwrap();
        assert_eq!(as_of.versions.len(), 1);
        let c = &as_of.versions[0];
        assert_eq!((c.version, c.commit, c.logical_time), (vis.version, vis.commit, vis.logical_time));
        excludes(&serialized(&as_of), &[generated.as_str()]);
    }
}
