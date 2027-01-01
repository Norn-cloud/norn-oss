use crate::{
    BoundCertificate, CertBudget, CertError, CertGoal, Certificate, LinearInequality, Obligation,
    VerifiedCertificate, verify,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InductiveContext {
    pub definition_digest: [u8; 32],
    pub frame_assumptions_digest: [u8; 32],
    pub semantics_version: u32,
    pub arithmetic_scale: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InductiveAction {
    pub name: String,
    pub input_vars: u32,
    pub guards: Vec<LinearInequality>,
    pub next_state: Vec<LinearInequality>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InductiveSystem {
    pub state_vars: u32,
    pub initial_constraints: Vec<LinearInequality>,
    pub actions: Vec<InductiveAction>,
    pub invariant: LinearInequality,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnboundedInductiveProof {
    base_certificate: VerifiedCertificate,
    step_certificates: Vec<(String, VerifiedCertificate)>,
}

impl UnboundedInductiveProof {
    #[must_use]
    pub const fn base_certificate(&self) -> VerifiedCertificate {
        self.base_certificate
    }

    #[must_use]
    pub fn step_certificates(&self) -> &[(String, VerifiedCertificate)] {
        &self.step_certificates
    }
}

fn negate_inequality(ineq: &LinearInequality) -> Result<LinearInequality, CertError> {
    let mut coefficients = Vec::with_capacity(ineq.coefficients.len());
    for &c in &ineq.coefficients {
        coefficients.push(c.checked_neg().ok_or(CertError::ArithmeticOverflow)?);
    }
    let constant = ineq
        .constant
        .checked_add(1)
        .and_then(i64::checked_neg)
        .ok_or(CertError::ArithmeticOverflow)?;
    Ok(LinearInequality {
        coefficients,
        constant,
    })
}

fn pad_inequality(
    ineq: &LinearInequality,
    prefix_zeros: usize,
    total_vars: usize,
) -> Result<LinearInequality, CertError> {
    let end = prefix_zeros
        .checked_add(ineq.coefficients.len())
        .ok_or(CertError::MalformedShape)?;
    if end > total_vars {
        return Err(CertError::MalformedShape);
    }
    let mut coefficients = vec![0_i64; total_vars];
    for (offset, &val) in ineq.coefficients.iter().enumerate() {
        if let Some(slot) = coefficients.get_mut(prefix_zeros.saturating_add(offset)) {
            *slot = val;
        }
    }
    Ok(LinearInequality {
        coefficients,
        constant: ineq.constant,
    })
}

pub fn verify_unbounded_inductive_law(
    ctx: InductiveContext,
    system: &InductiveSystem,
    base_multipliers: Vec<String>,
    step_multipliers: Vec<Vec<String>>,
    budget: &CertBudget,
) -> Result<UnboundedInductiveProof, CertError> {
    let n = usize::try_from(system.state_vars).map_err(|_ovf| CertError::MalformedShape)?;
    if n == 0
        || system.invariant.coefficients.len() != n
        || step_multipliers.len() != system.actions.len()
    {
        return Err(CertError::MalformedShape);
    }

    let negated_inv = negate_inequality(&system.invariant)?;
    let mut base_ineqs = Vec::with_capacity(system.initial_constraints.len().saturating_add(1));
    for c in &system.initial_constraints {
        if c.coefficients.len() != n {
            return Err(CertError::MalformedShape);
        }
        base_ineqs.push(c.clone());
    }
    base_ineqs.push(negated_inv.clone());
    let base_goal = CertGoal::new(
        ctx.definition_digest,
        ctx.frame_assumptions_digest,
        ctx.semantics_version,
        ctx.arithmetic_scale,
        Obligation::LinearInfeasible {
            variables: system.state_vars,
            inequalities: base_ineqs,
        },
    );
    let base_bound = BoundCertificate {
        binding: base_goal.binding(),
        certificate: Certificate::FarkasLra {
            multipliers: base_multipliers,
        },
    };
    let base_certificate = verify(&base_goal, &base_bound, budget)?;

    let mut step_certificates = Vec::with_capacity(system.actions.len());
    for (action, multipliers) in system.actions.iter().zip(step_multipliers) {
        let m = usize::try_from(action.input_vars).map_err(|_ovf| CertError::MalformedShape)?;
        let total = n
            .checked_add(m)
            .and_then(|v| v.checked_add(n))
            .ok_or(CertError::MalformedShape)?;
        let total_u32 = u32::try_from(total).map_err(|_ovf| CertError::MalformedShape)?;
        let pre_len = n.checked_add(m).ok_or(CertError::MalformedShape)?;

        let mut step_ineqs = Vec::with_capacity(
            action
                .guards
                .len()
                .saturating_add(action.next_state.len())
                .saturating_add(2),
        );
        step_ineqs.push(pad_inequality(&system.invariant, 0, total)?);
        for guard in &action.guards {
            if guard.coefficients.len() != pre_len {
                return Err(CertError::MalformedShape);
            }
            step_ineqs.push(pad_inequality(guard, 0, total)?);
        }
        for trans in &action.next_state {
            if trans.coefficients.len() != total {
                return Err(CertError::MalformedShape);
            }
            step_ineqs.push(trans.clone());
        }
        step_ineqs.push(pad_inequality(&negated_inv, pre_len, total)?);

        let step_goal = CertGoal::new(
            ctx.definition_digest,
            ctx.frame_assumptions_digest,
            ctx.semantics_version,
            ctx.arithmetic_scale,
            Obligation::LinearInfeasible {
                variables: total_u32,
                inequalities: step_ineqs,
            },
        );
        let step_bound = BoundCertificate {
            binding: step_goal.binding(),
            certificate: Certificate::FarkasLra { multipliers },
        };
        let cert = verify(&step_goal, &step_bound, budget)?;
        step_certificates.push((action.name.clone(), cert));
    }

    Ok(UnboundedInductiveProof {
        base_certificate,
        step_certificates,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unbounded_inductive_law_proves_balance_nonnegative_for_all_amounts_and_steps() {
        let ctx = InductiveContext {
            definition_digest: [0x33; 32],
            frame_assumptions_digest: [0x44; 32],
            semantics_version: 2,
            arithmetic_scale: 1,
        };
        let deposit = InductiveAction {
            name: "deposit".to_owned(),
            input_vars: 1,
            guards: vec![LinearInequality {
                coefficients: vec![0, -1],
                constant: 0,
            }],
            next_state: vec![
                LinearInequality {
                    coefficients: vec![-1, -1, 1],
                    constant: 0,
                },
                LinearInequality {
                    coefficients: vec![1, 1, -1],
                    constant: 0,
                },
            ],
        };
        let withdraw = InductiveAction {
            name: "withdraw".to_owned(),
            input_vars: 1,
            guards: vec![
                LinearInequality {
                    coefficients: vec![0, -1],
                    constant: 0,
                },
                LinearInequality {
                    coefficients: vec![-1, 1],
                    constant: 0,
                },
            ],
            next_state: vec![
                LinearInequality {
                    coefficients: vec![-1, 1, 1],
                    constant: 0,
                },
                LinearInequality {
                    coefficients: vec![1, -1, -1],
                    constant: 0,
                },
            ],
        };
        let system = InductiveSystem {
            state_vars: 1,
            initial_constraints: vec![LinearInequality {
                coefficients: vec![-1],
                constant: 0,
            }],
            actions: vec![deposit, withdraw],
            invariant: LinearInequality {
                coefficients: vec![-1],
                constant: 0,
            },
        };
        let proof = verify_unbounded_inductive_law(
            ctx,
            &system,
            vec!["1".to_owned(), "1".to_owned()],
            vec![
                vec![
                    "1".to_owned(),
                    "1".to_owned(),
                    "0".to_owned(),
                    "1".to_owned(),
                    "1".to_owned(),
                ],
                vec![
                    "0".to_owned(),
                    "0".to_owned(),
                    "1".to_owned(),
                    "0".to_owned(),
                    "1".to_owned(),
                    "1".to_owned(),
                ],
            ],
            &CertBudget::default(),
        )
        .expect("unbounded inductive proof succeeds across all steps and amounts");
        assert_eq!(proof.step_certificates().len(), 2);

        let unsafe_withdraw = InductiveAction {
            name: "unsafe_withdraw".to_owned(),
            input_vars: 1,
            guards: vec![LinearInequality {
                coefficients: vec![0, -1],
                constant: 0,
            }],
            next_state: vec![
                LinearInequality {
                    coefficients: vec![-1, 1, 1],
                    constant: 0,
                },
                LinearInequality {
                    coefficients: vec![1, -1, -1],
                    constant: 0,
                },
            ],
        };
        let broken_system = InductiveSystem {
            actions: vec![unsafe_withdraw],
            ..system
        };
        assert!(
            verify_unbounded_inductive_law(
                ctx,
                &broken_system,
                vec!["1".to_owned(), "1".to_owned()],
                vec![vec![
                    "1".to_owned(),
                    "0".to_owned(),
                    "0".to_owned(),
                    "1".to_owned(),
                    "1".to_owned(),
                ]],
                &CertBudget::default(),
            )
            .is_err()
        );
    }
}
