//! TOOL-MANIFEST-1: a route-backed tool is read from its `OpenAPI`
//! operation, and a declaration that does not fit the operation is refused.
use norn_ir::JsonValue;
use norn_projections::tool_manifest::{Domains, TOOL_EXTENSION, ToolManifest, route_tool};
use serde_json::{Value, json};

fn manifest_err(doc: &Value) -> String {
    let Ok(p) = serde_json::from_value::<JsonValue>(doc.clone()) else {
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
fn dom(object_types: &[String]) -> Domains<'_> {
    Domains {
        object_types,
        questions: &[],
    }
}
#[test]
fn the_projection_binds_each_domain_to_the_callers_workspace() {
    crate::check_property(["demo.Batch", "other.Item", "test.Order"], |domain| {
        let raw: JsonValue = serde_json::from_value(document(&declared(&bound()))).expect("JSON");
        let manifest = ToolManifest::from_openapi_paths(&raw).expect("fits");
        let tool = manifest.tool("norn_get_object").expect("declared");
        let types = vec![domain.to_owned()];
        let projected = serde_json::to_value(route_tool(tool, &dom(&types))).expect("JSON");
        assert_eq!(projected["name"], "norn_get_object");
        assert_eq!(projected["title"], "Read a record");
        let ty = &projected["inputSchema"]["properties"]["type"];
        let exp = json!({"type": "string", "enum": [domain], "description": "An object type this workspace declares."});
        assert_eq!(*ty, exp);
        assert_eq!(projected["annotations"]["readOnlyHint"], true);
        assert!(projected.get("_meta").is_none() && projected.get("outputSchema").is_none());
        let open = serde_json::to_value(route_tool(tool, &dom(&[]))).expect("JSON");
        let ty = &open["inputSchema"]["properties"]["type"];
        let exp = json!({"type": "string", "description": "An object type from norn_catalog."});
        assert_eq!(*ty, exp);
    });
}
#[test]
fn a_path_segment_bound_outside_the_path_is_refused() {
    crate::check_property(["local", "query", "body"], |location| {
        let mut arguments = bound();
        arguments[1] = json!({"name": "id", "in": location});
        let mut doc = document(&declared(&arguments));
        let op = &mut doc["/v1/objects/{type}/{id}"];
        match location {
            "query" => {
                let ps = op["get"]["parameters"].as_array_mut().expect("array");
                ps.push(json!({"in": "query", "name": "id"}));
            }
            "body" => {
                let mut post = op["get"].take();
                post["requestBody"] =
                    json!({"content": {"application/json": {"schema": {"type": "object"}}}});
                *op = json!({"post": post});
            }
            _ => {}
        }
        assert!(manifest_err(&doc).contains("path segment id has no argument in the path"));
    });
}
#[test]
fn a_scope_parameter_is_never_a_tool_argument() {
    crate::check_property(["orgId", "environmentId"], |scope| {
        let mut tool = declared(&bound());
        tool["inputSchema"]["properties"][scope] = json!({"type": "string"});
        let args = tool["arguments"].as_array_mut().expect("array");
        args.push(json!({"name": scope, "in": "query"}));
        assert!(manifest_err(&document(&tool)).contains("scope parameters"));
    });
}
