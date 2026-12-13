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
    use norn_testkit::hegel::generators as gs;
    use std::collections::BTreeMap;
    use std::path::Path;
    use std::sync::atomic::Ordering;

    use norn_api::host::{DevHost, SourceCaptureError, SourceCapturePlan};
    use norn_api::pull::{Limits, Pull, PullProfile, Watermark, observation};
    use norn_api::sources::{RUN_LEASE_MS, RunSummary, Sources, Step, Trigger};
    use norn_cell::engine::{NativeEngine, SqlEngine};
    use norn_cell::mapping_bundle::MappingInput;
    use norn_cell::source_cursor::{CursorAdvanceSpec, SourceCursorRecord, SourceLease};
    use norn_cell::{HostStore, MappingOutcome, StoreOptions};
    use norn_ir::{ArtifactEnvelope, RuntimeValue};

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
        let mut store = HostStore::open(path, model.clone(), StoreOptions::default()).unwrap();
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
        let connection = record(host, "source.Connection", id);
        connection.get(field).unwrap().clone()
    }

    fn cursors<E: SqlEngine>(host: &DevHost<E>, id: &str) -> BTreeMap<String, SourceCursorRecord> {
        host.source_cursors(id).unwrap()
    }

    fn release<E: SqlEngine>(host: &DevHost<E>, id: &str, lease: &SourceLease) -> bool {
        host.release_source_lease(id, &lease.lease_id, lease.generation)
            .unwrap()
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

    fn rest_sources(config: &str) -> Sources {
        Sources::with_allowed_hosts(&cell_scope(), config, &secrets(), SANDBOX_HOSTS).unwrap()
    }

    use super::super::pull_rest::{
        CFG as ERPNEXT_CONFIG, assert_sync_failure as failure, done, empty_page, profile_of,
        record, recorded_pages, request,
    };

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
        (rows, accepted.advance.watermark().unwrap().clone())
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
    #[rustfmt::skip]
    fn empty_terminal_page_advances_cursor_atomically() {
        crate::assert_hegel(4, |tc| {
            let generated = tc.draw(gs::from_regex("law_[a-z]{4,10}"));
            let connector = rest::artifact("fixtures/packs/erpnext-rest/artifacts/erpnext.rest.connector.json").unwrap();
            let mut doc = serde_json::to_value(connector).unwrap();
            let mut profile = profile_of("erpnext");
            profile.feeds.truncate(1);
            let feed = &mut profile.feeds[0];
            feed.paging = norn_api::pull::Paging::Cursor {
                size: 2,
                next_cursor_path: "/pageInfo/endCursor".into(),
                has_next_path: "/pageInfo/hasNextPage".into(),
            };
            feed.request.query.insert("after".into(), "{{cursor}}".into());
            feed.version_kind = Some(norn_ir::VersionKind::Uint64);
            feed.initial.version = "0".into();
            feed.version_path = "content:/created".into();
            let feed = feed.clone();
            let id = "erpnext.cursor";
            doc["artifactId"] = json!("erpnext.cursor.connector");
            doc["payload"]["extensions"]["norn.pull/1"] = json!(profile);
            let host = native(&[serde_json::from_value(doc).unwrap()], None);
            let mut config: Value = serde_json::from_str(ERPNEXT_CONFIG).unwrap();
            config[0]["id"] = json!(id);
            config[0]["connector"] = json!("erpnext.cursor.connector");
            config[0]["baseUrl"] = json!("http://cursor-mock:8000");
            let mut sources = rest_sources(&config.to_string());
            claim(&mut sources, id, T0);
            let (_, mut first) = recorded_pages("erpnext").remove(&feed.dataset).unwrap();
            let data = first["data"].as_array_mut().unwrap();
            let greatest = data.len();
            for (i, row) in data.iter_mut().enumerate() {
                row["created"] = json!(i + 1);
            }
            let mut pages = 0;
            let summary = drive(&host, id, &mut sources, T0, |_| {
                pages += 1;
                let mut page = if pages == 1 { first.clone() } else { json!({"data": []}) };
                page["pageInfo"] = json!({"hasNextPage": true, "endCursor": format!("cur-{pages}")});
                (200, page)
            });
            assert_eq!((summary.outcome, pages), ("ok", 1000));
            let checkpoint = cursors(&host, id)[&feed.dataset].cursor_json.clone();
            claim(&mut sources, id, T0 + 1);
            request(sources.step(&host, id, None, T0 + 1));
            let malformed = json!({"data": [], "pageInfo": {"hasNextPage": "false"}});
            failure(&done(respond(&mut sources, &host, id, T0 + 2, 200, &malformed)), "source.response_shape");
            assert_eq!(cursors(&host, id)[&feed.dataset].cursor_json, checkpoint);
            let mut sources = rest_sources(&config.to_string());
            claim(&mut sources, id, T0 + 3);
            let resumed = request(sources.step(&host, id, None, T0 + 3));
            assert!(resumed.url.contains("after=cur-1000"));
            let mut page = json!({"data": [], "pageInfo": {"hasNextPage": false}});
            let ended = done(respond(&mut sources, &host, id, T0 + 4, 200, &page));
            assert_eq!(ended.outcome, "ok");
            let checkpoint = cursors(&host, id)[&feed.dataset].cursor_json.clone();
            let bound: Value = serde_json::from_str(&checkpoint).unwrap();
            assert_eq!(bound["cursor"]["version"], greatest.to_string());
            page["data"] = json!([first["data"][0]]);
            let mut ids = Vec::new();
            for (i, name) in ["Owner", generated.as_str(), "Owner", "Owner"].into_iter().enumerate() {
                let now = T0 + 10 + u64::try_from(i).unwrap();
                claim(&mut sources, id, now);
                page["data"][0]["customer_name"] = json!(name);
                let run = drive(&host, id, &mut sources, now, |_| (200, page.clone()));
                assert_eq!(run.outcome, "ok", "{run:?}");
                let obj = host.host_object("canon.Party", "demo/party/owner").unwrap().unwrap();
                assert_eq!(obj.get("display_name").and_then(RuntimeValue::as_str), Some(name));
                ids.push(cursors(&host, id)[&feed.dataset].records.clone());
            }
            assert!(!ids[0].is_empty() && ids[0] != ids[1] && ids[0] != ids[2]);
            assert_eq!(ids[2], ids[3]);
        });
    }

    #[test]
    #[rustfmt::skip]
    fn mid_page_framing_failure_rolls_back_and_quarantined_rows_capture_with_cursor() {
        crate::assert_hegel(6, |tc| {
            let generated = tc.draw(gs::from_regex("law_[a-z]{4,10}"));
            let host = native(&[], None);
            let dataset = "product.product";
            let (rows, wm) = sealed_page_for("odoo", dataset, T0);
            let advance = terminal(&host, ODOO, dataset, &wm, T0);
            let mut malformed = rows.clone();
            raw_input(&mut malformed[1]).remove("payload");
            assert!(host.ingest_source_page(&malformed, &advance).is_err());
            assert!(cursors(&host, ODOO).is_empty());
            let bad = without_reference(&rows[0], "x_norn_ref", generated.as_str());
            let captured = host.ingest_source_page(&[bad], &advance).unwrap();
            assert!(matches!(&captured[0].outcome, MappingOutcome::Quarantined(reasons) if !reasons.is_empty()));
            assert!(cursors(&host, ODOO).contains_key(dataset));
        });
    }

    #[test]
    #[rustfmt::skip]
    fn expired_lease_racing_a_newer_sync_is_fenced_and_does_not_clobber_connection() {
        crate::assert_hegel(6, |tc| {
            let generated = tc.draw(gs::integers::<u64>().min_value(1).max_value(1000));
            let host = native(&[], None);
            let mut stale = rest_sources(ERPNEXT_CONFIG);
            claim(&mut stale, ERP, T0);
            let req = request(stale.step(&host, ERP, None, T0));
            let old = host.source_lease(ERP).unwrap().unwrap();
            assert_eq!(old.generation, 1);
            assert!(matches!(
                    host.acquire_source_lease(ERP, "early", T0 + generated, RUN_LEASE_MS),
                    Err(SourceCaptureError::LeaseFenced(_))
            ));
            let now = T0 + RUN_LEASE_MS;
            let mut winner = rest_sources(ERPNEXT_CONFIG);
            claim(&mut winner, ERP, now);
            assert_eq!(sync(&host, ERP, &mut winner, now, true).outcome, "ok");
            let watermark = connection(&host, ERP, "watermark");
            assert_ne!(watermark, RuntimeValue::from("{}"));
            assert_eq!(connection(&host, ERP, "status").as_str(), Some("ok"));
            let (status, page) = recorded_pages("erpnext").remove(dataset(&profile_of("erpnext"), &req.url)).unwrap();
            failure(&done(respond(&mut stale, &host, ERP, now + 50, status, &page)), "source.lease_fenced");
            assert!(!release(&host, ERP, &old));
            assert_eq!(connection(&host, ERP, "status").as_str(), Some("ok"));
            assert_eq!(connection(&host, ERP, "watermark"), watermark);
        });
    }

    #[test]
    #[rustfmt::skip]
    fn cursor_commit_fault_matrix_rolls_back_or_recovers_pending_rows() {
        crate::assert_hegel(4, |tc| {
            let generated = tc.draw(gs::integers::<u64>().min_value(10).max_value(100));
            let artifacts = rest_artifacts(&[]);
            let profile = profile_of("erpnext");
            for after in [false, true] {
                let db = TempDb::new("cursor-commit-recovery").unwrap();
                let (host, cursor_fault, ledger_fault) = open_faultable_host(&artifacts, after.then(|| db.path()));
                let mut sources = rest_sources(ERPNEXT_CONFIG);
                claim(&mut sources, ERP, T0);
                let req = request(sources.step(&host, ERP, None, T0));
                let dataset = dataset(&profile, &req.url);
                let (status, page) = recorded_pages("erpnext").remove(dataset).unwrap();
                let count = u64::try_from(page["data"].as_array().unwrap().len()).unwrap();
                let fault = if after { ledger_fault } else { cursor_fault };
                fault.store(true, Ordering::Release);
                failure(&done(respond(&mut sources, &host, ERP, T0 + 1, status, &page)), "source.ingest");
                let captured = cursors(&host, ERP);
                assert_eq!(captured.contains_key(dataset), after);
                assert_eq!(captured.is_empty(), !after);
                let pending = host.pending_source_captures(ERP).unwrap();
                assert_eq!(pending.is_empty(), !after);
                let party = ("canon.Party", "demo/party/owner");
                assert!(host.host_object(party.0, party.1).unwrap().is_none());
                fault.store(false, Ordering::Release);
                let mut retry = rest_sources(ERPNEXT_CONFIG);
                let now = T0 + generated;
                claim(&mut retry, ERP, now);
                let summary = if after {
                    drop(host);
                    let next = native(&[], Some((db.path(), false)));
                    let summary = sync(&next, ERP, &mut retry, now, false);
                    assert_eq!(summary.rows_landed, count);
                    assert_eq!(next.pending_source_captures(ERP).unwrap().as_slice(), []);
                    assert!(next.host_object(party.0, party.1).unwrap().is_some());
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
        });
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
    #[rustfmt::skip]
    fn cursor_replay_matrix_preserves_observations_and_fences_conflicting_pages() {
        crate::assert_hegel(3, |tc| {
            let generated = tc.draw(gs::from_regex("law_[a-z]{4,10}"));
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
                        edit_payload(row, "customer_name", generated.as_str().into(), true);
                    }
                }
                let lease = lease(&host, ERP, T0);
                let advance = cursor_advance((ERP, PARTY), &lease, T0 + 1, terminal.then(|| cursor.clone()));
                let first = host.ingest_source_page(&rows, &advance).unwrap();
                assert_eq!(first.len(), len);
                for (index, row) in first.iter().enumerate() {
                    if dispute && index == 1 {
                        let MappingOutcome::Quarantined(reasons) = &row.outcome else { panic!("{:?}", row.outcome) };
                        assert!(reasons.iter().any(|reason| reason.code == "core.boundary.import_finding"));
                    } else {
                        assert_eq!(row.outcome, MappingOutcome::Landed);
                    }
                }
                let before = cursors(&host, ERP);
                assert_eq!(before.get(PARTY).map(|stored| &stored.cursor_json), advance.next_cursor.as_ref());
                assert_eq!(host.pending_source_captures(ERP).unwrap().as_slice(), []);
                let replay = host.ingest_source_page(&redelivery[..len], &advance).unwrap();
                assert_eq!(replay.len(), len);
                for (first, replay) in first.iter().zip(&replay) {
                    assert_eq!(replay.observation_id, first.observation_id);
                    if !dispute {
                        assert_eq!(replay.outcome, MappingOutcome::AlreadyLanded);
                    }
                }
                assert_eq!(cursors(&host, ERP), before);
                if !terminal {
                    let advance = CursorAdvanceSpec { next_cursor: Some(cursor.clone()), now_ms: T0 + 2, ..advance };
                    assert_eq!(host.ingest_source_page(&[], &advance).unwrap().as_slice(), []);
                } else if !dispute {
                    assert_terminal_page_conflicts(&host, &advance, &rows);
                }
                assert_eq!(cursors(&host, ERP)[PARTY].cursor_json, cursor);
            }
        });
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
    #[rustfmt::skip]
    fn dispute_fallback_retains_row_on_error_and_checks_fresh_lease_clock() {
        crate::assert_hegel(4, |tc| {
            let generated = tc.draw(gs::integers::<u64>().min_value(1).max_value(999));
            let started = T0.saturating_add(generated);
            let (host, cursor_fault, ledger_fault) = open_faultable_host(&rest_artifacts(&[]), None);
            let (rows, wm) = seal_holding_rows(|items| items[1]["name"] = json!("WLB-cafe\u{0301}"));
            let advance = terminal(&host, ERP, HOLDING, &wm, started);
            let plan = host.capture_source_page_planned(&rows, &advance, 10).unwrap();
            let SourceCapturePlan::DisputeFallback(mut fallback) = plan else { panic!("expected mid-page identity dispute") };
            for (now, faults, count, fenced) in [
                (started + 2, (false, true), None, false),
                (started + 3, (false, false), Some(1), false),
                (started + 3 + RUN_LEASE_MS, (false, false), None, true),
                (started + 4, (true, false), None, false),
                (started + 5, (false, false), Some(0), false),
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
        });
    }

    #[test]
    #[rustfmt::skip]
    fn stale_mapping_revision_fences_reset_bind_and_seed() {
        crate::assert_hegel(6, |tc| {
            let generated = tc.draw(gs::from_regex("erpnext[.]rest[.]mapping@0[.]0[.]0#stale[a-z]{4}"));
            let host = native(&[], None);
            let active = host.active_mapping_binding(MAPPING).unwrap().unwrap();
            let stale = (MAPPING, generated.as_str());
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
        });
    }

    fn legacy_seed() -> BTreeMap<String, String> {
        BTreeMap::from([(
            PARTY.into(),
            r#"{"version":"2026-01-01 00:00:00","id":"CUST-1"}"#.into(),
        )])
    }

    #[test]
    #[rustfmt::skip]
    fn bind_source_mapping_rolls_back_binding_on_seed_cursor_fault() {
        crate::assert_hegel(4, |tc| {
            let generated = tc.draw(gs::integers::<u64>().min_value(1).max_value(999));
            let started = T0.saturating_add(generated);
            let (host, fault, _) = open_faultable_host(&rest_artifacts(&[]), None);
            let active = host.active_mapping_binding(MAPPING).unwrap().unwrap();
            let lease = lease(&host, ERP, started);
            let bind = || host.bind_source_mapping(ERP, (MAPPING, &active), &lease, started, &legacy_seed());
            fault.store(true, Ordering::Release);
            assert!(bind().is_err());
            assert!(host.source_mapping_binding(ERP).unwrap().is_none());
            assert!(cursors(&host, ERP).is_empty());
            fault.store(false, Ordering::Release);
            bind().unwrap();
            assert_eq!(host.source_mapping_binding(ERP).unwrap(), Some(active));
            assert!(cursors(&host, ERP).contains_key(PARTY));
        });
    }

    #[test]
    #[rustfmt::skip]
    fn report_write_fault_with_report_pack_installed_fails_finish() {
        crate::assert_hegel(4, |tc| {
            let generated = tc.draw(gs::integers::<u64>().min_value(1).max_value(999));
            let started = T0.saturating_add(generated);
            let (host, _, fault) = open_faultable_host(&rest_artifacts(&[]), None);
            let profile = profile_of("erpnext");
            let mut sources = rest_sources(ERPNEXT_CONFIG);
            claim(&mut sources, ERP, started);
            let mut seen = 0;
            let summary = drive(&host, ERP, &mut sources, started, |url| {
                    seen += 1;
                    if seen == profile.feeds.len() {
                        fault.store(true, Ordering::Release);
                    }
                    (200, empty_page(&profile, dataset(&profile, url)))
            });
            assert_eq!(summary.outcome,"failed");
            assert!(summary.error.is_some());
        });
    }

    #[test]
    #[rustfmt::skip]
    fn preflight_auth_failure_requires_lease_and_cannot_clobber_active_worker() {
        crate::assert_hegel(4, |tc| {
            let generated = tc.draw(gs::integers::<u64>().min_value(1).max_value(999));
            let started = T0.saturating_add(generated);
            let host = native(&[], None);
            let mut a = rest_sources(ERPNEXT_CONFIG);
            claim(&mut a, ERP, started);
            request(a.step(&host, ERP, None, started));
            assert_eq!(connection(&host, ERP, "status").as_str(), Some("syncing"));
            let mut b = Sources::with_allowed_hosts(&cell_scope(), ERPNEXT_CONFIG, &BTreeMap::new(), SANDBOX_HOSTS).unwrap();
            claim(&mut b, ERP, started);
            failure(&done(b.step(&host, ERP, None, started)), "source.lease_fenced");
            assert_eq!(connection(&host, ERP, "status").as_str(), Some("syncing"));
        });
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

    #[test]
    #[rustfmt::skip]
    fn sibling_connections_sharing_mapping_isolate_quarantine_attribution() {
        crate::assert_hegel(6, |tc| {
            let generated = tc.draw(gs::from_regex("erpnext[.]b[a-z]{4}"));
            let host = native(&[], None);
            let (rows, wm) = sealed_page_for("erpnext", PARTY, T0);
            let bad = without_reference(&rows[0], "custom_norn_ref", "quarantine-conn-a-1");
            quarantine(&host, "erpnext.a", &bad, &wm, T0);
            let config: Value = serde_json::from_str(ERPNEXT_CONFIG).unwrap();
            let mut siblings = [config[0].clone(), config[0].clone()];
            siblings[0]["id"] = json!("erpnext.a");
            siblings[1]["id"] = json!(generated.as_str());
            let mut sources = rest_sources(&json!(siblings).to_string());
            for (id, now, held, outcome) in
            [("erpnext.a", T0 + 10, true, "partial"), (generated.as_str(), T0 + 20, false, "ok")]
            {
                assert_eq!(unresolved(&host, id), held);
                claim(&mut sources, id, now);
                assert_eq!(sync(&host, id, &mut sources, now, false).outcome, outcome);
            }
        });
    }
}
