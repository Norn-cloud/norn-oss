#![doc = " Process-local memoisation of structural admission, with explicit global checks."]
#![doc = ""]
#![doc = " Local jobs read one complete normalized envelope. Every set check retains a"]
#![doc = " whole-set closure: name lookup, absent references and new writers are inputs."]
#![doc = " This cache does not discharge Challenge goals or create solver evidence."]
use std::collections::BTreeMap;

use norn_ir::ArtifactEnvelope;
use serde_json::json;

use crate::obligations::{ChallengeError, exact_artifact_digest, exact_commitment};
use crate::{Diagnostic, EntityArtifactSetContext};

#[doc = " Why a job's unchanged structural evidence is available in this run."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EvidenceOrigin {
    #[doc = " The checker executed this job, including on extraction failure."]
    Rechecked,
    #[doc = " Exact closure identity of evidence retained from an earlier admission."]
    ReusedFromDigest(String),
}

#[doc = " Structural evidence provenance; never a proof or an assurance promotion."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JobEvidence {
    #[doc = " Artifact id for a local job, or `None` for all global set checks."]
    pub artifact_id: Option<String>,
    #[doc = " Exact closure digest; absent when extraction failed."]
    pub closure_digest: Option<String>,
    #[doc = " Reuse versus execution in this admission."]
    pub origin: EvidenceOrigin,
}

#[doc = " Ordinary findings and a separate audit of job execution/reuse."]
#[derive(Debug, Clone)]
pub struct Admission {
    #[doc = " Identical findings, in identical order, to the full structural checker."]
    pub findings: Vec<Diagnostic>,
    #[doc = " Only jobs actually consumed by this admission; removed jobs disappear."]
    pub evidence: Vec<JobEvidence>,
}

#[derive(Debug, Clone)]
struct Entry {
    digest: String,
    findings: Vec<Diagnostic>,
}

#[doc = " A trusted controller's structural evidence cache, limited to the current set."]
#[doc = ""]
#[doc = " Tool digest must identify the complete executing checker/solver build. Policy"]
#[doc = " and assumptions are immutable for this cache; create a new cache on change."]
#[doc = " Stored diagnostics are private and cannot be supplied by an untrusted worker."]
pub struct AdmissionCache {
    profile: String,
    local: BTreeMap<String, Entry>,
    global: Option<Entry>,
    jobs: Vec<JobEvidence>,
}

impl AdmissionCache {
    #[doc = " Bind the executing implementation, policy and assumptions. These are exact"]
    #[doc = " bytes, not display labels; no portable proof identity is minted here."]
    #[must_use]
    pub fn new(tool_sha256: &[u8; 32], policy: &str, assumptions: &str) -> Self {
        Self {
            profile: format!(
                "norn.incremental-structural/3:{tool_sha256:?}:{policy:?}:{assumptions:?}"
            ),
            local: BTreeMap::new(),
            global: None,
            jobs: Vec::new(),
        }
    }

    #[doc = " Execute exactly the changed/new local jobs and all affected global jobs."]
    #[doc = " Input digests are reconstructed, so callers cannot under-report edits."]
    #[doc = " Extraction failure discards prior evidence and runs the full checker."]
    pub fn check(
        &mut self,
        artifacts: &[ArtifactEnvelope],
        context: &EntityArtifactSetContext<'_>,
    ) -> Admission {
        let Ok((digest, context_digest, candidate_hashes)) = self.global_digest(artifacts, context)
        else {
            self.local.clear();
            self.global = None;
            self.jobs.clear();
            return Admission {
                findings: crate::check_artifact_set(artifacts, context),
                evidence: vec![JobEvidence {
                    artifact_id: None,
                    closure_digest: None,
                    origin: EvidenceOrigin::Rechecked,
                }],
            };
        };
        if let Some(entry) = &self.global
            && entry.digest == digest
        {
            let mut evidence = self.jobs.clone();
            for job in &mut evidence {
                if let Some(digest) = &job.closure_digest {
                    job.origin = EvidenceOrigin::ReusedFromDigest(digest.clone());
                }
            }
            evidence.push(global_evidence(&digest, true));
            return Admission {
                findings: entry.findings.clone(),
                evidence,
            };
        }
        let mut evidence = Vec::with_capacity(artifacts.len().saturating_add(1));
        let mut next = BTreeMap::new();
        let mut idx = 0usize;
        let mut local = |artifact: &ArtifactEnvelope| {
            let hash = candidate_hashes
                .get(idx)
                .cloned()
                .map_or_else(|| admission_artifact_digest(artifact), Ok);
            idx = idx.saturating_add(1);
            let key = hash.and_then(|hash| {
                exact_commitment(
                    b"local-admission",
                    &[context_digest.as_bytes(), hash.as_bytes()],
                )
            });
            let old = key.as_ref().ok().and_then(|key| self.local.get(key));
            let reused = old.is_some();
            let findings = if reused {
                old.map_or_default(|entry| entry.findings.clone())
            } else {
                crate::check_artifact(artifact)
            };
            if let Ok(key) = &key {
                next.insert(
                    key.clone(),
                    Entry {
                        digest: key.clone(),
                        findings: findings.clone(),
                    },
                );
            }
            evidence.push(JobEvidence {
                artifact_id: Some(artifact.artifact_id.clone()),
                closure_digest: key.as_ref().ok().cloned(),
                origin: if reused {
                    EvidenceOrigin::ReusedFromDigest(key.unwrap_or_default())
                } else {
                    EvidenceOrigin::Rechecked
                },
            });
            findings
        };
        let findings =
            crate::artifact_set::check_artifact_set_using(artifacts, context, &mut local);
        self.jobs.clone_from(&evidence);
        self.local = next;
        self.global = Some(Entry {
            digest: digest.clone(),
            findings: findings.clone(),
        });
        evidence.push(global_evidence(&digest, false));
        Admission { findings, evidence }
    }

    fn global_digest(
        &self,
        artifacts: &[ArtifactEnvelope],
        context: &EntityArtifactSetContext<'_>,
    ) -> Result<(String, String, Vec<String>), ChallengeError> {
        let hashes = |pool: &[ArtifactEnvelope]| {
            pool.iter()
                .map(admission_artifact_digest)
                .collect::<Result<Vec<_>, _>>()
        };
        let identity = json!({
            "profile": self.profile,
            "registry": context.registry,
            "tenant": context.tenant.map(|t| (t.tenant_id, &t.namespace.0)),
        });
        let identity_bytes = norn_canonical::canonical_json_exact_of(&identity)
            .map_err(|_error| ChallengeError::Closure)?;
        let context_digest = exact_commitment(b"admission-context", &[&identity_bytes])?;
        let candidate_hashes = hashes(artifacts)?;
        let base_hashes = hashes(context.base)?;
        let body = json!({
            "context": context_digest,
            "candidate": candidate_hashes,
            "base": base_hashes,
        });
        let bytes = norn_canonical::canonical_json_exact_of(&body)
            .map_err(|_error| ChallengeError::Closure)?;
        Ok((
            exact_commitment(b"global-admission", &[&bytes])?,
            context_digest,
            candidate_hashes,
        ))
    }
}

fn global_evidence(digest: &str, reused: bool) -> JobEvidence {
    JobEvidence {
        artifact_id: None,
        closure_digest: Some(digest.to_owned()),
        origin: if reused {
            EvidenceOrigin::ReusedFromDigest(digest.to_owned())
        } else {
            EvidenceOrigin::Rechecked
        },
    }
}

fn admission_artifact_digest(artifact: &ArtifactEnvelope) -> Result<String, ChallengeError> {
    let envelope = exact_artifact_digest(artifact)?;
    let invalid_extensions = artifact
        .payload
        .to_json_value()
        .as_object()
        .and_then(|o| o.get("extensions"))
        .is_some_and(|v| !matches!(v, norn_ir::JsonValue::Object(_)));
    let shape = json!({
        "unknownFields": [],
        "invalidExtensions": invalid_extensions,
    });
    let bytes = norn_canonical::canonical_json_exact_of(&shape)
        .map_err(|_error| ChallengeError::Closure)?;
    exact_commitment(b"admission-artifact", &[envelope.as_bytes(), &bytes])
}
