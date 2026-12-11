//! Compartmented need-to-know disclosure benchmark over `fixtures/packs/compartmented-ifc`.
#[cfg(not(target_arch = "wasm32"))]
#[allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    reason = "compartmented disclosure benchmark fixtures and assertions"
)]
mod tests {

    use std::collections::{BTreeMap, BTreeSet};
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::sync::Arc;

    use norn_api::action_admission::prepare_action_model;
    use norn_api::authz::{
        AccessRequest as HostAccessRequest, Authorizer, ReadCapability, ReadRequest,
    };
    use norn_api::host::DevHost;
    use norn_api::object_routes::{ObjectAccess, get_object, get_queried_object};
    use norn_api::privacy::{NornRevealRequest, reveal};
    use norn_api::refusal::Refusal;
    use norn_api::scope::{CellScope, ScopeQuery};
    use norn_cell::engine::NativeEngine;
    use norn_cell::{
        CellError, HostStore, InstalledDefinitionInput, MAIN_WORLD, Model, ObjectRecord,
        SqliteCell, StoreOptions,
    };
    use norn_checker::{EntityArtifactSetContext, ReceiptSources, check_artifact_set_with_receipt};
    use norn_ir::access::AccessIr;
    use norn_ir::canonical::canonical_json_of;
    use norn_ir::{
        ActionRoot, ArtifactEnvelope, ArtifactKind, ObjectTypeDef, ResourceLimitProfile,
        RuntimeValue as V,
    };
    use norn_kernel::authz::{
        AccessRequest as PdpRequest, ActorKind, AttrValue, AuthzSchema, Binding, CapabilityGrant,
        Pdp, PdpDecision, ResourceInput, ScopeKey, UnboundProfile, VerifiedPrincipal,
        compile_all_projected,
    };
    use norn_kernel::cell_host::JsonObject;
    use norn_kernel::pack_mbt_support::cedar_projection::{
        project_cedar_schema_with_catalog, project_host_access_schema,
    };
    use norn_kernel::{
        ActionAuthorizer, ActionAuthzRequest, ActionCall, ActionDenial, ActionOutcome,
        ActionReadAuthzRequest, ActionReadTypeAuthzRequest, ActionRefusal, Command,
        DecisionRefusal, DecisionTurn, FactEvent, LogicalTime, TransitionGuard, World,
        commit_action, transition_guards,
    };
    use serde_json::{Value as Json, json};
    use tempfile::TempDir;

    const ORG: &str = "org_bench";
    const OTHER_ORG: &str = "org_other";
    const ENV: &str = "dev";
    const DOSSIER: &str = "intel.Dossier";
    const DISPATCH: &str = "intel.Dispatch";
    const MARKING_TYPE: &str = "norn.Marking";
    const READ_ACTION: &str = "norn.read";
    const REVEAL_ACTION: &str = "norn.reveal";
    const RESTRICTED_CODE: &str = "RESTRICTED";
    const SECRET: [u8; 32] = [0x4B; 32];
    const ROLE_GRANTS: [(&str, bool, bool); 4] = [
        ("no_grant", false, false),
        ("principal_a", true, false),
        ("principal_b", false, true),
        ("principal_ab", true, true),
    ];

    type ActionCell = SqliteCell<FactEvent, JsonObject, JsonObject>;

    fn physical(org: &str) -> CellScope {
        CellScope {
            org_id: org.into(),
            environment_id: ENV.into(),
        }
    }
    fn scope_query(org: &str) -> ScopeQuery {
        ScopeQuery {
            org_id: Some(org.into()),
            environment_id: Some(ENV.into()),
        }
    }
    fn scope_key(org: &str) -> ScopeKey {
        ScopeKey {
            org: org.into(),
            environment: Some(ENV.into()),
            tenant: None,
            workspace: None,
            business_unit: None,
        }
    }
    fn scope_key_from_map(scope: &BTreeMap<String, String>) -> ScopeKey {
        ScopeKey {
            org: scope.get("orgId").cloned().unwrap_or_default(),
            environment: scope.get("environmentId").cloned(),
            tenant: None,
            workspace: None,
            business_unit: None,
        }
    }
    fn principal_roles(actor: &str) -> Option<Vec<String>> {
        match actor {
            "no_grant" => Some(vec!["viewer".into()]),
            "principal_a" => Some(vec!["clear_alpha".into()]),
            "principal_b" => Some(vec!["clear_beta".into()]),
            "principal_ab" | "approver_ab" => Some(vec!["clear_ab".into()]),
            _ => None,
        }
    }
    fn code_attrs(
        object_type: &str,
        values: Option<&BTreeMap<String, V>>,
        default_code: Option<&str>,
    ) -> BTreeMap<String, AttrValue> {
        let mut attrs = BTreeMap::new();
        if object_type == DOSSIER
            && let Some(code) = values
                .and_then(|vals| vals.get("code"))
                .and_then(V::as_str)
                .or(default_code)
        {
            attrs.insert("code".into(), AttrValue::String(code.to_owned()));
        }
        attrs
    }
    fn build_pdp_req(
        actor: &str,
        roles: Vec<String>,
        sk: ScopeKey,
        action: &str,
        res: ResourceInput,
        profile: UnboundProfile,
    ) -> PdpRequest {
        let principal =
            VerifiedPrincipal::new(actor, ActorKind::User, None, roles, BTreeMap::new());
        PdpRequest::new(
            &principal,
            Some(sk),
            action,
            action,
            res,
            BTreeMap::new(),
            Binding::Unbound(profile),
        )
    }

    struct PackFixture {
        envelopes: Vec<ArtifactEnvelope>,
        object_types: Vec<ObjectTypeDef>,
        actions: BTreeMap<String, ActionRoot>,
        guards: Vec<TransitionGuard>,
        laws: Vec<ArtifactEnvelope>,
        admission_receipt: String,
        receipt_sha256: String,
        pdp: Arc<Pdp>,
    }

    fn build_fixture_pdp(
        object_types: &[ObjectTypeDef],
        action_roots: &[ActionRoot],
        policies: &[AccessIr],
    ) -> Arc<Pdp> {
        let proj = project_cedar_schema_with_catalog(object_types, &[], &[], action_roots);
        let host_schema = project_host_access_schema(object_types);
        let schema =
            AuthzSchema::from_projected_cedarschema_fragments(&[&proj.schema, &host_schema])
                .expect("projected Cedar schema");
        let policy_set = compile_all_projected(&schema, policies, &proj).expect("compile AccessIr");
        let home = scope_key(ORG);
        let all_caps: Vec<String> = action_roots
            .iter()
            .map(|act| act.action_id.clone())
            .chain([READ_ACTION.to_owned(), REVEAL_ACTION.to_owned()])
            .collect();
        let grants: Vec<CapabilityGrant> = [
            "no_grant",
            "principal_a",
            "principal_b",
            "principal_ab",
            "approver_ab",
        ]
        .into_iter()
        .map(|subject| CapabilityGrant {
            subject_id: subject.to_owned(),
            actor_kind: ActorKind::User,
            agent_session_id: None,
            scope: Some(home.clone()),
            capabilities: all_caps.clone(),
            binding: None,
        })
        .collect();
        Arc::new(Pdp::new(policy_set, &grants).expect("build Cedar PDP"))
    }

    fn load_pack_fixture() -> PackFixture {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures/packs/compartmented-ifc/artifacts");
        let mut paths: Vec<PathBuf> = fs::read_dir(&dir)
            .expect("read pack artifact dir")
            .map(|entry| entry.expect("entry").path())
            .filter(|path| path.extension().is_some_and(|ext| ext == "json"))
            .collect();
        paths.sort();
        assert!(!paths.is_empty(), "compiled pack artifacts must exist");
        let (mut raw_values, mut envelopes, mut object_types) =
            (Vec::new(), Vec::new(), Vec::new());
        let (mut actions, mut laws, mut policies) = (BTreeMap::new(), Vec::new(), Vec::new());
        for path in paths {
            let text = fs::read_to_string(&path).expect("read artifact");
            let val: Json = serde_json::from_str(&text).expect("parse artifact JSON");
            raw_values.push(V::from_json(val.clone()).expect("runtime value"));
            let payload = val.get("payload").cloned().unwrap_or(Json::Null);
            let env: ArtifactEnvelope = serde_json::from_value(val).expect("decode envelope");
            match env.kind() {
                ArtifactKind::Entity => {
                    if let Some(ot) = payload.get("objectType") {
                        object_types.push(serde_json::from_value(ot.clone()).expect("objectType"));
                    }
                }
                ArtifactKind::Action => {
                    let act: ActionRoot = serde_json::from_value(payload).expect("ActionRoot");
                    actions.insert(act.action_id.clone(), act);
                }
                ArtifactKind::Law => laws.push(env.clone()),
                ArtifactKind::Policy => {
                    policies.push(serde_json::from_value::<AccessIr>(payload).expect("AccessIr"));
                }
                ArtifactKind::Relation
                | ArtifactKind::Rule
                | ArtifactKind::Connector
                | ArtifactKind::Widget
                | ArtifactKind::Customization
                | ArtifactKind::Setting
                | ArtifactKind::BusinessPack
                | ArtifactKind::Derived
                | ArtifactKind::SourceSchema
                | ArtifactKind::Mapping
                | ArtifactKind::DefinedConcept
                | ArtifactKind::Labels
                | ArtifactKind::Model => {}
            }
            envelopes.push(env);
        }
        let registry = BTreeSet::new();
        let ctx = EntityArtifactSetContext {
            registry: &registry,
            base: &[],
            tenant: None,
        };
        let sources = ReceiptSources::new(&raw_values, &[]).expect("receipt sources");
        let checked = check_artifact_set_with_receipt(
            &sources,
            &ctx,
            &ResourceLimitProfile::norn_limits_v1(),
        )
        .expect("Ring-0 admission");
        assert!(checked.receipt.admitted, "fixture pack must pass Ring-0");
        let admission_receipt =
            String::from_utf8(checked.receipt.canonical_json().expect("receipt json"))
                .expect("utf8");
        let receipt_sha256 = checked.receipt.content_sha256().expect("receipt sha256");
        let action_roots: Vec<ActionRoot> = actions.values().cloned().collect();
        let guards = transition_guards(actions.values());
        let pdp = build_fixture_pdp(&object_types, &action_roots, &policies);
        PackFixture {
            envelopes,
            object_types,
            actions,
            guards,
            laws,
            admission_receipt,
            receipt_sha256,
            pdp,
        }
    }

    struct CompartmentedAccess;
    impl ObjectAccess for CompartmentedAccess {
        fn access(
            &self,
            scope: &CellScope,
            actor: &str,
            _capability: ReadCapability,
            object_type: &str,
            row: Option<&ObjectRecord>,
        ) -> Result<PdpRequest, Refusal> {
            let Some(roles) = principal_roles(actor) else {
                return Err(Refusal::new(
                    http::StatusCode::FORBIDDEN,
                    "authz.denied",
                    "denied",
                    "unknown principal",
                ));
            };
            let key = ScopeKey {
                org: scope.org_id.clone(),
                environment: Some(scope.environment_id.clone()),
                tenant: None,
                workspace: None,
                business_unit: None,
            };
            let concrete = row.map_or(object_type, |rec| rec.object_type.as_str());
            let default_code = row.is_none().then_some("PUBLIC");
            let attributes = code_attrs(concrete, row.map(|rec| &rec.values), default_code);
            let res = ResourceInput {
                object_type: concrete.into(),
                id: row.map_or(object_type, |rec| rec.id.as_str()).into(),
                scope: key.clone(),
                attributes,
            };
            Ok(build_pdp_req(
                actor,
                roles,
                key,
                READ_ACTION,
                res,
                UnboundProfile::HostedRead,
            ))
        }
    }

    struct CompartmentedPolicy {
        pdp: Arc<Pdp>,
    }
    impl CompartmentedPolicy {
        fn decide_read(
            &self,
            actor: &str,
            sk: ScopeKey,
            object_type: &str,
            id: &str,
            attributes: BTreeMap<String, AttrValue>,
        ) -> bool {
            let Some(roles) = principal_roles(actor) else {
                return false;
            };
            let res = ResourceInput {
                object_type: object_type.to_owned(),
                id: id.to_owned(),
                scope: sk.clone(),
                attributes,
            };
            let req = build_pdp_req(
                actor,
                roles,
                sk,
                READ_ACTION,
                res,
                UnboundProfile::HostedRead,
            );
            self.pdp.decide(&req) == PdpDecision::Allow
        }
    }
    impl Authorizer for CompartmentedPolicy {
        fn authorize(&self, req: &HostAccessRequest<'_>) -> Result<(), Refusal> {
            let ok = req.scope.org_id == ORG
                && req.scope.environment_id == ENV
                && req.actor.is_some_and(|act| principal_roles(act).is_some());
            if ok {
                Ok(())
            } else {
                Err(Refusal::new(
                    http::StatusCode::FORBIDDEN,
                    "authz.denied",
                    "denied",
                    "host authorization denied",
                ))
            }
        }
        fn read(&self, req: &ReadRequest<'_>) -> Result<(), Refusal> {
            match self.pdp.decide(req.access) {
                PdpDecision::Allow => Ok(()),
                PdpDecision::Deny(_) => Err(Refusal::invalid("cedar read policy denied")),
            }
        }
        fn reveal(&self, actor: &str, marking_id: &str) -> bool {
            let Some(roles) = principal_roles(actor) else {
                return false;
            };
            let key = scope_key(ORG);
            let res = ResourceInput {
                object_type: MARKING_TYPE.to_owned(),
                id: marking_id.to_owned(),
                scope: key.clone(),
                attributes: BTreeMap::new(),
            };
            let req = build_pdp_req(
                actor,
                roles,
                key,
                REVEAL_ACTION,
                res,
                UnboundProfile::MarkingDecision,
            );
            self.pdp.decide_marking(&req, marking_id, REVEAL_ACTION) == PdpDecision::Allow
        }
    }
    impl ActionAuthorizer for CompartmentedPolicy {
        fn authorize(&self, req: &ActionAuthzRequest<'_>) -> Result<(), ActionDenial> {
            let Some(roles) = principal_roles(req.actor) else {
                return Err(ActionDenial::Forbidden {
                    reason: "unknown principal".into(),
                });
            };
            let sk = scope_key_from_map(req.scope);
            let attrs = code_attrs(req.target.object_type.0.as_str(), req.target_values, None);
            let res = ResourceInput {
                object_type: req.target.object_type.0.clone(),
                id: req.target.key.clone(),
                scope: sk.clone(),
                attributes: attrs,
            };
            let pdp_req = build_pdp_req(
                req.actor,
                roles,
                sk,
                &req.action.action_id,
                res,
                UnboundProfile::HostedRead,
            );
            match self.pdp.decide(&pdp_req) {
                PdpDecision::Allow => Ok(()),
                PdpDecision::Deny(_) => Err(ActionDenial::Forbidden {
                    reason: "cedar policy denied".into(),
                }),
            }
        }
        fn authorize_read(&self, req: &ActionReadAuthzRequest<'_>) -> Result<(), ActionDenial> {
            let sk = scope_key_from_map(req.scope);
            let ty = req.target.object_type.0.as_str();
            let attrs = code_attrs(ty, req.target_values, None);
            if self.decide_read(req.actor, sk, ty, &req.target.key, attrs) {
                Ok(())
            } else {
                Err(ActionDenial::Invisible)
            }
        }
        fn authorize_read_type(
            &self,
            req: &ActionReadTypeAuthzRequest<'_>,
        ) -> Result<(), ActionDenial> {
            let sk = scope_key_from_map(req.scope);
            let ty = req.object_type.0.as_str();
            let attrs = code_attrs(ty, None, Some("PUBLIC"));
            if self.decide_read(req.actor, sk, ty, ty, attrs) {
                Ok(())
            } else {
                Err(ActionDenial::Invisible)
            }
        }
        fn supports_action_reference_lineage(&self, _: &norn_ir::ActionRoot) -> bool {
            true
        }
        fn reveals_marking(&self, actor: &str, marking_id: &str) -> bool {
            Authorizer::reveal(self, actor, marking_id)
        }
    }

    fn open_cell_and_model(fixture: &PackFixture) -> (TempDir, PathBuf, Model) {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("compartmented.sqlite");
        let base_model = Model::from_definitions(&fixture.object_types, &[])
            .expect("pack model")
            .with_governing_laws(&fixture.laws)
            .expect("governing laws");
        let model = prepare_action_model(&base_model).expect("prepare action model");
        let canonical_set =
            String::from_utf8(canonical_json_of(&fixture.envelopes).expect("canonical set"))
                .expect("utf8");
        let mut store =
            HostStore::open(&path, model.clone(), StoreOptions::default()).expect("store");
        let input = InstalledDefinitionInput {
            canonical_set,
            registry: vec![],
            receipt_sha256: fixture.receipt_sha256.clone(),
            admission_receipt: Some(fixture.admission_receipt.clone()),
            readmission: None,
            diff: json!({}),
            installed_at: 1,
            layout: None,
        };
        store
            .install_definitions(model.clone(), input, Some(0), &physical(ORG).key())
            .expect("install definitions");
        (dir, path, model)
    }
    fn open_pack_actions(path: &Path, model: &Model) -> ActionCell {
        let store = HostStore::open(path, model.clone(), StoreOptions::default()).expect("store");
        SqliteCell::new(store, &physical(ORG).key(), |cmd: &Command<JsonObject>| {
            cmd.payload.clone()
        })
        .expect("cell")
    }
    fn open_pack_host(
        path: &Path,
        model: &Model,
        policy: CompartmentedPolicy,
    ) -> DevHost<NativeEngine> {
        let store = HostStore::open(path, model.clone(), StoreOptions::default()).expect("reopen");
        DevHost::from_store(store, physical(ORG), |cmd: &Command<JsonObject>| {
            cmd.payload.clone()
        })
        .expect("dev host")
        .with_authorizer(policy)
        .with_pseudonym_secret(Some(&SECRET))
    }

    struct ActionEnv<'a> {
        model: &'a Model,
        fixture: &'a PackFixture,
        policy: &'a CompartmentedPolicy,
    }

    fn run_action_in_org(
        cell: &mut ActionCell,
        env: &ActionEnv<'_>,
        action_id: &str,
        org: &str,
        actor: &str,
        idem: &str,
        input: Json,
    ) -> Result<ActionOutcome, Box<ActionRefusal<CellError>>> {
        let action = &env.fixture.actions[action_id];
        let catalog = env
            .model
            .type_catalog()
            .with_governing_laws(env.model.law_artifacts())
            .with_transition_guards(&env.fixture.guards);
        let Ok(parsed) = serde_json::from_value(input) else {
            return Err(Box::new(ActionRefusal::InvalidInput {
                field: "input".into(),
            }));
        };
        let scope = BTreeMap::from([
            ("orgId".to_owned(), org.to_owned()),
            ("environmentId".to_owned(), ENV.to_owned()),
        ]);
        let req = ActionCall {
            action,
            action_artifact_id: &format!("{action_id}.action"),
            action_version: "0.1.0",
            scope,
            actor: actor.to_owned(),
            approved_intent: None,
            input: parsed,
            idempotency_key: idem.to_owned(),
            object_type: None,
            turn: DecisionTurn {
                id: idem.to_owned(),
                now: LogicalTime::from_millis(1_793_702_400_000),
                world: World::Main,
                consumes: None,
            },
            trace: None,
        };
        commit_action(cell, &catalog, &req, env.policy).map_err(Box::new)
    }
    fn run_action(
        cell: &mut ActionCell,
        env: &ActionEnv<'_>,
        action_id: &str,
        actor: &str,
        idem: &str,
        input: Json,
    ) -> Result<ActionOutcome, Box<ActionRefusal<CellError>>> {
        run_action_in_org(cell, env, action_id, ORG, actor, idem, input)
    }
    fn dossier_input(id: &str, code: &str, alpha: &str, beta: &str, joint: &str) -> Json {
        json!({"id": id, "code": code, "alpha_brief": alpha, "beta_brief": beta, "joint_brief": joint})
    }
    fn register_dossier(cell: &mut ActionCell, env: &ActionEnv<'_>, id: &str, code: &str) {
        let input = dossier_input(
            id,
            code,
            "alpha-secret-payload",
            "beta-secret-payload",
            "joint-ab-secret-payload",
        );
        run_action(
            cell,
            env,
            "intel.dossier.register",
            "principal_ab",
            &format!("reg-{id}"),
            input,
        )
        .expect("register dossier");
    }
    fn seed_active_dossier(cell: &mut ActionCell, env: &ActionEnv<'_>, id: &str, code: &str) {
        register_dossier(cell, env, id, code);
        let idem = format!("act-{id}");
        run_action(
            cell,
            env,
            "intel.dossier.activate",
            "approver_ab",
            &idem,
            json!({"id": id}),
        )
        .expect("activate dossier");
    }
    fn dispatch_input(id: &str, dossier_id: &str, summary: &str) -> Json {
        json!({
            "id": id, "dossier_id": dossier_id, "summary": summary,
            "alpha_note": null, "beta_note": null, "joint_note": null
        })
    }
    fn read_reveal_ledger_events(path: &Path, model: &Model) -> Vec<(String, String, String)> {
        let store =
            HostStore::open(path, model.clone(), StoreOptions::default()).expect("open store");
        store
            .read()
            .ledger_page(0, 500)
            .expect("read ledger page")
            .into_iter()
            .filter(|entry| entry.event.get("type").and_then(V::as_str) == Some("marking.revealed"))
            .map(|entry| {
                let field = |k| {
                    entry
                        .event
                        .get(k)
                        .and_then(V::as_str)
                        .unwrap_or_default()
                        .to_owned()
                };
                (field("actor"), field("key"), field("property"))
            })
            .collect()
    }

    fn assert_reveal(
        host: &DevHost<NativeEngine>,
        actor: &str,
        object: (&str, &str),
        request: &NornRevealRequest,
        expected: Option<&str>,
    ) {
        let head = host.verified_head().expect("head before").seq;
        let res = reveal(
            host,
            &scope_query(ORG),
            Some(actor),
            object,
            request,
            &CompartmentedAccess,
        );
        let next = host.verified_head().expect("head after").seq;
        if let Some(value) = expected {
            assert_eq!(res.expect("cleared reveal").value, V::from(value));
            assert_eq!(
                next,
                head.saturating_add(1),
                "one entry for an allowed reveal"
            );
        } else {
            assert_eq!(
                res.expect_err("denied reveal").status,
                http::StatusCode::FORBIDDEN
            );
            assert_eq!(next, head, "no entry for a denied reveal");
        }
    }

    fn assert_matrix_point_reads_and_reveals(host: &DevHost<NativeEngine>) {
        let sq = scope_query(ORG);
        for (actor, alpha, beta) in ROLE_GRANTS {
            let doc =
                get_queried_object(host, &sq, Some(actor), DOSSIER, "D1", &CompartmentedAccess)
                    .expect("projected read");
            let serialized = serde_json::to_value(&doc).expect("serialize");
            let text = serialized.to_string();
            for (property, secret, allowed) in [
                ("alpha_brief", "alpha-secret-payload", alpha),
                ("beta_brief", "beta-secret-payload", beta),
                ("joint_brief", "joint-ab-secret-payload", alpha && beta),
            ] {
                assert!(!text.contains(secret), "{actor} saw {property}");
                assert_eq!(serialized["masked"][property]["revealable"], allowed);
                let req = NornRevealRequest {
                    property: property.into(),
                    purpose: Some("need-to-know benchmark".into()),
                    idempotency_key: format!("rev-{actor}-{property}"),
                };
                assert_reveal(
                    host,
                    actor,
                    (DOSSIER, "D1"),
                    &req,
                    allowed.then_some(secret),
                );
            }
        }
    }

    fn assert_host_scope_and_indistinguishability(host: &DevHost<NativeEngine>) {
        let other = scope_query(OTHER_ORG);
        for (actor, _, _) in ROLE_GRANTS {
            let err = get_queried_object(
                host,
                &other,
                Some(actor),
                DOSSIER,
                "D1",
                &CompartmentedAccess,
            )
            .expect_err("wrong org scope");
            assert_eq!(err.status, http::StatusCode::FORBIDDEN);
        }
        let denied = |id| {
            get_object(
                host,
                &scope_query(ORG),
                Some("no_grant"),
                DOSSIER,
                id,
                &CompartmentedAccess,
            )
            .expect_err("absent or invisible")
        };
        let (absent, invisible) = (denied("D-ABSENT"), denied("D-HIDDEN"));
        assert_eq!(absent.status, invisible.status);
        assert_eq!(
            (absent.code, absent.message),
            (invisible.code, invisible.message)
        );
    }

    #[test]
    fn compartmented_four_principal_matrix_enforces_need_to_know_and_noninterference() {
        let fixture = load_pack_fixture();
        let (_dir, path, model) = open_cell_and_model(&fixture);
        let policy = CompartmentedPolicy {
            pdp: Arc::clone(&fixture.pdp),
        };
        {
            let mut cell = open_pack_actions(&path, &model);
            let env = ActionEnv {
                model: &model,
                fixture: &fixture,
                policy: &policy,
            };
            for actor in ["no_grant", "principal_a", "principal_b"] {
                let input = dossier_input(
                    "D-DENIED",
                    "X-0",
                    "alpha-secret",
                    "beta-secret",
                    "joint-secret",
                );
                let idem = format!("deny-{actor}");
                let err = run_action(
                    &mut cell,
                    &env,
                    "intel.dossier.register",
                    actor,
                    &idem,
                    input,
                )
                .expect_err("Cedar PDP must deny unauthorized principal");
                assert!(
                    matches!(*err, ActionRefusal::PermissionDenied { .. }),
                    "{err:?}"
                );
            }
            seed_active_dossier(&mut cell, &env, "D1", "C-1");
            seed_active_dossier(&mut cell, &env, "D-HIDDEN", RESTRICTED_CODE);
        }
        {
            let host = open_pack_host(&path, &model, policy);
            assert_matrix_point_reads_and_reveals(&host);
            assert_host_scope_and_indistinguishability(&host);
        }
        assert_eq!(
            read_reveal_ledger_events(&path, &model),
            vec![
                ("principal_a".into(), "D1".into(), "alpha_brief".into()),
                ("principal_b".into(), "D1".into(), "beta_brief".into()),
                ("principal_ab".into(), "D1".into(), "alpha_brief".into()),
                ("principal_ab".into(), "D1".into(), "beta_brief".into()),
                ("principal_ab".into(), "D1".into(), "joint_brief".into()),
            ]
        );
    }

    fn assert_dispatch_reveal_conjunction(
        host: &DevHost<NativeEngine>,
        path: &Path,
        model: &Model,
    ) {
        let ok_doc = get_queried_object(
            host,
            &scope_query(ORG),
            Some("no_grant"),
            DISPATCH,
            "DISP-OK-no_grant",
            &CompartmentedAccess,
        )
        .expect("read DISP-OK-no_grant");
        assert_eq!(
            ok_doc.values.as_ref().and_then(|v| v.get("summary")),
            Some(&V::from("public status confirmed"))
        );
        for (actor, alpha, beta) in ROLE_GRANTS {
            let req = NornRevealRequest {
                property: "summary".into(),
                purpose: Some("conjunction check".into()),
                idempotency_key: format!("joint-{actor}"),
            };
            assert_reveal(
                host,
                actor,
                (DISPATCH, "DISP-JOINT"),
                &req,
                (alpha && beta).then_some("derived from both alpha and beta"),
            );
        }
        assert_eq!(
            read_reveal_ledger_events(path, model),
            vec![("principal_ab".into(), "DISP-JOINT".into(), "summary".into())]
        );
    }

    fn assert_action_ref_refusals(cell: &mut ActionCell, env: &ActionEnv<'_>) {
        let before = cell.owner().read().dump().expect("dump before");
        let absent_err = run_action(
            cell,
            env,
            "intel.dispatch.create_unmarked",
            "no_grant",
            "disp-absent",
            dispatch_input("DISP-ABSENT", "D-ABSENT", "absent"),
        )
        .expect_err("absent slice target must refuse");
        let invisible_err = run_action(
            cell,
            env,
            "intel.dispatch.create_unmarked",
            "no_grant",
            "disp-hidden",
            dispatch_input("DISP-HIDDEN", "D-HIDDEN", "hidden"),
        )
        .expect_err("Cedar-unreadable slice target must refuse");
        assert_eq!(format!("{absent_err:?}"), format!("{invisible_err:?}"));
        let scope_err = run_action_in_org(
            cell,
            env,
            "intel.dispatch.create_unmarked",
            OTHER_ORG,
            "principal_ab",
            "disp-wrong-org",
            dispatch_input("DISP-WRONG-ORG", "D1", "wrong scope"),
        )
        .expect_err("scope mismatch on action call must refuse");
        assert!(
            matches!(*scope_err, ActionRefusal::TargetNotFound),
            "got {scope_err:?}"
        );
        for denied in ["no_grant", "principal_b"] {
            let err = run_action(
                cell,
                env,
                "intel.dispatch.create_alpha_influenced",
                denied,
                &format!("disp-alpha-deny-{denied}"),
                dispatch_input("DISP-LEAK", "D1", "unauthorized alpha action"),
            )
            .expect_err("Cedar must deny non-alpha actor");
            assert!(
                matches!(*err, ActionRefusal::PermissionDenied { .. }),
                "{err:?}"
            );
        }
        let err = run_action(
            cell,
            env,
            "intel.dispatch.create_alpha_influenced",
            "principal_a",
            "disp-leak-1",
            dispatch_input("DISP-LEAK", "D1", "leaked via alpha predicate"),
        )
        .expect_err("marked predicate influence on createLinks must refuse");
        assert!(
            matches!(
                *err,
                ActionRefusal::Decision(DecisionRefusal::ClassifiedLinkMutation)
            ),
            "got {err:?}"
        );
        assert_eq!(cell.owner().read().dump().expect("dump after"), before);
    }

    #[test]
    fn compartmented_action_references_enforce_positive_witness_marked_influence_and_atomic_refusal()
     {
        let fixture = load_pack_fixture();
        let (_dir, path, model) = open_cell_and_model(&fixture);
        let policy = CompartmentedPolicy {
            pdp: Arc::clone(&fixture.pdp),
        };
        {
            let mut cell = open_pack_actions(&path, &model);
            let env = ActionEnv {
                model: &model,
                fixture: &fixture,
                policy: &policy,
            };
            register_dossier(&mut cell, &env, "D1", "C-1");
            register_dossier(&mut cell, &env, "D-HIDDEN", RESTRICTED_CODE);
            for (actor, _, _) in ROLE_GRANTS {
                let disp_id = format!("DISP-OK-{actor}");
                run_action(
                    &mut cell,
                    &env,
                    "intel.dispatch.create_unmarked",
                    actor,
                    &format!("disp-ok-{actor}"),
                    dispatch_input(&disp_id, "D1", "public status confirmed"),
                )
                .expect("unmarked ACTION-REF-IFC-1 createLinks must commit cleanly");
                let links = cell
                    .owner()
                    .read()
                    .links(MAIN_WORLD, DISPATCH, "dossier", &disp_id)
                    .expect("read committed dossier link");
                assert_eq!(links.len(), 1, "expected 1 persisted dossier link");
                assert_eq!(links[0].target, "D1");
            }
            assert_action_ref_refusals(&mut cell, &env);
            run_action(
                &mut cell,
                &env,
                "intel.dispatch.create_joint_influenced",
                "principal_ab",
                "disp-joint-1",
                dispatch_input("DISP-JOINT", "D1", "derived from both alpha and beta"),
            )
            .expect("joint-tainted non-link create commits");
        }
        let host = open_pack_host(&path, &model, policy);
        assert_dispatch_reveal_conjunction(&host, &path, &model);
    }
}
