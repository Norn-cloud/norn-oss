use std::collections::BTreeSet;

use norn_ir::v2::ty::CoreType;
use norn_ir::{ConceptRole, Link, Multiplicity};
use serde_json::{Map, Value, json};

use super::{EXT, MAX_RULES, Result, Shape, Subject, at, limited, stored_fields};
use crate::v2_ext::EXTENSION_KEY;

#[derive(Default)]
pub(super) struct ColumnLineage<'a> {
    declared: BTreeSet<&'a str>,
    stored: BTreeSet<&'a str>,
    marked: BTreeSet<&'a str>,
    defaults: BTreeSet<&'a str>,
}

impl<'a> ColumnLineage<'a> {
    pub(super) fn ancestors(subject: &Subject<'a>) -> Result<Self> {
        let mut columns = Self::default();
        for parent in &subject.ancestors {
            columns.include(parent)?;
        }
        Ok(columns)
    }

    pub(super) fn include(&mut self, payload: &'a Value) -> Result<()> {
        let stored = at(payload, "/objectType");
        let typed = at(at(payload, EXT), "/object");
        if stored.get("markings").is_some() || typed.get("markings").is_some() {
            return Err("writer proofs require an unmarked row".into());
        }
        for field in stored_fields(stored)? {
            let name = text(field.get("id"))?;
            self.stored.insert(name);
            if field.get("markings").is_some() {
                self.marked.insert(name);
            }
            if field.get("default").is_some() {
                self.defaults.insert(name);
            }
        }
        if let Some(fields) = typed.get("properties") {
            for (name, field) in fields.as_object().ok_or("invalid typed properties")? {
                self.declared.insert(name);
                if field.get("markings").is_some() {
                    self.marked.insert(name);
                }
            }
        }
        Ok(())
    }

    pub(super) fn permits_local_marks(&self, names: &BTreeSet<String>) -> bool {
        self.marked.is_empty()
            && names
                .iter()
                .all(|n| !self.stored.contains(n.as_str()) && !self.declared.contains(n.as_str()))
    }

    pub(super) fn public_storage(&self, key: &str) -> bool {
        self.stored.contains(key) && !self.marked.contains(key) && !self.defaults.contains(key)
    }
}

#[derive(Default)]
struct Metadata<'a> {
    keys: Vec<&'a Value>,
    key_names: BTreeSet<&'a str>,
    links: Map<String, Value>,
    interfaces: BTreeSet<&'a str>,
    role: Option<ConceptRole>,
}

pub(super) fn check_metadata(subject: &Subject<'_>, fields: &Shape) -> Result<()> {
    let mut state = Metadata::default();
    let mut parent = None;
    let mut seen = BTreeSet::new();
    let ancestors = subject
        .ancestors
        .iter()
        .rev()
        .map(|&payload| (payload, false));
    for (payload, local) in ancestors.chain(std::iter::once((subject.payload, true))) {
        limited(payload, &["entityVersion", "objectType", "extensions"])?;
        if payload
            .get("entityVersion")
            .is_some_and(|version| version != "2.0")
        {
            return Err("unsupported entity version".to_owned());
        }
        let stored = payload.get("objectType").ok_or("missing object type")?;
        let name = text(stored.get("name"))?;
        if !seen.insert(name) || stored.get("extends").map(|v| text(Some(v))).transpose()? != parent
        {
            return Err(format!("broken or cyclic lineage at {name}"));
        }
        let typed = typed_object(payload, local)?;
        if let Some(object) = typed
            && (object.get("extends") != stored.get("extends") || text(object.get("name"))? != name)
        {
            return Err(format!("inconsistent definition of {name}"));
        }
        if local && !state.links.is_empty() {
            state.check_implicit_links(subject)?;
        }
        if !local {
            state.inherit(name, stored, typed, fields)?;
        } else if let Some(group) = super::linked::group(subject)? {
            if !state.links.is_empty() {
                return Err("required row links must be distinct and local".to_owned());
            }
            for link in group.links() {
                if fields.contains_key(link.name) {
                    return Err("required link and field share a name".into());
                }
                let declared = typed
                    .and_then(|object| object.get("links"))
                    .and_then(|links| links.get(link.name))
                    .ok_or("missing required link")?;
                state.links.insert(link.name.to_owned(), declared.clone());
            }
        }
        for iface in items(stored, "implements")? {
            if !state.interfaces.insert(text(Some(iface))?) {
                return Err("duplicate implemented interface".to_owned());
            }
        }
        state.add_keys(stored, typed.is_some(), fields)?;
        if let Some(object) = typed {
            state.check_object(object)?;
        }
        parent = Some(name);
    }
    Ok(())
}

fn text(value: Option<&Value>) -> Result<&str> {
    value
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "missing name in row definition".to_owned())
}

fn items<'a>(value: &'a Value, key: &str) -> Result<&'a [Value]> {
    match value.get(key) {
        None => Ok(&[]),
        Some(Value::Array(entries)) => Ok(entries),
        Some(_) => Err(format!("invalid {key}")),
    }
}

fn typed_object(payload: &Value, local: bool) -> Result<Option<&Value>> {
    let Some(extensions) = payload.get("extensions") else {
        return Ok(None);
    };
    limited(extensions, &[EXTENSION_KEY])?;
    let Some(ext) = extensions.get(EXTENSION_KEY) else {
        return Ok(None);
    };
    let object = ext.get("object").ok_or("missing typed row")?;
    if !local {
        limited(ext, &["object", "views", "laws"])?;
        items(ext, "views")?;
        items(ext, "laws")?;
        limited(
            object,
            &[
                "name",
                "extends",
                "properties",
                "implements",
                "links",
                "unique",
                "version",
                "scope",
                "timezone",
                "presentation",
            ],
        )?;
    }
    Ok(Some(object))
}

impl<'a> Metadata<'a> {
    fn check_implicit_links(&self, subject: &Subject<'_>) -> Result<()> {
        let targets = self
            .links
            .values()
            .filter_map(|link| link.get("target")?.as_str())
            .collect::<BTreeSet<_>>();
        for (id, writer) in &subject.writers {
            if !writer.creates {
                continue;
            }
            for binding in items(at(writer.extension, "/action/contract"), "bindings")? {
                if text(binding.get("mode"))? != "produce"
                    && targets.contains(text(binding.get("objectType"))?)
                {
                    return Err(format!("{id} could bind an inherited link implicitly"));
                }
            }
        }
        Ok(())
    }

    fn inherit(
        &mut self,
        name: &str,
        stored: &Value,
        typed: Option<&Value>,
        fields: &Shape,
    ) -> Result<()> {
        limited(
            stored,
            &[
                "name",
                "extends",
                "properties",
                "implements",
                "invariants",
                "identity",
                "links",
                "description",
                "role",
            ],
        )?;
        if stored.get("description").is_some_and(|v| !v.is_string()) {
            return Err(format!("invalid description on {name}"));
        }
        if let Some(raw) = stored.get("role") {
            let role = serde_json::from_value::<ConceptRole>(raw.clone())
                .map_err(|why| why.to_string())?;
            if self.role.is_some_and(|previous| previous != role) {
                return Err(format!("conflicting role on {name}"));
            }
            self.role = Some(role);
        }
        items(stored, "invariants")?;
        let mut properties = BTreeSet::new();
        for field in stored_fields(stored)? {
            let id = text(field.get("id"))?;
            if !properties.insert(id)
                || !fields.contains_key(id)
                || (typed.is_some() && field.get("default").is_some())
            {
                return Err(format!("unsupported inherited field {name}.{id}"));
            }
        }
        for raw in items(stored, "links")? {
            let link =
                serde_json::from_value::<Link>(raw.clone()).map_err(|why| why.to_string())?;
            let id = link.id.as_str();
            let other = link.target.as_str() != name;
            if link.target.as_str().is_empty()
                || (other
                    && (typed.is_some()
                        || link.acyclic
                        || link.cardinality.to != Multiplicity::One
                        || link.cardinality.from != Multiplicity::Many))
                || link.cardinality.required
                || link.inverse.is_some()
                || !link.properties.is_empty()
                || id.is_empty()
                || fields.contains_key(id)
                || self.links.contains_key(id)
            {
                return Err(format!(
                    "row proofs require untouched optional inherited links, found {name}.{id}"
                ));
            }
            self.links.insert(
                id.to_owned(),
                json!({"target":link.target,"cardinality":link.cardinality}),
            );
        }
        Ok(())
    }

    fn add_keys(&mut self, stored: &'a Value, typed: bool, fields: &Shape) -> Result<()> {
        let entries = items(stored, "identity")?;
        if entries.is_empty() && stored.get("identity").is_some() {
            return Err("empty row identity".to_owned());
        }
        for entry in entries {
            limited(entry, &["name", "properties"])?;
            let name = text(entry.get("name"))?;
            let parts = items(entry, "properties")?;
            if self.keys.len() >= MAX_RULES
                || !self.key_names.insert(name)
                || (typed && name != format!("unique_{}", self.keys.len()))
                || parts.is_empty()
                || parts.len() > fields.len()
            {
                return Err(format!("unsupported identity {name}"));
            }
            let mut used = BTreeSet::new();
            for part in parts {
                let key = text(Some(part))?;
                if !used.insert(key)
                    || matches!(fields.get(key), None | Some(CoreType::Option { .. }))
                {
                    return Err(format!("invalid key field {key}"));
                }
            }
            let key = entry.get("properties").ok_or("missing identity fields")?;
            if self.keys.contains(&key) {
                return Err(format!("duplicate identity {name}"));
            }
            self.keys.push(key);
        }
        Ok(())
    }

    fn check_object(&self, object: &Value) -> Result<()> {
        let declared = items(object, "implements")?;
        let interfaces = declared
            .iter()
            .map(|value| text(Some(value)))
            .collect::<Result<BTreeSet<_>>>()?;
        if declared.len() != interfaces.len() || interfaces != self.interfaces {
            return Err("inconsistent implemented interfaces".to_owned());
        }
        let keys = items(object, "unique")?;
        if (self.keys.is_empty() && object.get("unique").is_some())
            || keys.iter().ne(self.keys.iter().copied())
        {
            return Err("row proofs require matching plain unique keys".to_owned());
        }
        match object.get("links") {
            None if self.links.is_empty() => Ok(()),
            Some(Value::Object(links)) if !links.is_empty() && *links == self.links => Ok(()),
            _ => Err("row proofs require matching inherited links".to_owned()),
        }
    }
}
