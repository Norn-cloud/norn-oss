#![doc = " Minimal JSON Schema description for `norn test --schema`."]

#[doc = " Emit the scenario JSON schema document."]
pub(super) fn scenario_json_schema() -> String {
    serde_json::json!({
        "$schema": "https://json-schema.org/draft/2020-12/schema",
        "title": "Norn Scenario",
        "type": "object",
        "required": ["name", "steps"],
        "properties": {
            "name": { "type": "string" },
            "org": { "type": "string" },
            "env": { "type": "string" },
            "clockMs": { "type": "integer", "minimum": 0 },
            "steps": { "type": "array", "items": { "type": "object" } }
        }
    })
    .to_string()
}
