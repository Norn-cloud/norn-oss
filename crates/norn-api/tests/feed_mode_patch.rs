//! FEED-MODE-1 end-to-end regressions:
//!
//! 1. Pull `FeedMode::Patch` preserves absent JSON keys while keeping explicit
//!    `null`, stamps `"feed_mode": "patch"` on sealed observations, and leaves
//!    `FeedMode::FullSnapshot` wire envelopes byte-identical.
//! 2. Pull `VersionKind::Uint64` and `VersionKind::Rfc3339` compute exact typed
//!    watermarks (`"100" > "99"`, timezone-offset instants) and refuse
//!    `VersionKind::Opaque`, malformed versions, and regressed keyset versions.
//! 3. End-to-end cell ingestion of `FullSnapshot` followed by `Patch` updates
//!    preserves omitted properties & links, clears explicit `null` properties
//!    and nullable links, quarantines incomplete patches on brand-new objects,
//!    and fails closed on partially supplied multi-field expressions.
//! 4. Differential check: end-to-end cell object state agrees with pure
//!    `norn_ir::feed::reduce_object` / `compose_object_patches`.

#[cfg(not(target_arch = "wasm32"))]
#[cfg(not(target_arch = "wasm32"))]
#[allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    reason = "FEED-MODE-1 integration regressions"
)]
mod tests {
    use std::{collections::BTreeMap, sync::OnceLock};

    use super::super::hosted_read::Mapping;
    use super::super::rest::{self, admit_and_model, rest_catalog, root};
    use norn_api::authz::{AccessRequest, Authorizer, ReadRequest};
    use norn_api::cell_definitions::plan_definitions;
    use norn_api::definition_routes::DefinitionKinds;
    use norn_api::host::DevHost;
    use norn_api::kernel_set::admit_kernel_set_json;
    use norn_api::object_links::{ObjectLinkParams, get_object_links};
    use norn_api::provision::{TrustedBase, admit_submission};
    use norn_api::pull::{
        Feed, Limits, Method, Paging, Pull, PullError, PullProfile, RequestTemplate, Watermark,
        observation,
    };
    use norn_api::refusal::Refusal;
    use norn_api::scope::{CellScope, ScopeQuery};
    use norn_api::sources::{Sources, Step, Trigger};
    use norn_cell::engine::NativeEngine;
    use norn_cell::mapping_bundle::MappingInput;
    use norn_cell::{CellStore, InstalledDefinitionInput, MappingOutcome, Model};
    use norn_checker::mapping::{SourceDocument, compile_mapping_artifact};
    use norn_ir::feed::{FeedMode, FieldPatch, VersionKind, compose_object_patches, reduce_object};
    use norn_ir::{ArtifactEnvelope, RuntimeValue};
    use proptest::prelude::{Just, Strategy as _};
    use serde_json::{Value, json};

    const RECORDED_AT: &str = "2026-11-12T12:00:00Z";
    const T0: u64 = 1_794_484_800_000;

    struct AllowAll;
    impl Authorizer for AllowAll {
        fn authorize(&self, _: &AccessRequest<'_>) -> Result<(), Refusal> {
            Ok(())
        }
        fn read(&self, _: &ReadRequest<'_>) -> Result<(), Refusal> {
            Ok(())
        }
    }

    fn scope_query() -> ScopeQuery {
        ScopeQuery {
            org_id: Some("org_demo".into()),
            environment_id: Some("dev".into()),
        }
    }

    fn holding_links(host: &DevHost<NativeEngine>, key: &str, role: &str) -> Vec<String> {
        let params = ObjectLinkParams {
            direction: Some("out".into()),
            link: Some(role.into()),
            limit: None,
            after: None,
        };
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

    /// `ERPNext` artifact set with nullable `valuation_method` and `owner_ref`
    /// on `Warehouse Lot Balance` (with `erpnext.rest.mapping` repinned to the
    /// mutated source schema's SHA-256) so explicit `null` clears and nullable
    /// guards conform to the source schema.
    fn erpnext_patch_artifacts() -> Vec<ArtifactEnvelope> {
        let mut set = erpnext_artifacts();
        let source_sha = {
            let source = set
                .iter_mut()
                .find(|a| a.artifact_id == "erpnext.rest.source")
                .expect("source");
            let mut wire = serde_json::to_value(&*source).expect("wire");
            for field in wire["payload"]["fields"].as_array_mut().expect("fields") {
                if field["dataset"] == "Warehouse Lot Balance"
                    && matches!(
                        field["name"].as_str(),
                        Some("valuation_method" | "owner_ref")
                    )
                {
                    field["required"] = json!(false);
                }
            }
            *source = serde_json::from_value(wire).expect("source");
            norn_checker::ArtifactRef::of(source)
                .expect("source ref")
                .sha256
        };
        let mapping = set
            .iter_mut()
            .find(|a| a.artifact_id == "erpnext.rest.mapping")
            .expect("mapping");
        let mut map_wire = serde_json::to_value(&*mapping).expect("mapping wire");
        map_wire["payload"]["source"]["sha256"] = json!(source_sha);
        *mapping = serde_json::from_value(map_wire).expect("mapping");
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
            .find(|f| f.dataset == "Warehouse Lot Balance")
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

    fn pull_page(
        profile: &PullProfile,
        watermarks: BTreeMap<String, Watermark>,
        rows: &[Value],
    ) -> Result<Pull, PullError> {
        let mut pull = Pull::new(profile.clone(), watermarks, Limits::default());
        let _request = pull.next_request().expect("page request");
        let body = json!({"data": rows, "more": false});
        let page = pull.accept(200, body.to_string().as_bytes())?;
        assert_eq!(page.rows.len(), rows.len());
        pull.confirm(&page.advance);
        Ok(pull)
    }

    fn holding(id: Value, version: Value) -> Value {
        Value::Object(serde_json::Map::from_iter([
            ("name".into(), id),
            ("modified".into(), version),
            ("custom_norn_ref".into(), Value::from("demo/h/1")),
        ]))
    }

    #[test]
    fn feed_projection_matrix_distinguishes_omission_from_null() {
        let mut row = holding(json!("WLB-00001"), json!("2026-11-12 18:00:00.000000"));
        row["quantity"] = json!(125_000.0);
        row["valuation_method"] = Value::Null;
        for (mode, omitted, tag) in [
            (FeedMode::Patch, None, Some("patch")),
            (FeedMode::FullSnapshot, Some(&RuntimeValue::Null), None),
        ] {
            let profile = holding_profile(mode, VersionKind::Lexicographical);
            let mut pull = Pull::new(profile.clone(), BTreeMap::new(), Limits::default());
            let _request = pull.next_request().expect("request");
            let body = json!({"data": [&row]});
            let page = pull.accept(200, body.to_string().as_bytes()).expect("page");
            assert_eq!(page.rows.len(), 1);
            let RuntimeValue::Object(fields) = &page.rows[0].payload else {
                panic!("expected payload object");
            };
            assert!(fields.contains_key("quantity"));
            assert_eq!(fields.get("valuation_method"), Some(&RuntimeValue::Null));
            for field in ["location", "cost_currency"] {
                assert_eq!(fields.get(field), omitted, "{mode:?} {field}");
            }
            let obs = observation(&profile, &page.rows[0], T0).expect("observation");
            assert_eq!(
                obs.input.get("feed_mode").and_then(RuntimeValue::as_str),
                tag
            );
        }
    }

    #[test]
    fn ordered_feed_matrix_picks_the_maximum_or_refuses_nonadvancing_rows() {
        let saved = |version: &str, id: &str| {
            BTreeMap::from([(
                "Warehouse Lot Balance".to_owned(),
                Watermark {
                    version: version.into(),
                    id: RuntimeValue::from(id),
                },
            )])
        };
        for (kind, initial, versions, greatest) in [
            (
                VersionKind::Uint64,
                None,
                vec![json!(100), json!("99")],
                "100",
            ),
            (
                VersionKind::Rfc3339,
                None,
                vec![
                    json!("2026-11-12T10:00:00+02:00"),
                    json!("2026-11-12T08:30:00Z"),
                ],
                "2026-11-12T08:30:00Z",
            ),
            (VersionKind::Uint64, Some("100"), vec![json!("99")], "100"),
        ] {
            let mut profile = holding_profile(FeedMode::Patch, kind);
            profile.feeds[0].paging = Paging::Cursor {
                size: 10,
                next_cursor_path: "/next".into(),
                has_next_path: "/more".into(),
            };
            profile.validate().expect("valid cursor feed");
            let rows: Vec<_> = versions
                .into_iter()
                .zip(0..)
                .map(|(version, index)| holding(json!(format!("WLB-{index}")), version))
                .collect();
            let pull = pull_page(
                &profile,
                initial.map_or_else(BTreeMap::new, |v| saved(v, "WLB-1")),
                &rows,
            )
            .expect("accepted cursor page");
            assert_eq!(pull.watermarks()["Warehouse Lot Balance"].version, greatest);
        }

        for (kind, previous, rows) in [
            (
                VersionKind::Uint64,
                saved("99", "WLB-0"),
                vec![
                    holding(json!("WLB-1"), json!("101")),
                    holding(json!("WLB-2"), json!("100")),
                ],
            ),
            (
                VersionKind::Uint64,
                BTreeMap::new(),
                vec![
                    holding(json!("WLB-B"), json!("100")),
                    holding(json!("WLB-A"), json!("100")),
                ],
            ),
            (
                VersionKind::Uint64,
                BTreeMap::new(),
                vec![
                    holding(json!(10), json!("100")),
                    holding(json!(2.5), json!("100")),
                ],
            ),
            (
                VersionKind::Lexicographical,
                BTreeMap::new(),
                vec![
                    holding(json!("WLB-1"), json!("2026-11-12 10:00:00")),
                    holding(json!("WLB-2"), json!("2026-11-12 09:00:00")),
                ],
            ),
            (
                VersionKind::Rfc3339,
                saved("2026-11-12T10:00:00+02:00", "WLB-1"),
                vec![holding(json!("WLB-1"), json!("2026-11-12T08:00:00Z"))],
            ),
        ] {
            let profile = holding_profile(FeedMode::Patch, kind);
            assert!(
                matches!(
                    pull_page(&profile, previous, &rows),
                    Err(PullError::Bound { .. })
                ),
                "{kind:?} {rows:?}"
            );
        }
    }

    #[test]
    fn patch_refuses_opaque_versions_and_malformed_text() {
        let mut opaque = holding_profile(FeedMode::Patch, VersionKind::Opaque);
        opaque.feeds[0].initial.version = "tok-0".into();
        assert!(matches!(opaque.validate(), Err(PullError::Profile(_))));

        let mut profile = holding_profile(FeedMode::Patch, VersionKind::Uint64);
        profile.feeds[0]
            .fields
            .insert("valuation_method".into(), "text:/valuation_method".into());
        let saved = BTreeMap::from([(
            "Warehouse Lot Balance".to_owned(),
            Watermark {
                version: "99".into(),
                id: RuntimeValue::from("WLB-0"),
            },
        )]);
        for (value, accepted) in [
            (json!(""), false),
            (json!(true), false),
            (json!({"nested": 1}), false),
            (json!([]), false),
            (json!(1), true),
            (json!("moving_average"), true),
            (Value::Null, true),
        ] {
            let mut row = holding(json!("WLB-1"), json!("100"));
            row["valuation_method"] = value;
            let outcome = pull_page(&profile, saved.clone(), &[row]);
            if accepted {
                assert!(outcome.is_ok());
            } else {
                assert!(matches!(outcome, Err(PullError::Shape { .. })));
            }
        }
    }

    fn seed_erpnext_datasets(host: &DevHost<NativeEngine>, skip: Option<&str>) {
        let full_profile = rest::profile("erpnext").expect("ERPNext profile");
        let mut full_pull = Pull::new(full_profile.clone(), BTreeMap::new(), Limits::default());
        let mut pages = rest::recorded("erpnext").expect("recorded ERPNext pages");
        while let Some(req) = full_pull.next_request() {
            let body = pages
                .remove(&req.dataset)
                .map_or_else(|| json!({ "data": [] }), |(_, body)| body);
            let page = full_pull
                .accept(200, body.to_string().as_bytes())
                .expect("accept");
            full_pull.confirm(&page.advance);
            let rows = page.rows;
            if skip == Some(req.dataset.as_str()) || rows.is_empty() {
                continue;
            }
            let batch: Vec<_> = rows
                .iter()
                .map(|row| {
                    (
                        observation(&full_profile, row, T0).expect("obs"),
                        mapping_input(&row.dataset),
                    )
                })
                .collect();
            let out = host.ingest(&batch).expect("ingest full snapshot");
            assert!(
                out.iter().all(|r| r.outcome == MappingOutcome::Landed),
                "initial snapshot must land: {out:?}"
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
        let body = json!({ "data": [row_json] });
        let rows = pull
            .accept(200, body.to_string().as_bytes())
            .expect("accept patch")
            .rows;
        let out = host
            .ingest(&[(
                observation(profile, &rows[0], now_ms).expect("obs"),
                mapping_input("Warehouse Lot Balance"),
            )])
            .expect("ingest patch");
        out[0].outcome.clone()
    }

    #[derive(Clone, Copy, Debug)]
    enum HoldingPatch {
        Quantity(i64),
        ClearValuationAndOwner,
    }

    fn assert_holding_patch_sequence(patches: &[HoldingPatch]) {
        static CATALOG: OnceLock<(Model, InstalledDefinitionInput)> = OnceLock::new();
        let (model, input) = CATALOG.get_or_init(|| {
            admit_and_model(&erpnext_patch_artifacts()).expect("admitted patch catalog")
        });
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
        let mut composed = BTreeMap::new();
        let mut quantity = before.get("quantity").cloned();
        let mut valuation = method;
        let mut owners = holding_links(&host, key, "owner");

        for (index, patch) in (1_u64..).zip(patches) {
            let mut row = json!({
                "name": "WLB-00001", "modified": format!("2026-11-12 18:{index:02}:00.000000"),
                "custom_norn_ref": key
            });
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
            assert_eq!(
                ingest_patch_row(&host, &profile, &row, T0.saturating_add(index)),
                MappingOutcome::Landed,
                "step {index}: {patch:?}"
            );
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
        assert_holding_patch_sequence(&[
            HoldingPatch::Quantity(125_000),
            HoldingPatch::ClearValuationAndOwner,
        ]);
        let patches = proptest::prop_oneof![
            (1_i64..200_000).prop_map(HoldingPatch::Quantity),
            Just(HoldingPatch::ClearValuationAndOwner),
        ];
        let config = proptest::test_runner::Config::with_cases(12);
        proptest::proptest!(config, |(program in proptest::collection::vec(patches, 1..=6))| {
            assert_holding_patch_sequence(&program);
        });
    }

    #[test]
    fn patch_creating_incomplete_brand_new_object_quarantines() {
        let host = open_host(&erpnext_artifacts());
        let patch_profile = holding_profile(FeedMode::Patch, VersionKind::Lexicographical);
        let incomplete = json!({
            "name": "WLB-BRAND-NEW", "modified": "2026-11-12 20:00:00.000000",
            "custom_norn_ref": "demo/holding/brand/new", "quantity": 5.0
        });
        let outcome = ingest_patch_row(&host, &patch_profile, &incomplete, T0.saturating_add(3));
        assert!(
            matches!(outcome, MappingOutcome::Quarantined(_)),
            "incomplete patch creating brand-new object must quarantine: {outcome:?}"
        );
    }

    #[test]
    fn patch_omitting_one_operand_of_multi_field_expression_fails_closed() {
        let artifacts = erpnext_artifacts();
        let mut mapping_doc = serde_json::to_value(load_artifact(
            "fixtures/packs/erpnext-rest/artifacts/erpnext.rest.mapping.json",
        ))
        .expect("mapping json");
        // Make `resource_code` read BOTH `input.resource_code` and `input.location`.
        let maps = mapping_doc["payload"]["maps"].as_array_mut().expect("maps");
        let holding_map = maps
            .iter_mut()
            .find(|m| m["source"]["dataset"] == "Warehouse Lot Balance")
            .expect("holding map");
        let props = holding_map["properties"].as_array_mut().expect("props");
        let rc = props
            .iter_mut()
            .find(|p| p["property"] == "resource_code")
            .expect("resource_code");
        rc["value"] = json!("input.resource_code + '-' + input.location");
        let mapping: ArtifactEnvelope = serde_json::from_value(mapping_doc).expect("mapping");

        let compiled = compile_mapping_artifact(&mapping, &artifacts, &[])
            .expect("compile multi-field mapping");
        let partial_doc = SourceDocument::from_json(
            "Warehouse Lot Balance",
            &json!({
                "name": "WLB-00001",
                "custom_norn_ref": "demo/holding/owner/north/gold",
                "resource_code": "GOLD"
            })
            .to_string(),
            None,
        )
        .expect("doc")
        .with_mode(FeedMode::Patch);
        let result = compiled.apply(
            &[partial_doc],
            &norn_ir::provenance::UtcTimestamp(RECORDED_AT.into()),
        );
        assert!(
            result.is_err(),
            "patch supplying only one operand of multi-field expression must fail closed"
        );
    }

    #[test]
    fn uint64_version_100_patch_supersedes_version_99_link_claim_and_clears_link() {
        let host = open_host(&erpnext_patch_artifacts());
        seed_full_erpnext_snapshot(&host);
        let mut uint_full = holding_profile(FeedMode::FullSnapshot, VersionKind::Uint64);
        let mut uint_patch = holding_profile(FeedMode::Patch, VersionKind::Uint64);
        uint_full.feeds[0].version_path = "/seq".into();
        uint_patch.feeds[0].version_path = "/seq".into();
        let key = "demo/holding/uint-link-test";
        let v99 = json!({
            "name": "WLB-UINT-1", "seq": 99,
            "modified": "2026-11-12 18:00:00.000000", "custom_norn_ref": key,
            "resource_code": "GOLD", "quantity": 10.0, "unit": "g", "location": "north",
            "item_ref": "demo/item/gold", "owner_ref": "demo/party/owner",
            "custodian_ref": "demo/party/custodian", "stock_cost": 100.0,
            "cost_currency": "USD", "valuation_method": "moving_average"
        });
        assert_eq!(
            ingest_patch_row(&host, &uint_full, &v99, T0.saturating_add(1)),
            MappingOutcome::Landed
        );
        let v100_clear = json!({
            "name": "WLB-UINT-1", "seq": 100,
            "custom_norn_ref": key, "owner_ref": null
        });
        assert_eq!(
            ingest_patch_row(&host, &uint_patch, &v100_clear, T0.saturating_add(2)),
            MappingOutcome::Landed
        );
        let owners = holding_links(&host, key, "owner");
        assert!(
            owners.is_empty(),
            "uint64 version 100 clear must supersede version 99 link claim: {owners:?}"
        );
    }

    #[test]
    fn patch_omitting_nullable_guard_input_fails_closed() {
        let artifacts = erpnext_patch_artifacts();
        let mut mapping_doc = serde_json::to_value(
            artifacts
                .iter()
                .find(|a| a.artifact_id == "erpnext.rest.mapping")
                .expect("repinned mapping"),
        )
        .expect("mapping json");
        let maps = mapping_doc["payload"]["maps"].as_array_mut().expect("maps");
        let holding_map = maps
            .iter_mut()
            .find(|m| m["source"]["dataset"] == "Warehouse Lot Balance")
            .expect("holding map");
        // Guard reads nullable `valuation_method`; omitting it on a Patch must
        // refuse rather than evaluating `input.valuation_method == null` as true.
        holding_map["when"] = json!("input.valuation_method == null");
        let mapping: ArtifactEnvelope = serde_json::from_value(mapping_doc).expect("mapping");
        let compiled =
            compile_mapping_artifact(&mapping, &artifacts, &[]).expect("compile guarded map");
        let omitted_guard_doc = SourceDocument::from_json(
            "Warehouse Lot Balance",
            &json!({
                "name": "WLB-00001",
                "custom_norn_ref": "demo/holding/owner/north/gold",
                "quantity": 10.0
            })
            .to_string(),
            None,
        )
        .expect("doc")
        .with_mode(FeedMode::Patch);
        let result = compiled.apply(
            &[omitted_guard_doc],
            &norn_ir::provenance::UtcTimestamp(RECORDED_AT.into()),
        );
        assert!(
            result.is_err(),
            "patch omitting a nullable guard field must fail closed instead of defaulting to null"
        );
    }

    #[test]
    fn pull_feed_struct_defaults_to_full_snapshot_and_lexicographical() {
        let feed = Feed {
            dataset: "Item".into(),
            request: RequestTemplate {
                method: Method::Get,
                path: "/items".into(),
                query: BTreeMap::new(),
                headers: BTreeMap::new(),
                body: None,
            },
            items_path: "/data".into(),
            paging: Paging::Keyset { size: 10 },
            id_path: "/id".into(),
            version_path: "/updated".into(),
            fields: BTreeMap::from([("id".into(), "/id".into())]),
            initial: Watermark {
                version: "1970-01-01".into(),
                id: RuntimeValue::from(""),
            },
            mode: None,
            version_kind: None,
        };
        let encoded = serde_json::to_value(&feed).expect("encode");
        assert!(encoded.get("mode").is_none());
        assert!(encoded.get("versionKind").is_none());
    }

    #[test]
    fn mapping_declared_feed_binds_pull_and_refuses_unbound_or_contradictory_delivery() {
        let mut artifacts = erpnext_patch_artifacts();
        let mapping = artifacts
            .iter_mut()
            .find(|a| a.artifact_id == "erpnext.rest.mapping")
            .expect("mapping");
        let decl_json = json!({
            "feeds": {
                "Warehouse Lot Balance": {
                    "mode": "patch",
                    "versionKind": "uint64"
                }
            }
        });
        let decl: norn_ir::feed::FeedDeclaration =
            serde_json::from_value(decl_json.clone()).expect("decl");
        let mut wire = serde_json::to_value(&*mapping).expect("wire");
        wire["payload"]["extensions"] = json!({ "norn.feed/1": decl_json });
        *mapping = serde_json::from_value(wire).expect("mapping");
        let host = open_host(&artifacts);
        seed_erpnext_datasets(&host, Some("Warehouse Lot Balance"));

        let key = "demo/holding/declared-uint64";
        let v99 = json!({
            "name": "WLB-DECL-1", "seq": "99",
            "modified": "2026-11-12 18:00:00.000000", "custom_norn_ref": key,
            "resource_code": "GOLD", "quantity": 10.0, "unit": "g", "location": "north",
            "item_ref": "demo/item/gold", "owner_ref": "demo/party/owner",
            "custodian_ref": "demo/party/custodian", "stock_cost": 100.0,
            "cost_currency": "USD", "valuation_method": "moving_average"
        });
        // Unbound snapshot/lexical profile omits `feed_mode` and `version_kind`:
        // cell MUST refuse so pull-fabricated nulls never enter a Patch mapping.
        let mut unbound = holding_profile(FeedMode::FullSnapshot, VersionKind::Lexicographical);
        unbound.feeds[0].version_path = "/seq".into();
        let mut unbound_pull = Pull::new(unbound.clone(), BTreeMap::new(), Limits::default());
        let _req = unbound_pull.next_request().expect("req");
        let unbound_rows = unbound_pull
            .accept(200, json!({"data": [v99]}).to_string().as_bytes())
            .expect("accept")
            .rows;
        let unbound_obs = observation(&unbound, &unbound_rows[0], T0.saturating_add(1)).expect("o");
        assert!(
            host.ingest(&[(unbound_obs, mapping_input("Warehouse Lot Balance"))])
                .is_err(),
            "unbound snapshot/lexical envelope must refuse under Patch/Uint64 mapping"
        );
        // Explicit `full_snapshot` / `lexicographical` on connector MUST refuse binding against Patch/Uint64.
        let mut explicit_contradiction = unbound;
        explicit_contradiction.feeds[0].initial.version = "0".into();
        assert!(
            explicit_contradiction.bind_feed_declaration(&decl).is_err(),
            "explicit full_snapshot/lexicographical must not be silently overridden by norn.feed/1"
        );

        // Omitted connector mode/versionKind (`None`) adopts mapping `norn.feed/1` BEFORE pull projection:
        let mut bound = holding_profile(FeedMode::FullSnapshot, VersionKind::Lexicographical);
        bound.feeds[0].mode = None;
        bound.feeds[0].version_kind = None;
        bound.feeds[0].version_path = "/seq".into();
        bound.feeds[0].initial.version = "0".into();
        bound
            .bind_feed_declaration(&decl)
            .expect("bind norn.feed/1 onto omitted connector defaults");
        assert_eq!(bound.feed_mode("Warehouse Lot Balance"), FeedMode::Patch);
        assert_eq!(
            bound.version_kind("Warehouse Lot Balance"),
            VersionKind::Uint64
        );
        assert_eq!(
            ingest_patch_row(&host, &bound, &v99, T0.saturating_add(2)),
            MappingOutcome::Landed
        );
        let v100 = json!({
            "name": "WLB-DECL-1", "seq": 100,
            "custom_norn_ref": key, "owner_ref": null
        });
        assert_eq!(
            ingest_patch_row(&host, &bound, &v100, T0.saturating_add(3)),
            MappingOutcome::Landed
        );
        assert!(
            holding_links(&host, key, "owner").is_empty(),
            "bound uint64 patch 100 must supersede 99 and clear owner link"
        );
    }

    #[test]
    fn keyset_decimal_id_survives_watermark_and_next_request() {
        let keyset_uint = holding_profile(FeedMode::Patch, VersionKind::Uint64);
        // High-precision decimals above 2^53 stay exact across watermark, next request, and advance,
        // while arbitrary fixed JSON literals like `1e100` stay intact (never turned into `null`).
        let mut exact_profile = keyset_uint;
        exact_profile.feeds[0].paging = Paging::Keyset { size: 1 };
        exact_profile.feeds[0].request.method = Method::Post;
        exact_profile.feeds[0].request.body = Some(json!({ "afterId": "{{id}}", "huge": 1e100 }));
        let mut exact = Pull::new(exact_profile, BTreeMap::new(), Limits::default());
        let _req = exact.next_request().expect("req1");
        let p1 = exact
            .accept(
                200,
                br#"{"data":[{"name":9007199254740992.1,"modified":"100","custom_norn_ref":"demo/h/1"}]}"#,
            )
            .expect("accept 9007199254740992.1");
        exact.confirm(&p1.advance);
        let req2 = exact.next_request().expect("req2");
        let req2_body = req2.body.as_deref().expect("body");
        assert!(
            req2_body.contains(r#""afterId":9007199254740992.1"#),
            "next request must preserve exact decimal id without binary64 rounding: {req2_body}"
        );
        let parsed_req2: Value = serde_json::from_str(req2_body).expect("valid json");
        assert_eq!(
            parsed_req2["huge"],
            json!(1e100),
            "fixed out-of-Decimal JSON literal 1e100 must stay intact, never null"
        );
        let p2 = exact
            .accept(
                200,
                br#"{"data":[{"name":9007199254740992.2,"modified":"100","custom_norn_ref":"demo/h/2"}]}"#,
            )
            .expect("9007199254740992.2 advances past 9007199254740992.1");
        exact.confirm(&p2.advance);
        assert_eq!(
            exact.watermarks()["Warehouse Lot Balance"].id,
            RuntimeValue::from_json_text("9007199254740992.2").expect("exact")
        );
    }

    #[test]
    fn connector_initial_id_matrix_preserves_null_and_exact_decimals() {
        for (id, expected) in [
            (r#""id":9007199254740992.1"#, None),
            (r#""id":1000000000000000.1"#, None),
            (r#""id":null,"idDecimal":"1""#, None),
            (r#""id":null,"idDecimal":null"#, None),
            (r#""id":null"#, Some(RuntimeValue::Null)),
            (
                r#""idDecimal":"9007199254740992.1""#,
                Some(RuntimeValue::from_json_text("9007199254740992.1").expect("exact")),
            ),
        ] {
            let conn = format!(
                r#"{{"extensions":{{"norn.pull/1":{{"source":"s","pipeline":"p/1","feeds":[{{"dataset":"D","request":{{"method":"GET","path":"/d"}},"itemsPath":"/data","paging":{{"kind":"keyset","size":10}},"idPath":"/id","versionPath":"/v","fields":{{"id":"/id"}},"initial":{{"version":"0",{id}}}}}]}}}}}}"#
            );
            let actual = PullProfile::from_connector_json(&conn);
            if let Some(expected) = expected {
                assert_eq!(
                    actual.expect("valid id").expect("profile").feeds[0]
                        .initial
                        .id,
                    expected
                );
            } else {
                assert!(actual.is_err(), "must refuse {id}");
            }
        }
    }

    #[test]
    fn differing_feed_mode_on_same_source_event_raises_conflict() {
        let host = open_host(&erpnext_artifacts());
        seed_full_erpnext_snapshot(&host);
        let full_profile = holding_profile(FeedMode::FullSnapshot, VersionKind::Lexicographical);
        let patch_profile = holding_profile(FeedMode::Patch, VersionKind::Lexicographical);
        let row = json!({
            "name": "WLB-CONF-1", "modified": "2026-11-12 21:00:00.000000",
            "custom_norn_ref": "demo/holding/conflict-mode",
            "resource_code": "GOLD", "quantity": 10.0, "unit": "g", "location": "north",
            "item_ref": "demo/item/gold", "owner_ref": "demo/party/owner",
            "custodian_ref": "demo/party/custodian", "stock_cost": 100.0,
            "cost_currency": "USD", "valuation_method": "moving_average"
        });
        assert_eq!(
            ingest_patch_row(&host, &full_profile, &row, T0.saturating_add(1)),
            MappingOutcome::Landed
        );
        // Repeating the exact same event with explicit default `"feed_mode": "full_snapshot"`
        // matches canonically without raising a spurious conflict.
        let mut pull = Pull::new(full_profile.clone(), BTreeMap::new(), Limits::default());
        let _req = pull.next_request().expect("req");
        let rows = pull
            .accept(200, json!({ "data": [&row] }).to_string().as_bytes())
            .expect("accept")
            .rows;
        let mut explicit_default =
            observation(&full_profile, &rows[0], T0.saturating_add(1)).expect("obs");
        if let RuntimeValue::Object(ref mut map) = explicit_default.input {
            map.insert(
                "feed_mode".into(),
                RuntimeValue::String("full_snapshot".into()),
            );
        }
        let replay = host
            .ingest(&[(explicit_default, mapping_input("Warehouse Lot Balance"))])
            .expect("explicit default replay");
        assert_eq!(
            replay[0].outcome,
            MappingOutcome::AlreadyLanded,
            "explicit default full_snapshot must replay idempotently without spurious conflict"
        );
        let second = ingest_patch_row(&host, &patch_profile, &row, T0.saturating_add(2));
        assert!(
            matches!(second, MappingOutcome::Quarantined(_)),
            "same event_id/payload with different feed_mode must conflict and quarantine: {second:?}"
        );
    }

    #[test]
    fn uint64_equivalent_version_replay_is_idempotent_and_conflict_quarantines() {
        let host = open_host(&erpnext_artifacts());
        seed_full_erpnext_snapshot(&host);
        let mut uint_profile = holding_profile(FeedMode::FullSnapshot, VersionKind::Uint64);
        uint_profile.feeds[0].version_path = "/seq".into();
        let key = "demo/holding/conflict-canon-ver";
        let row_99 = json!({
            "name": "WLB-CANON-1", "seq": "99",
            "modified": "2026-11-12 21:00:00.000000",
            "custom_norn_ref": key,
            "resource_code": "GOLD", "quantity": 10.0, "unit": "g", "location": "north",
            "item_ref": "demo/item/gold", "owner_ref": "demo/party/owner",
            "custodian_ref": "demo/party/custodian", "stock_cost": 100.0,
            "cost_currency": "USD", "valuation_method": "moving_average"
        });
        assert_eq!(
            ingest_patch_row(&host, &uint_profile, &row_99, T0.saturating_add(1)),
            MappingOutcome::Landed
        );
        let mut row_100 = row_99.clone();
        row_100["seq"] = json!("100");
        row_100["quantity"] = json!(11.0);
        assert_eq!(
            ingest_patch_row(&host, &uint_profile, &row_100, T0.saturating_add(2)),
            MappingOutcome::Landed
        );
        // Replaying version 99 spelled as `"099"` with identical payload is a true
        // idempotent replay: it reuses the existing bundle ID and must NOT overwrite
        // version 100's quantity (11) back to 10.
        let mut row_099_same = row_99;
        row_099_same["seq"] = json!("099");
        assert_eq!(
            ingest_patch_row(&host, &uint_profile, &row_099_same, T0.saturating_add(3)),
            MappingOutcome::AlreadyLanded,
            "equivalent Uint64 spelling 099 with identical payload must replay idempotently"
        );
        let after_replay = host
            .host_object("canon.Holding", key)
            .expect("read")
            .expect("holding");
        assert_eq!(
            after_replay.get("quantity"),
            Some(&RuntimeValue::from_json_text("11").expect("11")),
            "equivalent replay of version 99 as 099 must never overwrite version 100"
        );
        // Equivalent spelling `"099"` with differing payload triggers FEED-CONFLICT.
        let mut row_099_diff = row_099_same;
        row_099_diff["quantity"] = json!(99.0);
        let clash = ingest_patch_row(&host, &uint_profile, &row_099_diff, T0.saturating_add(4));
        assert!(
            matches!(clash, MappingOutcome::Quarantined(_)),
            "equivalent Uint64 spellings 99 vs 099 with differing payloads must conflict: {clash:?}"
        );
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
        let mut base_json = Vec::new();
        let mut tenant_json = Vec::new();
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

    fn install_admitted(
        admitted: norn_api::kernel_set::AdmittedSet,
        scope: &CellScope,
    ) -> DevHost<NativeEngine> {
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
        let mut store = CellStore::open_in_memory(admitted.model.clone()).expect("store");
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
        let config = r#"[{"id":"erpnext.rest","system":"erpnext","label":"ERPNext REST","connector":"erpnext.rest.connector","mapping":"erpnext.rest.mapping","instance":"sandbox","baseUrl":"http://erpnext.example:8000","orgId":"org_demo","environmentId":"dev","secretRefs":["erpnext_rest_token"],"headers":{"X-Frappe-Site-Name":"frontend"}}]"#;
        let secrets = BTreeMap::from([(
            "NORN_SECRET_ERPNEXT_REST_TOKEN".to_owned(),
            "key:secret".to_owned(),
        )]);
        let mut sources = Sources::with_allowed_hosts(scope, config, &secrets, "erpnext.example")
            .expect("sources");
        sources
            .claim("erpnext.rest", Trigger::Manual, "user:owner@demo", T0)
            .expect("claim");
        let Step::Request(first_req) = sources.step(host, "erpnext.rest", None, T0) else {
            panic!("expected first pull HTTP request");
        };
        assert!(
            first_req.url.contains(needle),
            "first HTTP request must carry {needle}: {}",
            first_req.url
        );
    }

    #[test]
    fn installed_connector_preserves_exact_decimal_initial_id_in_first_request() {
        let base_connector = std::fs::read_to_string(
            root().join("fixtures/packs/erpnext-rest/artifacts/erpnext.rest.connector.json"),
        )
        .expect("connector json");
        let lossy_connector =
            base_connector.replacen(r#""id": """#, r#""id": 9007199254740992.1"#, 1);
        let conn_v1 =
            base_connector.replacen(r#""id": """#, r#""idDecimal": "9007199254740992""#, 1);
        let conn_v2 =
            base_connector.replacen(r#""id": """#, r#""idDecimal": "9007199254740992.1""#, 1);
        let scope = CellScope {
            org_id: "org_demo".into(),
            environment_id: "dev".into(),
        };
        let join_all = |b: &[String], t: &[String]| {
            format!(
                "[{}]",
                b.iter().chain(t).cloned().collect::<Vec<_>>().join(",")
            )
        };

        // 1. Bare lossy JSON numbers (including Serde-rounded 1000000000000000.1) refuse at admission.
        let serde_lossy = base_connector.replacen(r#""id": """#, r#""id": 1000000000000000.1"#, 1);
        let (base_json, lossy_tenant) = erpnext_with_sources_raw_json(&lossy_connector);
        let (_, serde_lossy_tenant) = erpnext_with_sources_raw_json(&serde_lossy);
        assert!(admit_kernel_set_json(&join_all(&base_json, &lossy_tenant)).is_err());
        assert!(admit_kernel_set_json(&join_all(&base_json, &serde_lossy_tenant)).is_err());
        let base_refs: Vec<&str> = base_json.iter().map(String::as_str).collect();
        let trusted_base = TrustedBase::from_sources(&base_refs).expect("trusted base");
        let lossy_sub = format!(
            r#"{{"baseSha256":"{}","artifacts":[{}]}}"#,
            trusted_base.sha256(),
            lossy_tenant.join(",")
        );
        assert!(admit_submission(&trusted_base, &scope, &lossy_sub).is_err());

        // 2. Two versions differing only in `idDecimal` get distinct receipts and plan diffs.
        let (_, tenant_v1) = erpnext_with_sources_raw_json(&conn_v1);
        let (_, tenant_v2) = erpnext_with_sources_raw_json(&conn_v2);
        let admitted_v1 = admit_kernel_set_json(&join_all(&base_json, &tenant_v1)).expect("v1");
        let sub_v2 = format!(
            r#"{{"baseSha256":"{}","artifacts":[{}]}}"#,
            trusted_base.sha256(),
            tenant_v2.join(",")
        );
        let admitted_v2 = admit_submission(&trusted_base, &scope, &sub_v2).expect("v2 provision");
        assert_ne!(
            admitted_v1.receipt_sha256, admitted_v2.receipt_sha256,
            "receipt_sha256 must distinguish 9007199254740992 from 9007199254740992.1"
        );
        assert_ne!(admitted_v1.canonical_set, admitted_v2.canonical_set);

        let host_v1 = install_admitted(admitted_v1.clone(), &scope);
        let plan_body = format!(r#"{{"artifacts":[{conn_v2}]}}"#);
        let plan = plan_definitions(
            &host_v1,
            &scope_query(),
            Some("admin"),
            &DefinitionKinds::default(),
            &plan_body,
        )
        .expect("plan v1 -> v2");
        assert!(!plan.unchanged, "v1 -> v2 must not report unchanged");
        assert_eq!(plan.changed.len(), 1);
        assert_eq!(plan.changed[0].artifact_id, "erpnext.rest.connector");
        assert!(
            plan.same.is_empty(),
            "v1 -> v2 must not report connector as unchanged: {:?}",
            plan.same
        );
        assert_ne!(plan.receipt_sha256, admitted_v1.receipt_sha256);
        let lossy_plan_body = format!(r#"{{"artifacts":[{lossy_connector}]}}"#);
        assert!(
            plan_definitions(
                &host_v1,
                &scope_query(),
                Some("admin"),
                &DefinitionKinds::default(),
                &lossy_plan_body,
            )
            .is_err(),
            "definitions:plan must also refuse bare lossy binary64 numbers"
        );

        // 3. Installed v2 -> admit_over -> Sources::step emits exact 9007199254740992.1 in first request.
        let host = install_admitted(admitted_v2, &scope);
        host.install_artifacts(&[], T0)
            .expect("admit_over re-install must preserve idDecimal");
        assert_first_pull_url_contains(&host, &scope, "9007199254740992.1");
    }
}
