#![doc = module_path!()]

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result};
use norn_api::http_server::install_post_quantum_tls_provider;
use norn_cell_rivet::actor::{install_live_updates, install_resolver};
use norn_cell_rivet::blob_store::{LocalFsBlobStore, install_blob_store};
use norn_cell_rivet::config::RivetAuthConfig;
use norn_cell_rivet::git_actor::{RivetCellGovernanceBridge, install_governance_bridge};
use norn_cell_rivet::readiness::Probe;
use norn_cell_rivet::router::{Router, app};
use norn_cell_rivet::services::{
    GitHosting, StorageServices, reaches_loopback_directly, switch,
};
use rivetkit::client::{Client, ClientConfig};
use tokio_util::sync::CancellationToken;

#[cfg(target_os = "linux")]
#[global_allocator]
static ALLOCATOR: tikv_jemallocator::Jemalloc = tikv_jemallocator::Jemalloc;

#[cfg(target_os = "linux")]
const _: &str = env!(
    "JEMALLOC_SYS_WITH_MALLOC_CONF",
    "build with the repository's .cargo/config.toml, which sets how freed memory is returned"
);

const DRAIN_TIMEOUT: Duration = Duration::from_secs(10);
const DEFAULT_LOG: &str =
    "info,rivetkit_core=warn,rivetkit_sqlite_profile=warn,rivet_envoy_client=warn,rivetkit=warn";

async fn shutdown_signal() {
    #[cfg(unix)]
    {
        let mut terminate =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).ok();
        tokio::select! {
            _ctrl_c = tokio::signal::ctrl_c() => {}
            () = async {
                if let Some(signal) = terminate.as_mut() {
                    signal.recv().await;
                } else {
                    std::future::pending::<()>().await;
                }
            } => {}
        }
    }
    #[cfg(not(unix))]
    {
        let _ctrl_c = tokio::signal::ctrl_c().await;
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_unset| DEFAULT_LOG.into()),
        )
        .with_writer(std::io::stderr)
        .init();
    install_post_quantum_tls_provider();
    let endpoint = std::env::var("RIVET_ENDPOINT").context("RIVET_ENDPOINT names the engine")?;
    let listen = std::env::var("NORN_LISTEN").unwrap_or_else(|_unset| {
        std::env::var("PORT").map_or_else(
            |_unset| "127.0.0.1:8787".to_owned(),
            |port| format!("0.0.0.0:{port}"),
        )
    });
    let services =
        StorageServices::from_lookup(|key| std::env::var_os(key)).map_err(anyhow::Error::msg)?;
    let lake = std::env::var_os("NORN_LAKE_DIR").map(PathBuf::from);
    let warning = (services == StorageServices::default()
        && lake.as_ref().is_some_and(|dir| !dir.as_os_str().is_empty()))
    .then_some("NORN_LAKE_DIR is unused because all storage services are disabled");
    let directory = services
        .directory(&endpoint, lake)
        .map_err(anyhow::Error::msg)?;
    if directory.is_some() {
        reaches_loopback_directly(&endpoint, |key| std::env::var_os(key))
            .map_err(anyhow::Error::msg)?;
    }
    let auth_config = RivetAuthConfig::from_lookup(|key| std::env::var(key).ok())
        .map_err(|err| anyhow::anyhow!("invalid auth configuration: {err}"))?;
    let principal_resolver = auth_config
        .build_resolver()
        .map_err(|err| anyhow::anyhow!("invalid auth configuration: {err}"))?;
    let resolver = Arc::new(principal_resolver);
    install_resolver(Arc::clone(&resolver));
    let unused_key = std::env::var_os("NORN_CHECKPOINT_KEY").map(
        |_set| "NORN_CHECKPOINT_KEY has no effect; every cell is checked in full when it opens",
    );
    let client = Client::new(ClientConfig::new(endpoint));
    if let Some(dir) = directory.as_ref() {
        norn_cell_rivet::access::install(resolver, client.clone(), services)?;
        let store = LocalFsBlobStore::open(dir.clone()).context("open NORN_LAKE_DIR")?;
        install_blob_store(Arc::new(store))?;
        if services.git == GitHosting::Governed {
            install_governance_bridge(Arc::new(RivetCellGovernanceBridge::new(client.clone())));
        }
    }
    let live_updates = switch(
        "NORN_LIVE_UPDATES_ENABLED",
        std::env::var_os("NORN_LIVE_UPDATES_ENABLED"),
    )
    .map_err(anyhow::Error::msg)?;
    install_live_updates(live_updates);
    let shutdown = CancellationToken::new();
    let (probe, status) = tokio::sync::watch::channel(None);
    let router = Arc::new(
        configured_router(client.clone(), services)?.with_readiness(status, shutdown.clone()),
    );
    let mut runner_config = rivetkit::ServeConfig::from_env()?;
    runner_config.engine_spawn = rivetkit::EngineSpawnMode::Never;
    runner_config.engine_auto_download = false;
    let mut runner = tokio::spawn(serve_actors(
        runner_config,
        shutdown.clone(),
        services,
        Probe::new(client, directory, probe),
    ));
    let listener = tokio::net::TcpListener::bind(&listen)
        .await
        .with_context(|| format!("listen on {listen}"))?;
    tracing::info!(listen = %listen, ?services, live_updates, warning, unused_key, "norn-cell-rivet serving");
    let routing = axum::serve(listener, app(router)).with_graceful_shutdown({
        let shutdown = shutdown.clone();
        async move { shutdown.cancelled().await }
    });
    let mut runner_done = false;
    tokio::select! {
        served = routing => served.context("the router stopped")?,
        ran = &mut runner => {
            runner_done = true;
            ran.context("the runner panicked")?.context("the runner stopped")?;
        }
        () = shutdown_signal() => {}
    }
    shutdown.cancel();
    if !runner_done {
        match tokio::time::timeout(DRAIN_TIMEOUT, runner).await {
            Ok(Ok(Ok(()))) => {}
            Ok(Ok(Err(error))) => {
                tracing::warn!(error = %format!("{error:#}"), "runner exited with error during drain");
            }
            Ok(Err(error)) => {
                tracing::warn!(error = %error, "runner panicked during drain");
            }
            Err(_elapsed) => {
                tracing::warn!(timeout = ?DRAIN_TIMEOUT, "runner drain timed out");
            }
        }
    }
    Ok(())
}

fn configured_router(client: Client, services: StorageServices) -> Result<Router> {
    let allowed_origins = std::env::var("NORN_ALLOWED_ORIGINS")
        .ok()
        .map_or_default(|raw| {
            raw.split(',')
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
                .collect()
        });
    let mut router = Router::new_with_storage(client, allowed_origins, services);
    if let Some(raw) = std::env::var_os("NORN_TENANT_ENVIRONMENTS") {
        router = router
            .with_tenant_environments(raw.to_str().context("invalid NORN_TENANT_ENVIRONMENTS")?)
            .map_err(anyhow::Error::msg)?;
    }
    Ok(router)
}

async fn serve_actors(
    config: rivetkit::ServeConfig,
    shutdown: CancellationToken,
    services: StorageServices,
    probe: Probe,
) -> Result<()> {
    const FIRST: Duration = Duration::from_secs(1);
    const LONGEST: Duration = Duration::from_secs(30);
    let mut backoff = FIRST;
    loop {
        let started = Instant::now();
        let served = probe
            .serve(config.clone(), shutdown.clone(), services)
            .await;
        if shutdown.is_cancelled() {
            return served;
        }
        if let Err(error) = served {
            tracing::warn!(error = %format!("{error:#}"), retry_in = ?backoff, "joining engine failed; retrying");
        }
        if started.elapsed() > LONGEST.saturating_mul(2) {
            backoff = FIRST;
        }
        tokio::select! {
            () = tokio::time::sleep(backoff) => {}
            () = shutdown.cancelled() => return Ok(()),
        }
        backoff = backoff.saturating_mul(2).min(LONGEST);
    }
}
