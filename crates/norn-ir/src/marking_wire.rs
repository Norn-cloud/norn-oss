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

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EntityLinks {
    #[serde(default)]
    pub object_type: Option<LinksWire>,
    #[serde(default)]
    pub object_type_extension: Option<LinksWire>,
}

#[derive(Debug, Deserialize)]
pub struct LinksWire {
    #[serde(default)]
    pub links: Vec<LinkWire>,
}

#[derive(Debug, Deserialize)]
pub struct LinkWire {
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
    pub parents: Members<String>,
    pub markings: Members<MarkingId>,
    pub properties: BTreeMap<String, FieldForm>,
    pub unreadable: Vec<Unreadable>,
}

#[derive(Debug, Default)]
pub struct FieldForm {
    pub shared: Members<String>,
    pub markings: Members<MarkingId>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Members<T> {
    pub stated: BTreeSet<T>,
    pub guessed: BTreeSet<T>,
}

impl<T> Default for Members<T> {
    fn default() -> Self {
        Self {
            stated: BTreeSet::new(),
            guessed: BTreeSet::new(),
        }
    }
}

impl<T: Ord> Members<T> {
    pub fn add(&mut self, more: Self) {
        self.stated.extend(more.stated);
        self.guessed.extend(more.guessed);
    }
}

fn unreadable_marking() -> MarkingId {
    MarkingId(UNREADABLE_MARKING.to_owned())
}

pub fn texts<'a>(value: &'a Value, found: &mut BTreeSet<&'a str>) {
    match value {
        Value::String(text) => {
            found.insert(text);
        }
        Value::Array(items) => items.iter().for_each(|item| texts(item, found)),
        Value::Object(fields) => {
            for (name, item) in fields {
                found.insert(name);
                texts(item, found);
            }
        }
        Value::Null | Value::Bool(_) | Value::Number(_) => {}
    }
}

pub const MARKED_LINK: &str = "marks a link or a field of a link. A marking here has no effect and doesn't hide the link. Mark a field of the type, the type or its interface instead";
const LINKS_SHAPE: &str =
    "needs an object of links. A marking here has no effect and doesn't hide the link";
const LINK_SHAPE: &str = "needs an object. A marking here has no effect and doesn't hide the link";
const LINK_FIELDS_SHAPE: &str =
    "needs an object of properties. A marking here has no effect and doesn't hide the link";

fn token(name: &str) -> String {
    name.replace('~', "~0").replace('/', "~1")
}

fn place_of(property: &str) -> String {
    format!("/properties/{}", token(property))
}

impl ObjectForm {
    fn of(object: &Value) -> Self {
        let mut form = Self::default();
        if !object.is_object() {
            form.unread("", "needs an object");
            form.markings.guessed.insert(unreadable_marking());
            return form;
        }
        match object.get("name") {
            Some(Value::String(name)) => form.name = Some(name.clone()),
            _ => form.unread("/name", "needs the name of the type"),
        }
        form.parents = form.names(object, "", "extends", false);
        let interfaces = form.names(object, "", "implements", true);
        form.parents.add(interfaces);
        form.markings = form.marks(object, "");
        match object.get("properties") {
            None => {}
            Some(Value::Object(fields)) => {
                for (id, field) in fields {
                    let place = place_of(id);
                    let read = FieldForm {
                        shared: form.names(field, &place, "named", false),
                        markings: form.marks(field, &place),
                    };
                    form.properties.insert(id.clone(), read);
                }
            }
            Some(_) => {
                form.unread("/properties", "needs an object of properties");
                form.markings.guessed.insert(unreadable_marking());
            }
        }
        match object.get("links") {
            None => {}
            Some(Value::Object(links)) => {
                for (id, link) in links {
                    form.read_link(link, &format!("/links/{}", token(id)));
                }
            }
            Some(_) => form.unread("/links", LINKS_SHAPE),
        }
        form
    }

    fn read_link(&mut self, link: &Value, place: &str) {
        self.refuse_marks(link, place);
        match link.get("properties") {
            None => {}
            Some(Value::Object(fields)) => {
                for (field, declared) in fields {
                    self.refuse_marks(declared, &format!("{place}{}", place_of(field)));
                }
            }
            Some(_) => self.unread(&format!("{place}/properties"), LINK_FIELDS_SHAPE),
        }
    }

    fn refuse_marks(&mut self, holder: &Value, place: &str) {
        if !holder.is_object() {
            self.unread(place, LINK_SHAPE);
        } else if holder
            .get("markings")
            .is_some_and(|marks| *marks != Value::Array(Vec::new()))
        {
            self.unread(&format!("{place}/markings"), MARKED_LINK);
        }
    }

    fn unread(&mut self, place: &str, reason: &'static str) {
        self.unreadable.push(Unreadable {
            place: place.to_owned(),
            reason,
        });
    }

    fn names(&mut self, holder: &Value, place: &str, member: &str, list: bool) -> Members<String> {
        let mut members = Members::default();
        let Some(value) = holder.get(member) else {
            return members;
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
        let place = if readable {
            &mut members.stated
        } else {
            &mut members.guessed
        };
        place.extend(found.into_iter().map(str::to_owned));
        members
    }

    fn marks(&mut self, holder: &Value, place: &str) -> Members<MarkingId> {
        let known = self.unreadable.len();
        let found = self.names(holder, place, "markings", true);
        let mut marks = Members {
            stated: found.stated.into_iter().map(MarkingId).collect(),
            guessed: found.guessed.into_iter().map(MarkingId).collect(),
        };
        if self.unreadable.len() != known {
            marks.guessed.insert(unreadable_marking());
        }
        marks
    }

    #[must_use]
    pub fn stated_markings(&self) -> Vec<(String, &MarkingId)> {
        let fields = self.properties.iter().flat_map(|(id, field)| {
            let place = format!("{}/markings", place_of(id));
            let named = field.markings.stated.iter();
            named.map(move |marking| (place.clone(), marking))
        });
        let whole = self.markings.stated.iter();
        whole
            .map(|marking| ("/markings".to_owned(), marking))
            .chain(fields)
            .collect()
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
