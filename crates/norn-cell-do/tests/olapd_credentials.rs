//! OLAP-CRED-1: `norn-olapd` serves each cell for its own tenant
//! only, on the cell's own credential, over its real HTTP transport. A cell's
//! credential reads and writes nothing of another cell's database, and the
//! answer is byte-identical to the answer for a vacant scope (and for no
//! credential at all), so it reveals nothing about whether the other cell
//! exists. Expired and rotated-out credentials are refused, and rotation
//! needs no restart. A credential is good for the one operation and body it
//! was minted for (OLAP-03); the scope is checked before the request is
//! routed or parsed (OLAP-04); concurrent loads never share a scratch file,
//! and a landing attempt is the daemon's to name and has one owner at a
//! time, so no store removes another landing's files or a running download
//! (OLAP-02); and the retired token refuses startup whatever its value
//! (OLAP-05). a credential is verified from the request's head,
//! before any body byte is read, and the body must then be the one it
//! signed; idle, trickling or forged connections wait in a bounded
//! pre-admission stage, never on an engine worker.
#![cfg(all(
    any(feature = "datafusion", feature = "duckdb"),
    not(target_arch = "wasm32")
))]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::arithmetic_side_effects,
    clippy::indexing_slicing,
    clippy::panic,
    reason = "credential fixtures must build before the daemon's answers are compared"
)]

use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Barrier, Mutex};
use std::time::{Duration, Instant};

use super::analytics_backend::ENGINE_ID as ENGINE;
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use norn_api::clock::ManualClock;
use norn_api::olap_credential::{
    CREDENTIAL_LIFETIME_MS, Issuer, MAX_CREDENTIAL_LIFETIME_MS, body_digest,
};
use norn_cell::analytics::{
    Column, ColumnKind, FileFormat, FileSource, LandRequest, LandResponse, LoadRequest,
    StoreRequest, StoredObject, TableSchema, TenantId,
};
use norn_cell::dataset_manifest::ManifestPins;

use norn_cell_do::olapd::{
    Config, ENGINE_WORKERS, MAX_PENDING_PER_PEER, NoSeam, Seam, Settings, serve_with,
};
use serde_json::json;

const NOW: u64 = 1_800_000_000_000;
const WORLD: &str = "production";

fn issuer(kid: &str, seed: u8) -> Issuer {
    Issuer::parse(&format!("{kid}:{}", URL_SAFE_NO_PAD.encode([seed; 32]))).unwrap()
}

fn tenant(scope: &str) -> TenantId {
    TenantId::of_scope(scope)
}

/// What the cell mints for the one call `op` with `body`, for `of`, at `NOW`.
fn mint(issuer: &Issuer, of: &TenantId, op: &str, body: &str) -> String {
    issuer.mint(of, op, body.as_bytes(), NOW)
}

/// Replace the keyring as an operator does: write a copy, rename it over.
fn write_keyring(path: &Path, issuers: &[&Issuer]) {
    let mut text = issuers
        .iter()
        .map(|issuer| issuer.public_spec())
        .collect::<Vec<_>>()
        .join("\n");
    text.push('\n');
    let staged = path.with_extension("new");
    std::fs::write(&staged, text).unwrap();
    std::fs::rename(&staged, path).unwrap();
}

struct Daemon {
    addr: SocketAddr,
    root: PathBuf,
    keys: PathBuf,
    clock: Arc<ManualClock>,
    _directory: tempfile::TempDir,
}

/// A running daemon whose keyring holds `issuers`, at `NOW`.
fn daemon(issuers: &[&Issuer]) -> Daemon {
    daemon_with(issuers, Arc::new(NoSeam))
}

/// [`daemon`], announcing its seam points to `seam`.
fn daemon_with(issuers: &[&Issuer], seam: Arc<dyn Seam>) -> Daemon {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("olap");
    let keys = directory.path().join("keyring");
    write_keyring(&keys, issuers);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let clock = Arc::new(ManualClock::at(NOW));
    let config = Config {
        addr: addr.to_string(),
        keys_file: keys.clone(),
        settings: Settings {
            root: root.clone(),
            memory_limit: "256MB".to_owned(),
            threads: 1,
        },
        engine: ENGINE,
    };
    let serving = Arc::clone(&clock);
    std::thread::spawn(move || serve_with(&listener, config, serving, seam));
    Daemon {
        addr,
        root,
        keys,
        clock,
        _directory: directory,
    }
}

impl Daemon {
    /// The raw response, status line, headers and body, to `<method> /v1/<op>`.
    fn send(&self, method: &str, op: &str, authorization: Option<&str>, body: &str) -> Vec<u8> {
        send_to(self.addr, method, op, authorization, body)
    }

    fn post(&self, op: &str, authorization: Option<&str>, body: &str) -> Vec<u8> {
        self.send("POST", op, authorization, body)
    }

    fn call(&self, op: &str, credential: &str, body: &str) -> Vec<u8> {
        self.post(op, Some(&format!("Bearer {credential}")), body)
    }

    /// `POST /v1/<op>` with the credential `issuer`'s cell for `of` mints for it.
    fn by(&self, issuer: &Issuer, of: &TenantId, op: &str, body: &str) -> Vec<u8> {
        by_at(self.addr, issuer, of, op, body)
    }

    fn database_exists(&self, tenant: &TenantId) -> bool {
        match ENGINE {
            norn_cell::analytics::AnalyticalEngineId::DuckDb => {
                self.root.join(format!("{}.duckdb", tenant.as_str()))
            }
            norn_cell::analytics::AnalyticalEngineId::DataFusion => self
                .root
                .join("t")
                .join(tenant.as_str())
                .join("catalog.redb"),
        }
        .exists()
    }

    /// The landing attempts of `of` on disk.
    fn attempts(&self, of: &TenantId) -> Vec<String> {
        let scratch = self.root.join("t").join(of.as_str()).join("scratch");
        let mut names: Vec<String> = std::fs::read_dir(scratch).map_or_default(|entries| {
            entries
                .map(|entry| entry.unwrap().file_name().into_string().unwrap())
                .collect()
        });
        names.sort();
        names
    }
}

/// `POST /v1/<op>` to the daemon at `addr`, with `issuer`'s credential for `of`.
fn by_at(addr: SocketAddr, issuer: &Issuer, of: &TenantId, op: &str, body: &str) -> Vec<u8> {
    let credential = mint(issuer, of, op, body);
    send_to(
        addr,
        "POST",
        op,
        Some(&format!("Bearer {credential}")),
        body,
    )
}

/// The raw response, status line, headers and body, to `<method> /v1/<op>`.
fn send_to(
    addr: SocketAddr,
    method: &str,
    op: &str,
    authorization: Option<&str>,
    body: &str,
) -> Vec<u8> {
    let mut stream = TcpStream::connect(addr).unwrap();
    let authorization = authorization.map_or_default(|value| format!("authorization: {value}\r\n"));
    write!(
        stream,
        "{method} /v1/{op} HTTP/1.1\r\nhost: olapd\r\n{authorization}content-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
    let mut response = Vec::new();
    stream.read_to_end(&mut response).unwrap();
    response
}

fn status(response: &[u8]) -> &str {
    std::str::from_utf8(response.get(9..12).unwrap_or_default()).unwrap_or_default()
}

fn body(response: &[u8]) -> String {
    let text = String::from_utf8_lossy(response);
    text.split_once("\r\n\r\n")
        .map_or_default(|(_, body)| body.to_owned())
}

fn frontier(of: &TenantId) -> String {
    json!({ "tenant": of, "world": WORLD, "tables": [], "modelPin": "m" }).to_string()
}

fn sync(of: &TenantId, after: u64, through: u64) -> String {
    json!({
        "tenant": of, "world": WORLD, "after": after, "through": through, "rows": [],
        "modelPin": "m", "schemaPins": {}
    })
    .to_string()
}

fn export(of: &TenantId) -> String {
    json!({
        "tenant": of,
        "source": { "kind": "mirror", "world": WORLD, "table": "shop.Sale", "frontier": 3, "scope": "s" },
        "columns": [],
        "format": "jsonl",
    })
    .to_string()
}

/// The one refusal every refused credential gets.
fn refused(daemon: &Daemon) -> Vec<u8> {
    daemon.post("frontier", None, &frontier(&tenant("anyone")))
}

#[test]
fn a_cells_credential_reaches_nothing_of_another_cell_and_cannot_tell_it_exists() {
    crate::storage::assert_hegel(3, |case| {
        let seed = case.draw(norn_testkit::hegel::generators::integers::<u8>());
        let host = issuer("k1", seed);
        let daemon = daemon(&[&host]);
        let (a, b, vacant) = (
            tenant("org_a/prod"),
            tenant("org_b/prod"),
            tenant("org_v/prod"),
        );
        let as_a = |op: &str, body: &str| daemon.by(&host, &a, op, body);
        let as_b = |op: &str, body: &str| daemon.by(&host, &b, op, body);
        assert_eq!(status(&as_b("frontier", &frontier(&b))), "200");
        let synced = as_b("sync", &sync(&b, 0, 3));
        assert_eq!(status(&synced), "200", "{}", body(&synced));
        assert_eq!(body(&as_b("frontier", &frontier(&b))), r#"{"frontier":3}"#);
        assert_eq!(body(&as_a("frontier", &frontier(&a))), r#"{"frontier":0}"#);

        let uniform = refused(&daemon);
        assert_eq!(status(&uniform), "401");
        serde_json::from_str::<norn_cell::analytics::ExportRequest>(&export(&b)).unwrap();
        serde_json::from_str::<norn_cell::analytics::SyncRequest>(&sync(&b, 3, 9)).unwrap();
        assert_eq!(
            body(&uniform),
            r#"{"code":"analytics.unauthorized","detail":"the caller is not the cell"}"#
        );
        for (op, into_other, into_vacant) in [
            ("frontier", frontier(&b), frontier(&vacant)),
            ("sync", sync(&b, 3, 9), sync(&vacant, 3, 9)),
            ("export", export(&b), export(&vacant)),
        ] {
            let towards_other = as_a(op, &into_other);
            let towards_vacant = as_a(op, &into_vacant);
            assert_eq!(towards_other, towards_vacant, "{op}: B's existence shows");
            assert_eq!(
                towards_other, uniform,
                "{op}: unlike any other refused credential"
            );
            assert_eq!(
                daemon.post(op, Some("Bearer nonsense"), &into_other),
                uniform,
                "{op}"
            );
        }
        assert_eq!(body(&as_b("frontier", &frontier(&b))), r#"{"frontier":3}"#);
        assert!(daemon.database_exists(&b) && !daemon.database_exists(&vacant));
    });
}

#[test]
fn credential_lifetime_tracks_the_daemon_clock() {
    crate::storage::assert_hegel(3, |case| {
        let seed = case.draw(norn_testkit::hegel::generators::integers::<u8>());
        let host = issuer("k1", seed);
        let daemon = daemon(&[&host]);
        let a = tenant("org_a/prod");
        let denial = refused(&daemon);
        let request = frontier(&a);
        for ttl in [
            1,
            CREDENTIAL_LIFETIME_MS,
            MAX_CREDENTIAL_LIFETIME_MS,
            MAX_CREDENTIAL_LIFETIME_MS + 1,
        ] {
            let expires = NOW + ttl;
            let token = host.mint_until(&a, "frontier", request.as_bytes(), expires);
            for at in [NOW, expires - 1, expires, expires + 1] {
                daemon.clock.set(at);
                let answer = daemon.call("frontier", &token, &request);
                if at < expires && expires - at <= MAX_CREDENTIAL_LIFETIME_MS {
                    assert_eq!(status(&answer), "200");
                } else {
                    assert_eq!(answer, denial);
                }
            }
        }
    });
}

#[test]
fn only_active_keys_authorize_the_exact_signed_request() {
    crate::storage::assert_hegel(3, |case| {
        let seed = case.draw(norn_testkit::hegel::generators::integers::<u8>());
        let (old, new) = (issuer("old", seed), issuer("new", !seed));
        let daemon = daemon(&[&old]);
        let tenant = tenant("org_a/prod");
        let denial = refused(&daemon);
        let request = frontier(&tenant);
        let staging =
            json!({"tenant": &tenant,"world":"staging","tables":[],"modelPin":"m"}).to_string();
        let tokens = [&old, &new].map(|key| mint(key, &tenant, "frontier", &request));
        for mask in [1, 3, 2, 0] {
            let keys: Vec<_> = [&old, &new]
                .into_iter()
                .enumerate()
                .filter_map(|(i, k)| (mask & (1 << i) != 0).then_some(k))
                .collect();
            if keys.is_empty() {
                std::fs::remove_file(&daemon.keys).unwrap();
            } else {
                write_keyring(&daemon.keys, &keys);
            }
            for (i, key) in tokens.iter().enumerate() {
                for (op, data) in [
                    ("sync", sync(&tenant, 0, 3)),
                    ("export", export(&tenant)),
                    ("frontier", staging.clone()),
                    ("frontier", request.clone()),
                ] {
                    let response = daemon.call(op, key, &data);
                    if mask & (1 << i) != 0 && op == "frontier" && data == request {
                        assert_eq!(status(&response), "200");
                        assert_eq!(body(&response), r#"{"frontier":0}"#);
                    } else {
                        assert_eq!(response, denial);
                    }
                }
            }
        }
        std::fs::write(&daemon.keys, "not a keyring\n").unwrap();
        for token in tokens {
            assert_eq!(daemon.call("frontier", &token, &request), denial);
        }
    });
}

#[test]
fn malformed_bodies_and_unknown_routes_are_refused_before_routing() {
    crate::storage::assert_hegel(3, |case| {
        let seed = case.draw(norn_testkit::hegel::generators::integers::<u8>());
        let host = issuer("k1", seed);
        let daemon = daemon(&[&host]);
        let (a, b) = (tenant("org_a/prod"), tenant("org_b/prod"));
        let uniform = refused(&daemon);
        let other_request = mint(&host, &a, "frontier", &frontier(&a));
        for (op, body) in [
            ("frontier", "not json".to_owned()),
            ("frontier", "{}".to_owned()),
            ("frontier", json!({ "world": WORLD }).to_string()),
            ("frontier", json!({ "tenant": &a }).to_string()),
            ("nosuch", frontier(&a)),
            ("", frontier(&a)),
        ] {
            assert_eq!(
                daemon.post(op, Some("Bearer nonsense"), &body),
                uniform,
                "{op} {body}"
            );
            assert_eq!(daemon.post(op, None, &body), uniform, "{op} {body}");
            assert_eq!(
                daemon.call(op, &other_request, &body),
                uniform,
                "{op} {body}"
            );
        }
        for (op, body) in [
            ("frontier", "not json".to_owned()),
            ("frontier", json!({ "world": WORLD }).to_string()),
            ("nosuch", frontier(&b)),
            ("frontier", r#"{"tenant":"nope"}"#.to_owned()),
        ] {
            assert_eq!(daemon.by(&host, &a, op, &body), uniform, "{op} {body}");
        }
        let get = |authorization: Option<&str>| daemon.send("GET", "frontier", authorization, "");
        assert_eq!(get(None), uniform);
        assert_eq!(
            get(Some(&format!("Bearer {}", mint(&host, &a, "frontier", "")))),
            uniform
        );
        let signed_frontier = frontier(&a);
        let signed_auth = format!("Bearer {}", mint(&host, &a, "frontier", &signed_frontier));
        assert_eq!(
            status(&daemon.send("PUT", "frontier", Some(&signed_auth), &signed_frontier)),
            "404"
        );
        assert!(!daemon.database_exists(&a));
        let unknown = daemon.by(&host, &a, "nosuch", &frontier(&a));
        assert_eq!(status(&unknown), "404");
        let untyped = json!({ "tenant": &a, "world": WORLD }).to_string();
        assert_eq!(status(&daemon.by(&host, &a, "frontier", &untyped)), "400");
        assert!(!daemon.database_exists(&b));
    });
}

#[test]
fn a_caller_without_a_credential_is_refused_before_its_body() {
    crate::storage::assert_hegel(3, |case| {
        let seed = case.draw(norn_testkit::hegel::generators::integers::<u8>());
        let host = issuer("k1", seed);
        let daemon = daemon(&[&host]);
        let uniform = refused(&daemon);
        let expired = host.mint_until(&tenant("a"), "frontier", b"", NOW);
        let a = tenant("a");
        for authorization in [
            String::new(),
            "authorization: Bearer nonsense\r\n".to_owned(),
            format!("authorization: Bearer {expired}\r\n"),
            format!(
                "authorization: Bearer {}\r\n",
                issuer("k9", seed).mint(&a, "frontier", b"", NOW)
            ),
            format!(
                "authorization: Bearer {}\r\n",
                issuer("k1", !seed).mint(&a, "frontier", frontier(&a).as_bytes(), NOW)
            ),
            format!(
                "authorization: Bearer {}\r\n",
                host.mint(&a, "sync", frontier(&a).as_bytes(), NOW)
            ),
        ] {
            let started = Instant::now();
            let response = declare_huge_body(&daemon, &authorization);
            assert_eq!(response, uniform, "{authorization}");
            assert!(
                started.elapsed() < Duration::from_secs(5),
                "{authorization}"
            );
        }
    });
}

fn declare_huge_body(daemon: &Daemon, authorization: &str) -> Vec<u8> {
    let mut stream = TcpStream::connect(daemon.addr).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    write!(
        stream,
        "POST /v1/frontier HTTP/1.1\r\nhost: olapd\r\n{authorization}content-length: 67108864\r\n\r\n"
    )
    .unwrap();
    let mut response = Vec::new();
    stream.read_to_end(&mut response).unwrap();
    response
}

/// A connection that sends a partial head and then nothing.
fn idle(daemon: &Daemon) -> TcpStream {
    let mut stream = TcpStream::connect(daemon.addr).unwrap();
    stream.write_all(b"POST /v1/fron").unwrap();
    stream
}

#[test]
fn idle_and_forged_connections_never_hold_an_engine_worker() {
    crate::storage::assert_hegel(3, |case| {
        let seed = case.draw(norn_testkit::hegel::generators::integers::<u8>());
        let host = issuer("k1", seed);
        let daemon = daemon(&[&host]);
        let a = tenant("org_a/prod");
        let forged = format!(
            "authorization: Bearer {}\r\n",
            issuer("k1", !seed).mint(&a, "frontier", frontier(&a).as_bytes(), NOW)
        );
        let mut held: Vec<TcpStream> = (0..=ENGINE_WORKERS).map(|_| idle(&daemon)).collect();
        for _ in 0..4 {
            let mut stream = TcpStream::connect(daemon.addr).unwrap();
            write!(
                stream,
                "POST /v1/frontier HTTP/1.1\r\n{forged}content-length: 67108864\r\n\r\n"
            )
            .unwrap();
            held.push(stream);
        }
        assert!(held.len() > ENGINE_WORKERS && held.len() < MAX_PENDING_PER_PEER);
        let started = Instant::now();
        let answer = daemon.by(&host, &a, "frontier", &frontier(&a));
        assert_eq!(body(&answer), r#"{"frontier":0}"#, "{}", status(&answer));
        assert!(started.elapsed() < Duration::from_secs(5));
        drop(held);
    });
}

#[test]
fn a_flood_from_one_peer_is_answered_busy_past_its_share() {
    crate::storage::assert_hegel(3, |case| {
        let seed = case.draw(norn_testkit::hegel::generators::integers::<u8>());
        let host = issuer("k1", seed);
        let daemon = daemon(&[&host]);
        let flood: Vec<TcpStream> = (0..MAX_PENDING_PER_PEER).map(|_| idle(&daemon)).collect();
        let started = Instant::now();
        let mut extra = TcpStream::connect(daemon.addr).unwrap();
        extra
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut answer = Vec::new();
        extra.read_to_end(&mut answer).unwrap();
        assert_eq!(status(&answer), "503");
        assert_eq!(body(&answer), r#"{"code":"analytics.busy"}"#);
        assert!(started.elapsed() < Duration::from_secs(5));
        drop(flood);
    });
}

fn overlapping_store(objects: Vec<(String, Vec<u8>)>) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let barrier = Arc::new(Barrier::new(objects.len()));
    let objects = Arc::new(objects);
    std::thread::spawn(move || {
        for stream in listener.incoming().take(objects.len()) {
            let (barrier, objects) = (Arc::clone(&barrier), Arc::clone(&objects));
            std::thread::spawn(move || {
                let mut stream = stream.unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                let path = line.split_whitespace().nth(1).unwrap().to_owned();
                loop {
                    let mut header = String::new();
                    reader.read_line(&mut header).unwrap();
                    if header.trim().is_empty() {
                        break;
                    }
                }
                let bytes = &objects.iter().find(|(p, _)| *p == path).unwrap().1;
                let half = bytes.len() / 2;
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                    bytes.len()
                )
                .unwrap();
                stream.write_all(&bytes[..half]).unwrap();
                stream.flush().unwrap();
                barrier.wait();
                stream.write_all(&bytes[half..]).unwrap();
            });
        }
    });
    addr
}

#[test]
fn concurrent_landings_of_the_same_load_never_share_bytes() {
    crate::storage::assert_hegel(3, |case| {
        let seed = case.draw(norn_testkit::hegel::generators::integers::<u8>());
        let host = issuer("k1", seed);
        let daemon = daemon(&[&host]);
        let (a, b) = (tenant("org_a/prod"), tenant("org_b/prod"));
        let (bytes_a, bytes_b) = (rows_csv("a", 4000), rows_csv("b", 6000));
        let store = overlapping_store(vec![
            ("/a.csv".to_owned(), bytes_a.clone()),
            ("/b.csv".to_owned(), bytes_b.clone()),
        ]);
        let planted = daemon.root.join("tmp").join("load-same");
        std::fs::create_dir_all(daemon.root.join("tmp")).unwrap();
        std::fs::write(&planted, b"planted").unwrap();
        let request = |of: &TenantId, name: &str, bytes: &[u8]| {
            let mut request = land_request(of, format!("http://{store}/{name}.csv"), bytes);
            request.load.load = "same".into();
            request.load.file.uri = format!("s3://uploads/{name}.csv");
            request.landing = "same".into();
            request
        };
        let loads = [
            (
                a.clone(),
                serde_json::to_string(&request(&a, "a", &bytes_a)).unwrap(),
            ),
            (
                b.clone(),
                serde_json::to_string(&request(&b, "b", &bytes_b)).unwrap(),
            ),
        ];
        let (on, minting) = (&daemon, &host);
        let answers: Vec<Vec<u8>> = std::thread::scope(|scope| {
            let ((a_of, a_body), (b_of, b_body)) = (&loads[0], &loads[1]);
            let first = scope.spawn(move || on.by(minting, a_of, "land", a_body));
            let second = scope.spawn(move || on.by(minting, b_of, "land", b_body));
            vec![first.join().unwrap(), second.join().unwrap()]
        });
        for (answer, rows) in answers.iter().zip([4000, 6000]) {
            assert_eq!(status(answer), "200", "{}", body(answer));
            let landed: LandResponse = serde_json::from_str(&body(answer)).unwrap();
            assert_eq!((landed.load.rows, landed.load.rejected), (rows, 0));
        }
        assert_eq!(std::fs::read(&planted).unwrap(), b"planted");
    });
}

/// A landing of `bytes` (one text column `n`) by `of`, downloaded from `url`.
fn land_request(of: &TenantId, url: String, bytes: &[u8]) -> LandRequest {
    LandRequest {
        load: LoadRequest {
            tenant: of.clone(),
            table: TableSchema {
                name: "shop.Sale".to_owned(),
                columns: vec![Column {
                    id: "n".to_owned(),
                    kind: ColumnKind::Text,
                    nullable: false,
                    laws: Vec::new(),
                }],
                pin: "p1".to_owned(),
            },
            load: format!("l{}", body_digest(bytes)),
            file: FileSource {
                url,
                uri: "s3://uploads/sale.csv".to_owned(),
                sha256: body_digest(bytes),
                format: FileFormat::Csv,
            },
            headers: std::collections::BTreeMap::new(),
        },
        pins: ManifestPins {
            definitions_version: 1,
            model_hash: "model".to_owned(),
            binding: "binding".to_owned(),
            mapping: "mapping@sha".to_owned(),
            laws: "laws".to_owned(),
        },
        landing: format!("landing-{}", body_digest(bytes)),
        attempt: String::new(),
        checks: Vec::new(),
        residue_page: 64,
    }
}

/// The store of `landed`, the answer of `land`, to objects on `store`.
fn store_request(store: SocketAddr, land: &LandRequest, landed: &LandResponse) -> StoreRequest {
    let object = |sha: &str| StoredObject {
        uri: format!("s3://datasets/{sha}.parquet"),
        url: format!("http://{store}/put/{sha}"),
    };
    StoreRequest {
        land: LandRequest {
            attempt: landed.attempt.clone(),
            ..land.clone()
        },
        landed: landed.clone(),
        data: object(&landed.data.as_ref().unwrap().sha256),
        held: object(&landed.held.as_ref().unwrap().sha256),
    }
}

/// An object store: `GET /<name>` serves `objects[name]`, and `PUT` keeps
/// the body under its path. A `GET` of `gated` sends half its bytes, says so
/// on `started`, and sends the rest only once `release` is signalled, so a
/// test runs calls while that download is in flight, deterministically.
struct ObjectStore {
    addr: SocketAddr,
    puts: Arc<Mutex<std::collections::BTreeMap<String, Vec<u8>>>>,
}

fn object_store(
    objects: Vec<(String, Vec<u8>)>,
    gated: Option<(String, Sender<()>, Receiver<()>)>,
) -> ObjectStore {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let puts = Arc::new(Mutex::new(std::collections::BTreeMap::new()));
    let kept = Arc::clone(&puts);
    let gated = Arc::new(Mutex::new(gated));
    let objects = Arc::new(objects);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let (objects, kept, gated) =
                (Arc::clone(&objects), Arc::clone(&kept), Arc::clone(&gated));
            std::thread::spawn(move || {
                let mut stream = stream.unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                let mut parts = line.split_whitespace();
                let (method, path) = (
                    parts.next().unwrap().to_owned(),
                    parts.next().unwrap().to_owned(),
                );
                let mut length = 0_usize;
                loop {
                    let mut header = String::new();
                    reader.read_line(&mut header).unwrap();
                    if header.trim().is_empty() {
                        break;
                    }
                    if let Some((name, value)) = header.split_once(':')
                        && name.eq_ignore_ascii_case("content-length")
                    {
                        length = value.trim().parse().unwrap();
                    }
                }
                if method == "PUT" {
                    let mut sent = vec![0_u8; length];
                    reader.read_exact(&mut sent).unwrap();
                    kept.lock().unwrap().insert(path, sent);
                    stream
                        .write_all(
                            b"HTTP/1.1 200 OK\r\ncontent-length: 0\r\nconnection: close\r\n\r\n",
                        )
                        .unwrap();
                    return;
                }
                let name = path.trim_start_matches('/');
                let bytes = &objects.iter().find(|(n, _)| n == name).unwrap().1;
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                    bytes.len()
                )
                .unwrap();
                let gate = {
                    let mut gated = gated.lock().unwrap();
                    if gated.as_ref().is_some_and(|(g, _, _)| g == name) {
                        gated.take()
                    } else {
                        None
                    }
                };
                match gate {
                    Some((_, started, release)) => {
                        let half = bytes.len() / 2;
                        stream.write_all(&bytes[..half]).unwrap();
                        stream.flush().unwrap();
                        started.send(()).unwrap();
                        release.recv().unwrap();
                        stream.write_all(&bytes[half..]).unwrap();
                    }
                    None => stream.write_all(bytes).unwrap(),
                }
            });
        }
    });
    ObjectStore { addr, puts }
}

fn rows_csv(prefix: &str, rows: usize) -> Vec<u8> {
    use std::fmt::Write as _;
    let mut text = String::from("n\n");
    for i in 0..rows {
        writeln!(text, "{prefix}{i:06}").unwrap();
    }
    text.into_bytes()
}

/// Runs `then` at the first `/v1/store` that returned from the engine.
#[derive(Default)]
struct AfterStore(Mutex<Option<Box<dyn FnOnce() + Send>>>);

impl Seam for AfterStore {
    fn stored(&self, _tenant: &TenantId, _stored: bool) {
        let then = self.0.lock().unwrap().take();
        if let Some(then) = then {
            then();
        }
    }
}

#[test]
fn a_store_never_removes_a_landing_made_while_it_finishes() {
    crate::storage::assert_hegel(3, |case| {
        let seed = case.draw(norn_testkit::hegel::generators::integers::<u8>());
        let host = issuer("k1", seed);
        let seam = Arc::new(AfterStore::default());
        let shared: Arc<dyn Seam> = Arc::<AfterStore>::clone(&seam);
        let daemon = daemon_with(&[&host], shared);
        let of = tenant("org_a/prod");
        let (bytes_a, bytes_b) = (rows_csv("a", 300), rows_csv("b", 500));
        let store = object_store(
            vec![
                ("a.csv".to_owned(), bytes_a.clone()),
                ("b.csv".to_owned(), bytes_b.clone()),
            ],
            None,
        );
        let land_a = land_request(&of, format!("http://{}/a.csv", store.addr), &bytes_a);
        let answer = daemon.by(&host, &of, "land", &serde_json::to_string(&land_a).unwrap());
        assert_eq!(status(&answer), "200", "{}", body(&answer));
        let landed_a: LandResponse = serde_json::from_str(&body(&answer)).unwrap();
        assert_ne!(landed_a.attempt.len(), 0, "the daemon names the attempt");
        let land_b = land_request(&of, format!("http://{}/b.csv", store.addr), &bytes_b);
        let reused = LandRequest {
            attempt: landed_a.attempt.clone(),
            ..land_b.clone()
        };
        let b_answers = Arc::new(Mutex::new(Vec::new()));
        {
            let (addr, answers, of) = (daemon.addr, Arc::clone(&b_answers), of.clone());
            let (reused, fresh) = (
                serde_json::to_string(&reused).unwrap(),
                serde_json::to_string(&land_b).unwrap(),
            );
            *seam.0.lock().unwrap() = Some(Box::new(move || {
                let minting = issuer("k1", seed);
                let mut answers = answers.lock().unwrap();
                answers.push(by_at(addr, &minting, &of, "land", &reused));
                answers.push(by_at(addr, &minting, &of, "land", &fresh));
            }));
        }
        let stored_a = daemon.by(
            &host,
            &of,
            "store",
            &serde_json::to_string(&store_request(store.addr, &land_a, &landed_a)).unwrap(),
        );
        assert_eq!(status(&stored_a), "200", "{}", body(&stored_a));
        let b_answers = b_answers.lock().unwrap().clone();
        let [reused_answer, fresh_answer] = <[Vec<u8>; 2]>::try_from(b_answers).unwrap();
        assert_eq!(
            status(&reused_answer),
            "400",
            "a caller never names an attempt: {}",
            body(&reused_answer)
        );
        assert_eq!(status(&fresh_answer), "200", "{}", body(&fresh_answer));
        let landed_b: LandResponse = serde_json::from_str(&body(&fresh_answer)).unwrap();
        assert_ne!(landed_b.attempt, landed_a.attempt);
        assert_eq!(
            daemon.attempts(&of),
            vec![landed_b.attempt.clone()],
            "B's attempt survives A's store"
        );
        let stored_b = daemon.by(
            &host,
            &of,
            "store",
            &serde_json::to_string(&store_request(store.addr, &land_b, &landed_b)).unwrap(),
        );
        assert_eq!(status(&stored_b), "200", "{}", body(&stored_b));
        let puts = store.puts.lock().unwrap();
        assert!(puts.contains_key(&format!("/put/{}", landed_b.data.as_ref().unwrap().sha256)));
        assert_eq!(daemon.attempts(&of).len(), 0);
    });
}

#[test]
fn a_store_during_a_download_leaves_the_download_intact() {
    crate::storage::assert_hegel(3, |case| {
        let seed = case.draw(norn_testkit::hegel::generators::integers::<u8>());
        let host = issuer("k1", seed);
        let daemon = daemon(&[&host]);
        let of = tenant("org_a/prod");
        let bytes = rows_csv("s", 4000);
        let (started_tx, started) = channel();
        let (release, release_rx) = channel();
        let store = object_store(
            vec![("slow.csv".to_owned(), bytes.clone())],
            Some(("slow.csv".to_owned(), started_tx, release_rx)),
        );
        let land = land_request(&of, format!("http://{}/slow.csv", store.addr), &bytes);
        let land_body = serde_json::to_string(&land).unwrap();
        let addr = daemon.addr;
        let (landing_of, landing_body) = (of.clone(), land_body);
        let landing = std::thread::spawn(move || {
            by_at(
                addr,
                &issuer("k1", seed),
                &landing_of,
                "land",
                &landing_body,
            )
        });
        started.recv().unwrap();
        let [token] = <[String; 1]>::try_from(daemon.attempts(&of)).unwrap();
        let file = |sha: &str| norn_cell::analytics::LandedFile {
            sha256: sha.repeat(32),
            rows: 1,
            bytes: 1,
        };
        let early = LandResponse {
            landing: land.landing.clone(),
            attempt: token.clone(),
            load: norn_cell::analytics::LoadResponse {
                load: land.load.load.clone(),
                rows: 1,
                rejected: 0,
                reasons: std::collections::BTreeMap::new(),
                bytes: 1,
                millis: 0,
            },
            data: Some(file("ab")),
            held: Some(file("cd")),
            valid_time: Vec::new(),
            findings: std::collections::BTreeMap::new(),
            held_by_rules: 0,
            residue_total: 0,
            residue: Vec::new(),
            stored: None,
        };
        let early = serde_json::to_string(&store_request(store.addr, &land, &early)).unwrap();
        for _replay in 0..2 {
            let refused = daemon.by(&host, &of, "store", &early);
            assert_eq!(status(&refused), "422", "{}", body(&refused));
            assert!(
                body(&refused).contains("bulk.attempt_busy"),
                "{}",
                body(&refused)
            );
            assert_eq!(
                daemon.attempts(&of),
                vec![token.clone()],
                "the download is intact"
            );
        }
        release.send(()).unwrap();
        let answer = landing.join().unwrap();
        assert_eq!(status(&answer), "200", "{}", body(&answer));
        let landed: LandResponse = serde_json::from_str(&body(&answer)).unwrap();
        assert_eq!(
            (landed.attempt.as_str(), landed.load.rows),
            (token.as_str(), 4000)
        );
        let stored = daemon.by(
            &host,
            &of,
            "store",
            &serde_json::to_string(&store_request(store.addr, &land, &landed)).unwrap(),
        );
        assert_eq!(status(&stored), "200", "{}", body(&stored));
        let replayed = daemon.by(
            &host,
            &of,
            "store",
            &serde_json::to_string(&store_request(store.addr, &land, &landed)).unwrap(),
        );
        assert_eq!(
            (status(&replayed), body(&replayed)),
            (status(&stored), body(&stored))
        );
        assert_eq!(daemon.attempts(&of).len(), 0);
    });
}
