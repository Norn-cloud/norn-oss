use norn_projections::intelligence::{IntelligenceError, bench, compliance, optimize_compiler};

#[test]
fn seven_compilers_prove_repeatable_governed_results() -> Result<(), IntelligenceError> {
    assert_eq!(bench::prove_synthetic()?.len(), 3);
    Ok(())
}

#[test]
fn unsupported_infeasible_and_unauthorized_paths_refuse() -> Result<(), IntelligenceError> {
    let cases = bench::synthetic_domains()?;
    let Some(mut domain) = cases.into_iter().next() else {
        return Err(IntelligenceError::Arithmetic);
    };
    let snapshot = &domain.snapshot;
    for rule in [
        optimize_compiler::LawRule::MinimumCoverage {
            commitment_id: "cover".to_owned(),
            agents: 3,
        },
        optimize_compiler::LawRule::Unsupported {
            predicate: "nonlinear constraint".to_owned(),
        },
    ] {
        let law = domain
            .allocation
            .laws
            .first_mut()
            .ok_or(IntelligenceError::Arithmetic)?;
        law.rule = rule;
        let result = optimize_compiler::project(snapshot, &domain.allocation)?.evidence;
        assert_eq!(result.selected_assignments, Vec::new());
        assert!(matches!(
            result.diagnostics.as_slice(),
            [optimize_compiler::Diagnostic::SolveRefused {
                status: "infeasible"
            } | optimize_compiler::Diagnostic::UnsupportedHardLaw { .. }]
        ));
    }
    if let Some(execution) = domain.compliance_events.last_mut() {
        execution.actor = "reviewer".to_owned();
    }
    if let Some(deadline) = domain.deadlines.first_mut() {
        deadline.due_ms = 150;
    }
    let audit = compliance::project(
        snapshot,
        &domain.compliance_policy,
        &domain.compliance_events,
        &domain.deadlines,
        400,
    )?;
    assert!(matches!(
        audit.evidence.findings.as_slice(),
        [
            compliance::Finding::SegregationOfDuties { .. },
            compliance::Finding::UnapprovedAction { .. },
            compliance::Finding::DeadlineBreach { .. }
        ]
    ));
    Ok(())
}
