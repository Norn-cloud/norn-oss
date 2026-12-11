//! Router gate and `SessionActor` invariant tests.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use ed25519_dalek::{Signer as _, SigningKey};
use http::StatusCode;
use norn_api::route_table::{self as rt, ScenarioExchange as Ex};
use norn_cell_rivet::{actor, config, gate, router, session, telemetry};
use reqwest::Response;
use rivetkit::client::{Client, ClientConfig};
use serde_json::{Value, json};
use session::crdt::{CrdtDriver as _, LoroWireDriver};
use tokio::sync::Notify;

const ISSUER: &str = "https://studio.test";
const SCOPED: &str = "/v1/cell:provision?orgId=org_a&environmentId=dev";
const ME_DEV: &str = "/v1/me?orgId=org_a&environmentId=dev";
type Eng = Arc<(AtomicUsize, Notify)>;
type Iss = Arc<(AtomicUsize, AtomicBool)>;

fn n(a: &AtomicUsize) -> usize {
    a.load(Ordering::SeqCst)
}

fn jwt(org: &str, kind: &str, role: &str, amr: &str, age: u64, secret: u8) -> String {
    let iat = (actor::now_ms() / 1000).saturating_sub(age);
    let exp = iat.saturating_add(290);
    let claims = format!(
        r#"{{"iss":"{ISSUER}","aud":"norn-host","sub":"u1","iat":{iat},"exp":{exp},"norn":{{"kind":"{kind}","org":"{org}","role":"{role}","amr":"{amr}"}}}}"#
    );
    let head = B64.encode(r#"{"alg":"EdDSA","kid":"k1"}"#);
    let body = B64.encode(claims);
    let key = SigningKey::from_bytes(&[secret; 32]);
    let sig = B64.encode(key.sign(format!("{head}.{body}").as_bytes()).to_bytes());
    format!("Bearer {head}.{body}.{sig}")
}

fn ujwt(org: &str, age: u64, secret: u8) -> String {
    jwt(org, "user", "owner", "password", age, secret)
}

struct Host(String, Eng, reqwest::Client, Iss);

async fn req(h: &Host, p: &str, a: Option<&str>, b: Option<&str>, w: Option<&str>) -> Response {
    let url = format!("{}{p}", h.0);
    let mut r = b.map_or_else(|| h.2.get(&url), |v| h.2.post(&url).body(v.to_owned()));
    if let Some(v) = a {
        r = r.header("authorization", v);
    }
    if let Some(proto) = w {
        r = r
            .header("sec-websocket-key", "BwcHBwcHBwcHBwcHBwcHBw==")
            .header("connection", "upgrade")
            .header("upgrade", "websocket")
            .header("sec-websocket-version", "13")
            .header("sec-websocket-protocol", proto);
    }
    r.send().await.unwrap()
}

async fn host(profile: config::HostProfile, invalid: bool, env: &str) -> Host {
    let eng_l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let pub_l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (eng_a, pub_a) = (eng_l.local_addr().unwrap(), pub_l.local_addr().unwrap());
    let engine: Eng = Arc::new((AtomicUsize::new(0), Notify::new()));
    let issuer: Iss = Arc::new((AtomicUsize::new(0), AtomicBool::new(true)));
    let (counted, issuing) = (Arc::clone(&engine), Arc::clone(&issuer));
    let x = B64.encode(SigningKey::from_bytes(&[3; 32]).verifying_key().as_bytes());
    let doc = format!(
        r#"{{"keys":[{{"kty":"OKP","crv":"Ed25519","alg":"EdDSA","kid":"k1","x":"{x}"}}]}}"#
    );
    let jwks = axum::routing::get(move || {
        issuing.0.fetch_add(1, Ordering::SeqCst);
        let (ok, d) = (issuing.1.load(Ordering::SeqCst), doc.clone());
        async move { ok.then_some(d).ok_or(StatusCode::INTERNAL_SERVER_ERROR) }
    });
    let svc = axum::Router::new().route("/jwks", jwks).fallback(move || {
        counted.0.fetch_add(1, Ordering::SeqCst);
        counted.1.notify_one();
        async { StatusCode::SERVICE_UNAVAILABLE }
    });
    tokio::spawn(async move { axum::serve(eng_l, svc).await.unwrap() });
    let auth = config::HostAuthentication::pinned(ISSUER.into(), format!("http://{eng_a}/jwks"));
    let cfg = Arc::new(config::HostConfig {
        profile,
        profile_admission: invalid.into(),
        authentication: auth,
        environments: vec![env.into()],
        ..config::HostConfig::default()
    });
    let client = Client::new(ClientConfig::new(format!("http://default:t@{eng_a}")));
    let r = Arc::new(router::Router::new(client, cfg).unwrap());
    tokio::spawn(async move { axum::serve(pub_l, router::app(r)).await.unwrap() });
    let (url, http) = (format!("http://{pub_a}"), reqwest::Client::new());
    Host(url, engine, http, issuer)
}

async fn refusal(r: Response) -> (u16, String) {
    let s = r.status().as_u16();
    let v: Value = serde_json::from_str(&r.text().await.unwrap()).unwrap();
    (s, v["code"].as_str().unwrap_or_default().to_owned())
}

#[tokio::test]
async fn standard_http_and_websocket_gate_verify_before_contacting_the_engine() {
    let h = host(config::HostProfile::Standard, false, "dev").await;
    assert_eq!(req(&h, "/healthz", None, None, None).await.status(), 200);
    let sub = "/v1/subscribe?orgId=org_a&environmentId=dev";
    let sess = "/v1/sessions/crdt/doc:1?orgId=org_a&environmentId=dev";
    let big = "x".repeat(actor::MAX_PROVISION_BODY.saturating_add(1));
    for (case, auth) in [
        ("no token", None),
        ("not bearer", Some("Basic dTpw".into())),
        ("garbage", Some("Bearer not.a.token".into())),
        ("forged", Some(ujwt("org_a", 10, 9))),
        ("other org", Some(ujwt("org_b", 10, 3))),
        ("expired", Some(ujwt("org_a", 3600, 3))),
    ] {
        let a = auth.as_deref();
        let got = refusal(req(&h, SCOPED, a, Some(&big), None).await).await;
        assert_eq!(got, (403, "authz.denied".into()), "{case}");
        if case != "not bearer" {
            let exp = a.map_or((401, "authn.required"), |_| (403, "authz.denied"));
            let (s1, c1) = refusal(req(&h, sub, a, None, Some("norn.live.v1")).await).await;
            let (s2, c2) = refusal(req(&h, sess, a, None, Some("norn.session.v1")).await).await;
            assert_eq!(((s1, c1.as_str()), (s2, c2.as_str())), (exp, exp));
        }
    }
    let valid = ujwt("org_a", 10, 3);
    for (p, a) in [(ME_DEV, None), ("/v1/me", Some(valid.as_str()))] {
        assert_eq!(req(&h, p, a, None, None).await.status(), 403);
    }
    assert_eq!(n(&h.1.0), 0);
    let up = req(&h, sub, Some(&valid), None, Some("norn.live.v1")).await;
    let hit = tokio::time::timeout(Duration::from_secs(5), h.1.1.notified()).await;
    assert!(up.status() == 101 && hit.is_ok());
    let before = n(&h.1.0);
    let res = req(&h, SCOPED, Some(&valid), Some("{}"), None).await;
    assert!(res.status() == 503 && n(&h.1.0) > before);
}

#[tokio::test]
async fn jwks_backoff_and_cell_zero_profile_enforce_isolation() {
    let h = host(config::HostProfile::Standard, false, "dev").await;
    h.3.1.store(false, Ordering::SeqCst);
    let t = ujwt("org_a", 10, 3);
    let send = || req(&h, SCOPED, Some(&t), Some("{}"), None);
    let (r1, r2, r3, r4, r5) = tokio::join!(send(), send(), send(), send(), send());
    let rs = [r1, r2, r3, r4, r5];
    assert!(rs.iter().all(|r| r.status().as_u16() == 503));
    assert_eq!((n(&h.3.0), n(&h.1.0)), (1, 0));
    h.3.1.store(true, Ordering::SeqCst);
    assert_eq!((send().await.status().as_u16(), n(&h.3.0)), (503, 1));
    tokio::time::pause();
    let step = gate::COLD_BACKOFF.saturating_add(Duration::from_millis(1));
    tokio::time::advance(step).await;
    tokio::time::resume();
    assert_eq!((send().await.status().as_u16(), n(&h.3.0)), (503, 2));
    assert!(n(&h.1.0) > 0);
    let cz_h = host(config::HostProfile::CellZero, false, "prod").await;
    let c = config::CELL_ZERO_ORG;
    let cz = format!("/v1/me?orgId={c}&environmentId=prod");
    let rec = Some((c, "service", "cloud.reconciler", "api_key"));
    let bad_org = Some(("org_a", "service", "cloud.reconciler", "api_key"));
    for (path, claims) in [
        (cz.as_str(), None),
        (cz.as_str(), Some((c, "user", "owner", "password"))),
        (cz.as_str(), Some((c, "service", "cloud.admin", "api_key"))),
        (cz.as_str(), bad_org),
        ("/v1/me?orgId=org_a&environmentId=prod", rec),
        ("/v1/me", rec),
    ] {
        let auth = claims.map(|(o, k, r, a)| jwt(o, k, r, a, 10, 3));
        let got = refusal(req(&cz_h, path, auth.as_deref(), None, None).await).await;
        assert_eq!(got, (403, "authz.denied".into()));
    }
    assert_eq!(n(&cz_h.1.0), 0);
    for (k, r, a) in [
        ("service", "cloud.reconciler", "api_key"),
        ("user", "cloud.viewer", "password"),
    ] {
        let (before, auth) = (n(&cz_h.1.0), jwt(c, k, r, a, 10, 3));
        let res = req(&cz_h, &cz, Some(&auth), None, None).await;
        assert!(res.status() == 503 && n(&cz_h.1.0) > before);
    }
    let bad = host(config::HostProfile::Standard, true, "dev").await;
    let got = refusal(req(&bad, ME_DEV, Some(&t), None, None).await).await;
    assert_eq!(got, (503, "host.unavailable".into()));
    assert_eq!((n(&bad.1.0), n(&bad.3.0)), (0, 0));
    let b = |p| rt::max_body_bytes("POST", p);
    assert_eq!(b("/v1/optimize"), rt::LARGE_COMPUTE_MAX_BODY_BYTES);
    assert_eq!(b("/v1/uploads/u:ingest-batch"), actor::MAX_PROVISION_BODY);
    let m = rt::scenario_exchange("POST", "/v1/mcp");
    let f = rt::scenario_exchange("POST", "/v1/scenarios:fork");
    assert_eq!((m, f), (Ex::McpBody, Ex::Always));
}

#[test]
fn session_capabilities_crdt_presence_and_ifc_telemetry_invariants() {
    use session::capability::{CapabilityDenied as Den, SessionCapability, SessionSigner};
    use session::frame::{PresenceCursor, SessionAddress as Addr, SessionFrame, SessionKind};
    let addr = Addr::new(SessionKind::Crdt, "org_a", "prod", "doc:1").unwrap();
    let key = addr.actor_key();
    assert_eq!(Addr::parse_actor_key(&key), Ok(addr.clone()));
    assert!(Addr::parse_actor_key("session/crdt/o/e/../x").is_err());
    let s1 = SessionSigner::from_secret("0123456789abcdef0123456789abcdef").unwrap();
    let s2 = SessionSigner::from_secret("fedcba9876543210fedcba9876543210").unwrap();
    let now = 1_700_000_000_000_u64;
    let raw = r#"{"orgId":"org_a","environmentId":"prod","principal":"u1","kind":"crdt","resource":"doc:1","mode":"write","markingClearance":["pii","fin","pii"],"expMs":1700000300000,"jti":"j1"}"#;
    let cap: SessionCapability = serde_json::from_str(raw).unwrap();
    let tok = s1.mint(cap.clone(), now).unwrap();
    let ok = s1.verify(&tok, &addr, now).unwrap();
    assert_eq!(ok.marking_clearance, vec!["fin", "pii"]);
    let wrong = Addr::new(SessionKind::Crdt, "org_b", "prod", "doc:1").unwrap();
    let mut long = cap.clone();
    let ttl = session::capability::MAX_CAPABILITY_LIFETIME_MS;
    long.exp_ms = now.saturating_add(ttl).saturating_add(1);
    let sig = s1.sign_control(&key, now, b"cmd");
    let vc = |b| s1.verify_control(&sig, &key, b, now).err();
    for (got, exp) in [
        (s1.verify(&tok, &wrong, now).err(), Some(Den::WrongSession)),
        (s2.verify(&tok, &addr, now).err(), Some(Den::BadSignature)),
        (s1.verify(&tok, &addr, cap.exp_ms).err(), Some(Den::Expired)),
        (s1.mint(long, now).err(), Some(Den::TooLong)),
        (vc(b"cmd"), None),
        (vc(b"bad"), Some(Den::BadSignature)),
    ] {
        assert_eq!(got, exp);
    }
    let ua = br#"NLR1{"version":1,"ops":[{"peerId":1,"counter":1,"lamport":1,"kind":{"container":"map_set","name":"m","key":"k","value":"v1"}},{"peerId":1,"counter":2,"lamport":2,"kind":{"container":"text_write","name":"t","delete_len":0,"insert":"Hi"}}]}"#;
    let ub = br#"NLR1{"version":1,"ops":[{"peerId":2,"counter":1,"lamport":2,"kind":{"container":"map_set","name":"m","key":"k","value":"v2"}},{"peerId":2,"counter":2,"lamport":3,"kind":{"container":"text_write","name":"t","index":2,"delete_len":0,"insert":"!"}}]}"#;
    let (mut d1, mut d2) = (LoroWireDriver::new(), LoroWireDriver::new());
    assert!(d1.apply_update(ua).is_ok() && d2.apply_update(ub).is_ok());
    let b = d1.diff_since(&d2.encode_state_vector()).unwrap();
    let a = d2.diff_since(&d1.encode_state_vector()).unwrap();
    assert!(d1.apply_update(&a).is_ok() && d2.apply_update(&b).is_ok());
    assert_eq!(d1.canonical_digest(), d2.canonical_digest());
    let proj = d1.project_canonical_json();
    assert_eq!(proj, json!({"m": {"k": "v2"}, "t": "Hi!"}));
    let mut pres = session::presence::PresenceMap::default();
    let c: PresenceCursor = serde_json::from_str(r#"{"field":"t","anchor":0,"head":2}"#).unwrap();
    let added = pres.upsert("p1".into(), "u1".into(), Some(c), true, None, (5000, 1000));
    assert_eq!(added.unwrap().1, Some(1));
    assert_eq!(pres.remove_principal("u1"), vec!["p1"]);
    let big = "a".repeat(session::frame::MAX_OP_PAYLOAD_BYTES.saturating_mul(2));
    let wire = format!(r#"{{"type":"op","op_id":"x","payload_b64":"{big}","seq":0}}"#);
    assert!(SessionFrame::from_wire_text(&wire).is_err());
    let norn = Arc::new(telemetry::NornEventSink::in_memory());
    let k = telemetry::TelemetryEventKind::CrdtCheckpoint;
    let ev = telemetry::TelemetryEvent::structural(k, now, "org_s/prod", "crdt", "doc:sal");
    let ev = ev.with_principal("alice@acme.io").with_metrics(128, 3, 2);
    let sink: Arc<dyn telemetry::TelemetrySink> = Arc::clone(&norn);
    telemetry::CompositeTelemetrySink::new(vec![sink]).emit(ev);
    let ph = telemetry::format_posthog_batch("phc_k", &norn.snapshot()).unwrap();
    let nb = telemetry::format_norn_batch(&norn.snapshot()).unwrap();
    let raw_ids = ["org_s", "doc:sal", "alice@acme.io"];
    assert!(raw_ids.iter().all(|s| !ph.contains(s) && !nb.contains(s)));
    let h_id = telemetry::hash_identifier("principal", "alice@acme.io");
    assert!(ph.contains(&h_id) && nb.contains("norn.telemetry/1"));
}
