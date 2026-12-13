//! Wire fixtures for checker tests. They preserve omission and explicit null so
//! test cases can exercise both typed admission and malformed input.

use serde_json::{Map, Value, json};

pub(crate) struct Envelope {
    fields: Map<String, Value>,
}

impl Envelope {
    pub(crate) fn draft(id: &str, kind: &str, namespace: &str, name: &str, version: &str) -> Self {
        Self {
            fields: fields([
                ("irVersion", Value::from("0.1")),
                ("artifactId", Value::from(id)),
                ("kind", Value::from(kind)),
                ("namespace", Value::from(namespace)),
                ("name", Value::from(name)),
                ("version", Value::from(version)),
                ("lifecycle", Value::from("draft")),
                ("scope", Value::Object(Map::new())),
                ("dependencies", Value::Array(Vec::new())),
                ("provenance", json!({ "source": "system" })),
            ]),
        }
    }

    pub(crate) fn active(mut self) -> Self {
        self.fields
            .insert("lifecycle".into(), Value::from("active"));
        self
    }

    pub(crate) fn scoped(mut self, scope: Value) -> Self {
        self.fields.insert("scope".into(), scope);
        self
    }

    pub(crate) fn authored(self, path: Option<&str>) -> Self {
        let provenance = match path {
            Some(path) => json!({ "source": "authoring_sdk", "sourcePath": path }),
            None => json!({ "source": "authoring_sdk" }),
        };
        self.provenance(provenance)
    }

    pub(crate) fn provenance(mut self, provenance: Value) -> Self {
        self.fields.insert("provenance".into(), provenance);
        self
    }

    pub(crate) fn depending_on(mut self, dependencies: Value) -> Self {
        self.fields.insert("dependencies".into(), dependencies);
        self
    }

    pub(crate) fn payload(mut self, payload: Value) -> Value {
        self.fields.insert("payload".into(), payload);
        Value::Object(self.fields)
    }
}

pub(crate) fn scope(org: &str, environment: &str) -> Value {
    json!({ "orgId": org, "environmentId": environment })
}

pub(crate) fn demo_scope() -> Value {
    scope("org_demo", "dev")
}

pub(crate) fn dependency(id: &str, kind: &str, version: &str) -> Value {
    json!({ "artifactId": id, "kind": kind, "version": version, "required": true })
}

pub(crate) fn entity(object_type: Value) -> Value {
    object([
        ("entityVersion", Value::from("2.0")),
        ("objectType", object_type),
    ])
}

pub(crate) fn interface(definition: Value) -> Value {
    object([
        ("entityVersion", Value::from("2.0")),
        ("interface", definition),
    ])
}

pub(crate) fn entity_extension(extension: Value) -> Value {
    object([
        ("entityVersion", Value::from("2.0")),
        ("objectTypeExtension", extension),
    ])
}

pub(crate) fn object_type(name: &str, properties: Value) -> Value {
    object([("name", Value::from(name)), ("properties", properties)])
}

pub(crate) fn property(id: &str, property_type: Value) -> Value {
    object([("id", Value::from(id)), ("type", property_type)])
}

pub(crate) fn primitive(kind: &str) -> Value {
    json!({ "kind": kind })
}

pub(crate) fn primitive_property(id: &str, kind: &str) -> Value {
    property(id, primitive(kind))
}

const COMPUTED_PROGRAMS: &str =
    include_str!("../../../../fixtures/ir/entity-v2/test-computed-programs.json");

pub(crate) fn computed_program(name: &str) -> Value {
    let fixtures = serde_json::from_str::<Value>(COMPUTED_PROGRAMS).unwrap_or_default();
    let program = fixtures.get("programs").and_then(|p| p.get(name));
    assert!(program.is_some(), "missing computed fixture {name}");
    program.cloned().unwrap_or_default()
}

pub(crate) fn enum_type(values: &[&str]) -> Value {
    let values = values
        .iter()
        .map(|value| json!({ "value": value }))
        .collect();
    object([
        ("kind", Value::from("enum")),
        ("values", Value::Array(values)),
    ])
}

pub(crate) fn closed_schema(properties: Value, required: &[&str]) -> Value {
    object([
        ("type", Value::from("object")),
        ("properties", properties),
        ("required", json!(required)),
        ("additionalProperties", Value::Bool(false)),
    ])
}

pub(crate) fn empty_schema() -> Value {
    json!({ "type": "object", "properties": {}, "additionalProperties": false })
}

pub(crate) fn lifecycle(
    property: &str,
    initial: &[&str],
    terminal: &[&str],
    transitions: Value,
) -> Value {
    object([
        ("property", Value::from(property)),
        ("initial", json!(initial)),
        ("terminal", json!(terminal)),
        ("transitions", transitions),
    ])
}

pub(crate) fn transition(id: &str, from: &[&str], to: &str) -> Value {
    json!({ "id": id, "from": from, "to": to })
}

pub(crate) fn link(id: &str, target: &str, to: &str, from: &str) -> Value {
    json!({ "id": id, "target": target, "cardinality": { "to": to, "from": from } })
}

pub(crate) fn invariant(id: &str, holds: bool, message: &str) -> Value {
    let body = json!({"lets":[{"id":0,"ty":{"kind":"bool"},"op":{"kind":"const","value":{"kind":"bool","value":holds}}}],"result":0});
    with_body(id, &body, message)
}

pub(crate) fn nonempty_code(id: &str) -> Value {
    let text = json!({"kind":"text","maxBytes":norn_ir::ValueLimits::DEFAULT.effective_string_max_bytes(None)});
    with_body(
        id,
        &json!({"lets":[
        {"id":0,"ty":text,"op":{"kind":"read","path":{"alias":"self","property":"code"}}},
        {"id":1,"ty":text,"op":{"kind":"const","value":{"kind":"text","value":""}}},
        {"id":2,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"ne","lhs":0,"rhs":1}}
    ],"result":2}),
        "m",
    )
}

pub(crate) fn with_body(id: &str, body: &Value, message: &str) -> Value {
    json!({
        "id": id,
        "classification": "integrity",
        "message": message,
        "rule": {
            "ruleId": id,
            "ruleVersion": "3",
            "params": {},
            "output": {"kind": "bool"},
            "slice": [],
            "program": {"params": [], "body": body}
        }
    })
}

fn object<const N: usize>(entries: [(&str, Value); N]) -> Value {
    Value::Object(fields(entries))
}

fn fields<const N: usize>(entries: [(&str, Value); N]) -> Map<String, Value> {
    entries
        .into_iter()
        .map(|(key, value)| (key.to_owned(), value))
        .collect()
}

pub(crate) fn decision_table_graph(name: &str, facts: &Value) -> Value {
    let outputs = ["facts", "commands", "timers"]
        .map(|field| json!({"id": format!("out_{field}"), "name": field, "field": field}));
    json!({
        "contentType": "application/vnd.gorules.decision",
        "nodes": [
            {"id": "in", "type": "inputNode", "name": "input"},
            {"id": "decision", "type": "decisionTableNode", "name": name, "content": {
                "hitPolicy": "first",
                "inputs": [{"id": "condition", "name": "condition", "type": "expression"}],
                "outputs": outputs,
                "rules": [{"_id": "row_0", "condition": "", "out_facts": facts,
                    "out_commands": "[]", "out_timers": "[]"}]
            }},
            {"id": "out", "type": "outputNode", "name": "output"}
        ],
        "edges": [
            {"id": "edge_0", "sourceId": "in", "targetId": "decision", "type": "edge"},
            {"id": "edge_1", "sourceId": "decision", "targetId": "out", "type": "edge"}
        ]
    })
}

#[track_caller]
#[allow(
    clippy::expect_used,
    reason = "a fixture must contain the object being edited"
)]
pub(crate) fn set_member(document: &mut Value, pointer: &str, value: Value) {
    if let Some(existing) = document.pointer_mut(pointer) {
        *existing = value;
    } else {
        let (parent, key) = pointer.rsplit_once('/').expect("member pointer");
        document
            .pointer_mut(parent)
            .and_then(Value::as_object_mut)
            .expect("fixture object")
            .insert(key.to_owned(), value);
    }
}
