use norn_ir::{
    ArtifactEnvelope, ArtifactKind, PERSONAL_TEXT_MAX_BYTES, PersonalText, SEALED_TEXT_MAX_BYTES,
    V2_EXTENSION_SLOT,
};
use serde_json::{Map, Value, json};

use crate::Diagnostic;
use crate::entity_scopes::scopes_overlap;

const DECLARATION: &str = "personal.admission.declaration";
const USE: &str = "personal.admission.use";

const WRITTEN_FOR_PEOPLE: [&str; 3] = ["title", "description", "summary"];

struct Personal<'a> {
    artifact: &'a ArtifactEnvelope,
    object_type: String,
    property: String,
}

struct Read<'a> {
    artifact: &'a ArtifactEnvelope,
    payload: Value,
}

pub(crate) fn check(artifacts: &[ArtifactEnvelope], base: &[ArtifactEnvelope]) -> Vec<Diagnostic> {
    let replaced = |held: &&ArtifactEnvelope| {
        !artifacts
            .iter()
            .any(|artifact| artifact.artifact_id == held.artifact_id)
    };
    let read: Vec<Read<'_>> = artifacts
        .iter()
        .chain(base.iter().filter(replaced))
        .map(|artifact| Read {
            artifact,
            payload: whole(artifact),
        })
        .collect();
    let mut out = Vec::new();
    let personal: Vec<Personal<'_>> = read
        .iter()
        .filter(|held| held.artifact.kind() == ArtifactKind::Entity)
        .flat_map(|held| declared(held, &mut out))
        .collect();
    for held in &read {
        if let Some((pointer, fault)) = elsewhere(held, &personal) {
            out.push(Diagnostic::artifact_error(
                DECLARATION,
                format!(
                    "a personal property is declared in a way Norn cannot keep private: {fault}"
                ),
                held.artifact,
                format!("/payload{pointer}"),
            ));
        }
    }
    for one in &personal {
        for held in &read {
            if !scopes_overlap(&one.artifact.scope, &held.artifact.scope) {
                continue;
            }
            if let Some(pointer) = other_use(held, one) {
                out.push(Diagnostic::artifact_error(
                    USE,
                    format!(
                        "a personal property is used where only its own text may be written or shown: {:?} of {} at {pointer} in {}",
                        one.property, one.object_type, held.artifact.artifact_id
                    ),
                    held.artifact,
                    format!("/payload{pointer}"),
                ));
            }
        }
    }
    out
}

fn whole(artifact: &ArtifactEnvelope) -> Value {
    serde_json::to_value(artifact.payload.as_object_map()).unwrap_or_default()
}

fn at<'v>(value: &'v Value, path: &[&str]) -> Option<&'v Value> {
    path.iter().try_fold(value, |held, name| held.get(*name))
}

fn at_mut<'v>(value: &'v mut Value, path: &[&str]) -> Option<&'v mut Value> {
    path.iter()
        .try_fold(value, |held, name| held.get_mut(*name))
}

fn declared<'a>(held: &Read<'a>, out: &mut Vec<Diagnostic>) -> Vec<Personal<'a>> {
    let object = at(&held.payload, &["objectType"]);
    let typed = at(&held.payload, &["extensions", V2_EXTENSION_SLOT, "object"]);
    let Some(object_type) = object
        .and_then(|object| object.get("name"))
        .and_then(Value::as_str)
    else {
        return Vec::new();
    };
    let stated = object
        .and_then(|object| object.get("properties"))
        .and_then(Value::as_array);
    let in_program = typed
        .and_then(|typed| typed.get("properties"))
        .and_then(Value::as_object);
    let mut found = Vec::new();
    for (index, property) in stated.into_iter().flatten().enumerate() {
        let Some(name) = property.get("id").and_then(Value::as_str) else {
            continue;
        };
        let same = in_program.and_then(|all| all.get(name));
        if property.get("personal").is_none()
            && same.is_none_or(|own| own.get("personal").is_none())
        {
            continue;
        }
        let fault = fault(property, same).or_else(|| {
            (names_itself(object) || names_itself(typed)).then_some(
                "its type has a naming series, so the caller does not give the record id",
            )
        });
        if let Some(fault) = fault {
            out.push(Diagnostic::artifact_error(
                DECLARATION,
                format!(
                    "a personal property is declared in a way Norn cannot keep private: {name:?} of {object_type}: {fault}"
                ),
                held.artifact,
                format!("/payload/objectType/properties/{index}"),
            ));
        }
        found.push(Personal {
            artifact: held.artifact,
            object_type: object_type.to_owned(),
            property: name.to_owned(),
        });
    }
    found
}

fn elsewhere(held: &Read<'_>, personal: &[Personal<'_>]) -> Option<(String, String)> {
    let parent = at(&held.payload, &["objectType", "extends"]).and_then(Value::as_str);
    if let Some(parent) = parent
        && personal.iter().any(|one| one.object_type == parent)
    {
        return Some((
            "/objectType/extends".to_owned(),
            format!("{parent} has personal text, so no other type can extend it"),
        ));
    }
    let mut rest = held.payload.clone();
    for one in personal {
        if held.artifact.artifact_id == one.artifact.artifact_id {
            without_declaration(&mut rest, one);
        }
    }
    let fault = "only the type's own definition can declare one";
    Some((limited(&rest)?, fault.to_owned()))
}

fn limited(value: &Value) -> Option<String> {
    let inside = |(step, held): (String, &Value)| {
        limited(held).map(|rest| format!("/{}{rest}", step.replace('~', "~0").replace('/', "~1")))
    };
    match value {
        Value::Object(all) => all
            .get("personal")
            .filter(|held| serde_json::from_value::<PersonalText>((*held).clone()).is_ok())
            .map(|_limit| "/personal".to_owned())
            .or_else(|| {
                all.iter()
                    .find_map(|(name, held)| inside((name.clone(), held)))
            }),
        Value::Array(items) => items
            .iter()
            .enumerate()
            .find_map(|(index, held)| inside((index.to_string(), held))),
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => None,
    }
}

fn names_itself(object: Option<&Value>) -> bool {
    object.is_some_and(|object| {
        object.get("namingSeries").is_some_and(|own| !own.is_null())
            || object
                .get("keys")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .any(|key| key.get("namingSeries").is_some())
    })
}

fn only(object: Option<&Map<String, Value>>, allowed: &[&str]) -> bool {
    object.is_some_and(|object| object.keys().all(|key| allowed.contains(&key.as_str())))
}

fn sealed_text(ty: &Value) -> bool {
    let sealed = json!({ "kind": "text", "maxBytes": SEALED_TEXT_MAX_BYTES });
    *ty == sealed || *ty == json!({ "kind": "option", "inner": sealed })
}

fn fault(property: &Value, same: Option<&Value>) -> Option<&'static str> {
    let limit = |value: &Value| {
        serde_json::from_value::<PersonalText>(value.get("personal")?.clone())
            .ok()
            .filter(|text| (1..=PERSONAL_TEXT_MAX_BYTES).contains(&text.max_bytes))
    };
    let Some(stated) = limit(property) else {
        return Some("it needs a limit from 1 to 16382 bytes");
    };
    let Some(same) = same else {
        return Some("its type is not written with Norn.object");
    };
    if limit(same) != Some(stated) {
        return Some("its two definitions state different limits");
    }
    let plain = property.get("type") == Some(&json!({ "kind": "text" }))
        && same.get("type").is_some_and(sealed_text);
    if !plain {
        return Some("it is not plain text");
    }
    let constraints = property.get("constraints");
    let bare = only(
        property.as_object(),
        &[
            "id",
            "description",
            "type",
            "constraints",
            "personal",
            "immutableAfterCreate",
        ],
    ) && (constraints.is_none()
        || only(constraints.and_then(Value::as_object), &["nullable"]))
        && only(same.as_object(), &["type", "personal", "createOnly"]);
    (!bare).then_some("it has a marking, a pattern, a default, an origin or a computed value")
}

fn other_use(held: &Read<'_>, one: &Personal<'_>) -> Option<String> {
    if held.artifact.kind() == ArtifactKind::Labels || !mentions(&held.payload, &one.property) {
        return None;
    }
    let mut rest = held.payload.clone();
    if held.artifact.artifact_id == one.artifact.artifact_id {
        without_declaration(&mut rest, one);
    }
    without_columns(&mut rest, one);
    without_write(&mut rest, one);
    place(&rest, &one.property)
}

fn without_declaration(rest: &mut Value, one: &Personal<'_>) {
    if let Some(all) = at_mut(rest, &["objectType", "properties"]).and_then(Value::as_array_mut) {
        all.retain(|property| property.get("id").and_then(Value::as_str) != Some(&one.property));
    }
    if let Some(all) = at_mut(
        rest,
        &["extensions", V2_EXTENSION_SLOT, "object", "properties"],
    )
    .and_then(Value::as_object_mut)
    {
        all.remove(&one.property);
    }
}

fn without_columns(rest: &mut Value, one: &Personal<'_>) {
    let shown = json!({ "kind": "field", "path": { "property": one.property } });
    let views = at_mut(rest, &["extensions", V2_EXTENSION_SLOT, "views"]);
    for view in views.and_then(Value::as_array_mut).into_iter().flatten() {
        if view.get("from").and_then(Value::as_str) != Some(&one.object_type) {
            continue;
        }
        if let Some(columns) = view.get_mut("select").and_then(Value::as_array_mut) {
            columns.retain(|column| {
                !(only(column.as_object(), &["name", "ty", "value"])
                    && column.get("name").and_then(Value::as_str) == Some(&one.property)
                    && column.get("ty").is_some_and(sealed_text)
                    && column.get("value") == Some(&shown))
            });
        }
    }
}

fn without_write(rest: &mut Value, one: &Personal<'_>) {
    let action = ["extensions", V2_EXTENSION_SLOT, "action"];
    let Some(writes) = at_mut(rest, &action)
        .and_then(|action| action.get_mut("writes"))
        .and_then(Value::as_array_mut)
    else {
        return;
    };
    let Some(index) = writes.iter().position(|write| copies_input(write, one)) else {
        return;
    };
    let optional = writes
        .remove(index)
        .pointer("/rule/output/kind")
        .is_some_and(|kind| kind == "option");
    if let Some(inputs) = at_mut(rest, &action)
        .and_then(|action| action.get_mut("inputSchema"))
        .and_then(Value::as_object_mut)
    {
        without_input(inputs, &one.property);
    }
    let Some(input) = at_mut(rest, &["inputSchema", "properties", "input"]) else {
        return;
    };
    if let Some(all) = input.get_mut("properties").and_then(Value::as_object_mut) {
        without_input(all, &one.property);
    }
    if !optional
        && let Some(required) = input.get_mut("required").and_then(Value::as_array_mut)
        && let Some(index) = required
            .iter()
            .position(|name| name.as_str() == Some(&one.property))
    {
        required.remove(index);
    }
}

fn without_input(inputs: &mut Map<String, Value>, property: &str) {
    if inputs
        .get(property)
        .is_some_and(|held| !mentions(held, property))
    {
        inputs.remove(property);
    }
}

fn copies_input(write: &Value, one: &Personal<'_>) -> bool {
    let property = one.property.as_str();
    let Some(rule) = write.get("rule") else {
        return false;
    };
    let Some(ty) = rule.get("output").filter(|ty| sealed_text(ty)) else {
        return false;
    };
    let Some(binding) = write.get("binding").and_then(Value::as_str) else {
        return false;
    };
    let own_rule = format!(".write.{binding}.{property}");
    let copied = json!({
        "body": { "lets": [{ "id": 0, "op": { "kind": "param", "param": 0 }, "ty": ty }], "result": 0 },
        "params": [{ "name": property, "ty": ty }],
    });
    only(
        write.as_object(),
        &["binding", "objectType", "property", "rule"],
    ) && write.get("objectType").and_then(Value::as_str) == Some(&one.object_type)
        && write.get("property").and_then(Value::as_str) == Some(property)
        && only(
            rule.as_object(),
            &["output", "params", "program", "ruleId", "ruleVersion"],
        )
        && !named_in(binding, property)
        && rule
            .get("ruleId")
            .and_then(Value::as_str)
            .and_then(|id| id.strip_suffix(&own_rule))
            .is_some_and(|action| !named_in(action, property))
        && !rule
            .get("ruleVersion")
            .is_some_and(|version| mentions(version, property))
        && rule.get("params") == Some(&json!({ property: ty }))
        && rule.get("program") == Some(&copied)
}

fn mentions(value: &Value, property: &str) -> bool {
    place(value, property).is_some()
}

fn place(value: &Value, property: &str) -> Option<String> {
    match value {
        Value::String(text) => named_in(text, property).then(String::new),
        Value::Array(items) => items.iter().enumerate().find_map(|(index, item)| {
            place(item, property).map(|inner| format!("/{index}{inner}"))
        }),
        Value::Object(members) => members.iter().find_map(|(key, held)| {
            let step = key.replace('~', "~0").replace('/', "~1");
            if named_in(key, property) {
                return Some(format!("/{step}"));
            }
            if WRITTEN_FOR_PEOPLE.contains(&key.as_str()) && held.is_string() {
                return None;
            }
            place(held, property).map(|inner| format!("/{step}{inner}"))
        }),
        Value::Null | Value::Bool(_) | Value::Number(_) => None,
    }
}

fn named_in(text: &str, property: &str) -> bool {
    text.split(|letter: char| !(letter.is_alphanumeric() || letter == '_'))
        .any(|word| word == property)
}

#[cfg(test)]
mod tests {
    use norn_ir::{ArtifactEnvelope, ArtifactKind};
    use serde_json::{Value, json};

    use super::{WRITTEN_FOR_PEOPLE, at, check, whole};

    fn places(value: &Value, at: &str, out: &mut Vec<String>) {
        out.push(at.to_owned());
        match value {
            Value::Array(items) => {
                for (index, item) in items.iter().enumerate() {
                    places(item, &format!("{at}/{index}"), out);
                }
            }
            Value::Object(members) => {
                for (key, held) in members {
                    let key = key.replace('~', "~0").replace('/', "~1");
                    places(held, &format!("{at}/{key}"), out);
                }
            }
            Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => {}
        }
    }

    fn with(artifacts: &[Value], index: usize, payload: Value) -> Option<Vec<ArtifactEnvelope>> {
        let mut all = artifacts.to_vec();
        *all.get_mut(index)?.get_mut("payload")? = payload;
        serde_json::from_value(Value::Array(all)).ok()
    }

    #[test]
    fn a_personal_property_named_anywhere_else_is_refused() {
        let text = include_str!("../../norn-api/tests/fixtures/hosted_person.json");
        let artifacts: Vec<Value> = serde_json::from_str(text).unwrap();
        let read: Vec<ArtifactEnvelope> = serde_json::from_str(text).unwrap();
        assert_eq!(check(&read, &[]), Vec::new());
        let person = read
            .iter()
            .find(|held| at(&whole(held), &["objectType", "properties"]).is_some())
            .unwrap();
        for other in [
            json!({"objectType": {"name": "care.Patient", "extends": "care.Person"}}),
            json!({"objectTypeExtension": {"namespace": "more", "target": "care.Visit", "properties": [
                {"id": "more__told", "type": {"kind": "text"}, "personal": {"maxBytes": 9}}
            ]}}),
        ] {
            let mut changed = serde_json::to_value(person).unwrap();
            changed["artifactId"] = json!("care.other");
            changed["payload"] = other;
            let changed: ArtifactEnvelope = serde_json::from_value(changed).unwrap();
            let found = check(&[changed], &read);
            assert_eq!(found.len(), 1, "{found:?}");
        }
        let mut cases = Vec::new();
        for (index, artifact) in read.iter().enumerate() {
            if artifact.kind() == ArtifactKind::Labels {
                continue;
            }
            let payload = whole(artifact);
            let mut found = Vec::new();
            places(&payload, "", &mut found);
            for at in found {
                cases.push((index, payload.clone(), at));
            }
        }
        assert!(cases.len() > 400, "{}", cases.len());
        let reached = norn_testkit::finite::check_oracle(cases, |(index, mut payload, at)| {
            let for_people = at
                .rsplit('/')
                .next()
                .is_some_and(|name| WRITTEN_FOR_PEOPLE.contains(&name));
            let changed = match payload.pointer_mut(&at) {
                Some(Value::String(text)) if text != "story" && !for_people => {
                    "story".clone_into(text);
                    true
                }
                Some(Value::Object(members)) => {
                    members.insert("used".to_owned(), json!("story"));
                    true
                }
                Some(Value::Array(items)) => {
                    items.push(json!("story"));
                    true
                }
                Some(Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_)) | None => {
                    false
                }
            };
            let refused = !changed
                || with(&artifacts, index, payload)
                    .is_none_or(|artifacts| !check(&artifacts, &[]).is_empty());
            if !refused {
                return Err(format!("artifact {index} at {at}"));
            }
            Ok(())
        });
        assert_eq!(reached, Ok(()));
    }
}
