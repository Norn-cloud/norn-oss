use crate::artifact_set::scope_conflict;
use norn_expr::temporal::timestamp_ordering_key;
use norn_ir::{ScopeRef, SettingReviewState, SettingRoot};

#[derive(Debug, Clone, Copy)]
pub struct ParameterWindow {
    pub from: (i64, u32),
    pub to: Option<(i64, u32)>,
    pub revision: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParameterError {
    Ambiguous,
    Missing,
    Invalid,
}

impl ParameterError {
    #[must_use]
    pub const fn code(self) -> &'static str {
        match self {
            Self::Ambiguous => "core.composition.parameter_ambiguous",
            Self::Missing => "core.composition.parameter_missing",
            Self::Invalid => "setting.validation.invalid_payload",
        }
    }
}

pub fn unique_active(
    windows: &[ParameterWindow],
    at: (i64, u32),
    revision: u64,
) -> Result<Option<usize>, ParameterError> {
    if windows.iter().any(|w| w.to.is_some_and(|to| to <= w.from)) {
        return Err(ParameterError::Invalid);
    }
    let mut winner = None;
    for (index, window) in windows.iter().enumerate() {
        if window.revision <= revision && window.from <= at && window.to.is_none_or(|to| at < to) {
            if winner.is_some() {
                return Err(ParameterError::Ambiguous);
            }
            winner = Some(index);
        }
    }
    Ok(winner)
}

#[derive(Debug)]
pub struct ParameterCandidate<'a> {
    pub setting: &'a SettingRoot,
    pub scope: &'a ScopeRef,
    pub revision: u64,
}

pub struct ParameterContext<'a> {
    pub key: &'a str,
    pub scope: &'a ScopeRef,
    pub precedence: &'a [ScopeRef],
    pub effective_at: &'a str,
    pub revision: u64,
}

fn window(
    candidate: &ParameterCandidate<'_>,
    context: &ParameterContext<'_>,
) -> Result<ParameterWindow, ParameterError> {
    for required in &candidate.setting.scope_required {
        let value = match required.as_str() {
            "orgId" => &context.scope.org_id,
            "tenantId" => &context.scope.tenant_id,
            "workspaceId" => &context.scope.workspace_id,
            "environmentId" => &context.scope.environment_id,
            "businessUnitId" => &context.scope.business_unit_id,
            _ => return Err(ParameterError::Invalid),
        };
        if value.as_ref().is_none_or(|s| s.trim().is_empty()) {
            return Err(ParameterError::Invalid);
        }
    }
    let parse = |s: &str| timestamp_ordering_key(s).map_err(|_error| ParameterError::Invalid);
    Ok(ParameterWindow {
        from: parse(&candidate.setting.effective_from)?,
        to: candidate
            .setting
            .effective_to
            .as_deref()
            .map(parse)
            .transpose()?,
        revision: candidate.revision,
    })
}

fn eligible(candidate: &ParameterCandidate<'_>, context: &ParameterContext<'_>) -> bool {
    candidate.revision <= context.revision
        && candidate.setting.setting_key == context.key
        && matches!(
            candidate.setting.review.state,
            SettingReviewState::Approved | SettingReviewState::Active
        )
}

pub fn resolve_parameter<'a>(
    candidates: &'a [ParameterCandidate<'a>],
    context: &ParameterContext<'_>,
    default: Option<&'a ParameterCandidate<'a>>,
) -> Result<&'a ParameterCandidate<'a>, ParameterError> {
    let at =
        timestamp_ordering_key(context.effective_at).map_err(|_error| ParameterError::Invalid)?;
    let mut winner = None;
    for (rank, scope) in context.precedence.iter().enumerate() {
        if scope_conflict(context.scope, scope).is_some()
            || context
                .precedence
                .get(..rank)
                .is_some_and(|seen| seen.contains(scope))
        {
            return Err(ParameterError::Invalid);
        }
        let group: Vec<_> = candidates
            .iter()
            .filter(|c| c.scope == scope && eligible(c, context))
            .collect();
        let windows = group
            .iter()
            .map(|c| window(c, context))
            .collect::<Result<Vec<_>, _>>()?;
        let selected = unique_active(&windows, at, context.revision)?;
        if winner.is_none() {
            winner = selected.and_then(|index| group.get(index).copied());
        }
    }
    if let Some(winner) = winner {
        return Ok(winner);
    }
    if let Some(default) = default.filter(|c| eligible(c, context)) {
        if scope_conflict(context.scope, default.scope).is_some() {
            return Err(ParameterError::Invalid);
        }
        if unique_active(&[window(default, context)?], at, context.revision)?.is_some() {
            return Ok(default);
        }
    }
    Err(ParameterError::Missing)
}
