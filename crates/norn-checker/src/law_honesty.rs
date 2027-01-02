use std::collections::{BTreeMap, BTreeSet};

use norn_ir::{ArtifactEnvelope, ArtifactKind};
use serde_json::{Map, Value, json};

use crate::v2_ext::standing_laws::LawReach;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum LawEnforcementStatus {
    Enforced,
    DeclaredOnly,
}

impl LawEnforcementStatus {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Enforced => "enforced",
            Self::DeclaredOnly => "declared-only",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum LawProofStatus {
    Unknown,
    Structural,
    FrameProved,
    ExhaustiveFinite,
    BoundedChecked,
    CheckedProof,
}

impl LawProofStatus {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Unknown => "unknown",
            Self::Structural => "structural",
            Self::FrameProved => "frame-proved",
            Self::ExhaustiveFinite => "exhaustive-finite",
            Self::BoundedChecked => "bounded-checked",
            Self::CheckedProof => "checked-proof",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct LawReceiptEntry {
    pub artifact_id: String,
    pub law_id: String,
    pub enforcement: LawEnforcementStatus,
    pub proof: LawProofStatus,
    pub evidence_digest: Option<String>,
    pub reason: Option<String>,
}

impl LawReceiptEntry {
    #[must_use]
    pub fn to_json_value(&self) -> Value {
        let mut map = Map::new();
        map.insert("artifactId".to_owned(), json!(self.artifact_id));
        map.insert("lawId".to_owned(), json!(self.law_id));
        map.insert("enforcement".to_owned(), json!(self.enforcement.as_str()));
        map.insert("proof".to_owned(), json!(self.proof.as_str()));
        if let Some(digest) = &self.evidence_digest {
            map.insert("evidenceDigest".to_owned(), json!(digest));
        }
        if let Some(reason) = &self.reason {
            map.insert("reason".to_owned(), json!(reason));
        }
        Value::Object(map)
    }
}

#[must_use]
pub fn classify_law_honesty(artifacts: &[ArtifactEnvelope]) -> Vec<LawReceiptEntry> {
    classify_law_honesty_with_evidence(artifacts, &BTreeMap::new())
}

#[must_use]
pub fn classify_law_honesty_with_evidence(
    artifacts: &[ArtifactEnvelope],
    proofs: &BTreeMap<(String, String), (LawProofStatus, Option<String>)>,
) -> Vec<LawReceiptEntry> {
    let mut entries = Vec::new();
    let laws = crate::v2_ext::v2_laws(artifacts);
    let mut law_counts = BTreeMap::<(String, String), usize>::new();
    let mut artifact_digests = BTreeMap::new();
    if !proofs.is_empty() {
        let mut relevant_artifacts = BTreeSet::new();
        for law in &laws {
            let law_key = (law.artifact_id.clone(), law.law_id.clone());
            if proofs.contains_key(&law_key) {
                let count = law_counts.entry(law_key).or_default();
                *count = count.saturating_add(1);
                relevant_artifacts.insert(law.artifact_id.clone());
            }
        }
        artifact_digests =
            crate::grades::exact_unique_artifact_digests(artifacts, &relevant_artifacts);
    }
    let mut checked = v2_commit_checked(artifacts);
    for law in laws {
        let checked = checked.remove(&(law.artifact_id.clone(), law.law_id.clone()));
        let (enforcement, proof, reason) = match (law.refusal, checked) {
            (Some(refusal), _) => (
                LawEnforcementStatus::DeclaredOnly,
                LawProofStatus::Unknown,
                format!("v2 core admission refused it: {refusal}"),
            ),
            (None, true) => (
                LawEnforcementStatus::Enforced,
                LawProofStatus::Structural,
                V2_ENFORCED.to_owned(),
            ),
            (None, false) => (
                LawEnforcementStatus::DeclaredOnly,
                LawProofStatus::Structural,
                V2_UNREACHED.to_owned(),
            ),
        };
        let mut evidence_digest = None;
        let law_key = (law.artifact_id.clone(), law.law_id.clone());
        let exact_digest = artifact_digests
            .get(&law.artifact_id)
            .and_then(Option::as_deref);
        if proof != LawProofStatus::Unknown
            && law_counts.get(&law_key) == Some(&1)
            && let Some(exact_digest) = exact_digest
            && let Some((LawProofStatus::Structural, Some(digest))) = proofs.get(&law_key)
            && crate::grades::valid_digest(digest)
            && digest.strip_prefix("sha256:").unwrap_or(digest)
                == exact_digest.strip_prefix("sha256:").unwrap_or(exact_digest)
        {
            evidence_digest = Some(digest.clone());
        }
        entries.push(LawReceiptEntry {
            artifact_id: law.artifact_id,
            law_id: law.law_id,
            enforcement,
            proof,
            evidence_digest,
            reason: Some(reason),
        });
    }
    entries.sort();
    entries
}

#[must_use]
pub fn standing_law_receipts(
    artifacts: &[ArtifactEnvelope],
    base: &[ArtifactEnvelope],
) -> Vec<LawReceiptEntry> {
    crate::v2_ext::standing_laws::standing_laws(artifacts, base)
        .into_iter()
        .map(|law| {
            let (enforcement, reason) = match law.reach {
                LawReach::EverySave => (LawEnforcementStatus::Enforced, EVERY_SAVE.to_owned()),
                LawReach::EveryAction => (LawEnforcementStatus::Enforced, EVERY_ACTION.to_owned()),
                LawReach::Unused => (LawEnforcementStatus::DeclaredOnly, UNUSED.to_owned()),
                LawReach::Nowhere(reason) => (LawEnforcementStatus::DeclaredOnly, reason),
            };
            LawReceiptEntry {
                artifact_id: law.artifact_id,
                law_id: law.law_id,
                enforcement,
                proof: LawProofStatus::Unknown,
                evidence_digest: None,
                reason: Some(reason),
            }
        })
        .collect()
}

const EVERY_SAVE: &str =
    "it names a rule of its own type, which every save of such a record applies; not proved";
const EVERY_ACTION: &str = "it reads linked records, and every action that saves one of them applies it, which an import doesn't; not proved";
const UNUSED: &str = "no type of this set is one it is about or fills the list it adds up, so there is nothing to apply it to";

pub(crate) const V2_ENFORCED: &str = "v2 core program admitted by norn-core; runtime-enforced over the post-state of every v2 action commit writing its object, not proved";
pub(crate) const V2_UNREACHED: &str = "v2 core program admitted by norn-core, but it is not an entity law with a trigger-object slice, so no v2 commit evaluates it";

pub(crate) fn v2_commit_checked(artifacts: &[ArtifactEnvelope]) -> BTreeSet<(String, String)> {
    let mut checked = BTreeSet::new();
    for (artifact, payload) in crate::v2_ext::extensions(artifacts) {
        if artifact.kind() != ArtifactKind::Entity
            || !payload.get("objectType").is_some_and(Value::is_object)
        {
            continue;
        }
        for (_, rule) in crate::v2_ext::laws(&payload) {
            let triggered = !crate::v2_ext::trigger(&rule).is_empty();
            if triggered && let Some(id) = rule.get("ruleId").and_then(Value::as_str) {
                checked.insert((artifact.artifact_id.clone(), id.to_owned()));
            }
        }
    }
    checked
}

#[cfg(test)]
mod tests {
    use super::{LawProofStatus, classify_law_honesty_with_evidence};
    use norn_ir::ArtifactEnvelope;
    use std::collections::BTreeMap;

    fn fixture() -> (Vec<ArtifactEnvelope>, String, String, String) {
        let artifacts: Vec<ArtifactEnvelope> =
            serde_json::from_str(include_str!("../tests/fixtures/v2/treasury.json")).unwrap();
        let law = crate::v2_ext::v2_laws(&artifacts)
            .into_iter()
            .find(|law| law.refusal.is_none())
            .unwrap();
        let artifact = artifacts
            .iter()
            .find(|artifact| artifact.artifact_id == law.artifact_id)
            .unwrap();
        let digest = crate::obligations::exact_artifact_digest(artifact).unwrap();
        (artifacts, law.artifact_id, law.law_id, digest)
    }

    #[test]
    fn only_exact_unique_structural_evidence_is_attached() {
        let (artifacts, artifact_id, law_id, digest) = fixture();
        let proofs = BTreeMap::from([(
            (artifact_id.clone(), law_id.clone()),
            (LawProofStatus::Structural, Some(digest.clone())),
        )]);
        let receipt = classify_law_honesty_with_evidence(&artifacts, &proofs)
            .into_iter()
            .find(|entry| entry.artifact_id == artifact_id && entry.law_id == law_id)
            .unwrap();
        assert_eq!(receipt.proof, LawProofStatus::Structural);
        assert_eq!(receipt.evidence_digest.as_deref(), Some(digest.as_str()));
        assert_eq!(
            receipt.to_json_value()["proof"],
            serde_json::json!("structural")
        );
        assert_eq!(
            receipt.to_json_value()["evidenceDigest"],
            serde_json::json!(digest)
        );
    }

    #[test]
    fn stale_or_fabricated_checked_proofs_cannot_be_promoted() {
        let (artifacts, artifact_id, law_id, digest) = fixture();
        for supplied_digest in [
            Some(format!("sha256:{}", "0".repeat(64))),
            Some(digest),
            Some(format!("sha256:{}", "f".repeat(64))),
            None,
        ] {
            let proofs = BTreeMap::from([(
                (artifact_id.clone(), law_id.clone()),
                (LawProofStatus::CheckedProof, supplied_digest),
            )]);
            let receipt = classify_law_honesty_with_evidence(&artifacts, &proofs)
                .into_iter()
                .find(|entry| entry.artifact_id == artifact_id && entry.law_id == law_id)
                .unwrap();
            assert_eq!(receipt.proof, LawProofStatus::Structural);
            assert_eq!(receipt.evidence_digest, None);
            assert_ne!(receipt.to_json_value()["proof"], "checked-proof");
        }
    }

    #[test]
    fn stale_structural_digest_is_not_attached() {
        let (artifacts, artifact_id, law_id, _) = fixture();
        let proofs = BTreeMap::from([(
            (artifact_id.clone(), law_id.clone()),
            (
                LawProofStatus::Structural,
                Some(format!("sha256:{}", "0".repeat(64))),
            ),
        )]);
        let receipt = classify_law_honesty_with_evidence(&artifacts, &proofs)
            .into_iter()
            .find(|entry| entry.artifact_id == artifact_id && entry.law_id == law_id)
            .unwrap();
        assert_eq!(receipt.proof, LawProofStatus::Structural);
        assert_eq!(receipt.evidence_digest, None);
    }

    #[test]
    fn duplicate_artifact_cannot_receive_evidence_credit() {
        let (mut artifacts, artifact_id, law_id, digest) = fixture();
        let artifact = artifacts
            .iter()
            .find(|artifact| artifact.artifact_id == artifact_id)
            .unwrap()
            .clone();
        artifacts.push(artifact);
        let proofs = BTreeMap::from([(
            (artifact_id.clone(), law_id.clone()),
            (LawProofStatus::Structural, Some(digest)),
        )]);
        let receipts: Vec<_> = classify_law_honesty_with_evidence(&artifacts, &proofs)
            .into_iter()
            .filter(|entry| entry.artifact_id == artifact_id && entry.law_id == law_id)
            .collect();
        assert_eq!(receipts.len(), 2);
        assert!(receipts.iter().all(|entry| entry.evidence_digest.is_none()));
        assert!(
            receipts
                .iter()
                .all(|entry| entry.proof != LawProofStatus::CheckedProof)
        );
    }
}
