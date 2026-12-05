//! SOURCE-CAPTURE-1: transactional capture, draining, lease fencing and upgrade replay.
#[cfg(not(target_arch = "wasm32"))]
#[allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    clippy::panic,
    clippy::arithmetic_side_effects,
    reason = "SOURCE-CAPTURE-1 atomic source capture regressions"
)]
mod tests {
    use super::super::cursor_fault::{FaultableHost, TempDb, faultable_host};
    use super::super::rest::{self, admit_and_model, artifacts, cell_scope, secrets};
    use std::collections::BTreeMap;
    use std::path::Path;
    use std::sync::atomic::Ordering;

    use norn_api::host::{DevHost, SourceCaptureError, SourceCapturePlan};
    use norn_api::pull::{Limits, Pull, PullProfile, Watermark, observation};
    use norn_api::sources::{RUN_LEASE_MS, RunSummary, Sources, Step, Trigger};
    use norn_cell::engine::{NativeEngine, SqlEngine, SqlValue};
    use norn_cell::mapping_bundle::MappingInput;
    use norn_cell::source_cursor::{CursorAdvanceSpec, SourceCursorRecord, SourceLease};
    use norn_cell::{CellStore, MappingOutcome, StoreOptions};
    use norn_ir::{ArtifactEnvelope, RuntimeValue};
    use norn_testkit::expect_test::expect;
    use serde_json::{Value, json};

    type Host = DevHost<NativeEngine>;
    type SealedRow = (norn_kernel::Observed<RuntimeValue>, MappingInput);
    const ERP: &str = "erpnext.rest";
    const ODOO: &str = "odoo.rest";
    const MAPPING: &str = "erpnext.rest.mapping";
    const PARTY: &str = "Party";
    const HOLDING: &str = "Warehouse Lot Balance";
    const RECORDED_AT: &str = "2026-11-12T12:00:00Z";
    const T0: u64 = 1_794_484_800_000;
    const SANDBOX_HOSTS: &str = "erpnext.example,odoo.example,cursor-mock";

    fn profile_of(system: &str) -> PullProfile {
        rest::profile(system).unwrap()
    }

    fn recorded_pages(system: &str) -> rest::RecordedPages {
        rest::recorded(system).unwrap()
    }

    fn empty_page(profile: &PullProfile, dataset: &str) -> Value {
        rest::empty_page(profile, dataset).unwrap()
    }

    fn rest_artifacts(extra: &[ArtifactEnvelope]) -> Vec<ArtifactEnvelope> {
        let mut set = artifacts().unwrap();
        set.extend_from_slice(extra);
        set
    }

    fn open_faultable_host(artifacts: &[ArtifactEnvelope], path: Option<&Path>) -> FaultableHost {
        let (model, input) = admit_and_model(artifacts).unwrap();
        faultable_host(&model, path, Some(input)).unwrap()
    }

    fn native(extra: &[ArtifactEnvelope], file: Option<(&Path, bool)>) -> Host {
        let (model, input) = admit_and_model(&rest_artifacts(extra)).unwrap();
        let Some((path, install)) = file else {
            return rest::installed_host(model, input, cell_scope()).unwrap();
        };
        let mut store = CellStore::open(path, model.clone(), StoreOptions::default()).unwrap();
        if install {
            store
                .install_definitions(model, input, Some(0), &cell_scope().key())
                .unwrap();
        }
        DevHost::from_store(store, cell_scope(), |_| BTreeMap::new()).unwrap()
    }

    fn lease<E: SqlEngine>(host: &DevHost<E>, id: &str, now: u64) -> SourceLease {
        host.acquire_source_lease(id, "run-capture", now, RUN_LEASE_MS)
            .unwrap()
    }

    fn connection<E: SqlEngine>(host: &DevHost<E>, id: &str, field: &str) -> RuntimeValue {
        host.host_object("source.Connection", id)
            .unwrap()
            .unwrap()
            .get(field)
            .unwrap()
            .clone()
    }

    fn cursors<E: SqlEngine>(host: &DevHost<E>, id: &str) -> BTreeMap<String, SourceCursorRecord> {
        host.source_cursors(id).unwrap()
    }

    fn release<E: SqlEngine>(host: &DevHost<E>, id: &str, lease: &SourceLease) -> bool {
        host.release_source_lease(id, &lease.lease_id, lease.generation)
            .unwrap()
    }

    fn request(step: Step) -> norn_api::sources::HttpRequest {
        let Step::Request(req) = step else {
            panic!("expected request: {step:?}")
        };
        req
    }

    fn respond<E: SqlEngine>(
        sources: &mut Sources,
        host: &DevHost<E>,
        id: &str,
        now: u64,
        status: u16,
        body: &Value,
    ) -> Step {
        sources.step(host, id, Some((status, body.to_string().as_bytes())), now)
    }

    fn dataset<'a>(profile: &'a PullProfile, url: &str) -> &'a str {
        &profile
            .feeds
            .iter()
            .find(|feed| url.contains(&feed.request.path))
            .unwrap()
            .dataset
    }

    fn claim(sources: &mut Sources, id: &str, now: u64) {
        sources
            .claim(id, Trigger::Manual, "user:owner@demo", now)
            .unwrap();
    }

    fn done(step: Step) -> RunSummary {
        let Step::Done(summary) = step else {
            panic!("expected completion: {step:?}")
        };
        summary
    }

    fn failure(summary: RunSummary, code: &str) {
        assert_eq!(summary.outcome, "failed");
        assert_eq!(summary.error.unwrap().0, code);
    }

    fn rest_sources(config: &str) -> Sources {
        Sources::with_allowed_hosts(&cell_scope(), config, &secrets(), SANDBOX_HOSTS).unwrap()
    }

    const ERPNEXT_CONFIG: &str = r#"[
      {"id": "erpnext.rest", "system": "erpnext", "label": "ERPNext REST",
       "connector": "erpnext.rest.connector", "mapping": "erpnext.rest.mapping",
       "instance": "sandbox", "baseUrl": "http://erpnext.example:8000",
       "orgId": "org_demo", "environmentId": "dev", "secretRefs": ["erpnext_rest_token"],
       "headers": {"X-Frappe-Site-Name": "frontend"}},
      {"id": "odoo.rest", "system": "odoo", "label": "Odoo REST",
       "connector": "odoo.rest.connector", "mapping": "odoo.rest.mapping",
       "instance": "sandbox", "baseUrl": "http://odoo.example:8069",
       "orgId": "org_demo", "environmentId": "dev", "secretRefs": ["odoo_rest_api_key"]}
    ]"#;

    fn sealed_page_for(system: &str, dataset: &str, now: u64) -> (Vec<SealedRow>, Watermark) {
        seal(system, dataset, now, |_| {})
    }

    fn seal(
        system: &str,
        dataset: &str,
        now: u64,
        edit: impl FnOnce(&mut Value),
    ) -> (Vec<SealedRow>, Watermark) {
        let mut profile = profile_of(system);
        profile.feeds.retain(|feed| feed.dataset == dataset);
        let mut pull = Pull::new(profile.clone(), BTreeMap::new(), Limits::default());
        let req = pull.next_request().unwrap();
        let (status, mut body) = recorded_pages(system).remove(&req.dataset).unwrap();
        edit(&mut body);
        let accepted = pull.accept(status, body.to_string().as_bytes()).unwrap();
        let rows = accepted
            .rows
            .iter()
            .map(|row| {
                (
                    observation(&profile, row, now).unwrap(),
                    input(&format!("{system}.rest.mapping"), dataset, "sandbox"),
                )
            })
            .collect();
        (rows, accepted.advance.next.unwrap())
    }

    fn input(mapping: &str, dataset: &str, instance: &str) -> MappingInput {
        MappingInput {
            mapping: mapping.into(),
            dataset: dataset.into(),
            connector_instance: instance.into(),
            partition: dataset.into(),
            recorded_at: norn_ir::provenance::UtcTimestamp(RECORDED_AT.into()),
        }
    }

    fn cursor_advance(
        (connection, dataset): (&str, &str),
        lease: &SourceLease,
        now_ms: u64,
        next_cursor: Option<String>,
    ) -> CursorAdvanceSpec {
        CursorAdvanceSpec {
            connection_id: connection.into(),
            dataset: dataset.into(),
            lease_id: lease.lease_id.clone(),
            generation: lease.generation,
            now_ms,
            expected_previous_cursor: None,
            next_cursor,
            renew_ttl_ms: Some(RUN_LEASE_MS),
        }
    }

    fn sync<E: SqlEngine>(
        host: &DevHost<E>,
        id: &str,
        sources: &mut Sources,
        now: u64,
        recorded: bool,
    ) -> RunSummary {
        let profile = profile_of("erpnext");
        let mut pages = if recorded {
            recorded_pages("erpnext")
        } else {
            BTreeMap::new()
        };
        drive(host, id, sources, now, |url| {
            let dataset = dataset(&profile, url);
            pages
                .remove(dataset)
                .unwrap_or_else(|| (200, empty_page(&profile, dataset)))
        })
    }

    fn drive<E: SqlEngine>(
        host: &DevHost<E>,
        id: &str,
        sources: &mut Sources,
        now: u64,
        mut fetch: impl FnMut(&str) -> (u16, Value),
    ) -> RunSummary {
        let mut step = sources.step(host, id, None, now);
        loop {
            step = match step {
                Step::Done(summary) => return summary,
                Step::Continue => sources.step(host, id, None, now),
                Step::Request(req) => {
                    let (status, body) = fetch(&req.url);
                    respond(sources, host, id, now, status, &body)
                }
            };
        }
    }

    #[test]
    fn empty_terminal_page_advances_cursor_atomically() {
        let connector =
            rest::artifact("fixtures/packs/erpnext-rest/artifacts/erpnext.rest.connector.json")
                .unwrap();
        let mut doc = serde_json::to_value(connector).unwrap();
        let mut profile = profile_of("erpnext");
        profile.feeds.truncate(1);
        let feed = &mut profile.feeds[0];
        feed.paging = norn_api::pull::Paging::Cursor {
            size: 2,
            next_cursor_path: "/pageInfo/endCursor".into(),
            has_next_path: "/pageInfo/hasNextPage".into(),
        };
        feed.request
            .query
            .insert("after".into(), "{{cursor}}".into());
        let feed = feed.clone();
        let id = "erpnext.cursor";
        doc["artifactId"] = json!("erpnext.cursor.connector");
        doc["name"] = doc["artifactId"].clone();
        doc["payload"]["extensions"]["norn.pull/1"] = json!(profile);
        let host = native(&[serde_json::from_value(doc).unwrap()], None);
        let mut config: Value = serde_json::from_str(ERPNEXT_CONFIG).unwrap();
        config[0]["id"] = json!(id);
        config[0]["connector"] = json!("erpnext.cursor.connector");
        config[0]["baseUrl"] = json!("http://cursor-mock:8000");
        let mut sources = rest_sources(&config.to_string());
        claim(&mut sources, id, T0);
        request(sources.step(&host, id, None, T0));
        let (_, mut page) = recorded_pages("erpnext").remove(&feed.dataset).unwrap();
        let greatest = page["data"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|row| row.pointer(&feed.version_path).and_then(Value::as_str))
            .max()
            .unwrap()
            .to_owned();
        page["pageInfo"] = json!({"hasNextPage": true, "endCursor": "cur-1"});
        let mut step = respond(&mut sources, &host, id, T0 + 1, 200, &page);
        while matches!(step, Step::Continue) {
            step = sources.step(&host, id, None, T0 + 1);
        }
        assert!(request(step).url.contains("after=cur-1"));
        assert!(cursors(&host, id).is_empty());
        let page = json!({"data": [], "pageInfo": {"hasNextPage": false, "endCursor": "cur-2"}});
        assert_eq!(
            done(respond(&mut sources, &host, id, T0 + 2, 200, &page)).outcome,
            "ok"
        );
        let cursor: Watermark =
            serde_json::from_str(&cursors(&host, id)[&feed.dataset].cursor_json).unwrap();
        assert_eq!(cursor.version, greatest);
    }

    #[test]
    fn mid_page_framing_failure_rolls_back_and_quarantined_rows_capture_with_cursor() {
        let host = native(&[], None);
        let dataset = "product.product";
        let (rows, wm) = sealed_page_for("odoo", dataset, T0);
        let advance = terminal(&host, ODOO, dataset, &wm, T0);
        let mut malformed = rows.clone();
        raw_input(&mut malformed[1]).remove("payload");
        assert!(host.ingest_source_page(&malformed, &advance).is_err());
        assert!(cursors(&host, ODOO).is_empty());
        let bad = without_reference(&rows[0], "x_norn_ref", "quarantine-product-1");
        let captured = host.ingest_source_page(&[bad], &advance).unwrap();
        assert!(
            matches!(&captured[0].outcome, MappingOutcome::Quarantined(reasons) if !reasons.is_empty())
        );
        assert!(cursors(&host, ODOO).contains_key(dataset));
    }

    #[test]
    fn expired_lease_racing_a_newer_sync_is_fenced_and_does_not_clobber_connection() {
        let host = native(&[], None);
        let mut stale = rest_sources(ERPNEXT_CONFIG);
        claim(&mut stale, ERP, T0);
        let req = request(stale.step(&host, ERP, None, T0));
        let old = host.source_lease(ERP).unwrap().unwrap();
        assert_eq!(old.generation, 1);
        assert!(matches!(
            host.acquire_source_lease(ERP, "early", T0 + 1000, RUN_LEASE_MS),
            Err(SourceCaptureError::LeaseFenced(_))
        ));
        let now = T0 + RUN_LEASE_MS;
        let mut winner = rest_sources(ERPNEXT_CONFIG);
        claim(&mut winner, ERP, now);
        assert_eq!(sync(&host, ERP, &mut winner, now, true).outcome, "ok");
        let watermark = connection(&host, ERP, "watermark");
        assert_ne!(watermark, RuntimeValue::from("{}"));
        assert_eq!(connection(&host, ERP, "status").as_str(), Some("ok"));
        let (status, page) = recorded_pages("erpnext")
            .remove(dataset(&profile_of("erpnext"), &req.url))
            .unwrap();
        failure(
            done(respond(&mut stale, &host, ERP, now + 50, status, &page)),
            "source.lease_fenced",
        );
        assert!(!release(&host, ERP, &old));
        assert_eq!(connection(&host, ERP, "status").as_str(), Some("ok"));
        assert_eq!(connection(&host, ERP, "watermark"), watermark);
    }

    fn record_legacy_connection(host: &Host, succeeded: bool) {
        let watermark = BTreeMap::from([(
            PARTY,
            Watermark {
                version: "2026-01-01 00:00:00".into(),
                id: RuntimeValue::from("CUST-LEGACY"),
            },
        )]);
        let watermark = serde_json::to_string(&watermark).unwrap();
        let (version, status, rows, error, message) = if succeeded {
            (
                "legacy/end",
                "ok",
                1_u64,
                RuntimeValue::Null,
                RuntimeValue::Null,
            )
        } else {
            (
                "auth-fail/end",
                "failed",
                0,
                RuntimeValue::from("source.auth"),
                RuntimeValue::from("missing secret"),
            )
        };
        let report = norn_api::pull::Row {
            dataset: "connection".into(),
            source_id: ERP.into(),
            version: version.into(),
            payload: norn_ir::runtime_object! {
                "id" => ERP, "system" => "erpnext", "label" => "ERPNext REST",
                "target" => "http://erpnext.example:8000", "auth" => "api_key", "status" => status,
                "last_sync_started_at" => RECORDED_AT, "last_sync_ended_at" => RECORDED_AT,
                "last_trigger" => "manual", "watermark" => watermark.as_str(),
                "rows_read" => rows, "rows_landed" => rows, "rows_quarantined" => 0_u64,
                "quarantine_reasons" => "", "last_error_code" => error, "last_error_message" => message,
                "connector_id" => "erpnext.rest.connector",
                "source_schema_id" => "erpnext.rest.source",
                "mapping_id" => MAPPING,
            },
        };
        let profile = PullProfile {
            source: "norn-connect".into(),
            pipeline: "norn-connect/1".into(),
            feeds: Vec::new(),
            token: None,
        };
        let raw = observation(&profile, &report, T0).unwrap();
        host.ingest(&[(raw, input("norn.connect.mapping", "connection", "cell"))])
            .unwrap();
    }

    #[test]
    fn legacy_connection_report_matrix_fences_failed_watermark_seeds() {
        for succeeded in [false, true] {
            let host = native(&[], None);
            record_legacy_connection(&host, succeeded);
            assert!(cursors(&host, ERP).is_empty());
            if !succeeded {
                let active = host.active_mapping_binding(MAPPING).unwrap().unwrap();
                assert!(
                    !host
                        .legacy_cursors_match_mapping_binding(ERP, MAPPING, &active)
                        .unwrap()
                );
                continue;
            }
            let mut sources = rest_sources(ERPNEXT_CONFIG);
            claim(&mut sources, ERP, T0 + 1);
            let summary = sync(&host, ERP, &mut sources, T0 + 1, true);
            assert_eq!(summary.outcome, "ok");
            assert!(summary.rows_landed > 0);
            let cursors = cursors(&host, ERP);
            assert_eq!(cursors.len(), profile_of("erpnext").feeds.len());
            let party_wm: Watermark = serde_json::from_str(&cursors[PARTY].cursor_json).unwrap();
            assert_ne!(party_wm.version, "2026-01-01 00:00:00");
        }
    }

    #[test]
    fn cursor_commit_fault_matrix_rolls_back_or_recovers_pending_rows() {
        let artifacts = rest_artifacts(&[]);
        let profile = profile_of("erpnext");
        for after in [false, true] {
            let db = TempDb::new("cursor-commit-recovery").unwrap();
            let (host, cursor_fault, ledger_fault) =
                open_faultable_host(&artifacts, after.then(|| db.path()));
            let mut sources = rest_sources(ERPNEXT_CONFIG);
            claim(&mut sources, ERP, T0);
            let req = request(sources.step(&host, ERP, None, T0));
            let dataset = dataset(&profile, &req.url);
            let (status, page) = recorded_pages("erpnext").remove(dataset).unwrap();
            let count = u64::try_from(page["data"].as_array().unwrap().len()).unwrap();
            let fault = if after { ledger_fault } else { cursor_fault };
            fault.store(true, Ordering::Release);
            failure(
                done(respond(&mut sources, &host, ERP, T0 + 1, status, &page)),
                "source.ingest",
            );
            let captured = cursors(&host, ERP);
            assert_eq!(captured.contains_key(dataset), after);
            assert_eq!(captured.is_empty(), !after);
            assert_eq!(
                host.pending_source_captures(ERP).unwrap().is_empty(),
                !after
            );
            assert!(
                host.host_object("canon.Party", "demo/party/owner")
                    .unwrap()
                    .is_none()
            );
            fault.store(false, Ordering::Release);
            let mut retry = rest_sources(ERPNEXT_CONFIG);
            let now = T0 + if after { 100 } else { 10 };
            claim(&mut retry, ERP, now);
            let summary = if after {
                drop(host);
                let reopened = native(&[], Some((db.path(), false)));
                let summary = sync(&reopened, ERP, &mut retry, now, false);
                assert_eq!(summary.rows_landed, count);
                assert_eq!(
                    reopened.pending_source_captures(ERP).unwrap().as_slice(),
                    []
                );
                assert!(
                    reopened
                        .host_object("canon.Party", "demo/party/owner")
                        .unwrap()
                        .is_some()
                );
                summary
            } else {
                assert_eq!(connection(&host, ERP, "watermark").as_str(), Some("{}"));
                let summary = sync(&host, ERP, &mut retry, now, true);
                assert!(summary.rows_read > 0);
                assert_eq!(summary.rows_landed, summary.rows_read);
                assert_eq!(cursors(&host, ERP).len(), profile.feeds.len());
                summary
            };
            assert_eq!(summary.outcome, "ok");
        }
    }

    fn raw_input(row: &mut SealedRow) -> &mut norn_ir::RuntimeObject {
        let RuntimeValue::Object(input) = &mut row.0.input else {
            panic!("sealed observation input")
        };
        input
    }

    fn edit_payload(row: &mut SealedRow, field: &str, value: RuntimeValue, reseal: bool) {
        let input = raw_input(row);
        let Some(RuntimeValue::Object(payload)) = input.get_mut("payload") else {
            panic!("sealed payload")
        };
        payload.insert(field.into(), value);
        if reseal {
            let digest = norn_ir::canonical::HashProfile::Norn1
                .hash_json(serde_json::to_string(&input["payload"]).unwrap())
                .unwrap();
            input.insert("payload_digest".into(), RuntimeValue::from(digest));
        }
    }

    fn terminal<E: SqlEngine>(
        host: &DevHost<E>,
        id: &str,
        dataset: &str,
        wm: &Watermark,
        now: u64,
    ) -> CursorAdvanceSpec {
        cursor_advance(
            (id, dataset),
            &lease(host, id, now),
            now + 1,
            Some(wm.cursor_json().unwrap()),
        )
    }

    fn assert_terminal_page_conflicts(
        host: &Host,
        advance: &CursorAdvanceSpec,
        rows: &[SealedRow],
    ) {
        let mut tampered = rows.to_vec();
        edit_payload(
            &mut tampered[0],
            "customer_name",
            "Tampered Owner".into(),
            false,
        );
        let conflicting = CursorAdvanceSpec {
            next_cursor: Some(
                Watermark {
                    version: "2099-01-01 00:00:00".into(),
                    id: RuntimeValue::from("CONFLICT"),
                }
                .cursor_json()
                .unwrap(),
            ),
            ..advance.clone()
        };
        for (page, spec) in [(&tampered[..], advance), (rows, &conflicting)] {
            assert!(matches!(
                host.ingest_source_page(page, spec),
                Err(SourceCaptureError::CursorConflict(_))
            ));
        }
    }

    #[test]
    fn cursor_replay_matrix_preserves_observations_and_fences_conflicting_pages() {
        let (original, watermark) = sealed_page_for("erpnext", PARTY, T0);
        let cursor = watermark.cursor_json().unwrap();
        assert!(original.len() > 100, "need split multi-run page");
        for (terminal, dispute, len, delay) in [
            (true, false, original.len(), 5_000),
            (true, true, 3, 0),
            (true, true, 3, 7_000),
            (false, true, 2, 7_000),
            (false, false, 3, 9_000),
        ] {
            let host = native(&[], None);
            let mut rows = original[..len].to_vec();
            let (mut redelivery, _) = sealed_page_for("erpnext", PARTY, T0 + delay);
            if dispute {
                host.ingest(&rows[1..2]).unwrap();
                for row in [&mut rows[1], &mut redelivery[1]] {
                    edit_payload(row, "customer_name", "Conflicting Party Name".into(), true);
                }
            }
            let lease = lease(&host, ERP, T0);
            let advance = cursor_advance(
                (ERP, PARTY),
                &lease,
                T0 + 1,
                terminal.then(|| cursor.clone()),
            );
            let first = host.ingest_source_page(&rows, &advance).unwrap();
            assert_eq!(first.len(), len);
            for (index, row) in first.iter().enumerate() {
                if dispute && index == 1 {
                    let MappingOutcome::Quarantined(reasons) = &row.outcome else {
                        panic!("{:?}", row.outcome)
                    };
                    assert!(
                        reasons
                            .iter()
                            .any(|reason| reason.code == "core.boundary.import_finding")
                    );
                } else {
                    assert_eq!(row.outcome, MappingOutcome::Landed);
                }
            }
            let before = cursors(&host, ERP);
            assert_eq!(
                before.get(PARTY).map(|stored| &stored.cursor_json),
                advance.next_cursor.as_ref()
            );
            assert_eq!(host.pending_source_captures(ERP).unwrap().as_slice(), []);
            let replay = host
                .ingest_source_page(&redelivery[..len], &advance)
                .unwrap();
            assert_eq!(replay.len(), len);
            for (first, replay) in first.iter().zip(&replay) {
                assert_eq!(replay.observation_id, first.observation_id);
                if !dispute {
                    assert_eq!(replay.outcome, MappingOutcome::AlreadyLanded);
                }
            }
            assert_eq!(cursors(&host, ERP), before);
            if !terminal {
                let advance = CursorAdvanceSpec {
                    next_cursor: Some(cursor.clone()),
                    now_ms: T0 + 2,
                    ..advance
                };
                assert_eq!(
                    host.ingest_source_page(&[], &advance).unwrap().as_slice(),
                    []
                );
            } else if !dispute {
                assert_terminal_page_conflicts(&host, &advance, &rows);
            }
            assert_eq!(cursors(&host, ERP)[PARTY].cursor_json, cursor);
        }
    }

    fn seal_holding_rows(mutate: impl FnOnce(&mut Vec<Value>)) -> (Vec<SealedRow>, Watermark) {
        seal("erpnext", HOLDING, T0, |body| {
            let items = body["data"].as_array_mut().unwrap();
            items.truncate(2);
            assert_eq!(items.len(), 2);
            mutate(items);
        })
    }

    #[test]
    fn paced_drain_with_multiple_quarantined_rows_terminates_cleanly() {
        let host = native(&[], None);
        let (rows, wm) = seal_holding_rows(|_| {});
        let (conflicts, _) = seal_holding_rows(|items| {
            for item in items {
                item["quantity"] = json!(999_999.0);
            }
        });
        let advance = terminal(&host, ERP, HOLDING, &wm, T0);
        let mut pending = host
            .capture_source_page_atomic(&rows, &advance, 10)
            .unwrap();
        assert_eq!((pending.pages.len(), pending.records.len()), (1, 2));
        let dispute = CursorAdvanceSpec {
            expected_previous_cursor: advance.next_cursor.clone(),
            next_cursor: None,
            now_ms: T0 + 2,
            ..advance
        };
        host.capture_source_page_atomic(&conflicts, &dispute, 10)
            .unwrap();
        let mut outcomes = BTreeMap::new();
        let mut seen = Vec::new();
        for _ in 0..4 {
            if pending.pages.is_empty() && pending.records.is_empty() {
                break;
            }
            let step = host
                .process_source_page_step(&mut pending, &mut outcomes, 1)
                .unwrap();
            assert!(step.len() <= 1);
            seen.extend(step);
        }
        assert!(
            pending.pages.is_empty() && pending.records.is_empty(),
            "paced drain must terminate"
        );
        assert_eq!(seen.len(), 2);
        assert!(
            seen.iter()
                .all(|row| matches!(row.outcome, MappingOutcome::Quarantined(_)))
        );
    }

    #[test]
    fn dispute_fallback_retains_row_on_error_and_checks_fresh_lease_clock() {
        let (host, cursor_fault, ledger_fault) = open_faultable_host(&rest_artifacts(&[]), None);
        let (rows, wm) = seal_holding_rows(|items| items[1]["name"] = json!("WLB-cafe\u{0301}"));
        let advance = terminal(&host, ERP, HOLDING, &wm, T0);
        let plan = host
            .capture_source_page_planned(&rows, &advance, 10)
            .unwrap();
        let SourceCapturePlan::DisputeFallback(mut fallback) = plan else {
            panic!("expected mid-page identity dispute")
        };
        for (now, faults, count, fenced) in [
            (T0 + 2, (false, true), None, false),
            (T0 + 3, (false, false), Some(1), false),
            (T0 + 3 + RUN_LEASE_MS, (false, false), None, true),
            (T0 + 4, (true, false), None, false),
            (T0 + 5, (false, false), Some(0), false),
        ] {
            cursor_fault.store(faults.0, Ordering::Release);
            ledger_fault.store(faults.1, Ordering::Release);
            let step = host.step_source_dispute_fallback(&mut fallback, now, 1);
            match count {
                Some(count) => assert_eq!(step.unwrap().len(), count),
                None if fenced => assert!(matches!(step, Err(SourceCaptureError::LeaseFenced(_)))),
                None => assert!(step.is_err()),
            }
            let complete = count == Some(0);
            assert_eq!(fallback.is_complete(), complete);
            let cursors = cursors(&host, ERP);
            assert_eq!(cursors.is_empty(), !complete);
            assert_eq!(cursors.contains_key(HOLDING), complete);
        }
    }

    #[test]
    fn stale_mapping_revision_fences_reset_bind_and_seed() {
        let host = native(&[], None);
        let active = host.active_mapping_binding(MAPPING).unwrap().unwrap();
        let stale = (MAPPING, "erpnext.rest.mapping@0.0.0#stale");
        assert_ne!(active, stale.1);
        let lease = lease(&host, ERP, T0);
        let seed = legacy_seed();
        for result in [
            host.reset_source_cursors(ERP, stale, &lease, T0),
            host.bind_source_mapping(ERP, stale, &lease, T0, &seed),
            host.seed_source_cursors(ERP, &lease, T0, &seed, Some(stale)),
        ] {
            assert!(matches!(result, Err(SourceCaptureError::LeaseFenced(_))));
        }
        assert!(host.source_mapping_binding(ERP).unwrap().is_none());
        assert!(cursors(&host, ERP).is_empty());
    }

    fn legacy_seed() -> BTreeMap<String, String> {
        BTreeMap::from([(
            PARTY.into(),
            r#"{"version":"2026-01-01 00:00:00","id":"CUST-1"}"#.into(),
        )])
    }

    #[test]
    fn bind_source_mapping_rolls_back_binding_on_seed_cursor_fault() {
        let (host, fault, _) = open_faultable_host(&rest_artifacts(&[]), None);
        let active = host.active_mapping_binding(MAPPING).unwrap().unwrap();
        let lease = lease(&host, ERP, T0);
        let bind = || host.bind_source_mapping(ERP, (MAPPING, &active), &lease, T0, &legacy_seed());
        fault.store(true, Ordering::Release);
        assert!(bind().is_err());
        assert!(host.source_mapping_binding(ERP).unwrap().is_none());
        assert!(cursors(&host, ERP).is_empty());
        fault.store(false, Ordering::Release);
        bind().unwrap();
        assert_eq!(host.source_mapping_binding(ERP).unwrap(), Some(active));
        assert!(cursors(&host, ERP).contains_key(PARTY));
    }

    #[test]
    fn report_write_fault_with_report_pack_installed_fails_finish() {
        let (host, _, fault) = open_faultable_host(&rest_artifacts(&[]), None);
        let profile = profile_of("erpnext");
        let mut sources = rest_sources(ERPNEXT_CONFIG);
        claim(&mut sources, ERP, T0);
        let mut seen = 0;
        let summary = drive(&host, ERP, &mut sources, T0, |url| {
            seen += 1;
            if seen == profile.feeds.len() {
                fault.store(true, Ordering::Release);
            }
            (200, empty_page(&profile, dataset(&profile, url)))
        });
        expect!["failed"].assert_eq(summary.outcome);
        assert!(summary.error.is_some());
    }

    #[test]
    fn preflight_auth_failure_requires_lease_and_cannot_clobber_active_worker() {
        let host = native(&[], None);
        let mut a = rest_sources(ERPNEXT_CONFIG);
        claim(&mut a, ERP, T0);
        request(a.step(&host, ERP, None, T0));
        assert_eq!(connection(&host, ERP, "status").as_str(), Some("syncing"));
        let mut b = Sources::with_allowed_hosts(
            &cell_scope(),
            ERPNEXT_CONFIG,
            &BTreeMap::new(),
            SANDBOX_HOSTS,
        )
        .unwrap();
        claim(&mut b, ERP, T0);
        failure(done(b.step(&host, ERP, None, T0)), "source.lease_fenced");
        assert_eq!(connection(&host, ERP, "status").as_str(), Some("syncing"));
    }

    #[test]
    fn empty_sync_after_unresolved_quarantine_stays_partial_until_corrected() {
        let host = native(&[], None);
        let (rows, wm) = sealed_page_for("erpnext", PARTY, T0);
        let bad = without_reference(&rows[0], "custom_norn_ref", "quarantine-party-1");
        quarantine(&host, ERP, &bad, &wm, T0);
        assert!(unresolved(&host, ERP));
        let mut sources = rest_sources(ERPNEXT_CONFIG);
        claim(&mut sources, ERP, T0 + 10);
        assert_eq!(
            sync(&host, ERP, &mut sources, T0 + 10, false).outcome,
            "partial"
        );
        assert_eq!(connection(&host, ERP, "status").as_str(), Some("partial"));
        for (version, event, held) in [
            ("2020-01-01 00:00:00", "older-party-1", true),
            ("2099-01-01 00:00:00", "corrected-party-1", false),
        ] {
            host.ingest(&[versioned(&rows[0], version, event)]).unwrap();
            assert_eq!(unresolved(&host, ERP), held);
        }
        claim(&mut sources, ERP, T0 + 20);
        assert_eq!(sync(&host, ERP, &mut sources, T0 + 20, false).outcome, "ok");
    }

    fn assert_replay_mutations_conflict(
        host: &Host,
        rows: &[SealedRow],
        advance: &CursorAdvanceSpec,
        include_feed_and_mapping: bool,
    ) {
        let edits = [
            ("partition", "Party-other", true),
            ("redaction", "pii-masked", true),
            ("feed_mode", "delta_patch", include_feed_and_mapping),
            ("mapping", "odoo.rest.mapping", include_feed_and_mapping),
        ];
        for (field, value, enabled) in edits {
            if !enabled {
                continue;
            }
            let mut mutated = rows.to_vec();
            match field {
                "partition" => mutated
                    .iter_mut()
                    .for_each(|(_, input)| input.partition = value.into()),
                "mapping" => mutated
                    .iter_mut()
                    .for_each(|(_, input)| input.mapping = value.into()),
                _ => {
                    raw_input(&mut mutated[0]).insert(field.into(), RuntimeValue::from(value));
                }
            }
            assert!(
                matches!(
                    host.capture_source_page_planned(&mutated, advance, 10),
                    Err(SourceCaptureError::CursorConflict(_))
                ),
                "{field}"
            );
        }
    }

    fn without_reference(row: &SealedRow, field: &str, event: &str) -> SealedRow {
        let mut changed = row.clone();
        edit_payload(&mut changed, field, RuntimeValue::Null, true);
        raw_input(&mut changed).insert("event_id".into(), RuntimeValue::from(event));
        changed
    }

    fn quarantine(host: &Host, id: &str, row: &SealedRow, wm: &Watermark, now: u64) {
        let lease = lease(host, id, now);
        let advance = cursor_advance((id, PARTY), &lease, now, Some(wm.cursor_json().unwrap()));
        let outcomes = host
            .ingest_source_page(std::slice::from_ref(row), &advance)
            .unwrap();
        assert!(matches!(
            outcomes[0].outcome,
            MappingOutcome::Quarantined(_)
        ));
        release(host, id, &lease);
    }

    fn unresolved(host: &Host, id: &str) -> bool {
        let datasets = host
            .unresolved_quarantined_datasets(MAPPING, Some(id))
            .unwrap();
        if datasets.is_empty() {
            return false;
        }
        assert!(datasets.contains(PARTY));
        true
    }

    fn versioned(row: &SealedRow, version: &str, event: &str) -> SealedRow {
        let mut row = row.clone();
        let input = raw_input(&mut row);
        input.insert("source_version".into(), RuntimeValue::from(version));
        input.insert("event_id".into(), RuntimeValue::from(event));
        row
    }

    fn legacy_replay(
        run_id: &str,
        rows: &[SealedRow],
        watermark: &Watermark,
        check: impl Fn(&Host, &CursorAdvanceSpec, bool, &[String]),
    ) {
        let db = TempDb::new(run_id).unwrap();
        let delivered: Vec<_> = rows.iter().map(|(raw, _)| raw.clone()).collect();
        let capture = |host: &Host, advance: &CursorAdvanceSpec| {
            let plan = host.capture_source_page_planned(rows, advance, 10).unwrap();
            let SourceCapturePlan::Captured(pending) = plan else {
                panic!("expected normal capture")
            };
            pending
        };
        let host = native(&[], Some((db.path(), true)));
        let advance = terminal(&host, ERP, PARTY, watermark, T0);
        let digest = norn_cell::source_cursor::page_digest_v2(&advance, &delivered).unwrap();
        let first = capture(&host, &advance);
        host.complete_source_pending(ERP, PARTY, &first.page_digest)
            .unwrap();
        check(&host, &advance, false, &first.records);
        drop(host);
        NativeEngine::open(db.path(), StoreOptions::default()).unwrap().execute(
            r#"UPDATE "_norn_source_cursor" SET "page_digest" = ?1 WHERE "connection_id" = ?2 AND "dataset" = ?3"#,
            &[SqlValue::Text(digest.clone()), SqlValue::Text(ERP.into()), SqlValue::Text(PARTY.into())],
        ).unwrap();
        let host = native(&[], Some((db.path(), false)));
        let replayed = capture(&host, &advance);
        assert_eq!(replayed.page_digest, digest);
        assert_eq!(replayed.records, first.records);
        check(&host, &advance, true, &replayed.records);
    }

    #[test]
    fn legacy_v2_page_digest_replays_idempotently_across_upgrade() {
        let (rows, watermark) = sealed_page_for("erpnext", PARTY, T0);
        legacy_replay(
            "run-v2-upgrade",
            &rows,
            &watermark,
            |host, advance, legacy, _records| {
                assert_replay_mutations_conflict(host, &rows, advance, legacy);
            },
        );
    }

    #[test]
    fn sibling_connections_sharing_mapping_isolate_quarantine_attribution() {
        let host = native(&[], None);
        let (rows, wm) = sealed_page_for("erpnext", PARTY, T0);
        let bad = without_reference(&rows[0], "custom_norn_ref", "quarantine-conn-a-1");
        quarantine(&host, "erpnext.a", &bad, &wm, T0);
        let config: Value = serde_json::from_str(ERPNEXT_CONFIG).unwrap();
        let mut siblings = [config[0].clone(), config[0].clone()];
        siblings[0]["id"] = json!("erpnext.a");
        siblings[1]["id"] = json!("erpnext.b");
        let mut sources = rest_sources(&json!(siblings).to_string());
        for (id, now, held, outcome) in [
            ("erpnext.a", T0 + 10, true, "partial"),
            ("erpnext.b", T0 + 20, false, "ok"),
        ] {
            assert_eq!(unresolved(&host, id), held);
            claim(&mut sources, id, now);
            assert_eq!(sync(&host, id, &mut sources, now, false).outcome, outcome);
        }
    }

    #[test]
    fn unicode_identity_bytes_fenced_in_v3_and_preserved_in_v2_replay() {
        let (rows, wm) = sealed_page_for("erpnext", PARTY, T0);
        let mut decomposed = rows[0].clone();
        decomposed.1.partition = "Party-e\u{0301}".into();
        edit_payload(
            &mut decomposed,
            "customer_name",
            "Cafe\u{0301} Corp".into(),
            true,
        );
        let mut composed = decomposed.clone();
        composed.1.partition = "Party-\u{00e9}".into();
        legacy_replay(
            "run-decomposed",
            &[decomposed],
            &wm,
            |host, advance, _, records| {
                assert!(records[0].starts_with("mapping-identity:"));
                assert!(matches!(
                    host.capture_source_page_planned(std::slice::from_ref(&composed), advance, 10),
                    Err(SourceCaptureError::CursorConflict(_))
                ));
            },
        );
    }

    #[test]
    fn legacy_quarantine_redelivered_by_sibling_stays_attributed_to_original_connection() {
        let db = TempDb::new("legacy-quarantine-sibling").unwrap();
        let (rows, wm) = sealed_page_for("erpnext", PARTY, T0);
        let bad = without_reference(&rows[0], "custom_norn_ref", "legacy-q-sibling-1");
        let open = |install| native(&[], Some((db.path(), install)));
        let execute = |sql, params: &[SqlValue]| {
            NativeEngine::open(db.path(), StoreOptions::default())
                .unwrap()
                .execute(sql, params)
                .unwrap();
        };
        quarantine(&open(true), "erpnext.a", &bad, &wm, T0);
        execute(r#"DELETE FROM "_norn_source_evidence""#, &[]);
        let host = open(false);
        quarantine(&host, "erpnext.b", &bad, &wm, T0 + 10);
        assert!(unresolved(&host, "erpnext.a"));
        let corrected = versioned(&rows[0], "2099-01-01 00:00:00", "legacy-corr-1");
        let landed = host.ingest(&[corrected]).unwrap();
        assert!(matches!(
            landed[0].outcome,
            MappingOutcome::Landed | MappingOutcome::AlreadyLanded
        ));
        assert!(!unresolved(&host, "erpnext.a"));
        execute(
            r#"DELETE FROM "_norn_source_evidence" WHERE "observation_id" = ?1"#,
            &[SqlValue::Text(landed[0].observation_id.clone())],
        );
        assert!(unresolved(&open(false), "erpnext.a"));
    }
}
