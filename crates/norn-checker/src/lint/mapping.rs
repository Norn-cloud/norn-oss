//! Mapping coverage lint rules (`NORN-MAP-001`..`NORN-MAP-003`).

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::{ObjectTypeDef, ObjectTypeName, Property};

use super::coverage::{MappingCoverage, MemberRef};
use super::finding;
use super::model::{LintSet, Owned};
use crate::Diagnostic;

/// Diagnostic codes of the mapping-coverage rules.
pub mod codes {
    pub const UNKNOWN_MAPPING_TARGET: &str = "ontology.lint.unknown_mapping_target";
    pub const UNMAPPED_REQUIRED_MEMBER: &str = "ontology.lint.unmapped_required_member";
    pub const UNMAPPED_SOURCE_FIELD: &str = "ontology.lint.unmapped_source_field";
}

#[must_use]
pub(crate) fn lint_mapping_coverage(set: &LintSet<'_>) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    for coverage in set.coverage {
        lint_one(set, coverage, &mut out);
    }
    out
}

fn has_str(set: &BTreeSet<&str>, key: &str) -> bool {
    set.contains(key)
}

fn lint_one(set: &LintSet<'_>, coverage: &MappingCoverage, out: &mut Vec<Diagnostic>) {
    let mapping = coverage.mapping_artifact_id.as_str();
    let target = coverage.target.as_str();
    let ancestry = set.ancestry(&coverage.target);
    if ancestry.is_empty() {
        out.push(finding(
            codes::UNKNOWN_MAPPING_TARGET,
            format!("the mapping targets object type {target}, which is not an object type of the artifact set or the installed base"),
            mapping,
            None,
        ));
        return;
    }

    let (properties, links) = target_members(set, &coverage.target, &ancestry);
    let (mut covered_props, mut covered_links) = (BTreeSet::new(), BTreeSet::new());
    for entry in &coverage.members {
        let (declared, what) = match &entry.member {
            MemberRef::Property(id) => {
                covered_props.insert(id.as_str());
                (properties.contains_key(id.as_str()), "property")
            }
            MemberRef::Link(id) => {
                covered_links.insert(id.as_str());
                (links.contains_key(id.as_str()), "link")
            }
        };
        if !declared {
            out.push(finding(
                codes::UNKNOWN_MAPPING_TARGET,
                format!("the mapping covers {what} {} of {target}, which neither {target} nor its supertypes declare", entry.member.as_str()),
                mapping,
                None,
            ));
        }
    }

    for (what, members, covered) in [
        ("property", &properties, &covered_props),
        ("link", &links, &covered_links),
    ] {
        for (&id, &req) in members {
            if req && !has_str(covered, id) {
                out.push(finding(
                    codes::UNMAPPED_REQUIRED_MEMBER,
                    format!(
                        "required {what} {id} of {target} is neither mapped nor declared as a gap"
                    ),
                    mapping,
                    None,
                ));
            }
        }
    }

    let unaccounted = coverage.unaccounted_source_fields();
    if !unaccounted.is_empty() {
        out.push(finding(
            codes::UNMAPPED_SOURCE_FIELD,
            format!(
                "source fields of {} in {} are neither mapped nor explicitly ignored: {}",
                coverage.source.entity,
                coverage.source.schema_id,
                unaccounted.join(", ")
            ),
            mapping,
            None,
        ));
    }
}

fn target_members<'s>(
    set: &'s LintSet<'_>,
    target: &ObjectTypeName,
    ancestry: &[&'s Owned<'_, ObjectTypeDef>],
) -> (BTreeMap<&'s str, bool>, BTreeMap<&'s str, bool>) {
    let mut properties = BTreeMap::new();
    if let Some(eff) = set.effective(target) {
        for p in &eff.properties {
            properties.insert(
                p.id.as_str(),
                !p.nullable && p.default().is_none() && !p.is_computed(),
            );
        }
    } else {
        let declared = ancestry.iter().flat_map(|o| o.def.properties.iter()).chain(
            ancestry
                .iter()
                .flat_map(|o| set.extensions_of(&o.def.name))
                .flat_map(|e| e.def.properties.iter()),
        );
        for p in declared {
            properties
                .entry(p.id.as_str())
                .or_insert_with(|| declared_required(p));
        }
    }
    let mut links = BTreeMap::new();
    let declared = ancestry.iter().flat_map(|o| o.def.links.iter()).chain(
        ancestry
            .iter()
            .flat_map(|o| set.extensions_of(&o.def.name))
            .flat_map(|e| e.def.links.iter()),
    );
    for l in declared {
        links.entry(l.id.as_str()).or_insert(l.cardinality.required);
    }
    (properties, links)
}

fn declared_required(p: &Property) -> bool {
    !p.constraints.nullable && p.default.is_none() && p.computed.is_none()
}
