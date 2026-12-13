use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};
use std::sync::Arc;

use norn_api::actions::v2::HostedCell;
use norn_api::authz::{AccessRequest, Authorizer, DenyAll, ReadRequest};
use norn_api::{host::DevHost, refusal::Refusal};
use norn_cell::{engine::NativeEngine, flow_run::RunStarter};
use norn_cell_do::{policy::CallerSlot, principal::FixturePrincipals, server};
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
    fn read(&self, request: &ReadRequest<'_>) -> Result<(), Refusal> {
        if request.access.principal().subject_id == "sam" {
            Ok(())
        } else {
            DenyAll.read(request)
        }
    }
    fn verified_principal(&self, actor: &str) -> Option<RunStarter> {
        self.0
            .current()
            .filter(|caller| caller.subject_id == actor)
            .map(|caller| RunStarter {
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

#[test]
#[allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    reason = "a host-level route test over a static fixture"
)]
fn the_dev_host_serves_issue_preflight_and_commit_and_rechecks_at_commit() {
    let caller = Arc::new(CallerSlot::default());
    let mounted = || {
        let key = ed25519_dalek::SigningKey::from_bytes(&[7; 32]);
        let ((definitions, policies), scope) = (
            treasury::fixture(&key),
            norn_api::scope::CellScope {
                org_id: "example".into(),
                environment_id: "dev".into(),
            },
        );
        let host =
            DevHost::from_store(treasury::seeded().unwrap().into_store(), scope, |command| {
                command.payload.clone()
            })
            .unwrap()
            .with_authorizer(Policy(Arc::clone(&caller)));
        assert!(host.mount_v2(HostedCell::new(
            norn_cell_wasm::Definitions::from_json(&definitions).unwrap(),
            policies,
            key,
            60_000
        )));
        host
    };
    let post = |host: &DevHost<NativeEngine>,
                principals: &FixturePrincipals,
                who: &str,
                path: &str,
                body: &str| {
        let response = server::handle_all(
            host,
            principals,
            None,
            &norn_api::definition_routes::DefinitionKinds::default(),
            &crate::hosted::request(
                "POST",
                path,
                "",
                Some(&format!("Bearer fixture:{who}")),
                1,
                body,
            ),
        );
        (
            response.status,
            serde_json::from_str::<Value>(&response.body).unwrap(),
        )
    };
    let (served, live, revoked) = (
        mounted(),
        FixturePrincipals::new(NAMES, Arc::clone(&caller)),
        FixturePrincipals::new(REVOKED, Arc::clone(&caller)),
    );
    crate::hosted::assert_hegel(4, |case| {
        let turn_id = format!(
            "turn-{}",
            case.draw(norn_testkit::hegel::generators::integers::<u32>())
        );
        let turn_id = turn_id.as_str();
        let host = mounted();
        let body =
            |turn: &str| serde_json::to_string(&treasury::msg("reconcile_count", turn)).unwrap();
        for (principals, verb, status, pointer, want) in [
            (&live, "/capability", 200, "/claims/decision", "allow"),
            (&live, "/capability", 200, "/claims/roles/0", "supervisor"),
            (&live, "/cancel", 404, "/code", "route.not_found"),
            (&revoked, "", 403, "/refusal/code", "authz.denied"),
        ] {
            let (got, answer) = post(
                &host,
                principals,
                "sam",
                &format!("{ROUTE}{verb}"),
                &body(turn_id),
            );
            assert_eq!(
                (got, answer.pointer(pointer).and_then(Value::as_str)),
                (status, Some(want)),
                "{answer}"
            );
        }
        assert_eq!(
            post(
                &host,
                &live,
                "sam",
                &format!("{ROUTE}/preflight"),
                &body(turn_id)
            ),
            (200, serde_json::json!({"ok": true}))
        );
        let (status, done) = post(&host, &live, "sam", ROUTE, &body(turn_id));
        assert!(
            status == 200
                && done["receiptHash"]
                    .as_str()
                    .is_some_and(|hash| hash.starts_with("sha256:")),
            "{done}"
        );
        assert_eq!(
            post(&host, &live, "sam", ROUTE, &body(turn_id)),
            (200, done),
            "an exact replay answers the original outcome"
        );
        for (principals, turn, status, want) in [
            (&revoked, turn_id, 403, "authz.denied"),
            (&live, "t2", 409, "claims.already_consumed"),
        ] {
            let (got, answer) = post(&host, principals, "sam", ROUTE, &body(turn));
            assert_eq!(
                (got, answer.pointer("/refusal/code").and_then(Value::as_str)),
                (status, Some(want)),
                "{answer}"
            );
        }
        let types = |who: &str| {
            post(
                &host,
                &live,
                who,
                &format!("{ROUTE}/snapshot"),
                &body(turn_id),
            )
            .1["rows"]
                .as_array()
                .map(|rows| {
                    rows.iter()
                        .filter_map(|row| row["objectType"].as_str())
                        .collect::<Vec<_>>()
                        .join(",")
                })
        };
        assert_eq!(
            (types("sam"), types("cal")),
            (
                Some(
                    "treasury.CashShift,treasury.CashDrawer,treasury.CashCount,norn.ActionCall"
                        .into()
                ),
                Some("treasury.CashShift".into())
            )
        );
        for (method, who, query, status, code) in [
            (
                "GET",
                "sam",
                "orgId=example&environmentId=dev",
                404,
                "view.not_found",
            ),
            (
                "GET",
                "cal",
                "orgId=example&environmentId=dev",
                403,
                "authz.denied",
            ),
            (
                "GET",
                "cal",
                "orgId=other&environmentId=dev&limit=zz",
                403,
                "authz.denied",
            ),
            (
                "POST",
                "sam",
                "orgId=example&environmentId=dev",
                405,
                "route.method_not_allowed",
            ),
        ] {
            let r = server::handle_all(
                &host,
                &live,
                None,
                &norn_api::definition_routes::DefinitionKinds::default(),
                &crate::hosted::request(
                    method,
                    "/v1/views/treasury.missing",
                    query,
                    Some(&format!("Bearer fixture:{who}")),
                    1,
                    "",
                ),
            );
            assert_eq!(
                (
                    r.status,
                    serde_json::from_str::<Value>(&r.body).unwrap()["code"].as_str()
                ),
                (status, Some(code)),
                "{method} {who} {query}: {}",
                r.body
            );
        }
    });
    let (Some(dir), Some(pkg)) = (
        std::env::var_os("NORN_CELL_WASM_PARITY_OUT"),
        std::env::var_os("NORN_CELL_WASM_DEMO"),
    ) else {
        return;
    };
    #[allow(
        clippy::disallowed_methods,
        reason = "test-only: the demo reaches the dev host through bun"
    )]
    let mut child = Command::new("bun")
        .current_dir("../../tools/norn-ts")
        .arg("../../crates/norn-cell-wasm/tests/parity/demo.ts")
        .arg(pkg)
        .arg(dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let (mut to_demo, from_demo) = (
        child.stdin.take().unwrap(),
        BufReader::new(child.stdout.take().unwrap()),
    );
    for line in from_demo.lines().map_while(Result::ok) {
        match line
            .strip_prefix("POST ")
            .and_then(|request| request.split_once(' '))
        {
            Some((path, body)) => {
                let (status, answer) = post(&served, &live, "sam", path, body);
                writeln!(to_demo, "{status} {answer}").unwrap();
            }
            None => println!("{line}"),
        }
    }
    assert!(
        child.wait().unwrap().success(),
        "the demo against the dev host failed"
    );
}
