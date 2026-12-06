//! Router host-token gate tests against a counting TCP listener engine.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use ed25519_dalek::{Signer as _, SigningKey};
use http::StatusCode;
use norn_api::route_table::{self as rt, ScenarioExchange as Ex};
use norn_cell_rivet::actor::{MAX_PROVISION_BODY, now_ms};
use norn_cell_rivet::config::{CELL_ZERO_ORG, HostAuthentication, HostConfig, HostProfile};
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

fn jwt(org: &str, kind: &str, role: &str, amr: &str, age: u64, secret: u8) -> String {
    let iat = (now_ms() / 1000).saturating_sub(age);
    let exp = iat.saturating_add(290);
    let claims = format!(
        r#"{{"iss":"{ISSUER}","aud":"norn-host","sub":"u1","iat":{iat},"exp":{exp},"norn":{{"kind":"{kind}","org":"{org}","role":"{role}","amr":"{amr}"}}}}"#
    );
    let head = URL_SAFE_NO_PAD.encode(r#"{"alg":"EdDSA","kid":"k1"}"#);
    let body = URL_SAFE_NO_PAD.encode(claims);
    let key = SigningKey::from_bytes(&[secret; 32]);
    let sig = URL_SAFE_NO_PAD.encode(key.sign(format!("{head}.{body}").as_bytes()).to_bytes());
    format!("Bearer {head}.{body}.{sig}")
}

fn token(org: &str) -> String {
    jwt(org, "user", "owner", "password", 10, 3)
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
    let ((eng_l, eng_a), (pub_l, pub_a)) = tokio::join!(bind(), bind());
    let engine = Arc::new((AtomicUsize::new(0), Notify::new()));
    let issuer = Arc::new((AtomicUsize::new(0), AtomicBool::new(true)));
    let (counted, issuing) = (Arc::clone(&engine), Arc::clone(&issuer));
    let x = URL_SAFE_NO_PAD.encode(SigningKey::from_bytes(&[3; 32]).verifying_key().as_bytes());
    let services = axum::Router::new()
        .route("/jwks", axum::routing::get(move || {
            issuing.0.fetch_add(1, Ordering::SeqCst);
            let result = if issuing.1.load(Ordering::SeqCst) {
                Ok(format!(r#"{{"keys":[{{"kty":"OKP","crv":"Ed25519","alg":"EdDSA","kid":"k1","x":"{x}"}}]}}"#))
            } else {
                Err(StatusCode::INTERNAL_SERVER_ERROR)
            };
            async move { result }
        }))
        .fallback(move || {
            counted.0.fetch_add(1, Ordering::SeqCst);
            counted.1.notify_one();
            async { StatusCode::SERVICE_UNAVAILABLE }
        });
    tokio::spawn(async move { axum::serve(eng_l, services).await.unwrap() });
    let cfg = Arc::new(HostConfig {
        profile,
        profile_admission: invalid.into(),
        authentication: HostAuthentication::pinned(ISSUER.into(), format!("http://{eng_a}/jwks")),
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
async fn standard_http_and_websocket_gate_verify_before_contacting_the_engine() {
    let h = host(HostProfile::Standard, false, "dev").await;
    assert_eq!(h.send("/healthz", None, None).await.status(), 200);
    let ws = format!("{}/v1/subscribe?orgId=org_a&environmentId=dev", h.url);
    let key = URL_SAFE_NO_PAD.encode([7_u8; 16]);
    let up = |auth: Option<&str>| {
        let mut req = h.http.get(&ws).header("sec-websocket-key", &key);
        for (k, v) in WS_HDRS {
            req = req.header(k, v);
        }
        if let Some(auth) = auth {
            req = req.header("authorization", auth);
        }
        req.send()
    };
    let forged = jwt("org_a", "user", "owner", "password", 10, 9);
    let expired = jwt("org_a", "user", "owner", "password", 3600, 3);
    for (case, auth) in [
        ("no token", None),
        ("not bearer", Some("Basic dTpw".into())),
        ("garbage", Some("Bearer not.a.token".into())),
        ("forged", Some(forged)),
        ("other org", Some(token("org_b"))),
        ("expired", Some(expired)),
    ] {
        let big = vec![b'x'; MAX_PROVISION_BODY.saturating_add(1)];
        let auth = auth.as_deref();
        assert_eq!(
            refusal(h.send(SCOPED, auth, Some(big)).await).await,
            (403, "authz.denied".into()),
            "{case}"
        );
        if case != "not bearer" {
            let expected = if auth.is_none() {
                (401, "authn.required")
            } else {
                (403, "authz.denied")
            };
            let (status, code) = refusal(up(auth).await.unwrap()).await;
            assert_eq!((status, code.as_str()), expected, "{case}");
        }
    }
    let valid = token("org_a");
    for (path, auth) in [(ME_DEV, None), ("/v1/me", Some(valid.as_str()))] {
        assert_eq!(h.send(path, auth, None).await.status(), 403);
    }
    assert_eq!(h.hits(), 0);
    assert_eq!(up(Some(&valid)).await.unwrap().status(), 101);
    tokio::time::timeout(Duration::from_secs(5), h.engine.1.notified())
        .await
        .expect("engine hit");
    let before = h.hits();
    let st = h
        .send(SCOPED, Some(&valid), Some(b"{}".to_vec()))
        .await
        .status();
    assert_eq!(st, 503);
    assert!(h.hits() > before);
}

#[tokio::test]
async fn jwks_unreachable_at_cold_start_backs_off_and_recovers() {
    let h = host(HostProfile::Standard, false, "dev").await;
    h.issuer.1.store(false, Ordering::SeqCst);
    let tok = token("org_a");
    let send = || h.send(SCOPED, Some(&tok), Some(b"{}".to_vec()));
    let (r1, r2, r3, r4, r5) = tokio::join!(send(), send(), send(), send(), send());
    let ok = [r1, r2, r3, r4, r5]
        .iter()
        .all(|r| r.status().as_u16() == 503);
    assert!(ok);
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
    let c = CELL_ZERO_ORG;
    let cz = format!("/v1/me?orgId={c}&environmentId=prod");
    let czs = cz.as_str();
    let rec = Some((c, "service", "cloud.reconciler", "api_key"));
    let other_org = Some(("org_a", "service", "cloud.reconciler", "api_key"));
    for (path, claims) in [
        (czs, None),
        (czs, Some((c, "user", "owner", "password"))),
        (czs, Some((c, "user", "admin", "password"))),
        (czs, Some((c, "service", "cloud.admin", "api_key"))),
        (czs, other_org),
        ("/v1/me?orgId=org_a&environmentId=prod", rec),
        ("/v1/me", rec),
    ] {
        let auth = claims.map(|(o, k, r, a)| jwt(o, k, r, a, 10, 3));
        let res = refusal(h.send(path, auth.as_deref(), None).await).await;
        assert_eq!(res, (403, "authz.denied".into()), "{path} {claims:?}");
    }
    assert_eq!(h.hits(), 0);
    for (kind, role, amr) in [
        ("service", "cloud.reconciler", "api_key"),
        ("user", "cloud.viewer", "password"),
    ] {
        let (before, auth) = (h.hits(), jwt(c, kind, role, amr, 10, 3));
        let st = h.send(&cz, Some(&auth), None).await.status().as_u16();
        assert_eq!(st, 503, "{role}");
        assert!(h.hits() > before, "{role}");
    }
    let bad = host(HostProfile::Standard, true, "dev").await;
    let res = refusal(bad.send(ME_DEV, Some(&token("org_a")), None).await).await;
    let got = (res, bad.hits(), bad.fetches());
    assert_eq!(got, ((503, "host.unavailable".into()), 0, 0));
    let lim = |p| rt::max_body_bytes("POST", p);
    let ex = |p| rt::scenario_exchange("POST", p);
    assert_eq!(lim("/v1/optimize"), rt::LARGE_COMPUTE_MAX_BODY_BYTES);
    assert_eq!(lim("/v1/questions:compose"), lim("/v1/optimize"));
    assert_eq!(lim("/v1/uploads/u:ingest-batch"), MAX_PROVISION_BODY);
    assert_eq!(ex("/v1/mcp"), Ex::McpBody);
    assert_eq!(ex("/v1/scenarios:fork"), Ex::Always);
}
