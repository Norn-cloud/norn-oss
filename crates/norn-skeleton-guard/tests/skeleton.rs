mod common;

use common::rules_of;

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use cargo_metadata::{Metadata, MetadataCommand};
use norn_skeleton_guard::{
    RAW_JSON_BYTE_FNS, Ring, ZenPin, check_declared_dependencies, check_dependencies,
    check_ring0_io_free, check_validators_against, check_zen_lock, check_zen_packages, crate_rule,
    raw_json_byte_calls,
};

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap()
}

fn metadata(resolved: bool) -> Metadata {
    let mut cmd = MetadataCommand::new();
    cmd.manifest_path(workspace_root().join("Cargo.toml"));
    if !resolved {
        cmd.no_deps();
    }
    cmd.exec().unwrap()
}

#[test]
fn workspace_dependency_and_zen_invariants_hold() {
    let md = metadata(true);
    let pin = ZenPin::checked_in().unwrap();
    assert_eq!(check_dependencies(&md), Vec::new());
    assert_eq!(
        check_declared_dependencies(&workspace_root()).unwrap(),
        Vec::new()
    );
    assert_eq!(check_ring0_io_free(&md), Vec::new());
    assert_eq!(check_zen_packages(&md, &pin), Vec::new());
    assert_eq!(crate_rule("norn-ir").map(|r| r.ring), Some(Ring::Zero));
}

#[test]
fn zen_lock_and_raw_json_bytes_catch_violations() {
    let pin = ZenPin::checked_in().unwrap();
    let bad_lock = r#"[[package]]
name = "zen-engine"
version = "0.1.0"
source = "registry+https://github.com/rust-lang/crates.io-index"
"#;
    let rules = rules_of(&check_zen_lock(bad_lock, &pin).unwrap());
    assert!(rules.contains(&"zen-retired"));
    assert!(rules.contains(&"zen-lock-source"));
    assert!(rules.contains(&"zen-profile"));

    for func in RAW_JSON_BYTE_FNS {
        let direct = format!("fn f() {{ let _ = serde_json::{func}(&1); }}");
        let aliased = format!("use serde_json as sj; fn f() {{ let _ = sj::{func}(&1); }}");
        assert_eq!(
            raw_json_byte_calls(&direct).unwrap(),
            vec![format!("serde_json::{func}")]
        );
        assert_eq!(
            raw_json_byte_calls(&aliased).unwrap(),
            vec![format!("serde_json::{func}")]
        );
    }
    assert_eq!(
        raw_json_byte_calls("use serde_json::*;").unwrap(),
        vec!["serde_json::*"]
    );
    assert_eq!(
        raw_json_byte_calls("fn f() { let _ = serde_json::to_string(&1); }").unwrap(),
        Vec::<String>::new()
    );
}

#[test]
fn validators_detector_matches_allowlist() {
    let found = BTreeSet::from([
        "mod_a.rs::validate_one".to_owned(),
        "mod_a.rs::validate_two".to_owned(),
    ]);
    assert_eq!(
        rules_of(&check_validators_against(
            &found,
            &["mod_a.rs::validate_one", "mod_a.rs::gone"]
        )),
        vec!["norn-ir-validate", "stale-allowlist"]
    );
}
