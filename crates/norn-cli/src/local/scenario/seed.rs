#![doc = " Minimal seed step compatibility module after legacy seed synthesis removal."]

use serde::Serialize;
use serde_json::value::RawValue;

use super::ScenarioStep;

#[doc = " Target object type key for a legacy `seed` scenario step."]
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub(crate) struct SeedTargetKey(pub(crate) String);

#[doc = " Legacy declarative `seed` scenario step (removed in v2)."]
#[derive(Debug)]
pub(crate) struct SeedStep;

#[doc = " Collect seed targets (always empty after seed synthesis removal)."]
pub(crate) const fn collect_seed_targets(_steps: &[ScenarioStep]) -> Vec<SeedTargetKey> {
    Vec::new()
}

#[doc = " Synthesize seed artifacts (no-op after seed synthesis removal)."]
pub(crate) fn synthesize_seed_artifacts(
    _org: &str,
    _env: &str,
    _base_artifacts: &[Box<RawValue>],
    _app_artifacts: &[Box<RawValue>],
    seed_targets: &[SeedTargetKey],
) -> Result<Vec<Box<RawValue>>, String> {
    if !seed_targets.is_empty() {
        return Err("seed synthesis was removed in v2".to_owned());
    }
    Ok(Vec::new())
}
