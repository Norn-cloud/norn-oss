use std::path::{Path, PathBuf};

use norn_authoring::{BoundedVfs, Profile};
use norn_testkit::hegel::{Database, HealthCheck, Hegel, Settings, TestCase};

#[allow(clippy::expect_used, reason = "test property panic on error")]
pub(crate) fn assert_hegel(
    cases: u64,
    mut property: impl FnMut(&TestCase) -> Result<(), Box<dyn std::error::Error>>,
) {
    let settings = Settings::new()
        .test_cases(cases)
        .database(Database::Disabled)
        .suppress_health_check([HealthCheck::TooSlow]);
    Hegel::new(move |tc| property(&tc).expect("boundary law"))
        .settings(settings)
        .run();
}

pub(crate) fn tool_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tools/norn-ts")
}

pub(crate) fn mount_ts_dir(
    vfs: &mut BoundedVfs,
    disk_dir: &Path,
    virtual_prefix: &str,
) -> Result<Vec<String>, Box<dyn std::error::Error>> {
    let mut entries = Vec::new();
    for entry in std::fs::read_dir(disk_dir)? {
        let entry = entry?;
        let name = entry.file_name();
        if entry.file_type()?.is_file()
            && let Some(name) = name.to_str()
            && Path::new(name)
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("ts"))
        {
            entries.push((name.to_owned(), entry.path()));
        }
    }
    entries.sort_by(|l, r| l.0.cmp(&r.0));
    let mut names = Vec::with_capacity(entries.len());
    for (name, full_path) in entries {
        vfs.add_file(
            &format!("{virtual_prefix}/{name}"),
            std::fs::read_to_string(&full_path)?,
        )?;
        names.push(name);
    }
    Ok(names)
}

pub(crate) fn mount_pinned_packages(
    profile: &Profile,
) -> Result<(PathBuf, BoundedVfs), Box<dyn std::error::Error>> {
    let root = tool_root();
    let effect_dir = root.join("node_modules/effect");
    assert!(
        effect_dir.join("package.json").is_file(),
        "{}",
        effect_dir.display()
    );
    let mut vfs = BoundedVfs::default();
    assert!(vfs.mount_pinned_effect_dir(&effect_dir, profile)? > 0);
    Ok((root, vfs))
}
