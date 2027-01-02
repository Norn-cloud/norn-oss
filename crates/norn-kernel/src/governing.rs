use std::ops::Deref;
use std::sync::{Arc, OnceLock};

use norn_ir::ArtifactEnvelope;
use norn_ir::canonical::{HashProfile, canonical_json_of};

#[derive(Debug, Clone, Default)]
pub struct GoverningArtifacts {
    artifacts: Arc<[ArtifactEnvelope]>,
    hashes: OnceLock<Option<Vec<String>>>,
}

impl From<Vec<ArtifactEnvelope>> for GoverningArtifacts {
    fn from(artifacts: Vec<ArtifactEnvelope>) -> Self {
        Self {
            artifacts: Arc::from(artifacts),
            hashes: OnceLock::new(),
        }
    }
}

impl Deref for GoverningArtifacts {
    type Target = [ArtifactEnvelope];

    fn deref(&self) -> &Self::Target {
        &self.artifacts
    }
}

impl PartialEq for GoverningArtifacts {
    fn eq(&self, other: &Self) -> bool {
        self.artifacts == other.artifacts
    }
}

impl GoverningArtifacts {
    fn hashes(&self) -> Option<&[String]> {
        self.hashes
            .get_or_init(|| {
                self.iter()
                    .map(|artifact| {
                        let bytes = canonical_json_of(artifact).ok()?;
                        Some(HashProfile::Norn1.hash_canonical_bytes(&bytes))
                    })
                    .collect()
            })
            .as_deref()
    }

    #[must_use]
    pub fn digest(laws: Option<&Self>, settings: Option<&Self>) -> Option<String> {
        let mut hashes = Vec::new();
        for list in [laws, settings].into_iter().flatten() {
            hashes.extend(list.hashes()?);
        }
        hashes.sort_unstable();
        let encoded = canonical_json_of(&hashes).ok()?;
        Some(HashProfile::Norn1.hash_canonical_bytes(&encoded))
    }
}

#[cfg(test)]
mod tests {
    use norn_testkit::hegel::{Hegel, TestCase, generators as gs};
    use serde_json::json;

    use super::*;

    fn drawn(tc: &TestCase) -> Vec<(u8, bool)> {
        let count = tc.draw(gs::integers::<u8>().max_value(4));
        (0..count)
            .map(|_| {
                let name = tc.draw(gs::integers::<u8>().max_value(3));
                (name, tc.draw(gs::booleans()))
            })
            .collect()
    }

    fn settings(drawn: &[(u8, bool)]) -> GoverningArtifacts {
        let artifacts = drawn.iter().map(|(name, value)| {
            json!({"irVersion": "0.1", "artifactId": format!("yard.s{name}.setting"),
                "kind": "setting", "namespace": "yard", "name": format!("s{name}"),
                "version": "1.0.0", "lifecycle": "draft", "dependencies": [],
                "scope": {"orgId": "o", "environmentId": "dev"},
                "provenance": {"source": "authoring_sdk"},
                "payload": {"settingVersion": "0.1", "settingKey": format!("yard.s{name}"),
                    "valueType": "boolean", "value": value, "effectiveFrom": "2026-01-01",
                    "review": {"state": "active"}, "scopeRequired": []}})
        });
        let artifacts: Vec<_> = artifacts.collect();
        let artifacts: Vec<ArtifactEnvelope> =
            serde_json::from_value(json!(artifacts)).expect("settings");
        artifacts.into()
    }

    #[test]
    fn a_kept_digest_is_equal_only_for_the_same_artifacts() {
        Hegel::new(|tc| {
            let mut lists: Vec<_> = (0..4).map(|_| drawn(&tc)).collect();
            if tc.draw(gs::booleans()) {
                lists[2] = lists[1].iter().rev().copied().collect();
                let first = lists[0].clone();
                lists[3] = first;
            }
            let held: Vec<_> = lists.iter().map(|list| settings(list)).collect();
            let digest = |at: usize| {
                let (laws, settings) = (&held[at], &held[at + 1]);
                GoverningArtifacts::digest(Some(laws), Some(settings)).expect("digest")
            };
            let together = |at: usize| {
                let mut all = [lists[at].as_slice(), lists[at + 1].as_slice()].concat();
                all.sort_unstable();
                all
            };
            let (first, second) = (digest(0), digest(2));
            assert_eq!(first == second, together(0) == together(2));
            assert_eq!((first, second), (digest(0), digest(2)));
            let copies = (held[1].clone(), settings(&lists[0]));
            let fresh = GoverningArtifacts::digest(Some(&copies.0), Some(&copies.1));
            assert_eq!(fresh, Some(digest(0)));
            let alone = GoverningArtifacts::digest(Some(&held[0]), None).expect("digest");
            assert_eq!(alone == digest(0), lists[1].is_empty());
            let absent = GoverningArtifacts::digest(None, Some(&held[1])).expect("digest");
            assert_eq!(absent == digest(0), lists[0].is_empty());
        })
        .settings(norn_testkit::hegel_settings(256))
        .run();
    }
}
