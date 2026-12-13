use norn_canonical::HashProfile;
use serde_json::Value;

pub(crate) fn canonical_hash(bytes: &[u8]) -> String {
    HashProfile::Norn1.hash_json(bytes).expect("canonicalize")
}

pub(crate) fn payload_json(source: &str) -> Value {
    let env: Value = serde_json::from_str(source).expect("fixture");
    env.get("payload").cloned().expect("payload")
}

pub(crate) fn assert_typed_roundtrip<T>(name: &str, payload: &Value) -> T
where
    T: serde::de::DeserializeOwned + serde::Serialize,
{
    let typed: T =
        serde_json::from_value(payload.clone()).unwrap_or_else(|e| panic!("{name}: {e}"));
    let reencoded = serde_json::to_vec(&typed).expect("encode");
    let source = serde_json::to_vec(payload).expect("encode");
    assert_eq!(
        canonical_hash(&reencoded),
        canonical_hash(&source),
        "{name}"
    );
    typed
}

pub(crate) fn reordered_json(value: &Value, seed: u64) -> String {
    match value {
        Value::Object(map) => {
            let mut members: Vec<_> = map.iter().collect();
            members
                .sort_by_key(|(k, _)| k.bytes().fold(seed, |h, b| h.rotate_left(7) ^ u64::from(b)));
            let parts: Vec<_> = members
                .iter()
                .map(|(k, v)| format!("{}:{}", Value::from(k.as_str()), reordered_json(v, seed)))
                .collect();
            format!("{{{}}}", parts.join(","))
        }
        Value::Array(items) => {
            let parts: Vec<_> = items.iter().map(|i| reordered_json(i, seed)).collect();
            format!("[{}]", parts.join(","))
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
            (quoted, escaped) = if escaped {
                (true, false)
            } else {
                (c != '"', c == '\\')
            };
        } else if c == '"' {
            quoted = true;
        } else if "{}[],:".contains(c) {
            out.push_str(gaps.next().map_or("", String::as_str));
        }
    }
    out
}

const UPDATE_SCHEMAS_ENV: &str = "NORN_IR_UPDATE_PAYLOAD_SCHEMAS";

#[track_caller]
pub(crate) fn assert_schemas_current<S: serde::Serialize, const N: usize>(
    cases: [(&str, S); N],
    test: &str,
) {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("schema");
    let update = std::env::var_os(UPDATE_SCHEMAS_ENV).is_some();
    let mut stale = Vec::new();
    for (name, schema) in cases {
        let path = dir.join(name);
        if update {
            let s = serde_json::to_string_pretty(&schema).expect("serialize");
            std::fs::write(&path, format!("{s}\n")).expect("write");
        }
        let generated = norn_canonical::canonical_json_of(&schema).expect("canonical");
        let cur = std::fs::read(&path)
            .ok()
            .and_then(|b| norn_canonical::canonicalize_json(b).ok());
        if cur.as_deref() != Some(generated.as_slice()) {
            stale.push(name);
        }
    }
    assert!(
        stale.is_empty(),
        "stale {stale:?}; {UPDATE_SCHEMAS_ENV}=1 cargo test -p norn-ir --test suites {test}"
    );
}
