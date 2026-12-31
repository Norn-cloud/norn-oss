use anyhow::Result;
use norn_cell_rivet::services::StorageServices;
use rivetkit::client::{Client, ClientConfig};
use std::sync::Arc;
use tokio::task::JoinHandle;

#[allow(
    clippy::disallowed_methods,
    reason = "integration test isolates process-global access configuration in a child test binary"
)]
pub(super) fn ran_in_child() -> Result<bool> {
    let thread = std::thread::current();
    let name = thread
        .name()
        .filter(|name| name.contains("::"))
        .ok_or_else(|| anyhow::anyhow!("missing suite test name"))?;
    let args = ["--exact", name];
    if std::env::args_os().skip(1).eq(args) {
        return Ok(false);
    }
    let output = std::process::Command::new(std::env::current_exe()?)
        .args(args)
        .output()?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    anyhow::ensure!(
        output.status.success() && stdout.contains("1 passed"),
        "isolated {name} did not run and pass ({}):\nstdout:\n{stdout}\nstderr:\n{stderr}",
        output.status
    );
    Ok(true)
}

pub(super) async fn install(
    app: axum::Router,
    services: StorageServices,
) -> Result<(Client, JoinHandle<()>, impl Fn(&str) -> String)> {
    use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD as B64};
    use ed25519_dalek::{Signer as _, SigningKey};
    use norn_api::http_server::{JwksVerifier, PrincipalResolver};
    use norn_cell_rivet::access;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let key = SigningKey::from_bytes(&[7; 32]);
    let jwks = serde_json::json!({"keys":[{"kty":"OKP","crv":"Ed25519","alg":"EdDSA","kid":"fixture","x":B64.encode(key.verifying_key().as_bytes())}]});
    let server = tokio::spawn(async move {
        let app = app.route(
            "/jwks",
            axum::routing::get(move || async move { axum::Json(jwks) }),
        );
        let _served = axum::serve(listener, app).await;
    });
    let client = Client::new(ClientConfig::new(format!("http://default:t@{addr}")));
    let verifier = JwksVerifier::new(
        format!("http://{addr}/jwks"),
        "test-issuer".into(),
        "test-cell".into(),
    )
    .map_err(anyhow::Error::msg)?
    .with_environment_scope();
    let resolver = PrincipalResolver::serve(None, Some(verifier)).map_err(anyhow::Error::msg)?;
    assert!(
        access::install(
            Arc::new(PrincipalResolver::dev("token".to_owned())),
            client.clone(),
            services,
        )
        .is_err()
    );
    access::install(Arc::new(resolver), client.clone(), services)?;
    let issue = move |role: &str| {
        let now = norn_cell_rivet::actor::now_ms() / 1000;
        let claims = serde_json::json!({"iat":now,"exp":now.saturating_add(120),"iss":"test-issuer","aud":"test-cell","sub":"alice","norn":{"kind":"user","org":"org_acme","env":"prod","role":role,"amr":"password"}});
        let msg = format!(
            "{}.{}",
            B64.encode(br#"{"alg":"EdDSA","kid":"fixture"}"#),
            B64.encode(claims.to_string())
        );
        format!(
            "Bearer {msg}.{}",
            B64.encode(key.sign(msg.as_bytes()).to_bytes())
        )
    };
    Ok((client, server, issue))
}
