#![doc = module_path!()]

use crate::signed;
use http::{HeaderMap, Method};
use norn_api::LocalActor;
use norn_api::scope::CellScope;
use norn_cell_rivet::agent_actor::{
    Agent, AgentError, AgentGovernanceBridge, AgentMode, AgentProposal, AgentService, Dispatch,
    Task,
};
use norn_cell_rivet::router::{RouteTarget, parse_route_target};
use norn_cell_rivet::services::StorageServices;
use serde_json::{Value, json};
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Default)]
struct Policy {
    denied: AtomicBool,
}

fn scope() -> CellScope {
    CellScope {
        org_id: "org_acme".into(),
        environment_id: "prod".into(),
    }
}

impl AgentGovernanceBridge for Policy {
    fn allows(&self, tenant: &CellScope, agent: &Agent, _thread_id: Option<&str>) -> bool {
        tenant == &scope() && (agent.agent_id != "personal" || !self.denied.load(Ordering::Acquire))
    }
}

fn task(id: &str) -> Task {
    Task {
        agent_id: id.into(),
        room_id: "room".into(),
        thread_id: id.into(),
        revision: 1,
    }
}

fn delegated() -> AgentMode {
    AgentMode::Delegated {
        delegator_id: "user:alice".into(),
        delegation_id: "grant".into(),
        revision: 1,
    }
}

fn setup(policy: &Policy) -> Result<AgentService<'_>, AgentError> {
    let mut service = AgentService::new(scope(), policy);
    service.register_agent("workspace", "room", AgentMode::Workspace)?;
    service.register_agent("personal", "room", delegated())?;
    Ok(service)
}

fn next(service: &mut AgentService<'_>, now: u64) -> Result<Dispatch, AgentError> {
    service
        .next_due_jobs(now, 1)
        .pop()
        .ok_or(AgentError::Invalid)
}

#[test]
fn leases_exclude_competitors_and_fence_expired_released_and_handed_off_owners()
-> Result<(), AgentError> {
    let policy = Policy::default();
    let mut service = setup(&policy)?;
    let lease = service.claim_task("room", "personal", "personal", 0, 10)?;
    service.enqueue_wake(task("personal"), "start", None, 0)?;
    let running = next(&mut service, 0)?;
    assert_eq!(
        service.claim_task("room", "personal", "workspace", 9, 10),
        Err(AgentError::Conflict)
    );
    let renewed = service.renew_lease(&lease, 5, 10)?;
    assert_eq!(service.release_lease(&lease, 6), Err(AgentError::Denied));
    assert_eq!(service.next_alarm_ms(), Some(15));
    let taken = service.claim_task("room", "personal", "workspace", 15, 20)?;
    assert_eq!(
        service.renew_lease(&renewed, 15, 10),
        Err(AgentError::Denied)
    );
    let back = service.handoff_task(&taken, "personal", 16, 20)?;
    assert_eq!(service.release_lease(&taken, 17), Err(AgentError::Denied));
    assert_eq!(service.complete_job(&running, 17), Err(AgentError::Denied));
    let fresh = next(&mut service, 17)?;
    assert_ne!(fresh.lease_id, running.lease_id);
    service.release_lease(&back, 18)?;
    assert_eq!(service.complete_job(&fresh, 18), Err(AgentError::Denied));
    assert_eq!(service.next_alarm_ms(), None);
    Ok(())
}

#[test]
fn dispatch_and_completion_recheck_policy_and_revision() -> Result<(), AgentError> {
    let policy = Policy::default();
    let mut service = setup(&policy)?;
    for (id, due) in [("personal", 0), ("workspace", 1)] {
        service.claim_task("room", id, id, 0, 100)?;
        service.enqueue_wake(task(id), id, None, due)?;
    }
    policy.denied.store(true, Ordering::Release);
    let allowed = next(&mut service, 1)?;
    assert_eq!(allowed.task.agent_id, "workspace");
    service.complete_job(&allowed, 2)?;
    policy.denied.store(false, Ordering::Release);
    let personal = next(&mut service, 2)?;
    policy.denied.store(true, Ordering::Release);
    assert_eq!(service.complete_job(&personal, 3), Err(AgentError::Denied));
    policy.denied.store(false, Ordering::Release);
    assert_eq!(
        service.revoke_delegation("personal", "wrong", 1),
        Err(AgentError::Denied)
    );
    let revoked = service.revoke_delegation("personal", "grant", 1)?;
    assert_eq!(revoked.revision, 2);
    assert_eq!(service.complete_job(&personal, 4), Err(AgentError::Denied));
    assert_eq!(
        service.set_agent_enabled("personal", 2, true),
        Err(AgentError::Denied)
    );
    assert_eq!(
        service.register_agent("personal", "room", delegated()),
        Err(AgentError::Conflict)
    );
    service.set_agent_enabled("workspace", 1, false)?;
    assert_eq!(
        service.claim_task("room", "other", "workspace", 5, 10),
        Err(AgentError::Denied)
    );
    assert_eq!(service.set_agent_enabled("workspace", 2, true)?.revision, 3);
    assert_eq!(
        service.enqueue_wake(task("workspace"), "late", None, 6),
        Err(AgentError::Denied)
    );
    Ok(())
}

#[test]
fn duplicate_delivery_and_backoff_do_not_starve_other_agents() -> Result<(), AgentError> {
    let policy = Policy::default();
    let mut service = setup(&policy)?;
    for (id, due) in [("personal", 1), ("workspace", 2)] {
        service.claim_task("room", id, id, 0, 100)?;
        let job = service.enqueue_wake(task(id), id, None, due)?;
        assert_eq!(job.delivery_id.len(), 64);
        assert_eq!(service.enqueue_wake(task(id), id, None, 5)?, job);
    }
    assert_eq!(
        service.enqueue_wake(task("personal"), &"x".repeat(513), None, 0),
        Err(AgentError::Invalid)
    );
    assert_eq!(service.next_alarm_ms(), Some(1));
    let failed = next(&mut service, 2)?;
    assert_eq!(failed.task.agent_id, "personal");
    service.fail_job(&failed, 2, 20)?;
    let healthy = next(&mut service, 2)?;
    assert_eq!(healthy.task.agent_id, "workspace");
    service.complete_job(&healthy, 3)?;
    assert_eq!(service.next_alarm_ms(), Some(22));
    assert_eq!(service.next_due_jobs(21, 1), Vec::<Dispatch>::new());
    let retry = next(&mut service, 22)?;
    assert_eq!(service.complete_job(&failed, 22), Err(AgentError::Denied));
    service.fail_job(&retry, 22, 0)?;
    service.revoke_delegation("personal", "grant", 1)?;
    service.enqueue_wake(task("workspace"), "other", None, 25)?;
    assert_eq!(next(&mut service, 25)?.task.agent_id, "workspace");
    Ok(())
}

#[test]
fn proposals_preserve_attribution_and_bind_scope_room_fork_and_content() -> Result<(), AgentError> {
    let policy = Policy::default();
    let mut service = setup(&policy)?;
    assert_eq!(
        service.claim_task("other", "personal", "personal", 0, 20),
        Err(AgentError::Denied)
    );
    service.claim_task("room", "personal", "personal", 0, 20)?;
    service.enqueue_wake(task("personal"), "new", Some("draft".into()), 0)?;
    let proposal = AgentProposal {
        dispatch: next(&mut service, 1)?,
        content: "review".into(),
    };
    let mut wrong = proposal.clone();
    wrong.dispatch.scope.environment_id = "dev".into();
    assert_eq!(service.record_proposal(wrong, 2), Err(AgentError::Denied));
    let mut wrong = proposal.clone();
    wrong.dispatch.fork_id = None;
    assert_eq!(service.record_proposal(wrong, 2), Err(AgentError::Denied));
    let receipt = service.record_proposal(proposal.clone(), 2)?;
    assert_eq!(receipt.mode, delegated());
    assert_eq!(receipt.dispatch.fork_id.as_deref(), Some("draft"));
    assert_eq!(service.record_proposal(proposal.clone(), 30)?, receipt);
    let mut changed = proposal;
    changed.content = "replace".into();
    assert_eq!(
        service.record_proposal(changed, 31),
        Err(AgentError::Conflict)
    );
    Ok(())
}

#[tokio::test]
async fn agent_routes_require_a_scoped_signed_caller() -> anyhow::Result<()> {
    if signed::ran_in_child()? {
        return Ok(());
    }
    let services = StorageServices {
        agents: true,
        ..StorageServices::default()
    };
    let (_client, server, issue) = signed::install(axum::Router::new(), services).await?;
    let query = "orgId=org_acme&environmentId=prod";
    let target = RouteTarget::Agent(scope());
    assert_eq!(parse_route_target("/v2/agents/status", query)?, target);
    let mut headers = HeaderMap::new();
    for (role, write, status) in [
        ("admin", true, true),
        ("member", true, false),
        ("viewer", false, false),
    ] {
        headers.insert("authorization", issue(role).parse()?);
        for (method, path, permitted) in [
            (Method::POST, "leases/renew", write),
            (Method::GET, "leases/renew", false),
            (Method::POST, "leases/handoff", write),
            (Method::GET, "leases/handoff", false),
            (Method::POST, "wakes/fail", write),
            (Method::GET, "wakes/fail", false),
            (Method::POST, "wakes", write),
            (Method::GET, "status", status),
            (Method::GET, "wakes", false),
        ] {
            let uri = format!("/v2/agents/{path}?{query}").parse()?;
            assert_eq!(
                norn_cell_rivet::access::authorize(&target, &method, &uri, &headers)
                    .await
                    .is_some(),
                permitted
            );
        }
        let other = "/v2/agents/wakes?orgId=org_acme&environmentId=dev".parse()?;
        assert!(
            norn_cell_rivet::access::authorize(&target, &Method::POST, &other, &headers)
                .await
                .is_none()
        );
    }
    server.abort();
    Ok(())
}

struct Caller(LocalActor);

impl AgentGovernanceBridge for Caller {
    fn allows(&self, tenant: &CellScope, agent: &Agent, thread: Option<&str>) -> bool {
        tenant == &scope()
            && agent.room_id == "room"
            && thread.is_none_or(|id| id == "personal")
            && agent.mode.allows(&self.0)
    }
}

fn post(
    service: &mut AgentService<'_>,
    path: &str,
    body: &Value,
    now: u64,
) -> Result<Value, AgentError> {
    let request = rivetkit::Request::from_parts(
        "POST",
        &format!("/v2/agents/{path}"),
        std::collections::HashMap::new(),
        body.to_string().into_bytes(),
    )
    .map_err(|_err| AgentError::Invalid)?;
    let response = service.handle(&request, now)?;
    serde_json::from_slice(response.body()).map_err(|_err| AgentError::Invalid)
}

#[test]
fn delegated_identity_and_dispatch_survive_reload_but_not_revocation() -> Result<(), AgentError> {
    let caller = Caller(LocalActor::new("user:alice", vec!["member".into()]));
    let mut service = AgentService::new(scope(), &caller);
    for mode in [
        json!({"kind":"workspace"}),
        json!({"kind":"delegated","delegator_id":"user:bob","delegation_id":"grant","revision":1}),
    ] {
        assert_eq!(
            post(
                &mut service,
                "register",
                &json!({"agent_id":"personal","room_id":"room","mode":mode}),
                0
            ),
            Err(AgentError::Denied)
        );
    }
    service.register_agent("personal", "room", delegated())?;
    service.enqueue_wake(task("personal"), "event", None, 3)?;
    service.claim_task("room", "personal", "personal", 2, 20)?;
    let dispatch = next(&mut service, 3)?;
    let encoded = service.snapshot().map_err(|_err| AgentError::Invalid)?;
    let mut other = scope();
    other.environment_id = "dev".into();
    assert!(AgentService::restore(&other, &encoded, &caller).is_err());
    let mut resumed =
        AgentService::restore(&scope(), &encoded, &caller).map_err(|_err| AgentError::Invalid)?;
    assert_eq!(resumed.next_due_jobs(4, 1), Vec::<Dispatch>::new());
    assert_eq!(resumed.next_alarm_ms(), Some(22));
    resumed.revoke_delegation("personal", "grant", 1)?;
    assert_eq!(
        resumed.record_proposal(
            AgentProposal {
                dispatch,
                content: "draft".into()
            },
            5
        ),
        Err(AgentError::Denied)
    );
    assert_eq!(resumed.next_alarm_ms(), None);
    Ok(())
}

#[test]
fn command_rejects_embedded_authority() {
    let policy = Policy::default();
    let mut service = AgentService::new(scope(), &policy);
    let registration =
        json!({"room_id":"room","agent_id":"personal","mode":{"kind":"workspace"},"actor":"owner"});
    assert_eq!(
        post(&mut service, "register", &registration, 0),
        Err(AgentError::Invalid)
    );
}

#[test]
fn commands_bind_claim_renew_failure_and_handoff_to_current_authority() -> Result<(), AgentError> {
    let policy = Policy::default();
    let mut service = setup(&policy)?;
    service.claim_task("room", "workspace", "workspace", 0, 100)?;
    service.enqueue_wake(task("workspace"), "earlier", None, 0)?;
    service.enqueue_wake(task("personal"), "unrelated", None, 0)?;
    let delivery = service.enqueue_wake(task("personal"), "delivery", Some("fork".into()), 1)?;
    let claim = json!({"task":task("personal"),"ttl_ms":10,"delivery_id":delivery.delivery_id});
    let claimed = post(&mut service, "leases/claim", &claim, 1)?;
    assert_eq!(claimed["dispatch"]["task"], claim["task"]);
    assert_eq!(claimed["dispatch"]["delivery_id"], claim["delivery_id"]);
    let renew = json!({"lease":claimed["lease"],"ttl_ms":20});
    let fail = json!({"dispatch":claimed["dispatch"],"retry_after_ms":3});
    let handoff = json!({"lease":claimed["lease"],"agent_id":"workspace","ttl_ms":10});
    for (path, body) in [
        ("leases/renew", &renew),
        ("leases/handoff", &handoff),
        ("wakes/fail", &fail),
    ] {
        let mut forged = body.clone();
        forged["actor"] = json!("owner");
        assert_eq!(
            post(&mut service, path, &forged, 2),
            Err(AgentError::Invalid)
        );
        let mut other = body.clone();
        let key = if path == "wakes/fail" {
            "dispatch"
        } else {
            "lease"
        };
        other[key]["scope"]["environmentId"] = json!("dev");
        assert_eq!(post(&mut service, path, &other, 2), Err(AgentError::Denied));
        policy.denied.store(true, Ordering::Release);
        assert_eq!(post(&mut service, path, body, 2), Err(AgentError::Denied));
        policy.denied.store(false, Ordering::Release);
    }
    let renewed = post(&mut service, "leases/renew", &renew, 2)?;
    assert_eq!(renewed["expires_ms"], 22);
    assert_eq!(
        post(&mut service, "leases/renew", &renew, 3),
        Err(AgentError::Denied)
    );
    assert_eq!(
        post(&mut service, "leases/handoff", &handoff, 3),
        Err(AgentError::Denied)
    );
    assert_eq!(
        post(&mut service, "wakes/fail", &fail, 3)?,
        claimed["dispatch"]
    );
    assert!(post(&mut service, "leases/claim", &claim, 5)?["dispatch"].is_null());
    let retry = post(&mut service, "leases/claim", &claim, 6)?;
    assert_eq!(retry["dispatch"]["attempt"], 2);
    assert_eq!(
        post(&mut service, "wakes/fail", &fail, 6),
        Err(AgentError::Denied)
    );
    let mut transfer = handoff;
    transfer["lease"] = renewed;
    let next = post(&mut service, "leases/handoff", &transfer, 7)?;
    assert_ne!(next["lease_id"], claimed["lease"]["lease_id"]);
    assert_eq!(next["task"]["agent_id"], "workspace");
    let stale = json!({"dispatch":retry["dispatch"],"retry_after_ms":1});
    assert_eq!(
        post(&mut service, "wakes/fail", &stale, 7),
        Err(AgentError::Denied)
    );
    Ok(())
}

#[test]
fn handoff_requires_recipient_authority_and_a_live_source() -> Result<(), AgentError> {
    let policy = Policy::default();
    let mut service = setup(&policy)?;
    let lease = service.claim_task("room", "personal", "workspace", 0, 10)?;
    let handoff = json!({"lease":lease,"agent_id":"personal","ttl_ms":10});
    policy.denied.store(true, Ordering::Release);
    assert_eq!(
        post(&mut service, "leases/handoff", &handoff, 1),
        Err(AgentError::Denied)
    );
    policy.denied.store(false, Ordering::Release);
    assert_eq!(
        post(&mut service, "leases/handoff", &handoff, 10),
        Err(AgentError::Denied)
    );
    Ok(())
}

#[test]
fn studio_worker_journey_matches_agent_commands_across_restarts() -> Result<(), AgentError> {
    #[derive(serde::Deserialize)]
    struct Step {
        now: u64,
        path: String,
        job: Option<[String; 4]>,
        body: Value,
        response: Value,
    }

    let steps: Vec<Step> = serde_json::from_str(include_str!("agent-journey.json"))
        .map_err(|_err| AgentError::Invalid)?;
    let caller = Caller(LocalActor::new("user:alice", vec!["member".into()]));
    let mut service = AgentService::new(scope(), &caller);
    for mut step in steps {
        if let Some(job) = step.job {
            let encoded = serde_json::to_vec(&job).map_err(|_err| AgentError::Invalid)?;
            step.body["delivery_key"] = Value::String(norn_api::uploads::sha256_hex(&encoded));
        }
        let expected = match step.response.as_u64() {
            Some(403) => Err(AgentError::Denied),
            Some(409) => Err(AgentError::Conflict),
            _ => Ok(step.response),
        };
        assert_eq!(
            post(&mut service, &step.path, &step.body, step.now),
            expected,
            "{}",
            step.path
        );
        let encoded = service.snapshot().map_err(|_err| AgentError::Invalid)?;
        service = AgentService::restore(&scope(), &encoded, &caller)
            .map_err(|_err| AgentError::Invalid)?;
    }
    Ok(())
}

#[test]
fn exclusive_claim_cannot_share_a_heartbeat_even_with_the_same_agent() -> Result<(), AgentError> {
    let policy = Policy::default();
    let mut service = setup(&policy)?;
    let first = service.enqueue_wake(task("personal"), "first", None, 1)?;
    let second = service.enqueue_wake(task("personal"), "second", None, 1)?;
    let claim =
        |id: &str| json!({"task":task("personal"),"delivery_id":id,"ttl_ms":10,"exclusive":true});
    let held = post(&mut service, "leases/claim", &claim(&first.delivery_id), 1)?;
    let next = claim(&second.delivery_id);
    assert_eq!(
        post(&mut service, "leases/claim", &next, 2),
        Err(AgentError::Conflict)
    );
    let renewed = post(
        &mut service,
        "leases/renew",
        &json!({"lease":held["lease"],"ttl_ms":20}),
        3,
    )?;
    assert_eq!(
        post(&mut service, "leases/claim", &next, 11),
        Err(AgentError::Conflict)
    );
    assert_eq!(
        post(&mut service, "leases/release", &held["lease"], 12),
        Err(AgentError::Denied)
    );
    post(&mut service, "leases/release", &renewed, 13)?;
    let fresh = post(&mut service, "leases/claim", &next, 13)?;
    assert_eq!(fresh["dispatch"]["delivery_id"], second.delivery_id);
    assert_ne!(fresh["lease"]["lease_id"], held["lease"]["lease_id"]);
    Ok(())
}
