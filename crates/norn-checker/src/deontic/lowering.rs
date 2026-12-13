//! Faithful lowering for normative declarations and theorem candidates.

use norn_ir::deontic::{DeonticModality, DeonticRule, RuleSourceSpan};
use norn_ir::{LawIR, LawModality};

/// Why a declaration cannot be represented faithfully as an ordinary law.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LawLoweringRefusal {
    /// Permissions do not assert that an action must occur.
    Permission,
    /// Defeasible applicability requires the Datalog profile, not Boolean erasure.
    Defeasible,
    /// The law template contradicts its normative grade.
    ModalityMismatch,
    /// Temporal constraints on prohibition have no admitted interpretation here.
    ProhibitionTiming,
    /// Invalid or missing source identity/range.
    InvalidSource,
    /// L1 v1 supports only untimed always/never, never progress claims.
    UnsupportedProofFragment,
    /// A LAW-WITHIN-1 trigger, retrigger and cancel policy has no `LawIR` form.
    ActivationTiming,
    /// The rule and its embedded law both declare exceptions; one home only.
    ExceptionHome,
}

/// Exact law plus the source link consumed by a later proof bridge.
#[derive(Debug, Clone, PartialEq)]
pub struct LoweredDeonticLaw {
    /// Exact ordinary law; still requires `LawIR` admission.
    pub law: LawIR,
    /// Original structured declaration location.
    pub source: RuleSourceSpan,
    /// Declared source identity, not verified authority.
    pub authority_id: String,
    /// Exact declared source version.
    pub authority_version: String,
}

/// Lower only unconditional-in-the-defeasibility-sense obligations/prohibitions.
/// Existing `LawIR` conditions and deadlines are preserved verbatim. A
/// `StructuredRequirement` must go through [`lower_requirement`] instead, which
/// refuses `within` rather than drop its trigger, retrigger and cancel policy.
/// The result must still pass ordinary `LawIR` admission; no assurance label
/// is issued here.
///
/// # Errors
/// Returns a typed refusal rather than silently weakening unsupported semantics.
pub fn lower_deontic_law(rule: &DeonticRule) -> Result<LoweredDeonticLaw, LawLoweringRefusal> {
    if !valid_source(&rule.source) {
        return Err(LawLoweringRefusal::InvalidSource);
    }
    if !rule.exceptions.is_empty() && !rule.law.exceptions.is_empty() {
        return Err(LawLoweringRefusal::ExceptionHome);
    }
    if !rule.exceptions.is_empty()
        || !rule.law.exceptions.is_empty()
        || !rule.defeated_by.is_empty()
    {
        return Err(LawLoweringRefusal::Defeasible);
    }
    match rule.modality {
        DeonticModality::Permission => return Err(LawLoweringRefusal::Permission),
        DeonticModality::Obligation => {
            if !matches!(
                rule.law.modality,
                LawModality::Always {} | LawModality::Eventually {}
            ) {
                return Err(LawLoweringRefusal::ModalityMismatch);
            }
        }
        DeonticModality::Prohibition => {
            if !matches!(rule.law.modality, LawModality::Never {}) {
                return Err(LawLoweringRefusal::ModalityMismatch);
            }
            if rule.law.timing.is_some() {
                return Err(LawLoweringRefusal::ProhibitionTiming);
            }
        }
    }
    Ok(LoweredDeonticLaw {
        law: rule.law.clone(),
        source: rule.source.clone(),
        authority_id: rule.authority_id.clone(),
        authority_version: rule.authority_version.clone(),
    })
}

/// Lower a structured requirement. A `DeonticRule` carries no trigger,
/// retrigger or cancel policy, so this is the only lowering entry for a
/// `StructuredRequirement`: a `within` requirement refuses rather than lose
/// its activation semantics in plain `LawIR`.
///
/// # Errors
/// [`LawLoweringRefusal::ActivationTiming`] for `within`, else as
/// [`lower_deontic_law`].
pub fn lower_requirement(
    requirement: &norn_ir::deontic::StructuredRequirement,
) -> Result<LoweredDeonticLaw, LawLoweringRefusal> {
    if matches!(
        requirement.timing,
        norn_ir::deontic::RequirementTiming::Within(_)
    ) {
        return Err(LawLoweringRefusal::ActivationTiming);
    }
    lower_deontic_law(&requirement.norm)
}

/// Select a candidate for L1's `norn.theorem-input/0.2` closed fragment.
/// This does not produce a theorem input: L1 must still bind the hashed state
/// model, check Core premises, bind sources and authorities, and hash `LawIR`.
/// An accepted candidate carries no proof status or evidence label.
///
/// # Errors
/// Refuses all temporal progress/timing and unsupported normative constructs.
pub fn lower_theorem_candidate(
    rule: &DeonticRule,
) -> Result<LoweredDeonticLaw, LawLoweringRefusal> {
    let candidate = lower_deontic_law(rule)?;
    if candidate.law.timing.is_some()
        || !matches!(
            candidate.law.modality,
            LawModality::Always {} | LawModality::Never {}
        )
    {
        return Err(LawLoweringRefusal::UnsupportedProofFragment);
    }
    Ok(candidate)
}

pub(crate) fn valid_source(source: &RuleSourceSpan) -> bool {
    !source.artifact_id.trim().is_empty()
        && valid_pointer(&source.pointer)
        && source.bytes.as_ref().is_none_or(|r| r.start <= r.end)
}

fn valid_pointer(pointer: &str) -> bool {
    if !pointer.is_empty() && !pointer.starts_with('/') {
        return false;
    }
    let mut chars = pointer.chars();
    while let Some(ch) = chars.next() {
        if ch == '~' && !matches!(chars.next(), Some('0' | '1')) {
            return false;
        }
    }
    true
}

/// `LawTiming::Within` text rule: positive canonical u64 decimal (no sign,
/// leading zero or overflow). The one parser for every admission path.
#[must_use]
pub fn canonical_positive_millis(text: &str) -> Option<u64> {
    text.parse::<u64>()
        .ok()
        .filter(|value| *value > 0 && value.to_string() == text)
}

/// Largest admitted `within` window: 2^63 ms. The cell's committed clock is a
/// nonnegative SQLite INTEGER, so `t ≤ 2^63 − 1` and `t + millis ≤ u64::MAX`:
/// opening an activation can never overflow, so no deadline law can refuse a
/// business commit.
pub const MAX_WITHIN_MILLIS: u64 = 1 << 63;
