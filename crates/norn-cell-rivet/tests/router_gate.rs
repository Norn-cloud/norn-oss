//! Router gate and `SessionActor` invariant tests.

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
use norn_cell_rivet::session::{
    capability::{
        CapabilityDenied, DEFAULT_CAPABILITY_LIFETIME_MS, MAX_CAPABILITY_LIFETIME_MS,
        SessionCapability, SessionMode, SessionSigner,
    },
    crdt::{CrdtDriver as _, CrdtOp, CrdtOpKind, LoroWireDriver},
    frame::{
        MAX_OP_PAYLOAD_BYTES, PresenceCursor, SessionAddress, SessionFrame, SessionKind,
    },
    presence::PresenceMap,
};
use norn_cell_rivet::telemetry::{
    CompositeTelemetrySink, NornEventSink, TelemetryEvent, TelemetryEventKind, TelemetrySink,
    format_norn_batch, format_posthog_batch, hash_identifier,
};
use rivetkit::client::{Client, ClientConfig};
use serde_json::{Value, json};
use tokio::sync::Notify;

const ISSUER: &str = "https://studio.test";
const SCOPED: &str = "/v1/cell:provision?orgId=org_a&environmentId=dev";
const ME_DEV: &str = "/v1/me?orgId=org_a&environmentId=dev";

fn jwt(org: &str, kind: &str, role: &str, amr: &str, age: u64, secret: u8) -> String {
    let iat = (now_ms() / 1000).saturating_sub(age);
    let exp = iat.saturating_add(290);
    let claims = format!(
        r#"{{"iss":"{ISSUER}","aud":"norn-host","sub":"u1","iat":{iat},"exp":{exp},"norn":{{"kind":"{kind}","org":"{org}","role":"{role}","amr":"{amr}"}}}}"#
    );
    let (head, body) = (
        URL_SAFE_NO_PAD.encode(r#"{"alg":"EdDSA","kid":"k1"}"#),
        URL_SAFE_NO_PAD.encode(claims),
    );
    let sig = URL_SAFE_NO_PAD.encode(
        SigningKey::from_bytes(&[secret; 32])
            .sign(format!("{head}.{body}").as_bytes())
            .to_bytes(),
    );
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

impl Host {
    fn hits(&self) -> usize {
        self.engine.0.load(Ordering::SeqCst)
    }
    fn fetches(&self) -> usize {
        self.issuer.0.load(Ordering::SeqCst)
    }
    async fn send(&self, path: &str, auth: Option<&str>, body: Option<Vec<u8>>) -> reqwest::Response {
        let url = format!("{}{path}", self.url);
        let req = body.map_or_else(|| self.http.get(&url), |b| self.http.post(&url).body(b));
        auth.map_or(req, |a| req.header("authorization", a))
            .send()
            .await
            .unwrap()
    }
}

async fn host(profile: HostProfile, invalid: bool, env: &str) -> Host {
    let eng_l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let pub_l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (eng_a, pub_a) = (eng_l.local_addr().unwrap(), pub_l.local_addr().unwrap());
    let engine = Arc::new((AtomicUsize::new(0), Notify::new()));
    let issuer = Arc::new((AtomicUsize::new(0), AtomicBool::new(true)));
    let (counted, issuing) = (Arc::clone(&engine), Arc::clone(&issuer));
    let x = URL_SAFE_NO_PAD.encode(SigningKey::from_bytes(&[3; 32]).verifying_key().as_bytes());
    let doc = format!(
        r#"{{"keys":[{{"kty":"OKP","crv":"Ed25519","alg":"EdDSA","kid":"k1","x":"{x}"}}]}}"#
    );
    let services = axum::Router::new()
        .route(
            "/jwks",
            axum::routing::get(move || {
                issuing.0.fetch_add(1, Ordering::SeqCst);
                let ok = issuing.1.load(Ordering::SeqCst);
                let d = doc.clone();
                async move { ok.then_some(d).ok_or(StatusCode::INTERNAL_SERVER_ERROR) }
            }),
        )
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
    let url = format!("http://{pub_a}");
    let http = reqwest::Client::new();
    Host { url, engine, http, issuer }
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
    let key = URL_SAFE_NO_PAD.encode([7_u8; 16]);
    let up = |path: &str, proto: &str, auth: Option<&str>| {
        let req = h
            .http
            .get(format!("{}{path}", h.url))
            .header("sec-websocket-key", &key)
            .header("connection", "upgrade")
            .header("upgrade", "websocket")
            .header("sec-websocket-version", "13")
            .header("sec-websocket-protocol", proto);
        auth.map_or(req, |a| req.header("authorization", a)).send()
    };
    let sub = "/v1/subscribe?orgId=org_a&environmentId=dev";
    let sess = "/v1/sessions/crdt/doc:1?orgId=org_a&environmentId=dev";
    for (case, auth) in [
        ("no token", None),
        ("not bearer", Some("Basic dTpw".into())),
        ("garbage", Some("Bearer not.a.token".into())),
        ("forged", Some(jwt("org_a", "user", "owner", "password", 10, 9))),
        ("other org", Some(token("org_b"))),
        ("expired", Some(jwt("org_a", "user", "owner", "password", 3600, 3))),
    ] {
        let big = vec![b'x'; MAX_PROVISION_BODY.saturating_add(1)];
        let auth = auth.as_deref();
        assert_eq!(refusal(h.send(SCOPED, auth, Some(big)).await).await, (403, "authz.denied".into()), "{case}");
        if case != "not bearer" {
            let exp = if auth.is_none() { (401, "authn.required") } else { (403, "authz.denied") };
            let (s1, c1) = refusal(up(sub, "norn.live.v1", auth).await.unwrap()).await;
            let (s2, c2) = refusal(up(sess, "norn.session.v1", auth).await.unwrap()).await;
            assert_eq!(((s1, c1.as_str()), (s2, c2.as_str())), (exp, exp), "{case}");
        }
    }
    let valid = token("org_a");
    for (p, a) in [(ME_DEV, None), ("/v1/me", Some(valid.as_str()))] {
        assert_eq!(h.send(p, a, None).await.status(), 403);
    }
    assert_eq!(h.hits(), 0);
    assert_eq!(up(sub, "norn.live.v1", Some(&valid)).await.unwrap().status(), 101);
    tokio::time::timeout(Duration::from_secs(5), h.engine.1.notified()).await.expect("engine hit");
    let before = h.hits();
    assert_eq!(h.send(SCOPED, Some(&valid), Some(b"{}".to_vec())).await.status(), 503);
    assert!(h.hits() > before);
}

#[tokio::test]
async fn jwks_backoff_and_cell_zero_profile_enforce_isolation() {
    let h = host(HostProfile::Standard, false, "dev").await;
    h.issuer.1.store(false, Ordering::SeqCst);
    let tok = token("org_a");
    let send = || h.send(SCOPED, Some(&tok), Some(b"{}".to_vec()));
    let (r1, r2, r3, r4, r5) = tokio::join!(send(), send(), send(), send(), send());
    assert!([r1, r2, r3, r4, r5].iter().all(|r| r.status().as_u16() == 503));
    assert_eq!((h.fetches(), h.hits()), (1, 0));
    h.issuer.1.store(true, Ordering::SeqCst);
    assert_eq!((send().await.status().as_u16(), h.fetches()), (503, 1));
    tokio::time::pause();
    tokio::time::advance(COLD_BACKOFF.saturating_add(Duration::from_millis(1))).await;
    tokio::time::resume();
    assert_eq!((send().await.status().as_u16(), h.fetches()), (503, 2));
    assert!(h.hits() > 0);
    let cz_h = host(HostProfile::CellZero, false, "prod").await;
    let c = CELL_ZERO_ORG;
    let cz = format!("/v1/me?orgId={c}&environmentId=prod");
    let rec = Some((c, "service", "cloud.reconciler", "api_key"));
    for (path, claims) in [
        (cz.as_str(), None),
        (cz.as_str(), Some((c, "user", "owner", "password"))),
        (cz.as_str(), Some((c, "service", "cloud.admin", "api_key"))),
        (cz.as_str(), Some(("org_a", "service", "cloud.reconciler", "api_key"))),
        ("/v1/me?orgId=org_a&environmentId=prod", rec),
        ("/v1/me", rec),
    ] {
        let auth = claims.map(|(o, k, r, a)| jwt(o, k, r, a, 10, 3));
        assert_eq!(refusal(cz_h.send(path, auth.as_deref(), None).await).await, (403, "authz.denied".into()));
    }
    assert_eq!(cz_h.hits(), 0);
    for (kind, role, amr) in [("service", "cloud.reconciler", "api_key"), ("user", "cloud.viewer", "password")] {
        let (before, auth) = (cz_h.hits(), jwt(c, kind, role, amr, 10, 3));
        assert_eq!(cz_h.send(&cz, Some(&auth), None).await.status().as_u16(), 503);
        assert!(cz_h.hits() > before);
    }
    let bad = host(HostProfile::Standard, true, "dev").await;
    assert_eq!((refusal(bad.send(ME_DEV, Some(&token("org_a")), None).await).await, bad.hits(), bad.fetches()), ((503, "host.unavailable".into()), 0, 0));
    assert_eq!(rt::max_body_bytes("POST", "/v1/optimize"), rt::LARGE_COMPUTE_MAX_BODY_BYTES);
    assert_eq!(rt::max_body_bytes("POST", "/v1/uploads/u:ingest-batch"), MAX_PROVISION_BODY);
    assert_eq!((rt::scenario_exchange("POST", "/v1/mcp"), rt::scenario_exchange("POST", "/v1/scenarios:fork")), (Ex::McpBody, Ex::Always));
}

#[test]
fn session_capabilities_crdt_presence_and_ifc_telemetry_invariants() {
    let addr = SessionAddress::new(SessionKind::Crdt, "org_a", "prod", "doc:inv_1").unwrap();
    assert_eq!(SessionAddress::parse_actor_key(&addr.actor_key()).unwrap(), addr);
    assert!(SessionAddress::parse_actor_key("session/crdt/o/e/../escape").is_err());
    let s1 = SessionSigner::from_secret("0123456789abcdef0123456789abcdef").unwrap();
    let s2 = SessionSigner::from_secret("fedcba9876543210fedcba9876543210").unwrap();
    let now = 1_700_000_000_000_u64;
    let cap = SessionCapability {
        org_id: "org_a".into(),
        environment_id: "prod".into(),
        principal: "u1".into(),
        kind: SessionKind::Crdt,
        resource: "doc:inv_1".into(),
        mode: SessionMode::Write,
        marking_clearance: vec!["pii".into(), "fin".into(), "pii".into()],
        exp_ms: now.saturating_add(DEFAULT_CAPABILITY_LIFETIME_MS),
        jti: "j1".into(),
    };
    let tok = s1.mint(cap.clone(), now).unwrap();
    assert_eq!(s1.verify(&tok, &addr, now).unwrap().marking_clearance, vec!["fin", "pii"]);
    let wrong = SessionAddress::new(SessionKind::Crdt, "org_b", "prod", "doc:inv_1").unwrap();
    assert_eq!(s1.verify(&tok, &wrong, now), Err(CapabilityDenied::WrongSession));
    assert_eq!(s2.verify(&tok, &addr, now), Err(CapabilityDenied::BadSignature));
    assert_eq!(s1.verify(&tok, &addr, cap.exp_ms), Err(CapabilityDenied::Expired));
    assert_eq!(s1.mint(SessionCapability { exp_ms: now.saturating_add(MAX_CAPABILITY_LIFETIME_MS).saturating_add(1), ..cap }, now), Err(CapabilityDenied::TooLong));
    let sig = s1.sign_control(&addr.actor_key(), now, b"cmd");
    assert!(s1.verify_control(&sig, &addr.actor_key(), b"cmd", now).is_ok());
    assert_eq!(s1.verify_control(&sig, &addr.actor_key(), b"bad", now), Err(CapabilityDenied::BadSignature));
    let ua = LoroWireDriver::encode_ops(&[
        CrdtOp { peer_id: 1, counter: 1, lamport: 1, kind: CrdtOpKind::MapSet { name: "m".into(), key: "k".into(), value: Some(json!("v1")) } },
        CrdtOp { peer_id: 1, counter: 2, lamport: 2, kind: CrdtOpKind::TextWrite { name: "t".into(), index: None, delete_len: 0, insert: "Hi".into() } },
    ]).unwrap();
    let ub = LoroWireDriver::encode_ops(&[
        CrdtOp { peer_id: 2, counter: 1, lamport: 2, kind: CrdtOpKind::MapSet { name: "m".into(), key: "k".into(), value: Some(json!("v2")) } },
        CrdtOp { peer_id: 2, counter: 2, lamport: 3, kind: CrdtOpKind::TextWrite { name: "t".into(), index: Some(2), delete_len: 0, insert: "!".into() } },
    ]).unwrap();
    let (mut d1, mut d2) = (LoroWireDriver::new(), LoroWireDriver::new());
    d1.apply_update(&ua).unwrap();
    d2.apply_update(&ub).unwrap();
    let (df2, df1) = (d1.diff_since(&d2.encode_state_vector()).unwrap(), d2.diff_since(&d1.encode_state_vector()).unwrap());
    d1.apply_update(&df1).unwrap();
    d2.apply_update(&df2).unwrap();
    assert_eq!((d1.project_canonical_json(), d1.canonical_digest()), (d2.project_canonical_json(), d2.canonical_digest()));
    assert_eq!(d1.project_canonical_json(), json!({"m": {"k": "v2"}, "t": "Hi!"}));
    let mut pres = PresenceMap::default();
    let cur = Some(PresenceCursor { field: "t".into(), anchor: 0, head: 2 });
    assert_eq!(pres.upsert("p1".into(), "u1".into(), cur, true, None, 5000, 1000).unwrap().1, Some(1));
    assert_eq!(pres.remove_principal("u1"), vec!["p1"]);
    assert!(SessionFrame::from_wire_text(&format!(r#"{{"type":"op","op_id":"x","payload_b64":"{}","seq":0}}"#, "a".repeat(MAX_OP_PAYLOAD_BYTES.saturating_mul(2)))).is_err());
    let norn = Arc::new(NornEventSink::in_memory());
    CompositeTelemetrySink::new(vec![Arc::clone(&norn) as Arc<dyn TelemetrySink>]).emit(TelemetryEvent::structural(TelemetryEventKind::CrdtCheckpoint, now, "org_secret/prod", "crdt", "doc:salary").with_principal("alice@corp.example").with_metrics(128, 3, 2));
    let (ph, nb) = (format_posthog_batch("phc_k", &norn.snapshot()).unwrap(), format_norn_batch(&norn.snapshot()).unwrap());
    for raw in ["org_secret", "doc:salary", "alice@corp.example"] {
        assert!(!ph.contains(raw) && !nb.contains(raw));
    }
    assert!(ph.contains(&hash_identifier("principal", "alice@corp.example")) && nb.contains("norn.telemetry/1"));
}
