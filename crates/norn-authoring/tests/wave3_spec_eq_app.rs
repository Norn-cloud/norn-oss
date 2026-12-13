//! Wave 3 (`spec == app`) authoring compiler integration test.

use std::collections::BTreeMap;

use norn_authoring::{
    DefinitionsCompileOptions, DefinitionsCompileOutcome, EnvelopeOptions,
    PINNED_EFFECT_DIST_PREFIX, Profile, ProfileChecker, compile_definitions_vfs,
};
use serde_json::Value;

use super::support::mount_pinned_packages;

proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(4))]
    #[test]
    fn wave3_spec_eq_app_compiles_all_boilerplate_elimination_features(generated in "org_[a-z]{6}") {
        let check = || -> Result<(), Box<dyn std::error::Error>> {
            let profile = Profile::load()?;
            let (_, mut vfs) = mount_pinned_packages(&profile)?;
            vfs.add_file("/app/spec.ts", include_str!("fixtures/wave3-spec.ts"))?;
            let checker = ProfileChecker::new(profile);
            let scope =
                BTreeMap::from([("environmentId".into(), "dev".into()), ("orgId".into(), generated.as_str().into())]);
            let outcomes =
                compile_definitions_vfs(&checker, vfs, &["/app/spec.ts"], Some(PINNED_EFFECT_DIST_PREFIX), |_| {
                    DefinitionsCompileOptions {
                        envelope: EnvelopeOptions {
                            scope: scope.clone(),
                            source_path: "app/spec.ts".into(),
                            registry_package_path: None,
                        },
                        ..DefinitionsCompileOptions::default()
                    }
                })?;
            let outcome = outcomes.into_iter().next().ok_or("no outcome")?;
            let DefinitionsCompileOutcome::Ok(ok) = outcome else {
                return Err(format!("wave3-spec.ts failed: {outcome:?}").into());
            };
            let art = |id: &str| -> Result<&Value, Box<dyn std::error::Error>> {
                ok.artifacts
                    .iter()
                    .find(|a| a["artifactId"].as_str() == Some(id))
                    .ok_or_else(|| format!("missing {id}").into())
            };
            let spec: Value = serde_json::from_str(include_str!("fixtures/wave3-spec-assertions.json"))?;
            for row in spec["deps"].as_array().ok_or("deps")? {
                let [o, dep, kind] = row.as_array().ok_or("row")?.as_slice() else {
                    return Err("dep row".into());
                };
                let deps = art(o.as_str().ok_or("owner")?)?["dependencies"].as_array().ok_or("deps")?;
                assert!(deps.iter().any(|d| d["artifactId"] == *dep && d["kind"] == *kind));
            }
            for row in spec["pointers"].as_array().ok_or("pointers")? {
                let [id, ptr, want] = row.as_array().ok_or("row")?.as_slice() else {
                    return Err("ptr row".into());
                };
                let got = art(id.as_str().ok_or("id")?)?.pointer(ptr.as_str().ok_or("ptr")?);
                assert_eq!(got, Some(want), "{id}{ptr}");
            }
            assert!(art("shop.order.tag.action")?.pointer("/payload/createLinks/0/targetIdField").is_none());
            let sreq = art("shop.order.pricing.rule")?
                .pointer("/payload/inputSchema/properties/slice/required")
                .and_then(Value::as_array)
                .ok_or("sreq")?;
            assert!(sreq.iter().any(|v| v == "order") && !sreq.iter().any(|v| v == "optional_tag"));
            let lot = &art("fin.Lot.entity")?["payload"]["objectType"];
            assert!(lot["implements"].as_array().is_some_and(|a| a.iter().any(|v| v == "core.Measure")));
            let props = lot["properties"].as_array().ok_or("props")?;
            let recv = &art("fin.lot.receive.action")?["payload"];
            assert!(recv["quantityEffect"].get("balanceVersionsField").is_none());
            let req = recv["inputSchema"]["required"].as_array().ok_or("req")?;
            let derives = recv["derive"].as_array().ok_or("derives")?;
            for col in ["unit_system", "unit_code", "unit_precision", "amount_unscaled"] {
                assert!(props.iter().any(|p| p["id"] == col));
                assert!(!req.iter().any(|r| r == col));
                assert!(derives.iter().any(|d| d["field"] == col && d["inputRequired"] == false));
            }
            Ok(())
        };
        check().expect("boundary law");
    }
}
