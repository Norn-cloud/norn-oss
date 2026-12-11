//! Advisory evidence produced by both native definition planning and the CLI.

use norn_ir::{ArtifactEnvelope, ArtifactKind, PropertyTypeName};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

use crate::entity_scopes::{ScopedViews, scope_key};
use crate::red_team::{GovernanceGraphFacts, analyze_governance_graph};

fn governance(pool: &[ArtifactEnvelope]) -> Value {
    let mut facts = GovernanceGraphFacts::default();
    let mut declared = false;
    for setting in pool.iter().filter(|a| a.kind() == ArtifactKind::Setting) {
        let payload = setting.payload.to_json_value();
        let Some(data) = payload
            .as_object()
            .and_then(|o| o.get("extensions"))
            .and_then(norn_ir::JsonValue::as_object)
            .and_then(|o| o.get("norn.governance/1"))
        else {
            continue;
        };
        let Some(data) = data.as_object() else {
            return json!({"status":"invalid","artifactId":setting.artifact_id});
        };
        declared = true;
        for (relation, rows) in data {
            let target = match relation.as_str() {
                "reportsTo" => &mut facts.reports_to,
                "delegatedFrom" => &mut facts.delegated_from,
                "approves" => &mut facts.approves,
                "audits" => &mut facts.audits,
                "goalSupports" => &mut facts.goal_supports,
                "goalHurts" => &mut facts.goal_hurts,
                "strictlyHigherTier" => &mut facts.strictly_higher_tier,
                _ => {
                    return json!({"status":"invalid","artifactId":setting.artifact_id,"relation":relation});
                }
            };
            let Ok(pairs) = rows.decode::<Vec<(String, String)>>() else {
                return json!({"status":"invalid","artifactId":setting.artifact_id,"relation":relation});
            };
            if pairs
                .iter()
                .any(|(a, b)| a.trim().is_empty() || b.trim().is_empty())
            {
                return json!({"status":"invalid","artifactId":setting.artifact_id,"relation":relation});
            }
            target.extend(pairs);
        }
    }
    if !declared {
        return json!({"status":"no_declared_facts"});
    }
    analyze_governance_graph(&facts).to_json_value()
}

fn analyze(
    candidates: &[ArtifactEnvelope],
    base: &[ArtifactEnvelope],
    pool: &[ArtifactEnvelope],
    anchoring: &crate::AnchoringReport,
    registry: &BTreeSet<PropertyTypeName>,
) -> Value {
    let coverage = crate::mapping::collect_mapping_coverage(candidates, base);
    let diagnostics = crate::lint::lint_artifact_set(&crate::lint::LintInput {
        artifacts: candidates,
        base,
        coverage: &coverage,
    });
    let findings: Vec<_> = diagnostics.iter().map(crate::Diagnostic::to_json).collect();
    let hygiene =
        crate::hygiene::analyze_ontology_hygiene(pool, &crate::hygiene::HygieneConfig::default());
    json!({
        "redTeam": crate::red_team::analyze_red_team(pool).to_json_value(),
        "governance": governance(pool),
        "dependencyMarkings": crate::markings::dependency_markings(pool),
        "structural": crate::structural::analyze_structural_with_base(candidates, base).to_json_value(),
        "ontologyLint": {"format":"norn-checker/ontology-lint@1","count":findings.len(),"findings":findings},
        "ontologyHygiene": hygiene.to_json_value(),
        "anchoring": anchoring.to_json_value(),
        "derivedChecks": crate::grades::derived_checks(pool, registry)
    })
}

/// Produce one deterministic report per candidate scope using its visible base.
#[must_use]
pub fn scope_reports(
    artifacts: &[ArtifactEnvelope],
    base: &[ArtifactEnvelope],
    registry: &BTreeSet<PropertyTypeName>,
) -> Vec<Value> {
    let views = ScopedViews::new(artifacts, base, registry);
    let representatives: BTreeMap<_, _> =
        artifacts.iter().map(|a| (scope_key(&a.scope), a)).collect();
    representatives.into_values().map(|artifact| {
        let view = views.known(artifact);
        let candidates: Vec<_> = view.candidates().iter().map(|a| (**a).clone()).collect();
        let installed: Vec<_> = view.installed().iter().map(|a| (**a).clone()).collect();
        let pool: Vec<_> = view.pool().iter().map(|artifact| (**artifact).clone()).collect();
        let anchoring = crate::anchoring::analyze_scope(view, &artifact.scope);
        json!({"scope":artifact.scope,"checks":analyze(&candidates, &installed, &pool, &anchoring, registry)})
    }).collect()
}
