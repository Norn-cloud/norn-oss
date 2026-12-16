#![doc = " Honest per-law enforcement and proof classification (`LAW-HONESTY-1`)."]
#![doc = ""]
#![doc = " Delegates to [`crate::law_support::classify_law_support`] (shared 1:1 with"]
#![doc = " `norn-kernel/src/governing_laws.rs` and `norn-cell/src/migration.rs`) so"]
#![doc = " `norn check`, WASM consumers, and `CheckReceipt` projections never conflate"]
#![doc = " \"structurally admitted\" with \"enforced at commit\" or \"formally proved\"."]

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::{ArtifactEnvelope, ArtifactKind};
use serde_json::{Map, Value, json};

#[doc = " Whether `norn-kernel` enforces this law on every commit."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum LawEnforcementStatus {
    #[doc = " Checked on every native commit by `norn-kernel::governing_laws`, or, for"]
    #[doc = " a v2 law, over the post-state of every v2 action commit writing its object."]
    Enforced,
    #[doc = " Structurally admitted (or undecodable), but not enforced on commits yet"]
    #[doc = " (refused with `core.laws.unsupported_semantics` if installed as a governing law)."]
    DeclaredOnly,
}

impl LawEnforcementStatus {
    #[doc = " Wire kebab-case token for JSON projections."]
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Enforced => "enforced",
            Self::DeclaredOnly => "declared-only",
        }
    }
}

#[doc = " Honest verification/proof evidence level for one law (`AGENTS.md`)."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum LawProofStatus {
    #[doc = " No static discharge or admission check has been recorded for this law."]
    Unknown,
    #[doc = " Structurally admitted (well-typed predicate, valid bindings, closure)."]
    Structural,
    #[doc = " Discharged by `obligations::induction::transition_frame`."]
    FrameProved,
    #[doc = " Discharged by exhaustive finite-state checking (`LIFE-SOUND` / `finite.rs`)."]
    ExhaustiveFinite,
    #[doc = " Discharged by bounded model checking (`norn-mc` / Spock)."]
    BoundedChecked,
    #[doc = " Discharged by a checked proof (`CONS-LINEAR-1` / Aeneas / Lean)."]
    CheckedProof,
}

impl LawProofStatus {
    #[doc = " Wire kebab-case token for JSON projections."]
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

#[doc = " One law's honest enforcement and proof record."]
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct LawReceiptEntry {
    #[doc = " Artifact envelope id (e.g. `example.Payslip.zero_break_and_exact_net.law`)."]
    pub artifact_id: String,
    #[doc = " Stable law identity inside the artifact."]
    pub law_id: String,
    #[doc = " Runtime commit-path enforcement status."]
    pub enforcement: LawEnforcementStatus,
    #[doc = " Static proof/evidence level."]
    pub proof: LawProofStatus,
    #[doc = " Optional content digest of the attached proof/certificate evidence."]
    pub evidence_digest: Option<String>,
    #[doc = " Human-readable explanation when `DeclaredOnly` or partially discharged."]
    pub reason: Option<String>,
}

impl LawReceiptEntry {
    #[doc = " Canonical `camelCase` JSON representation for CLI/WASM projections."]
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

#[doc = " Classifies every `norn.v2/1.0.0` law, invariant and ledger law in"]
#[doc = " `artifacts` in deterministic order by `(artifact_id, law_id)`."]
#[must_use]
pub fn classify_law_honesty(artifacts: &[ArtifactEnvelope]) -> Vec<LawReceiptEntry> {
    classify_law_honesty_with_evidence(artifacts, &BTreeMap::new())
}

#[doc = " Classifies every `norn.v2/1.0.0` law, invariant and ledger law in"]
#[doc = " `artifacts` in deterministic order by `(artifact_id, law_id)`, attaching"]
#[doc = " verified proof statuses and evidence digests from `proofs`. A v2 law is"]
#[doc = " structural once `norn-core` admits it, and enforced when the v2 commit path"]
#[doc = " evaluates it (see `v2_commit_checked`)."]
#[must_use]
pub fn classify_law_honesty_with_evidence(
    artifacts: &[ArtifactEnvelope],
    proofs: &BTreeMap<(String, String), (LawProofStatus, Option<String>)>,
) -> Vec<LawReceiptEntry> {
    let mut entries = Vec::new();
    let mut checked = v2_commit_checked(artifacts);
    for law in crate::v2_ext::v2_laws(artifacts) {
        let checked = checked.remove(&(law.artifact_id.clone(), law.law_id.clone()));
        let (enforcement, mut proof, reason) = match (law.refusal, checked) {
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
    entries.sort();
    entries
}

#[doc = " Why an admitted v2 law the commit path evaluates is enforced but not proved."]
pub(crate) const V2_ENFORCED: &str = "v2 core program admitted by norn-core; runtime-enforced over the post-state of every v2 action commit writing its object, not proved";
#[doc = " Why an admitted v2 law no commit path evaluates is declared-only."]
pub(crate) const V2_UNREACHED: &str = "v2 core program admitted by norn-core, but it is not an entity law with a trigger-object slice, so no v2 commit evaluates it";

#[doc = " The `(artifact id, rule id)` of every v2 law, ledger law and invariant the"]
#[doc = " v2 action commit path evaluates: the kernel collects them from each entity"]
#[doc = " declaring an object type and checks each one whose slice binds the trigger"]
#[doc = " object; it skips any other."]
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
