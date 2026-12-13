//! DEV-PRINCIPALS-1: a named local principal holds exactly its declared
//! roles. It reads, and the active policy decides each call it makes; it
//! calls no action the policy does not govern (a hosted cell serves none);
//! it decides only a decision one of its roles may decide, while those roles
//! hold some hosted grant; and it holds no hosted-admin operation unless the
//! hosted grant table gives its roles that. The developer and the reviewer
//! keep every grant of the loopback cell. Driven through `norn dev`'s own
//! save path and dispatch.
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, RwLock};

use norn_api::authz::{AccessRequest, Authorizer, Operation};
use norn_api::host::DevHost;
use norn_api::scope::CellScope;
use norn_cell::engine::NativeEngine;
use serde_json::{Value, json};

use crate::dev::http::{self, Serving};
use crate::dev::policy::{
    self, DevMetrics, DevPrincipals, LocalDeveloper, NamedPrincipals, reviewer,
};
use crate::dev::{Events, Manifest, Session};
use crate::server::Request;

#[path = "../../tests/support/review_pack.rs"]
mod review_pack;
use review_pack::{APPROVE, admin_role, approve_action, review_base};

const ACTOR: &str = "local:developer";
const RECORD: &str = "review.document.record";
/// An action no access policy governs.
const NOTE: &str = "review.document.note";
/// Holds the role that records a document, and nothing else.
const CLERK: &str = "clerk";
/// Holds the role that approves one.
const BUYER: &str = "buyer";
/// Holds the hosted `admin` role, which writes definitions and decides the
/// pack's approval.
const OPS: &str = "ops";
const SCOPE: &str = "orgId=org_demo&environmentId=dev";

fn scope() -> CellScope {
    CellScope {
        org_id: "org_demo".into(),
        environment_id: "dev".into(),
    }
}

fn token(actor: &str) -> String {
    format!("{actor}-token-0123456789abcdef")
}

fn named() -> NamedPrincipals {
    Arc::new(BTreeMap::from([
        (CLERK.to_owned(), vec!["warehouse_clerk".to_owned()]),
        (BUYER.to_owned(), vec!["buyer".to_owned()]),
        (OPS.to_owned(), vec!["admin".to_owned()]),
    ]))
}

/// The review pack, with its own roles: a clerk records, a buyer approves.
fn pack() -> Vec<Value> {
    let rule = |id: &str, action: &str, role: &str| {
        json!({ "ruleId": id, "actions": [action], "resourceType": review_pack::DOCUMENT,
            "scope": { "dimensions": ["org", "environment"] },
            "allOf": [{ "role": { "anyOf": [role] } }] })
    };
    let mut pack = review_base(&admin_role());
    let policy = pack
        .iter_mut()
        .find(|artifact| artifact["kind"] == "policy")
        .expect("the access policy");
    policy["payload"]["rules"] = json!([
        rule("clerks", RECORD, "warehouse_clerk"),
        rule("buyers", APPROVE, "buyer"),
        rule("readers", "norn.read", "warehouse_clerk"),
    ]);
    pack.push(approve_action("0.1.0", None));
    pack.push(ungoverned(&pack));
    pack
}

/// [`NOTE`]: the record action under another id, naming no access policy.
fn ungoverned(pack: &[Value]) -> Value {
    let mut note = pack
        .iter()
        .find(|artifact| artifact["payload"]["actionId"] == RECORD)
        .cloned()
        .expect("the record action");
    note["artifactId"] = json!(format!("{NOTE}.action"));
    note["name"] = json!(format!("{NOTE}.action"));
    let payload = note["payload"].as_object_mut().expect("payload");
    payload.insert("actionId".into(), json!(NOTE));
    payload.insert("title".into(), json!("Note a document"));
    payload.remove("access");
    note
}

/// The pack's approval: an approve waits for an `admin` to decide it.
fn gate() -> Value {
    json!({ "kind": "approval", "id": "review.approve_gate", "payload": {
        "action": APPROVE, "decider": { "roles": ["admin"] },
        "question": "Approve this document?", "risk": "high" } })
}

struct Lab {
    _directory: tempfile::TempDir,
    serving: Serving,
    principals: DevPrincipals,
    metrics: DevMetrics,
    /// The session's compiled action policy.
    actions: policy::DevActions,
}

/// A `norn dev` session over the pack and its approval, with the named
/// principals, saved through [`Session::compiled`].
fn lab() -> Lab {
    let directory = tempfile::tempdir().expect("directory");
    let path = directory.path().join("cell.sqlite");
    let serving: Serving = Arc::new(RwLock::new(None));
    let manifest: Manifest = serde_json::from_value(json!({
        "format": "norn-project/1", "name": "review", "sources": [],
        "scope": { "orgId": "org_demo", "environmentId": "dev" },
        "dev": { "port": 0, "actor": ACTOR, "principals": [
            { "actor": CLERK, "roles": ["warehouse_clerk"] },
            { "actor": BUYER, "roles": ["buyer"] },
            { "actor": OPS, "roles": ["admin"] }
        ] }, "cell": "cell.sqlite"
    }))
    .expect("manifest");
    let cell_scope = scope();
    let actions = policy::dev_actions();
    let session = Session {
        loads: &[],
        loaded: RefCell::new(None),
        root: directory.path(),
        manifest: &manifest,
        named: named(),
        metrics: Arc::new(DevMetrics::new([0; 32], cell_scope.clone())),
        scope: &cell_scope,
        url: "http://127.0.0.1:0",
        started_at: 0,
        actions: Arc::clone(&actions),
        ungoverned: RefCell::new(None),
    };
    save(&session, &serving, &path);
    let sessions = [
        ACTOR.to_owned(),
        reviewer(ACTOR),
        CLERK.into(),
        BUYER.into(),
        OPS.into(),
    ]
    .into_iter()
    .map(|actor| (token(&actor), actor))
    .collect();
    Lab {
        _directory: directory,
        serving,
        principals: DevPrincipals::new(sessions).with_named(named()),
        metrics: DevMetrics::new([9; 32], scope()),
        actions,
    }
}

fn save(session: &Session<'_>, serving: &Serving, cell: &Path) {
    let event = json!({ "ok": true, "gen": 1, "sourceDigest": "test", "artifacts": pack(),
        "sourceMap": [], "definitions": [gate()] });
    session
        .compiled(&mut Events { json: true }, serving, cell, &event)
        .map_err(|failure| failure.message)
        .expect("the save does not end the session")
        .expect("the save provisions the cell");
}

impl Lab {
    fn call(&self, actor: Option<&str>, method: &str, path: &str, body: &str) -> (u16, Value) {
        let guard = self.serving.read().expect("serving");
        let host: &DevHost<NativeEngine> = guard.as_ref().expect("host");
        let authorization = actor.map(|actor| format!("Bearer {}", token(actor)));
        let query = if path == "/v1/decisions" {
            format!("{SCOPE}&state=pending")
        } else {
            SCOPE.to_owned()
        };
        let response = http::answer(
            host,
            &self.principals,
            &self.metrics,
            None,
            &Request {
                method,
                path,
                query: &query,
                authorization: authorization.as_deref(),
                now: crate::dev::now_ms() / 1_000,
                body,
            },
        );
        (
            response.status,
            serde_json::from_str(&response.body).unwrap_or(Value::Null),
        )
    }

    fn act(&self, actor: &str, action: &str, input: &Value, key: &str) -> (u16, Value) {
        let body = json!({ "input": input, "idempotencyKey": key }).to_string();
        self.call(Some(actor), "POST", &format!("/v1/actions/{action}"), &body)
    }

    fn pending(&self, actor: &str) -> Value {
        let (status, page) = self.call(Some(actor), "GET", "/v1/decisions", "");
        assert_eq!(status, 200, "{actor}: {page}");
        page["total"].clone()
    }
}

impl Lab {
    /// `norn dev`'s own authorizer over these principals, deciding by the
    /// session's compiled policy ([`LocalDeveloper::with_named`]).
    fn developer(&self) -> LocalDeveloper {
        LocalDeveloper::for_actor(ACTOR, Arc::clone(&self.actions)).with_named(named())
    }

    /// Whether that authorizer grants `operation` to `actor`.
    fn authorize(&self, actor: &str, operation: Operation) -> bool {
        self.developer()
            .authorize(&AccessRequest {
                scope: &scope(),
                actor: Some(actor),
                operation,
            })
            .is_ok()
    }
}

#[test]
fn a_named_principal_decides_only_a_decision_its_roles_may() {
    crate::storage::with_command_id(|sample| {
        let lab = lab();
        let (status, _) = lab.act(
            CLERK,
            RECORD,
            &json!({ "id": sample, "owner": CLERK }),
            "r1",
        );
        assert_eq!(status, 200);
        let (status, parked) = lab.act(BUYER, APPROVE, &json!({ "id": sample }), sample);
        assert_eq!(status, 202, "{parked}");
        let id = parked["decision"]["id"]
            .as_str()
            .expect("decision id")
            .to_owned();
        assert_eq!(
            lab.pending(CLERK),
            json!(0),
            "the clerk holds no admin role"
        );
        assert_eq!(lab.pending(BUYER), json!(0), "the requester never decides");
        assert_eq!(lab.pending(OPS), json!(1), "a named admin may decide");
        assert_eq!(lab.pending(&reviewer(ACTOR)), json!(1));
        let decide = format!("/v1/decisions/{id}:decide");
        let choice = |key: &str| json!({ "choice": "approve", "idempotencyKey": key }).to_string();
        let (status, refused) = lab.call(Some(CLERK), "POST", &decide, &choice("clerk"));
        assert_eq!(status, 404, "the clerk cannot decide it: {refused}");
        assert!(!lab.authorize(
            CLERK,
            Operation::Decide {
                roles: vec!["admin".into()],
                law: None
            }
        ));
        let (status, decided) = lab.call(Some(&reviewer(ACTOR)), "POST", &decide, &choice("rev"));
        assert_eq!(status, 200, "{decided}");
    });
}

/// Every hosted-admin operation is refused to a pack role; a named `admin`
/// holds the definition writes but provisions nothing; the developer and the
/// reviewer hold every one.
#[test]
fn a_named_principal_holds_no_hosted_admin_operation_its_roles_lack() {
    crate::storage::with_command_id(|sample| {
        let lab = lab();
        let admin = || {
            [
                ("write", Operation::WriteDefinitions),
                ("upload", Operation::SyncSource("upload".into())),
                ("load", Operation::SyncSource("observations".into())),
                ("connection", Operation::ManageConnection(sample.into())),
                ("revoke", Operation::RevokeConnectionGrant(sample.into())),
                ("provision", Operation::ProvisionCell),
                ("run", Operation::StartRun("review.flow".into())),
            ]
        };
        for (shown, operation) in admin() {
            assert!(!lab.authorize(CLERK, operation), "clerk: {shown}");
        }
        for (shown, operation) in admin() {
            let expected = shown != "provision";
            assert_eq!(lab.authorize(OPS, operation), expected, "ops: {shown}");
        }
        for actor in [ACTOR.to_owned(), reviewer(ACTOR)] {
            for (shown, operation) in admin() {
                assert!(lab.authorize(&actor, operation), "{actor}: {shown}");
            }
            assert!(lab.authorize(&actor, Operation::ReadDefinitions));
        }
        assert!(lab.authorize(CLERK, Operation::ReadDefinitions));
        assert!(lab.authorize(CLERK, Operation::CallAction(RECORD.into())));
        assert!(!lab.authorize(sample, Operation::ReadDefinitions));

        let load = json!({ "profile": "synthetic-erpnext-three/1", "snapshot": [] }).to_string();
        let outside = crate::server::outside::<NativeEngine>(&Request {
            method: "POST",
            path: "/v1/observations:load",
            query: SCOPE,
            authorization: None,
            now: 1_800_000_000,
            body: &load,
        });
        let outside_status = outside.status;
        let clerk = lab.call(Some(CLERK), "POST", "/v1/observations:load", &load);
        let outside: Value = serde_json::from_str(&outside.body).unwrap_or(Value::Null);
        assert_eq!(
            (clerk.0, &clerk.1["code"]),
            (outside_status, &outside["code"]),
            "{clerk:?}"
        );
        let (status, refused) = lab.call(Some(ACTOR), "POST", "/v1/observations:load", &load);
        assert_eq!(status, 400, "the developer reaches the loader: {refused}");
        let approval = gate().to_string();
        let (status, refused) = lab.call(Some(CLERK), "POST", "/v1/definitions:admit", &approval);
        assert_eq!(status, 403, "{refused}");
        let (status, admitted) = lab.call(Some(ACTOR), "POST", "/v1/definitions:admit", &approval);
        assert_eq!(status, 200, "{admitted}");
    });
}

/// As a hosted cell decides it, a decider holds one of the decision's roles
/// and some grant of the hosted table: a principal whose only role the
/// table does not name decides nothing, even a decision naming that role.
#[test]
fn a_named_principal_decides_only_with_a_hosted_grant() {
    crate::storage::with_command_id(|sample| {
        let lab = lab();
        assert!(!lab.authorize(sample, Operation::ReadDefinitions));
        let decide = |roles: &[&str]| Operation::Decide {
            roles: roles.iter().map(|role| (*role).to_owned()).collect(),
            law: None,
        };
        assert!(!lab.authorize(BUYER, decide(&["buyer"])));
        assert!(lab.authorize(OPS, decide(&["admin"])));
        assert!(!lab.authorize(OPS, decide(&["owner", sample])));
        assert!(lab.authorize(ACTOR, decide(&["admin"])));
    });
}
