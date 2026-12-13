//! Router gate and `SessionActor` invariant tests.

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use ed25519_dalek::{Signer as _, SigningKey};
use http::StatusCode;
use norn_api::route_table::{self as rt, ScenarioExchange as Ex};
use norn_api::web_fetch::{WebFetchPolicy as P, WebFetchReach};
use norn_cell_do::federation::DELIVER_PATH;
use norn_cell_rivet::{actor, config, gate, router, session, telemetry, web_fetch};
use rivetkit::client::{Client, ClientConfig};
use serde_json::{Value, json};
use session::crdt::{CrdtDriver as _, LoroWireDriver};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;
use telemetry::{TelemetryEvent as Ev, TelemetryEventKind as Kind, TelemetrySink};
const ISSUER: &str = "https://studio.test";
const SCOPED: &str = "/v1/cell:provision?orgId=org_a&environmentId=dev";
const ME_DEV: &str = "/v1/me?orgId=org_a&environmentId=dev";
type Eng = Arc<(AtomicUsize, tokio::sync::Notify)>;
type Iss = Arc<(AtomicUsize, AtomicBool)>;
type Opt<'a> = Option<&'a str>;
fn jwt(org: &str, kind: &str, role: &str, amr: &str, age: u64, secret: u8) -> String {
    let iat = (actor::now_ms() / 1000).saturating_sub(age);
    let exp = iat.saturating_add(290);
    let claims = format!(
        r#"{{"iss":"{ISSUER}","aud":"norn-host","sub":"u1","iat":{iat},"exp":{exp},"norn":{{"kind":"{kind}","org":"{org}","role":"{role}","amr":"{amr}"}}}}"#
    );
    let head = B64.encode(r#"{"alg":"EdDSA","kid":"k1"}"#);
    let (body, key) = (B64.encode(claims), SigningKey::from_bytes(&[secret; 32]));
    let sig = B64.encode(key.sign(format!("{head}.{body}").as_bytes()).to_bytes());
    format!("Bearer {head}.{body}.{sig}")
}
struct Host(String, Eng, reqwest::Client, Iss, u16);
async fn req(h: &Host, path: &str, a: Opt<'_>, body: Opt<'_>, ws: Opt<'_>) -> reqwest::Response {
    let url = format!("{}{path}", h.0);
    let mut b = body.map_or_else(|| h.2.get(&url), |v| h.2.post(&url).body(v.to_owned()));
    b = a.into_iter().fold(b, |r, v| r.header("authorization", v));
    if let Some(proto) = ws {
        b = b
            .header("sec-websocket-key", "BwcHBwcHBwcHBwcHBwcHBw==")
            .header("connection", "upgrade")
            .header("upgrade", "websocket")
            .header("sec-websocket-version", "13")
            .header("sec-websocket-protocol", proto);
    }
    b.send().await.unwrap()
}
async fn host(profile: config::HostProfile, invalid: bool, env: &str) -> Host {
    let eng_l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let pub_l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (eng_a, pub_a) = (eng_l.local_addr().unwrap(), pub_l.local_addr().unwrap());
    let engine: Eng = Arc::new((AtomicUsize::new(0), tokio::sync::Notify::new()));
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
    let cli = Client::new(ClientConfig::new(format!("http://default:t@{eng_a}")));
    let r = Arc::new(router::Router::new(cli, cfg).unwrap());
    tokio::spawn(async move { axum::serve(pub_l, router::app(r)).await.unwrap() });
    let (url, http) = (format!("http://{pub_a}"), reqwest::Client::new());
    Host(url, engine, http, issuer, eng_a.port())
}
async fn refusal(r: reqwest::Response) -> (u16, String) {
    let s = r.status().as_u16();
    let v: Value = serde_json::from_str(&r.text().await.unwrap()).unwrap();
    (s, v["code"].as_str().unwrap_or_default().to_owned())
}
#[tokio::test]
async fn standard_http_and_websocket_gate_verify_before_contacting_the_engine() {
    let n = |a: &AtomicUsize| a.load(Ordering::SeqCst);
    let ujwt = |o, a, s| jwt(o, "user", "owner", "password", a, s);
    let h = host(config::HostProfile::Standard, false, "dev").await;
    assert_eq!(req(&h, "/healthz", None, None, None).await.status(), 200);
    let sub = "/v1/subscribe?orgId=org_a&environmentId=dev";
    let sess = "/v1/sessions/crdt/doc:1?orgId=org_a&environmentId=dev";
    let deliv = format!("{DELIVER_PATH}?orgId=org_a&environmentId=dev");
    let big = "x".repeat(actor::MAX_PROVISION_BODY.saturating_add(1));
    for (case, auth) in [
        ("no token", None),
        ("not bearer", Some("Basic dTpw".into())),
        ("garbage", Some("Bearer not.a.token".into())),
        ("forged", Some(ujwt("org_a", 10, 9))),
        ("other org", Some(ujwt("org_b", 10, 3))),
        ("expired", Some(ujwt("org_a", 3600, 3))),
    ] {
        let hdr = auth.as_deref();
        for path in [SCOPED, deliv.as_str()] {
            let got = refusal(req(&h, path, hdr, Some(&big), None).await).await;
            assert_eq!(got, (403, "authz.denied".into()), "{case}");
        }
        if case != "not bearer" {
            let exp = hdr.map_or((401, "authn.required"), |_| (403, "authz.denied"));
            let (s1, c1) = refusal(req(&h, sub, hdr, None, Some("norn.live.v1")).await).await;
            let (s2, c2) = refusal(req(&h, sess, hdr, None, Some("norn.session.v1")).await).await;
            assert_eq!(((s1, c1.as_str()), (s2, c2.as_str())), (exp, exp));
        }
    }
    let tok = ujwt("org_a", 10, 3);
    let over = "x".repeat(actor::MAX_BODY.saturating_add(1));
    let (bearer, post) = (Some(tok.as_str()), Some("{}"));
    for (path, auth, body) in [
        (ME_DEV, None, None),
        ("/v1/me", bearer, None),
        (DELIVER_PATH, bearer, post),
    ] {
        assert_eq!(req(&h, path, auth, body, None).await.status(), 403);
    }
    let tl = refusal(req(&h, &deliv, bearer, Some(&over), None).await).await;
    assert!(tl == (413, "request.too_large".into()) && n(&h.1.0) == 0);
    let up = req(&h, sub, bearer, None, Some("norn.live.v1")).await;
    let hit = tokio::time::timeout(Duration::from_secs(5), h.1.1.notified()).await;
    let before = n(&h.1.0);
    let res = req(&h, SCOPED, bearer, Some("{}"), None).await;
    assert!(up.status() == 101 && hit.is_ok() && res.status() == 503 && n(&h.1.0) > before);
    let url = format!("http://localhost:{}/jwks", h.4);
    let local = P::with_reach(P::new(["localhost"]).unwrap(), WebFetchReach::LocalStub);
    let wf = |cap| web_fetch::WebFetcher::new(local.clone().with_caps(cap, 1_000)).unwrap();
    let sha = |text: &str| norn_api::uploads::sha256_hex(text.as_bytes());
    for (cap, want) in [(8, "\"too_large\""), (65_536, "\"untrusted\"")] {
        let reply = web_fetch::answer(&json!(4), Some(&url), Some(&wf(cap)), 9).await;
        let (out, text) = (&reply["result"]["structuredContent"], reply.to_string());
        let ok = out["text"].as_str().map(sha).as_deref() == out["sha256"].as_str();
        assert!(ok && text.contains(want), "{text}");
    }
    let srv = host(config::HostProfile::Standard, false, "dev").await;
    srv.3.1.store(false, Ordering::SeqCst);
    let send = || req(&srv, SCOPED, bearer, Some("{}"), None);
    let (r1, r2, r3, r4, r5) = tokio::join!(send(), send(), send(), send(), send());
    assert!([r1, r2, r3, r4, r5].iter().all(|r| r.status() == 503));
    assert_eq!((n(&srv.3.0), n(&srv.1.0)), (1, 0));
    srv.3.1.store(true, Ordering::SeqCst);
    assert_eq!((send().await.status().as_u16(), n(&srv.3.0)), (503, 1));
    tokio::time::pause();
    tokio::time::advance(gate::COLD_BACKOFF.saturating_add(Duration::from_millis(1))).await;
    tokio::time::resume();
    assert!(send().await.status().as_u16() == 503 && n(&srv.3.0) == 2 && n(&srv.1.0) > 0);
    let cz_h = host(config::HostProfile::CellZero, false, "prod").await;
    let (org, svc, rr) = (config::CELL_ZERO_ORG, "service", "cloud.reconciler");
    let cz = format!("/v1/me?orgId={org}&environmentId=prod");
    let rec = Some((org, svc, rr, "api_key"));
    for (path, claims) in [
        (cz.as_str(), None),
        (cz.as_str(), Some((org, "user", "owner", "password"))),
        (cz.as_str(), Some((org, svc, "cloud.admin", "api_key"))),
        (cz.as_str(), Some(("org_a", svc, rr, "api_key"))),
        ("/v1/me?orgId=org_a&environmentId=prod", rec),
        ("/v1/me", rec),
    ] {
        let auth = claims.map(|(org_id, kind, role, amr)| jwt(org_id, kind, role, amr, 10, 3));
        let got = refusal(req(&cz_h, path, auth.as_deref(), None, None).await).await;
        assert_eq!(got, (403, "authz.denied".into()));
    }
    assert_eq!(n(&cz_h.1.0), 0);
    for (kind, role, amr) in [(svc, rr, "api_key"), ("user", "cloud.viewer", "password")] {
        let (before, auth) = (n(&cz_h.1.0), jwt(org, kind, role, amr, 10, 3));
        let st = req(&cz_h, &cz, Some(&auth), None, None).await.status();
        assert!(st == 503 && n(&cz_h.1.0) > before);
    }
    let bad = host(config::HostProfile::Standard, true, "dev").await;
    let got = refusal(req(&bad, ME_DEV, bearer, None, None).await).await;
    let mb = |path| rt::max_body_bytes("POST", path);
    let sx = |path| rt::scenario_exchange("POST", path);
    assert!(got == (503, "host.unavailable".into()) && (n(&bad.1.0), n(&bad.3.0)) == (0, 0));
    assert_eq!(mb("/v1/optimize"), rt::LARGE_COMPUTE_MAX_BODY_BYTES);
    assert_eq!(mb("/v1/uploads/u:ingest-batch"), actor::MAX_PROVISION_BODY);
    assert_eq!(mb(DELIVER_PATH), actor::MAX_BODY);
    assert!(sx("/v1/mcp") == Ex::McpBody && sx("/v1/scenarios:fork") == Ex::Always);
}
#[test]
fn session_capabilities_crdt_presence_and_ifc_telemetry_invariants() {
    use session::capability::{self as sc, CapabilityDenied as Den};
    use session::frame::{PresenceCursor, SessionAddress as Addr, SessionFrame, SessionKind};
    let addr = Addr::new(SessionKind::Crdt, "org_a", "prod", "doc:1").unwrap();
    let (now, key) = (1_700_000_000_000_u64, addr.actor_key());
    assert_eq!(Addr::parse_actor_key(&key), Ok(addr.clone()));
    assert!(Addr::parse_actor_key("session/crdt/o/e/../x").is_err());
    let s1 = sc::SessionSigner::from_secret("0123456789abcdef0123456789abcdef").unwrap();
    let s2 = sc::SessionSigner::from_secret("fedcba9876543210fedcba9876543210").unwrap();
    let mut pres = session::presence::PresenceMap::default();
    let raw = r#"{"orgId":"org_a","environmentId":"prod","principal":"u1","kind":"crdt","resource":"doc:1","mode":"write","markingClearance":["pii","fin","pii"],"expMs":1700000300000,"jti":"j1"}"#;
    let cap: sc::SessionCapability = serde_json::from_str(raw).unwrap();
    let tok = s1.mint(cap.clone(), now).unwrap();
    let clr = s1.verify(&tok, &addr, now).unwrap().marking_clearance;
    let wrong = Addr::new(SessionKind::Crdt, "org_b", "prod", "doc:1").unwrap();
    let (mut long, ttl) = (cap.clone(), sc::MAX_CAPABILITY_LIFETIME_MS);
    long.exp_ms = now.saturating_add(ttl).saturating_add(1);
    let (sig, mut hyd) = (s1.sign_control(&key, now, b"cmd"), LoroWireDriver::new());
    let vc = |bytes| s1.verify_control(&sig, &key, bytes, now).err();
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
    assert_eq!(clr, vec!["fin", "pii"]);
    let ua = br#"NLR1{"version":1,"ops":[{"peerId":1,"counter":1,"lamport":1,"kind":{"container":"map_set","name":"m","key":"k","value":"v1"}},{"peerId":1,"counter":2,"lamport":2,"kind":{"container":"text_write","name":"t","delete_len":0,"insert":"Hi"}}]}"#;
    let ub = br#"NLR1{"version":1,"ops":[{"peerId":2,"counter":1,"lamport":2,"kind":{"container":"map_set","name":"m","key":"k","value":"v2"}},{"peerId":2,"counter":2,"lamport":3,"kind":{"container":"text_write","name":"t","index":2,"delete_len":0,"insert":"!"}}]}"#;
    let (mut d1, mut d2) = (LoroWireDriver::new(), LoroWireDriver::new());
    assert!(d1.apply_update(ua).is_ok() && d2.apply_update(ub).is_ok());
    let da = d2.diff_since(&d1.encode_state_vector()).unwrap();
    let db = d1.diff_since(&d2.encode_state_vector()).unwrap();
    assert!(d1.apply_update(&da).is_ok() && d2.apply_update(&db).is_ok());
    let (digest, snap) = (d1.canonical_digest(), d1.export_snapshot().unwrap());
    assert!(digest == d2.canonical_digest() && digest.len() == 64);
    assert!(hyd.apply_snapshot(&snap).is_ok() && hyd.canonical_digest() == digest);
    let bad = br#"NLR1{"version":1,"ops":[{"peerId":9,"counter":1,"lamport":9,"kind":{"container":"map_set","name":"m","key":"k","value":"x"}},{"peerId":9,"counter":0,"lamport":10,"kind":{"container":"map_set","name":"m","key":"k","value":"x"}}]}"#;
    assert!(d1.apply_update(bad).is_err() && d1.canonical_digest() == digest);
    let (proj, vai) = (d1.project_canonical_json(), session::frame::valid_action_id);
    assert!(proj == json!({"m": {"k": "v2"}, "t": "Hi!"}) && vai("doc.checkpoint"));
    assert!(!vai("../x") && !vai("a/b"));
    let c: PresenceCursor = serde_json::from_str(r#"{"field":"t","anchor":0,"head":2}"#).unwrap();
    let up = pres.upsert("p1".into(), "u1".into(), Some(c), true, None, (5000, 1000));
    let big = "a".repeat(session::frame::MAX_OP_PAYLOAD_BYTES.saturating_mul(2));
    let wire = format!(r#"{{"type":"op","op_id":"x","payload_b64":"{big}","seq":0}}"#);
    assert!(up.unwrap().1 == Some(1) && pres.remove_principal("u1") == vec!["p1"]);
    assert!(SessionFrame::from_wire_text(&wire).is_err());
    let norn = Arc::new(telemetry::NornEventSink::in_memory());
    let ev = Ev::structural(Kind::CrdtCheckpoint, now, "org_s/prod", "crdt", "doc:sal");
    let ev = ev.with_principal("alice@acme.io").with_metrics(128, 3, 2);
    let sink: Arc<dyn TelemetrySink> = Arc::<telemetry::NornEventSink>::clone(&norn);
    telemetry::CompositeTelemetrySink::new(vec![sink]).emit(ev);
    let ph = telemetry::format_posthog_batch("phc_k", &norn.snapshot()).unwrap();
    let nb = telemetry::format_norn_batch(&norn.snapshot()).unwrap();
    let raw_ids = ["org_s", "doc:sal", "alice@acme.io"];
    assert!(raw_ids.iter().all(|s| !ph.contains(s) && !nb.contains(s)));
    assert!(ph.contains(&telemetry::hash_identifier("principal", "alice@acme.io")));
    assert!(nb.contains("norn.telemetry/1"));
    let sc = |h| actor::cell_key(&actor::scope_of(Some(h)).unwrap());
    assert!(sc(r#"["org_a","dev"]"#) == "org_a/dev" && sc(r#"["org_b","dev"]"#) == "org_b/dev");
    assert!(actor::scope_of(None).is_err() && actor::scope_of(Some(r#"["only"]"#)).is_err());
    assert!(config::HostConfig::default().federation_host.is_none());
    assert!(config::HostConfig::from_env().federation_host.is_none());
    drop(norn_cell_rivet::registry());
}
