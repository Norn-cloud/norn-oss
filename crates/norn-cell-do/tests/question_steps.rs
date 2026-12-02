//! QUESTION-STEP-1 end-to-end integration tests through the DO fetch dispatch:
//! generic read-only `norn.question@1` perform steps in flows with
//! `RequiredSources` (``) freshness enforcement, `PRIVACY-1`/`PRIVACY-3`/
//! `PRIVACY-4` disclosure/markings refusal, `STEP-PIN-1` pin verification and
//! run-start drift detection, and no authority escalation from prior deciders.

#[path = "../../norn-cell/tests/support/governed.rs"]
mod governed;

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Arc;

use governed::GovernedCommit as _;
use norn_api::analytics_routes::{
    EngineAnswer, EngineCall, ExportQuery, Transport, export_objects, profile_objects,
};
use norn_api::authz::{AccessRequest, Authorizer, Operation, ReadCapability, ReadRequest};
use norn_api::definition_routes::DefinitionKinds;
use norn_api::flow_question::question_step_codes;
use norn_api::host::DevHost;
use norn_api::object_routes::ObjectAccess;
use norn_api::pull::PullProfile;
use norn_api::question_routes::{QuestionRuntime, QuestionSnapshot, get_answer};
use norn_api::refusal::Refusal;
use norn_api::scope::{CellScope, ScopeQuery};
use norn_api::sources::{Sources, Step, Trigger};
use norn_api::timers::{DueWork, next_due};
use norn_cell::analytics::{
    AnalyticalEngineId, EngineCapabilities, FrontierResponse, ProfileRequest, ProfileResponse,
    ReadSnapshot, SnapshotProvenance, Source,
};
use norn_cell::compute::{ALL_MEMBERS, Engine, Freshness, QueryContext, QueryResult, QueryRow};
use norn_cell::engine::NativeEngine;
use norn_cell::flow_run::RunStarter;
use norn_cell::{
    CellError, CellStore, CommitBatch, FactWriteRow, InstalledDefinitionInput, LedgerHead,
    LinkChange, MAIN_WORLD, ObjectRecord, StoreOptions,
};
use norn_cell_do::connect::Connect;
use norn_cell_do::policy::{CallerSlot, DEMO_GRANTS, ReadPolicy, collection_access};
use norn_cell_do::principal::{FIXTURE_ROLES, FixturePrincipals};
use norn_cell_do::questions::DerivedQuestions;
use norn_cell_do::run_due_with_runtime;
use norn_cell_do::server::{self, Response};
use norn_cell_do::tenant::{Served, Tenant};
use norn_checker::EntityArtifactSetContext;
use norn_checker::entity_scopes::ScopedView;
use norn_checker::metric::compute::{QuestionPlan, admit as admit_question_plan};
use norn_checker::receipt::ReceiptSources;
use norn_ir::{
    ArtifactEnvelope, ArtifactKind, Decimal, MetricDefinition, ObjectTypeName, QuestionIR,
    ResourceLimitProfile, RuntimeValue, UtcTimestamp,
};
use norn_kernel::authz::{
    self, ActorKind, AuthzSchema, CapabilityGrant, Pdp, PdpDecision, ResourceInput, ScopeKey,
};
use norn_kernel::{
    ActionAuthzRequest, ActionDenial, ActionReadAuthzRequest, ActionReadTypeAuthzRequest, FactKey,
};
use norn_ui_checker::check_artifact_set_with_receipt;
use serde_json::{Value, json};

const SCOPE: &str = "orgId=org_demo&environmentId=dev";
const ADMIN: Option<&str> = Some("Bearer fixture:admin@demo");
const MEMBER: Option<&str> = Some("Bearer fixture:member@demo");
/// Starts runs and reads its own run object, but is denied read access on
/// `canon.OrderLine` (the question's grain).
const BLIND: Option<&str> = Some("Bearer fixture:blind@demo");
/// Holds Population (not Values) on `canon.OrderLine`, and Population+Values on
/// Run objects.
const PARTIAL: Option<&str> = Some("Bearer fixture:partial@demo");
/// Holds collection-level Population+Values on `canon.OrderLine` and full Run
/// permissions, but is denied row-level (`ALL_MEMBERS`/row) access on
/// `canon.OrderLine`.
const ROW_BLIND: Option<&str> = Some("Bearer fixture:row_blind@demo");
/// Holds collection-level and synthetic `ALL_MEMBERS` `read` clearance on
/// `canon.OrderLine` plus full Run permissions, but `read_unconditional`
/// returns `false` on `canon.OrderLine` (row-conditional policy).
const ROW_CONDITIONAL: Option<&str> = Some("Bearer fixture:row_cond@demo");
/// Holds `canon.OrderLine` and Run grants, but is denied read access on
/// `canon.Delivery` (used to verify per-run isolation from later unrelated runs).
const ORDER_ONLY: Option<&str> = Some("Bearer fixture:order_only@demo");
/// Holds `admin` role (eligible to decide `ask_review` on `ops.decide_then_question`)
/// and direct Run grants, but is denied read access on `canon.OrderLine`.
const BLIND_ADMIN: Option<&str> = Some("Bearer fixture:blind_admin@demo");
/// Holds `Population + Values` on `demo.BaseOrder` and Run types, but is denied
/// read access on concrete subtypes `demo.SecretOrder` and `demo.TimedOrder`.
const BASE_ONLY: Option<&str> = Some("Bearer fixture:base_only@demo");

const TEST_FIXTURES: &[(&str, &[&str])] = &[
    ("admin@demo", &["admin"]),
    ("member@demo", &["member"]),
    ("blind@demo", &["member"]),
    ("partial@demo", &["member"]),
    ("row_blind@demo", &["member"]),
    ("row_cond@demo", &["member"]),
    ("order_only@demo", &["member"]),
    ("blind_admin@demo", &["admin"]),
    ("base_only@demo", &["member"]),
];

const T0: u64 = 1_794_484_800_000;
const T0_SECS: u64 = T0 / 1_000;
const SANDBOX_HOSTS: &str = "erpnext-rest";
const QUESTION_ID: &str = "freshness.order_line_qty";
const RUN_A_QUESTION_ID: &str = "freshness.run_a_weight";
const GUARD_FLOW_ID: &str = "ops.question_guard";
const TRANSITIVE_FLOW_ID: &str = "ops.transitive_guard";
const DECIDE_FLOW_ID: &str = "ops.decide_then_question";
const TIMER_FLOW_ID: &str = "ops.timer_question_guard";
const MELT: &str = "constitution.Melt";
const MELT_ACTION: &str = "constitution.melt.convert";

const QUESTION_GUARD_IR: &str =
    include_str!("../../../tools/norn-ts/fixtures/flows/question-guard.ir.json");
const DECIDE_THEN_QUESTION_IR: &str =
    include_str!("../../../tools/norn-ts/fixtures/flows/decide-then-question.ir.json");
const TIMER_QUESTION_GUARD_IR: &str =
    include_str!("../../../tools/norn-ts/fixtures/flows/timer-question-guard.ir.json");

const ERPNEXT_CONFIG: &str = r#"[
  {"id": "erpnext.rest", "system": "erpnext", "label": "ERPNext REST",
   "connector": "erpnext.rest.connector", "mapping": "erpnext.rest.mapping",
   "instance": "sandbox", "baseUrl": "http://erpnext.example:8000",
   "orgId": "org_demo", "environmentId": "dev", "secretRefs": ["erpnext_rest_token"],
   "headers": {"X-Frappe-Site-Name": "frontend"}}
]"#;

const ERPNEXT_ALT_CONFIG: &str = r#"[
  {"id": "erpnext.rest", "system": "erpnext", "label": "ERPNext REST",
   "connector": "erpnext.alt.connector", "mapping": "erpnext.rest.mapping",
   "instance": "sandbox", "baseUrl": "http://erpnext.example:8000",
   "orgId": "org_demo", "environmentId": "dev", "secretRefs": ["erpnext_rest_token"],
   "headers": {"X-Frappe-Site-Name": "frontend"}}
]"#;

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

#[allow(
    clippy::expect_used,
    reason = "integration test fixture and assertions"
)]
fn load_artifact(path: &str) -> ArtifactEnvelope {
    serde_json::from_str(&std::fs::read_to_string(root().join(path)).expect(path)).expect(path)
}

fn scope_key() -> ScopeKey {
    ScopeKey {
        org: "org_demo".into(),
        environment: Some("dev".into()),
        tenant: None,
        workspace: None,
        business_unit: None,
    }
}

#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "integration test fixture and assertions"
)]
fn catalog_artifacts(with_erpnext: bool, with_markings: bool) -> Vec<ArtifactEnvelope> {
    let mut set: Vec<ArtifactEnvelope> = serde_json::from_str::<Vec<ArtifactEnvelope>>(
        &std::fs::read_to_string(
            root().join("fixtures/demo/explorer/three-systems.definitions.json"),
        )
        .expect("retained catalog"),
    )
    .expect("artifacts")
    .into_iter()
    .filter(|a| a.kind() != ArtifactKind::Mapping)
    .collect();
    if with_erpnext {
        for kind in ["source", "mapping", "connector"] {
            set.push(load_artifact(&format!(
                "fixtures/packs/erpnext-rest/artifacts/erpnext.rest.{kind}.json"
            )));
        }
        for name in [
            "source.Synced.interface",
            "source.Connection.entity",
            "source.SyncRun.entity",
            "source.Upload.entity",
            "norn.connect.source",
            "norn.connect.mapping",
        ] {
            set.push(load_artifact(&format!(
                "registry/packs/sources/artifacts/{name}.json"
            )));
        }
    }
    if with_markings {
        set.push(load_artifact(
            "registry/privacy/artifacts/privacy.markings.entity.json",
        ));
    }
    let constitution: Value = serde_json::from_str(include_str!(
        "../../norn-cell/tests/fixtures/constitution.json"
    ))
    .expect("constitution fixture");
    for doc in constitution["withLoss"].as_array().unwrap() {
        let envelope: ArtifactEnvelope = serde_json::from_value(doc.clone()).expect("melt");
        set.push(envelope);
    }
    set
}

/// `ReadPolicy` extended with Cedar action grants for `constitution.melt.convert`
/// and a per-subject read denial on `canon.OrderLine` for `blind@demo`.
struct QuestionTestPolicy {
    reads: ReadPolicy,
    action_pdp: Pdp,
    caller: Arc<CallerSlot>,
}

#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "integration test fixture and assertions"
)]
impl QuestionTestPolicy {
    fn compile(store: &CellStore<NativeEngine>, scope: &CellScope) -> Self {
        let reads =
            ReadPolicy::compile(store.model().object_types(), scope, &DEMO_GRANTS).expect("reads");
        let caller = reads.caller();
        let types: Vec<_> = store
            .model()
            .object_types()
            .filter(|object_type| object_type.name.as_str() == MELT)
            .cloned()
            .collect();
        let interfaces: Vec<_> = store.model().interfaces().cloned().collect();
        let constitution: Value = serde_json::from_str(include_str!(
            "../../norn-cell/tests/fixtures/constitution.json"
        ))
        .expect("constitution");
        let action: norn_ir::ActionRoot =
            serde_json::from_value(constitution["withLoss"][2]["payload"].clone()).unwrap();
        let projection = norn_projections::project_cedar_schema(
            &types,
            &interfaces,
            std::slice::from_ref(&action),
        );
        let host = norn_projections::project_host_access_schema(&types);
        let schema =
            AuthzSchema::from_projected_cedarschema_fragments(&[&projection.schema, &host])
                .expect("schema");
        let access: norn_ir::access::AccessIr = serde_json::from_value(json!({
            "accessVersion": "0.1",
            "policyId": "test.question.steps",
            "rules": [
                {"ruleId": "convert", "actions": [MELT_ACTION], "resourceType": MELT,
                 "scope": {"dimensions": ["org", "environment"]}, "allOf": []},
                {"ruleId": "read_melt", "actions": ["norn.read"], "resourceType": MELT,
                 "scope": {"dimensions": ["org", "environment"]}, "allOf": []}
            ]
        }))
        .unwrap();
        let grants: Vec<CapabilityGrant> = ["admin@demo", "member@demo"]
            .into_iter()
            .map(|subject| CapabilityGrant {
                subject_id: subject.into(),
                actor_kind: ActorKind::User,
                agent_session_id: None,
                scope: Some(scope_key()),
                capabilities: vec![MELT_ACTION.into(), "norn.read".into()],
                binding: None,
            })
            .collect();
        let action_pdp = Pdp::new(authz::compile(&schema, &access).unwrap(), &grants).unwrap();
        Self {
            reads,
            action_pdp,
            caller,
        }
    }

    fn decide_action(
        &self,
        action: &str,
        target: &FactKey,
        denial: ActionDenial,
    ) -> Result<(), ActionDenial> {
        let Some(caller) = self.caller.current().filter(|c| !c.roles.is_empty()) else {
            return Err(denial);
        };
        let req = authz::AccessRequest::new(
            &authz::VerifiedPrincipal::new(
                caller.subject_id,
                ActorKind::User,
                None,
                caller.roles,
                BTreeMap::new(),
            ),
            Some(scope_key()),
            action,
            action,
            ResourceInput {
                object_type: target.object_type.as_str().into(),
                id: target.key.clone(),
                scope: scope_key(),
                attributes: BTreeMap::new(),
            },
            BTreeMap::new(),
            authz::Binding::Unbound(authz::UnboundProfile::HostedAction),
        );
        match self.action_pdp.decide(&req) {
            PdpDecision::Allow => Ok(()),
            PdpDecision::Deny(_) => Err(denial),
        }
    }
}

impl Authorizer for QuestionTestPolicy {
    fn authorize(&self, request: &AccessRequest<'_>) -> Result<(), Refusal> {
        if matches!(request.operation, Operation::CallAction(_)) && request.actor.is_some() {
            return Ok(());
        }
        self.reads.authorize(request)
    }

    fn read(&self, request: &ReadRequest<'_>) -> Result<(), Refusal> {
        if let Some(current) = self.caller.current() {
            let ty = request.access.resource().object_type.as_str();
            if ty == "ops.run_summary" || ty == "ops.base_run_summary" {
                return Ok(());
            }
            if ty == "canon.OrderLine"
                && (current.subject_id == "blind@demo"
                    || current.subject_id == "blind_admin@demo"
                    || (current.subject_id == "partial@demo"
                        && request.capability == ReadCapability::Values)
                    || (current.subject_id == "row_blind@demo"
                        && request.access.resource().id != "canon.OrderLine"))
            {
                return Err(norn_api::authz::read_denied());
            }
            if ty == "demo.Event"
                && (current.subject_id == "blind@demo"
                    || (current.subject_id == "partial@demo"
                        && request.capability == ReadCapability::Values)
                    || (current.subject_id == "row_blind@demo"
                        && request.access.resource().id != "demo.Event"))
            {
                return Err(norn_api::authz::read_denied());
            }
            if ty == "canon.Delivery" && current.subject_id == "order_only@demo" {
                return Err(norn_api::authz::read_denied());
            }
            if ty == "demo.SecretOrder" && current.subject_id == "base_only@demo" {
                return Err(norn_api::authz::read_denied());
            }
            if ty == "demo.TimedOrder"
                && (current.subject_id == "base_only@demo"
                    || (current.subject_id == "partial@demo"
                        && request.capability == ReadCapability::Values)
                    || (current.subject_id == "row_blind@demo"
                        && request.access.resource().id != "demo.TimedOrder"))
            {
                return Err(norn_api::authz::read_denied());
            }
        }
        self.reads.read(request)
    }

    fn read_unconditional(&self, request: &ReadRequest<'_>) -> bool {
        let subject = request.access.principal().subject_id.as_str();
        let ty = request.access.resource().object_type.as_str();
        if subject == "row_cond@demo" && ty == "canon.OrderLine" {
            return false;
        }
        if subject == "row_blind@demo"
            && matches!(ty, "canon.OrderLine" | "demo.Event" | "demo.TimedOrder")
        {
            return false;
        }
        self.read(request).is_ok()
    }

    fn model_changed(&self, object_types: &[norn_ir::ObjectTypeDef]) {
        self.reads.model_changed(object_types);
    }

    fn admits_model(&self, object_types: &[norn_ir::ObjectTypeDef]) -> Result<(), Refusal> {
        self.reads.admits_model(object_types)
    }

    fn verified_principal(&self, actor: &str) -> Option<RunStarter> {
        self.reads.verified_principal(actor)
    }

    fn action(&self, request: &ActionAuthzRequest<'_>) -> Result<(), ActionDenial> {
        self.decide_action(
            &request.action.action_id,
            request.target,
            ActionDenial::Forbidden {
                reason: norn_api::refusal::codes::AUTHZ_DENIED.into(),
            },
        )
    }

    fn action_read(&self, request: &ActionReadAuthzRequest<'_>) -> Result<(), ActionDenial> {
        self.decide_action("norn.read", request.target, ActionDenial::Invisible)
    }

    fn action_read_type(
        &self,
        request: &ActionReadTypeAuthzRequest<'_>,
    ) -> Result<(), ActionDenial> {
        self.decide_action(
            "norn.read",
            &FactKey::new(request.object_type.as_str(), "collection"),
            ActionDenial::Invisible,
        )
    }
}

#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "integration test fixture and assertions"
)]
fn commit_marked_order_line(
    store: &mut CellStore<NativeEngine>,
    scope: &CellScope,
    logical_time: u64,
) {
    let party = |key: &str, name: &str| FactWriteRow::Put {
        object_type: "canon.Party".into(),
        key: key.into(),
        values: BTreeMap::from([
            ("display_name".into(), RuntimeValue::from(name)),
            ("kind".into(), RuntimeValue::from("organization")),
        ]),
    };
    let link = |role: &str, target: &str| LinkChange::Add {
        object_type: "canon.OrderLine".into(),
        link: role.into(),
        source: "order-marked-1".into(),
        target: target.into(),
        values: BTreeMap::new(),
        target_type: Some("canon.Party".into()),
    };
    store
        .commit(&CommitBatch {
            world: MAIN_WORLD.into(),
            scope: scope.key(),
            logical_time,
            writes: vec![
                party("party-provider", "Provider"),
                party("party-receiver", "Receiver"),
                FactWriteRow::Put {
                    object_type: "canon.OrderLine".into(),
                    key: "order-marked-1".into(),
                    values: BTreeMap::from([
                        ("status".into(), RuntimeValue::from("promised")),
                        ("due_at".into(), RuntimeValue::from("2026-08-06T12:00:00Z")),
                        (
                            "quantity".into(),
                            RuntimeValue::Number("42".parse::<Decimal>().unwrap()),
                        ),
                        ("unit".into(), RuntimeValue::from("g")),
                        ("currency".into(), RuntimeValue::Null),
                    ]),
                },
            ],
            links: vec![
                link("provider", "party-provider"),
                link("receiver", "party-receiver"),
            ],
            events: vec![
                RuntimeValue::from_json(json!({
                    "type": "observation.recorded",
                    "mapped": [{
                        "objectType": "canon.OrderLine",
                        "key": "order-marked-1",
                        "propertyProvenance": {
                            "quantity": { "markings": ["pii.contact"] }
                        }
                    }]
                }))
                .unwrap(),
            ],
            ..CommitBatch::default()
        })
        .expect("commit marked order line");
}

#[allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    reason = "integration test fixture and assertions"
)]
fn make_guard_flow_measurable(artifacts: &mut [Value]) {
    let props = artifacts[0]["payload"]["objectType"]["properties"]
        .as_array_mut()
        .unwrap();
    props.push(json!({
        "id": "occurred_at",
        "type": { "kind": "timestamp", "timezone": "utc" }
    }));
    props.push(json!({
        "id": "weight",
        "type": {
            "kind": "decimal",
            "scale": 2,
            "additivity": { "kind": "additive" }
        }
    }));
    let rule = &mut artifacts[1]["payload"];
    rule["inputSchema"]["properties"]["slice"]["properties"]["run"]["properties"]["occurred_at"] =
        json!({ "type": "string" });
    rule["inputSchema"]["properties"]["slice"]["properties"]["run"]["properties"]["weight"] =
        json!({ "type": "number" });
    rule["outputSchema"]["properties"]["facts"]["items"]["properties"]["values"]["properties"]["occurred_at"] =
        json!({ "type": "string" });
    rule["outputSchema"]["properties"]["facts"]["items"]["properties"]["values"]["properties"]["weight"] =
        json!({ "type": "number" });
    let rules = rule["graph"]["nodes"][1]["content"]["rules"]
        .as_array_mut()
        .unwrap();
    let start_row = rules
        .iter_mut()
        .find(|entry| entry["_id"] == "started/start/1")
        .unwrap();
    start_row["o_facts"] = json!(
        "[{op: 'create', objectType: 'ops.QuestionGuardRun', key: event.runId, values: {run_id: event.runId, status: 'started', occurred_at: '2026-08-06T12:00:00Z', weight: 1}}, {op: 'transition', objectType: 'ops.QuestionGuardRun', key: event.runId, lifecycle: 'status', transition: 'to_awaiting_perform_check_question'}]"
    );
}

#[allow(
    clippy::expect_used,
    reason = "reopen SQLite store under its active installed model"
)]
fn open_store_with_active_model(db_path: &std::path::Path) -> CellStore<NativeEngine> {
    let engine = NativeEngine::open(db_path, StoreOptions::default()).expect("open engine");
    let active = CellStore::read_active_definitions(&engine)
        .expect("read active definitions")
        .expect("installed definitions");
    let artifacts = norn_api::kernel_set::retained_artifacts(&active.canonical_set)
        .expect("retained artifacts");
    let model = norn_api::kernel_set::serving_model_installed(&artifacts, &active.model_hash)
        .expect("serving model");
    CellStore::from_engine(engine, model).expect("reopen store")
}

struct QuestionCell {
    host: DevHost<NativeEngine>,
    principals: FixturePrincipals,
    caller: Arc<CallerSlot>,
    derived: DerivedQuestions,
    kinds: DefinitionKinds,
    scope: CellScope,
}

type PreCommitHook<'a> = &'a dyn Fn(&mut CellStore<NativeEngine>, &CellScope);

#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "integration test fixture and assertions"
)]
impl QuestionCell {
    fn open(with_erpnext: bool, with_markings: bool) -> Self {
        Self::open_with(with_erpnext, with_markings, None, &[], None)
    }

    fn open_with(
        with_erpnext: bool,
        with_markings: bool,
        db_path: Option<&std::path::Path>,
        extra_artifacts: &[ArtifactEnvelope],
        pre_commit: Option<PreCommitHook<'_>>,
    ) -> Self {
        let mut artifacts = catalog_artifacts(with_erpnext, with_markings);
        artifacts.extend(extra_artifacts.iter().cloned());
        let (base, candidate): (Vec<_>, Vec<_>) = artifacts
            .iter()
            .cloned()
            .partition(|a| a.artifact_id.starts_with("core.") || a.artifact_id.starts_with("std."));
        let to_rv = |items: &[ArtifactEnvelope]| -> Vec<RuntimeValue> {
            items
                .iter()
                .map(|a| {
                    RuntimeValue::from_json(serde_json::to_value(a).expect("wire")).expect("rv")
                })
                .collect()
        };
        let sources = ReceiptSources::new(&to_rv(&candidate), &to_rv(&base)).expect("sources");
        let checked = check_artifact_set_with_receipt(
            &sources,
            &EntityArtifactSetContext {
                registry: &BTreeSet::new(),
                base: &base,
                tenant: None,
            },
            &ResourceLimitProfile::norn_limits_v1(),
        )
        .expect("checked");
        assert!(checked.receipt.admitted, "{:#?}", checked.diagnostics);
        let model = norn_api::kernel_set::serving_model(&artifacts).expect("serving model");
        let scope = CellScope {
            org_id: "org_demo".into(),
            environment_id: "dev".into(),
        };
        let input = InstalledDefinitionInput {
            canonical_set: String::from_utf8(
                RuntimeValue::from_json(serde_json::to_value(&artifacts).expect("set"))
                    .expect("rv")
                    .canonical_json()
                    .expect("canonical"),
            )
            .expect("utf8"),
            registry: vec![],
            receipt_sha256: checked.receipt.content_sha256().expect("digest"),
            admission_receipt: Some(
                String::from_utf8(checked.receipt.canonical_json().expect("receipt"))
                    .expect("utf8"),
            ),
            readmission: None,
            diff: json!({}),
            installed_at: 1,
            layout: None,
        };
        let mut store = match db_path {
            Some(path) => {
                CellStore::open(path, model.clone(), StoreOptions::default()).expect("store")
            }
            None => CellStore::open_in_memory(model.clone()).expect("store"),
        };
        store
            .install_definitions(model, input, Some(0), &scope.key())
            .expect("install");
        if with_markings {
            commit_marked_order_line(&mut store, &scope, T0);
        }
        if let Some(hook) = pre_commit {
            hook(&mut store, &scope);
        }
        let policy = QuestionTestPolicy::compile(&store, &scope);
        let caller = Arc::clone(&policy.caller);
        let principals = FixturePrincipals::new(TEST_FIXTURES, Arc::clone(&caller));
        let host = DevHost::from_store(store, scope.clone(), |cmd| cmd.payload.clone())
            .expect("host")
            .with_authorizer(policy);
        let derived = DerivedQuestions::new([7; 32], scope.clone());
        let kinds = DefinitionKinds::default()
            .with_roles(["viewer", "member", "admin", "owner"])
            .with_restater(norn_api::definition_routes::checker_restatement)
            .with_builtins(norn_cell::builtin_registered);
        Self {
            host,
            principals,
            caller,
            derived,
            kinds,
            scope,
        }
    }

    fn reopen_at(db_path: &std::path::Path) -> Self {
        let scope = CellScope {
            org_id: "org_demo".into(),
            environment_id: "dev".into(),
        };
        let store = open_store_with_active_model(db_path);
        let policy = QuestionTestPolicy::compile(&store, &scope);
        let caller = Arc::clone(&policy.caller);
        let principals = FixturePrincipals::new(TEST_FIXTURES, Arc::clone(&caller));
        let host = DevHost::from_store(store, scope.clone(), |cmd| cmd.payload.clone())
            .expect("host")
            .with_authorizer(policy);
        let derived = DerivedQuestions::new([7; 32], scope.clone());
        let kinds = DefinitionKinds::default()
            .with_roles(["viewer", "member", "admin", "owner"])
            .with_restater(norn_api::definition_routes::checker_restatement)
            .with_builtins(norn_cell::builtin_registered);
        Self {
            host,
            principals,
            caller,
            derived,
            kinds,
            scope,
        }
    }

    fn call_at(
        &self,
        method: &str,
        path: &str,
        query: &str,
        auth: Option<&str>,
        body: &str,
        now_secs: u64,
    ) -> (u16, Value) {
        let runtime = self
            .derived
            .questions_at(&self.host, now_secs.saturating_mul(1_000))
            .expect("runtime");
        let req = server::Request {
            method,
            path,
            query,
            authorization: auth,
            now: now_secs,
            body,
        };
        let Response { status, body } = server::handle_all(
            &self.host,
            &self.principals,
            Some(&runtime),
            &self.kinds,
            &req,
        );
        (status, serde_json::from_str(&body).unwrap())
    }

    fn call(&self, method: &str, path: &str, auth: Option<&str>, body: &str) -> (u16, Value) {
        self.call_at(method, path, SCOPE, auth, body, T0_SECS.saturating_add(5))
    }

    fn order_line_metric(&self) -> String {
        let (status, doc) = self.call("GET", "/v1/questions:metrics", ADMIN, "");
        assert_eq!(status, 200, "{doc}");
        doc["metrics"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["objectType"] == "canon.OrderLine" && m["expression"] == "quantity")
            .expect("canon.OrderLine.quantity metric")["name"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    fn install_order_line_question(&self, max_age_ms: u64, expected_version: Option<u64>) -> Value {
        self.install_order_line_question_with_filter(max_age_ms, expected_version, None)
    }

    fn install_order_line_question_with_filter(
        &self,
        max_age_ms: u64,
        expected_version: Option<u64>,
        filter: Option<Value>,
    ) -> Value {
        let metric = self.order_line_metric();
        let mut payload = json!({
            "irVersion": "0.1",
            "name": QUESTION_ID,
            "objectSet": "canon.OrderLine",
            "calendar": "iso_utc",
            "aggregate": [{"metric": metric}],
            "groupBy": [
                {"path": {"property": "due_at"}, "grain": "day"},
                {"path": {"property": "unit"}},
                {"path": {"property": "currency"}}
            ],
            "window": {"start": "2026-01-01T00:00:00Z", "end": "2027-01-01T00:00:00Z"},
            "freshness": {"kind": "live", "maxAgeMs": max_age_ms}
        });
        if let Some(filters) = filter {
            payload["filter"] = filters;
        }
        let mut body = json!({
            "kind": "question",
            "id": QUESTION_ID,
            "payload": payload,
        });
        if let Some(version) = expected_version {
            body["expectedVersion"] = json!(version);
        }
        let (status, installed) =
            self.call("POST", "/v1/definitions:install", ADMIN, &body.to_string());
        assert_eq!(status, 200, "{installed}");
        installed
    }

    fn install_flow(&self, flow_id: &str, title: &str, artifacts: &[Value]) {
        let mut body = json!({
            "kind": "flow",
            "id": flow_id,
            "payload": {
                "flow": { "id": flow_id, "version": "1.0.0", "title": title },
                "artifacts": artifacts,
            }
        });
        let (status, admitted) =
            self.call("POST", "/v1/definitions:admit", ADMIN, &body.to_string());
        assert_eq!(status, 200, "{admitted}");
        assert_eq!(admitted["admitted"], json!(true), "{admitted}");
        body["signoff"] = json!({ "restatementSha256": admitted["restatementSha256"] });
        let (status, installed) =
            self.call("POST", "/v1/definitions:install", ADMIN, &body.to_string());
        assert_eq!(status, 200, "{installed}");
    }

    fn install_guard_flow(&self, pin_expr: Option<&str>) {
        let mut artifacts: Vec<Value> = serde_json::from_str(QUESTION_GUARD_IR).unwrap();
        if let Some(pin) = pin_expr {
            let rule = &mut artifacts[1]["payload"];
            let rules = rule["graph"]["nodes"][1]["content"]["rules"]
                .as_array_mut()
                .unwrap();
            let start_row = rules
                .iter_mut()
                .find(|entry| entry["_id"] == "started/start/1")
                .unwrap();
            start_row["o_commands"] = json!(format!(
                "[{{kind: 'perform', runId: event.runId, step: 'check_question', function: 'norn.question', functionVersion: '1', idempotencyKey: event.runId + ':check_question', attempt: 1, input: {{check_question: {{question: '{QUESTION_ID}', pin: {pin}}}}}}}]"
            ));
            rule["outputSchema"]["properties"]["commands"]["items"]["properties"]["input"]["properties"]
                ["check_question"]["properties"]["pin"] = json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["artifactId", "version"],
                "properties": {
                    "artifactId": { "type": "string" },
                    "version": { "type": "string" },
                    "digest": { "type": "string" },
                    "definitionsVersion": { "type": "integer" }
                }
            });
        }
        self.install_flow(GUARD_FLOW_ID, "Guard a melt with a question", &artifacts);
    }

    fn install_decide_then_question_flow(&self) {
        let artifacts: Vec<Value> = serde_json::from_str(DECIDE_THEN_QUESTION_IR).unwrap();
        self.install_flow(DECIDE_FLOW_ID, "Decide then read a question", &artifacts);
    }

    fn install_timer_question_guard_flow(&self) {
        let artifacts: Vec<Value> = serde_json::from_str(TIMER_QUESTION_GUARD_IR).unwrap();
        self.install_flow(
            TIMER_FLOW_ID,
            "Sleep then guard a melt with a question",
            &artifacts,
        );
    }

    fn install_guard_flow_with_params(&self, params_expr: &str, param_schema: Value) {
        let mut artifacts: Vec<Value> = serde_json::from_str(QUESTION_GUARD_IR).unwrap();
        let rule = &mut artifacts[1]["payload"];
        let rules = rule["graph"]["nodes"][1]["content"]["rules"]
            .as_array_mut()
            .unwrap();
        let start_row = rules
            .iter_mut()
            .find(|entry| entry["_id"] == "started/start/1")
            .unwrap();
        start_row["o_commands"] = json!(format!(
            "[{{kind: 'perform', runId: event.runId, step: 'check_question', function: 'norn.question', functionVersion: '1', idempotencyKey: event.runId + ':check_question', attempt: 1, input: {{check_question: {{question: '{QUESTION_ID}', params: {params_expr}}}}}}}]"
        ));
        rule["outputSchema"]["properties"]["commands"]["items"]["properties"]["input"]["properties"]
            ["check_question"]["properties"]["params"] = param_schema;
        self.install_flow(GUARD_FLOW_ID, "Guard a melt with a question", &artifacts);
    }

    /// Install a new definitions revision that modifies only `artifact_id`
    /// (bumping its version to `new_version`), leaving the retained question
    /// and entity `model_hash` completely unchanged.
    fn upgrade_artifact_version(&self, artifact_id: &str, new_version: &str) {
        let active = self
            .host
            .active_definitions()
            .expect("active")
            .expect("installed");
        let mut artifacts =
            norn_api::kernel_set::retained_artifacts(&active.canonical_set).expect("retained");
        let target = artifacts
            .iter_mut()
            .find(|artifact| artifact.artifact_id == artifact_id)
            .expect("target artifact");
        new_version.clone_into(&mut target.version);

        let (base, candidate): (Vec<_>, Vec<_>) = artifacts
            .iter()
            .cloned()
            .partition(|a| a.artifact_id.starts_with("core.") || a.artifact_id.starts_with("std."));
        let to_rv = |items: &[ArtifactEnvelope]| -> Vec<RuntimeValue> {
            items
                .iter()
                .map(|a| {
                    RuntimeValue::from_json(serde_json::to_value(a).expect("wire")).expect("rv")
                })
                .collect()
        };
        let sources = ReceiptSources::new(&to_rv(&candidate), &to_rv(&base)).expect("sources");
        let checked = check_artifact_set_with_receipt(
            &sources,
            &EntityArtifactSetContext {
                registry: &BTreeSet::new(),
                base: &base,
                tenant: None,
            },
            &ResourceLimitProfile::norn_limits_v1(),
        )
        .expect("checked");
        assert!(checked.receipt.admitted, "{:#?}", checked.diagnostics);
        let model = norn_api::kernel_set::serving_model(&artifacts).expect("serving model");
        let input = InstalledDefinitionInput {
            canonical_set: String::from_utf8(
                RuntimeValue::from_json(serde_json::to_value(&artifacts).expect("set"))
                    .expect("rv")
                    .canonical_json()
                    .expect("canonical"),
            )
            .expect("utf8"),
            registry: vec![],
            receipt_sha256: checked.receipt.content_sha256().expect("digest"),
            admission_receipt: Some(
                String::from_utf8(checked.receipt.canonical_json().expect("receipt"))
                    .expect("utf8"),
            ),
            readmission: None,
            diff: json!({}),
            installed_at: T0.saturating_add(5_000).saturating_add(active.version),
            layout: None,
        };
        let upgraded = self
            .host
            .install_definitions(model, input, Some(active.version))
            .expect("upgrade artifact");
        assert_eq!(
            upgraded.model_hash, active.model_hash,
            "dependency-only upgrade must keep model_hash unchanged"
        );
    }

    fn upgrade_erpnext_mapping(&self) {
        self.upgrade_artifact_version("erpnext.rest.mapping", "0.2.1");
    }

    fn install_guard_flow_storing_stale_failure(&self, measurable: bool) {
        let mut artifacts: Vec<Value> = serde_json::from_str(QUESTION_GUARD_IR).unwrap();
        let failure_schema = json!({
            "additionalProperties": false,
            "properties": {
                "_tag": { "type": "string" },
                "code": { "type": "string" },
                "freshness": { "type": "string" },
                "complete": { "type": "boolean" },
                "sources": { "type": "array", "items": { "type": "string" } }
            },
            "required": ["_tag"],
            "type": "object"
        });
        artifacts[0]["payload"]["objectType"]["properties"][2]["type"]["schema"]["properties"]["failure"] =
            failure_schema.clone();
        artifacts[1]["payload"]["inputSchema"]["properties"]["slice"]["properties"]["run"]["properties"]
            ["slots"]["properties"]["failure"] = failure_schema.clone();
        artifacts[1]["payload"]["outputSchema"]["properties"]["facts"]["items"]["properties"]["value"]
            ["properties"]["failure"] = failure_schema;

        let rules = artifacts[1]["payload"]["graph"]["nodes"][1]["content"]["rules"]
            .as_array_mut()
            .unwrap();
        let stale_row = rules
            .iter_mut()
            .find(|entry| entry["_id"] == "awaiting_perform_check_question/failure/1")
            .unwrap();
        stale_row["o_facts"] = json!(
            "[{op: 'set', objectType: 'ops.QuestionGuardRun', key: slice.run.run_id, property: 'slots', value: {failure: event.failure}}, {op: 'transition', objectType: 'ops.QuestionGuardRun', key: slice.run.run_id, lifecycle: 'status', transition: 'to_failed_refused'}]"
        );
        if measurable {
            make_guard_flow_measurable(&mut artifacts);
        }
        self.install_flow(GUARD_FLOW_ID, "Guard a melt with a question", &artifacts);
    }

    fn install_measurable_guard_flow(&self) {
        let mut artifacts: Vec<Value> = serde_json::from_str(QUESTION_GUARD_IR).unwrap();
        make_guard_flow_measurable(&mut artifacts);
        self.install_flow(GUARD_FLOW_ID, "Guard a melt with a question", &artifacts);
    }

    fn install_run_a_question(&self) {
        let (status, doc) = self.call("GET", "/v1/questions:metrics", ADMIN, "");
        assert_eq!(status, 200, "{doc}");
        let metric = doc["metrics"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["objectType"] == "ops.QuestionGuardRun" && m["expression"] == "weight")
            .expect("ops.QuestionGuardRun.weight metric")["name"]
            .as_str()
            .unwrap()
            .to_owned();
        let body = json!({
            "kind": "question",
            "id": RUN_A_QUESTION_ID,
            "payload": {
                "irVersion": "0.1",
                "name": RUN_A_QUESTION_ID,
                "objectSet": "ops.QuestionGuardRun",
                "calendar": "iso_utc",
                "aggregate": [{"metric": metric}],
                "groupBy": [
                    {"path": {"property": "occurred_at"}, "grain": "day"}
                ],
                "window": {"start": "2026-01-01T00:00:00Z", "end": "2027-01-01T00:00:00Z"},
                "freshness": {"kind": "live", "maxAgeMs": 60_000}
            }
        });
        let (status, installed) =
            self.call("POST", "/v1/definitions:install", ADMIN, &body.to_string());
        assert_eq!(status, 200, "{installed}");
    }

    fn install_transitive_flow(&self) {
        let rewritten = QUESTION_GUARD_IR
            .replace("ops.QuestionGuardRun", "ops.TransitiveGuardRun")
            .replace("ops.question_guard", TRANSITIVE_FLOW_ID)
            .replace(QUESTION_ID, RUN_A_QUESTION_ID)
            .replace("'melt-7'", "'melt-8'");
        let artifacts: Vec<Value> = serde_json::from_str(&rewritten).unwrap();
        self.install_flow(TRANSITIVE_FLOW_ID, "Read Run A transitively", &artifacts);
    }

    /// Run due work on the real production alarm/timer wake entrypoint
    /// (`norn_cell_do::run_due_with_runtime`) with NO active HTTP request in
    /// `self.caller`.
    fn run_due(&self, now_ms: u64) -> DueWork {
        assert_eq!(self.caller.current(), None);
        let runtime = self
            .derived
            .questions_at(&self.host, now_ms)
            .expect("runtime");
        run_due_with_runtime(
            &self.host,
            &self.caller,
            FIXTURE_ROLES,
            Some(&runtime),
            now_ms,
        )
        .expect("run_due_with_runtime")
    }

    fn install_delivery_question(&self, expected_version: u64) {
        let (status, doc) = self.call("GET", "/v1/questions:metrics", ADMIN, "");
        assert_eq!(status, 200, "{doc}");
        let metric = doc["metrics"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["objectType"] == "canon.Delivery" && m["expression"] == "quantity")
            .expect("canon.Delivery.quantity metric")["name"]
            .as_str()
            .unwrap()
            .to_owned();
        let body = json!({
            "kind": "question",
            "id": QUESTION_ID,
            "expectedVersion": expected_version,
            "payload": {
                "irVersion": "0.1",
                "name": QUESTION_ID,
                "objectSet": "canon.Delivery",
                "calendar": "iso_utc",
                "aggregate": [{"metric": metric}],
                "groupBy": [
                    {"path": {"property": "occurred_at"}, "grain": "day"},
                    {"path": {"property": "unit"}},
                    {"path": {"property": "currency"}}
                ],
                "window": {"start": "2026-01-01T00:00:00Z", "end": "2027-01-01T00:00:00Z"},
                "freshness": {"kind": "live", "maxAgeMs": 60_000}
            }
        });
        let (status, installed) =
            self.call("POST", "/v1/definitions:install", ADMIN, &body.to_string());
        assert_eq!(status, 200, "{installed}");
    }

    fn sync_erpnext(&self, now_ms: u64) {
        self.sync_erpnext_with(ERPNEXT_CONFIG, now_ms, false);
    }

    fn sync_erpnext_with(&self, config_json: &str, now_ms: u64, advance_keyset: bool) {
        let doc: Value = serde_json::from_str(
            &std::fs::read_to_string(
                root().join("fixtures/connectors/rest/erpnext.responses.json"),
            )
            .expect("responses"),
        )
        .expect("json");
        let mut pages: BTreeMap<String, (u16, Value)> = doc["pages"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| {
                let mut body = p["body"].clone();
                if advance_keyset
                    && let Some(rows) = body.get_mut("data").and_then(Value::as_array_mut)
                {
                    for row in rows {
                        if let Some(modified) = row.get("modified").and_then(Value::as_str) {
                            let bumped = modified.replacen("2026-", "2027-", 1);
                            row["modified"] = json!(bumped);
                        }
                    }
                }
                (
                    p["dataset"].as_str().unwrap().to_owned(),
                    (u16::try_from(p["status"].as_u64().unwrap()).unwrap(), body),
                )
            })
            .collect();
        let connector =
            load_artifact("fixtures/packs/erpnext-rest/artifacts/erpnext.rest.connector.json");
        let payload = serde_json::to_value(connector.payload.to_json_value()).expect("payload");
        let profile = PullProfile::from_connector(&payload)
            .expect("valid")
            .expect("profile");
        let secrets = BTreeMap::from([(
            "NORN_SECRET_ERPNEXT_REST_TOKEN".to_owned(),
            "key:secret".to_owned(),
        )]);
        let mut sources =
            Sources::with_allowed_hosts(&self.scope, config_json, &secrets, SANDBOX_HOSTS)
                .expect("src");
        sources
            .claim("erpnext.rest", Trigger::Manual, "user:admin@demo", now_ms)
            .expect("claim");
        let mut step = sources.step(&self.host, "erpnext.rest", None, now_ms);
        let mut t = now_ms;
        loop {
            match step {
                Step::Request(req) => {
                    let feed = profile
                        .feeds
                        .iter()
                        .find(|f| req.url.contains(f.request.path.as_str()))
                        .expect("feed");
                    let (status, body) = pages
                        .remove(&feed.dataset)
                        .unwrap_or_else(|| (200, json!({"data": []})));
                    t = t.saturating_add(1);
                    step = sources.step(
                        &self.host,
                        "erpnext.rest",
                        Some((status, body.to_string().as_bytes())),
                        t,
                    );
                }
                Step::Continue => {
                    t = t.saturating_add(1);
                    step = sources.step(&self.host, "erpnext.rest", None, t);
                }
                Step::Done(summary) => {
                    assert_eq!(summary.outcome, "ok", "{summary:#?}");
                    break;
                }
            }
        }
    }

    fn melt_status(&self) -> u16 {
        self.call("GET", "/v1/objects/constitution.Melt/melt-7", ADMIN, "")
            .0
    }
}

/// Positive: flow performs `norn.question@1` against a synced source within the
/// freshness bound, receives typed `Answered` with `queryPin`, routes in the
/// decide table, and completes the downstream action cleanly.
#[test]
#[allow(
    clippy::indexing_slicing,
    reason = "integration test fixture and assertions"
)]
fn fresh_question_step_answers_routes_and_completes() {
    let cell = QuestionCell::open(true, false);
    cell.install_order_line_question(60_000, None);
    cell.install_guard_flow(None);
    cell.sync_erpnext(T0);

    let (status, run) = cell.call_at(
        "POST",
        "/v1/runs",
        SCOPE,
        ADMIN,
        &json!({ "flow": GUARD_FLOW_ID, "runId": "q-fresh-1" }).to_string(),
        T0_SECS.saturating_add(5),
    );
    assert_eq!(status, 201, "{run}");
    assert_eq!(run["state"], json!("completed"), "{run}");
    assert_eq!(cell.melt_status(), 200);

    let (status, run_obj) = cell.call(
        "GET",
        "/v1/objects/ops.QuestionGuardRun/q-fresh-1",
        ADMIN,
        "",
    );
    assert_eq!(status, 200, "{run_obj}");
    assert_eq!(
        run_obj["values"]["slots"]["result"]["outcome"],
        json!("converted"),
        "{run_obj}"
    );
    assert!(
        !run_obj["values"]["slots"]["result"]["queryPin"]
            .as_str()
            .unwrap_or_default()
            .is_empty(),
        "Answered queryPin must be populated: {run_obj}"
    );
    assert_eq!(cell.caller.current(), None);
}

/// Negative 1 (`` `RequiredSources`): unsynced/incomplete and aged/stale
/// required sources both settle as typed `StaleSource`, allowing the flow's
/// decide table to withhold downstream actions with zero business mutations.
#[test]
#[allow(
    clippy::indexing_slicing,
    reason = "integration test fixture and assertions"
)]
fn stale_or_unsynced_required_source_settles_stale_source_and_withholds_action() {
    let cell = QuestionCell::open(true, false);
    cell.install_order_line_question(60_000, None);
    cell.install_guard_flow(None);

    // 1a: Before any connector sync -> RequiredSources marks `canon.OrderLine` incomplete.
    let (status, incomplete_run) = cell.call_at(
        "POST",
        "/v1/runs",
        SCOPE,
        ADMIN,
        &json!({ "flow": GUARD_FLOW_ID, "runId": "q-unsynced-1" }).to_string(),
        T0_SECS.saturating_add(5),
    );
    assert_eq!(status, 201, "{incomplete_run}");
    assert_eq!(
        incomplete_run["state"],
        json!("completed"),
        "{incomplete_run}"
    );
    let (_, unsynced_obj) = cell.call(
        "GET",
        "/v1/objects/ops.QuestionGuardRun/q-unsynced-1",
        ADMIN,
        "",
    );
    assert_eq!(
        unsynced_obj["values"]["slots"]["result"]["outcome"],
        json!("withheld_stale"),
        "{unsynced_obj}"
    );
    assert_eq!(
        cell.melt_status(),
        404,
        "downstream action must be withheld when required source is incomplete"
    );

    // 1b: After sync at T0, advancing wall clock past 60s maxAgeMs -> stale.
    cell.sync_erpnext(T0);
    let (status, stale_run) = cell.call_at(
        "POST",
        "/v1/runs",
        SCOPE,
        ADMIN,
        &json!({ "flow": GUARD_FLOW_ID, "runId": "q-stale-1" }).to_string(),
        T0_SECS.saturating_add(120),
    );
    assert_eq!(status, 201, "{stale_run}");
    assert_eq!(stale_run["state"], json!("completed"), "{stale_run}");
    let (_, stale_obj) = cell.call(
        "GET",
        "/v1/objects/ops.QuestionGuardRun/q-stale-1",
        ADMIN,
        "",
    );
    assert_eq!(
        stale_obj["values"]["slots"]["result"]["outcome"],
        json!("withheld_stale"),
        "{stale_obj}"
    );
    assert_eq!(
        cell.melt_status(),
        404,
        "downstream action must be withheld when required source is stale"
    );
}

/// Negative 2a: an unauthorized starter principal settles `norn.question@1` as
/// `Denied` without leaking any question values or firing downstream actions.
#[test]
#[allow(
    clippy::indexing_slicing,
    reason = "integration test fixture and assertions"
)]
fn unauthorized_starter_settles_denied_without_leaking_values() {
    let cell = QuestionCell::open(true, false);
    cell.install_order_line_question(60_000, None);
    cell.install_guard_flow(None);
    cell.sync_erpnext(T0);

    let (status, run) = cell.call_at(
        "POST",
        "/v1/runs",
        SCOPE,
        BLIND,
        &json!({ "flow": GUARD_FLOW_ID, "runId": "q-unauth-1" }).to_string(),
        T0_SECS.saturating_add(5),
    );
    assert_eq!(status, 201, "{run}");
    assert_eq!(run["state"], json!("failed_denied"), "{run}");
    assert_eq!(run["terminal"], json!(true));
    assert_eq!(cell.melt_status(), 404);

    let (_, run_obj) = cell.call(
        "GET",
        "/v1/objects/ops.QuestionGuardRun/q-unauth-1",
        BLIND,
        "",
    );
    assert_eq!(
        run_obj["values"]["slots"]["failure"],
        json!({ "_tag": "Denied" }),
        "must not leak question values or internal refusal detail: {run_obj}"
    );
    assert!(
        run_obj["values"]["slots"].get("bindings").is_none(),
        "no answer binding may be stored on Denied: {run_obj}"
    );
}

/// Negative 2b: a question touching a property carrying live restricted
/// markings (`PRIVACY-4`) settles as `Denied` without leaking values.
#[test]
#[allow(
    clippy::indexing_slicing,
    reason = "integration test fixture and assertions"
)]
fn restricted_markings_on_question_settle_denied_without_leaking_values() {
    let cell = QuestionCell::open(false, true);
    cell.install_order_line_question(60_000, None);
    cell.install_guard_flow(None);

    let (status, run) = cell.call_at(
        "POST",
        "/v1/runs",
        SCOPE,
        ADMIN,
        &json!({ "flow": GUARD_FLOW_ID, "runId": "q-marked-1" }).to_string(),
        T0_SECS.saturating_add(5),
    );
    assert_eq!(status, 201, "{run}");
    assert_eq!(run["state"], json!("failed_denied"), "{run}");
    assert_eq!(cell.melt_status(), 404);

    let (_, run_obj) = cell.call(
        "GET",
        "/v1/objects/ops.QuestionGuardRun/q-marked-1",
        ADMIN,
        "",
    );
    assert_eq!(
        run_obj["values"]["slots"]["failure"],
        json!({ "_tag": "Denied" }),
        "{run_obj}"
    );
}

/// Negative 3 (`STEP-PIN-1`): explicit pin mismatch and run-start definition
/// drift both fail closed with typed `Refused` codes without firing actions.
#[test]
#[allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    reason = "integration test fixture and assertions"
)]
fn step_pin_mismatch_and_definition_drift_refuse_fail_closed() {
    // 3a: Explicit pin mismatch (`version: "99"`).
    let pin_cell = QuestionCell::open(true, false);
    pin_cell.install_order_line_question(60_000, None);
    pin_cell.install_guard_flow(Some(
        "{artifactId: 'freshness.order_line_qty', version: '99'}",
    ));
    pin_cell.sync_erpnext(T0);

    let (status, pin_run) = pin_cell.call_at(
        "POST",
        "/v1/runs",
        SCOPE,
        ADMIN,
        &json!({ "flow": GUARD_FLOW_ID, "runId": "q-pin-bad-1" }).to_string(),
        T0_SECS.saturating_add(5),
    );
    assert_eq!(status, 201, "{pin_run}");
    assert_eq!(pin_run["state"], json!("failed_refused"), "{pin_run}");
    assert_eq!(pin_cell.melt_status(), 404);
    let (_, pin_obj) = pin_cell.call(
        "GET",
        "/v1/objects/ops.QuestionGuardRun/q-pin-bad-1",
        ADMIN,
        "",
    );
    assert_eq!(
        pin_obj["values"]["slots"]["failure"],
        json!({ "_tag": "Refused", "code": question_step_codes::PIN_MISMATCH }),
        "{pin_obj}"
    );

    // 3b: Retained question modified while run is parked on `ask_review`.
    let drift_cell = QuestionCell::open(true, false);
    drift_cell.install_order_line_question(60_000, None);
    drift_cell.install_decide_then_question_flow();
    drift_cell.sync_erpnext(T0);

    let (status, opened) = drift_cell.call_at(
        "POST",
        "/v1/runs",
        SCOPE,
        MEMBER,
        &json!({ "flow": DECIDE_FLOW_ID, "runId": "q-drift-1" }).to_string(),
        T0_SECS.saturating_add(5),
    );
    assert_eq!(status, 201, "{opened}");
    assert_eq!(opened["state"], json!("awaiting_perform_ask_review"));

    // Update the retained question definition to revision 2 while parked.
    drift_cell.install_order_line_question(30_000, Some(1));

    let pending = format!("{SCOPE}&state=pending");
    let (_, page) = drift_cell.call_at(
        "GET",
        "/v1/decisions",
        &pending,
        ADMIN,
        "",
        T0_SECS.saturating_add(6),
    );
    assert_eq!(page["total"], json!(1), "{page}");
    let decision_id = page["items"][0]["id"].as_str().unwrap().to_owned();

    let (status, decided) = drift_cell.call_at(
        "POST",
        &format!("/v1/decisions/{decision_id}:decide"),
        SCOPE,
        ADMIN,
        &json!({ "choice": "approve", "idempotencyKey": "k-drift-q" }).to_string(),
        T0_SECS.saturating_add(6),
    );
    assert_eq!(status, 200, "{decided}");
    assert_eq!(
        decided["run"]["state"],
        json!("failed_refused"),
        "{decided}"
    );
    assert_eq!(drift_cell.melt_status(), 404);
    let (_, drift_obj) = drift_cell.call(
        "GET",
        "/v1/objects/ops.DecideThenQuestionRun/q-drift-1",
        ADMIN,
        "",
    );
    assert_eq!(
        drift_obj["values"]["slots"]["failure"],
        json!({ "_tag": "Refused", "code": question_step_codes::DEFINITION_CHANGED }),
        "{drift_obj}"
    );
}

/// Negative 4: a privileged decider approving an earlier `norn.decision@1` step
/// cannot escalate authority for a subsequent `norn.question@1` step; it
/// evaluates strictly under the run starter's authority and settles `Denied`.
#[test]
#[allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    reason = "integration test fixture and assertions"
)]
fn prior_decider_cannot_escalate_subsequent_question_step() {
    let cell = QuestionCell::open(true, false);
    cell.install_order_line_question(60_000, None);
    cell.install_decide_then_question_flow();
    cell.sync_erpnext(T0);

    let (status, opened) = cell.call_at(
        "POST",
        "/v1/runs",
        SCOPE,
        BLIND,
        &json!({ "flow": DECIDE_FLOW_ID, "runId": "q-no-escalate-1" }).to_string(),
        T0_SECS.saturating_add(5),
    );
    assert_eq!(status, 201, "{opened}");
    assert_eq!(opened["state"], json!("awaiting_perform_ask_review"));

    let pending = format!("{SCOPE}&state=pending");
    let (_, page) = cell.call_at(
        "GET",
        "/v1/decisions",
        &pending,
        ADMIN,
        "",
        T0_SECS.saturating_add(6),
    );
    assert_eq!(page["total"], json!(1), "{page}");
    let decision_id = page["items"][0]["id"].as_str().unwrap().to_owned();

    // Admin has full read & convert authority, but approval lends the run none.
    let (status, decided) = cell.call_at(
        "POST",
        &format!("/v1/decisions/{decision_id}:decide"),
        SCOPE,
        ADMIN,
        &json!({ "choice": "approve", "idempotencyKey": "k-no-esc" }).to_string(),
        T0_SECS.saturating_add(6),
    );
    assert_eq!(status, 200, "{decided}");
    assert_eq!(decided["run"]["state"], json!("failed_denied"), "{decided}");
    assert_eq!(cell.melt_status(), 404);

    let (_, run_obj) = cell.call(
        "GET",
        "/v1/objects/ops.DecideThenQuestionRun/q-no-escalate-1",
        BLIND,
        "",
    );
    assert_eq!(
        run_obj["values"]["slots"]["failure"],
        json!({ "_tag": "Denied" }),
        "{run_obj}"
    );
    assert_eq!(cell.caller.current(), None);
}

/// Negative 5 (Finding 3 — Run-binding privacy preservation): once a run
/// persists `Answered` outputs from `norn.question@1` into `run.slots.bindings`,
/// an ordinary Run reader who lacks source clearance on `canon.OrderLine`
/// cannot read those question outputs through object get, list, or history.
#[test]
#[allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    reason = "integration test fixture and assertions"
)]
fn ordinary_run_reader_without_source_clearance_cannot_read_question_bindings() {
    let cell = QuestionCell::open(true, false);
    cell.install_order_line_question(60_000, None);
    cell.install_guard_flow(None);
    cell.sync_erpnext(T0);

    let (status, run) = cell.call_at(
        "POST",
        "/v1/runs",
        SCOPE,
        ADMIN,
        &json!({ "flow": GUARD_FLOW_ID, "runId": "q-priv-1" }).to_string(),
        T0_SECS.saturating_add(5),
    );
    assert_eq!(status, 201, "{run}");
    assert_eq!(run["state"], json!("completed"), "{run}");

    // Authorized reader (ADMIN) sees the completed run and its bindings.
    let (status, admin_obj) = cell.call(
        "GET",
        "/v1/objects/ops.QuestionGuardRun/q-priv-1",
        ADMIN,
        "",
    );
    assert_eq!(status, 200, "{admin_obj}");
    assert_eq!(
        admin_obj["values"]["slots"]["result"]["outcome"],
        json!("converted"),
        "{admin_obj}"
    );

    // BLIND holds Population+Values on ops.QuestionGuardRun, but is denied
    // Population+Values on canon.OrderLine -> opaque 404 on get & history,
    // omitted from list.
    let (status, blind_get) = cell.call(
        "GET",
        "/v1/objects/ops.QuestionGuardRun/q-priv-1",
        BLIND,
        "",
    );
    assert_eq!(status, 404, "BLIND must not read Run bindings: {blind_get}");
    let (status, blind_list) = cell.call("GET", "/v1/objects/ops.QuestionGuardRun", BLIND, "");
    assert_eq!(status, 200, "{blind_list}");
    assert!(
        !blind_list["records"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["id"] == "q-priv-1"),
        "BLIND must not see question-bearing run in list: {blind_list}"
    );
    let (status, blind_history) = cell.call(
        "GET",
        "/v1/objects/ops.QuestionGuardRun/q-priv-1/history",
        BLIND,
        "",
    );
    assert_eq!(
        status, 404,
        "BLIND must not read Run history: {blind_history}"
    );

    // PARTIAL holds Population on canon.OrderLine (denied Values) and
    // Population+Values on ops.QuestionGuardRun -> values withheld on get,
    // opaque 404 on history.
    let (status, partial_get) = cell.call(
        "GET",
        "/v1/objects/ops.QuestionGuardRun/q-priv-1",
        PARTIAL,
        "",
    );
    assert_eq!(status, 200, "{partial_get}");
    assert_eq!(
        partial_get["withheld"],
        json!(true),
        "PARTIAL must have Run values withheld: {partial_get}"
    );
    assert!(
        partial_get["values"].is_null(),
        "PARTIAL must not receive Run bindings: {partial_get}"
    );
    let (status, partial_hist) = cell.call(
        "GET",
        "/v1/objects/ops.QuestionGuardRun/q-priv-1/history",
        PARTIAL,
        "",
    );
    assert_eq!(
        status, 404,
        "PARTIAL must not read Run history: {partial_hist}"
    );
}

struct TestObjectAccess;

impl ObjectAccess for TestObjectAccess {
    fn access(
        &self,
        scope: &CellScope,
        actor: &str,
        capability: ReadCapability,
        object_type: &str,
        row: Option<&ObjectRecord>,
    ) -> Result<authz::AccessRequest, Refusal> {
        let mut req = collection_access(scope, actor, capability, object_type);
        if let Some(row) = row {
            req.resource_mut().object_type.clone_from(&row.object_type);
            req.resource_mut().id.clone_from(&row.id);
        }
        Ok(req)
    }
}

struct PanicTransport;

impl Transport for PanicTransport {
    fn capabilities(&self) -> EngineCapabilities {
        EngineCapabilities::of(AnalyticalEngineId::DuckDb)
    }
    fn resumed(&self) -> Option<EngineAnswer> {
        None
    }
    fn call(&self, _call: &EngineCall) -> Option<EngineAnswer> {
        None
    }
}

struct RunQuestionRt {
    grain: String,
    plan: QuestionPlan,
    key: [u8; 32],
}

#[allow(
    clippy::unwrap_used,
    reason = "integration test fixture and assertions"
)]
impl QuestionRuntime<NativeEngine> for RunQuestionRt {
    fn plan(&self, question: &str) -> Result<QuestionPlan, Refusal> {
        assert_eq!(question, "test.run_count");
        Ok(self.plan.clone())
    }
    fn snapshot(
        &self,
        _store: &CellStore<NativeEngine>,
        _plan: &QuestionPlan,
        actor: &str,
    ) -> Result<QuestionSnapshot, Refusal> {
        Ok(QuestionSnapshot {
            context: QueryContext {
                world: MAIN_WORLD.to_owned(),
                scope: "org_demo/dev".to_owned(),
                population_pin: format!("test:{actor}"),
                authorization_epoch: 1,
                mapping_pin: "test".to_owned(),
                now_ms: T0.saturating_add(10_000),
                source_cursors: BTreeMap::new(),
                watermarks: BTreeMap::new(),
            },
            cutoff: None,
        })
    }
    fn access(
        &self,
        scope: &CellScope,
        actor: &str,
        question: &str,
        capability: ReadCapability,
        row: Option<&ObjectRecord>,
    ) -> Result<authz::AccessRequest, Refusal> {
        let scope_key = ScopeKey {
            org: scope.org_id.clone(),
            environment: Some(scope.environment_id.clone()),
            tenant: None,
            workspace: None,
            business_unit: None,
        };
        let (object_type, id) = row.map_or_else(
            || (self.grain.clone(), question.to_owned()),
            |r| (r.object_type.clone(), r.id.clone()),
        );
        let cap = norn_cell_do::policy::capability_name(capability);
        Ok(authz::AccessRequest::new(
            &authz::VerifiedPrincipal::new(actor, ActorKind::User, None, vec![], BTreeMap::new()),
            Some(scope_key.clone()),
            cap,
            norn_cell_do::policy::READ_ACTION,
            ResourceInput {
                object_type,
                id,
                scope: scope_key,
                attributes: BTreeMap::new(),
            },
            BTreeMap::new(),
            authz::Binding::Unbound(authz::UnboundProfile::HostedRead),
        ))
    }
    fn collection_access(
        &self,
        scope: &CellScope,
        actor: &str,
        capability: ReadCapability,
        object_type: &str,
    ) -> Result<authz::AccessRequest, Refusal> {
        Ok(collection_access(scope, actor, capability, object_type))
    }
    fn min_disclosed_bucket(&self) -> usize {
        1
    }
    fn handle_key(&self) -> &[u8] {
        &self.key
    }
    fn evaluate(
        &self,
        store: &CellStore<NativeEngine>,
        _plan: &QuestionPlan,
        context: QueryContext,
        visible: &mut dyn FnMut(
            &ObjectRecord,
            norn_cell::compute::RowVisibilityRole,
        ) -> Result<bool, CellError>,
    ) -> Result<QueryResult, CellError> {
        let all_gate = ObjectRecord {
            object_type: self.grain.clone(),
            id: ALL_MEMBERS.to_owned(),
            scope: context.scope.clone(),
            version: 0,
            values: BTreeMap::new(),
        };
        let all_ok = visible(&all_gate, norn_cell::compute::RowVisibilityRole::GrainProbe)?;
        let mut rows = BTreeMap::new();
        for row in store.read().list(MAIN_WORLD, &self.grain, 100)? {
            if all_ok && visible(&row, norn_cell::compute::RowVisibilityRole::Grain)? {
                rows.insert(
                    row.id.clone(),
                    QueryRow {
                        bucket: RuntimeValue::String(row.id.clone()),
                        totals: vec![Decimal::from(1_u32)],
                        value: Some(Decimal::from(1_u32)),
                        members: BTreeMap::new(),
                        suppressed: false,
                        null_counts: Vec::new(),
                        member_count: Some(1),
                        membership_digest: None,
                    },
                );
            }
        }
        let head = store.read().head_commit_seq()?;
        Ok(QueryResult {
            query_pin: "qp-run".to_owned(),
            definition_pin: "dp-run".to_owned(),
            engine: Engine::Cell,
            revision: LedgerHead::genesis(),
            effective_as_of: UtcTimestamp("2027-01-01T00:00:00Z".to_owned()),
            known_as_of: head,
            grain: ObjectTypeName(self.grain.clone()),
            lineage_ref: "lr-run".to_owned(),
            rows,
            freshness: Freshness::Exact,
            complete: true,
            context,
            exclusions: BTreeMap::new(),
            unlinked: 0,
            source_disagreements: None,
        })
    }
}

#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "integration test fixture and assertions"
)]
fn build_run_question_runtime(grain: &str) -> RunQuestionRt {
    let run_entity: ArtifactEnvelope = serde_json::from_value(json!({
        "irVersion": "0.1",
        "artifactId": format!("{grain}.entity.test"),
        "kind": "entity",
        "namespace": "ops",
        "name": grain,
        "version": "0.1.0",
        "lifecycle": "active",
        "scope": { "orgId": "org_demo", "environmentId": "dev" },
        "dependencies": [],
        "provenance": { "source": "system", "sourcePath": "test" },
        "payload": {
            "entityVersion": "2.0",
            "objectType": {
                "name": grain,
                "properties": [
                    { "id": "status", "type": { "kind": "text" } },
                    { "id": "occurred_at", "type": { "kind": "timestamp", "timezone": "utc" } },
                    {
                        "id": "weight",
                        "type": {
                            "kind": "decimal",
                            "scale": 2,
                            "additivity": { "kind": "additive" }
                        }
                    }
                ]
            }
        }
    }))
    .unwrap();
    let run_catalog = ScopedView::of(
        &run_entity,
        std::slice::from_ref(&run_entity),
        &[],
        &BTreeSet::new(),
    )
    .into_catalog();
    let run_metric: MetricDefinition = serde_json::from_value(json!({
        "name": "test.run_count",
        "label": "Run count",
        "type": "simple",
        "type_params": {
            "metric_aggregation_params": {
                "semantic_model": grain,
                "agg": "sum",
                "agg_time_dimension": "occurred_at"
            },
            "expr": "weight"
        },
        "x-norn": {
            "irVersion": "0.1",
            "additivity": { "kind": "additive" },
            "timeDimension": { "property": "occurred_at" },
            "owner": "ops",
            "certified": false
        }
    }))
    .unwrap();
    let run_q: QuestionIR = serde_json::from_value(json!({
        "irVersion": "0.1",
        "name": "test.run_count",
        "objectSet": grain,
        "aggregate": [{ "metric": "test.run_count" }],
        "groupBy": [{ "path": { "property": "status" } }],
        "window": { "start": "2026-01-01T00:00:00Z", "end": "2027-01-01T00:00:00Z" },
        "freshness": { "kind": "live", "maxAgeMs": 60000 },
        "calendar": "iso_utc"
    }))
    .unwrap();
    let plan = admit_question_plan(&[run_metric], &run_q, &run_catalog, 1_000).expect("run plan");
    RunQuestionRt {
        grain: grain.to_owned(),
        plan,
        key: [9_u8; 32],
    }
}

/// Negative 5a (Finding 2 — export & question-over-Run enforcement): an
/// unauthorized reader without source clearance on `canon.OrderLine` (`BLIND`
/// and `PARTIAL`) is denied raw export (`export_objects` -> 403) AND sees zero
/// Run rows when evaluating a question over `ops.QuestionGuardRun`, while an
/// authorized reader (`ADMIN`) sees the Run row.
#[test]
#[allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "integration test fixture and assertions"
)]
fn unauthorized_run_reader_denied_on_export_and_question_over_run() {
    let cell = QuestionCell::open(true, false);
    cell.install_order_line_question(60_000, None);
    cell.install_guard_flow(None);
    cell.sync_erpnext(T0);

    let (status, run) = cell.call_at(
        "POST",
        "/v1/runs",
        SCOPE,
        ADMIN,
        &json!({ "flow": GUARD_FLOW_ID, "runId": "q-priv-exp-1" }).to_string(),
        T0_SECS.saturating_add(5),
    );
    assert_eq!(status, 201, "{run}");
    assert_eq!(run["state"], json!("completed"), "{run}");

    // Finding 2a: GET /v1/runs/{id} denies BLIND and PARTIAL with opaque 404,
    // while ADMIN reads the run document.
    let (status, admin_run) = cell.call("GET", "/v1/runs/q-priv-exp-1", ADMIN, "");
    assert_eq!(status, 200, "{admin_run}");
    let (status, blind_run) = cell.call("GET", "/v1/runs/q-priv-exp-1", BLIND, "");
    assert_eq!(
        status, 404,
        "BLIND must not read GET /v1/runs/{{id}}: {blind_run}"
    );
    let (status, partial_run) = cell.call("GET", "/v1/runs/q-priv-exp-1", PARTIAL, "");
    assert_eq!(
        status, 404,
        "PARTIAL must not read GET /v1/runs/{{id}}: {partial_run}"
    );

    let export_query = ExportQuery {
        org_id: Some("org_demo".to_owned()),
        environment_id: Some("dev".to_owned()),
        columns: "status".to_owned(),
        format: Some("jsonl".to_owned()),
    };
    for (label, auth) in [("BLIND", BLIND), ("PARTIAL", PARTIAL)] {
        let _req = norn_cell_do::principal::RequestScope::new(&cell.principals);
        let actor =
            norn_cell_do::principal::PrincipalResolver::resolve(&cell.principals, auth, T0_SECS);
        let err = export_objects(
            &cell.host,
            &export_query,
            actor.as_deref(),
            "ops.QuestionGuardRun",
            &TestObjectAccess,
            &PanicTransport,
        )
        .expect_err("unauthorized export must refuse");
        assert_eq!(
            err.status, 403,
            "{label} export must fail with 403: {err:?}"
        );
    }

    let run_rt = build_run_question_runtime("ops.QuestionGuardRun");
    let scope_q = ScopeQuery {
        org_id: Some("org_demo".to_owned()),
        environment_id: Some("dev".to_owned()),
    };
    let run_rows_for = |auth: Option<&str>| -> usize {
        let _req = norn_cell_do::principal::RequestScope::new(&cell.principals);
        let actor =
            norn_cell_do::principal::PrincipalResolver::resolve(&cell.principals, auth, T0_SECS);
        let ans = get_answer(
            &cell.host,
            &scope_q,
            actor.as_deref(),
            "test.run_count",
            &run_rt,
        )
        .expect("question answer");
        match ans.as_answer() {
            norn_api::question_routes::QuestionAnswer::Live(res) => res.rows.len(),
            norn_api::question_routes::QuestionAnswer::Historical(h) => h.result.rows.len(),
        }
    };
    assert_eq!(run_rows_for(ADMIN), 1, "ADMIN must see the Run row");
    assert_eq!(
        run_rows_for(BLIND),
        0,
        "BLIND must not see Run row via question evaluation"
    );
    assert_eq!(
        run_rows_for(PARTIAL),
        0,
        "PARTIAL must not see Run row via question evaluation"
    );
}

/// Negative 5b (Finding 3 — unsynced source ID redaction & persisted
/// `StaleSource` read restriction): an unsynced required source (`erpnext.rest`,
/// empty cursors/watermarks) MUST NOT leak its source ID to an unauthorized
/// starter (`MEMBER`, lacking `Sources`), AND when an authorized starter
/// (`ADMIN`, holding `Sources`) persists `StaleSource.sources`, later Run
/// readers without `Sources` (`MEMBER`) are denied reading that Run.
#[test]
#[allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    reason = "integration test fixture and assertions"
)]
fn unsynced_stale_source_does_not_leak_to_unauthorized_starter_or_run_reader() {
    let cell = QuestionCell::open(true, false);
    cell.install_order_line_question(60_000, None);
    cell.install_guard_flow_storing_stale_failure(false);
    // Deliberately do NOT sync erpnext.rest — required source is unsynced.

    // 1. MEMBER lacks `Sources` -> StaleSource.sources MUST be empty `[]`!
    let (status, member_run) = cell.call_at(
        "POST",
        "/v1/runs",
        SCOPE,
        MEMBER,
        &json!({ "flow": GUARD_FLOW_ID, "runId": "q-stale-member-1" }).to_string(),
        T0_SECS.saturating_add(5),
    );
    assert_eq!(status, 201, "{member_run}");
    assert_eq!(member_run["state"], json!("failed_refused"), "{member_run}");
    let (status, member_obj) = cell.call(
        "GET",
        "/v1/objects/ops.QuestionGuardRun/q-stale-member-1",
        MEMBER,
        "",
    );
    assert_eq!(status, 200, "{member_obj}");
    assert_eq!(
        member_obj["values"]["slots"]["failure"]["_tag"],
        json!("StaleSource"),
        "{member_obj}"
    );
    assert_eq!(
        member_obj["values"]["slots"]["failure"]["sources"],
        json!([]),
        "unsynced source ID must NEVER leak to unauthorized starter MEMBER: {member_obj}"
    );

    // 2. ADMIN holds `Sources` -> StaleSource.sources records the unsynced source,
    //    AND MEMBER (lacking `Sources`) is denied reading ADMIN's Run on BOTH
    //    GET /v1/objects and GET /v1/runs/{id}.
    let (status, admin_run) = cell.call_at(
        "POST",
        "/v1/runs",
        SCOPE,
        ADMIN,
        &json!({ "flow": GUARD_FLOW_ID, "runId": "q-stale-admin-1" }).to_string(),
        T0_SECS.saturating_add(5),
    );
    assert_eq!(status, 201, "{admin_run}");
    assert_eq!(admin_run["state"], json!("failed_refused"), "{admin_run}");
    let (status, admin_obj) = cell.call(
        "GET",
        "/v1/objects/ops.QuestionGuardRun/q-stale-admin-1",
        ADMIN,
        "",
    );
    assert_eq!(status, 200, "{admin_obj}");
    let sources = admin_obj["values"]["slots"]["failure"]["sources"]
        .as_array()
        .unwrap();
    assert!(
        !sources.is_empty(),
        "ADMIN holding Sources sees offending unsynced source: {admin_obj}"
    );

    let (status, member_read_obj) = cell.call(
        "GET",
        "/v1/objects/ops.QuestionGuardRun/q-stale-admin-1",
        MEMBER,
        "",
    );
    assert_eq!(
        status, 404,
        "MEMBER without Sources must be denied reading StaleSource run object: {member_read_obj}"
    );
    let (status, member_read_run) = cell.call("GET", "/v1/runs/q-stale-admin-1", MEMBER, "");
    assert_eq!(
        status, 404,
        "MEMBER without Sources must be denied reading StaleSource GET /v1/runs/{{id}}: {member_read_run}"
    );
}

/// Negative 6 (Finding 4 — STEP-PIN-1 dependency-only drift): modifying a
/// mapping in the question's dependency closure (`erpnext.rest.mapping`) while
/// keeping both the retained question and `model_hash` unchanged causes an
/// in-flight parked `norn.question@1` step to settle `Refused` with
/// `question_step.definition_changed`.
#[test]
#[allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    reason = "integration test fixture and assertions"
)]
fn dependency_only_mapping_upgrade_drifts_in_flight_question_step() {
    let cell = QuestionCell::open(true, false);
    cell.install_order_line_question(60_000, None);
    cell.install_decide_then_question_flow();
    cell.sync_erpnext(T0);

    let (status, opened) = cell.call_at(
        "POST",
        "/v1/runs",
        SCOPE,
        MEMBER,
        &json!({ "flow": DECIDE_FLOW_ID, "runId": "q-dep-drift-1" }).to_string(),
        T0_SECS.saturating_add(5),
    );
    assert_eq!(status, 201, "{opened}");
    assert_eq!(opened["state"], json!("awaiting_perform_ask_review"));

    // Upgrade only `erpnext.rest.mapping` while the run is parked on `ask_review`.
    cell.upgrade_erpnext_mapping();

    let pending = format!("{SCOPE}&state=pending");
    let (_, page) = cell.call_at(
        "GET",
        "/v1/decisions",
        &pending,
        ADMIN,
        "",
        T0_SECS.saturating_add(6),
    );
    assert_eq!(page["total"], json!(1), "{page}");
    let decision_id = page["items"][0]["id"].as_str().unwrap().to_owned();

    let (status, decided) = cell.call_at(
        "POST",
        &format!("/v1/decisions/{decision_id}:decide"),
        SCOPE,
        ADMIN,
        &json!({ "choice": "approve", "idempotencyKey": "k-dep-drift" }).to_string(),
        T0_SECS.saturating_add(6),
    );
    assert_eq!(status, 200, "{decided}");
    assert_eq!(
        decided["run"]["state"],
        json!("failed_refused"),
        "{decided}"
    );
    assert_eq!(cell.melt_status(), 404);
    let (_, run_obj) = cell.call(
        "GET",
        "/v1/objects/ops.DecideThenQuestionRun/q-dep-drift-1",
        ADMIN,
        "",
    );
    assert_eq!(
        run_obj["values"]["slots"]["failure"],
        json!({ "_tag": "Refused", "code": question_step_codes::DEFINITION_CHANGED }),
        "{run_obj}"
    );
}

/// Negative 7 (Finding 4 — parameter binding enforcement): dynamic `params`
/// that attempt to replace an admitted question filter predicate settle
/// `Refused { code: "question_step.invalid_param" }`, and undeclared `params`
/// settle `Refused { code: "question_step.unsupported_params" }` fail-closed.
#[test]
#[allow(
    clippy::indexing_slicing,
    reason = "integration test fixture and assertions"
)]
fn unauthorized_or_predicate_replacing_params_refuse_fail_closed() {
    // 7a: Predicate-replacing param (`status` already filtered by the question).
    let pred_cell = QuestionCell::open(true, false);
    pred_cell.install_order_line_question_with_filter(
        60_000,
        None,
        Some(json!([{
            "path": { "property": "status" },
            "operator": "eq",
            "value": "promised"
        }])),
    );
    pred_cell.install_guard_flow_with_params(
        "{status: 'cancelled'}",
        json!({
            "type": "object",
            "additionalProperties": false,
            "required": ["status"],
            "properties": { "status": { "type": "string" } }
        }),
    );
    pred_cell.sync_erpnext(T0);

    let (status, run) = pred_cell.call_at(
        "POST",
        "/v1/runs",
        SCOPE,
        ADMIN,
        &json!({ "flow": GUARD_FLOW_ID, "runId": "q-param-pred-1" }).to_string(),
        T0_SECS.saturating_add(5),
    );
    assert_eq!(status, 201, "{run}");
    assert_eq!(run["state"], json!("failed_refused"), "{run}");
    assert_eq!(pred_cell.melt_status(), 404);
    let (_, obj) = pred_cell.call(
        "GET",
        "/v1/objects/ops.QuestionGuardRun/q-param-pred-1",
        ADMIN,
        "",
    );
    assert_eq!(
        obj["values"]["slots"]["failure"],
        json!({ "_tag": "Refused", "code": question_step_codes::INVALID_PARAM }),
        "{obj}"
    );

    // 7b: Undeclared param (`unit`) on a question with no declared parameter bindings.
    let undecl_cell = QuestionCell::open(true, false);
    undecl_cell.install_order_line_question(60_000, None);
    undecl_cell.install_guard_flow_with_params(
        "{unit: 'g'}",
        json!({
            "type": "object",
            "additionalProperties": false,
            "required": ["unit"],
            "properties": { "unit": { "type": "string" } }
        }),
    );
    undecl_cell.sync_erpnext(T0);

    let (status, run) = undecl_cell.call_at(
        "POST",
        "/v1/runs",
        SCOPE,
        ADMIN,
        &json!({ "flow": GUARD_FLOW_ID, "runId": "q-param-undecl-1" }).to_string(),
        T0_SECS.saturating_add(5),
    );
    assert_eq!(status, 201, "{run}");
    assert_eq!(run["state"], json!("failed_refused"), "{run}");
    assert_eq!(undecl_cell.melt_status(), 404);
    let (_, obj) = undecl_cell.call(
        "GET",
        "/v1/objects/ops.QuestionGuardRun/q-param-undecl-1",
        ADMIN,
        "",
    );
    assert_eq!(
        obj["values"]["slots"]["failure"],
        json!({ "_tag": "Refused", "code": question_step_codes::UNSUPPORTED_PARAMS }),
        "{obj}"
    );
}

/// Negative 7c (Finding 4 — authorization-before-override ordering): an
/// unauthorized caller (`BLIND`) passing a predicate-colliding `params`
/// binding MUST receive `Denied` (NOT `question_step.invalid_param`), so
/// unauthorized callers cannot probe hidden question filter predicates.
#[test]
#[allow(
    clippy::indexing_slicing,
    reason = "integration test fixture and assertions"
)]
fn unauthorized_starter_denied_before_param_collision_check() {
    let cell = QuestionCell::open(true, false);
    cell.install_order_line_question_with_filter(
        60_000,
        None,
        Some(json!([{
            "path": { "property": "status" },
            "operator": "eq",
            "value": "promised"
        }])),
    );
    cell.install_guard_flow_with_params(
        "{status: 'cancelled'}",
        json!({
            "type": "object",
            "additionalProperties": false,
            "required": ["status"],
            "properties": { "status": { "type": "string" } }
        }),
    );
    cell.sync_erpnext(T0);

    let (status, blind_run) = cell.call_at(
        "POST",
        "/v1/runs",
        SCOPE,
        BLIND,
        &json!({ "flow": GUARD_FLOW_ID, "runId": "q-param-pred-blind-1" }).to_string(),
        T0_SECS.saturating_add(5),
    );
    assert_eq!(status, 201, "{blind_run}");
    assert_eq!(
        blind_run["state"],
        json!("failed_denied"),
        "unauthorized starter must receive Denied before param-collision checks: {blind_run}"
    );
    let (_, blind_obj) = cell.call(
        "GET",
        "/v1/objects/ops.QuestionGuardRun/q-param-pred-blind-1",
        BLIND,
        "",
    );
    assert_eq!(
        blind_obj["values"]["slots"]["failure"],
        json!({ "_tag": "Denied" }),
        "{blind_obj}"
    );
}

/// Positive (Finding 6 — durable timer wake path): a flow that sleeps on a
/// durable timer and then performs `norn.question@1` -> routes -> commits
/// `constitution.melt.convert` completes purely from the timer/alarm wake
/// (`run_due_with` under the recorded starter) with ZERO HTTP retry.
#[test]
#[allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "integration test fixture and assertions"
)]
fn timer_driven_question_to_action_flow_completes_on_wake_without_http_retry() {
    let cell = QuestionCell::open(true, false);
    cell.install_order_line_question(60_000, None);
    cell.install_timer_question_guard_flow();
    cell.sync_erpnext(T0);

    let start_s = T0_SECS.saturating_add(5);
    let (status, started) = cell.call_at(
        "POST",
        "/v1/runs",
        SCOPE,
        ADMIN,
        &json!({ "flow": TIMER_FLOW_ID, "runId": "q-timer-1" }).to_string(),
        start_s,
    );
    assert_eq!(status, 201, "{started}");
    assert_eq!(started["state"], json!("sleeping_wait_sync"), "{started}");
    assert_eq!(started["terminal"], json!(false));
    assert_eq!(cell.melt_status(), 404);
    assert_eq!(cell.caller.current(), None);

    let due = next_due(&cell.host).expect("next_due").expect("timer due");
    assert_eq!(due, start_s.saturating_mul(1_000).saturating_add(10_000));

    // Advance clock to the timer deadline and run ONLY the background alarm
    // wake path (zero HTTP retry!).
    let work = cell.run_due(due);
    assert_eq!(work.timers, 1, "{work:#?}");
    assert!(
        work.steps >= 1,
        "question step must dispatch on wake: {work:#?}"
    );
    assert!(work.failed.is_empty(), "{work:#?}");
    assert_eq!(work.next, None, "{work:#?}");
    assert_eq!(cell.caller.current(), None);

    // Downstream action committed and run completed purely from alarm wake.
    assert_eq!(cell.melt_status(), 200);
    let (status, run_doc) = cell.call("GET", "/v1/runs/q-timer-1", ADMIN, "");
    assert_eq!(status, 200, "{run_doc}");
    assert_eq!(run_doc["state"], json!("completed"), "{run_doc}");
    assert_eq!(run_doc["terminal"], json!(true));

    let (status, run_obj) = cell.call(
        "GET",
        "/v1/objects/ops.TimerQuestionGuardRun/q-timer-1",
        ADMIN,
        "",
    );
    assert_eq!(status, 200, "{run_obj}");
    assert_eq!(
        run_obj["values"]["slots"]["result"]["outcome"],
        json!("converted"),
        "{run_obj}"
    );
    assert!(
        !run_obj["values"]["slots"]["result"]["queryPin"]
            .as_str()
            .unwrap_or_default()
            .is_empty(),
        "Answered queryPin must be populated after timer wake: {run_obj}"
    );
}

#[allow(
    clippy::expect_used,
    reason = "integration test fixture and assertions"
)]
fn assert_transitive_export_denied(cell: &QuestionCell, label: &str, auth: Option<&str>) {
    let export_query = ExportQuery {
        org_id: Some("org_demo".to_owned()),
        environment_id: Some("dev".to_owned()),
        columns: "status".to_owned(),
        format: Some("jsonl".to_owned()),
    };
    let _req = norn_cell_do::principal::RequestScope::new(&cell.principals);
    let actor =
        norn_cell_do::principal::PrincipalResolver::resolve(&cell.principals, auth, T0_SECS);
    let err = export_objects(
        &cell.host,
        &export_query,
        actor.as_deref(),
        "ops.TransitiveGuardRun",
        &TestObjectAccess,
        &PanicTransport,
    )
    .expect_err("unauthorized transitive export must refuse");
    assert_eq!(
        err.status, 403,
        "{label} transitive export must fail with 403: {err:?}"
    );
}

#[allow(
    clippy::expect_used,
    reason = "integration test fixture and assertions"
)]
fn transitive_question_rows(cell: &QuestionCell, auth: Option<&str>) -> usize {
    let rt = build_run_question_runtime("ops.TransitiveGuardRun");
    let scope_q = ScopeQuery {
        org_id: Some("org_demo".to_owned()),
        environment_id: Some("dev".to_owned()),
    };
    let _req = norn_cell_do::principal::RequestScope::new(&cell.principals);
    let actor =
        norn_cell_do::principal::PrincipalResolver::resolve(&cell.principals, auth, T0_SECS);
    let ans = get_answer(
        &cell.host,
        &scope_q,
        actor.as_deref(),
        "test.run_count",
        &rt,
    )
    .expect("question answer");
    match ans.as_answer() {
        norn_api::question_routes::QuestionAnswer::Live(res) => res.rows.len(),
        norn_api::question_routes::QuestionAnswer::Historical(h) => h.result.rows.len(),
    }
}

/// Finding 2 (Transitive inherited grants, Population + Values):
/// Run A reads restricted source type `canon.OrderLine`, Run B's
/// `norn.question@1` reads Run A (`ops.QuestionGuardRun`), and a reader with
/// Run A + Run B permissions but WITHOUT `canon.OrderLine` clearance (`BLIND`
/// and `PARTIAL`) is denied when reading Run B via object get/list/history,
/// `GET /v1/runs/{id}`, export, and question-over-Run.
#[test]
#[allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    reason = "integration test fixture and assertions"
)]
fn transitive_run_b_reading_run_a_inherits_secret_clearance() {
    let cell = QuestionCell::open(true, false);
    cell.install_order_line_question(60_000, None);
    cell.install_measurable_guard_flow();
    cell.install_run_a_question();
    cell.install_transitive_flow();
    cell.sync_erpnext(T0);

    let (status, first_run) = cell.call_at(
        "POST",
        "/v1/runs",
        SCOPE,
        ADMIN,
        &json!({ "flow": GUARD_FLOW_ID, "runId": "q-trans-a" }).to_string(),
        T0_SECS.saturating_add(5),
    );
    assert_eq!(status, 201, "{first_run}");
    assert_eq!(first_run["state"], json!("completed"), "{first_run}");

    let (status, second_run) = cell.call_at(
        "POST",
        "/v1/runs",
        SCOPE,
        ADMIN,
        &json!({ "flow": TRANSITIVE_FLOW_ID, "runId": "q-trans-b" }).to_string(),
        T0_SECS.saturating_add(6),
    );
    assert_eq!(status, 201, "{second_run}");
    assert_eq!(second_run["state"], json!("completed"), "{second_run}");

    let (status, admin_obj) = cell.call(
        "GET",
        "/v1/objects/ops.TransitiveGuardRun/q-trans-b",
        ADMIN,
        "",
    );
    assert_eq!(status, 200, "{admin_obj}");
    let (status, admin_run) = cell.call("GET", "/v1/runs/q-trans-b", ADMIN, "");
    assert_eq!(status, 200, "{admin_run}");

    let (status, blind_obj) = cell.call(
        "GET",
        "/v1/objects/ops.TransitiveGuardRun/q-trans-b",
        BLIND,
        "",
    );
    assert_eq!(status, 404, "BLIND must not read Run B object: {blind_obj}");
    let (status, blind_list) = cell.call("GET", "/v1/objects/ops.TransitiveGuardRun", BLIND, "");
    assert_eq!(status, 200, "{blind_list}");
    assert!(
        !blind_list["records"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["id"] == "q-trans-b"),
        "BLIND must not see Run B in list: {blind_list}"
    );
    let (status, blind_history) = cell.call(
        "GET",
        "/v1/objects/ops.TransitiveGuardRun/q-trans-b/history",
        BLIND,
        "",
    );
    assert_eq!(
        status, 404,
        "BLIND must not read Run B history: {blind_history}"
    );
    let (status, blind_run) = cell.call("GET", "/v1/runs/q-trans-b", BLIND, "");
    assert_eq!(status, 404, "BLIND must not read Run B: {blind_run}");

    let (status, partial_obj) = cell.call(
        "GET",
        "/v1/objects/ops.TransitiveGuardRun/q-trans-b",
        PARTIAL,
        "",
    );
    assert_eq!(status, 200, "{partial_obj}");
    assert_eq!(partial_obj["withheld"], json!(true), "{partial_obj}");
    assert!(partial_obj["values"].is_null(), "{partial_obj}");
    let (status, partial_run) = cell.call("GET", "/v1/runs/q-trans-b", PARTIAL, "");
    assert_eq!(status, 404, "PARTIAL must not read Run B: {partial_run}");

    assert_transitive_export_denied(&cell, "BLIND", BLIND);
    assert_transitive_export_denied(&cell, "PARTIAL", PARTIAL);
    assert_eq!(transitive_question_rows(&cell, ADMIN), 1);
    assert_eq!(transitive_question_rows(&cell, BLIND), 0);
    assert_eq!(transitive_question_rows(&cell, PARTIAL), 0);
}

/// Finding 2 (Transitive inherited grants, `Sources`): when Run A
/// settles `StaleSource` (requiring `Sources`) and Run B's `norn.question@1`
/// reads Run A, Run B transitively inherits `requires_sources = true`, denying
/// `MEMBER` (who lacks `Sources`) on object read, `GET /v1/runs/{id}`, and
/// export.
#[test]
#[allow(
    clippy::indexing_slicing,
    reason = "integration test fixture and assertions"
)]
fn transitive_run_b_reading_stale_run_a_inherits_sources_clearance() {
    let cell = QuestionCell::open(true, false);
    cell.install_order_line_question(60_000, None);
    cell.install_guard_flow_storing_stale_failure(true);
    cell.install_run_a_question();
    cell.install_transitive_flow();

    let (status, first_run) = cell.call_at(
        "POST",
        "/v1/runs",
        SCOPE,
        ADMIN,
        &json!({ "flow": GUARD_FLOW_ID, "runId": "q-trans-stale-a" }).to_string(),
        T0_SECS.saturating_add(5),
    );
    assert_eq!(status, 201, "{first_run}");
    assert_eq!(first_run["state"], json!("failed_refused"), "{first_run}");

    let (status, second_run) = cell.call_at(
        "POST",
        "/v1/runs",
        SCOPE,
        ADMIN,
        &json!({ "flow": TRANSITIVE_FLOW_ID, "runId": "q-trans-stale-b" }).to_string(),
        T0_SECS.saturating_add(6),
    );
    assert_eq!(status, 201, "{second_run}");
    assert_eq!(second_run["state"], json!("completed"), "{second_run}");

    let (status, member_obj) = cell.call(
        "GET",
        "/v1/objects/ops.TransitiveGuardRun/q-trans-stale-b",
        MEMBER,
        "",
    );
    assert_eq!(
        status, 404,
        "MEMBER without Sources must be denied Run B object: {member_obj}"
    );
    let (status, member_run) = cell.call("GET", "/v1/runs/q-trans-stale-b", MEMBER, "");
    assert_eq!(
        status, 404,
        "MEMBER without Sources must be denied GET /v1/runs/{{id}}: {member_run}"
    );
    assert_transitive_export_denied(&cell, "MEMBER", MEMBER);
}

/// Finding 3 (`ALL_MEMBERS` row-access parity on `GET /v1/runs/{id}`
/// and exact `POST /v1/runs` retries): a caller (`ROW_BLIND`) holding
/// collection access on `canon.OrderLine` and full Run permissions, but denied
/// `ALL_MEMBERS`/row access on `canon.OrderLine`, is refused on `GET /v1/runs/{id}`,
/// exact `POST /v1/runs` retry (`409 run.exists`, never `200`), and object get.
#[test]
#[allow(
    clippy::indexing_slicing,
    reason = "integration test fixture and assertions"
)]
fn run_routes_and_start_retries_enforce_all_members_row_gate() {
    let cell = QuestionCell::open(true, false);
    cell.install_order_line_question(60_000, None);
    cell.install_guard_flow(None);
    cell.sync_erpnext(T0);

    let start_body = json!({ "flow": GUARD_FLOW_ID, "runId": "q-row-gate-1" }).to_string();
    let (status, run) = cell.call_at(
        "POST",
        "/v1/runs",
        SCOPE,
        ADMIN,
        &start_body,
        T0_SECS.saturating_add(5),
    );
    assert_eq!(status, 201, "{run}");
    assert_eq!(run["state"], json!("completed"), "{run}");

    // ADMIN sees the run on GET and exact retry.
    let (status, admin_get) = cell.call("GET", "/v1/runs/q-row-gate-1", ADMIN, "");
    assert_eq!(status, 200, "{admin_get}");
    let (status, admin_retry) = cell.call_at(
        "POST",
        "/v1/runs",
        SCOPE,
        ADMIN,
        &start_body,
        T0_SECS.saturating_add(6),
    );
    assert_eq!(status, 200, "{admin_retry}");

    // ROW_BLIND has collection access on canon.OrderLine but NO ALL_MEMBERS row access.
    let (status, row_blind_get) = cell.call("GET", "/v1/runs/q-row-gate-1", ROW_BLIND, "");
    assert_eq!(
        status, 404,
        "ROW_BLIND must be denied GET /v1/runs/{{id}}: {row_blind_get}"
    );
    let (status, row_blind_retry) = cell.call_at(
        "POST",
        "/v1/runs",
        SCOPE,
        ROW_BLIND,
        &start_body,
        T0_SECS.saturating_add(6),
    );
    assert_eq!(
        status, 409,
        "ROW_BLIND exact start_run retry must not leak run state: {row_blind_retry}"
    );
    let (status, row_blind_obj) = cell.call(
        "GET",
        "/v1/objects/ops.QuestionGuardRun/q-row-gate-1",
        ROW_BLIND,
        "",
    );
    assert_eq!(
        status, 404,
        "ROW_BLIND must be denied object read: {row_blind_obj}"
    );
}

#[test]
#[allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    reason = "integration test fixture and assertions"
)]
fn row_conditional_policy_denied_on_persisted_run_and_inherited_object_reads() {
    let cell = QuestionCell::open(true, false);
    cell.install_order_line_question(60_000, None);
    cell.install_guard_flow(None);
    cell.sync_erpnext(T0);

    let start_body = json!({ "flow": GUARD_FLOW_ID, "runId": "q-row-cond-1" }).to_string();
    let (status, run) = cell.call_at(
        "POST",
        "/v1/runs",
        SCOPE,
        ADMIN,
        &start_body,
        T0_SECS.saturating_add(5),
    );
    assert_eq!(status, 201, "{run}");
    assert_eq!(run["state"], json!("completed"), "{run}");

    // Uniform-policy MEMBER reads the persisted Run and Run object cleanly.
    let (status, member_run) = cell.call("GET", "/v1/runs/q-row-cond-1", MEMBER, "");
    assert_eq!(status, 200, "{member_run}");
    let (status, member_obj) = cell.call(
        "GET",
        "/v1/objects/ops.QuestionGuardRun/q-row-cond-1",
        MEMBER,
        "",
    );
    assert_eq!(status, 200, "{member_obj}");

    // ROW_CONDITIONAL permits collection + synthetic ALL_MEMBERS in read(),
    // but read_unconditional() is false on canon.OrderLine -> denied everywhere.
    let (status, cond_run) = cell.call("GET", "/v1/runs/q-row-cond-1", ROW_CONDITIONAL, "");
    assert_eq!(
        status, 404,
        "ROW_CONDITIONAL must be denied GET /v1/runs/{{id}}: {cond_run}"
    );
    let (status, cond_retry) = cell.call_at(
        "POST",
        "/v1/runs",
        SCOPE,
        ROW_CONDITIONAL,
        &start_body,
        T0_SECS.saturating_add(6),
    );
    assert_eq!(
        status, 409,
        "ROW_CONDITIONAL exact retry must not leak run state: {cond_retry}"
    );
    let (status, cond_obj) = cell.call(
        "GET",
        "/v1/objects/ops.QuestionGuardRun/q-row-cond-1",
        ROW_CONDITIONAL,
        "",
    );
    assert_eq!(
        status, 404,
        "ROW_CONDITIONAL must be denied object get: {cond_obj}"
    );
    let (status, cond_history) = cell.call(
        "GET",
        "/v1/objects/ops.QuestionGuardRun/q-row-cond-1/history",
        ROW_CONDITIONAL,
        "",
    );
    assert_eq!(
        status, 404,
        "ROW_CONDITIONAL must be denied object history: {cond_history}"
    );
    let (status, cond_list) = cell.call(
        "GET",
        "/v1/objects/ops.QuestionGuardRun",
        ROW_CONDITIONAL,
        "",
    );
    assert_eq!(status, 200, "{cond_list}");
    assert!(
        !cond_list["records"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["id"] == "q-row-cond-1"),
        "ROW_CONDITIONAL must not see question-bearing run in list: {cond_list}"
    );
}

#[allow(
    clippy::expect_used,
    reason = "integration test fixture and assertions"
)]
fn commit_bound_connection(store: &mut CellStore<NativeEngine>, scope: &CellScope) {
    store
        .commit(&CommitBatch {
            world: MAIN_WORLD.into(),
            scope: scope.key(),
            logical_time: T0,
            writes: vec![FactWriteRow::Put {
                object_type: "source.Connection".into(),
                key: "erpnext.bound".into(),
                values: BTreeMap::from([
                    ("id".into(), RuntimeValue::from("erpnext.bound")),
                    ("system".into(), RuntimeValue::from("erpnext")),
                    ("label".into(), RuntimeValue::from("Bound ERPNext")),
                    (
                        "target".into(),
                        RuntimeValue::from("http://erpnext.example:8000"),
                    ),
                    ("auth".into(), RuntimeValue::from("api_key")),
                    ("status".into(), RuntimeValue::from("ok")),
                    (
                        "last_sync_started_at".into(),
                        RuntimeValue::from("2026-08-06T12:00:00Z"),
                    ),
                    ("last_sync_ended_at".into(), RuntimeValue::Null),
                    ("last_trigger".into(), RuntimeValue::from("manual")),
                    ("watermark".into(), RuntimeValue::from("{}")),
                    ("rows_read".into(), RuntimeValue::from(0_i64)),
                    ("rows_landed".into(), RuntimeValue::from(0_i64)),
                    ("rows_quarantined".into(), RuntimeValue::from(0_i64)),
                    ("quarantine_reasons".into(), RuntimeValue::from("{}")),
                    ("last_error_code".into(), RuntimeValue::Null),
                    ("last_error_message".into(), RuntimeValue::Null),
                    (
                        "connector_id".into(),
                        RuntimeValue::from("erpnext.bound.connector"),
                    ),
                    (
                        "source_schema_id".into(),
                        RuntimeValue::from("erpnext.rest.source"),
                    ),
                    (
                        "mapping_id".into(),
                        RuntimeValue::from("erpnext.rest.mapping"),
                    ),
                ]),
            }],
            ..CommitBatch::default()
        })
        .expect("commit bound source.Connection");
}

/// Finding 5 (`STEP-PIN-1` persisted `source.Connection` binding via
/// `mapping_id`/`connector_id`): upgrading a connector artifact bound solely
/// through a persisted `source.Connection` record's `mapping_id`/`connector_id`
/// fields drifts an in-flight `norn.question@1` step with
/// `question_step.definition_changed`.
#[test]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "integration test fixture and assertions"
)]
fn source_connection_bound_connector_upgrade_drifts_in_flight_question_step() {
    let mut extra_conn: ArtifactEnvelope =
        load_artifact("fixtures/packs/erpnext-rest/artifacts/erpnext.rest.connector.json");
    extra_conn.artifact_id = "erpnext.bound.connector".to_owned();
    extra_conn.name = "Bound connector".to_owned();
    extra_conn.dependencies.clear();
    let mut payload_json =
        serde_json::to_value(extra_conn.payload.to_json_value()).expect("payload json");
    payload_json["extensions"] = json!({});
    payload_json["mappings"] = json!([]);
    extra_conn.payload = norn_ir::ArtifactPayload::from_kind_json(
        &extra_conn.kind(),
        serde_json::from_value(payload_json).expect("rewritten connector json"),
    )
    .expect("rewritten connector payload");

    let cell = QuestionCell::open_with(
        true,
        false,
        None,
        std::slice::from_ref(&extra_conn),
        Some(&commit_bound_connection),
    );
    cell.install_order_line_question(60_000, None);
    cell.install_decide_then_question_flow();
    cell.sync_erpnext(T0);

    let (status, opened) = cell.call_at(
        "POST",
        "/v1/runs",
        SCOPE,
        MEMBER,
        &json!({ "flow": DECIDE_FLOW_ID, "runId": "q-conn-drift-1" }).to_string(),
        T0_SECS.saturating_add(5),
    );
    assert_eq!(status, 201, "{opened}");
    assert_eq!(opened["state"], json!("awaiting_perform_ask_review"));

    // Upgrade ONLY the connector bound via `source.Connection.mapping_id`/`connector_id`.
    cell.upgrade_artifact_version("erpnext.bound.connector", "0.1.1");

    let pending = format!("{SCOPE}&state=pending");
    let (_, page) = cell.call_at(
        "GET",
        "/v1/decisions",
        &pending,
        ADMIN,
        "",
        T0_SECS.saturating_add(6),
    );
    assert_eq!(page["total"], json!(1), "{page}");
    let decision_id = page["items"][0]["id"].as_str().unwrap().to_owned();

    let (status, decided) = cell.call_at(
        "POST",
        &format!("/v1/decisions/{decision_id}:decide"),
        SCOPE,
        ADMIN,
        &json!({ "choice": "approve", "idempotencyKey": "k-conn-drift" }).to_string(),
        T0_SECS.saturating_add(6),
    );
    assert_eq!(status, 200, "{decided}");
    assert_eq!(
        decided["run"]["state"],
        json!("failed_refused"),
        "{decided}"
    );
    assert_eq!(cell.melt_status(), 404);
    let (_, run_obj) = cell.call(
        "GET",
        "/v1/objects/ops.DecideThenQuestionRun/q-conn-drift-1",
        ADMIN,
        "",
    );
    assert_eq!(
        run_obj["values"]["slots"]["failure"],
        json!({ "_tag": "Refused", "code": question_step_codes::DEFINITION_CHANGED }),
        "{run_obj}"
    );
}

const TWO_ERPNEXT_CONNS: &str = r#"[
  {"id": "erpnext.rest", "system": "erpnext", "label": "ERPNext Primary",
   "connector": "erpnext.rest.connector", "mapping": "erpnext.rest.mapping",
   "instance": "primary", "baseUrl": "http://erpnext.example:8000",
   "orgId": "org_demo", "environmentId": "dev", "secretRefs": ["erpnext_rest_token"]},
  {"id": "erpnext.secondary", "system": "erpnext", "label": "ERPNext Secondary",
   "connector": "erpnext.rest.connector", "mapping": "erpnext.rest.mapping",
   "instance": "secondary", "baseUrl": "http://erpnext.example:8000",
   "orgId": "org_demo", "environmentId": "dev", "secretRefs": ["erpnext_rest_token"]}
]"#;

#[allow(
    clippy::unwrap_used,
    reason = "integration test fixture and assertions"
)]
fn serve_cell(
    tenant: &mut Tenant<NativeEngine>,
    connect: &mut Connect,
    principals: &FixturePrincipals,
    method: &str,
    path: &str,
    body: &str,
    now_ms: u64,
) -> Response {
    let now_secs = now_ms.checked_div(1_000).unwrap();
    match tenant.serve(
        Some(connect),
        principals,
        &server::Request {
            method,
            path,
            query: SCOPE,
            authorization: ADMIN,
            now: now_secs,
            body,
        },
        now_ms,
    ) {
        Served::Cell(resp) => resp,
        Served::Connect(_) => Response {
            status: 500,
            body: "unexpected connect response".to_owned(),
        },
    }
}

/// Finding 6 (Hosted `Tenant::run_due` parity with HTTP configured
/// sources): a hosted `Tenant` with a synced primary connection and an unsynced
/// secondary configured connection (`Connect`) waking a sleeping timer flow via
/// `Tenant::run_due(Some(&connect), due)` must settle the `norn.question@1`
/// step as `StaleSource` (withholding the downstream action), matching HTTP.
#[test]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "integration test fixture and assertions"
)]
fn hosted_tenant_run_due_enforces_configured_unsynced_connection() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = dir.path().join("cell.sqlite");
    let scope = CellScope {
        org_id: "org_demo".into(),
        environment_id: "dev".into(),
    };
    {
        let seed = QuestionCell::open_with(true, false, Some(&db), &[], None);
        seed.install_order_line_question(60_000, None);
        seed.install_timer_question_guard_flow();
        seed.sync_erpnext(T0);
    }

    let mut tenant = Tenant::open(
        scope.clone(),
        &DEMO_GRANTS,
        Box::new(move || {
            NativeEngine::open(&db, StoreOptions::default()).map_err(|e| e.to_string())
        }),
        Some(&[7; 32]),
    )
    .expect("tenant open");
    let principals = FixturePrincipals::new(TEST_FIXTURES, tenant.caller());
    let vars = json!({
        "NORN_SECRET_ERPNEXT_REST_TOKEN": "key:secret",
        "NORN_SOURCE_ALLOWED_HOSTS": SANDBOX_HOSTS,
    })
    .to_string();
    let mut connect = Connect::new(&scope, TWO_ERPNEXT_CONNS, &vars).expect("connect");

    let start_ms = T0_SECS.saturating_add(5).saturating_mul(1_000);
    let start_body = json!({ "flow": TIMER_FLOW_ID, "runId": "q-tenant-wake-1" }).to_string();
    let started_resp = serve_cell(
        &mut tenant,
        &mut connect,
        &principals,
        "POST",
        "/v1/runs",
        &start_body,
        start_ms,
    );
    assert_eq!(started_resp.status, 201, "{}", started_resp.body);
    let started: Value = serde_json::from_str(&started_resp.body).unwrap();
    assert_eq!(started["state"], json!("sleeping_wait_sync"), "{started}");

    let due = tenant.next_due().expect("next_due").expect("timer due");
    let work = tenant.run_due(Some(&connect), due).expect("tenant run_due");
    assert_eq!(work.timers, 1, "{work:#?}");
    assert!(work.steps >= 1, "{work:#?}");
    assert!(work.failed.is_empty(), "{work:#?}");

    let obj_resp = serve_cell(
        &mut tenant,
        &mut connect,
        &principals,
        "GET",
        "/v1/objects/ops.TimerQuestionGuardRun/q-tenant-wake-1",
        "",
        due,
    );
    assert_eq!(obj_resp.status, 200, "{}", obj_resp.body);
    let run_obj: Value = serde_json::from_str(&obj_resp.body).unwrap();
    assert_eq!(
        run_obj["values"]["slots"]["result"]["outcome"],
        json!("withheld_stale"),
        "hosted Tenant::run_due must see configured unsynced secondary connection and settle StaleSource: {run_obj}"
    );

    let melt_resp = serve_cell(
        &mut tenant,
        &mut connect,
        &principals,
        "GET",
        "/v1/objects/constitution.Melt/melt-7",
        "",
        due,
    );
    assert_eq!(
        melt_resp.status, 404,
        "downstream action must be withheld when configured secondary connection is unsynced"
    );
}

struct MockProfileTransport {
    schema_pin: String,
}

#[allow(
    clippy::unwrap_used,
    reason = "integration test fixture and assertions"
)]
impl Transport for MockProfileTransport {
    fn capabilities(&self) -> EngineCapabilities {
        EngineCapabilities::of(AnalyticalEngineId::DuckDb)
    }

    fn resumed(&self) -> Option<EngineAnswer> {
        None
    }

    fn call(&self, call: &EngineCall) -> Option<EngineAnswer> {
        let body = match call.op.as_str() {
            "frontier" => serde_json::to_string(&FrontierResponse { frontier: u64::MAX }).unwrap(),
            "profile" => {
                let req: ProfileRequest = serde_json::from_str(&call.body).unwrap();
                let snapshot = match req.source {
                    Source::Mirror {
                        world,
                        table,
                        frontier,
                        scope,
                        ..
                    } => ReadSnapshot::Mirror {
                        world,
                        table,
                        frontier,
                        scope,
                        model_pin: req.model_pin,
                        schema_pin: self.schema_pin.clone(),
                    },
                    Source::Dataset { .. } => return None,
                };
                serde_json::to_string(&ProfileResponse {
                    rows: 1,
                    quarantined: 0,
                    columns: Vec::new(),
                    provenance: SnapshotProvenance {
                        engine: AnalyticalEngineId::DuckDb,
                        tenant: req.tenant,
                        snapshot,
                        freshness: Freshness::Exact,
                    },
                })
                .unwrap()
            }
            _ => return None,
        };
        Some(EngineAnswer {
            op: call.op.clone(),
            digest: call.digest.clone(),
            status: 200,
            body,
        })
    }
}

fn call_profile(
    cell: &QuestionCell,
    object_type: &str,
    auth: Option<&str>,
    transport: &dyn Transport,
) -> Result<norn_api::object_profile::NornObjectProfile, Refusal> {
    let scope_q = ScopeQuery {
        org_id: Some("org_demo".to_owned()),
        environment_id: Some("dev".to_owned()),
    };
    let _req = norn_cell_do::principal::RequestScope::new(&cell.principals);
    let actor =
        norn_cell_do::principal::PrincipalResolver::resolve(&cell.principals, auth, T0_SECS);
    profile_objects(
        &cell.host,
        &scope_q,
        actor.as_deref(),
        object_type,
        &TestObjectAccess,
        transport,
    )
}

fn call_export(cell: &QuestionCell, object_type: &str, auth: Option<&str>) -> Result<(), Refusal> {
    let export_query = ExportQuery {
        org_id: Some("org_demo".to_owned()),
        environment_id: Some("dev".to_owned()),
        columns: "status".to_owned(),
        format: Some("jsonl".to_owned()),
    };
    let _req = norn_cell_do::principal::RequestScope::new(&cell.principals);
    let actor =
        norn_cell_do::principal::PrincipalResolver::resolve(&cell.principals, auth, T0_SECS);
    export_objects(
        &cell.host,
        &export_query,
        actor.as_deref(),
        object_type,
        &TestObjectAccess,
        &PanicTransport,
    )
}

#[test]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "integration test fixture and assertions"
)]
fn transform_reads_and_analytical_profile_enforce_inherited_question_clearance() {
    let cell = QuestionCell::open(true, false);
    cell.install_order_line_question(60_000, None);
    cell.install_guard_flow(None);
    cell.sync_erpnext(T0);

    let (status, run) = cell.call_at(
        "POST",
        "/v1/runs",
        SCOPE,
        ADMIN,
        &json!({ "flow": GUARD_FLOW_ID, "runId": "q-tf-prof-1" }).to_string(),
        T0_SECS.saturating_add(5),
    );
    assert_eq!(status, 201, "{run}");
    assert_eq!(run["state"], json!("completed"), "{run}");

    let compile_body = json!({
        "id": "ops.run_summary",
        "title": "Run summary",
        "version": "0.1.0",
        "sql": "SELECT r.run_id AS run_id, r.status AS status FROM \"ops.QuestionGuardRun\" r"
    });
    let (status, compiled) = cell.call(
        "POST",
        "/v1/transforms:compile",
        ADMIN,
        &compile_body.to_string(),
    );
    assert_eq!(status, 200, "{compiled}");
    assert_eq!(compiled["admitted"], json!(true), "{compiled}");
    let transform_artifact: ArtifactEnvelope =
        serde_json::from_value(compiled["artifact"].clone()).expect("transform artifact");
    cell.host
        .install_artifacts(
            std::slice::from_ref(&transform_artifact),
            T0.saturating_add(5_500),
        )
        .expect("install transform");

    let (blind_tf_status, blind_tf) =
        cell.call("GET", "/v1/transforms/ops.run_summary/rows", BLIND, "");
    assert_eq!(
        blind_tf_status, 403,
        "BLIND must be denied transform reads: {blind_tf}"
    );
    let (partial_tf_status, partial_tf) =
        cell.call("GET", "/v1/transforms/ops.run_summary/rows", PARTIAL, "");
    assert_eq!(
        partial_tf_status, 403,
        "PARTIAL must be denied transform reads: {partial_tf}"
    );
    let (admin_tf_status, admin_tf) =
        cell.call("GET", "/v1/transforms/ops.run_summary/rows", ADMIN, "");
    assert_eq!(admin_tf_status, 200, "{admin_tf}");
    assert_eq!(
        admin_tf["rows"].as_array().unwrap().len(),
        1,
        "ADMIN with inherited clearance must read transform rows: {admin_tf}"
    );

    let blind_prof = call_profile(&cell, "ops.QuestionGuardRun", BLIND, &PanicTransport)
        .expect_err("BLIND analytical profile must deny");
    assert_eq!(blind_prof.status, 403, "{blind_prof:?}");
    let partial_prof = call_profile(&cell, "ops.QuestionGuardRun", PARTIAL, &PanicTransport)
        .expect_err("PARTIAL analytical profile must deny");
    assert_eq!(partial_prof.status, 403, "{partial_prof:?}");

    let schema_pin = cell
        .host
        .analytics_tables()
        .expect("tables")
        .into_iter()
        .find(|t| t.name == "ops.QuestionGuardRun")
        .expect("run table")
        .pin;
    let admin_prof = call_profile(
        &cell,
        "ops.QuestionGuardRun",
        ADMIN,
        &MockProfileTransport { schema_pin },
    )
    .expect("ADMIN analytical profile must succeed");
    assert_eq!(admin_prof.rows, 1);
}

/// Should 3 (`STEP-PIN-1` binding-only drift): changing ONLY the
/// persisted `source.Connection` binding (`connector_id`) while keeping the
/// definitions version and all connector artifact versions unchanged refuses
/// the in-flight `norn.question@1` step with `question_step.definition_changed`.
#[test]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "integration test fixture and assertions"
)]
fn source_connection_binding_only_drift_refuses_in_flight_question_step() {
    let mut alt_conn: ArtifactEnvelope =
        load_artifact("fixtures/packs/erpnext-rest/artifacts/erpnext.rest.connector.json");
    alt_conn.artifact_id = "erpnext.alt.connector".to_owned();
    alt_conn.name = "Alt ERPNext connector".to_owned();

    let cell = QuestionCell::open_with(true, false, None, std::slice::from_ref(&alt_conn), None);
    cell.install_order_line_question(60_000, None);
    cell.install_decide_then_question_flow();
    cell.sync_erpnext(T0);

    let (status, opened) = cell.call_at(
        "POST",
        "/v1/runs",
        SCOPE,
        MEMBER,
        &json!({ "flow": DECIDE_FLOW_ID, "runId": "q-bind-drift-1" }).to_string(),
        T0_SECS.saturating_add(5),
    );
    assert_eq!(status, 201, "{opened}");
    assert_eq!(opened["state"], json!("awaiting_perform_ask_review"));

    let defs_ver_before = cell
        .host
        .active_definitions_version()
        .expect("defs version")
        .expect("installed");
    // Re-bind ONLY the `source.Connection` row (`erpnext.rest.mapping` -> `erpnext.alt.connector`)
    // without touching definitions or connector artifact versions.
    cell.sync_erpnext_with(ERPNEXT_ALT_CONFIG, T0.saturating_add(5_500), true);
    assert_eq!(
        cell.host
            .active_definitions_version()
            .expect("defs version")
            .expect("installed"),
        defs_ver_before,
        "binding-only drift must not bump definitions version"
    );

    let pending = format!("{SCOPE}&state=pending");
    let (_, page) = cell.call_at(
        "GET",
        "/v1/decisions",
        &pending,
        ADMIN,
        "",
        T0_SECS.saturating_add(6),
    );
    assert_eq!(page["total"], json!(1), "{page}");
    let decision_id = page["items"][0]["id"].as_str().unwrap().to_owned();

    let (status, decided) = cell.call_at(
        "POST",
        &format!("/v1/decisions/{decision_id}:decide"),
        SCOPE,
        ADMIN,
        &json!({ "choice": "approve", "idempotencyKey": "k-bind-drift" }).to_string(),
        T0_SECS.saturating_add(6),
    );
    assert_eq!(status, 200, "{decided}");
    assert_eq!(
        decided["run"]["state"],
        json!("failed_refused"),
        "{decided}"
    );
    assert_eq!(cell.melt_status(), 404);
    let (_, run_obj) = cell.call(
        "GET",
        "/v1/objects/ops.DecideThenQuestionRun/q-bind-drift-1",
        ADMIN,
        "",
    );
    assert_eq!(
        run_obj["values"]["slots"]["failure"],
        json!({ "_tag": "Refused", "code": question_step_codes::DEFINITION_CHANGED }),
        "{run_obj}"
    );
}

fn assert_run_point_read(
    cell: &QuestionCell,
    object_type: &str,
    run_id: &str,
    auth: Option<&str>,
    expected: u16,
) {
    assert_eq!(
        cell.call("GET", &format!("/v1/runs/{run_id}"), auth, "").0,
        expected
    );
    assert_eq!(
        cell.call(
            "GET",
            &format!("/v1/objects/{object_type}/{run_id}"),
            auth,
            ""
        )
        .0,
        expected
    );
}

/// Should 4 (Per-run settlement evidence on point reads vs type-wide
/// union on whole-type reads):
/// (a) Transitive Run-reading-Run inheritance still holds on point reads.
/// (b) An already-settled Run A (and a transitive Run T that depended on Run A)
///     remain readable by a caller authorized for Run A's sources (`ORDER_ONLY`)
///     even after a later unrelated Run B of the same type reads an additional
///     restricted source (`canon.Delivery`), while whole-type reads deny.
#[test]
#[allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "integration test fixture and assertions"
)]
fn point_reads_use_persisted_per_run_settlement_evidence_without_later_run_taint() {
    let cell = QuestionCell::open(true, false);
    cell.install_order_line_question(60_000, None);
    cell.install_measurable_guard_flow();
    cell.install_run_a_question();
    cell.install_transitive_flow();
    cell.sync_erpnext(T0);

    let (status, first_run) = cell.call_at(
        "POST",
        "/v1/runs",
        SCOPE,
        ADMIN,
        &json!({ "flow": GUARD_FLOW_ID, "runId": "q-iso-a" }).to_string(),
        T0_SECS.saturating_add(5),
    );
    assert_eq!(status, 201, "{first_run}");
    assert_eq!(first_run["state"], json!("completed"), "{first_run}");

    let (status, transitive_run) = cell.call_at(
        "POST",
        "/v1/runs",
        SCOPE,
        ADMIN,
        &json!({ "flow": TRANSITIVE_FLOW_ID, "runId": "q-iso-trans" }).to_string(),
        T0_SECS.saturating_add(6),
    );
    assert_eq!(status, 201, "{transitive_run}");
    assert_eq!(
        transitive_run["state"],
        json!("completed"),
        "{transitive_run}"
    );

    // Update the question to read a second restricted source (`canon.Delivery`)
    // and run a later unrelated Run B of the SAME `ops.QuestionGuardRun` type.
    cell.install_delivery_question(1);
    let (status, later_run) = cell.call_at(
        "POST",
        "/v1/runs",
        SCOPE,
        ADMIN,
        &json!({ "flow": GUARD_FLOW_ID, "runId": "q-iso-b" }).to_string(),
        T0_SECS.saturating_add(7),
    );
    assert_eq!(status, 201, "{later_run}");

    // (a) Transitive inheritance still denies BLIND on Run T point reads.
    assert_run_point_read(&cell, "ops.TransitiveGuardRun", "q-iso-trans", BLIND, 404);

    // (b) ORDER_ONLY is denied on Run B (`canon.Delivery`) and on whole-type
    // reads over `ops.QuestionGuardRun`, yet still reads Run A and Run T by ID.
    assert_run_point_read(&cell, "ops.QuestionGuardRun", "q-iso-b", ADMIN, 200);
    assert_run_point_read(&cell, "ops.QuestionGuardRun", "q-iso-b", ORDER_ONLY, 404);
    assert_run_point_read(&cell, "ops.QuestionGuardRun", "q-iso-a", ORDER_ONLY, 200);
    assert_run_point_read(
        &cell,
        "ops.TransitiveGuardRun",
        "q-iso-trans",
        ORDER_ONLY,
        200,
    );
    assert_eq!(
        call_export(&cell, "ops.QuestionGuardRun", ORDER_ONLY)
            .expect_err("whole-type export must deny ORDER_ONLY")
            .status,
        403
    );
    assert_eq!(
        call_profile(&cell, "ops.QuestionGuardRun", ORDER_ONLY, &PanicTransport)
            .expect_err("whole-type profile must deny ORDER_ONLY")
            .status,
        403
    );
}

#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "linked-time entity fixture"
)]
fn linked_time_artifacts() -> Vec<ArtifactEnvelope> {
    let event: ArtifactEnvelope = serde_json::from_value(json!({
        "irVersion": "0.1",
        "artifactId": "demo.Event.entity",
        "kind": "entity",
        "namespace": "demo",
        "name": "demo.Event",
        "version": "0.1.0",
        "lifecycle": "active",
        "scope": {},
        "dependencies": [],
        "provenance": { "source": "system" },
        "payload": {
            "entityVersion": "2.0",
            "objectType": {
                "name": "demo.Event",
                "properties": [
                    { "id": "occurred_at", "type": { "kind": "timestamp", "timezone": "utc" } }
                ]
            }
        }
    }))
    .expect("event artifact");
    let entry: ArtifactEnvelope = serde_json::from_value(json!({
        "irVersion": "0.1",
        "artifactId": "demo.Entry.entity",
        "kind": "entity",
        "namespace": "demo",
        "name": "demo.Entry",
        "version": "0.1.0",
        "lifecycle": "active",
        "scope": {},
        "dependencies": [{
            "artifactId": "demo.Event.entity",
            "kind": "entity",
            "required": true,
            "version": "0.1.0"
        }],
        "provenance": { "source": "system" },
        "payload": {
            "entityVersion": "2.0",
            "objectType": {
                "name": "demo.Entry",
                "properties": [
                    {
                        "id": "amount",
                        "type": {
                            "kind": "decimal",
                            "scale": 2,
                            "additivity": { "kind": "additive" }
                        }
                    }
                ],
                "links": [
                    {
                        "id": "event",
                        "target": "demo.Event",
                        "cardinality": { "to": "one", "from": "many" }
                    }
                ]
            }
        }
    }))
    .expect("entry artifact");
    vec![event, entry]
}

#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "linked-time pre-commit fixture"
)]
fn commit_linked_time_records(store: &mut CellStore<NativeEngine>, scope: &CellScope) {
    store
        .commit(&CommitBatch {
            world: MAIN_WORLD.into(),
            scope: scope.key(),
            logical_time: T0,
            writes: vec![
                FactWriteRow::Put {
                    object_type: "demo.Event".into(),
                    key: "ev-1".into(),
                    values: BTreeMap::from([(
                        "occurred_at".into(),
                        RuntimeValue::from("2026-08-06T12:00:00Z"),
                    )]),
                },
                FactWriteRow::Put {
                    object_type: "demo.Entry".into(),
                    key: "en-1".into(),
                    values: BTreeMap::from([(
                        "amount".into(),
                        RuntimeValue::Number("25".parse::<Decimal>().unwrap()),
                    )]),
                },
            ],
            links: vec![LinkChange::Add {
                object_type: "demo.Entry".into(),
                link: "event".into(),
                source: "en-1".into(),
                target: "ev-1".into(),
                values: BTreeMap::new(),
                target_type: Some("demo.Event".into()),
            }],
            ..CommitBatch::default()
        })
        .expect("commit linked time records");
}

#[test]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "linked-time target row gate test"
)]
fn linked_time_target_denies_starter_lacking_target_clearance() {
    let extra = linked_time_artifacts();
    let cell = QuestionCell::open_with(
        false,
        false,
        None,
        &extra,
        Some(&commit_linked_time_records),
    );
    let (status, doc) = cell.call("GET", "/v1/questions:metrics", ADMIN, "");
    assert_eq!(status, 200, "{doc}");
    let metric_name = doc["metrics"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| {
            m["objectType"] == json!("demo.Entry")
                && m["expression"] == json!("amount")
                && m["timeLinks"] == json!(["event"])
        })
        .and_then(|m| m["name"].as_str())
        .expect("derived linked-time metric for demo.Entry")
        .to_owned();
    let body = json!({
        "kind": "question",
        "id": QUESTION_ID,
        "payload": {
            "irVersion": "0.1",
            "name": QUESTION_ID,
            "objectSet": "demo.Entry",
            "calendar": "iso_utc",
            "aggregate": [{ "metric": metric_name }],
            "groupBy": [{ "path": { "links": ["event"], "property": "occurred_at" }, "grain": "day" }],
            "window": { "start": "2026-08-01T00:00:00Z", "end": "2026-08-10T00:00:00Z" },
            "freshness": { "kind": "live", "maxAgeMs": 60_000 }
        }
    });
    let (status, installed) =
        cell.call("POST", "/v1/definitions:install", ADMIN, &body.to_string());
    assert_eq!(status, 200, "{installed}");
    cell.install_guard_flow(None);

    for (run_id, starter) in [
        ("q-link-blind", BLIND),
        ("q-link-partial", PARTIAL),
        ("q-link-row-blind", ROW_BLIND),
    ] {
        let (st, run) = cell.call_at(
            "POST",
            "/v1/runs",
            SCOPE,
            starter,
            &json!({ "flow": GUARD_FLOW_ID, "runId": run_id }).to_string(),
            T0_SECS.saturating_add(5),
        );
        assert_eq!(st, 201, "{run}");
        assert_eq!(
            run["state"],
            json!("failed_denied"),
            "{run_id} must settle Denied without linked target clearance: {run}"
        );
    }

    let (st, admin_run) = cell.call_at(
        "POST",
        "/v1/runs",
        SCOPE,
        ADMIN,
        &json!({ "flow": GUARD_FLOW_ID, "runId": "q-link-admin" }).to_string(),
        T0_SECS.saturating_add(6),
    );
    assert_eq!(st, 201, "{admin_run}");
    assert_eq!(admin_run["state"], json!("completed"), "{admin_run}");
}

#[allow(clippy::expect_used, reason = "second connection fixture commit")]
fn commit_second_erpnext_connection_at(db_path: &std::path::Path) {
    use norn_kernel::{
        CellCommit, CellHost as _, FactMutation, FactVersion, FactWrite, LogicalTime,
    };
    let store = open_store_with_active_model(db_path);
    let mut cell = norn_cell::SqliteCell::<
        RuntimeValue,
        norn_kernel::cell_host::JsonObject,
        norn_kernel::cell_host::JsonObject,
        NativeEngine,
    >::new(
        store,
        "org_demo/dev".to_owned(),
        |cmd: &norn_kernel::Command<norn_kernel::cell_host::JsonObject>| cmd.payload.clone(),
    )
    .expect("sqlite cell");
    cell.advance_to(LogicalTime::from_millis(T0.saturating_add(5_500)));
    cell.commit(CellCommit {
        writes: vec![FactWrite {
            key: FactKey::new("source.Connection", "erpnext.rest.second"),
            expected: FactVersion(0),
            mutation: FactMutation::Put {
                values: BTreeMap::from([
                    ("id".into(), RuntimeValue::from("erpnext.rest.second")),
                    ("system".into(), RuntimeValue::from("erpnext")),
                    ("label".into(), RuntimeValue::from("ERPNext Second")),
                    (
                        "target".into(),
                        RuntimeValue::from("http://erpnext.example:8000"),
                    ),
                    ("auth".into(), RuntimeValue::from("api_key")),
                    ("status".into(), RuntimeValue::from("ok")),
                    (
                        "last_sync_started_at".into(),
                        RuntimeValue::from("2026-08-06T12:00:00Z"),
                    ),
                    ("last_sync_ended_at".into(), RuntimeValue::Null),
                    ("last_trigger".into(), RuntimeValue::from("manual")),
                    ("watermark".into(), RuntimeValue::from("{}")),
                    ("rows_read".into(), RuntimeValue::from(0_i64)),
                    ("rows_landed".into(), RuntimeValue::from(0_i64)),
                    ("rows_quarantined".into(), RuntimeValue::from(0_i64)),
                    ("quarantine_reasons".into(), RuntimeValue::from("{}")),
                    ("last_error_code".into(), RuntimeValue::Null),
                    ("last_error_message".into(), RuntimeValue::Null),
                    (
                        "connector_id".into(),
                        RuntimeValue::from("erpnext.rest.connector"),
                    ),
                    (
                        "source_schema_id".into(),
                        RuntimeValue::from("erpnext.rest.source"),
                    ),
                    (
                        "mapping_id".into(),
                        RuntimeValue::from("erpnext.rest.mapping"),
                    ),
                ]),
            },
        }],
        ..CellCommit::empty()
    })
    .expect("commit second connection");
}

/// Major 4a (Second connection to the same connector drifts `STEP-PIN-1`):
/// adding a second `source.Connection` bound to the SAME `(mapping_id, connector_id)`
/// while a flow run is parked refuses the `norn.question@1` step with
/// `question_step.definition_changed`.
#[test]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "second connection drift test"
)]
fn second_connection_to_same_connector_drifts_in_flight_question_step() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = dir.path().join("cell.sqlite");
    {
        let cell = QuestionCell::open_with(true, false, Some(&db), &[], None);
        cell.install_order_line_question(60_000, None);
        cell.install_decide_then_question_flow();
        cell.sync_erpnext(T0);

        let (status, opened) = cell.call_at(
            "POST",
            "/v1/runs",
            SCOPE,
            MEMBER,
            &json!({ "flow": DECIDE_FLOW_ID, "runId": "q-second-conn-1" }).to_string(),
            T0_SECS.saturating_add(5),
        );
        assert_eq!(status, 201, "{opened}");
        assert_eq!(opened["state"], json!("awaiting_perform_ask_review"));
    }

    // Add a second `source.Connection` bound to the EXACT SAME connector + mapping.
    commit_second_erpnext_connection_at(&db);

    let cell = QuestionCell::reopen_at(&db);
    let pending = format!("{SCOPE}&state=pending");
    let (_, page) = cell.call_at(
        "GET",
        "/v1/decisions",
        &pending,
        ADMIN,
        "",
        T0_SECS.saturating_add(6),
    );
    let decision_id = page["items"][0]["id"].as_str().unwrap().to_owned();
    let (status, decided) = cell.call_at(
        "POST",
        &format!("/v1/decisions/{decision_id}:decide"),
        SCOPE,
        ADMIN,
        &json!({ "choice": "approve", "idempotencyKey": "k-second-conn" }).to_string(),
        T0_SECS.saturating_add(6),
    );
    assert_eq!(status, 200, "{decided}");
    assert_eq!(
        decided["run"]["state"],
        json!("failed_refused"),
        "{decided}"
    );
    let (_, run_obj) = cell.call(
        "GET",
        "/v1/objects/ops.DecideThenQuestionRun/q-second-conn-1",
        ADMIN,
        "",
    );
    assert_eq!(
        run_obj["values"]["slots"]["failure"],
        json!({ "_tag": "Refused", "code": question_step_codes::DEFINITION_CHANGED }),
        "{run_obj}"
    );
}

/// Major 4b (Configured-only connection binding change drifts `STEP-PIN-1`):
/// starting a flow under one host-configured `Connect` binding and waking it
/// after adding a configured-only second connection (no persisted `source.Connection`
/// row) refuses the `norn.question@1` step with `question_step.definition_changed`.
#[test]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "configured-only connection drift test"
)]
fn configured_only_connection_binding_change_drifts_in_flight_question_step() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = dir.path().join("cell.sqlite");
    let scope = CellScope {
        org_id: "org_demo".into(),
        environment_id: "dev".into(),
    };
    {
        let seed = QuestionCell::open_with(true, false, Some(&db), &[], None);
        seed.install_order_line_question(60_000, None);
        seed.install_timer_question_guard_flow();
        seed.sync_erpnext(T0);
    }

    let mut tenant = Tenant::open(
        scope.clone(),
        &DEMO_GRANTS,
        Box::new(move || {
            NativeEngine::open(&db, StoreOptions::default()).map_err(|e| e.to_string())
        }),
        Some(&[7; 32]),
    )
    .expect("tenant open");
    let principals = FixturePrincipals::new(TEST_FIXTURES, tenant.caller());
    let vars = json!({
        "NORN_SECRET_ERPNEXT_REST_TOKEN": "key:secret",
        "NORN_SOURCE_ALLOWED_HOSTS": SANDBOX_HOSTS,
    })
    .to_string();
    let mut connect_one = Connect::new(&scope, ERPNEXT_CONFIG, &vars).expect("connect one");
    let connect_two = Connect::new(&scope, TWO_ERPNEXT_CONNS, &vars).expect("connect two");

    let start_ms = T0_SECS.saturating_add(5).saturating_mul(1_000);
    let start_body = json!({ "flow": TIMER_FLOW_ID, "runId": "q-cfg-drift-1" }).to_string();
    let started_resp = serve_cell(
        &mut tenant,
        &mut connect_one,
        &principals,
        "POST",
        "/v1/runs",
        &start_body,
        start_ms,
    );
    assert_eq!(started_resp.status, 201, "{}", started_resp.body);

    let due = tenant.next_due().expect("next_due").expect("timer due");
    let work = tenant.run_due(Some(&connect_two), due).expect("run_due");
    assert_eq!(work.timers, 1, "{work:#?}");
    assert!(work.steps >= 1, "{work:#?}");

    let obj_resp = serve_cell(
        &mut tenant,
        &mut connect_one,
        &principals,
        "GET",
        "/v1/objects/ops.TimerQuestionGuardRun/q-cfg-drift-1",
        "",
        due,
    );
    assert_eq!(obj_resp.status, 200, "{}", obj_resp.body);
    let run_obj: Value = serde_json::from_str(&obj_resp.body).unwrap();
    assert_eq!(
        run_obj["values"]["slots"]["failure"],
        json!({ "_tag": "Refused", "code": question_step_codes::DEFINITION_CHANGED }),
        "configured-only binding change must drift STEP-PIN-1: {run_obj}"
    );
}

#[allow(clippy::expect_used, reason = "base entity fixture")]
fn base_guard_run_entity() -> ArtifactEnvelope {
    serde_json::from_value(json!({
        "irVersion": "0.1",
        "artifactId": "ops.BaseGuardRun.entity",
        "kind": "entity",
        "namespace": "ops",
        "name": "ops.BaseGuardRun",
        "version": "0.1.0",
        "lifecycle": "active",
        "scope": {},
        "dependencies": [],
        "provenance": { "source": "system" },
        "payload": {
            "entityVersion": "2.0",
            "objectType": {
                "name": "ops.BaseGuardRun",
                "properties": [
                    {
                        "id": "audit_tag",
                        "type": { "kind": "text" },
                        "constraints": { "nullable": true }
                    }
                ]
            }
        }
    }))
    .expect("base entity")
}

/// Major 5 (Base-type reads and bulk clearance with a Run subtype):
/// when `ops.QuestionGuardRun` extends `ops.BaseGuardRun`, point reads, list
/// reads, exports, profiles, and transforms over the base type `ops.BaseGuardRun`
/// all inherit the Run subtype's persisted `canon.OrderLine` clearance.
#[test]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "base-type read regression with Run subtype"
)]
fn base_type_reads_and_bulk_clearance_inherit_from_run_subtype() {
    let base_entity = base_guard_run_entity();
    let cell = QuestionCell::open_with(true, false, None, &[base_entity], None);
    cell.install_order_line_question(60_000, None);

    let mut flow_arts: Vec<Value> = serde_json::from_str(QUESTION_GUARD_IR).unwrap();
    flow_arts[0]["payload"]["objectType"]["extends"] = json!("ops.BaseGuardRun");
    flow_arts[0]["dependencies"] = json!([{
        "artifactId": "ops.BaseGuardRun.entity",
        "kind": "entity",
        "required": true,
        "version": "0.1.0"
    }]);
    cell.install_flow(GUARD_FLOW_ID, "Guard a melt with a question", &flow_arts);
    cell.sync_erpnext(T0);

    let (status, run) = cell.call_at(
        "POST",
        "/v1/runs",
        SCOPE,
        ADMIN,
        &json!({ "flow": GUARD_FLOW_ID, "runId": "q-sub-1" }).to_string(),
        T0_SECS.saturating_add(5),
    );
    assert_eq!(status, 201, "{run}");
    assert_eq!(run["state"], json!("completed"), "{run}");

    assert_eq!(
        cell.call("GET", "/v1/objects/ops.BaseGuardRun/q-sub-1", BLIND, "")
            .0,
        404
    );
    let (st, blind_list) = cell.call("GET", "/v1/objects/ops.BaseGuardRun", BLIND, "");
    assert_eq!(st, 200, "{blind_list}");
    assert!(
        blind_list["records"].as_array().unwrap().is_empty(),
        "{blind_list}"
    );
    assert_eq!(
        cell.call("GET", "/v1/objects/ops.BaseGuardRun/q-sub-1", ADMIN, "")
            .0,
        200
    );
    assert_eq!(
        call_export(&cell, "ops.BaseGuardRun", BLIND)
            .expect_err("base-type export must deny BLIND")
            .status,
        403
    );
    assert_eq!(
        call_profile(&cell, "ops.BaseGuardRun", BLIND, &PanicTransport)
            .expect_err("base-type profile must deny BLIND")
            .status,
        403
    );
    let (st, compiled) = cell.call(
        "POST",
        "/v1/transforms:compile",
        ADMIN,
        &json!({
            "id": "ops.base_run_summary",
            "title": "Base run summary",
            "version": "0.1.0",
            "sql": "SELECT r.id AS id FROM \"ops.BaseGuardRun\" r"
        })
        .to_string(),
    );
    assert_eq!(st, 200, "{compiled}");
    assert_eq!(compiled["admitted"], json!(true), "{compiled}");
    let tf_art: ArtifactEnvelope = serde_json::from_value(compiled["artifact"].clone()).unwrap();
    cell.host
        .install_artifacts(std::slice::from_ref(&tf_art), T0.saturating_add(5_500))
        .expect("install base transform");
    assert_eq!(
        cell.call("GET", "/v1/transforms/ops.base_run_summary/rows", BLIND, "")
            .0,
        403
    );
    let (st, admin_tf) = cell.call("GET", "/v1/transforms/ops.base_run_summary/rows", ADMIN, "");
    assert_eq!(st, 200, "{admin_tf}");
    assert_eq!(admin_tf["rows"].as_array().unwrap().len(), 1);
}

/// Major 6 (Decider exact replay Run read gate): a decider eligible to
/// approve `ask_review` (`BLIND_ADMIN`) who lacks inherited clearance on
/// `canon.OrderLine` receives their decision and receipt on an exact replay of
/// `POST /v1/decisions/{id}:decide`, while `run.state` is gated to `null`.
#[test]
#[allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    reason = "decider exact replay Run read gate test"
)]
fn decider_exact_replay_gates_run_state_while_preserving_receipt() {
    let cell = QuestionCell::open(true, false);
    cell.install_order_line_question(60_000, None);
    cell.install_decide_then_question_flow();
    cell.sync_erpnext(T0);

    let (status, opened) = cell.call_at(
        "POST",
        "/v1/runs",
        SCOPE,
        ADMIN,
        &json!({ "flow": DECIDE_FLOW_ID, "runId": "q-replay-gate-1" }).to_string(),
        T0_SECS.saturating_add(5),
    );
    assert_eq!(status, 201, "{opened}");
    assert_eq!(opened["state"], json!("awaiting_perform_ask_review"));

    let pending = format!("{SCOPE}&state=pending");
    let (_, page) = cell.call_at(
        "GET",
        "/v1/decisions",
        &pending,
        BLIND_ADMIN,
        "",
        T0_SECS.saturating_add(6),
    );
    assert_eq!(page["total"], json!(1), "{page}");
    let decision_id = page["items"][0]["id"].as_str().unwrap().to_owned();
    let decide_body = json!({ "choice": "approve", "idempotencyKey": "k-replay-gate" }).to_string();

    let (status, first) = cell.call_at(
        "POST",
        &format!("/v1/decisions/{decision_id}:decide"),
        SCOPE,
        BLIND_ADMIN,
        &decide_body,
        T0_SECS.saturating_add(6),
    );
    assert_eq!(status, 200, "{first}");
    assert_eq!(first["outcome"], json!("decided"), "{first}");
    assert_ne!(first["run"]["state"], json!("completed"), "{first}");

    let (st, admin_run) = cell.call("GET", "/v1/runs/q-replay-gate-1", ADMIN, "");
    assert_eq!(st, 200, "{admin_run}");
    assert_eq!(admin_run["state"], json!("completed"), "{admin_run}");

    let (status, replayed) = cell.call_at(
        "POST",
        &format!("/v1/decisions/{decision_id}:decide"),
        SCOPE,
        BLIND_ADMIN,
        &decide_body,
        T0_SECS.saturating_add(7),
    );
    assert_eq!(status, 200, "{replayed}");
    assert_eq!(replayed["outcome"], json!("replayed"), "{replayed}");
    assert_eq!(replayed["decision"]["id"], json!(decision_id));
    assert_eq!(replayed["decision"]["choice"], json!("approve"));
    assert!(
        replayed["receipt"]["receiptHash"]
            .as_str()
            .is_some_and(|h| !h.is_empty()),
        "decider receipt must be preserved on replay: {replayed}"
    );
    assert!(
        replayed["run"]["state"].is_null(),
        "decider exact replay must gate run.state to null: {replayed}"
    );
}

struct CountingObjectAccess {
    row_checks: std::sync::atomic::AtomicUsize,
}

impl ObjectAccess for CountingObjectAccess {
    fn access(
        &self,
        scope: &CellScope,
        actor: &str,
        capability: ReadCapability,
        object_type: &str,
        row: Option<&ObjectRecord>,
    ) -> Result<norn_kernel::authz::AccessRequest, Refusal> {
        if row.is_some_and(|r| r.id != ALL_MEMBERS) {
            self.row_checks
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
        TestObjectAccess.access(scope, actor, capability, object_type, row)
    }
}

/// Should 7 (Inherited authorization BEFORE scanning in transform read
/// and refresh): denying an unauthorized caller on `get_transform_rows` and
/// `refresh_transform` happens inside the SQLite transaction BEFORE scanning
/// any input rows (`row_checks == 0`).
#[test]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "transform pre-scan inherited authorization test"
)]
fn transform_read_and_refresh_check_inherited_authz_before_scanning_rows() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let cell = QuestionCell::open(true, false);
    cell.install_order_line_question(60_000, None);
    cell.install_guard_flow(None);
    cell.sync_erpnext(T0);

    let (status, run) = cell.call_at(
        "POST",
        "/v1/runs",
        SCOPE,
        ADMIN,
        &json!({ "flow": GUARD_FLOW_ID, "runId": "q-prescan-1" }).to_string(),
        T0_SECS.saturating_add(5),
    );
    assert_eq!(status, 201, "{run}");
    assert_eq!(run["state"], json!("completed"), "{run}");

    let (st, compiled) = cell.call(
        "POST",
        "/v1/transforms:compile",
        ADMIN,
        &json!({
            "id": "ops.run_summary",
            "title": "Run summary",
            "version": "0.1.0",
            "sql": "SELECT r.run_id AS run_id, r.status AS status FROM \"ops.QuestionGuardRun\" r"
        })
        .to_string(),
    );
    assert_eq!(st, 200, "{compiled}");
    let mut tf_val = compiled["artifact"].clone();
    tf_val["payload"]["maintenance"] = json!("materialized");
    tf_val["payload"]["refresh"] = json!({ "policy": "manual" });
    let tf_art: ArtifactEnvelope = serde_json::from_value(tf_val).unwrap();
    cell.host
        .install_artifacts(std::slice::from_ref(&tf_art), T0.saturating_add(5_500))
        .expect("install materialized transform");

    let scope_q = ScopeQuery {
        org_id: Some("org_demo".to_owned()),
        environment_id: Some("dev".to_owned()),
    };
    let now = norn_kernel::LogicalTime::from_millis(T0.saturating_add(10_000));
    let counting = CountingObjectAccess {
        row_checks: AtomicUsize::new(0),
    };
    {
        let _req = norn_cell_do::principal::RequestScope::new(&cell.principals);
        let blind_actor =
            norn_cell_do::principal::PrincipalResolver::resolve(&cell.principals, BLIND, T0_SECS);
        let read_err = norn_api::transform_routes::get_transform_rows(
            &cell.host,
            &scope_q,
            blind_actor.as_deref(),
            "ops.run_summary",
            &norn_api::transform_routes::TransformRowsParams::default(),
            &counting,
            now,
        )
        .expect_err("BLIND transform read must deny");
        assert_eq!(read_err.status, 403);
        let refresh_err = norn_api::transform_routes::refresh_transform(
            &cell.host,
            &scope_q,
            blind_actor.as_deref(),
            "ops.run_summary",
            &counting,
            now,
        )
        .expect_err("BLIND transform refresh must deny");
        assert_eq!(refresh_err.status, 403);
    }
    assert_eq!(
        counting.row_checks.load(Ordering::SeqCst),
        0,
        "inherited authorization must deny BEFORE scanning any input rows"
    );

    let _req = norn_cell_do::principal::RequestScope::new(&cell.principals);
    let admin_actor =
        norn_cell_do::principal::PrincipalResolver::resolve(&cell.principals, ADMIN, T0_SECS);
    norn_api::transform_routes::refresh_transform(
        &cell.host,
        &scope_q,
        admin_actor.as_deref(),
        "ops.run_summary",
        &counting,
        now,
    )
    .expect("ADMIN refresh succeeds");
    assert!(counting.row_checks.load(Ordering::SeqCst) > 0);
}

#[allow(clippy::expect_used, reason = "subtype linked-target fixture")]
fn subtype_linked_order_artifacts() -> Vec<ArtifactEnvelope> {
    let base: ArtifactEnvelope = serde_json::from_value(json!({
        "irVersion": "0.1",
        "artifactId": "demo.BaseOrder.entity",
        "kind": "entity",
        "namespace": "demo",
        "name": "demo.BaseOrder",
        "version": "0.1.0",
        "lifecycle": "active",
        "scope": {},
        "dependencies": [],
        "provenance": { "source": "system" },
        "payload": {
            "entityVersion": "2.0",
            "objectType": {
                "name": "demo.BaseOrder",
                "properties": [
                    {
                        "id": "amount",
                        "type": {
                            "kind": "decimal",
                            "scale": 2,
                            "additivity": { "kind": "additive" }
                        }
                    }
                ],
                "links": [
                    {
                        "id": "parent_order",
                        "target": "demo.TimedOrder",
                        "cardinality": { "to": "one", "from": "many" }
                    }
                ]
            }
        }
    }))
    .expect("base order");
    let timed: ArtifactEnvelope = serde_json::from_value(json!({
        "irVersion": "0.1",
        "artifactId": "demo.TimedOrder.entity",
        "kind": "entity",
        "namespace": "demo",
        "name": "demo.TimedOrder",
        "version": "0.1.0",
        "lifecycle": "active",
        "scope": {},
        "dependencies": [{
            "artifactId": "demo.BaseOrder.entity",
            "kind": "entity",
            "required": true,
            "version": "0.1.0"
        }],
        "provenance": { "source": "system" },
        "payload": {
            "entityVersion": "2.0",
            "objectType": {
                "name": "demo.TimedOrder",
                "extends": "demo.BaseOrder",
                "properties": [
                    { "id": "occurred_at", "type": { "kind": "timestamp", "timezone": "utc" } }
                ]
            }
        }
    }))
    .expect("timed order");
    vec![base, timed]
}

#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "subtype linked-target commit fixture"
)]
fn commit_subtype_linked_orders(store: &mut CellStore<NativeEngine>, scope: &CellScope) {
    store
        .commit(&CommitBatch {
            world: MAIN_WORLD.into(),
            scope: scope.key(),
            logical_time: T0,
            writes: vec![
                FactWriteRow::Put {
                    object_type: "demo.TimedOrder".into(),
                    key: "ord-timed-1".into(),
                    values: BTreeMap::from([
                        (
                            "amount".into(),
                            RuntimeValue::Number("5".parse::<Decimal>().unwrap()),
                        ),
                        (
                            "occurred_at".into(),
                            RuntimeValue::from("2026-08-06T12:00:00Z"),
                        ),
                    ]),
                },
                FactWriteRow::Put {
                    object_type: "demo.BaseOrder".into(),
                    key: "ord-child-1".into(),
                    values: BTreeMap::from([(
                        "amount".into(),
                        RuntimeValue::Number("30".parse::<Decimal>().unwrap()),
                    )]),
                },
            ],
            links: vec![LinkChange::Add {
                object_type: "demo.BaseOrder".into(),
                link: "parent_order".into(),
                source: "ord-child-1".into(),
                target: "ord-timed-1".into(),
                values: BTreeMap::new(),
                target_type: Some("demo.TimedOrder".into()),
            }],
            ..CommitBatch::default()
        })
        .expect("commit subtype linked orders");
}

#[test]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "subtype linked-target test"
)]
fn subtype_linked_target_denies_starter_without_target_clearance() {
    let extra = subtype_linked_order_artifacts();
    let cell = QuestionCell::open_with(
        false,
        false,
        None,
        &extra,
        Some(&commit_subtype_linked_orders),
    );
    let (status, doc) = cell.call("GET", "/v1/questions:metrics", ADMIN, "");
    assert_eq!(status, 200, "{doc}");
    let metric_name = doc["metrics"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| {
            m["objectType"] == json!("demo.BaseOrder")
                && m["expression"] == json!("amount")
                && m["timeLinks"] == json!(["parent_order"])
        })
        .and_then(|m| m["name"].as_str())
        .expect("derived linked-time metric for demo.BaseOrder -> demo.TimedOrder")
        .to_owned();
    let body = json!({
        "kind": "question",
        "id": QUESTION_ID,
        "payload": {
            "irVersion": "0.1",
            "name": QUESTION_ID,
            "objectSet": "demo.BaseOrder",
            "calendar": "iso_utc",
            "aggregate": [{ "metric": metric_name }],
            "groupBy": [{ "path": { "links": ["parent_order"], "property": "occurred_at" }, "grain": "day" }],
            "window": { "start": "2026-08-01T00:00:00Z", "end": "2026-08-10T00:00:00Z" },
            "freshness": { "kind": "live", "maxAgeMs": 60_000 }
        }
    });
    let (st, installed) = cell.call("POST", "/v1/definitions:install", ADMIN, &body.to_string());
    assert_eq!(st, 200, "{installed}");
    cell.install_guard_flow(None);

    for (run_id, starter) in [
        ("q-sublink-base", BASE_ONLY),
        ("q-sublink-partial", PARTIAL),
        ("q-sublink-row-blind", ROW_BLIND),
    ] {
        let (st, run) = cell.call_at(
            "POST",
            "/v1/runs",
            SCOPE,
            starter,
            &json!({ "flow": GUARD_FLOW_ID, "runId": run_id }).to_string(),
            T0_SECS.saturating_add(5),
        );
        assert_eq!(st, 201, "{run}");
        assert_eq!(
            run["state"],
            json!("failed_denied"),
            "{run_id} must settle Denied for subtype linked target: {run}"
        );
    }

    let (st, admin_run) = cell.call_at(
        "POST",
        "/v1/runs",
        SCOPE,
        ADMIN,
        &json!({ "flow": GUARD_FLOW_ID, "runId": "q-sublink-admin" }).to_string(),
        T0_SECS.saturating_add(6),
    );
    assert_eq!(st, 201, "{admin_run}");
    assert_eq!(admin_run["state"], json!("completed"), "{admin_run}");
}

#[test]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "keyed revision hash test"
)]
fn step_answer_keys_non_genesis_revision_hash_even_for_world_values_starter() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = dir.path().join("cell.sqlite");
    let (commits, observed_hash) = {
        let cell = QuestionCell::open_with(true, false, Some(&db), &[], None);
        cell.install_order_line_question(60_000, None);
        cell.install_guard_flow(None);
        cell.sync_erpnext(T0);

        let (status, run) = cell.call_at(
            "POST",
            "/v1/runs",
            SCOPE,
            ADMIN,
            &json!({ "flow": GUARD_FLOW_ID, "runId": "q-keyed-rev-1" }).to_string(),
            T0_SECS.saturating_add(5),
        );
        assert_eq!(status, 201, "{run}");
        assert_eq!(run["state"], json!("completed"), "{run}");

        let (hist_st, hist_doc) = cell.call(
            "GET",
            "/v1/objects/ops.QuestionGuardRun/q-keyed-rev-1/history",
            ORDER_ONLY,
            "",
        );
        assert_eq!(hist_st, 200, "{hist_doc}");
        let rev = hist_doc["versions"]
            .as_array()
            .unwrap()
            .iter()
            .find_map(|v| v["values"]["slots"]["bindings"]["ans"]["revision"].as_object())
            .expect("persisted Answered.revision in run history");
        let seq = rev["seq"].as_u64().expect("seq");
        let commits = rev["commits"].as_u64().expect("commits");
        let observed_hash = rev["hash"].as_str().expect("hash").to_owned();
        assert!(
            seq > 0 && commits > 0,
            "expected non-genesis revision: {rev:?}"
        );
        (commits, observed_hash)
    };
    let store = open_store_with_active_model(&db);
    let raw_head = store
        .read()
        .receipt_at(commits)
        .expect("receipt lookup")
        .expect("receipt at answered commit")
        .body
        .ledger_head;
    assert_ne!(
        observed_hash, raw_head,
        "persisted step answer must never store raw ledger head hash"
    );
    assert_eq!(
        observed_hash,
        norn_cell::compute::lineage::keyed_revision_handle(&[7_u8; 32], &raw_head),
        "persisted step answer must store the keyed revision handle"
    );
}

/// Major 5 (Configured connector artifact ID pinned in STEP-PIN-1):
/// replacing ONLY the configured `connector` artifact ID (`erpnext.rest.connector`
/// -> `erpnext.alt.connector`) while keeping connection ID and mapping ID fixed
/// (with no persisted `source.Connection` row) refuses the parked step with
/// `question_step.definition_changed`.
#[test]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "configured connector artifact ID drift test"
)]
fn configured_connector_id_replacement_drifts_in_flight_question_step() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = dir.path().join("cell.sqlite");
    let scope = CellScope {
        org_id: "org_demo".into(),
        environment_id: "dev".into(),
    };
    let mut alt_conn =
        load_artifact("fixtures/packs/erpnext-rest/artifacts/erpnext.rest.connector.json");
    alt_conn.artifact_id = "erpnext.alt.connector".to_owned();
    alt_conn.name = "Alt ERPNext connector".to_owned();
    {
        let seed = QuestionCell::open_with(
            true,
            false,
            Some(&db),
            std::slice::from_ref(&alt_conn),
            None,
        );
        seed.install_order_line_question(60_000, None);
        seed.install_timer_question_guard_flow();
    }

    let mut tenant = Tenant::open(
        scope.clone(),
        &DEMO_GRANTS,
        Box::new(move || {
            NativeEngine::open(&db, StoreOptions::default()).map_err(|e| e.to_string())
        }),
        Some(&[7; 32]),
    )
    .expect("tenant open");
    let principals = FixturePrincipals::new(TEST_FIXTURES, tenant.caller());
    let vars = json!({
        "NORN_SECRET_ERPNEXT_REST_TOKEN": "key:secret",
        "NORN_SOURCE_ALLOWED_HOSTS": SANDBOX_HOSTS,
    })
    .to_string();
    let mut connect_initial = Connect::new(&scope, ERPNEXT_CONFIG, &vars).expect("connect v1");
    let start_ms = T0_SECS.saturating_add(5).saturating_mul(1_000);
    let start_body = json!({ "flow": TIMER_FLOW_ID, "runId": "q-cfg-conn-1" }).to_string();
    let started_resp = serve_cell(
        &mut tenant,
        &mut connect_initial,
        &principals,
        "POST",
        "/v1/runs",
        &start_body,
        start_ms,
    );
    assert_eq!(started_resp.status, 201, "{}", started_resp.body);

    // Replace ONLY the configured connector artifact ID; connection id and mapping id stay identical.
    let mut connect_replaced = Connect::new(&scope, ERPNEXT_ALT_CONFIG, &vars).expect("connect v2");
    let due = tenant.next_due().expect("next_due").expect("timer due");
    let work = tenant
        .run_due(Some(&connect_replaced), due)
        .expect("tenant run_due");
    assert_eq!(work.timers, 1, "{work:#?}");
    assert!(work.steps >= 1, "{work:#?}");
    assert!(work.failed.is_empty(), "{work:#?}");

    let obj_resp = serve_cell(
        &mut tenant,
        &mut connect_replaced,
        &principals,
        "GET",
        "/v1/objects/ops.TimerQuestionGuardRun/q-cfg-conn-1",
        "",
        due,
    );
    assert_eq!(obj_resp.status, 200, "{}", obj_resp.body);
    let run_obj: Value = serde_json::from_str(&obj_resp.body).unwrap();
    assert_eq!(
        run_obj["values"]["slots"]["failure"],
        json!({ "_tag": "Refused", "code": question_step_codes::DEFINITION_CHANGED }),
        "replacing only configured connector artifact ID must drift STEP-PIN-1: {run_obj}"
    );
}

#[allow(clippy::expect_used, reason = "concrete subtype settlement fixture")]
fn secret_subtype_order_artifacts() -> Vec<ArtifactEnvelope> {
    let base: ArtifactEnvelope = serde_json::from_value(json!({
        "irVersion": "0.1",
        "artifactId": "demo.BaseOrder.entity",
        "kind": "entity",
        "namespace": "demo",
        "name": "demo.BaseOrder",
        "version": "0.1.0",
        "lifecycle": "active",
        "scope": {},
        "dependencies": [],
        "provenance": { "source": "system" },
        "payload": {
            "entityVersion": "2.0",
            "objectType": {
                "name": "demo.BaseOrder",
                "properties": [
                    { "id": "occurred_at", "type": { "kind": "timestamp", "timezone": "utc" } },
                    {
                        "id": "amount",
                        "type": {
                            "kind": "decimal",
                            "scale": 2,
                            "additivity": { "kind": "additive" }
                        }
                    }
                ]
            }
        }
    }))
    .expect("base order");
    let secret: ArtifactEnvelope = serde_json::from_value(json!({
        "irVersion": "0.1",
        "artifactId": "demo.SecretOrder.entity",
        "kind": "entity",
        "namespace": "demo",
        "name": "demo.SecretOrder",
        "version": "0.1.0",
        "lifecycle": "active",
        "scope": {},
        "dependencies": [{
            "artifactId": "demo.BaseOrder.entity",
            "kind": "entity",
            "required": true,
            "version": "0.1.0"
        }],
        "provenance": { "source": "system" },
        "payload": {
            "entityVersion": "2.0",
            "objectType": {
                "name": "demo.SecretOrder",
                "extends": "demo.BaseOrder",
                "properties": []
            }
        }
    }))
    .expect("secret order");
    vec![base, secret]
}

#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "concrete subtype commit fixture"
)]
fn commit_secret_subtype_order(store: &mut CellStore<NativeEngine>, scope: &CellScope) {
    store
        .commit(&CommitBatch {
            world: MAIN_WORLD.into(),
            scope: scope.key(),
            logical_time: T0,
            writes: vec![FactWriteRow::Put {
                object_type: "demo.SecretOrder".into(),
                key: "sec-ord-1".into(),
                values: BTreeMap::from([
                    (
                        "occurred_at".into(),
                        RuntimeValue::from("2026-08-06T12:00:00Z"),
                    ),
                    (
                        "amount".into(),
                        RuntimeValue::Number("77".parse::<Decimal>().unwrap()),
                    ),
                ]),
            }],
            ..CommitBatch::default()
        })
        .expect("commit secret subtype order");
}

/// Major 6 (Persist concrete contributor types in settlement evidence):
/// a Run settles a question over base grain `demo.BaseOrder` whose contributing
/// row has concrete subtype `demo.SecretOrder`. A later reader (`BASE_ONLY`)
/// granted ONLY `demo.BaseOrder` (and NOT `demo.SecretOrder`) must be denied
/// reading the settled Run across `/v1/runs/{id}` and `/v1/objects/...`.
#[test]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "concrete subtype settlement evidence test"
)]
fn settled_run_from_restricted_concrete_subtype_denies_base_type_only_reader() {
    let extra = secret_subtype_order_artifacts();
    let cell = QuestionCell::open_with(
        false,
        false,
        None,
        &extra,
        Some(&commit_secret_subtype_order),
    );
    let (status, doc) = cell.call("GET", "/v1/questions:metrics", ADMIN, "");
    assert_eq!(status, 200, "{doc}");
    let metric_name = doc["metrics"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["objectType"] == json!("demo.BaseOrder") && m["expression"] == json!("amount"))
        .and_then(|m| m["name"].as_str())
        .expect("derived metric for demo.BaseOrder")
        .to_owned();
    let body = json!({
        "kind": "question",
        "id": QUESTION_ID,
        "payload": {
            "irVersion": "0.1",
            "name": QUESTION_ID,
            "objectSet": "demo.BaseOrder",
            "calendar": "iso_utc",
            "aggregate": [{ "metric": metric_name }],
            "groupBy": [{ "path": { "property": "occurred_at" }, "grain": "day" }],
            "window": { "start": "2026-08-01T00:00:00Z", "end": "2026-08-10T00:00:00Z" },
            "freshness": { "kind": "live", "maxAgeMs": 60_000 }
        }
    });
    let (st, installed) = cell.call("POST", "/v1/definitions:install", ADMIN, &body.to_string());
    assert_eq!(st, 200, "{installed}");
    cell.install_guard_flow(None);

    let (st, run) = cell.call_at(
        "POST",
        "/v1/runs",
        SCOPE,
        ADMIN,
        &json!({ "flow": GUARD_FLOW_ID, "runId": "q-concrete-sub-1" }).to_string(),
        T0_SECS.saturating_add(5),
    );
    assert_eq!(st, 201, "{run}");
    assert_eq!(run["state"], json!("completed"), "{run}");

    assert_eq!(
        cell.call("GET", "/v1/runs/q-concrete-sub-1", BASE_ONLY, "")
            .0,
        404,
        "base-only reader must be denied reading Run settled from restricted subtype"
    );
    assert_eq!(
        cell.call(
            "GET",
            "/v1/objects/ops.QuestionGuardRun/q-concrete-sub-1",
            BASE_ONLY,
            "",
        )
        .0,
        404
    );
    let (list_st, list_doc) = cell.call("GET", "/v1/objects/ops.QuestionGuardRun", BASE_ONLY, "");
    assert_eq!(list_st, 200, "{list_doc}");
    assert!(
        list_doc["records"].as_array().unwrap().is_empty(),
        "base-only reader must not list Run settled from restricted subtype: {list_doc}"
    );
    assert_eq!(
        cell.call("GET", "/v1/runs/q-concrete-sub-1", ADMIN, "").0,
        200
    );
}

#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "serving_questions fixture"
)]
fn serving_questions_test_artifacts(scope: &CellScope) -> Vec<ArtifactEnvelope> {
    let conv_type = norn_cell_do::analytics::object_type().expect("conversion type");
    let units = load_artifact("registry/core/artifacts/core.units.json");
    let conv_entity: ArtifactEnvelope = serde_json::from_value(json!({
        "irVersion": "0.1",
        "artifactId": "demo.Conversion.entity",
        "kind": "entity",
        "namespace": "demo",
        "name": "Conversion",
        "version": "0.1.0",
        "lifecycle": "active",
        "scope": { "orgId": scope.org_id, "environmentId": scope.environment_id },
        "dependencies": [{ "artifactId": "core.units", "kind": "entity", "required": true, "version": "1.0.0" }],
        "provenance": { "source": "system" },
        "payload": { "entityVersion": "2.0", "objectType": conv_type }
    }))
    .expect("conversion entity");
    let conv_source =
        load_artifact("fixtures/packs/erpnext-rest/artifacts/erpnext.rest.source.json");
    let mut mapping_val: Value = serde_json::from_str(
        &std::fs::read_to_string(
            root().join("fixtures/packs/erpnext-rest/artifacts/erpnext.rest.mapping.json"),
        )
        .expect("mapping json"),
    )
    .expect("mapping value");
    let first_map = mapping_val["payload"]["maps"][0].clone();
    let mut conv_map = first_map;
    conv_map["target"]["entity"] = json!("demo.Conversion.entity");
    conv_map["properties"] = json!([{ "property": "metal", "value": "'gold'" }]);
    mapping_val["payload"]["interfaces"] = json!([]);
    mapping_val["payload"]["maps"] = json!([conv_map]);
    mapping_val["dependencies"] = json!([
        { "artifactId": "erpnext.rest.source", "kind": "source_schema", "required": true, "version": "0.1.0" },
        { "artifactId": "demo.Conversion.entity", "kind": "entity", "required": true, "version": "0.1.0" }
    ]);
    let conv_mapping: ArtifactEnvelope = serde_json::from_value(mapping_val).expect("conv mapping");
    let conn_v1 =
        load_artifact("fixtures/packs/erpnext-rest/artifacts/erpnext.rest.connector.json");
    let mut conn_v2 = conn_v1.clone();
    "erpnext.alt.connector".clone_into(&mut conn_v2.artifact_id);
    "Alt ERPNext connector".clone_into(&mut conn_v2.name);
    let timer_flow_json = TIMER_QUESTION_GUARD_IR.replace(
        "freshness.order_line_qty",
        norn_cell_do::analytics::QUESTION,
    );
    let flow_artifacts: Vec<ArtifactEnvelope> =
        serde_json::from_str(&timer_flow_json).expect("timer flow for demo.yield_week");
    let mut all = vec![
        units,
        conv_entity,
        conv_source,
        conv_mapping,
        conn_v1,
        conn_v2,
    ];
    all.extend(flow_artifacts);
    all
}

#[allow(
    clippy::expect_used,
    reason = "seeded serving_questions tenant fixture"
)]
fn seeded_serving_questions_tenant(scope: &CellScope) -> Tenant<NativeEngine> {
    let analytics =
        norn_cell_do::analytics::provision(NativeEngine::open_in_memory().expect("mem"), scope)
            .expect("analytics provision");
    let artifacts = serving_questions_test_artifacts(scope);
    let model = norn_api::kernel_set::serving_model(&artifacts).expect("serving model");
    let canonical_set = String::from_utf8(
        RuntimeValue::from_json(serde_json::to_value(&artifacts).expect("set"))
            .expect("rv")
            .canonical_json()
            .expect("canonical"),
    )
    .expect("utf8");
    let timer_flow_json = TIMER_QUESTION_GUARD_IR.replace(
        "freshness.order_line_qty",
        norn_cell_do::analytics::QUESTION,
    );
    let flow_artifacts: Vec<Value> =
        serde_json::from_str(&timer_flow_json).expect("timer flow artifacts json");
    let flow_payload = String::from_utf8(
        RuntimeValue::from_json(json!({
            "flow": {
                "id": TIMER_FLOW_ID,
                "version": "1.0.0",
                "title": "Sleep then guard a melt with a question"
            },
            "artifacts": flow_artifacts
        }))
        .expect("flow payload rv")
        .canonical_json()
        .expect("flow payload canonical"),
    )
    .expect("utf8");
    let flow_change = norn_cell::retained::RetainedDefinitionChange {
        definition: norn_cell::retained::RetainedDefinition {
            kind: "flow".to_owned(),
            id: TIMER_FLOW_ID.to_owned(),
            revision: 1,
            lifecycle: norn_cell::retained::RetainedLifecycle::Active,
            title: "Sleep then guard a melt with a question".to_owned(),
            payload_sha256: norn_cell::analytics::hex_digest(flow_payload.as_bytes()),
            payload: flow_payload,
            signoff: None,
            authority: None,
        },
        expected_revision: None,
    };
    let mut store = analytics.store;
    store
        .install_retained_definition(
            model,
            &InstalledDefinitionInput {
                canonical_set,
                registry: Vec::new(),
                receipt_sha256: "serving-questions-r7".to_owned(),
                admission_receipt: None,
                readmission: None,
                diff: json!({}),
                installed_at: T0,
                layout: None,
            },
            Some(1),
            &scope.key(),
            &flow_change,
        )
        .expect("install flow and connector artifacts");
    let demo_questions = norn_cell_do::analytics::DemoQuestions::new(analytics.plan, scope.clone())
        .with_metrics(analytics.definitions, analytics.catalog)
        .with_handle_key(&[7; 32]);
    Tenant::seeded(scope.clone(), &DEMO_GRANTS, store, Some(demo_questions)).expect("tenant")
}

/// Major 6 & Major 7: scoped `ConnectionBindings` must reach the
/// `serving_questions` (`DemoQuestions`) named-runtime path too, and static
/// host-declared named plans must verify against their independent run-start
/// pin without circular fallback.
#[test]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "serving_questions connector replacement test"
)]
fn serving_questions_named_runtime_applies_scoped_connector_bindings() {
    let scope = CellScope {
        org_id: "org_demo".into(),
        environment_id: "dev".into(),
    };
    let mut tenant = seeded_serving_questions_tenant(&scope);
    let principals = FixturePrincipals::new(TEST_FIXTURES, tenant.caller());
    let vars = json!({
        "NORN_SECRET_ERPNEXT_REST_TOKEN": "key:secret",
        "NORN_SOURCE_ALLOWED_HOSTS": SANDBOX_HOSTS,
    })
    .to_string();
    let mut connect_v1 = Connect::new(&scope, ERPNEXT_CONFIG, &vars).expect("connect v1");
    let mut connect_v2 = Connect::new(&scope, ERPNEXT_ALT_CONFIG, &vars).expect("connect v2");
    let start_ms = T0_SECS.saturating_add(5).saturating_mul(1_000);

    // 1. Unchanged config on `serving_questions` passes the independent run-start
    //    pin for static `demo.yield_week` and settles cleanly via RequiredSources.
    let ok_resp = serve_cell(
        &mut tenant,
        &mut connect_v1,
        &principals,
        "POST",
        "/v1/runs",
        &json!({ "flow": TIMER_FLOW_ID, "runId": "q-serving-ok" }).to_string(),
        start_ms,
    );
    assert_eq!(ok_resp.status, 201, "{}", ok_resp.body);
    let due_ok = tenant.next_due().expect("next_due").expect("timer due");
    let work_ok = tenant
        .run_due(Some(&connect_v1), due_ok)
        .expect("run_due ok");
    assert_eq!(work_ok.timers, 1, "{work_ok:#?}");
    assert!(work_ok.failed.is_empty(), "{work_ok:#?}");
    let ok_obj_resp = serve_cell(
        &mut tenant,
        &mut connect_v1,
        &principals,
        "GET",
        "/v1/objects/ops.TimerQuestionGuardRun/q-serving-ok",
        "",
        due_ok,
    );
    assert_eq!(ok_obj_resp.status, 200, "{}", ok_obj_resp.body);
    let ok_obj: Value = serde_json::from_str(&ok_obj_resp.body).unwrap();
    assert_eq!(
        ok_obj["values"]["status"],
        json!("completed"),
        "unchanged serving_questions config must pass STEP-PIN-1 and settle cleanly: {ok_obj}"
    );
    assert_eq!(
        ok_obj["values"]["slots"]["result"]["outcome"],
        json!("withheld_stale"),
        "configured connector binding on serving_questions must enforce RequiredSources: {ok_obj}"
    );

    let drift_resp = serve_cell(
        &mut tenant,
        &mut connect_v1,
        &principals,
        "POST",
        "/v1/runs",
        &json!({ "flow": TIMER_FLOW_ID, "runId": "q-serving-drift" }).to_string(),
        due_ok.saturating_add(1_000),
    );
    assert_eq!(drift_resp.status, 201, "{}", drift_resp.body);
    let due_drift = tenant.next_due().expect("next_due").expect("timer due");
    let work_drift = tenant
        .run_due(Some(&connect_v2), due_drift)
        .expect("run_due drift");
    assert_eq!(work_drift.timers, 1, "{work_drift:#?}");
    assert!(work_drift.failed.is_empty(), "{work_drift:#?}");
    let drift_obj_resp = serve_cell(
        &mut tenant,
        &mut connect_v2,
        &principals,
        "GET",
        "/v1/objects/ops.TimerQuestionGuardRun/q-serving-drift",
        "",
        due_drift,
    );
    assert_eq!(drift_obj_resp.status, 200, "{}", drift_obj_resp.body);
    let drift_obj: Value = serde_json::from_str(&drift_obj_resp.body).unwrap();
    assert_eq!(
        drift_obj["values"]["slots"]["failure"],
        json!({ "_tag": "Refused", "code": question_step_codes::DEFINITION_CHANGED }),
        "replacing configured connector ID on serving_questions must drift STEP-PIN-1: {drift_obj}"
    );
}

#[test]
#[allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    reason = "integration test fixture and assertions"
)]
fn a_scenario_answers_retained_questions_and_diffs_their_metrics() {
    let mut cell = QuestionCell::open(false, false);
    cell.install_order_line_question(60_000, None);
    cell.host = cell.host.with_forker(
        norn_api::scenarios::Forker::copying(),
        norn_api::scenarios::MAX_FORK_BYTES,
    );
    let (status, scenario) = cell.call(
        "POST",
        "/v1/scenarios:fork",
        ADMIN,
        &json!({ "name": "questions" }).to_string(),
    );
    assert_eq!(status, 200, "{scenario}");
    let id = scenario["id"].as_str().unwrap();
    let (status, answer) = cell.call(
        "GET",
        &format!("/v1/scenarios/{id}/questions/{QUESTION_ID}/answer"),
        ADMIN,
        "",
    );
    assert_eq!(status, 200, "{answer}");
    assert_eq!(answer["simulated"], json!(true), "{answer}");
    let (status, live) = cell.call(
        "GET",
        &format!("/v1/questions/{QUESTION_ID}/answer"),
        ADMIN,
        "",
    );
    assert_eq!(status, 200, "{live}");
    let (status, diff) = cell.call_at(
        "GET",
        &format!("/v1/scenarios/{id}:diff"),
        &format!("{SCOPE}&question={QUESTION_ID}"),
        ADMIN,
        "",
        T0_SECS.saturating_add(5),
    );
    assert_eq!(status, 200, "{diff}");
    assert!(diff["metrics"][0]["comparison"].is_object(), "{diff}");
}

#[test]
#[allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    reason = "integration test fixture and assertions"
)]
fn a_retired_question_is_not_served_in_a_scenario() {
    let mut cell = QuestionCell::open(false, false);
    cell.install_order_line_question(60_000, None);
    let (status, retired) = cell.call(
        "POST",
        &format!("/v1/definitions/{QUESTION_ID}:retire"),
        ADMIN,
        &json!({ "expectedVersion": 1 }).to_string(),
    );
    assert_eq!(status, 200, "{retired}");
    cell.host = cell.host.with_forker(
        norn_api::scenarios::Forker::copying(),
        norn_api::scenarios::MAX_FORK_BYTES,
    );
    let (status, scenario) = cell.call(
        "POST",
        "/v1/scenarios:fork",
        ADMIN,
        &json!({ "name": "retired" }).to_string(),
    );
    assert_eq!(status, 200, "{scenario}");
    let id = scenario["id"].as_str().unwrap();
    let (status, answer) = cell.call(
        "GET",
        &format!("/v1/scenarios/{id}/questions/{QUESTION_ID}/answer"),
        ADMIN,
        "",
    );
    assert!(matches!(status, 403 | 404), "{status} {answer}");
}
