//! Structured normative declarations. Data only; these are not authorization grants.
use crate::{IrVersion01, LawIR, v2::core::CoreProgram};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Reviewed structured language; predicates retain the existing ZEN semantics.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DeonticIR {
    pub deontic_version: IrVersion01,
    pub authorities: Vec<AuthoritySource>,
    pub rules: Vec<DeonticRule>,
}

/// A declared signed source, not a claim that its signature has been verified.
/// Verification and tenant selection belong to the authority admission boundary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AuthoritySource {
    pub id: String,
    pub version: String,
    pub document_sha256: String,
    pub signer: String,
    pub signature: String,
    pub source: RuleSourceSpan,
}

/// Source JSON pointer plus an optional half-open UTF-8 byte range.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RuleSourceSpan {
    pub artifact_id: String,
    pub pointer: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bytes: Option<RuleByteRange>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RuleByteRange {
    pub start: u32,
    pub end: u32,
}

/// The normative grade is separate from the temporal wrapper in `law`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DeonticModality {
    Obligation,
    Permission,
    Prohibition,
}

/// A law template with explicit authority, exceptions and preferences.
/// `law.condition`, `law.timing` and `law.response` supply typed slots;
/// `law.modality` must agree with the normative grade before law lowering.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DeonticRule {
    pub law: LawIR,
    pub modality: DeonticModality,
    pub authority_id: String,
    pub authority_version: String,
    pub source: RuleSourceSpan,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub exceptions: Vec<RuleException>,
    /// Explicit rule identities preferred to this rule; not numeric authority ranking.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub defeated_by: Vec<String>,
}

/// A rule's exception is the law exception struct: one shape, one home. A
/// rule may carry exceptions here or on `law.exceptions`, never both.
pub type RuleException = crate::LawException;

/// Structured authoring over the existing law and normative source model.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StructuredRequirement {
    pub norm: DeonticRule,
    pub timing: RequirementTiming,
    pub wording: RequirementWording,
}

/// Closed safety fragment plus one event-activated deadline form. No fairness,
/// unbounded progress or wall-clock reads.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RequirementTiming {
    /// Condition and response are evaluated at every applicable committed state.
    EveryCommittedState,
    /// Condition and response refer to the same proposed commit's state.
    /// This is not an edge trigger or a promise to respond in a later commit.
    SameCommit,
    /// LAW-WITHIN-1: a committed trigger transition opens an activation that a
    /// later satisfying commit must discharge before `law.timing`'s deadline.
    Within(WithinTiming),
}

/// Activation policy for `within`; the duration stays in `law.timing`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WithinTiming {
    /// Lifecycle transition identity on the subject that opens an activation.
    /// Admission (norn-checker) checks it is nonblank; resolving it against the
    /// subject's lifecycle is catalog admission (TARGET).
    pub trigger: String,
    /// What a trigger does while an activation is already open.
    pub retrigger: RetriggerPolicy,
    /// A total Boolean program over the committed input snapshot bound as `self`.
    /// When true it closes an open activation unpaid.
    #[serde(
        default,
        deserialize_with = "crate::members::present_non_null",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "CoreProgram")]
    pub cancel: Option<CoreProgram>,
    /// Principal or role answerable for discharge; grants no authority.
    pub accountable: String,
    /// Business calendar for the deadline. No calendar is admitted yet: refuses.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub calendar: Option<CalendarPin>,
}

/// Exact pinned calendar identity.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CalendarPin {
    /// Calendar artifact identity.
    pub id: String,
    /// Exact calendar version.
    pub version: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RetriggerPolicy {
    /// A trigger while open is recorded as ignored; the first deadline stands.
    KeepFirst,
    /// A trigger while open restarts the window from the triggering commit.
    Restart,
}

/// Canonical identity of one activation: the effective law instance, the
/// subject and the opening commit. Never a string concatenation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ActivationKey {
    /// Governing law identity.
    pub law_id: String,
    /// SHA-256 of the effective instance's canonical `LawIR`.
    pub law_digest: String,
    /// Attachment origin of the effective law instance.
    pub origin: String,
    /// Subject record identity.
    pub subject_id: String,
    /// Ledger position of the commit that opened (or restarted) it.
    pub trigger_seq: u64,
}

impl ActivationKey {
    /// `sha256("norn.activation.v1\0" ‖ canonical_json(key))`, lowercase hex.
    ///
    /// # Errors
    /// Canonical encoding failure.
    pub fn id(&self) -> Result<String, norn_canonical::CanonicalJsonError> {
        norn_canonical::domain_hash_hex(b"norn.activation.v1\0", self)
    }
}

/// One open duty for a law instance and subject. Times are cell clock millis.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Activation {
    /// Canonical identity; events name it by [`ActivationKey::id`].
    pub key: ActivationKey,
    /// Trigger transition identity.
    pub trigger: String,
    /// Committed clock of the opening commit.
    pub start_millis: u64,
    /// Exclusive: a commit at `deadline_millis` no longer discharges.
    pub deadline_millis: u64,
    /// Declared retrigger policy.
    pub retrigger: RetriggerPolicy,
    /// Accountable subject; grants no authority.
    pub accountable: String,
}

/// Recorded monitor outcome; a violation is an event, never a silent pass.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum ActivationEvent {
    /// A trigger opened an activation.
    Activated { activation: Activation },
    /// A `restart` trigger replaced the open activation.
    Restarted {
        activation: Activation,
        previous_id: String,
    },
    /// A `keep_first` trigger left the open activation unchanged.
    RetriggerIgnored { activation_id: String, at_seq: u64 },
    /// A commit before the deadline satisfied the response.
    Discharged {
        activation_id: String,
        at_seq: u64,
        at_millis: u64,
    },
    /// A commit before the deadline satisfied the cancel predicate only.
    Cancelled {
        activation_id: String,
        at_seq: u64,
        at_millis: u64,
    },
    /// The deadline passed undischarged. Recorded in the first ledger commit,
    /// at `at_seq`/`at_millis ≥ deadline_millis`, that is either this
    /// activation's deadline timer or a commit touching its subject.
    Violated {
        activation: Activation,
        at_seq: u64,
        at_millis: u64,
    },
}

/// LAW-WORDING-LOCALE-1: complete reviewed display data, ordered by BCP 47 tag.
/// Wording is never executable and does not change the law's semantic identity.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(transparent)]
pub struct RequirementWording(
    #[schemars(extend("minProperties" = 1))]
    pub  std::collections::BTreeMap<String, LocalizedRequirement>,
);

/// One complete translation, including every phrase used by the renderer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LocalizedRequirement {
    pub direction: TextDirection,
    #[schemars(pattern(r"\S"))]
    pub scope: String,
    #[schemars(pattern(r"\S"))]
    pub activation: String,
    #[schemars(pattern(r"\S"))]
    pub component: String,
    #[schemars(pattern(r"\S"))]
    pub response: String,
    pub labels: RequirementLabels,
    pub terms: RequirementTerms,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum TextDirection {
    Ltr,
    Rtl,
}

impl TextDirection {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ltr => "ltr",
            Self::Rtl => "rtl",
        }
    }
}

impl RequirementWording {
    /// LAW-WORDING-LOCALE-1 also applies to programmatically constructed values.
    ///
    /// # Errors
    /// Refuses malformed/duplicate tags and incomplete or blank translations.
    pub fn validate(&self) -> Result<(), &'static str> {
        crate::reviewed_locale::validate(&self.0, LocalizedRequirement::validate)
    }

    /// Select only the requested BCP 47 tag (case insensitive); never fall back.
    ///
    /// # Errors
    /// Refuses invalid wording or an unavailable requested locale.
    pub fn locale(&self, tag: &str) -> Result<&LocalizedRequirement, &'static str> {
        crate::reviewed_locale::select(&self.0, tag, LocalizedRequirement::validate)
    }
}

impl LocalizedRequirement {
    fn validate(&self) -> Result<(), &'static str> {
        if [
            &self.scope,
            &self.activation,
            &self.component,
            &self.response,
            &self.labels.scope,
            &self.labels.condition,
            &self.labels.component,
            &self.labels.grade,
            &self.labels.timing,
            &self.labels.response,
            &self.labels.source,
            &self.labels.preferences,
            &self.labels.exception,
            &self.terms.company,
            &self.terms.application,
            &self.terms.cell,
            &self.terms.entity,
            &self.terms.commitments,
            &self.terms.obligation,
            &self.terms.permission,
            &self.terms.prohibition,
            &self.terms.same_commit,
            &self.terms.every_committed_state,
            &self.terms.grounding,
        ]
        .iter()
        .any(|s| s.trim().is_empty())
            || [&self.terms.pack, &self.terms.within]
                .iter()
                .any(|t| t.as_ref().is_some_and(|s| s.trim().is_empty()))
        {
            return Err("law.wording.incomplete_locale");
        }
        Ok(())
    }
}

impl<'de> Deserialize<'de> for RequirementWording {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        crate::reviewed_locale::deserialize(deserializer, LocalizedRequirement::validate).map(Self)
    }
}

/// Complete display vocabulary; missing fields refuse at decode.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RequirementLabels {
    #[schemars(pattern(r"\S"))]
    pub scope: String,
    #[schemars(pattern(r"\S"))]
    pub condition: String,
    #[schemars(pattern(r"\S"))]
    pub component: String,
    #[schemars(pattern(r"\S"))]
    pub grade: String,
    #[schemars(pattern(r"\S"))]
    pub timing: String,
    #[schemars(pattern(r"\S"))]
    pub response: String,
    #[schemars(pattern(r"\S"))]
    pub source: String,
    #[schemars(pattern(r"\S"))]
    pub preferences: String,
    #[schemars(pattern(r"\S"))]
    pub exception: String,
}

/// Complete display vocabulary; missing fields refuse at decode.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RequirementTerms {
    #[schemars(pattern(r"\S"))]
    pub company: String,
    #[schemars(pattern(r"\S"))]
    pub application: String,
    #[schemars(pattern(r"\S"))]
    pub cell: String,
    #[schemars(pattern(r"\S"))]
    pub entity: String,
    #[schemars(pattern(r"\S"))]
    pub commitments: String,
    #[schemars(pattern(r"\S"))]
    pub obligation: String,
    #[schemars(pattern(r"\S"))]
    pub permission: String,
    #[schemars(pattern(r"\S"))]
    pub prohibition: String,
    #[schemars(pattern(r"\S"))]
    pub same_commit: String,
    #[schemars(pattern(r"\S"))]
    pub every_committed_state: String,
    #[schemars(pattern(r"\S"))]
    pub grounding: String,
    /// Required to render a `within` requirement; other timings never read it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(pattern(r"\S"))]
    pub within: Option<String>,
    /// Required to render a pack-rooted law; other roots never read it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(pattern(r"\S"))]
    pub pack: Option<String>,
}

/// Public structured-requirement schema, including complete locale vocabulary.
#[must_use]
pub fn structured_requirement_schema() -> schemars::Schema {
    schemars::schema_for!(StructuredRequirement)
}

pub(crate) fn valid_locale_tag(tag: &str) -> bool {
    const IRREGULAR: &[&str] = &[
        "en-gb-oed",
        "i-ami",
        "i-bnn",
        "i-default",
        "i-enochian",
        "i-hak",
        "i-klingon",
        "i-lux",
        "i-mingo",
        "i-navajo",
        "i-pwn",
        "i-tao",
        "i-tay",
        "i-tsu",
        "sgn-be-fr",
        "sgn-be-nl",
        "sgn-ch-de",
    ];
    let lower = tag.to_ascii_lowercase();
    if IRREGULAR.contains(&lower.as_str()) {
        return true;
    }
    let mut parts = lower.split('-').peekable();
    let Some(language) = parts.next() else {
        return false;
    };
    let alnum =
        |s: &str| !s.is_empty() && s.len() <= 8 && s.bytes().all(|b| b.is_ascii_alphanumeric());
    let alpha = |s: &str| s.bytes().all(|b| b.is_ascii_alphabetic());
    if language == "x" {
        return parts.peek().is_some() && parts.all(alnum);
    }
    if !(2..=8).contains(&language.len()) || !alpha(language) {
        return false;
    }
    if language.len() <= 3 {
        for _ in 0..3 {
            if parts.peek().is_some_and(|s| s.len() == 3 && alpha(s)) {
                parts.next();
            } else {
                break;
            }
        }
    }
    if parts.peek().is_some_and(|s| s.len() == 4 && alpha(s)) {
        parts.next();
    }
    if parts.peek().is_some_and(|s| {
        (s.len() == 2 && alpha(s)) || (s.len() == 3 && s.bytes().all(|b| b.is_ascii_digit()))
    }) {
        parts.next();
    }
    let mut variants = std::collections::BTreeSet::new();
    while parts.peek().is_some_and(|s| {
        alnum(s) && (s.len() >= 5 || (s.len() == 4 && s.starts_with(|c: char| c.is_ascii_digit())))
    }) {
        if !variants.insert(parts.next()) {
            return false;
        }
    }
    let mut extensions = std::collections::BTreeSet::new();
    while let Some(singleton) = parts.next() {
        if singleton == "x" {
            return parts.peek().is_some() && parts.all(alnum);
        }
        if singleton.len() != 1 || !alnum(singleton) || !extensions.insert(singleton) {
            return false;
        }
        let mut has_subtag = false;
        while parts.peek().is_some_and(|s| s.len() >= 2 && alnum(s)) {
            parts.next();
            has_subtag = true;
        }
        if !has_subtag {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod locale_properties {
    use super::valid_locale_tag;
    use hegel::generators::from_regex;

    #[test]
    fn accepted_locale_tags_have_bcp47_syntax() {
        crate::assert_hegel(256, |tc| {
            let tag = tc.draw(from_regex("[a-zA-Z0-9_-]{0,60}"));
            if valid_locale_tag(&tag) {
                assert!(language_tags::LanguageTag::parse(&tag).is_ok());
            }
        });
    }

    #[test]
    fn generated_language_tags_are_case_insensitive() {
        crate::assert_hegel(256, |tc| {
            let language = tc.draw(from_regex("[a-z]{2,3}"));
            let extlang = tc.draw(from_regex("[a-z]{3}"));
            let script = tc.draw(from_regex("[A-Z][a-z]{3}"));
            let region = tc.draw(from_regex("[A-Z]{2}"));
            let variant = tc.draw(from_regex("[a-z]{5,8}"));
            let extension = tc.draw(from_regex("[a-z0-9]{2,8}"));
            let private = tc.draw(from_regex("[a-z0-9]{1,8}"));
            let base = format!("{language}-{extlang}-{script}-{region}-{variant}");
            let tag = format!("{base}-a-{extension}-x-{private}");
            assert!(valid_locale_tag(&tag));
            assert!(valid_locale_tag(&tag.to_ascii_uppercase()));
            assert!(language_tags::LanguageTag::parse(&tag).is_ok());
            for duplicate in [
                format!("{base}-{variant}"),
                format!("{base}-a-{extension}-a-{extension}"),
            ] {
                assert!(language_tags::LanguageTag::parse(&duplicate).is_ok());
                assert!(!valid_locale_tag(&duplicate));
            }
        });
    }
}
