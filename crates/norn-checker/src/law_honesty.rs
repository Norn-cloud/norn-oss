//! Honest per-law enforcement and proof classification (`LAW-HONESTY-1`).
//!
//! Delegates to [`crate::law_support::classify_law_support`] (shared 1:1 with
//! `norn-kernel/src/governing_laws.rs` and `norn-cell/src/migration.rs`) so
//! `norn check`, WASM consumers, and `CheckReceipt` projections never conflate
//! "structurally admitted" with "enforced at commit" or "formally proved".

use std::collections::{BTreeMap, BTreeSet};

use crate::law_support::classify_law_support;
use norn_ir::{ArtifactEnvelope, ArtifactKind, JsonValue, LawIR};
use serde_json::{Map, Value, json};

/// Whether `norn-kernel` enforces this law on every commit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum LawEnforcementStatus {
    /// Checked on every native commit by `norn-kernel::governing_laws`, or, for
    /// a v2 law, over the post-state of every v2 action commit writing its object.
    Enforced,
    /// Structurally admitted (or undecodable), but not enforced on commits yet
    /// (refused with `core.laws.unsupported_semantics` if installed as a governing law).
    DeclaredOnly,
}

impl LawEnforcementStatus {
    /// Wire kebab-case token for JSON projections.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Enforced => "enforced",
            Self::DeclaredOnly => "declared-only",
        }
    }
}

/// Honest verification/proof evidence level for one law (`AGENTS.md`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum LawProofStatus {
    /// No static discharge or admission check has been recorded for this law.
    Unknown,
    /// Structurally admitted (well-typed predicate, valid bindings, closure).
    Structural,
    /// Discharged by `obligations::induction::transition_frame`.
    FrameProved,
    /// Discharged by exhaustive finite-state checking (`LIFE-SOUND` / `finite.rs`).
    ExhaustiveFinite,
    /// Discharged by bounded model checking (Quint checked by Veil).
    BoundedChecked,
    /// Discharged by a checked proof (`CONS-LINEAR-1` / Aeneas / Lean).
    CheckedProof,
}

impl LawProofStatus {
    /// Wire kebab-case token for JSON projections.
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

/// One law's honest enforcement and proof record.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct LawReceiptEntry {
    /// Artifact envelope id (e.g. `example.Payslip.zero_break_and_exact_net.law`).
    pub artifact_id: String,
    /// Stable law identity inside the artifact.
    pub law_id: String,
    /// Runtime commit-path enforcement status.
    pub enforcement: LawEnforcementStatus,
    /// Static proof/evidence level.
    pub proof: LawProofStatus,
    /// Optional content digest of the attached proof/certificate evidence.
    pub evidence_digest: Option<String>,
    /// Human-readable explanation when `DeclaredOnly` or partially discharged.
    pub reason: Option<String>,
}

impl LawReceiptEntry {
    /// Canonical `camelCase` JSON representation for CLI/WASM projections.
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

/// Classifies one decoded [`LawIR`] against the shared
/// [`crate::law_support::classify_law_support`] rules used by
/// `norn-kernel/src/governing_laws.rs` and `norn-cell/src/migration.rs`.
///
/// Leaves [`LawReceiptEntry::proof`] at [`LawProofStatus::Unknown`] because this
/// helper inspects the decoded law shape without running full artifact-set
/// admission; callers that have admitted the set may promote `proof`.
#[must_use]
pub fn classify_law(artifact_id: &str, law: &LawIR) -> LawReceiptEntry {
    let support = classify_law_support(law);
    let unsupported_reason = support.runtime.reason();
    let enforcement = if support.runtime.is_executable() {
        LawEnforcementStatus::Enforced
    } else {
        LawEnforcementStatus::DeclaredOnly
    };
    LawReceiptEntry {
        artifact_id: artifact_id.to_owned(),
        law_id: law.id.clone(),
        enforcement,
        proof: LawProofStatus::Unknown,
        evidence_digest: None,
        reason: unsupported_reason.map(str::to_owned),
    }
}

/// Classifies every `Law` artifact envelope in `artifacts` in deterministic
/// order by `(artifact_id, law_id)`. Undecodable law envelopes are surfaced
/// explicitly as `DeclaredOnly` + `Unknown` rather than silently omitted.
#[must_use]
pub fn classify_law_honesty(artifacts: &[ArtifactEnvelope]) -> Vec<LawReceiptEntry> {
    // norn-guard: allow-stub-boundary-arg
    classify_law_honesty_with_evidence(artifacts, &BTreeMap::new())
}

/// Classifies every `Law` artifact envelope and every `norn.v2/1.0.0` law,
/// invariant and ledger law in `artifacts` in deterministic order by
/// `(artifact_id, law_id)`, attaching verified proof statuses and evidence
/// digests from `proofs`. A v2 law is structural once `norn-core` admits it,
/// and enforced when the v2 commit path evaluates it (see `v2_commit_checked`).
#[must_use]
pub fn classify_law_honesty_with_evidence(
    artifacts: &[ArtifactEnvelope],
    proofs: &BTreeMap<(String, String), (LawProofStatus, Option<String>)>,
) -> Vec<LawReceiptEntry> {
    let mut entries = Vec::new();
    for artifact in artifacts {
        if artifact.kind() != ArtifactKind::Law {
            continue;
        }
        let decoded = serde_json::to_value(artifact.payload.to_json_value())
            .and_then(serde_json::from_value::<LawIR>);
        match decoded {
            Ok(law) => {
                let mut entry = classify_law(&artifact.artifact_id, &law);
                if let Some((proof, digest)) =
                    proofs.get(&(entry.artifact_id.clone(), entry.law_id.clone()))
                {
                    entry.proof = *proof;
                    entry.evidence_digest.clone_from(digest);
                }
                entries.push(entry);
            }
            Err(error) => entries.push(LawReceiptEntry {
                artifact_id: artifact.artifact_id.clone(),
                law_id: artifact.name.clone(),
                enforcement: LawEnforcementStatus::DeclaredOnly,
                proof: LawProofStatus::Unknown,
                evidence_digest: None,
                reason: Some(format!("law payload failed to decode: {error}")),
            }),
        }
    }
    let mut checked = v2_commit_checked(artifacts);
    for law in crate::v2_ext::v2_laws(artifacts) {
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
        entries.push(LawReceiptEntry {
            artifact_id: law.artifact_id,
            law_id: law.law_id,
            enforcement,
            proof,
            evidence_digest: None,
            reason: Some(reason),
        });
    }
    entries.sort();
    entries
}

/// Why an admitted v2 law the commit path evaluates is enforced but not proved.
pub(crate) const V2_ENFORCED: &str = "v2 core program admitted by norn-core; runtime-enforced over the post-state of every v2 action commit writing its object, not proved";
/// Why an admitted v2 law no commit path evaluates is declared-only.
pub(crate) const V2_UNREACHED: &str = "v2 core program admitted by norn-core, but it is not an entity law with a trigger-object slice, so no v2 commit evaluates it";

/// The `(artifact id, rule id)` of every v2 law, ledger law and invariant the
/// v2 action commit path evaluates: the kernel collects them from each entity
/// declaring an object type and checks each one whose slice binds the trigger
/// object; it skips any other.
pub(crate) fn v2_commit_checked(artifacts: &[ArtifactEnvelope]) -> BTreeSet<(String, String)> {
    let mut checked = BTreeSet::new();
    for artifact in artifacts
        .iter()
        .filter(|artifact| artifact.kind() == ArtifactKind::Entity)
    {
        let payload = artifact.payload.to_json_value();
        let ext = member(&payload, "extensions").and_then(|ext| member(ext, V2_SLOT));
        let (Some(JsonValue::Object(_)), Some(ext)) = (member(&payload, "objectType"), ext) else {
            continue;
        };
        let invariants = member(ext, "object").and_then(|object| member(object, "invariants"));
        let ledgers = items(member(ext, "ledgers"))
            .iter()
            .filter_map(|ledger| member(ledger, "law"));
        for rule in items(member(ext, "laws"))
            .iter()
            .chain(items(invariants))
            .chain(ledgers)
        {
            let triggered = items(member(rule, "slice"))
                .iter()
                .map(|entry| member(entry, "key"))
                .any(|key| matches!(key, Some(JsonValue::String(key)) if key == "triggerObject"));
            if let (true, Some(JsonValue::String(id))) = (triggered, member(rule, "ruleId")) {
                checked.insert((artifact.artifact_id.clone(), id.clone()));
            }
        }
    }
    checked
}

/// The `norn.v2/1.0.0` extension slot.
const V2_SLOT: &str = "norn.v2/1.0.0";

fn member<'a>(value: &'a JsonValue, key: &str) -> Option<&'a JsonValue> {
    match value {
        JsonValue::Object(members) => members.get(key),
        JsonValue::Null
        | JsonValue::Bool(_)
        | JsonValue::Number(_)
        | JsonValue::String(_)
        | JsonValue::Array(_) => None,
    }
}

fn items(value: Option<&JsonValue>) -> &[JsonValue] {
    match value {
        Some(JsonValue::Array(items)) => items,
        Some(
            JsonValue::Null
            | JsonValue::Bool(_)
            | JsonValue::Number(_)
            | JsonValue::String(_)
            | JsonValue::Object(_),
        )
        | None => &[],
    }
}

#[cfg(test)] #[rustfmt::skip] mod tests {
    #[test]
    fn admitted_v2_laws_are_enforced_only_when_the_commit_path_binds_their_trigger_object() {
        for (rules, enforced) in [(&[][..], 2), (&["objectType/invariants/0/rule"][..], 1), (&["objectType/invariants/0/rule", "extensions/norn.v2~11.0.0/ledgers/0/law"][..], 0)] {
            let mut doc: serde_json::Value = serde_json::from_str(include_str!("../tests/fixtures/v2/stock.json")).expect("fixture");
            for rule in rules { *doc.pointer_mut(&format!("/0/payload/{rule}/slice/0/key")).expect("slice") = "triggerAfter".into(); }
            let v2: Vec<_> = super::classify_law_honesty(&serde_json::from_value::<Vec<norn_ir::ArtifactEnvelope>>(doc).expect("envelopes")).into_iter().filter(|entry| entry.reason.as_deref().is_some_and(|reason| reason.starts_with("v2 core program"))).collect();
            assert_eq!((v2.len(), v2.iter().filter(|entry| entry.enforcement == super::LawEnforcementStatus::Enforced).count()), (2, enforced), "{rules:?} {v2:?}");
        }
    }
}
