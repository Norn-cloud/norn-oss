//! Wave 3 (`spec == app`) authoring compiler integration test.

use std::collections::BTreeMap;

use norn_authoring as na;

use norn_testkit::hegel::generators::from_regex;

use super::support::{assert_hegel, mount_pinned_packages};

#[test]
fn wave3_spec_eq_app_compiles_all_boilerplate_elimination_features() {
    assert_hegel(4, |tc| {
        let org = tc.draw(from_regex("org_[a-z]{6}").fullmatch(true));
        let profile = na::Profile::load()?;
        let (_, mut vfs) = mount_pinned_packages(&profile)?;
        vfs.add_file("/app/spec.ts", include_str!("fixtures/wave3-spec.ts"))?;
        let scope = BTreeMap::from([
            ("environmentId".into(), "dev".into()),
            ("orgId".into(), org),
        ]);
        let envelope = na::EnvelopeOptions {
            scope,
            source_path: "app/spec.ts".into(),
            registry_package_path: None,
        };
        let opts = na::DefinitionsCompileOptions {
            envelope,
            ..Default::default()
        };
        let checker = na::ProfileChecker::new(profile);
        let pref = Some(na::PINNED_EFFECT_DIST_PREFIX);
        let out =
            na::compile_definitions_vfs(&checker, vfs, &["/app/spec.ts"], pref, |_| opts.clone())?;
        let Some(na::DefinitionsCompileOutcome::Ok(ok)) = out.into_iter().next() else {
            return Err("wave3-spec.ts failed".into());
        };
        let id = "fin.Lot.rate_under_cap.law";
        let law = &ok
            .artifacts
            .iter()
            .find(|a| a["artifactId"] == id)
            .ok_or(id)?["payload"];
        let parsed = na::parse_statement(&na::serialize_statement(&na::to_statement(law)?)?)?;
        assert_eq!(na::from_statement(&parsed)?["response"], law["response"]);
        Ok(())
    });
}
