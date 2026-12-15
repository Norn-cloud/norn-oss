//! Thin Rivet router adapter over [`norn_host::router::HostRouter`].

use std::sync::Arc;

use axum::extract::Request;
use axum::response::Response;
pub use norn_host::http::{HEALTH_PATH, environment_part};
pub use norn_host::router::listener;
use norn_host::router::{ConformanceRouting, HostRouter, RouterConfig};
use rivetkit::client::Client;

use crate::config::{HostConfig, HostProfile};
use crate::gate::Gate;
use crate::runtime_adapter::{RivetDispatcher, host_clock};
use crate::session::capability::signer_from_config;

/// The Rivet public router, backed by [`HostRouter<RivetDispatcher>`].
#[derive(Debug)]
pub struct Router {
    inner: Arc<HostRouter<RivetDispatcher>>,
}

impl Router {
    /// A router over the Rivet engine at `client`, gated by `config`'s issuer.
    ///
    /// # Errors
    /// The gate's outbound HTTP client cannot be built.
    pub fn new(client: Client, config: Arc<HostConfig>) -> anyhow::Result<Self> {
        let gate = Gate::build_token_gate(&config)?;
        let allowed_origins = config.allowed_origins.clone();
        let environments = config.environments.clone();
        let allow_demo = config.profile == HostProfile::Standard;
        let conformance = config.conformance.then(|| ConformanceRouting {
            synthetic_scope: crate::synthetic_scope(),
            probe_actor: crate::conformance_probe_actor(),
        });
        let router_config = RouterConfig {
            allowed_origins,
            environments,
            allow_demo,
            conformance,
            session_signer: Arc::new(move || signer_from_config(&config)),
            clock: host_clock(),
        };
        Ok(Self {
            inner: Arc::new(HostRouter::new(
                RivetDispatcher::new(client),
                router_config,
                gate,
            )),
        })
    }

    /// Serve one request.
    pub async fn serve(self: Arc<Self>, request: Request) -> Response {
        Arc::clone(&self.inner).serve(request).await
    }
}

/// The router as an `axum` service on every path.
pub fn app(router: Arc<Router>) -> axum::Router {
    axum::Router::new()
        .fallback(
            move |axum::extract::State(router): axum::extract::State<Arc<Router>>,
                  request: Request| async move { router.serve(request).await },
        )
        .with_state(router)
}
