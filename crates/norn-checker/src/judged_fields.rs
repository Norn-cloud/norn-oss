use std::collections::{BTreeMap, BTreeSet};

use norn_ir::Keyed as _;
use norn_ir::access::AccessCondition;
use norn_ir::v2::review::ReviewMapping;
use norn_ir::{AccessIr, ArtifactEnvelope, ArtifactKind, ArtifactPayload, JsonValue};

use crate::entity_instance::EffectiveObjectType;
use crate::inherited_rules::member;
use crate::v2_ext::EXTENSION_KEY;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct JudgedFields {
    of_type: BTreeMap<String, BTreeSet<String>>,
    of_every_type: BTreeSet<String>,
    unread: bool,
}

type Fields = fn(&JsonValue) -> Option<Vec<String>>;

fn text(held: &JsonValue, name: &str) -> Option<String> {
    member(held, name)?.decode().ok()
}

fn unique(held: &JsonValue) -> Option<Vec<String>> {
    member(held, "fields")?.decode().ok()
}

fn apart(held: &JsonValue) -> Option<Vec<String>> {
    let mut fields = Vec::new();
    for name in ["partition", "partitionBy"] {
        if let Some(named) = member(held, name) {
            fields.extend(named.decode::<Vec<String>>().ok()?);
        }
    }
    fields.extend([text(held, "start")?, text(held, "end")?]);
    Some(fields)
}

fn read_fields(conditions: Vec<AccessCondition>) -> impl Iterator<Item = String> {
    conditions.into_iter().filter_map(|condition| {
        if let AccessCondition::Resource(read) = condition {
            Some(read.name)
        } else {
            None
        }
    })
}

impl JudgedFields {
    pub fn of_artifacts<'a>(artifacts: impl IntoIterator<Item = &'a ArtifactEnvelope>) -> Self {
        let mut judged = Self::default();
        for artifact in artifacts {
            judged.policy(artifact);
            let kind = artifact.kind();
            if kind != ArtifactKind::Entity && kind != ArtifactKind::Action {
                continue;
            }
            let payload = artifact.payload.to_json_value();
            let Some(form) =
                member(&payload, "extensions").and_then(|held| member(held, EXTENSION_KEY))
            else {
                continue;
            };
            if kind == ArtifactKind::Entity {
                judged.apart(&payload, form);
            } else if let Some(action) = member(form, "action") {
                judged.action(form, action);
            }
        }
        judged
    }

    #[must_use]
    pub fn judges(&self, held: &EffectiveObjectType, property: &str) -> bool {
        self.unread
            || self.of_every_type.contains(property)
            || held.owners().any(|name| {
                let fields = self.of_type.get(name);
                fields.is_some_and(|fields| fields.contains(property))
            })
    }

    fn add(&mut self, object_type: Option<&str>, fields: Option<Vec<String>>) {
        let Some((object_type, fields)) = object_type.zip(fields) else {
            self.unread = true;
            return;
        };
        let held = self.of_type.entry(object_type.to_owned()).or_default();
        held.extend(fields);
    }

    fn each(&mut self, held: Option<&JsonValue>) -> Vec<JsonValue> {
        held.map_or_else(Vec::new, |held| {
            held.decode().unwrap_or_else(|_unread| {
                self.unread = true;
                Vec::new()
            })
        })
    }

    fn policy(&mut self, artifact: &ArtifactEnvelope) {
        let ArtifactPayload::Policy(policy) = &artifact.payload else {
            return;
        };
        if policy.access_version.is_absent() {
            return;
        }
        let Ok(access) = policy.to_json_value().decode::<AccessIr>() else {
            self.unread = true;
            return;
        };
        for rule in access.rules {
            let fields = read_fields(rule.all_of).collect();
            self.add(Some(rule.resource_type.as_str()), Some(fields));
        }
        for rule in access.generic_rules {
            self.of_every_type.extend(read_fields(rule.all_of));
        }
    }

    fn apart(&mut self, payload: &JsonValue, form: &JsonValue) {
        let named = |held: Option<&JsonValue>| text(held?, "name");
        let object_type =
            named(member(payload, "objectType")).or_else(|| named(member(form, "object")));
        for held in self.each(member(form, "noOverlap")) {
            self.add(object_type.as_deref(), apart(&held));
        }
    }

    fn action(&mut self, form: &JsonValue, action: &JsonValue) {
        let contract = member(action, "contract");
        let bindings = self.each(contract.and_then(|held| member(held, "bindings")));
        let bound: BTreeMap<_, _> = bindings
            .iter()
            .filter_map(|held| text(held, "name").zip(text(held, "objectType")))
            .keyed();
        self.unread |= bound.len() != bindings.len();
        let rules: [(&str, Fields); 2] = [("unique", unique), ("noOverlap", apart)];
        for (rule, fields) in rules {
            for held in self.each(member(form, rule)) {
                let object_type = text(&held, "binding").and_then(|name| bound.get(&name));
                self.add(object_type.map(String::as_str), fields(&held));
            }
        }
        match member(action, "review").map(JsonValue::decode::<ReviewMapping>) {
            None => {}
            Some(Ok(review)) => self.add(
                Some(review.subject_type.as_str()),
                Some(vec![review.graph_property.as_str().to_owned()]),
            ),
            Some(Err(_unread)) => self.unread = true,
        }
    }
}
