#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "policy correspondence"
)]
use crate::hosted::request as http_request;
use std::collections::BTreeMap;

use norn_api::authz::{ReadCapability, ReadRequest};
use norn_api::host::DevHost;
use norn_api::scope::{CellScope, ScopeQuery};
use norn_cell::engine::NativeEngine;
use norn_cell_do::policy::{
    Caller, CallerSlot, DEMO_GRANTS, READ_ACTION, ReadPolicy, capability_name, scope_key,
};
use norn_cell_do::principal::DEMO_FIXTURES;
use norn_cell_do::seed;
use norn_kernel::authz::{
    AccessRequest, ActorKind, Binding, ResourceInput, UnboundProfile, VerifiedPrincipal,
};
use std::sync::Arc;

/// The demo cell and the slot its policy reads the verified caller from.
struct Demo {
    host: DevHost<NativeEngine>,
    slot: Arc<CallerSlot>,
}

impl std::ops::Deref for Demo {
    type Target = DevHost<NativeEngine>;
    fn deref(&self) -> &Self::Target {
        &self.host
    }
}

impl Demo {
    /// Record `subject` as the request's verified caller, with its fixture roles.
    fn as_caller(&self, subject: &str) {
        self.slot.record(caller(subject));
    }
}

fn caller(subject: &str) -> Option<Caller> {
    DEMO_FIXTURES
        .iter()
        .find(|(name, _)| *name == subject)
        .map(|(name, roles)| Caller {
            subject_id: (*name).to_owned(),
            roles: roles.iter().map(|role| (*role).to_owned()).collect(),
            actor_kind: "user",
            role_table: "fixtures/1",
            accountable_person: Some((*name).to_owned()),
            attributes: std::collections::BTreeMap::new(),
        })
}

fn host() -> Demo {
    let scope = seed::demo_scope();
    let store = seed::provision(crate::storage::engine().unwrap(), &scope).unwrap();
    let policy = ReadPolicy::compile(store.model().object_types(), &scope, &DEMO_GRANTS).unwrap();
    let slot = policy.caller();
    let host = DevHost::from_store(store, scope, |command| command.payload.clone())
        .unwrap()
        .with_authorizer(policy);
    Demo { host, slot }
}

/// What the trusted server mapping builds for one principal, capability and row.
fn access(subject: &str, capability: ReadCapability, scope: &CellScope) -> AccessRequest {
    access_as(subject, ActorKind::User, (capability, READ_ACTION), scope)
}

fn access_as(
    subject: &str,
    kind: ActorKind,
    (capability, action): (ReadCapability, &str),
    scope: &CellScope,
) -> AccessRequest {
    let key = scope_key(scope);
    AccessRequest::new(
        &VerifiedPrincipal::new(subject, kind, None, vec![], BTreeMap::new()),
        Some(key.clone()),
        capability_name(capability),
        action,
        ResourceInput {
            object_type: "canon.Item".into(),
            id: "demo/item/gold".into(),
            scope: key,
            attributes: BTreeMap::new(),
        },
        BTreeMap::new(),
        Binding::Unbound(UnboundProfile::HostedRead),
    )
}

fn explicit(scope: &CellScope) -> ScopeQuery {
    ScopeQuery {
        org_id: Some(scope.org_id.clone()),
        environment_id: Some(scope.environment_id.clone()),
    }
}

fn gate(host: &Demo, access: &AccessRequest, capability: ReadCapability) -> Option<u16> {
    host.as_caller(&access.principal().subject_id);
    let request = ReadRequest { capability, access };
    host.read_access(&explicit(host.scope()), &request)
        .err()
        .map(|refusal| refusal.status)
}

fn read_err_status(
    host: &Demo,
    scope: &CellScope,
    cap: ReadCapability,
    access: &AccessRequest,
) -> Option<u16> {
    host.read_access(
        &explicit(scope),
        &ReadRequest {
            capability: cap,
            access,
        },
    )
    .err()
    .map(|r| r.status)
}

#[test]
fn read_policy_under_sqlite_spill_and_reopen() {
    crate::storage::assert_laws(&[
        foreign_scope_and_undeclared_types_are_denied_with_one_document,
        a_kept_grant_is_never_another_caller_s_or_borrowed_by_a_service,
        a_model_change_replaces_every_kept_grant,
        production_read_policy_and_tenant_wire_fail_closed_result_authorizer,
    ]);
}

fn foreign_scope_and_undeclared_types_are_denied_with_one_document() {
    let host = host();
    let scope = host.scope().clone();
    let foreign = CellScope {
        org_id: "org_other".into(),
        environment_id: "dev".into(),
    };
    let v = ReadCapability::Values;
    let denied = |req_scope: &CellScope, acc: &AccessRequest| {
        host.as_caller(&acc.principal().subject_id);
        host.read_access(
            &explicit(req_scope),
            &ReadRequest {
                capability: v,
                access: acc,
            },
        )
        .err()
        .map(|r| serde_json::to_string(&r).unwrap())
    };
    let baseline = denied(&scope, &access("stranger@demo", v, &scope)).unwrap();
    let mut undeclared = access("admin@demo", v, &scope);
    undeclared.resource_mut().object_type = "canon.Undeclared".into();
    for (req_scope, acc) in [
        (&scope, access("admin@demo", v, &foreign)),
        (&scope, undeclared),
        (&foreign, access("admin@demo", v, &scope)),
    ] {
        assert_eq!(denied(req_scope, &acc).as_deref(), Some(baseline.as_str()));
    }
}

fn a_kept_grant_is_never_another_caller_s_or_borrowed_by_a_service() {
    use norn_cell_do::{principal::FixturePrincipals, server};
    let host = host();
    let scope = host.scope().clone();
    let v = ReadCapability::Values;
    let svc = access_as("admin@demo", ActorKind::Service, (v, READ_ACTION), &scope);
    assert_eq!(gate(&host, &svc, v), Some(403));
    let principals = FixturePrincipals::new(DEMO_FIXTURES, Arc::clone(&host.slot));
    for path in ["/v1/definitions", "/v1/not-a-route"] {
        let req = http_request(
            "GET",
            path,
            "orgId=org_demo&environmentId=dev",
            Some("Bearer fixture:admin@demo"),
            0,
            "",
        );
        let _ = server::handle(&host.host, &principals, &req);
        assert!(host.slot.current().is_none(), "{path}");
        assert_eq!(
            read_err_status(&host, &scope, v, &access("admin@demo", v, &scope)),
            Some(403),
            "{path}"
        );
    }
    for _round in 0..3 {
        assert_eq!(gate(&host, &access("admin@demo", v, &scope), v), None);
        assert_eq!(gate(&host, &access("guest@demo", v, &scope), v), Some(403));
        host.slot
            .record(Some(Caller::for_role("admin@demo", "viewer", "fixtures/1")));
        let admin = access("admin@demo", v, &scope);
        assert_eq!(read_err_status(&host, &scope, v, &admin), Some(403));
        host.as_caller("guest@demo");
        assert_eq!(read_err_status(&host, &scope, v, &admin), Some(403));
    }
}

fn a_model_change_replaces_every_kept_grant() {
    use norn_api::authz::Authorizer;
    let scope = seed::demo_scope();
    let store = seed::provision(crate::storage::engine().unwrap(), &scope).unwrap();
    let types: Vec<_> = store.model().object_types().cloned().collect();
    let policy = ReadPolicy::compile(&types, &scope, &DEMO_GRANTS).unwrap();
    policy.caller().record(caller("admin@demo"));
    let reads = |ty: &str| {
        let mut req = access("admin@demo", ReadCapability::Values, &scope);
        ty.clone_into(&mut req.resource_mut().object_type);
        ty.clone_into(&mut req.resource_mut().id);
        policy
            .read(&ReadRequest {
                capability: ReadCapability::Values,
                access: &req,
            })
            .is_ok()
    };
    let mut added = types
        .iter()
        .find(|t| t.name.as_str() == "canon.Item")
        .cloned()
        .unwrap();
    added.name = norn_ir::ObjectTypeName("canon.Added".into());
    assert!(reads("canon.Item") && !reads("canon.Added"));
    let mut grown = types.clone();
    grown.push(added);
    policy.model_changed(&grown);
    assert!(reads("canon.Added") && reads("canon.Item"));
    policy.model_changed(&types);
    assert!(!reads("canon.Added") && reads("canon.Item"));
}

fn production_read_policy_and_tenant_wire_fail_closed_result_authorizer() {
    use norn_api::authz::{Authorizer, DenyAll, HostResultAuthorizer};
    use norn_cell_do::tenant::Tenant;
    use norn_ir::function::{Authority, AuthorityKind, Digest};
    use norn_kernel::{
        LogicalTime,
        result_reconciliation::{ResultAuthzRequest, ResultDenial},
    };
    let scope = seed::demo_scope();
    let store = seed::provision(crate::storage::engine().unwrap(), &scope).unwrap();
    let policy = ReadPolicy::compile(store.model().object_types(), &scope, &DEMO_GRANTS).unwrap();
    policy.caller().record(caller("admin@demo"));
    let authority = Authority {
        kind: AuthorityKind::Service,
        id: "svc.demo-worker".to_owned(),
    };
    let manifest = Digest(format!("sha256:{}", "a".repeat(64)));
    let tenant_key = scope.key();
    let req = ResultAuthzRequest {
        tenant: &tenant_key,
        authority: &authority,
        command: "cmd-1",
        manifest: &manifest,
        destination: None,
        now: LogicalTime::from_millis(1_000),
    };
    assert_eq!(
        policy.result(&req),
        Err(ResultDenial {
            reason: norn_api::refusal::codes::AUTHZ_DENIED.into()
        })
    );
    let tenant = Tenant::seeded(scope, &DEMO_GRANTS, store, None).unwrap();
    let serving = tenant.serving_host().expect("seeded tenant serves");
    assert!(
        serving
            .set_result_authorizer(Box::new(HostResultAuthorizer::new(
                tenant_key,
                Arc::new(DenyAll)
            )))
            .is_ok()
    );
}
