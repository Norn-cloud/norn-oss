//! Live workspace checks using the same suite as the command line.

use std::path::Path;

use norn_skeleton_guard::config::Config;
use norn_skeleton_guard::workspace::{Options, run};

#[test]
fn workspace_guards() -> Result<(), Box<dyn std::error::Error>> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()?;
    let base = std::env::var("NORN_CI_BASE").ok();
    let report = run(
        &root,
        &Config::load(&root, None)?,
        &Options {
            base: base.as_deref(),
            ..Options::default()
        },
    )?;
    assert!(
        report.cargo_fallback.is_none(),
        "Cargo metadata required for the workspace tests: {:?}",
        report.cargo_fallback
    );
    assert!(
        report.ok,
        "{}",
        report
            .checks
            .iter()
            .flat_map(|check| check
                .violations
                .iter()
                .map(move |violation| format!("{}: {violation}", check.name)))
            .collect::<Vec<_>>()
            .join("\n")
    );
    Ok(())
}
