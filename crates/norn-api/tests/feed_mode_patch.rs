//! FEED-MODE-1 end-to-end regressions: `FeedMode::Patch`, typed watermarks, and
//! differential reduction against `norn_ir::feed`.
#[cfg(not(target_arch = "wasm32"))]
#[allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    reason = "FEED-MODE-1 integration regressions"
)]
mod tests {

    use norn_testkit::hegel::generators as gs;
    use std::{collections::BTreeMap, sync::OnceLock};

    use super::super::hosted_read::Mapping;
    use super::super::rest::{self, admit_and_model, rest_catalog, root};
    use norn_api::authz::{AccessRequest, Authorizer, ReadRequest};
    use norn_api::cell_definitions::plan_definitions;
    use norn_api::definition_routes::DefinitionKinds;
    use norn_api::host::DevHost;
    use norn_api::kernel_set::{AdmittedSet, admit_kernel_set_json};
    use norn_api::object_links::{ObjectLinkParams, get_object_links};
    use norn_api::provision::{TrustedBase, admit_submission};
    use norn_api::pull::{Limits, Method, Paging, Pull, PullProfile, observation};
    use norn_api::refusal::Refusal;
    use norn_api::scope::CellScope;
    use norn_api::sources::{Sources, Step, Trigger};
    use norn_cell::engine::NativeEngine;
    use norn_cell::mapping_bundle::MappingInput;
    use norn_cell::{HostStore, InstalledDefinitionInput, MappingOutcome, Model};
    use norn_checker::mapping::{SourceDocument, compile_mapping_artifact};
    use norn_ir::feed::{
        FeedDeclaration, FeedMode, FieldPatch, VersionKind, compose_object_patches, reduce_object,
    };
    use norn_ir::{ArtifactEnvelope, RuntimeValue};
    use serde_json::{Value, json};

    const RECORDED_AT: &str = "2026-11-12T12:00:00Z";
    const T0: u64 = 1_794_484_800_000;
    const WLB: &str = "Warehouse Lot Balance";
    const FULL_HOLDING_TMPL: &str = r#"{"resource_code":"GOLD","quantity":10.0,"unit":"g","location":"north","item_ref":"demo/item/gold","owner_ref":"demo/party/owner","custodian_ref":"demo/party/custodian","stock_cost":100.0,"cost_currency":"USD","valuation_method":"moving_average"}"#;
    const SOURCES_CFG: &str = r#"[{"id":"erpnext.rest","system":"erpnext","label":"ERPNext REST","connector":"erpnext.rest.connector","mapping":"erpnext.rest.mapping","instance":"sandbox","baseUrl":"http://erpnext.example:8000","orgId":"org_demo","environmentId":"dev","secretRefs":["erpnext_rest_token"],"headers":{"X-Frappe-Site-Name":"frontend"}}]"#;

    struct AllowAll;
    impl Authorizer for AllowAll {
        fn authorize(&self, _: &AccessRequest<'_>) -> Result<(), Refusal> {
            Ok(())
        }
        fn read(&self, _: &ReadRequest<'_>) -> Result<(), Refusal> {
            Ok(())
        }
    }

    use crate::cell_fixture::demo_query as scope_query;
    fn holding_links(host: &DevHost<NativeEngine>, key: &str, role: &str) -> Vec<String> {
        let mut params = ObjectLinkParams::default();
        params.filter.direction = Some("out".into());
        params.filter.link = Some(role.into());
        get_object_links(
            host,
            &scope_query(),
            Some("admin"),
            "canon.Holding",
            key,
            &params,
            &Mapping,
        )
        .expect("get_object_links")
        .items
        .iter()
        .map(|edge| edge.target.clone())
        .collect()
    }
    fn load_artifact(path: &str) -> ArtifactEnvelope {
        rest::artifact(path).expect("fixture artifact")
    }
    fn erpnext_artifacts() -> Vec<ArtifactEnvelope> {
        rest_catalog(&["erpnext"]).expect("ERPNext catalog")
    }
    fn erpnext_patch_artifacts() -> Vec<ArtifactEnvelope> {
        let mut set = erpnext_artifacts();
        let source_sha = {
            let src = set
                .iter_mut()
                .find(|a| a.artifact_id == "erpnext.rest.source")
                .expect("source");
            let mut wire = serde_json::to_value(&*src).expect("wire");
            for field in wire["payload"]["fields"].as_array_mut().expect("fields") {
                if field["dataset"] == WLB
                    && matches!(
                        field["name"].as_str(),
                        Some("valuation_method" | "owner_ref")
                    )
                {
                    field["required"] = json!(false);
                }
            }
            *src = serde_json::from_value(wire).expect("source");
            norn_checker::ArtifactRef::of(src)
                .expect("source ref")
                .sha256
        };
        let map = set
            .iter_mut()
            .find(|a| a.artifact_id == "erpnext.rest.mapping")
            .expect("mapping");
        let mut map_wire = serde_json::to_value(&*map).expect("mapping wire");
        map_wire["payload"]["source"]["sha256"] = json!(source_sha);
        *map = serde_json::from_value(map_wire).expect("mapping");
        set
    }
    fn open_host(artifacts: &[ArtifactEnvelope]) -> DevHost<NativeEngine> {
        let (model, input) = admit_and_model(artifacts).expect("admitted REST catalog");
        rest::installed_host(model, input, rest::cell_scope())
            .expect("host")
            .with_authorizer(AllowAll)
    }
    fn holding_profile(mode: FeedMode, version_kind: VersionKind) -> PullProfile {
        let mut profile = rest::profile("erpnext").expect("ERPNext profile");
        let mut feed = profile
            .feeds
            .into_iter()
            .find(|f| f.dataset == WLB)
            .expect("holding feed");
        feed.mode = Some(mode);
        feed.version_kind = Some(version_kind);
        if version_kind == VersionKind::Uint64 {
            feed.initial.version = "0".into();
        } else if version_kind == VersionKind::Rfc3339 {
            feed.initial.version = "1970-01-01T00:00:00Z".into();
        }
        profile.feeds = vec![feed];
        profile
    }
    fn mapping_input(dataset: &str) -> MappingInput {
        MappingInput {
            mapping: "erpnext.rest.mapping".into(),
            dataset: dataset.into(),
            connector_instance: "sandbox".into(),
            partition: dataset.into(),
            recorded_at: norn_ir::provenance::UtcTimestamp(RECORDED_AT.into()),
        }
    }
    fn full_holding(name: &str, key: &str, modified: &str) -> Value {
        let mut row: Value = serde_json::from_str(FULL_HOLDING_TMPL).expect("holding template");
        row["name"] = json!(name);
        row["modified"] = json!(modified);
        row["custom_norn_ref"] = json!(key);
        row
    }
    fn seed_erpnext_datasets(host: &DevHost<NativeEngine>, skip: Option<&str>) {
        let full_profile = rest::profile("erpnext").expect("ERPNext profile");
        let mut full_pull = Pull::new(full_profile.clone(), BTreeMap::new(), Limits::default());
        let mut pages = rest::recorded("erpnext").expect("recorded ERPNext pages");
        while let Some(req) = full_pull.next_request() {
            let body = pages
                .remove(&req.dataset)
                .map_or_else(|| json!({"data": []}), |(_, b)| b);
            let page = full_pull
                .accept(200, body.to_string().as_bytes())
                .expect("accept");
            full_pull.confirm(&page.advance);
            if skip == Some(req.dataset.as_str()) || page.rows.is_empty() {
                continue;
            }
            let batch: Vec<_> = page
                .rows
                .iter()
                .map(|r| {
                    let obs = observation(&full_profile, r, T0).expect("obs");
                    (obs, mapping_input(&r.dataset))
                })
                .collect();
            let out = host.ingest(&batch).expect("ingest full snapshot");
            assert!(
                out.iter().all(|r| r.outcome == MappingOutcome::Landed),
                "{out:?}"
            );
        }
    }
    fn seed_full_erpnext_snapshot(host: &DevHost<NativeEngine>) {
        seed_erpnext_datasets(host, None);
    }
    fn ingest_patch_row(
        host: &DevHost<NativeEngine>,
        profile: &PullProfile,
        row_json: &Value,
        now_ms: u64,
    ) -> MappingOutcome {
        let mut pull = Pull::new(profile.clone(), BTreeMap::new(), Limits::default());
        let _req = pull.next_request().expect("req");
        let body = json!({"data": [row_json]}).to_string();
        let rows = pull
            .accept(200, body.as_bytes())
            .expect("accept patch")
            .rows;
        let obs = observation(profile, &rows[0], now_ms).expect("obs");
        host.ingest(&[(obs, mapping_input(WLB))])
            .expect("ingest patch")[0]
            .outcome
            .clone()
    }
    fn ingest_tick(
        host: &DevHost<NativeEngine>,
        profile: &PullProfile,
        row: &Value,
        tick: u64,
    ) -> MappingOutcome {
        ingest_patch_row(host, profile, row, T0.saturating_add(tick))
    }

    #[derive(Clone, Copy, Debug)]
    enum HoldingPatch {
        Quantity(i64),
        ClearValuationAndOwner,
    }

    fn assert_holding_patch_sequence(patches: &[HoldingPatch]) {
        static CATALOG: OnceLock<(Model, InstalledDefinitionInput)> = OnceLock::new();
        let (model, input) = CATALOG
            .get_or_init(|| admit_and_model(&erpnext_patch_artifacts()).expect("patch catalog"));
        let host = rest::installed_host(model.clone(), input.clone(), rest::cell_scope())
            .expect("host")
            .with_authorizer(AllowAll);
        seed_full_erpnext_snapshot(&host);
        let key = "demo/holding/owner/north/gold";
        let read = || {
            host.host_object("canon.Holding", key)
                .expect("read")
                .expect("holding")
        };
        let before = read();
        let method = RuntimeValue::from("moving_average");
        assert_eq!(before.get("valuation_method"), Some(&method));
        let profile = holding_profile(FeedMode::Patch, VersionKind::Lexicographical);
        let (mut composed, mut quantity, mut valuation, mut owners) = (
            BTreeMap::new(),
            before.get("quantity").cloned(),
            method,
            holding_links(&host, key, "owner"),
        );
        for (index, patch) in (1_u64..).zip(patches) {
            let modified = format!("2026-11-12 18:{index:02}:00.000000");
            let mut row =
                json!({"name": "WLB-00001", "modified": modified, "custom_norn_ref": key});
            let fields = match patch {
                HoldingPatch::Quantity(value) => {
                    row["quantity"] = json!(value);
                    quantity = Some(RuntimeValue::from(*value));
                    (
                        FieldPatch::Value(RuntimeValue::from(*value)),
                        FieldPatch::Absent,
                    )
                }
                HoldingPatch::ClearValuationAndOwner => {
                    row["valuation_method"] = Value::Null;
                    row["owner_ref"] = Value::Null;
                    valuation = RuntimeValue::Null;
                    owners.clear();
                    (FieldPatch::Absent, FieldPatch::ExplicitNull)
                }
            };
            let out = ingest_patch_row(&host, &profile, &row, T0.saturating_add(index));
            assert_eq!(out, MappingOutcome::Landed, "step {index}: {patch:?}");
            let after = read();
            assert_eq!(after.get("location"), Some(&RuntimeValue::from("north")));
            assert_eq!(after.get("quantity"), quantity.as_ref());
            assert_eq!(after.get("valuation_method"), Some(&valuation));
            assert_eq!(holding_links(&host, key, "item"), ["demo/item/gold"]);
            assert_eq!(holding_links(&host, key, "owner"), owners);
            composed = compose_object_patches(
                &composed,
                &BTreeMap::from([
                    ("quantity".to_owned(), fields.0),
                    ("valuation_method".to_owned(), fields.1),
                    ("location".to_owned(), FieldPatch::Absent),
                ]),
            );
            let reduced = reduce_object(Some(&before), &composed);
            for field in ["quantity", "valuation_method", "location", "cost_currency"] {
                assert_eq!(
                    after.get(field),
                    reduced.get(field),
                    "step {index}, field {field}"
                );
            }
        }
    }

    #[test]
    fn holding_patch_sequences_preserve_omitted_values_and_links() {
        crate::assert_hegel(12, |tc| {
            let patch = norn_testkit::hegel::one_of![
                gs::integers::<i64>()
                    .min_value(1)
                    .max_value(199_999)
                    .map(HoldingPatch::Quantity),
                gs::just(HoldingPatch::ClearValuationAndOwner),
            ];
            let program = tc.draw(norn_testkit::hegel::one_of![
                gs::just(vec![
                    HoldingPatch::Quantity(125_000),
                    HoldingPatch::ClearValuationAndOwner
                ]),
                gs::vecs(patch).min_size(1).max_size(6),
            ]);
            assert_holding_patch_sequence(&program);
        });
    }

    #[test]
    #[rustfmt::skip]
    fn patch_creating_incomplete_brand_new_object_quarantines() {
        crate::assert_hegel(6, |tc| {
            let generated = tc.draw(gs::integers::<u32>().min_value(1).max_value(9999));
            let host = open_host(&erpnext_artifacts());
            let patch_profile = holding_profile(FeedMode::Patch, VersionKind::Lexicographical);
            let mut incomplete: Value = serde_json::from_str(
                r#"{"name":"WLB-BRAND-NEW","modified":"2026-11-12 20:00:00.000000","custom_norn_ref":"demo/holding/brand/new","quantity":5.0}"#,
            )
                .expect("incomplete");
            incomplete["quantity"] = json!(generated);
            let outcome = ingest_patch_row(&host, &patch_profile, &incomplete, T0.saturating_add(3));
            assert!(matches!(outcome, MappingOutcome::Quarantined(_)), "{outcome:?}");
        });
    }

    #[test]
    #[rustfmt::skip]
    fn patch_omitting_an_expression_input_fails_closed() {
        crate::assert_hegel(6, |tc| {
            let generated = tc.draw(gs::from_regex("[A-Z]{3,6}"));
            let patch_arts = erpnext_patch_artifacts();
            let repinned =
            patch_arts.iter().find(|a| a.artifact_id == "erpnext.rest.mapping").expect("repinned mapping").clone();
            let cases = [
                (
                    erpnext_artifacts(),
                    load_artifact("fixtures/packs/erpnext-rest/artifacts/erpnext.rest.mapping.json"),
                    "resource_code",
                    json!(generated.as_str()),
                ),
                (patch_arts, repinned, "quantity", json!(10.0)),
            ];
            for (artifacts, mapping, supplied, value) in cases {
                let mut wire = serde_json::to_value(mapping).expect("mapping json");
                let holding = wire["payload"]["maps"]
                    .as_array_mut()
                    .expect("maps")
                    .iter_mut()
                    .find(|m| m["source"]["dataset"] == WLB)
                    .expect("holding map");
                if supplied == "resource_code" {
                    let prop = holding["properties"]
                        .as_array_mut()
                        .expect("props")
                        .iter_mut()
                        .find(|p| p["property"] == "resource_code")
                        .expect("resource_code");
                    prop["value"] = json!("input.resource_code + '-' + input.location");
                } else {
                    holding["when"] = json!("input.valuation_method == null");
                }
                let mapping = serde_json::from_value(wire).expect("mapping");
                let compiled = compile_mapping_artifact(&mapping, &artifacts, &[]).expect("compile");
                let key = "demo/holding/owner/north/gold";
                let mut input = json!({"name": "WLB-00001", "custom_norn_ref": key});
                input[supplied] = value;
                let doc = SourceDocument::from_json(WLB, &input.to_string(), None).expect("doc").with_mode(FeedMode::Patch);
                let ts = norn_ir::provenance::UtcTimestamp(RECORDED_AT.into());
                assert!(compiled.apply(&[doc], &ts).is_err(), "only {supplied} must refuse");
            }
        });
    }

    #[test]
    #[rustfmt::skip]
    fn uint64_version_100_patch_supersedes_version_99_link_claim_and_clears_link() {
        crate::assert_hegel(6, |tc| {
            let generated = tc.draw(gs::from_regex("demo/holding/link-[a-z]{4}"));
            let host = open_host(&erpnext_patch_artifacts());
            seed_full_erpnext_snapshot(&host);
            let (mut uint_full, mut uint_patch) = (
                holding_profile(FeedMode::FullSnapshot, VersionKind::Uint64),
                holding_profile(FeedMode::Patch, VersionKind::Uint64),
            );
            uint_full.feeds[0].version_path = "/seq".into();
            uint_patch.feeds[0].version_path = "/seq".into();
            let key = generated.as_str();
            let mut v99 = full_holding("WLB-UINT-1", key, "2026-11-12 18:00:00.000000");
            v99["seq"] = json!(99);
            assert_eq!(ingest_tick(&host, &uint_full, &v99, 1), MappingOutcome::Landed);
            let v100 = json!({"name": "WLB-UINT-1", "seq": 100, "custom_norn_ref": key, "owner_ref": null});
            assert_eq!(ingest_tick(&host, &uint_patch, &v100, 2), MappingOutcome::Landed);
            let owners = holding_links(&host, key, "owner");
            assert!(owners.is_empty(), "uint64 100 clear must supersede 99: {owners:?}");
        });
    }

    #[test]
    #[rustfmt::skip]
    fn mapping_declared_feed_binds_pull_and_refuses_unbound_or_contradictory_delivery() {
        crate::assert_hegel(6, |tc| {
            let generated = tc.draw(gs::from_regex("demo/holding/decl-[a-z]{4}"));
            let mut artifacts = erpnext_patch_artifacts();
            let map = artifacts.iter_mut().find(|a| a.artifact_id == "erpnext.rest.mapping").expect("map");
            let decl_json = json!({"feeds": {WLB: {"mode": "patch", "versionKind": "uint64"}}});
            let decl: FeedDeclaration = serde_json::from_value(decl_json.clone()).expect("decl");
            let mut wire = serde_json::to_value(&*map).expect("wire");
            wire["payload"]["extensions"] = json!({"norn.feed/1": decl_json});
            *map = serde_json::from_value(wire).expect("mapping");
            let host = open_host(&artifacts);
            seed_erpnext_datasets(&host, Some(WLB));
            let key = generated.as_str();
            let mut v99 = full_holding("WLB-DECL-1", key, "2026-11-12 18:00:00.000000");
            v99["seq"] = json!("99");
            let mut unbound = holding_profile(FeedMode::FullSnapshot, VersionKind::Lexicographical);
            unbound.feeds[0].version_path = "/seq".into();
            let mut pull = Pull::new(unbound.clone(), BTreeMap::new(), Limits::default());
            let _req = pull.next_request().expect("req");
            let rows = pull.accept(200, json!({"data": [v99]}).to_string().as_bytes()).expect("ok").rows;
            let obs = observation(&unbound, &rows[0], T0.saturating_add(1)).expect("obs");
            assert!(host.ingest(&[(obs, mapping_input(WLB))]).is_err());
            let mut contradiction = unbound;
            contradiction.feeds[0].initial.version = "0".into();
            assert!(contradiction.bind_feed_declaration(&decl).is_err());
            let mut bound = holding_profile(FeedMode::FullSnapshot, VersionKind::Lexicographical);
            bound.feeds[0].mode = None;
            bound.feeds[0].version_kind = None;
            bound.feeds[0].version_path = "/seq".into();
            bound.feeds[0].initial.version = "0".into();
            bound.bind_feed_declaration(&decl).expect("bind norn.feed/1");
            assert_eq!(bound.feed_mode(WLB), FeedMode::Patch);
            assert_eq!(bound.version_kind(WLB), VersionKind::Uint64);
            assert_eq!(ingest_tick(&host, &bound, &v99, 2), MappingOutcome::Landed);
            let v100 = json!({"name": "WLB-DECL-1", "seq": 100, "custom_norn_ref": key, "owner_ref": null});
            assert_eq!(ingest_tick(&host, &bound, &v100, 3), MappingOutcome::Landed);
            assert_eq!(holding_links(&host, key, "owner"), Vec::<String>::new());
        });
    }

    #[test]
    #[rustfmt::skip]
    fn keyset_decimal_id_survives_watermark_and_next_request() {
        crate::assert_hegel(4, |tc| {
            let generated = tc.draw(gs::from_regex("9007199254741[0-9]{3}"));
            let mut exact_profile = holding_profile(FeedMode::Patch, VersionKind::Uint64);
            exact_profile.feeds[0].paging = Paging::Keyset { size: 1 };
            exact_profile.feeds[0].request.method = Method::Post;
            exact_profile.feeds[0].request.body = Some(json!({"afterId": "{{id}}", "huge": 1e100}));
            let mut exact = Pull::new(exact_profile, BTreeMap::new(), Limits::default());
            let _req = exact.next_request().expect("req1");
            let p1 = exact
                .accept(200, r#"{"data":[{"name":9007199254740992.1,"modified":"100","custom_norn_ref":"demo/h/1"}]}"#.replace("9007199254740992",&generated).as_bytes())
                .expect("accept 9007199254740992.1");
            exact.confirm(&p1.advance);
            let req2 = exact.next_request().expect("req2");
            let req2_body = req2.body.as_deref().expect("body");
            assert!(req2_body.contains(&format!(r#""afterId":{generated}.1"#)), "{req2_body}");
            let parsed_req2: Value = serde_json::from_str(req2_body).expect("valid json");
            assert_eq!(parsed_req2["huge"], json!(1e100));
            let p2 = exact
                .accept(200, r#"{"data":[{"name":9007199254740992.2,"modified":"100","custom_norn_ref":"demo/h/2"}]}"#.replace("9007199254740992",&generated).as_bytes())
                .expect("9007199254740992.2 advances");
            exact.confirm(&p2.advance);
            assert_eq!(exact.watermarks()[WLB].id, RuntimeValue::from_json_text(format!("{generated}.2")).expect("exact"));
        });
    }

    #[test]
    #[rustfmt::skip]
    fn differing_feed_mode_on_same_source_event_raises_conflict() {
        crate::assert_hegel(6, |tc| {
            let generated = tc.draw(gs::from_regex("demo/holding/mode-[a-z]{4}"));
            let host = open_host(&erpnext_artifacts());
            seed_full_erpnext_snapshot(&host);
            let full = holding_profile(FeedMode::FullSnapshot, VersionKind::Lexicographical);
            let patch = holding_profile(FeedMode::Patch, VersionKind::Lexicographical);
            let key = generated.as_str();
            let row = full_holding("WLB-CONF-1", key, "2026-11-12 21:00:00.000000");
            assert_eq!(ingest_tick(&host, &full, &row, 1), MappingOutcome::Landed);
            let mut pull = Pull::new(full.clone(), BTreeMap::new(), Limits::default());
            let _req = pull.next_request().expect("req");
            let rows = pull.accept(200, json!({"data": [&row]}).to_string().as_bytes()).expect("ok").rows;
            let mut explicit = observation(&full, &rows[0], T0.saturating_add(1)).expect("obs");
            if let RuntimeValue::Object(ref mut map) = explicit.input {
                map.insert("feed_mode".into(), RuntimeValue::String("full_snapshot".into()));
            }
            let replay = host.ingest(&[(explicit, mapping_input(WLB))]).expect("explicit default replay");
            assert_eq!(replay[0].outcome, MappingOutcome::AlreadyLanded);
            let second = ingest_patch_row(&host, &patch, &row, T0.saturating_add(2));
            assert!(matches!(second, MappingOutcome::Quarantined(_)), "{second:?}");
        });
    }

    #[test]
    #[rustfmt::skip]
    fn uint64_equivalent_version_replay_is_idempotent_and_conflict_quarantines() {
        crate::assert_hegel(6, |tc| {
            let generated = tc.draw(gs::from_regex("demo/holding/ver-[a-z]{4}"));
            let host = open_host(&erpnext_artifacts());
            seed_full_erpnext_snapshot(&host);
            let mut profile = holding_profile(FeedMode::FullSnapshot, VersionKind::Uint64);
            profile.feeds[0].version_path = "/seq".into();
            let key = generated.as_str();
            let mut row_99 = full_holding("WLB-CANON-1", key, "2026-11-12 21:00:00.000000");
            row_99["seq"] = json!("99");
            assert_eq!(ingest_tick(&host, &profile, &row_99, 1), MappingOutcome::Landed);
            let mut row_100 = row_99.clone();
            row_100["seq"] = json!("100");
            row_100["quantity"] = json!(11.0);
            assert_eq!(ingest_tick(&host, &profile, &row_100, 2), MappingOutcome::Landed);
            let mut row_099 = row_99;
            row_099["seq"] = json!("099");
            assert_eq!(ingest_tick(&host, &profile, &row_099, 3), MappingOutcome::AlreadyLanded);
            let after = host.host_object("canon.Holding", key).expect("read").expect("holding");
            assert_eq!(after.get("quantity"), Some(&RuntimeValue::from_json_text("11").expect("11")));
            row_099["quantity"] = json!(99.0);
            let clash = ingest_patch_row(&host, &profile, &row_099, T0.saturating_add(4));
            assert!(matches!(clash, MappingOutcome::Quarantined(_)), "{clash:?}");
        });
    }

    fn erpnext_with_sources_raw_json(connector_raw: &str) -> (Vec<String>, Vec<String>) {
        let mut set = erpnext_artifacts();
        for name in [
            "source.Synced.interface",
            "source.Connection.entity",
            "source.SyncRun.entity",
            "source.Upload.entity",
            "norn.connect.source",
            "norn.connect.mapping",
        ] {
            set.push(load_artifact(&format!(
                "registry/packs/sources/artifacts/{name}.json"
            )));
        }
        let (mut base_json, mut tenant_json) = (Vec::new(), Vec::new());
        for artifact in set {
            if artifact.artifact_id == "erpnext.rest.connector" {
                tenant_json.push(connector_raw.to_owned());
            } else if artifact.artifact_id.starts_with("core.")
                || artifact.artifact_id.starts_with("std.")
            {
                base_json.push(serde_json::to_string(&artifact).expect("base json"));
            } else {
                tenant_json.push(serde_json::to_string(&artifact).expect("tenant json"));
            }
        }
        (base_json, tenant_json)
    }

    fn install_admitted(admitted: AdmittedSet, scope: &CellScope) -> DevHost<NativeEngine> {
        let input = InstalledDefinitionInput {
            canonical_set: admitted.canonical_set,
            registry: vec![],
            receipt_sha256: admitted.receipt_sha256,
            admission_receipt: Some(admitted.receipt),
            readmission: None,
            diff: json!({}),
            installed_at: 1,
            layout: None,
        };
        let mut store = HostStore::open_in_memory(admitted.model.clone()).expect("store");
        store
            .install_definitions(admitted.model, input, Some(0), &scope.key())
            .expect("install");
        DevHost::from_store(store, scope.clone(), |_| BTreeMap::new())
            .expect("host")
            .with_authorizer(AllowAll)
    }

    fn assert_first_pull_url_contains(
        host: &DevHost<NativeEngine>,
        scope: &CellScope,
        needle: &str,
    ) {
        let secrets =
            BTreeMap::from([("NORN_SECRET_ERPNEXT_REST_TOKEN".into(), "key:secret".into())]);
        let mut sources =
            Sources::with_allowed_hosts(scope, SOURCES_CFG, &secrets, "erpnext.example")
                .expect("src");
        sources
            .claim("erpnext.rest", Trigger::Manual, "user:owner@demo", T0)
            .expect("claim");
        let Step::Request(first_req) = sources.step(host, "erpnext.rest", None, T0) else {
            panic!("expected first pull HTTP request");
        };
        assert!(
            first_req.url.contains(needle),
            "missing {needle}: {}",
            first_req.url
        );
    }

    #[test]
    #[rustfmt::skip]
    fn installed_connector_preserves_exact_decimal_initial_id_in_first_request() {
        crate::assert_hegel(4, |tc| {
            let generated = tc.draw(gs::from_regex("9007199254741[0-9]{3}"));
            let base_conn =
            std::fs::read_to_string(root().join("fixtures/packs/erpnext-rest/artifacts/erpnext.rest.connector.json"))
                .expect("connector json");
            let lossy = base_conn.replacen(r#""id": """#, r#""id": 9007199254740992.1"#, 1);
            let serde_lossy = base_conn.replacen(r#""id": """#, r#""id": 1000000000000000.1"#, 1);
            let conn_v1 = base_conn.replacen(r#""id": """#, r#""idDecimal": "9007199254740992""#, 1);
            let conn_v2 = base_conn.replacen(r#""id": """#, &format!(r#""idDecimal": "{generated}.1""#), 1);
            let scope = crate::cell_fixture::demo_scope();
            let join_all =
            |b: &[String], t: &[String]| format!("[{}]", b.iter().chain(t).cloned().collect::<Vec<_>>().join(","));
            let (base_json, lossy_t) = erpnext_with_sources_raw_json(&lossy);
            let (_, serde_lossy_t) = erpnext_with_sources_raw_json(&serde_lossy);
            assert!(admit_kernel_set_json(&join_all(&base_json, &lossy_t)).is_err());
            assert!(admit_kernel_set_json(&join_all(&base_json, &serde_lossy_t)).is_err());
            let base_refs: Vec<&str> = base_json.iter().map(String::as_str).collect();
            let trusted_base = TrustedBase::from_sources(&base_refs).expect("trusted base");
            let sub = |t: &[String]| format!(r#"{{"baseSha256":"{}","artifacts":[{}]}}"#, trusted_base.sha256(), t.join(","));
            assert!(admit_submission(&trusted_base, &scope, &sub(&lossy_t)).is_err());
            let (_, tenant_v1) = erpnext_with_sources_raw_json(&conn_v1);
            let (_, tenant_v2) = erpnext_with_sources_raw_json(&conn_v2);
            let admitted_v1 = admit_kernel_set_json(&join_all(&base_json, &tenant_v1)).expect("v1");
            let admitted_v2 = admit_submission(&trusted_base, &scope, &sub(&tenant_v2)).expect("v2");
            assert_ne!(admitted_v1.receipt_sha256, admitted_v2.receipt_sha256);
            assert_ne!(admitted_v1.canonical_set, admitted_v2.canonical_set);
            let host_v1 = install_admitted(admitted_v1.clone(), &scope);
            let kinds = DefinitionKinds::default();
            let plan_body = format!(r#"{{"artifacts":[{conn_v2}]}}"#);
            let plan = plan_definitions(&host_v1, &scope_query(), Some("admin"), &kinds, &plan_body).expect("plan v1 -> v2");
            assert!(!plan.unchanged && plan.same.is_empty());
            assert_eq!(plan.changed.len(), 1);
            assert_eq!(plan.changed[0].artifact_id, "erpnext.rest.connector");
            assert_ne!(plan.receipt_sha256, admitted_v1.receipt_sha256);
            let lossy_body = format!(r#"{{"artifacts":[{lossy}]}}"#);
            let sq = scope_query();
            assert!(plan_definitions(&host_v1, &sq, Some("admin"), &kinds, &lossy_body).is_err());
            let host = install_admitted(admitted_v2, &scope);
            host.install_artifacts(&[], T0).expect("admit_over re-install must preserve idDecimal");
            assert_first_pull_url_contains(&host, &scope, &format!("{generated}.1"));
        });
    }
}
