use std::collections::{BTreeMap, BTreeSet};

use norn_ir::v2::review::ReviewMapping;
use norn_ir::{
    AccessCondition, AccessIr, ArtifactEnvelope, ArtifactKind, ArtifactPayload, JsonValue,
};
use serde::Deserialize;
use serde::de::DeserializeOwned;

use crate::entity_instance::EffectiveObjectType;
use crate::inherited_rules::member;
use crate::v2_ext::EXTENSION_KEY;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct JudgedFields {
    of_type: BTreeMap<String, BTreeSet<String>>,
    of_every_type: BTreeSet<String>,
    unread: bool,
}

#[derive(Deserialize)]
struct Bound {
    name: String,
    #[serde(rename = "objectType")]
    object_type: String,
}

#[derive(Deserialize)]
struct Unique {
    binding: String,
    fields: Vec<String>,
}

#[derive(Deserialize)]
struct Apart {
    binding: Option<String>,
    #[serde(default, alias = "partitionBy")]
    partition: Vec<String>,
    start: String,
    end: String,
}

impl Apart {
    fn fields(self) -> impl Iterator<Item = String> {
        self.partition.into_iter().chain([self.start, self.end])
    }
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

    fn add(&mut self, object_type: Option<&str>, fields: impl IntoIterator<Item = String>) {
        let Some(object_type) = object_type else {
            self.unread = true;
            return;
        };
        let held = self.of_type.entry(object_type.to_owned()).or_default();
        held.extend(fields);
    }

    fn each<T: DeserializeOwned>(&mut self, held: Option<&JsonValue>) -> Vec<T> {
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
            self.add(Some(rule.resource_type.as_str()), read_fields(rule.all_of));
        }
        for rule in access.generic_rules {
            self.of_every_type.extend(read_fields(rule.all_of));
        }
    }

    fn apart(&mut self, payload: &JsonValue, form: &JsonValue) {
        let named = |held: Option<&JsonValue>| {
            let name = held.and_then(|held| member(held, "name"));
            name.and_then(|name| name.decode::<String>().ok())
        };
        let object_type =
            named(member(payload, "objectType")).or_else(|| named(member(form, "object")));
        for apart in self.each::<Apart>(member(form, "noOverlap")) {
            self.add(object_type.as_deref(), apart.fields());
        }
    }

    fn action(&mut self, form: &JsonValue, action: &JsonValue) {
        let contract = member(action, "contract");
        let bound = self.each::<Bound>(contract.and_then(|held| member(held, "bindings")));
        let type_of = |name: &str| {
            let held = bound.iter().find(|held| held.name == name);
            held.map(|held| held.object_type.as_str())
        };
        for unique in self.each::<Unique>(member(form, "unique")) {
            self.add(type_of(&unique.binding), unique.fields);
        }
        for apart in self.each::<Apart>(member(form, "noOverlap")) {
            let object_type = apart.binding.as_deref().and_then(type_of);
            self.add(object_type, apart.fields());
        }
        match member(action, "review").map(JsonValue::decode::<ReviewMapping>) {
            None => {}
            Some(Ok(review)) => self.add(
                Some(review.subject_type.as_str()),
                [review.graph_property.as_str().to_owned()],
            ),
            Some(Err(_unread)) => self.unread = true,
        }
    }
}
