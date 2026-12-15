mod common;

use common::rules_of;

use std::collections::BTreeSet;
use std::path::Path;

use cargo_metadata::{Metadata, MetadataCommand};
use norn_skeleton_guard::ring0_boundary::{
    NORN_IR_SCHEMA_WIDGET_MODULES, RING0_CORE_CRATES, check_ring0_dependencies,
    check_ring0_ui_modules, check_ring1_ui_feature_seam, check_ring1_ui_source_seam,
    is_ui_widget_segment, ring0_ui_modules,
};

fn resolved_metadata() -> Metadata {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap();
    MetadataCommand::new()
        .manifest_path(root.join("Cargo.toml"))
        .exec()
        .unwrap()
}

#[test]
fn workspace_ring0_boundaries_hold() {
    let meta = resolved_metadata();
    assert_eq!(check_ring0_dependencies(&meta), Vec::new());
    assert_eq!(check_ring1_ui_feature_seam(&meta), Vec::new());
    assert_eq!(check_ring1_ui_source_seam(&meta).unwrap(), Vec::new());
}

#[test]
fn ui_module_scanner_detects_ring0_ui_files_and_inline_mods() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for schema in NORN_IR_SCHEMA_WIDGET_MODULES {
        let p = root.join(schema);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, "pub struct Schema;\n").unwrap();
    }
    let core = RING0_CORE_CRATES.first().copied().unwrap();
    let src = root.join("crates").join(core).join("src");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::write(src.join("ui_panel.rs"), "pub fn f() {}\n").unwrap();
    std::fs::write(
        src.join("lib.rs"),
        "pub mod ui_panel;\npub mod widget_inline {}\n",
    )
    .unwrap();

    assert!(is_ui_widget_segment("ui"));
    assert!(is_ui_widget_segment("ui_panel"));
    assert!(is_ui_widget_segment("my_widget"));
    assert!(!is_ui_widget_segment("build"));

    let found = ring0_ui_modules(root).unwrap();
    let expected = BTreeSet::from([
        format!("crates/{core}/src/ui_panel.rs"),
        format!("crates/{core}/src/lib.rs::mod widget_inline"),
    ]);
    assert_eq!(found, expected);
    let violations = check_ring0_ui_modules(&found);
    assert_eq!(
        rules_of(&violations),
        vec!["ring0-ui-module", "ring0-ui-module"]
    );
}
