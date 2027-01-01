use std::collections::{BTreeMap, BTreeSet};

use norn_ir::entity_v2::property::PropertyType;
use norn_ir::labels::{LabelCatalogRoot, LabelEntry, LabelTarget, is_valid_locale_tag};
use norn_ir::{ArtifactEnvelope, ArtifactKind, EntityRoot, Invariant, JsonValue};

use crate::Diagnostic;
use crate::entity_scopes::{ScopedViews, scope_key};

const MAX_LABEL_TEXT_BYTES: usize = 2048;

fn refusal_codes(artifact: &ArtifactEnvelope, mut visit: impl FnMut(&str)) {
    if !matches!(artifact.kind(), ArtifactKind::Action | ArtifactKind::Policy) {
        return;
    }
    let payload = artifact.payload.to_json_value();
    let Some(JsonValue::Array(definitions)) = payload
        .as_object()
        .and_then(|root| root.get("extensions")?.as_object())
        .and_then(|extensions| extensions.get("norn.v2/1.0.0")?.as_object())
        .and_then(|ext| ext.get("refusals"))
    else {
        return;
    };
    for def in definitions {
        if let Some(JsonValue::String(code)) = def.as_object().and_then(|obj| obj.get("code")) {
            visit(code);
        }
    }
}

fn qualified(code: &str) -> bool {
    code.contains('.')
        && code.split('.').all(|segment| {
            segment.starts_with(|c: char| c.is_ascii_lowercase())
                && segment
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
        })
}

fn is_bidi_control(ch: char) -> bool {
    matches!(
        ch,
        '\u{061C}'
            | '\u{200E}'
            | '\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2066}'..='\u{2069}'
    )
}

fn valid_ui_string_part(text: &str) -> bool {
    let trimmed = text.trim();
    !trimmed.is_empty()
        && trimmed == text
        && !text.bytes().any(|b| b < 0x20 || b == 0x7f)
        && !text.chars().any(is_bidi_control)
}

fn valid_label_text(target: &LabelTarget, text: &str) -> bool {
    if matches!(target, LabelTarget::Refusal { .. }) {
        return norn_ir::v2::refusal::check_refusal_message(text).is_ok();
    }
    let trimmed = text.trim();
    !trimmed.is_empty()
        && text.len() <= MAX_LABEL_TEXT_BYTES
        && !text.bytes().any(|b| b < 0x20 || b == 0x7f)
        && !text.chars().any(is_bidi_control)
}

fn validate_copy(entry: &LabelEntry) -> Option<&'static str> {
    let labels = &entry.label.0;
    if labels.is_empty() {
        return Some("labels.validation.blank_text");
    }
    let mut locales = BTreeSet::new();
    for (tag, text) in labels {
        if !is_valid_locale_tag(tag) {
            return Some("labels.validation.invalid_locale");
        }
        if !locales.insert(tag.to_ascii_lowercase()) {
            return Some("labels.validation.duplicate_locale");
        }
        if !valid_label_text(&entry.target, text) {
            return Some("labels.validation.invalid_payload");
        }
    }
    if let Some(texts) = &entry.description {
        let mut descriptions = BTreeSet::new();
        for (tag, text) in &texts.0 {
            let code = tag.to_ascii_lowercase();
            if !locales.contains(&code) {
                return Some("labels.validation.unlabelled_locale");
            }
            if !descriptions.insert(code) {
                return Some("labels.validation.duplicate_locale");
            }
            if !valid_label_text(&entry.target, text) {
                return Some("labels.validation.invalid_payload");
            }
        }
    }
    for tag in entry
        .review
        .keys()
        .chain(entry.aliases.keys())
        .chain(entry.plural.keys())
    {
        if !locales.contains(&tag.to_ascii_lowercase()) {
            return Some("labels.validation.unlabelled_locale");
        }
    }
    None
}

fn collect_enum_values<'a>(
    object_type: &str,
    property: &str,
    prop_type: &'a PropertyType,
    shared_types: &'a BTreeMap<String, PropertyType>,
    visited: &mut BTreeSet<&'a str>,
    targets: &mut BTreeSet<LabelTarget>,
) {
    match prop_type {
        PropertyType::Enum { values } => {
            for item in values {
                targets.insert(LabelTarget::EnumValue {
                    object_type: object_type.to_owned(),
                    property: property.to_owned(),
                    value: item.value.clone(),
                });
            }
        }
        PropertyType::Ref { name, .. } => {
            if visited.insert(name.as_str())
                && let Some(resolved) = shared_types.get(name.as_str())
            {
                collect_enum_values(
                    object_type,
                    property,
                    resolved,
                    shared_types,
                    visited,
                    targets,
                );
            }
        }
        PropertyType::Text { .. }
        | PropertyType::Integer { .. }
        | PropertyType::Decimal { .. }
        | PropertyType::DecimalBinding { .. }
        | PropertyType::Boolean {}
        | PropertyType::Timestamp { .. }
        | PropertyType::Date {}
        | PropertyType::Duration {}
        | PropertyType::Record { .. }
        | PropertyType::JsonExt { .. } => {}
    }
}

fn record_property_targets(
    owner: &str,
    prop_id: &str,
    prop_type: &PropertyType,
    shared_types: &BTreeMap<String, PropertyType>,
    targets: &mut BTreeSet<LabelTarget>,
) {
    targets.insert(LabelTarget::Property {
        object_type: owner.to_owned(),
        property: prop_id.to_owned(),
    });
    let mut visited = BTreeSet::new();
    collect_enum_values(
        owner,
        prop_id,
        prop_type,
        shared_types,
        &mut visited,
        targets,
    );
}

fn insert_rule_id(value: Option<&JsonValue>, targets: &mut BTreeSet<LabelTarget>) {
    if let Some(JsonValue::String(rule_id)) = value
        && !rule_id.is_empty()
    {
        targets.insert(LabelTarget::Rule {
            rule_id: rule_id.clone(),
        });
    }
}

fn insert_law_id(value: Option<&JsonValue>, targets: &mut BTreeSet<LabelTarget>) {
    if let Some(JsonValue::String(law_id)) = value
        && !law_id.is_empty()
    {
        targets.insert(LabelTarget::Law {
            law_id: law_id.clone(),
        });
    }
}

fn collect_rule_payload_id(node: &JsonValue, targets: &mut BTreeSet<LabelTarget>) {
    if let Some(obj) = node.as_object() {
        insert_rule_id(obj.get("ruleId"), targets);
    }
}

fn collect_v2_rules_and_laws(artifact: &ArtifactEnvelope, targets: &mut BTreeSet<LabelTarget>) {
    if artifact.kind() == ArtifactKind::Labels {
        return;
    }
    let payload = artifact.payload.to_json_value();
    let Some(root) = payload.as_object() else {
        return;
    };
    if artifact.kind() == ArtifactKind::Rule {
        insert_rule_id(root.get("ruleId"), targets);
    }
    if artifact.kind() == ArtifactKind::Policy {
        for section in ["rules", "genericRules"] {
            if let Some(JsonValue::Array(rules)) = root.get(section) {
                for rule in rules {
                    collect_rule_payload_id(rule, targets);
                }
            }
        }
    }
    if artifact.kind() == ArtifactKind::Law
        && let Some(rule) = root.get("rule")
    {
        collect_rule_payload_id(rule, targets);
    }
    let Some(v2) = root
        .get("extensions")
        .and_then(JsonValue::as_object)
        .and_then(|ext| ext.get("norn.v2/1.0.0"))
        .and_then(JsonValue::as_object)
    else {
        return;
    };
    if let Some(JsonValue::Object(action)) = v2.get("action") {
        for section in ["preconditions", "writes", "derive", "guards"] {
            if let Some(JsonValue::Array(items)) = action.get(section) {
                for item in items {
                    collect_rule_payload_id(item, targets);
                    if let Some(rule) = item.as_object().and_then(|o| o.get("rule")) {
                        collect_rule_payload_id(rule, targets);
                    }
                }
            }
        }
    }
    for key in ["laws", "invariants", "ledgers", "noOverlap"] {
        if let Some(JsonValue::Array(items)) = v2.get(key) {
            for item in items {
                if let Some(obj) = item.as_object() {
                    insert_law_id(obj.get("id"), targets);
                    insert_law_id(obj.get("lawId"), targets);
                    insert_law_id(obj.get("ruleId"), targets);
                    insert_rule_id(obj.get("ruleId"), targets);
                    if let Some(law) = obj.get("law") {
                        collect_rule_payload_id(law, targets);
                        insert_law_id(law.as_object().and_then(|l| l.get("ruleId")), targets);
                    }
                }
            }
        }
    }
    if let Some(JsonValue::Object(obj)) = v2.get("object")
        && let Some(JsonValue::Array(invs)) = obj.get("invariants")
    {
        for inv in invs {
            collect_rule_payload_id(inv, targets);
            if let Some(inv_obj) = inv.as_object() {
                insert_law_id(inv_obj.get("id"), targets);
                insert_law_id(inv_obj.get("ruleId"), targets);
            }
        }
    }
    collect_v2_view_rules(v2, targets);
}

fn collect_v2_view_rules(v2: &BTreeMap<String, JsonValue>, targets: &mut BTreeSet<LabelTarget>) {
    let views_lists = [
        v2.get("views"),
        v2.get("object")
            .and_then(JsonValue::as_object)
            .and_then(|obj| obj.get("views")),
    ];
    for views in views_lists.into_iter().flatten() {
        if let JsonValue::Array(items) = views {
            for view in items {
                if let Some(view_obj) = view.as_object() {
                    if let Some(filter) = view_obj.get("filter") {
                        collect_rule_payload_id(filter, targets);
                    }
                    if let Some(JsonValue::Array(selects)) = view_obj.get("select") {
                        for col in selects {
                            if let Some(rule) = col
                                .as_object()
                                .and_then(|c| c.get("value"))
                                .and_then(JsonValue::as_object)
                                .and_then(|v| v.get("rule"))
                            {
                                collect_rule_payload_id(rule, targets);
                            }
                        }
                    }
                }
            }
        }
    }
}

struct EntityGraph<'a> {
    direct_props: BTreeMap<&'a str, Vec<(&'a str, &'a PropertyType)>>,
    parents: BTreeMap<&'a str, Vec<&'a str>>,
}

impl<'a> EntityGraph<'a> {
    fn from_roots(roots: &'a [EntityRoot]) -> Self {
        let mut direct_props: BTreeMap<&'a str, Vec<(&'a str, &'a PropertyType)>> = BTreeMap::new();
        let mut parents: BTreeMap<&'a str, Vec<&'a str>> = BTreeMap::new();
        for root in roots {
            match root {
                EntityRoot::V2(entity) => {
                    let name = entity.object_type.name.as_str();
                    direct_props.entry(name).or_default().extend(
                        entity
                            .object_type
                            .properties
                            .iter()
                            .map(|prop| (prop.id.as_str(), &prop.property_type)),
                    );
                    let entry = parents.entry(name).or_default();
                    if let Some(base) = &entity.object_type.extends {
                        entry.push(base.as_str());
                    }
                    for iface in &entity.object_type.implements {
                        entry.push(iface.as_str());
                    }
                }
                EntityRoot::V2Interface(iface) => {
                    let name = iface.interface.name.as_str();
                    direct_props.entry(name).or_default().extend(
                        iface
                            .interface
                            .properties
                            .iter()
                            .map(|prop| (prop.id.as_str(), &prop.property_type)),
                    );
                    let entry = parents.entry(name).or_default();
                    for base in &iface.interface.extends {
                        entry.push(base.as_str());
                    }
                }
                EntityRoot::V2Extension(ext) => {
                    direct_props
                        .entry(ext.object_type_extension.target.as_str())
                        .or_default()
                        .extend(
                            ext.object_type_extension
                                .properties
                                .iter()
                                .map(|prop| (prop.id.as_str(), &prop.property_type)),
                        );
                }
                EntityRoot::V2PropertyTypes(_) | EntityRoot::V2Markings(_) => {}
            }
        }
        Self {
            direct_props,
            parents,
        }
    }

    fn collect_inherited(
        &self,
        owner: &str,
        current: &'a str,
        shared_types: &BTreeMap<String, PropertyType>,
        visited: &mut BTreeSet<&'a str>,
        seen_props: &mut BTreeSet<&'a str>,
        targets: &mut BTreeSet<LabelTarget>,
    ) {
        if !visited.insert(current) {
            return;
        }
        if let Some(props) = self.direct_props.get(current) {
            for &(prop_id, prop_type) in props {
                if seen_props.insert(prop_id) {
                    record_property_targets(owner, prop_id, prop_type, shared_types, targets);
                }
            }
        }
        if let Some(bases) = self.parents.get(current) {
            for base in bases {
                self.collect_inherited(owner, base, shared_types, visited, seen_props, targets);
            }
        }
    }
}

fn collect_entity_targets(
    roots: &[EntityRoot],
    shared_types: &BTreeMap<String, PropertyType>,
    targets: &mut BTreeSet<LabelTarget>,
) {
    let graph = EntityGraph::from_roots(roots);
    for root in roots {
        match root {
            EntityRoot::V2(entity) => {
                let name = entity.object_type.name.as_str();
                targets.insert(LabelTarget::ObjectType {
                    object_type: name.to_owned(),
                });
                let mut visited = BTreeSet::new();
                let mut seen_props = BTreeSet::new();
                graph.collect_inherited(
                    name,
                    name,
                    shared_types,
                    &mut visited,
                    &mut seen_props,
                    targets,
                );
                for inv in &entity.object_type.invariants {
                    targets.insert(LabelTarget::Law {
                        law_id: inv.id.as_str().to_owned(),
                    });
                    targets.insert(LabelTarget::Law {
                        law_id: Invariant::law_id(name, inv.id.as_str()),
                    });
                }
            }
            EntityRoot::V2Interface(iface) => {
                let name = iface.interface.name.as_str();
                targets.insert(LabelTarget::ObjectType {
                    object_type: name.to_owned(),
                });
                let mut visited = BTreeSet::new();
                let mut seen_props = BTreeSet::new();
                graph.collect_inherited(
                    name,
                    name,
                    shared_types,
                    &mut visited,
                    &mut seen_props,
                    targets,
                );
                for inv in &iface.interface.invariants {
                    targets.insert(LabelTarget::Law {
                        law_id: inv.id.as_str().to_owned(),
                    });
                    targets.insert(LabelTarget::Law {
                        law_id: Invariant::law_id(name, inv.id.as_str()),
                    });
                }
            }
            EntityRoot::V2Extension(ext) => {
                let name = ext.object_type_extension.target.as_str();
                for prop in &ext.object_type_extension.properties {
                    record_property_targets(
                        name,
                        prop.id.as_str(),
                        &prop.property_type,
                        shared_types,
                        targets,
                    );
                }
            }
            EntityRoot::V2PropertyTypes(_) | EntityRoot::V2Markings(_) => {}
        }
    }
}

fn collect_widget_pages(artifact: &ArtifactEnvelope, targets: &mut BTreeSet<LabelTarget>) {
    let payload = artifact.payload.to_json_value();
    let Some(obj) = payload.as_object() else {
        return;
    };
    let widget_id = obj
        .get("widgetId")
        .and_then(JsonValue::as_str)
        .unwrap_or(&artifact.artifact_id);
    let pages = obj
        .get("uxContract")
        .and_then(JsonValue::as_object)
        .and_then(|ux| ux.get("pages"))
        .or_else(|| obj.get("pages"));
    let Some(JsonValue::Array(pages)) = pages else {
        return;
    };
    for page in pages {
        if let Some(page_id) = page
            .as_object()
            .and_then(|p| p.get("pageId"))
            .and_then(JsonValue::as_str)
            && !page_id.is_empty()
        {
            targets.insert(LabelTarget::Page {
                widget_id: widget_id.to_owned(),
                page_id: page_id.to_owned(),
            });
        }
    }
}

#[must_use]
pub fn declared_targets<'a>(
    artifacts: impl IntoIterator<Item = &'a ArtifactEnvelope>,
) -> BTreeSet<LabelTarget> {
    let pool: Vec<&ArtifactEnvelope> = artifacts.into_iter().collect();
    let mut shared_types = BTreeMap::new();
    let mut decoded_entities = Vec::new();
    for &artifact in &pool {
        if artifact.kind() != ArtifactKind::Entity {
            continue;
        }
        let Ok(value) = serde_json::to_value(artifact.payload.to_json_value()) else {
            continue;
        };
        let Ok(root) = serde_json::from_value::<EntityRoot>(value) else {
            continue;
        };
        if let EntityRoot::V2PropertyTypes(catalog) = &root {
            for def in &catalog.property_types {
                shared_types.insert(def.name.as_str().to_owned(), def.property_type.clone());
            }
        }
        decoded_entities.push(root);
    }

    let mut targets = BTreeSet::new();
    collect_entity_targets(&decoded_entities, &shared_types, &mut targets);
    for &artifact in &pool {
        if artifact.kind() == ArtifactKind::Labels {
            continue;
        }
        refusal_codes(artifact, |code| {
            targets.insert(LabelTarget::Refusal {
                code: code.to_owned(),
            });
        });
        collect_v2_rules_and_laws(artifact, &mut targets);
        let payload = artifact.payload.to_json_value();
        match artifact.kind() {
            ArtifactKind::Action => {
                if let Some(action_id) = payload
                    .as_object()
                    .and_then(|obj| obj.get("actionId"))
                    .and_then(JsonValue::as_str)
                    && !action_id.is_empty()
                {
                    targets.insert(LabelTarget::Action {
                        action_id: action_id.to_owned(),
                    });
                }
            }
            ArtifactKind::Law => {
                let law_id = payload
                    .as_object()
                    .and_then(|obj| obj.get("id").or_else(|| obj.get("lawId")))
                    .and_then(JsonValue::as_str)
                    .unwrap_or(&artifact.artifact_id);
                if !law_id.is_empty() {
                    targets.insert(LabelTarget::Law {
                        law_id: law_id.to_owned(),
                    });
                }
            }
            ArtifactKind::Widget => {
                collect_widget_pages(artifact, &mut targets);
            }
            ArtifactKind::Entity
            | ArtifactKind::Rule
            | ArtifactKind::Policy
            | ArtifactKind::Relation
            | ArtifactKind::Connector
            | ArtifactKind::Customization
            | ArtifactKind::Setting
            | ArtifactKind::BusinessPack
            | ArtifactKind::Derived
            | ArtifactKind::SourceSchema
            | ArtifactKind::Mapping
            | ArtifactKind::DefinedConcept
            | ArtifactKind::Labels
            | ArtifactKind::Model
            | ArtifactKind::Membership => {}
        }
    }
    targets
}

fn target_is_valid(target: &LabelTarget, visible: &BTreeSet<LabelTarget>) -> bool {
    match target {
        LabelTarget::Refusal { code } => qualified(code) && visible.contains(target),
        LabelTarget::UiString {
            namespace,
            content_hash,
        } => valid_ui_string_part(namespace) && valid_ui_string_part(content_hash),
        LabelTarget::ObjectType { .. }
        | LabelTarget::Property { .. }
        | LabelTarget::EnumValue { .. }
        | LabelTarget::Action { .. }
        | LabelTarget::Rule { .. }
        | LabelTarget::Law { .. }
        | LabelTarget::Page { .. } => visible.contains(target),
    }
}

pub(crate) fn check_label_set(
    artifacts: &[ArtifactEnvelope],
    _base: &[ArtifactEnvelope],
    views: &ScopedViews<'_>,
) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    let mut definitions = BTreeMap::new();
    let mut translated = BTreeSet::new();
    for artifact in artifacts
        .iter()
        .filter(|a| a.kind() == ArtifactKind::Labels)
    {
        let Ok(root) = artifact
            .payload
            .to_json_value()
            .decode::<LabelCatalogRoot>()
        else {
            continue;
        };
        let scope = scope_key(&artifact.scope);
        let visible = definitions
            .entry(scope.clone())
            .or_insert_with(|| declared_targets(views.known(artifact).pool().iter().copied()));
        let mut seen = BTreeSet::new();
        for (index, entry) in root.entries.iter().enumerate() {
            let target_key = entry.target.key();
            let failure = if !target_is_valid(&entry.target, visible) {
                Some("labels.admission.unknown_target")
            } else if !seen.insert(&entry.target) {
                Some("labels.validation.duplicate_target")
            } else if let Some(problem) = validate_copy(entry) {
                Some(problem)
            } else if entry.label.0.keys().any(|tag| {
                !translated.insert((
                    scope.clone(),
                    root.layer_rank(),
                    target_key.clone(),
                    tag.to_ascii_lowercase(),
                ))
            }) {
                Some("labels.admission.conflicting_label")
            } else {
                None
            };
            if let Some(issue) = failure {
                out.push(Diagnostic::artifact_error(
                    issue,
                    format!("Invalid or ambiguous label entry for {target_key}"),
                    artifact,
                    format!("/payload/entries/{index}"),
                ));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use norn_testkit::finite::check_property;
    use serde_json::{Value, json};

    type TestResult<T> = Result<T, Box<dyn std::error::Error>>;

    fn artifact(
        kind: &str,
        name: &str,
        org: &str,
        payload: &Value,
    ) -> TestResult<ArtifactEnvelope> {
        Ok(serde_json::from_value(json!({
            "irVersion":"0.1","artifactId":format!("sales.{name}.{kind}"),"kind":kind,
            "namespace":"sales","name":name,"version":"1.0.0","lifecycle":"draft",
            "scope":{"orgId":org},"dependencies":[],"provenance":{"source":"authoring_sdk"},
            "payload":payload
        }))?)
    }

    fn translations(
        code: &str,
        label: &Value,
        name: &str,
        layer: &str,
    ) -> TestResult<ArtifactEnvelope> {
        artifact(
            "labels",
            name,
            "east",
            &json!({
                "labelsVersion":"0.1",
                "entries":[{"target":{"kind":"refusal","code":code},"label":label}],
                "extensions":{"norn.v2/1.0.0":{"layer":layer}}
            }),
        )
    }

    fn issues(artifacts: &[ArtifactEnvelope], base: &[ArtifactEnvelope]) -> Vec<String> {
        let views = ScopedViews::new(artifacts, base, &BTreeSet::new());
        check_label_set(artifacts, base, &views)
            .into_iter()
            .map(|d| d.code.as_str().to_owned())
            .collect()
    }

    fn all_nine_base() -> TestResult<Vec<ArtifactEnvelope>> {
        Ok(vec![
            artifact(
                "entity",
                "Types",
                "east",
                &json!({
                    "entityVersion": "2.0",
                    "propertyTypes": [
                        { "name": "sales.CycleA", "type": { "kind": "ref", "name": "sales.CycleA" } }
                    ]
                }),
            )?,
            artifact(
                "entity",
                "Trackable",
                "east",
                &json!({
                    "entityVersion": "2.0",
                    "interface": {
                        "name": "sales.Trackable",
                        "properties": [
                            { "id": "status", "type": { "kind": "enum", "values": [{ "value": "open" }, { "value": "retired" }] } },
                            { "id": "code", "type": { "kind": "text" } }
                        ]
                    }
                }),
            )?,
            artifact(
                "entity",
                "BaseDoc",
                "east",
                &json!({
                    "entityVersion": "2.0",
                    "objectType": {
                        "name": "sales.BaseDoc",
                        "properties": [
                            { "id": "title", "type": { "kind": "text" } }
                        ]
                    }
                }),
            )?,
            artifact(
                "entity",
                "Order",
                "east",
                &json!({
                    "entityVersion": "2.0",
                    "objectType": {
                        "name": "sales.Order",
                        "extends": "sales.BaseDoc",
                        "implements": ["sales.Trackable"],
                        "properties": [
                            { "id": "status", "type": { "kind": "enum", "values": [{ "value": "open" }] } },
                            { "id": "looped", "type": { "kind": "ref", "name": "sales.CycleA" } }
                        ]
                    },
                    "extensions": {
                        "norn.v2/1.0.0": {
                            "views": [{
                                "filter": { "ruleId": "sales.order.where" },
                                "select": [{ "value": { "kind": "computed", "rule": { "ruleId": "sales.order.col" } } }]
                            }]
                        }
                    }
                }),
            )?,
            artifact(
                "policy",
                "desk",
                "east",
                &json!({
                    "accessVersion": "0.1",
                    "policyId": "sales.desk",
                    "rules": [],
                    "genericRules": [{ "ruleId": "sales.generic_policy" }]
                }),
            )?,
            artifact(
                "action",
                "close",
                "east",
                &json!({
                    "actionId": "sales.close",
                    "scopeRequired": ["org"],
                    "idempotent": true,
                    "ledgered": false,
                    "inputSchema": {},
                    "outputSchema": {},
                    "extensions": {
                        "norn.v2/1.0.0": {
                            "refusals": [{ "code": "sales.closed", "category": "precondition" }]
                        }
                    }
                }),
            )?,
            artifact("rule", "check", "east", &json!({ "ruleId": "sales.check" }))?,
            artifact(
                "law",
                "positive",
                "east",
                &json!({ "id": "sales.positive" }),
            )?,
            artifact(
                "widget",
                "desk",
                "east",
                &json!({
                    "widgetVersion": "0.1",
                    "widgetId": "sales.desk",
                    "uxContract": { "pages": [{ "pageId": "overview" }] }
                }),
            )?,
        ])
    }

    #[test]
    fn only_a_visible_declared_refusal_can_own_a_translation() -> TestResult<()> {
        let code = "sales.closed";
        let policy = |org| {
            artifact(
                "policy",
                "desk",
                org,
                &json!({
                    "accessVersion":"0.1","policyId":"sales.desk","rules":[],
                    "extensions":{"norn.v2/1.0.0":{"declared":true,"refusals":[{"code":code,"category":"precondition"}]}}
                }),
            )
        };
        let labels = translations(code, &json!({"en":"Closed"}), "generic", "base")?;
        let base = [policy("east")?];
        assert_eq!(
            issues(std::slice::from_ref(&labels), &[policy("west")?]),
            ["labels.admission.unknown_target"]
        );
        assert_eq!(
            issues(std::slice::from_ref(&labels), &base),
            Vec::<String>::new()
        );
        assert!(declared_targets(&base).contains(&LabelTarget::Refusal { code: code.into() }));
        let tenant = translations(code, &json!({"EN":"Reviewed"}), "overlay", "tenant")?;
        assert_eq!(
            issues(&[labels.clone(), tenant], &base),
            Vec::<String>::new()
        );
        let layered = translations(code, &json!({"EN":"Reviewed"}), "other", "base")?;
        assert_eq!(
            issues(&[labels, layered], &base),
            ["labels.admission.conflicting_label"]
        );
        for (target, text, issue) in [
            (
                "sales.unknown",
                json!({"en":"Closed"}),
                "labels.admission.unknown_target",
            ),
            (
                code,
                json!({"EN":"Already done","en":"Closed"}),
                "labels.validation.duplicate_locale",
            ),
            (
                code,
                json!({"en":"{value}"}),
                "labels.validation.invalid_payload",
            ),
            (code, json!({}), "labels.validation.blank_text"),
        ] {
            assert_eq!(
                issues(&[translations(target, &text, "base", "base")?], &base),
                [issue]
            );
        }
        Ok(())
    }

    #[test]
    fn all_nine_label_target_kinds_validate_against_visible_definitions() -> TestResult<()> {
        let base = all_nine_base()?;
        let cases = [
            (
                json!({"kind":"objectType","objectType":"sales.Order"}),
                "Order",
                true,
            ),
            (
                json!({"kind":"objectType","objectType":"sales.Missing"}),
                "Missing",
                false,
            ),
            (
                json!({"kind":"property","objectType":"sales.Order","property":"status"}),
                "Status",
                true,
            ),
            (
                json!({"kind":"property","objectType":"sales.Order","property":"title"}),
                "Title",
                true,
            ),
            (
                json!({"kind":"property","objectType":"sales.Order","property":"code"}),
                "Code",
                true,
            ),
            (
                json!({"kind":"property","objectType":"sales.Order","property":"ghost"}),
                "Ghost",
                false,
            ),
            (
                json!({"kind":"enumValue","objectType":"sales.Order","property":"status","value":"open"}),
                "Open",
                true,
            ),
            (
                json!({"kind":"enumValue","objectType":"sales.Order","property":"status","value":"retired"}),
                "Retired",
                false,
            ),
            (
                json!({"kind":"enumValue","objectType":"sales.Order","property":"status","value":"unknown"}),
                "Bad",
                false,
            ),
            (
                json!({"kind":"action","actionId":"sales.close"}),
                "Close",
                true,
            ),
            (
                json!({"kind":"action","actionId":"sales.close_typo"}),
                "Typo",
                false,
            ),
            (json!({"kind":"rule","ruleId":"sales.check"}), "Check", true),
            (
                json!({"kind":"rule","ruleId":"sales.order.where"}),
                "Where",
                true,
            ),
            (
                json!({"kind":"rule","ruleId":"sales.order.col"}),
                "Computed",
                true,
            ),
            (
                json!({"kind":"rule","ruleId":"sales.generic_policy"}),
                "Generic",
                true,
            ),
            (
                json!({"kind":"rule","ruleId":"sales.check_typo"}),
                "Typo",
                false,
            ),
            (
                json!({"kind":"law","lawId":"sales.positive"}),
                "Positive",
                true,
            ),
            (
                json!({"kind":"law","lawId":"sales.law_typo"}),
                "Typo",
                false,
            ),
            (
                json!({"kind":"page","widgetId":"sales.desk","pageId":"overview"}),
                "Overview",
                true,
            ),
            (
                json!({"kind":"page","widgetId":"sales.desk","pageId":"missing"}),
                "Missing",
                false,
            ),
            (
                json!({"kind":"refusal","code":"sales.closed"}),
                "Closed",
                true,
            ),
            (
                json!({"kind":"refusal","code":"sales.missing"}),
                "Missing",
                false,
            ),
            (
                json!({"kind":"uiString","namespace":"studio","contentHash":"m0123456789abcdef"}),
                "Open {type} until {until}",
                true,
            ),
            (
                json!({"kind":"uiString","namespace":" ","contentHash":"m0123456789abcdef"}),
                "Bad ns",
                false,
            ),
        ];

        check_property(cases, |(target, text, should_admit)| {
            let doc = artifact(
                "labels",
                "case",
                "east",
                &json!({
                    "labelsVersion": "0.1",
                    "entries": [{ "target": target, "label": { "en": text } }]
                }),
            );
            assert!(doc.is_ok());
            if let Ok(labels_doc) = doc {
                let got = issues(std::slice::from_ref(&labels_doc), &base);
                if should_admit {
                    assert_eq!(got, Vec::<String>::new(), "expected admission for {target}");
                } else {
                    assert_eq!(
                        got,
                        ["labels.admission.unknown_target"],
                        "expected refusal for {target}"
                    );
                }
            }
        });
        Ok(())
    }
}
