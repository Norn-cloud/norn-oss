use std::collections::{BTreeMap, BTreeSet};

use norn_ir::access::SeparationOfDutiesDecl;
use norn_ir::{ArtifactEnvelope, ArtifactPayload, JsonValue, Property, PropertyId};

use super::super::sod::{audit_stamp_props, writes_host_stamp};
use super::super::{
    ExtractedSet, V2_EXT_KEY, effective_object_properties, v2_json_array, v2_json_get, v2_json_str,
};
use super::cancellation::lineage_names;

pub(super) struct StampedWrites<'a> {
    pub(super) action_id: &'a str,
    pub(super) lifecycle: &'a str,
    pub(super) decl: &'a JsonValue,
    pub(super) binding: &'a str,
    pub(super) kind: &'a str,
    pub(super) writes: Vec<&'a JsonValue>,
}

pub(super) fn check(
    set: &ExtractedSet,
    artifacts: &[ArtifactEnvelope],
    stamps: &StampedWrites<'_>,
) -> Result<(), String> {
    if stamps.writes.is_empty() {
        return Ok(());
    }
    if !declared_stop(set, stamps) {
        return Err(format!(
            "`{}` is not declared as an `emergencyStop` for `{}`",
            stamps.action_id, stamps.kind
        ));
    }
    if set
        .actions
        .iter()
        .filter(|action| action.action_id == stamps.action_id)
        .count()
        != 1
    {
        return Err(format!("`{}` is defined more than once", stamps.action_id));
    }
    let ty = set
        .object_types
        .get(stamps.kind)
        .ok_or_else(|| format!("`{}` is not declared", stamps.kind))?;
    let allowed = audit_stamp_props(set, ty);
    let related = related_names(set, stamps.kind);
    let mut fields = BTreeSet::new();
    for write in &stamps.writes {
        let field = v2_json_str(write, "property").ok_or("it holds a write without a field")?;
        if v2_json_str(write, "binding") != Some(stamps.binding)
            || v2_json_str(write, "objectType") != Some(stamps.kind)
        {
            return Err(format!("field `{field}` belongs to another record"));
        }
        if !fields.insert(field) {
            return Err(format!("field `{field}` is written twice"));
        }
        if !v2_json_get(write, "rule").is_some_and(|rule| writes_host_stamp(stamps.decl, rule)) {
            return Err(format!(
                "field `{field}` gets something other than the acting person or the current time"
            ));
        }
        if !allowed.contains(field) {
            return Err(format!(
                "field `{field}` is not a plain text, date or time, or it is a key, a status, protected or read by an access rule"
            ));
        }
        if !starts_empty(set, &related, field) {
            return Err(format!(
                "field `{field}` may hold a value before the stop; make it optional, without a default or a calculation"
            ));
        }
    }
    for field in fields {
        let search = Search {
            field,
            folded: folded(field),
            set,
            related: &related,
            stamps,
        };
        if let Some(artifact) = artifacts.iter().find(|item| search.finds(item)) {
            return Err(format!(
                "field `{field}` is also used by `{}`",
                artifact.artifact_id
            ));
        }
    }
    Ok(())
}

fn related_names<'a>(set: &'a ExtractedSet, kind: &'a str) -> BTreeSet<&'a str> {
    let mut related = lineage_names(set, kind);
    for name in set.object_types.keys() {
        if lineage_names(set, name).contains(kind) {
            related.insert(name);
        }
    }
    let mut pending: Vec<&str> = related
        .iter()
        .filter_map(|name| set.object_types.get(*name))
        .flat_map(|def| def.implements.iter().map(norn_ir::InterfaceName::as_str))
        .collect();
    while let Some(name) = pending.pop() {
        if related.insert(name)
            && let Some(interface) = set.interfaces.get(name)
        {
            pending.extend(interface.extends.iter().map(norn_ir::InterfaceName::as_str));
        }
    }
    related
}

fn declared_stop(set: &ExtractedSet, stamps: &StampedWrites<'_>) -> bool {
    set.policies
        .iter()
        .flat_map(|policy| &policy.separation_of_duties)
        .any(|decl| {
            matches!(
                decl,
                SeparationOfDutiesDecl::EmergencyStop {
                    action,
                    resource_type,
                    binding,
                    lifecycle,
                } if action == stamps.action_id
                    && resource_type.as_str() == stamps.kind
                    && binding.as_deref().is_none_or(|name| name == stamps.binding)
                    && lifecycle.as_ref().map_or("status", PropertyId::as_str) == stamps.lifecycle
            )
        })
}

fn extension_properties<'a>(set: &'a ExtractedSet, name: &str) -> Option<&'a JsonValue> {
    let object = v2_json_get(set.entity_v2_extensions.get(name)?, "object")?;
    v2_json_get(object, "properties")
}

fn starts_empty(set: &ExtractedSet, related: &BTreeSet<&str>, field: &str) -> bool {
    let empty = |prop: &Property| {
        prop.constraints.nullable
            && prop.default.is_none()
            && prop.computed.is_none()
            && prop.origin.is_none()
    };
    let plain = |copy: &JsonValue| {
        copy.as_object().is_some_and(|members| {
            members
                .keys()
                .all(|key| matches!(key.as_str(), "type" | "description"))
        }) && v2_json_get(copy, "type").and_then(|ty| v2_json_str(ty, "kind")) == Some("option")
    };
    related.iter().all(|name| {
        set.object_types.get(*name).is_none_or(|def| {
            effective_object_properties(set, def)
                .into_iter()
                .filter(|prop| prop.id.as_str() == field)
                .all(empty)
        }) && extension_properties(set, name)
            .and_then(|props| v2_json_get(props, field))
            .is_none_or(plain)
    })
}

fn folded(text: &str) -> String {
    text.chars()
        .filter(|c| !matches!(c, '_' | '-'))
        .flat_map(char::to_lowercase)
        .collect()
}

struct Search<'a> {
    field: &'a str,
    folded: String,
    set: &'a ExtractedSet,
    related: &'a BTreeSet<&'a str>,
    stamps: &'a StampedWrites<'a>,
}

impl Search<'_> {
    fn finds(&self, artifact: &ArtifactEnvelope) -> bool {
        let payload = artifact.payload.to_json_value();
        let allowed = match &artifact.payload {
            ArtifactPayload::Labels(_) => return false,
            ArtifactPayload::Entity(_) => self.declarations(&payload),
            ArtifactPayload::Action(_) => self.action_places(&payload),
            ArtifactPayload::Relation(_)
            | ArtifactPayload::Rule(_)
            | ArtifactPayload::Connector(_)
            | ArtifactPayload::Widget(_)
            | ArtifactPayload::Customization(_)
            | ArtifactPayload::Setting(_)
            | ArtifactPayload::BusinessPack(_)
            | ArtifactPayload::Policy(_)
            | ArtifactPayload::Derived(_)
            | ArtifactPayload::SourceSchema(_)
            | ArtifactPayload::Mapping(_)
            | ArtifactPayload::Law(_)
            | ArtifactPayload::DefinedConcept(_)
            | ArtifactPayload::Model(_) => Vec::new(),
        };
        self.strays(&payload, &allowed)
    }

    fn unrelated(&self, name: &str) -> bool {
        self.set.object_types.contains_key(name) && !BTreeSet::contains(self.related, name)
    }

    fn strays(&self, value: &JsonValue, allowed: &[&str]) -> bool {
        let stray = |text: &str| {
            folded(text).contains(&self.folded) && !allowed.iter().any(|ok| std::ptr::eq(*ok, text))
        };
        match value {
            JsonValue::String(text) => stray(text),
            JsonValue::Array(items) => items.iter().any(|item| self.strays(item, allowed)),
            JsonValue::Object(members) => {
                self.takes_whole_record(value)
                    || members
                        .iter()
                        .any(|(name, member)| stray(name) || self.strays(member, allowed))
            }
            JsonValue::Null | JsonValue::Bool(_) | JsonValue::Number(_) => false,
        }
    }

    fn takes_whole_record(&self, value: &JsonValue) -> bool {
        matches!(
            v2_json_str(value, "key"),
            Some("triggerBefore" | "triggerAfter" | "triggerChanges")
        ) && v2_json_str(value, "objectType").is_none_or(|name| !self.unrelated(name))
    }

    fn declarations<'v>(&self, payload: &'v JsonValue) -> Vec<&'v str> {
        let Some(ty) = v2_json_get(payload, "objectType") else {
            return Vec::new();
        };
        let Some(name) = v2_json_str(ty, "name")
            .filter(|name| *name == self.stamps.kind || self.unrelated(name))
        else {
            return Vec::new();
        };
        let copied = v2_json_get(payload, "extensions")
            .and_then(|ext| v2_json_get(ext, V2_EXT_KEY))
            .and_then(|ext| v2_json_get(ext, "object"))
            .filter(|object| v2_json_str(object, "name") == Some(name))
            .and_then(|object| v2_json_get(object, "properties")?.as_object())
            .and_then(|props| props.get_key_value(self.field))
            .map(|(id, _)| id.as_str());
        let declared: Vec<_> = v2_json_array(ty, "properties")
            .iter()
            .filter_map(|prop| v2_json_str(prop, "id"))
            .filter(|id| *id == self.field)
            .collect();
        if declared.len() > 1 {
            return Vec::new();
        }
        declared.into_iter().chain(copied).collect()
    }

    fn other_bindings<'v>(&self, decl: &'v JsonValue) -> BTreeMap<&'v str, &'v str> {
        let bindings =
            v2_json_get(decl, "contract").map_or_default(|c| v2_json_array(c, "bindings"));
        let mut others = BTreeMap::new();
        for binding in bindings {
            let (Some(name), Some(ty)) = (
                v2_json_str(binding, "name"),
                v2_json_str(binding, "objectType"),
            ) else {
                return BTreeMap::new();
            };
            if others.insert(name, ty).is_some() {
                return BTreeMap::new();
            }
        }
        others.retain(|_, ty| self.unrelated(ty));
        others
    }

    fn action_places<'v>(&self, payload: &'v JsonValue) -> Vec<&'v str> {
        let Some(decl) = v2_json_get(payload, "extensions")
            .and_then(|ext| v2_json_get(ext, V2_EXT_KEY))
            .and_then(|ext| v2_json_get(ext, "action"))
        else {
            return Vec::new();
        };
        let others = self.other_bindings(decl);
        let own = v2_json_str(payload, "actionId") == Some(self.stamps.action_id);
        let mut places = Vec::new();
        for write in v2_json_array(decl, "writes") {
            let elsewhere = v2_json_str(write, "binding").and_then(|name| others.get(name));
            if v2_json_str(write, "property") == Some(self.field)
                && ((own && self.stamps.writes.contains(&write))
                    || (elsewhere.is_some()
                        && v2_json_str(write, "objectType") == elsewhere.copied()))
            {
                places.extend(v2_json_str(write, "property"));
                places.extend(
                    v2_json_get(write, "rule").and_then(|rule| v2_json_str(rule, "ruleId")),
                );
            }
        }
        self.typed_reads(decl, &others, &BTreeSet::new(), &mut places);
        places
    }

    fn typed_reads<'v>(
        &self,
        value: &'v JsonValue,
        others: &BTreeMap<&str, &str>,
        aliases: &BTreeSet<&str>,
        places: &mut Vec<&'v str>,
    ) {
        match value {
            JsonValue::Array(items) => {
                for item in items {
                    self.typed_reads(item, others, aliases, places);
                }
            }
            JsonValue::Object(members) => {
                let inner = if members.contains_key("program") {
                    &sliced_aliases(v2_json_array(value, "slice"), others)
                } else {
                    aliases
                };
                for (name, member) in members {
                    if name == "path"
                        && v2_json_get(member, "hops").is_none()
                        && v2_json_str(member, "alias")
                            .is_some_and(|alias| BTreeSet::contains(inner, alias))
                    {
                        places.extend(
                            v2_json_str(member, "property").filter(|read| *read == self.field),
                        );
                    }
                    self.typed_reads(member, others, inner, places);
                }
            }
            JsonValue::Null | JsonValue::Bool(_) | JsonValue::Number(_) | JsonValue::String(_) => {}
        }
    }
}

fn sliced_aliases<'v>(slice: &'v [JsonValue], others: &BTreeMap<&str, &str>) -> BTreeSet<&'v str> {
    slice
        .iter()
        .filter(|entry| v2_json_str(entry, "key") == Some("triggerObject"))
        .filter_map(|entry| {
            Some((
                v2_json_str(entry, "name")?,
                v2_json_str(entry, "objectType")?,
            ))
        })
        .filter(|(name, ty)| {
            let same = slice
                .iter()
                .filter(|entry| v2_json_str(entry, "name") == Some(*name));
            others.get(name) == Some(ty) && same.count() == 1
        })
        .map(|(name, _)| name)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::super::run_external_settlement_check;
    use crate::red_team::{ExtractedSet, extract_set};
    use norn_ir::entity_v2::object::{DefaultValue, PropertyOrigin};
    use norn_ir::{ArtifactEnvelope, ArtifactKind, ArtifactPayload, JsonValue};
    use norn_testkit::hegel::generators as gs;
    use std::collections::BTreeMap;

    const BASE: &str = include_str!("../../../tests/fixtures/sod/stop_stamps.json");
    const FIELD: &str = "rejected_by";
    const KINDS: [ArtifactKind; 17] = [
        ArtifactKind::Entity,
        ArtifactKind::Relation,
        ArtifactKind::Action,
        ArtifactKind::Rule,
        ArtifactKind::Connector,
        ArtifactKind::Widget,
        ArtifactKind::Customization,
        ArtifactKind::Setting,
        ArtifactKind::BusinessPack,
        ArtifactKind::Policy,
        ArtifactKind::Derived,
        ArtifactKind::SourceSchema,
        ArtifactKind::Mapping,
        ArtifactKind::Law,
        ArtifactKind::DefinedConcept,
        ArtifactKind::Labels,
        ArtifactKind::Model,
    ];

    fn base() -> Vec<ArtifactEnvelope> {
        serde_json::from_str(BASE).unwrap()
    }

    fn problem(set: &ExtractedSet, artifacts: &[ArtifactEnvelope]) -> Option<String> {
        let mut errors = Vec::new();
        let found = run_external_settlement_check(set, artifacts, &mut errors);
        assert!(errors.is_empty(), "{errors:?}");
        found
            .into_iter()
            .find(|finding| finding.action_id == "pay.reject")
            .map(|finding| finding.stamp_problem.unwrap_or_default())
    }

    fn texts(value: &JsonValue) -> usize {
        match value {
            JsonValue::String(_) => 1,
            JsonValue::Array(items) => items.iter().map(texts).sum(),
            JsonValue::Object(members) => {
                members.len() + members.values().map(texts).sum::<usize>()
            }
            JsonValue::Null | JsonValue::Bool(_) | JsonValue::Number(_) => 0,
        }
    }

    fn hit(left: &mut Option<usize>) -> bool {
        let here = *left == Some(0);
        *left = left.and_then(|count| count.checked_sub(1));
        here
    }

    fn renamed(value: &JsonValue, left: &mut Option<usize>, to: &str) -> JsonValue {
        match value {
            JsonValue::String(text) => {
                JsonValue::String(if hit(left) { to } else { text.as_str() }.to_owned())
            }
            JsonValue::Array(items) => {
                JsonValue::Array(items.iter().map(|item| renamed(item, left, to)).collect())
            }
            JsonValue::Object(members) => {
                let mut out = BTreeMap::new();
                for (name, member) in members {
                    let name = if hit(left) { to } else { name.as_str() };
                    out.insert(name.to_owned(), renamed(member, left, to));
                }
                JsonValue::Object(out)
            }
            JsonValue::Null | JsonValue::Bool(_) | JsonValue::Number(_) => value.clone(),
        }
    }

    fn other_rule_name(value: &JsonValue) -> bool {
        match value {
            JsonValue::String(text) => text == "pay.leave.write.leave.rejected_by",
            JsonValue::Array(items) => items.iter().any(other_rule_name),
            JsonValue::Object(members) => members.values().any(other_rule_name),
            JsonValue::Null | JsonValue::Bool(_) | JsonValue::Number(_) => false,
        }
    }

    #[test]
    fn any_other_mention_of_a_stamp_refuses_the_stop() {
        let artifacts = base();
        let set = extract_set(&artifacts);
        assert_eq!(problem(&set, &artifacts), None);
        crate::hegel(2, |tc| {
            let to = tc.draw(gs::sampled_from(vec![
                FIELD.to_owned(),
                "transfer__rejected_by".to_owned(),
                "rejectedBy".to_owned(),
                "last.REJECTED-BY.name".to_owned(),
            ]));
            for (index, artifact) in artifacts.iter().enumerate() {
                let payload = artifact.payload.to_json_value();
                for place in 0..texts(&payload) {
                    let changed = renamed(&payload, &mut Some(place), &to);
                    if texts(&changed) != texts(&payload) {
                        continue;
                    }
                    let free = changed == payload
                        || (other_rule_name(&payload) && !other_rule_name(&changed));
                    let mut edited = artifacts.clone();
                    edited[index].payload =
                        ArtifactPayload::from_kind_json(&artifact.kind(), changed).unwrap();
                    assert_eq!(
                        problem(&set, &edited).is_none(),
                        free,
                        "{} {place} {to}",
                        artifact.artifact_id
                    );
                }
            }
            for kind in &KINDS {
                let mut edited = artifacts.clone();
                let mut added = artifacts[0].clone();
                "other.reader".clone_into(&mut added.artifact_id);
                added.payload = ArtifactPayload::from_kind_object(
                    kind,
                    BTreeMap::from([("source".to_owned(), JsonValue::String(to.clone()))]),
                );
                edited.push(added);
                let found = problem(&set, &edited);
                if *kind == ArtifactKind::Labels {
                    assert_eq!(found, None);
                } else {
                    assert!(found.unwrap().contains("also used by `other.reader`"));
                }
            }
        });
    }

    #[test]
    fn a_stamp_that_can_hold_an_earlier_value_refuses_the_stop() {
        let artifacts = base();
        crate::hegel(8, |tc| {
            let mut set = extract_set(&artifacts);
            let way = tc.draw(gs::integers::<usize>().max_value(7));
            let ty = set.object_types.get_mut("pay.Transfer").unwrap();
            let prop = ty
                .properties
                .iter_mut()
                .find(|prop| prop.id.as_str() == FIELD)
                .unwrap();
            match way {
                0 => prop.default = Some(DefaultValue(JsonValue::String("nobody".to_owned()))),
                1 => prop.origin = Some(PropertyOrigin::Caller),
                2 => prop.origin = Some(PropertyOrigin::Default),
                3 => prop.constraints.nullable = false,
                _ => {
                    let key = ["default", "computed", "origin", "type"][way - 4];
                    let ext = set.entity_v2_extensions.get_mut("pay.Transfer").unwrap();
                    let mut at = ext;
                    for name in ["object", "properties", FIELD] {
                        let JsonValue::Object(members) = at else {
                            panic!("{name}");
                        };
                        at = members.get_mut(name).unwrap();
                    }
                    let JsonValue::Object(members) = at else {
                        panic!("{key}");
                    };
                    members.insert(
                        key.to_owned(),
                        JsonValue::Object(BTreeMap::from([(
                            "kind".to_owned(),
                            JsonValue::String("text".to_owned()),
                        )])),
                    );
                }
            }
            let found = problem(&set, &artifacts).unwrap();
            assert!(found.contains("may hold a value"), "{way} {found}");
        });
    }
}
