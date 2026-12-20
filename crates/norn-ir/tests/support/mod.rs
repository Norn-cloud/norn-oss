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

fn schema_diff(old: Option<&Value>, new: &Value, path: &str, changes: &mut Vec<String>) {
    if old == Some(new) {
        return;
    }
    if let (Some(Value::Object(before)), Value::Object(after)) = (old, new) {
        for key in before.keys().filter(|key| !after.contains_key(*key)) {
            changes.push(format!("- {path}/{key}"));
        }
        for (key, value) in after {
            schema_diff(before.get(key), value, &format!("{path}/{key}"), changes);
        }
    } else {
        changes.push(format!("+ {path} {new}"));
    }
}

const UPDATE_SCHEMAS_ENV: &str = "NORN_IR_UPDATE_PAYLOAD_SCHEMAS";

#[track_caller]
pub(crate) fn assert_oracle<S: serde::Serialize, const N: usize>(
    cases: [(&str, S); N],
    test: &str,
) {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("schema");
    let update = std::env::var_os(UPDATE_SCHEMAS_ENV).is_some();
    let mut stale = Vec::new();
    for (name, schema) in cases {
        let path = dir.join(name);
        let rendered = norn_canonical::canonical_json_pretty_of(&schema).expect("canonical");
        if update {
            std::fs::write(&path, &rendered).expect("write");
        }
        let checked = std::fs::read_to_string(&path).unwrap_or_default();
        if checked != rendered {
            use sha2::{Digest, Sha256};
            stale.push(format!(
                "{name} generated {:x}",
                Sha256::digest(rendered.as_bytes())
            ));
            let old = serde_json::from_str(&checked).ok();
            let new = serde_json::from_str(&rendered).expect("generated schema");
            schema_diff(old.as_ref(), &new, "", &mut stale);
        }
    }
    assert!(
        stale.is_empty(),
        "stale schemas\n{}\n{UPDATE_SCHEMAS_ENV}=1 cargo test -p norn-ir --test suites {test}",
        stale.join("\n")
    );
}
