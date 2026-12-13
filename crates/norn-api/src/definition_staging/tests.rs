use super::*;
use crate::action_admission::{Serving, prepare_action_model};
use crate::action_cell::{DERIVES_LOSS, melt_store, melt_store_on};
use crate::authz::{AccessRequest, Authorizer, DenyAll, Operation};
use crate::{host::reopen_model, scope::CellScope};
use base64::{Engine as _, engine::general_purpose::STANDARD as B64};
use norn_cell::{HostStore, StoreOptions, engine::NativeEngine};
use serde_json::{Value, json};
type R<T = ()> = Result<T, Box<dyn std::error::Error>>;
const OW: &str = "owner@demo";
const U: &str = "/v1/definitions:stage";
const T0: u64 = 1_790_000_000_000;
const T1: u64 = 1_790_000_010_000;
struct Pol;
impl Authorizer for Pol {
    fn authorize(&self, req: &AccessRequest<'_>) -> Result<(), Refusal> {
        match (&req.operation, req.actor) {
            (Operation::WriteDefinitions | Operation::ReadDefinitions, Some(OW | "b")) => Ok(()),
            _ => DenyAll.authorize(req),
        }
    }
}
fn sq(org: &str) -> ScopeQuery {
    let raw = format!(r#"{{"orgId":"{org}","environmentId":"dev"}}"#);
    serde_json::from_str(&raw).unwrap_or_default()
}
fn mk(store: HostStore<NativeEngine>) -> R<DevHost<NativeEngine>> {
    let cs = CellScope {
        org_id: "org_demo".into(),
        environment_id: "dev".into(),
    };
    let host = DevHost::from_store(store, cs, |cmd| cmd.payload.clone()).map_err(|e| e.message)?;
    Ok(host.with_authorizer(Pol))
}
fn eq<T>(res: Result<T, Refusal>, st: u16, code: &str) {
    assert_eq!(
        res.err().map(|x| (x.status, x.code)),
        Some((st, code.into()))
    );
}
fn has(val: &Value, key: &str, exp: &Value) {
    assert_eq!(val.get(key), Some(exp));
}
fn sid(val: &Value) -> R<String> {
    Ok(val
        .get("stageId")
        .and_then(Value::as_str)
        .ok_or("id")?
        .into())
}
fn bdl(ver: u64, count: usize) -> String {
    let mut ps = vec![r#"{"id":"id","type":{"kind":"text"}}"#.to_owned()];
    ps.extend((0..44).map(|idx| format!(r#"{{"id":"f_{idx:02}_d","type":{{"kind":"text"}}}}"#)));
    let props = ps.join(",");
    let items: Vec<String> = (0..count).map(|idx| format!(r#"{{"artifactId":"staging.P{idx:02}.entity","dependencies":[],"irVersion":"0.1","kind":"entity","lifecycle":"active","name":"P{idx:02}","namespace":"staging","provenance":{{"source":"system","sourcePath":"t"}},"scope":{{}},"version":"1.0.0","payload":{{"entityVersion":"2.0","objectType":{{"identity":[{{"name":"primary","properties":["id"]}}],"links":[],"name":"staging.P{idx:02}","properties":[{props}]}}}}}}"#)).collect();
    let joined = items.join(",");
    format!(r#"{{"artifacts":[{joined}],"expectedVersion":{ver}}}"#)
}
struct Client<'a>(&'a DevHost<NativeEngine>);
impl Client<'_> {
    fn as_(&self, w: (Option<&str>, &str), a: (&str, &str, &str, u64)) -> Result<Value, Refusal> {
        let rt = parse_stage_route(a.1).ok_or_else(|| Refusal::invalid("route"))?;
        let ks = DefinitionKinds::default();
        let out = dispatch(Some(self.0), None, &ks, w.0, rt, (a.0, &sq(w.1), a.2, a.3))?;
        serde_json::from_str(&out).map_err(Refusal::host)
    }
    fn hit(&self, meth: &str, path: &str, body: &str, ts: u64) -> Result<Value, Refusal> {
        self.as_((Some(OW), "org_demo"), (meth, path, body, ts))
    }
    fn ok(&self, meth: &str, path: &str, body: &str, ts: u64) -> R<Value> {
        self.hit(meth, path, body, ts).map_err(|e| e.message.into())
    }
    fn st(&self, body: &str, chunk: usize, sha: &str, ex: &str, ts: u64) -> R<String> {
        let cs: Vec<&[u8]> = body.as_bytes().chunks(chunk).collect();
        let cnt = cs.len();
        let js = format!(r#"{{"totalParts":{cnt},"expectedSha256":"{sha}"{ex}}}"#);
        let id = sid(&self.ok("POST", U, &js, ts)?)?;
        for (idx, part) in cs.iter().enumerate() {
            let (pt, ps) = (format!("{U}/{id}/parts/{idx}"), sha256_hex(part));
            let (key, val) = if idx & 1 == 0 {
                ("data", std::str::from_utf8(part)?.to_owned())
            } else {
                ("dataBase64", B64.encode(part))
            };
            let bd = json!({key: val, "sha256": ps}).to_string();
            has(&self.ok("PUT", &pt, &bd, ts)?, "duplicate", &json!(false));
        }
        Ok(id)
    }
}
#[hegel::test(crate::hegel_cases(3))]
fn multipart_over_cap_reopen_admit_and_atomic_install(tc: hegel::TestCase) {
    let chunk = tc.draw(crate::ints::<usize>(24_000, 32_000));
    let check = || -> R {
        let (dir, body) = (tempfile::tempdir()?, bdl(1, 32));
        assert!(body.len() > MAX_STAGE_PART_BYTES);
        let path = dir.path().join("s.sqlite");
        let e0 = NativeEngine::open(&path, StoreOptions::default())?;
        let host = mk(melt_store_on(e0, DERIVES_LOSS, prepare_action_model))?;
        let ex = format!(r#","expectedVersion":1,"expectedBytes":{}"#, body.len());
        let id = Client(&host).st(&body, chunk, &sha256_hex(body.as_bytes()), &ex, T0)?;
        let p0 = body.as_bytes().get(..chunk).ok_or("slice")?;
        let dup = json!({"data": std::str::from_utf8(p0)?, "sha256": sha256_hex(p0)}).to_string();
        let rp = Client(&host).ok("PUT", &format!("{U}/{id}/parts/0"), &dup, T1)?;
        has(&rp, "duplicate", &json!(true));
        drop(host);
        let e1 = NativeEngine::open(&path, StoreOptions::default())?;
        let act = HostStore::read_active_definitions(&e1)?.ok_or("active")?;
        let mdl = reopen_model(&act.canonical_set, Serving::ACTIONS).map_err(|e| e.message)?;
        let host = mk(HostStore::from_engine(e1, mdl)?)?;
        let (cl, ur) = (Client(&host), |sfx: &str| format!("{U}/{id}{sfx}"));
        let ver = || host.active_definitions_version().map_err(|e| e.message);
        has(
            &cl.ok("POST", &ur(":admit"), "", T1)?,
            "admitted",
            &json!(true),
        );
        assert_eq!(ver()?, Some(1));
        has(
            &cl.ok("POST", &ur(":install"), "{}", T1)?,
            "installed",
            &json!(true),
        );
        assert_eq!(ver()?, Some(2));
        assert!(
            host.serves_object_type("staging.P31")
                .map_err(|e| e.message)?
        );
        has(
            &cl.ok("GET", &ur(""), "", T1)?,
            "status",
            &json!("consumed"),
        );
        eq(cl.hit("POST", &ur(":install"), "", T1), 409, codes::CLOSED);
        eq(cl.hit("DELETE", &ur(":abort"), "", T1), 409, codes::CLOSED);
        Ok(())
    };
    check().expect("boundary law");
}
#[hegel::test(crate::hegel_cases(3))]
fn fail_closed_refusals_expiry_caps_and_concurrent_change(tc: hegel::TestCase) {
    let delay = tc.draw(crate::ints::<u64>(0, 120_000));
    let check = || -> R {
        let host = mk(melt_store(DERIVES_LOSS, prepare_action_model))?;
        let (cl, b1) = (Client(&host), bdl(1, 2));
        let sha1 = sha256_hex(b1.as_bytes());
        let js = format!(r#"{{"totalParts":2,"expectedSha256":"{sha1}","ttlSeconds":60}}"#);
        let s1 = sid(&cl.ok("POST", U, &js, T0)?)?;
        let ur = |id: &str, sfx: &str| format!("{U}/{id}{sfx}");
        let (p0, p1, dx) = (ur(&s1, "/parts/0"), ur(&s1, "/parts/1"), r#"{"data":"x"}"#);
        let no = |m, path: &str, bd: &str, st, cd| eq(cl.hit(m, path, bd, T0), st, cd);
        cl.ok("PUT", &p0, r#"{"data":"hello"}"#, T0)?;
        let big = json!({"data": "a".repeat(MAX_STAGE_PART_BYTES.saturating_add(1))}).to_string();
        let bs = json!({"data": "x", "sha256": "0".repeat(64)}).to_string();
        no("POST", &ur(&s1, ":admit"), "", 409, codes::INCOMPLETE);
        no("POST", &ur(&s1, ":install"), "", 409, codes::INCOMPLETE);
        no("PUT", &p0, r#"{"data":"diff"}"#, 409, codes::PART_CONFLICT);
        no("PUT", &p1, &bs, 422, codes::PART_DIGEST_MISMATCH);
        no("PUT", &p1, &big, 413, codes::PART_TOO_LARGE);
        no("GET", U, "", 405, "route.method_not_allowed");
        let late = T0.saturating_add(delay);
        if delay >= 60_000 {
            eq(cl.hit("PUT", &p1, dx, late), 410, codes::EXPIRED);
        } else {
            cl.ok("PUT", &p1, dx, late)?;
        }
        let g1 = ur(&s1, "");
        for who in [
            (None, "org_demo"),
            (Some("b"), "org_demo"),
            (Some(OW), "other"),
        ] {
            eq(cl.as_(who, ("GET", &g1, "", T0)), 403, "authz.denied");
        }
        has(
            &cl.ok("DELETE", &ur(&s1, ":abort"), "", T0)?,
            "status",
            &json!("aborted"),
        );
        no("PUT", &p1, dx, 409, codes::CLOSED);
        let bad = cl.st(&b1, 512, &"0".repeat(64), "", T0)?;
        for sfx in [":admit", ":install"] {
            no("POST", &ur(&bad, sfx), "", 422, codes::DIGEST_MISMATCH);
        }
        cl.ok("DELETE", &ur(&bad, ":abort"), "", T0)?;
        let lim = StageLimits {
            max_total_bytes: 64,
            max_open_stages: 1,
            ..StageLimits::default()
        };
        let (sc, sha_a) = (sq("org_demo"), "a".repeat(64));
        let bg = |eb: Option<usize>| -> Result<StageStatusResponse, Refusal> {
            let js = json!({"totalParts":2,"expectedSha256":sha_a,"expectedBytes":eb});
            let rq = serde_json::from_value(js).map_err(Refusal::host)?;
            begin_stage_with_limits(&host, &sc, Some(OW), &rq, T0, lim)
        };
        eq(bg(Some(65)), 413, codes::BUNDLE_TOO_LARGE);
        let op = bg(None).map_err(|e| e.message)?;
        eq(bg(None), 429, codes::TOO_MANY_OPEN);
        let pt = |idx: u32, ch: &str| -> Result<StagePartResponse, Refusal> {
            let rq =
                serde_json::from_value(json!({"data": ch.repeat(40)})).map_err(Refusal::host)?;
            put_part_with_limits(&host, &sc, Some(OW), (&op.stage_id, idx), &rq, T0, lim)
        };
        pt(0, "x").map_err(|e| e.message)?;
        eq(pt(1, "y"), 413, codes::BUNDLE_TOO_LARGE);
        cl.ok("DELETE", &ur(&op.stage_id, ":abort"), "", T0)?;
        let (t_b, exv) = (T0.saturating_add(1), r#","expectedVersion":1"#);
        let ca = cl.st(&b1, 2048, &sha1, exv, T0)?;
        let cb = cl.st(&b1, 2048, &sha1, exv, t_b)?;
        has(
            &cl.ok("POST", &ur(&ca, ":install"), "{}", T0)?,
            "installed",
            &json!(true),
        );
        eq(
            cl.hit("POST", &ur(&cb, ":install"), "{}", T1),
            409,
            "defs.stale",
        );
        let big = json!({"k": "v".repeat(MAX_STAGE_PART_BYTES)}).to_string();
        let (rsha, rdu) = (sha256_hex(big.as_bytes()), "definition.payload_too_large");
        let rd = cl.st(&big, 40_000, &rsha, r#","kind":"dashboard","id":"d""#, T1)?;
        eq(cl.hit("POST", &ur(&rd, ":admit"), "", T1), 413, rdu);
        Ok(())
    };
    check().expect("boundary law");
}
