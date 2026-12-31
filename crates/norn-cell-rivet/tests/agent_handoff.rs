#![doc = module_path!()]

use crate::signed;
use norn_api::scope::CellScope;
use norn_cell_rivet::agent_actor::{
    Agent, AgentError, AgentGovernanceBridge, AgentMode, AgentService, CellAuthority,
};
use norn_cell_rivet::router::RouteTarget;
use norn_cell_rivet::services::StorageServices;
use serde_json::json;

struct Setup;

impl AgentGovernanceBridge for Setup {
    fn allows(&self, _: &CellScope, _: &Agent, _: Option<&str>) -> bool {
        true
    }
}

#[tokio::test]
async fn cell_authority_requires_the_same_delegator_for_both_sides_of_a_handoff()
-> anyhow::Result<()> {
    if signed::ran_in_child()? {
        return Ok(());
    }
    let scope = CellScope {
        org_id: "org_acme".into(),
        environment_id: "prod".into(),
    };
    let services = StorageServices {
        agents: true,
        ..StorageServices::default()
    };
    let cell = axum::Router::new().fallback(|uri: http::Uri| async move {
        if uri.path() == "/metadata" || uri.path().ends_with("/v2/cell/admission") {
            return axum::Json(json!({}));
        }
        assert!(uri.path().ends_with("/v1/objects/rooms.WorkThread/thread"));
        axum::Json(json!({
            "objectType":"rooms.WorkThread","id":"thread","scope":"org_acme/prod","version":1,
            "withheld":false,"withheldProperties":[],"values":{"room_id":"room","thread_id":"thread"}
        }))
    });
    let (_client, server, issue) = signed::install(cell, services).await?;
    let uri = "/v2/agents/leases/handoff?orgId=org_acme&environmentId=prod";
    let token = issue("admin");
    let headers = http::HeaderMap::from_iter([(http::header::AUTHORIZATION, token.parse()?)]);
    let actor = norn_cell_rivet::access::authorize(
        &RouteTarget::Agent(scope.clone()),
        &http::Method::POST,
        &uri.parse()?,
        &headers,
    )
    .await
    .ok_or_else(|| anyhow::anyhow!("signed caller required"))?;
    let mut setup = AgentService::new(scope.clone(), &Setup);
    for (id, owner) in [
        ("source", actor.user_id.as_str()),
        ("mine", actor.user_id.as_str()),
        ("other", "user:bob"),
    ] {
        setup
            .register_agent(
                id,
                "room",
                AgentMode::Delegated {
                    delegator_id: owner.into(),
                    delegation_id: id.into(),
                    revision: 1,
                },
            )
            .map_err(|error| anyhow::anyhow!("{error:?}"))?;
    }
    let lease = setup
        .claim_task("room", "thread", "source", 1, 100)
        .map_err(|error| anyhow::anyhow!("{error:?}"))?;
    let snapshot = setup.snapshot()?;
    for recipient in ["other", "mine"] {
        let mut request = rivetkit::Request::from_parts(
            "POST",
            uri,
            std::collections::HashMap::from([("authorization".into(), token.clone())]),
            serde_json::to_vec(&json!({"lease":lease,"agent_id":recipient,"ttl_ms":100}))?,
        )?;
        let authority = CellAuthority::for_request(&scope, &mut request)
            .await
            .map_err(|error| anyhow::anyhow!("{error:?}"))?;
        let mut service = AgentService::restore(&scope, &snapshot, &authority)?;
        let result = service.handle(&request, 2);
        if recipient == "other" {
            assert!(matches!(result, Err(AgentError::Denied)));
            assert_eq!(service.release_lease(&lease, 3), Ok(()));
        } else {
            assert!(result.is_ok());
            assert_eq!(service.release_lease(&lease, 3), Err(AgentError::Denied));
        }
    }
    server.abort();
    Ok(())
}
