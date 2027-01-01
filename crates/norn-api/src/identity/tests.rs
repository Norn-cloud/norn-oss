use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, RwLock};

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use ed25519_dalek::{Signer as _, SigningKey};
use hegel::generators as gs;
use norn_cell::{HostStore, InstalledDefinitionInput, Model, engine::NativeEngine};
use norn_checker::{EntityArtifactSetContext, ReceiptSources, check_artifact_set_with_receipt};
use norn_ir::mapping::source_acl::{
    ExternalPrincipalBinding, ExternalSubjectKind, SensitivityMarkingBinding, SourceAclEnvelope,
    SourceAclMapping,
};
use norn_ir::{MarkingId, ResourceLimitProfile, RuntimeValue};
use norn_kernel::authz::{
    ActorKind, EffectiveAccess, NornAuthz, SourceAclAccess, SourceAclDenyReason, SourceAclDirectory,
};
use serde_json::{Value, json};

use crate::authz::{AccessRequest, Authorizer as _, Operation};
use crate::host::DevHost;
use crate::identity::{
    AccountStatus, BreakGlassRecoveryPolicy, DirectoryRoleMapping, DirectoryUser,
    IdentityDirectory, MAX_SCIM_PAGE_COUNT, SCIM_GROUP_SCHEMA, SCIM_PATCH_SCHEMA, SCIM_SYNC_SCOPE,
    SCIM_USER_SCHEMA, ScimBearerGate, ScimGroup, ScimListQuery, ScimListResponse, ScimPatchOp,
    ScimUser, SourceAccessQuery, canonical_principal_id, dispatch_scim,
};
use crate::object_routes::get_queried_object;
use crate::policy::{LocalActor, PolicyEngine, PolicyObjectAccess, with_actor};
use crate::principal::registry::{
    IdentityProviderConfig, IdentityProviderRegistry, IdentityProviderSpec, JwksSource,
    ProviderError, RoleAuthority, validate_oidc_discovery, validate_sovereign_https_url,
};
use crate::principal::service::{
    ServiceAuthMethod, ServiceCapabilityGrant, ServiceCapabilityRegistry, ServiceCapabilitySpec,
    ServiceGrantError, ServiceRolePolicy,
};
use crate::principal::{STUDIO_ROLES, TokenVerifier};
use crate::refusal::codes;
use crate::runtime::{CellRuntime, HttpRequest, HttpResponse, LocalCellPacks};
use crate::scope::{CellScope, ScopeQuery};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const NOW_SECS: u64 = 1_800_000_000;
const NOW_MS: u64 = 1_800_000_000_000;
const ISSUER_A: &str = "https://idp-a.example.com/tenant";
const ISSUER_B: &str = "https://idp-b.example.com/tenant";
const AUDIENCE: &str = "norn-cell:org_acme:prod";
const PEPPER_A: [u8; 32] = [0x11_u8; 32];
const PEPPER_B: [u8; 32] = [0x22_u8; 32];
const PEPPER_BG: [u8; 32] = [0x33_u8; 32];
const SCIM_TOKEN_1: &str = "scim-sync-secret-alpha-0123456789abcdef";
const SCIM_TOKEN_2: &str = "scim-sync-secret-beta--fedcba9876543210";
const SCIM_TOKEN_3: &str = "scim-sync-secret-gamma-0011223344556677";
const BG_SECRET: &str = "break-glass-recovery-secret-0123456789ab";

fn scope() -> CellScope {
    CellScope {
        org_id: "org_acme".to_owned(),
        environment_id: "prod".to_owned(),
    }
}

fn ed_key(seed: u8) -> SigningKey {
    SigningKey::from_bytes(&[seed; 32])
}

fn ed_jwks(seed: u8, kid: &str) -> String {
    let x = URL_SAFE_NO_PAD.encode(ed_key(seed).verifying_key().as_bytes());
    json!({
        "keys": [{
            "kty": "OKP",
            "crv": "Ed25519",
            "alg": "EdDSA",
            "use": "sig",
            "kid": kid,
            "x": x
        }]
    })
    .to_string()
}

fn sign_ed(seed: u8, header: &Value, claims: &Value) -> String {
    let head = URL_SAFE_NO_PAD.encode(header.to_string());
    let body = URL_SAFE_NO_PAD.encode(claims.to_string());
    let sig = ed_key(seed).sign(format!("{head}.{body}").as_bytes());
    format!("{head}.{body}.{}", URL_SAFE_NO_PAD.encode(sig.to_bytes()))
}

fn http_req(method: &str, path: &str, bearer: Option<&str>, body: &str) -> HttpRequest {
    let mut headers = BTreeMap::new();
    if let Some(token) = bearer {
        headers.insert("authorization".to_owned(), vec![format!("Bearer {token}")]);
    }
    HttpRequest {
        method: method.to_owned(),
        path: path.to_owned(),
        query: String::new(),
        headers,
        body: body.to_owned(),
    }
}

fn scim_user_json(external_id: &str, user_name: &str, active: bool) -> String {
    json!({
        "schemas": [SCIM_USER_SCHEMA],
        "externalId": external_id,
        "userName": user_name,
        "displayName": user_name,
        "active": active
    })
    .to_string()
}

fn scim_group_json(external_id: &str, display_name: &str, members: &[&str]) -> String {
    let members_json: Vec<Value> = members.iter().map(|id| json!({ "value": id })).collect();
    json!({
        "schemas": [SCIM_GROUP_SCHEMA],
        "externalId": external_id,
        "displayName": display_name,
        "members": members_json
    })
    .to_string()
}

fn ticket_artifact_sources(cell_scope: &CellScope) -> (Value, [String; 2]) {
    let object_type_json = json!({
        "name": "ops.Ticket",
        "properties": [
            { "id": "title", "type": { "kind": "text" } }
        ]
    });
    let entity = json!({
        "irVersion": "0.1",
        "artifactId": "ops.Ticket.entity",
        "kind": "entity",
        "namespace": "ops",
        "name": "Ticket",
        "version": "1.0.0",
        "lifecycle": "draft",
        "scope": { "orgId": cell_scope.org_id, "environmentId": cell_scope.environment_id },
        "dependencies": [],
        "provenance": { "source": "authoring_sdk" },
        "payload": {
            "entityVersion": "2.0",
            "objectType": object_type_json,
            "extensions": {
                "norn.v2/1.0.0": {
                    "object": {
                        "name": "ops.Ticket",
                        "scope": ["org", "environment"],
                        "version": "1.0.0",
                        "properties": {
                            "title": { "type": { "kind": "text", "maxBytes": 64 } }
                        }
                    }
                }
            }
        }
    });
    let policy_doc = json!({
        "irVersion": "0.1",
        "artifactId": "ops.access",
        "kind": "policy",
        "namespace": "ops",
        "name": "access",
        "version": "1.0.0",
        "lifecycle": "draft",
        "scope": { "orgId": cell_scope.org_id, "environmentId": cell_scope.environment_id },
        "dependencies": [],
        "provenance": { "source": "authoring_sdk" },
        "payload": {
            "accessVersion": "0.1",
            "policyId": "ops.access",
            "extensions": { "norn.v2/1.0.0": {} },
            "rules": [
                {
                    "ruleId": "ops_read",
                    "actions": ["norn.read"],
                    "resourceType": "ops.Ticket",
                    "scope": { "dimensions": ["org", "environment"] },
                    "allOf": [
                        { "role": { "anyOf": ["ops.reader", "connector.ingest"] } }
                    ]
                }
            ]
        }
    });
    (
        object_type_json,
        [entity.to_string(), policy_doc.to_string()],
    )
}

fn governed_host_with_authorizer(
    directory: Arc<RwLock<IdentityDirectory>>,
    strict_directory_users: bool,
) -> Result<(DevHost<NativeEngine>, PolicyEngine), Box<dyn std::error::Error>> {
    let cell_scope = scope();
    let (object_type_json, raw_texts) = ticket_artifact_sources(&cell_scope);
    let sources: Vec<RuntimeValue> = raw_texts
        .iter()
        .map(RuntimeValue::from_json_text)
        .collect::<Result<_, _>>()?;
    let empty_registry = BTreeSet::new();
    let ctx = EntityArtifactSetContext {
        registry: &empty_registry,
        base: &[],
        tenant: None,
    };
    let rs = ReceiptSources::new(&sources, &[])?;
    let limits = ResourceLimitProfile::norn_limits_v1();
    let checked = check_artifact_set_with_receipt(&rs, &ctx, &limits)?;
    assert!(checked.receipt.admitted, "{:?}", checked.diagnostics);
    let receipt = String::from_utf8(checked.receipt.canonical_json()?)?;
    let input = InstalledDefinitionInput {
        canonical_set: format!("[{}]", raw_texts.join(",")),
        registry: vec!["synthetic.ops@1.0.0".to_owned()],
        receipt_sha256: checked.receipt.content_sha256()?,
        admission_receipt: Some(receipt),
        readmission: None,
        diff: json!({}),
        installed_at: 1,
        layout: None,
    };
    let object_def: norn_ir::ObjectTypeDef = serde_json::from_value(object_type_json)?;
    let model = Model::from_definitions(&[object_def], &[])?;
    let engine = NativeEngine::open_in_memory()?;
    let store = HostStore::provision_definitions(engine, model, &input, &cell_scope.key())?;
    let mut values = BTreeMap::new();
    values.insert(
        "title".to_owned(),
        RuntimeValue::String("ticket-1".to_owned()),
    );
    let mut cell = norn_cell::SqliteCell::<
        RuntimeValue,
        norn_kernel::cell_host::JsonObject,
        norn_kernel::cell_host::JsonObject,
        NativeEngine,
    >::new(store, cell_scope.key(), |cmd| cmd.payload.clone())?;
    cell.advance_to(norn_kernel::LogicalTime::from_millis(NOW_MS));
    let _receipt = norn_kernel::CellHost::commit(
        &mut cell,
        norn_kernel::CellCommit {
            writes: vec![norn_kernel::FactWrite {
                key: norn_kernel::FactKey::new("ops.Ticket", "t-1"),
                expected: norn_kernel::FactVersion::ABSENT,
                mutation: norn_kernel::FactMutation::Put { values },
            }],
            ..norn_kernel::CellCommit::empty()
        },
    )
    .map_err(|err| format!("{err:?}"))?;
    let store = cell.into_store();
    let policy_engine = PolicyEngine::new();
    policy_engine
        .refresh(&store)
        .map_err(|err| format!("{err:?}"))?;
    let revocable = crate::identity::RevocableDirectoryAuthorizer::new(
        policy_engine.clone(),
        directory,
        strict_directory_users,
    );
    let host = DevHost::from_store(store, cell_scope, |cmd| cmd.payload.clone())
        .map_err(|err| format!("{err:?}"))?
        .with_authorizer(revocable);
    Ok((host, policy_engine))
}

#[hegel::test(crate::hegel_cases(32))]
fn scoped_service_role_policy_allows_granted_machine_roles_and_refuses_human_or_revoked(
    tc: hegel::TestCase,
) {
    let outcome: TestResult = (|| {
        let machine_role = tc.draw(gs::sampled_from(vec![
            "connector.ingest",
            "etl.worker",
            "inventory.sync",
            "identity.scim.sync",
        ]));
        let forbidden_role = tc.draw(gs::sampled_from(vec![
            "owner",
            "admin",
            "approver",
            "finance.approver",
            "payout_approve",
            "org-admin",
            "cloud.admin",
            "norn.timer",
            "guest",
            "keeper",
        ]));
        let auth_method = tc.draw(gs::sampled_from(vec![
            ServiceAuthMethod::ApiKey,
            ServiceAuthMethod::WorkloadOidc,
            ServiceAuthMethod::ClientCredentials,
        ]));
        let base_role = tc.draw(gs::sampled_from(vec!["member", "viewer", "owner", "admin"]));
        let cell_scope = scope();

        let bad_grant = ServiceCapabilityGrant::admit(ServiceCapabilitySpec {
            subject: "service:worker-1".to_owned(),
            issuer: Some(ISSUER_A.to_owned()),
            org_id: cell_scope.org_id.clone(),
            environment_id: Some(cell_scope.environment_id.clone()),
            allowed_roles: BTreeSet::from([forbidden_role.to_owned()]),
            allowed_actions: BTreeSet::new(),
            allowed_auth_methods: BTreeSet::from([auth_method]),
            max_token_ttl_secs: 300,
        });
        assert!(matches!(
            bad_grant,
            Err(ServiceGrantError::ForbiddenServiceRole(_))
        ));

        let bad_action_grant = ServiceCapabilityGrant::admit(ServiceCapabilitySpec {
            subject: "worker-1".to_owned(),
            issuer: Some(ISSUER_A.to_owned()),
            org_id: cell_scope.org_id.clone(),
            environment_id: Some(cell_scope.environment_id.clone()),
            allowed_roles: BTreeSet::from([machine_role.to_owned()]),
            allowed_actions: BTreeSet::from(["finance.payout.approve".to_owned()]),
            allowed_auth_methods: BTreeSet::from([auth_method]),
            max_token_ttl_secs: 300,
        });
        assert!(matches!(
            bad_action_grant,
            Err(ServiceGrantError::ForbiddenApprovalAction(_))
        ));

        let empty_actions_grant = ServiceCapabilityGrant::admit(ServiceCapabilitySpec {
            subject: "worker-empty".to_owned(),
            issuer: Some(ISSUER_A.to_owned()),
            org_id: cell_scope.org_id.clone(),
            environment_id: Some(cell_scope.environment_id.clone()),
            allowed_roles: BTreeSet::from([machine_role.to_owned()]),
            allowed_actions: BTreeSet::new(),
            allowed_auth_methods: BTreeSet::from([auth_method]),
            max_token_ttl_secs: 300,
        })?;
        assert!(!empty_actions_grant.permits_action("connector.ingest_batch"));
        assert!(!empty_actions_grant.permits_action("finance.payout.approve"));

        let grant = ServiceCapabilityGrant::admit(ServiceCapabilitySpec {
            subject: "worker-1".to_owned(),
            issuer: Some(ISSUER_A.to_owned()),
            org_id: cell_scope.org_id.clone(),
            environment_id: Some(cell_scope.environment_id.clone()),
            allowed_roles: BTreeSet::from([machine_role.to_owned()]),
            allowed_actions: BTreeSet::from(["connector.ingest_batch".to_owned()]),
            allowed_auth_methods: BTreeSet::from([auth_method]),
            max_token_ttl_secs: 300,
        })?;
        assert!(grant.permits_action("connector.ingest_batch"));
        assert!(!grant.permits_action("finance.payout.approve"));
        assert!(!grant.permits_action("connector.other_action"));

        let mut registry = ServiceCapabilityRegistry::new();
        registry.admit(grant)?;
        registry.admit(empty_actions_grant)?;
        let shared_registry = registry.into_shared();
        let service_policy = ServiceRolePolicy::allowlisted(Arc::clone(&shared_registry));
        let jwks = ed_jwks(7, "svc-k1");
        let default_verifier = TokenVerifier::from_jwks(ISSUER_A, AUDIENCE, &jwks, &STUDIO_ROLES)
            .map_err(|err| format!("{err:?}"))?;
        let scoped_verifier = TokenVerifier::from_jwks(ISSUER_A, AUDIENCE, &jwks, &STUDIO_ROLES)
            .map_err(|err| format!("{err:?}"))?
            .with_service_policy(service_policy.clone());

        let jwt = |sub: &str, role: &str, domain_roles: Value, extra: Option<(&str, Value)>| {
            let mut norn = json!({
                "kind": "service",
                "org": cell_scope.org_id,
                "env": cell_scope.environment_id,
                "role": role,
                "amr": auth_method.as_str(),
                "domainRoles": domain_roles
            });
            if let Some((key, val)) = extra
                && let Some(obj) = norn.as_object_mut()
            {
                obj.insert(key.to_owned(), val);
            }
            let claims = json!({
                "iss": ISSUER_A,
                "aud": AUDIENCE,
                "sub": sub,
                "iat": NOW_SECS.saturating_sub(10),
                "exp": NOW_SECS.saturating_add(200),
                "norn": norn
            });
            sign_ed(7, &json!({ "alg": "EdDSA", "kid": "svc-k1" }), &claims)
        };

        let granted_tok = jwt("worker-1", base_role, json!([machine_role]), None);
        assert_eq!(
            default_verifier
                .principal(&granted_tok, &cell_scope, NOW_SECS)
                .err()
                .map(|r| (r.status, r.code)),
            Some((403, codes::AUTHZ_DENIED.to_owned()))
        );

        let expected_ok = matches!(base_role, "member" | "viewer");
        let verified = scoped_verifier.verify_actor(&granted_tok, &cell_scope, NOW_SECS);
        assert_eq!(verified.is_ok(), expected_ok);
        let mut held_actor = None;
        if let Ok(actor) = verified {
            assert_eq!(actor.actor_kind, ActorKind::Service);
            assert_eq!(actor.user_id, "service:worker-1");
            assert_eq!(actor.roles, vec![base_role, machine_role]);
            assert!(actor.is_valid());
            assert!(actor.session_binding().is_some());
            let engine = PolicyEngine::new().with_service_policy(service_policy.clone());
            let call_allowed = with_actor(Some(&actor), || {
                engine
                    .authorize(&AccessRequest {
                        scope: &cell_scope,
                        actor: Some(&actor.user_id),
                        operation: Operation::CallAction("connector.ingest_batch".to_owned()),
                    })
                    .is_ok()
            });
            assert_eq!(call_allowed, base_role == "member");
            let run_allowed = with_actor(Some(&actor), || {
                engine
                    .authorize(&AccessRequest {
                        scope: &cell_scope,
                        actor: Some(&actor.user_id),
                        operation: Operation::StartRun("connector.ingest_batch".to_owned()),
                    })
                    .is_ok()
            });
            assert_eq!(run_allowed, base_role == "member");
            for denied_op in [
                Operation::CallAction("finance.payout.approve".to_owned()),
                Operation::StartRun("finance.payout.approve".to_owned()),
                Operation::CallAction("connector.other_action".to_owned()),
                Operation::StartRun("connector.other_action".to_owned()),
                Operation::Decide {
                    roles: vec![base_role.to_owned(), machine_role.to_owned()],
                    law: None,
                },
            ] {
                let denied_res = with_actor(Some(&actor), || {
                    engine.authorize(&AccessRequest {
                        scope: &cell_scope,
                        actor: Some(&actor.user_id),
                        operation: denied_op,
                    })
                });
                assert_eq!(
                    denied_res.err().map(|r| (r.status, r.code)),
                    Some((403, codes::AUTHZ_DENIED.to_owned()))
                );
            }
            let plain_engine = PolicyEngine::new();
            let approval_always_denied = with_actor(Some(&actor), || {
                plain_engine.authorize(&AccessRequest {
                    scope: &cell_scope,
                    actor: Some(&actor.user_id),
                    operation: Operation::CallAction("finance.payout.approve".to_owned()),
                })
            });
            assert_eq!(approval_always_denied.err().map(|r| r.status), Some(403));
            let dir = Arc::new(RwLock::new(IdentityDirectory::new(
                DirectoryRoleMapping::new(),
            )));
            let (host, _) = governed_host_with_authorizer(dir, false)?;
            let query = ScopeQuery {
                org_id: Some(cell_scope.org_id.clone()),
                environment_id: Some(cell_scope.environment_id.clone()),
            };
            let ticket_read = with_actor(Some(&actor), || {
                get_queried_object(
                    &host,
                    &query,
                    Some(&actor.user_id),
                    "ops.Ticket",
                    "t-1",
                    &PolicyObjectAccess,
                )
            });
            assert_eq!(ticket_read.is_ok(), machine_role == "connector.ingest");
            held_actor = Some(actor);
        }

        let empty_action_tok = jwt("worker-empty", "member", json!([machine_role]), None);
        let empty_actor = scoped_verifier
            .verify_actor(&empty_action_tok, &cell_scope, NOW_SECS)
            .map_err(|err| format!("{err:?}"))?;
        let strict_engine = PolicyEngine::new().with_service_policy(service_policy);
        let empty_action_denied = with_actor(Some(&empty_actor), || {
            strict_engine.authorize(&AccessRequest {
                scope: &cell_scope,
                actor: Some(&empty_actor.user_id),
                operation: Operation::CallAction("connector.ingest_batch".to_owned()),
            })
        });
        assert_eq!(empty_action_denied.err().map(|r| r.status), Some(403));

        for bad_tok in [
            jwt("worker-1", "member", json!(["ungranted.role"]), None),
            jwt("worker-1", "member", json!([forbidden_role]), None),
            jwt(
                "worker-1",
                "member",
                json!([machine_role]),
                Some(("accountablePerson", json!("human-1"))),
            ),
            jwt(
                "worker-1",
                "member",
                json!([machine_role]),
                Some(("attributes", json!({"dept": "ops"}))),
            ),
        ] {
            assert_eq!(
                scoped_verifier
                    .principal(&bad_tok, &cell_scope, NOW_SECS)
                    .err()
                    .map(|r| (r.status, r.code)),
                Some((403, codes::AUTHZ_DENIED.to_owned()))
            );
        }

        {
            let mut guard = shared_registry.write().map_err(|_err| "lock poisoned")?;
            guard.revoke_subject("worker-1", NOW_SECS);
        }
        let valid_before_revoke = jwt("worker-1", "member", json!([machine_role]), None);
        assert_eq!(
            scoped_verifier
                .principal(&valid_before_revoke, &cell_scope, NOW_SECS)
                .err()
                .map(|r| (r.status, r.code)),
            Some((403, codes::AUTHZ_DENIED.to_owned()))
        );
        if let Some(actor) = held_actor {
            let revoked_live = with_actor(Some(&actor), || {
                strict_engine.authorize(&AccessRequest {
                    scope: &cell_scope,
                    actor: Some(&actor.user_id),
                    operation: Operation::CallAction("connector.ingest_batch".to_owned()),
                })
            });
            assert_eq!(revoked_live.err().map(|r| r.status), Some(403));
        }
        Ok(())
    })();
    assert!(outcome.is_ok(), "{outcome:?}");
}

fn assert_ssrf_and_discovery_checks() -> TestResult {
    let unsafe_urls = [
        "http://idp-a.example.com/.well-known/openid-configuration",
        "https://127.0.0.1/.well-known/openid-configuration",
        "https://localhost/.well-known/openid-configuration",
        "https://sub.localhost/.well-known/openid-configuration",
        "https://169.254.169.254/latest/meta-data",
        "https://10.0.0.1/oidc",
        "https://192.168.1.5/oidc",
        "https://[::1]/oidc",
        "https://intranet/oidc",
        "https://user:pass@idp-a.example.com/oidc",
        "https://idp-a.example.com/oidc?query=1",
        "https://idp-a.example.com/oidc#frag",
    ];
    norn_testkit::finite::check_oracle(unsafe_urls, |url| -> TestResult {
        assert_eq!(
            validate_sovereign_https_url(url),
            Err(ProviderError::UnsafeEndpointUrl)
        );
        let bad_discovery = json!({ "issuer": ISSUER_A, "jwks_uri": url }).to_string();
        assert_eq!(
            validate_oidc_discovery(ISSUER_A, &bad_discovery),
            Err(ProviderError::DiscoveryUnsafeJwksUri)
        );
        Ok(())
    })?;
    assert_eq!(
        validate_oidc_discovery(
            ISSUER_A,
            &json!({ "issuer": ISSUER_B, "jwks_uri": "https://idp-a.example.com/jwks" })
                .to_string()
        ),
        Err(ProviderError::DiscoveryIssuerMismatch)
    );
    Ok(())
}

fn assert_malformed_jwks_rejected() -> TestResult {
    let key_x_a = URL_SAFE_NO_PAD.encode(ed_key(11).verifying_key().as_bytes());
    let key_x_b = URL_SAFE_NO_PAD.encode(ed_key(22).verifying_key().as_bytes());
    let dup_kid_jwks = json!({
        "keys": [
            { "kty": "OKP", "crv": "Ed25519", "alg": "EdDSA", "kid": "shared-kid", "x": key_x_a },
            { "kty": "OKP", "crv": "Ed25519", "alg": "EdDSA", "kid": "shared-kid", "x": key_x_b }
        ]
    })
    .to_string();
    let weak_rsa_n = URL_SAFE_NO_PAD.encode([0xff_u8; 128]);
    let weak_rsa_jwks = json!({
        "keys": [
            { "kty": "RSA", "alg": "RS256", "kid": "weak-rsa", "n": weak_rsa_n, "e": "AQAB" }
        ]
    })
    .to_string();
    let alg_none_jwks = json!({
        "keys": [
            { "kty": "OKP", "crv": "Ed25519", "alg": "none", "kid": "k-none", "x": key_x_a }
        ]
    })
    .to_string();
    norn_testkit::finite::check_oracle(
        [
            (dup_kid_jwks, ProviderError::DuplicateKeyId),
            (weak_rsa_jwks, ProviderError::WeakKey),
            (alg_none_jwks, ProviderError::AlgNone),
        ],
        |(bad_jwks, expected_err)| -> TestResult {
            let admitted = IdentityProviderSpec::admit(IdentityProviderConfig {
                provider_id: "idp-bad".to_owned(),
                issuer: ISSUER_A.to_owned(),
                audience: AUDIENCE.to_owned(),
                jwks_source: JwksSource::StaticJwks {
                    jwks_json: bad_jwks,
                },
                role_authority: RoleAuthority::CellDirectoryMapped,
                max_token_ttl_secs: 300,
                allowed_amr: BTreeSet::from(["mfa".to_owned()]),
                require_env: false,
                service_policy: ServiceRolePolicy::DenyAll,
            });
            assert_eq!(admitted.err(), Some(expected_err));
            Ok(())
        },
    )?;
    for svc_amr in [
        "api_key",
        "workload_oidc",
        "client_credentials",
        "legacy_static_key",
    ] {
        let bad_spec = IdentityProviderSpec::admit(IdentityProviderConfig {
            provider_id: "idp-bad-amr".to_owned(),
            issuer: ISSUER_A.to_owned(),
            audience: AUDIENCE.to_owned(),
            jwks_source: JwksSource::StaticJwks {
                jwks_json: ed_jwks(11, "k1"),
            },
            role_authority: RoleAuthority::CellDirectoryMapped,
            max_token_ttl_secs: 300,
            allowed_amr: BTreeSet::from([svc_amr.to_owned()]),
            require_env: false,
            service_policy: ServiceRolePolicy::DenyAll,
        });
        assert_eq!(bad_spec.err(), Some(ProviderError::InvalidAmr));
    }
    Ok(())
}

fn build_multi_issuer_registry() -> Result<IdentityProviderRegistry, Box<dyn std::error::Error>> {
    let jwks_a = ed_jwks(11, "shared-kid");
    let jwks_b = ed_jwks(22, "shared-kid");
    let spec_a = IdentityProviderSpec::admit(IdentityProviderConfig {
        provider_id: "idp-a".to_owned(),
        issuer: ISSUER_A.to_owned(),
        audience: AUDIENCE.to_owned(),
        jwks_source: JwksSource::StaticJwks { jwks_json: jwks_a },
        role_authority: RoleAuthority::CellDirectoryMapped,
        max_token_ttl_secs: 300,
        allowed_amr: BTreeSet::from(["mfa".to_owned(), "hwk".to_owned()]),
        require_env: true,
        service_policy: ServiceRolePolicy::DenyAll,
    })?;
    let spec_b = IdentityProviderSpec::admit(IdentityProviderConfig {
        provider_id: "idp-b".to_owned(),
        issuer: ISSUER_B.to_owned(),
        audience: AUDIENCE.to_owned(),
        jwks_source: JwksSource::OidcDiscovery {
            discovery_url: format!("{ISSUER_B}/.well-known/openid-configuration"),
        },
        role_authority: RoleAuthority::CellDirectoryMapped,
        max_token_ttl_secs: 300,
        allowed_amr: BTreeSet::from(["oauth".to_owned()]),
        require_env: false,
        service_policy: ServiceRolePolicy::DenyAll,
    })?;
    let mut registry = IdentityProviderRegistry::new();
    registry.register(spec_a)?;
    registry.register(spec_b)?;
    let discovery_b = json!({
        "issuer": ISSUER_B,
        "jwks_uri": "https://idp-b.example.com/.well-known/jwks.json"
    })
    .to_string();
    let loaded_uri = registry.load_discovered_jwks("idp-b", &discovery_b, &jwks_b)?;
    assert_eq!(
        loaded_uri,
        "https://idp-b.example.com/.well-known/jwks.json"
    );
    Ok(registry)
}

fn build_multi_issuer_directory() -> Result<IdentityDirectory, Box<dyn std::error::Error>> {
    let mut role_map = DirectoryRoleMapping::new();
    role_map
        .admit_group_mapping(
            "idp-a",
            "grp-ops",
            "ops",
            BTreeSet::from(["member".to_owned(), "ops.reader".to_owned()]),
            BTreeSet::from([MarkingId("pii.contact".to_owned())]),
        )
        .map_err(|err| format!("{err:?}"))?;
    role_map
        .admit_group_mapping(
            "idp-b",
            "grp-viewers",
            "viewers",
            BTreeSet::from(["viewer".to_owned()]),
            BTreeSet::new(),
        )
        .map_err(|err| format!("{err:?}"))?;

    let mut directory = IdentityDirectory::new(role_map);
    let gate_a = ScimBearerGate::new(
        "idp-a".to_owned(),
        PEPPER_A,
        "k1".to_owned(),
        SCIM_TOKEN_1,
        None,
    )
    .map_err(|err| format!("{err:?}"))?;
    let gate_b = ScimBearerGate::new(
        "idp-b".to_owned(),
        PEPPER_B,
        "k1".to_owned(),
        SCIM_TOKEN_2,
        None,
    )
    .map_err(|err| format!("{err:?}"))?;
    let w_a = gate_a
        .authorize(Some(&format!("Bearer {SCIM_TOKEN_1}")), "idp-a", NOW_SECS)
        .map_err(|err| format!("{err:?}"))?;
    let w_b = gate_b
        .authorize(Some(&format!("Bearer {SCIM_TOKEN_2}")), "idp-b", NOW_SECS)
        .map_err(|err| format!("{err:?}"))?;

    let u_mapped: ScimUser = serde_json::from_str(&scim_user_json("u-1", "u1@example.com", true))?;
    let u_unmapped: ScimUser =
        serde_json::from_str(&scim_user_json("u-2", "u2@example.com", true))?;
    let u_b: ScimUser = serde_json::from_str(&scim_user_json("u-1", "u1@partner.example", true))?;
    let _c1 = directory
        .create_user(&w_a, &u_mapped, NOW_SECS, NOW_MS)
        .map_err(|err| format!("{err:?}"))?;
    let _c2 = directory
        .create_user(&w_a, &u_unmapped, NOW_SECS, NOW_MS)
        .map_err(|err| format!("{err:?}"))?;
    let _c3 = directory
        .create_user(&w_b, &u_b, NOW_SECS, NOW_MS)
        .map_err(|err| format!("{err:?}"))?;

    let g_ops: ScimGroup = serde_json::from_str(&scim_group_json("grp-ops", "Ops", &["u-1"]))?;
    let g_unmapped: ScimGroup =
        serde_json::from_str(&scim_group_json("grp-shadow", "Shadow", &["u-1", "u-2"]))?;
    let g_viewers: ScimGroup =
        serde_json::from_str(&scim_group_json("grp-viewers", "Viewers", &["u-1"]))?;
    let _g1 = directory
        .create_group(&w_a, &g_ops, NOW_SECS, NOW_MS)
        .map_err(|err| format!("{err:?}"))?;
    let _g2 = directory
        .create_group(&w_a, &g_unmapped, NOW_SECS, NOW_MS)
        .map_err(|err| format!("{err:?}"))?;
    let _g3 = directory
        .create_group(&w_b, &g_viewers, NOW_SECS, NOW_MS)
        .map_err(|err| format!("{err:?}"))?;
    Ok(directory)
}

fn signed_provider_a_token(kid: &str, overrides: &[(&str, Value)], omit_env: bool) -> String {
    let mut claims = json!({
        "iss": ISSUER_A,
        "aud": AUDIENCE,
        "sub": "u-1",
        "iat": NOW_SECS.saturating_sub(10),
        "exp": NOW_SECS.saturating_add(200),
        "amr": ["mfa"],
        "env": "prod"
    });
    if let Some(obj) = claims.as_object_mut() {
        if omit_env {
            obj.remove("env");
        }
        for (key, value) in overrides {
            obj.insert((*key).to_owned(), value.clone());
        }
    }
    sign_ed(11, &json!({ "alg": "EdDSA", "kid": kid }), &claims)
}

fn negative_oidc_tokens() -> Vec<(&'static str, String)> {
    let cross_issuer_replay = sign_ed(
        11,
        &json!({ "alg": "EdDSA", "kid": "shared-kid" }),
        &json!({
            "iss": ISSUER_B,
            "aud": AUDIENCE,
            "sub": "u-1",
            "iat": NOW_SECS.saturating_sub(10),
            "exp": NOW_SECS.saturating_add(200),
            "amr": "oauth"
        }),
    );
    let alg_none_head =
        URL_SAFE_NO_PAD.encode(json!({ "alg": "none", "kid": "shared-kid" }).to_string());
    let alg_none_body = URL_SAFE_NO_PAD.encode(
        json!({
            "iss": ISSUER_A,
            "aud": AUDIENCE,
            "sub": "u-1",
            "iat": NOW_SECS.saturating_sub(10),
            "exp": NOW_SECS.saturating_add(200),
            "amr": ["mfa"],
            "env": "prod"
        })
        .to_string(),
    );
    vec![
        ("cross_issuer_replay", cross_issuer_replay),
        ("alg_none", format!("{alg_none_head}.{alg_none_body}.")),
        (
            "unknown_kid",
            signed_provider_a_token("unknown-kid", &[], false),
        ),
        (
            "wrong_audience",
            signed_provider_a_token("shared-kid", &[("aud", json!("other-cell"))], false),
        ),
        (
            "disallowed_amr",
            signed_provider_a_token("shared-kid", &[("amr", json!(["pwd"]))], false),
        ),
        (
            "ttl_exceeded",
            signed_provider_a_token(
                "shared-kid",
                &[("exp", json!(NOW_SECS.saturating_add(500)))],
                false,
            ),
        ),
        (
            "idp_asserted_roles",
            signed_provider_a_token("shared-kid", &[("roles", json!(["owner"]))], false),
        ),
        (
            "idp_asserted_norn_role",
            signed_provider_a_token(
                "shared-kid",
                &[(
                    "norn",
                    json!({ "org": "org_acme", "env": "prod", "role": "owner" }),
                )],
                true,
            ),
        ),
        (
            "unmapped_group_only_zero_access",
            signed_provider_a_token("shared-kid", &[("sub", json!("u-2"))], false),
        ),
        (
            "missing_required_env",
            signed_provider_a_token("shared-kid", &[], true),
        ),
    ]
}

fn directory_mapped_service_reject_tokens() -> Vec<(&'static str, String)> {
    vec![
        (
            "service_norn_kind_under_directory_mapped",
            signed_provider_a_token(
                "shared-kid",
                &[(
                    "norn",
                    json!({ "kind": "service", "org": "org_acme", "env": "prod" }),
                )],
                false,
            ),
        ),
        (
            "service_top_level_kind_under_directory_mapped",
            signed_provider_a_token("shared-kid", &[("kind", json!("service"))], false),
        ),
        (
            "service_responsible_person_under_directory_mapped",
            signed_provider_a_token(
                "shared-kid",
                &[(
                    "norn",
                    json!({ "responsiblePerson": "human-1", "org": "org_acme", "env": "prod" }),
                )],
                false,
            ),
        ),
        (
            "service_amr_mixed_under_directory_mapped",
            signed_provider_a_token(
                "shared-kid",
                &[("amr", json!(["mfa", "workload_oidc"]))],
                false,
            ),
        ),
    ]
}

#[cfg(feature = "http-server")]
fn assert_pinned_https_resolver_prevents_rebinding() -> TestResult {
    use std::net::{IpAddr, Ipv4Addr, SocketAddr};
    use ureq::unversioned::resolver::Resolver as _;

    use crate::principal::registry::PinnedHttpsResolver;

    let loopback = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 443);
    let private_ip = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(10, 0, 0, 8)), 443);
    let public_ip = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34)), 443);
    assert_eq!(
        PinnedHttpsResolver::new("idp-a.example.com", 443, vec![loopback]).err(),
        Some(ProviderError::UnsafeEndpointUrl)
    );
    assert_eq!(
        PinnedHttpsResolver::new("idp-a.example.com", 443, vec![public_ip, private_ip]).err(),
        Some(ProviderError::UnsafeEndpointUrl)
    );
    let resolver = PinnedHttpsResolver::new("idp-a.example.com", 443, vec![public_ip])?;
    let cfg = ureq::config::Config::default();
    let timeout = ureq::unversioned::transport::NextTimeout::default();
    let ok_uri: http::Uri = "https://IDP-A.EXAMPLE.COM/.well-known/jwks.json".parse()?;
    let matched_addrs = resolver
        .resolve(&ok_uri, &cfg, timeout)
        .map_err(|err| format!("{err:?}"))?;
    assert_eq!(&*matched_addrs, &[public_ip]);
    for bad in [
        "http://idp-a.example.com/.well-known/jwks.json",
        "https://idp-b.example.com/.well-known/jwks.json",
        "https://idp-a.example.com:8443/.well-known/jwks.json",
    ] {
        let uri: http::Uri = bad.parse()?;
        assert!(resolver.resolve(&uri, &cfg, timeout).is_err(), "{bad}");
    }
    Ok(())
}

#[test]
fn multi_issuer_oidc_registry_enforces_ssrf_crypto_cross_issuer_and_directory_role_authority()
-> TestResult {
    let cell_scope = scope();
    assert_ssrf_and_discovery_checks()?;
    assert_malformed_jwks_rejected()?;
    #[cfg(feature = "http-server")]
    assert_pinned_https_resolver_prevents_rebinding()?;
    let registry = build_multi_issuer_registry()?;
    let directory = build_multi_issuer_directory()?;

    let valid_a = sign_ed(
        11,
        &json!({ "alg": "EdDSA", "kid": "shared-kid" }),
        &json!({
            "iss": ISSUER_A,
            "aud": AUDIENCE,
            "sub": "u-1",
            "iat": NOW_SECS.saturating_sub(10),
            "exp": NOW_SECS.saturating_add(200),
            "amr": ["pwd", "mfa"],
            "org": "org_acme",
            "env": "prod"
        }),
    );
    let verified_a = registry
        .verify_token(&valid_a, &cell_scope, NOW_SECS, Some(&directory))
        .map_err(|err| format!("{err:?}"))?;
    assert_eq!(verified_a.provider_id(), "idp-a");
    assert_eq!(verified_a.principal().subject_id, "user:idp-a:u-1");
    assert_eq!(verified_a.principal().roles, vec!["member", "ops.reader"]);
    assert!(
        verified_a
            .clearances()
            .contains(&MarkingId("pii.contact".to_owned()))
    );

    let valid_b = sign_ed(
        22,
        &json!({ "alg": "EdDSA", "kid": "shared-kid" }),
        &json!({
            "iss": ISSUER_B,
            "aud": AUDIENCE,
            "sub": "u-1",
            "iat": NOW_SECS.saturating_sub(10),
            "exp": NOW_SECS.saturating_add(200),
            "amr": "oauth"
        }),
    );
    let verified_b = registry
        .verify_token(&valid_b, &cell_scope, NOW_SECS, Some(&directory))
        .map_err(|err| format!("{err:?}"))?;
    assert_eq!(verified_b.provider_id(), "idp-b");
    assert_eq!(verified_b.principal().subject_id, "user:idp-b:u-1");
    assert_eq!(verified_b.principal().roles, vec!["viewer"]);

    let mut all_negative = negative_oidc_tokens();
    all_negative.extend(directory_mapped_service_reject_tokens());
    norn_testkit::finite::check_oracle(all_negative, |(label, tok)| -> TestResult {
        let result = registry.verify_token(&tok, &cell_scope, NOW_SECS, Some(&directory));
        assert_eq!(
            result.err().map(|r| (r.status, r.code)),
            Some((403, codes::AUTHZ_DENIED.to_owned())),
            "{label}"
        );
        Ok(())
    })
}

fn assert_scim_actor_cannot_escape_scope(scim_actor: &LocalActor) {
    assert!(scim_actor.is_valid());
    let engine = PolicyEngine::new();
    let cell_scope = scope();
    for op in [
        Operation::ReadDefinitions,
        Operation::QueryStorage,
        Operation::CallAction("ops.run".to_owned()),
        Operation::WriteDefinitions,
        Operation::Decide {
            roles: vec!["owner".to_owned(), SCIM_SYNC_SCOPE.to_owned()],
            law: None,
        },
    ] {
        let denied = with_actor(Some(scim_actor), || {
            engine.authorize(&AccessRequest {
                scope: &cell_scope,
                actor: Some(&scim_actor.user_id),
                operation: op,
            })
        });
        assert_eq!(denied.err().map(|r| r.status), Some(403));
    }
}

fn assert_scim_rejects_unknown_fields() {
    assert!(
        serde_json::from_str::<ScimUser>(
            &json!({
                "schemas": [SCIM_USER_SCHEMA],
                "externalId": "u-1",
                "userName": "u1@example.com",
                "unknownField": true
            })
            .to_string()
        )
        .is_err()
    );
    assert!(
        serde_json::from_str::<ScimPatchOp>(
            &json!({
                "schemas": [SCIM_PATCH_SCHEMA],
                "Operations": [{ "op": "replace", "path": "active", "value": false }],
                "extra": 1
            })
            .to_string()
        )
        .is_err()
    );
}

fn assert_revoked_witness_rejected(stale_witness: &crate::identity::ScimSyncWitness) -> TestResult {
    assert!(!stale_witness.is_still_valid());
    let mut dir = IdentityDirectory::new(DirectoryRoleMapping::new());
    assert_eq!(
        dir.list_users(stale_witness, &ScimListQuery::default())
            .err()
            .map(|r| r.status),
        Some(401)
    );
    let u: ScimUser = serde_json::from_str(&scim_user_json("u-stale", "stale@example.com", true))?;
    assert_eq!(
        dir.create_user(stale_witness, &u, NOW_SECS, NOW_MS)
            .err()
            .map(|r| r.status),
        Some(401)
    );
    Ok(())
}

#[test]
fn scim_bearer_gate_supports_two_key_overlap_rotation_and_enforces_scope_isolation() -> TestResult {
    assert_scim_rejects_unknown_fields();
    norn_testkit::finite::check_oracle(0..8_u8, |step| -> TestResult {
        let mut gate = ScimBearerGate::new(
            "idp-a".to_owned(),
            PEPPER_A,
            "key-1".to_owned(),
            SCIM_TOKEN_1,
            Some(NOW_SECS.saturating_add(1000)),
        )
        .map_err(|err| format!("{err:?}"))?;
        assert!(
            ScimBearerGate::new(
                "idp-a".to_owned(),
                PEPPER_A,
                "weak".to_owned(),
                "too-short",
                None,
            )
            .is_err()
        );
        let auth = |g: &ScimBearerGate, tok: &str, provider: &str, at: u64| {
            g.authorize(Some(&format!("Bearer {tok}")), provider, at)
        };
        let w1 = auth(&gate, SCIM_TOKEN_1, "idp-a", NOW_SECS).map_err(|err| format!("{err:?}"))?;
        assert_eq!(w1.scope(), SCIM_SYNC_SCOPE);
        assert_eq!(w1.key_id(), "key-1");
        assert!(w1.is_still_valid());
        for scheme in ["bearer", "BEARER", "BeArEr"] {
            let case_w = gate
                .authorize(Some(&format!("{scheme} {SCIM_TOKEN_1}")), "idp-a", NOW_SECS)
                .map_err(|err| format!("{err:?}"))?;
            assert_eq!(case_w.key_id(), "key-1");
        }
        assert_eq!(
            gate.authorize(Some(&format!("Basic {SCIM_TOKEN_1}")), "idp-a", NOW_SECS)
                .err()
                .map(|r| r.status),
            Some(401)
        );
        assert_scim_actor_cannot_escape_scope(&w1.as_local_actor());
        assert_eq!(
            auth(&gate, SCIM_TOKEN_1, "idp-b", NOW_SECS)
                .err()
                .map(|r| r.status),
            Some(403)
        );
        assert_eq!(
            auth(&gate, SCIM_TOKEN_1, "idp-a", NOW_SECS.saturating_add(1000))
                .err()
                .map(|r| r.status),
            Some(401)
        );
        if step & 1 != 0 {
            gate.rotate("key-2".to_owned(), SCIM_TOKEN_2, None)
                .map_err(|err| format!("{err:?}"))?;
            assert_eq!(gate.active_key_ids(), vec!["key-2", "key-1"]);
            assert_eq!(
                auth(&gate, SCIM_TOKEN_1, "idp-a", NOW_SECS)
                    .map_err(|err| format!("{err:?}"))?
                    .key_id(),
                "key-1"
            );
            assert_eq!(
                auth(&gate, SCIM_TOKEN_2, "idp-a", NOW_SECS)
                    .map_err(|err| format!("{err:?}"))?
                    .key_id(),
                "key-2"
            );
        }
        if step & 2 != 0 {
            if gate.active_key_ids().len() == 1 {
                gate.rotate("key-2".to_owned(), SCIM_TOKEN_2, None)
                    .map_err(|err| format!("{err:?}"))?;
            }
            gate.rotate("key-3".to_owned(), SCIM_TOKEN_3, None)
                .map_err(|err| format!("{err:?}"))?;
            assert!(auth(&gate, SCIM_TOKEN_1, "idp-a", NOW_SECS).is_err());
            assert!(auth(&gate, SCIM_TOKEN_2, "idp-a", NOW_SECS).is_ok());
            assert!(auth(&gate, SCIM_TOKEN_3, "idp-a", NOW_SECS).is_ok());
        }
        if step & 4 != 0 {
            let pre_revoke_witness = auth(&gate, SCIM_TOKEN_1, "idp-a", NOW_SECS)
                .or_else(|_| auth(&gate, SCIM_TOKEN_3, "idp-a", NOW_SECS));
            gate.retire_secondary();
            assert_eq!(gate.active_key_ids().len(), 1);
            gate.revoke_all();
            assert!(auth(&gate, SCIM_TOKEN_1, "idp-a", NOW_SECS).is_err());
            assert!(auth(&gate, SCIM_TOKEN_2, "idp-a", NOW_SECS).is_err());
            assert!(auth(&gate, SCIM_TOKEN_3, "idp-a", NOW_SECS).is_err());
            if let Ok(stale_witness) = pre_revoke_witness {
                assert_revoked_witness_rejected(&stale_witness)?;
            }
        }
        Ok(())
    })
}

struct OffboardingFixture {
    shared_dir: Arc<RwLock<IdentityDirectory>>,
    gate: ScimBearerGate,
    oidc: IdentityProviderRegistry,
    host: DevHost<NativeEngine>,
    u1_id: String,
    g1_id: String,
    unexpired_jwt: String,
    identity: crate::principal::registry::VerifiedTokenIdentity,
    actor: LocalActor,
    epoch_before: u64,
    group_envelope: SourceAclEnvelope,
    cleared: BTreeSet<MarkingId>,
}

fn erp_source_acl_directory() -> Result<SourceAclDirectory, Box<dyn std::error::Error>> {
    let mapping = SourceAclMapping {
        connector_id: "erp".to_owned(),
        source_system: "docs".to_owned(),
        dataset: "files".to_owned(),
        freshness_ttl_ms: 60_000,
        source_object_id_field: "id".to_owned(),
        acl_version_field: "v".to_owned(),
        synced_at_field: "at".to_owned(),
        owner_fields: Vec::new(),
        reader_fields: vec!["readers".to_owned()],
        writer_fields: Vec::new(),
        group_fields: vec!["groups".to_owned()],
        sensitivity_fields: vec!["labels".to_owned()],
        bindings: vec![
            ExternalPrincipalBinding {
                external_id: "ext-u1".to_owned(),
                kind: ExternalSubjectKind::Principal,
                norn_key: canonical_principal_id("idp-a", "u-1"),
                evidence: "scim-provisioned".to_owned(),
            },
            ExternalPrincipalBinding {
                external_id: "ext-ops".to_owned(),
                kind: ExternalSubjectKind::Group,
                norn_key: "ops".to_owned(),
                evidence: "scim-group".to_owned(),
            },
        ],
        markings: vec![SensitivityMarkingBinding {
            label: "Confidential".to_owned(),
            marking: MarkingId("pii.contact".to_owned()),
        }],
    };
    SourceAclDirectory::from_mapping(&mapping).map_err(|reason| format!("{reason:?}").into())
}

fn provision_ops_directory()
-> Result<(IdentityDirectory, ScimBearerGate, String, String), Box<dyn std::error::Error>> {
    let mut role_map = DirectoryRoleMapping::new();
    role_map
        .admit_group_mapping(
            "idp-a",
            "grp-ops",
            "ops",
            BTreeSet::from(["member".to_owned(), "ops.reader".to_owned()]),
            BTreeSet::from([MarkingId("pii.contact".to_owned())]),
        )
        .map_err(|err| format!("{err:?}"))?;
    let mut dir = IdentityDirectory::new(role_map);
    dir.attach_source_acl_directory("erp", erp_source_acl_directory()?);
    dir.track_principal_source_object("erp", &canonical_principal_id("idp-a", "u-1"), "doc-1");
    let gate = ScimBearerGate::new(
        "idp-a".to_owned(),
        PEPPER_A,
        "k1".to_owned(),
        SCIM_TOKEN_1,
        None,
    )
    .map_err(|err| format!("{err:?}"))?;
    let created_user: HttpResponse = dispatch_scim(
        &mut dir,
        &gate,
        "idp-a",
        &http_req(
            "POST",
            "/scim/v2/Users",
            Some(SCIM_TOKEN_1),
            &scim_user_json("u-1", "u1@example.com", true),
        ),
        NOW_SECS,
        NOW_MS,
    );
    assert_eq!(created_user.status, 201, "{}", created_user.body);
    let provisioned_user: ScimUser = serde_json::from_str(&created_user.body)?;
    let u1_id = provisioned_user.id.ok_or("missing user id")?;
    let created_group = dispatch_scim(
        &mut dir,
        &gate,
        "idp-a",
        &http_req(
            "POST",
            "/scim/v2/Groups",
            Some(SCIM_TOKEN_1),
            &scim_group_json("grp-ops", "Ops", &[&u1_id]),
        ),
        NOW_SECS,
        NOW_MS,
    );
    assert_eq!(created_group.status, 201, "{}", created_group.body);
    let provisioned_group: ScimGroup = serde_json::from_str(&created_group.body)?;
    let g1_id = provisioned_group.id.ok_or("missing group id")?;
    Ok((dir, gate, u1_id, g1_id))
}

fn build_offboarding_fixture() -> Result<OffboardingFixture, Box<dyn std::error::Error>> {
    let cell_scope = scope();
    let (dir, gate, u1_id, g1_id) = provision_ops_directory()?;
    let mut oidc = IdentityProviderRegistry::new();
    oidc.register(IdentityProviderSpec::admit(IdentityProviderConfig {
        provider_id: "idp-a".to_owned(),
        issuer: ISSUER_A.to_owned(),
        audience: AUDIENCE.to_owned(),
        jwks_source: JwksSource::StaticJwks {
            jwks_json: ed_jwks(31, "k-oidc"),
        },
        role_authority: RoleAuthority::CellDirectoryMapped,
        max_token_ttl_secs: 300,
        allowed_amr: BTreeSet::from(["mfa".to_owned()]),
        require_env: true,
        service_policy: ServiceRolePolicy::DenyAll,
    })?)?;
    let unexpired_jwt = sign_ed(
        31,
        &json!({ "alg": "EdDSA", "kid": "k-oidc" }),
        &json!({
            "iss": ISSUER_A,
            "aud": AUDIENCE,
            "sub": "u-1",
            "iat": NOW_SECS.saturating_sub(5),
            "exp": NOW_SECS.saturating_add(295),
            "amr": ["mfa"],
            "org": "org_acme",
            "env": "prod"
        }),
    );
    let identity = oidc
        .verify_token(&unexpired_jwt, &cell_scope, NOW_SECS, Some(&dir))
        .map_err(|err| format!("{err:?}"))?;
    let actor = dir
        .authorize_session(&identity)
        .map_err(|err| format!("{err:?}"))?;
    let epoch_before = dir.revocation_epoch();
    let group_envelope = SourceAclEnvelope {
        connector_id: "erp".to_owned(),
        source_system: "docs".to_owned(),
        source_object_id: "doc-1".to_owned(),
        acl_version: "v1".to_owned(),
        synced_at_ms: NOW_MS,
        freshness_ttl_ms: 60_000,
        owners: Vec::new(),
        readers: vec!["ext-ops".to_owned()],
        writers: Vec::new(),
        groups: vec!["ext-ops".to_owned()],
        sensitivity_markings: vec!["Confidential".to_owned()],
    };
    let cleared = BTreeSet::from([MarkingId("pii.contact".to_owned())]);
    assert_eq!(
        dir.decide_source_access(&SourceAccessQuery {
            connector_id: "erp",
            envelope: &group_envelope,
            principal_id: &actor.user_id,
            access: SourceAclAccess::Read,
            norn: NornAuthz::Allow,
            cleared: &cleared,
            now_ms: NOW_MS.saturating_add(100),
        }),
        EffectiveAccess::Allow
    );
    let shared_dir = Arc::new(RwLock::new(dir));
    let (host, _) = governed_host_with_authorizer(Arc::clone(&shared_dir), true)?;
    Ok(OffboardingFixture {
        shared_dir,
        gate,
        oidc,
        host,
        u1_id,
        g1_id,
        unexpired_jwt,
        identity,
        actor,
        epoch_before,
        group_envelope,
        cleared,
    })
}

fn assert_live_ticket_and_action(
    host: &DevHost<NativeEngine>,
    actor: &LocalActor,
    expect_allowed: bool,
) {
    let cell_scope = scope();
    let query = ScopeQuery {
        org_id: Some(cell_scope.org_id.clone()),
        environment_id: Some(cell_scope.environment_id.clone()),
    };
    let ticket_outcome = with_actor(Some(actor), || {
        get_queried_object(
            host,
            &query,
            Some(&actor.user_id),
            "ops.Ticket",
            "t-1",
            &PolicyObjectAccess,
        )
    });
    let action_outcome = with_actor(Some(actor), || {
        host.authorizer.authorize(&AccessRequest {
            scope: &cell_scope,
            actor: Some(&actor.user_id),
            operation: Operation::CallAction("ops.update_ticket".to_owned()),
        })
    });
    if expect_allowed {
        assert!(ticket_outcome.is_ok(), "{ticket_outcome:?}");
        assert!(action_outcome.is_ok(), "{action_outcome:?}");
    } else {
        assert_eq!(ticket_outcome.err().map(|r| r.status), Some(403));
        assert_eq!(action_outcome.err().map(|r| r.status), Some(403));
    }
}

fn exercise_group_removal_and_readd(
    fx: &OffboardingFixture,
) -> Result<(u64, u64), Box<dyn std::error::Error>> {
    let cell_scope = scope();
    let remove_patch = json!({
        "schemas": [SCIM_PATCH_SCHEMA],
        "Operations": [{
            "op": "remove",
            "path": format!("members[value eq \"{}\"]", fx.u1_id)
        }]
    })
    .to_string();
    let after_remove_secs = NOW_SECS.saturating_add(10);
    let after_remove_ms = NOW_MS.saturating_add(10_000);
    {
        let mut guard = fx.shared_dir.write().map_err(|_err| "lock poisoned")?;
        let resp = dispatch_scim(
            &mut guard,
            &fx.gate,
            "idp-a",
            &http_req(
                "PATCH",
                &format!("/scim/v2/Groups/{}", fx.g1_id),
                Some(SCIM_TOKEN_1),
                &remove_patch,
            ),
            after_remove_secs,
            after_remove_ms,
        );
        assert_eq!(resp.status, 200, "{}", resp.body);
        assert!(guard.revocation_epoch() > fx.epoch_before);
        assert!(guard.authorize_session(&fx.identity).is_err());
        assert_eq!(
            fx.oidc
                .verify_token(
                    &fx.unexpired_jwt,
                    &cell_scope,
                    after_remove_secs,
                    Some(&guard)
                )
                .err()
                .map(|r| r.status),
            Some(403)
        );
        assert_eq!(
            guard.decide_source_access(&SourceAccessQuery {
                connector_id: "erp",
                envelope: &fx.group_envelope,
                principal_id: &fx.actor.user_id,
                access: SourceAclAccess::Read,
                norn: NornAuthz::Allow,
                cleared: &fx.cleared,
                now_ms: after_remove_ms,
            }),
            EffectiveAccess::SourceDenied(SourceAclDenyReason::NotGranted)
        );
    }
    assert_live_ticket_and_action(&fx.host, &fx.actor, false);

    let readd_secs = after_remove_secs.saturating_add(5);
    let readd_ms = after_remove_ms.saturating_add(5_000);
    let readd_patch = json!({
        "schemas": [SCIM_PATCH_SCHEMA],
        "Operations": [{
            "op": "add",
            "path": "members",
            "value": [{ "value": fx.u1_id }]
        }]
    })
    .to_string();
    {
        let mut guard = fx.shared_dir.write().map_err(|_err| "lock poisoned")?;
        let resp = dispatch_scim(
            &mut guard,
            &fx.gate,
            "idp-a",
            &http_req(
                "PATCH",
                &format!("/scim/v2/Groups/{}", fx.g1_id),
                Some(SCIM_TOKEN_1),
                &readd_patch,
            ),
            readd_secs,
            readd_ms,
        );
        assert_eq!(resp.status, 200);
    }
    assert_live_ticket_and_action(&fx.host, &fx.actor, false);
    let synthetic_unverified = LocalActor::new(fx.actor.user_id.clone(), fx.actor.roles.clone());
    assert_live_ticket_and_action(&fx.host, &synthetic_unverified, false);
    Ok((readd_secs, readd_ms))
}

fn exercise_deactivation(
    fx: &OffboardingFixture,
    use_pathless_patch: bool,
    base_secs: u64,
    base_ms: u64,
) -> Result<(u64, u64), Box<dyn std::error::Error>> {
    let cell_scope = scope();
    let deactivate_patch = if use_pathless_patch {
        json!({
            "schemas": [SCIM_PATCH_SCHEMA],
            "Operations": [{ "op": "Replace", "value": { "active": false } }]
        })
    } else {
        json!({
            "schemas": [SCIM_PATCH_SCHEMA],
            "Operations": [{ "op": "replace", "path": "active", "value": false }]
        })
    }
    .to_string();
    let deactivate_secs = base_secs.saturating_add(10);
    let deactivate_ms = base_ms.saturating_add(10_000);
    {
        let mut guard = fx.shared_dir.write().map_err(|_err| "lock poisoned")?;
        let resp = dispatch_scim(
            &mut guard,
            &fx.gate,
            "idp-a",
            &http_req(
                "PATCH",
                &format!("/scim/v2/Users/{}", fx.u1_id),
                Some(SCIM_TOKEN_1),
                &deactivate_patch,
            ),
            deactivate_secs,
            deactivate_ms,
        );
        assert_eq!(resp.status, 200, "{}", resp.body);
        assert_eq!(
            guard.user_by_id(&fx.u1_id).map(DirectoryUser::status),
            Some(AccountStatus::Deactivated {
                at_secs: deactivate_secs
            })
        );
        assert_eq!(
            fx.oidc
                .verify_token(
                    &fx.unexpired_jwt,
                    &cell_scope,
                    deactivate_secs,
                    Some(&guard)
                )
                .err()
                .map(|r| r.status),
            Some(403)
        );
        let direct_envelope = SourceAclEnvelope {
            connector_id: "erp".to_owned(),
            source_system: "docs".to_owned(),
            source_object_id: "doc-direct".to_owned(),
            acl_version: "v1".to_owned(),
            synced_at_ms: deactivate_ms,
            freshness_ttl_ms: 60_000,
            owners: Vec::new(),
            readers: vec!["ext-u1".to_owned()],
            writers: Vec::new(),
            groups: Vec::new(),
            sensitivity_markings: Vec::new(),
        };
        let empty_cleared = BTreeSet::new();
        assert_eq!(
            guard.decide_source_access(&SourceAccessQuery {
                connector_id: "erp",
                envelope: &direct_envelope,
                principal_id: &fx.actor.user_id,
                access: SourceAclAccess::Read,
                norn: NornAuthz::Allow,
                cleared: &empty_cleared,
                now_ms: deactivate_ms,
            }),
            EffectiveAccess::SourceDenied(SourceAclDenyReason::Revoked)
        );
        assert_eq!(
            guard.decide_source_access(&SourceAccessQuery {
                connector_id: "erp",
                envelope: &fx.group_envelope,
                principal_id: &fx.actor.user_id,
                access: SourceAclAccess::Read,
                norn: NornAuthz::Allow,
                cleared: &fx.cleared,
                now_ms: deactivate_ms,
            }),
            EffectiveAccess::SourceDenied(SourceAclDenyReason::Revoked)
        );
    }
    assert_live_ticket_and_action(&fx.host, &fx.actor, false);
    Ok((deactivate_secs, deactivate_ms))
}

fn exercise_reactivation(
    fx: &OffboardingFixture,
    deactivate_secs: u64,
    deactivate_ms: u64,
) -> TestResult {
    let cell_scope = scope();
    let reactivate_secs = deactivate_secs.saturating_add(10);
    let reactivate_ms = deactivate_ms.saturating_add(10_000);
    let reactivate_patch = json!({
        "schemas": [SCIM_PATCH_SCHEMA],
        "Operations": [{ "op": "replace", "path": "active", "value": true }]
    })
    .to_string();
    let mut guard = fx.shared_dir.write().map_err(|_err| "lock poisoned")?;
    let resp = dispatch_scim(
        &mut guard,
        &fx.gate,
        "idp-a",
        &http_req(
            "PATCH",
            &format!("/scim/v2/Users/{}", fx.u1_id),
            Some(SCIM_TOKEN_1),
            &reactivate_patch,
        ),
        reactivate_secs,
        reactivate_ms,
    );
    assert_eq!(resp.status, 200);
    assert_eq!(
        fx.oidc
            .verify_token(
                &fx.unexpired_jwt,
                &cell_scope,
                reactivate_secs,
                Some(&guard)
            )
            .err()
            .map(|r| r.status),
        Some(403)
    );
    let fresh_jwt = sign_ed(
        31,
        &json!({ "alg": "EdDSA", "kid": "k-oidc" }),
        &json!({
            "iss": ISSUER_A,
            "aud": AUDIENCE,
            "sub": "u-1",
            "iat": reactivate_secs,
            "exp": reactivate_secs.saturating_add(200),
            "amr": ["mfa"],
            "org": "org_acme",
            "env": "prod"
        }),
    );
    let fresh_identity = fx
        .oidc
        .verify_token(&fresh_jwt, &cell_scope, reactivate_secs, Some(&guard))
        .map_err(|err| format!("{err:?}"))?;
    let fresh_actor = guard
        .authorize_session(&fresh_identity)
        .map_err(|err| format!("{err:?}"))?;
    drop(guard);
    assert_live_ticket_and_action(&fx.host, &fx.actor, false);
    assert_live_ticket_and_action(&fx.host, &fresh_actor, true);
    Ok(())
}

#[test]
fn scim_offboarding_and_group_removal_immediately_revoke_tokens_reads_and_source_acls() -> TestResult
{
    norn_testkit::finite::check_oracle([false, true], |use_pathless_patch| -> TestResult {
        let fx = build_offboarding_fixture()?;
        assert_live_ticket_and_action(&fx.host, &fx.actor, true);
        let (readd_secs, readd_ms) = exercise_group_removal_and_readd(&fx)?;
        let (deactivate_secs, deactivate_ms) =
            exercise_deactivation(&fx, use_pathless_patch, readd_secs, readd_ms)?;
        exercise_reactivation(&fx, deactivate_secs, deactivate_ms)
    })
}

fn setup_two_owner_directory()
-> Result<(IdentityDirectory, ScimBearerGate, String, String), Box<dyn std::error::Error>> {
    let mut role_map = DirectoryRoleMapping::new();
    role_map
        .admit_group_mapping(
            "idp-a",
            "grp-owners",
            "owners",
            BTreeSet::from(["owner".to_owned()]),
            BTreeSet::new(),
        )
        .map_err(|err| format!("{err:?}"))?;
    let mut dir = IdentityDirectory::new(role_map);
    dir.set_break_glass_policy(
        BreakGlassRecoveryPolicy::from_secret(PEPPER_BG, BG_SECRET)
            .map_err(|err| format!("{err:?}"))?,
    );
    let gate = ScimBearerGate::new(
        "idp-a".to_owned(),
        PEPPER_A,
        "k1".to_owned(),
        SCIM_TOKEN_1,
        None,
    )
    .map_err(|err| format!("{err:?}"))?;
    let first_resp = dispatch_scim(
        &mut dir,
        &gate,
        "idp-a",
        &http_req(
            "POST",
            "/scim/v2/Users",
            Some(SCIM_TOKEN_1),
            &scim_user_json("owner-1", "owner1@example.com", true),
        ),
        NOW_SECS,
        NOW_MS,
    );
    let second_resp = dispatch_scim(
        &mut dir,
        &gate,
        "idp-a",
        &http_req(
            "POST",
            "/scim/v2/Users",
            Some(SCIM_TOKEN_1),
            &scim_user_json("owner-2", "owner2@example.com", true),
        ),
        NOW_SECS,
        NOW_MS,
    );
    let first_owner: ScimUser = serde_json::from_str(&first_resp.body)?;
    let second_owner: ScimUser = serde_json::from_str(&second_resp.body)?;
    let first_id = first_owner.id.ok_or("missing owner-1 id")?;
    let second_id = second_owner.id.ok_or("missing owner-2 id")?;
    let group_resp = dispatch_scim(
        &mut dir,
        &gate,
        "idp-a",
        &http_req(
            "POST",
            "/scim/v2/Groups",
            Some(SCIM_TOKEN_1),
            &scim_group_json("grp-owners", "Owners", &[&first_id, &second_id]),
        ),
        NOW_SECS,
        NOW_MS,
    );
    let owners_group: ScimGroup = serde_json::from_str(&group_resp.body)?;
    let group_id = owners_group.id.ok_or("missing group id")?;
    assert_eq!(dir.active_owner_count(), 2);
    let deactivate_first = dispatch_scim(
        &mut dir,
        &gate,
        "idp-a",
        &http_req(
            "PATCH",
            &format!("/scim/v2/Users/{first_id}"),
            Some(SCIM_TOKEN_1),
            &json!({
                "schemas": [SCIM_PATCH_SCHEMA],
                "Operations": [{ "op": "replace", "path": "active", "value": false }]
            })
            .to_string(),
        ),
        NOW_SECS.saturating_add(5),
        NOW_MS.saturating_add(5_000),
    );
    assert_eq!(deactivate_first.status, 200);
    assert_eq!(dir.active_owner_count(), 1);
    Ok((dir, gate, second_id, group_id))
}

fn last_owner_mutation_request(
    operation: &str,
    owner_user_id: &str,
    group_id: &str,
    bg_secret: Option<&str>,
) -> HttpRequest {
    let mut req = match operation {
        "patch_deactivate" => http_req(
            "PATCH",
            &format!("/scim/v2/Users/{owner_user_id}"),
            Some(SCIM_TOKEN_1),
            &json!({
                "schemas": [SCIM_PATCH_SCHEMA],
                "Operations": [{ "op": "replace", "path": "active", "value": false }]
            })
            .to_string(),
        ),
        "put_deactivate" => http_req(
            "PUT",
            &format!("/scim/v2/Users/{owner_user_id}"),
            Some(SCIM_TOKEN_1),
            &scim_user_json("owner-2", "owner2@example.com", false),
        ),
        "delete_user" => http_req(
            "DELETE",
            &format!("/scim/v2/Users/{owner_user_id}"),
            Some(SCIM_TOKEN_1),
            "",
        ),
        "patch_remove_member" => http_req(
            "PATCH",
            &format!("/scim/v2/Groups/{group_id}"),
            Some(SCIM_TOKEN_1),
            &json!({
                "schemas": [SCIM_PATCH_SCHEMA],
                "Operations": [{
                    "op": "remove",
                    "path": format!("members[value eq \"{owner_user_id}\"]")
                }]
            })
            .to_string(),
        ),
        "pathless_group_patch_clear" => http_req(
            "PATCH",
            &format!("/scim/v2/Groups/{group_id}"),
            Some(SCIM_TOKEN_1),
            &json!({
                "schemas": [SCIM_PATCH_SCHEMA],
                "Operations": [{
                    "op": "replace",
                    "value": { "displayName": "Owners Updated", "members": [] }
                }]
            })
            .to_string(),
        ),
        _ => http_req(
            "DELETE",
            &format!("/scim/v2/Groups/{group_id}"),
            Some(SCIM_TOKEN_1),
            "",
        ),
    };
    if let Some(secret) = bg_secret {
        req.headers.insert(
            "x-norn-break-glass-operator".to_owned(),
            vec!["user:recovery-admin".to_owned()],
        );
        req.headers.insert(
            "x-norn-break-glass-reason".to_owned(),
            vec!["emergency key rotation".to_owned()],
        );
        req.headers.insert(
            "x-norn-break-glass-secret".to_owned(),
            vec![secret.to_owned()],
        );
    }
    req
}

#[test]
fn break_glass_invariant_refuses_removing_last_active_owner_without_witness() -> TestResult {
    let operations = [
        "patch_deactivate",
        "put_deactivate",
        "delete_user",
        "patch_remove_member",
        "pathless_group_patch_clear",
        "delete_group",
    ];
    norn_testkit::finite::check_oracle(operations, |operation| -> TestResult {
        let (mut dir, gate, owner_id, group_id) = setup_two_owner_directory()?;
        let epoch_before = dir.revocation_epoch();
        let refused = dispatch_scim(
            &mut dir,
            &gate,
            "idp-a",
            &last_owner_mutation_request(operation, &owner_id, &group_id, None),
            NOW_SECS.saturating_add(10),
            NOW_MS.saturating_add(10_000),
        );
        assert_eq!(refused.status, 409, "{operation}: {}", refused.body);
        assert_eq!(dir.active_owner_count(), 1);
        assert_eq!(dir.revocation_epoch(), epoch_before);
        assert_eq!(dir.break_glass_audit(), []);

        let wrong_secret = dispatch_scim(
            &mut dir,
            &gate,
            "idp-a",
            &last_owner_mutation_request(
                operation,
                &owner_id,
                &group_id,
                Some("wrong-break-glass-secret-0123456789abcd"),
            ),
            NOW_SECS.saturating_add(11),
            NOW_MS.saturating_add(11_000),
        );
        assert_eq!(wrong_secret.status, 403, "{operation}");
        assert_eq!(dir.active_owner_count(), 1);

        let allowed = dispatch_scim(
            &mut dir,
            &gate,
            "idp-a",
            &last_owner_mutation_request(operation, &owner_id, &group_id, Some(BG_SECRET)),
            NOW_SECS.saturating_add(12),
            NOW_MS.saturating_add(12_000),
        );
        assert!(
            matches!(allowed.status, 200 | 204),
            "{operation}: {} {}",
            allowed.status,
            allowed.body
        );
        assert_eq!(dir.active_owner_count(), 0);
        assert_eq!(dir.break_glass_audit().len(), 1);
        Ok(())
    })
}

fn http_req_with_query(
    method: &str,
    path: &str,
    query: &str,
    bearer: Option<&str>,
    body: &str,
) -> HttpRequest {
    let mut req = http_req(method, path, bearer, body);
    query.clone_into(&mut req.query);
    req
}

fn open_ticket_runtime() -> Result<CellRuntime<NativeEngine>, Box<dyn std::error::Error>> {
    let cell_scope = scope();
    let (_, raw_texts) = ticket_artifact_sources(&cell_scope);
    let app_artifacts: Vec<Box<serde_json::value::RawValue>> = raw_texts
        .iter()
        .map(|text| serde_json::value::RawValue::from_string(text.clone()))
        .collect::<Result<_, _>>()?;
    let runtime = CellRuntime::open_engine(
        NativeEngine::open_in_memory()?,
        cell_scope,
        NOW_MS,
        &LocalCellPacks {
            base_artifacts: &[],
            app_artifacts: &app_artifacts,
        },
        None,
    )
    .map_err(|err| format!("{err:?}"))?;
    let mut values = BTreeMap::new();
    values.insert(
        "title".to_owned(),
        RuntimeValue::String("ticket-1".to_owned()),
    );
    {
        let mut cell = runtime.host().cell().map_err(|err| format!("{err:?}"))?;
        let _receipt = norn_kernel::CellHost::commit(
            &mut *cell,
            norn_kernel::CellCommit {
                writes: vec![norn_kernel::FactWrite {
                    key: norn_kernel::FactKey::new("ops.Ticket", "t-1"),
                    expected: norn_kernel::FactVersion::ABSENT,
                    mutation: norn_kernel::FactMutation::Put { values },
                }],
                ..norn_kernel::CellCommit::empty()
            },
        )
        .map_err(|err| format!("{err:?}"))?;
    }
    Ok(runtime)
}

fn assert_scim_user_uniqueness(
    runtime: &CellRuntime<NativeEngine>,
) -> Result<(String, String), Box<dyn std::error::Error>> {
    let alice_resp = runtime.dispatch(
        &http_req(
            "POST",
            "/scim/v2/Users",
            Some(SCIM_TOKEN_1),
            &scim_user_json("u-alice", "Alice@Example.com", true),
        ),
        None,
    );
    assert_eq!(alice_resp.status, 201, "{}", alice_resp.body);
    let alice: ScimUser = serde_json::from_str(&alice_resp.body)?;
    let alice_id = alice.id.ok_or("missing alice id")?;

    let dup_create = runtime.dispatch(
        &http_req(
            "POST",
            "/scim/v2/Users",
            Some(SCIM_TOKEN_1),
            &scim_user_json("u-alice-2", "alice@example.com", true),
        ),
        None,
    );
    assert_eq!(dup_create.status, 409, "{}", dup_create.body);
    let dup_err: Value = serde_json::from_str(&dup_create.body)?;
    assert_eq!(dup_err.get("scimType"), Some(&json!("uniqueness")));

    let bob_resp = runtime.dispatch(
        &http_req(
            "POST",
            "/scim/v2/Users",
            Some(SCIM_TOKEN_1),
            &scim_user_json("u-bob", "bob@example.com", false),
        ),
        None,
    );
    assert_eq!(bob_resp.status, 201);
    let bob: ScimUser = serde_json::from_str(&bob_resp.body)?;
    let bob_id = bob.id.ok_or("missing bob id")?;

    let dup_patch = runtime.dispatch(
        &http_req(
            "PATCH",
            &format!("/scim/v2/Users/{bob_id}"),
            Some(SCIM_TOKEN_1),
            &json!({
                "schemas": [SCIM_PATCH_SCHEMA],
                "Operations": [{ "op": "replace", "path": "userName", "value": "ALICE@EXAMPLE.COM" }]
            })
            .to_string(),
        ),
        None,
    );
    assert_eq!(dup_patch.status, 409, "{}", dup_patch.body);
    Ok((alice_id, bob_id))
}

fn assert_scim_user_filter_and_pagination(runtime: &CellRuntime<NativeEngine>) -> TestResult {
    let filtered_resp = runtime.dispatch(
        &http_req_with_query(
            "GET",
            "/scim/v2/Users",
            "filter=userName%20eq%20%22alice%40example.com%22&startIndex=1&count=500",
            Some(SCIM_TOKEN_1),
            "",
        ),
        None,
    );
    assert_eq!(filtered_resp.status, 200, "{}", filtered_resp.body);
    let filtered: ScimListResponse<ScimUser> = serde_json::from_str(&filtered_resp.body)?;
    assert_eq!(filtered.total_results, 1);
    assert_eq!(filtered.items_per_page, 1);
    assert_eq!(filtered.start_index, 1);
    assert_eq!(
        filtered.resources.first().map(|u| u.external_id.as_str()),
        Some("u-alice")
    );

    let active_false_resp = runtime.dispatch(
        &http_req_with_query(
            "GET",
            "/scim/v2/Users",
            "filter=active%20eq%20false",
            Some(SCIM_TOKEN_1),
            "",
        ),
        None,
    );
    let inactive_list: ScimListResponse<ScimUser> = serde_json::from_str(&active_false_resp.body)?;
    assert_eq!(inactive_list.total_results, 1);
    assert_eq!(
        inactive_list
            .resources
            .first()
            .map(|u| u.external_id.as_str()),
        Some("u-bob")
    );

    let paged_resp = runtime.dispatch(
        &http_req_with_query(
            "GET",
            "/scim/v2/Users",
            "startIndex=2&count=1",
            Some(SCIM_TOKEN_1),
            "",
        ),
        None,
    );
    let paged: ScimListResponse<ScimUser> = serde_json::from_str(&paged_resp.body)?;
    assert_eq!(paged.total_results, 2);
    assert_eq!(paged.start_index, 2);
    assert_eq!(paged.items_per_page, 1);

    let bad_filter = runtime.dispatch(
        &http_req_with_query(
            "GET",
            "/scim/v2/Users",
            "filter=password%20eq%20%22x%22",
            Some(SCIM_TOKEN_1),
            "",
        ),
        None,
    );
    assert_eq!(bad_filter.status, 400);
    let bad_err: Value = serde_json::from_str(&bad_filter.body)?;
    assert_eq!(bad_err.get("scimType"), Some(&json!("invalidFilter")));
    let clamped = ScimListQuery::parse_query_string("count=9999&startIndex=-5", false)
        .map_err(|err| format!("{err:?}"))?;
    assert_eq!(clamped.count, MAX_SCIM_PAGE_COUNT);
    assert_eq!(clamped.start_index, 1);
    Ok(())
}

fn assert_pathless_group_patch_and_group_filter(
    runtime: &CellRuntime<NativeEngine>,
    alice_id: &str,
    bob_id: &str,
) -> Result<String, Box<dyn std::error::Error>> {
    let group_resp = runtime.dispatch(
        &http_req(
            "POST",
            "/scim/v2/Groups",
            Some(SCIM_TOKEN_1),
            &scim_group_json("grp-ops", "Ops", &[alice_id]),
        ),
        None,
    );
    assert_eq!(group_resp.status, 201, "{}", group_resp.body);
    let group: ScimGroup = serde_json::from_str(&group_resp.body)?;
    let group_id = group.id.ok_or("missing group id")?;

    let pathless_add = runtime.dispatch(
        &http_req(
            "PATCH",
            &format!("/scim/v2/Groups/{group_id}"),
            Some(SCIM_TOKEN_1),
            &json!({
                "schemas": [SCIM_PATCH_SCHEMA],
                "Operations": [{
                    "op": "add",
                    "value": { "displayName": "Ops Core", "members": [{ "value": bob_id }] }
                }]
            })
            .to_string(),
        ),
        None,
    );
    assert_eq!(pathless_add.status, 200, "{}", pathless_add.body);
    let updated: ScimGroup = serde_json::from_str(&pathless_add.body)?;
    assert_eq!(updated.display_name, "Ops Core");
    assert_eq!(updated.members.len(), 2);

    let group_list_resp = runtime.dispatch(
        &http_req_with_query(
            "GET",
            "/scim/v2/Groups",
            "filter=displayName%20eq%20%22ops%20core%22&startIndex=1&count=10",
            Some(SCIM_TOKEN_1),
            "",
        ),
        None,
    );
    assert_eq!(group_list_resp.status, 200, "{}", group_list_resp.body);
    let group_list: ScimListResponse<ScimGroup> = serde_json::from_str(&group_list_resp.body)?;
    assert_eq!(group_list.total_results, 1);
    assert_eq!(
        group_list.resources.first().map(|g| g.external_id.as_str()),
        Some("grp-ops")
    );
    Ok(group_id)
}

#[cfg(feature = "http-server")]
fn assert_live_runtime_oidc_and_scim_revocation(
    runtime: &CellRuntime<NativeEngine>,
    directory: Arc<RwLock<IdentityDirectory>>,
    alice_id: &str,
) -> TestResult {
    let mut oidc = IdentityProviderRegistry::new();
    oidc.register(IdentityProviderSpec::admit(IdentityProviderConfig {
        provider_id: "idp-a".to_owned(),
        issuer: ISSUER_A.to_owned(),
        audience: AUDIENCE.to_owned(),
        jwks_source: JwksSource::StaticJwks {
            jwks_json: ed_jwks(41, "k-rt"),
        },
        role_authority: RoleAuthority::CellDirectoryMapped,
        max_token_ttl_secs: 300,
        allowed_amr: BTreeSet::from(["mfa".to_owned()]),
        require_env: true,
        service_policy: ServiceRolePolicy::DenyAll,
    })?)?;
    let resolver =
        crate::http_server::PrincipalResolver::sovereign(Arc::new(RwLock::new(oidc)), directory);
    let jwt = sign_ed(
        41,
        &json!({ "alg": "EdDSA", "kid": "k-rt" }),
        &json!({
            "iss": ISSUER_A,
            "aud": AUDIENCE,
            "sub": "u-alice",
            "iat": NOW_SECS.saturating_sub(5),
            "exp": NOW_SECS.saturating_add(200),
            "amr": ["mfa"],
            "org": "org_acme",
            "env": "prod"
        }),
    );
    let mut auth_req = http_req_with_query(
        "GET",
        "/v1/objects/ops.Ticket/t-1",
        "orgId=org_acme&environmentId=prod",
        None,
        "",
    );
    auth_req
        .headers
        .insert("authorization".to_owned(), vec![format!("BEARER {jwt}")]);
    let caller = resolver
        .resolve_caller(&auth_req, runtime.scope(), NOW_SECS)
        .map_err(|err| format!("{err:?}"))?;
    let actor = caller.actor.ok_or("expected resolved actor")?;
    let before = runtime.dispatch(&auth_req, Some(&actor));
    assert_eq!(before.status, 200, "{}", before.body);

    let deact = runtime.dispatch(
        &http_req(
            "PATCH",
            &format!("/scim/v2/Users/{alice_id}"),
            Some(SCIM_TOKEN_1),
            &json!({
                "schemas": [SCIM_PATCH_SCHEMA],
                "Operations": [{ "op": "replace", "path": "active", "value": false }]
            })
            .to_string(),
        ),
        None,
    );
    assert_eq!(deact.status, 200, "{}", deact.body);
    let after = runtime.dispatch(&auth_req, Some(&actor));
    assert_eq!(after.status, 403, "{}", after.body);
    Ok(())
}

#[test]
fn scim_uniqueness_filter_pagination_pathless_group_patch_and_runtime_wiring() -> TestResult {
    let unconfigured = open_ticket_runtime()?;
    let scim_routes = [
        ("GET", "/scim/v2/Users"),
        ("POST", "/scim/v2/Users"),
        ("GET", "/scim/v2/Users/u1"),
        ("PUT", "/scim/v2/Users/u1"),
        ("PATCH", "/scim/v2/Users/u1"),
        ("DELETE", "/scim/v2/Users/u1"),
        ("GET", "/scim/v2/Groups"),
        ("POST", "/scim/v2/Groups"),
        ("GET", "/scim/v2/Groups/g1"),
        ("PUT", "/scim/v2/Groups/g1"),
        ("PATCH", "/scim/v2/Groups/g1"),
        ("DELETE", "/scim/v2/Groups/g1"),
    ];
    norn_testkit::finite::check_oracle(scim_routes, |(method, path)| -> TestResult {
        let resp = unconfigured.dispatch(&http_req(method, path, None, "{}"), None);
        assert_eq!(resp.status, 401, "{method} {path}: {}", resp.body);
        assert!(!resp.body.contains("route.not_found"));
        Ok(())
    })?;

    let mut role_map = DirectoryRoleMapping::new();
    role_map
        .admit_group_mapping(
            "idp-a",
            "grp-ops",
            "ops",
            BTreeSet::from(["member".to_owned(), "ops.reader".to_owned()]),
            BTreeSet::new(),
        )
        .map_err(|err| format!("{err:?}"))?;
    let directory = Arc::new(RwLock::new(IdentityDirectory::new(role_map)));
    let gate = Arc::new(RwLock::new(
        ScimBearerGate::new(
            "idp-a".to_owned(),
            PEPPER_A,
            "k1".to_owned(),
            SCIM_TOKEN_1,
            None,
        )
        .map_err(|err| format!("{err:?}"))?,
    ));
    let runtime = open_ticket_runtime()?.with_scim_endpoint(
        Arc::clone(&directory),
        Arc::clone(&gate),
        "idp-a",
        true,
    );
    let (alice_id, bob_id) = assert_scim_user_uniqueness(&runtime)?;
    assert_scim_user_filter_and_pagination(&runtime)?;
    let _group_id = assert_pathless_group_patch_and_group_filter(&runtime, &alice_id, &bob_id)?;
    #[cfg(feature = "http-server")]
    assert_live_runtime_oidc_and_scim_revocation(&runtime, directory, &alice_id)?;
    Ok(())
}

fn valid_sovereign_config_value() -> Value {
    json!({
        "providers": [{
            "providerId": "idp-a",
            "issuer": ISSUER_A,
            "audience": AUDIENCE,
            "jwks": {
                "mode": "staticJwks",
                "jwksJson": ed_jwks(47, "k-cfg")
            },
            "roleAuthority": "cellDirectoryMapped",
            "maxTokenTtlSecs": 300,
            "allowedAmr": ["mfa"],
            "requireEnv": true
        }],
        "groupRoleMappings": [
            {
                "providerId": "idp-a",
                "externalGroupId": "grp-owners",
                "nornGroupKey": "owners",
                "roles": ["owner"]
            },
            {
                "providerId": "idp-a",
                "externalGroupId": "grp-ops",
                "nornGroupKey": "ops",
                "roles": ["member", "ops.reader"],
                "clearances": ["ops.secret"]
            }
        ],
        "scim": {
            "providerId": "idp-a",
            "hmacKey": "hex:1111111111111111111111111111111111111111111111111111111111111111",
            "primaryKey": {
                "keyId": "k1",
                "bearerToken": SCIM_TOKEN_1
            },
            "secondaryKey": {
                "keyId": "k0",
                "bearerToken": SCIM_TOKEN_2
            }
        },
        "breakGlass": {
            "hmacKey": "hex:3333333333333333333333333333333333333333333333333333333333333333",
            "recoverySecret": BG_SECRET,
            "requireActiveOwner": true
        },
        "bootstrapUsers": [{
            "providerId": "idp-a",
            "externalId": "u-owner",
            "userName": "owner@example.com",
            "displayName": "Owner One",
            "active": true
        }],
        "bootstrapGroups": [{
            "providerId": "idp-a",
            "externalId": "grp-owners",
            "displayName": "Owners",
            "memberExternalIds": ["u-owner"]
        }],
        "serviceGrants": [{
            "subject": "sync-worker",
            "issuer": ISSUER_B,
            "orgId": "org_acme",
            "environmentId": "prod",
            "allowedRoles": ["connector.sync"],
            "allowedActions": ["connector.ingest_batch"],
            "allowedAuthMethods": ["workload_oidc"],
            "maxTokenTtlSecs": 300
        }],
        "strictDirectoryUsers": true
    })
}

fn ptr_invalid_config_mutation(case_id: u8) -> Option<(&'static str, Value, &'static str)> {
    let entries: [(u8, &str, Value, &str); 13] = [
        (2, "/scim/hmacKey", json!(""), "empty scim hmacKey"),
        (
            3,
            "/scim/hmacKey",
            json!("short-31-byte-key-0123456789abc"),
            "weak 31-byte scim hmacKey",
        ),
        (
            4,
            "/scim/hmacKey",
            json!("hex:0000000000000000000000000000000000000000000000000000000000000000"),
            "all-zero scim hmacKey",
        ),
        (
            5,
            "/providers/0/jwks",
            json!({"mode": "oidcDiscovery", "discoveryUrl": "http://idp-a.example.com/.well-known/openid-configuration"}),
            "non-https discovery URL",
        ),
        (
            6,
            "/providers/0/jwks",
            json!({"mode": "oidcDiscovery", "discoveryUrl": "https://169.254.169.254/.well-known/openid-configuration"}),
            "SSRF metadata discovery URL",
        ),
        (
            7,
            "/providers/0/jwks",
            json!({"mode": "oidcDiscovery", "discoveryUrl": "https://127.0.0.1/.well-known/openid-configuration"}),
            "SSRF loopback discovery URL",
        ),
        (
            10,
            "/serviceGrants/0/allowedActions",
            json!([]),
            "empty service grant allowedActions",
        ),
        (
            11,
            "/bootstrapGroups",
            json!([]),
            "zero active owners when breakGlass requires one",
        ),
        (
            12,
            "/serviceGrants/0/orgId",
            json!("org_other"),
            "cross-org service grant",
        ),
        (13, "/providers", json!([]), "empty providers list"),
        (
            14,
            "/scim/primaryKey/bearerToken",
            json!("0".repeat(32)),
            "all-zero scim bearer token",
        ),
        (
            15,
            "/breakGlass/recoverySecret",
            json!("a".repeat(40)),
            "uniform break-glass recovery secret",
        ),
        (
            16,
            "/providers/0/roleAuthority",
            json!({"cellDirectoryMapped": {"extra": true}}),
            "roleAuthority unknown field object",
        ),
    ];
    entries
        .into_iter()
        .find(|(id, _, _, _)| *id == case_id)
        .map(|(_, ptr, val, label)| (ptr, val, label))
}

fn mutate_invalid_config(case_id: u8) -> (Value, &'static str) {
    let mut cfg = valid_sovereign_config_value();
    if let Some((ptr, val, label)) = ptr_invalid_config_mutation(case_id) {
        if let Some(slot) = cfg.pointer_mut(ptr) {
            *slot = val;
        }
        return (cfg, label);
    }
    match case_id {
        0 => {
            if let Some(obj) = cfg.as_object_mut() {
                obj.insert("unknownTopField".to_owned(), json!(true));
            }
            (cfg, "unknown top-level field")
        }
        1 => {
            if let Some(obj) = cfg.pointer_mut("/scim").and_then(Value::as_object_mut) {
                obj.insert("extraScimField".to_owned(), json!("bad"));
            }
            (cfg, "unknown scim field")
        }
        8 => {
            let duplicate = cfg.pointer("/providers/0").cloned();
            if let (Some(mut second), Some(arr)) = (
                duplicate,
                cfg.get_mut("providers").and_then(Value::as_array_mut),
            ) {
                if let Some(obj) = second.as_object_mut() {
                    obj.insert("providerId".to_owned(), json!("idp-dup"));
                }
                arr.push(second);
            }
            (cfg, "duplicate provider issuer")
        }
        _ => {
            let dup_jwks = json!({
                "keys": [
                    { "kty": "OKP", "crv": "Ed25519", "alg": "EdDSA", "use": "sig", "kid": "dup-kid", "x": URL_SAFE_NO_PAD.encode(ed_key(1).verifying_key().as_bytes()) },
                    { "kty": "OKP", "crv": "Ed25519", "alg": "EdDSA", "use": "sig", "kid": "dup-kid", "x": URL_SAFE_NO_PAD.encode(ed_key(2).verifying_key().as_bytes()) }
                ]
            })
            .to_string();
            if let Some(slot) = cfg.pointer_mut("/providers/0/jwks/jwksJson") {
                *slot = json!(dup_jwks);
            }
            (cfg, "duplicate jwks kid")
        }
    }
}

#[test]
fn sovereign_identity_config_loader_enforces_strict_validation_and_wires_runtime() -> TestResult {
    let cell_scope = scope();
    norn_testkit::finite::check_oracle(0_u8..17_u8, |case_id| -> TestResult {
        let (invalid_cfg, label) = mutate_invalid_config(case_id);
        let result = crate::identity::LoadedSovereignIdentity::from_json_str(
            &invalid_cfg.to_string(),
            &cell_scope,
            NOW_SECS,
            NOW_MS,
        );
        assert!(result.is_err(), "expected failure for {label}");
        Ok(())
    })?;

    for bad_secret in ["0".repeat(32), "a".repeat(32), "z".repeat(64)] {
        assert!(
            ScimBearerGate::new(
                "idp-a".to_owned(),
                PEPPER_A,
                "k1".to_owned(),
                &bad_secret,
                None
            )
            .is_err(),
            "expected weak SCIM bearer refusal for {bad_secret}"
        );
        assert!(
            BreakGlassRecoveryPolicy::from_secret(PEPPER_BG, &bad_secret).is_err(),
            "expected weak break-glass secret refusal for {bad_secret}"
        );
    }

    let valid_json = valid_sovereign_config_value().to_string();
    let parsed_cfg = crate::identity::parse_sovereign_identity_config_and_zeroize(valid_json)
        .map_err(|err| err.to_string())?;
    let loaded = crate::identity::LoadedSovereignIdentity::from_config(
        &parsed_cfg,
        &cell_scope,
        NOW_SECS,
        NOW_MS,
    )
    .map_err(|err| err.to_string())?;
    assert!(loaded.strict_directory_users());
    assert!(!loaded.has_oidc_discovery());
    let scim = loaded.scim().ok_or("expected configured scim endpoint")?;
    assert_eq!(scim.provider_id(), "idp-a");
    let gate_guard = scim.gate();
    let gate = gate_guard.read().map_err(|_err| "gate poisoned")?;
    assert_eq!(gate.active_key_ids(), vec!["k1", "k0"]);
    drop(gate);

    let runtime = open_ticket_runtime()?.with_sovereign_identity(&loaded);
    let create_resp = runtime.dispatch(
        &http_req(
            "POST",
            "/scim/v2/Users",
            Some(SCIM_TOKEN_2),
            &json!({
                "schemas": [SCIM_USER_SCHEMA],
                "externalId": "u-bob",
                "userName": "bob@example.com",
                "active": true
            })
            .to_string(),
        ),
        None,
    );
    assert_eq!(create_resp.status, 201, "{}", create_resp.body);
    let owner_deact = runtime.dispatch(
        &http_req(
            "PATCH",
            "/scim/v2/Users/idp-a__u-owner",
            Some(SCIM_TOKEN_1),
            &json!({
                "schemas": [SCIM_PATCH_SCHEMA],
                "Operations": [{ "op": "replace", "path": "active", "value": false }]
            })
            .to_string(),
        ),
        None,
    );
    assert_eq!(owner_deact.status, 409, "{}", owner_deact.body);
    Ok(())
}
