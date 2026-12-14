use norn_ir::JsonValue;
use norn_projections::tool_manifest::{Domains, TOOL_EXTENSION, ToolManifest, route_tool};
use norn_testkit::hegel::{Hegel, Settings, generators as gs};
use serde_json::{Value, json};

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
    Hegel::new(|tc| {
        let index = |max: usize| tc.draw(gs::integers::<usize>().max_value(max));
        let location = ["path", "local", "query", "body"][index(3)];
        let scope = [None, Some("orgId"), Some("environmentId")][index(2)];
        let mut tool = declared(&bound());
        tool["arguments"][1] = json!({"name": "id", "in": location});
        if let Some(scope) = scope {
            tool["inputSchema"]["properties"][scope] = json!({"type": "string"});
            let args = tool["arguments"].as_array_mut().expect("array");
            args.push(json!({"name": scope, "in": "query"}));
        }
        let mut doc = document(&tool);
        let op = &mut doc["/v1/objects/{type}/{id}"];
        if location == "query" {
            let ps = op["get"]["parameters"].as_array_mut().expect("array");
            ps.push(json!({"in": "query", "name": "id"}));
        } else if location == "body" {
            let mut post = op["get"].take();
            post["requestBody"] = json!({"content": {"application/json": {"schema": {"type": "object"}}}});
            *op = json!({"post": post});
        }
        let raw: JsonValue = serde_json::from_value(doc).expect("JSON");
        let refusal = match (scope, location) {
            (Some(_), _) => "the scope parameters (orgId, environmentId) are the caller's",
            (None, "path") => "",
            (None, _) => "path segment id has no argument in the path",
        };
        let manifest = match ToolManifest::from_openapi_paths(&raw) {
            Err(error) => return assert!(!refusal.is_empty() && error.to_string().contains(refusal)),
            Ok(manifest) => manifest,
        };
        assert_eq!(refusal, "");
        let tool = manifest.tool("norn_get_object").expect("declared");
        let types: Vec<String> = (0..index(3)).map(|_| format!("ns{}.Type{}", index(9), index(9))).collect();
        let projected = serde_json::to_value(route_tool(tool, &dom(&types))).expect("JSON");
        assert_eq!((&projected["name"], &projected["title"]), (&json!("norn_get_object"), &json!("Read a record")));
        assert_eq!(projected["annotations"]["readOnlyHint"], true);
        assert!(projected.get("_meta").is_none() && projected.get("outputSchema").is_none());
        let exp = if types.is_empty() {
            json!({"type": "string", "description": "An object type from norn_catalog."})
        } else {
            json!({"type": "string", "enum": types, "description": "An object type this workspace declares."})
        };
        assert_eq!(projected["inputSchema"]["properties"]["type"], exp);
    })
    .settings(Settings::new().test_cases(128))
    .run();
}
