#![doc = " Trusted matching for Core entitlement rows."]
#![doc = ""]
#![doc = " Source rows are data, not policy. The matcher validates and compares each"]
#![doc = " row against one trusted principal/resource/scope snapshot, then returns only"]
#![doc = " the closed relationship kind that generic `AccessIR` rules understand."]

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::entitlement::{EntitlementCondition, EntitlementGrantee, EntitlementStatus};

use crate::lower::{is_member_id, is_object_type_name};
use crate::pdp::ConjunctOutcome;
use crate::request::{
    AccessRequest, AttrValue, EntitlementInput, PrincipalInput, ScopeKey, is_exact_value,
};

#[doc = " Stable validation error for an imported entitlement row."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EntitlementValidationError {
    #[doc = " A required identity or provenance field is empty or wildcarded."]
    ValueInvalid,
    #[doc = " A Norn object type or action id has invalid shape."]
    IdentifierInvalid,
    #[doc = " The grantee reference does not agree with its closed kind."]
    GranteeTypeInvalid,
    #[doc = " The action list is empty or duplicated."]
    ActionsInvalid,
    #[doc = " An entitlement scope attribute is not an exact scalar binding."]
    ScopeAttributeInvalid,
    #[doc = " The entitlement's physical scope is empty or wildcarded."]
    ScopeInvalid,
    #[doc = " A relationship link id is invalid."]
    LinkInvalid,
}

impl EntitlementValidationError {
    #[doc = " Stable machine-readable code."]
    #[must_use]
    pub const fn code(self) -> &'static str {
        match self {
            Self::ValueInvalid => "authz.entitlement.value_invalid",
            Self::IdentifierInvalid => "authz.entitlement.identifier_invalid",
            Self::GranteeTypeInvalid => "authz.entitlement.grantee_type_invalid",
            Self::ActionsInvalid => "authz.entitlement.actions_invalid",
            Self::ScopeAttributeInvalid => "authz.entitlement.scope_attribute_invalid",
            Self::ScopeInvalid => "authz.entitlement.scope_invalid",
            Self::LinkInvalid => "authz.entitlement.link_invalid",
        }
    }
}

#[doc = " Validate the canonical row and its physical scope before admitting it to a"]
#[doc = " trusted entitlement snapshot."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = ""]
#[doc = " Returns a stable validation error for malformed identities, provenance,"]
#[doc = " actions, scope attributes, physical scope, or relationship references."]
pub fn validate_entitlement(input: &EntitlementInput) -> Result<(), EntitlementValidationError> {
    let row = &input.entitlement;
    if !evidence_value(&row.id)
        || !evidence_value(&row.source.system)
        || !evidence_value(&row.source.record_id)
        || !evidence_value(&row.source.version)
    {
        return Err(EntitlementValidationError::ValueInvalid);
    }
    if !input.scope.is_exact() {
        return Err(EntitlementValidationError::ScopeInvalid);
    }
    if !is_object_type_name(row.target_type.as_str()) {
        return Err(EntitlementValidationError::IdentifierInvalid);
    }
    if !is_object_type_name(row.grantee.object_type().as_str())
        || !is_exact_value(row.grantee.key())
    {
        return Err(EntitlementValidationError::IdentifierInvalid);
    }
    match &row.grantee {
        EntitlementGrantee::Role { object_type, .. } if object_type.as_str() != "identity.Role" => {
            return Err(EntitlementValidationError::GranteeTypeInvalid);
        }
        EntitlementGrantee::Group { object_type, .. }
            if object_type.as_str() != "identity.Group" =>
        {
            return Err(EntitlementValidationError::GranteeTypeInvalid);
        }
        EntitlementGrantee::Role { .. }
        | EntitlementGrantee::Group { .. }
        | EntitlementGrantee::Principal { .. } => {}
    }
    let mut actions = BTreeSet::new();
    if row.actions.is_empty()
        || row
            .actions
            .iter()
            .any(|action| !valid_action_id(action) || !actions.insert(action))
    {
        return Err(EntitlementValidationError::ActionsInvalid);
    }
    for (name, value) in &row.scope_attributes {
        if !is_member_id(name) || !is_exact_value(value) {
            return Err(EntitlementValidationError::ScopeAttributeInvalid);
        }
    }
    match &row.condition {
        EntitlementCondition::None => {}
        EntitlementCondition::OwnerOnly { link } => {
            if !is_member_id(link.as_str()) {
                return Err(EntitlementValidationError::LinkInvalid);
            }
        }
        EntitlementCondition::LinkedRecord { link, target } => {
            if !is_member_id(link.as_str()) {
                return Err(EntitlementValidationError::LinkInvalid);
            }
            if !is_object_type_name(target.object_type.as_str()) || !is_exact_value(&target.key) {
                return Err(EntitlementValidationError::IdentifierInvalid);
            }
        }
    }
    Ok(())
}

#[doc = " Stable, bounded per-row outcome included by the explain path."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntitlementRowEvaluation {
    #[doc = " Canonical `core.Entitlement` key."]
    pub id: String,
    #[doc = " Provenance system."]
    pub source_system: String,
    #[doc = " Source record id."]
    pub source_record_id: String,
    #[doc = " Source record version."]
    pub source_version: String,
    #[doc = " Imported status."]
    pub status: EntitlementStatus,
    #[doc = " Result after comparing the row with this request."]
    pub outcome: EntitlementRowOutcome,
}

#[doc = " Why one relevant row did or did not match."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EntitlementRowOutcome {
    #[doc = " An enforced row matched every predicate and can contribute a grant."]
    EnforcedMatch,
    #[doc = " A matching shadow row is visible in explain but cannot grant in production."]
    ShadowMatch,
    #[doc = " A candidate row did not match one of the request predicates."]
    Mismatch(EntitlementDenialReason),
    #[doc = " The row unexpectedly failed validation and was excluded defensively."]
    Invalid(EntitlementValidationError),
}

#[doc = " Stable reason that a related entitlement row did not match."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EntitlementDenialReason {
    #[doc = " The row targets another Norn type."]
    TargetTypeMismatch,
    #[doc = " The row grants another action."]
    ActionMismatch,
    #[doc = " A target scope attribute is absent or has another exact value."]
    ScopeAttributeMismatch,
    #[doc = " The owner link does not resolve to the acting principal's represented identity."]
    OwnerMismatch,
    #[doc = " The configured link does not resolve to the row's exact linked object."]
    LinkedRecordMismatch,
}

impl EntitlementDenialReason {
    #[doc = " Stable machine-readable code."]
    #[must_use]
    pub const fn code(self) -> &'static str {
        match self {
            Self::TargetTypeMismatch => "authz.entitlement.target_type_mismatch",
            Self::ActionMismatch => "authz.entitlement.action_mismatch",
            Self::ScopeAttributeMismatch => "authz.entitlement.scope_attribute_mismatch",
            Self::OwnerMismatch => "authz.entitlement.owner_mismatch",
            Self::LinkedRecordMismatch => "authz.entitlement.linked_record_mismatch",
        }
    }
}

#[doc = " Exact provenance for one row that matched in either mode."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntitlementMatch {
    #[doc = " Canonical `core.Entitlement` key."]
    pub id: String,
    #[doc = " Provenance system."]
    pub source_system: String,
    #[doc = " Source record id."]
    pub source_record_id: String,
    #[doc = " Source record version."]
    pub source_version: String,
}

#[doc = " Entitlement-specific result attached to every PDP explanation."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntitlementEvaluation {
    #[doc = " Whether an enforced row matched; `notEvaluated` when an outer gate stops access."]
    pub outcome: ConjunctOutcome,
    #[doc = " Enforced rows that matched all predicates."]
    pub enforced_matches: Vec<EntitlementMatch>,
    #[doc = " Matching shadow rows; they never grant in production."]
    pub shadow_matches: Vec<EntitlementMatch>,
    #[doc = " Bounded diagnostics for rows related to this principal and physical scope."]
    pub rows: Vec<EntitlementRowEvaluation>,
    #[doc = " Relevant row diagnostics omitted by the fixed output bound."]
    pub omitted_rows: usize,
    #[doc = " Final PDP result after promoting matching shadow rows. Absent when none"]
    #[doc = " match; outer capability, delegation, and request gates still apply."]
    pub would_allow_if_enforced: Option<bool>,
}

impl EntitlementEvaluation {
    pub(crate) fn not_evaluated() -> Self {
        Self {
            outcome: ConjunctOutcome::NotEvaluated,
            enforced_matches: Vec::new(),
            shadow_matches: Vec::new(),
            rows: Vec::new(),
            omitted_rows: 0,
            would_allow_if_enforced: None,
        }
    }
}

pub(crate) const MAX_EXPLAINED_ENTITLEMENTS: usize = 64;
const MAX_EVIDENCE_VALUE_BYTES: usize = 1024;
const ENTITLEMENT_KIND_COUNT: usize = 3;

pub(crate) struct EntitlementMatches {
    pub(crate) evaluation: EntitlementEvaluation,
    pub(crate) enforced_kinds: BTreeSet<&'static str>,
    pub(crate) all_kinds: BTreeSet<&'static str>,
    pub(crate) has_relevant_shadow: bool,
}

#[doc = " Fast path for [`crate::Pdp::decide`]: collects only the matched enforced"]
#[doc = " condition kinds without allocating row diagnostics or sorting."]
pub(crate) fn evaluate_enforced_kinds(
    request: &AccessRequest,
    scope: &ScopeKey,
    inputs: &[EntitlementInput],
) -> BTreeSet<&'static str> {
    let mut enforced_kinds = BTreeSet::new();
    if &request.resource.scope != scope {
        return enforced_kinds;
    }
    let resource_type = request.resource.object_type.as_str();
    for input in inputs {
        let row = &input.entitlement;
        if row.status != EntitlementStatus::Enforced
            || row.target_type.as_str() != resource_type
            || &input.scope != scope
            || !grantee_is_candidate(&row.grantee, &request.principal)
        {
            continue;
        }
        if validate_entitlement(input).is_ok() && match_matches(request, input).is_ok() {
            enforced_kinds.insert(condition_kind(&row.condition));
            if enforced_kinds.len() == ENTITLEMENT_KIND_COUNT {
                break;
            }
        }
    }
    enforced_kinds
}

pub(crate) fn evaluate_entitlements(
    request: &AccessRequest,
    scope: &ScopeKey,
    inputs: &[EntitlementInput],
) -> EntitlementMatches {
    let mut rows = Vec::new();
    let mut enforced_matches = Vec::new();
    let mut shadow_matches = Vec::new();
    let mut enforced_kinds = BTreeSet::new();
    let mut all_kinds = BTreeSet::new();
    let mut has_relevant_shadow = false;
    let mut total_rows = 0_usize;

    if &request.resource.scope == scope {
        let resource_type = request.resource.object_type.as_str();
        for input in inputs {
            let row = &input.entitlement;
            if &input.scope != scope || !grantee_is_candidate(&row.grantee, &request.principal) {
                continue;
            }
            let outcome = match validate_entitlement(input) {
                Err(error) => EntitlementRowOutcome::Invalid(error),
                Ok(()) => match match_matches(request, input) {
                    Err(reason) => EntitlementRowOutcome::Mismatch(reason),
                    Ok(()) => match row.status {
                        EntitlementStatus::Enforced => {
                            let kind = condition_kind(&row.condition);
                            enforced_kinds.insert(kind);
                            all_kinds.insert(kind);
                            enforced_matches.push(match_evidence(input));
                            EntitlementRowOutcome::EnforcedMatch
                        }
                        EntitlementStatus::Shadow => {
                            has_relevant_shadow = true;
                            let kind = condition_kind(&row.condition);
                            all_kinds.insert(kind);
                            shadow_matches.push(match_evidence(input));
                            EntitlementRowOutcome::ShadowMatch
                        }
                    },
                },
            };
            total_rows = total_rows.saturating_add(1);
            rows.push((
                row.target_type.as_str() == resource_type,
                EntitlementRowEvaluation {
                    id: bounded_text(&row.id),
                    source_system: bounded_text(&row.source.system),
                    source_record_id: bounded_text(&row.source.record_id),
                    source_version: bounded_text(&row.source.version),
                    status: row.status,
                    outcome,
                },
            ));
        }
    }

    enforced_matches.sort_by(match_order);
    enforced_matches.truncate(MAX_EXPLAINED_ENTITLEMENTS);
    shadow_matches.sort_by(match_order);
    shadow_matches.truncate(MAX_EXPLAINED_ENTITLEMENTS);
    rows.sort_by(|left, right| {
        right
            .0
            .cmp(&left.0)
            .then_with(|| row_order(&left.1, &right.1))
    });
    rows.truncate(MAX_EXPLAINED_ENTITLEMENTS);

    let omitted_rows = total_rows.saturating_sub(rows.len());
    let outcome = if enforced_matches.is_empty() {
        ConjunctOutcome::Deny
    } else {
        ConjunctOutcome::Allow
    };
    EntitlementMatches {
        evaluation: EntitlementEvaluation {
            outcome,
            enforced_matches,
            shadow_matches,
            rows: rows.into_iter().map(|(_, row)| row).collect(),
            omitted_rows,
            would_allow_if_enforced: None,
        },
        enforced_kinds,
        all_kinds,
        has_relevant_shadow,
    }
}

fn match_order(left: &EntitlementMatch, right: &EntitlementMatch) -> std::cmp::Ordering {
    (
        &left.id,
        &left.source_system,
        &left.source_record_id,
        &left.source_version,
    )
        .cmp(&(
            &right.id,
            &right.source_system,
            &right.source_record_id,
            &right.source_version,
        ))
}

fn row_order(
    left: &EntitlementRowEvaluation,
    right: &EntitlementRowEvaluation,
) -> std::cmp::Ordering {
    (
        &left.id,
        &left.source_system,
        &left.source_record_id,
        &left.source_version,
    )
        .cmp(&(
            &right.id,
            &right.source_system,
            &right.source_record_id,
            &right.source_version,
        ))
        .then_with(|| status_key(left.status).cmp(status_key(right.status)))
        .then_with(|| outcome_key(&left.outcome).cmp(&outcome_key(&right.outcome)))
}

const fn status_key(status: EntitlementStatus) -> &'static str {
    match status {
        EntitlementStatus::Enforced => "enforced",
        EntitlementStatus::Shadow => "shadow",
    }
}

const fn outcome_key(outcome: &EntitlementRowOutcome) -> (&'static str, &'static str) {
    match outcome {
        EntitlementRowOutcome::EnforcedMatch => ("enforced_match", ""),
        EntitlementRowOutcome::ShadowMatch => ("shadow_match", ""),
        EntitlementRowOutcome::Mismatch(reason) => ("mismatch", reason.code()),
        EntitlementRowOutcome::Invalid(error) => ("invalid", error.code()),
    }
}

fn match_evidence(input: &EntitlementInput) -> EntitlementMatch {
    EntitlementMatch {
        id: bounded_text(&input.entitlement.id),
        source_system: bounded_text(&input.entitlement.source.system),
        source_record_id: bounded_text(&input.entitlement.source.record_id),
        source_version: bounded_text(&input.entitlement.source.version),
    }
}

fn match_matches(
    request: &AccessRequest,
    input: &EntitlementInput,
) -> Result<(), EntitlementDenialReason> {
    let row = &input.entitlement;
    if row.target_type.as_str() != request.resource.object_type.as_str() {
        return Err(EntitlementDenialReason::TargetTypeMismatch);
    }
    if !row
        .actions
        .iter()
        .any(|action| action == &request.action_id)
    {
        return Err(EntitlementDenialReason::ActionMismatch);
    }
    for (name, value) in &row.scope_attributes {
        if !matches!(
            request.resource.attributes.get(name),
            Some(AttrValue::String(actual)) if actual == value
        ) {
            return Err(EntitlementDenialReason::ScopeAttributeMismatch);
        }
    }
    match &row.condition {
        EntitlementCondition::None => Ok(()),
        EntitlementCondition::OwnerOnly { link } => {
            let Some(principal) = request
                .principal
                .attributes
                .get("represents")
                .and_then(object_ref_parts)
            else {
                return Err(EntitlementDenialReason::OwnerMismatch);
            };
            if resource_link_matches(&request.resource.attributes, link.as_str(), principal) {
                Ok(())
            } else {
                Err(EntitlementDenialReason::OwnerMismatch)
            }
        }
        EntitlementCondition::LinkedRecord { link, target } => {
            let expected = (target.object_type.as_str(), target.key.as_str());
            if resource_link_matches(&request.resource.attributes, link.as_str(), expected) {
                Ok(())
            } else {
                Err(EntitlementDenialReason::LinkedRecordMismatch)
            }
        }
    }
}

fn resource_link_matches(
    attributes: &BTreeMap<String, AttrValue>,
    link: &str,
    expected: (&str, &str),
) -> bool {
    match attributes.get(link) {
        Some(value @ AttrValue::Record(_)) => object_ref_parts(value) == Some(expected),
        Some(AttrValue::Set(values)) => values
            .iter()
            .filter_map(object_ref_parts)
            .any(|reference| reference == expected),
        _ => false,
    }
}

fn object_ref_parts(value: &AttrValue) -> Option<(&str, &str)> {
    let AttrValue::Record(fields) = value else {
        return None;
    };
    let (Some(AttrValue::String(object_type)), Some(AttrValue::String(key))) =
        (fields.get("type"), fields.get("key"))
    else {
        return None;
    };
    (fields.len() == 2).then_some((object_type.as_str(), key.as_str()))
}

fn grantee_is_candidate(grantee: &EntitlementGrantee, principal: &PrincipalInput) -> bool {
    match grantee {
        EntitlementGrantee::Role { key, .. } => {
            contains_string_set(principal.attributes.get("entitlement_roles"), key)
        }
        EntitlementGrantee::Group { key, .. } => {
            contains_string_set(principal.attributes.get("entitlement_groups"), key)
        }
        EntitlementGrantee::Principal { object_type, key } => principal
            .attributes
            .get("represents")
            .and_then(object_ref_parts)
            .is_some_and(|(actual_type, actual_key)| {
                actual_type == object_type.as_str() && actual_key == key.as_str()
            }),
    }
}

fn contains_string_set(value: Option<&AttrValue>, expected: &str) -> bool {
    match value {
        Some(AttrValue::Set(values)) => values
            .iter()
            .any(|value| matches!(value, AttrValue::String(value) if value == expected)),
        _ => false,
    }
}

const fn condition_kind(condition: &EntitlementCondition) -> &'static str {
    match condition {
        EntitlementCondition::None => "none",
        EntitlementCondition::OwnerOnly { .. } => "ownerOnly",
        EntitlementCondition::LinkedRecord { .. } => "linkedRecord",
    }
}

fn evidence_value(value: &str) -> bool {
    is_exact_value(value) && value.len() <= MAX_EVIDENCE_VALUE_BYTES
}

fn bounded_text(value: &str) -> String {
    if value.len() <= MAX_EVIDENCE_VALUE_BYTES {
        return value.to_owned();
    }
    let mut end = MAX_EVIDENCE_VALUE_BYTES.saturating_sub(3);
    while !value.is_char_boundary(end) {
        end = end.saturating_sub(1);
    }
    format!("{}…", value.get(..end).unwrap_or_default())
}

fn valid_action_id(value: &str) -> bool {
    is_exact_value(value)
        && value.split('.').all(|part| {
            !part.is_empty()
                && part.chars().all(|character| {
                    character.is_ascii_alphanumeric() || character == '_' || character == '-'
                })
        })
}
