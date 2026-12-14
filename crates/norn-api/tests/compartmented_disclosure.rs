//! Compartmented need-to-know disclosure benchmark over `fixtures/packs/compartmented-ifc`.
#[cfg(not(target_arch = "wasm32"))]
#[allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    reason = "compartmented disclosure benchmark fixtures and assertions"
)]
mod tests {

    use hegel::generators as gs;
    use std::collections::BTreeMap;
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::sync::Arc;

    use norn_api::action_admission::prepare_action_model;
    use norn_api::authz::{
        AccessRequest as HostAccessRequest, Authorizer, ReadCapability, ReadRequest, read_denied,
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
    use norn_ir::access::AccessIr;
    use norn_ir::{ActionRoot, ObjectTypeDef, RuntimeValue as V};
    use norn_kernel::authz::{
        AccessRequest as PdpRequest, ActorKind, AttrValue, AuthzSchema, Binding, CapabilityGrant,
        Pdp, PdpDecision, ResourceInput, ScopeKey, UnboundProfile, UnboundProfile::HostedRead,
        UnboundProfile::MarkingDecision, VerifiedPrincipal, compile_all_projected,
    };
    use norn_kernel::cell_host::JsonObject;
    use norn_kernel::pack_mbt_support::cedar_projection::{
        project_cedar_schema_with_catalog, project_host_access_schema,
    };
    use norn_kernel::{
        ActionAuthorizer, ActionAuthzRequest, ActionCall, ActionDenial, ActionOutcome,
        ActionReadAuthzRequest, ActionReadTypeAuthzRequest, ActionRefusal,
        ActionRefusal::PermissionDenied, Command, DecisionRefusal::ClassifiedLinkMutation,
        DecisionTurn, FactEvent, LogicalTime, TransitionGuard, World, commit_action,
        transition_guards,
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
    const UNMARKED: &str = "intel.dispatch.create_unmarked";
    const SECRET: [u8; 32] = [0x4B; 32];
    const ROLE_GRANTS: [(&str, bool, bool); 4] = [
        ("no_grant", false, false),
        ("principal_a", true, false),
        ("principal_b", false, true),
        ("principal_ab", true, true),
    ];

    type ActionCell = SqliteCell<FactEvent, JsonObject, JsonObject>;

    fn physical(org: &str) -> CellScope {
        crate::cell_fixture::physical_scope(org, ENV)
    }
    fn scope_query(org: &str) -> ScopeQuery {
        crate::cell_fixture::query_scope(Some(org), Some(ENV))
    }
    fn scope_key(org: &str) -> ScopeKey {
        physical(org).authz_key()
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
    fn dec<T: serde::de::DeserializeOwned>(v: Json) -> T {
        serde_json::from_value(v).expect("decode")
    }
    fn pdp_req(
        actor: &str,
        roles: Vec<String>,
        action: &str,
        res: (&str, &str, ScopeKey, BTreeMap<String, AttrValue>),
        profile: UnboundProfile,
    ) -> PdpRequest {
        let (ty, id, scope, attributes) = res;
        let p = VerifiedPrincipal::new(actor, ActorKind::User, None, roles, BTreeMap::new());
        let ri = ResourceInput {
            object_type: ty.to_owned(),
            id: id.to_owned(),
            scope: scope.clone(),
            attributes,
        };
        PdpRequest::new(
            &p,
            Some(scope),
            action,
            action,
            ri,
            BTreeMap::new(),
            Binding::Unbound(profile),
        )
    }

    struct PackFixture {
        actions: BTreeMap<String, ActionRoot>,
        guards: Vec<TransitionGuard>,
        model: Model,
        input: InstalledDefinitionInput,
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
        let caps: Vec<String> = action_roots
            .iter()
            .map(|act| act.action_id.clone())
            .chain([READ_ACTION.to_owned(), REVEAL_ACTION.to_owned()])
            .collect();
        let grants: Vec<_> = [
            "no_grant",
            "principal_a",
            "principal_b",
            "principal_ab",
            "approver_ab",
        ]
        .map(|s| CapabilityGrant {
            subject_id: s.to_owned(),
            actor_kind: ActorKind::User,
            agent_session_id: None,
            scope: Some(home.clone()),
            capabilities: caps.clone(),
            binding: None,
        })
        .into();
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
        let docs: Vec<Json> = paths
            .into_iter()
            .map(|p| serde_json::from_str(&fs::read_to_string(&p).expect("read")).expect("json"))
            .collect();
        let object_types: Vec<ObjectTypeDef> = docs
            .iter()
            .filter_map(|d| d["payload"].get("objectType").cloned())
            .map(dec)
            .collect();
        let actions: BTreeMap<String, ActionRoot> = docs
            .iter()
            .filter(|d| d["kind"] == "action")
            .map(|d| {
                let a: ActionRoot = dec(d["payload"].clone());
                (a.action_id.clone(), a)
            })
            .collect();
        let policies: Vec<AccessIr> = docs
            .iter()
            .filter(|d| d["kind"] == "policy")
            .map(|d| dec(d["payload"].clone()))
            .collect();
        let (model, input) = crate::action_cell::admitted_install(&docs, prepare_action_model, 1);
        let action_roots: Vec<ActionRoot> = actions.values().cloned().collect();
        let guards = transition_guards(actions.values());
        let pdp = build_fixture_pdp(&object_types, &action_roots, &policies);
        PackFixture {
            actions,
            guards,
            model,
            input,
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
            let roles = principal_roles(actor).ok_or_else(read_denied)?;
            let concrete = row.map_or(object_type, |rec| rec.object_type.as_str());
            let attrs = code_attrs(
                concrete,
                row.map(|rec| &rec.values),
                row.is_none().then_some("PUBLIC"),
            );
            let id = row.map_or(object_type, |rec| rec.id.as_str());
            let res = (concrete, id, scope.authz_key(), attrs);
            Ok(pdp_req(actor, roles, READ_ACTION, res, HostedRead))
        }
    }

    struct CompartmentedPolicy {
        pdp: Arc<Pdp>,
    }
    impl CompartmentedPolicy {
        fn decide_read(
            &self,
            actor: &str,
            res: (&str, &str, ScopeKey, BTreeMap<String, AttrValue>),
        ) -> bool {
            principal_roles(actor).is_some_and(|roles| {
                self.pdp
                    .decide(&pdp_req(actor, roles, READ_ACTION, res, HostedRead))
                    == PdpDecision::Allow
            })
        }
    }
    impl Authorizer for CompartmentedPolicy {
        fn authorize(&self, req: &HostAccessRequest<'_>) -> Result<(), Refusal> {
            let ok = req.scope.org_id == ORG
                && req.scope.environment_id == ENV
                && req.actor.is_some_and(|act| principal_roles(act).is_some());
            ok.then_some(()).ok_or_else(read_denied)
        }
        fn read(&self, req: &ReadRequest<'_>) -> Result<(), Refusal> {
            match self.pdp.decide(req.access) {
                PdpDecision::Allow => Ok(()),
                PdpDecision::Deny(_) => Err(Refusal::invalid("cedar read policy denied")),
            }
        }
        fn reveal(&self, actor: &str, marking_id: &str) -> bool {
            principal_roles(actor).is_some_and(|roles| {
                let res = (MARKING_TYPE, marking_id, scope_key(ORG), BTreeMap::new());
                let req = pdp_req(actor, roles, REVEAL_ACTION, res, MarkingDecision);
                self.pdp.decide_marking(&req, marking_id, REVEAL_ACTION) == PdpDecision::Allow
            })
        }
    }
    impl ActionAuthorizer for CompartmentedPolicy {
        fn authorize(&self, req: &ActionAuthzRequest<'_>) -> Result<(), ActionDenial> {
            let Some(roles) = principal_roles(req.actor) else {
                return Err(ActionDenial::Forbidden {
                    reason: "unknown principal".into(),
                });
            };
            let ty = req.target.object_type.0.as_str();
            let res = (
                ty,
                req.target.key.as_str(),
                scope_key_from_map(req.scope),
                code_attrs(ty, req.target_values, None),
            );
            let r = pdp_req(req.actor, roles, &req.action.action_id, res, HostedRead);
            match self.pdp.decide(&r) {
                PdpDecision::Allow => Ok(()),
                PdpDecision::Deny(_) => Err(ActionDenial::Forbidden {
                    reason: "cedar policy denied".into(),
                }),
            }
        }
        fn authorize_read(&self, req: &ActionReadAuthzRequest<'_>) -> Result<(), ActionDenial> {
            let ty = req.target.object_type.0.as_str();
            let res = (
                ty,
                req.target.key.as_str(),
                scope_key_from_map(req.scope),
                code_attrs(ty, req.target_values, None),
            );
            self.decide_read(req.actor, res)
                .then_some(())
                .ok_or(ActionDenial::Invisible)
        }
        fn authorize_read_type(
            &self,
            req: &ActionReadTypeAuthzRequest<'_>,
        ) -> Result<(), ActionDenial> {
            let ty = req.object_type.0.as_str();
            let res = (
                ty,
                ty,
                scope_key_from_map(req.scope),
                code_attrs(ty, None, Some("PUBLIC")),
            );
            self.decide_read(req.actor, res)
                .then_some(())
                .ok_or(ActionDenial::Invisible)
        }
        fn supports_action_reference_lineage(&self, _: &norn_ir::ActionRoot) -> bool {
            true
        }
        fn reveals_marking(&self, actor: &str, marking_id: &str) -> bool {
            Authorizer::reveal(self, actor, marking_id)
        }
    }

    fn open_store(path: &Path, model: &Model) -> HostStore<NativeEngine> {
        HostStore::open(path, model.clone(), StoreOptions::default()).expect("store")
    }
    fn open_cell_and_model(fixture: &PackFixture) -> (TempDir, PathBuf, Model) {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("compartmented.sqlite");
        let db = NativeEngine::open(&path, StoreOptions::default()).expect("db");
        HostStore::provision_definitions(
            db,
            fixture.model.clone(),
            &fixture.input,
            &physical(ORG).key(),
        )
        .expect("provision");
        (dir, path, fixture.model.clone())
    }
    fn open_pack_actions(path: &Path, model: &Model) -> ActionCell {
        let echo = |cmd: &Command<JsonObject>| cmd.payload.clone();
        SqliteCell::new(open_store(path, model), &physical(ORG).key(), echo).expect("cell")
    }
    fn open_pack_host(
        path: &Path,
        model: &Model,
        policy: CompartmentedPolicy,
    ) -> DevHost<NativeEngine> {
        crate::cell_fixture::dev_host(open_store(path, model), physical(ORG), policy)
            .expect("host")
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
        org: &str,
        (action_id, actor, idem): (&str, &str, &str),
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
        call: (&str, &str, &str),
        input: Json,
    ) -> Result<ActionOutcome, Box<ActionRefusal<CellError>>> {
        run_action_in_org(cell, env, ORG, call, input)
    }
    fn dossier_input(id: &str, code: &str, alpha: &str, beta: &str, joint: &str) -> Json {
        json!({"id": id, "code": code, "alpha_brief": alpha, "beta_brief": beta, "joint_brief": joint})
    }
    fn register_dossier(cell: &mut ActionCell, env: &ActionEnv<'_>, id: &str, code: &str) {
        let (alpha, beta) = ("alpha-secret-payload", "beta-secret-payload");
        let input = dossier_input(id, code, alpha, beta, "joint-ab-secret-payload");
        let idem = format!("reg-{id}");
        let call = ("intel.dossier.register", "principal_ab", idem.as_str());
        run_action(cell, env, call, input).expect("register dossier");
    }
    fn seed_active_dossier(cell: &mut ActionCell, env: &ActionEnv<'_>, id: &str, code: &str) {
        register_dossier(cell, env, id, code);
        let idem = format!("act-{id}");
        let call = ("intel.dossier.activate", "approver_ab", idem.as_str());
        run_action(cell, env, call, json!({"id": id})).expect("activate dossier");
    }
    fn dispatch_input(id: &str, dossier_id: &str, summary: &str) -> Json {
        json!({
            "id": id, "dossier_id": dossier_id, "summary": summary,
            "alpha_note": null, "beta_note": null, "joint_note": null
        })
    }
    fn read_reveal_ledger_events(path: &Path, model: &Model) -> Vec<(String, String, String)> {
        open_store(path, model)
            .read()
            .ledger_page(0, 500)
            .expect("read ledger page")
            .into_iter()
            .filter(|entry| entry.event.get("type").and_then(V::as_str) == Some("marking.revealed"))
            .map(|entry| {
                let field =
                    |k| String::from(entry.event.get(k).and_then(V::as_str).unwrap_or_default());
                (field("actor"), field("key"), field("property"))
            })
            .collect()
    }

    fn assert_reveal(
        host: &DevHost<NativeEngine>,
        actor: &str,
        object: (&str, &str),
        (property, purpose, key): (&str, &str, String),
        expected: Option<&str>,
    ) {
        let req = NornRevealRequest {
            property: property.into(),
            purpose: Some(purpose.into()),
            idempotency_key: key,
        };
        let head = host.verified_head().expect("head before").seq;
        let res = reveal(
            host,
            &scope_query(ORG),
            Some(actor),
            object,
            &req,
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
        let (sq, access) = (scope_query(ORG), &CompartmentedAccess);
        for (actor, alpha, beta) in ROLE_GRANTS {
            let doc =
                get_queried_object(host, &sq, Some(actor), DOSSIER, "D1", access).expect("read");
            let serialized = serde_json::to_value(&doc).expect("serialize");
            let text = serialized.to_string();
            for (prop, secret, allowed) in [
                ("alpha_brief", "alpha-secret-payload", alpha),
                ("beta_brief", "beta-secret-payload", beta),
                ("joint_brief", "joint-ab-secret-payload", alpha && beta),
            ] {
                assert!(!text.contains(secret), "{actor} saw {prop}");
                assert_eq!(serialized["masked"][prop]["revealable"], allowed);
                let req = (
                    prop,
                    "need-to-know benchmark",
                    format!("rev-{actor}-{prop}"),
                );
                assert_reveal(host, actor, (DOSSIER, "D1"), req, allowed.then_some(secret));
            }
        }
    }

    fn assert_host_scope_and_indistinguishability(host: &DevHost<NativeEngine>) {
        let (other, home, access) = (
            scope_query(OTHER_ORG),
            scope_query(ORG),
            &CompartmentedAccess,
        );
        for (actor, _, _) in ROLE_GRANTS {
            let err = get_queried_object(host, &other, Some(actor), DOSSIER, "D1", access)
                .expect_err("wrong org");
            assert_eq!(err.status, http::StatusCode::FORBIDDEN);
        }
        let denied =
            |id| get_object(host, &home, Some("no_grant"), DOSSIER, id, access).expect_err("deny");
        let (absent, invisible) = (denied("D-ABSENT"), denied("D-HIDDEN"));
        assert_eq!(
            (absent.status, absent.code, absent.message),
            (invisible.status, invisible.code, invisible.message)
        );
    }

    #[hegel::test(crate::hegel_cases(6))]
    fn compartmented_four_principal_matrix_enforces_need_to_know_and_noninterference(
        tc: hegel::TestCase,
    ) {
        let generated = tc.draw(gs::from_regex("deny-[a-z]{4,8}"));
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
            let (alpha, beta, joint) = ("alpha-secret", "beta-secret", "joint-secret");
            for actor in ["no_grant", "principal_a", "principal_b"] {
                let input = dossier_input("D-DENIED", "X-0", alpha, beta, joint);
                let idem = format!("{generated}-{actor}");
                let call = ("intel.dossier.register", actor, idem.as_str());
                let err = run_action(&mut cell, &env, call, input)
                    .expect_err("Cedar PDP must deny unauthorized principal");
                assert!(matches!(*err, PermissionDenied { .. }), "{err:?}");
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
        public_id: &str,
        host: &DevHost<NativeEngine>,
        path: &Path,
        model: &Model,
    ) {
        let (sq, access) = (scope_query(ORG), &CompartmentedAccess);
        let ok_doc = get_queried_object(host, &sq, Some("no_grant"), DISPATCH, public_id, access)
            .expect("read the no-grant dispatch");
        assert_eq!(
            ok_doc.values.as_ref().and_then(|v| v.get("summary")),
            Some(&V::from("public status confirmed"))
        );
        for (actor, alpha, beta) in ROLE_GRANTS {
            let req = ("summary", "conjunction check", format!("joint-{actor}"));
            let expected = (alpha && beta).then_some("derived from both alpha and beta");
            assert_reveal(host, actor, (DISPATCH, "DISP-JOINT"), req, expected);
        }
        assert_eq!(
            read_reveal_ledger_events(path, model),
            vec![("principal_ab".into(), "DISP-JOINT".into(), "summary".into())]
        );
    }

    fn assert_action_ref_refusals(cell: &mut ActionCell, env: &ActionEnv<'_>) {
        let before = cell.owner().read().dump().expect("dump before");
        let (unmarked, alpha) = (UNMARKED, "intel.dispatch.create_alpha_influenced");
        let absent = run_action(
            cell,
            env,
            (unmarked, "no_grant", "disp-absent"),
            dispatch_input("DISP-ABSENT", "D-ABSENT", "absent"),
        )
        .expect_err("absent");
        let hidden = run_action(
            cell,
            env,
            (unmarked, "no_grant", "disp-hidden"),
            dispatch_input("DISP-HIDDEN", "D-HIDDEN", "hidden"),
        )
        .expect_err("hidden");
        assert_eq!(format!("{absent:?}"), format!("{hidden:?}"));
        let scope_err = run_action_in_org(
            cell,
            env,
            OTHER_ORG,
            (unmarked, "principal_ab", "disp-wrong-org"),
            dispatch_input("DISP-WRONG-ORG", "D1", "wrong scope"),
        )
        .expect_err("scope");
        assert!(
            matches!(*scope_err, ActionRefusal::TargetNotFound),
            "got {scope_err:?}"
        );
        for denied in ["no_grant", "principal_b"] {
            let err = run_action(
                cell,
                env,
                (alpha, denied, &format!("disp-alpha-deny-{denied}")),
                dispatch_input("DISP-LEAK", "D1", "unauthorized alpha action"),
            )
            .expect_err("deny");
            assert!(matches!(*err, PermissionDenied { .. }), "{err:?}");
        }
        let err = run_action(
            cell,
            env,
            (alpha, "principal_a", "disp-leak-1"),
            dispatch_input("DISP-LEAK", "D1", "leaked via alpha predicate"),
        )
        .expect_err("classified");
        assert!(
            matches!(*err, ActionRefusal::Decision(ClassifiedLinkMutation)),
            "got {err:?}"
        );
        assert_eq!(cell.owner().read().dump().expect("dump after"), before);
    }

    #[hegel::test(crate::hegel_cases(6))]
    fn compartmented_action_references_enforce_positive_witness_marked_influence_and_atomic_refusal(
        tc: hegel::TestCase,
    ) {
        let generated = tc.draw(gs::from_regex("DISP-[A-Z]{4,8}"));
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
                let (disp_id, idem) = (format!("{generated}-{actor}"), format!("disp-ok-{actor}"));
                let input = dispatch_input(&disp_id, "D1", "public status confirmed");
                run_action(&mut cell, &env, (UNMARKED, actor, idem.as_str()), input)
                    .expect("unmarked ACTION-REF-IFC-1 createLinks must commit cleanly");
                let read = cell.owner().read();
                let links = read.links(MAIN_WORLD, DISPATCH, "dossier", &disp_id);
                let links = links.expect("read committed dossier link");
                assert_eq!(links.len(), 1, "expected 1 persisted dossier link");
                assert_eq!(links[0].target, "D1");
            }
            assert_action_ref_refusals(&mut cell, &env);
            let input = dispatch_input("DISP-JOINT", "D1", "derived from both alpha and beta");
            let joint = "intel.dispatch.create_joint_influenced";
            run_action(
                &mut cell,
                &env,
                (joint, "principal_ab", "disp-joint-1"),
                input,
            )
            .expect("joint-tainted non-link create commits");
        }
        let host = open_pack_host(&path, &model, policy);
        assert_dispatch_reveal_conjunction(&format!("{generated}-no_grant"), &host, &path, &model);
    }
}
