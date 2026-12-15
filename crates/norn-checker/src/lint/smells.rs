//! Deterministic ontology smell rules (`NORN-OBJ-002`, `NORN-OBJ-003`, `NORN-REL-001`, `NORN-SRC-003`).

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::ObjectTypeDef;

use super::finding;
use super::fingerprint::{member_names, normalize_name};
use super::model::{LintSet, Owned};
use super::naming::snake_case;
use crate::Diagnostic;

/// Diagnostic codes of the smells.
pub mod codes {
    pub const MEGA_OBJECT: &str = "ontology.lint.mega_object";
    pub const DEEP_HIERARCHY: &str = "ontology.lint.deep_hierarchy";
    pub const WEAK_RELATIONSHIP: &str = "ontology.lint.weak_relationship";
    pub const SOURCE_MIRRORING: &str = "ontology.lint.source_mirroring";
}

pub const MEGA_OBJECT_MAX_MEMBERS: usize = 40;
pub const DEEP_HIERARCHY_MAX_DEPTH: usize = 3;
pub const SOURCE_MIRROR_MIN_SHARED: usize = 5;
pub const SOURCE_MIRROR_MIN_PERCENT: usize = 80;

const REFERENCE_SUFFIXES: [&str; 4] = ["_ids", "_id", "_ref", "_key"];

/// Deterministic thresholds for smell rules.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LintThresholds {
    pub mega_object_max_members: usize,
    pub deep_hierarchy_max_depth: usize,
    pub source_mirror_min_shared: usize,
    pub source_mirror_min_percent: usize,
}

impl Default for LintThresholds {
    fn default() -> Self {
        Self {
            mega_object_max_members: MEGA_OBJECT_MAX_MEMBERS,
            deep_hierarchy_max_depth: DEEP_HIERARCHY_MAX_DEPTH,
            source_mirror_min_shared: SOURCE_MIRROR_MIN_SHARED,
            source_mirror_min_percent: SOURCE_MIRROR_MIN_PERCENT,
        }
    }
}

#[must_use]
pub(crate) fn lint_smells(set: &LintSet<'_>, t: &LintThresholds) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    let by_snake = types_by_snake_name(set);
    let sources = source_fields(set);
    for owned in set.candidate_object_types() {
        let def = &owned.def;
        let members = def.properties.len().saturating_add(def.links.len());
        if members > t.mega_object_max_members {
            out.push(finding(
                codes::MEGA_OBJECT,
                format!(
                    "object type {} declares {members} properties and links, more than {}; split it into the concepts it combines",
                    def.name.as_str(),
                    t.mega_object_max_members
                ),
                &owned.artifact.artifact_id,
                Some(owned.at("/name")),
            ));
        }
        let chain = set.ancestry(&def.name);
        let depth = chain.len().saturating_sub(1);
        if depth > t.deep_hierarchy_max_depth {
            let path: Vec<&str> = chain.iter().map(|o| o.def.name.as_str()).collect();
            out.push(finding(
                codes::DEEP_HIERARCHY,
                format!(
                    "object type {} has {depth} supertypes ({}), more than {}; prefer interfaces or composition",
                    def.name.as_str(),
                    path.join(" -> "),
                    t.deep_hierarchy_max_depth
                ),
                &owned.artifact.artifact_id,
                Some(owned.at("/extends")),
            ));
        }
        weak_relationships(set, owned, &chain, &by_snake, &mut out);
        source_mirroring(owned, &sources, t, &mut out);
    }
    out
}

fn types_by_snake_name<'s>(set: &'s LintSet<'_>) -> BTreeMap<String, Option<&'s ObjectTypeDef>> {
    let mut by_snake = BTreeMap::new();
    for owned in &set.object_types {
        by_snake
            .entry(snake_case(owned.def.name.local_name()))
            .and_modify(|target: &mut Option<&ObjectTypeDef>| {
                if target.is_some_and(|t| t.name != owned.def.name) {
                    *target = None;
                }
            })
            .or_insert(Some(&owned.def));
    }
    by_snake
}

fn has_str(set: &BTreeSet<&str>, key: &str) -> bool {
    set.contains(key)
}

fn weak_relationships(
    set: &LintSet<'_>,
    owned: &Owned<'_, ObjectTypeDef>,
    chain: &[&Owned<'_, ObjectTypeDef>],
    types_by_snake: &BTreeMap<String, Option<&ObjectTypeDef>>,
    out: &mut Vec<Diagnostic>,
) {
    let def = &owned.def;
    let own_snake = snake_case(def.name.local_name());
    let linked: BTreeSet<&str> = chain
        .iter()
        .flat_map(|a| {
            a.def.links.iter().chain(
                set.extensions_of(&a.def.name)
                    .flat_map(|e| e.def.links.iter()),
            )
        })
        .map(|l| l.target.as_str())
        .collect();
    for (pos, prop) in def.properties.iter().enumerate() {
        let id = prop.id.as_str();
        let Some(stem) = REFERENCE_SUFFIXES.iter().find_map(|s| id.strip_suffix(*s)) else {
            continue;
        };
        if stem == own_snake {
            continue;
        }
        let Some(Some(target)) = types_by_snake.get(stem) else {
            continue;
        };
        if !has_str(&linked, target.name.as_str()) {
            out.push(finding(
                codes::WEAK_RELATIONSHIP,
                format!(
                    "property {id} of {} refers to {} by a scalar value, and no link to {} exists; model the relationship as a link",
                    def.name.as_str(),
                    target.name.as_str(),
                    target.name.as_str()
                ),
                &owned.artifact.artifact_id,
                Some(owned.at(&format!("/properties/{pos}/id"))),
            ));
        }
    }
}

fn source_fields<'c>(set: &LintSet<'c>) -> BTreeMap<(&'c str, &'c str), BTreeSet<String>> {
    let mut sources = BTreeMap::new();
    for c in set.coverage {
        sources
            .entry((c.source.schema_id.as_str(), c.source.entity.as_str()))
            .or_insert_with(|| c.source.fields.iter().map(|f| normalize_name(f)).collect());
    }
    sources
}

fn source_mirroring(
    owned: &Owned<'_, ObjectTypeDef>,
    sources: &BTreeMap<(&str, &str), BTreeSet<String>>,
    t: &LintThresholds,
    out: &mut Vec<Diagnostic>,
) {
    if sources.is_empty() {
        return;
    }
    let members = member_names(&owned.def);
    let reaches = |shared: usize, total: usize| {
        shared.saturating_mul(100) >= t.source_mirror_min_percent.saturating_mul(total)
    };
    for ((schema_id, entity), fields) in sources {
        let shared = members.intersection(fields).count();
        if shared >= t.source_mirror_min_shared
            && reaches(shared, members.len())
            && reaches(shared, fields.len())
        {
            out.push(finding(
                codes::SOURCE_MIRRORING,
                format!(
                    "object type {} mirrors source entity {entity} of {schema_id}: {shared} of its {} members match the {} fields of {entity} by name; model the business concept and map the source onto it",
                    owned.def.name.as_str(),
                    members.len(),
                    fields.len()
                ),
                &owned.artifact.artifact_id,
                Some(owned.at("/name")),
            ));
        }
    }
}
