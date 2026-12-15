//! Advisory evidence produced by native definition planning and the CLI.

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::{ArtifactEnvelope, PropertyTypeName};
use serde_json::{Value, json};

use crate::entity_scopes::{ScopedViews, scope_key};

fn analyze(
    candidates: &[ArtifactEnvelope],
    base: &[ArtifactEnvelope],
    pool: &[ArtifactEnvelope],
) -> Value {
    let coverage = crate::mapping::collect_mapping_coverage(candidates, base);
    let diagnostics = crate::lint::lint_artifact_set(&crate::lint::LintInput {
        artifacts: candidates,
        base,
        coverage: &coverage,
    });
    let findings: Vec<_> = diagnostics.iter().map(crate::Diagnostic::to_json).collect();
    json!({
        "redTeam": crate::red_team::analyze_red_team(pool).to_json_value(),
        "governance": {"status": "no_declared_facts"},
        "dependencyMarkings": crate::markings::dependency_markings(pool),
        "ontologyLint": {"format":"norn-checker/ontology-lint@1","count":findings.len(),"findings":findings},
        "derivedChecks": []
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
    representatives
        .into_values()
        .map(|artifact| {
            let view = views.known(artifact);
            let candidates: Vec<_> = view.candidates().iter().map(|a| (**a).clone()).collect();
            let installed: Vec<_> = view.installed().iter().map(|a| (**a).clone()).collect();
            let pool: Vec<_> = view
                .pool()
                .iter()
                .map(|artifact| (**artifact).clone())
                .collect();
            json!({"scope": artifact.scope, "checks": analyze(&candidates, &installed, &pool)})
        })
        .collect()
}
