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
    use hegel::generators as gs;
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
    use norn_cell::MappingOutcome::{Landed, Quarantined};
    use norn_cell::engine::NativeEngine;
    use norn_cell::mapping_bundle::MappingInput;
    use norn_cell::{HostStore, InstalledDefinitionInput, MappingOutcome, Model};
    use norn_ir::feed::FeedMode::{FullSnapshot, Patch};
    use norn_ir::feed::VersionKind::{Lexicographical as Lex, Uint64};
    use norn_ir::feed::{
        FeedDeclaration, FeedMode, FieldPatch, VersionKind, compose_object_patches, reduce_object,
    };
    use norn_ir::{ArtifactEnvelope, RuntimeValue};
    use serde_json::{Value, json};

    type Host = DevHost<NativeEngine>;

    const RECORDED_AT: &str = "2026-11-12T12:00:00Z";
    const T0: u64 = 1_794_484_800_000;
    const WLB: &str = "Warehouse Lot Balance";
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
    fn holding_links(host: &Host, key: &str, role: &str) -> Vec<String> {
        let mut params = ObjectLinkParams::default();
        params.filter.direction = Some("out".into());
        params.filter.link = Some(role.into());
        let q = scope_query();
        let admin = Some("admin");
        let links = get_object_links(host, &q, admin, "canon.Holding", key, &params, &Mapping);
        let links = links.expect("get_object_links");
        links.items.iter().map(|edge| edge.target.clone()).collect()
    }
    fn erpnext_artifacts() -> Vec<ArtifactEnvelope> {
        rest_catalog(&["erpnext"]).expect("ERPNext catalog")
    }
    fn edit<'a, T: serde::de::DeserializeOwned + serde::Serialize>(
        set: &'a mut [ArtifactEnvelope],
        id: &str,
        change: impl FnOnce(&mut T),
    ) -> &'a ArtifactEnvelope {
        let artifact = set.iter_mut().find(|a| a.artifact_id == id).expect(id);
        let mut wire = serde_json::to_value(&*artifact).expect("wire");
        let mut payload = serde_json::from_value(wire["payload"].take()).expect(id);
        change(&mut payload);
        wire["payload"] = json!(payload);
        *artifact = serde_json::from_value(wire).expect(id);
        artifact
    }
    fn erpnext_patch_artifacts() -> Vec<ArtifactEnvelope> {
        use norn_ir::{
            mapping::MappingIr,
            source_schema::SourceSchemaIr,
            v2::{core::Op, ty::CoreType},
        };
        let mut set = erpnext_artifacts();
        let optional = |field: &str| matches!(field, "valuation_method" | "owner_ref");
        let patch_source = |schema: &mut SourceSchemaIr| {
            for field in &mut schema.fields {
                if field.dataset == WLB && optional(&field.name) {
                    field.required = Some(false);
                }
            }
        };
        let source = edit(&mut set, "erpnext.rest.source", patch_source);
        let sha = norn_checker::ArtifactRef::of(source).expect("ref").sha256;
        let patch_mapping = |mapping: &mut MappingIr| {
            mapping.source.sha256 = sha;
            let mut changed = 0;
            for map in mapping.maps.iter_mut().filter(|m| m.id == "holding") {
                let values = map.properties.iter_mut().map(|p| &mut p.value);
                let keys = map.links.iter_mut().map(|l| &mut l.key);
                for program in values.chain(keys) {
                    if let [binding] = program.body.lets.as_mut_slice()
                        && let Op::Read { path } = &binding.op
                        && path.alias == "input"
                        && path.hops.is_empty()
                        && optional(path.property.as_str())
                    {
                        let inner = Box::new(binding.ty.clone());
                        binding.ty = CoreType::Option { inner };
                        changed = usize::saturating_add(changed, 1);
                    }
                }
            }
            assert_eq!(changed, 2);
        };
        edit(&mut set, "erpnext.rest.mapping", patch_mapping);
        set
    }
    fn holding_profile(mode: FeedMode, version_kind: VersionKind) -> PullProfile {
        let mut profile = rest::profile("erpnext").expect("ERPNext profile");
        profile.feeds.retain(|f| f.dataset == WLB);
        profile.feeds.truncate(1);
        let feed = &mut profile.feeds[0];
        feed.mode = Some(mode);
        feed.version_kind = Some(version_kind);
        if version_kind == VersionKind::Uint64 {
            feed.initial.version = "0".into();
        }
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
    fn seed_erpnext_datasets(host: &Host) {
        let full_profile = rest::profile("erpnext").expect("ERPNext profile");
        let mut full_pull = Pull::new(full_profile.clone(), BTreeMap::new(), Limits::default());
        let mut pages = rest::recorded("erpnext").expect("recorded ERPNext pages");
        while let Some(req) = full_pull.next_request() {
            let body = pages
                .remove(&req.dataset)
                .map_or_else(|| json!({"data": []}), |(_, b)| b);
            let text = body.to_string();
            let page = full_pull.accept(200, text.as_bytes()).expect("accept");
            full_pull.confirm(&page.advance);
            if page.rows.is_empty() {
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
            let landed = out.iter().all(|r| r.outcome == Landed);
            assert!(landed, "{out:?}");
        }
    }
    fn ingest_tick(host: &Host, profile: &PullProfile, row: &Value, tick: u64) -> MappingOutcome {
        let mut pull = Pull::new(profile.clone(), BTreeMap::new(), Limits::default());
        let _req = pull.next_request().expect("req");
        let body = json!({"data": [row]}).to_string();
        let rows = pull.accept(200, body.as_bytes()).expect("accept").rows;
        let obs = observation(profile, &rows[0], T0.saturating_add(tick)).expect("obs");
        host.ingest(&[(obs, mapping_input(WLB))]).expect("ingest")[0]
            .outcome
            .clone()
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
        seed_erpnext_datasets(&host);
        let key = "demo/holding/owner/north/gold";
        let read = || {
            host.host_object("canon.Holding", key)
                .expect("read")
                .expect("holding")
        };
        let before = read();
        let method = RuntimeValue::from("moving_average");
        assert_eq!(before.get("valuation_method"), Some(&method));
        let profile = holding_profile(Patch, Lex);
        let mut composed = BTreeMap::new();
        let mut quantity = before.get("quantity").cloned();
        let mut valuation = method;
        let mut owners = holding_links(&host, key, "owner");
        for (index, patch) in (1_u64..).zip(patches) {
            let modified = format!("2026-11-12 18:{index:02}:00.000000");
            let mut row =
                json!({"name": "WLB-00001", "modified": modified, "custom_norn_ref": key});
            let fields = match patch {
                HoldingPatch::Quantity(value) => {
                    row["quantity"] = json!(value);
                    let value = RuntimeValue::from(*value);
                    quantity = Some(value.clone());
                    (FieldPatch::Value(value), FieldPatch::Absent)
                }
                HoldingPatch::ClearValuationAndOwner => {
                    row["valuation_method"] = Value::Null;
                    row["owner_ref"] = Value::Null;
                    valuation = RuntimeValue::Null;
                    owners.clear();
                    (FieldPatch::Absent, FieldPatch::ExplicitNull)
                }
            };
            let out = ingest_tick(&host, &profile, &row, index);
            assert_eq!(out, Landed, "step {index}: {patch:?}");
            let mut stray = row.clone();
            stray["custom_norn_ref"] = json!(format!("demo/holding/new/{index}"));
            stray["name"] = json!(format!("WLB-NEW-{index}"));
            let lone = ingest_tick(&host, &profile, &stray, index);
            assert!(matches!(lone, Quarantined(_)), "{index}: {lone:?}");
            let after = read();
            assert_eq!(after.get("location"), Some(&RuntimeValue::from("north")));
            assert_eq!(after.get("quantity"), quantity.as_ref());
            assert_eq!(after.get("valuation_method"), Some(&valuation));
            assert_eq!(holding_links(&host, key, "item"), ["demo/item/gold"]);
            assert_eq!(holding_links(&host, key, "owner"), owners);
            let step = BTreeMap::from([
                ("quantity".to_owned(), fields.0),
                ("valuation_method".to_owned(), fields.1),
                ("location".to_owned(), FieldPatch::Absent),
            ]);
            composed = compose_object_patches(&composed, &step);
            let reduced = reduce_object(Some(&before), &composed);
            for field in ["quantity", "valuation_method", "location", "cost_currency"] {
                assert_eq!(after.get(field), reduced.get(field), "{index} {field}");
            }
        }
    }

    #[hegel::test(crate::hegel_cases(12))]
    fn holding_patch_sequences_preserve_omitted_values_and_links(tc: hegel::TestCase) {
        use HoldingPatch::{ClearValuationAndOwner as Clear, Quantity};
        use gs::Generator as _;
        let patch = norn_testkit::hegel::one_of![
            crate::ints::<i64>(1, 199_999).map(Quantity),
            gs::just(Clear),
        ];
        let program = tc.draw(norn_testkit::hegel::one_of![
            gs::just(vec![Quantity(125_000), Clear]),
            gs::vecs(patch).min_size(1).max_size(6),
        ]);
        assert_holding_patch_sequence(&program);
    }

    #[hegel::test(crate::hegel_cases(16))]
    fn a_mapping_feed_declaration_binds_unless_the_profile_contradicts_it(tc: hegel::TestCase) {
        let pick = |patch, uint| {
            (
                if patch { Patch } else { FullSnapshot },
                if uint { Uint64 } else { Lex },
            )
        };
        let [patch, uint, given_patch, given_uint, pins_mode, pins_kind] =
            std::array::from_fn(|_| tc.draw(gs::booleans()));
        let ((mode, kind), (given_mode, given_kind)) =
            (pick(patch, uint), pick(given_patch, given_uint));
        let declared = json!({"feeds": {WLB: {"mode": mode, "versionKind": kind}}});
        let decl: FeedDeclaration = serde_json::from_value(declared).expect("decl");
        let mut profile = holding_profile(given_mode, given_kind);
        profile.feeds[0].version_path = "/seq".into();
        profile.feeds[0].mode = pins_mode.then_some(given_mode);
        profile.feeds[0].version_kind = pins_kind.then_some(given_kind);
        profile.feeds[0].initial.version = "0".into();
        let agrees = (!pins_mode || given_mode == mode) && (!pins_kind || given_kind == kind);
        assert_eq!(profile.bind_feed_declaration(&decl).is_ok(), agrees);
        if agrees {
            assert_eq!(
                (profile.feed_mode(WLB), profile.version_kind(WLB)),
                (mode, kind)
            );
        }
    }

    #[hegel::test(crate::hegel_cases(4))]
    fn keyset_decimal_id_survives_watermark_and_next_request(tc: hegel::TestCase) {
        let generated = tc.draw(gs::from_regex("9007199254741[0-9]{3}"));
        let mut exact_profile = holding_profile(Patch, Uint64);
        exact_profile.feeds[0].paging = Paging::Keyset { size: 1 };
        exact_profile.feeds[0].request.method = Method::Post;
        exact_profile.feeds[0].request.body = Some(json!({"afterId": "{{id}}", "huge": 1e100}));
        let mut exact = Pull::new(exact_profile, BTreeMap::new(), Limits::default());
        let _req = exact.next_request().expect("req1");
        let page = |n: u8| {
            format!(
                r#"{{"data":[{{"name":{generated}.{n},"modified":"100","custom_norn_ref":"demo/h/{n}"}}]}}"#
            )
        };
        let p1 = exact.accept(200, page(1).as_bytes()).expect("p1");
        exact.confirm(&p1.advance);
        let req2 = exact.next_request().expect("req2");
        let req2_body = req2.body.as_deref().expect("body");
        let after_id = format!(r#""afterId":{generated}.1"#);
        assert!(req2_body.contains(&after_id), "{req2_body}");
        let parsed_req2: Value = serde_json::from_str(req2_body).expect("valid json");
        assert_eq!(parsed_req2["huge"], json!(1e100));
        let p2 = exact.accept(200, page(2).as_bytes()).expect("p2");
        exact.confirm(&p2.advance);
        let id = RuntimeValue::from_json_text(format!("{generated}.2")).expect("exact");
        assert_eq!(exact.watermarks()[WLB].id, id);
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
            let path = format!("registry/packs/sources/artifacts/{name}.json");
            set.push(rest::artifact(&path).expect("fixture artifact"));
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

    fn install_admitted(admitted: AdmittedSet, scope: &CellScope) -> Host {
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

    fn assert_first_pull_url_contains(host: &Host, scope: &CellScope, needle: &str) {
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
        let url = first_req.url;
        assert!(url.contains(needle), "missing {needle}: {url}");
    }

    #[hegel::test(crate::hegel_cases(4))]
    fn installed_connector_preserves_exact_decimal_initial_id_in_first_request(
        tc: hegel::TestCase,
    ) {
        let generated = tc.draw(gs::from_regex("9007199254741[0-9]{3}"));
        let base_conn = std::fs::read_to_string(
            root().join("fixtures/packs/erpnext-rest/artifacts/erpnext.rest.connector.json"),
        )
        .expect("connector json");
        let with_id = |id: &str| base_conn.replacen(r#""id": """#, id, 1);
        let lossy = with_id(r#""id": 9007199254740992.1"#);
        let serde_lossy = with_id(r#""id": 1000000000000000.1"#);
        let conn_v1 = with_id(r#""idDecimal": "9007199254740992""#);
        let conn_v2 = with_id(&format!(r#""idDecimal": "{generated}.1""#));
        let scope = crate::cell_fixture::demo_scope();
        let join_all = |b: &[String], t: &[String]| format!("[{}]", [b, t].concat().join(","));
        let (base_json, lossy_t) = erpnext_with_sources_raw_json(&lossy);
        let (_, serde_lossy_t) = erpnext_with_sources_raw_json(&serde_lossy);
        assert!(admit_kernel_set_json(&join_all(&base_json, &lossy_t)).is_err());
        assert!(admit_kernel_set_json(&join_all(&base_json, &serde_lossy_t)).is_err());
        let base_refs: Vec<&str> = base_json.iter().map(String::as_str).collect();
        let trusted_base = TrustedBase::from_sources(&base_refs).expect("trusted base");
        let sub = |t: &[String]| {
            format!(
                r#"{{"baseSha256":"{}","artifacts":[{}]}}"#,
                trusted_base.sha256(),
                t.join(",")
            )
        };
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
        let plan = plan_definitions(&host_v1, &scope_query(), Some("admin"), &kinds, &plan_body)
            .expect("plan v1 -> v2");
        assert!(!plan.unchanged && plan.same.is_empty());
        assert_eq!(plan.changed.len(), 1);
        assert_eq!(plan.changed[0].artifact_id, "erpnext.rest.connector");
        assert_ne!(plan.receipt_sha256, admitted_v1.receipt_sha256);
        let lossy_body = format!(r#"{{"artifacts":[{lossy}]}}"#);
        let sq = scope_query();
        assert!(plan_definitions(&host_v1, &sq, Some("admin"), &kinds, &lossy_body).is_err());
        let host = install_admitted(admitted_v2, &scope);
        host.install_artifacts(&[], T0).expect("reinstall");
        assert_first_pull_url_contains(&host, &scope, &format!("{generated}.1"));
    }
}
