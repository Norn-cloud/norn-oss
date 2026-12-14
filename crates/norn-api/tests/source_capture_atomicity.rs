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
    use hegel::generators as gs;
    use std::collections::BTreeMap;
    use std::path::Path;
    use std::sync::atomic::Ordering;

    use norn_api::host::SourceCaptureError::LeaseFenced;
    use norn_api::host::{DevHost, SourceCapturePlan};
    use norn_api::pull::{Limits, Pull, PullProfile, Watermark, observation};
    use norn_api::sources::{RUN_LEASE_MS, RunSummary, Sources, Step, Trigger};
    use norn_cell::MappingOutcome::Quarantined;
    use norn_cell::engine::{NativeEngine, SqlEngine};
    use norn_cell::mapping_bundle::MappingInput;
    use norn_cell::source_cursor::{CursorAdvanceSpec, SourceCursorRecord, SourceLease};
    use norn_cell::{HostStore, StoreOptions};
    use norn_ir::{ArtifactEnvelope, RuntimeValue};

    use serde_json::{Value, json};

    use super::super::pull_rest::{
        CFG as ERPNEXT_CONFIG, assert_sync_failure as failure, done, empty_page, profile_of,
        record, recorded_pages, request,
    };

    type Host = DevHost<NativeEngine>;
    type SealedRow = (norn_kernel::Observed<RuntimeValue>, MappingInput);
    const ERP: &str = "erpnext.rest";
    const MAPPING: &str = "erpnext.rest.mapping";
    const PARTY: &str = "Party";
    const HOLDING: &str = "Warehouse Lot Balance";
    const RECORDED_AT: &str = "2026-11-12T12:00:00Z";
    const T0: u64 = 1_794_484_800_000;
    const SANDBOX_HOSTS: &str = "erpnext.example,odoo.example,cursor-mock";

    fn open_faultable_host(path: Option<&Path>) -> FaultableHost {
        let (model, input) = admit_and_model(&artifacts().unwrap()).unwrap();
        faultable_host(&model, path, Some(input)).unwrap()
    }

    fn native_with(extra: &[ArtifactEnvelope], file: Option<&Path>) -> Host {
        let mut set = artifacts().unwrap();
        set.extend_from_slice(extra);
        let (model, input) = admit_and_model(&set).unwrap();
        let Some(path) = file else {
            return rest::installed_host(model, input, cell_scope()).unwrap();
        };
        let store = HostStore::open(path, model, StoreOptions::default()).unwrap();
        DevHost::from_store(store, cell_scope(), |_| BTreeMap::new()).unwrap()
    }

    fn native() -> Host {
        native_with(&[], None)
    }

    fn dataset<'a>(profile: &'a PullProfile, url: &str) -> &'a str {
        let feed = profile.feeds.iter().find(|f| url.contains(&f.request.path));
        &feed.unwrap().dataset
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

    fn lease<E: SqlEngine>(host: &DevHost<E>, id: &str, now: u64) -> SourceLease {
        host.acquire_source_lease(id, "run-capture", now, RUN_LEASE_MS)
            .unwrap()
    }

    fn connection_status(host: &Host) -> Option<String> {
        let status = record(host, "source.Connection", ERP)
            .get("status")
            .cloned();
        status
            .as_ref()
            .and_then(RuntimeValue::as_str)
            .map(str::to_owned)
    }

    fn cursors<E: SqlEngine>(host: &DevHost<E>, id: &str) -> BTreeMap<String, SourceCursorRecord> {
        host.source_cursors(id).unwrap()
    }

    fn claim(sources: &mut Sources, id: &str, now: u64) {
        sources
            .claim(id, Trigger::Manual, "user:owner@demo", now)
            .unwrap();
    }

    fn rest_sources(config: &str) -> Sources {
        Sources::with_allowed_hosts(&cell_scope(), config, &secrets(), SANDBOX_HOSTS).unwrap()
    }

    fn seal(dataset: &str, edit: impl FnOnce(&mut Value)) -> (Vec<SealedRow>, Watermark) {
        let mut profile = profile_of("erpnext");
        profile.feeds.retain(|feed| feed.dataset == dataset);
        let mut pull = Pull::new(profile.clone(), BTreeMap::new(), Limits::default());
        let req = pull.next_request().unwrap();
        let (status, mut body) = recorded_pages("erpnext").remove(&req.dataset).unwrap();
        edit(&mut body);
        let accepted = pull.accept(status, body.to_string().as_bytes()).unwrap();
        let mapping = MappingInput {
            mapping: MAPPING.into(),
            dataset: dataset.into(),
            connector_instance: "sandbox".into(),
            partition: dataset.into(),
            recorded_at: norn_ir::provenance::UtcTimestamp(RECORDED_AT.into()),
        };
        let seal = |row| (observation(&profile, row, T0).unwrap(), mapping.clone());
        let rows = accepted.rows.iter().map(seal).collect();
        (rows, accepted.advance.watermark().unwrap().clone())
    }

    fn cursor_advance<E: SqlEngine>(
        (host, connection, dataset): (&DevHost<E>, &str, &str),
        now_ms: u64,
        wm: &Watermark,
    ) -> (SourceLease, CursorAdvanceSpec) {
        let lease = lease(host, connection, now_ms);
        let spec = CursorAdvanceSpec {
            connection_id: connection.into(),
            dataset: dataset.into(),
            lease_id: lease.lease_id.clone(),
            generation: lease.generation,
            now_ms,
            expected_previous_cursor: None,
            next_cursor: Some(wm.cursor_json().unwrap()),
            renew_ttl_ms: Some(RUN_LEASE_MS),
        };
        (lease, spec)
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
            let ds = dataset(&profile, url);
            pages
                .remove(ds)
                .unwrap_or_else(|| (200, empty_page(&profile, ds)))
        })
    }

    #[hegel::test(crate::hegel_cases(6))]
    fn dispute_fallback_retries_through_faults_and_fences_an_expired_clock(tc: hegel::TestCase) {
        let ledger_failures = tc.draw(crate::ints::<usize>(0, 3));
        let cursor_failures = tc.draw(crate::ints::<usize>(0, 3));
        let expired = tc.draw(gs::booleans());
        let (host, cursor_fault, ledger_fault) = open_faultable_host(None);
        let (rows, wm) = seal(HOLDING, |body| {
            let items = body["data"].as_array_mut().unwrap();
            items.truncate(2);
            items[1]["name"] = json!("WLB-cafe\u{0301}");
        });
        let (_, advance) = cursor_advance((&host, ERP, HOLDING), T0, &wm);
        let plan = host
            .capture_source_page_planned(&rows, &advance, 10)
            .unwrap();
        let SourceCapturePlan::DisputeFallback(mut fallback) = plan else {
            panic!("expected mid-page identity dispute")
        };
        let mut schedule = vec![((false, true), false, None); ledger_failures];
        schedule.push(((false, false), false, Some(1)));
        schedule.extend(expired.then_some(((false, false), true, None)));
        schedule.extend(vec![((true, false), false, None); cursor_failures]);
        schedule.push((
            (false, false),
            false,
            Some(usize::from(cursor_failures == 0)),
        ));
        let last = schedule.len() - 1;
        for (index, (now, (faults, late, count))) in (T0 + 2..).zip(schedule).enumerate() {
            cursor_fault.store(faults.0, Ordering::Release);
            ledger_fault.store(faults.1, Ordering::Release);
            let at = if late { now + RUN_LEASE_MS } else { now };
            let step = host.step_source_dispute_fallback(&mut fallback, at, 1);
            match count {
                Some(count) => assert_eq!(step.unwrap().len(), count),
                None if late => assert!(matches!(step, Err(LeaseFenced(_)))),
                None => assert!(step.is_err()),
            }
            let complete = index == last;
            assert_eq!(fallback.is_complete(), complete);
            let cursors = cursors(&host, ERP);
            assert_eq!(cursors.is_empty(), !complete);
            assert_eq!(cursors.contains_key(HOLDING), complete);
        }
    }

    #[hegel::test(crate::hegel_cases(8))]
    fn a_mapping_bind_lands_only_for_the_active_revision_without_a_cursor_fault(
        tc: hegel::TestCase,
    ) {
        let (stale, faulted) = (tc.draw(gs::booleans()), tc.draw(gs::booleans()));
        let (host, fault, _) = open_faultable_host(None);
        let active = host.active_mapping_binding(MAPPING).unwrap().unwrap();
        let revision = if stale {
            format!("{active}#stale")
        } else {
            active.clone()
        };
        let lease = lease(&host, ERP, T0);
        let cursor = r#"{"version":"2026-01-01 00:00:00","id":"CUST-1"}"#;
        let seed = BTreeMap::from([(PARTY.to_owned(), cursor.to_owned())]);
        let mapping = (MAPPING, revision.as_str());
        fault.store(faulted, Ordering::Release);
        let bound = host.bind_source_mapping(ERP, mapping, &lease, T0, &seed);
        let lands = !stale && !faulted;
        assert_eq!(bound.is_ok(), lands, "{bound:?}");
        if stale {
            for result in [
                bound,
                host.reset_source_cursors(ERP, mapping, &lease, T0),
                host.seed_source_cursors(ERP, &lease, T0, &seed, Some(mapping)),
            ] {
                assert!(matches!(result, Err(LeaseFenced(_))), "{result:?}");
            }
        }
        let binding = host.source_mapping_binding(ERP).unwrap();
        assert_eq!(binding, lands.then_some(active));
        let cursors = cursors(&host, ERP);
        assert_eq!(
            (cursors.is_empty(), cursors.contains_key(PARTY)),
            (!lands, lands)
        );
    }

    #[hegel::test(crate::hegel_cases(4))]
    fn a_credentialless_worker_inside_the_lease_cannot_clobber_the_active_one(tc: hegel::TestCase) {
        let offset = tc.draw(crate::ints::<u64>(0, RUN_LEASE_MS.saturating_sub(1)));
        let host = native();
        let mut active = rest_sources(ERPNEXT_CONFIG);
        claim(&mut active, ERP, T0);
        request(active.step(&host, ERP, None, T0));
        assert_eq!(connection_status(&host).as_deref(), Some("syncing"));
        let none = BTreeMap::new();
        let mut rival =
            Sources::with_allowed_hosts(&cell_scope(), ERPNEXT_CONFIG, &none, SANDBOX_HOSTS)
                .unwrap();
        claim(&mut rival, ERP, T0 + offset);
        let fenced = done(rival.step(&host, ERP, None, T0 + offset));
        failure(&fenced, "source.lease_fenced");
        assert_eq!(connection_status(&host).as_deref(), Some("syncing"));
    }

    #[hegel::test(crate::hegel_cases(6))]
    fn quarantine_holds_exactly_the_sibling_connections_that_captured_it(tc: hegel::TestCase) {
        let held: [bool; 3] = std::array::from_fn(|_| tc.draw(gs::booleans()));
        let ids = ["erpnext.a", "erpnext.b", "erpnext.c"];
        let host = native();
        let (rows, wm) = seal(PARTY, |_| {});
        for (index, (id, _)) in ids
            .into_iter()
            .zip(held)
            .enumerate()
            .filter(|(_, (_, h))| *h)
        {
            let mut bad = rows[index].clone();
            let RuntimeValue::Object(input) = &mut bad.0.input else {
                panic!("sealed observation input")
            };
            let Some(RuntimeValue::Object(payload)) = input.get_mut("payload") else {
                panic!("sealed payload")
            };
            payload.insert("custom_norn_ref".into(), RuntimeValue::Null);
            let digest = norn_ir::canonical::HashProfile::Norn1
                .hash_json(serde_json::to_string(&input["payload"]).unwrap())
                .unwrap();
            input.insert("payload_digest".into(), RuntimeValue::from(digest));
            input.insert(
                "event_id".into(),
                RuntimeValue::from(format!("quarantine-{id}")),
            );
            let (lease, advance) = cursor_advance((&host, id, PARTY), T0, &wm);
            let outcomes = host
                .ingest_source_page(std::slice::from_ref(&bad), &advance)
                .unwrap();
            assert!(matches!(outcomes[0].outcome, Quarantined(_)));
            host.release_source_lease(id, &lease.lease_id, lease.generation)
                .unwrap();
        }
        let config: Value = serde_json::from_str(ERPNEXT_CONFIG).unwrap();
        let siblings = ids.map(|id| {
            let mut sibling = config[0].clone();
            sibling["id"] = json!(id);
            sibling
        });
        let mut sources = rest_sources(&json!(siblings).to_string());
        for ((id, held), now) in ids.into_iter().zip(held).zip((T0 + 10..).step_by(10)) {
            let unresolved = host
                .unresolved_quarantined_datasets(MAPPING, Some(id))
                .unwrap();
            assert_eq!(unresolved.contains(PARTY), held, "{id}");
            assert_eq!(unresolved.is_empty(), !held, "{id}");
            claim(&mut sources, id, now);
            let outcome = sync(&host, id, &mut sources, now, false).outcome;
            assert_eq!(outcome, if held { "partial" } else { "ok" }, "{id}");
        }
    }

    #[hegel::test(crate::hegel_cases(6))]
    fn cursor_commit_fault_matrix_rolls_back_or_recovers_pending_rows(tc: hegel::TestCase) {
        let after = tc.draw(gs::booleans());
        let delay = tc.draw(crate::ints::<u64>(10, 100));
        let profile = profile_of("erpnext");
        let db = TempDb::new("cursor-commit-recovery").unwrap();
        let (host, cursor_fault, ledger_fault) = open_faultable_host(after.then(|| db.path()));
        let mut sources = rest_sources(ERPNEXT_CONFIG);
        claim(&mut sources, ERP, T0);
        let req = request(sources.step(&host, ERP, None, T0));
        let ds = dataset(&profile, &req.url);
        let (status, page) = recorded_pages("erpnext").remove(ds).unwrap();
        let count = u64::try_from(page["data"].as_array().unwrap().len()).unwrap();
        let fault = if after { ledger_fault } else { cursor_fault };
        fault.store(true, Ordering::Release);
        let failed = done(respond(&mut sources, &host, ERP, T0 + 1, status, &page));
        failure(&failed, "source.ingest");
        let captured = cursors(&host, ERP);
        assert_eq!(
            (captured.contains_key(ds), captured.is_empty()),
            (after, !after)
        );
        assert_eq!(
            host.pending_source_captures(ERP).unwrap().is_empty(),
            !after
        );
        let party = ("canon.Party", "demo/party/owner");
        assert!(host.host_object(party.0, party.1).unwrap().is_none());
        fault.store(false, Ordering::Release);
        let mut retry = rest_sources(ERPNEXT_CONFIG);
        let now = T0 + delay;
        claim(&mut retry, ERP, now);
        let summary = if after {
            drop(host);
            let next = native_with(&[], Some(db.path()));
            let summary = sync(&next, ERP, &mut retry, now, false);
            assert_eq!(summary.rows_landed, count);
            assert_eq!(next.pending_source_captures(ERP).unwrap().as_slice(), []);
            assert!(next.host_object(party.0, party.1).unwrap().is_some());
            summary
        } else {
            let wm = record(&host, "source.Connection", ERP)
                .get("watermark")
                .cloned();
            assert_eq!(wm.as_ref().and_then(RuntimeValue::as_str), Some("{}"));
            let summary = sync(&host, ERP, &mut retry, now, true);
            assert!(summary.rows_read > 0 && summary.rows_landed == summary.rows_read);
            assert_eq!(cursors(&host, ERP).len(), profile.feeds.len());
            summary
        };
        assert_eq!(summary.outcome, "ok");
    }

    #[hegel::test(crate::hegel_cases(6))]
    fn empty_terminal_page_advances_cursor_atomically(tc: hegel::TestCase) {
        let empty_pages = tc.draw(crate::ints::<usize>(1, 4));
        let malformed = tc.draw(gs::booleans());
        let renamed = tc.draw(gs::from_regex("[A-Za-z]{4,10}"));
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
        feed.version_kind = Some(norn_ir::VersionKind::Uint64);
        feed.initial.version = "0".into();
        feed.version_path = "content:/created".into();
        let ds = feed.dataset.clone();
        let id = "erpnext.cursor";
        doc["artifactId"] = json!("erpnext.cursor.connector");
        doc["payload"]["extensions"]["norn.pull/1"] = json!(profile);
        let host = native_with(&[serde_json::from_value(doc).unwrap()], None);
        let mut config: Value = serde_json::from_str(ERPNEXT_CONFIG).unwrap();
        config[0]["id"] = json!(id);
        config[0]["connector"] = json!("erpnext.cursor.connector");
        config[0]["baseUrl"] = json!("http://cursor-mock:8000");
        let mut sources = rest_sources(&config.to_string());
        claim(&mut sources, id, T0);
        let (_, mut first) = recorded_pages("erpnext").remove(&ds).unwrap();
        let data = first["data"].as_array_mut().unwrap();
        let greatest = data.len();
        for (i, row) in data.iter_mut().enumerate() {
            row["created"] = json!(i + 1);
        }
        let mut pages = 0_usize;
        let stop_at = empty_pages + 1;
        let summary = drive(&host, id, &mut sources, T0, |_| {
            pages += 1;
            let mut page = if pages == 1 {
                first.clone()
            } else {
                json!({"data": []})
            };
            let more = pages < stop_at;
            page["pageInfo"] = json!({"hasNextPage": more, "endCursor": format!("cur-{pages}")});
            (200, page)
        });
        assert_eq!((summary.outcome, pages), ("ok", stop_at));
        let checkpoint = cursors(&host, id)[&ds].cursor_json.clone();
        let bound: Value = serde_json::from_str(&checkpoint).unwrap();
        assert_eq!(bound["cursor"]["version"], greatest.to_string());
        if malformed {
            claim(&mut sources, id, T0 + 1);
            request(sources.step(&host, id, None, T0 + 1));
            let bad = json!({"data": [], "pageInfo": {"hasNextPage": "false"}});
            failure(
                &done(respond(&mut sources, &host, id, T0 + 2, 200, &bad)),
                "source.response_shape",
            );
            assert_eq!(cursors(&host, id)[&ds].cursor_json, checkpoint);
        }
        let mut page = json!({"data": [first["data"][0]], "pageInfo": {"hasNextPage": false}});
        let mut ids = Vec::new();
        for (now, name) in (T0 + 10..).zip(["Owner", renamed.as_str(), "Owner", "Owner"]) {
            claim(&mut sources, id, now);
            page["data"][0]["customer_name"] = json!(name);
            let run = drive(&host, id, &mut sources, now, |_| (200, page.clone()));
            assert_eq!(run.outcome, "ok", "{run:?}");
            ids.push(cursors(&host, id)[&ds].records.clone());
        }
        assert!(!ids[0].is_empty() && ids[0] != ids[1] && ids[0] != ids[2] && ids[2] == ids[3]);
    }
}
