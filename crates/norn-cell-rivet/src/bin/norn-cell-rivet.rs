#![doc = module_path!()]

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result};
use norn_api::http_server::install_post_quantum_tls_provider;
use norn_cell_rivet::actor::{install_checkpoint_key, install_resolver};
use norn_cell_rivet::blob_store::{LocalFsBlobStore, install_blob_store};
use norn_cell_rivet::config::RivetAuthConfig;
use norn_cell_rivet::git_actor::{RivetCellGovernanceBridge, install_governance_bridge};
use norn_cell_rivet::router::{Router, app};
use rivetkit::client::{Client, ClientConfig};
use tokio_util::sync::CancellationToken;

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
    let git_hosting = match std::env::var("NORN_GIT_HOSTING_ENABLED") {
        Ok(value) => value
            .parse::<bool>()
            .context("NORN_GIT_HOSTING_ENABLED must be true or false")?,
        Err(std::env::VarError::NotPresent) => false,
        Err(error) => return Err(error).context("NORN_GIT_HOSTING_ENABLED"),
    };
    let auth_config = RivetAuthConfig::from_lookup(|key| std::env::var(key).ok())
        .map_err(|err| anyhow::anyhow!("invalid auth configuration: {err}"))?;
    let principal_resolver = auth_config
        .build_resolver()
        .map_err(|err| anyhow::anyhow!("invalid auth configuration: {err}"))?;
    let resolver = Arc::new(principal_resolver);
    install_resolver(Arc::clone(&resolver));
    let checkpoint_key = std::env::var("NORN_CHECKPOINT_KEY")
        .ok()
        .as_deref()
        .map(norn_cell::CheckpointKey::from_hex)
        .transpose()
        .context("NORN_CHECKPOINT_KEY")?;
    install_checkpoint_key(checkpoint_key);
    let lake_dir = std::env::var("NORN_LAKE_DIR")
        .ok()
        .filter(|dir| !dir.trim().is_empty());
    if let Some(dir) = &lake_dir {
        let store = LocalFsBlobStore::open(PathBuf::from(dir))
            .with_context(|| format!("open NORN_LAKE_DIR `{dir}`"))?;
        install_blob_store(Arc::new(store))?;
    }
    let secure_transport = endpoint.parse::<http::Uri>().is_ok_and(|uri| {
        uri.scheme() == Some(&http::uri::Scheme::HTTPS) && uri.authority().is_some()
    });
    anyhow::ensure!(
        !git_hosting || (secure_transport && lake_dir.is_some()),
        "Git hosting requires an HTTPS engine endpoint and NORN_LAKE_DIR"
    );
    let client = Client::new(ClientConfig::new(endpoint));
    if secure_transport && lake_dir.is_some() {
        norn_cell_rivet::access::install_with_git_hosting(resolver, client.clone(), git_hosting)?;
        if git_hosting {
            install_governance_bridge(Arc::new(RivetCellGovernanceBridge::new(client.clone())));
        }
    }
    let router = Arc::new(configured_router(client, git_hosting)?);
    let mut runner_config = rivetkit::ServeConfig::from_env()?;
    runner_config.engine_spawn = rivetkit::EngineSpawnMode::Never;
    runner_config.engine_auto_download = false;
    let shutdown = CancellationToken::new();
    let mut runner = tokio::spawn(serve_actors(runner_config, shutdown.clone(), git_hosting));
    let listener = tokio::net::TcpListener::bind(&listen)
        .await
        .with_context(|| format!("listen on {listen}"))?;
    tracing::info!(listen = %listen, "norn-cell-rivet serving");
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

fn configured_router(client: Client, git_hosting: bool) -> Result<Router> {
    let allowed_origins = std::env::var("NORN_ALLOWED_ORIGINS")
        .ok()
        .map_or_default(|raw| {
            raw.split(',')
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
                .collect()
        });
    let mut router = Router::new_with_git_hosting(client, allowed_origins, git_hosting);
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
    git_hosting_enabled: bool,
) -> Result<()> {
    const FIRST: Duration = Duration::from_secs(1);
    const LONGEST: Duration = Duration::from_secs(30);
    let mut backoff = FIRST;
    loop {
        let started = Instant::now();
        let served = norn_cell_rivet::registry_with_git_hosting(git_hosting_enabled)
            .serve_with_config(config.clone(), shutdown.clone())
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
