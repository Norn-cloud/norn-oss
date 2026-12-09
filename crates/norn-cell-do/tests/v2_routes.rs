#![allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    reason = "a host-level route test over a static fixture"
)]
use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};
use std::sync::Arc;

use ed25519_dalek::SigningKey;
use norn_api::actions::v2::HostedCell;
use norn_api::authz::{AccessRequest, Authorizer, DenyAll};
use norn_api::definition_routes::DefinitionKinds;
use norn_api::host::DevHost;
use norn_api::refusal::Refusal;
use norn_api::scope::CellScope;
use norn_cell::engine::NativeEngine;
use norn_cell::flow_run::RunStarter;
use norn_cell_do::policy::CallerSlot;
use norn_cell_do::principal::FixturePrincipals;
use norn_cell_do::server;
use norn_cell_wasm::Definitions;
use serde_json::Value;

#[path = "../../norn-cell-wasm/tests/support/treasury.rs"]
mod treasury;

const NAMES: &[(&str, &[&str])] = &[("sam", &["supervisor"]), ("cal", &["cashier"])];
const REVOKED: &[(&str, &[&str])] = &[("sam", &[]), ("cal", &["cashier"])];
const ROUTE: &str = "/v2/actions/treasury.reconcile_count";

struct Policy(Arc<CallerSlot>);

impl Authorizer for Policy {
    fn authorize(&self, request: &AccessRequest<'_>) -> Result<(), Refusal> {
        DenyAll.authorize(request)
    }
    fn verified_principal(&self, actor: &str) -> Option<RunStarter> {
        let caller = self
            .0
            .current()
            .filter(|caller| caller.subject_id == actor)?;
        Some(RunStarter {
            subject: caller.subject_id,
            actor_kind: caller.actor_kind.to_owned(),
            roles: caller.roles,
            role_table: caller.role_table.to_owned(),
            accountable_person: None,
        })
    }
    fn reveal(&self, actor: &str, marking_id: &str) -> bool {
        actor == "sam" && marking_id == treasury::BLIND
    }
}

#[rustfmt::skip]
fn mounted(caller: &Arc<CallerSlot>) -> DevHost<NativeEngine> {
    let key = SigningKey::from_bytes(&[7; 32]);
    let (definitions, policies) = treasury::fixture(&key);
    let scope = CellScope { org_id: "example".into(), environment_id: "dev".into() };
    let host = DevHost::from_store(treasury::seeded().unwrap().into_store(), scope, |command| command.payload.clone()).unwrap().with_authorizer(Policy(Arc::clone(caller)));
    assert!(host.mount_v2(HostedCell::new(Definitions::from_json(&definitions).unwrap(), policies, key, 60_000)));
    host
}

#[rustfmt::skip]
fn post(host: &DevHost<NativeEngine>, principals: &FixturePrincipals, who: &str, path: &str, body: &str) -> (u16, Value) {
    let auth = format!("Bearer fixture:{who}");
    let request = crate::hosted::request("POST", path, "", Some(&auth), 1, body);
    let response = server::handle_all(host, principals, None, &DefinitionKinds::default(), &request);
    (response.status, serde_json::from_str(&response.body).unwrap())
}

#[test]
#[rustfmt::skip]
fn the_dev_host_serves_issue_preflight_and_commit_and_rechecks_at_commit() {
    let caller = Arc::new(CallerSlot::default());
    let (host, live, revoked) = (mounted(&caller), FixturePrincipals::new(NAMES, Arc::clone(&caller)), FixturePrincipals::new(REVOKED, Arc::clone(&caller)));
    let body = |turn: &str| serde_json::to_string(&treasury::msg("reconcile_count", turn)).unwrap();
    let (status, token) = post(&host, &live, "sam", &format!("{ROUTE}/capability"), &body("t1"));
    assert_eq!((status, token["claims"]["decision"].as_str(), token["claims"]["roles"][0].as_str()), (200, Some("allow"), Some("supervisor")), "{token}");
    assert_eq!(post(&host, &live, "sam", &format!("{ROUTE}/preflight"), &body("t1")), (200, serde_json::json!({"ok": true})));
    let (status, cashier) = post(&host, &live, "cal", &format!("{ROUTE}/preflight"), &body("t1"));
    assert_eq!((status, cashier["refusal"]["code"].as_str()), (403, Some("ifc.uncleared")), "{cashier}");
    let (status, refused) = post(&host, &revoked, "sam", ROUTE, &body("t1"));
    assert_eq!((status, refused["refusal"]["code"].as_str()), (403, Some("authz.denied")), "{refused}");
    let (status, done) = post(&host, &live, "sam", ROUTE, &body("t1"));
    assert!(status == 200 && done["receiptHash"].as_str().is_some_and(|hash| hash.starts_with("sha256:")), "{done}");
    assert_eq!(post(&host, &live, "sam", "/v2/actions/x/other", "{}").1["code"].as_str(), Some("route.not_found"));
    let (Some(dir), Some(pkg)) = (std::env::var_os("NORN_CELL_WASM_PARITY_OUT"), std::env::var_os("NORN_CELL_WASM_DEMO")) else { return };
    let served = mounted(&caller);
    #[allow(clippy::disallowed_methods, reason = "test-only: the demo reaches the dev host through bun")] let mut child = Command::new("bun").current_dir("../../tools/norn-ts").arg("../../crates/norn-cell-wasm/tests/parity/demo.ts").arg(pkg).arg(dir).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    let (mut to_demo, from_demo) = (child.stdin.take().unwrap(), BufReader::new(child.stdout.take().unwrap()));
    for line in from_demo.lines().map_while(Result::ok) {
        let Some((path, body)) = line.strip_prefix("POST ").and_then(|request| request.split_once(' ')) else { println!("{line}"); continue };
        let (status, answer) = post(&served, &live, "sam", path, body);
        writeln!(to_demo, "{status} {answer}").unwrap();
    }
    assert!(child.wait().unwrap().success(), "the demo against the dev host failed");
}
