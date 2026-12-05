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
use norn_api::authz::{AccessRequest, Authorizer, ReadRequest};
use norn_api::host::DevHost;
use norn_api::object_query::ObjectQueryParams;
use norn_api::object_review::{ValidTimeQuery, get_object_history, get_object_valid_at};
use norn_api::object_routes::{get_object_query, get_queried_object};
use norn_api::privacy::{NornRevealRequest, reveal};
use norn_api::privacy_guard::{
    NornGuardRef, NornGuardRequest, NornGuarded, NornRestoreRequest, guard, restore,
};
use norn_api::refusal::Refusal;
use norn_api::scope::{CellScope, ScopeQuery};
use norn_cell::engine::{NativeEngine, SqlEngine as _, SqlValue};
use norn_cell::{CellError, CellStore, CommitBatch, FactWriteRow, Model};
use norn_checker::entity_scopes::ScopedView;
use norn_ir::RuntimeValue as V;
use norn_testkit::{expect_test::expect, hegel};
use serde_json::{Value as Json, json};

const TYPE: &str = "shop.Customer";
const PARTY: &str = "canon.Party";
const ORG: &str = "org_a";
const ITEM: &str = "shop.Item";
const RUN: &str = "norn.RuleRun";
const SECRET: [u8; 32] = [42; 32];

fn physical_in(org: &str, env: &str) -> CellScope {
    CellScope {
        org_id: org.into(),
        environment_id: env.into(),
    }
}
fn physical(org: &str) -> CellScope {
    physical_in(org, "dev")
}
fn scope(org: &str) -> ScopeQuery {
    ScopeQuery {
        org_id: Some(org.into()),
        environment_id: Some("dev".into()),
    }
}

type Host = DevHost<NativeEngine>;
type Fixture = (Host, tempfile::TempDir);

fn open_store(dir: &tempfile::TempDir, model: norn_cell::Model) -> CellStore {
    CellStore::open(
        &dir.path().join("cell.sqlite"),
        model,
        norn_cell::StoreOptions::default(),
    )
    .unwrap()
}

fn open_host(store: CellStore, scope: CellScope, secret: Option<&[u8]>) -> Host {
    DevHost::from_store(store, scope, |command| command.payload.clone())
        .unwrap()
        .with_authorizer(Policy)
        .with_pseudonym_secret(secret)
}

fn fixture(
    scope: CellScope,
    types: &[Json],
    masks: &[Json],
    secret: Option<&[u8]>,
    batches: Vec<CommitBatch>,
) -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let objects: Vec<norn_ir::ObjectTypeDef> = types
        .iter()
        .map(|object| serde_json::from_value(object.clone()).unwrap())
        .collect();
    let model = norn_cell::Model::from_definitions(&objects, &[]).unwrap();
    let mut store = open_store(&dir, model.clone());
    if !masks.is_empty() {
        let (namespace, name) = objects[0].name.as_str().split_once('.').unwrap();
        let entity = |name: &str, payload: Json| {
            json!({
                "irVersion":"0.1", "artifactId":format!("{namespace}.{name}.entity"), "kind":"entity",
                "namespace":namespace, "name":name, "version":"0.1.0", "lifecycle":"draft",
                "scope":{"orgId":scope.org_id,"environmentId":scope.environment_id},"dependencies":[],
                "provenance":{"source":"authoring_sdk"},"payload":payload
            })
        };
        let marking = |id, label, mask: &Json| json!({"id":id,"label":label,"severity":"high","category":id,"mask":mask});
        let markings: Vec<_> = [("pii.contact", "Contact"), ("pii.secondary", "Secondary")]
            .into_iter()
            .zip(masks)
            .map(|((id, label), mask)| marking(id, label, mask))
            .collect();
        let mut catalog = entity(
            "markings",
            json!({"entityVersion":"2.0","markings":markings}),
        );
        catalog["name"] = json!("Markings");
        let set = json!([
            entity(name, json!({"entityVersion":"2.0","objectType":objects[0]})),
            catalog
        ]);
        let tag = if namespace == "canon" {
            "privacy-demo"
        } else if masks.len() == 2 {
            "privacy-s6"
        } else {
            "privacy"
        };
        store
            .install_definitions(
                model.clone(),
                retained_input(set.to_string(), tag, 1),
                Some(0),
                &scope.key(),
            )
            .unwrap();
    }
    for batch in batches {
        store.commit(&batch).unwrap();
    }
    drop(store);
    (open_host(open_store(&dir, model), scope, secret), dir)
}

fn put<const N: usize>(ty: &str, id: &str, fields: [(&str, V); N]) -> FactWriteRow {
    FactWriteRow::Put {
        object_type: ty.into(),
        key: id.into(),
        values: fields
            .into_iter()
            .map(|(key, value)| (key.into(), value))
            .collect(),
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

fn customer_type(extra: &[(Json, &str)]) -> Json {
    let mut properties = vec![
        json!({"id": "name", "type": {"kind": "text"}}),
        json!({"id": "email", "type": {"kind": "text"}, "constraints": {"nullable": true}, "markings": ["pii.contact"]}),
    ];
    properties.extend(extra.iter().map(|(property, _)| property.clone()));
    json!({"name": TYPE, "properties": properties})
}

fn host(org: &str, mask: &Json, secret: Option<&[u8]>) -> Fixture {
    host_with(org, mask, secret, &[])
}

fn host_with(
    org: &str,
    mask: &Json,
    secret: Option<&[u8]>,
    later: &[Vec<FactWriteRow>],
) -> Fixture {
    host_with_properties(org, mask, secret, later, &[])
}

fn with_initial(mut row: FactWriteRow, extra: &[(Json, &str)]) -> FactWriteRow {
    let FactWriteRow::Put { values, .. } = &mut row else {
        unreachable!()
    };
    for (property, value) in extra {
        values.insert(property["id"].as_str().unwrap().into(), V::from(*value));
    }
    row
}

fn host_with_properties(
    org: &str,
    mask: &Json,
    secret: Option<&[u8]>,
    later: &[Vec<FactWriteRow>],
    extra: &[(Json, &str)],
) -> Fixture {
    let physical = physical(org);
    let initial = [
        ("c1", "Ada", "ada@example.com"),
        ("c2", "Ada L.", "ada@example.com"),
        ("c3", "Grace", "grace@example.com"),
    ];
    let seed = initial
        .into_iter()
        .map(|(id, name, email)| with_initial(customer(id, name, email), extra))
        .collect();
    let batches = std::iter::once(seed)
        .chain(later.iter().cloned())
        .zip(2..)
        .map(|(rows, time)| writes(physical.key(), time, rows))
        .collect();
    fixture(
        physical,
        &[customer_type(extra)],
        std::slice::from_ref(mask),
        secret,
        batches,
    )
}

fn read(cell: &Host, at: &ScopeQuery, actor: &str, ty: &str, id: &str) -> Json {
    wire(&get_queried_object(cell, at, Some(actor), ty, id, &Mapping).unwrap())
}

fn wire(value: &impl serde::Serialize) -> Json {
    serde_json::to_value(value).unwrap()
}

fn serialized(value: &impl serde::Serialize) -> String {
    serde_json::to_string(value).unwrap()
}

fn reveal_for(
    cell: &Host,
    at: &ScopeQuery,
    actor: &str,
    target: (&str, &str, &str),
    purpose: &str,
    key: &str,
) -> Result<norn_api::privacy::NornRevealed, Refusal> {
    let (ty, id, property) = target;
    let request = NornRevealRequest {
        property: property.into(),
        purpose: Some(purpose.into()),
        idempotency_key: key.into(),
    };
    reveal(cell, at, Some(actor), (ty, id), &request, &Mapping)
}

fn page(
    cell: &Host,
    at: &ScopeQuery,
    actor: &str,
    ty: &str,
    filter: Option<Json>,
) -> norn_api::privacy::DisclosedObjectQueryPage {
    let params = ObjectQueryParams {
        filter: filter.map(|filter| filter.to_string()),
        ..ObjectQueryParams::default()
    };
    get_object_query(cell, at, Some(actor), ty, &params, &Mapping).unwrap()
}

fn pseudonym() -> Json {
    json!({"kind": "pseudonym", "subject": "Customer"})
}

#[test]
fn a_viewer_reads_stable_pseudonyms_that_keep_joins_and_counts() {
    let (cell, _dir) = host(ORG, &pseudonym(), Some(&SECRET));
    let at = scope(ORG);
    let read = |id| read(&cell, &at, "viewer", TYPE, id);
    let first = get_queried_object(&cell, &at, Some("viewer"), TYPE, "c1", &Mapping).unwrap();
    let values = first.values.as_ref().unwrap();
    let text = values["email"].as_str().unwrap();
    assert!(text.starts_with("Customer #") && !text.contains("ada"));
    expect![[r#"{"mode":"pseudonym","markings":["pii.contact"],"revealable":false}"#]]
        .assert_eq(&serialized(&first.masked["email"]));
    assert_eq!(values["name"], V::from("Ada"));
    for id in ["c1", "c2"] {
        assert_eq!(read(id)["values"]["email"], text);
    }
    assert_ne!(read("c3")["values"]["email"], text);
    for (value, count) in [(text, 2), ("ada@example.com", 0)] {
        let filter = json!({"all": [{"property": "email", "op": "eq", "value": value}]});
        assert_eq!(
            page(&cell, &at, "viewer", TYPE, Some(filter))
                .total
                .unwrap()
                .count,
            count
        );
    }
    let all = page(&cell, &at, "viewer", TYPE, None);
    let distinct: BTreeSet<_> = all
        .records
        .iter()
        .map(|record| record.values.as_ref().unwrap()["email"].as_str().unwrap())
        .collect();
    assert_eq!(distinct.len(), 2);
    let (other, _dir) = host("org_b", &pseudonym(), Some(&SECRET));
    assert_ne!(
        self::read(&other, &scope("org_b"), "viewer", TYPE, "c1")["values"]["email"],
        text
    );
}

#[derive(Clone, Copy, Debug)]
enum RevealAttempt {
    AuditorFirstCustomer,
    AuditorOtherCustomer,
    Viewer,
    Unmarked,
}

fn assert_reveal_sequence(attempts: &[RevealAttempt]) {
    let (cell, _dir) = host("org_a", &pseudonym(), Some(&SECRET));
    let document = read(&cell, &scope(ORG), "auditor", TYPE, "c1");
    assert_eq!(document["masked"]["email"]["revealable"], true);
    assert_ne!(document["values"]["email"], "ada@example.com");

    let mut committed = None;
    for attempt in attempts {
        use RevealAttempt::{AuditorFirstCustomer, AuditorOtherCustomer, Unmarked, Viewer};

        let (actor, id, property, expected) = match attempt {
            AuditorFirstCustomer => ("auditor", "c1", "email", "ada@example.com"),
            AuditorOtherCustomer => ("auditor", "c3", "email", "grace@example.com"),
            Viewer => ("viewer", "c1", "email", ""),
            Unmarked => ("auditor", "c1", "name", ""),
        };
        let before = cell.verified_head().unwrap();
        let outcome = reveal_for(
            &cell,
            &scope(ORG),
            actor,
            (TYPE, id, property),
            "refund dispute #12",
            "k1",
        );
        let after = cell.verified_head().unwrap();
        match (attempt, committed) {
            (Viewer, _) => assert_eq!(outcome.unwrap_err().status, http::StatusCode::FORBIDDEN),
            (Unmarked, _) => assert_eq!(outcome.unwrap_err().status, http::StatusCode::NOT_FOUND),
            (_, Some((bound, _))) if id != bound => {
                let conflict = outcome.unwrap_err();
                assert_eq!(
                    (conflict.status, conflict.code.as_str()),
                    (409, "reveal.idempotency_conflict")
                );
            }
            (_, bound) => {
                let revealed = outcome.unwrap();
                assert_eq!(revealed.value, V::from(expected));
                let receipt = &revealed.receipt;
                assert_eq!(
                    (
                        receipt.actor.as_str(),
                        receipt.property.as_str(),
                        receipt.purpose.as_str()
                    ),
                    ("auditor", "email", "refund dispute #12")
                );
                assert_eq!(receipt.markings, ["pii.contact"]);
                assert_eq!(receipt.replayed, bound.is_some());
                if let Some((_, seq)) = bound {
                    assert_eq!(receipt.commit_seq, seq);
                } else {
                    assert_eq!(after.seq, before.seq.saturating_add(1));
                    assert_eq!(after.commits, before.commits.saturating_add(1));
                    committed = Some((id, receipt.commit_seq));
                    continue;
                }
            }
        }
        assert_eq!(after, before, "{attempt:?} must leave the ledger unchanged");
    }
}

#[test]
fn reveal_sequences_bind_the_first_allowed_request() {
    use RevealAttempt::{AuditorFirstCustomer, AuditorOtherCustomer, Unmarked, Viewer};

    for program in [
        [
            AuditorFirstCustomer,
            AuditorFirstCustomer,
            AuditorOtherCustomer,
            Viewer,
            Unmarked,
        ],
        [
            Viewer,
            Unmarked,
            AuditorOtherCustomer,
            AuditorFirstCustomer,
            AuditorOtherCustomer,
        ],
    ] {
        assert_reveal_sequence(&program);
    }
    let attempts = [AuditorFirstCustomer, AuditorOtherCustomer, Viewer, Unmarked];
    use hegel::generators::{sampled_from, vecs};
    let settings = hegel::Settings::new()
        .test_cases(24)
        .database(hegel::Database::Disabled)
        .suppress_health_check([hegel::HealthCheck::TooSlow]);
    hegel::Hegel::new(|case: hegel::TestCase| {
        let program = case.draw(
            vecs(sampled_from(attempts.to_vec()))
                .min_size(1)
                .max_size(12),
        );
        assert_reveal_sequence(&program);
    })
    .settings(settings)
    .run();
}

#[test]
fn every_mode_is_applied_on_the_server_and_an_unkeyed_pseudonym_redacts() {
    for (policy, secret, mode, value) in [
        (json!({"kind": "refuse"}), true, "refuse", None),
        (json!({"kind": "redacted"}), true, "redacted", Some("•••")),
        (
            json!({"kind": "last-n", "count": 4}),
            true,
            "last-n",
            Some("•••.com"),
        ),
        (pseudonym(), false, "redacted", Some("•••")),
    ] {
        let (cell, _dir) = host(ORG, &policy, secret.then_some(SECRET.as_slice()));
        let record = read(&cell, &scope(ORG), "viewer", TYPE, "c1");
        assert_eq!(record["masked"]["email"]["mode"], mode);
        assert!(record["values"].is_object());
        assert_eq!(record["values"]["email"].as_str(), value);
        if value.is_none() {
            assert!(record["values"].get("email").is_none());
            assert_eq!(record["withheldProperties"], json!(["email"]));
        }
    }
}

fn raw_store(dir: &tempfile::TempDir) -> NativeEngine {
    NativeEngine::open(
        &dir.path().join("cell.sqlite"),
        norn_cell::StoreOptions::default(),
    )
    .unwrap()
}

fn swap_retained_set(dir: &tempfile::TempDir, edit: &dyn Fn(&mut Json)) -> String {
    let raw = raw_store(dir);
    let held = raw
        .query_row(
            "SELECT \"canonical_set\" FROM \"_norn_definition_version\" WHERE \"version\" = 1",
            &[],
            |row| row.get::<String>(0),
        )
        .unwrap();
    let mut set: Json = serde_json::from_str(&held).unwrap();
    edit(&mut set);
    raw.definition_writes(|| {
        raw.execute(
            "UPDATE \"_norn_definition_version\" SET \"canonical_set\" = ?1 WHERE \"version\" = 1",
            &[SqlValue::Text(serde_json::to_string(&set).unwrap())],
        )
    })
    .unwrap();
    held
}

#[test]
fn a_marked_field_is_never_served_clear_from_an_empty_catalog() {
    let (cell, dir) = host(ORG, &json!({"kind": "redacted"}), Some(&SECRET));
    let read = || read(&cell, &scope(ORG), "viewer", TYPE, "c1");
    let held = swap_retained_set(&dir, &remove_contact_catalog);
    let document = read();
    assert!(document["values"].get("email").is_none());
    assert_eq!(document["masked"]["email"]["mode"], "refuse");
    swap_retained_set(&dir, &|set| *set = serde_json::from_str(&held).unwrap());
    assert_eq!(read()["values"]["email"], "•••");
}

fn remove_contact_catalog(set: &mut Json) {
    set.as_array_mut()
        .unwrap()
        .retain(|artifact| artifact["artifactId"] != "shop.markings.entity");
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
    let ty = json!({"name": PARTY, "properties": [
        {"id": "display_name", "type": {"kind": "text"}, "markings": ["pii.contact"]},
        {"id": "kind", "type": {"kind": "enum", "values": [{"value": "person"}, {"value": "organization"}, {"value": "system"}]}}
    ]});
    let rows = PARTY_ROWS
        .into_iter()
        .map(|(id, name, kind)| {
            put(
                PARTY,
                id,
                [("display_name", name.into()), ("kind", kind.into())],
            )
        })
        .collect();
    let batch = writes(at.key(), 1_793_620_800_000, rows);
    fixture(at, &[ty], &[pseudonym()], Some(&SECRET), vec![batch])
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

fn analytics_scope() -> ScopeQuery {
    ScopeQuery {
        org_id: Some("org_demo".into()),
        environment_id: Some("analytics".into()),
    }
}

#[test]
fn retained_privacy_documents_are_the_servers_own() {
    let (cell, _dir) = party_cell();
    let at = analytics_scope();
    for actor in ["viewer", "auditor"] {
        let page = page(&cell, &at, actor, PARTY, None);
        if actor == "viewer" {
            for record in &page.records {
                let name = record.values.as_ref().unwrap()["display_name"]
                    .as_str()
                    .unwrap();
                assert!(
                    name.starts_with("Customer #")
                        && PARTY_ROWS.iter().all(|(_, raw, _)| !name.contains(raw))
                );
            }
        }
        retained(&format!("canon.Party.{actor}.page.json"), &page);
    }
    let revealed = reveal_for(
        &cell,
        &at,
        "auditor",
        (PARTY, "demo/party/0001", "display_name"),
        "KYC review for refund #4471",
        "demo-reveal-1",
    )
    .unwrap();
    assert_eq!(revealed.value, V::from("Amira Haddad"));
    retained("canon.Party.reveal.json", &revealed);
}

#[test]
fn retained_guard_documents_are_the_servers_own() {
    let (cell, _dir) = party_cell();
    let at = analytics_scope();
    let asked = "Show weekly refunds for Amira Haddad: she was charged twice on card 4111 1111 1111 1111. Reach her at amira.haddad@mail.example or +1 202 555 0132.";
    let guarded = prompt(
        &cell,
        &at,
        "auditor",
        asked,
        &[],
        "dashboard-assistant",
        "demo-guard-1",
    );
    excludes(
        &guarded.safe_prompt,
        &["Amira", "4111", "mail.example", "555"],
    );
    retained("guard.prompt.json", &guarded);
    let reply = "Weekly refunds for [CUSTOMER_1]: the duplicate charge on [CARD_1] shows in the October 24 week. The catalog holds no contact fields, so [EMAIL_1] and [PHONE_1] are not used.";
    for (name, actor, text, key, complete) in [
        (
            "guard.reply.auditor.json",
            "auditor",
            reply,
            "demo-reply-auditor",
            Some(true),
        ),
        (
            "guard.reply.viewer.json",
            "viewer",
            reply,
            "demo-reply-viewer",
            Some(false),
        ),
        (
            "guard.original.auditor.json",
            "auditor",
            guarded.safe_prompt.as_str(),
            "demo-original",
            None,
        ),
    ] {
        let restored = restore_for(&cell, &at, &guarded, actor, text, key);
        if let Some(complete) = complete {
            assert_eq!(restored.complete, complete);
        }
        retained(name, &restored);
    }
}

fn prompt(
    cell: &Host,
    at: &ScopeQuery,
    actor: &str,
    text: &str,
    context: &[&str],
    purpose: &str,
    key: &str,
) -> NornGuarded {
    let request = NornGuardRequest {
        text: text.into(),
        context: context
            .iter()
            .map(|id| NornGuardRef {
                object_type: TYPE.into(),
                id: (*id).into(),
            })
            .collect(),
        purpose: Some(purpose.into()),
        idempotency_key: key.into(),
    };
    guard(cell, at, Some(actor), &request, &Mapping).unwrap()
}

fn restore_for(
    cell: &Host,
    at: &ScopeQuery,
    guarded: &NornGuarded,
    actor: &str,
    text: &str,
    key: &str,
) -> norn_api::privacy_guard::NornRestored {
    let request = NornRestoreRequest {
        text: text.into(),
        idempotency_key: key.into(),
    };
    restore(cell, at, Some(actor), guarded.guard_id, &request, &Mapping).unwrap()
}

fn excludes(text: &str, secrets: &[&str]) {
    for secret in secrets {
        assert!(!text.contains(secret), "{secret} in {text}");
    }
}

#[test]
fn the_guard_tokenizes_marked_fields_and_detected_identifiers_and_restores_through_the_pdp() {
    let (cell, _dir) = host(ORG, &pseudonym(), Some(&SECRET));
    let at = scope(ORG);
    let text = "Refund the duplicate charge for ada@example.com on card 4111 1111 1111 1111; call +1 415 555 0132.";
    let guarded = prompt(&cell, &at, "auditor", text, &["c3"], "test", "g1");
    excludes(
        &guarded.safe_prompt,
        &["ada@example.com", "4111", "415 555", "grace@example.com"],
    );
    for fragment in [
        "[CUSTOMER_1]",
        "[CUSTOMER_2]",
        "[CARD_1]",
        "[PHONE_1]",
        "- name: Grace",
    ] {
        assert!(guarded.safe_prompt.contains(fragment));
    }
    excludes(&serialized(&guarded), &["example.com", "4111"]);
    let reply = "Refunded [CARD_1] for [CUSTOMER_2]; we will call [PHONE_1].";
    for (actor, key, complete, expected) in [
        (
            "auditor",
            "r1",
            true,
            ["ada@example.com", "4111 1111 1111 1111"],
        ),
        ("viewer", "r2", false, ["Customer #", "[CARD_1]"]),
    ] {
        let restored = restore_for(&cell, &at, &guarded, actor, reply, key);
        let text: String = restored
            .segments
            .iter()
            .map(|segment| segment.text.as_str())
            .collect();
        assert!(expected.iter().all(|part| text.contains(part)));
        assert_eq!(restored.complete, complete);
        assert_eq!(restored.reveals.len(), usize::from(complete));
        if !complete {
            excludes(&text, &["ada@example.com"]);
        }
    }
}

fn guarded_in(writes: Vec<FactWriteRow>, actor: &str, text: &str, ids: &[&str]) -> NornGuarded {
    let (cell, _dir) = host_with(ORG, &pseudonym(), Some(&SECRET), &[writes]);
    prompt(&cell, &scope(ORG), actor, text, ids, "probe", "probe")
}

fn shown(guarded: &NornGuarded) -> (&str, String, &[String]) {
    (
        &guarded.safe_prompt,
        serialized(&guarded.tokens),
        &guarded.withheld,
    )
}

#[test]
fn a_reader_who_may_not_reveal_a_context_field_cannot_probe_its_value() {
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
        assert!(
            guard("vip-grace", actor, text)
                .safe_prompt
                .starts_with(prefix)
        );
    }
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
    let populated = guard(Some("grace@example.com".into()));
    assert!(populated.safe_prompt.contains("- email: [CUSTOMER_1]"));
    assert_eq!(populated.withheld, ["shop.Customer/c4.email"]);
    for email in [Some(V::Null), None] {
        assert_eq!(shown(&guard(email)), shown(&populated));
    }
}

#[test]
fn case_distinct_records_never_share_a_sealed_token() {
    let rows = vec![
        customer("cust-a", "Ana", "ana@example.com"),
        customer("cust-A", "Ann", "ann@example.com"),
    ];
    let guarded = guarded_in(rows, "viewer", "Compare them.", &["cust-a", "cust-A"]);
    let tokens: Vec<_> = guarded
        .tokens
        .iter()
        .map(|token| (token.field.as_deref().unwrap(), token.token.as_str()))
        .collect();
    assert_eq!(
        tokens,
        [
            ("shop.Customer/cust-a.email", "[CUSTOMER_1]"),
            ("shop.Customer/cust-A.email", "[CUSTOMER_2]")
        ]
    );
    assert_eq!(guarded.withheld.len(), 2);
}

fn privacy_catalog(
    add_reveal_policy: bool,
) -> (Vec<norn_ir::ArtifactEnvelope>, norn_ir::ArtifactEnvelope) {
    let mut artifacts = super::rest::rest_catalog(&[]).unwrap();
    let canon = artifacts
        .iter_mut()
        .find(|artifact| artifact.artifact_id == "canon.Party.entity")
        .unwrap();
    let unmarked = std::mem::replace(
        canon,
        artifact("registry/privacy/overlays/canon.Party.entity.json").unwrap(),
    );
    artifacts.push(artifact("registry/privacy/artifacts/privacy.markings.entity.json").unwrap());
    if add_reveal_policy {
        artifacts.push(artifact("registry/privacy/artifacts/privacy.reveal.policy.json").unwrap());
    }
    (artifacts, unmarked)
}

#[test]
fn the_privacy_pack_admits_over_the_three_systems_set() {
    let (artifacts, canon) = privacy_catalog(true);
    assert!(
        !serde_json::to_string(&canon)
            .unwrap()
            .contains("pii.contact")
    );
    super::rest::admitted_input(&artifacts).expect("privacy set admitted");
}

fn provisioned_party(artifacts: &[norn_ir::ArtifactEnvelope], receipt: bool) -> Fixture {
    let admitted = norn_api::kernel_set::admit_kernel_set(artifacts).unwrap();
    let model = norn_api::kernel_set::serving_model(artifacts).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let at = physical("org_demo");
    let mut store = open_store(&dir, model.clone());
    let mut input = retained_input(admitted.canonical_set, admitted.receipt_sha256, 1);
    input.admission_receipt = receipt.then_some(admitted.receipt);
    store
        .install_definitions(model.clone(), input, Some(0), &at.key())
        .unwrap();
    let row = put(
        PARTY,
        "p1",
        [
            ("display_name", "Ada Lovelace".into()),
            ("kind", "person".into()),
        ],
    );
    store.commit(&writes(at.key(), 2, vec![row])).unwrap();
    drop(store);
    (open_host(open_store(&dir, model), at, Some(&SECRET)), dir)
}

fn assert_party_name_pseudonymized(host: &Host) {
    let record = read(host, &scope("org_demo"), "member", PARTY, "p1");
    assert!(
        !record["values"]["display_name"]
            .as_str()
            .unwrap_or_default()
            .contains("Ada")
    );
    let mask = &record["masked"]["display_name"];
    assert_eq!(mask["mode"], "pseudonym");
    assert_eq!(mask["markings"], json!(["pii.contact"]));
}

#[test]
fn a_provisioned_privacy_set_pseudonymizes_a_party_name() {
    let (artifacts, _) = privacy_catalog(true);
    let (cell, _directory) = provisioned_party(&artifacts, false);
    assert_party_name_pseudonymized(&cell);
}

#[test]
fn a_question_cannot_group_or_filter_by_a_marked_party_name() {
    use norn_ir::{MetricDefinition, QuestionIR};

    let (artifacts, _) = privacy_catalog(false);
    let catalog = ScopedView::uniform(&artifacts, &BTreeSet::new()).into_catalog();
    let metric: MetricDefinition = serde_json::from_value(json!({"name": "demo.holdings", "label": "demo.holdings", "type": "simple", "type_params": {"expr": "resource_code", "metric_aggregation_params": {"semantic_model": "canon.Holding", "agg": "count", "agg_time_dimension": "observed_at"}}, "x-norn": {"irVersion": "0.1", "additivity": {"kind": "additive"}, "timeDimension": {"property": "observed_at"}, "owner": "demo", "certified": false}})).unwrap();
    let question = |group: Json, filter: Json| -> QuestionIR {
        serde_json::from_value(json!({"irVersion": "0.1", "name": "adhoc.holdings_by_owner", "objectSet": "canon.Holding", "aggregate": [{"metric": "demo.holdings"}], "groupBy": group, "filter": filter, "window": {"start": "2026-01-01T00:00:00Z", "end": "2026-11-01T00:00:00Z"}, "freshness": {"kind": "live", "maxAgeMs": 5000}})).unwrap()
    };
    let refused = |question: &QuestionIR| {
        norn_checker::metric::compute::admit(
            std::slice::from_ref(&metric),
            question,
            &catalog,
            10_000,
        )
        .is_err_and(|findings| {
            findings
                .iter()
                .any(|finding| finding.code.as_str() == "question.validation.marked_field")
        })
    };
    let owner = |property: &str| json!({ "links": ["owner"], "property": property });

    let by_kind = question(json!([{ "path": owner("kind") }]), json!([]));
    let findings = norn_checker::check_metrics_and_questions(
        std::slice::from_ref(&metric),
        std::slice::from_ref(&by_kind),
        &catalog,
    );
    assert_eq!(findings, [], "{findings:?}");
    assert!(refused(&question(
        json!([{ "path": owner("display_name") }]),
        json!([])
    )));
    assert!(refused(&question(
        json!([{ "path": owner("kind") }]),
        json!([{ "path": owner("display_name"), "operator": "eq", "value": "Ada" }])
    )));
}

#[test]
#[allow(
    clippy::too_many_lines,
    reason = "one provisioned cell, one apply, one read"
)]
fn an_applied_pack_keeps_the_privacy_markings() {
    use norn_api::cell_definitions::{apply_definitions, plan_definitions};
    let (artifacts, _) = privacy_catalog(true);
    let (cell, _directory) = provisioned_party(&artifacts, true);
    let scope = scope("org_demo");
    let pack: Vec<Json> = [
        "lab.Batch.entity",
        "lab.batch.access.policy",
        "lab.batch.mass_conserved.law",
        "lab.batch.record.action",
    ]
    .iter()
    .map(|id| {
        let path = root().join(format!("fixtures/packs/batches/artifacts/{id}.json"));
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
    })
    .collect();
    let kinds = norn_api::definition_routes::DefinitionKinds::default();
    let plan_body = json!({ "artifacts": pack }).to_string();
    let plan = plan_definitions(&cell, &scope, Some("owner"), &kinds, &plan_body).unwrap();
    let apply_body = json!({ "artifacts": pack, "expectedVersion": plan.base_version }).to_string();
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

#[test]
fn a_kernel_label_in_a_cell_without_markings_leaves_public_reads_served() {
    let seed = vec![
        put_one(ITEM, "i1", "name", "Lathe"),
        put_one(RUN, "r1", "detail", "rule detail"),
    ];
    let at = physical(ORG);
    let batch = writes(at.key(), 2, seed);
    let (cell, _dir) = fixture(at, &unmarked_types(), &[], Some(&SECRET), vec![batch]);
    let at = scope(ORG);
    assert_eq!(
        read(&cell, &at, "viewer", ITEM, "i1")["values"]["name"],
        "Lathe"
    );
    if let Ok(run) = get_queried_object(&cell, &at, Some("viewer"), RUN, "r1", &Mapping) {
        assert!(run.values.as_ref().unwrap().get("detail").is_none());
    }
}

#[test]
fn a_declassified_history_is_never_served_clear_from_an_empty_catalog() {
    let later = [vec![customer("c1", "Ada B.", "ada@new.example.com")]];
    let (cell, dir) = host_with(ORG, &redacted(), Some(&SECRET), &later);
    raw_store(&dir)
        .execute_batch(
            r#"DELETE FROM "_norn_marking_current";
           UPDATE "_norn_marking_snapshot" SET "nonempty_slots" = 0 WHERE "is_current" = 1;"#,
        )
        .unwrap();
    swap_retained_set(&dir, &remove_contact_catalog);
    let history = history(&cell, TYPE, "c1");
    excludes(&serialized(&history), &["ada@example.com"]);
    let first = history
        .versions
        .iter()
        .find(|version| version.version == 1)
        .unwrap();
    assert_eq!(wire(first)["values"]["name"], "Ada");
}

struct Hooked {
    inner: NativeEngine,
    hook: std::sync::Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

impl Hooked {
    fn fire(&self, sql: &str, params: &[SqlValue]) {
        let marker = norn_cell::dataset_manifest::MANIFEST_EVENT;
        if (sql.contains(marker)
            || params
                .iter()
                .any(|param| matches!(param, SqlValue::Text(text) if text == marker)))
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
    fn execute_batch(&self, sql: &str) -> Result<(), CellError> {
        self.inner.execute_batch(sql)
    }
    fn transaction<T, X: From<CellError>>(&self, f: impl FnOnce() -> Result<T, X>) -> Result<T, X> {
        self.inner.transaction(f)
    }
    fn platform_table_globs(&self) -> &'static [&'static str] {
        self.inner.platform_table_globs()
    }
    norn_cell::forward_sql_read_isolation!(inner);
    fn read_cache_revision(&self) -> Result<Option<(u64, u64)>, CellError> {
        self.inner.read_cache_revision()
    }
    fn admitted(&self) -> Result<(), CellError> {
        self.inner.admitted()
    }
    fn definition_writes<T>(
        &self,
        f: impl FnOnce() -> Result<T, CellError>,
    ) -> Result<T, CellError> {
        self.inner.definition_writes(f)
    }
}

#[derive(Default)]
struct Recording(std::sync::Mutex<Vec<String>>);
impl norn_api::analytics_routes::Transport for Recording {
    fn capabilities(&self) -> norn_cell::analytics::EngineCapabilities {
        norn_cell::analytics::EngineCapabilities::DUCKDB
    }
    fn resumed(&self) -> Option<norn_api::analytics_routes::EngineAnswer> {
        None
    }
    fn call(
        &self,
        call: &norn_api::analytics_routes::EngineCall,
    ) -> Option<norn_api::analytics_routes::EngineAnswer> {
        self.0.lock().unwrap().push(call.op.clone());
        None
    }
}

#[test]
fn an_export_never_carries_a_row_committed_after_its_marking_decision() {
    use norn_api::analytics_routes::{ExportQuery, export_objects};
    let dir = tempfile::tempdir().unwrap();
    let types = unmarked_types().map(|ty| serde_json::from_value(ty).unwrap());
    let model = Model::from_definitions(&types, &[]).unwrap();
    let initial = writes(
        physical(ORG).key(),
        2,
        vec![put_one(ITEM, "i1", "name", "Lathe")],
    );
    open_store(&dir, model.clone()).commit(&initial).unwrap();
    let at = scope(ORG);
    let query = ExportQuery {
        org_id: at.org_id,
        environment_id: at.environment_id,
        columns: "detail".into(),
        format: Some("jsonl".into()),
    };
    for concurrent in [false, true] {
        let path = dir.path().join("cell.sqlite");
        let writer_model = model.clone();
        let write = move || {
            let mut store =
                CellStore::open(&path, writer_model, norn_cell::StoreOptions::default()).unwrap();
            let row = put_one(RUN, "r1", "detail", "secret rule detail");
            store
                .commit(&writes(physical(ORG).key(), 3, vec![row]))
                .unwrap();
        };
        let hook: Option<Box<dyn FnOnce() + Send>> =
            concurrent.then(|| -> Box<dyn FnOnce() + Send> { Box::new(write) });
        let engine = Hooked {
            inner: raw_store(&dir),
            hook: std::sync::Mutex::new(hook),
        };
        let store = CellStore::from_engine(engine, model.clone()).unwrap();
        let host = DevHost::from_store(store, physical(ORG), |command| command.payload.clone())
            .unwrap()
            .with_authorizer(Policy);
        let transport = Recording::default();
        let outcome = export_objects(&host, &query, Some("viewer"), RUN, &Mapping, &transport);
        assert_eq!(transport.0.into_inner().unwrap().is_empty(), concurrent);
        if concurrent {
            assert_eq!(outcome.unwrap_err().status, 403);
        }
    }
}

fn redacted() -> Json {
    json!({"kind":"redacted"})
}

fn history(host: &Host, ty: &str, id: &str) -> norn_api::privacy::DisclosedObjectHistory {
    get_object_history(host, &scope(ORG), Some("viewer"), ty, id, &Mapping).unwrap()
}

fn history_versions(history: &norn_api::privacy::DisclosedObjectHistory) -> Vec<u64> {
    history
        .versions
        .iter()
        .map(|version| version.version)
        .collect()
}

#[test]
fn history_matrix_collapses_only_withheld_writes() {
    let mask = json!({"kind": "refuse"});
    let (control, _dir) = host(ORG, &mask, Some(&SECRET));
    let baseline = history(&control, TYPE, "c1");
    let expected = serialized(&baseline);
    assert_eq!(history_versions(&baseline), [1]);
    assert_eq!(wire(&baseline)["versions"][0]["values"]["name"], "Ada");
    excludes(
        &expected,
        &["example.com", "\"version\":2,", "\"logicalTime\":3,"],
    );
    for (count, change_at) in [
        (1, None),
        (63, None),
        (64, None),
        (65, None),
        (70, None),
        (81, Some(70)),
    ] {
        let commits: Vec<_> = (0..count)
            .map(|step| {
                let name = if change_at.is_some_and(|at| step >= at) {
                    "Ada B."
                } else {
                    "Ada"
                };
                vec![customer("c1", name, &format!("hidden-{step}@example.com"))]
            })
            .collect();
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

#[test]
fn history_keeps_equal_value_versions_when_marking_changes() {
    let row = || customer("c1", "Ada", "ada@example.com");
    let key = physical(ORG).key();
    let event = V::from_json(json!({"type": "observation.recorded", "mapped": [{"objectType": TYPE, "key": "c1", "propertyProvenance": {"email": {"markings": ["pii.contact", "pii.secondary"]}}}]})).unwrap();
    let batches = vec![
        writes(key.clone(), 2, vec![row()]),
        CommitBatch {
            writes: vec![row()],
            events: vec![event],
            ..main_batch(key, 3)
        },
    ];
    let (host, _dir) = fixture(
        physical(ORG),
        &[customer_type(&[])],
        &[redacted(), redacted()],
        Some(&SECRET),
        batches,
    );
    assert_eq!(history_versions(&history(&host, TYPE, "c1")), [2, 1]);
}

#[test]
fn history_keeps_equal_value_versions_when_visible_writer_changes() {
    let [item, _] = unmarked_types();
    let call = json!({"name": norn_kernel::ACTION_CALL_TYPE, "properties": [{"id": "actionId", "type": {"kind": "text"}}, {"id": "actor", "type": {"kind": "text"}}, {"id": "object", "type": {"kind": "json-ext"}}]});
    let key = physical(ORG).key();
    let row = || put_one(ITEM, "i1", "name", "Lathe");
    let action = put(
        norn_kernel::ACTION_CALL_TYPE,
        "call-1",
        [
            ("actionId", "shop.item.confirm".into()),
            ("actor", "steward".into()),
            (
                "object",
                V::from_json(json!({"objectType": ITEM, "key": "i1"})).unwrap(),
            ),
        ],
    );
    let batches = vec![
        writes(key.clone(), 2, vec![row()]),
        writes(key, 3, vec![row(), action]),
    ];
    let (host, _dir) = fixture(physical(ORG), &[item, call], &[], None, batches);
    let history = history(&host, ITEM, "i1");
    assert_eq!(history_versions(&history), [2, 1]);
    for (version, writer) in history.versions.iter().zip(["action", "other"]) {
        assert_eq!(wire(&version.writer)["kind"], writer);
    }
}

#[test]
fn an_as_of_read_never_surfaces_a_write_that_changed_only_withheld_values() {
    let since = [(
        json!({"id": "since", "type": {"kind": "date"}, "constraints": {"nullable": true}}),
        "2026-01-05",
    )];
    let hidden_only = with_initial(customer("c1", "Ada", "hidden@example.com"), &since);
    let (host, _dir) = host_with_properties(
        "org_a",
        &json!({"kind": "refuse"}),
        Some(&SECRET),
        &[vec![hidden_only]],
        &since,
    );
    let history = history(&host, TYPE, "c1");
    let visible = history
        .versions
        .iter()
        .find(|entry| entry.version == 1)
        .expect("the dated write is visible");
    let as_of = get_object_valid_at(
        &host,
        &scope("org_a"),
        Some("viewer"),
        (TYPE, "c1"),
        &ValidTimeQuery {
            valid_at: Some("2026-02-01".into()),
            valid_time: Some("since".into()),
        },
        &Mapping,
    )
    .unwrap();
    assert_eq!(as_of.versions.len(), 1);
    let chosen = &as_of.versions[0];
    assert_eq!(
        (chosen.version, chosen.commit, chosen.logical_time),
        (visible.version, visible.commit, visible.logical_time)
    );
    let document = serde_json::to_string(&as_of).unwrap();
    assert!(!document.contains("hidden@example.com"), "{document}");
}
