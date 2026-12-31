use norn_ir::{JsonObject, JsonValue, McpTool, McpToolAnnotations};

pub const CHECK_ANSWERABLE_TOOL_NAME: &str = "norn_check_answerable";

#[must_use]
pub fn check_answerable_tool() -> McpTool {
    static CACHED: std::sync::OnceLock<McpTool> = std::sync::OnceLock::new();
    CACHED.get_or_init(build_check_answerable_tool).clone()
}

fn build_check_answerable_tool() -> McpTool {
    McpTool {
        name: CHECK_ANSWERABLE_TOOL_NAME.to_owned(),
        display: norn_ir::action::ToolDisplay {
            title: Some("Check epistemic answerability".to_owned()),
            description: Some(
                "Pre-flight coverage and epistemic-answerability grader over object types, metrics, dimensions, LCWA/OWA closure modes, PRIVACY-4 markings (server-filled clearance from the authenticated principal), and currency/unit compatibility."
                    .to_owned(),
            ),
        },
        input_schema: check_answerable_input_schema(),
        output_schema: Some(check_answerable_output_schema()),
        annotations: Some(McpToolAnnotations {
            title: None,
            effects: norn_ir::action::ToolEffectHints {
                read_only_hint: Some(true),
                destructive_hint: Some(false),
                idempotent_hint: Some(true),
            },
            open_world_hint: Some(false),
        }),
        meta: None,
    }
}

fn check_answerable_input_schema() -> JsonObject {
    let string_array = |description: &str| {
        JsonValue::Object(JsonObject::from([
            ("type".to_owned(), JsonValue::String("array".to_owned())),
            (
                "description".to_owned(),
                JsonValue::String(description.to_owned()),
            ),
            (
                "items".to_owned(),
                JsonValue::Object(JsonObject::from([(
                    "type".to_owned(),
                    JsonValue::String("string".to_owned()),
                )])),
            ),
        ]))
    };

    let input_properties = JsonObject::from([
        (
            "objectTypes".to_owned(),
            string_array("Requested object type names from the effective catalog."),
        ),
        (
            "rowCounts".to_owned(),
            JsonValue::Object(JsonObject::from([
                ("type".to_owned(), JsonValue::String("object".to_owned())),
                ("additionalProperties".to_owned(), JsonValue::Object(JsonObject::from([
                    ("type".to_owned(), JsonValue::String("string".to_owned())),
                ]))),
                ("description".to_owned(), JsonValue::String("Map metric IDs to required row types. Each entry requests a direct row count. Property counts, distinct values and derived proxies cannot establish row identity. Filters and time coverage require separate checks.".to_owned())),
            ])),
        ),
        (
            "metrics".to_owned(),
            string_array("Requested metric identifiers from declared metric definitions."),
        ),
        (
            "dimensions".to_owned(),
            string_array(
                "Requested grouping dimensions (property, link.property, or ObjectType.property); grouping by a currency or unit source satisfies unit partitioning.",
            ),
        ),
        (
            "equalityFilters".to_owned(),
            string_array(
                "Dimensions pinned to a single exact value via equality (=); satisfies currency/unit partitioning and is checked for existence, markings, and closure.",
            ),
        ),
        (
            "filterDimensions".to_owned(),
            string_array(
                "Dimensions referenced in non-equality filters (!=, IN, ranges); checked for existence, markings, and closure without satisfying currency/unit partitioning.",
            ),
        ),
        (
            "requireClosedWorld".to_owned(),
            JsonValue::Object(JsonObject::from([
                ("type".to_owned(), JsonValue::String("boolean".to_owned())),
                ("default".to_owned(), JsonValue::Bool(true)),
                (
                    "description".to_owned(),
                    JsonValue::String(
                        "When true, open/stale LCWA slices and unresolved OWA contradictions block answerability."
                            .to_owned(),
                    ),
                ),
            ])),
        ),
    ]);

    JsonObject::from([
        ("type".to_owned(), JsonValue::String("object".to_owned())),
        ("additionalProperties".to_owned(), JsonValue::Bool(false)),
        ("properties".to_owned(), JsonValue::Object(input_properties)),
    ])
}

fn check_answerable_output_schema() -> JsonObject {
    let object_array = || {
        JsonValue::Object(JsonObject::from([
            ("type".to_owned(), JsonValue::String("array".to_owned())),
            (
                "items".to_owned(),
                JsonValue::Object(JsonObject::from([(
                    "type".to_owned(),
                    JsonValue::String("object".to_owned()),
                )])),
            ),
        ]))
    };

    let output_properties = JsonObject::from([
        (
            "format".to_owned(),
            JsonValue::Object(JsonObject::from([
                ("type".to_owned(), JsonValue::String("string".to_owned())),
                (
                    "const".to_owned(),
                    JsonValue::String("norn-checker/answerable@1".to_owned()),
                ),
            ])),
        ),
        (
            "answerable".to_owned(),
            JsonValue::Object(JsonObject::from([(
                "type".to_owned(),
                JsonValue::String("boolean".to_owned()),
            )])),
        ),
        (
            "coverageBps".to_owned(),
            JsonValue::Object(JsonObject::from([
                ("type".to_owned(), JsonValue::String("integer".to_owned())),
                ("minimum".to_owned(), JsonValue::Number(0.0)),
                ("maximum".to_owned(), JsonValue::Number(10_000.0)),
            ])),
        ),
        ("resolved".to_owned(), object_array()),
        ("blockers".to_owned(), object_array()),
    ]);

    JsonObject::from([
        ("type".to_owned(), JsonValue::String("object".to_owned())),
        (
            "required".to_owned(),
            JsonValue::Array(vec![
                JsonValue::String("format".to_owned()),
                JsonValue::String("answerable".to_owned()),
                JsonValue::String("coverageBps".to_owned()),
                JsonValue::String("resolved".to_owned()),
                JsonValue::String("blockers".to_owned()),
            ]),
        ),
        (
            "properties".to_owned(),
            JsonValue::Object(output_properties),
        ),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn check_answerable_tool_is_read_only_closed_and_well_formed() {
        let tool = check_answerable_tool();
        assert_eq!(tool.name, CHECK_ANSWERABLE_TOOL_NAME);
        assert_eq!(
            tool.display.title.as_deref(),
            Some("Check epistemic answerability")
        );
        assert!(tool.display.description.is_some());
        assert_eq!(
            tool.input_schema.get("type").and_then(JsonValue::as_string),
            Some("object")
        );
        assert_eq!(
            tool.input_schema.get("additionalProperties"),
            Some(&JsonValue::Bool(false))
        );
        let props = tool
            .input_schema
            .get("properties")
            .and_then(JsonValue::as_object)
            .expect("input properties");
        for expected in [
            "objectTypes",
            "metrics",
            "rowCounts",
            "dimensions",
            "equalityFilters",
            "filterDimensions",
            "requireClosedWorld",
        ] {
            assert!(
                props.contains_key(expected),
                "missing input property {expected}"
            );
        }
        assert!(
            !props.contains_key("callerClearance"),
            "callerClearance must be server-filled, never caller-supplied"
        );

        let output = tool.output_schema.as_ref().expect("output schema");
        let out_props = output
            .get("properties")
            .and_then(JsonValue::as_object)
            .expect("output properties");
        for expected in [
            "format",
            "answerable",
            "coverageBps",
            "resolved",
            "blockers",
        ] {
            assert!(
                out_props.contains_key(expected),
                "missing output property {expected}"
            );
        }
        assert_eq!(
            out_props
                .get("format")
                .and_then(JsonValue::as_object)
                .and_then(|schema| schema.get("const"))
                .and_then(JsonValue::as_string),
            Some("norn-checker/answerable@1")
        );
        let required = output
            .get("required")
            .and_then(JsonValue::as_array)
            .expect("required output fields");
        assert!(
            required
                .iter()
                .any(|item| item.as_string() == Some("format")),
            "format must be required in output schema"
        );

        let annotations = tool.annotations.expect("annotations");
        assert_eq!(annotations.effects.read_only_hint, Some(true));
        assert_eq!(annotations.effects.destructive_hint, Some(false));
        assert_eq!(annotations.effects.idempotent_hint, Some(true));
        assert_eq!(annotations.open_world_hint, Some(false));
        assert!(tool.meta.is_none());
    }
}
