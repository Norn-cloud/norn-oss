use std::{fs, path::Path};

use norn_canonical::HashProfile;

pub(crate) fn canonical_hash(bytes: &[u8]) -> String {
    HashProfile::Norn1
        .hash_json(bytes)
        .expect("JSON should canonicalize")
}

pub(crate) fn payload_json(source: &str) -> serde_json::Value {
    let envelope: serde_json::Value = serde_json::from_str(source).expect("fixture should parse");
    envelope
        .get("payload")
        .cloned()
        .expect("fixture should contain a payload")
}

/// Decode a payload into its typed root and assert the canonical JSON is
/// unchanged by the typed round-trip.
pub(crate) fn assert_typed_roundtrip<T>(name: &str, payload: &serde_json::Value) -> T
where
    T: serde::de::DeserializeOwned + serde::Serialize,
{
    let typed: T = serde_json::from_value(payload.clone())
        .unwrap_or_else(|error| panic!("{name} should decode into its typed root: {error}"));
    let reencoded = serde_json::to_vec(&typed).expect("typed root should encode");
    let source = serde_json::to_vec(payload).expect("payload should encode");
    assert_eq!(
        canonical_hash(&reencoded),
        canonical_hash(&source),
        "{name} canonical JSON changed after typed round-trip"
    );
    typed
}

const UPDATE_SCHEMAS_ENV: &str = "NORN_IR_UPDATE_PAYLOAD_SCHEMAS";

#[expect(
    clippy::print_stdout,
    reason = "CI schema output when artifact storage is full"
)]
#[track_caller]
pub(crate) fn assert_schemas_current<const N: usize>(
    cases: [(&str, schemars::Schema); N],
    test: &str,
) {
    let schema_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("schema");
    let update = std::env::var_os(UPDATE_SCHEMAS_ENV).is_some();
    if update {
        fs::create_dir_all(&schema_dir).expect("schema directory should be creatable");
    }
    let mut stale = Vec::new();
    for (filename, schema) in cases {
        let path = schema_dir.join(filename);
        let rendered = format!(
            "{}\n",
            serde_json::to_string_pretty(&schema).expect("schema should serialize")
        );
        let previous = fs::read_to_string(&path).ok();
        if update {
            if previous.as_deref() != Some(&rendered) {
                println!("---BEGIN {filename}---\n{rendered}---END {filename}---");
            }
            fs::write(&path, &rendered).expect("schema should write");
        }
        let checked_in: Option<serde_json::Value> = if update {
            fs::read_to_string(&path).ok()
        } else {
            previous
        }
        .and_then(|text| serde_json::from_str(&text).ok());
        let current: serde_json::Value =
            serde_json::from_str(&rendered).expect("schema should parse");
        if checked_in.as_ref() != Some(&current) {
            stale.push(format!(
                "---BEGIN {filename}---\n{rendered}---END {filename}---"
            ));
        }
    }
    assert!(
        stale.is_empty(),
        "missing or stale schemas; regenerate with {UPDATE_SCHEMAS_ENV}=1 cargo test -p norn-ir --test suites {test}\n{}",
        stale.join("\n")
    );
}
