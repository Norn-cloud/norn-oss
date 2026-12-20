#![doc = module_path!()]

use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::Result;
use axum::body::Body;
use http::{Request, StatusCode};
use norn_api::route_table::ROUTE_TABLE;
use norn_cell_rivet::blob_store::{InMemoryBlobStore, blob_store, install_blob_store};
use norn_cell_rivet::router::Router;
use norn_cell_rivet::services::{ActorKind, StorageServices};
use rivetkit::client::{Client, ClientConfig};

const FLAGS: [(&str, ActorKind); 3] = [
    ("NORN_ANALYTICS_ENABLED", ActorKind::Analytics),
    ("NORN_SEARCH_ENABLED", ActorKind::Search),
    ("NORN_GIT_HOSTING_ENABLED", ActorKind::Git),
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
        assert!(
            active
                .directory(endpoint, Some(PathBuf::from(" ")))
                .is_err()
        );
        for invalid in ["http://engine.example", "https:", "/relative", ""] {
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
    for analytics in [false, true] {
        for search in [false, true] {
            for git in [false, true] {
                let services = StorageServices {
                    analytics,
                    search,
                    git,
                };
                let selected = services.actors().collect::<Vec<_>>();
                let router = Arc::new(Router::new_with_storage(
                    client.clone(),
                    Vec::new(),
                    services,
                ));
                assert!(selected.contains(&ActorKind::Cell));
                check_route(&router, "GET", "/healthz", StatusCode::OK).await?;
                for (kind, enabled, prefix) in [
                    (ActorKind::Analytics, analytics, "/v2/analytics/"),
                    (ActorKind::Search, search, "/v2/search/"),
                    (ActorKind::Git, git, "/git/"),
                ] {
                    assert_eq!(selected.contains(&kind), enabled);
                    let status = if enabled {
                        StatusCode::FORBIDDEN
                    } else {
                        StatusCode::NOT_FOUND
                    };
                    let routes = ROUTE_TABLE
                        .iter()
                        .filter(|r| r.template.starts_with(prefix));
                    assert_eq!(routes.clone().count(), 4);
                    for route in routes {
                        let path = route
                            .template
                            .replace("{org}/{env}/{repo}", "org_acme/prod/core-repo");
                        let scoped = format!("{path}?orgId=org_acme&environmentId=prod");
                        check_route(&router, route.method, &scoped, status).await?;
                        if !enabled {
                            check_route(&router, route.method, &path, StatusCode::NOT_FOUND)
                                .await?;
                            check_route(&router, "OPTIONS", &path, StatusCode::NOT_FOUND).await?;
                        }
                    }
                }
            }
        }
    }
    Ok(())
}
