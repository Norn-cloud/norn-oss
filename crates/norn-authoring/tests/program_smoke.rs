//! Smoke and boundary tests for `Profile`, `BoundedVfs`, and `AuthoringProgram`.

use norn_authoring::{
    AuthoringError, AuthoringProgram, BoundedVfs, INTRINSICS_VIRTUAL_PATH,
    PINNED_EFFECT_VIRTUAL_ROOT, Profile, ProfileChecker, VfsLimits,
};
use tsrs_vfs::FS;

#[test]
fn bounded_vfs_enforces_quotas_fail_closed() -> Result<(), AuthoringError> {
    let limits = VfsLimits {
        max_files: 2,
        max_total_bytes: 32,
        max_file_bytes: 20,
        ..VfsLimits::default()
    };
    let mut vfs = BoundedVfs::new(limits);
    assert!(vfs.file_exists(INTRINSICS_VIRTUAL_PATH));
    vfs.add_file("/a.ts", "export const a = 1")?;
    assert!(!vfs.quota_breached());

    let err = vfs.add_file("/b.ts", "export const too_long_for_single_file = 12345");
    assert!(matches!(err, Err(AuthoringError::VfsQuotaExceeded(_))));
    assert!(vfs.quota_breached());

    assert!(!vfs.file_exists("/a.ts"));
    assert!(vfs.read_file("/a.ts").is_none());
    let second = vfs.add_file("/c.ts", "1");
    assert!(matches!(second, Err(AuthoringError::VfsQuotaExceeded(_))));

    let mut clean_vfs = BoundedVfs::default();
    let traversal = clean_vfs.add_file("/a/../escape.ts", "export const x = 1");
    assert!(matches!(traversal, Err(AuthoringError::InvalidPath { .. })));
    Ok(())
}

#[test]
fn lookalike_node_modules_effect_does_not_receive_profile_id()
-> Result<(), Box<dyn std::error::Error>> {
    let profile = Profile::load()?;
    let mut vfs = BoundedVfs::default();
    vfs.add_file(
        "/app/node_modules/effect/Effect.d.ts",
        "export declare function gen(): void\n",
    )?;
    vfs.add_pinned_file(
        "/__norn_pinned__/effect/dist/Effect.d.ts",
        "export declare function gen(): void\n",
    )?;
    let source = r#"import { gen as fakeGen } from "./node_modules/effect/Effect"
import { gen as realGen } from "../__norn_pinned__/effect/dist/Effect"

export const spoofed = fakeGen
export const pinned = realGen
"#;
    let file = vfs.add_file("/app/lookalike.ts", source)?;

    let program = AuthoringProgram::new(vfs, &[file.as_str()], profile)?
        .with_effect_dist_prefix("/__norn_pinned__/effect/dist/");

    let resolved = program.resolve_initializer_identities(file.as_str())?;

    let spoofed = resolved
        .iter()
        .find(|(name, _)| name == "spoofed")
        .ok_or("spoofed initializer present")?;
    assert!(
        spoofed.1.is_none(),
        "lookalike /app/node_modules/effect/Effect.d.ts must never receive a profile ID: {:?}",
        spoofed.1
    );

    let pinned = resolved
        .iter()
        .find(|(name, _)| name == "pinned")
        .and_then(|(_, id)| id.as_ref())
        .ok_or("pinned Effect.d.ts should resolve to profile ID")?;
    assert_eq!(pinned.id, "effect/Effect#gen");
    assert_eq!(
        pinned.declaring_file,
        "/__norn_pinned__/effect/dist/Effect.d.ts"
    );
    Ok(())
}

#[test]
fn caller_cannot_spoof_reserved_pinned_namespaces_or_effect_prefix()
-> Result<(), Box<dyn std::error::Error>> {
    let profile = Profile::load()?;
    let mut vfs = BoundedVfs::default();

    let reserved_effect_dts = format!("{PINNED_EFFECT_VIRTUAL_ROOT}/dist/Effect.d.ts");
    let spoof_effect = vfs.add_file(
        &reserved_effect_dts,
        "export declare function gen(): void\n",
    );
    assert!(matches!(
        spoof_effect,
        Err(AuthoringError::InvalidPath { .. })
    ));
    assert!(!vfs.file_exists(&reserved_effect_dts));

    let spoof_intrinsics = vfs.add_file(
        "/@norn/authoring/extra.d.ts",
        "export declare const spoof: number\n",
    );
    assert!(matches!(
        spoof_intrinsics,
        Err(AuthoringError::InvalidPath { .. })
    ));
    assert!(!vfs.file_exists("/@norn/authoring/extra.d.ts"));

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
    let resolved = program.resolve_initializer_identities(entry.as_str())?;
    let spoofed = resolved
        .iter()
        .find(|(name, _)| name == "spoofed")
        .ok_or("spoofed initializer present")?;
    assert!(
        spoofed.1.is_none(),
        "caller-supplied file under custom effect_dist_prefix must never receive a profile ID: {:?}",
        spoofed.1
    );

    let checker = ProfileChecker::new(profile);
    let reports = checker.check_program(&program, &[entry.as_str()])?;
    let report = reports.first().ok_or("expected one FileReport")?;
    assert!(
        report
            .diagnostics
            .iter()
            .any(|diag| diag.code == "NORN-FLOW-MODULE"),
        "caller-spoofed effect package must fail pinned module admission: {:?}",
        report.diagnostics
    );
    Ok(())
}

#[test]
fn failed_pinned_effect_mount_leaves_vfs_unmodified() -> Result<(), Box<dyn std::error::Error>> {
    let profile = Profile::load()?;
    let tmp = std::env::temp_dir().join(format!(
        "norn-authoring-atomic-mount-{}",
        std::process::id()
    ));
    if tmp.exists() {
        std::fs::remove_dir_all(&tmp)?;
    }
    let dist_dir = tmp.join("dist");
    std::fs::create_dir_all(&dist_dir)?;
    std::fs::write(
        tmp.join("package.json"),
        "{\"name\":\"effect\",\"version\":\"0.0.0-wrong\"}\n",
    )?;
    std::fs::write(
        dist_dir.join("Effect.d.ts"),
        "export declare function gen(): void\n",
    )?;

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
}

#[cfg(unix)]
#[test]
fn pinned_mount_ignores_internal_symlinks() -> Result<(), Box<dyn std::error::Error>> {
    let pid = std::process::id();
    let base = std::env::temp_dir().join(format!("norn-authoring-symlink-mount-{pid}"));
    if base.exists() {
        std::fs::remove_dir_all(&base)?;
    }
    let pkg_dir = base.join("pkg");
    let dist_dir = pkg_dir.join("dist");
    std::fs::create_dir_all(&dist_dir)?;
    let secret = base.join("outside.d.ts");
    std::fs::write(&secret, "export declare const leaked: string\n")?;
    std::fs::write(
        pkg_dir.join("package.json"),
        "{\"name\":\"effect\",\"version\":\"1.0.0\"}\n",
    )?;
    std::fs::write(
        dist_dir.join("Effect.d.ts"),
        "export declare function gen(): void\n",
    )?;
    std::os::unix::fs::symlink(&secret, dist_dir.join("Leaked.d.ts"))?;

    let mut vfs = BoundedVfs::default();
    let mounted = vfs.mount_pinned_package_dir("/__norn_pinned__/symtest", &pkg_dir)?;
    std::fs::remove_dir_all(&base)?;

    assert_eq!(mounted, 2);
    assert!(vfs.is_pinned_file("/__norn_pinned__/symtest/dist/Effect.d.ts"));
    assert!(!vfs.file_exists("/__norn_pinned__/symtest/dist/Leaked.d.ts"));
    let caller_write = vfs.add_file(
        "/__norn_pinned__/symtest/dist/Caller.d.ts",
        "export declare const x: number\n",
    );
    assert!(matches!(
        caller_write,
        Err(AuthoringError::InvalidPath { .. })
    ));
    Ok(())
}

#[test]
fn generic_mount_and_pinned_file_reject_reserved_and_overlapping_roots()
-> Result<(), Box<dyn std::error::Error>> {
    let pid = std::process::id();
    let pkg_dir = std::env::temp_dir().join(format!("norn-authoring-overlap-{pid}"));
    if pkg_dir.exists() {
        std::fs::remove_dir_all(&pkg_dir)?;
    }
    let dist = pkg_dir.join("dist");
    std::fs::create_dir_all(&dist)?;
    std::fs::write(
        pkg_dir.join("package.json"),
        "{\"name\":\"demo\",\"version\":\"1.0.0\"}\n",
    )?;
    std::fs::write(
        dist.join("Index.d.ts"),
        "export declare const ok: boolean\n",
    )?;

    let mut vfs = BoundedVfs::default();

    for forbidden in [
        PINNED_EFFECT_VIRTUAL_ROOT,
        "/node_modules/effect/sub",
        "/node_modules",
    ] {
        let res = vfs.mount_pinned_package_dir(forbidden, &pkg_dir);
        assert!(
            matches!(res, Err(AuthoringError::InvalidPath { .. })),
            "expected InvalidPath for mount_pinned_package_dir({forbidden:?}), got {res:?}"
        );
    }

    for forbidden_file in [
        PINNED_EFFECT_VIRTUAL_ROOT,
        "/node_modules/effect/dist/Effect.d.ts",
        "/node_modules",
        "/@norn/authoring",
        "/@norn/authoring/extra.d.ts",
        "/@norn",
    ] {
        let res = vfs.add_pinned_file(forbidden_file, "export declare function gen(): void\n");
        assert!(
            matches!(res, Err(AuthoringError::InvalidPath { .. })),
            "expected InvalidPath for add_pinned_file({forbidden_file:?}), got {res:?}"
        );
    }

    vfs.add_file("/caller_dir/a.ts", "export const x = 1;\n")?;
    let dir_collision = vfs.add_pinned_file("/caller_dir", "export {};\n");
    assert!(matches!(
        dir_collision,
        Err(AuthoringError::InvalidPath { .. })
    ));

    vfs.mount_pinned_package_dir("/__norn_pinned__/a", &pkg_dir)?;
    let child_overlap = vfs.mount_pinned_package_dir("/__norn_pinned__/a/b", &pkg_dir);
    assert!(matches!(
        child_overlap,
        Err(AuthoringError::InvalidPath { .. })
    ));
    vfs.mount_pinned_package_dir("/__norn_pinned__/c/d", &pkg_dir)?;
    let parent_overlap = vfs.mount_pinned_package_dir("/__norn_pinned__/c", &pkg_dir);
    assert!(matches!(
        parent_overlap,
        Err(AuthoringError::InvalidPath { .. })
    ));

    std::fs::remove_dir_all(&pkg_dir)?;
    Ok(())
}

#[cfg(unix)]
#[test]
fn confined_effect_mount_refuses_a_package_that_resolves_outside_the_boundary()
-> Result<(), Box<dyn std::error::Error>> {
    let profile = Profile::load()?;
    let base = std::env::temp_dir().join(format!("norn-authoring-bound-{}", std::process::id()));
    if base.exists() {
        std::fs::remove_dir_all(&base)?;
    }
    let outside = base.join("outside-effect");
    std::fs::create_dir_all(outside.join("dist"))?;
    let pkg = format!(
        "{{\"name\":\"effect\",\"version\":\"{}\"}}\n",
        profile.pins.effect.version
    );
    std::fs::write(outside.join("package.json"), pkg)?;
    std::fs::write(
        outside.join("dist/Effect.d.ts"),
        "export declare function gen(): void\n",
    )?;
    let workspace = base.join("ws");
    std::fs::create_dir_all(workspace.join("node_modules"))?;
    let linked = workspace.join("node_modules/effect");
    std::os::unix::fs::symlink(&outside, &linked)?;

    let confined =
        BoundedVfs::default().mount_pinned_effect_dir_within(&linked, &profile, &workspace);
    let unconfined = BoundedVfs::default().mount_pinned_effect_dir(&linked, &profile);
    std::fs::remove_dir_all(&base)?;
    assert!(
        matches!(confined, Err(AuthoringError::InvalidPath { ref reason, .. }) if reason.contains("outside the workspace boundary")),
        "{confined:?}"
    );
    assert_eq!(unconfined?, 2);
    Ok(())
}
