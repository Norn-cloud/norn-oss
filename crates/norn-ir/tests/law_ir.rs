#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    missing_docs,
    reason = "golden contract tests"
)]
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use norn_ir::LawIR;
use norn_ir::canonical::{HashProfile, canonical_json_of, canonicalize_json, parse_json_verbatim};
use serde_json::Value;

type Pins = BTreeMap<String, String>;

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct PinTransition {
    path: String,
    pointer: String,
    old: String,
    new: String,
}

fn split_key(key: &str) -> Option<(&str, bool)> {
    let (p, ptr) = key.split_once('#')?;
    let p_ok = !p.is_empty()
        && !p.contains(['#', '\\'])
        && p.split('/').all(|s| !s.is_empty() && s != "." && s != "..");
    let tilde_ok = ptr.split('~').skip(1).all(|s| s.starts_with(['0', '1']));
    let ptr_ok = ptr.is_empty() || (ptr.starts_with('/') && !ptr.contains('#') && tilde_ok);
    let refusal = p == "fixtures/refusal" || p.starts_with("fixtures/refusal/");
    (p_ok && ptr_ok).then_some((p, refusal))
}

fn is_sha256(d: &str) -> bool {
    let hex = |b: u8| b.is_ascii_hexdigit() && !b.is_ascii_uppercase();
    d.strip_prefix("sha256:")
        .is_some_and(|h| h.len() == 64 && h.bytes().all(hex))
}

fn parse_pins(text: &str) -> Result<Pins, String> {
    parse_json_verbatim(text).map_err(|e| e.to_string())?;
    let m: Pins = serde_json::from_str(text).map_err(|e| e.to_string())?;
    let ok = m
        .iter()
        .all(|(k, d)| split_key(k).is_some() && is_sha256(d));
    ok.then_some(m).ok_or_else(|| "invalid pin map".into())
}

fn verify_transitions(golden: &Pins, actual: &Pins, manifest: &str) -> Result<(), String> {
    parse_json_verbatim(manifest).map_err(|e| e.to_string())?;
    let items: Vec<PinTransition> = serde_json::from_str(manifest).map_err(|e| e.to_string())?;
    if items.is_empty() || !golden.keys().eq(actual.keys()) {
        return Err("empty transition manifest or pin key inventory changed".into());
    }
    let mut reviewed = BTreeMap::new();
    for t in items {
        let key = format!("{}#{}", t.path, t.pointer);
        let ok = split_key(&key).is_some_and(|(_, r)| !r)
            && is_sha256(&t.old)
            && is_sha256(&t.new)
            && t.old != t.new;
        if !ok || reviewed.insert(key.clone(), (t.old, t.new)).is_some() {
            return Err(format!("invalid/protected/duplicate transition: {key}"));
        }
    }
    let mut changed = BTreeMap::new();
    for (k, old) in golden.iter().filter(|(k, old)| &actual[*k] != *old) {
        if split_key(k).is_none_or(|(_, r)| r) {
            return Err(format!("refusal drift: {k}"));
        }
        changed.insert(k.clone(), (old.clone(), actual[k].clone()));
    }
    (reviewed == changed)
        .then_some(())
        .ok_or_else(|| format!("mismatch: {reviewed:?} != {changed:?}"))
}

fn walk_laws(v: &Value, ptr: &str, rel: &str, out: &mut BTreeMap<String, Value>) {
    if let Value::Object(map) = v {
        let req = "lawVersion id subject scope modality response";
        if req.split(' ').all(|k| map.contains_key(k)) {
            assert!(out.insert(format!("{rel}#{ptr}"), v.clone()).is_none());
        }
        for (k, c) in map {
            let esc = k.replace('~', "~0").replace('/', "~1");
            walk_laws(c, &format!("{ptr}/{esc}"), rel, out);
        }
    } else if let Value::Array(xs) = v {
        for (i, c) in xs.iter().enumerate() {
            walk_laws(c, &format!("{ptr}/{i}"), rel, out);
        }
    }
}

fn repo_laws(root: &Path) -> BTreeMap<String, Value> {
    let mut stack = vec![root.join("registry"), root.join("fixtures")];
    let (mut seen, mut out) = (BTreeSet::new(), BTreeMap::new());
    while let Some(dir) = stack.pop() {
        let rd = std::fs::read_dir(dir).expect("dir");
        let mut es: Vec<_> = rd.map(|e| e.expect("e").path()).collect();
        es.sort();
        for p in es {
            if p.is_dir() {
                stack.push(p);
            } else if p.extension().is_some_and(|e| e == "json") {
                let rel = p.strip_prefix(root).expect("r");
                let rel = rel.to_string_lossy().replace('\\', "/");
                assert!(seen.insert(rel.clone()), "duplicate path: {rel}");
                let text = std::fs::read_to_string(&p).expect("read");
                if let Ok(v) = serde_json::from_str(&text) {
                    walk_laws(&v, "", &rel, &mut out);
                }
            }
        }
    }
    out
}

fn has_retired_text(v: &Value) -> bool {
    let s = |x: &Value, k: &str| x.get(k).is_some_and(Value::is_string);
    let ex = v.get("exceptions").and_then(Value::as_array);
    let pred = v.pointer("/response/kind").and_then(Value::as_str) == Some("predicate");
    let expr = pred
        && v.pointer("/response/expression")
            .is_some_and(Value::is_string);
    s(v, "condition") || expr || ex.is_some_and(|xs| xs.iter().any(|i| s(i, "condition")))
}

/// Validates repository law pins without writing by default. Reviewed updates require
/// `NORN_LAW_PIN_TRANSITIONS=<path>` to a JSON array of `{path, pointer, old, new}` matching
/// the exact changed active set; `NORN_UPDATE_LAW_PINS` is refused.
#[test]
fn every_repository_law_keeps_its_canonical_bytes_and_pin() {
    assert_oracle(Path::new(env!("CARGO_MANIFEST_DIR")));
}

fn assert_oracle(base: &Path) {
    assert!(std::env::var_os("NORN_UPDATE_LAW_PINS").is_none());
    let golden_path = base.join("tests/golden/law-pins.json");
    let golden = parse_pins(&std::fs::read_to_string(&golden_path).expect("pins")).expect("valid");
    let hash_of = |b: &[u8]| format!("sha256:{}", HashProfile::Norn1.hash_canonical_bytes(b));
    let mut pins = Pins::new();
    for (key, raw) in repo_laws(&base.join("../..")) {
        let (_, refusal) = split_key(&key).expect("key");
        let src = canonicalize_json(serde_json::to_vec(&raw).expect("raw")).expect("canonical");
        let hash = hash_of(&src);
        if has_retired_text(&raw) {
            assert!(serde_json::from_value::<LawIR>(raw).is_err(), "{key}");
            assert!(refusal, "{key}: active law carries retired text");
        } else {
            let law: LawIR = serde_json::from_value(raw).unwrap_or_else(|e| panic!("{key}: {e}"));
            let enc = canonical_json_of(&law).expect("canonical law");
            let rt: LawIR = serde_json::from_slice(&enc).expect("rt");
            assert_eq!((&enc, rt, &hash_of(&enc)), (&src, law, &hash));
        }
        if refusal {
            assert_eq!(golden.get(&key), Some(&hash), "{key}: refusal drifted");
        }
        assert!(pins.insert(key, hash).is_none(), "duplicate law key");
    }
    assert!(pins.len() >= 10 && pins.keys().eq(golden.keys()));
    if let Some(manifest) = std::env::var_os("NORN_LAW_PIN_TRANSITIONS") {
        assert!(!manifest.is_empty(), "empty transition manifest path");
        let text = std::fs::read_to_string(&manifest).expect("read transition manifest");
        verify_transitions(&golden, &pins, &text).unwrap_or_else(|e| panic!("{e}"));
        let out = format!("{}\n", serde_json::to_string_pretty(&pins).expect("pins"));
        std::fs::write(&golden_path, out).expect("write pins");
        return;
    }
    assert_eq!(pins, golden, "law pins changed without review");
}
