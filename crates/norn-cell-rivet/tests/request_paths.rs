#![doc = module_path!()]

use std::io::{Read as _, Write as _};
use std::net::{SocketAddr, TcpStream};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context as _, Result};
use axum::extract::Request;
use norn_api::route_table::ROUTE_TABLE;
use norn_cell_rivet::router::{Router, app};
use norn_cell_rivet::services::StorageServices;
use rivetkit::client::{Client, ClientConfig};
use serde_json::{Value, json};

const ADMISSION: &str = "/v2/cell/admission";
const PROJECTIONS: &str = "/v2/search/projections";
const RETIRED: [&str; 4] = [
    "/git/o/e/r/info/refs",
    "/git/o/e/r/git-upload-pack",
    "/git/o/e/r/git-receive-pack",
    "/git/o/e/r/compact",
];
const SCOPE: &str = "orgId=o&environmentId=e";
const NOT_PLAIN: &str = "the path is not in its plain form";
const RESERVED: &str = "are reserved";

async fn start(services: StorageServices) -> Result<SocketAddr> {
    let cells = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let endpoint = format!("http://{}", cells.local_addr()?);
    let echo = axum::Router::new().fallback(|request: Request| async move {
        let path = request.uri().path();
        path.split_once("/request")
            .map_or(path, |(_, asked)| asked)
            .to_owned()
    });
    tokio::spawn(async move {
        let _served = axum::serve(cells, echo).await;
    });
    let client = Client::new(ClientConfig::new(endpoint).disable_metadata_lookup(true));
    let router = Arc::new(Router::new_with_storage(client, vec![], services));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    tokio::spawn(async move {
        let _served = axum::serve(listener, app(router)).await;
    });
    Ok(address)
}

fn ask(address: SocketAddr, method: &str, target: &str) -> Result<(u16, String)> {
    let mut stream = TcpStream::connect(address)?;
    stream.set_read_timeout(Some(Duration::from_secs(10)))?;
    stream.write_all(
        format!("{method} {target} HTTP/1.1\r\nhost: {address}\r\nconnection: close\r\n\r\n")
            .as_bytes(),
    )?;
    let mut answer = String::new();
    stream.read_to_string(&mut answer)?;
    let (head, body) = answer.split_once("\r\n\r\n").context("answer head")?;
    let status = head.split(' ').nth(1).context("answer status")?.parse()?;
    Ok((status, body.to_owned()))
}

fn assert_refused(address: SocketAddr, method: &str, target: &str, reason: &str) -> Result<()> {
    let (status, body) = ask(address, method, target)?;
    assert_eq!(status, 400, "{method} {target}: {body}");
    assert!(body.contains(reason), "{method} {target}: {body}");
    let told: Value = serde_json::from_str(&body)?;
    let kind = (told.get("category"), told.get("reason"));
    assert_eq!(kind, (Some(&json!("invalid")), Some(&Value::Null)));
    Ok(())
}

const fn every_service() -> StorageServices {
    StorageServices {
        analytics: true,
        search: true,
        agents: true,
    }
}

#[tokio::test]
async fn a_route_is_known_by_its_plain_path_only() -> Result<()> {
    let address = start(every_service()).await?;
    tokio::task::spawn_blocking(move || -> Result<()> {
        let templates = ROUTE_TABLE.iter().map(|route| route.template);
        for template in templates.chain([ADMISSION, PROJECTIONS]).chain(RETIRED) {
            let path = template.replace(['{', '}'], "");
            let (status, body) = ask(address, "GET", &format!("{path}?{SCOPE}"))?;
            if ["/healthz", "/readyz"].contains(&path.as_str()) {
                assert_eq!(status, if path == "/healthz" { 200 } else { 503 });
            } else if ["/v2/analytics/", "/v2/search/", "/v2/agents/"]
                .iter()
                .any(|service| path.starts_with(service))
            {
                assert_eq!(status, 403, "{path}: {body}");
                assert!(body.contains("authz.denied"), "{path}: {body}");
            } else if path == ADMISSION {
                assert_eq!(status, 404, "{path}: {body}");
                assert!(body.contains("route.not_found"), "{path}: {body}");
            } else {
                assert_eq!((status, &body), (200, &path));
            }
            let bare = path.trim_start_matches('/');
            for before in [
                "//", "///", "/./", "/../", "/x/../", "/%2e/", "/%2E%2e/", "/x/.%2E/", "/\\",
                "/x/..%2F", "/%2F", "/%2f", "/%zz/", "/x%/",
            ] {
                let target = format!("{before}{bare}?{SCOPE}");
                assert_refused(address, "GET", &target, NOT_PLAIN)?;
            }
        }
        for path in [ADMISSION, PROJECTIONS] {
            for (at, letter) in path.char_indices().skip(1) {
                let (before, after) = path.split_at(at);
                let rest = after.strip_prefix(letter).unwrap_or_default();
                let target = format!("{before}%{:02X}{rest}?{SCOPE}", u32::from(letter));
                assert_refused(address, "POST", &target, NOT_PLAIN)?;
            }
        }
        Ok(())
    })
    .await?
}

#[tokio::test]
async fn encoded_ids_arrive_as_sent() -> Result<()> {
    let address = start(every_service()).await?;
    tokio::task::spawn_blocking(move || -> Result<()> {
        for id in [
            "a%2Fb",
            "%61b",
            "a%5Cb",
            "50%25",
            "%E2%82%AC",
            "a..b",
            "...",
        ] {
            let path = format!("/v1/objects/desk.Card/{id}");
            let answer = ask(address, "GET", &format!("{path}?{SCOPE}"))?;
            assert_eq!(answer, (200, path));
        }
        Ok(())
    })
    .await?
}

#[tokio::test]
async fn reserved_query_names_are_refused() -> Result<()> {
    let address = start(every_service()).await?;
    tokio::task::spawn_blocking(move || -> Result<()> {
        for name in [
            "rvt-key",
            "rvt-namespace",
            "RVT-token",
            "%72vt-key",
            "r%76t%2Dinput",
            "%zz",
            "rvt%2",
        ] {
            for query in [format!("{name}&{SCOPE}"), format!("{SCOPE}&{name}=x")] {
                let target = format!("/v1/definitions?{query}");
                assert_refused(address, "GET", &target, RESERVED)?;
            }
        }
        for query in [
            SCOPE.to_owned(),
            format!("{SCOPE}&x-rvt-key=1"),
            format!("{SCOPE}&name=rvt-key"),
        ] {
            let answer = ask(address, "GET", &format!("/v1/definitions?{query}"))?;
            assert_eq!(answer, (200, "/v1/definitions".to_owned()), "{query}");
        }
        Ok(())
    })
    .await?
}

#[tokio::test]
async fn path_and_query_are_checked_before_anything_is_answered() -> Result<()> {
    let address = start(StorageServices::default()).await?;
    tokio::task::spawn_blocking(move || -> Result<()> {
        for (method, path, plain) in [
            ("GET", "/healthz", 200),
            ("GET", "/readyz", 503),
            ("OPTIONS", "/v1/definitions", 204),
            ("POST", "/v2/search/query", 404),
            ("GET", ADMISSION, 404),
        ] {
            assert_eq!(ask(address, method, path)?.0, plain, "{method} {path}");
            assert_refused(address, method, &format!("/{path}"), NOT_PLAIN)?;
            assert_refused(address, method, &format!("{path}?rvt-key=x"), RESERVED)?;
        }
        Ok(())
    })
    .await?
}
