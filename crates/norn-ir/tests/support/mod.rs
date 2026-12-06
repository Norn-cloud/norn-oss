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
