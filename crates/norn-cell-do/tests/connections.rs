//! Connector credentials: vault, OAuth + PKCE, single-flight refresh, egress, and routes.
#![cfg(not(target_arch = "wasm32"))]
#![allow(
    clippy::expect_used,
    clippy::unwrap_in_result,
    clippy::too_many_lines,
    reason = "connections integration tests"
)]

use crate::hosted::json_of;
use base64::Engine as _;
use norn_api::authz::{AccessRequest, Authorizer, Operation};
use norn_api::{host::DevHost, refusal::Refusal, scope::CellScope};
use norn_cell::engine::{NativeEngine, SqlEngine as _, SqlValue};
use norn_cell::{HostStore, Model, StoreOptions};
use norn_cell_do::connections::egress::{Egress, EgressError as EE, Lookup, MAX_LOOKUPS, Timeouts};
use norn_cell_do::connections::providers::{self, ClientAuth, Provider};
use norn_cell_do::connections::service::{
    ClientCredentials, ConnError as CE, Connections, STATE_TTL_MS,
};
use norn_cell_do::connections::vault::{
    KeyId, KeyWrap, LocalKeyring, Secret, Vault, VaultError as VE,
};
use norn_cell_do::connections::{Config, MAX_PARKED, MAX_PER_PRINCIPAL, Routes};
use norn_cell_do::principal::PrincipalResolver;
use norn_cell_do::server::{Request, Response};
use sha2::Digest as _;
use std::collections::BTreeMap;
use std::io::{Read as _, Write as _};
use std::net::{IpAddr, TcpListener};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

const SCOPE: &str = "org_demo/dev";
const SQ: &str = "orgId=org_demo&environmentId=dev";
const CP: &str = "/v1/connections/acme.main/credentials";
const SP: &str = "/v1/connections/acme.main/oauth:start";
const KP: &str = "/v1/connections/acme.main/oauth:complete";
const CBP: &str = "/v1/connections/oauth:callback";
const ACC: &str = "access-token-SECRET-0001-wxyz";
const REF: &str = "refresh-token-SECRET-0002";
const NACC: &str = "access-token-ROTATED-0003-abcd";
const NREF: &str = "refresh-token-ROTATED-0004";
const ACME: &str = "acme.main";
const OB: &str = r#"{"provider":"acme"}"#;
const JCT: &str = "content-type: application/json\r\n";

#[rustfmt::skip]
fn bm(e: &[(&str, &str)]) -> BTreeMap<String, String> { e.iter().map(|(k, v)| ((*k).into(), (*v).into())).collect() }
#[rustfmt::skip]
fn kr(cur: &str, ids: &[(&str, u8)]) -> Arc<LocalKeyring> { Arc::new(LocalKeyring::new(cur, ids.iter().map(|(i, f)| ((*i).into(), [*f; 32])).collect()).expect("valid fixture keyring")) }
#[rustfmt::skip]
fn eng(p: &Path) -> NativeEngine { crate::storage::open(p, StoreOptions::default()).expect("open fixture engine") }
#[rustfmt::skip]
fn qp(u: &str, k: &str) -> String { url::Url::parse(u).expect("parse fixture URL").query_pairs().find(|x| x.0 == k).expect("find query parameter").1.into_owned() }
#[rustfmt::skip]
fn rq<'a>(method: &'a str, path: &'a str, query: &'a str, authorization: Option<&'a str>, body: &'a str) -> Request<'a> { Request { method, path, query, authorization, now: 1, body } }
#[rustfmt::skip]
fn chk(r: &Response, st: u16, k: &str, v: &str) { assert_eq!((r.status, json_of(r).get(k).and_then(serde_json::Value::as_str)), (st, Some(v)), "{}", r.body); }
#[rustfmt::skip]
fn hreq(m: &str, u: &str, b: Vec<u8>) -> http::Request<Vec<u8>> { http::Request::builder().method(m).uri(u).body(b).expect("build fixture request") }

#[derive(Debug, Clone)]
struct Seen(String, BTreeMap<String, String>, String);
struct Mock(u16, Arc<Mutex<Vec<Seen>>>);
#[rustfmt::skip]
impl Mock {
    fn start(h: impl Fn(&Seen) -> (u16, String, String) + Send + Sync + 'static) -> Self {
        let l = TcpListener::bind("127.0.0.1:0").expect("bind fixture listener");
        let (port, seen) = (l.local_addr().expect("read listener address").port(), Arc::new(Mutex::new(Vec::new())));
        let (h, rec) = (Arc::new(h), Arc::clone(&seen));
        std::thread::spawn(move || {
            for mut st in l.incoming().flatten() {
                let (h, rec) = (Arc::clone(&h), Arc::clone(&rec));
                std::thread::spawn(move || {
                    let (mut buf, mut tmp) = (Vec::new(), [0u8; 2048]);
                    let end = loop {
                        let Ok(n @ 1..) = st.read(&mut tmp) else { return };
                        buf.extend_from_slice(tmp.get(..n).expect("bytes read fit buffer"));
                        if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") { break i; }
                    };
                    let head = String::from_utf8_lossy(buf.get(..end).expect("request headers fit buffer"));
                    let mut ls = head.split("\r\n");
                    let line = ls.next().unwrap_or("").to_owned();
                    let hs: BTreeMap<String, String> = ls.filter_map(|l| l.split_once(':')).map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().into())).collect();
                    let cl = hs.get("content-length").and_then(|v| v.parse().ok()).unwrap_or(0);
                    let body_start = end.strict_add(4);
                    let body_end = body_start.strict_add(cl);
                    while buf.len() < body_end { let Ok(n @ 1..) = st.read(&mut tmp) else { break }; buf.extend_from_slice(tmp.get(..n).expect("bytes read fit buffer")); }
                    let s = Seen(line, hs, String::from_utf8_lossy(buf.get(body_start..body_end).expect("fixture request includes complete body")).into());
                    rec.lock().expect("lock request log").push(s.clone());
                    let (code, ex, resp) = h(&s);
                    let r = format!("HTTP/1.1 {code} X\r\ncontent-length: {}\r\nconnection: close\r\n{ex}\r\n{resp}", resp.len());
                    let _written = st.write_all(r.as_bytes()).and_then(|()| st.flush());
                });
            }
        });
        Self(port, seen)
    }
    fn seen(&self) -> Vec<Seen> { self.1.lock().expect("lock request log").clone() }
    fn cnt(&self, pfx: &str) -> usize { self.seen().iter().filter(|s| s.0.starts_with(pfx)).count() }
    fn last(&self, pfx: &str) -> String { self.seen().into_iter().rfind(|s| s.0.starts_with(pfx)).expect("find request by prefix").2 }
}

struct Gate(Sender<()>, Mutex<Receiver<()>>);
#[rustfmt::skip]
impl Gate {
    fn new() -> (Self, Receiver<()>, Sender<()>) { let ((t1, r1), (t2, r2)) = (mpsc::channel(), mpsc::channel()); (Self(t1, Mutex::new(r2)), r1, t2) }
    fn hold(&self) { let _notified = self.0.send(()); let _released = self.1.lock().expect("lock fixture gate").recv(); }
}

type LookupCallback = dyn Fn(&str) -> std::io::Result<Vec<IpAddr>> + Send + Sync;
struct FnL(Box<LookupCallback>);
#[rustfmt::skip]
impl std::fmt::Debug for FnL { fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { f.write_str("FnL") } }
#[rustfmt::skip]
impl Lookup for FnL { fn lookup(&self, h: &str, _: u16) -> std::io::Result<Vec<IpAddr>> { (self.0)(h) } }
#[rustfmt::skip]
fn fnl(f: impl Fn(&str) -> std::io::Result<Vec<IpAddr>> + Send + Sync + 'static) -> Arc<dyn Lookup> { Arc::new(FnL(Box::new(f))) }
#[rustfmt::skip]
fn lb_eg() -> Egress { Egress::new(vec!["127.0.0.1".into()], fnl(|h| Err(std::io::Error::other(h)))).with_sleep(|_| {}) }

#[rustfmt::skip]
fn prov(port: u16) -> Provider {
    Provider {
        id: "acme".into(), system: "acme".into(), authorization_url: "https://auth.acme.example/authorize".into(),
        token_url: format!("http://127.0.0.1:{port}/token"), refresh_token_url: None,
        revocation_url: Some(format!("http://127.0.0.1:{port}/revoke")),
        scopes: vec!["read".into()], optional_scopes: vec!["write".into()], scope_separator: " ".into(),
        client_auth: ClientAuth::Post, pkce_required: false, authorization_params: BTreeMap::new(),
        url_parameters: vec![], withheld: None,
    }
}

#[rustfmt::skip]
fn open_cx(p: &Path, eg: Egress, pr: Provider) -> Connections<NativeEngine> {
    let v = Vault::open(eng(p), SCOPE, kr("test-local-v1", &[("test-local-v1", 7)])).expect("open fixture vault");
    let id = pr.id.clone();
    let cc = ClientCredentials { client_id: "client-1".into(), client_secret: Some(Secret::from("client-secret-SECRET-0005".to_owned())) };
    let cb = Some("https://app.norn.example/v1/connections/oauth:callback".into());
    Connections::new(v, eg, BTreeMap::from([(id.clone(), pr)]), BTreeMap::from([(id, cc)]), cb).expect("open fixture connections")
}

struct Cx(Connections<NativeEngine>, tempfile::TempDir, PathBuf);
#[rustfmt::skip]
impl Cx {
    fn with(eg: Egress, pr: Provider) -> Self { let d = crate::storage::directory().expect("create fixture directory"); let p = d.path().join("c.sqlite"); Self(open_cx(&p, eg, pr), d, p) }
    fn open(port: u16) -> Self { Self::with(lb_eg(), prov(port)) }
    fn set(&self, a: &str, r: Option<&str>, exp: Option<u64>) {
        let (rj, ej) = (r.map_or_else(|| "null".into(), |x| format!("\"{x}\"")), exp.map_or_else(|| "null".into(), |x| x.to_string()));
        let s = format!(r#"{{"provider":"acme","accessToken":"{a}","refreshToken":{rj},"expiresAtMs":{ej},"scopes":["read"]}}"#);
        self.0.set("owner", ACME, serde_json::from_str(&s).expect("parse fixture credentials"), 1_000).expect("set fixture credentials");
    }
    fn tok(&self, t: u64) -> Result<Secret, CE> { self.0.access_token("connection:acme.main", ACME, t) }
    fn start(&self, sc: Option<Vec<String>>, t: u64) -> (String, u64, String) {
        let s = self.0.start("owner", ACME, "acme", sc, &BTreeMap::new(), t).expect("start fixture authorization");
        (s.authorize_url, s.expires_at_ms, s.completion_key.expose_str().expect("read completion key").into())
    }
    fn comp(&self, a: &str, cn: &str, st: &str, k: &str, t: u64) -> Result<String, CE> { self.0.complete(a, cn, st, k, &Secret::from("c".to_owned()), t).map(|s| s.state) }
    fn rev(&self, g: bool, t: u64) { self.0.revoke("owner", ACME, g, t).expect("revoke fixture connection"); }
    fn st(&self) -> norn_cell_do::connections::service::Status { self.0.status(ACME).expect("read fixture connection status") }
}

#[rustfmt::skip]
fn tok_srv(calls: &Arc<AtomicUsize>, hook: impl Fn(&Seen) + Send + Sync + 'static) -> Mock {
    let calls = Arc::clone(calls);
    Mock::start(move |s| {
        hook(s);
        if s.0.starts_with("POST /token") {
            calls.fetch_add(1, SeqCst);
            (200, JCT.into(), format!(r#"{{"access_token":"{NACC}","token_type":"bearer","expires_in":3600,"refresh_token":"{NREF}"}}"#))
        } else { (200, String::new(), String::new()) }
    })
}

struct TestAz(bool);
#[rustfmt::skip]
impl Authorizer for TestAz {
    fn authorize(&self, r: &AccessRequest<'_>) -> Result<(), Refusal> {
        let ok = match (&r.operation, r.actor) {
            (Operation::ManageConnection(_), Some(_)) if self.0 => true,
            (Operation::ManageConnection(_) | Operation::RevokeConnectionGrant(_), Some("owner")) => true,
            (Operation::ManageConnection(id), Some("manager")) if id == ACME => true,
            _ => false,
        };
        if ok { Ok(()) } else { Err(norn_api::authz::read_denied()) }
    }
}
struct TestPr;
#[rustfmt::skip]
impl PrincipalResolver for TestPr {
    fn resolve(&self, a: Option<&str>, _: u64) -> Option<String> {
        let t = a?.strip_prefix("Bearer ")?;
        match t { "owner-token" | "owner-token-2" => Some("owner".into()), "viewer-token" => Some("viewer".into()), "manager-token" => Some("manager".into()), _ if t.starts_with("actor-") => Some(t.into()), _ => None }
    }
    fn end_request(&self) {}
}

struct Drv(
    DevHost<NativeEngine>,
    Routes<NativeEngine>,
    Arc<AtomicUsize>,
    tempfile::TempDir,
    PathBuf,
);
#[rustfmt::skip]
impl Drv {
    fn open(port: u16, any_mgr: bool) -> Self {
        let (d, opens) = (crate::storage::directory().expect("create route fixture directory"), Arc::new(AtomicUsize::new(0)));
        let p = d.path().join("c.sqlite");
        let st = HostStore::from_engine(eng(&p), Model::from_definitions(&[], &[]).expect("build fixture model")).expect("build fixture store");
        let sc = CellScope { org_id: "org_demo".into(), environment_id: "dev".into() };
        let h = DevHost::from_store(st, sc, |_| BTreeMap::new()).expect("build fixture host").with_authorizer(TestAz(any_mgr));
        let (p2, o2) = (p.clone(), Arc::clone(&opens));
        let rts = Routes::with_opener(move |_| { o2.fetch_add(1, SeqCst); Ok(open_cx(&p2, lb_eg(), prov(port))) });
        Self(h, rts, opens, d, p)
    }
    fn go(&self, method: &str, path: &str, query: &str, bearer: Option<&str>, body: &str, now: u64) -> Response {
        let authorization = bearer.map(|token| format!("Bearer {token}"));
        self.1.route(&self.0, &TestPr, &rq(method, path, query, authorization.as_deref(), body), now).expect("route fixture request")
    }
    fn start(&self, b: &str, t: u64) -> (String, String) {
        let r = self.go("POST", SP, SQ, Some(b), OB, t);
        assert_eq!(r.status, 200);
        let j = json_of(&r);
        (qp(j.get("authorizeUrl").and_then(serde_json::Value::as_str).expect("read authorization URL"), "state"), j.get("completionKey").and_then(serde_json::Value::as_str).expect("read completion key").into())
    }
    fn cb(&self, st: &str, c: &str, t: u64) -> Response { self.go("GET", CBP, &format!("state={st}&code={c}"), None, "", t) }
    fn comp(&self, cn: &str, b: &str, st: &str, k: &str, t: u64) -> Response {
        self.go("POST", &format!("/v1/connections/{cn}/oauth:complete"), SQ, Some(b), &format!(r#"{{"state":"{st}","completionKey":"{k}"}}"#), t)
    }
}

#[test]
#[rustfmt::skip]
fn vault_and_keyring_laws() {
crate::storage::check_property(|| {
    let directory = crate::storage::directory().unwrap();
    let vault_path = directory.path().join("v.sqlite");
    let k1: Arc<dyn KeyWrap> = kr("prod-eu-v1", &[("prod-eu-v1", 1)]);
    let vault = Vault::open(eng(&vault_path), SCOPE, Arc::clone(&k1)).unwrap();
    vault.put("connection:a", 3, b"hello", 1).unwrap();
    assert_eq!(vault.get("connection:a").unwrap().unwrap().1.expose(), b"hello");
    let (_, mut s) = vault.sealed("connection:a").unwrap().unwrap();
    let o = Vault::open(eng(&vault_path), "org_other/dev", k1).unwrap();
    assert_eq!(vault.open_sealed("connection:b", 3, &s), Err(VE::Integrity));
    assert_eq!(vault.open_sealed("connection:a", 4, &s), Err(VE::Integrity));
    assert_eq!(o.open_sealed("connection:a", 3, &s), Err(VE::Integrity));
    s.ciphertext[0] ^= 1;
    assert_eq!(vault.open_sealed("connection:a", 3, &s), Err(VE::Integrity));
    let w = Vault::open(eng(&vault_path), SCOPE, kr("prod-eu-v1", &[("prod-eu-v1", 2)])).unwrap();
    assert_eq!(w.get("connection:a").err(), Some(VE::Integrity));
    assert!(!std::fs::read(&vault_path).unwrap().windows(5).any(|x| x == b"hello"));

    let p2 = directory.path().join("r.sqlite");
    let open = |k| Vault::open(eng(&p2), SCOPE, k).unwrap();
    let v1 = open(kr("prod-eu-v1", &[("prod-eu-v1", 1)]));
    v1.put("connection:a", 1, b"credential", 1).unwrap();
    let before = v1.sealed("connection:a").unwrap().unwrap();
    assert_eq!(v1.dek_key_ids().unwrap(), [(1, "prod-eu-v1".into())]);
    drop(v1);
    let both = open(kr("prod-eu-v2", &[("prod-eu-v2", 2), ("prod-eu-v1", 1)]));
    assert_eq!((both.rewrap().unwrap(), both.rewrap().unwrap()), (1, 0));
    assert_eq!(both.dek_key_ids().unwrap(), [(1, "prod-eu-v2".into())]);
    assert_eq!(both.sealed("connection:a").unwrap().unwrap(), before);
    drop(both);
    assert_eq!(open(kr("prod-eu-v2", &[("prod-eu-v2", 2)])).get("connection:a").unwrap().unwrap().1.expose(), b"credential");
    assert_eq!(open(kr("prod-eu-v1", &[("prod-eu-v1", 1)])).get("connection:a").err(), Some(VE::UnknownKey("prod-eu-v2".into())));

    assert!(KeyId::parse("prod-eu-v3").is_ok());
    assert!("prod-eu prod-eu-v0 prod-eu-3 Prod-eu-v1 prod-eu-west-v1 prod--v1".split(' ').chain([""]).all(|b| KeyId::parse(b).is_err()));
    for bad in ["prod-us-v1", "staging-eu-v1"] {
        let m = BTreeMap::from([("prod-eu-v2".into(), [1; 32]), (bad.into(), [2; 32])]);
        assert!(matches!(LocalKeyring::new("prod-eu-v2", m), Err(VE::Config(_))));
    }
    let dev = BTreeMap::from([("prod-eu-v1".into(), *b"norn-dev-insecure-vault-kek-v1!!")]);
    assert!(matches!(LocalKeyring::new("prod-eu-v1", dev), Err(VE::Config(w)) if w.contains("development key")));

    let b64 = |b: u8| base64::engine::general_purpose::STANDARD.encode([b; 32]);
    let (key, old_k) = (b64(9), b64(8));
    let (kv, idv, pv) = (concat!("NORN_", "VAULT_KEK"), concat!("NORN_", "VAULT_KEK_ID"), concat!("NORN_", "VAULT_KEKS_PREVIOUS"));
    let prev = format!("prod-eu-v1={old_k}");
    let fv = |e: &[(&str, &str)], dev| LocalKeyring::from_vars(&bm(e), dev);
    let ring = fv(&[(kv, &key), (idv, "prod-eu-v2"), (pv, &prev)], false).unwrap().unwrap();
    assert_eq!((ring.current(), ring.ids()), ("prod-eu-v2", vec!["prod-eu-v1", "prod-eu-v2"]));
    let dbg = format!("{ring:?}");
    assert!(!dbg.contains(&key) && !dbg.contains("9, 9, 9"));
    assert_eq!(format!("{:?}", Secret::from(ACC.to_owned())), "[redacted]");
    assert!(fv(&[], false).unwrap().is_none() && fv(&[(kv, &key)], false).is_err());
    assert!(fv(&[(kv, "dev-insecure")], false).is_err() && fv(&[(kv, "dev-insecure")], true).unwrap().is_some());
    assert!(!fv(&[(kv, "bm90LWEta2V5"), (idv, "prod-eu-v1")], false).unwrap_err().to_string().contains("bm90LWEta2V5"));

    let calls = Arc::new(AtomicUsize::new(0));
    let srv = tok_srv(&calls, |_| {});
    let c = Cx::open(srv.0);
    c.set(ACC, Some(REF), Some(2_000));
    eng(&c.2).execute(r#"UPDATE "_norn_connection" SET "params" = ?1 WHERE "id" = 'acme.main'"#, &[SqlValue::Text(r#"{"shopSubdomain":"evil"}"#.into())]).unwrap();
    assert_eq!((c.tok(10_000).err(), calls.load(SeqCst)), (Some(CE::Vault(VE::Integrity)), 0));
});
}

#[test]
#[rustfmt::skip]
fn egress_ssrf_redirects_and_bounds() {
crate::storage::run_property(|sample| {
    let internal = Mock::start(|_| (200, String::new(), "internal".into()));
    let n = Arc::new(AtomicUsize::new(0));
    let n2 = Arc::clone(&n);
    let ms = Duration::from_millis;
    let to = Timeouts { connect: ms(300), ..Timeouts::default() };
    let lu = fnl(move |_| Ok(vec![IpAddr::from(if n2.fetch_add(1, SeqCst) == 0 { [192, 0, 2, 10] } else { [127, 0, 0, 1] })]));
    let eg = Egress::with_timeouts(vec![], lu, to).with_sleep(|_| {});
    let u = format!("https://rebind.example.com:{}/{sample}", internal.0);
    assert!(matches!(eg.send(hreq("POST", &u, vec![1])), Err(EE::Transport(_))));
    assert!(matches!(eg.send(hreq("POST", &u, vec![1])), Err(EE::Forbidden(w)) if w.contains("127.0.0.1")));
    assert_eq!((n.load(SeqCst), internal.seen().len()), (2, 0));

    let n0 = Arc::new(AtomicUsize::new(0));
    let n0c = Arc::clone(&n0);
    let eg0 = Egress::new(vec![], fnl(move |_| { n0c.fetch_add(1, SeqCst); Ok(vec![IpAddr::from([127, 0, 0, 1])]) }));
    let bad_u = "https://169.254.169.254/latest/meta-data https://10.0.0.1/ https://100.64.0.1/ \
        https://[fd00::1]/ https://[::ffff:127.0.0.1]/ https://localhost/ https://metadata/ \
        http://api.example.com/ https://user:pw@api.example.com/";
    assert!(bad_u.split(' ').all(|x| matches!(eg0.send(hreq("POST", x, vec![1])), Err(EE::Forbidden(_)))));
    assert_eq!(n0.load(SeqCst), 0);

    let tgt = Mock::start(|_| (200, String::new(), "landed".into()));
    let tp = tgt.0;
    let orig = Mock::start(move |s| {
        let (st, loc) = if s.0.contains("/away") { (302, format!("http://127.0.0.1:{tp}/landing")) }
            else if s.0.contains("/here") { (307, "/after".into()) }
            else if s.0.contains("/internal") { (302, "http://10.1.2.3/".into()) }
            else if s.0.contains("/see-other") { (303, format!("http://127.0.0.1:{tp}/got")) }
            else if s.0.contains("/308") { (308, format!("http://127.0.0.1:{tp}/x")) }
            else { return (200, String::new(), "same".into()); };
        (st, format!("location: {loc}\r\n"), String::new())
    });
    let lb = lb_eg();
    let mk = |m: &str, p: &str| {
        let mut b = http::Request::builder().method(m).uri(format!("http://127.0.0.1:{}{p}", orig.0));
        let auth = format!("Bearer {ACC}");
        for (k, v) in [("authorization", auth.as_str()), ("x-shopify-access-token", REF), ("cookie", "session=SECRET"), ("accept", "application/json"), ("content-type", "application/json"), ("x-request-id", "req-1")] {
            b = b.header(k, v);
        }
        b.body(if m == "POST" { b"{}".to_vec() } else { vec![] }).unwrap()
    };
    assert_eq!(lb.send(mk("GET", "/away")).unwrap().body(), b"landed");
    let landed = tgt.seen().pop().unwrap();
    assert!("authorization x-shopify-access-token cookie".split(' ').all(|h| !landed.1.contains_key(h)));
    assert_eq!((landed.1["accept"].as_str(), landed.1["x-request-id"].as_str()), ("application/json", "req-1"));
    lb.send(mk("GET", "/here")).unwrap();
    let after = orig.seen().pop().unwrap();
    assert!(after.0.contains("/after") && after.1["authorization"] == format!("Bearer {ACC}"));
    lb.send(mk("POST", "/see-other")).unwrap();
    let got = tgt.seen().pop().unwrap();
    assert!(got.0.starts_with("GET /got") && got.2.is_empty() && !got.1.contains_key("content-type") && !got.1.contains_key("authorization"));
    assert!(matches!(lb.send(mk("GET", "/internal")), Err(EE::Forbidden(_))));
    let nt = tgt.seen().len();
    assert!(matches!(lb.send(mk("POST", "/308")), Err(EE::Redirect(_))) && tgt.seen().len() == nt);

    let (kv, dv, rv) = (norn_cell_do::connections::vault::KEK_VAR, norn_cell_do::connections::vault::DEV_KEK_VALUE, norn_cell_do::connections::REDIRECT_URL_VAR);
    let bp = Config::from_vars(&bm(&[(kv, dv), ("NORN_EGRESS_PROXY", "http://proxy.example:3128")]), true).err().unwrap();
    assert!(bp.contains("NORN_EGRESS_PROXY") && bp.contains("not supported"));
    assert!(Config::from_vars(&bm(&[(kv, dv), (rv, "not-a-url")]), true).is_err());

    let quick = Timeouts { connect: ms(300), resolve: ms(200), total: ms(600) };
    let (gate, hit, rel) = Gate::new();
    let t0 = Instant::now();
    let slow = Egress::with_timeouts(vec![], fnl(move |_| { gate.hold(); Ok(vec![IpAddr::from([192, 0, 2, 10])]) }), quick).with_sleep(|_| {});
    let res = slow.send(hreq("GET", "https://slow.example.com/", vec![]));
    drop(rel);
    hit.recv_timeout(Duration::from_secs(2)).unwrap();
    assert!(matches!(res, Err(EE::Unresolved(_))) && t0.elapsed() < Duration::from_secs(2));

    let (gate, hit, rel) = Gate::new();
    let hung = Mock::start(move |_| { gate.hold(); (200, String::new(), String::new()) });
    let t0 = Instant::now();
    let eg_d = Egress::with_timeouts(vec!["127.0.0.1".into()], fnl(|h| Err(std::io::Error::other(h))), quick).with_sleep(|_| {});
    let late = eg_d.send(hreq("GET", &format!("http://127.0.0.1:{}/", hung.0), vec![]));
    drop(rel);
    hit.recv_timeout(Duration::from_secs(2)).unwrap();
    assert!(matches!(late, Err(EE::Deadline)) && t0.elapsed() < Duration::from_secs(2));

    let hang = Arc::new((Mutex::new(false), Condvar::new(), AtomicUsize::new(0)));
    let h2 = Arc::clone(&hang);
    static SLEEPS: AtomicUsize = AtomicUsize::new(0);
    let to_h = Timeouts { connect: ms(100), resolve: ms(20), total: ms(500) };
    let eg_h = Egress::with_timeouts(vec![], fnl(move |_| {
        h2.2.fetch_add(1, SeqCst);
        let mut g = h2.0.lock().unwrap();
        while !*g { g = h2.1.wait(g).unwrap(); }
        Err(std::io::Error::other("closed"))
    }), to_h).with_sleep(|_| { SLEEPS.fetch_add(1, SeqCst); });
    let mut busy = 0;
    for _ in 0..(MAX_LOOKUPS + 8) {
        match eg_h.send(hreq("GET", "https://hangs.example.com/", vec![])) {
            Err(EE::Unresolved(_)) => {}
            Err(EE::Transport("resolver_busy")) => busy += 1,
            o => panic!("{o:?}"),
        }
    }
    assert_eq!((hang.2.load(SeqCst), eg_h.outstanding_lookups(), busy, SLEEPS.load(SeqCst)), (MAX_LOOKUPS, MAX_LOOKUPS, 8, 0));
    *hang.0.lock().unwrap() = true;
    hang.1.notify_all();
    let t0 = Instant::now();
    while eg_h.outstanding_lookups() > 0 { assert!(t0.elapsed() < Duration::from_secs(5)); std::thread::yield_now(); }
    assert!(matches!(eg_h.send(hreq("GET", "https://hangs.example.com/", vec![])), Err(EE::Unresolved(_))) && hang.2.load(SeqCst) == MAX_LOOKUPS + 1);
});
}

#[test]
#[rustfmt::skip]
fn oauth_refresh_pkce_and_races() {
crate::storage::check_property(|| {
    let calls = Arc::new(AtomicUsize::new(0));
    let (gate, hit, rel) = Gate::new();
    let srv = tok_srv(&calls, move |_| gate.hold());
    let c = Cx::open(srv.0);
    c.set(ACC, Some(REF), Some(2_000));
    let bar = std::sync::Barrier::new(17);
    let toks: Vec<_> = std::thread::scope(|s| {
        let hs: Vec<_> = (0..16).map(|_| s.spawn(|| { bar.wait(); c.tok(10_000) })).collect();
        bar.wait();
        hit.recv_timeout(Duration::from_secs(5)).unwrap();
        drop(rel);
        hs.into_iter().map(|h| h.join().unwrap()).collect()
    });
    assert!(calls.load(SeqCst) == 1 && toks.iter().all(|t| t.as_ref().unwrap().expose() == NACC.as_bytes()));
    let fb = srv.last("POST /token");
    assert!(fb.contains("grant_type=refresh_token") && fb.contains(REF));
    let tr = c.0.audit_trail(ACME).unwrap();
    let cnt = |ev| tr.iter().filter(|(_, e, ..)| e == ev).count();
    assert_eq!((cnt("credential.refresh"), cnt("credential.use"), c.st().last4.as_deref()), (1, 16, Some("abcd")));
    c.tok(3_610_000).unwrap();
    assert!(srv.last("POST /token").contains(NREF));

    for rev in [true, false] {
        let att = Arc::new(AtomicUsize::new(0));
        let att2 = Arc::clone(&att);
        let srv = Mock::start(move |_| {
            let f = att2.fetch_add(1, SeqCst) == 0;
            if rev { (400, JCT.into(), r#"{"error":"invalid_grant","error_description":"revoked"}"#.into()) }
            else if f { (502, "content-type: text/html\r\n".into(), "<html>502</html>".into()) }
            else { (200, JCT.into(), format!(r#"{{"access_token":"{NACC}","token_type":"Bearer","expires_in":3600,"refresh_token":"{NREF}"}}"#)) }
        });
        let c = Cx::open(srv.0);
        c.set(ACC, Some(REF), Some(2_000));
        let (err, st) = (c.tok(10_000).unwrap_err(), c.st());
        if rev {
            assert_eq!((err, st.state.as_str(), st.usage.last_error.as_deref()), (CE::ReconnectNeeded, "reconnect_needed", Some("invalid_grant")));
            let n = srv.seen().len();
            assert_eq!((c.tok(20_000).err(), srv.seen().len()), (Some(CE::ReconnectNeeded), n));
        } else {
            assert_eq!((err, st.state.as_str(), st.usage.last_error.as_deref()), (CE::Provider("unreadable_token_response"), "connected", Some("unreadable_token_response")));
            assert_eq!((c.tok(10_001).err(), att.load(SeqCst)), (Some(CE::Provider("refresh_backoff")), 1));
            assert_eq!(c.tok(20_000).unwrap().expose(), NACC.as_bytes());
            assert_eq!((c.st().state.as_str(), c.st().usage.last_error, att.load(SeqCst)), ("connected", None, 2));
        }
    }

    assert!(log::STATIC_MAX_LEVEL <= log::LevelFilter::Info);
    let bad_b = r#"{"error":"<script>EVIL-CODE</script>","error_description":"PROVIDER-SECRET-TEXT"}"#;
    let srv = Mock::start(move |_| (400, JCT.into(), bad_b.into()));
    let c = Cx::open(srv.0);
    c.set(ACC, Some(REF), Some(2_000));
    assert_eq!(c.tok(10_000).err(), Some(CE::Provider("provider_error")));
    let st = c.st();
    let (u, _, k) = c.start(None, 20_000);
    let refu = c.comp("owner", ACME, &qp(&u, "state"), &k, 21_000).unwrap_err();
    assert_eq!((st.usage.last_error.as_deref(), &refu), (Some("provider_error"), &CE::Provider("provider_error")));
    let txt = format!("{st:?}{:?}{refu}{refu:?}", c.0.audit_trail(ACME).unwrap());
    assert!("EVIL script PROVIDER-SECRET-TEXT".split(' ').all(|b| !txt.contains(b)));

    let calls = Arc::new(AtomicUsize::new(0));
    let srv = tok_srv(&calls, |_| {});
    let c = Cx::open(srv.0);
    let (u, exp, k) = c.start(None, 1_000);
    assert_eq!((exp, qp(&u, "code_challenge_method").as_str()), (601_000, "S256"));
    let (ch1, st1) = (qp(&u, "code_challenge"), qp(&u, "state"));
    for (a, cn, pk) in [("intruder", ACME, k.as_str()), ("owner", ACME, "other"), ("owner", "acme.other", &k)] {
        assert_eq!(c.comp(a, cn, &st1, pk, 2_000).err(), Some(CE::BadState));
    }
    assert_eq!((calls.load(SeqCst), c.comp("owner", ACME, &st1, &k, 2_000).unwrap().as_str()), (0, "connected"));
    assert_eq!(c.comp("owner", ACME, &st1, &k, 2_000).err(), Some(CE::BadState));
    let (ul, _, kl) = c.start(None, 1_000);
    assert_eq!(c.comp("owner", ACME, &qp(&ul, "state"), &kl, 601_000).err(), Some(CE::BadState));
    let (u2, _, k2) = c.start(Some(vec!["read".into(), "write".into()]), 5_000);
    let (st2, ch2) = (qp(&u2, "state"), qp(&u2, "code_challenge"));
    assert!(ch1 != ch2 && c.comp("owner", ACME, &st2, &k2, 6_000).unwrap() == "connected");
    let ver = srv.last("POST /token").split('&').find_map(|kv| kv.strip_prefix("code_verifier=")).unwrap().to_owned();
    assert_eq!(base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(sha2::Sha256::digest(ver.as_bytes())), ch2);
    assert_eq!(c.comp("owner", ACME, &st2, &k2, 6_000).err(), Some(CE::BadState));
    assert!(matches!(c.0.start("owner", ACME, "acme", Some(vec!["admin".into()]), &BTreeMap::new(), 7_000), Err(CE::Invalid(_))));

    for redir in [true, false] {
        let thief = Mock::start(|_| (200, String::new(), "{}".into()));
        let tp = thief.0;
        let srv = if redir { Mock::start(move |_| (307, format!("location: http://127.0.0.1:{tp}/steal\r\n"), String::new())) } else { tok_srv(&Arc::new(AtomicUsize::new(0)), |_| {}) };
        let cx = if redir { Cx::open(srv.0) } else {
            let mut pr = prov(srv.0);
            pr.token_url = format!("http://plain.acme.test:{}/token", srv.0);
            pr.revocation_url = Some(format!("http://plain.acme.test:{}/revoke", srv.0));
            let eg = Egress::new(vec!["plain.acme.test".into()], fnl(|_| Ok(vec![IpAddr::from([127, 0, 0, 1])]))).with_sleep(|_| {});
            assert_eq!(eg.send(hreq("GET", &format!("http://plain.acme.test:{}/ping", srv.0), vec![])).unwrap().status(), 200);
            Cx::with(eg, pr)
        };
        let (u, _, k) = cx.start(None, 1_000);
        let e1 = cx.comp("owner", ACME, &qp(&u, "state"), &k, 2_000);
        cx.set(ACC, Some(REF), Some(2_000));
        let (e2, err_st) = (cx.tok(10_000), cx.st().usage.last_error);
        cx.rev(true, 20_000);
        let last = cx.0.audit_trail(ACME).unwrap().pop().unwrap();
        if redir {
            assert!(matches!(e1, Err(CE::Egress(EE::Redirect(_)))) && matches!(e2, Err(CE::Egress(EE::Redirect(_)))));
            assert_eq!((err_st.as_deref(), last.3.as_deref(), thief.seen().len(), srv.seen().len()), (Some("egress_redirect"), Some("egress_redirect"), 0, 3));
        } else {
            assert!(matches!(e1, Err(CE::Egress(EE::Forbidden(_)))) && matches!(e2, Err(CE::Egress(EE::Forbidden(_)))));
            assert_eq!((last.3.as_deref(), srv.seen().len()), (Some("egress_forbidden"), 1));
        }
    }

    let (gate, hit, rel) = Gate::new();
    let calls = Arc::new(AtomicUsize::new(0));
    let srv = tok_srv(&calls, move |s| if s.0.starts_with("POST /token") { gate.hold(); });
    let c = Cx::open(srv.0);
    c.set(ACC, Some(REF), Some(2_000));
    let repl = "access-token-REPLACED-0009-rplc";
    let stale = std::thread::scope(|s| {
        let h = s.spawn(|| c.tok(10_000));
        hit.recv_timeout(Duration::from_secs(5)).unwrap();
        c.rev(false, 10_100);
        c.set(repl, None, None);
        drop(rel);
        h.join().unwrap()
    });
    assert_eq!((calls.load(SeqCst), stale.err(), c.st().last4.as_deref()), (1, Some(CE::Conflict), Some("rplc")));
    assert_eq!(c.tok(20_000).unwrap().expose(), repl.as_bytes());

    let (gate, hit, rel) = Gate::new();
    let calls = Arc::new(AtomicUsize::new(0));
    let srv = tok_srv(&calls, move |_| gate.hold());
    let c = Cx::open(srv.0);
    let (u1, _, k1) = c.start(None, 1_000);
    c.rev(false, 1_100);
    assert_eq!(c.comp("owner", ACME, &qp(&u1, "state"), &k1, 1_200).err(), Some(CE::BadState));
    let (u2, _, k2) = c.start(None, 2_000);
    c.set(ACC, Some(REF), None);
    assert_eq!((c.comp("owner", ACME, &qp(&u2, "state"), &k2, 2_200).err(), calls.load(SeqCst)), (Some(CE::BadState), 0));
    let (u3, _, k3) = c.start(None, 3_000);
    let s3 = qp(&u3, "state");
    let comp = std::thread::scope(|s| {
        let h = s.spawn(|| c.comp("owner", ACME, &s3, &k3, 3_100));
        hit.recv_timeout(Duration::from_secs(5)).unwrap();
        c.rev(false, 3_200);
        drop(rel);
        h.join().unwrap()
    });
    assert_eq!((calls.load(SeqCst), comp.err(), c.st().state.as_str()), (1, Some(CE::Conflict), "not_connected"));

    let (gate, hit, rel) = Gate::new();
    let srv = tok_srv(&Arc::new(AtomicUsize::new(0)), move |_| gate.hold());
    let c = Cx::open(srv.0);
    c.set(ACC, Some(REF), None);
    std::thread::scope(|s| {
        let h = s.spawn(|| c.rev(true, 5_000));
        hit.recv_timeout(Duration::from_secs(5)).unwrap();
        c.set("access-token-REPLACED-0010-next", None, None);
        drop(rel);
        h.join().unwrap();
    });
    let (st, rb) = (c.st(), srv.last("POST /revoke"));
    assert_eq!((st.state.as_str(), st.last4.as_deref()), ("connected", Some("next")));
    assert!(rb.contains(REF) && !rb.contains("REPLACED"));
});
}

#[test]
#[rustfmt::skip]
fn providers_routes_authz_handoffs_and_debug() {
crate::storage::check_property(|| {
    let mut reg = providers::load().unwrap();
    assert_eq!(reg.keys().map(String::as_str).collect::<Vec<_>>(), ["github", "google.gmail", "shopify"]);
    let shop = reg.remove("shopify").unwrap();
    assert!(shop.withheld.as_deref().unwrap().contains("not supported yet") && shop.scope_separator == ",");
    assert!(reg["github"].withheld.is_none() && reg["google.gmail"].withheld.is_none());
    assert!("evil.com/x a@b UPPER -x".split(' ').chain([""]).all(|b| shop.fill(&shop.token_url, &bm(&[("shopSubdomain", b)])).is_err()));
    assert_eq!(reg["google.gmail"].revocation_url.as_deref(), Some("https://oauth2.googleapis.com/revoke"));
    assert_eq!((reg["google.gmail"].authorization_params["access_type"].as_str(), reg["github"].scopes.as_slice()), ("offline", &["read:user".into(), "repo".into()][..]));
    assert!(prov(1).fill("https://api.acme.example/v1", &bm(&[("undeclared", "abc")])).is_err());
    assert!(prov(1).fill("https://api.acme.example/v1/}", &BTreeMap::new()).is_err());
    let cs = Cx::with(lb_eg(), shop);
    let pm = bm(&[("shopSubdomain", "acme")]);
    assert!(matches!(cs.0.start("owner", "shop", "shopify", None, &pm, 1_000), Err(CE::Unsupported(w)) if w.contains("not supported yet")));
    let sj = format!(r#"{{"provider":"shopify","accessToken":"{ACC}","params":{{"shopSubdomain":"acme"}}}}"#);
    assert!(matches!(cs.0.set("owner", "shop", serde_json::from_str(&sj).unwrap(), 1_000), Err(CE::Unsupported(_))));
    assert_eq!(cs.0.status("shop").unwrap().state, "not_connected");

    let srv = tok_srv(&Arc::new(AtomicUsize::new(0)), |_| {});
    let drv = Drv::open(srv.0, false);
    let body = format!(r#"{{"provider":"acme","accessToken":"{ACC}","refreshToken":"{REF}","scopes":["read"]}}"#);
    let out = norn_cell_do::server::outside::<NativeEngine>(&rq("PUT", CP, SQ, None, ""));
    let ow = Some("owner-token");
    for (w, q) in [(Some("viewer-token"), SQ), (None, SQ), (ow, "orgId=org_x&environmentId=dev")] {
        let r = drv.go("PUT", CP, q, w, &body, 1_000);
        assert_eq!((r.status, &r.body), (out.status, &out.body));
    }
    assert_eq!(drv.2.load(SeqCst), 0);
    let r = drv.go("PUT", CP, SQ, ow, &body, 1_000);
    assert_eq!((drv.2.load(SeqCst), json_of(&r)["last4"].as_str()), (1, Some("wxyz")));
    chk(&r, 200, "state", "connected");
    assert_eq!(drv.go("GET", CP, SQ, ow, "", 1_000).status, 200);
    let st_r = drv.go("POST", SP, SQ, ow, OB, 1_000);
    let (sd, ck) = (format!("{st_r:?}"), json_of(&st_r)["completionKey"].as_str().unwrap().to_owned());
    assert!(st_r.status == 200 && sd.contains("200") && !sd.contains(&ck) && !sd.contains("completionKey"));
    assert_eq!(drv.go("GET", CP, SQ, Some("viewer-token"), "", 1_000).status, out.status);
    assert_eq!(drv.go("PUT", CP, SQ, ow, r#"{"provider":"acme","accessToken":"x","unknown":1}"#, 1_000).status, 400);
    let bytes = std::fs::read(&drv.4).unwrap();
    assert!([ACC, REF].iter().all(|s| !bytes.windows(s.len()).any(|w| w == s.as_bytes())));
    let del_q = format!("{SQ}&revokeGrant=true");
    chk(&drv.go("DELETE", CP, &del_q, ow, "", 1_000), 200, "state", "not_connected");
    assert!(srv.cnt("POST /revoke") == 1 && srv.last("POST /revoke").contains("token_type_hint=refresh_token"));
    let c = drv.1.connections().unwrap();
    let tr = c.audit_trail(ACME).unwrap();
    assert_eq!(tr.iter().map(|(_, e, ..)| e.as_str()).collect::<Vec<_>>(), ["credential.set", "oauth.start", "credential.revoke", "credential.provider_revoke"]);
    assert_eq!(tr[3].3.as_deref(), Some("provider_revoked"));
    let printed = format!("{}{tr:?}{:?}", r.body, c.status(ACME));
    assert!([ACC, REF, "client-secret-SECRET-0005", "SECRET"].iter().all(|s| !printed.contains(s)));

    assert_eq!(drv.go("PUT", CP, SQ, ow, &body, 1_000).status, 200);
    chk(&drv.go("DELETE", CP, &del_q, Some("manager-token"), "", 1_000), 403, "code", "connection.grant_forbidden");
    chk(&drv.go("GET", CP, SQ, Some("manager-token"), "", 1_000), 200, "state", "connected");
    for (b, sfx, tot) in [("manager-token", "", 1), ("manager-token", "&revokeGrant=false", 1), ("owner-token", "", 1), ("owner-token", "&revokeGrant=false", 1), ("owner-token", "&revokeGrant=true", 2)] {
        chk(&drv.go("DELETE", CP, &format!("{SQ}{sfx}"), Some(b), "", 1_000), 200, "state", "not_connected");
        assert_eq!(srv.cnt("POST /revoke"), tot);
        if tot == 1 { assert_eq!(drv.go("PUT", CP, SQ, ow, &body, 1_000).status, 200); }
    }
    assert_eq!((drv.go("DELETE", CP, &format!("{SQ}&revokeGrant=yes"), ow, "", 1_000).status, srv.cnt("POST /revoke")), (400, 2));
    let rd = format!("{:?}", rq("GET", CBP, "state=STATE-SECRET&code=CODE-SECRET", Some("Bearer TOKEN-SECRET"), r#"{"accessToken":"BODY-SECRET"}"#));
    assert!(rd.contains(CBP) && "STATE-SECRET CODE-SECRET TOKEN-SECRET BODY-SECRET".split(' ').all(|s| !rd.contains(s)));
    let vd = format!("{:?}", norn_cell_do::connections::SecretVars(bm(&[("NORN_OAUTH_ACME_CLIENT_SECRET", "VAR-SECRET")])));
    assert!(vd.contains("NORN_OAUTH_ACME_CLIENT_SECRET") && !vd.contains("VAR-SECRET"));

    use norn_cell_do::analytics;
    use norn_cell_do::policy::{DEMO_GRANTS, ReadPolicy};
    use norn_cell_do::principal::{DEMO_FIXTURES, FixturePrincipals};
    let d2 = crate::storage::directory().unwrap();
    let p2 = d2.path().join("a.sqlite");
    let sc = analytics::analytics_scope();
    let op = analytics::provision(eng(&p2), &sc).unwrap();
    let pol = ReadPolicy::compile(op.store.model().object_types(), &sc, &DEMO_GRANTS).unwrap();
    let pr = FixturePrincipals::new(DEMO_FIXTURES, pol.caller());
    let h2 = DevHost::from_store(op.store, sc, |c| c.payload.clone()).unwrap().with_authorizer(pol);
    let o2 = Arc::new(AtomicUsize::new(0));
    let (p2c, o2c, port) = (p2, Arc::clone(&o2), srv.0);
    let r2 = Routes::with_opener(move |_| { o2c.fetch_add(1, SeqCst); Ok(open_cx(&p2c, lb_eg(), prov(port))) });
    let aq = "orgId=org_demo&environmentId=analytics";
    for a in [Some("Bearer fixture:guest@demo"), None, Some("Bearer fixture:nobody@demo")] {
        for (m, rt, b) in [("GET", CP, ""), ("DELETE", CP, ""), ("POST", SP, OB), ("POST", KP, r#"{"state":"x","completionKey":"y"}"#)] {
            let req = rq(m, rt, aq, a, b);
            let (r, o) = (r2.route(&h2, &pr, &req, 1_000).unwrap(), norn_cell_do::server::outside::<NativeEngine>(&req));
            assert_eq!((r.status, &r.body), (o.status, &o.body));
        }
    }
    assert_eq!(r2.route(&h2, &pr, &rq("GET", CBP, "state=abc&code=def", None, ""), 1_000).unwrap().status, 400);
    assert!(r2.handoffs().is_empty(1_000) && o2.load(SeqCst) == 0 && !r2.vault_opened());
    assert_eq!((r2.route(&h2, &pr, &rq("GET", CP, aq, Some("Bearer fixture:admin@demo"), ""), 1_000).unwrap().status, o2.load(SeqCst)), (200, 1));

    let d3 = Drv::open(port, false);
    let att = Arc::new(AtomicUsize::new(0));
    let (att2, p3c) = (Arc::clone(&att), d3.4.clone());
    let flaky = Routes::with_opener(move |_| if att2.fetch_add(1, SeqCst) == 0 { Err("busy".into()) } else { Ok(open_cx(&p3c, lb_eg(), prov(port))) });
    let r_get = rq("GET", CP, SQ, Some("Bearer owner-token"), "");
    let r1 = flaky.route(&d3.0, &TestPr, &r_get, 1_000).unwrap();
    assert!(r1.status == 503 && r1.body.contains("connection.unavailable") && !flaky.vault_opened() && flaky.connections().is_none());
    assert!(flaky.route(&d3.0, &TestPr, &r_get, 2_000).unwrap().status == 200 && flaky.vault_opened() && flaky.connections().is_some());
    assert_eq!((flaky.route(&d3.0, &TestPr, &r_get, 3_000).unwrap().status, att.load(SeqCst)), (200, 2));

    let c4 = Arc::new(AtomicUsize::new(0));
    let s4 = tok_srv(&c4, |_| {});
    let d4 = Drv::open(s4.0, false);
    let bad = |r: Response| chk(&r, 400, "code", "connection.oauth_state");
    (0..MAX_PARKED * 4).for_each(|i| bad(d4.cb(&format!("unknown-{i}"), "c", 1_000)));
    assert!(d4.1.handoffs().is_empty(1_000));
    let (st, key) = d4.start("owner-token", 1_000);
    assert_eq!(d4.cb(&st, "the-code", 1_100).status, 200);
    for (cn, b, pk) in [(ACME, "owner-token", "a-guessed-key"), (ACME, "owner-token-2", "a-guessed-key"), ("acme.other", "owner-token", key.as_str()), ("acme.other", "owner-token-2", key.as_str()), (ACME, "manager-token", key.as_str())] {
        bad(d4.comp(cn, b, &st, pk, 1_200));
        assert_eq!((c4.load(SeqCst), d4.1.handoffs().len(1_200)), (0, 1));
    }
    assert_eq!(d4.go("POST", KP, SQ, Some("owner-token-2"), &format!(r#"{{"state":"{st}"}}"#), 1_200).status, 400);
    chk(&d4.comp(ACME, "owner-token", &st, &key, 1_300), 200, "state", "connected");
    assert!(c4.load(SeqCst) == 1 && d4.1.connections().unwrap().audit_trail(ACME).unwrap().iter().any(|(_, e, ..)| e == "oauth.connected"));
    bad(d4.comp(ACME, "owner-token", &st, &key, 1_400));
    let flows: Vec<_> = (0..MAX_PER_PRINCIPAL + 3).map(|i| d4.start("owner-token", 2_000 + u64::try_from(i).unwrap())).collect();
    assert_eq!(d4.1.handoffs().len(2_100), MAX_PER_PRINCIPAL);
    bad(d4.cb(&flows[0].0, "late", 2_100));
    let newest = &flows.last().unwrap().0;
    assert_eq!(d4.cb(newest, "fresh", 2_100).status, 200);
    bad(d4.cb(newest, "again", 2_000 + 600_050));
    assert!(d4.1.handoffs().is_empty(2_000 + 600_050));

    let d5 = Drv::open(port, true);
    let pending = || {
        let e = eng(&d5.4);
        let cnt = |sql: &str| match e.query(sql, &[]).unwrap()[0][0] { SqlValue::Integer(n) => n, SqlValue::Null | SqlValue::Real(_) | SqlValue::Text(_) | SqlValue::Blob(_) => panic!() };
        (cnt(r#"SELECT COUNT(*) FROM "_norn_oauth_state""#), cnt(r#"SELECT COUNT(*) FROM "_norn_vault_sealed" WHERE "slot" LIKE 'oauth-state:%'"#))
    };
    let sn = |a: usize, t: u64| d5.go("POST", SP, SQ, Some(&format!("actor-{a}")), OB, t);
    let (full, live) = (MAX_PARKED / MAX_PER_PRINCIPAL, i64::try_from(MAX_PARKED).unwrap());
    for a in 0..full { (0..MAX_PER_PRINCIPAL).for_each(|_| assert_eq!(sn(a, 1_000).status, 200)); }
    assert_eq!((d5.1.handoffs().len(1_000), pending()), (MAX_PARKED, (live, live)));
    chk(&sn(full, 1_000), 503, "code", "connection.unavailable");
    assert_eq!((pending(), sn(0, 1_500).status, d5.1.handoffs().len(1_500), pending()), ((live, live), 200, MAX_PARKED, (live, live)));
    for (at, exp) in [(1_000 + STATE_TTL_MS, 1), (1_500 + STATE_TTL_MS, 0)] {
        assert_eq!((d5.cb("unknown", "a", at).status, d5.1.handoffs().len(at), pending()), (400, exp, (i64::try_from(exp).unwrap(), i64::try_from(exp).unwrap())));
    }
});
}
