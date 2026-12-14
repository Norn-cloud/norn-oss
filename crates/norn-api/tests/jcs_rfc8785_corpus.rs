use hegel::generators as gs;
use norn_api::jcs::{canonicalize, canonicalize_text};
use serde_json::{Map, Value, json};

#[hegel::test(crate::hegel_cases(128))]
fn canonical_text_round_trips_and_orders_members_by_utf16(tc: hegel::TestCase) {
    let key = gs::from_regex("[a-zA-Z0-9\u{e9}\u{fb33}\u{1f600}]{0,4}");
    let value = crate::ints::<i64>(-9_007_199_254_740_992, 9_007_199_254_740_992);
    let members = tc.draw(gs::vecs(hegel::tuples!(key, value)).max_size(6));
    let object: Map<String, Value> = members.iter().map(|(k, v)| (k.clone(), json!(v))).collect();
    let document = Value::Object(object.clone());
    let text = canonicalize(&document).expect("finite members");
    assert_eq!(serde_json::from_str::<Value>(&text).ok(), Some(document));
    assert_eq!(canonicalize_text(&text), Ok(text.clone()));
    assert!(!text.contains(char::is_whitespace), "{text}");
    let mut keys: Vec<&String> = object.keys().collect();
    keys.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
    let at = |k: &String| text.find(&format!("\"{k}\":")).expect("member written");
    assert!(
        keys.windows(2).all(|pair| at(pair[0]) < at(pair[1])),
        "{text}"
    );
}
