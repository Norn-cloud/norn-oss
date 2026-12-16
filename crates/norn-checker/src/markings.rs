#![doc = " Cross-artifact checks for classification marking declarations and references."]
#![doc = ""]
#![doc = " Effective markings are unions of string IDs in the entity model and do not"]
#![doc = " need mask-policy resolution. This module validates those IDs against the"]
#![doc = " admitted base and candidate marking catalogs, plus `AccessIR` reveal clauses."]

use std::collections::BTreeSet;

use norn_ir::{ArtifactEnvelope, ArtifactPayload, EntityRoot, MarkingId, MarkingIr};

use crate::{Diagnostic, Span};

#[doc = " Stable cross-artifact marking diagnostics."]
pub(crate) mod codes {
    #[doc = " A candidate marking id is declared more than once or shadows the base."]
    pub(crate) const DUPLICATE: &str = "artifact_set.marking.duplicate";
    #[doc = " A marking reference has no declaration in the base or candidate set."]
    pub(crate) const UNKNOWN: &str = "artifact_set.marking.unknown";
}

#[doc = " Check candidate marking declarations and every string reference against"]
#[doc = " the installed base and candidate catalogs. Malformed catalog roots are"]
#[doc = " handled by the ordinary typed-root checks."]
pub(crate) fn check_references(
    candidates: &[ArtifactEnvelope],
    base: &[ArtifactEnvelope],
) -> Vec<Diagnostic> {
    let mut known = BTreeSet::new();
    for artifact in base {
        for (id, _position) in catalog_ids(artifact) {
            known.insert(id);
        }
    }

    let mut out = Vec::new();
    for artifact in candidates {
        for (id, position) in catalog_ids(artifact) {
            if !known.insert(id.clone()) {
                out.push(finding(
                    codes::DUPLICATE,
                    format!("marking id {id:?} is already declared in the base or candidate set"),
                    artifact,
                    &[
                        "payload".to_owned(),
                        "markings".to_owned(),
                        position.to_string(),
                        "id".to_owned(),
                    ],
                ));
            }
        }
    }

    for artifact in candidates {
        let mut seen = BTreeSet::new();
        for reference in collect_references(artifact) {
            let parent = reference
                .path
                .get(..reference.path.len().saturating_sub(1))
                .unwrap_or_default();
            if !seen.insert((parent.to_vec(), reference.id.clone())) {
                out.push(finding(
                    codes::DUPLICATE,
                    format!(
                        "marking reference {:?} is listed more than once",
                        reference.id
                    ),
                    artifact,
                    &reference.path,
                ));
            }
            if !known.contains(&reference.id) {
                out.push(finding(
                    codes::UNKNOWN,
                    format!(
                        "marking reference {:?} has no declaration in the base or candidate set",
                        reference.id
                    ),
                    artifact,
                    &reference.path,
                ));
            }
        }
    }
    out
}

#[doc = " Build the complete marking policy catalog from already-admitted entity"]
#[doc = " artifacts. The returned map is keyed by the typed marking id; malformed"]
#[doc = " roots are ignored because admission must reject them before read"]
#[doc = " projection."]
#[must_use]
pub fn marking_catalog_from_artifacts(
    artifacts: &[ArtifactEnvelope],
) -> std::collections::BTreeMap<MarkingId, MarkingIr> {
    marking_catalog(artifacts)
}

pub(crate) fn marking_catalog<'a>(
    artifacts: impl IntoIterator<Item = &'a ArtifactEnvelope>,
) -> std::collections::BTreeMap<MarkingId, MarkingIr> {
    let mut catalog = std::collections::BTreeMap::new();
    for artifact in artifacts {
        let Some(EntityRoot::V2Markings(root)) = entity_root(artifact) else {
            continue;
        };
        for marking in root.markings {
            catalog.entry(marking.id.clone()).or_insert(marking);
        }
    }
    catalog
}

fn catalog_ids(artifact: &ArtifactEnvelope) -> Vec<(String, usize)> {
    if !matches!(&artifact.payload, ArtifactPayload::Entity(payload) if payload.0.contains_key("markings"))
    {
        return Vec::new();
    }
    let Some(EntityRoot::V2Markings(root)) = entity_root(artifact) else {
        return Vec::new();
    };
    root.markings
        .iter()
        .enumerate()
        .map(|(position, marking)| (marking.id.as_str().to_owned(), position))
        .collect()
}

#[derive(Debug, PartialEq, Eq)]
struct MarkingReference {
    id: String,
    path: Vec<String>,
}

fn entity_root(artifact: &ArtifactEnvelope) -> Option<EntityRoot> {
    let ArtifactPayload::Entity(payload) = &artifact.payload else {
        return None;
    };
    let value = serde_json::to_value(payload.to_json_value()).ok()?;
    serde_json::from_value(value).ok()
}

#[doc = " Visit only typed marking reference locations. Extension slots carry opaque"]
#[doc = " JSON, so recursively treating every member named `markings` as a reference"]
#[doc = " would reject otherwise valid extension data."]
fn collect_references(artifact: &ArtifactEnvelope) -> Vec<MarkingReference> {
    let mut references = Vec::new();
    match &artifact.payload {
        ArtifactPayload::Entity(_) => {
            if let Some(root) = entity_root(artifact) {
                collect_entity_references(&root, &mut references);
            }
        }
        ArtifactPayload::Policy(payload) if !payload.access_version.is_absent() => {
            if let Some(rules) = payload
                .to_json_value()
                .as_object()
                .and_then(|o| o.get("rules"))
                && let Ok(rules) = serde_json::to_value(rules)
                    .and_then(serde_json::from_value::<Vec<norn_ir::access::AccessRule>>)
            {
                for (rule_index, rule) in rules.iter().enumerate() {
                    for (condition_index, condition) in rule.all_of.iter().enumerate() {
                        let norn_ir::access::AccessCondition::Marking(condition) = condition else {
                            continue;
                        };
                        let mut path = vec![
                            "payload".to_owned(),
                            "rules".to_owned(),
                            rule_index.to_string(),
                            "allOf".to_owned(),
                            condition_index.to_string(),
                            "marking".to_owned(),
                            "anyOf".to_owned(),
                        ];
                        collect_markings(&condition.any_of, &mut path, &mut references);
                    }
                }
            }
        }
        ArtifactPayload::Relation(_)
        | ArtifactPayload::Action(_)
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
        | ArtifactPayload::Labels(_)
        | ArtifactPayload::Model(_) => {}
    }
    references
}

fn collect_entity_references(root: &EntityRoot, references: &mut Vec<MarkingReference>) {
    match root {
        EntityRoot::V2(root) => {
            let mut path = vec![
                "payload".to_owned(),
                "objectType".to_owned(),
                "markings".to_owned(),
            ];
            collect_markings(&root.object_type.markings, &mut path, references);
            path.pop();
            for (index, property) in root.object_type.properties.iter().enumerate() {
                path.push("properties".to_owned());
                path.push(index.to_string());
                path.push("markings".to_owned());
                collect_markings(&property.markings, &mut path, references);
                path.truncate(2);
            }
            path.truncate(2);
            collect_link_property_references(&root.object_type.links, &mut path, references);
        }
        EntityRoot::V2Interface(root) => {
            let mut path = vec![
                "payload".to_owned(),
                "interface".to_owned(),
                "markings".to_owned(),
            ];
            collect_markings(&root.interface.markings, &mut path, references);
            path.pop();
            for (index, property) in root.interface.properties.iter().enumerate() {
                path.push("properties".to_owned());
                path.push(index.to_string());
                path.push("markings".to_owned());
                collect_markings(&property.markings, &mut path, references);
                path.truncate(2);
            }
        }
        EntityRoot::V2Extension(root) => {
            for (index, property) in root.object_type_extension.properties.iter().enumerate() {
                collect_markings(
                    &property.markings,
                    &mut vec![
                        "payload".to_owned(),
                        "objectTypeExtension".to_owned(),
                        "properties".to_owned(),
                        index.to_string(),
                        "markings".to_owned(),
                    ],
                    references,
                );
            }
            collect_link_property_references(
                &root.object_type_extension.links,
                &mut vec!["payload".to_owned(), "objectTypeExtension".to_owned()],
                references,
            );
        }
        EntityRoot::V2PropertyTypes(root) => {
            for (index, property_type) in root.property_types.iter().enumerate() {
                collect_markings(
                    &property_type.markings,
                    &mut vec![
                        "payload".to_owned(),
                        "propertyTypes".to_owned(),
                        index.to_string(),
                        "markings".to_owned(),
                    ],
                    references,
                );
            }
        }
        EntityRoot::V2Markings(_) => {}
    }
}

fn collect_link_property_references(
    links: &[norn_ir::entity_v2::link::Link],
    path: &mut Vec<String>,
    references: &mut Vec<MarkingReference>,
) {
    path.push("links".to_owned());
    for (link_index, link) in links.iter().enumerate() {
        path.push(link_index.to_string());
        path.push("properties".to_owned());
        for (property_index, property) in link.properties.iter().enumerate() {
            path.push(property_index.to_string());
            path.push("markings".to_owned());
            collect_markings(&property.markings, path, references);
            path.pop();
            path.pop();
        }
        path.pop();
        path.pop();
    }
    path.pop();
}

fn collect_markings(
    markings: &[MarkingId],
    path: &mut Vec<String>,
    references: &mut Vec<MarkingReference>,
) {
    for (index, marking) in markings.iter().enumerate() {
        path.push(index.to_string());
        references.push(MarkingReference {
            id: marking.as_str().to_owned(),
            path: path.clone(),
        });
        path.pop();
    }
}

fn finding(
    code: &str,
    message: String,
    artifact: &ArtifactEnvelope,
    path: &[String],
) -> Diagnostic {
    Diagnostic::error_at(code, message, Span::from_segments(path)).with_artifact(artifact)
}

#[doc = " Conservative artifact-level marking closure over declared dependencies."]
#[doc = " Marking checks in access predicates select data; they do not label it."]
pub(crate) fn dependency_markings(pool: &[ArtifactEnvelope]) -> serde_json::Value {
    let seeds: Vec<_> = pool
        .iter()
        .filter(|a| {
            matches!(
                a.payload,
                ArtifactPayload::Entity(_) | ArtifactPayload::SourceSchema(_)
            )
        })
        .flat_map(|a| {
            collect_references(a)
                .into_iter()
                .map(|r| (a.artifact_id.as_str(), r.id))
        })
        .collect();
    let visible: BTreeSet<_> = pool.iter().map(|a| a.artifact_id.as_str()).collect();
    let edges = pool.iter().flat_map(|a| {
        a.dependencies
            .iter()
            .filter(|d| visible.contains(d.artifact_id.as_str()))
            .map(|d| (d.artifact_id.as_str(), a.artifact_id.as_str()))
    });
    match norn_datalog::dataflow::propagate(
        seeds.iter().map(|(node, label)| (*node, label.as_str())),
        edges,
        norn_datalog::ExecBudget::default(),
    ) {
        Ok(labels) => serde_json::json!({"status":"complete","byArtifact":labels}),
        Err(error) => serde_json::json!({"status":"incomplete","diagnostic":error}),
    }
}

#[doc = " Join the labels from concrete origins read by a single sink. The origin"]
#[doc = " strings retain their identity through propagation (e.g. model lineage paths)."]
pub(crate) fn sink_markings<'a>(
    origins: impl IntoIterator<Item = (&'a str, &'a str)>,
) -> Result<BTreeSet<String>, norn_datalog::Diagnostic> {
    let budget = norn_datalog::ExecBudget::default();
    let mut seeds = BTreeSet::new();
    for origin in origins {
        seeds.insert(origin);
        if seeds.len() > budget.max_input_facts {
            return Err(norn_datalog::Diagnostic {
                code: norn_datalog::Code::BudgetExhausted,
                rule_id: None,
                symbol: None,
            });
        }
    }
    if seeds.is_empty() {
        return Ok(BTreeSet::new());
    }
    let edges: BTreeSet<_> = seeds.iter().map(|(origin, _)| (*origin, "")).collect();
    let mut labels =
        norn_datalog::dataflow::propagate(seeds, edges, norn_datalog::ExecBudget::default())?;
    Ok(labels.remove("").unwrap_or_default())
}

#[doc = " Join effective property markings for a renderer, metric, or question access path."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = " A refused Datalog evaluation yields no disclosure decision."]
pub fn path_markings<'a>(
    path: impl IntoIterator<Item = &'a crate::EffectiveProperty>,
) -> Result<BTreeSet<String>, norn_datalog::Diagnostic> {
    sink_markings(
        path.into_iter()
            .flat_map(|p| p.markings.iter().map(|m| (p.id.as_str(), m.0.as_str()))),
    )
}
