#![allow(clippy::expect_used, reason = "integration tests")]
#![allow(clippy::indexing_slicing, missing_docs, reason = "integration tests")]
#![doc = " Declared lifecycle → Mermaid state diagram tests."]

use serde_json::json;

#[test]
fn duplicate_states_are_deduplicated_and_front_matter_strips_newlines() {
    let lifecycle = serde_json::from_value(json!({
        "property": "status", "initial": ["open"], "terminal": ["closed"],
        "transitions": [{ "id": "close", "from": ["open"], "to": "closed" }]
    }))
    .expect("decodes");
    super::check_property(1..=16, |count| {
        let mut states = vec!["open"; count];
        states.push("closed");
        let title = format!("acme.Order{}---\nmalicious: true", "\n".repeat(count));
        let diagram = norn_projections::lifecycle_diagram(&title, &states, &lifecycle);
        assert_eq!(diagram.mermaid.matches("state \"open\"").count(), 1);
        let header = diagram.mermaid.split("---").nth(1).expect("fm");
        assert!(!header.trim().contains('\n'));
    });
}
