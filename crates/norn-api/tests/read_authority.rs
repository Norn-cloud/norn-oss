//! HOST-READ-1: default denial, joint gates and physical-scope correspondence.
#![cfg(not(target_arch = "wasm32"))]
#![allow(clippy::expect_used, reason = "read authority conformance fixtures")]
use norn_api::{
    authz::{AccessRequest, Authorizer, ReadCapability, ReadRequest},
    host::DevHost,
    refusal::Refusal,
    scope::{CellScope, ScopeQuery},
};
use norn_cell::{CellStore, Model};
use norn_kernel::authz::{
    AccessRequest as PdpRequest, ActorKind, Binding, ResourceInput, ScopeKey, UnboundProfile,
    VerifiedPrincipal,
};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

const CAPS: [ReadCapability; 3] = [
    ReadCapability::Population,
    ReadCapability::Values,
    ReadCapability::Sources,
];

fn host(scope: CellScope) -> DevHost<norn_cell::engine::NativeEngine> {
    let model = Model::from_definitions(&[], &[]).expect("empty model");
    let store = CellStore::open_in_memory(model).expect("store");
    DevHost::from_store(store, scope, |_| BTreeMap::new()).expect("host")
}
fn scope() -> CellScope {
    CellScope {
        org_id: "example".into(),
        environment_id: "dev".into(),
    }
}
fn key(scope: &CellScope) -> ScopeKey {
    ScopeKey {
        org: scope.org_id.clone(),
        environment: Some(scope.environment_id.clone()),
        tenant: None,
        workspace: None,
        business_unit: None,
    }
}
fn explicit(scope: &CellScope) -> ScopeQuery {
    ScopeQuery {
        org_id: Some(scope.org_id.clone()),
        environment_id: Some(scope.environment_id.clone()),
    }
}
fn request(scope: &CellScope) -> PdpRequest {
    request_with(Some(key(scope)), key(scope), "norn.read")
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
    host: &DevHost<norn_cell::engine::NativeEngine>,
    query: &ScopeQuery,
    access: &PdpRequest,
    capability: ReadCapability,
) -> Result<(), Refusal> {
    host.read_access(query, &ReadRequest { capability, access })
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
        if ok {
            Ok(())
        } else {
            Err(Refusal::invalid("private policy detail"))
        }
    }
}

#[test]
fn metadata_grants_do_not_grant_read_capabilities() {
    let physical = scope();
    let access = request(&physical);
    for h in [
        host(physical.clone()),
        host(physical.clone()).with_authorizer(Metadata),
    ] {
        for cap in CAPS {
            let denied = read(&h, &explicit(&physical), &access, cap).expect_err("cap");
            assert_eq!((denied.status, denied.code.as_str()), (403, "authz.denied"));
        }
    }
}

#[test]
fn read_scope_and_capability_grants_are_independent() {
    let physical = scope();
    let access = request(&physical);
    let base_h = host(physical.clone());
    let base = read(
        &base_h,
        &explicit(&physical),
        &access,
        ReadCapability::Population,
    )
    .expect_err("baseline");
    let bytes = serde_json::to_vec(&base).expect("wire");
    let queries = [
        explicit(&physical),
        ScopeQuery::default(),
        ScopeQuery {
            org_id: Some("foreign".into()),
            environment_id: Some("dev".into()),
        },
    ];
    for mask in 0_u8..8 {
        let grants = [mask & 1 != 0, mask & 2 != 0, mask & 4 != 0];
        let calls = Arc::new(AtomicUsize::new(0));
        let policy = Policy {
            calls: Arc::clone(&calls),
            physical: key(&physical),
            grants,
        };
        let h = host(physical.clone()).with_authorizer(policy);
        for (cap, granted) in CAPS.into_iter().zip(grants) {
            for (i, query) in queries.iter().enumerate() {
                let outcome = read(&h, query, &access, cap);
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
}

#[test]
fn physical_scope_is_the_only_policy_scope() {
    let physical = scope();
    let calls = Arc::new(AtomicUsize::new(0));
    let policy = Policy {
        calls: Arc::clone(&calls),
        physical: key(&physical),
        grants: [true, false, false],
    };
    let h = host(physical.clone()).with_authorizer(policy);
    let matching = key(&physical);
    let mut foreign = matching.clone();
    foreign.org = "foreign".into();
    let mut unbound = matching.clone();
    unbound.tenant = Some("unbound".into());
    for (req_scope, res_scope, action) in [
        (None, matching.clone(), "norn.read"),
        (Some(matching.clone()), foreign, "norn.read"),
        (Some(matching.clone()), unbound, "norn.read"),
        (Some(matching.clone()), matching, "example.write"),
    ] {
        let access = request_with(req_scope, res_scope, action);
        let denied = read(
            &h,
            &explicit(&physical),
            &access,
            ReadCapability::Population,
        )
        .expect_err("inconsistent");
        assert_eq!((denied.status, denied.code.as_str()), (403, "authz.denied"));
    }
    assert_eq!(calls.load(Ordering::SeqCst), 4);
}

proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(64))]
    #[test]
    fn denied_read_documents_do_not_reveal_the_physical_scope(
        org in "[a-z]{1,16}",
        env in "[a-z]{1,16}",
    ) {
        let physical = CellScope { org_id: org, environment_id: env };
        let access = request(&physical);
        let base_h = host(scope());
        let base = read(&base_h, &ScopeQuery::default(), &access, ReadCapability::Population)
            .expect_err("deny");
        let h = host(physical.clone());
        let denied = read(&h, &explicit(&physical), &access, ReadCapability::Population)
            .expect_err("deny");
        proptest::prop_assert_eq!(denied.status, base.status);
        proptest::prop_assert_eq!(
            serde_json::to_vec(&denied).expect("wire"),
            serde_json::to_vec(&base).expect("wire")
        );
    }
}
