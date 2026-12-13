use norn_canonical::HashProfile;
use serde_json::Value;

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

pub(crate) fn reordered_json(value: &Value, seed: u64) -> String {
    match value {
        Value::Object(map) => {
            let mut members: Vec<_> = map.iter().collect();
            members.sort_by_key(|(key, _)| {
                key.bytes()
                    .fold(seed, |hash, byte| hash.rotate_left(7) ^ u64::from(byte))
            });
            let members: Vec<String> = members
                .iter()
                .map(|(key, item)| {
                    format!(
                        "{}:{}",
                        Value::from(key.as_str()),
                        reordered_json(item, seed)
                    )
                })
                .collect();
            format!("{{{}}}", members.join(","))
        }
        Value::Array(items) => {
            let items: Vec<String> = items
                .iter()
                .map(|item| reordered_json(item, seed))
                .collect();
            format!("[{}]", items.join(","))
        }
        other => other.to_string(),
    }
}

pub(crate) fn respaced_json(text: &str, gaps: &[String]) -> String {
    let (mut out, mut quoted, mut escaped) = (String::new(), false, false);
    let mut gaps = gaps.iter().cycle();
    for c in text.chars() {
        out.push(c);
        if quoted {
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else {
                quoted = c != '"';
            }
        } else if c == '"' {
            quoted = true;
        } else if "{}[],:".contains(c) {
            out.push_str(gaps.next().map_or("", String::as_str));
        }
    }
    out
}
