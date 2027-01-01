use crate::{
    BoundCertificate, CertBudget, CertError, CertGoal, Certificate, LinearInequality, Obligation,
    VerifiedCertificate, verify,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinearOptProblem {
    pub variables: u32,
    pub objective: Vec<i64>,
    pub constraints: Vec<LinearInequality>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CertifiedExactOptimum {
    objective: i64,
    certificate: VerifiedCertificate,
}

impl CertifiedExactOptimum {
    #[must_use]
    pub const fn objective(&self) -> i64 {
        self.objective
    }

    #[must_use]
    pub const fn certificate(&self) -> VerifiedCertificate {
        self.certificate
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CertifiedGapBound {
    objective: i64,
    gap: i64,
    certificate: VerifiedCertificate,
}

impl CertifiedGapBound {
    #[must_use]
    pub const fn objective(&self) -> i64 {
        self.objective
    }

    #[must_use]
    pub const fn gap(&self) -> i64 {
        self.gap
    }

    #[must_use]
    pub const fn certificate(&self) -> VerifiedCertificate {
        self.certificate
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CertContext {
    pub definition_digest: [u8; 32],
    pub frame_assumptions_digest: [u8; 32],
    pub semantics_version: u32,
    pub arithmetic_scale: u32,
}

fn dot_i128(coeffs: &[i64], point: &[i64]) -> Result<i128, CertError> {
    if coeffs.len() != point.len() {
        return Err(CertError::MalformedShape);
    }
    let mut sum = 0_i128;
    for (&a, &x) in coeffs.iter().zip(point) {
        let prod = i128::from(a)
            .checked_mul(i128::from(x))
            .ok_or(CertError::ArithmeticOverflow)?;
        sum = sum.checked_add(prod).ok_or(CertError::ArithmeticOverflow)?;
    }
    Ok(sum)
}

pub fn format_dyadic_multipliers(numerators: &[i64], shift: u32) -> Result<Vec<String>, CertError> {
    if shift > 62 {
        return Err(CertError::ArithmeticOverflow);
    }
    let mut out = Vec::with_capacity(numerators.len());
    for (index, &raw_num) in numerators.iter().enumerate() {
        if raw_num < 0 {
            return Err(CertError::NegativeMultiplier { index });
        }
        if raw_num == 0 {
            out.push("0".to_owned());
            continue;
        }
        let tz = raw_num.trailing_zeros().min(shift);
        let reduced_num = raw_num
            .checked_shr(tz)
            .ok_or(CertError::ArithmeticOverflow)?;
        let rem_shift = shift.saturating_sub(tz);
        if rem_shift == 0 {
            out.push(reduced_num.to_string());
        } else {
            let den = 1_i64
                .checked_shl(rem_shift)
                .ok_or(CertError::ArithmeticOverflow)?;
            out.push(format!("{reduced_num}/{den}"));
        }
    }
    Ok(out)
}

fn verify_primal_and_cutoff(
    ctx: CertContext,
    problem: &LinearOptProblem,
    candidate: &[i64],
    gap: i64,
    multipliers: Vec<String>,
    budget: &CertBudget,
) -> Result<(i64, VerifiedCertificate), CertError> {
    let vars = usize::try_from(problem.variables).map_err(|_ovf| CertError::MalformedShape)?;
    if gap < 1 || candidate.len() != vars || problem.objective.len() != vars {
        return Err(CertError::MalformedShape);
    }
    for (case_index, constraint) in problem.constraints.iter().enumerate() {
        let lhs = dot_i128(&constraint.coefficients, candidate)?;
        if lhs > i128::from(constraint.constant) {
            return Err(CertError::CounterexampleFound { case_index });
        }
    }
    let obj_i128 = dot_i128(&problem.objective, candidate)?;
    let objective = i64::try_from(obj_i128).map_err(|_ovf| CertError::ArithmeticOverflow)?;
    let cutoff = objective
        .checked_sub(gap)
        .ok_or(CertError::ArithmeticOverflow)?;

    let mut inequalities = Vec::with_capacity(problem.constraints.len().saturating_add(1));
    inequalities.extend(problem.constraints.iter().cloned());
    inequalities.push(LinearInequality {
        coefficients: problem.objective.clone(),
        constant: cutoff,
    });

    let goal = CertGoal::new(
        ctx.definition_digest,
        ctx.frame_assumptions_digest,
        ctx.semantics_version,
        ctx.arithmetic_scale,
        Obligation::LinearInfeasible {
            variables: problem.variables,
            inequalities,
        },
    );
    let bound = BoundCertificate {
        binding: goal.binding(),
        certificate: Certificate::FarkasLra { multipliers },
    };
    let certificate = verify(&goal, &bound, budget)?;
    Ok((objective, certificate))
}

pub fn verify_exact_integer_optimum(
    ctx: CertContext,
    problem: &LinearOptProblem,
    candidate: &[i64],
    multipliers: Vec<String>,
    budget: &CertBudget,
) -> Result<CertifiedExactOptimum, CertError> {
    let (objective, certificate) =
        verify_primal_and_cutoff(ctx, problem, candidate, 1, multipliers, budget)?;
    Ok(CertifiedExactOptimum {
        objective,
        certificate,
    })
}

pub fn verify_objective_gap_bound(
    ctx: CertContext,
    problem: &LinearOptProblem,
    candidate: &[i64],
    gap: i64,
    multipliers: Vec<String>,
    budget: &CertBudget,
) -> Result<CertifiedGapBound, CertError> {
    let (objective, certificate) =
        verify_primal_and_cutoff(ctx, problem, candidate, gap, multipliers, budget)?;
    Ok(CertifiedGapBound {
        objective,
        gap,
        certificate,
    })
}

pub fn verify_exact_lp_optimum(
    ctx: CertContext,
    problem: &LinearOptProblem,
    candidate: &[i64],
    dual_multipliers: Vec<String>,
    budget: &CertBudget,
) -> Result<CertifiedExactOptimum, CertError> {
    let vars = usize::try_from(problem.variables).map_err(|_ovf| CertError::MalformedShape)?;
    if candidate.len() != vars
        || problem.objective.len() != vars
        || dual_multipliers.len() != problem.constraints.len()
    {
        return Err(CertError::MalformedShape);
    }
    for (case_index, constraint) in problem.constraints.iter().enumerate() {
        let lhs = dot_i128(&constraint.coefficients, candidate)?;
        if lhs > i128::from(constraint.constant) {
            return Err(CertError::CounterexampleFound { case_index });
        }
    }
    let (common, scaled_dual) = crate::farkas::scale_multipliers(&dual_multipliers)?;
    for (index, &y) in scaled_dual.iter().enumerate() {
        if y < 0 {
            return Err(CertError::NegativeMultiplier { index });
        }
    }
    for variable in 0..vars {
        let mut col_sum = i128::from(*problem.objective.get(variable).ok_or(CertError::MalformedShape)?)
            .checked_mul(common)
            .ok_or(CertError::ArithmeticOverflow)?;
        for (constraint, &y) in problem.constraints.iter().zip(&scaled_dual) {
            let a = *constraint
                .coefficients
                .get(variable)
                .ok_or(CertError::MalformedShape)?;
            let term = i128::from(a)
                .checked_mul(y)
                .ok_or(CertError::ArithmeticOverflow)?;
            col_sum = col_sum
                .checked_add(term)
                .ok_or(CertError::ArithmeticOverflow)?;
        }
        if col_sum != 0 {
            return Err(CertError::VariableNotCancelled { variable });
        }
    }
    let primal_obj = dot_i128(&problem.objective, candidate)?;
    let mut dual_sum = primal_obj
        .checked_mul(common)
        .ok_or(CertError::ArithmeticOverflow)?;
    for (constraint, &y) in problem.constraints.iter().zip(&scaled_dual) {
        let term = i128::from(constraint.constant)
            .checked_mul(y)
            .ok_or(CertError::ArithmeticOverflow)?;
        dual_sum = dual_sum
            .checked_add(term)
            .ok_or(CertError::ArithmeticOverflow)?;
    }
    if dual_sum != 0 {
        return Err(CertError::NonNegativeConstant);
    }
    let mut farkas_mults = dual_multipliers;
    farkas_mults.push("1".to_owned());
    let (objective, certificate) =
        verify_primal_and_cutoff(ctx, problem, candidate, 1, farkas_mults, budget)?;
    Ok(CertifiedExactOptimum {
        objective,
        certificate,
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClampedPolicyGuard {
    pub control_bounds: Vec<(i64, i64)>,
    pub demand_envelope: Vec<(i64, i64)>,
    pub safety_law: LinearInequality,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CertifiedPolicyGuard {
    certificate: VerifiedCertificate,
}

impl CertifiedPolicyGuard {
    #[must_use]
    pub const fn certificate(&self) -> VerifiedCertificate {
        self.certificate
    }
}

fn build_guard_system(
    guard: &ClampedPolicyGuard,
) -> Result<(u32, Vec<LinearInequality>), CertError> {
    let total = guard
        .control_bounds
        .len()
        .checked_add(guard.demand_envelope.len())
        .ok_or(CertError::MalformedShape)?;
    if total == 0 || guard.safety_law.coefficients.len() != total {
        return Err(CertError::MalformedShape);
    }
    let variables = u32::try_from(total).map_err(|_ovf| CertError::MalformedShape)?;
    let mut inequalities = Vec::with_capacity(total.saturating_mul(2).saturating_add(1));
    for (idx, &(lo, hi)) in guard
        .control_bounds
        .iter()
        .chain(&guard.demand_envelope)
        .enumerate()
    {
        if lo > hi {
            return Err(CertError::MalformedShape);
        }
        let neg_lo = lo.checked_neg().ok_or(CertError::ArithmeticOverflow)?;
        let mut lower_row = vec![0_i64; total];
        if let Some(slot) = lower_row.get_mut(idx) {
            *slot = -1;
        }
        inequalities.push(LinearInequality {
            coefficients: lower_row,
            constant: neg_lo,
        });
        let mut upper_row = vec![0_i64; total];
        if let Some(slot) = upper_row.get_mut(idx) {
            *slot = 1;
        }
        inequalities.push(LinearInequality {
            coefficients: upper_row,
            constant: hi,
        });
    }
    let mut violated_coeffs = Vec::with_capacity(total);
    for &c in &guard.safety_law.coefficients {
        violated_coeffs.push(c.checked_neg().ok_or(CertError::ArithmeticOverflow)?);
    }
    let violated_rhs = guard
        .safety_law
        .constant
        .checked_add(1)
        .and_then(i64::checked_neg)
        .ok_or(CertError::ArithmeticOverflow)?;
    inequalities.push(LinearInequality {
        coefficients: violated_coeffs,
        constant: violated_rhs,
    });
    Ok((variables, inequalities))
}

pub fn synthesize_box_guard_multipliers(
    guard: &ClampedPolicyGuard,
) -> Result<Vec<String>, CertError> {
    let total = guard
        .control_bounds
        .len()
        .checked_add(guard.demand_envelope.len())
        .ok_or(CertError::MalformedShape)?;
    if total == 0 || guard.safety_law.coefficients.len() != total {
        return Err(CertError::MalformedShape);
    }
    let mut multipliers = Vec::with_capacity(total.saturating_mul(2).saturating_add(1));
    for &weight in &guard.safety_law.coefficients {
        if weight < 0 {
            let mag = weight.checked_neg().ok_or(CertError::ArithmeticOverflow)?;
            multipliers.push(mag.to_string());
            multipliers.push("0".to_owned());
        } else {
            multipliers.push("0".to_owned());
            multipliers.push(weight.to_string());
        }
    }
    multipliers.push("1".to_owned());
    Ok(multipliers)
}

pub fn verify_clamped_policy_guard(
    ctx: CertContext,
    guard: &ClampedPolicyGuard,
    multipliers: Vec<String>,
    budget: &CertBudget,
) -> Result<CertifiedPolicyGuard, CertError> {
    let (variables, inequalities) = build_guard_system(guard)?;
    let goal = CertGoal::new(
        ctx.definition_digest,
        ctx.frame_assumptions_digest,
        ctx.semantics_version,
        ctx.arithmetic_scale,
        Obligation::LinearInfeasible {
            variables,
            inequalities,
        },
    );
    let bound = BoundCertificate {
        binding: goal.binding(),
        certificate: Certificate::FarkasLra { multipliers },
    };
    let certificate = verify(&goal, &bound, budget)?;
    Ok(CertifiedPolicyGuard { certificate })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_ctx() -> CertContext {
        CertContext {
            definition_digest: [0x11; 32],
            frame_assumptions_digest: [0x22; 32],
            semantics_version: 2,
            arithmetic_scale: 1,
        }
    }

    #[test]
    fn certified_linear_optimality_admits_exact_optimum_and_rejects_suboptimal_or_infeasible() {
        let problem = LinearOptProblem {
            variables: 2,
            objective: vec![3, 5],
            constraints: vec![
                LinearInequality {
                    coefficients: vec![-1, -1],
                    constant: -10,
                },
                LinearInequality {
                    coefficients: vec![-1, 0],
                    constant: 0,
                },
                LinearInequality {
                    coefficients: vec![0, -1],
                    constant: 0,
                },
            ],
        };
        let multipliers = vec![
            "3".to_owned(),
            "0".to_owned(),
            "2".to_owned(),
            "1".to_owned(),
        ];
        let certified = verify_exact_integer_optimum(
            test_ctx(),
            &problem,
            &[10, 0],
            multipliers.clone(),
            &CertBudget::default(),
        )
        .expect("exact integer optimum certifies");
        assert_eq!(certified.objective(), 30);

        let lp_certified = verify_exact_lp_optimum(
            test_ctx(),
            &problem,
            &[10, 0],
            vec!["3".to_owned(), "0".to_owned(), "2".to_owned()],
            &CertBudget::default(),
        )
        .expect("exact continuous LP optimum certifies via strong duality");
        assert_eq!(lp_certified.objective(), 30);

        assert_eq!(
            verify_exact_integer_optimum(
                test_ctx(),
                &problem,
                &[9, 0],
                multipliers.clone(),
                &CertBudget::default(),
            ),
            Err(CertError::CounterexampleFound { case_index: 0 })
        );

        assert_eq!(
            verify_exact_integer_optimum(
                test_ctx(),
                &problem,
                &[8, 2],
                multipliers,
                &CertBudget::default(),
            ),
            Err(CertError::NonNegativeConstant)
        );

        let one_var = LinearOptProblem {
            variables: 1,
            objective: vec![1],
            constraints: vec![LinearInequality {
                coefficients: vec![-1],
                constant: 0,
            }],
        };
        assert_eq!(
            verify_exact_integer_optimum(
                test_ctx(),
                &one_var,
                &[1],
                vec!["1".to_owned(), "1".to_owned()],
                &CertBudget::default(),
            ),
            Err(CertError::NonNegativeConstant)
        );
        let bounded_gap = verify_objective_gap_bound(
            test_ctx(),
            &one_var,
            &[1],
            2,
            vec!["1".to_owned(), "1".to_owned()],
            &CertBudget::default(),
        )
        .expect("gap bound explicitly records gap=2 without claiming exact optimum");
        assert_eq!(bounded_gap.objective(), 1);
        assert_eq!(bounded_gap.gap(), 2);

        let dyadic = format_dyadic_multipliers(&[0, 1, 2, 4, 6], 3).expect("dyadic");
        assert_eq!(dyadic, vec!["0", "1/8", "1/4", "1/2", "3/4"]);
    }

    #[test]
    fn clamped_policy_guard_synthesizes_and_verifies_envelope_safety() {
        let safe_guard = ClampedPolicyGuard {
            control_bounds: vec![(10, 50)],
            demand_envelope: vec![(0, 40)],
            safety_law: LinearInequality {
                coefficients: vec![1, 1],
                constant: 90,
            },
        };
        let mults = synthesize_box_guard_multipliers(&safe_guard).expect("synth");
        let certified =
            verify_clamped_policy_guard(test_ctx(), &safe_guard, mults, &CertBudget::default())
                .expect("clamped policy is safe across whole envelope");
        assert_ne!(certified.certificate().certificate_ref(), [0_u8; 32]);

        let unsafe_guard = ClampedPolicyGuard {
            control_bounds: vec![(10, 50)],
            demand_envelope: vec![(0, 41)],
            safety_law: LinearInequality {
                coefficients: vec![1, 1],
                constant: 90,
            },
        };
        let bad_mults = synthesize_box_guard_multipliers(&unsafe_guard).expect("synth");
        assert_eq!(
            verify_clamped_policy_guard(
                test_ctx(),
                &unsafe_guard,
                bad_mults,
                &CertBudget::default()
            ),
            Err(CertError::NonNegativeConstant)
        );
    }
}
