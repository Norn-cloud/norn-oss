//! Smoke and boundary tests for `Profile`, `BoundedVfs`, and `AuthoringProgram`.

use norn_authoring::{
    AuthoringError, AuthoringProgram, BoundedVfs, INTRINSICS_VIRTUAL_PATH,
    PINNED_EFFECT_VIRTUAL_ROOT, Profile, ProfileChecker, VfsLimits,
};
use tsrs_vfs::FS;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn assert_invalid_path<T: std::fmt::Debug>(res: &Result<T, AuthoringError>) {
    assert!(
        matches!(res, Err(AuthoringError::InvalidPath { .. })),
        "{res:?}"
    );
}

proptest::proptest! {
    #[test]
    fn vfs_quotas_latch_and_hide_prior_files(limit in 1_usize..200, size in 0_usize..400, path in "[a-z]{1,10}") {
        let mut vfs = BoundedVfs::new(VfsLimits {max_files:2,max_total_bytes:limit.saturating_add(1),max_file_bytes:limit,..VfsLimits::default()});
        assert!(vfs.file_exists(INTRINSICS_VIRTUAL_PATH));
        vfs.add_file("/a.ts","x")?;
        let text = "a".repeat(size);
        let added = vfs.add_file("/b.ts",&text);
        assert_eq!(added.is_ok(),size<=limit);
        assert_eq!(vfs.quota_breached(),size>limit);
        assert_eq!(vfs.file_exists("/a.ts"),size<=limit);
        assert!(matches!(vfs.add_file("/c.ts","z"),Err(AuthoringError::VfsQuotaExceeded(_))));
        assert!(vfs.quota_breached() && vfs.read_file("/a.ts").is_none());
        assert_invalid_path(&BoundedVfs::default().add_file(&format!("/{path}/../escape.ts"),"x"));
    }
}

proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(4))]
    #[test]
    fn lookalike_node_modules_effect_does_not_receive_profile_id(generated in "/app/use[a-z]{4}[.]ts") {
        let check = || -> TestResult {
            let profile = Profile::load()?;
            let mut vfs = BoundedVfs::default();
            let dts = "export declare function gen(): void\n";
            vfs.add_file("/app/node_modules/effect/Effect.d.ts", dts)?;
            vfs.add_pinned_file("/__norn_pinned__/effect/dist/Effect.d.ts", dts)?;
            let src = "import { gen as fakeGen } from \"./node_modules/effect/Effect\"\nimport { gen as realGen } from \"../__norn_pinned__/effect/dist/Effect\"\nexport const spoofed = fakeGen\nexport const pinned = realGen\n";
            let file = vfs.add_file(generated.as_str(), src)?;
            let program = AuthoringProgram::new(vfs, &[file.as_str()], profile)?
                .with_effect_dist_prefix("/__norn_pinned__/effect/dist/");
            let ids: std::collections::BTreeMap<_, _> =
                program.resolve_initializer_identities(&file)?.into_iter().collect();
            assert!(ids["spoofed"].is_none());
            let pinned = ids["pinned"].as_ref().ok_or("pinned")?;
            assert_eq!(pinned.id, "effect/Effect#gen");
            assert_eq!(pinned.declaring_file, "/__norn_pinned__/effect/dist/Effect.d.ts");
            Ok(())
        };
        check().expect("boundary law");
    }
    #[test]
    fn caller_cannot_spoof_reserved_pinned_namespaces_or_effect_prefix(generated in "/@norn/authoring/[a-z]{6}[.]d[.]ts") {
        let check = || -> TestResult {
            let profile = Profile::load()?;
            let mut vfs = BoundedVfs::default();
            let reserved = format!("{PINNED_EFFECT_VIRTUAL_ROOT}/dist/Effect.d.ts");
            for path in [reserved.as_str(), generated.as_str(), "/@norn/traits/extra.d.ts", "/@norn/units/extra.d.ts"] {
                assert_invalid_path(&vfs.add_file(path, "export declare const fake: number"));
                assert!(!vfs.file_exists(path));
            }
            vfs.add_file(
                "/app/node_modules/effect/package.json",
                "{\"name\":\"effect\",\"exports\":{\"./Effect\":{\"types\":\"./dist/Effect.d.ts\"}}}\n",
            )?;
            vfs.add_file("/app/node_modules/effect/dist/Effect.d.ts", "export declare function gen(): void\n")?;
            let entry = vfs.add_file(
                "/app/use_fake.ts",
                "import * as Effect from \"effect/Effect\"\nexport const spoofed = Effect.gen\n",
            )?;
            let program = AuthoringProgram::new(vfs, &[entry.as_str()], profile.clone())?
                .with_effect_dist_prefix("/app/node_modules/effect/dist/");
            let resolved = program.resolve_initializer_identities(entry.as_str())?;
            let spoofed = resolved.iter().find(|(n, _)| n == "spoofed").ok_or("spoofed")?;
            assert!(spoofed.1.is_none(), "{:?}", spoofed.1);
            let reports = ProfileChecker::new(profile).check_program(&program, &[entry.as_str()])?;
            let report = reports.first().ok_or("FileReport")?;
            assert!(report.diagnostics.iter().any(|d| d.code == "NORN-FLOW-MODULE"));
            Ok(())
        };
        check().expect("boundary law");
    }
}

fn package(dir: &std::path::Path, name: &str, version: &str) -> std::io::Result<()> {
    std::fs::create_dir_all(dir.join("dist"))?;
    std::fs::write(
        dir.join("package.json"),
        serde_json::json!({ "name": name, "version": version }).to_string(),
    )?;
    std::fs::write(
        dir.join("dist/Effect.d.ts"),
        "export declare function gen(): void",
    )
}

fn fresh_dir(name: &str) -> std::io::Result<std::path::PathBuf> {
    let path = std::env::temp_dir().join(format!("norn-authoring-{name}-{}", std::process::id()));
    if path.exists() {
        std::fs::remove_dir_all(&path)?;
    }
    Ok(path)
}

proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(4))]
    #[test]
    fn failed_pinned_effect_mount_leaves_vfs_unmodified(generated in "0[.]0[.]0-wrong[a-z]{6}") {
        let check = || -> Result<(), Box<dyn std::error::Error>> {
            let profile = Profile::load()?;
            let tmp = fresh_dir("atomic-mount")?;
            package(&tmp, "effect", generated.as_str())?;
            let mut vfs = BoundedVfs::default();
            let err = vfs.mount_pinned_effect_dir(&tmp, &profile);
            std::fs::remove_dir_all(&tmp)?;
            let pkg_json = format!("{PINNED_EFFECT_VIRTUAL_ROOT}/package.json");
            let effect_dts = format!("{PINNED_EFFECT_VIRTUAL_ROOT}/dist/Effect.d.ts");
            assert!(matches!(err, Err(AuthoringError::PinMismatch { .. })));
            assert!(!vfs.file_exists(&pkg_json));
            assert!(!vfs.file_exists(&effect_dts));
            assert!(!vfs.is_pinned_file(&effect_dts));
            Ok(())
        };
        check().expect("boundary law");
    }
}

#[cfg(unix)]
proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(6))]
    #[test]
    fn pinned_mount_ignores_internal_symlinks(generated in "file[a-z]{4}[.]d[.]ts") {
        let check = || -> Result<(), Box<dyn std::error::Error>> {
            let base = fresh_dir("symlink-mount")?;
            let pkg_dir = base.join("pkg");
            let dist_dir = pkg_dir.join("dist");
            package(&pkg_dir, "effect", "1.0.0")?;
            let secret = base.join("outside.d.ts");
            std::fs::write(&secret, "export declare const leaked: string")?;
            std::os::unix::fs::symlink(&secret, dist_dir.join(&generated))?;
            let mut vfs = BoundedVfs::default();
            let mounted = vfs.mount_pinned_package_dir("/__norn_pinned__/symtest", &pkg_dir)?;
            std::fs::remove_dir_all(&base)?;
            assert_eq!(mounted, 2);
            assert!(vfs.is_pinned_file("/__norn_pinned__/symtest/dist/Effect.d.ts"));
            assert!(!vfs.file_exists(&format!("/__norn_pinned__/symtest/dist/{generated}")));
            let caller = "/__norn_pinned__/symtest/dist/Caller.d.ts";
            assert_invalid_path(&vfs.add_file(caller, "export declare const x: number\n"));
            Ok(())
        };
        check().expect("boundary law");
    }
}

proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(4))]
    #[test]
    fn generic_mount_and_pinned_file_reject_reserved_and_overlapping_roots(generated in "/node_modules/effect/sub[a-z]{6}") {
        let check = || -> TestResult {
            let pkg_dir = fresh_dir("overlap")?;
            package(&pkg_dir, "demo", "1.0.0")?;
            let mut vfs = BoundedVfs::default();
            for forbidden in [PINNED_EFFECT_VIRTUAL_ROOT, generated.as_str(), "/node_modules"] {
                assert_invalid_path(&vfs.mount_pinned_package_dir(forbidden, &pkg_dir));
            }
            for forbidden in [
                PINNED_EFFECT_VIRTUAL_ROOT,
                "/node_modules/effect/dist/Effect.d.ts",
                "/node_modules",
                "/@norn/authoring",
                "/@norn/authoring/extra.d.ts",
                "/@norn",
            ] {
                assert_invalid_path(&vfs.add_pinned_file(forbidden, "export declare function gen(): void\n"));
            }
            vfs.add_file("/caller_dir/a.ts", "export const x = 1;\n")?;
            assert_invalid_path(&vfs.add_pinned_file("/caller_dir", "export {};\n"));
            for (first, overlap) in
                [("/__norn_pinned__/a", "/__norn_pinned__/a/b"), ("/__norn_pinned__/c/d", "/__norn_pinned__/c")]
            {
                vfs.mount_pinned_package_dir(first, &pkg_dir)?;
                assert_invalid_path(&vfs.mount_pinned_package_dir(overlap, &pkg_dir));
            }
            std::fs::remove_dir_all(&pkg_dir)?;
            Ok(())
        };
        check().expect("boundary law");
    }
}

#[cfg(unix)]
proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(4))]
    #[test]
    fn confined_effect_mount_refuses_a_package_that_resolves_outside_the_boundary(generated in "outside-[a-z]{5}") {
        let check = || -> Result<(), Box<dyn std::error::Error>> {
            let profile = Profile::load()?;
            let base = fresh_dir("bound")?;
            let outside = base.join(generated.as_str());
            package(&outside, "effect", &profile.pins.effect.version)?;
            let workspace = base.join("ws");
            std::fs::create_dir_all(workspace.join("node_modules"))?;
            let linked = workspace.join("node_modules/effect");
            std::os::unix::fs::symlink(&outside, &linked)?;
            let confined = BoundedVfs::default().mount_pinned_effect_dir_within(&linked, &profile, &workspace);
            let unconfined = BoundedVfs::default().mount_pinned_effect_dir(&linked, &profile);
            std::fs::remove_dir_all(&base)?;
            assert!(
                matches!(confined, Err(AuthoringError::InvalidPath { ref reason, .. }) if reason.contains("outside the workspace boundary")),
                "{confined:?}"
            );
            assert_eq!(unconfined?, 2);
            Ok(())
        };
        check().expect("boundary law");
    }
}
