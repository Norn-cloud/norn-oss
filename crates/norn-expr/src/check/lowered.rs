//! VAL-ROUND: meter and admit the lowered runtime source of exact sites.
use zen_expression::intellisense::IntelliSense;

use super::{
    CHECKER_PROFILE, CheckOptions, Checker, CostEstimate, Diagnostic, Type, ZenTypeEnv, codes,
    cost, sites, within_budget,
};

pub(super) fn lowered_cost(
    source: &str,
    runtime_source: &str,
    original_cost: u64,
    env: &ZenTypeEnv,
    expected: &Type,
    options: &CheckOptions<'_>,
    span: (u32, u32),
) -> Result<CostEstimate, Vec<Diagnostic>> {
    if source == runtime_source {
        return within_budget(original_cost, options.limits, span);
    }
    // Meter the actual lowered tree. A nullable quantizer duplicates only its
    // operand, not every key/string/record in the surrounding transaction.
    // The lowered tree must type-check on its own; a refusal there is a type
    // finding on the site, never a saturated (absurd) cost.
    let mut parser = IntelliSense::new();
    let outcome = parser.with_ast(runtime_source, false, |ast, metadata| {
        let mut checker = Checker::new(env, metadata, None, options.tzdb);
        checker.exact_math = true;
        checker.allow_narrowed_null_checks = true;
        checker.non_null = options.assumed.to_vec();
        checker.currency_guards = options.assumed_currencies.to_vec();
        let expected = checker.expectation(expected);
        let inferred = checker.infer(ast, expected.as_ref());
        if inferred.is_none() || !checker.diagnostics.is_empty() {
            let mut findings = checker.diagnostics;
            if findings.is_empty() {
                findings.push(Diagnostic {
                    code: codes::UNSUPPORTED_CONSTRUCT,
                    message: format!("the lowered rounding site is outside {CHECKER_PROFILE}"),
                    span,
                });
            }
            // Lowered offsets do not address the authored source.
            for finding in &mut findings {
                finding.span = span;
            }
            return Err(findings);
        }
        Ok(cost::Estimator::new(env, &checker.types, options.limits)
            .with_root_bounds(options.root_bounds)
            .estimate(ast))
    });
    match outcome {
        Some(Ok(units)) => within_budget(units, options.limits, span),
        Some(Err(findings)) => Err(findings),
        None => Err(vec![Diagnostic {
            code: codes::SYNTAX,
            message: "lowered exact sites do not parse".into(),
            span,
        }]),
    }
}

pub(super) fn validate_lowered_source(source: &str, span: (u32, u32)) -> Vec<Diagnostic> {
    let mut parser = IntelliSense::new();
    parser
        .with_ast(source, false, |ast, metadata| {
            sites::exact_admission(ast, metadata, false)
        })
        .unwrap_or_else(|| {
            vec![Diagnostic {
                code: codes::SYNTAX,
                message: "lowered exact sites do not parse".into(),
                span,
            }]
        })
}
