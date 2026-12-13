//! Smoke and boundary tests for `Profile`, `BoundedVfs`, and `AuthoringProgram`.

use norn_authoring::{
    AuthoringError, AuthoringProgram, BoundedVfs, INTRINSICS_VIRTUAL_PATH,
    PINNED_EFFECT_VIRTUAL_ROOT, Profile, ProfileChecker, VfsLimits,
};
use norn_testkit::hegel::generators::{from_regex, integers};
use tsrs_vfs::FS;

use super::support::assert_hegel;

fn assert_invalid_path<T: std::fmt::Debug>(res: &Result<T, AuthoringError>) {
    assert!(
        matches!(res, Err(AuthoringError::InvalidPath { .. })),
        "{res:?}"
    );
}

#[test]
fn vfs_quotas_latch_and_hide_prior_files() {
    assert_hegel(256, |tc| {
        let limit = tc.draw(integers::<usize>().min_value(1).max_value(199));
        let size = tc.draw(integers::<usize>().min_value(0).max_value(399));
        let path = tc.draw(from_regex("[a-z]{1,10}").fullmatch(true));
        let mut vfs = BoundedVfs::new(VfsLimits {
            max_files: 2,
            max_total_bytes: limit.saturating_add(1),
            max_file_bytes: limit,
            ..VfsLimits::default()
        });
        assert!(vfs.file_exists(INTRINSICS_VIRTUAL_PATH));
        vfs.add_file("/a.ts", "x")?;
        let added = vfs.add_file("/b.ts", &"a".repeat(size));
        assert_eq!(
            (
                added.is_ok(),
                vfs.quota_breached(),
                vfs.file_exists("/a.ts")
            ),
            (size <= limit, size > limit, size <= limit)
        );
        assert!(matches!(
            vfs.add_file("/c.ts", "z"),
            Err(AuthoringError::VfsQuotaExceeded(_))
        ));
        assert!(vfs.quota_breached() && vfs.read_file("/a.ts").is_none());
        assert_invalid_path(&BoundedVfs::default().add_file(&format!("/{path}/../escape.ts"), "x"));
        Ok(())
    });
}

#[test]
fn lookalike_node_modules_effect_does_not_receive_profile_id() {
    assert_hegel(6, |tc| {
        let generated = tc.draw(from_regex("/app/use[a-z]{4}[.]ts").fullmatch(true));
        let profile = Profile::load()?;
        let mut vfs = BoundedVfs::default();
        let dts = "export declare function gen(): void\n";
        vfs.add_file("/app/node_modules/effect/Effect.d.ts", dts)?;
        vfs.add_pinned_file("/__norn_pinned__/effect/dist/Effect.d.ts", dts)?;
        let src = "import { gen as fakeGen } from \"./node_modules/effect/Effect\"\nimport { gen as realGen } from \"../__norn_pinned__/effect/dist/Effect\"\nexport const spoofed = fakeGen\nexport const pinned = realGen\n";
        let file = vfs.add_file(&generated, src)?;
        let program = AuthoringProgram::new(vfs, &[file.as_str()], profile)?
            .with_effect_dist_prefix("/__norn_pinned__/effect/dist/");
        let ids: std::collections::BTreeMap<_, _> = program
            .resolve_initializer_identities(&file)?
            .into_iter()
            .collect();
        let pinned = ids["pinned"].as_ref().ok_or("pinned")?;
        assert!(ids["spoofed"].is_none() && pinned.id == "effect/Effect#gen");
        assert_eq!(
            pinned.declaring_file,
            "/__norn_pinned__/effect/dist/Effect.d.ts"
        );
        Ok(())
    });
}

#[test]
fn caller_cannot_spoof_reserved_pinned_namespaces_or_effect_prefix() {
    assert_hegel(6, |tc| {
        let generated = tc.draw(from_regex("/@norn/authoring/[a-z]{6}[.]d[.]ts").fullmatch(true));
        let profile = Profile::load()?;
        let mut vfs = BoundedVfs::default();
        let reserved = format!("{PINNED_EFFECT_VIRTUAL_ROOT}/dist/Effect.d.ts");
        for path in [
            reserved.as_str(),
            &generated,
            "/@norn/traits/extra.d.ts",
            "/@norn/units/extra.d.ts",
        ] {
            assert_invalid_path(&vfs.add_file(path, "export declare const fake: number"));
            assert!(!vfs.file_exists(path));
        }
        vfs.add_file(
            "/app/node_modules/effect/package.json",
            "{\"name\":\"effect\",\"exports\":{\"./Effect\":{\"types\":\"./dist/Effect.d.ts\"}}}\n",
        )?;
        vfs.add_file(
            "/app/node_modules/effect/dist/Effect.d.ts",
            "export declare function gen(): void\n",
        )?;
        let entry = vfs.add_file(
            "/app/use_fake.ts",
            "import * as Effect from \"effect/Effect\"\nexport const spoofed = Effect.gen\n",
        )?;
        let program = AuthoringProgram::new(vfs, &[entry.as_str()], profile.clone())?
            .with_effect_dist_prefix("/app/node_modules/effect/dist/");
        let resolved = program.resolve_initializer_identities(&entry)?;
        assert!(
            resolved
                .iter()
                .find(|(n, _)| n == "spoofed")
                .ok_or("spoofed")?
                .1
                .is_none()
        );
        let reports = ProfileChecker::new(profile).check_program(&program, &[entry.as_str()])?;
        assert!(
            reports
                .first()
                .ok_or("FileReport")?
                .diagnostics
                .iter()
                .any(|d| d.code == "NORN-FLOW-MODULE")
        );
        Ok(())
    });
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

#[test]
fn failed_or_reserved_mounts_leave_the_vfs_unmodified() {
    assert_hegel(6, |tc| {
        let generated = tc.draw(from_regex("[a-z]{6}").fullmatch(true));
        let profile = Profile::load()?;
        let pkg_dir = fresh_dir("overlap")?;
        package(&pkg_dir, "effect", &format!("0.0.0-wrong{generated}"))?;
        let mut vfs = BoundedVfs::default();
        assert!(matches!(
            vfs.mount_pinned_effect_dir(&pkg_dir, &profile),
            Err(AuthoringError::PinMismatch { .. })
        ));
        for path in ["package.json", "dist/Effect.d.ts"]
            .map(|f| format!("{PINNED_EFFECT_VIRTUAL_ROOT}/{f}"))
        {
            assert!(!vfs.file_exists(&path) && !vfs.is_pinned_file(&path));
        }
        package(&pkg_dir, "demo", "1.0.0")?;
        let nested = format!("/node_modules/effect/sub{generated}");
        for forbidden in [PINNED_EFFECT_VIRTUAL_ROOT, &nested, "/node_modules"] {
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
            assert_invalid_path(
                &vfs.add_pinned_file(forbidden, "export declare function gen(): void\n"),
            );
        }
        vfs.add_file("/caller_dir/a.ts", "export const x = 1;\n")?;
        assert_invalid_path(&vfs.add_pinned_file("/caller_dir", "export {};\n"));
        for (first, overlap) in [
            ("/__norn_pinned__/a", "/__norn_pinned__/a/b"),
            ("/__norn_pinned__/c/d", "/__norn_pinned__/c"),
        ] {
            vfs.mount_pinned_package_dir(first, &pkg_dir)?;
            assert_invalid_path(&vfs.mount_pinned_package_dir(overlap, &pkg_dir));
        }
        std::fs::remove_dir_all(&pkg_dir)?;
        Ok(())
    });
}

#[cfg(unix)]
#[test]
fn symlinked_packages_never_leak_outside_their_mount() {
    assert_hegel(6, |tc| {
        let generated = tc.draw(from_regex("[a-z]{5}").fullmatch(true));
        let profile = Profile::load()?;
        let base = fresh_dir("symlink-mount")?;
        let (pkg_dir, outside, workspace) = (
            base.join("pkg"),
            base.join(format!("outside-{generated}")),
            base.join("ws"),
        );
        package(&pkg_dir, "effect", "1.0.0")?;
        package(&outside, "effect", &profile.pins.effect.version)?;
        let leak = format!("file{generated}.d.ts");
        std::os::unix::fs::symlink(
            outside.join("dist/Effect.d.ts"),
            pkg_dir.join("dist").join(&leak),
        )?;
        std::fs::create_dir_all(workspace.join("node_modules"))?;
        let linked = workspace.join("node_modules/effect");
        std::os::unix::fs::symlink(&outside, &linked)?;
        let mut vfs = BoundedVfs::default();
        let mounted = vfs.mount_pinned_package_dir("/__norn_pinned__/symtest", &pkg_dir)?;
        let confined =
            BoundedVfs::default().mount_pinned_effect_dir_within(&linked, &profile, &workspace);
        let unconfined = BoundedVfs::default().mount_pinned_effect_dir(&linked, &profile);
        std::fs::remove_dir_all(&base)?;
        assert_eq!((mounted, unconfined?), (2, 2));
        assert!(
            vfs.is_pinned_file("/__norn_pinned__/symtest/dist/Effect.d.ts")
                && !vfs.file_exists(&format!("/__norn_pinned__/symtest/dist/{leak}"))
        );
        assert_invalid_path(&vfs.add_file(
            "/__norn_pinned__/symtest/dist/Caller.d.ts",
            "export declare const x: number\n",
        ));
        assert!(
            matches!(confined, Err(AuthoringError::InvalidPath { ref reason, .. }) if reason.contains("outside the workspace boundary")),
            "{confined:?}"
        );
        Ok(())
    });
}
