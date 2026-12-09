use serde_json::Value;

const MANIFEST: &str = include_str!("../../../fixtures/v2_conformance/manifest.json");

#[test]
fn conformance_corpus_answers_match_the_manifest() -> Result<(), Box<dyn std::error::Error>> {
    let answer = norn_cell_wasm::conformance_json(MANIFEST)?;
    let (got, manifest): (Value, Value) = (
        serde_json::from_str(&answer)?,
        serde_json::from_str(MANIFEST)?,
    );
    for (section, key, want) in [
        ("parity", "value", "want"),
        ("unsupported", "construct", "construct"),
    ] {
        let rows = manifest
            .get(section)
            .and_then(Value::as_array)
            .ok_or(section)?;
        let answers = got.get(section).and_then(Value::as_array).ok_or(section)?;
        assert_eq!(answers.len(), rows.len(), "{section}");
        for (row, answer) in rows.iter().zip(answers) {
            assert_eq!(
                answer.get(key),
                row.get(want),
                "{section}: {:?}",
                row.get("source")
            );
        }
    }
    if let Some(dir) = std::env::var_os("NORN_CELL_WASM_PARITY_OUT").map(std::path::PathBuf::from) {
        std::fs::create_dir_all(&dir)?;
        std::fs::write(dir.join("conformance.json"), answer)?;
    }
    Ok(())
}
