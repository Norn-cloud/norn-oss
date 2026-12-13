#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::too_many_lines,
    reason = "provision"
)]

use crate::hosted::{NOW, bearer, file_tenant, json_of, request as hreq, scope, scope_query as sq};
use norn_api::provision::{self, MAX_PROVISION_BYTES, PROVISION_PATH, TrustedBase, codes};
use norn_api::scope::CellScope;
use norn_api::sources::{kept_upload, kept_upload_key};
use norn_api::uploads::{LoadRequest, generate, install, load_rows, parse_csv, sha256_hex};
use norn_cell::StoreOptions;
use norn_cell::engine::{
    DoEngine, DoStorageEmulator, EngineFault, EngineFaultKind as K, FaultEngine, FaultSwitch,
    NativeEngine, SqlEngine, SqlValue,
};
use norn_cell_do::{
    base, connect::Connect, incident, principal::TokenPrincipals, server::Response, tenant::Tenant,
};
use serde_json::{Value, json};
use std::{fs, path::Path};

const LK: [u8; 32] = [7; 32];
const REC: &str = include_str!("../../../fixtures/demo/explorer/three-systems.definitions.json");
const SHADOW: &str = r#"{"irVersion":"0.1","artifactId":"tenant.value_types.entity","kind":"entity","namespace":"tenant","name":"Shadow","version":"0.1.0","lifecycle":"active","scope":{},"dependencies":[],"provenance":{"source":"authoring_sdk","sourcePath":"tests/provision.rs"},"payload":{"entityVersion":"2.0","propertyTypes":[{"name":"core.code","description":"Shadow","type":{"kind":"text"},"constraints":{"minLength":1,"maxLength":9}}]}}"#;
const S3: &str = r#"{"NORN_S3_ENDPOINT":"https://storage.example.test","NORN_S3_BUCKET":"uploads-bucket","NORN_S3_ACCESS_KEY_ID":"key-id","NORN_S3_SECRET_ACCESS_KEY":"secret"}"#;
const CHECKS: &str = r#"{"checks":[{"action":"connector.read","resource":{"type":"studio.Workspace","id":"org_a"}},{"action":"connector.bind","resource":{"type":"studio.Workspace","id":"org_a"}},{"action":"connector.run","resource":{"type":"studio.ToolBinding","id":"binding.none"}},{"action":"connector.read","resource":{"type":"studio.Workspace","id":"org_b"}},{"action":"connector.delete","resource":{"type":"studio.Workspace","id":"org_a"}},{"action":"connector.read","resource":{"type":"studio.Anything","id":"org_a"}}]}"#;

const ROLES: [&str; 4] = ["owner", "admin", "member", "viewer"];

type Faulted = FaultEngine<DoEngine<DoStorageEmulator>>;
struct Cell<E: SqlEngine> {
    t: Tenant<E>,
    tok: TokenPrincipals,
}
impl<E: SqlEngine> Cell<E> {
    fn at(
        &mut self,
        method: &str,
        path: &str,
        query: &str,
        actor: Option<&str>,
        now: u64,
        body: &str,
    ) -> Response {
        self.t
            .handle(&self.tok, &hreq(method, path, query, actor, now, body))
    }
    fn call(
        &mut self,
        method: &str,
        path: &str,
        query: &str,
        actor: Option<&str>,
        body: &str,
    ) -> Response {
        self.at(method, path, query, actor, NOW, body)
    }
    fn get(&mut self, p: &str, a: Option<&str>) -> Response {
        self.call("GET", p, &sq(self.t.scope()), a, "")
    }
    fn post(&mut self, p: &str, a: Option<&str>, b: &str) -> Response {
        self.call("POST", p, &sq(self.t.scope()), a, b)
    }
    fn prov(&mut self, a: Option<&str>, b: &str) -> Response {
        self.post(PROVISION_PATH, a, b)
    }
    fn defs(&mut self, a: Option<&str>, t: u64) -> Response {
        self.at("GET", "/v1/definitions", &sq(self.t.scope()), a, t, "")
    }
}

fn j(s: &str) -> Value {
    serde_json::from_str(s).unwrap()
}
fn js<'a>(v: &'a Value, k: &str) -> &'a str {
    v[k].as_str().unwrap()
}
fn tok(k: &str, o: &str, r: &str) -> String {
    bearer(k, o, r, &format!("{r}-of-{o}"), false)
}
fn usr(o: &str, r: &str) -> String {
    tok("user", o, r)
}
fn ua(r: &str) -> String {
    usr("org_a", r)
}
fn sub_on(sha: &str, arts: &[String]) -> String {
    format!(
        r#"{{"baseSha256":"{sha}","artifacts":[{}]}}"#,
        arts.join(",")
    )
}
fn sub(arts: &[String]) -> String {
    sub_on(base::trusted_base().unwrap().sha256(), arts)
}
fn patch(s: &str, k: &str, v: Value) -> String {
    let mut d = j(s);
    d[k] = v;
    d.to_string()
}
fn tset(lbl: bool) -> Vec<String> {
    serde_json::from_str::<Vec<Value>>(REC)
        .unwrap()
        .into_iter()
        .filter(|a| !norn_api::kernel_set::is_reserved(js(a, "artifactId")))
        .filter(|a| lbl || a["kind"] != "labels")
        .map(|a| a.to_string())
        .collect()
}
fn try_open(path: &Path, scope: &CellScope) -> Result<Cell<NativeEngine>, String> {
    file_tenant(path, scope, Some(&LK)).map(|(t, tok)| Cell { t, tok })
}
fn open(p: &Path, sc: &CellScope) -> Cell<NativeEngine> {
    try_open(p, sc).unwrap()
}
fn open_f(p: &Path, sc: &CellScope, sw: &FaultSwitch) -> Result<Cell<Faulted>, String> {
    let (pb, f) = (p.to_owned(), sw.clone());
    let op = move || {
        let n =
            NativeEngine::open_unsynced(&pb, StoreOptions::default()).map_err(|e| e.to_string())?;
        Ok(FaultEngine::new(
            DoEngine::new(DoStorageEmulator::new(n).with_faults(f.clone())),
            f.clone(),
        ))
    };
    let (t, tok) = crate::hosted::open_tenant(sc, op, Some(&LK))?;
    Ok(Cell { t, tok })
}
fn prov_cell(p: &Path, sc: &CellScope, arts: &[String]) -> Cell<NativeEngine> {
    let mut c = open(p, sc);
    assert_eq!(
        c.prov(Some(&usr(&sc.org_id, "owner")), &sub(arts)).status,
        200
    );
    c
}
fn outsider_requests(
    scope: &CellScope,
) -> impl Iterator<Item = (&'static str, &'static str, String, &'static str)> {
    let scoped = sq(scope);
    let queries: [String; 6] = [
        scoped.clone(),
        String::new(),
        "orgId=org_z&environmentId=prod".to_owned(),
        format!("{scoped}&unknown=1"),
        format!("{scoped}&limit=zz"),
        format!("{scoped}&version=x"),
    ];
    let routes: [(&str, &str, &str); 27] = [
        ("GET", "/v1/definitions", ""),
        ("DELETE", "/v1/definitions", ""),
        ("GET", "/v1/definitions:list", ""),
        ("GET", "/v1/definitions/studio.dashboard.d1", ""),
        ("POST", "/v1/definitions:install", "{}"),
        ("POST", "/v1/definitions:admit", "not json"),
        (
            "POST",
            "/v1/definitions:install",
            r#"{"kind":"dashboard","id":"studio.dashboard.d1","payload":{"title":"","tiles":[]}}"#,
        ),
        ("POST", "/v1/definitions/studio.dashboard.d1:retire", "{}"),
        ("GET", "/v1/objects/canon.Item", ""),
        ("GET", "/v1/objects/tenant.Unknown", ""),
        ("GET", "/v1/objects/canon.Item/b1", ""),
        ("GET", "/v1/objects/canon.Item/b1/links", ""),
        ("GET", "/v1/objects/canon.Item/b1/lineage", ""),
        ("GET", "/v1/objects/canon.Item/%FF", ""),
        ("POST", "/v1/objects/canon.Item", ""),
        ("POST", "/v1/actions/canon.rename", "{}"),
        ("GET", "/v1/actions/canon.rename", ""),
        ("POST", "/v1/questions:evaluate", "{}"),
        ("GET", "/v1/questions:trace", ""),
        ("GET", "/v1/questions/q/answer", ""),
        ("GET", "/v1/questions/q/trace", ""),
        ("GET", "/v1/access", ""),
        ("POST", "/v1/access", ""),
        ("GET", "/v1/nothing", ""),
        ("GET", "/", ""),
        ("POST", PROVISION_PATH, "{}"),
        ("GET", PROVISION_PATH, ""),
    ];
    queries.into_iter().flat_map(move |query| {
        routes
            .into_iter()
            .map(move |(method, path, body)| (method, path, query.clone(), body))
    })
}

fn assert_differential(
    first: &mut Cell<NativeEngine>,
    second: &mut Cell<NativeEngine>,
    scope: &CellScope,
    callers: &[Option<&str>],
) {
    for (method, path, query, body) in outsider_requests(scope) {
        for &caller in callers {
            let response = first.call(method, path, &query, caller, body);
            assert_eq!(
                response,
                second.call(method, path, &query, caller, body),
                "{method} {path}?{query} for {caller:?}"
            );
            assert_ne!(response.status, 200);
            assert!(!response.body.contains(codes::NOT_PROVISIONED));
        }
    }
}

fn problem(response: &Response, status: u16, error: &str) -> Value {
    let doc = crate::hosted::expect_document(response, status);
    assert_eq!(doc["code"], error);
    doc
}

#[test]
fn the_compiled_in_base_matches_the_reserved_seed() {
    use norn_api::kernel_set::is_reserved;

    let id = |doc: &Value| js(doc, "artifactId").to_owned();
    let mut seeded: Vec<_> = serde_json::from_str::<Vec<Value>>(REC)
        .unwrap()
        .into_iter()
        .filter(|doc| is_reserved(&id(doc)))
        .collect();
    let mut compiled: Vec<_> = base::SOURCES.iter().map(|text| j(text)).collect();
    seeded.sort_by_key(id);
    compiled.sort_by_key(id);
    crate::storage::assert_oracle!("reserved seed", compiled, seeded);
    let root = crate::hosted::root();
    for src in base::SOURCES {
        let path = format!("artifacts/{}.json", id(&j(src)));
        let core = root.join("registry/core").join(&path);
        let installed = fs::read_to_string(core)
            .or_else(|_| fs::read_to_string(root.join("registry/packs/rea").join(path)))
            .unwrap();
        assert_eq!(src, installed);
    }
    let trusted = base::trusted_base().unwrap();
    assert_eq!(trusted.ids().len(), base::SOURCES.len());
    assert!(trusted.ids().iter().all(|id| is_reserved(id)));
    let cell_scope = scope("org_a", "prod");
    assert!(provision::admit_submission(&trusted, &cell_scope, &sub(&[])).is_ok());
    let mut files: Vec<_> = "governance,stripe,google-sheets,messaging-approvals"
        .split(',')
        .flat_map(|n| fs::read_dir(root.join(format!("registry/packs/{n}/artifacts"))).unwrap())
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|ext| ext == "json"))
        .collect();
    files.sort();
    let read = |p: &std::path::PathBuf| fs::read_to_string(p).unwrap();
    let packs: Vec<_> = files.iter().map(read).collect();
    assert!(provision::admit_submission(&trusted, &cell_scope, &sub(&packs)).is_ok());
}

#[test]
fn provision_under_sqlite_spill_and_reopen() {
    crate::storage::assert_laws(&[
        only_the_scoped_owner_can_provision_a_valid_submission,
        replay_keeps_the_receipt_and_pins_the_original_base,
        provisioned_connections_and_connector_access_follow_membership,
        only_verified_members_learn_that_a_scope_is_vacant,
        organizations_are_isolated_while_environments_share_principals,
        runtime_types_and_completed_uploads_survive_restart,
    ]);
}

fn only_the_scoped_owner_can_provision_a_valid_submission() {
    use codes::{BASE_MISMATCH, PROVISION_REFUSED, RESERVED_ARTIFACT, SCOPE_CONFLICT};

    let dir = crate::storage::directory().unwrap();
    let path = dir.path().join("cell.sqlite");
    let sc = scope("org_a", "prod");
    let (owner, query, mut artifacts) = (ua("owner"), sq(&sc), tset(true));
    let body = sub(&artifacts);
    let mut cell = open(&path, &sc);
    let denial = cell.prov(None, &body);
    problem(&denial, 403, "authz.denied");
    let denied = [
        ua("admin"),
        ua("member"),
        ua("viewer"),
        ua("analyst"),
        usr("org_b", "owner"),
        tok("service", "org_a", "owner"),
        tok("service", "org_a", "admin"),
        tok("service", "org_a", "viewer"),
        "Bearer nonsense".into(),
    ];
    for caller in &denied {
        for invalid in [body.as_str(), "", "not json"] {
            assert_eq!(cell.prov(Some(caller), invalid), denial);
        }
    }
    for query in [
        "orgId=org_b&environmentId=prod",
        "orgId=org_a&environmentId=dev",
        "orgId=org_a",
        "",
    ] {
        assert_eq!(
            cell.call("POST", PROVISION_PATH, query, Some(&owner), &body),
            denial
        );
    }
    let late = |cell: &mut Cell<NativeEngine>, caller| {
        cell.at("POST", PROVISION_PATH, &query, caller, NOW + 400, &body)
    };
    let expired = late(&mut cell, Some(&owner));
    assert_eq!(expired, late(&mut cell, None));
    let mut expiry = json_of(&expired);
    let initial = json_of(&denial);
    assert_ne!(expiry["decidedAt"], initial["decidedAt"]);
    expiry["decidedAt"] = initial["decidedAt"].clone();
    assert_eq!(expiry, initial);
    let mut cell = open(&path, &sc);

    let base_hash = cell.t.base_sha256().to_owned();
    let first = &artifacts[0];
    let mut invalid_deps = artifacts.clone();
    let deps = j(
        r#"[{"artifactId":"tenant.Missing.entity","kind":"entity","required":true,"version":"0.1.0"}]"#,
    );
    invalid_deps[0] = patch(first, "dependencies", deps);
    let reserved_id = patch(first, "artifactId", json!("core.Forged.entity"));
    let refusal = |cell: &mut Cell<NativeEngine>, body: &str, status, error| {
        let doc = problem(&cell.prov(Some(&owner), body), status, error);
        assert!(!cell.t.is_provisioned());
        doc
    };
    for reserved in [reserved_id, base::SOURCES[0].into()] {
        let doc = refusal(
            &mut cell,
            &sub(&[first.clone(), reserved]),
            400,
            RESERVED_ARTIFACT,
        );
        assert_eq!(
            doc["diagnostics"][0]["span"]["pointer"],
            "/artifacts/1/artifactId"
        );
    }
    let wrong = sub_on(&"0".repeat(64), &artifacts);
    let doc = refusal(&mut cell, &wrong, 409, BASE_MISMATCH);
    assert!(js(&doc, "explanation").contains(&base_hash));
    let doc = refusal(&mut cell, &sub(&invalid_deps), 422, PROVISION_REFUSED);
    assert_ne!(doc["diagnostics"].as_array().unwrap(), &Vec::<Value>::new());
    let doc = refusal(&mut cell, &sub(&[SHADOW.into()]), 422, PROVISION_REFUSED);
    assert!(doc["diagnostics"].to_string().contains("core.code"));
    let at = artifacts.len() - 1;
    for scope in [
        json!({"orgId":"org_a","environmentId":"dev"}),
        json!({"orgId":"org_b"}),
        json!({"orgId":"org_b","environmentId":"prod"}),
    ] {
        let mut candidate = artifacts.clone();
        candidate[at] = patch(&candidate[at], "scope", scope);
        let doc = refusal(&mut cell, &sub(&candidate), 422, PROVISION_REFUSED);
        let diagnostic = &doc["diagnostics"][0];
        assert_eq!(diagnostic["code"], SCOPE_CONFLICT);
        assert_eq!(
            diagnostic["span"]["pointer"],
            format!("/artifacts/{at}/scope")
        );
    }
    let big = format!("{body}{}", " ".repeat(MAX_PROVISION_BYTES));
    let bad =
        format!(r#"{{"baseSha256":"{base_hash}","artifacts":[{{"artifactId":"tenant.x"}},7]}}"#);
    for (invalid, status) in [
        ("", 400),
        ("{}", 400),
        ("[]", 400),
        (r#"{"baseSha256":"x","artifacts":[1]}"#, 409),
        (&big, 413),
        (&bad, 400),
    ] {
        assert_eq!(cell.prov(Some(&owner), invalid).status, status);
        assert!(!cell.t.is_provisioned());
    }
    let extra = format!("{query}&force=1");
    for (method, query, payload, expected) in [
        ("GET", query.as_str(), "", 405),
        ("POST", &extra, &body, 400),
    ] {
        assert_eq!(
            cell.call(method, PROVISION_PATH, query, Some(&owner), payload)
                .status,
            expected,
            "{method} {query}"
        );
    }
    drop(cell);

    let mut cell = open(&path, &sc);
    assert!(!cell.t.is_provisioned());
    let locale = artifacts
        .iter_mut()
        .find(|text| text.contains(r#""locale.ar_eg.labels""#))
        .unwrap();
    *locale = patch(
        locale,
        "scope",
        json!({"orgId":"org_a","environmentId":"prod"}),
    );
    let response = cell.prov(Some(&owner), &sub(&artifacts));
    let receipt = json_of(&response);
    assert_eq!(response.status, 200);
    assert_eq!(receipt["outcome"], "provisioned");
    assert_eq!(receipt["definitionsVersion"], 1);
    assert_eq!(receipt["baseSha256"], base_hash);
    assert_ne!(js(&receipt, "cellId"), "");
    assert_eq!(js(&receipt, "receiptSha256").len(), 64);
    assert!(cell.t.is_provisioned());
    for role in ROLES {
        assert_eq!(cell.defs(Some(&ua(role)), NOW).status, 200);
    }
    let items = cell.get("/v1/objects/canon.Item", Some(&ua("admin")));
    assert_eq!(items.status, 200);
    for caller in &denied {
        assert_eq!(cell.prov(Some(caller), &body), denial);
    }
}

fn replay_keeps_the_receipt_and_pins_the_original_base() {
    let dir = crate::storage::directory().unwrap();
    let (path, sc) = (dir.path().join("a.sqlite"), scope("org_a", "prod"));
    let (owner, query, full, plain) = (ua("owner"), sq(&sc), sub(&tset(true)), sub(&tset(false)));
    let mut cell = open(&path, &sc);
    let first = json_of(&cell.prov(Some(&owner), &full));
    let installed = cell.defs(Some(&owner), NOW);
    let replay = |cell: &mut Cell<NativeEngine>, now| {
        let response = cell.at("POST", PROVISION_PATH, &query, Some(&owner), now, &full);
        let mut receipt = json_of(&response);
        assert_eq!(response.status, 200);
        assert_eq!(receipt["outcome"], "replayed");
        receipt["outcome"] = json!("provisioned");
        assert_eq!(receipt, first);
        assert_eq!(cell.defs(Some(&owner), now), installed);
    };
    for (step, reopen) in [false, true, true, false].into_iter().enumerate() {
        if reopen {
            drop(cell);
            cell = open(&path, &sc);
        }
        replay(&mut cell, NOW + 30 * u64::try_from(step + 1).unwrap());
    }
    for different in [&plain, &sub(&[])] {
        let response = cell.at(
            "POST",
            PROVISION_PATH,
            &query,
            Some(&owner),
            NOW + 120,
            different,
        );
        problem(&response, 409, codes::PROVISION_CONFLICT);
    }
    drop(cell);
    let trusted = base::trusted_base().unwrap();
    for body in [&full, &plain] {
        let admission = provision::admit_submission(&trusted, &sc, body).unwrap();
        let engine = crate::storage::open(&path, StoreOptions::default()).unwrap();
        let result = provision::provision_cell(engine, &sc, &trusted, &admission, (NOW + 5) * 1000);
        assert_eq!(
            result.map(|(_, receipt)| receipt).unwrap_err().code,
            codes::PROVISION_CONFLICT
        );
    }
    let mut sources = base::SOURCES.to_vec();
    sources.push(include_str!(
        "../../../fixtures/ir/legacy-core/core.Order.interface.json"
    ));
    let later = TrustedBase::from_sources(&sources).unwrap();
    let wrong = sub_on(later.sha256(), &tset(true));
    let mut cell = open(&path, &sc);
    cell.t = cell.t.with_base(later);
    replay(&mut cell, NOW);
    problem(&cell.prov(Some(&owner), &wrong), 409, codes::BASE_MISMATCH);
}

fn provisioned_connections_and_connector_access_follow_membership() {
    let dir = crate::storage::directory().unwrap();
    let sc = scope("org_a", "prod");
    let mut cell = prov_cell(&dir.path().join("cell.sqlite"), &sc, &tset(false));
    assert!(
        cell.defs(Some(&ua("owner")), NOW)
            .body
            .contains("source.Connection")
    );
    for role in ["owner", "admin"] {
        for kind in ["source.Connection", "source.SyncRun", "source.Upload"] {
            let response = cell.get(&format!("/v1/objects/{kind}"), Some(&ua(role)));
            assert_eq!(response.status, 200);
            assert_eq!(json_of(&response)["records"], json!([]));
        }
    }
    for role in ["admin", "member", "viewer"] {
        let response = cell.post("/v1/access:decide", Some(&ua(role)), CHECKS);
        let doc = json_of(&response);
        let checks = doc["decisions"].as_array().unwrap();
        assert_eq!(response.status, 200);
        assert_eq!(checks.len(), 6);
        for (index, check) in checks.iter().enumerate() {
            let rule = match index {
                0 => Some("connector_read"),
                1 if role == "admin" => Some("connector_bind"),
                _ => None,
            };
            assert_eq!(check["rule"], json!(rule));
            assert_eq!(
                check["decision"],
                if rule.is_some() { "permit" } else { "deny" }
            );
        }
    }
    for other in [Some(usr("org_b", "owner")), None] {
        assert_eq!(
            cell.post("/v1/access:decide", other.as_deref(), CHECKS)
                .status,
            403
        );
    }
}

fn only_verified_members_learn_that_a_scope_is_vacant() {
    let dir = crate::storage::directory().unwrap();
    let sc = scope("org_a", "prod");
    let mut vacant = open(&dir.path().join("vacant.sqlite"), &sc);
    let mut served = prov_cell(&dir.path().join("served.sqlite"), &sc, &tset(true));
    let callers = [
        None,
        Some(usr("org_b", "owner")),
        Some(ua("analyst")),
        Some(tok("service", "org_a", "owner")),
        Some("Bearer nonsense".into()),
        Some("Basic b3duZXI6b3duZXI=".into()),
    ];
    let callers = callers.each_ref().map(Option::as_deref);
    assert_differential(&mut vacant, &mut served, &sc, &callers);
    assert!(!vacant.t.is_provisioned());
    let keys = |doc: Value| doc.as_object().unwrap().keys().cloned().collect::<Vec<_>>();
    let denied_keys = keys(json_of(&vacant.defs(None, NOW)));
    let query = sq(&sc);
    for role in ROLES {
        let member = ua(role);
        for (method, path) in [
            ("GET", "/v1/definitions"),
            ("GET", "/v1/objects/canon.Item"),
            ("GET", "/v1/access"),
            ("POST", "/v1/actions/canon.rename"),
        ] {
            let response = vacant.call(method, path, &query, Some(&member), "{}");
            assert_eq!(
                keys(problem(&response, 404, codes::NOT_PROVISIONED)),
                denied_keys
            );
        }
        for other in [
            "orgId=org_a&environmentId=dev",
            "orgId=org_b&environmentId=prod",
            "orgId=org_a",
            "",
        ] {
            let response = vacant.call("GET", "/v1/definitions", other, Some(&member), "");
            assert_eq!(
                response,
                vacant.call("GET", "/v1/definitions", other, None, "")
            );
        }
    }
    let service = tok("service", "org_a", "viewer");
    assert_eq!(vacant.defs(Some(&service), NOW).status, 404);
}

fn organizations_are_isolated_while_environments_share_principals() {
    let dir = crate::storage::directory().unwrap();
    let (a, b, dev) = (
        scope("org_a", "prod"),
        scope("org_b", "prod"),
        scope("org_a", "dev"),
    );
    let (own_a, own_b, admin) = (ua("owner"), usr("org_b", "owner"), ua("admin"));
    let (full, plain) = (tset(true), tset(false));
    let (path_a, path_b) = (dir.path().join("a.sqlite"), dir.path().join("b.sqlite"));
    let mut cell_a = prov_cell(&path_a, &a, &full);
    let mut cell_b = prov_cell(&path_b, &b, &plain);
    let (defs_a, defs_b) = (
        cell_a.defs(Some(&own_a), NOW),
        cell_b.defs(Some(&own_b), NOW),
    );
    assert_ne!(defs_a, defs_b);
    let id = |cell: &mut Cell<NativeEngine>, user: &str, artifacts| {
        let response = cell.prov(Some(user), &sub(artifacts));
        js(&json_of(&response), "cellId").to_owned()
    };
    let id_a = id(&mut cell_a, &own_a, &full);
    assert_ne!(id_a, id(&mut cell_b, &own_b, &plain));
    for (method, path, query, body) in outsider_requests(&b).chain(outsider_requests(&a)) {
        let response = cell_b.call(method, path, &query, Some(&own_a), body);
        let anonymous = cell_b.call(method, path, &query, None, body);
        assert_eq!(response, anonymous, "{method} {path}?{query}");
        assert_ne!(response.status, 200);
    }
    for set in [&plain, &full] {
        problem(&cell_b.prov(Some(&own_a), &sub(set)), 403, "authz.denied");
    }
    let objects = "/v1/objects/canon.Item";
    assert_eq!(cell_b.get(objects, Some(&admin)).status, 403);
    assert_eq!(cell_a.get(objects, Some(&admin)).status, 200);
    assert_eq!(cell_a.defs(Some(&own_a), NOW), defs_a);
    assert_eq!(cell_b.defs(Some(&own_b), NOW), defs_b);
    drop(cell_b);
    assert!(try_open(&path_b, &a).err().unwrap().contains("scope"));
    assert_eq!(open(&path_b, &b).defs(Some(&own_b), NOW), defs_b);

    let mut dev_cell = open(&dir.path().join("dev.sqlite"), &dev);
    problem(
        &dev_cell.defs(Some(&own_a), NOW),
        404,
        codes::NOT_PROVISIONED,
    );
    assert_eq!(dev_cell.defs(Some(&own_b), NOW), dev_cell.defs(None, NOW));
    assert_eq!(dev_cell.prov(Some(&own_a), &sub(&plain)).status, 200);
    assert_ne!(id_a, id(&mut dev_cell, &own_a, &plain));
    let viewer = ua("viewer");
    let prod_defs = cell_a.defs(Some(&viewer), NOW);
    let dev_defs = dev_cell.defs(Some(&viewer), NOW);
    assert_eq!((prod_defs.status, dev_defs.status), (200, 200));
    assert_ne!(prod_defs.body, dev_defs.body);
    let wrong = |cell: &mut Cell<NativeEngine>, auth| {
        cell.call("GET", "/v1/definitions", &sq(&dev), auth, "")
    };
    let declined = wrong(&mut cell_a, Some(&viewer));
    assert_eq!(declined.status, 403);
    assert_eq!(declined, wrong(&mut cell_a, None));
}

fn assert_laws(
    env: (&Path, &CellScope, &str, &str),
    id: usize,
    (kind, tx, stmts): (K, u32, &[u32]),
) -> (u32, u32) {
    let ((dir, sc, ow, bd), mut vac, mut whole, mut past, mut seq) = (env, 0u32, 0u32, false, 0u64);
    for &st in stmts {
        if past && st != u32::MAX {
            continue;
        }
        seq += 1;
        let p = dir.join(format!("f-{id}-{seq}.sqlite"));
        let sw = FaultSwitch::default();
        let mut c = open_f(&p, sc, &sw).unwrap();
        sw.arm(EngineFault {
            kind,
            transaction: tx,
            at_statement: st,
        });
        let (resp, hit) = (c.prov(Some(ow), bd), sw.disarm());
        drop(c);
        let mut c = open_f(&p, sc, &sw).unwrap();
        if hit {
            let (w, ret) = (c.t.is_provisioned(), c.prov(Some(ow), bd));
            assert!(resp.status >= 400 && json_of(&resp)["code"].is_string() && ret.status == 200);
            let want = if w { "replayed" } else { "provisioned" };
            assert_eq!(json_of(&ret)["outcome"], want);
            *(if w { &mut whole } else { &mut vac }) += 1;
            past = false;
        } else {
            assert!(resp.status == 200 && c.t.is_provisioned());
            past = true;
        }
        assert_eq!(c.defs(Some(ow), NOW).status, 200);
        drop(c);
        for x in ["", "-wal", "-shm", "-journal"] {
            let file = format!("{}{x}", p.display());
            if let Err(error) = fs::remove_file(&file) {
                assert_eq!(error.kind(), std::io::ErrorKind::NotFound, "{file}");
            }
        }
    }
    (vac, whole)
}

#[test]
fn a_fault_anywhere_in_provisioning_leaves_nothing_half_made() {
    let first: Vec<u32> = (0..8)
        .chain((1..60).map(|k| k * 211))
        .chain([u32::MAX])
        .collect();
    let dir = crate::storage::directory().unwrap();
    let (sc, ow, bd) = (scope("org_a", "prod"), ua("owner"), sub(&[]));
    let (later, commit) = ([0, 1, u32::MAX], [u32::MAX]);
    let plans = [
        (K::Crash, 0, first.as_slice()),
        (K::Crash, 1, &later[..]),
        (K::Io, 0, first.as_slice()),
        (K::Io, 1, &later[..]),
        (K::Commit, 0, &commit[..]),
        (K::Commit, 1, &commit[..]),
    ];
    let env = (dir.path(), &sc, ow.as_str(), bd.as_str());
    let (vac, whole) = std::thread::scope(|s| {
        let mut handles = Vec::with_capacity(plans.len());
        for (id, plan) in plans.into_iter().enumerate() {
            handles.push(s.spawn(move || assert_laws(env, id, plan)));
        }
        handles.into_iter().fold((0u32, 0u32), |(vac, whole), h| {
            let (v, w) = h.join().unwrap();
            (vac + v, whole + w)
        })
    });
    assert!(vac >= 16, "vac={vac} whole={whole}");
}

fn runtime_types_and_completed_uploads_survive_restart() {
    const CSV: &str = "region,units\nnorth,3\nsouth,4\n";
    const TIME: u64 = 4_000_000_000_000;
    let dir = crate::storage::directory().unwrap();
    let path = dir.path().join("cell.sqlite");
    let scope = scope("org_a", "dev");
    let owner = ua("owner");
    let query = sq(&scope);
    let mut set = tset(true);
    let pack = crate::hosted::root().join("registry/packs/sources/artifacts");
    let names = [
        "source.Synced.interface",
        "source.Connection.entity",
        "source.SyncRun.entity",
        "source.Upload.entity",
        "norn.connect.source",
        "norn.connect.mapping",
    ];
    set.extend(names.map(|name| fs::read_to_string(pack.join(format!("{name}.json"))).unwrap()));
    let route = |conn: &mut Connect, cell: &Cell<NativeEngine>, path: &str, body: &str| {
        let request = hreq("POST", path, &query, Some(&owner), NOW, body);
        conn.route(cell.t.serving_host(), &cell.tok, &request, TIME)
            .unwrap()
    };
    let bytes = CSV.as_bytes();
    let sha = sha256_hex(bytes);
    let id = {
        let cell = prov_cell(&path, &scope, &set);
        let host = cell.t.serving_host().unwrap();
        let uri = "s3://uploads/a.csv";
        let table = parse_csv(CSV).unwrap();
        let load = serde_json::from_str::<LoadRequest>(r#"{"typeName":"Sales"}"#).unwrap();
        let built = generate(&table, &load, uri, &sha, "2026-11-12T12:00:00.000Z").unwrap();
        install(host, &built, TIME).unwrap();
        let result = load_rows(host, &built, &table, uri, &sha, TIME).unwrap();
        assert_eq!(result.rows_landed, 2);

        let mut conn = Connect::new(&scope, "[]", S3).unwrap();
        let rec = json!({"id": kept_upload_key("u-forged"), "upload_id":"u-forged",
        "store":"uploads","uri":"s3://uploads-bucket/uploads/org_b/prod/secret.csv",
        "sha256":"0".repeat(64),"size":6,"content_type":"text/csv","file_name":"secret.csv",
        "format":"csv","columns":"[]","owner":"user:owner","completed_at":"2026-11-12T12:00:05Z"});
        let variants = [
            ("norn-connect", "norn.connect.mapping", "cell"),
            ("norn-connect", "norn.connect.mapping", "demo"),
            ("elsewhere", "norn.connect.mapping", "demo"),
            ("norn-connect", "other.mapping", "demo"),
        ];
        for (source, mapping, instance) in variants {
            let body = json!({"source":source,"mapping":mapping,"connectorInstance":instance,
            "snapshot":[{"dataset":"upload","record":rec}]})
            .to_string();
            let response = route(&mut conn, &cell, "/v1/observations:load", &body).response;
            problem(&response, 403, "authz.denied");
        }
        assert_eq!(kept_upload(host, "u-forged").unwrap(), None);
        let begin = r#"{"fileName":"sales.csv","contentType":"text/csv","size":30}"#;
        let response = route(&mut conn, &cell, "/v1/uploads:begin", begin).response;
        let id = js(&json_of(&response), "uploadId").to_owned();
        let complete = format!("/v1/uploads/{id}:complete");
        let token = route(&mut conn, &cell, &complete, "{}").then.unwrap().0;
        assert_eq!(
            conn.resume(Some(host), &token, 200, bytes, TIME).status,
            200
        );
        id
    };
    let mut cell = open(&path, &scope);
    assert_eq!(cell.defs(Some(&owner), NOW).status, 200);
    let host = cell.t.serving_host().unwrap();
    let row = host
        .host_object("upload.Sales", "s3://uploads/a.csv#row=2")
        .unwrap()
        .unwrap();
    assert_eq!(row["region"].as_str(), Some("south"));
    let kept = kept_upload(host, &id).unwrap().unwrap();
    assert_eq!(kept.sha256, sha);
    assert_eq!(kept.file_name, "sales.csv");
    assert_ne!(kept.owner, "");
    let mut conn = Connect::new(&scope, "[]", S3).unwrap();
    let define = format!("/v1/uploads/{id}:define");
    for (body, status) in [
        (
            json!({"typeName":"UploadSales","sha256":"0".repeat(64)}),
            409,
        ),
        (json!({"typeName":"UploadSales"}), 200),
    ] {
        let token = route(&mut conn, &cell, &define, &body.to_string())
            .then
            .unwrap()
            .0;
        let response = conn.resume(Some(host), &token, 200, bytes, TIME);
        assert_eq!(response.status, status);
        if status == 200 {
            assert_eq!(json_of(&response)["objectType"], "upload.UploadSales");
        }
    }
}

#[test]
fn unopenable_cells_are_opaque_and_internal_failures_log_incidents() {
    let dir = crate::storage::directory().unwrap();
    let path = dir.path().join("cell.sqlite");
    let scope = scope("org_a", "prod");
    let owner = ua("owner");
    let artifacts = tset(true);
    drop(prov_cell(&path, &scope, &artifacts));
    assert!(file_tenant(&path, &scope, Some(&[1; 16])).is_err());
    let engine = crate::storage::open(&path, StoreOptions::default()).unwrap();
    let update = "UPDATE _norn_meta SET value=? WHERE key='ddl_hash'";
    engine
        .execute(update, &[SqlValue::Text("0".repeat(64))])
        .unwrap();
    drop(engine);
    let mut broken = open(&path, &scope);
    let mut vacant = open(&dir.path().join("vacant.sqlite"), &scope);
    assert!(broken.t.open_error().unwrap().contains("schema mismatch"));
    let (outsider, analyst) = (usr("org_b", "owner"), ua("analyst"));
    let callers = [
        None,
        Some(outsider.as_str()),
        Some(analyst.as_str()),
        Some("Bearer nonsense"),
    ];
    assert_differential(&mut broken, &mut vacant, &scope, &callers);
    for role in ROLES {
        let doc = problem(&broken.defs(Some(&ua(role)), NOW), 503, codes::UNOPENABLE);
        let exp = doc["explanation"].as_str().unwrap_or_default();
        let has = exp.contains("schema mismatch");
        assert_eq!(has, matches!(role, "owner" | "admin"));
    }
    let retry = broken.prov(Some(&owner), &sub(&artifacts));
    problem(&retry, 503, codes::UNOPENABLE);
    assert!(!broken.t.is_provisioned());

    incident::capture();
    let path = dir.path().join("incident.sqlite");
    drop(prov_cell(&path, &scope, &artifacts));
    let switch = FaultSwitch::default();
    let mut cell = open_f(&path, &scope, &switch).unwrap();
    let fault = EngineFault {
        kind: K::Io,
        transaction: 0,
        at_statement: 0,
    };
    switch.arm(fault);
    let dash =
        r#"{"kind":"dashboard","id":"studio.dashboard.ops","payload":{"title":"Ops","tiles":[]}}"#;
    let install = "/v1/definitions:install";
    let response = cell.post(install, Some(&ua("admin")), dash);
    assert!(switch.disarm() && !response.body.contains("injected fault"));
    let doc = problem(&response, 500, "host.error");
    let id = js(&doc, "incidentId");
    assert!(id.starts_with("inc-"));
    let log = incident::recent();
    let entry = log.iter().find(|line| line.contains(id)).unwrap();
    assert!(entry.contains("host.error") && entry.contains("injected fault"));
    let unauth = json_of(&cell.post(install, None, dash));
    assert!(unauth.get("incidentId").is_none() && incident::recent().len() == log.len());
}
