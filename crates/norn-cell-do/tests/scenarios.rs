use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use super::step_cell::{
    APPROVER, Cell, MELT, MELT_ACTION, MEMBER, NOW, OPERATOR, SCOPE, call, call_at, call_with,
    cell, cell_on, melt_body,
};
use norn_api::refusal::Refusal;
use norn_api::scenarios::{Forker, Forwarded, MAX_FORK_BYTES, RemoteWorlds};
use norn_cell::engine::NativeEngine;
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
            NativeEngine::open(&self.path, StoreOptions::default()).map_err(Refusal::host)?;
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
            &server::Request {
                method: request.method,
                path: request.path,
                query: request.query,
                authorization: request.authorization,
                now: NOW,
                body: request.body,
            },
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
    let mut body = json!({ "kind": "approval", "id": "ops.melt_approval", "payload": {
        "action": MELT_ACTION, "decider": { "roles": ["admin"] }, "expiresInMs": 60_000,
        "question": "Convert this melt?", "risk": "high" } });
    let (_, admitted) = call(
        cell,
        "POST",
        "/v1/definitions:admit",
        OPERATOR,
        &body.to_string(),
    );
    body["signoff"] = json!({ "restatementSha256": admitted["restatementSha256"] });
    let (status, installed) = call(
        cell,
        "POST",
        "/v1/definitions:install",
        OPERATOR,
        &body.to_string(),
    );
    assert_eq!(status, 200, "{installed}");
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
#[allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    reason = "scenario dispatch correspondence"
)]
fn a_scenario_refuses_exactly_what_live_refuses() {
    let live = forking();
    let operator = fork(&live, OPERATOR, "operator");
    let member = fork(&live, MEMBER, "member");
    let rows: [(Option<&str>, &str, String, &str); 5] = [
        (MEMBER, &member, melt_body("melt-7", "12", "10", "m-1"), ""),
        (
            OPERATOR,
            &operator,
            r#"{"input":{"id":"melt-9"},"idempotencyKey":"i-1"}"#.into(),
            "",
        ),
        (
            OPERATOR,
            &operator,
            r#"{"input":[],"idempotencyKey":"i-2"}"#.into(),
            "",
        ),
        (
            OPERATOR,
            &operator,
            melt_body("melt-7", "12", "10", "v-1"),
            "&version=99",
        ),
        (
            OPERATOR,
            &operator,
            melt_body("melt-8", "x", "10", "d-1"),
            "",
        ),
    ];
    for (auth, scenario, body, pin) in rows {
        let query = format!("{SCOPE}{pin}");
        let path = format!("/v1/actions/{MELT_ACTION}");
        let on_live = call_with(&live, "POST", &path, &query, auth, &body);
        let inside = format!("/v1/scenarios/{scenario}/actions/{MELT_ACTION}");
        let in_scenario = call_with(&live, "POST", &inside, &query, auth, &body);
        assert!(on_live.0 >= 400, "{}", on_live.1);
        assert_eq!(in_scenario, on_live, "{body}");
    }
    let unknown = "/v1/actions/constitution.melt.unknown";
    let body = melt_body("melt-7", "12", "10", "u-1");
    assert_eq!(
        call(
            &live,
            "POST",
            &format!("/v1/scenarios/{operator}/actions/constitution.melt.unknown"),
            OPERATOR,
            &body
        ),
        call(&live, "POST", unknown, OPERATOR, &body),
    );
}

#[test]
#[allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    reason = "scenario dispatch correspondence"
)]
fn a_scenario_commits_apart_from_live_and_diffs_what_the_caller_reads() {
    let live = forking();
    let id = fork(&live, OPERATOR, "loss what-if");
    let prefix = format!("/v1/scenarios/{id}");
    let raw = live.host.verified_head().unwrap().hash;
    let base = call(&live, "GET", &prefix, OPERATOR, "").1["base"]["hash"].clone();
    assert_eq!(
        base,
        json!(norn_cell::compute::lineage::keyed_revision_handle(
            &[9; 32], &raw
        ))
    );
    assert_ne!(base, json!(raw));
    let (status, receipt) = melt(
        &live,
        &prefix,
        OPERATOR,
        &melt_body("melt-7", "12", "10", "k-1"),
    );
    assert_eq!(status, 200, "{receipt}");
    let (status, replay) = melt(
        &live,
        &prefix,
        OPERATOR,
        &melt_body("melt-7", "12", "10", "k-1"),
    );
    assert_eq!((status, &replay["outcome"]), (200, &json!("replayed")));
    assert_eq!(
        call(&live, "GET", &prefix, OPERATOR, "").1["calls"],
        json!(1)
    );
    let object = format!("/v1/objects/{MELT}/melt-7");
    assert_eq!(
        call(
            &live,
            "GET",
            &format!("{prefix}/objects/{MELT}/melt-7"),
            OPERATOR,
            ""
        )
        .0,
        200
    );
    assert_eq!(call(&live, "GET", &object, OPERATOR, "").0, 404);

    let (status, diff) = call(&live, "GET", &format!("{prefix}:diff"), OPERATOR, "");
    assert_eq!(status, 200, "{diff}");
    assert_eq!(diff["against"], json!("live"));
    let melts: Vec<&Value> = diff["records"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|record| record["objectType"] == json!(MELT))
        .collect();
    assert_eq!(melts.len(), 1, "{diff}");
    assert_eq!(
        (&melts[0]["objectId"], &melts[0]["change"]),
        (&json!("melt-7"), &json!("added"))
    );

    let absent = call(&live, "GET", "/v1/scenarios/scn-absent", MEMBER, "");
    assert_eq!(absent.0, 404);
    assert_eq!(call(&live, "GET", &prefix, MEMBER, ""), absent);
    assert_eq!(
        call(&live, "GET", "/v1/scenarios", MEMBER, "").1["items"],
        json!([])
    );
    assert_eq!(
        melt(&live, &prefix, MEMBER, &melt_body("melt-8", "9", "8", "m")).0,
        404
    );
}

#[test]
#[allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    reason = "scenario dispatch correspondence"
)]
fn a_scenario_proposes_as_pending_decisions_and_discards() {
    let live = forking();
    let id = fork(&live, OPERATOR, "proposal");
    let prefix = format!("/v1/scenarios/{id}");
    let object = format!("/v1/objects/{MELT}/melt-7");
    for _attempt in 0..2 {
        let body = melt_body("melt-7", "12", "10", "k-1");
        assert_eq!(melt(&live, &prefix, OPERATOR, &body).0, 200);
    }
    let (status, unheld) = call(&live, "POST", &format!("{prefix}:propose"), OPERATOR, "");
    assert_eq!(status, 200, "{unheld}");
    assert_eq!(unheld["items"][0]["outcome"], json!("refused"));
    assert_eq!(
        unheld["items"][0]["refusal"]["code"],
        json!("scenario.approval_required")
    );
    assert_eq!(call(&live, "GET", &object, OPERATOR, "").0, 404);

    gate(&live);
    let (status, held) = call(&live, "POST", &format!("{prefix}:propose"), OPERATOR, "");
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
    let propose = format!("{prefix}:propose");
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
}

#[test]
#[allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    reason = "scenario dispatch correspondence"
)]
fn parked_calls_count_and_forks_stay_within_the_byte_budget() {
    let live = forking();
    gate(&live);
    let id = fork(&live, OPERATOR, "gated");
    let prefix = format!("/v1/scenarios/{id}");
    let (status, parked) = melt(
        &live,
        &prefix,
        OPERATOR,
        &melt_body("melt-7", "12", "10", "p-1"),
    );
    assert_eq!(status, 202, "{parked}");
    let (status, _) = melt(
        &live,
        &prefix,
        OPERATOR,
        r#"{"input":[],"idempotencyKey":"p-2"}"#,
    );
    assert_eq!(status, 400);
    assert_eq!(
        call(&live, "GET", &prefix, OPERATOR, "").1["calls"],
        json!(1)
    );

    let tight = forking_within(1);
    let (status, refused) = call(
        &tight,
        "POST",
        "/v1/scenarios:fork",
        OPERATOR,
        &json!({ "name": "too big" }).to_string(),
    );
    assert_eq!(
        (status, &refused["code"]),
        (429, &json!("scenario.fork_budget"))
    );
}

#[allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    reason = "scenario dispatch correspondence"
)]
fn walk(live: &Cell) -> Vec<(u16, Value)> {
    let id = fork(live, OPERATOR, "parity");
    let prefix = format!("/v1/scenarios/{id}");
    let mut seen = Vec::new();
    let (status, receipt) = melt(
        live,
        &prefix,
        OPERATOR,
        &melt_body("melt-7", "12", "10", "p-1"),
    );
    seen.push((status, json!([receipt["outcome"], receipt["objectId"]])));
    let (status, refused) = melt(
        live,
        &prefix,
        OPERATOR,
        r#"{"input":[],"idempotencyKey":"p-2"}"#,
    );
    seen.push((status, refused["code"].clone()));
    let (status, record) = call(
        live,
        "GET",
        &format!("{prefix}/objects/{MELT}/melt-7"),
        OPERATOR,
        "",
    );
    seen.push((status, record["values"].clone()));
    let (status, absent) = call(
        live,
        "GET",
        &format!("/v1/objects/{MELT}/melt-7"),
        OPERATOR,
        "",
    );
    seen.push((status, absent["code"].clone()));
    let (status, diff) = call(live, "GET", &format!("{prefix}:diff"), OPERATOR, "");
    let melts: Vec<Value> = diff["records"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| row["objectType"] == json!(MELT))
        .map(|row| json!([row["objectId"], row["change"], row["candidate"]["values"]]))
        .collect();
    seen.push((status, json!(melts)));
    let (status, scenario) = call(live, "GET", &prefix, OPERATOR, "");
    seen.push((status, scenario["calls"].clone()));
    let (status, proposal) = call(live, "POST", &format!("{prefix}:propose"), OPERATOR, "");
    seen.push((status, proposal["items"][0]["refusal"]["code"].clone()));
    let (status, discarded) = call(live, "POST", &format!("{prefix}:discard"), OPERATOR, "");
    seen.push((status, discarded["state"].clone()));
    seen.push((call(live, "GET", &prefix, OPERATOR, "").0, Value::Null));
    seen
}

#[test]
#[allow(clippy::unwrap_used, reason = "scenario dispatch correspondence")]
fn a_remote_world_answers_and_diffs_as_the_copying_fork() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("live.sqlite");
    let mut remote = cell_on(
        NativeEngine::open(&path, StoreOptions::default()).unwrap(),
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
}
