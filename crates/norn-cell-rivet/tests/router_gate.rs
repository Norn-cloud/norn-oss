//! Router host-token gate tests against a counting TCP listener engine.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use axum::response::IntoResponse as _;
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use ed25519_dalek::{Signer as _, SigningKey};
use http::StatusCode;
use norn_cell_rivet::actor::{MAX_PROVISION_BODY, now_ms};
use norn_cell_rivet::config::{CELL_ZERO_ORG, HostConfig, HostProfile};
use norn_cell_rivet::gate::COLD_BACKOFF;
use norn_cell_rivet::router::{Router, app};
use rivetkit::client::{Client, ClientConfig};
use serde_json::Value;
use tokio::sync::Notify;

const ISSUER: &str = "https://studio.test";
const SCOPED: &str = "/v1/cell:provision?orgId=org_a&environmentId=dev";
const ME_DEV: &str = "/v1/me?orgId=org_a&environmentId=dev";
const WS_HDRS: [(&str, &str); 4] = [
    ("connection", "upgrade"),
    ("upgrade", "websocket"),
    ("sec-websocket-version", "13"),
    ("sec-websocket-protocol", "norn.live.v1"),
];

fn key() -> SigningKey {
    SigningKey::from_bytes(&[3; 32])
}
fn jwt(s: &SigningKey, org: &str, kind: &str, role: &str, amr: &str, age: u64) -> String {
    let iat = (now_ms() / 1000).saturating_sub(age);
    let exp = iat.saturating_add(290);
    let claims = format!(
        r#"{{"iss":"{ISSUER}","aud":"norn-host","sub":"u1","iat":{iat},"exp":{exp},"norn":{{"kind":"{kind}","org":"{org}","role":"{role}","amr":"{amr}"}}}}"#
    );
    let head = URL_SAFE_NO_PAD.encode(r#"{"alg":"EdDSA","kid":"k1"}"#);
    let body = URL_SAFE_NO_PAD.encode(claims);
    let sig = URL_SAFE_NO_PAD.encode(s.sign(format!("{head}.{body}").as_bytes()).to_bytes());
    format!("Bearer {head}.{body}.{sig}")
}
fn tok(s: &SigningKey, org: &str, age: u64) -> String {
    jwt(s, org, "user", "owner", "password", age)
}
fn token(org: &str) -> String {
    tok(&key(), org, 10)
}

struct Host {
    url: String,
    engine: Arc<(AtomicUsize, Notify)>,
    http: reqwest::Client,
    issuer: Arc<(AtomicUsize, AtomicBool)>,
}
type Resp = reqwest::Response;
impl Host {
    fn hits(&self) -> usize {
        self.engine.0.load(Ordering::SeqCst)
    }
    fn fetches(&self) -> usize {
        self.issuer.0.load(Ordering::SeqCst)
    }
    async fn send(&self, path: &str, auth: Option<&str>, body: Option<Vec<u8>>) -> Resp {
        let url = format!("{}{path}", self.url);
        let mut r = match body {
            Some(b) => self.http.post(url).body(b),
            None => self.http.get(url),
        };
        if let Some(a) = auth {
            r = r.header("authorization", a);
        }
        r.send().await.unwrap()
    }
}

async fn bind() -> (tokio::net::TcpListener, std::net::SocketAddr) {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let a = l.local_addr().unwrap();
    (l, a)
}

async fn host(profile: HostProfile, invalid: bool, env: &str) -> Host {
    let ((eng_l, eng_a), (iss_l, iss_a), (pub_l, pub_a)) = tokio::join!(bind(), bind(), bind());
    let engine = Arc::new((AtomicUsize::new(0), Notify::new()));
    let e = Arc::clone(&engine);
    tokio::spawn(async move {
        while let Ok((stream, _)) = eng_l.accept().await {
            e.0.fetch_add(1, Ordering::SeqCst);
            e.1.notify_one();
            drop(stream);
        }
    });
    let issuer = Arc::new((AtomicUsize::new(0), AtomicBool::new(true)));
    let iss = Arc::clone(&issuer);
    tokio::spawn(async move {
        let x = URL_SAFE_NO_PAD.encode(key().verifying_key().as_bytes());
        let doc = Arc::new(format!(
            r#"{{"keys":[{{"kty":"OKP","crv":"Ed25519","alg":"EdDSA","kid":"k1","x":"{x}"}}]}}"#
        ));
        let keys = axum::Router::new().fallback(move || {
            let (doc, iss) = (Arc::clone(&doc), Arc::clone(&iss));
            async move {
                iss.0.fetch_add(1, Ordering::SeqCst);
                let ok = iss.1.load(Ordering::SeqCst);
                let resp = if ok {
                    (StatusCode::OK, (*doc).clone())
                } else {
                    (StatusCode::INTERNAL_SERVER_ERROR, String::new())
                };
                resp.into_response()
            }
        });
        axum::serve(iss_l, keys).await.unwrap();
    });
    let cfg = Arc::new(HostConfig {
        profile,
        profile_invalid: invalid,
        issuer: Some(ISSUER.into()),
        jwks_url: Some(format!("http://{iss_a}/jwks")),
        environments: vec![env.into()],
        ..HostConfig::default()
    });
    let client = Client::new(ClientConfig::new(format!("http://default:t@{eng_a}")));
    let router = Arc::new(Router::new(client, cfg).unwrap());
    tokio::spawn(async move { axum::serve(pub_l, app(router)).await.unwrap() });
    Host {
        url: format!("http://{pub_a}"),
        engine,
        http: reqwest::Client::new(),
        issuer,
    }
}

async fn refusal(r: reqwest::Response) -> (u16, String) {
    let s = r.status().as_u16();
    let v: Value = serde_json::from_str(&r.text().await.unwrap()).unwrap();
    (s, v["code"].as_str().unwrap_or_default().to_owned())
}

#[tokio::test]
async fn standard_http_gate_enforces_tokens_healthz_and_engine_admission() {
    let h = host(HostProfile::Standard, false, "dev").await;
    assert_eq!(h.send("/healthz", None, None).await.status().as_u16(), 200);
    let forger = SigningKey::from_bytes(&[9; 32]);
    let big = MAX_PROVISION_BODY.saturating_add(1);
    for (case, auth) in [
        ("no token", None),
        ("not bearer", Some("Basic dTpw".into())),
        ("garbage", Some("Bearer not.a.token".into())),
        ("forged", Some(tok(&forger, "org_a", 10))),
        ("other org", Some(token("org_b"))),
        ("expired", Some(tok(&key(), "org_a", 3600))),
    ] {
        let res = refusal(h.send(SCOPED, auth.as_deref(), Some(vec![b'x'; big])).await).await;
        assert_eq!(res, (403, "authz.denied".into()), "{case}");
    }
    let t = token("org_a");
    for (path, auth) in [(ME_DEV, None), ("/v1/me", Some(t.as_str()))] {
        assert_eq!(h.send(path, auth, None).await.status().as_u16(), 403);
    }
    assert_eq!(h.hits(), 0);
    let ok = h.send(SCOPED, Some(&t), Some(b"{}".to_vec())).await;
    assert!(ok.status().as_u16() == 503 && h.hits() > 0);
}

#[tokio::test]
async fn websocket_upgrade_gate_refuses_bad_tokens_and_admits_valid() {
    let h = host(HostProfile::Standard, false, "dev").await;
    let sub = "/v1/subscribe?orgId=org_a&environmentId=dev";
    let key7 = URL_SAFE_NO_PAD.encode([7_u8; 16]);
    let up = |auth: Option<&str>| {
        let mut req = h
            .http
            .get(format!("{}{sub}", h.url))
            .header("sec-websocket-key", &key7);
        for (k, v) in WS_HDRS {
            req = req.header(k, v);
        }
        if let Some(a) = auth {
            req = req.header("authorization", a);
        }
        req.send()
    };
    let (other, forged) = (
        token("org_b"),
        tok(&SigningKey::from_bytes(&[9; 32]), "org_a", 10),
    );
    for (auth, code) in [
        (None, (401, "authn.required")),
        (Some("Bearer not.a.token"), (403, "authz.denied")),
        (Some(other.as_str()), (403, "authz.denied")),
        (Some(forged.as_str()), (403, "authz.denied")),
    ] {
        let (s, c) = refusal(up(auth).await.unwrap()).await;
        assert_eq!((s, c.as_str()), code);
    }
    assert_eq!(h.hits(), 0);
    let addr = h.url.strip_prefix("http://").unwrap();
    let stream = tokio::net::TcpStream::connect(addr).await.unwrap();
    let key5 = URL_SAFE_NO_PAD.encode([5_u8; 16]);
    let mut b = http::Request::builder()
        .uri(format!("ws://{addr}{sub}"))
        .header("host", addr)
        .header("sec-websocket-key", key5)
        .header("authorization", token("org_a"));
    for (k, v) in WS_HDRS {
        b = b.header(k, v);
    }
    let (sock, resp) = tokio_tungstenite::client_async(b.body(()).unwrap(), stream)
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 101);
    tokio::time::timeout(Duration::from_secs(5), h.engine.1.notified())
        .await
        .expect("hit");
    assert!(h.hits() > 0);
    drop(sock);
}

#[tokio::test]
async fn jwks_unreachable_at_cold_start_backs_off_and_recovers() {
    let h = host(HostProfile::Standard, false, "dev").await;
    h.issuer.1.store(false, Ordering::SeqCst);
    let tok = token("org_a");
    let send = || h.send(SCOPED, Some(&tok), Some(b"{}".to_vec()));
    let (r1, r2, r3, r4, r5) = tokio::join!(send(), send(), send(), send(), send());
    assert!(
        [r1, r2, r3, r4, r5]
            .iter()
            .all(|r| r.status().as_u16() == 503)
    );
    assert_eq!((h.fetches(), h.hits()), (1, 0));
    h.issuer.1.store(true, Ordering::SeqCst);
    assert_eq!((send().await.status().as_u16(), h.fetches()), (503, 1));
    tokio::time::pause();
    tokio::time::advance(COLD_BACKOFF.saturating_add(Duration::from_millis(1))).await;
    tokio::time::resume();
    assert_eq!((send().await.status().as_u16(), h.fetches()), (503, 2));
    assert!(h.hits() > 0);
}

#[tokio::test]
async fn cell_zero_profile_refuses_bad_and_admits_verified_cloud_principals() {
    let h = host(HostProfile::CellZero, false, "prod").await;
    let (s, c) = (key(), CELL_ZERO_ORG);
    let cz = format!("/v1/me?orgId={c}&environmentId=prod");
    let czs = cz.as_str();
    let rec = Some((c, "service", "cloud.reconciler", "api_key"));
    for (path, claims) in [
        (czs, None),
        (czs, Some((c, "user", "owner", "password"))),
        (czs, Some((c, "user", "admin", "password"))),
        (czs, Some((c, "service", "cloud.admin", "api_key"))),
        (
            czs,
            Some(("org_a", "service", "cloud.reconciler", "api_key")),
        ),
        ("/v1/me?orgId=org_a&environmentId=prod", rec),
        ("/v1/me", rec),
    ] {
        let auth = claims.map(|(o, k, r, a)| jwt(&s, o, k, r, a, 10));
        let res = refusal(h.send(path, auth.as_deref(), None).await).await;
        assert_eq!(res, (403, "authz.denied".into()), "{path} {claims:?}");
    }
    assert_eq!(h.hits(), 0);
    for (kind, role, amr) in [
        ("service", "cloud.reconciler", "api_key"),
        ("user", "cloud.viewer", "password"),
    ] {
        let (before, auth) = (h.hits(), jwt(&s, c, kind, role, amr, 10));
        assert_eq!(
            h.send(&cz, Some(&auth), None).await.status().as_u16(),
            503,
            "{role}"
        );
        assert!(h.hits() > before, "{role}");
    }
    let bad = host(HostProfile::Standard, true, "dev").await;
    let tok = token("org_a");
    let res = refusal(bad.send(ME_DEV, Some(&tok), None).await).await;
    assert_eq!(
        (res, bad.hits(), bad.fetches()),
        ((503, "host.unavailable".into()), 0, 0)
    );
}
