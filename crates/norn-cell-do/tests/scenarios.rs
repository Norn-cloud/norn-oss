use crate::hosted::request as http_request;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use super::step_cell::{
    APPROVER, Cell, DERIVES_LOSS, MELT, MELT_ACTION, MEMBER, NOW, OPERATOR, SCOPE, call, call_at,
    call_with, cell, cell_on, melt_body,
};
use norn_api::refusal::Refusal;
use norn_api::scenarios::{Forker, Forwarded, MAX_FORK_BYTES, RemoteWorlds};
use norn_cell::{ForkEngine as _, ForkPin, StoreOptions};
use norn_cell_do::server;
use serde_json::{Value, json};

struct InProcess {
    path: std::path::PathBuf,
    worlds: Mutex<BTreeMap<String, Cell>>,
    minted: AtomicUsize,
}

impl RemoteWorlds for InProcess {
    fn fork(&self, pin: &ForkPin) -> Result<String, Refusal> {
        let live =
            crate::storage::open(&self.path, StoreOptions::default()).map_err(Refusal::host)?;
        let copy = live.fork_engine().map_err(Refusal::host)?;
        norn_cell::adopt_fork(&copy, pin).map_err(Refusal::host)?;
        let handle = format!("child-{}", self.minted.fetch_add(1, Ordering::SeqCst));
        self.worlds
            .lock()
            .map_err(Refusal::host)?
            .insert(handle.clone(), cell_on(copy, false));
        Ok(handle)
    }

    fn forward(&self, handle: &str, request: &Forwarded<'_>) -> Result<(u16, String), Refusal> {
        let worlds = self.worlds.lock().map_err(Refusal::host)?;
        let child = worlds
            .get(handle)
            .ok_or_else(|| Refusal::host("no such world"))?;
        let server::Response { status, body } = server::handle_all(
            &child.host,
            &child.principals,
            Some(&child.handles),
            &child.kinds,
            &http_request(
                request.method,
                request.path,
                request.query,
                request.authorization,
                NOW,
                request.body,
            ),
        );
        Ok((status, body))
    }

    fn discard(&self, handle: &str) -> Result<(), Refusal> {
        self.worlds.lock().map_err(Refusal::host)?.remove(handle);
        Ok(())
    }
}

fn forking_within(budget: u64) -> Cell {
    let mut cell = cell();
    cell.host = cell.host.with_forker(Forker::copying(), budget);
    cell
}

fn forking() -> Cell {
    forking_within(MAX_FORK_BYTES)
}

#[allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    reason = "scenario dispatch correspondence"
)]
fn fork(cell: &Cell, auth: Option<&str>, name: &str) -> String {
    let (status, scenario) = call(
        cell,
        "POST",
        "/v1/scenarios:fork",
        auth,
        &json!({ "name": name }).to_string(),
    );
    assert_eq!(status, 200, "{scenario}");
    assert_eq!(scenario["state"], json!("open"));
    scenario["id"].as_str().unwrap().to_owned()
}

#[allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    reason = "scenario dispatch correspondence"
)]
fn gate(cell: &Cell) {
    super::approvals::gate(cell, Some(60_000));
}

fn melt(cell: &Cell, prefix: &str, auth: Option<&str>, body: &str) -> (u16, Value) {
    call(
        cell,
        "POST",
        &format!("{prefix}/actions/{MELT_ACTION}"),
        auth,
        body,
    )
}

#[test]
fn mcp_simulates_actions_reads_and_questions_in_one_fork() {
    crate::storage::check_property(|| -> Result<(), Box<dyn std::error::Error>> {
        let live = forking();
        let refused = |error: Refusal| format!("{error:?}");
        let (model, install) = super::action_cell::melt_install_edited(
            DERIVES_LOSS,
            |artifacts| {
                let time = json!({"id":"occurred_at", "type":{"kind":"timestamp","timezone":"utc"},
                "default":"2026-07-07T12:00:00Z"});
                let measure = json!({"id":"measure_g", "default":"12", "type":{
                "kind":"decimal","scale":0,"unit":{"system":"ucum","code":"g"},
                "additivity":{"kind":"additive"}}});
                artifacts
                    .iter_mut()
                    .filter(|doc| {
                        doc.get("artifactId").and_then(Value::as_str)
                            == Some("constitution.Melt.entity")
                    })
                    .filter_map(|doc| doc.pointer_mut("/payload/objectType/properties"))
                    .filter_map(Value::as_array_mut)
                    .for_each(|properties| properties.extend([time.clone(), measure.clone()]));
            },
            norn_api::action_admission::prepare_action_model,
            NOW.saturating_mul(1000),
        );
        live.host
            .install_definitions(model, install, None)
            .map_err(refused)?;
        let derived =
            norn_cell_do::questions::DerivedQuestions::new([9; 32], live.host.scope().clone());
        let runtime = derived.questions(&live.host).map_err(refused)?;
        let rpc = |auth, name, arguments: Value| {
            let body = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":name,"arguments":arguments}}).to_string();
            let request = http_request("POST", "/v1/mcp", SCOPE, auth, NOW, &body);
            let response = server::handle_all(
                &live.host,
                &live.principals,
                Some(&runtime),
                &live.kinds,
                &request,
            );
            let (_, document) = crate::hosted::document(&response);
            document.get("result").cloned().unwrap_or(document)
        };
        let invoke = |name, arguments| {
            let result = rpc(OPERATOR, name, arguments);
            assert_eq!(result.get("isError"), Some(&json!(false)), "{result}");
            result.get("structuredContent").cloned().unwrap_or_default()
        };
        let fork_args = json!({"op":"fork","name":"mcp simulation"});
        let fork = invoke("norn_scenario", fork_args);
        let id = fork
            .get("id")
            .and_then(Value::as_str)
            .ok_or("missing scenario ID")?;
        let head = live.host.verified_head().map_err(refused)?.hash;
        let handle = norn_cell::compute::lineage::keyed_revision_handle(&[9; 32], &head);
        assert_eq!(fork.pointer("/base/hash"), Some(&json!(handle)));
        let scenario = |op| invoke("norn_scenario", json!({"op":op,"scenarioId":id}));
        let action = json!({"scenarioId":id, "action":MELT_ACTION,
        "input":{"id":"melt-7","input_fine_g":"12","output_fine_g":"10"}});
        for outcome in ["committed", "replayed"] {
            assert_eq!(
                invoke("norn_call_action", action.clone()).get("outcome"),
                Some(&json!(outcome))
            );
        }
        assert_eq!(scenario("get").get("calls"), Some(&json!(1)));
        let read = |scenario| json!({"type": MELT, "scenarioId": scenario});
        let records = |args| invoke("norn_query_objects", args);
        assert_eq!(
            records(read(id)).pointer("/records/0/id"),
            Some(&json!("melt-7"))
        );
        assert_eq!(
            records(json!({"type":MELT})).get("records"),
            Some(&json!([]))
        );
        let outsider = |args| rpc(MEMBER, "norn_query_objects", args);
        assert_eq!(outsider(read(id)), outsider(read("scn-absent")));
        let unowned = rpc(MEMBER, "norn_call_action", action);
        assert_eq!(
            unowned.pointer("/structuredContent/code"),
            Some(&json!("scenario.not_found"))
        );
        let listed = rpc(MEMBER, "norn_scenario", json!({"op":"list"}));
        assert_eq!(listed.pointer("/structuredContent/items"), Some(&json!([])));

        let listed = invoke("norn_list_metrics", json!({}));
        let metric = listed
            .get("metrics")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .find(|metric| {
                metric.get("expression") == Some(&json!("measure_g"))
                    && metric.get("objectType") == Some(&json!(MELT))
            })
            .and_then(|metric| metric.get("name"))
            .ok_or("missing melt metric")?;
        let question = json!({"irVersion":"0.1", "name":"ops.melt_total", "objectSet":MELT,
        "aggregate":[{"metric":metric}],
        "window":{"start":"2026-07-06T00:00:00Z","end":"2026-07-08T00:00:00Z"},
        "freshness":{"kind":"live","maxAgeMs":60000}});
        let evaluate = json!({"scenarioId":id,"question":question});
        let answer = invoke("norn_evaluate", evaluate);
        assert_eq!(answer.get("simulated"), Some(&json!(true)), "{answer}");
        assert!(answer.to_string().contains("melt-7"), "{answer}");
        let lp = json!({"scenarioId":id,"kind":"lp","variables":[{"name":"x","upper":1}],
        "objective":{"sense":"max","terms":{"x":1}}});
        let solved = invoke("norn_optimize", lp);
        assert_eq!(solved.get("status"), Some(&json!("optimal")));
        let diff = scenario("diff");
        for (path, expected) in [
            ("/against", "live"),
            ("/records/0/objectId", "melt-7"),
            ("/records/0/change", "added"),
        ] {
            assert_eq!(diff.pointer(path), Some(&json!(expected)), "{diff}");
        }
        assert_eq!(scenario("discard").get("state"), Some(&json!("discarded")));
        let discarded = rpc(OPERATOR, "norn_query_objects", read(id));
        assert_eq!(
            discarded.pointer("/structuredContent/code"),
            Some(&json!("scenario.not_found"))
        );
        Ok(())
    });
}

#[test]
#[allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    reason = "scenario dispatch correspondence"
)]
fn a_scenario_proposes_as_pending_decisions_and_discards() {
    crate::storage::check_property(|| {
        let live = forking();
        let id = fork(&live, OPERATOR, "proposal");
        let prefix = format!("/v1/scenarios/{id}");
        let object = format!("/v1/objects/{MELT}/melt-7");
        for _attempt in 0..2 {
            let body = melt_body("melt-7", "12", "10", "k-1");
            assert_eq!(melt(&live, &prefix, OPERATOR, &body).0, 200);
        }
        let propose = format!("{prefix}:propose");
        let submit = || call(&live, "POST", &propose, OPERATOR, "");
        let (status, unheld) = submit();
        assert_eq!(status, 200, "{unheld}");
        assert_eq!(unheld["items"][0]["outcome"], json!("refused"));
        assert_eq!(
            unheld["items"][0]["refusal"]["code"],
            json!("scenario.approval_required")
        );
        assert_eq!(call(&live, "GET", &object, OPERATOR, "").0, 404);

        gate(&live);
        let (status, held) = submit();
        assert_eq!(status, 200, "{held}");
        assert_eq!(held["items"][0]["outcome"], json!("pending"), "{held}");
        assert_eq!(held["items"].as_array().unwrap().len(), 1, "{held}");
        let decisions = call_with(
            &live,
            "GET",
            "/v1/decisions",
            &format!("{SCOPE}&state=pending"),
            APPROVER,
            "",
        );
        assert_eq!(
            decisions.1["items"][0]["id"],
            held["items"][0]["decision"]["id"]
        );
        assert_eq!(call(&live, "GET", &object, OPERATOR, "").0, 404);
        let later = NOW.saturating_add(120);
        let (_, lapsed) = call_at(&live, ("POST", &propose, SCOPE), OPERATOR, "", later);
        assert_eq!(
            lapsed["items"][0]["refusal"]["code"],
            json!("approval.expired"),
            "{lapsed}"
        );
        let decide = format!(
            "/v1/decisions/{}:decide",
            held["items"][0]["decision"]["id"].as_str().unwrap()
        );
        let (_, decided) = call_at(
            &live,
            ("POST", &decide, SCOPE),
            APPROVER,
            &json!({ "choice": "approve", "idempotencyKey": "late-1" }).to_string(),
            later,
        );
        assert_eq!(decided["code"], json!("decision.expired"), "{decided}");

        assert_eq!(
            call(&live, "POST", &format!("{prefix}:discard"), MEMBER, "").0,
            404
        );
        let (status, discarded) = call(&live, "POST", &format!("{prefix}:discard"), OPERATOR, "");
        assert_eq!((status, &discarded["state"]), (200, &json!("discarded")));
        assert_eq!(call(&live, "GET", &prefix, OPERATOR, "").0, 404);
    });
}

fn walk(live: &Cell) -> Vec<(u16, Value)> {
    let prefix = format!("/v1/scenarios/{}", fork(live, OPERATOR, "parity"));
    let object = format!("/objects/{MELT}/melt-7");
    let get = |leaf: &str| call(live, "GET", &format!("{prefix}{leaf}"), OPERATOR, "");
    let post = |verb| call(live, "POST", &format!("{prefix}:{verb}"), OPERATOR, "");
    let project = |(status, value): (u16, Value), paths: &[&str]| {
        let fields = paths
            .iter()
            .map(|path| value.pointer(path).cloned().unwrap_or_default());
        (status, Value::Array(fields.collect()))
    };
    let committed = melt_body("melt-7", "12", "10", "p-1");
    let malformed = r#"{"input":[],"idempotencyKey":"p-2"}"#;
    let action = |body| melt(live, &prefix, OPERATOR, body);
    let diff = [
        "/records/0/objectId",
        "/records/0/change",
        "/records/0/candidate/values",
    ];
    vec![
        project(action(&committed), &["/outcome", "/objectId"]),
        project(action(malformed), &["/code"]),
        project(get(&object), &["/values"]),
        project(
            call(live, "GET", &format!("/v1{object}"), OPERATOR, ""),
            &["/code"],
        ),
        project(get(":diff"), &diff),
        project(get(""), &["/calls"]),
        project(post("propose"), &["/items/0/refusal/code"]),
        project(post("discard"), &["/state"]),
        project(get(""), &[]),
    ]
}

#[test]
#[allow(clippy::unwrap_used, reason = "scenario dispatch correspondence")]
fn a_remote_world_answers_and_diffs_as_the_copying_fork() {
    crate::storage::check_property(|| {
        let dir = crate::storage::directory().unwrap();
        let path = dir.path().join("live.sqlite");
        let mut remote = cell_on(
            crate::storage::open(&path, StoreOptions::default()).unwrap(),
            true,
        );
        remote.host.set_remote_worlds(Arc::new(InProcess {
            path,
            worlds: Mutex::new(BTreeMap::new()),
            minted: AtomicUsize::new(0),
        }));
        let oracle = forking();
        let expected = walk(&oracle);
        assert_eq!(expected[0].0, 200, "{expected:?}");
        assert_eq!(walk(&remote), expected);
    });
}
