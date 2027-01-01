#![doc = module_path!()]

use std::collections::{BTreeMap, HashMap};
use std::io::{Read as _, Write as _};
use std::net::{SocketAddr, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use anyhow::{Context as _, Result, anyhow};
use axum::body::Body;
use axum::extract::Request;
use axum::response::{IntoResponse as _, Response};
use http::{HeaderMap, HeaderName, HeaderValue, StatusCode};
use norn_api::HttpRequest;
use norn_api::auth_lease::LeaseEnd;
use norn_api::http_server::PrincipalResolver;
use norn_api::label_routes::{
    LABELS_PATH, NornLabelReview, NornLabelsCatalog, NornResolvedLabel, labels_etag,
};
use norn_api::scope::CellScope;
use norn_cell_rivet::{labels, router, services::StorageServices};
use rivetkit::client::{Client, ClientConfig};
use rivetkit::{ActorHttpResponse, Response as RivetResponse};
use serde_json::{Value, json};

const ORIGIN: &str = "https://app.test";
const LABELS_AR_EG: &str = "/v1/labels?orgId=org_a&environmentId=dev&locale=ar-EG";
const DEV_SECRET: &str = "rivet-labels-qualification-secret-0123456789";

fn catalog_for(version: u64) -> NornLabelsCatalog {
    let arabic_label = if version == 1 {
        "فاتورة"
    } else {
        "فاتورة مبيعات"
    };
    let mut entries = BTreeMap::new();
    entries.insert(
        "objectType:sales.Invoice".to_owned(),
        NornResolvedLabel {
            label: arabic_label.to_owned(),
            description: Some("سجل الفواتير".to_owned()),
            review: NornLabelReview::Reviewed,
            aliases: vec!["إيصال".to_owned()],
            plural: BTreeMap::from([("one".to_owned(), "فاتورة واحدة".to_owned())]),
        },
    );
    NornLabelsCatalog {
        definitions_version: version,
        locale: "ar-EG".to_owned(),
        direction: "rtl".to_owned(),
        rtl: true,
        etag: labels_etag(version, "ar-EG"),
        entries,
        ui_strings: BTreeMap::new(),
        glossary: Vec::new(),
        required_locales: vec!["en".to_owned(), "ar-EG".to_owned()],
    }
}

fn json_actor_response(status: u16, body: String) -> ActorHttpResponse {
    let headers = HashMap::from([("content-type".to_owned(), "application/json".to_owned())]);
    RivetResponse::from_parts(status, headers, body.into_bytes())
        .unwrap_or_else(|_err| RivetResponse::new(Vec::new()))
        .into()
}

fn actor_response_to_axum(response: ActorHttpResponse) -> Response {
    match response {
        ActorHttpResponse::Buffered(buffered) => {
            let (status, headers, body) = buffered.to_parts();
            let mut out = Response::new(Body::from(body));
            *out.status_mut() =
                StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
            for (name, value) in headers {
                if let (Ok(name), Ok(value)) = (
                    HeaderName::from_bytes(name.as_bytes()),
                    HeaderValue::from_str(&value),
                ) {
                    out.headers_mut().insert(name, value);
                }
            }
            out
        }
        ActorHttpResponse::Stream(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

struct WireResponse {
    status: StatusCode,
    headers: BTreeMap<String, String>,
    body: Vec<u8>,
}

impl WireResponse {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .get(&name.to_ascii_lowercase())
            .map(String::as_str)
    }

    fn json(&self) -> Result<Value> {
        serde_json::from_slice(&self.body).context("parse JSON response body")
    }
}

fn send_request(
    addr: SocketAddr,
    method: &str,
    path: &str,
    auth: Option<&str>,
    validator_name: &str,
    validators: &[String],
) -> Result<WireResponse> {
    let mut stream = TcpStream::connect(addr).context("connect to rivet router")?;
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .context("set read timeout")?;
    stream
        .set_write_timeout(Some(Duration::from_secs(5)))
        .context("set write timeout")?;

    let mut request = format!(
        "{method} {path} HTTP/1.1\r\nhost: {addr}\r\norigin: {ORIGIN}\r\nconnection: close\r\n"
    );
    if let Some(auth) = auth {
        request.push_str("authorization: ");
        request.push_str(auth);
        request.push_str("\r\n");
    }
    for validator in validators {
        request.push_str(validator_name);
        request.push_str(": ");
        request.push_str(validator);
        request.push_str("\r\n");
    }
    request.push_str("\r\n");
    stream
        .write_all(request.as_bytes())
        .context("write HTTP request")?;
    stream.flush().context("flush HTTP request")?;

    let mut raw = Vec::new();
    stream
        .read_to_end(&mut raw)
        .context("read HTTP response bytes")?;
    let split = raw
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .ok_or_else(|| anyhow!("missing HTTP header terminator"))?;
    let head_bytes = raw
        .get(..split)
        .ok_or_else(|| anyhow!("invalid header slice"))?;
    let body = raw
        .get(split.saturating_add(4)..)
        .ok_or_else(|| anyhow!("invalid body slice"))?
        .to_vec();
    let head = std::str::from_utf8(head_bytes).context("HTTP head not UTF-8")?;
    let mut lines = head.split("\r\n");
    let status_line = lines
        .next()
        .ok_or_else(|| anyhow!("missing HTTP status line"))?;
    let status_code = status_line
        .split_whitespace()
        .nth(1)
        .ok_or_else(|| anyhow!("malformed HTTP status line: {status_line}"))?
        .parse::<u16>()
        .context("parse HTTP status code")?;
    let status = StatusCode::from_u16(status_code).context("invalid status code")?;
    let mut headers = BTreeMap::new();
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_owned());
        }
    }
    Ok(WireResponse {
        status,
        headers,
        body,
    })
}

fn check_actor_auth(
    headers: &HeaderMap,
    resolver: &PrincipalResolver,
) -> Option<ActorHttpResponse> {
    let mut map: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (name, value) in headers {
        if let Ok(text) = value.to_str() {
            map.entry(name.as_str().to_ascii_lowercase())
                .or_default()
                .push(text.to_owned());
        }
    }
    let http_req = HttpRequest {
        method: "GET".to_owned(),
        path: LABELS_PATH.to_owned(),
        query: String::new(),
        headers: map,
        body: String::new(),
    };
    let scope = CellScope {
        org_id: "org_a".to_owned(),
        environment_id: "dev".to_owned(),
    };
    match resolver.lease(&http_req, &scope, (0, LeaseEnd::WithLeeway)) {
        Ok(_) => None,
        Err(refusal) => {
            let resp = norn_api::HttpResponse::refusal(&refusal);
            Some(json_actor_response(resp.status, resp.body))
        }
    }
}

struct Harness {
    router_addr: SocketAddr,
    version: Arc<AtomicU64>,
    actor_deny: Arc<AtomicBool>,
}

impl Harness {
    async fn start(services: StorageServices) -> Result<Self> {
        let engine_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let router_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let engine_addr = engine_listener.local_addr()?;
        let router_addr = router_listener.local_addr()?;

        let version = Arc::new(AtomicU64::new(1));
        let actor_deny = Arc::new(AtomicBool::new(false));
        let resolver = Arc::new(PrincipalResolver::dev(DEV_SECRET.to_owned()));

        let gw_version = Arc::clone(&version);
        let gw_deny = Arc::clone(&actor_deny);
        let gw_resolver = Arc::clone(&resolver);

        let engine_app = axum::Router::new().fallback(move |request: Request| {
            let gw_version = Arc::clone(&gw_version);
            let gw_deny = Arc::clone(&gw_deny);
            let gw_resolver = Arc::clone(&gw_resolver);
            async move {
                let raw_path = request.uri().path();
                if raw_path == "/metadata" {
                    return actor_response_to_axum(json_actor_response(200, "{}".to_owned()));
                }
                let actor_path = raw_path
                    .split_once("/request")
                    .map_or(raw_path, |(_, tail)| tail);
                let if_none_match = labels::joined_if_none_match(request.headers());
                let inner: ActorHttpResponse =
                    if let Some(unauth) = check_actor_auth(request.headers(), &gw_resolver) {
                        unauth
                    } else if gw_deny.load(Ordering::SeqCst) {
                        json_actor_response(
                            403,
                            json!({
                                "format": "norn/refusal@2",
                                "code": norn_api::refusal::codes::AUTHZ_DENIED,
                                "message": "the request is not authorized",
                                "explanation": "denied by cell policy",
                                "retryable": false,
                            })
                            .to_string(),
                        )
                    } else if actor_path.ends_with("reveal") {
                        let pin = request
                            .headers()
                            .get(http::header::IF_MATCH)
                            .and_then(|v| v.to_str().ok());
                        json_actor_response(200, json!({"pin":pin}).to_string())
                    } else if actor_path == LABELS_PATH {
                        let catalog = catalog_for(gw_version.load(Ordering::SeqCst));
                        let encoded =
                            serde_json::to_string(&catalog).unwrap_or_else(|_err| "{}".to_owned());
                        json_actor_response(200, encoded)
                    } else {
                        json_actor_response(
                            200,
                            json!({ "etag": labels_etag(1, "ar-EG"), "other": true }).to_string(),
                        )
                    };
                let final_resp = labels::apply_etag(actor_path, if_none_match.as_deref(), inner);
                actor_response_to_axum(final_resp)
            }
        });

        tokio::spawn(async move {
            let _served = axum::serve(engine_listener, engine_app).await;
        });

        let client = Client::new(ClientConfig::new(format!("http://default:t@{engine_addr}")));
        let make_router =
            || router::Router::new_with_storage(client.clone(), vec![ORIGIN.to_owned()], services);
        for invalid in ["", "dev,", "dev, ,prod", "dev/*", "*"] {
            assert!(make_router().with_tenant_environments(invalid).is_err());
        }
        let r = Arc::new(
            make_router()
                .with_tenant_environments("qa, dev")
                .map_err(anyhow::Error::msg)?,
        );
        tokio::spawn(async move {
            let _served = axum::serve(router_listener, router::app(r)).await;
        });

        Ok(Self {
            router_addr,
            version,
            actor_deny,
        })
    }

    async fn get(
        &self,
        path: &str,
        auth: Option<&str>,
        if_none_match: &[&str],
    ) -> Result<WireResponse> {
        let addr = self.router_addr;
        let path = path.to_owned();
        let auth = auth.map(str::to_owned);
        let validators: Vec<String> = if_none_match.iter().map(|v| (*v).to_owned()).collect();
        tokio::task::spawn_blocking(move || {
            send_request(
                addr,
                "GET",
                &path,
                auth.as_deref(),
                "if-none-match",
                &validators,
            )
        })
        .await
        .context("join HTTP client task")?
    }
}

async fn assert_not_modified(
    harness: &Harness,
    auth: &str,
    validators: &[&str],
    expected_etag: &str,
) -> Result<()> {
    let cached = harness.get(LABELS_AR_EG, Some(auth), validators).await?;
    assert_eq!(cached.status, StatusCode::NOT_MODIFIED);
    assert_eq!(cached.header("etag"), Some(expected_etag));
    assert_eq!(cached.body, b"", "304 response body must be empty");
    Ok(())
}

async fn assert_denied_callers_refused_with_known_etag(
    harness: &Harness,
    valid_auth: &str,
    known_etag: &str,
) -> Result<()> {
    for (case, auth) in [
        ("missing token", None),
        ("forged token", Some("Bearer wrong-secret")),
    ] {
        for validator in [known_etag, "*"] {
            let denied = harness.get(LABELS_AR_EG, auth, &[validator]).await?;
            assert_eq!(
                denied.status,
                StatusCode::UNAUTHORIZED,
                "{case} ({validator})"
            );
            assert!(
                denied.header("etag").is_none(),
                "denied caller must not receive an ETag ({case})"
            );
        }
    }

    for path in [
        "/v1/labels?orgId=org_a&environmentId=prod",
        "/v1/definitions?orgId=org_a&environmentId=dev2",
        "/v2/analytics/range?orgId=org_a&environmentId=prod",
        "/v2/search/query?orgId=org_a&environmentId=prod",
    ] {
        let denied = harness.get(path, Some(valid_auth), &[known_etag]).await?;
        assert_eq!(denied.status, StatusCode::FORBIDDEN);
        assert!(denied.header("etag").is_none());
        assert_eq!(denied.json()?.get("code"), Some(&json!("scope.denied")));
    }
    harness.actor_deny.store(true, Ordering::SeqCst);
    for validator in [known_etag, "*"] {
        let cell_denied = harness
            .get(LABELS_AR_EG, Some(valid_auth), &[validator])
            .await?;
        assert_eq!(cell_denied.status, StatusCode::FORBIDDEN);
        assert!(cell_denied.header("etag").is_none());
        let refusal = cell_denied.json()?;
        assert_eq!(
            refusal.get("code"),
            Some(&json!(norn_api::refusal::codes::AUTHZ_DENIED))
        );
    }
    harness.actor_deny.store(false, Ordering::SeqCst);
    Ok(())
}

#[tokio::test]
async fn reveal_forwards_one_strong_version_and_refuses_duplicate_headers() -> Result<()> {
    let harness = Harness::start(StorageServices::default()).await?;
    let addr = harness.router_addr;
    tokio::task::spawn_blocking(move || -> Result<()> {
        let auth = format!("Bearer {DEV_SECRET}");
        let pin = "\"37\"".to_owned();
        for suffix in ["/reveal", ":reveal"] {
            let path = format!("/v1/objects/demo.Item/i{suffix}?orgId=org_a&environmentId=dev");
            let send =
                |pins: &[String]| send_request(addr, "POST", &path, Some(&auth), "if-match", pins);
            let fresh = send(std::slice::from_ref(&pin))?;
            assert_eq!(fresh.status, StatusCode::OK);
            assert_eq!(fresh.json()?.get("pin"), Some(&json!(pin)));
            let duplicate = send(&[pin.clone(), pin.clone()])?;
            assert_eq!(duplicate.status, StatusCode::BAD_REQUEST);
        }
        Ok(())
    })
    .await?
}

#[tokio::test]
async fn rivet_labels_etag_304_refresh_and_denied_caller_qualification() -> Result<()> {
    let harness = Harness::start(StorageServices {
        analytics: true,
        search: true,
        ..StorageServices::default()
    })
    .await?;
    let valid_auth = format!("Bearer {DEV_SECRET}");

    let first = harness.get(LABELS_AR_EG, Some(&valid_auth), &[]).await?;
    assert_eq!(first.status, StatusCode::OK);
    let etag_v1 = first
        .header("etag")
        .context("missing etag header on 200 /v1/labels")?
        .to_owned();
    assert_eq!(etag_v1, labels_etag(1, "ar-EG"));
    assert_eq!(first.header("access-control-expose-headers"), Some("etag"));
    let body_v1 = first.json()?;
    assert_eq!(body_v1.get("definitionsVersion"), Some(&json!(1)));
    assert_eq!(body_v1.get("locale"), Some(&json!("ar-EG")));
    assert_eq!(body_v1.get("direction"), Some(&json!("rtl")));
    assert_eq!(body_v1.get("rtl"), Some(&json!(true)));
    assert_eq!(body_v1.get("etag"), Some(&json!(etag_v1)));
    assert_eq!(
        body_v1.pointer("/entries/objectType:sales.Invoice/label"),
        Some(&json!("فاتورة"))
    );

    let weak_v1 = format!("W/{etag_v1}");
    for validators in [
        vec![etag_v1.as_str()],
        vec![weak_v1.as_str()],
        vec!["\"stale-tag\"", etag_v1.as_str()],
    ] {
        assert_not_modified(&harness, &valid_auth, &validators, &etag_v1).await?;
    }

    harness.version.store(2, Ordering::SeqCst);
    let refreshed = harness
        .get(LABELS_AR_EG, Some(&valid_auth), &[etag_v1.as_str()])
        .await?;
    assert_eq!(refreshed.status, StatusCode::OK);
    let etag_v2 = refreshed
        .header("etag")
        .context("missing etag header on refreshed /v1/labels")?
        .to_owned();
    assert_ne!(etag_v2, etag_v1);
    assert_eq!(etag_v2, labels_etag(2, "ar-EG"));
    let body_v2 = refreshed.json()?;
    assert_eq!(body_v2.get("definitionsVersion"), Some(&json!(2)));
    assert_eq!(
        body_v2.pointer("/entries/objectType:sales.Invoice/label"),
        Some(&json!("فاتورة مبيعات"))
    );
    assert_not_modified(&harness, &valid_auth, &[etag_v2.as_str()], &etag_v2).await?;

    assert_denied_callers_refused_with_known_etag(&harness, &valid_auth, &etag_v2).await?;

    let other = harness
        .get(
            "/v1/definitions?orgId=org_a&environmentId=dev",
            Some(&valid_auth),
            &[etag_v1.as_str()],
        )
        .await?;
    assert_eq!(other.status, StatusCode::OK);
    assert!(other.header("etag").is_none());

    let mut headers = HeaderMap::new();
    headers.append("if-none-match", HeaderValue::from_static("\"a\""));
    headers.append("if-none-match", HeaderValue::from_static("\"b\""));
    assert_eq!(
        labels::joined_if_none_match(&headers).as_deref(),
        Some("\"a\", \"b\"")
    );
    Ok(())
}
