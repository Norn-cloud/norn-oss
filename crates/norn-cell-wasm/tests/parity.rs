#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    missing_docs,
    reason = "integration-test crate"
)]

use serde_json::Value;

const MANIFEST: &str = include_str!("../../../fixtures/v2_conformance/manifest.json");

#[test]
fn conformance_corpus_answers_match_the_manifest() {
    let answer = norn_cell_wasm::conformance_json(MANIFEST).expect("conformance");
    let (got, manifest): (Value, Value) = (
        serde_json::from_str(&answer).expect("answer"),
        serde_json::from_str(MANIFEST).expect("manifest"),
    );
    for (section, key, want) in [
        ("parity", "value", "want"),
        ("unsupported", "construct", "construct"),
    ] {
        let rows = manifest[section].as_array().expect("rows");
        assert_eq!(
            got[section].as_array().expect("answers").len(),
            rows.len(),
            "{section}"
        );
        for (row, answer) in rows.iter().zip(got[section].as_array().expect("answers")) {
            assert_eq!(answer[key], row[want], "{section}: {}", row["source"]);
        }
    }
    if let Some(dir) = std::env::var_os("NORN_CELL_WASM_PARITY_OUT").map(std::path::PathBuf::from) {
        std::fs::create_dir_all(&dir).expect("out dir");
        std::fs::write(dir.join("conformance.json"), answer).expect("write");
    }
}
