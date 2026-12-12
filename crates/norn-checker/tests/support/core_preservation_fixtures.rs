//! Shared fixture loaders and builders for registry pack tests.

use crate::checker_fixture::check_set;
use crate::ir_fixture as ir;
use std::fs;
use std::path::{Path, PathBuf};

use norn_checker::Diagnostic;
use norn_ir::ArtifactEnvelope;
use serde_json::{Value, json};

pub(crate) fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

#[allow(
    clippy::panic,
    reason = "test fixture loader panics on unreadable or malformed JSON"
)]
pub(crate) fn read_json(path: &Path) -> Value {
    let text = fs::read_to_string(path)
        .unwrap_or_else(|error| panic!("{} should be readable: {error}", path.display()));
    serde_json::from_str(&text)
        .unwrap_or_else(|error| panic!("{} should be valid JSON: {error}", path.display()))
}

#[allow(clippy::expect_used, reason = "test fixture envelope must decode")]
pub(crate) fn decode_envelopes(values: Vec<Value>) -> Vec<ArtifactEnvelope> {
    values
        .into_iter()
        .map(|value| serde_json::from_value(value).expect("artifact envelope decodes"))
        .collect()
}

#[allow(
    clippy::expect_used,
    clippy::panic,
    reason = "test fixture pack directory must exist and be readable"
)]
pub(crate) fn load_pack_values(pack: &str) -> Vec<Value> {
    let dir = repo_root()
        .join("registry/packs")
        .join(pack)
        .join("artifacts");
    let mut paths: Vec<PathBuf> = fs::read_dir(&dir)
        .unwrap_or_else(|error| panic!("{} should exist: {error}", dir.display()))
        .map(|entry| entry.expect("artifact entry").path())
        .collect();
    paths.sort();
    paths.iter().map(|path| read_json(path)).collect()
}

pub(crate) fn registry_base(extra_rea: &[&str], extra_core: &[&str]) -> Vec<Value> {
    let rea = repo_root().join("registry/packs/rea/artifacts");
    let core = repo_root().join("registry/core/artifacts");
    let interfaces = [
        "core.Agent.interface.json",
        "core.AgentRole.interface.json",
        "core.Resource.interface.json",
        "core.Commitment.interface.json",
        "core.Hold.interface.json",
        "core.EconomicEvent.interface.json",
        "core.LedgerEffect.interface.json",
        "core.Claim.interface.json",
    ];
    let catalogs = [
        "core.value_types.entity.json",
        "std.value_types.entity.json",
        "core.units.json",
        "core.time.json",
        "core.profile.json",
    ];
    let mut values: Vec<_> = interfaces
        .iter()
        .chain(extra_rea)
        .map(|name| read_json(&rea.join(name)))
        .chain(
            extra_core
                .iter()
                .chain(&catalogs)
                .map(|name| read_json(&core.join(name))),
        )
        .collect();
    values.push(read_json(
        &repo_root().join("registry/privacy/artifacts/privacy.markings.entity.json"),
    ));
    values
}

fn core_base_values() -> Vec<Value> {
    let mut values = registry_base(
        &[
            "core.HoldableResource.interface.json",
            "core.ValuedEvent.interface.json",
            "core.ValuedLedgerEffect.interface.json",
            "core.ReversibleEvent.interface.json",
            "core.EconomicEvent.reversal_matches_original.law.json",
            "core.Hold.measure_matches_resource.law.json",
            "core.HoldableResource.open_holds_within_quantity.law.json",
            "core.ReversibleEvent.no_reversal_of_reversal.law.json",
            "core.ReversibleEvent.reversal_flag_requires_link.law.json",
            "core.ValuedEvent.effects_balance.law.json",
            "core.ValuedLedgerEffect.currency_matches_event.law.json",
            "rea.profile.json",
        ],
        &["core.TimeInterval.interface.json"],
    );
    values.push(
        ir::Envelope::draft(
            "core.extra_markings.entity",
            "entity",
            "core",
            "Core extra markings",
            "0.1.0",
        )
        .active()
        .payload(json!({
            "entityVersion": "2.0",
            "markings": [
                {
                    "id": "pii.personal",
                    "label": "Personal PII",
                    "severity": "high",
                    "category": "pii.personal",
                    "mask": { "kind": "redacted" }
                }
            ]
        })),
    );
    values
}

pub(crate) fn check_over_core(artifacts: Vec<Value>) -> Vec<Diagnostic> {
    check_set(
        &decode_envelopes(artifacts),
        &decode_envelopes(core_base_values()),
    )
}

#[allow(
    clippy::panic,
    reason = "test fixture lookup panics if artifact is missing"
)]
pub(crate) fn find_mut<'a>(values: &'a mut [Value], artifact_id: &str) -> &'a mut Value {
    values
        .iter_mut()
        .find(|value| value["artifactId"] == artifact_id)
        .unwrap_or_else(|| panic!("fixture {artifact_id} not found"))
}
