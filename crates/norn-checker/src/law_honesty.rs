use std::collections::{BTreeMap, BTreeSet};

use norn_ir::{ArtifactEnvelope, ArtifactKind};
use serde_json::{Map, Value, json};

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
    let mut checked = v2_commit_checked(artifacts);
    for law in crate::v2_ext::v2_laws(artifacts) {
        let checked = checked.remove(&(law.artifact_id.clone(), law.law_id.clone()));
        let (enforcement, mut proof, mut reason) = match (law.refusal, checked) {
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
        if let Some((recorded_proof, digest)) =
            proofs.get(&(law.artifact_id.clone(), law.law_id.clone()))
        {
            proof = *recorded_proof;
            if proof == LawProofStatus::ExhaustiveFinite {
                "exhaustive finite preservation over declared row writers before the commit guard"
                    .clone_into(&mut reason);
            }
            evidence_digest.clone_from(digest);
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
    for artifact in artifacts.iter().filter(|a| a.kind() == ArtifactKind::Law) {
        let payload = crate::v2_ext::payload_json(artifact);
        let law_id = payload
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or(&artifact.artifact_id);
        entries.push(LawReceiptEntry {
            artifact_id: artifact.artifact_id.clone(),
            law_id: law_id.to_owned(),
            enforcement: LawEnforcementStatus::DeclaredOnly,
            proof: LawProofStatus::Unknown,
            evidence_digest: None,
            reason: Some("standalone registry law has no attached V2 commit rule".to_owned()),
        });
    }
    entries.sort();
    entries
}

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
