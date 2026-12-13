use std::path::{Path, PathBuf};

use norn_authoring::{BoundedVfs, Profile};
use norn_testkit::hegel::{Database, HealthCheck, Hegel, Settings, TestCase};

macro_rules! assert_oracle {
    ($input:expr, $observed:expr, $model:expr $(,)?) => {
        assert_eq!($observed, $model, "oracle divergence for {:?}", $input)
    };
}
pub(crate) use assert_oracle;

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
    for entry_res in std::fs::read_dir(disk_dir)? {
        let entry = entry_res?;
        if !entry.file_type()?.is_file() {
            continue;
        }
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if name.as_bytes().ends_with(b".ts") {
            entries.push((name, entry.path()));
        }
    }
    entries.sort_by(|left, right| left.0.cmp(&right.0));
    let mut names = Vec::with_capacity(entries.len());
    for (name, full_path) in entries {
        let content = std::fs::read_to_string(&full_path)?;
        vfs.add_file(&format!("{virtual_prefix}/{name}"), content)?;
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
        "pinned effect package must be installed at {}",
        effect_dir.display()
    );
    let mut vfs = BoundedVfs::default();
    let effect_count = vfs.mount_pinned_effect_dir(&effect_dir, profile)?;
    assert!(effect_count > 0, "expected pinned effect declarations");
    Ok((root, vfs))
}
