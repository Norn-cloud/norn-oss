//! TOOL-MANIFEST-1: a route-backed tool is read from its `OpenAPI`
//! operation, and a declaration that does not fit the operation is refused.
use norn_ir::JsonValue;
use norn_projections::tool_manifest::{Domains, TOOL_EXTENSION, ToolManifest, route_tool};
use serde_json::{Value, json};

fn paths(value: &Value) -> Result<JsonValue, serde_json::Error> {
    serde_json::from_value(value.clone())
}
fn manifest_err(doc: &Value) -> String {
    let Ok(p) = paths(doc) else {
        return "invalid JSON".into();
    };
    match ToolManifest::from_openapi_paths(&p) {
        Err(err) => err.to_string(),
        Ok(_) => "unexpectedly admitted".into(),
    }
}
fn declared(arguments: &Value) -> Value {
    json!({"name": "norn_get_object", "title": "Read a record", "description": "One record by type and id.", "inputSchema": {"type": "object", "additionalProperties": false, "required": ["type", "id"], "properties": {"type": {"x-norn-domain": "objectType"}, "id": {"type": "string"}, "detail": {"type": "string"}}}, "annotations": {"readOnlyHint": true, "destructiveHint": false, "idempotentHint": true, "openWorldHint": false}, "view": "records", "offered": "always", "arguments": arguments})
}
fn document(tool: &Value) -> Value {
    json!({"/v1/objects/{type}/{id}": {"get": {"operationId": "get_object", "parameters": [{"in": "query", "name": "orgId"}, {"in": "query", "name": "environmentId"}, {"in": "path", "name": "type"}, {"in": "path", "name": "id"}], TOOL_EXTENSION: tool}}, "/v1/inbox": {"get": {"operationId": "get_inbox"}}})
}
fn bound() -> Value {
    json!([{"name": "type", "in": "path"}, {"name": "id", "in": "path"}, {"name": "detail", "in": "local"}])
}
#[test]
fn the_projection_binds_each_domain_to_the_callers_workspace() {
    let manifest =
        ToolManifest::from_openapi_paths(&paths(&document(&declared(&bound()))).expect("JSON"))
            .expect("fits");
    let tool = manifest.tool("norn_get_object").expect("declared");
    let types = vec!["demo.Batch".to_owned()];
    let domains = |object_types: &'static [String]| Domains {
        object_types,
        questions: &[],
    };
    let projected = serde_json::to_value(route_tool(
        tool,
        &Domains {
            object_types: &types,
            questions: &[],
        },
    ))
    .expect("JSON");
    assert_eq!(
        (&projected["name"], &projected["title"]),
        (&json!("norn_get_object"), &json!("Read a record"))
    );
    assert_eq!(
        projected["inputSchema"]["properties"]["type"],
        json!({"type": "string", "enum": ["demo.Batch"], "description": "An object type this workspace declares."})
    );
    assert_eq!(projected["annotations"]["readOnlyHint"], true);
    assert!(projected.get("_meta").is_none() && projected.get("outputSchema").is_none());
    let open = serde_json::to_value(route_tool(tool, &domains(&[]))).expect("JSON");
    assert_eq!(
        open["inputSchema"]["properties"]["type"],
        json!({"type": "string", "description": "An object type from norn_catalog."})
    );
}

#[test]
fn a_path_segment_bound_outside_the_path_is_refused() {
    for location in ["local", "query", "body"] {
        let mut arguments = bound();
        arguments[1] = json!({"name": "id", "in": location});
        let mut doc = document(&declared(&arguments));
        let op = &mut doc["/v1/objects/{type}/{id}"];
        match location {
            "query" => op["get"]["parameters"]
                .as_array_mut()
                .expect("array")
                .push(json!({"in": "query", "name": "id"})),
            "body" => {
                let mut post = op["get"].take();
                post["requestBody"] =
                    json!({"content": {"application/json": {"schema": {"type": "object"}}}});
                *op = json!({"post": post});
            }
            _ => {}
        }
        assert!(manifest_err(&doc).contains("path segment id has no argument in the path"));
    }
}

#[test]
fn a_scope_parameter_is_never_a_tool_argument() {
    for scope in ["orgId", "environmentId"] {
        let mut tool = declared(&bound());
        tool["inputSchema"]["properties"][scope] = json!({"type": "string"});
        tool["arguments"]
            .as_array_mut()
            .expect("array")
            .push(json!({"name": scope, "in": "query"}));
        assert!(manifest_err(&document(&tool)).contains("scope parameters"));
    }
}
