use std::collections::BTreeSet;

pub(crate) use norn_cert::{
    BoundCertificate, CertBinding, CertBudget, CertError, CertGoal, Certificate, LinearInequality,
    Obligation, VerifiedCertificate,
};
use sha2::{Digest, Sha256};

const LAW_DEFINITION_DOMAIN: &[u8] = b"norn-checker/law-definition/v1\0";
const LAW_CERTIFICATE_DOMAIN: &[u8] = b"norn-checker/law-certificate/v1\0";

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct LawSite {
    pub law_id: String,
    pub program_digest: [u8; 32],
    pub writer_set_digest: [u8; 32],
    pub semantics_version: u32,
    pub arithmetic_scale: u32,
    pub expected_goals: BTreeSet<[u8; 32]>,
}

impl LawSite {
    #[must_use]
    pub fn definition_digest(&self) -> [u8; 32] {
        let mut hasher = Sha256::new();
        hasher.update(LAW_DEFINITION_DOMAIN);
        update_text(&mut hasher, &self.law_id);
        hasher.update(self.program_digest);
        hasher.finalize().into()
    }

    #[must_use]
    pub fn binds(&self, binding: &CertBinding) -> bool {
        binding.definition_digest == self.definition_digest()
            && binding.frame_assumptions_digest == self.writer_set_digest
            && binding.semantics_version == self.semantics_version
            && binding.arithmetic_scale == self.arithmetic_scale
            && (self.expected_goals.is_empty() || self.expected_goals.contains(&binding.goal_hash))
    }

    #[must_use]
    pub fn covers(&self, certificates: &[VerifiedCertificate]) -> bool {
        if certificates.is_empty()
            || !certificates
                .iter()
                .all(|certificate| self.binds(&certificate.binding()))
        {
            return false;
        }
        if self.expected_goals.is_empty() {
            return true;
        }
        let proved: BTreeSet<[u8; 32]> = certificates
            .iter()
            .map(|certificate| certificate.binding().goal_hash)
            .collect();
        self.expected_goals.is_subset(&proved)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LawCertificate {
    site: LawSite,
    certificates: Vec<VerifiedCertificate>,
    certificate_ref: [u8; 32],
}

impl LawCertificate {
    #[must_use]
    pub(crate) fn seal(site: LawSite, certificates: Vec<VerifiedCertificate>) -> Option<Self> {
        if !site.covers(&certificates) {
            return None;
        }
        let certificate_ref = bundle_ref(&site, &certificates);
        Some(Self {
            site,
            certificates,
            certificate_ref,
        })
    }

    #[must_use]
    pub const fn site(&self) -> &LawSite {
        &self.site
    }

    #[must_use]
    pub const fn certificate_ref(&self) -> [u8; 32] {
        self.certificate_ref
    }

    #[must_use]
    pub fn certificates(&self) -> &[VerifiedCertificate] {
        &self.certificates
    }
}

fn bundle_ref(site: &LawSite, certificates: &[VerifiedCertificate]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(LAW_CERTIFICATE_DOMAIN);
    update_text(&mut hasher, &site.law_id);
    hasher.update(site.program_digest);
    hasher.update(site.writer_set_digest);
    hasher.update(site.semantics_version.to_be_bytes());
    hasher.update(site.arithmetic_scale.to_be_bytes());
    update_len(&mut hasher, site.expected_goals.len());
    for goal in &site.expected_goals {
        hasher.update(goal);
    }
    update_len(&mut hasher, certificates.len());
    for certificate in certificates {
        hasher.update(certificate.certificate_ref());
    }
    hasher.finalize().into()
}

fn update_len(hasher: &mut Sha256, len: usize) {
    hasher.update(u64::try_from(len).unwrap_or(u64::MAX).to_be_bytes());
}

fn update_text(hasher: &mut Sha256, text: &str) {
    update_len(hasher, text.len());
    hasher.update(text.as_bytes());
}
