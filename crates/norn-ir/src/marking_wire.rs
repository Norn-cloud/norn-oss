use std::collections::{BTreeMap, BTreeSet};

use serde::Deserialize;
use serde_json::Value;

use crate::MarkingId;
use crate::v2::ingress::V2_EXTENSION_SLOT;

pub const UNREADABLE_MARKING: &str = "norn.unknown-lineage";

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EntityMarkings {
    #[serde(default)]
    pub object_type: Option<TypeWire>,
    #[serde(default)]
    pub interface: Option<InterfaceWire>,
    #[serde(default)]
    pub object_type_extension: Option<ExtensionWire>,
    #[serde(default)]
    pub property_types: Vec<SharedWire>,
    #[serde(default)]
    extensions: Value,
}

#[derive(Debug, Deserialize)]
pub struct TypeWire {
    pub name: String,
    #[serde(default)]
    pub extends: Option<String>,
    #[serde(default)]
    pub implements: Vec<String>,
    #[serde(default)]
    pub markings: Vec<MarkingId>,
    #[serde(default)]
    pub properties: Vec<NamedWire>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unreadable {
    pub place: String,
    pub reason: &'static str,
}

#[derive(Debug, Default)]
pub struct ObjectForm {
    pub name: Option<String>,
    pub parents: BTreeSet<String>,
    pub markings: BTreeSet<MarkingId>,
    pub properties: BTreeMap<String, FieldForm>,
    pub unreadable: Vec<Unreadable>,
}

#[derive(Debug, Default)]
pub struct FieldForm {
    pub shared: BTreeSet<String>,
    pub markings: BTreeSet<MarkingId>,
}

fn texts<'a>(value: &'a Value, found: &mut BTreeSet<&'a str>) {
    match value {
        Value::String(text) => {
            found.insert(text);
        }
        Value::Array(items) => items.iter().for_each(|item| texts(item, found)),
        Value::Object(fields) => fields.values().for_each(|item| texts(item, found)),
        Value::Null | Value::Bool(_) | Value::Number(_) => {}
    }
}

impl ObjectForm {
    fn of(object: &Value) -> Self {
        let mut form = Self::default();
        if !object.is_object() {
            form.unread("", "needs an object");
            form.markings
                .insert(MarkingId(UNREADABLE_MARKING.to_owned()));
            return form;
        }
        match object.get("name") {
            Some(Value::String(name)) => form.name = Some(name.clone()),
            _ => form.unread("/name", "needs the name of the type"),
        }
        form.parents = form.names(object, "", "extends", false);
        let interfaces = form.names(object, "", "implements", true);
        form.parents.extend(interfaces);
        form.markings = form.marks(object, "");
        match object.get("properties") {
            None => {}
            Some(Value::Object(fields)) => {
                for (id, field) in fields {
                    let place = format!("/properties/{}", id.replace('~', "~0").replace('/', "~1"));
                    let read = FieldForm {
                        shared: form.names(field, &place, "named", false),
                        markings: form.marks(field, &place),
                    };
                    form.properties.insert(id.clone(), read);
                }
            }
            Some(_) => {
                form.unread("/properties", "needs an object of properties");
                form.markings
                    .insert(MarkingId(UNREADABLE_MARKING.to_owned()));
            }
        }
        form
    }

    fn unread(&mut self, place: &str, reason: &'static str) {
        self.unreadable.push(Unreadable {
            place: place.to_owned(),
            reason,
        });
    }

    fn names(&mut self, holder: &Value, place: &str, member: &str, list: bool) -> BTreeSet<String> {
        let Some(value) = holder.get(member) else {
            return BTreeSet::new();
        };
        let readable = match value {
            Value::Null | Value::String(_) => !list,
            Value::Array(items) => list && items.iter().all(Value::is_string),
            Value::Bool(_) | Value::Number(_) | Value::Object(_) => false,
        };
        if !readable {
            let reason = if list {
                "needs a list of names"
            } else {
                "needs a name"
            };
            self.unread(&format!("{place}/{member}"), reason);
        }
        let mut found = BTreeSet::new();
        texts(value, &mut found);
        found.into_iter().map(str::to_owned).collect()
    }

    fn marks(&mut self, holder: &Value, place: &str) -> BTreeSet<MarkingId> {
        let known = self.unreadable.len();
        let mut found: BTreeSet<MarkingId> = self
            .names(holder, place, "markings", true)
            .into_iter()
            .map(MarkingId)
            .collect();
        if self.unreadable.len() != known {
            found.insert(MarkingId(UNREADABLE_MARKING.to_owned()));
        }
        found
    }
}

impl EntityMarkings {
    #[must_use]
    pub fn object_form(&self) -> Option<ObjectForm> {
        self.extensions
            .get(V2_EXTENSION_SLOT)
            .and_then(|extension| extension.get("object"))
            .filter(|object| !object.is_null())
            .map(ObjectForm::of)
    }
}

#[derive(Debug, Deserialize)]
pub struct InterfaceWire {
    pub name: String,
    #[serde(default)]
    pub extends: Vec<String>,
    #[serde(default)]
    pub markings: Vec<MarkingId>,
    #[serde(default)]
    pub properties: Vec<NamedWire>,
}

#[derive(Debug, Deserialize)]
pub struct ExtensionWire {
    pub target: String,
    #[serde(default)]
    pub properties: Vec<NamedWire>,
}

#[derive(Debug, Deserialize)]
pub struct NamedWire {
    pub id: String,
    #[serde(default, rename = "type")]
    pub shape: ShapeWire,
    #[serde(default)]
    pub markings: Vec<MarkingId>,
}

#[derive(Debug, Deserialize)]
pub struct SharedWire {
    pub name: String,
    #[serde(default, rename = "type")]
    pub shape: ShapeWire,
    #[serde(default)]
    pub markings: Vec<MarkingId>,
}

#[derive(Debug, Default, Deserialize)]
pub struct ShapeWire {
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub members: Vec<MemberWire>,
}

#[derive(Debug, Deserialize)]
pub struct MemberWire {
    #[serde(default, rename = "type")]
    pub shape: ShapeWire,
}

impl ShapeWire {
    #[must_use]
    pub fn shared_types(&self) -> BTreeSet<&str> {
        let mut found = BTreeSet::new();
        let mut pending = vec![self];
        while let Some(shape) = pending.pop() {
            if shape.kind == "ref" {
                found.extend(shape.name.as_deref());
            }
            pending.extend(shape.members.iter().map(|member| &member.shape));
        }
        found
    }
}
