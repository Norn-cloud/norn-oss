//! HOST-READ-1: default denial, joint gates and physical-scope correspondence.
#![cfg(not(target_arch = "wasm32"))]
#![allow(clippy::expect_used, reason = "read authority conformance fixtures")]
use ReadCapability::{Population, Sources, Values};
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
use norn_testkit::hegel::generators as gs;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

const CAPS: [ReadCapability; 3] = [Population, Values, Sources];

fn host(scope: CellScope) -> DevHost<norn_cell::engine::NativeEngine> {
    let store = HostStore::open_in_memory(Model::from_definitions(&[], &[]).expect("empty model"))
        .expect("store");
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
    let principal =
        VerifiedPrincipal::new("viewer", ActorKind::User, None, vec![], BTreeMap::new());
    let resource = ResourceInput {
        object_type: "example.Record".into(),
        id: "all".into(),
        scope: res_scope,
        attributes: BTreeMap::new(),
    };
    PdpRequest::new(
        &principal,
        scope,
        "example.read",
        action,
        resource,
        BTreeMap::new(),
        Binding::Unbound(UnboundProfile::HostedRead),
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
        assert_eq!(
            (r.access.scope(), &r.access.resource().scope),
            (Some(&self.physical), &self.physical)
        );
        let ok = CAPS
            .into_iter()
            .zip(self.grants)
            .any(|(c, g)| c == r.capability && g);
        let deny = || Err(Refusal::invalid("private policy detail"));
        if ok { Ok(()) } else { deny() }
    }
}

fn policy_host(
    physical: &CellScope,
    grants: [bool; 3],
) -> (DevHost<norn_cell::engine::NativeEngine>, Arc<AtomicUsize>) {
    let calls = Arc::new(AtomicUsize::new(0));
    let policy = Policy {
        calls: Arc::clone(&calls),
        physical: physical.authz_key(),
        grants,
    };
    (host(physical.clone()).with_authorizer(policy), calls)
}

#[test]
#[rustfmt::skip]
fn host_read_authority_default_denial_capabilities_and_physical_scope() {
    crate::assert_hegel(3, |tc| {
        let generated = tc.draw(gs::from_regex("foreign_[a-z]{5}"));
        let physical = scope();
        let query = scope_query(&physical.org_id, &physical.environment_id);
        let access = request(&physical);
        let mut bytes = Vec::new();
        for h in [host(physical.clone()), host(physical.clone()).with_authorizer(Metadata)] {
            for cap in CAPS {
                let denied = read(&h, &query, &access, cap).expect_err("cap");
                assert_eq!((denied.status, denied.code.as_str()), (403, "authz.denied"));
                if bytes.is_empty() {
                    bytes = serde_json::to_vec(&denied).expect("wire");
                }
            }
        }
        let (h, calls) = policy_host(&physical, [true, false, false]);
        let matching = physical.authz_key();
        let mut foreign = matching.clone();
        foreign.org = generated.as_str().into();
        let mut unbound = matching.clone();
        unbound.tenant = Some("unbound".into());
        for (req_scope, res_scope, action) in [
            (None, matching.clone(), "norn.read"),
            (Some(matching.clone()), foreign, "norn.read"),
            (Some(matching.clone()), unbound, "norn.read"),
            (Some(matching.clone()), matching, "example.write"),
        ] {
            let req = request_with(req_scope, res_scope, action);
            let denied = read(&h, &query, &req, Population).expect_err("inconsistent");
            assert_eq!((denied.status, denied.code.as_str()), (403, "authz.denied"));
        }
        assert_eq!(calls.load(Ordering::SeqCst), 4);
        let queries = [query, ScopeQuery::default(), scope_query(generated.as_str(), "dev")];
        for mask in 0_u8..8 {
            let grants = [mask & 1 != 0, mask & 2 != 0, mask & 4 != 0];
            let (h, calls) = policy_host(&physical, grants);
            for (cap, granted) in CAPS.into_iter().zip(grants) {
                for (i, q) in queries.iter().enumerate() {
                    let outcome = read(&h, q, &access, cap);
                    if granted && i == 0 {
                        assert!(outcome.is_ok(), "{grants:?} {cap:?}");
                    } else {
                        let denied = outcome.expect_err("joint gate");
                        let wire = serde_json::to_vec(&denied).expect("wire");
                        assert_eq!((denied.status, wire.as_slice()), (403, bytes.as_slice()));
                    }
                }
            }
            assert_eq!(calls.load(Ordering::SeqCst), 9);
        }
    });
}

#[test]
#[rustfmt::skip]
fn denied_read_documents_do_not_reveal_the_physical_scope() {
    crate::assert_hegel(64, |tc| {
        let org = tc.draw(gs::from_regex("[a-z]{1,16}"));
        let env = tc.draw(gs::from_regex("[a-z]{1,16}"));
        let physical = CellScope { org_id: org, environment_id: env };
        let access = request(&physical);
        let base_h = host(scope());
        let base = read(&base_h, &ScopeQuery::default(), &access, Population).expect_err("deny");
        let h = host(physical.clone());
        let query = scope_query(&physical.org_id, &physical.environment_id);
        let denied = read(&h, &query, &access, Population).expect_err("deny");
        assert_eq!(denied.status, base.status);
        assert_eq!(serde_json::to_vec(&denied).expect("wire"), serde_json::to_vec(&base).expect("wire"));
    });
}
