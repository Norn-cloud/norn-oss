#![doc = " HOST-READ-1: default denial, joint gates and physical-scope correspondence."]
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
use norn_cell::{HostStore, Model};
use norn_kernel::authz::{
    AccessRequest as PdpRequest, ActorKind, Binding, ResourceInput, ScopeKey, UnboundProfile,
    VerifiedPrincipal,
};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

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
