#![cfg(not(target_arch = "wasm32"))]
#![allow(clippy::expect_used, reason = "read authority conformance fixtures")]
use ReadCapability::{Population, Sources, Values};
use hegel::generators as gs;
use norn_api::{
    authz::{AccessRequest, Authorizer, ReadCapability, ReadRequest},
    host::DevHost,
    refusal::Refusal,
    scope::{CellScope, ScopeQuery},
};
use norn_cell::{HostStore, Model, StoreOptions};
use norn_kernel::authz::{
    AccessRequest as PdpRequest, ActorKind, Binding, ResourceInput, ScopeKey, UnboundProfile,
    VerifiedPrincipal,
};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

const CAPS: [ReadCapability; 3] = [Population, Values, Sources];

fn host(scope: CellScope) -> DevHost<norn_cell::engine::NativeEngine> {
    let store =
        HostStore::open_in_memory(Model::from_definitions(&[], &[]).expect("m")).expect("s");
    DevHost::from_store(store, scope, |_| BTreeMap::new()).expect("host")
}
use crate::cell_fixture::{physical_scope, query_scope};

fn scope_query(org: &str, env: &str) -> ScopeQuery {
    query_scope(Some(org), Some(env))
}
fn scope() -> CellScope {
    physical_scope("example", "dev")
}
fn request(scope: &CellScope) -> PdpRequest {
    request_with(Some(scope.authz_key()), scope.authz_key(), "norn.read")
}
fn request_with(scope: Option<ScopeKey>, res_scope: ScopeKey, action: &str) -> PdpRequest {
    let p = VerifiedPrincipal::new("viewer", ActorKind::User, None, vec![], BTreeMap::new());
    let res = ResourceInput {
        object_type: "example.Record".into(),
        id: "all".into(),
        scope: res_scope,
        attributes: BTreeMap::new(),
    };
    let prof = Binding::Unbound(UnboundProfile::HostedRead);
    PdpRequest::new(
        &p,
        scope,
        "example.read",
        action,
        res,
        BTreeMap::new(),
        prof,
    )
}
struct Metadata;
impl Authorizer for Metadata {
    fn authorize(&self, _: &AccessRequest<'_>) -> Result<(), Refusal> {
        Ok(())
    }
}

struct Reveal(Arc<AtomicBool>, Arc<AtomicBool>);
impl Authorizer for Reveal {
    fn authorize(&self, _: &AccessRequest<'_>) -> Result<(), Refusal> {
        Ok(())
    }
    fn read(&self, request: &ReadRequest<'_>) -> Result<(), Refusal> {
        if request.capability == Values && !self.1.load(Ordering::SeqCst) {
            return Err(Refusal::invalid("no value access"));
        }
        Ok(())
    }
    fn reveal(&self, _: &str, marking_id: &str) -> bool {
        marking_id == "pii" || (marking_id == "pii.contact" && self.0.load(Ordering::SeqCst))
    }
}
fn read(
    h: &DevHost<norn_cell::engine::NativeEngine>,
    q: &ScopeQuery,
    access: &PdpRequest,
    capability: ReadCapability,
) -> Result<(), Refusal> {
    h.read_access(q, &ReadRequest { capability, access })
        .map(drop)
}

struct Policy {
    calls: Arc<AtomicUsize>,
    physical: ScopeKey,
    grants: [bool; 3],
}
impl Authorizer for Policy {
    fn authorize(&self, _: &AccessRequest<'_>) -> Result<(), Refusal> {
        Ok(())
    }
    fn read(&self, r: &ReadRequest<'_>) -> Result<(), Refusal> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let p = &self.physical;
        assert_eq!((r.access.scope(), &r.access.resource().scope), (Some(p), p));
        let ok = CAPS
            .into_iter()
            .zip(self.grants)
            .any(|(c, g)| c == r.capability && g);
        if ok {
            Ok(())
        } else {
            Err(Refusal::invalid("private policy detail"))
        }
    }
}

#[hegel::test(crate::hegel_cases(32))]
fn host_reads_pass_only_the_joint_gate_and_deny_uniformly(tc: hegel::TestCase) {
    let grants = std::array::from_fn(|_| tc.draw(gs::booleans()));
    let cap = CAPS[tc.draw(crate::ints::<usize>(0, 2))];
    let (query_kind, shape) = (
        tc.draw(crate::ints::<u8>(0, 2)),
        tc.draw(crate::ints::<u8>(0, 4)),
    );
    let physical = scope();
    let own = scope_query(&physical.org_id, &physical.environment_id);
    let wire = |r: Refusal| serde_json::to_vec(&r).expect("wire");
    let default_deny =
        wire(read(&host(physical.clone()), &own, &request(&physical), cap).expect_err("default"));
    let metadata = host(physical.clone()).with_authorizer(Metadata);
    assert_eq!(
        wire(read(&metadata, &own, &request(&physical), cap).expect_err("m")),
        default_deny
    );
    let query = match query_kind {
        0 => own,
        1 => ScopeQuery::default(),
        _ => scope_query("foreign", &physical.environment_id),
    };
    let matching = physical.authz_key();
    let (mut sub_sc, mut res_sc, mut act) = (Some(matching.clone()), matching, "norn.read");
    match shape {
        1 => sub_sc = None,
        2 => res_sc.org = "foreign".into(),
        3 => res_sc.tenant = Some("unbound".into()),
        4 => act = "example.write",
        _ => {}
    }
    let granted = CAPS.into_iter().zip(grants).any(|(c, g)| c == cap && g);
    let consistent = shape == 0 || (shape == 4 && cap != Population);
    let calls = Arc::new(AtomicUsize::new(0));
    let policy = Policy {
        calls: Arc::clone(&calls),
        physical: physical.authz_key(),
        grants,
    };
    let h = host(physical).with_authorizer(policy);
    let outcome = read(&h, &query, &request_with(sub_sc, res_sc, act), cap);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    match outcome {
        Ok(()) => assert!(granted && query_kind == 0 && consistent),
        Err(denied) => {
            assert!(!(granted && query_kind == 0 && consistent));
            assert_eq!(wire(denied), default_deny);
        }
    }
}

#[hegel::test(crate::hegel_cases(64))]
fn denied_read_documents_do_not_reveal_the_physical_scope(tc: hegel::TestCase) {
    let physical = physical_scope(
        &tc.draw(gs::from_regex("[a-z]{1,16}")),
        &tc.draw(gs::from_regex("[a-z]{1,16}")),
    );
    let access = request(&physical);
    let base = read(&host(scope()), &ScopeQuery::default(), &access, Population).expect_err("d");
    let query = scope_query(&physical.org_id, &physical.environment_id);
    let denied = read(&host(physical), &query, &access, Population).expect_err("d");
    assert_eq!(denied.status, base.status);
    assert_eq!(
        serde_json::to_vec(&denied).expect("w"),
        serde_json::to_vec(&base).expect("w")
    );
}

use crate::hosted_read::Mapping;
use norn_api::object_routes::lineage::get_object_lineage;
use norn_api::object_routes::{
    ObjectAccess, get_object, get_object_page, get_object_query, get_queried_object,
};
use norn_api::privacy::{NornRevealRequest, reveal, serialize_disclosed};
use norn_cell::engine::{NativeEngine, SqlEngine};
use serde_json::{Value, json};

struct Contact {
    host: DevHost<NativeEngine>,
    reveal: Arc<AtomicBool>,
    values: Arc<AtomicBool>,
    directory: tempfile::TempDir,
}

fn contact() -> Contact {
    contact_at_revision(None, false)
}

fn contact_at_revision(update: Option<&str>, include_second: bool) -> Contact {
    contact_fixture(update, include_second, false)
}

fn contact_fixture(update: Option<&str>, include_second: bool, marked_identity: bool) -> Contact {
    use crate::query_support::governed::GovernedCommit as _;
    use norn_cell::FactWriteRow;

    let mut object = json!({
        "name": "marking.Contact",
        "properties": [{
            "id": "email",
            "type": {"kind": "text"},
            "markings": ["pii.contact"]
        }]
    });
    if marked_identity {
        object.as_object_mut().expect("object").insert(
            "identity".into(),
            json!([{"name":"primary","properties":["email"]}]),
        );
    }
    let (mut store, temp) = marked_store(&object);
    for (logical_time, email) in
        std::iter::once((2, "secret@example.test")).chain(update.map(|email| (3, email)))
    {
        let mut writes = vec![FactWriteRow::Put {
            object_type: "marking.Contact".into(),
            key: "contact-1".into(),
            values: BTreeMap::from([("email".into(), email.into())]),
        }];
        if include_second && logical_time == 2 {
            writes.push(FactWriteRow::Put {
                object_type: "marking.Contact".into(),
                key: "contact-2".into(),
                values: BTreeMap::from([("email".into(), "other@example.test".into())]),
            });
        }
        store
            .commit(&norn_cell::CommitBatch {
                world: norn_cell::MAIN_WORLD.into(),
                scope: "example/dev".into(),
                logical_time,
                writes,
                ..Default::default()
            })
            .expect("write contact");
    }
    marked_host(store, temp)
}

fn marked_store(object: &Value) -> (HostStore<NativeEngine>, tempfile::TempDir) {
    let temp = tempfile::tempdir().expect("temp");
    let path = temp.path().join("cell.sqlite");
    let object_type = serde_json::from_value(object.clone()).expect("object type");
    let model = Model::from_definitions(&[object_type], &[]).expect("model");
    let envelope = |artifact_id: &str, name: &str, payload: Value| {
        json!({
            "irVersion": "0.1", "artifactId": artifact_id, "kind": "entity",
            "namespace": "marking", "name": name, "version": "1.0.0",
            "lifecycle": "active", "scope": {"orgId": "example", "environmentId": "dev"},
            "dependencies": [], "provenance": {"source": "system", "sourcePath": "test"},
            "payload": payload
        })
    };
    let definitions = json!([
        envelope(
            "marking.Contact.entity",
            "Contact",
            json!({"entityVersion":"2.0", "objectType":object})
        ),
        {
            "irVersion": "0.1", "artifactId": "core.markings.entity", "kind": "entity",
            "namespace": "core", "name": "Markings", "version": "0.1.0",
            "lifecycle": "active", "scope": {}, "dependencies": [],
            "provenance": {"source": "system", "sourcePath": "test"},
            "payload": {
                "entityVersion": "2.0",
                "markings": [
                    {"id":"pii", "label":"PII", "severity":"critical", "category":"pii", "mask":{"kind":"redacted"}},
                    {"id":"pii.contact", "label":"Contact", "severity":"moderate", "category":"pii.contact", "mask":{"kind":"redacted"}}
                ]
            }
        }
    ]);
    let mut store = HostStore::open(&path, model.clone(), StoreOptions::default()).expect("store");
    crate::cell_fixture::install_fixture(
        &mut store,
        &model,
        "example/dev",
        serde_json::to_string(&definitions).expect("definitions"),
        "read-authority-markings",
        1,
    )
    .expect("install");
    (store, temp)
}

fn marked_host(store: HostStore<NativeEngine>, directory: tempfile::TempDir) -> Contact {
    let reveal = Arc::new(AtomicBool::new(true));
    let values = Arc::new(AtomicBool::new(true));
    let host = DevHost::from_store(store, scope(), |_| BTreeMap::new())
        .expect("host")
        .with_authorizer(Reveal(Arc::clone(&reveal), Arc::clone(&values)));
    Contact {
        host,
        reveal,
        values,
        directory,
    }
}

struct RowSpecificRead;
impl Authorizer for RowSpecificRead {
    fn authorize(&self, _: &AccessRequest<'_>) -> Result<(), Refusal> {
        Ok(())
    }

    fn read(&self, request: &ReadRequest<'_>) -> Result<(), Refusal> {
        if request.capability != Values || request.access.resource().id == "contact-1" {
            Ok(())
        } else {
            Err(Refusal::invalid("no value access"))
        }
    }

    fn reveal(&self, _: &str, marking_id: &str) -> bool {
        marking_id == "pii.contact"
    }
}

fn contact_pair() -> Contact {
    let mut contact = contact_at_revision(None, true);
    contact.host = contact.host.with_authorizer(RowSpecificRead);
    contact
}

#[derive(Clone, Copy)]
enum MappingFault {
    Subject,
    RowId,
    ResourceScope,
}

struct FaultyMapping(MappingFault);

impl ObjectAccess for FaultyMapping {
    fn access(
        &self,
        scope: &CellScope,
        actor: &str,
        capability: ReadCapability,
        object_type: &str,
        row: Option<&norn_cell::ObjectRecord>,
    ) -> Result<PdpRequest, Refusal> {
        let valid = Mapping.access(scope, actor, capability, object_type, row)?;
        let mut principal = valid.principal().clone();
        if matches!(self.0, MappingFault::Subject) {
            principal.subject_id = "other".into();
        }
        let mut resource = valid.resource().clone();
        match self.0 {
            MappingFault::RowId if row.is_some() => resource.id = "another-row".into(),
            MappingFault::ResourceScope => resource.scope.org = "other-org".into(),
            MappingFault::Subject | MappingFault::RowId => {}
        }
        Ok(PdpRequest::new(
            &VerifiedPrincipal::from_input(principal),
            valid.scope().cloned(),
            valid.capability().to_owned(),
            valid.action_id().to_owned(),
            resource,
            valid.context().clone(),
            Binding::Unbound(UnboundProfile::HostedRead),
        ))
    }
}

#[test]
fn object_reads_reject_mismatched_caller_and_row_bindings() {
    let c = contact();
    let query = scope_query("example", "dev");
    let valid = get_object(
        &c.host,
        &query,
        Some("viewer"),
        "marking.Contact",
        "contact-1",
        &Mapping,
    )
    .expect("matching caller and row");
    assert_eq!(valid.id, "contact-1");
    for fault in [
        MappingFault::Subject,
        MappingFault::RowId,
        MappingFault::ResourceScope,
    ] {
        let denied = get_object(
            &c.host,
            &query,
            Some("viewer"),
            "marking.Contact",
            "contact-1",
            &FaultyMapping(fault),
        )
        .expect_err("mismatched access request must be refused");
        let expected = match fault {
            MappingFault::RowId => http::StatusCode::NOT_FOUND,
            MappingFault::Subject | MappingFault::ResourceScope => http::StatusCode::FORBIDDEN,
        };
        assert_eq!(denied.status, expected);
    }
}

#[test]
fn a_parent_grant_cannot_expose_an_identity_after_child_revocation() {
    let c = contact_fixture(None, false, true);
    let query = scope_query("example", "dev");
    let row = |actor, key| {
        get_queried_object(
            &c.host,
            &query,
            Some(actor),
            "marking.Contact",
            key,
            &Mapping,
        )
    };
    let page = || {
        get_object_page(
            &c.host,
            &query,
            Some("viewer"),
            "marking.Contact",
            None,
            10,
            &Mapping,
        )
        .expect("read page")
    };
    assert_eq!(
        row("viewer", "contact-1").expect("explicit grant").id,
        "contact-1"
    );
    assert_eq!(page().records.len(), 1);
    c.reveal.store(false, Ordering::SeqCst);
    assert_eq!(page().records.len(), 0);
    for key in ["contact-1", "absent"] {
        let hidden = row("viewer", key).expect_err("parent alone");
        assert_eq!(hidden.status, http::StatusCode::NOT_FOUND);
        let blank = row("  ", key).expect_err("blank principal");
        assert_eq!(blank.status, http::StatusCode::FORBIDDEN);
    }
    c.reveal.store(true, Ordering::SeqCst);
    assert_eq!(page().records.len(), 1);
}

#[test]
fn each_grid_row_uses_its_own_current_read_grant() {
    let c = contact_pair();
    let query = scope_query("example", "dev");
    let actor = Some("viewer");
    let ty = "marking.Contact";
    let readable = get_queried_object(&c.host, &query, actor, ty, "contact-1", &Mapping)
        .expect("row with value grant");
    let withheld = get_queried_object(&c.host, &query, actor, ty, "contact-2", &Mapping)
        .expect("row without value grant");
    assert_eq!(readable.version, Some(1));
    assert!(readable.values.is_some() && readable.masked.contains_key("email"));
    assert_eq!(readable.id, "contact-1");
    assert_eq!(withheld.id, "contact-2");
    assert!(withheld.withheld);
    assert!(withheld.values.is_none());
    assert!(withheld.version.is_none());
    let page = get_object_page(&c.host, &query, actor, ty, None, 10, &Mapping).expect("page");
    assert_eq!(page.records.len(), 1);
    assert_eq!(
        page.records.first().map(|row| row.id.as_str()),
        Some("contact-1")
    );
    let grid = get_object_query(
        &c.host,
        &query,
        actor,
        ty,
        &norn_api::object_query::ObjectQueryParams::default(),
        &Mapping,
    )
    .expect("grid");
    assert_eq!(
        grid.records,
        [readable.as_inner().clone(), withheld.as_inner().clone()]
    );
    assert_eq!(grid.total.as_ref().map(|total| total.count), Some(2));
}

#[test]
fn committed_reveal_replays_only_with_a_current_grant() {
    let c = contact();
    let query = scope_query("example", "dev");
    let actor = Some("viewer");
    let read = || {
        get_object(
            &c.host,
            &query,
            actor,
            "marking.Contact",
            "contact-1",
            &Mapping,
        )
        .expect("visible object")
    };
    let first = read();
    let request = NornRevealRequest {
        property: "email".into(),
        purpose: Some("contact".into()),
        idempotency_key: "read-1".into(),
        expected_version: Some(std::num::NonZeroU64::new(first.version).expect("current version")),
    };
    let release = || {
        reveal(
            &c.host,
            &query,
            actor,
            ("marking.Contact", "contact-1"),
            &request,
            &Mapping,
        )
    };
    let wire = serialize_disclosed(&first).expect("response");
    assert!(!wire.contains("secret@example.test"));
    assert!(
        first
            .masked
            .get("email")
            .is_some_and(|mask| mask.revealable)
    );
    let committed = release().expect("eligible reveal");
    assert_eq!(
        committed.value,
        norn_ir::RuntimeValue::String("secret@example.test".into())
    );
    assert!(!committed.receipt.replayed);
    let retried = release().expect("lost reply");
    assert!(retried.receipt.replayed);
    assert_eq!(committed.receipt.receipt_hash, retried.receipt.receipt_hash);
    assert_eq!(committed.receipt.commit_seq, retried.receipt.commit_seq);
    c.reveal.store(false, Ordering::SeqCst);
    assert_eq!(release().expect_err("revoked replay").status, 403);
    let revoked = read();
    assert!(
        revoked
            .masked
            .get("email")
            .is_some_and(|mask| !mask.revealable)
    );
    assert!(
        !serialize_disclosed(&revoked)
            .expect("response")
            .contains("secret@example.test")
    );
}

#[test]
fn missing_and_stale_classification_are_invisible_to_each_object_reader() {
    let c = contact();
    let query = scope_query("example", "dev");
    let actor = Some("viewer");
    let ty = "marking.Contact";
    let key = "contact-1";
    let point_for =
        |contact: &Contact, id| get_queried_object(&contact.host, &query, actor, ty, id, &Mapping);
    let point = |id| point_for(&c, id);
    let page = || get_object_page(&c.host, &query, actor, ty, None, 10, &Mapping).expect("page");
    let grid = || {
        get_object_query(
            &c.host,
            &query,
            actor,
            ty,
            &norn_api::object_query::ObjectQueryParams::default(),
            &Mapping,
        )
        .expect("grid")
    };
    let readable = point(key).expect("authorized values");
    assert!(readable.version.is_some() && readable.values.is_some());
    assert!(readable.masked.contains_key("email"));
    assert_eq!(page().records.len(), 1);
    assert_eq!(grid().total.as_ref().map(|total| total.count), Some(1));
    assert_eq!(grid().records.first(), Some(readable.as_inner()));
    assert!(
        !serde_json::to_string(&readable)
            .expect("full view")
            .contains("secret@example.test")
    );
    let revised = contact_at_revision(Some("changed@example.test"), false);
    assert_ne!(
        readable.version,
        point_for(&revised, key).expect("revised values").version
    );
    c.values.store(false, Ordering::SeqCst);
    revised.values.store(false, Ordering::SeqCst);
    let withheld = point(key).expect("authorized population");
    let revised_withheld = point_for(&revised, key).expect("revised population");
    let public = serde_json::json!({
        "objectType": ty, "id": key, "scope": "example/dev",
        "version": null, "values": null, "withheld": true, "withheldProperties": []
    });
    for response in [&withheld, &revised_withheld] {
        assert_eq!(
            serde_json::to_value(response).expect("withheld view"),
            public
        );
    }
    assert_eq!(grid().records.first(), Some(withheld.as_inner()));
    assert_eq!(grid().total.as_ref().map(|total| total.count), Some(1));
    assert_eq!(page().records.len(), 0);
    let absent = serde_json::to_value(point("absent").expect_err("missing")).expect("refusal");
    let engine = NativeEngine::open(
        &c.directory.path().join("cell.sqlite"),
        StoreOptions::default(),
    )
    .expect("engine");
    for mutation in [
        "UPDATE _norn_marking_snapshot SET version = version + 1 WHERE world = ?1 AND object_type = ?2 AND id = ?3 AND is_current = 1",
        "DELETE FROM _norn_marking_snapshot WHERE world = ?1 AND object_type = ?2 AND id = ?3 AND is_current = 1",
    ] {
        engine
            .execute(
                mutation,
                &[norn_cell::MAIN_WORLD.into(), ty.into(), key.into()],
            )
            .expect("mutate evidence");
        for values in [true, false] {
            c.values.store(values, Ordering::SeqCst);
            let denial = point(key).expect_err("missing classification evidence");
            assert_eq!(serde_json::to_value(denial).expect("denial"), absent);
            assert_eq!(
                get_object(&c.host, &query, actor, ty, key, &Mapping)
                    .expect_err("no values")
                    .code,
                "object.not_found"
            );
            assert_eq!(page().records.len(), 0);
            let hidden = grid();
            assert_eq!(hidden.records.len(), 0);
            assert_eq!(hidden.quarantine_count, 0);
            assert_eq!(hidden.total.as_ref().map(|t| t.count), Some(0));
            assert_eq!(hidden.next, None);
        }
    }
}

struct RowPolicy;

impl Authorizer for RowPolicy {
    fn authorize(&self, _: &AccessRequest<'_>) -> Result<(), Refusal> {
        Ok(())
    }

    fn read(&self, request: &ReadRequest<'_>) -> Result<(), Refusal> {
        let allowed = match request.access.resource().id.as_str() {
            "e-hidden" | "h-held-hidden" => false,
            "c-held-pop" | "d-withheld" => request.capability != Values,
            _ => true,
        };
        if allowed {
            Ok(())
        } else {
            Err(Refusal::invalid("denied"))
        }
    }
}

fn review_grid_rows() -> Vec<norn_cell::FactWriteRow> {
    [
        ("review.Claim", "a-held-1", "open", "r1", Some("{}")),
        ("review.Note", "b-vis-1", "open", "r2", None),
        ("review.Claim", "c-held-pop", "open", "r3", Some("{}")),
        ("review.Note", "d-withheld", "open", "r4", None),
        ("review.Note", "e-hidden", "open", "r5", None),
        ("review.Claim", "f-held-2", "closed", "r6", Some("{}")),
        ("review.Note", "g-vis-2", "closed", "r1", None),
        ("review.Claim", "h-held-hidden", "open", "r7", Some("{}")),
    ]
    .into_iter()
    .map(|(ty, key, status, rank, graph)| {
        let mut values = BTreeMap::from([
            ("status".into(), status.into()),
            ("rank".into(), rank.into()),
        ]);
        if let Some(raw) = graph {
            values.insert("graph".into(), raw.into());
        }
        norn_cell::FactWriteRow::Put {
            object_type: ty.into(),
            key: key.into(),
            values,
        }
    })
    .collect()
}

fn review_grid_fixture() -> (DevHost<NativeEngine>, Model, tempfile::TempDir) {
    use crate::query_support::governed::GovernedCommit as _;
    use norn_cell::BindingIndexSpec;

    let dir = tempfile::tempdir().expect("temp");
    let item = json!({"name":"review.Item","properties":[
        {"id":"status","type":{"kind":"text"}},{"id":"rank","type":{"kind":"text"}}
    ]});
    let note = json!({"name":"review.Note","extends":"review.Item","properties":[]});
    let claim = json!({"name":"review.Claim","extends":"review.Item","properties":[
        {"id":"graph","type":{"kind":"text"}}
    ]});
    let types: Vec<norn_ir::ObjectTypeDef> = [&item, &note, &claim]
        .into_iter()
        .map(|raw| serde_json::from_value(raw.clone()).expect("type"))
        .collect();
    let model = Model::from_definitions_with_binding_indexes(
        &types,
        &[],
        &[],
        &[BindingIndexSpec::sort_and_filter("review.Item", "status")],
    )
    .expect("model");
    let action = json!({"extensions":{"norn.v2/1.0.0":{"action":{"review":{
        "subjectType":"review.Claim","graphProperty":"graph","keys":{},"inputs":{}
    }}}}});
    let defs: Vec<Value> = [
        (
            "Item",
            "entity",
            json!({"entityVersion":"2.0","objectType":item}),
        ),
        (
            "Note",
            "entity",
            json!({"entityVersion":"2.0","objectType":note}),
        ),
        (
            "Claim",
            "entity",
            json!({"entityVersion":"2.0","objectType":claim}),
        ),
        ("ReviewClaim", "action", action),
    ]
    .into_iter()
    .map(|(name, kind, payload)| {
        json!({
            "irVersion":"0.1","artifactId":format!("review.{name}.{kind}"),"kind":kind,
            "namespace":"review","name":name,"version":"1.0.0","lifecycle":"active",
            "scope":{"orgId":"example","environmentId":"dev"},"dependencies":[],
            "provenance":{"source":"system","sourcePath":"test"},"payload":payload
        })
    })
    .collect();
    let mut store = HostStore::open(
        &dir.path().join("cell.sqlite"),
        model.clone(),
        StoreOptions::default(),
    )
    .expect("store");
    crate::cell_fixture::install_fixture(
        &mut store,
        &model,
        "example/dev",
        serde_json::to_string(&defs).expect("defs"),
        "review-grid-parity",
        1,
    )
    .expect("install");
    store
        .commit(&norn_cell::CommitBatch {
            world: norn_cell::MAIN_WORLD.into(),
            scope: "example/dev".into(),
            logical_time: 2,
            writes: review_grid_rows(),
            ..Default::default()
        })
        .expect("seed rows");
    let host = DevHost::from_store(store, scope(), |_| BTreeMap::new())
        .expect("host")
        .with_authorizer(RowPolicy);
    (host, model, dir)
}

fn walk_grid(
    host: &DevHost<NativeEngine>,
    query: &ScopeQuery,
    ty: &str,
    (sort, filter, limit): (Option<&str>, Option<&str>, usize),
) -> (Vec<(String, bool)>, Vec<u64>, Option<String>) {
    use norn_api::object_query::ObjectQueryParams;

    let mut after = None;
    let mut ids = Vec::new();
    let mut counts = Vec::new();
    let mut first_cursor = None;
    loop {
        let page = get_object_query(
            host,
            query,
            Some("viewer"),
            ty,
            &ObjectQueryParams {
                limit: Some(limit.to_string()),
                sort: sort.map(str::to_owned),
                filter: filter.map(str::to_owned),
                after: after.clone(),
            },
            &Mapping,
        )
        .expect("grid page");
        counts.push(page.quarantine_count);
        for row in &page.records {
            ids.push((row.id.clone(), row.withheld));
        }
        if first_cursor.is_none() {
            first_cursor.clone_from(&page.next);
        }
        if page.next.is_none() {
            break;
        }
        after.clone_from(&page.next);
    }
    (ids, counts, first_cursor)
}

fn assert_grid_bounds_snapshot_and_evidence(
    host: &DevHost<NativeEngine>,
    query: &ScopeQuery,
    model: Model,
    db_path: &std::path::Path,
    cursors: Vec<(Option<&str>, String)>,
) {
    use crate::query_support::governed::GovernedCommit as _;
    use norn_api::object_query::ObjectQueryParams;
    use norn_api::object_routes::get_object_query_within;
    use norn_cell::FactWriteRow;

    let eq_open = r#"{"all":[{"property":"status","op":"eq","value":"open"}]}"#;
    let shapes = [
        (None, None),
        (Some("status:asc"), None),
        (None, Some(eq_open)),
        (Some("rank:asc"), Some(eq_open)),
    ];
    for (sort, filter) in shapes {
        let bounded = get_object_query_within(
            host,
            (query, Some("viewer")),
            "review.Claim",
            &ObjectQueryParams {
                limit: Some("10".into()),
                sort: sort.map(str::to_owned),
                filter: filter.map(str::to_owned),
                after: None,
            },
            &Mapping,
            0,
        )
        .expect("bounded claim page");
        assert!(bounded.records.is_empty() && bounded.quarantine_count == 2);
    }
    let mut writer = HostStore::open(db_path, model, StoreOptions::default()).expect("writer");
    writer
        .commit(&norn_cell::CommitBatch {
            world: norn_cell::MAIN_WORLD.into(),
            scope: "example/dev".into(),
            logical_time: 3,
            writes: vec![FactWriteRow::Put {
                object_type: "review.Note".into(),
                key: "z-added".into(),
                values: BTreeMap::from([
                    ("status".into(), "open".into()),
                    ("rank".into(), "r9".into()),
                ]),
            }],
            ..Default::default()
        })
        .expect("advance snapshot");
    for (sort, cursor) in cursors {
        let moved = get_object_query(
            host,
            query,
            Some("viewer"),
            "review.Item",
            &ObjectQueryParams {
                limit: Some("1".into()),
                sort: sort.map(str::to_owned),
                filter: None,
                after: Some(cursor),
            },
            &Mapping,
        )
        .expect_err("moved snapshot");
        assert_eq!(moved.code, "object.snapshot_moved");
    }
    let engine = NativeEngine::open(db_path, StoreOptions::default()).expect("engine");
    engine
        .execute(
            "DELETE FROM _norn_marking_snapshot WHERE world = ?1 AND object_type = ?2 AND id = ?3 AND is_current = 1",
            &[norn_cell::MAIN_WORLD.into(), "review.Claim".into(), "a-held-1".into()],
        )
        .expect("drop evidence");
    for (sort, filter) in shapes {
        let (_, counts, _) = walk_grid(host, query, "review.Item", (sort, filter, 1));
        assert!(counts.iter().all(|&c| c == 1));
    }
}

#[test]
fn indexed_and_unindexed_grid_paths_agree_on_quarantine_release_and_snapshots() {
    let (host, model, dir) = review_grid_fixture();
    let query = scope_query("example", "dev");
    let eq_open = r#"{"all":[{"property":"status","op":"eq","value":"open"}]}"#;
    let eq_missing = r#"{"all":[{"property":"status","op":"eq","value":"missing"}]}"#;
    let eq_rank = r#"{"all":[{"property":"rank","op":"eq","value":"r2"}]}"#;
    let ne_closed = r#"{"all":[{"property":"status","op":"ne","value":"closed"}]}"#;
    let sorted = vec![
        ("g-vis-2".into(), false),
        ("b-vis-1".into(), false),
        ("d-withheld".into(), true),
    ];
    let mut cursors = Vec::new();
    for limit in [1, 2] {
        let (unsorted, u_counts, u_cur) =
            walk_grid(&host, &query, "review.Item", (None, None, limit));
        assert_eq!(
            unsorted,
            vec![
                ("b-vis-1".into(), false),
                ("d-withheld".into(), true),
                ("g-vis-2".into(), false),
            ]
        );
        assert!(u_counts.iter().all(|&c| c == 2));
        let (idx_rows, idx_counts, idx_cur) = walk_grid(
            &host,
            &query,
            "review.Item",
            (Some("status:asc"), None, limit),
        );
        let (res_rows, res_counts, res_cur) = walk_grid(
            &host,
            &query,
            "review.Item",
            (Some("rank:asc"), None, limit),
        );
        assert_eq!(idx_rows, sorted);
        assert_eq!(res_rows, sorted);
        assert!(idx_counts.iter().all(|&c| c == 2) && res_counts.iter().all(|&c| c == 2));
        if limit == 1 {
            cursors.extend([
                (None, u_cur.expect("unsorted cursor")),
                (Some("status:asc"), idx_cur.expect("indexed cursor")),
                (Some("rank:asc"), res_cur.expect("residual cursor")),
            ]);
        }
        for (sort, filter, expected) in [
            (None, Some(eq_open), vec![("b-vis-1".into(), false)]),
            (None, Some(eq_missing), vec![]),
            (None, Some(eq_rank), vec![("b-vis-1".into(), false)]),
            (
                Some("rank:asc"),
                Some(eq_open),
                vec![("b-vis-1".into(), false)],
            ),
            (
                Some("rank:asc"),
                Some(ne_closed),
                vec![("b-vis-1".into(), false)],
            ),
        ] {
            let (rows, counts, _) = walk_grid(&host, &query, "review.Item", (sort, filter, limit));
            assert_eq!(rows, expected);
            assert!(counts.iter().all(|&c| c == 2));
        }
        for (sort, filter) in [
            (None, None),
            (Some("status:asc"), None),
            (None, Some(eq_open)),
            (Some("rank:asc"), Some(eq_open)),
        ] {
            let (rows, counts, _) = walk_grid(&host, &query, "review.Claim", (sort, filter, limit));
            assert!(rows.is_empty() && counts == vec![2]);
        }
    }
    assert_grid_bounds_snapshot_and_evidence(
        &host,
        &query,
        model,
        &dir.path().join("cell.sqlite"),
        cursors,
    );
}

const DAY_MS: u64 = 86_400_000;

type Revision = (u64, &'static str, usize, usize);

fn tills(revisions: &[Revision]) -> Contact {
    use crate::query_support::governed::{Governed, commit_on};
    let (store, temp) = marked_store(&json!({
        "name": "marking.Contact",
        "properties": [
            {"id": "amount", "type": {"kind": "text"}, "markings": ["pii.contact"]},
            {"id": "label", "type": {"kind": "text"}}
        ]
    }));
    let mut cell = Governed::new(store, "example/dev".into(), |command| {
        command.payload.clone()
    })
    .expect("cell");
    for (index, (day, key, label, amount)) in (2_u64..).zip(revisions) {
        let row = crate::cell_fixture::put_row(
            "marking.Contact",
            key,
            [
                ("amount", format!("secret-{amount}").into()),
                ("label", format!("label-{label}").into()),
            ],
        );
        let at = day.saturating_mul(DAY_MS).saturating_add(index);
        let batch = crate::cell_fixture::writes("example/dev".into(), at, vec![row]);
        commit_on(&mut cell, &batch).expect("revision");
    }
    marked_host(cell.into_store(), temp)
}

fn history(cell: &Contact, granted: bool) -> Result<Value, Refusal> {
    cell.reveal.store(granted, Ordering::SeqCst);
    get_object_lineage(
        &cell.host,
        &scope_query("example", "dev"),
        Some("viewer"),
        "marking.Contact",
        "till",
        &Mapping,
    )
    .map(|doc| {
        serde_json::from_str(&serialize_disclosed(&doc).expect("document")).expect("history")
    })
}

fn partial(days: &[&str], truncated: bool) -> Value {
    let days: Vec<Value> = days
        .iter()
        .map(|day| {
            json!({"day": day, "changedProperties": ["label"], "withheldProperties": ["amount"]})
        })
        .collect();
    json!({"objectType": "marking.Contact", "id": "till", "versions": [],
        "truncated": truncated, "partial": true, "days": days})
}

fn changed(full: &Value) -> Vec<Value> {
    full.get("versions")
        .and_then(Value::as_array)
        .expect("versions")
        .iter()
        .map(|version| version.get("changedProperties").expect("changed").clone())
        .collect()
}

#[test]
fn a_withheld_property_leaves_no_trace_in_the_history() {
    let base: &[Revision] = &[
        (0, "till", 1, 70),
        (2, "till", 2, 70),
        (5, "till", 2, 71),
        (5, "till", 3, 71),
    ];
    let shown = partial(&["1970-01-06", "1970-01-03", "1970-01-01"], false);
    let cell = tills(base);
    let full = history(&cell, true).expect("granted");
    assert_eq!(history(&cell, false).expect("withheld"), shown);
    assert_eq!(full.get("partial"), Some(&json!(false)));
    assert_eq!(full.get("days"), Some(&json!([])));
    assert_eq!(
        changed(&full),
        [
            json!(["label"]),
            json!(["amount"]),
            json!(["label"]),
            json!(["amount", "label"])
        ]
    );
    let leaks: [(&str, &[Revision]); 6] = [
        (
            "value",
            &[
                (0, "till", 1, 90),
                (2, "till", 2, 90),
                (5, "till", 2, 91),
                (5, "till", 3, 91),
            ],
        ),
        (
            "whether it changed",
            &[
                (0, "till", 1, 70),
                (2, "till", 2, 70),
                (5, "till", 2, 70),
                (5, "till", 3, 70),
            ],
        ),
        (
            "change beside a visible one",
            &[
                (0, "till", 1, 70),
                (2, "till", 2, 71),
                (5, "till", 2, 71),
                (5, "till", 3, 71),
            ],
        ),
        (
            "count of entries",
            &[
                (0, "till", 1, 70),
                (2, "till", 2, 70),
                (2, "till", 2, 71),
                (2, "till", 2, 72),
                (5, "till", 3, 72),
            ],
        ),
        (
            "time of an entry",
            &[
                (0, "till", 1, 70),
                (2, "till", 2, 70),
                (3, "till", 2, 71),
                (5, "till", 3, 71),
                (9, "till", 3, 72),
            ],
        ),
        (
            "commit and receipt",
            &[
                (0, "other", 1, 70),
                (0, "till", 1, 70),
                (2, "till", 2, 70),
                (5, "till", 2, 71),
                (5, "till", 3, 71),
            ],
        ),
    ];
    for (leak, revisions) in leaks {
        let cell = tills(revisions);
        assert_eq!(history(&cell, false).expect("withheld"), shown, "{leak}");
        let granted = history(&cell, true).expect("granted");
        assert_eq!(granted == full, leak == "value", "{leak}");
    }
}

#[hegel::test(crate::hegel_cases(24))]
fn a_partial_history_is_a_function_of_the_visible_changes(tc: hegel::TestCase) {
    let days = || crate::ints::<u64>(0, 58);
    let visible: Vec<u64> = tc.draw(gs::vecs(days()).max_size(48));
    let hidden: Vec<(u64, usize)> = tc.draw(
        gs::vecs(norn_testkit::hegel::tuples!(
            days(),
            crate::ints::<usize>(0, 2)
        ))
        .max_size(8),
    );
    let mut events: Vec<(u64, Option<usize>)> = visible.iter().map(|day| (*day, None)).collect();
    events.extend(hidden.iter().map(|(day, amount)| (*day, Some(*amount))));
    if tc.draw(gs::booleans()) {
        events.reverse();
    }
    events.sort_by_key(|(day, _)| *day);
    let (mut label, mut amount) = (0_usize, 0_usize);
    let mut revisions: Vec<Revision> = vec![(0, "till", label, amount)];
    let mut expected = vec![json!(["amount", "label"])];
    for (day, protected) in events {
        if let Some(next) = protected {
            expected.push(if next == amount {
                json!([])
            } else {
                json!(["amount"])
            });
            amount = next;
        } else {
            label = label.saturating_add(1);
            expected.push(json!(["label"]));
        }
        revisions.push((day, "till", label, amount));
    }
    let cell = tills(&revisions);
    let shown: std::collections::BTreeSet<u64> = visible.into_iter().chain([0]).collect();
    let names: Vec<String> = shown
        .iter()
        .rev()
        .take(32)
        .map(|day| match day {
            0..=30 => format!("1970-01-{:02}", day.saturating_add(1)),
            _ => format!("1970-02-{:02}", day.saturating_sub(30)),
        })
        .collect();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    assert_eq!(
        history(&cell, false).expect("withheld"),
        partial(&names, shown.len() > 32)
    );
    expected.reverse();
    expected.truncate(32);
    assert_eq!(changed(&history(&cell, true).expect("granted")), expected);
}

#[test]
fn a_partial_history_is_refused_by_its_public_version_alone() {
    for (count, allowed) in [(1024_usize, true), (1025, false)] {
        let revisions: Vec<Revision> = (0..count).map(|amount| (0, "till", 1, amount)).collect();
        let cell = tills(&revisions);
        let shown = history(&cell, false);
        if allowed {
            assert_eq!(shown.expect("withheld"), partial(&["1970-01-01"], false));
        } else {
            let refused = shown.expect_err("too long");
            assert_eq!(refused.status, http::StatusCode::PAYLOAD_TOO_LARGE);
            assert_eq!(refused.code, "object.history_too_long");
        }
        assert_eq!(changed(&history(&cell, true).expect("granted")).len(), 32);
    }
}
