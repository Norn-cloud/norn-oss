#![deny(clippy::disallowed_types, clippy::float_arithmetic)]

mod cert_core;
mod farkas;
pub mod optimality;
pub mod proof_log;
#[cfg(test)]
mod tests;

use sha2::{Digest, Sha256};

pub use norn_ir::v2::proof::Certificate;

use cert_core::{BindingKey, DigestWords, Evidence, FarkasShape, ShapeLimits, ShapeVerdict};

const GOAL_DOMAIN: &[u8] = b"norn-cert/goal/v1\0";
const CERTIFICATE_DOMAIN: &[u8] = b"norn-cert/certificate/v1\0";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinearInequality {
    pub coefficients: Vec<i64>,
    pub constant: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Obligation {
    LinearInfeasible {
        variables: u32,
        inequalities: Vec<LinearInequality>,
    },
    FiniteDomain {
        variables: u32,
        domain_size: u64,
        domain: Vec<Vec<i64>>,
        inequalities: Vec<LinearInequality>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CertGoal {
    canonical_goal_hash: [u8; 32],
    definition_digest: [u8; 32],
    frame_assumptions_digest: [u8; 32],
    semantics_version: u32,
    arithmetic_scale: u32,
    obligation: Obligation,
}

impl CertGoal {
    #[must_use]
    pub fn new(
        definition_digest: [u8; 32],
        frame_assumptions_digest: [u8; 32],
        semantics_version: u32,
        arithmetic_scale: u32,
        obligation: Obligation,
    ) -> Self {
        let mut hasher = Sha256::new();
        hasher.update(GOAL_DOMAIN);
        hasher.update(arithmetic_scale.to_be_bytes());
        match &obligation {
            Obligation::LinearInfeasible {
                variables,
                inequalities,
            } => {
                hasher.update([0_u8]);
                hasher.update(variables.to_be_bytes());
                hash_inequalities(&mut hasher, inequalities);
            }
            Obligation::FiniteDomain {
                variables,
                domain_size,
                domain,
                inequalities,
            } => {
                hasher.update([1_u8]);
                hasher.update(variables.to_be_bytes());
                hasher.update(domain_size.to_be_bytes());
                update_len(&mut hasher, domain.len());
                for point in domain {
                    update_len(&mut hasher, point.len());
                    for coordinate in point {
                        hasher.update(coordinate.to_be_bytes());
                    }
                }
                hash_inequalities(&mut hasher, inequalities);
            }
        }
        Self {
            canonical_goal_hash: hasher.finalize().into(),
            definition_digest,
            frame_assumptions_digest,
            semantics_version,
            arithmetic_scale,
            obligation,
        }
    }

    #[must_use]
    pub const fn canonical_goal_hash(&self) -> [u8; 32] {
        self.canonical_goal_hash
    }

    #[must_use]
    pub const fn binding(&self) -> CertBinding {
        CertBinding {
            goal_hash: self.canonical_goal_hash,
            definition_digest: self.definition_digest,
            frame_assumptions_digest: self.frame_assumptions_digest,
            semantics_version: self.semantics_version,
            arithmetic_scale: self.arithmetic_scale,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CertBinding {
    pub goal_hash: [u8; 32],
    pub definition_digest: [u8; 32],
    pub frame_assumptions_digest: [u8; 32],
    pub semantics_version: u32,
    pub arithmetic_scale: u32,
}

impl CertBinding {
    fn key(&self) -> BindingKey {
        BindingKey {
            goal: words(&self.goal_hash),
            definition: words(&self.definition_digest),
            frame_assumptions: words(&self.frame_assumptions_digest),
            semantics_version: self.semantics_version,
            arithmetic_scale: self.arithmetic_scale,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoundCertificate {
    pub binding: CertBinding,
    pub certificate: Certificate,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CertBudget {
    pub hypotheses: u64,
    pub variables: u64,
    pub multiplier_bytes: u64,
    pub cases: u64,
    pub steps: u64,
}

impl Default for CertBudget {
    fn default() -> Self {
        Self {
            hypotheses: 4096,
            variables: 1024,
            multiplier_bytes: 64,
            cases: 1 << 20,
            steps: 1 << 22,
        }
    }
}

impl CertBudget {
    const fn limits(&self) -> ShapeLimits {
        ShapeLimits {
            hypotheses: self.hypotheses,
            variables: self.variables,
            multiplier_bytes: self.multiplier_bytes,
            cases: self.cases,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VerifiedCertificate {
    certificate_ref: [u8; 32],
    binding: CertBinding,
}

impl VerifiedCertificate {
    #[must_use]
    pub const fn certificate_ref(&self) -> [u8; 32] {
        self.certificate_ref
    }

    #[must_use]
    pub const fn binding(&self) -> CertBinding {
        self.binding
    }

    #[must_use]
    pub const fn goal_hash(&self) -> [u8; 32] {
        self.binding.goal_hash
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CertError {
    BindingMismatch,
    ObligationMismatch,
    UnsupportedExternalKernel,
    Oversized,
    MalformedShape,
    StepBudgetExceeded,
    MalformedRational { index: usize },
    NegativeMultiplier { index: usize },
    VariableNotCancelled { variable: usize },
    NonNegativeConstant,
    ArithmeticOverflow,
    IncompleteEnumeration { cases: u64, domain: u64 },
    DuplicateDomainPoint { case_index: usize },
    CounterexampleFound { case_index: usize },
}

pub fn verify(
    goal: &CertGoal,
    bound: &BoundCertificate,
    budget: &CertBudget,
) -> Result<VerifiedCertificate, CertError> {
    let (claimed, expected) = (bound.binding.key(), goal.binding().key());
    if !cert_core::binding_matches(claimed, expected) {
        return Err(CertError::BindingMismatch);
    }
    let limits = budget.limits();
    match (&bound.certificate, &goal.obligation) {
        (
            Certificate::FarkasLra { multipliers },
            Obligation::LinearInfeasible {
                variables,
                inequalities,
            },
        ) => {
            let shape = farkas_shape(multipliers, *variables, inequalities);
            let verdict = cert_core::classify_farkas_shape(shape, limits);
            let evidence = match verdict {
                ShapeVerdict::Within => {
                    farkas_evidence(multipliers, *variables, inequalities, budget)
                }
                ShapeVerdict::Oversized | ShapeVerdict::Malformed => Ok(()),
            };
            decide(
                (claimed, expected),
                verdict,
                evidence,
                CertError::MalformedShape,
            )
        }
        (
            Certificate::FiniteEnumeration { cases },
            Obligation::FiniteDomain {
                variables,
                domain_size,
                domain,
                inequalities,
            },
        ) => {
            let verdict = cert_core::classify_finite_shape(*cases, *domain_size, limits);
            let evidence = match verdict {
                ShapeVerdict::Within => {
                    finite_evidence(*variables, *domain_size, domain, inequalities, budget)
                }
                ShapeVerdict::Oversized | ShapeVerdict::Malformed => Ok(()),
            };
            let incomplete = CertError::IncompleteEnumeration {
                cases: *cases,
                domain: *domain_size,
            };
            decide((claimed, expected), verdict, evidence, incomplete)
        }
        (Certificate::ExternalKernel { .. }, _) => Err(CertError::UnsupportedExternalKernel),
        (Certificate::FarkasLra { .. }, Obligation::FiniteDomain { .. })
        | (Certificate::FiniteEnumeration { .. }, Obligation::LinearInfeasible { .. }) => {
            Err(CertError::ObligationMismatch)
        }
    }?;
    Ok(sealed(goal, bound))
}

fn decide(
    (claimed, expected): (BindingKey, BindingKey),
    verdict: ShapeVerdict,
    evidence: Result<(), CertError>,
    malformed: CertError,
) -> Result<(), CertError> {
    let checked = match evidence {
        Ok(()) => Evidence::Checked,
        Err(_) => Evidence::Refused,
    };
    if cert_core::admit(claimed, expected, verdict, checked) {
        return Ok(());
    }
    Err(match (verdict, evidence) {
        (ShapeVerdict::Oversized, _) => CertError::Oversized,
        (ShapeVerdict::Malformed, _) => malformed,
        (ShapeVerdict::Within, Err(error)) => error,
        (ShapeVerdict::Within, Ok(())) => CertError::BindingMismatch,
    })
}

fn farkas_shape(multipliers: &[String], variables: u32, rows: &[LinearInequality]) -> FarkasShape {
    let widths = rows.iter().map(|row| count(row.coefficients.len()));
    let variables = u64::from(variables);
    FarkasShape {
        hypotheses: count(rows.len()),
        variables,
        multipliers: count(multipliers.len()),
        narrowest_row: widths.clone().min().unwrap_or(variables),
        widest_row: widths.max().unwrap_or(variables),
        longest_multiplier: multipliers
            .iter()
            .map(|text| count(text.len()))
            .max()
            .unwrap_or(0),
    }
}

fn farkas_evidence(
    multipliers: &[String],
    variables: u32,
    rows: &[LinearInequality],
    budget: &CertBudget,
) -> Result<(), CertError> {
    let steps = count(rows.len()).checked_mul(u64::from(variables).saturating_add(1));
    if steps.is_none_or(|steps| steps > budget.steps) {
        return Err(CertError::StepBudgetExceeded);
    }
    let columns = usize::try_from(variables)
        .ok()
        .ok_or(CertError::Oversized)?;
    farkas::check(multipliers, rows, columns)
}

fn hash_point(point: &[i64]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &v in point {
        let mut x = v.cast_unsigned().wrapping_add(0x9e37_79b9_7f4a_7c15);
        x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        x ^= x >> 31;
        h ^= x;
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

fn finite_evidence(
    variables: u32,
    domain_size: u64,
    domain: &[Vec<i64>],
    rows: &[LinearInequality],
    budget: &CertBudget,
) -> Result<(), CertError> {
    if domain_size == 0 || rows.is_empty() {
        return Err(CertError::MalformedShape);
    }
    let observed = count(domain.len());
    if observed != domain_size {
        return Err(CertError::IncompleteEnumeration {
            cases: observed,
            domain: domain_size,
        });
    }
    if count(rows.len()) > budget.hypotheses || u64::from(variables) > budget.variables {
        return Err(CertError::Oversized);
    }
    let cols = usize::try_from(variables)
        .ok()
        .ok_or(CertError::Oversized)?;
    let steps = domain_size
        .checked_mul(count(rows.len()))
        .and_then(|ops| ops.checked_mul(u64::from(variables).saturating_add(1)));
    if steps.is_none_or(|ops| ops > budget.steps) {
        return Err(CertError::StepBudgetExceeded);
    }
    if rows.iter().any(|row| row.coefficients.len() != cols) {
        return Err(CertError::MalformedShape);
    }
    let sparse_rows: Vec<(i128, Vec<(usize, i128)>)> = rows
        .iter()
        .map(|row| {
            let terms = row
                .coefficients
                .iter()
                .enumerate()
                .filter(|(_, coeff)| **coeff != 0)
                .map(|(col, coeff)| (col, i128::from(*coeff)))
                .collect();
            (i128::from(row.constant), terms)
        })
        .collect();
    let table_cap = domain
        .len()
        .saturating_mul(2)
        .max(16)
        .checked_next_power_of_two()
        .ok_or(CertError::Oversized)?;
    let mask = table_cap.saturating_sub(1);
    let mask_u64 = u64::try_from(mask).unwrap_or(u64::MAX);
    let mut table: Vec<u32> = vec![0; table_cap];
    let mut flat_points: Vec<i64> = Vec::with_capacity(domain.len().saturating_mul(cols));
    for (case_index, point) in domain.iter().enumerate() {
        if point.len() != cols {
            return Err(CertError::MalformedShape);
        }
        let slot_id =
            u32::try_from(case_index.saturating_add(1)).map_err(|_ovf| CertError::Oversized)?;
        let mut idx = usize::try_from(hash_point(point) & mask_u64).unwrap_or(0);
        loop {
            let occupied = table.get(idx).copied().unwrap_or(0);
            if occupied == 0 {
                if let Some(entry) = table.get_mut(idx) {
                    *entry = slot_id;
                }
                break;
            }
            let prev_idx = usize::try_from(occupied.saturating_sub(1)).unwrap_or(usize::MAX);
            let start = prev_idx.saturating_mul(cols);
            if flat_points.get(start..start.saturating_add(cols)) == Some(point.as_slice()) {
                return Err(CertError::DuplicateDomainPoint { case_index });
            }
            idx = idx.wrapping_add(1) & mask;
        }
        flat_points.extend_from_slice(point);

        let mut refuted = false;
        for (constant, terms) in &sparse_rows {
            let mut sum = *constant;
            for &(col, coeff) in terms {
                let value = point.get(col).copied().unwrap_or(0);
                let term = coeff
                    .checked_mul(i128::from(value))
                    .ok_or(CertError::ArithmeticOverflow)?;
                sum = sum.checked_add(term).ok_or(CertError::ArithmeticOverflow)?;
            }
            if sum < 0 {
                refuted = true;
                break;
            }
        }
        if !refuted {
            return Err(CertError::CounterexampleFound { case_index });
        }
    }
    Ok(())
}

fn sealed(goal: &CertGoal, bound: &BoundCertificate) -> VerifiedCertificate {
    let mut hasher = Sha256::new();
    hasher.update(CERTIFICATE_DOMAIN);
    hasher.update(bound.binding.goal_hash);
    hasher.update(bound.binding.definition_digest);
    hasher.update(bound.binding.frame_assumptions_digest);
    hasher.update(bound.binding.semantics_version.to_be_bytes());
    hasher.update(bound.binding.arithmetic_scale.to_be_bytes());
    match &bound.certificate {
        Certificate::FarkasLra { multipliers } => {
            hasher.update([0_u8]);
            update_len(&mut hasher, multipliers.len());
            for multiplier in multipliers {
                update_text(&mut hasher, multiplier);
            }
        }
        Certificate::FiniteEnumeration { cases } => {
            hasher.update([1_u8]);
            hasher.update(cases.to_be_bytes());
        }
        Certificate::ExternalKernel { kernel, digest } => {
            hasher.update([2_u8]);
            update_text(&mut hasher, kernel);
            update_text(&mut hasher, digest);
        }
    }
    VerifiedCertificate {
        certificate_ref: hasher.finalize().into(),
        binding: goal.binding(),
    }
}

fn hash_inequalities(hasher: &mut Sha256, inequalities: &[LinearInequality]) {
    update_len(hasher, inequalities.len());
    for inequality in inequalities {
        update_len(hasher, inequality.coefficients.len());
        for coefficient in &inequality.coefficients {
            hasher.update(coefficient.to_be_bytes());
        }
        hasher.update(inequality.constant.to_be_bytes());
    }
}

pub(crate) fn count(len: usize) -> u64 {
    u64::try_from(len).unwrap_or(u64::MAX)
}

fn update_len(hasher: &mut Sha256, len: usize) {
    hasher.update(count(len).to_be_bytes());
}

fn update_text(hasher: &mut Sha256, text: &str) {
    update_len(hasher, text.len());
    hasher.update(text.as_bytes());
}

fn words(bytes: &[u8; 32]) -> DigestWords {
    let mut words = [0_u64; 4];
    let (chunks, _) = bytes.as_chunks::<8>();
    for (word, chunk) in words.iter_mut().zip(chunks) {
        *word = u64::from_be_bytes(*chunk);
    }
    let [w0, w1, w2, w3] = words;
    DigestWords { w0, w1, w2, w3 }
}

#[cfg(test)]
fn check_property<T>(domain: impl IntoIterator<Item = T>, law: impl FnMut(T)) {
    let mut cases = domain.into_iter().peekable();
    assert!(cases.peek().is_some(), "empty property domain");
    cases.for_each(law);
}
