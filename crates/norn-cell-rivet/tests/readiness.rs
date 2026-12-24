#![doc = module_path!()]

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use anyhow::Result;
use axum::body::{Body, to_bytes};
use http::{Request, StatusCode};
use norn_api::scope::CellScope;
use norn_cell_rivet::{
    actor::{actor_key_matches_scope, alarm_scope},
    readiness::Probe,
    router::Router,
};
use rivetkit::ActorKeySegment::{Number, String as Name};
use rivetkit::client::{Client, ClientConfig};
use tokio_util::sync::CancellationToken;

#[test]
fn http_requires_one_canonical_cell_key() {
    let scope = CellScope {
        org_id: "one".into(),
        environment_id: "dev".into(),
    };
    let valid = || Name("one/dev".into());
    assert!(actor_key_matches_scope(&[valid()], &scope));
    let stored = Some(r#"["one","dev"]"#);
    assert_eq!(alarm_scope(&[valid()], stored).as_ref(), Some(&scope));
    assert_eq!(alarm_scope(&[valid()], None).as_ref(), Some(&scope));
    assert!(alarm_scope(&[valid()], Some("invalid")).is_none());
    for key in [
        vec![],
        vec![Number(1.0)],
        vec![Name("two/dev".into())],
        vec![Name("one/live".into())],
        vec![valid(), valid()],
        vec![valid(), Number(2.0)],
        vec![Name("one".into()), Name("dev".into())],
    ] {
        assert!(!actor_key_matches_scope(&key, &scope));
        assert!(alarm_scope(&key, stored).is_none());
        if key.len() != 1 {
            assert!(alarm_scope(&key, None).is_none());
        }
    }
}

async fn health(router: &Arc<Router>, ready: bool) -> Result<()> {
    for path in ["/healthz", "/readyz"] {
        let request = Request::builder().uri(path).body(Body::empty())?;
        let response = Arc::clone(router).serve(request).await;
        let (status, body) = if ready || path == "/healthz" {
            (StatusCode::OK, "ok")
        } else {
            (StatusCode::SERVICE_UNAVAILABLE, "unavailable")
        };
        assert_eq!(response.status(), status);
        assert_eq!(to_bytes(response.into_body(), 32).await?, body);
    }
    Ok(())
}

#[tokio::test]
async fn only_the_probe_actor_can_refresh_readiness_and_storage_failure_clears_it() -> Result<()> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let endpoint = format!("http://{}", listener.local_addr()?);
    let available = Arc::new(AtomicBool::new(true));
    let dependency = Arc::clone(&available);
    let engine = axum::Router::new().route(
        "/gateway/nornReadiness/request/check",
        axum::routing::get(move || async move {
            if dependency.load(Ordering::Acquire) {
                StatusCode::NO_CONTENT
            } else {
                StatusCode::SERVICE_UNAVAILABLE
            }
        }),
    );
    let server = tokio::spawn(async move { axum::serve(listener, engine).await });
    let client = Client::new(ClientConfig::new(endpoint).disable_metadata_lookup(true));
    let (sender, status) = tokio::sync::watch::channel(None);
    let router = Arc::new(
        Router::new(client.clone(), vec![]).with_readiness(status, CancellationToken::new()),
    );
    let probe = Probe::new(client.clone(), None, sender.clone());
    probe.refresh().await;
    health(&router, true).await?;
    Probe::new(client, Some("/dev/null".into()), sender)
        .refresh()
        .await;
    health(&router, false).await?;
    probe.refresh().await;
    health(&router, true).await?;
    available.store(false, Ordering::Release);
    probe.refresh().await;
    health(&router, false).await?;
    server.abort();
    let _stopped = server.await;
    Ok(())
}

#[tokio::test]
async fn readiness_requires_fresh_dependencies_and_a_live_runner() -> Result<()> {
    let client = Client::new(ClientConfig::new("http://127.0.0.1:1"));
    let shutdown = CancellationToken::new();
    let (probe, status) = tokio::sync::watch::channel(None);
    let router = Arc::new(Router::new(client, vec![]).with_readiness(status, shutdown.clone()));
    let fresh = || Instant::now().checked_add(Duration::from_secs(30));
    health(&router, false).await?;
    probe.send(fresh())?;
    health(&router, true).await?;
    probe.send(None)?;
    health(&router, false).await?;
    probe.send(Some(Instant::now()))?;
    health(&router, false).await?;
    probe.send(fresh())?;
    health(&router, true).await?;
    shutdown.cancel();
    health(&router, false).await?;
    Ok(())
}
