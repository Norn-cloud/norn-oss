//! recorded responses of an `ERPNext` site and an Odoo database, pulled
//! by the generic engine from each fixture pack's `norn.pull/1` profile, land as
//! canonical objects through the cell's own mapping path (`DevHost::ingest`).
//!
//! The responses are each API's first pages, recorded from the real APIs over
//! synthetic rows (fixtures/connectors/rest); a request for a later page gets an
//! empty page.
#![allow(
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::string_slice,
    clippy::too_many_lines,
    clippy::type_complexity,
    clippy::unwrap_in_result,
    reason = "recorded REST scenarios"
)]
use super::rest::{self, SYSTEMS, admit_and_model, admitted_input, cell_scope, root, secrets};
use norn_api::host::{DevHost, Ingested};
use norn_api::pull::{Limits, Pull, PullProfile, observation};
use norn_api::scope::CellScope;
use norn_api::sources::{ClaimError, HttpRequest, Sources, Step, Trigger};
use norn_cell::mapping_bundle::MappingInput;
use norn_cell::{CellStore, InstalledDefinitionInput, MappingOutcome, Model};
use norn_ir::{ArtifactEnvelope, RuntimeValue};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::OnceLock,
};

const RECORDED_AT: &str = "2026-11-12T12:00:00Z";
const EXTRACTED_AT_MS: u64 = 1_794_484_800_000;

fn artifact(path: &str) -> ArtifactEnvelope {
    rest::artifact(path).expect("fixture artifact")
}

fn artifacts() -> Vec<ArtifactEnvelope> {
    rest::artifacts().expect("REST catalog")
}

fn profile(system: &str) -> PullProfile {
    rest::profile(system).expect("REST profile")
}

fn recorded(system: &str) -> rest::RecordedPages {
    rest::recorded(system).expect("recorded REST pages")
}

fn empty_page(profile: &PullProfile, dataset: &str) -> Value {
    rest::empty_page(profile, dataset).expect("feed for dataset")
}

fn host() -> DevHost<norn_cell::engine::NativeEngine> {
    static CATALOG: OnceLock<(Model, InstalledDefinitionInput)> = OnceLock::new();
    let (model, input) =
        CATALOG.get_or_init(|| admit_and_model(&artifacts()).expect("admitted REST catalog"));
    rest::installed_host(model.clone(), input.clone(), cell_scope()).expect("host")
}

fn host_with(artifacts: &[ArtifactEnvelope]) -> DevHost<norn_cell::engine::NativeEngine> {
    host_in(artifacts, cell_scope())
}

fn host_in(
    artifacts: &[ArtifactEnvelope],
    scope: CellScope,
) -> DevHost<norn_cell::engine::NativeEngine> {
    let (model, input) = admit_and_model(artifacts).expect("admitted REST catalog");
    rest::installed_host(model, input, scope).expect("host")
}

/// Pull every feed of `system` from its recordings; the rows as cell inputs.
fn pull(
    system: &str,
    watermarks: BTreeMap<String, norn_api::pull::Watermark>,
) -> (
    Vec<(norn_kernel::Observed<RuntimeValue>, MappingInput)>,
    BTreeMap<String, norn_api::pull::Watermark>,
) {
    let profile = profile(system);
    let mut pages = recorded(system);
    let mut pull = Pull::new(profile.clone(), watermarks, Limits::default());
    let mut rows = Vec::new();
    while let Some(request) = pull.next_request() {
        let (status, body) = pages
            .remove(&request.dataset)
            .unwrap_or_else(|| (200, empty_page(&profile, &request.dataset)));
        let page = pull
            .accept(status, body.to_string().as_bytes())
            .expect("a page in the declared shape");
        for row in page.rows {
            let raw = observation(&profile, &row, EXTRACTED_AT_MS).expect("sealed");
            rows.push((
                raw,
                MappingInput {
                    mapping: format!("{system}.rest.mapping"),
                    dataset: row.dataset.clone(),
                    connector_instance: "sandbox".into(),
                    partition: row.dataset,
                    recorded_at: norn_ir::provenance::UtcTimestamp(RECORDED_AT.into()),
                },
            ));
        }
        pull.confirm(&page.advance);
    }
    (rows, pull.watermarks().clone())
}

fn count(outcomes: &[Ingested], wanted: &MappingOutcome) -> usize {
    outcomes.iter().filter(|o| &o.outcome == wanted).count()
}

#[test]
fn rest_rows_land_through_the_mapping_path_once() {
    let host = host();
    for system in SYSTEMS {
        let (rows, watermarks) = pull(system, BTreeMap::new());
        assert_ne!(rows, [], "{system} pulled nothing");
        let outcomes = host.ingest(&rows).expect("ingested");
        let quarantined: Vec<_> = outcomes
            .iter()
            .filter(|o| matches!(o.outcome, MappingOutcome::Quarantined(_)))
            .collect();
        assert_eq!(quarantined.len(), 0, "{system}: {quarantined:#?}");
        assert_eq!(
            count(&outcomes, &MappingOutcome::Landed),
            rows.len(),
            "{system}"
        );
        // The same source events again are the same observations: nothing lands twice.
        let again = host.ingest(&rows).expect("re-ingested");
        assert_eq!(
            count(&again, &MappingOutcome::AlreadyLanded),
            rows.len(),
            "{system}"
        );
        // Every feed's watermark is its last row's position.
        let profile = profile(system);
        assert_eq!(
            watermarks.keys().collect::<BTreeSet<_>>(),
            profile
                .feeds
                .iter()
                .map(|f| &f.dataset)
                .collect::<BTreeSet<_>>()
        );
    }
}

#[test]
fn a_row_without_a_canonical_reference_is_quarantined_with_its_reason() {
    let host = host();
    let (mut rows, _) = pull("odoo", BTreeMap::new());
    let (raw, input) = rows
        .iter_mut()
        .find(|(_, input)| input.dataset == "product.product")
        .expect("a product row");
    let RuntimeValue::Object(object) = &mut raw.input else {
        panic!("a raw observation is an object")
    };
    let mut payload = object["payload"].clone();
    let RuntimeValue::Object(fields) = &mut payload else {
        panic!("the payload is an object")
    };
    fields.insert("x_norn_ref".into(), RuntimeValue::Null);
    let digest = norn_ir::canonical::HashProfile::Norn1
        .hash_json(serde_json::to_string(&payload).expect("payload"))
        .expect("digest");
    object.insert("payload".into(), payload);
    object.insert("payload_digest".into(), RuntimeValue::String(digest));
    object.insert("event_id".into(), RuntimeValue::String("edited".into()));
    let one = vec![(raw.clone(), input.clone())];
    let outcome = host.ingest(&one).expect("captured");
    assert!(
        matches!(&outcome[0].outcome, MappingOutcome::Quarantined(codes) if !codes.is_empty()),
        "{outcome:#?}"
    );
}

#[test]
fn rest_mappings_pin_their_source_schemas() {
    let pairs = [
        (
            "fixtures/packs/erpnext-rest",
            "erpnext.rest",
            "fixtures/packs/erpnext-rest/rest.ts",
        ),
        (
            "fixtures/packs/odoo-rest",
            "odoo.rest",
            "fixtures/packs/odoo-rest/rest.ts",
        ),
        (
            "registry/packs/sources",
            "norn.connect",
            "registry/packs/sources/records.ts",
        ),
    ];
    let mut wrong = Vec::new();
    for (pack, stem, typed) in pairs {
        let source = artifact(&format!("{pack}/artifacts/{stem}.source.json"));
        let mapping = artifact(&format!("{pack}/artifacts/{stem}.mapping.json"));
        let pin = norn_checker::ArtifactRef::of(&source).expect("pin").sha256;
        let payload = serde_json::to_value(mapping.payload.to_json_value()).expect("payload");
        if payload["source"]["sha256"].as_str() != Some(pin.as_str()) {
            wrong.push(format!("PIN {stem}.source {pin} {typed}"));
        }
    }
    assert_eq!(wrong.len(), 0, "{}", wrong.join("\n"));
}

const CONFIG: &str = r#"[
  {"id": "erpnext.rest", "system": "erpnext", "label": "ERPNext REST", "connector": "erpnext.rest.connector",
   "mapping": "erpnext.rest.mapping", "instance": "sandbox", "baseUrl": "http://erpnext.example:8000",
   "orgId": "org_demo", "environmentId": "dev", "secretRefs": ["erpnext_rest_token"],
   "headers": {"X-Frappe-Site-Name": "frontend"}},
  {"id": "odoo.rest", "system": "odoo", "label": "Odoo REST", "connector": "odoo.rest.connector",
   "mapping": "odoo.rest.mapping", "instance": "sandbox", "baseUrl": "http://odoo.example:8069",
   "orgId": "org_demo", "environmentId": "dev", "secretRefs": ["odoo_rest_api_key"]}
]"#;

/// The sandbox's single-label hosts, which a deployment admits by listing
/// them (SYNC-URL-1, `NORN_SOURCE_ALLOWED_HOSTS`).
const SANDBOX_HOSTS: &str = "erpnext.example,odoo.example";

fn sources() -> Sources {
    sources_in(&cell_scope(), CONFIG)
}

fn sources_in(scope: &CellScope, config: &str) -> Sources {
    Sources::with_allowed_hosts(scope, config, &secrets(), SANDBOX_HOSTS)
        .unwrap_or_else(|error| panic!("configuration: {error}"))
}

/// Run one claimed sync of `id` against the recordings: each feed's first
/// request gets its recorded page (none when `replay` is false, as a source
/// with nothing new after the watermark answers), later ones an empty page.
fn sync(
    host: &DevHost<norn_cell::engine::NativeEngine>,
    sources: &mut Sources,
    id: &str,
    (system, replay): (&str, bool),
    now_ms: u64,
) -> (norn_api::sources::RunSummary, Vec<HttpRequest>) {
    let profile = profile(system);
    let mut pages = if replay {
        recorded(system)
    } else {
        BTreeMap::new()
    };
    let mut sent = Vec::new();
    let mut step = sources.step(host, id, None, now_ms);
    loop {
        match step {
            Step::Done(summary) => return (summary, sent),
            Step::Continue => step = sources.step(host, id, None, now_ms),
            Step::Request(request) => {
                let feed = profile
                    .feeds
                    .iter()
                    .find(|f| request.url.contains(f.request.path.as_str()))
                    .expect("a declared feed");
                let (status, body) = pages
                    .remove(&feed.dataset)
                    .unwrap_or_else(|| (200, empty_page(&profile, &feed.dataset)));
                sent.push(request);
                step = sources.step(
                    host,
                    id,
                    Some((status, body.to_string().as_bytes())),
                    now_ms,
                );
            }
        }
    }
}

#[test]
fn a_manual_sync_lands_rows_and_reports_the_connection_as_objects() {
    let host = host();
    let mut sources = sources();
    sources
        .claim(
            "erpnext.rest",
            Trigger::Manual,
            "user:owner@demo",
            1_794_484_800_000,
        )
        .expect("claimed");
    assert_eq!(
        sources.claim(
            "erpnext.rest",
            Trigger::Manual,
            "user:other@demo",
            1_794_484_800_001
        ),
        Err(ClaimError::Running)
    );
    let (summary, sent) = sync(
        &host,
        &mut sources,
        "erpnext.rest",
        ("erpnext", true),
        1_794_484_800_000,
    );
    assert_eq!(summary.outcome, "ok", "{summary:#?}");
    assert!(summary.rows_read > 0);
    assert_eq!(summary.rows_landed, summary.rows_read);
    // Credentials and the site header ride every request; the URL is the base plus the planned path.
    for request in &sent {
        assert!(
            request
                .url
                .starts_with("http://erpnext.example:8000/api/resource/")
        );
        assert!(
            request
                .headers
                .contains(&("Authorization".into(), "token key:secret".into()))
        );
        assert!(
            request
                .headers
                .contains(&("X-Frappe-Site-Name".into(), "frontend".into()))
        );
    }
    let connection = host
        .host_object("source.Connection", "erpnext.rest")
        .expect("read")
        .expect("the connection object");
    assert_eq!(
        connection.get("status").and_then(RuntimeValue::as_str),
        Some("ok")
    );
    let watermark: BTreeMap<String, Value> = serde_json::from_str(
        connection
            .get("watermark")
            .and_then(RuntimeValue::as_str)
            .expect("watermark"),
    )
    .expect("watermark JSON");
    assert_eq!(watermark.len(), 4);
    let run = host
        .host_object("source.SyncRun", &summary.run)
        .expect("read")
        .expect("the run object");
    assert_eq!(
        run.get("run_by").and_then(RuntimeValue::as_str),
        Some("user:owner@demo")
    );
    assert_eq!(
        run.get("trigger").and_then(RuntimeValue::as_str),
        Some("manual")
    );
    // The next sync starts from the recorded watermark, read back from the cell.
    sources
        .claim(
            "erpnext.rest",
            Trigger::Manual,
            "user:owner@demo",
            1_794_484_900_000,
        )
        .expect("claimed again");
    let (again, sent) = sync(
        &host,
        &mut sources,
        "erpnext.rest",
        ("erpnext", false),
        1_794_484_900_000,
    );
    assert_eq!(again.outcome, "ok");
    let party = watermark["Party"]["version"]
        .as_str()
        .expect("version")
        .replace(' ', "%20");
    assert!(
        sent[0].url.contains(&party.replace(':', "%3A")),
        "{}",
        sent[0].url
    );
}

#[test]
fn the_schedule_claims_each_due_connection_once_as_its_own_principal() {
    let host = host();
    let mut sources = sources();
    let t0 = 1_794_484_800_000;
    let first = sources.due(t0).expect("a never-synced connection is due");
    assert_eq!(sources.due(t0), None, "one sync runs at a time");
    let mut synced = Vec::new();
    let mut next = Some(first);
    while let Some(id) = next {
        let system = id[..id.find('.').expect("dotted")].to_owned();
        let (summary, _) = sync(&host, &mut sources, &id, (&system, true), t0);
        assert_eq!(summary.outcome, "ok", "{summary:#?}");
        let run = host
            .host_object("source.SyncRun", &summary.run)
            .expect("read")
            .expect("run");
        assert_eq!(
            run.get("run_by").and_then(RuntimeValue::as_str),
            Some(format!("connection:{id}").as_str())
        );
        assert_eq!(
            run.get("trigger").and_then(RuntimeValue::as_str),
            Some("schedule")
        );
        synced.push(id);
        next = sources.due(t0);
    }
    assert_eq!(synced.len(), 2, "each due connection ran once: {synced:?}");
    assert_eq!(
        sources.due(t0 + 60_000),
        None,
        "not due again within 15 minutes"
    );
    assert!(sources.due(t0 + 15 * 60_000).is_some());
}

/// The error a step that ends at once fails with.
fn failed_at_once(
    host: &DevHost<norn_cell::engine::NativeEngine>,
    sources: &mut Sources,
    id: &str,
) -> String {
    match sources.step(host, id, None, EXTRACTED_AT_MS) {
        Step::Done(summary) => {
            assert_eq!(summary.outcome, "failed", "{summary:#?}");
            summary.error.map_or_else(String::new, |(code, _)| code)
        }
        other @ (Step::Request(_) | Step::Continue) => {
            panic!("expected a failed run, got {other:?}")
        }
    }
}

/// SOURCE-SCOPE-1: a second cell, in another org or another
/// environment, with the same connector and mapping definitions, the same
/// server configuration and the same secrets, never reaches the first cell's
/// connections or credentials: a manual claim finds no such connection, the
/// schedule claims none, and a connection the operator gives it under the same
/// connector never resolves the first cell's secret. A connection stepped in
/// a cell it does not belong to fails before any request, manual or
/// scheduled, and one secret bound in two scopes refuses the configuration.
#[test]
fn another_cell_never_syncs_with_this_cells_connection_or_secret() -> Result<(), String> {
    let theirs = |other: &CellScope, refs: &[&str]| {
        let mut config: Vec<Value> =
            serde_json::from_str(CONFIG).map_err(|error| error.to_string())?;
        config.push(
            json!({"id": "erpnext.other", "system": "erpnext", "label": "Theirs",
            "connector": "erpnext.rest.connector", "mapping": "erpnext.rest.mapping",
            "instance": "sandbox", "baseUrl": "http://erpnext.example:8000",
            "orgId": other.org_id, "environmentId": other.environment_id, "secretRefs": refs}),
        );
        Ok::<String, String>(Value::Array(config).to_string())
    };
    let t0 = EXTRACTED_AT_MS;
    for other in [
        CellScope {
            org_id: "org_other".into(),
            environment_id: "dev".into(),
        },
        CellScope {
            org_id: "org_demo".into(),
            environment_id: "prod".into(),
        },
    ] {
        let config = theirs(&other, &[])?;
        let host = host_in(&artifacts(), other.clone());
        let mut recorded_run = None;
        for (manual, expected_trigger, actor) in [
            (true, "manual", "user:admin@other"),
            (false, "schedule", "connection:erpnext.other"),
        ] {
            let mut selected = sources_in(&other, &config);
            let ids: Vec<_> = selected
                .connections()
                .iter()
                .map(|connection| connection.id.as_str())
                .collect();
            assert_eq!(ids, ["erpnext.other"]);
            if manual {
                assert_eq!(
                    selected.claim("erpnext.rest", Trigger::Manual, actor, t0),
                    Err(ClaimError::Unknown)
                );
                selected
                    .claim("erpnext.other", Trigger::Manual, actor, t0)
                    .map_err(|error| format!("their own connection: {error:?}"))?;
            } else {
                assert_eq!(selected.due(t0).as_deref(), Some("erpnext.other"));
            }
            let Step::Done(summary) = selected.step(&host, "erpnext.other", None, t0) else {
                panic!("an unbound secret must fail before making a request");
            };
            assert_eq!(summary.outcome, "failed", "{summary:#?}");
            assert_eq!(
                summary.error.as_ref().map(|(code, _)| code.as_str()),
                Some("source.secret_unbound")
            );
            if let Some(previous) = &recorded_run {
                assert_ne!(
                    previous, &summary.run,
                    "same-ms runs have distinct identities"
                );
            }
            recorded_run = Some(summary.run.clone());
            let run = host
                .host_object("source.SyncRun", &summary.run)
                .expect("read")
                .expect("durable run");
            assert_eq!(
                run.get("trigger").and_then(RuntimeValue::as_str),
                Some(expected_trigger)
            );
            assert_eq!(
                run.get("run_by").and_then(RuntimeValue::as_str),
                Some(actor)
            );
            assert_eq!(selected.due(t0), None, "nothing else is theirs to sync");

            let mut foreign = sources_in(&cell_scope(), &config);
            let id = if manual {
                foreign
                    .claim("erpnext.rest", Trigger::Manual, "user:owner@demo", t0)
                    .map_err(|error| format!("claimed: {error:?}"))?;
                "erpnext.rest".to_owned()
            } else {
                foreign.due(t0).ok_or("nothing due")?
            };
            assert_eq!(
                failed_at_once(&host, &mut foreign, &id),
                "source.scope_mismatch"
            );
        }
        // One secret bound by connections of two scopes is refused outright.
        let shared = theirs(&other, &["erpnext-rest-token"])?;
        let refused = Sources::with_allowed_hosts(&other, &shared, &secrets(), SANDBOX_HOSTS)
            .err()
            .ok_or("a secret in two scopes was accepted")?;
        assert!(
            refused.contains("NORN_SECRET_ERPNEXT_REST_TOKEN"),
            "{refused}"
        );
    }
    Ok(())
}

#[test]
fn a_refused_read_fails_the_run_and_says_why() {
    let host = host();
    let mut sources = sources();
    sources
        .claim(
            "odoo.rest",
            Trigger::Manual,
            "user:owner@demo",
            1_794_484_800_000,
        )
        .expect("claimed");
    let Step::Request(_) = sources.step(&host, "odoo.rest", None, 1_794_484_800_000) else {
        panic!("a first request")
    };
    let Step::Done(summary) =
        sources.step(&host, "odoo.rest", Some((401, b"{}")), 1_794_484_800_000)
    else {
        panic!("the run ends")
    };
    assert_eq!(summary.outcome, "failed");
    assert_eq!(
        summary.error.as_ref().map(|e| e.0.as_str()),
        Some("source.http_status")
    );
    let connection = host
        .host_object("source.Connection", "odoo.rest")
        .expect("read")
        .expect("connection");
    assert_eq!(
        connection.get("status").and_then(RuntimeValue::as_str),
        Some("failed")
    );
    assert!(!sources.running("odoo.rest"));
}

/// Dedicated keys, additive measures, and inferred nullable columns all
/// survive standard upload admission and ingestion.
#[test]
fn csv_upload_matrix_preserves_declared_and_inferred_schema_semantics() {
    use norn_api::uploads::{
        ColumnChoice, ColumnKind, LoadRequest, generate, install, load_rows, parse_csv, sha256_hex,
    };
    let measure = |id: &str, kind| ColumnChoice {
        id: id.into(),
        kind,
        include: true,
        measure: true,
    };
    for (name, csv, columns, key) in [
        (
            "Stock",
            "SKU,Units,Price\nA-1,3,1.50\nA-2,4,2.25\n",
            vec![
                measure("units", ColumnKind::Integer),
                measure("price", ColumnKind::Decimal),
            ],
            vec!["sku".into()],
        ),
        (
            "Sales",
            "Region,Units,Price,Shipped at\nnorth,3,1.50,2026-01-01T00:00:00Z\nsouth,,2,\n",
            vec![],
            vec![],
        ),
    ] {
        let host = host();
        let uri = format!("s3://uploads/demo/{}.csv", name.to_ascii_lowercase());
        let table = parse_csv(csv).expect("parsed");
        let sha = sha256_hex(csv.as_bytes());
        let request = LoadRequest {
            type_name: name.into(),
            columns,
            key,
            sha256: None,
        };
        let generated =
            generate(&table, &request, &uri, &sha, "2026-11-12T12:00:00.000Z").expect("generated");
        assert!(install(&host, &generated, 2).expect("installed") > 1);
        let load =
            || load_rows(&host, &generated, &table, &uri, &sha, EXTRACTED_AT_MS).expect("loaded");
        let loaded = load();
        assert_eq!(
            (
                loaded.rows_read,
                loaded.rows_landed,
                loaded.rows_quarantined
            ),
            (2, 2, 0),
            "{loaded:#?}"
        );
        if name == "Sales" {
            let second = host
                .host_object("upload.Sales", &format!("{uri}#row=2"))
                .expect("read")
                .expect("row 2");
            assert_eq!(second.get("units"), Some(&RuntimeValue::Null));
            assert_eq!(second.get("shipped_at"), Some(&RuntimeValue::Null));
            assert_eq!(
                second.get("region").and_then(RuntimeValue::as_str),
                Some("south")
            );
            assert_eq!(load().rows_landed, 2);
            let (rows, _) = pull("odoo", BTreeMap::new());
            assert!(
                host.ingest(&rows)
                    .expect("ingested")
                    .iter()
                    .all(|o| !matches!(o.outcome, MappingOutcome::Quarantined(_)))
            );
        }
    }
}

/// SYNC-INSTANCE-1 and SYNC-URL-1: configuration the cell refuses before
/// any sync, a connection claiming the cell's own instance or a plain-HTTP
/// public base URL.
#[test]
fn configuration_refuses_the_cells_own_instance_and_a_public_http_base() {
    let one = |instance: &str, base: &str| {
        format!(
            r#"[{{"id": "x", "system": "erpnext", "label": "X", "connector": "c", "mapping": "m", "instance": "{instance}", "baseUrl": "{base}", "orgId": "org_demo", "environmentId": "dev", "secretRefs": []}}]"#
        )
    };
    let refused = |config: String| {
        Sources::new(&cell_scope(), &config, &BTreeMap::new())
            .err()
            .unwrap_or_else(|| panic!("accepted: {config}"))
    };
    assert!(refused(one("cell", "https://erp.example.test")).contains("the cell's own"));
    assert!(refused(one("sandbox", "http://erp.example.test")).contains("base URL"));
    assert!(
        Sources::new(
            &cell_scope(),
            &one("sandbox", "https://erp.example.test"),
            &BTreeMap::new()
        )
        .is_ok()
    );
    // An internal host is refused unless the operator lists it.
    assert!(refused(one("sandbox", "http://erpnext.example:8000")).contains("base URL"));
    assert!(refused(one("sandbox", "https://169.254.169.254")).contains("base URL"));
    assert!(
        Sources::with_allowed_hosts(
            &cell_scope(),
            &one("sandbox", "http://erpnext.example:8000"),
            &BTreeMap::new(),
            SANDBOX_HOSTS
        )
        .is_ok()
    );
}

/// The scanned-document extractor as a pull source: its recorded page
/// (`POST /extractions`) pulls through `docs.scans.connector` into Scanned
/// Document rows carrying exactly the fields `docs.scans.source` declares,
/// lines and evidence nested, and a later sync asks for rows after the
/// recorded (version, id).
#[test]
fn the_scans_connector_pulls_extractor_rows_into_the_source_schema_fields() {
    let connector = artifact("fixtures/packs/scans-pull/artifacts/docs.scans.connector.json");
    let payload = serde_json::to_value(connector.payload.to_json_value()).expect("payload");
    let profile = PullProfile::from_connector(&payload)
        .expect("valid profile")
        .expect("a pull profile");
    assert_eq!(profile.source, "synthetic-scans");
    let schema = artifact("fixtures/packs/scans/artifacts/docs.scans.source.json");
    let schema = serde_json::to_value(schema.payload.to_json_value()).expect("schema");
    assert_eq!(schema["source"]["system"], "synthetic-scans");
    let declared: BTreeSet<&str> = schema["fields"]
        .as_array()
        .expect("fields")
        .iter()
        .filter(|f| f["dataset"] == "Scanned Document")
        .map(|f| f["name"].as_str().expect("name"))
        .collect();
    let feed = &profile.feeds[0];
    assert_eq!(
        feed.fields
            .keys()
            .map(String::as_str)
            .collect::<BTreeSet<_>>(),
        declared
    );

    let page = std::fs::read(root().join("fixtures/connectors/scans/extractions.page.json"))
        .expect("recorded page");
    let mut pull = Pull::new(profile.clone(), BTreeMap::new(), Limits::default());
    let first = pull.next_request().expect("a first request");
    assert_eq!(
        (first.method, first.path.as_str()),
        ("POST", "/extractions")
    );
    let body: Value = serde_json::from_str(first.body.as_deref().expect("a body")).expect("JSON");
    assert_eq!(body, json!({"after": ["", ""], "limit": 100}));
    let accepted = pull
        .accept(200, &page)
        .expect("a page in the declared shape");
    let rows = &accepted.rows;
    assert_eq!(rows.len(), 10);
    let nested = |row: &norn_api::pull::Row, field: &str| {
        row.payload
            .get(field)
            .and_then(RuntimeValue::as_array)
            .map_or_else(
                || panic!("{} has no {field} array", row.source_id),
                Vec::len,
            )
    };
    for row in rows {
        assert_eq!(row.dataset, "Scanned Document");
        assert!(row.source_id.starts_with("SCAN-"), "{}", row.source_id);
    }
    // Lines and evidence stay nested arrays (a report may print no lines).
    assert!(rows.iter().map(|r| nested(r, "lines")).sum::<usize>() > 0);
    assert!(rows.iter().all(|r| nested(r, "evidence") > 0));
    // A short page ends the feed; the next sync resumes after its last row.
    assert!(pull.next_request().is_none());
    pull.confirm(&accepted.advance);
    let mut resumed = Pull::new(profile, pull.watermarks().clone(), Limits::default());
    let next = resumed.next_request().expect("a resumed request");
    let body: Value = serde_json::from_str(next.body.as_deref().expect("a body")).expect("JSON");
    let last = rows.last().expect("rows");
    assert_eq!(
        body,
        json!({"after": [last.version, last.source_id], "limit": 100})
    );
}

/// Admits every `SyncSource` for `loader`; `uploader` holds only the
/// uploads grant, not a destination connection's.
struct UploadsOnly;

impl norn_api::authz::Authorizer for UploadsOnly {
    fn authorize(
        &self,
        request: &norn_api::authz::AccessRequest<'_>,
    ) -> Result<(), norn_api::refusal::Refusal> {
        match (&request.operation, request.actor) {
            (norn_api::authz::Operation::SyncSource(_), Some("loader")) => Ok(()),
            (norn_api::authz::Operation::SyncSource(target), Some("uploader"))
                if target == "upload" =>
            {
                Ok(())
            }
            _ => Err(norn_api::authz::read_denied()),
        }
    }
}

/// The completed uploads `u1` and `u2`.
struct OneUpload;

impl norn_api::analytics_routes::Uploads for OneUpload {
    fn record(&self, id: &str) -> Option<norn_api::analytics_routes::UploadRecord> {
        matches!(id, "u1" | "u2").then(|| norn_api::analytics_routes::UploadRecord {
            uri: format!("s3://uploads/demo/{id}.csv"),
            sha256: if id == "u1" { "ab" } else { "ba" }.repeat(32),
            content_type: "text/csv".into(),
            file_name: "items.csv".into(),
        })
    }
    fn issued(&self, id: &str, _scope_key: &str, uri: &str) -> bool {
        self.record(id).is_some_and(|record| record.uri == uri)
    }
    fn presigned_get(&self, uri: &str, _seconds: u64, _now_ms: u64) -> Option<String> {
        Some(format!("https://objects.example/{}", &uri["s3://".len()..]))
    }
    fn presigned_put(&self, key: &str, _seconds: u64, _now_ms: u64) -> Option<(String, String)> {
        Some((
            format!("https://objects.example/put/{key}"),
            format!("s3://uploads/{key}"),
        ))
    }
}

/// An engine that types three rows of every load and quarantines one, and
/// stores the files it lands; `between` runs between the landing and the
/// store (a change of the definitions while the files are in flight).
#[derive(Default)]
struct ThreeAndOne {
    landed: std::sync::Mutex<Vec<norn_cell::analytics::LandRequest>>,
    stored: std::sync::Mutex<Vec<norn_cell::analytics::StoreRequest>>,
    between: Option<Box<dyn Fn() + Send + Sync>>,
}

impl norn_api::analytics_routes::Transport for ThreeAndOne {
    fn capabilities(&self) -> norn_cell::analytics::EngineCapabilities {
        norn_cell::analytics::EngineCapabilities::DUCKDB
    }
    fn resumed(&self) -> Option<norn_api::analytics_routes::EngineAnswer> {
        None
    }
    fn call(
        &self,
        call: &norn_api::analytics_routes::EngineCall,
    ) -> Option<norn_api::analytics_routes::EngineAnswer> {
        let answer = match call.op.as_str() {
            "land" => {
                let request: norn_cell::analytics::LandRequest =
                    serde_json::from_str(&call.body).expect("a landing");
                let file = |rows: u64, byte: &str| norn_cell::analytics::LandedFile {
                    sha256: byte.repeat(32),
                    rows,
                    bytes: 128,
                };
                let answer = norn_cell::analytics::LandResponse {
                    landing: request.landing.clone(),
                    // OLAP-02: the engine mints the attempt.
                    attempt: "aMinted".to_owned(),
                    load: norn_cell::analytics::LoadResponse {
                        load: request.load.load.clone(),
                        rows: 3,
                        rejected: 1,
                        reasons: BTreeMap::from([("bulk.type".to_owned(), 1)]),
                        bytes: 64,
                        millis: 5,
                    },
                    data: Some(file(3, "cd")),
                    held: Some(file(1, "ef")),
                    valid_time: Vec::new(),
                    findings: BTreeMap::new(),
                    held_by_rules: 0,
                    residue_total: 0,
                    residue: Vec::new(),
                    stored: None,
                };
                self.landed.lock().expect("calls").push(request);
                if let Some(between) = &self.between {
                    between();
                }
                answer
            }
            "store" => {
                let request: norn_cell::analytics::StoreRequest =
                    serde_json::from_str(&call.body).expect("a store");
                for (object, file) in [
                    (&request.data, request.landed.data.as_ref().expect("data")),
                    (&request.held, request.landed.held.as_ref().expect("held")),
                ] {
                    assert!(
                        object.uri.ends_with(&format!("/{}.parquet", file.sha256)),
                        "an object is named by its digest: {}",
                        object.uri
                    );
                }
                let cache = norn_cell::analytics::dataset_cache_id(
                    &request.land.load.table,
                    &request.landed.data.as_ref().expect("data").sha256,
                    &request.landed.held.as_ref().expect("held").sha256,
                );
                let answer = norn_cell::analytics::LandResponse {
                    stored: Some(cache),
                    ..request.landed.clone()
                };
                self.stored.lock().expect("calls").push(request);
                answer
            }
            other => panic!("unexpected engine call {other}"),
        };
        Some(norn_api::analytics_routes::EngineAnswer {
            op: call.op.clone(),
            digest: call.digest.clone(),
            status: 200,
            body: serde_json::to_string(&answer).expect("answer"),
        })
    }
}

/// The upload type `upload.Items` and its admitted mapping, as `:define`
/// installs them for a CSV of `sku` and `qty`; `marked` marks the source
/// field `sku`.
fn items_host(marked: bool) -> DevHost<norn_cell::engine::NativeEngine> {
    install_items(host(), marked)
}

fn items_revision_host() -> DevHost<norn_cell::engine::NativeEngine> {
    let host = host_with(&[]);
    norn_api::sources::ensure_upload_records(&host, EXTRACTED_AT_MS).expect("sources pack");
    install_items(host, false)
}

fn install_items(
    host: DevHost<norn_cell::engine::NativeEngine>,
    marked: bool,
) -> DevHost<norn_cell::engine::NativeEngine> {
    let host = host.with_authorizer(UploadsOnly);
    let table = norn_api::uploads::parse_csv("sku,qty\nA,1\nB,2\n").expect("csv");
    let request: norn_api::uploads::LoadRequest =
        serde_json::from_value(json!({"typeName": "Items"})).expect("request");
    let mut generated = norn_api::uploads::generate(
        &table,
        &request,
        "s3://uploads/demo/u1.csv",
        &"ab".repeat(32),
        RECORDED_AT,
    )
    .expect("generated");
    if marked {
        // The `sku` field carries a declared marking; the mapping is bound
        // again to the marked source schema's own hash.
        let mut source_hash = None;
        let mut scope = Value::Null;
        for artifact in &mut generated.artifacts {
            if artifact.artifact_id != generated.source_schema {
                continue;
            }
            let mut value = serde_json::to_value(&*artifact).expect("value");
            for field in value["payload"]["fields"].as_array_mut().expect("fields") {
                if field["name"] == "sku" {
                    field["markings"] = json!(["pii.contact"]);
                }
            }
            scope = value["scope"].clone();
            *artifact = serde_json::from_value(value).expect("artifact");
            source_hash = Some(
                norn_checker::ArtifactRef::of(artifact)
                    .expect("hash")
                    .sha256,
            );
        }
        let source_hash = source_hash.expect("the source schema");
        for artifact in &mut generated.artifacts {
            let mut value = serde_json::to_value(&*artifact).expect("value");
            if value["kind"] == "mapping" {
                value["payload"]["source"]["sha256"] = json!(source_hash);
                *artifact = serde_json::from_value(value).expect("artifact");
            }
        }
        generated.artifacts.push(
            serde_json::from_value(json!({
                "irVersion": "0.1", "artifactId": "upload.markings.entity", "kind": "entity",
                "namespace": "upload", "name": "Markings", "version": "0.1.0", "lifecycle": "draft",
                "scope": scope, "dependencies": [], "provenance": {"source": "authoring_sdk"},
                "payload": {"entityVersion": "2.0", "markings": [{
                    "id": "pii.contact", "label": "Contact", "severity": "high",
                    "category": "pii.contact", "mask": {"kind": "redacted"}
                }]}
            }))
            .expect("markings"),
        );
    }
    norn_api::uploads::install(&host, &generated, EXTRACTED_AT_MS).expect("installed");
    host
}

fn scope() -> norn_api::scope::ScopeQuery {
    norn_api::scope::ScopeQuery {
        org_id: Some("org_demo".into()),
        environment_id: Some("dev".into()),
    }
}

fn items(upload: &str, key: Option<&str>) -> String {
    let mut body = json!({"uploadId": upload, "objectType": "upload.Items"});
    if let Some(key) = key {
        body["requestKey"] = json!(key);
    }
    body.to_string()
}

fn load_items(
    host: &DevHost<norn_cell::engine::NativeEngine>,
    engine: &dyn norn_api::analytics_routes::Transport,
    upload: &str,
    key: Option<&str>,
) -> Result<norn_api::analytics_routes::NornDatasetLoad, norn_api::refusal::Refusal> {
    norn_api::analytics_routes::load_dataset(
        host,
        &scope(),
        Some("loader"),
        &items(upload, key),
        &OneUpload,
        engine,
        EXTRACTED_AT_MS,
    )
}

/// MANIFEST-COMMIT-1 / MANIFEST-CURRENT-1 / MANIFEST-CACHE-1: a dataset load
/// lands two files, stores each at the object its digest names, and commits
/// one manifest whose cache identity is made of those digests; the manifest
/// becomes the type's current dataset.
#[test]
fn a_dataset_load_commits_one_manifest_of_its_stored_files() {
    let host = items_host(false);
    let engine = ThreeAndOne::default();
    let loaded = load_items(&host, &engine, "u1", None).expect("loaded");
    let manifest = norn_api::analytics_routes::current_manifest(&host, "upload.Items")
        .expect("read")
        .expect("the current manifest");
    assert_eq!(manifest.hash, loaded.manifest);
    assert_eq!(manifest.commit_seq, loaded.commit_seq);
    assert_eq!(
        manifest.manifest.data.uri,
        format!(
            "s3://uploads/datasets/{}/upload.Items/{}.parquet",
            host.scope().key(),
            "cd".repeat(32)
        )
    );
    assert_eq!(
        manifest.manifest.load,
        norn_cell::analytics::dataset_cache_id(
            &manifest.manifest.table,
            &"cd".repeat(32),
            &"ef".repeat(32)
        ),
        "the cache identity is the committed digests'"
    );
    assert_eq!(
        (manifest.manifest.data.rows, manifest.manifest.held.rows),
        (3, 1)
    );
    let landed = engine.landed.lock().expect("calls");
    let stored = engine.stored.lock().expect("calls");
    assert_eq!((landed.len(), stored.len()), (1, 1));
    assert_eq!(
        manifest.manifest.pins, landed[0].pins,
        "the manifest commits the pins the landing ran by"
    );
    assert_eq!(
        (landed[0].attempt.as_str(), stored[0].land.attempt.as_str()),
        ("", "aMinted"),
        "a landing names no attempt; the store takes the one the engine minted"
    );
}

/// MANIFEST-01: a law installed while a landing is in flight refuses its
/// commit as stale: the landing was checked by the laws pinned at its first
/// step, and the commit takes those pins, never the definitions read again.
#[test]
fn a_law_installed_between_landing_and_commit_refuses_the_commit() {
    let host = std::sync::Arc::new(items_host(false));
    let installer = std::sync::Arc::clone(&host);
    let engine = ThreeAndOne {
        between: Some(Box::new(move || {
            let law: ArtifactEnvelope = serde_json::from_value(json!({
                "artifactId": "upload.items.qty_nonnegative.law", "kind": "law",
                "dependencies": [{"artifactId": "upload.Items.entity", "kind": "entity", "required": true, "version": "0.1.0"}],
                "irVersion": "0.1", "lifecycle": "active", "name": "qty_nonnegative", "namespace": "upload",
                "provenance": {"source": "system"}, "scope": {}, "version": "0.1.0",
                "payload": {"id": "qty_nonnegative", "lawVersion": "0.1", "modality": {"kind": "always"},
                    "owner": "upload", "provenance": {"source": "system"}, "rationale": "qty_nonnegative",
                    "response": {"kind": "predicate", "expression": "self.qty >= 0"},
                    "scope": {"objectTypes": ["upload.Items"], "root": {"kind": "entity", "id": "upload.Items"}},
                    "severity": "error", "subject": "upload.Items"}
            }))
            .expect("law");
            installer
                .install_artifacts(&[law], EXTRACTED_AT_MS + 1)
                .expect("a law installed in flight");
        })),
        ..ThreeAndOne::default()
    };
    let refused = load_items(&host, &engine, "u1", None).expect_err("stale");
    assert_eq!(
        (refused.status, refused.code.as_str()),
        (409, "dataset.stale_pins")
    );
    assert_eq!(
        engine.landed.lock().expect("calls")[0].checks,
        [],
        "the landing was checked by no law"
    );
    assert!(
        norn_api::analytics_routes::current_manifest(&host, "upload.Items")
            .expect("read")
            .is_none(),
        "nothing was admitted"
    );
}

/// The admitted Items mapping, renamed to its `revision`: an edit of the
/// mapping artifact that changes its pin and nothing it reads.
fn renamed_items_mapping(
    host: &DevHost<norn_cell::engine::NativeEngine>,
    revision: u64,
) -> ArtifactEnvelope {
    let active = host.active_definitions().expect("read").expect("installed");
    let set: Vec<Value> = serde_json::from_str(&active.canonical_set).expect("set");
    let mut mapping = set
        .into_iter()
        .find(|artifact| artifact["artifactId"] == "upload.items.mapping")
        .expect("the Items mapping");
    mapping["name"] = json!(format!("Items rows, revision {revision}"));
    serde_json::from_value(mapping).expect("envelope")
}

/// The active definitions version and the pin of its Items mapping, as a
/// manifest names it (`<id>@<sha256 of the canonical artifact>`).
fn items_mapping_pin(host: &DevHost<norn_cell::engine::NativeEngine>) -> (u64, String) {
    let active = host.active_definitions().expect("read").expect("installed");
    let set: Vec<Value> = serde_json::from_str(&active.canonical_set).expect("set");
    let mapping = set
        .iter()
        .find(|artifact| artifact["artifactId"] == "upload.items.mapping")
        .expect("the Items mapping");
    let pin = norn_api::analytics_routes::dataset_mapping_pin("upload.items.mapping", mapping)
        .expect("canonical bytes");
    (active.version, pin)
}

/// a mapping pin hashes the mapping's Norn1 canonical bytes, so the
/// same mapping spelled with its keys in another order, at any depth, pins
/// the same; a changed value pins differently.
#[test]
fn a_mapping_pin_is_stable_under_key_reordering() {
    use norn_api::analytics_routes::dataset_mapping_pin;
    let pin = |text: &str| {
        let mapping: Value = serde_json::from_str(text).expect("mapping");
        dataset_mapping_pin("m", &mapping).expect("pin")
    };
    let first = pin(
        r#"{"artifactId":"m","payload":{"source":{"schemaId":"s","table":"t"},"fields":[{"name":"a","to":"x"}]},"version":"1.0.0"}"#,
    );
    let reordered = pin(
        r#"{"version":"1.0.0","payload":{"fields":[{"to":"x","name":"a"}],"source":{"table":"t","schemaId":"s"}},"artifactId":"m"}"#,
    );
    assert_eq!(first, reordered, "key order never changes the pin");
    let expected = norn_api::uploads::sha256_hex(
        br#"{"artifactId":"m","payload":{"fields":[{"name":"a","to":"x"}],"source":{"schemaId":"s","table":"t"}},"version":"1.0.0"}"#,
    );
    assert_eq!(
        first,
        format!("m@{expected}"),
        "the pin is the canonical bytes' digest"
    );
    let changed = pin(
        r#"{"artifactId":"m","payload":{"source":{"schemaId":"s","table":"u"},"fields":[{"name":"a","to":"x"}]},"version":"1.0.0"}"#,
    );
    assert_ne!(first, changed, "a changed value changes the pin");
}

/// MANIFEST-01/03: mapping edits installed while loads run never commit a
/// manifest that pairs one revision's mapping with another's pins: every
/// committed manifest's mapping pin is the mapping of the definitions
/// version it is pinned to, and every other load refuses as stale. The
/// loads pause between them, so the edits are not starved of the cell.
#[test]
fn mapping_edits_racing_loads_never_commit_a_mixed_snapshot() {
    use std::sync::atomic::{AtomicBool, Ordering};
    /// Ends the loads however the edits end, a panic among them.
    struct Finished<'a>(&'a AtomicBool);
    impl Drop for Finished<'_> {
        fn drop(&mut self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }
    const EDITS: u64 = 12;
    let host = items_revision_host();
    let (version, pin) = items_mapping_pin(&host);
    let pins = std::sync::Mutex::new(BTreeMap::from([(version, pin)]));
    let done = AtomicBool::new(false);
    let committed = std::thread::scope(|threads| {
        threads.spawn(|| {
            let _finished = Finished(&done);
            for revision in 1..=EDITS {
                host.install_artifacts(
                    &[renamed_items_mapping(&host, revision)],
                    EXTRACTED_AT_MS + revision,
                )
                .expect("the edit installs");
                let (version, pin) = items_mapping_pin(&host);
                pins.lock().expect("pins").insert(version, pin);
            }
        });
        let engine = ThreeAndOne::default();
        let mut committed = Vec::new();
        loop {
            let last = done.load(Ordering::SeqCst);
            match load_items(&host, &engine, "u1", None) {
                Ok(_) => committed.push(
                    norn_api::analytics_routes::current_manifest(&host, "upload.Items")
                        .expect("read")
                        .expect("the committed manifest")
                        .manifest
                        .pins,
                ),
                Err(refused) => assert_eq!(
                    (refused.status, refused.code.as_str()),
                    (409, "dataset.stale_pins"),
                    "a racing load refuses only as stale"
                ),
            }
            if last {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        committed
    });
    assert_ne!(committed, [], "the last load commits");
    let pins = pins.into_inner().expect("pins");
    for manifest in &committed {
        assert_eq!(
            Some(&manifest.mapping),
            pins.get(&manifest.definitions_version),
            "a manifest pinned to version {} names that version's mapping",
            manifest.definitions_version
        );
    }
}

/// MANIFEST-01: an answer resumes a landing only if it names that landing's
/// whole identity; an answer of another landing of the same file (another
/// typing) is never continued.
#[test]
fn an_answer_of_another_landing_is_not_continued() {
    use norn_api::analytics_routes::{EngineAnswer, EngineCall, Transport};
    struct Forged(ThreeAndOne, std::sync::Mutex<Option<EngineAnswer>>);
    impl Transport for Forged {
        fn capabilities(&self) -> norn_cell::analytics::EngineCapabilities {
            self.0.capabilities()
        }
        fn resumed(&self) -> Option<EngineAnswer> {
            self.1.lock().expect("slot").take()
        }
        fn call(&self, call: &EngineCall) -> Option<EngineAnswer> {
            self.0.call(call)
        }
    }
    let host = items_host(false);
    let forged = norn_cell::analytics::LandResponse {
        landing: "another landing".into(),
        attempt: "a0".into(),
        load: norn_cell::analytics::LoadResponse {
            load: "l-other".into(),
            rows: 99,
            rejected: 0,
            reasons: BTreeMap::new(),
            bytes: 1,
            millis: 1,
        },
        data: Some(norn_cell::analytics::LandedFile {
            sha256: "00".repeat(32),
            rows: 99,
            bytes: 1,
        }),
        held: Some(norn_cell::analytics::LandedFile {
            sha256: "11".repeat(32),
            rows: 0,
            bytes: 1,
        }),
        valid_time: Vec::new(),
        findings: BTreeMap::new(),
        held_by_rules: 0,
        residue_total: 0,
        residue: Vec::new(),
        stored: Some("l-other".into()),
    };
    let engine = Forged(
        ThreeAndOne::default(),
        std::sync::Mutex::new(Some(EngineAnswer {
            op: "store".into(),
            digest: "not this landing".into(),
            status: 200,
            body: serde_json::to_string(&forged).expect("body"),
        })),
    );
    let loaded = load_items(&host, &engine, "u1", None).expect("loaded");
    assert_eq!((loaded.rows, loaded.data.sha256), (3, "cd".repeat(32)));
    assert_eq!(engine.0.landed.lock().expect("calls").len(), 1);
}

/// MANIFEST-04: first receipt per request key, independent of later mapping
/// revisions and of subsequent loads. Unkeyed requests always commit.
#[derive(Clone, Copy, Debug)]
enum LoadStep {
    Load(&'static str, Option<&'static str>),
    EditMapping,
}

fn assert_load_sequence(steps: &[LoadStep]) {
    let host = items_revision_host();
    let engine = ThreeAndOne::default();
    let mut bound = BTreeMap::new();
    let mut commits = 0_usize;
    let mut previous_seq = 0_u64;
    for (revision, step) in (1_u64..).zip(steps) {
        let LoadStep::Load(upload, key) = *step else {
            let (before, _) = items_mapping_pin(&host);
            host.install_artifacts(
                &[renamed_items_mapping(&host, revision)],
                EXTRACTED_AT_MS + revision,
            )
            .expect("install mapping edit");
            assert!(items_mapping_pin(&host).0 > before);
            continue;
        };
        let outcome = load_items(&host, &engine, upload, key);
        match key.and_then(|key| bound.get(key)) {
            Some((original, first)) if upload == *original => {
                let replay = outcome.expect("identical request replays");
                assert_eq!(
                    (replay.manifest, replay.receipt, replay.commit_seq),
                    *first,
                    "the retry keeps its first receipt"
                );
            }
            Some(_) => {
                let refused = outcome.expect_err("the key names a different request");
                assert_eq!(
                    (refused.status, refused.code.as_str()),
                    (409, "dataset.request_conflict")
                );
            }
            None => {
                let loaded = outcome.expect("new request commits");
                assert!(loaded.commit_seq > previous_seq);
                previous_seq = loaded.commit_seq;
                let current = norn_api::analytics_routes::current_manifest(&host, "upload.Items")
                    .expect("read")
                    .expect("current manifest");
                assert_eq!(current.commit_seq, loaded.commit_seq);
                assert_eq!(current.hash, loaded.manifest);
                commits = commits.saturating_add(1);
                if let Some(key) = key {
                    bound.insert(
                        key,
                        (upload, (loaded.manifest, loaded.receipt, loaded.commit_seq)),
                    );
                }
            }
        }
        assert_eq!(
            engine.landed.lock().expect("calls").len(),
            commits,
            "{step:?}"
        );
    }
}

#[test]
fn dataset_requests_preserve_first_receipts_through_edits_and_reloads() {
    use LoadStep::{EditMapping, Load};

    let keyed = Load("u1", Some("load-1"));
    let unkeyed = Load("u1", None);
    let conflict = Load("u2", Some("load-1"));
    assert_load_sequence(&[keyed, keyed, EditMapping, keyed, conflict, unkeyed, unkeyed]);
    let steps = proptest::sample::select(vec![
        keyed,
        conflict,
        Load("u2", Some("load-2")),
        unkeyed,
        EditMapping,
    ]);
    let config = proptest::test_runner::Config::with_cases(12);
    proptest::proptest!(config, |(program in proptest::collection::vec(steps, 1..=8))| {
        assert_load_sequence(&program);
    });
}

/// MANIFEST-03 + SYNC-REPORT-1: a dataset load is decided as an observation
/// load of the same rows: the uploads grant and the destination
/// connection's own, an admitted mapping onto the type, and no write-side
/// marking it cannot attach. It reaches the engine with a presigned URL and
/// is reported as a run of the type's `upload` connection.
#[test]
fn a_dataset_load_is_decided_as_an_observation_load_and_reported_as_its_run() {
    use norn_api::analytics_routes::load_dataset;
    let host = items_host(false);
    let engine = ThreeAndOne::default();
    for actor in [None, Some("viewer"), Some("uploader")] {
        let refused = load_dataset(
            &host,
            &scope(),
            actor,
            &items("u1", None),
            &OneUpload,
            &engine,
            0,
        )
        .expect_err("only the destination's loader loads");
        assert_eq!(refused.status, 403, "{actor:?}");
    }
    // canon.Item is mapped by two REST mappings: a load names one, and one
    // that computes its properties is not one bulk ingest can enforce.
    let canon = |mapping: Option<&str>| {
        let mut body = json!({"uploadId": "u1", "objectType": "canon.Item"});
        if let Some(mapping) = mapping {
            body["mapping"] = json!(mapping);
        }
        load_dataset(
            &host,
            &scope(),
            Some("loader"),
            &body.to_string(),
            &OneUpload,
            &engine,
            0,
        )
        .expect_err("refused")
    };
    assert_eq!(canon(None).status, 400);
    assert_eq!(
        canon(Some("erpnext.rest.mapping")).code,
        "bulk.unsupported_mapping"
    );
    assert_eq!(canon(Some("no.such.mapping")).code, "bulk.unmapped");
    let marked = items_host(true);
    let refused = load_dataset(
        &marked,
        &scope(),
        Some("loader"),
        &items("u1", None),
        &OneUpload,
        &engine,
        0,
    )
    .expect_err("a marked source field");
    assert_eq!(
        (refused.status, refused.code.as_str()),
        (422, "bulk.unsupported_marking")
    );
    assert_eq!(engine.landed.lock().expect("calls").len(), 0);
    let loaded = load_items(&host, &engine, "u1", None).expect("loaded");
    assert_eq!(
        (loaded.connection_id.as_str(), loaded.rows, loaded.rejected),
        ("upload.items", 3, 1)
    );
    let calls = engine.landed.lock().expect("calls");
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].load.table.name, "upload.Items");
    // The GET URL is signed into each land call; the landing's identity is
    // the request without it (MANIFEST-01).
    assert_eq!(
        calls[0].load.file.url,
        "https://objects.example/uploads/demo/u1.csv"
    );
    let text = |object: &norn_ir::RuntimeObject, field: &str| {
        object
            .get(field)
            .and_then(RuntimeValue::as_str)
            .map(str::to_owned)
    };
    let connection = host
        .host_object("source.Connection", "upload.items")
        .expect("read")
        .expect("the upload connection");
    for (field, value) in [
        ("system", "upload"),
        ("label", "items.csv"),
        ("target", "s3://uploads/demo/u1.csv"),
        ("auth", "presigned_upload"),
        ("status", "partial"),
        ("last_trigger", "upload"),
        ("quarantine_reasons", "bulk.type=1"),
        ("mapping_id", "upload.items.mapping"),
    ] {
        assert_eq!(text(&connection, field).as_deref(), Some(value), "{field}");
    }
    let run = host
        .host_object("source.SyncRun", &format!("upload.items/{EXTRACTED_AT_MS}"))
        .expect("read")
        .expect("the load's run");
    assert_eq!(text(&run, "run_by").as_deref(), Some("loader"));
    assert_eq!(text(&run, "outcome").as_deref(), Some("partial"));
    let count = |field: &str| run.get(field).and_then(RuntimeValue::as_i64);
    assert_eq!(
        (
            count("rows_read"),
            count("rows_landed"),
            count("rows_quarantined")
        ),
        (Some(4), Some(3), Some(1))
    );
}

/// The host issued nothing; every signing is counted.
#[derive(Default)]
struct IssuedNothing(std::sync::Mutex<usize>);

impl norn_api::analytics_routes::Uploads for IssuedNothing {
    fn record(&self, _id: &str) -> Option<norn_api::analytics_routes::UploadRecord> {
        None
    }
    fn issued(&self, _id: &str, _scope_key: &str, _uri: &str) -> bool {
        false
    }
    fn presigned_get(&self, uri: &str, _seconds: u64, _now_ms: u64) -> Option<String> {
        *self.0.lock().expect("signed") += 1;
        Some(format!("https://objects.example/{}", &uri["s3://".len()..]))
    }
    fn presigned_put(&self, key: &str, _seconds: u64, _now_ms: u64) -> Option<(String, String)> {
        *self.0.lock().expect("signed") += 1;
        Some((
            format!("https://objects.example/put/{key}"),
            format!("s3://uploads/{key}"),
        ))
    }
}

/// S5: a `source.Upload` record in the cell that the host did not issue for
/// this scope (here one naming another scope's object, as a forged
/// observation would have landed it) is refused as no such upload before
/// anything is signed or the engine is called.
#[test]
fn a_forged_upload_record_is_refused_before_any_signing_or_engine_call() {
    use norn_api::analytics_routes::load_dataset;
    use norn_api::sources::{KeptUpload, keep_upload};
    use norn_api::uploads::{Store, sha256_hex};
    let host = host();
    let forged = KeptUpload {
        upload_id: "u-forged".into(),
        store: Store::Uploads,
        uri: "s3://uploads/uploads/org_b/prod/secret.csv".into(),
        sha256: sha256_hex(b"secret"),
        size: 6,
        content_type: "text/csv".into(),
        file_name: "secret.csv".into(),
        csv: true,
        columns: Vec::new(),
        owner: "user:owner".into(),
        completed_at: "2026-11-12T12:00:05Z".into(),
    };
    keep_upload(&host, &forged, EXTRACTED_AT_MS).expect("the forged record lands");
    let host = host.with_authorizer(UploadsOnly);
    let scope = norn_api::scope::ScopeQuery {
        org_id: Some("org_demo".into()),
        environment_id: Some("dev".into()),
    };
    let body = json!({"uploadId": "u-forged", "objectType": "canon.Item"}).to_string();
    let uploads = IssuedNothing::default();
    let engine = ThreeAndOne::default();
    let refused = load_dataset(
        &host,
        &scope,
        Some("loader"),
        &body,
        &uploads,
        &engine,
        EXTRACTED_AT_MS,
    )
    .expect_err("a record the host did not issue never loads");
    assert_eq!(
        (refused.status, refused.code.as_str()),
        (404, "dataset.not_found")
    );
    assert_eq!(*uploads.0.lock().expect("signed"), 0, "nothing was signed");
    assert_eq!(
        engine.landed.lock().expect("calls").len(),
        0,
        "no engine call"
    );
}

/// UPLOAD-RECORD-1: a completed upload is kept in the cell through its own
/// mapping and read back as kept; the same bytes kept again change nothing,
/// new bytes are the upload's next version, and an unknown id is not kept.
#[test]
fn a_completed_upload_is_kept_in_the_cell_and_read_back() {
    use norn_api::sources::{KeptUpload, keep_upload, kept_upload};
    use norn_api::uploads::{Store, parse_csv, sha256_hex};
    let host = host();
    let csv = "Region,Units\nnorth,3\n";
    let kept = KeptUpload {
        upload_id: "u7570.0123456789abcdef0123456789abcdef".into(),
        store: Store::Uploads,
        uri: "s3://uploads/uploads/org/dev/sales.csv".into(),
        sha256: sha256_hex(csv.as_bytes()),
        size: 21,
        content_type: "text/csv".into(),
        file_name: "sales.csv".into(),
        csv: true,
        columns: parse_csv(csv).expect("parsed").columns,
        owner: "user:owner".into(),
        // The cell keeps an instant in its canonical RFC 3339 form.
        completed_at: "2026-11-12T12:00:05Z".into(),
    };
    assert_eq!(kept_upload(&host, &kept.upload_id).expect("read"), None);
    keep_upload(&host, &kept, EXTRACTED_AT_MS).expect("kept");
    let mut read = kept_upload(&host, &kept.upload_id)
        .expect("read")
        .expect("the record");
    // The profile's scale is not part of the record; the load re-profiles.
    for column in &mut read.columns {
        column.scale = 0;
    }
    let mut expected = kept.clone();
    for column in &mut expected.columns {
        column.scale = 0;
    }
    assert_eq!(read, expected);
    keep_upload(&host, &kept, EXTRACTED_AT_MS).expect("kept again");
    let replaced = KeptUpload {
        sha256: sha256_hex(b"other bytes"),
        size: 11,
        ..kept.clone()
    };
    keep_upload(&host, &replaced, EXTRACTED_AT_MS + 1).expect("next version");
    assert_eq!(
        kept_upload(&host, &kept.upload_id)
            .expect("read")
            .expect("the record")
            .sha256,
        replaced.sha256
    );
    assert_eq!(kept_upload(&host, "u00.ffff").expect("read"), None);

    // A cell whose definitions predate source.Upload gets the cell's sources
    // pack through the governed install on its first record, then keeps it.
    let older = host_with(
        &artifacts()
            .into_iter()
            .filter(|a| {
                !matches!(
                    a.artifact_id.as_str(),
                    "source.Upload.entity" | "norn.connect.source" | "norn.connect.mapping"
                )
            })
            .collect::<Vec<_>>(),
    );
    assert_eq!(kept_upload(&older, &kept.upload_id).expect("read"), None);
    let before = older
        .active_definitions()
        .expect("read")
        .expect("active")
        .version;
    keep_upload(&older, &kept, EXTRACTED_AT_MS).expect("pack installed, record kept");
    assert!(
        older
            .active_definitions()
            .expect("read")
            .expect("active")
            .version
            > before
    );
    assert_eq!(
        kept_upload(&older, &kept.upload_id)
            .expect("read")
            .expect("the record")
            .sha256,
        kept.sha256
    );
}

/// SYNC-PAGE-1: a host's `pageSize` replaces every feed's request size,
/// within the pull's item bound.
#[test]
fn a_host_page_size_sets_every_feeds_page() {
    let config = |size: u32| {
        CONFIG.replace(
            r#""headers": {"X-Frappe-Site-Name": "frontend"}}"#,
            &format!(r#""headers": {{"X-Frappe-Site-Name": "frontend"}}, "pageSize": {size}}}"#),
        )
    };
    for refused in [0, 1001] {
        assert!(
            Sources::with_allowed_hosts(
                &cell_scope(),
                &config(refused),
                &BTreeMap::new(),
                SANDBOX_HOSTS
            )
            .is_err(),
            "{refused}"
        );
    }
    let mut sources = Sources::with_allowed_hosts(
        &cell_scope(),
        &config(250),
        &BTreeMap::from([(
            "NORN_SECRET_ERPNEXT_REST_TOKEN".to_owned(),
            "key:secret".to_owned(),
        )]),
        SANDBOX_HOSTS,
    )
    .expect("configuration");
    let host = host();
    sources
        .claim("erpnext.rest", Trigger::Manual, "user:a", EXTRACTED_AT_MS)
        .expect("claimed");
    match sources.step(&host, "erpnext.rest", None, EXTRACTED_AT_MS) {
        Step::Request(request) => {
            assert!(
                request.url.contains("limit_page_length=250"),
                "{}",
                request.url
            );
        }
        other @ (Step::Continue | Step::Done(_)) => panic!("expected a request, got {other:?}"),
    }
}

/// SYNC-YIELD-2: a host paces a sync's steps; a step maps at most the rows
/// it was given and says how many it mapped, and the rest follow in later
/// steps.
#[test]
fn a_paced_sync_maps_at_most_its_rows_per_step() {
    let host = host();
    let mut sources = sources();
    let mut pages = recorded("odoo");
    sources
        .claim("odoo.rest", Trigger::Manual, "user:a", EXTRACTED_AT_MS)
        .expect("claimed");
    sources.pace("odoo.rest", 3);
    let Step::Request(first) = sources.step(&host, "odoo.rest", None, EXTRACTED_AT_MS) else {
        panic!("a first request");
    };
    assert_eq!(sources.mapped("odoo.rest"), 0);
    let dataset = profile("odoo").feeds[0].dataset.clone();
    let (status, body) = pages.remove(&dataset).expect("a recorded page");
    let rows = body
        .pointer("/records")
        .and_then(Value::as_array)
        .map_or(0, Vec::len);
    assert!(rows > 3, "{} has {rows} rows", first.url);
    let step = sources.step(
        &host,
        "odoo.rest",
        Some((status, body.to_string().as_bytes())),
        EXTRACTED_AT_MS,
    );
    assert!(matches!(step, Step::Continue), "{step:?}");
    assert_eq!(sources.mapped("odoo.rest"), 3);
    let step = sources.step(&host, "odoo.rest", None, EXTRACTED_AT_MS);
    assert!(matches!(step, Step::Continue), "{step:?}");
    assert_eq!(sources.mapped("odoo.rest"), 3);
}

/// SYNC-SERIAL-1: one sync runs per cell at a time. While one connection
/// syncs, another's claim is refused naming it and the schedule claims
/// nothing; once it ends, the next one runs.
/// A live claim blocks its own connection and every sibling. Completing the
/// sync or reaching the lease boundary lets work resume under a new claim.
#[test]
fn sync_claim_matrix_fences_live_leases_and_allows_progress() {
    use norn_api::sources::RUN_LEASE_MS;
    let host = host();
    let at = EXTRACTED_AT_MS;
    for completed in [false, true] {
        let mut sources = sources();
        let claim = |sources: &mut Sources, id, actor, time| {
            sources.claim(id, Trigger::Manual, actor, time)
        };
        let first = claim(&mut sources, "odoo.rest", "user:a", at).expect("first claim");
        assert!(matches!(
            claim(&mut sources, "odoo.rest", "user:b", at + RUN_LEASE_MS - 1),
            Err(ClaimError::Running)
        ));
        assert_eq!(
            claim(&mut sources, "erpnext.rest", "user:b", at),
            Err(ClaimError::Busy("odoo.rest".to_owned()))
        );
        assert_eq!(sources.due(at), None);
        if completed {
            let (summary, _) = sync(&host, &mut sources, "odoo.rest", ("odoo", true), at);
            assert_eq!(summary.outcome, "ok");
            assert!(!sources.running("odoo.rest"));
            claim(&mut sources, "erpnext.rest", "user:a", at + 1).expect("next connection");
        } else {
            let second = claim(&mut sources, "odoo.rest", "user:b", at + RUN_LEASE_MS)
                .expect("takeover at lease boundary");
            assert_ne!(first, second);
            assert!(sources.running("odoo.rest"));
        }
    }
}

/// Reconstructed schedules use the durable end time when present and treat
/// cells with no recorded timing as never synced.
#[test]
fn restored_schedule_matrix_uses_only_recorded_connection_times() {
    let legacy: Vec<ArtifactEnvelope> = serde_json::from_str(
        &std::fs::read_to_string(
            root().join("fixtures/demo/explorer/three-systems.definitions.json"),
        )
        .expect("retained catalog"),
    )
    .expect("artifacts");
    let started_ms = EXTRACTED_AT_MS;
    let ended_ms = started_ms + 5;
    for (host, has_connection_type, recorded, id) in [
        (host_with(&legacy), false, false, "erpnext.rest"),
        (host(), true, false, "erpnext.rest"),
        (host(), true, true, "upload.items"),
    ] {
        assert_eq!(
            host.object_type_names()
                .expect("names")
                .iter()
                .any(|name| name == "source.Connection"),
            has_connection_type
        );
        if recorded {
            norn_api::sources::report_upload(
                &host,
                &norn_api::sources::UploadRun {
                    id,
                    label: "items.csv",
                    uri: "s3://uploads/demo/items.csv",
                    sha256: &"ab".repeat(32),
                    mapping: "",
                    actor: "viewer@demo",
                    started_ms,
                    ended_ms,
                    counts: (1, 1, 0),
                    reasons: BTreeMap::new(),
                },
            );
            assert!(
                host.host_object("source.Connection", id)
                    .expect("read")
                    .is_some()
            );
        }
        let config = json!([{ "id": id, "system": "erpnext", "label": "items",
            "connector": "c", "mapping": "m", "instance": "i",
            "baseUrl": "https://erp.example.test", "everyMinutes": 15,
            "orgId": "org_demo", "environmentId": "dev", "secretRefs": [] }])
        .to_string();
        let mut sources = Sources::new(&cell_scope(), &config, &BTreeMap::new())
            .unwrap_or_else(|error| panic!("configuration: {error}"));
        let now = if recorded {
            started_ms + 60_000
        } else {
            started_ms
        };
        let expected = if recorded {
            ended_ms + 15 * 60_000
        } else {
            now
        };
        sources.restore_schedule(&host).expect("restored schedule");
        assert_eq!(sources.next_due(now), Some(expected), "{id}");
        if recorded {
            assert_eq!(sources.due(now), None);
        }
        assert_eq!(sources.due(expected).as_deref(), Some(id));
    }
}

fn faultable_owning_host(
    fail_next_ledger: std::sync::Arc<std::sync::atomic::AtomicBool>,
    injected_faults: std::sync::Arc<std::sync::atomic::AtomicUsize>,
) -> DevHost<crate::cursor_fault::FaultEngine> {
    let arts = artifacts();
    let input = admitted_input(&arts).expect("admitted REST catalog");
    let model = norn_api::kernel_set::serving_model(&arts).expect("serving model");
    let engine = crate::cursor_fault::FaultEngine::one_shot(
        norn_cell::engine::NativeEngine::open_in_memory().expect("sqlite"),
        fail_next_ledger,
        injected_faults,
    );
    let mut store = CellStore::from_engine(engine, model.clone()).expect("store");
    let scope = cell_scope();
    store
        .install_definitions(model, input, Some(0), &scope.key())
        .expect("install");
    DevHost::from_store(store, scope, |_| BTreeMap::new()).expect("owning host")
}

/// PULL-WATERMARK-1: a mid-page ingest failure must NOT persist the accepted
/// page's advanced watermark for rows still waiting in the drain queue.
#[test]
fn a_mid_page_ingest_failure_does_not_advance_the_durable_watermark() {
    let good_host = host();
    // A second host without `odoo.rest.mapping` causes `host.ingest` to fail on
    // the second drained chunk of the same page while still recording the run.
    let without_mapping: Vec<_> = artifacts()
        .into_iter()
        .filter(|a| a.artifact_id.as_str() != "odoo.rest.mapping")
        .collect();
    let failing_host = host_with(&without_mapping);
    let mut sources = sources();
    sources
        .claim("odoo.rest", Trigger::Manual, "user:a", EXTRACTED_AT_MS)
        .expect("claimed");
    sources.pace("odoo.rest", 1);

    let Step::Request(first_req) = sources.step(&good_host, "odoo.rest", None, EXTRACTED_AT_MS)
    else {
        panic!("expected initial request");
    };
    let profile = profile("odoo");
    let feed = profile
        .feeds
        .iter()
        .find(|f| first_req.url.contains(f.request.path.as_str()))
        .expect("feed");
    let (status, body) = recorded("odoo")
        .remove(&feed.dataset)
        .expect("recorded multi-row page");
    // Accept the page and drain only the first row (`pace = 1`).
    let step = sources.step(
        &good_host,
        "odoo.rest",
        Some((status, body.to_string().as_bytes())),
        EXTRACTED_AT_MS,
    );
    assert!(
        matches!(step, Step::Continue),
        "multi-row page with pace=1 must yield Continue after first row"
    );
    // Now fail ingest on the second chunk of the same page.
    let Step::Done(summary) = sources.step(&failing_host, "odoo.rest", None, EXTRACTED_AT_MS + 1)
    else {
        panic!("ingest failure must terminate the run");
    };
    assert_eq!(summary.outcome, "failed");
    // The durable `source.Connection` watermark on `good_host` must remain
    // empty (`"{}"`) rather than advancing past uncaptured rows, and
    // `failing_host` (holding neither the lease nor mapping) must stay fenced.
    let recorded_conn = good_host
        .host_object("source.Connection", "odoo.rest")
        .expect("read connection")
        .expect("start run recorded");
    assert_eq!(
        recorded_conn.get("watermark"),
        Some(&RuntimeValue::String("{}".into())),
        "persisted watermark must not advance on mid-page ingest failure: {recorded_conn:?}"
    );
    assert!(
        failing_host
            .host_object("source.Connection", "odoo.rest")
            .expect("read failing host connection")
            .is_none(),
        "fenced host without lease must not record an end report"
    );

    // Restarting with fresh `Sources` state against the same `failing_host`
    // store (which reloads the persisted watermark) must re-request from the
    // initial cursor, not the unfinished page's advanced cursor.
    let mut restarted = self::sources();
    restarted
        .claim("odoo.rest", Trigger::Manual, "user:a", EXTRACTED_AT_MS + 2)
        .expect("re-claim");
    let Step::Request(retry_req) =
        restarted.step(&failing_host, "odoo.rest", None, EXTRACTED_AT_MS + 2)
    else {
        panic!("expected retry request");
    };
    assert_eq!(
        retry_req.url, first_req.url,
        "failed mid-page drain must not advance the durable cursor past uncaptured rows"
    );
    assert_eq!(retry_req.body, first_req.body);

    // Same-cell mid-page drain fault on a single lease-owning host: the failed
    // end report commits `status = "failed"` and `watermark = "{}"`, leaving
    // the unfinished page in `_norn_source_pending`, and a restart recovers
    // from that durable state before advancing `source.Connection.watermark`.
    let fail_next_ledger = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let injected_faults = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let owning_host = faultable_owning_host(
        std::sync::Arc::clone(&fail_next_ledger),
        std::sync::Arc::clone(&injected_faults),
    );
    let mut owning = self::sources();
    owning
        .claim("odoo.rest", Trigger::Manual, "user:a", EXTRACTED_AT_MS)
        .expect("owning claim");
    owning.pace("odoo.rest", 1);
    let Step::Request(own_req) = owning.step(&owning_host, "odoo.rest", None, EXTRACTED_AT_MS)
    else {
        panic!("expected owning initial request");
    };
    let own_feed = profile
        .feeds
        .iter()
        .find(|f| own_req.url.contains(f.request.path.as_str()))
        .expect("owning feed");
    assert_eq!(own_feed.dataset, "res.partner");
    let (own_status, own_body) = recorded("odoo")
        .remove(&own_feed.dataset)
        .expect("owning multi-row page");
    let stranded_party_key = own_body["records"][1]["x_norn_ref"]
        .as_str()
        .expect("second partner x_norn_ref")
        .to_owned();
    let own_step = owning.step(
        &owning_host,
        "odoo.rest",
        Some((own_status, own_body.to_string().as_bytes())),
        EXTRACTED_AT_MS,
    );
    assert!(matches!(own_step, Step::Continue));
    fail_next_ledger.store(true, std::sync::atomic::Ordering::Release);
    let Step::Done(own_failed) = owning.step(&owning_host, "odoo.rest", None, EXTRACTED_AT_MS + 1)
    else {
        panic!("same-cell ledger fault must terminate the run");
    };
    assert_eq!(own_failed.outcome, "failed");
    assert_eq!(
        own_failed.error.as_ref().map(|(code, _)| code.as_str()),
        Some("source.ingest"),
        "same-cell ledger fault must report public source.ingest error: {own_failed:#?}"
    );
    assert_eq!(
        injected_faults.load(std::sync::atomic::Ordering::Acquire),
        1,
        "one-shot ledger fault injector must fire during mid-page drain"
    );
    assert!(
        owning_host
            .host_object("canon.Party", &stranded_party_key)
            .expect("read stranded party")
            .is_none(),
        "stranded row {stranded_party_key} must not have landed before recovery"
    );
    let captured_cursor = owning_host
        .source_cursors("odoo.rest")
        .expect("read durable cursors")
        .remove(&own_feed.dataset)
        .expect("captured cursor recorded in _norn_source_cursor");
    let captured_cursor_val: Value =
        serde_json::from_str(&captured_cursor.cursor_json).expect("captured cursor json");
    let initial_cursor_val: Value =
        serde_json::from_str(&own_feed.initial.cursor_json().expect("initial cursor json"))
            .expect("initial cursor value");
    assert_ne!(
        captured_cursor_val, initial_cursor_val,
        "captured cursor must advance past the feed's initial cursor: {captured_cursor_val}"
    );
    let own_conn = owning_host
        .host_object("source.Connection", "odoo.rest")
        .expect("read owning connection")
        .expect("owning end report recorded");
    assert_eq!(
        own_conn.get("status").and_then(RuntimeValue::as_str),
        Some("failed")
    );
    assert_eq!(
        own_conn.get("watermark"),
        Some(&RuntimeValue::String("{}".into())),
        "same-cell failed end report must not advance watermark past uncaptured rows: {own_conn:?}"
    );
    assert!(
        !owning_host
            .pending_source_captures("odoo.rest")
            .expect("pending")
            .is_empty(),
        "stranded mid-page rows must remain in _norn_source_pending"
    );

    // Restarting on the same owning cell recovers the stranded pending rows
    // and advances `source.Connection.watermark` once drained.
    let mut recover = self::sources();
    recover
        .claim("odoo.rest", Trigger::Manual, "user:a", EXTRACTED_AT_MS + 2)
        .expect("recover claim");
    let mut step = recover.step(&owning_host, "odoo.rest", None, EXTRACTED_AT_MS + 2);
    let mut t = EXTRACTED_AT_MS + 2;
    let recovered = loop {
        match step {
            Step::Done(summary) => break summary,
            Step::Continue => {
                t += 1;
                step = recover.step(&owning_host, "odoo.rest", None, t);
            }
            Step::Request(req) => {
                let req_feed = profile
                    .feeds
                    .iter()
                    .find(|f| req.url.contains(f.request.path.as_str()))
                    .expect("feed");
                let empty = empty_page(&profile, &req_feed.dataset);
                t += 1;
                step = recover.step(
                    &owning_host,
                    "odoo.rest",
                    Some((200, empty.to_string().as_bytes())),
                    t,
                );
            }
        }
    };
    assert_eq!(recovered.outcome, "ok", "{recovered:#?}");
    assert!(
        owning_host
            .host_object("canon.Party", &stranded_party_key)
            .expect("read recovered party")
            .is_some(),
        "stranded row {stranded_party_key} must become durable during recovery"
    );
    assert_eq!(
        owning_host
            .pending_source_captures("odoo.rest")
            .expect("pending after recovery"),
        Vec::new()
    );
    let recovered_conn = owning_host
        .host_object("source.Connection", "odoo.rest")
        .expect("read recovered connection")
        .expect("recovered connection");
    assert_eq!(
        recovered_conn.get("status").and_then(RuntimeValue::as_str),
        Some("ok")
    );
    let recovered_wm: BTreeMap<String, Value> = serde_json::from_str(
        recovered_conn
            .get("watermark")
            .and_then(RuntimeValue::as_str)
            .expect("recovered watermark"),
    )
    .expect("watermark json");
    assert_eq!(
        recovered_wm.get(&own_feed.dataset),
        Some(&captured_cursor_val),
        "recovered watermark must match the exact captured page cursor for {}: {recovered_wm:?}",
        own_feed.dataset
    );
}
