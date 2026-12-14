#![allow(
    clippy::expect_used,
    clippy::panic,
    missing_docs,
    reason = "integration-test crate"
)]
use norn_authz::access::AccessIr;
use norn_authz::{
    AccessRequest, ActorKind, AuthzSchema, Binding, CapabilityGrant, DenyReason, Pdp,
    ResourceInput, ScopeKey, UnboundProfile, VerifiedPrincipal, compile,
};
use norn_ir::ActionRoot;
use norn_kernel::authz::PdpActionAuthorizer;
use norn_kernel::cell_host::{JsonObject, JsonValue};
use norn_kernel::{ActionAuthorizer, ActionAuthzRequest, ActionDenial, FactKey};
use norn_testkit::hegel::generators as gs;
use std::collections::BTreeMap;
const PROJECTED: &str = r#"
namespace app { entity Doc = { scope: Norn::Scope }; }
namespace Norn {
  entity Actor in [Role] = { scope: Scope };
  action "doc.approve" appliesTo {
    principal: [Actor],
    resource: [app::Doc],
    context: { scope: Scope }
  };
}
"#;
const ACCESS: &str = r#"{
  "accessVersion": "0.1",
  "policyId": "app.docs",
  "rules": [{
    "ruleId": "approve_in_scope",
    "actions": ["doc.approve"],
    "resourceType": "app.Doc",
    "scope": { "dimensions": ["org"] }
  }]
}"#;
fn scope() -> ScopeKey {
    ScopeKey {
        org: "org-demo".to_owned(),
        tenant: Some("tenant-a".to_owned()),
        workspace: None,
        environment: Some("dev".to_owned()),
        business_unit: None,
    }
}
fn pdp(granted_capabilities: &[&str]) -> Pdp {
    let schema = AuthzSchema::from_projected_cedarschema(PROJECTED).expect("projected schema");
    let access: AccessIr = serde_json::from_str(ACCESS).expect("AccessIR");
    let access = compile(&schema, &access).expect("admitted policy");
    let grants = [CapabilityGrant {
        subject_id: "alice".to_owned(),
        actor_kind: ActorKind::User,
        agent_session_id: None,
        scope: Some(scope()),
        capabilities: granted_capabilities
            .iter()
            .map(|capability| (*capability).to_owned())
            .collect(),
        binding: None,
    }];
    Pdp::new(access, &grants).expect("compiled grants")
}
fn action() -> ActionRoot {
    serde_json::from_str(
        r#"{
          "actionId": "doc.approve",
          "scopeRequired": ["orgId"],
          "idempotent": false,
          "ledgered": false,
          "inputSchema": {"type": "object"},
          "outputSchema": {"type": "object"}
        }"#,
    )
    .expect("ActionIR")
}
fn kernel_scope() -> BTreeMap<String, String> {
    BTreeMap::from([
        ("orgId".to_owned(), "org-demo".to_owned()),
        ("tenantId".to_owned(), "tenant-a".to_owned()),
        ("environmentId".to_owned(), "dev".to_owned()),
    ])
}
fn action_request<'a>(
    action: &'a ActionRoot,
    scope: &'a BTreeMap<String, String>,
    input: &'a JsonObject,
    target: &'a FactKey,
    target_values: Option<&'a JsonObject>,
) -> ActionAuthzRequest<'a> {
    ActionAuthzRequest {
        action,
        scope,
        actor: "alice",
        input,
        target,
        target_values,
    }
}
struct Mapped {
    subject: String,
    scope: ScopeKey,
    capability: String,
    action_id: String,
    resource: ResourceInput,
}
impl Mapped {
    fn build(self) -> AccessRequest {
        AccessRequest::new(
            &VerifiedPrincipal::new(
                self.subject,
                ActorKind::User,
                None,
                Vec::new(),
                BTreeMap::new(),
            ),
            Some(self.scope),
            self.capability,
            self.action_id,
            self.resource,
            BTreeMap::new(),
            Binding::Unbound(UnboundProfile::HostedAction),
        )
    }
}
fn mapped_request(request: &ActionAuthzRequest<'_>, capability: &str) -> AccessRequest {
    mapper_claims(request, capability).build()
}
fn mapper_claims(request: &ActionAuthzRequest<'_>, capability: &str) -> Mapped {
    let request_scope = ScopeKey {
        org: request.scope.get("orgId").expect("org scope").clone(),
        tenant: request.scope.get("tenantId").cloned(),
        workspace: request.scope.get("workspaceId").cloned(),
        environment: request.scope.get("environmentId").cloned(),
        business_unit: request.scope.get("businessUnitId").cloned(),
    };
    Mapped {
        subject: request.actor.to_owned(),
        scope: request_scope.clone(),
        capability: capability.to_owned(),
        action_id: request.action.action_id.clone(),
        resource: ResourceInput {
            object_type: request.target.object_type.as_str().to_owned(),
            id: request.target.key.clone(),
            scope: request_scope,
            attributes: BTreeMap::new(),
        },
    }
}
struct CallFixture {
    action: ActionRoot,
    scope: BTreeMap<String, String>,
    input: JsonObject,
    target: FactKey,
    values: JsonObject,
}
fn call() -> CallFixture {
    CallFixture {
        action: action(),
        scope: kernel_scope(),
        input: JsonObject::from([("note".to_owned(), JsonValue::String("hello".to_owned()))]),
        target: FactKey::new("app.Doc", "doc-1"),
        values: JsonObject::from([("title".to_owned(), JsonValue::String("Invoice".to_owned()))]),
    }
}
#[test]
fn action_authorizer_maps_pdp_verdicts_and_rejects_mapper_mismatches() {
    let call = call();
    let request = action_request(
        &call.action,
        &call.scope,
        &call.input,
        &call.target,
        Some(&call.values),
    );
    let allow = PdpActionAuthorizer::new(pdp(&["doc.approve"]), |request| {
        Ok(mapped_request(request, "doc.approve"))
    });
    assert_eq!(allow.authorize(&request), Ok(()));
    let deny = PdpActionAuthorizer::new(pdp(&["doc.read"]), |request| {
        Ok(mapped_request(request, "doc.approve"))
    });
    assert_eq!(
        deny.authorize(&request),
        Err(ActionDenial::Forbidden {
            reason: DenyReason::Capability.code().to_owned(),
        })
    );
    let authorizer =
        PdpActionAuthorizer::new(pdp(&["doc.approve"]), |_| Err(ActionDenial::Invisible));
    assert_eq!(authorizer.authorize(&request), Err(ActionDenial::Invisible));
    crate::support::assert_hegel(|tc| {
        let field = tc.draw(gs::integers::<u8>().max_value(4));
        let other = tc.draw(gs::from_regex("zz-[a-z]{1,8}"));
        let authorizer = PdpActionAuthorizer::new(pdp(&["doc.approve"]), move |request| {
            let mut mapped = mapper_claims(request, "doc.approve");
            let other = other.clone();
            match field {
                0 => mapped.subject = other,
                1 => mapped.action_id = other,
                2 => mapped.resource.object_type = other,
                3 => mapped.resource.id = other,
                _ => mapped.scope.org = other,
            }
            Ok(mapped.build())
        });
        assert_eq!(
            authorizer.authorize(&request),
            Err(ActionDenial::Forbidden {
                reason: DenyReason::InvalidRequest.code().to_owned(),
            }),
            "{field}"
        );
    });
    let mut unknown_dimension = call.scope.clone();
    unknown_dimension.insert("divisionId".to_owned(), "x".to_owned());
    let request = action_request(
        &call.action,
        &unknown_dimension,
        &call.input,
        &call.target,
        Some(&call.values),
    );
    let unsupported_scope = PdpActionAuthorizer::new(pdp(&["doc.approve"]), |request| {
        Ok(mapped_request(request, "doc.approve"))
    });
    assert_eq!(
        unsupported_scope.authorize(&request),
        Err(ActionDenial::Forbidden {
            reason: DenyReason::InvalidRequest.code().to_owned(),
        })
    );
}
