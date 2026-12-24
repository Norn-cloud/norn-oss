use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Result, ensure};
use http::{HeaderMap, Method, StatusCode};
use rivetkit::action::Raw;
use rivetkit::client::{Client, GetOrCreateOptions};
use rivetkit::{Actor, ActorHttpResponse, ActorKeySegment, Ctx, Request, Response};
use tokio::sync::{Semaphore, watch};
use tokio_util::sync::CancellationToken;

use crate::services::StorageServices;

const NAME: &str = "nornReadiness";
const KEY: &str = "runner";
const INTERVAL: Duration = Duration::from_secs(2);
const TIMEOUT: Duration = Duration::from_secs(1);
const FRESH_FOR: Duration = Duration::from_secs(4);

struct Readiness;

#[async_trait::async_trait]
impl Actor for Readiness {
    type Input = ();
    type Actions = ();
    type Events = ();
    type ConnParams = ();
    type Action = Raw;

    async fn create(ctx: &Ctx<Self>) -> Result<Self> {
        ensure!(matches!(ctx.key().as_slice(), [ActorKeySegment::String(key)] if key == KEY));
        Ok(Self)
    }

    async fn on_fetch_response(
        self: Arc<Self>,
        ctx: Ctx<Self>,
        req: Request,
    ) -> Result<ActorHttpResponse> {
        ensure!(req.method() == Method::GET && req.uri().path() == "/check");
        let Some(ActorKeySegment::String(name)) = ctx.key().first() else {
            anyhow::bail!("missing probe key");
        };
        if !crate::live_delivery::names_one_cell(ctx.key().len(), name, KEY) {
            anyhow::bail!("invalid probe key");
        }
        let result = ctx
            .sql()
            .query("SELECT count(*) FROM sqlite_schema", None)
            .await?;
        ensure!(result.rows.len() == 1);
        Ok(Response::from_parts(204, std::collections::HashMap::new(), Vec::new())?.into())
    }
}

#[doc = "`pub struct Probe`"]
pub struct Probe {
    client: Client,
    directory: Option<PathBuf>,
    storage_slot: Arc<Semaphore>,
    failing: AtomicBool,
    status: watch::Sender<Option<Instant>>,
}

impl Probe {
    #[must_use]
    #[doc = "`pub fn new(client: Client, directory: Option<PathBuf>, status: watch::Sender<Option<Instant>>) -> Self`"]
    pub fn new(
        client: Client,
        directory: Option<PathBuf>,
        status: watch::Sender<Option<Instant>>,
    ) -> Self {
        Self {
            client,
            directory,
            storage_slot: Arc::new(Semaphore::new(1)),
            failing: AtomicBool::new(false),
            status,
        }
    }

    #[doc = "`pub async fn serve(&self, config: rivetkit::ServeConfig, shutdown: CancellationToken, services: StorageServices) -> Result<()>`\n\n# Errors\n\n`Result<()>`"]
    pub async fn serve(
        &self,
        config: rivetkit::ServeConfig,
        shutdown: CancellationToken,
        services: StorageServices,
    ) -> Result<()> {
        let mut registry = crate::registry_with_storage(services);
        registry.register_actor::<Readiness>(NAME);
        let served = tokio::select! {
            result = registry.serve_with_config(config, shutdown) => result,
            () = self.monitor() => anyhow::bail!("readiness monitor stopped"),
        };
        let _previous = self.status.send_replace(None);
        served
    }

    async fn check(&self) -> Result<()> {
        let handle =
            self.client
                .get_or_create(NAME, vec![KEY.to_owned()], GetOrCreateOptions::default())?;
        let response = handle
            .fetch("/check", Method::GET, HeaderMap::new(), None)
            .await?;
        ensure!(response.status() == StatusCode::NO_CONTENT);
        if let Some(dir) = &self.directory {
            let permit = Arc::clone(&self.storage_slot).try_acquire_owned()?;
            let path = dir.join(crate::blob_store::OWNER_FILE);
            tokio::task::spawn_blocking(move || {
                let _permit = permit;
                std::fs::File::options()
                    .read(true)
                    .write(true)
                    .open(path)
                    .map(drop)
            })
            .await??;
        }
        Ok(())
    }

    #[doc = "`pub async fn refresh(&self)`"]
    pub async fn refresh(&self) {
        let started = Instant::now();
        let failure = match tokio::time::timeout(TIMEOUT, self.check()).await {
            Ok(Ok(())) => None,
            Ok(Err(_)) => Some("runner or storage readiness check failed"),
            Err(_) => Some("runner or storage readiness check timed out"),
        };
        let was_failing = self.failing.swap(failure.is_some(), Ordering::Relaxed);
        let until = if let Some(reason) = failure {
            if let Some(line) = crate::ignored_rule::at_open(!was_failing, reason) {
                tracing::warn!("{line}");
            }
            None
        } else {
            started.checked_add(FRESH_FOR)
        };
        let _previous = self.status.send_replace(until);
    }

    async fn monitor(&self) {
        loop {
            self.refresh().await;
            tokio::time::sleep(INTERVAL).await;
        }
    }
}
