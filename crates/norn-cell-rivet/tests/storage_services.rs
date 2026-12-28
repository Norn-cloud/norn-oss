#![doc = module_path!()]

use crate::signed;
use std::collections::{BTreeSet, HashMap};
use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{Context as _, Result, anyhow};
use axum::body::Body;
use http::{HeaderMap, Method, Request, StatusCode, Uri};
use norn_api::route_table::ROUTE_TABLE;
use norn_cell_rivet::blob_store::{InMemoryBlobStore, blob_store, install_blob_store};
use norn_cell_rivet::router::{Router, parse_route_target};
use norn_cell_rivet::services::{ActorKind, StorageServices};
use rivetkit::client::{Client, ClientConfig};
use rivetkit::{EngineSpawnMode, ServeConfig, ServerlessRequest};
use tokio_util::sync::CancellationToken;

const FLAGS: [(&str, ActorKind); 4] = [
    ("NORN_ANALYTICS_ENABLED", ActorKind::Analytics),
    ("NORN_SEARCH_ENABLED", ActorKind::Search),
    ("NORN_GIT_HOSTING_ENABLED", ActorKind::Git),
    ("NORN_AGENTS_ENABLED", ActorKind::Agent),
];

#[test]
fn storage_configuration_is_explicit_and_never_uses_an_implicit_memory_store() -> Result<()> {
    let dir = || Some(PathBuf::from("storage"));
    let endpoint = "https://default:t@engine.example";
    let unset = StorageServices::from_lookup(|_| None).map_err(anyhow::Error::msg)?;
    assert_eq!(unset, StorageServices::default());
    assert_eq!(unset.directory(endpoint, dir()), Ok(None));
    assert_eq!(unset.directory("http://engine.example", None), Ok(None));
    for (key, actor) in FLAGS {
        let mixed = StorageServices::from_lookup(|name| {
            Some(OsString::from(if name == key { "invalid" } else { "true" }))
        });
        assert!(mixed.is_err_and(|error| error.contains(key)));
        let parse = |value: &str| {
            StorageServices::from_lookup(|name| (name == key).then(|| OsString::from(value)))
        };
        for value in ["", "false ", "on", "1", "TRUE"] {
            assert!(parse(value).is_err_and(|e| e.contains(key)));
        }
        assert_eq!(parse("false"), Ok(unset));
        let active = parse("true").map_err(anyhow::Error::msg)?;
        assert_eq!(
            active.actors().collect::<Vec<_>>(),
            [ActorKind::Cell, actor]
        );
        assert_eq!(active.directory(endpoint, dir()), Ok(dir()));
        assert!(active.directory(endpoint, None).is_err());
        assert!(active.directory(endpoint, Some(PathBuf::new())).is_err());
        assert!(
            active
                .directory(endpoint, Some(PathBuf::from(" ")))
                .is_err()
        );
        for invalid in [
            "http://engine.example",
            "https:",
            "https://:443",
            "https://default:t@",
            "/relative",
            "",
        ] {
            assert!(active.directory(invalid, dir()).is_err());
        }
    }
    assert!(blob_store().is_err());
    install_blob_store(Arc::new(InMemoryBlobStore::new()))?;
    assert!(blob_store().is_ok());
    Ok(())
}

#[cfg(unix)]
#[test]
fn invalid_flag_encoding_is_an_error() {
    use std::os::unix::ffi::OsStringExt as _;
    assert!(StorageServices::from_lookup(|_| Some(OsString::from_vec(vec![0xff]))).is_err());
}

async fn check_route(
    router: &Arc<Router>,
    method: &str,
    path: &str,
    status: StatusCode,
) -> Result<()> {
    let request = Request::builder()
        .method(method)
        .uri(path)
        .body(Body::empty())?;
    let response = Arc::clone(router).serve(request).await;
    assert_eq!(response.status(), status, "{method} {path}");
    if !status.is_success() {
        let bytes = axum::body::to_bytes(response.into_body(), 1024).await?;
        let body: serde_json::Value = serde_json::from_slice(&bytes)?;
        let code = if status == StatusCode::NOT_FOUND {
            "route.not_found"
        } else {
            "authz.denied"
        };
        assert_eq!(
            body.get("code").and_then(serde_json::Value::as_str),
            Some(code)
        );
    }
    Ok(())
}

#[tokio::test]
async fn registry_and_routes_select_the_same_independent_services() -> Result<()> {
    let client = Client::new(ClientConfig::new("http://default:t@127.0.0.1:1".to_owned()));
    assert_eq!(
        registered(norn_cell_rivet::registry()).await?,
        BTreeSet::from(["cell".to_owned()])
    );
    for analytics in [false, true] {
        for search in [false, true] {
            for (git, agents) in [(false, false), (false, true), (true, false), (true, true)] {
                let services = StorageServices::from_lookup(|name| match name {
                    "NORN_ANALYTICS_ENABLED" => Some(analytics.to_string().into()),
                    "NORN_SEARCH_ENABLED" => Some(search.to_string().into()),
                    "NORN_AGENTS_ENABLED" => Some(agents.to_string().into()),
                    "NORN_GIT_HOSTING_ENABLED" => Some(git.to_string().into()),
                    _ => None,
                })
                .map_err(anyhow::Error::msg)?;
                let selected = registered(norn_cell_rivet::registry_with_storage(services)).await?;
                let mut expected = BTreeSet::from(["cell".to_owned()]);
                let router = Arc::new(Router::new_with_storage(
                    client.clone(),
                    Vec::new(),
                    services,
                ));
                check_route(&router, "GET", "/healthz", StatusCode::OK).await?;
                for (kind, enabled, prefix) in [
                    ("analytics", analytics, "/v2/analytics/"),
                    ("search", search, "/v2/search/"),
                    ("git_repo", git, "/git/"),
                    ("agent", agents, "/v2/agents/"),
                ] {
                    let status = if enabled {
                        expected.insert(kind.to_owned());
                        StatusCode::FORBIDDEN
                    } else {
                        check_route(
                            &router,
                            "GET",
                            prefix.trim_end_matches('/'),
                            StatusCode::NOT_FOUND,
                        )
                        .await?;
                        StatusCode::NOT_FOUND
                    };
                    let endpoints = ROUTE_TABLE
                        .iter()
                        .filter(|r| r.template.starts_with(prefix));
                    assert_eq!(
                        endpoints.clone().count(),
                        if kind == "agent" { 10 } else { 4 },
                        "{prefix}"
                    );
                    for spec in endpoints {
                        let path = spec
                            .template
                            .replace("{org}/{env}/{repo}", "org_acme/prod/core-repo");
                        let scoped = format!("{path}?orgId=org_acme&environmentId=prod");
                        check_route(&router, spec.method, &scoped, status).await?;
                        if !enabled {
                            check_route(&router, spec.method, &path, StatusCode::NOT_FOUND).await?;
                            check_route(&router, "OPTIONS", &path, StatusCode::NOT_FOUND).await?;
                        }
                    }
                }
                assert_eq!(selected, expected);
            }
        }
    }
    Ok(())
}

async fn registered(registry: rivetkit::Registry) -> Result<BTreeSet<String>> {
    let runtime = registry
        .into_serverless_runtime(ServeConfig {
            engine_spawn: EngineSpawnMode::Never,
            serverless_base_path: Some("/test".to_owned()),
            ..ServeConfig::default()
        })
        .await?;
    let mut response = runtime
        .handle_request(ServerlessRequest {
            method: "GET".to_owned(),
            url: "http://localhost/test/metadata".to_owned(),
            headers: HashMap::new(),
            body: Vec::new(),
            cancel_token: CancellationToken::new(),
        })
        .await;
    assert_eq!(response.status, 200);
    let mut body = Vec::new();
    while let Some(chunk) = response.body.recv().await {
        body.extend(chunk.map_err(|err| anyhow!("registry response: {err:?}"))?);
    }
    let metadata: serde_json::Value = serde_json::from_slice(&body)?;
    let names = metadata
        .get("actorNames")
        .and_then(serde_json::Value::as_object)
        .context("registry actor names")?;
    Ok(names.keys().cloned().collect())
}

#[tokio::test]
async fn analytics_only_authorizes_administrators_and_leaves_other_services_unavailable()
-> Result<()> {
    if signed::ran_in_child()? {
        return Ok(());
    }
    let services = StorageServices {
        analytics: true,
        ..StorageServices::default()
    };
    let (client, server, issue) = signed::install(axum::Router::new(), services).await?;
    let router = Arc::new(Router::new_with_storage(client, Vec::new(), services));
    let mut headers = HeaderMap::new();
    for (role, allowed) in [("admin", true), ("member", false), ("viewer", false)] {
        headers.insert("authorization", issue(role).parse()?);
        for (method, path) in [
            (Method::GET, "/v2/analytics/manifest"),
            (Method::POST, "/v2/analytics/range"),
            (Method::POST, "/v2/search/query"),
            (Method::GET, "/v2/agents/status"),
            (Method::GET, "/git/org_acme/prod/core-repo/info/refs"),
        ] {
            let query = "orgId=org_acme&environmentId=prod";
            let uri: Uri = format!("{path}?{query}").parse()?;
            let target = parse_route_target(path, query)?;
            let authorized =
                norn_cell_rivet::access::authorize(&target, &method, &uri, &headers).await;
            let manifest = path == "/v2/analytics/manifest";
            assert_eq!(authorized.is_some(), allowed && manifest, "{role} {path}");
            if !manifest {
                let mut request = Request::builder()
                    .method(method)
                    .uri(uri)
                    .body(Body::empty())?;
                request.headers_mut().clone_from(&headers);
                let response = Arc::clone(&router).serve(request).await;
                let refused = if path == "/v2/analytics/range" {
                    StatusCode::FORBIDDEN
                } else {
                    StatusCode::NOT_FOUND
                };
                assert_eq!(response.status(), refused);
            }
        }
    }
    server.abort();
    Ok(())
}
