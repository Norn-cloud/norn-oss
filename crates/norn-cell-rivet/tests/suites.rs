#![doc = module_path!()]

mod agent_handoff;
mod agents;
mod disaggregated_actors;
mod labels_etag;
mod readiness;
mod request_paths;
mod signed;
mod storage_services;

#[test]
fn all_integration_test_files_are_wired() -> anyhow::Result<()> {
    let tests = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests");
    let source = include_str!("suites.rs");
    for entry in tests.read_dir()? {
        let entry = entry?;
        let path = entry.path();
        if path.extension().is_none_or(|ext| ext != "rs") || entry.file_name() == "suites.rs" {
            continue;
        }
        let stem = path
            .file_stem()
            .and_then(std::ffi::OsStr::to_str)
            .ok_or_else(|| anyhow::anyhow!("invalid test file name: {}", path.display()))?;
        let declaration = format!("mod {stem};");
        assert!(
            source.lines().any(|line| line == declaration),
            "missing `{declaration}` in tests/suites.rs"
        );
    }
    Ok(())
}
