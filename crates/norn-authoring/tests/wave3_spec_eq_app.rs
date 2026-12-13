//! Wave 3 (`spec == app`) authoring compiler integration test.

use std::collections::BTreeMap;

use norn_authoring as na;
use serde_json::Value;

use super::support::mount_pinned_packages;

proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(4))]
    #[test]
    fn wave3_spec_eq_app_compiles_all_boilerplate_elimination_features(generated in "org_[a-z]{6}") {
        let check = || -> Result<(), Box<dyn std::error::Error>> {
            let profile = na::Profile::load()?;
            let (_, mut vfs) = mount_pinned_packages(&profile)?;
            vfs.add_file("/app/spec.ts", include_str!("fixtures/wave3-spec.ts"))?;
            let scope = BTreeMap::from([
                ("environmentId".into(), "dev".into()),
                ("orgId".into(), generated.as_str().into()),
            ]);
            let opts = na::DefinitionsCompileOptions {
                envelope: na::EnvelopeOptions {
                    scope,
                    source_path: "app/spec.ts".into(),
                    registry_package_path: None,
                },
                ..na::DefinitionsCompileOptions::default()
            };
            let checker = na::ProfileChecker::new(profile);
            let outcomes = na::compile_definitions_vfs(
                &checker,
                vfs,
                &["/app/spec.ts"],
                Some(na::PINNED_EFFECT_DIST_PREFIX),
                |_| opts.clone(),
            )?;
            let Some(na::DefinitionsCompileOutcome::Ok(ok)) = outcomes.into_iter().next() else {
                return Err("wave3-spec.ts failed".into());
            };
            let art = |id| {
                ok.artifacts
                    .iter()
                    .find(|a| a["artifactId"] == id)
                    .ok_or("missing")
            };
            let spec: Value = serde_json::from_str(include_str!("fixtures/wave3-spec-assertions.json"))?;
            for row in spec["deps"].as_array().ok_or("deps")? {
                let [o, dep, kind] = row.as_array().ok_or("row")?.as_slice() else {
                    return Err("dep".into());
                };
                let deps = art(o.as_str().ok_or("o")?)?["dependencies"].as_array();
                assert!(deps.is_some_and(|ds| {
                    ds.iter()
                        .any(|d| d["artifactId"] == *dep && d["kind"] == *kind)
                }));
            }
            for row in spec["pointers"].as_array().ok_or("pointers")? {
                let [id, ptr, want] = row.as_array().ok_or("row")?.as_slice() else {
                    return Err("ptr".into());
                };
                let got = art(id.as_str().ok_or("id")?)?.pointer(ptr.as_str().ok_or("p")?);
                assert_eq!(got, Some(want), "{id}{ptr}");
            }
            let tag = &art("shop.order.tag.action")?["payload"];
            assert!(tag.pointer("/createLinks/0/targetIdField").is_none());
            let rule = &art("shop.order.pricing.rule")?["payload"];
            let sreq = rule
                .pointer("/inputSchema/properties/slice/required")
                .and_then(Value::as_array)
                .ok_or("sreq")?;
            assert!(sreq.iter().any(|v| v == "order") && !sreq.iter().any(|v| v == "optional_tag"));
            let lot = &art("fin.Lot.entity")?["payload"]["objectType"];
            assert!(
                lot["implements"]
                    .as_array()
                    .is_some_and(|a| a.iter().any(|v| v == "core.Measure"))
            );
            let props = lot["properties"].as_array().ok_or("props")?;
            let recv = &art("fin.lot.receive.action")?["payload"];
            assert!(recv["quantityEffect"].get("balanceVersionsField").is_none());
            let req = recv["inputSchema"]["required"].as_array().ok_or("req")?;
            let derives = recv["derive"].as_array().ok_or("derives")?;
            for col in [
                "unit_system",
                "unit_code",
                "unit_precision",
                "amount_unscaled",
            ] {
                assert!(props.iter().any(|p| p["id"] == col) && !req.iter().any(|r| r == col));
                assert!(
                    derives
                        .iter()
                        .any(|d| d["field"] == col && d["inputRequired"] == false)
                );
            }
            let law = &art("fin.Lot.rate_under_cap.law")?["payload"];
            let op = &law["response"]["expression"]["body"]["lets"][1]["op"];
            assert!(op["key"] == "cap" && op.get("asOf").is_none());
            let parsed = na::parse_statement(&na::serialize_statement(&na::to_statement(law)?)?)?;
            assert_eq!(na::from_statement(&parsed)?["response"], law["response"]);
            Ok(())
        };
        check().expect("boundary law");
    }
}
