use norn_expr::{Type, ZenTypeEnv};
use norn_ir::ResourceLimitProfile;
use norn_ir::v2::core::CoreProgram;

use super::ACTION_CODE;
use crate::core_expr::admit_program_against_env;
use crate::expression_diagnostics::ExpressionDiagnostics;

/// Admit a typed Core command program, recording admission and budget findings.
pub(super) fn check_action_command_expression(
    program: &CoreProgram,
    expected: &Type,
    environment: &ZenTypeEnv,
    path: &str,
    label: &str,
    diagnostics: &mut ExpressionDiagnostics<'_>,
    artifact_id: Option<&str>,
) -> bool {
    check_action_expression_with_cost(
        program,
        expected,
        environment,
        ActionExpressionSite {
            path,
            command_label: Some(label),
            limits: &ResourceLimitProfile::norn_limits_v1(),
        },
        diagnostics,
        artifact_id,
    )
    .is_some()
}

#[derive(Clone, Copy)]
pub(super) struct ActionExpressionSite<'a> {
    pub(super) path: &'a str,
    pub(super) command_label: Option<&'a str>,
    pub(super) limits: &'a ResourceLimitProfile,
}

/// Admit an action [`CoreProgram`] against `environment`, `expected`, and `site.limits`,
/// returning its static worst-case fuel bound on success.
pub(super) fn check_action_expression_with_cost(
    program: &CoreProgram,
    expected: &Type,
    environment: &ZenTypeEnv,
    site: ActionExpressionSite<'_>,
    diagnostics: &mut ExpressionDiagnostics<'_>,
    artifact_id: Option<&str>,
) -> Option<u64> {
    let ActionExpressionSite {
        path,
        command_label,
        limits,
    } = site;
    let budget = limits.turn.fuel_units;
    let label = command_label.unwrap_or("precondition");
    let admission = if command_label.is_none() {
        crate::core_expr::admit_precondition(program, environment, budget)
    } else if matches!(expected, Type::Json) {
        crate::core_expr::admit_program_against_env_any(program, environment, budget)
    } else {
        admit_program_against_env(program, environment, expected, budget)
    };
    match admission {
        Ok(admitted) => Some(admitted.report().cost_bound),
        Err(error) => {
            diagnostics.push_core_error(&error, path, label, ACTION_CODE, artifact_id);
            None
        }
    }
}
