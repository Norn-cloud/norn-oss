#![doc = " Residual slicer: which laws leave the commit hot path."]
#![doc = ""]
#![doc = " A law is sliced out of the commit path only when admission holds a"]
#![doc = " [`LawCertificate`]: one or more `norn-cert` [`VerifiedCertificate`]s, every"]
#![doc = " one bound to the law's exact [`LawSite`] (`law_id`, admitted program digest"]
#![doc = " and effective writer-set digest). Every other law stays a residual check."]
#![doc = ""]
#![doc = " - [`slice_residual_plan`] builds the deterministic [`ResidualPlan`] at admission time."]
#![doc = " - [`residual_runtime_checks`] re-checks a plan against the current sites at commit"]
#![doc = "   time. It runs no solver and trusts no residual list: the laws it returns"]
#![doc = "   are every current law the plan does not validly slice, and any stale,"]
#![doc = "   unknown, ambiguous or tampered certificate refuses the whole plan."]

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

pub(crate) use norn_cert::{
    BoundCertificate, CertBinding, CertBudget, CertError, CertGoal, Certificate, LinearInequality,
    Obligation, VerifiedCertificate,
};
use sha2::{Digest, Sha256};

const LAW_DEFINITION_DOMAIN: &[u8] = b"norn-checker/law-definition/v1\0";
const LAW_CERTIFICATE_DOMAIN: &[u8] = b"norn-checker/law-certificate/v1\0";

#[doc = " Where one law is enforced: its id, the digest of its admitted program,"]
#[doc = " the digest of its effective writer set, the checker semantics version and"]
#[doc = " arithmetic scale, plus any expected obligation goal hashes."]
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
    #[doc = " The `definition_digest` every certificate for this site is bound to."]
    #[must_use]
    pub fn definition_digest(&self) -> [u8; 32] {
        let mut hasher = Sha256::new();
        hasher.update(LAW_DEFINITION_DOMAIN);
        update_text(&mut hasher, &self.law_id);
        hasher.update(self.program_digest);
        hasher.finalize().into()
    }

    #[doc = " Whether `binding` names exactly this site and its semantics/scale."]
    #[must_use]
    pub fn binds(&self, binding: &CertBinding) -> bool {
        binding.definition_digest == self.definition_digest()
            && binding.frame_assumptions_digest == self.writer_set_digest
            && binding.semantics_version == self.semantics_version
            && binding.arithmetic_scale == self.arithmetic_scale
            && (self.expected_goals.is_empty() || self.expected_goals.contains(&binding.goal_hash))
    }

    #[doc = " Whether `certificates` are non-empty, all bound to this site, and cover"]
    #[doc = " every expected obligation goal hash."]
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

#[doc = " A law's admission-time proof: `norn-cert` verified certificates, all bound"]
#[doc = " to one site. Only crate-internal Ring-0 discharge paths construct it via"]
#[doc = " `LawCertificate::seal`."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LawCertificate {
    site: LawSite,
    certificates: Vec<VerifiedCertificate>,
    certificate_ref: [u8; 32],
}

impl LawCertificate {
    #[doc = " Seal `certificates` for `site`; `None` when there are none, any is"]
    #[doc = " bound to another site/semantics/scale, or an expected goal is missing."]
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

    #[doc = " SHA-256 identity of the site and every certificate reference."]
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

#[doc = " Why a law stays on the commit path."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ResidualReason {
    #[doc = " No certificate was produced for the law."]
    Unproved,
    #[doc = " A certificate exists for another program or writer set."]
    StaleCertificate,
    #[doc = " More than one site names the law."]
    AmbiguousSite,
}

#[doc = " One law the commit path must still evaluate."]
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct ResidualCheck {
    pub law_id: String,
    pub reason: ResidualReason,
}

#[doc = " The admission-time split of laws into certified and residual, sorted by"]
#[doc = " law id."]
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ResidualPlan {
    pub sliced: Vec<LawCertificate>,
    pub residual_checks: Vec<ResidualCheck>,
}

#[doc = " Split `sites` by `certificates`: a law with a certificate bound to its exact"]
#[doc = " site is sliced; every other law is a residual check."]
#[must_use]
pub fn slice_residual_plan(sites: &[LawSite], certificates: &[LawCertificate]) -> ResidualPlan {
    let mut by_law: BTreeMap<&str, Vec<&LawSite>> = BTreeMap::new();
    for site in sites {
        by_law.entry(site.law_id.as_str()).or_default().push(site);
    }
    let mut plan = ResidualPlan::default();
    for (law_id, named) in by_law {
        let residual = |reason| ResidualCheck {
            law_id: law_id.to_owned(),
            reason,
        };
        let [site] = named.as_slice() else {
            plan.residual_checks
                .push(residual(ResidualReason::AmbiguousSite));
            continue;
        };
        let for_law = certificates
            .iter()
            .filter(|certificate| certificate.site.law_id == law_id);
        let exact = for_law
            .clone()
            .filter(|certificate| certificate.site == **site)
            .min_by_key(|certificate| certificate.certificate_ref);
        match (exact, for_law.count()) {
            (Some(certificate), _) => plan.sliced.push(certificate.clone()),
            (None, 0) => plan
                .residual_checks
                .push(residual(ResidualReason::Unproved)),
            (None, _) => plan
                .residual_checks
                .push(residual(ResidualReason::StaleCertificate)),
        }
    }
    plan
}

#[doc = " Why a commit refuses a [`ResidualPlan`]. The caller evaluates every law."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SliceRefusal {
    #[doc = " A sliced law has no current site."]
    UnknownLaw { law_id: String },
    #[doc = " A sliced law's program changed since its certificate."]
    StaleProgram { law_id: String },
    #[doc = " A sliced law's effective writer set changed since its certificate."]
    StaleWriterSet { law_id: String },
    #[doc = " A certificate reference or binding does not match its site."]
    CertificateMismatch { law_id: String },
    #[doc = " A law is named by more than one current site or sliced twice."]
    AmbiguousSite { law_id: String },
}

impl fmt::Display for SliceRefusal {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (what, law_id) = match self {
            Self::UnknownLaw { law_id } => ("names no current law", law_id),
            Self::StaleProgram { law_id } => ("is bound to a stale program", law_id),
            Self::StaleWriterSet { law_id } => ("is bound to a stale writer set", law_id),
            Self::CertificateMismatch { law_id } => ("does not match its site", law_id),
            Self::AmbiguousSite { law_id } => ("names an ambiguous site", law_id),
        };
        write!(formatter, "the certificate of law `{law_id}` {what}")
    }
}

impl std::error::Error for SliceRefusal {}

#[doc = " The laws a commit must evaluate under `plan` against the current `sites`:"]
#[doc = " every current law the plan does not validly slice."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = ""]
#[doc = " The first [`SliceRefusal`] of a sliced law; the plan is then refused whole."]
pub fn residual_runtime_checks(
    plan: &ResidualPlan,
    sites: &[LawSite],
) -> Result<BTreeSet<String>, SliceRefusal> {
    let mut current: BTreeMap<&str, &LawSite> = BTreeMap::new();
    for site in sites {
        if current.insert(site.law_id.as_str(), site).is_some() {
            return Err(SliceRefusal::AmbiguousSite {
                law_id: site.law_id.clone(),
            });
        }
    }
    let mut sliced = BTreeSet::new();
    for certificate in &plan.sliced {
        let law_id = certificate.site.law_id.clone();
        let Some(site) = current.get(law_id.as_str()) else {
            return Err(SliceRefusal::UnknownLaw { law_id });
        };
        let covers = site.covers(&certificate.certificates);
        let sealed = bundle_ref(&certificate.site, &certificate.certificates);
        if certificate.site.program_digest != site.program_digest {
            return Err(SliceRefusal::StaleProgram { law_id });
        }
        if certificate.site.writer_set_digest != site.writer_set_digest {
            return Err(SliceRefusal::StaleWriterSet { law_id });
        }
        if certificate.site != **site || !covers || sealed != certificate.certificate_ref {
            return Err(SliceRefusal::CertificateMismatch { law_id });
        }
        if !sliced.insert(law_id.clone()) {
            return Err(SliceRefusal::AmbiguousSite { law_id });
        }
    }
    let laws: BTreeSet<String> = current.into_keys().map(str::to_owned).collect();
    Ok(laws.difference(&sliced).cloned().collect())
}
