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
fn object<const N: usize>(entries: [(&str, Value); N]) -> Value {
    Value::Object(fields(entries))
}
fn fields<const N: usize>(entries: [(&str, Value); N]) -> Map<String, Value> {
    entries
        .into_iter()
        .map(|(key, value)| (key.to_owned(), value))
        .collect()
}
pub(crate) const PRINCIPAL_SCENARIO: &str =
    include_str!("../../../norn-cell/tests/fixtures/principal-inputs.json");
pub(crate) const GOVERNED_SCENARIO: &str =
    include_str!("../../../norn-cell/tests/fixtures/governed-create.json");
pub(crate) fn compiled_artifact(scenario: &str, artifact_id: &str) -> Option<Value> {
    serde_json::from_str::<Vec<Value>>(scenario)
        .ok()?
        .into_iter()
        .find(|doc| doc.get("artifactId").and_then(Value::as_str) == Some(artifact_id))
}
#[track_caller]
#[allow(clippy::expect_used, reason = "required fixture object")]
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
