use norn_expr::{Expression, Type, ZenTypeEnv, check_expression_with_root_bounds};
use norn_ir::{ResourceLimitProfile, ZenExpression};

use super::{ACTION_CODE, action_expression_root_bounds};
use crate::envelope::invalid_diagnostic;
use crate::expression_diagnostics::ExpressionDiagnostics;

/// Compile and type-check a command expression, recording the expression-profile findings.
pub(super) fn check_action_command_expression(
    source: &ZenExpression,
    expected: &Type,
    environment: &ZenTypeEnv,
    path: &str,
    label: &str,
    diagnostics: &mut ExpressionDiagnostics<'_>,
    artifact_id: Option<&str>,
) -> bool {
    check_action_expression_with_cost(
        source,
        expected,
        environment,
        ActionExpressionSite {
            path,
            label,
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
    pub(super) label: &'a str,
    pub(super) limits: &'a ResourceLimitProfile,
}

/// VAL-UNIT: retain informational unit inference at the action admission boundary.
pub(super) fn check_action_expression_with_cost(
    source: &ZenExpression,
    expected: &Type,
    environment: &ZenTypeEnv,
    site: ActionExpressionSite<'_>,
    diagnostics: &mut ExpressionDiagnostics<'_>,
    artifact_id: Option<&str>,
) -> Option<u64> {
    let ActionExpressionSite {
        path,
        label,
        limits,
    } = site;
    let expression = match Expression::compile(source.as_str()) {
        Ok(expression) => expression,
        Err(error) => {
            diagnostics.push(invalid_diagnostic(
                ACTION_CODE,
                format!(
                    "{label} expression {:?} does not compile: {error}",
                    source.as_str()
                ),
                path,
                artifact_id,
            ));
            return None;
        }
    };
    match check_expression_with_root_bounds(
        &expression,
        environment,
        expected,
        limits,
        &action_expression_root_bounds(environment),
    ) {
        Ok(checked) => {
            for note in checked.notes() {
                let mut diagnostic =
                    invalid_diagnostic(note.code, note.message.clone(), path, artifact_id);
                diagnostic.severity = norn_ir::DiagnosticSeverity::Info;
                diagnostics.push(diagnostic);
            }
            Some(checked.cost().units())
        }
        Err(findings) => {
            diagnostics.push_findings(
                findings,
                source.as_str(),
                path,
                label,
                ACTION_CODE,
                artifact_id,
            );
            None
        }
    }
}
