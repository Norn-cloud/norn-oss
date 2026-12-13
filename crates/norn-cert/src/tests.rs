use norn_testkit::hegel::generators as gs;
use std::collections::BTreeMap;

use crate::proof_log::{ManifestFinding, ProofManifestEntry, TrustedBaseLog, source_sha256};
use crate::{
    BoundCertificate, CertBudget, CertError, CertGoal, Certificate, LinearInequality, Obligation,
    verify,
};

const DEFINITIONS: [u8; 32] = [7; 32];
const FRAME: [u8; 32] = [3; 32];

fn row(coefficients: &[i64], constant: i64) -> LinearInequality {
    LinearInequality {
        coefficients: coefficients.to_vec(),
        constant,
    }
}

/// `2x + y >= 3`, `x <= 0`, `y <= 1`: refuted by `1/2, 1, 1/2`.
fn linear_goal(scale: u32) -> CertGoal {
    let inequalities = vec![row(&[2, 1], -3), row(&[-1, 0], 0), row(&[0, -1], 1)];
    let obligation = Obligation::LinearInfeasible {
        variables: 2,
        inequalities,
    };
    CertGoal::new(DEFINITIONS, FRAME, 1, scale, obligation)
}

/// Over `{0, 1}`, negated law `x >= 2` is refuted at every point.
fn finite_goal(domain: Vec<Vec<i64>>, inequalities: Vec<LinearInequality>) -> CertGoal {
    let obligation = Obligation::FiniteDomain {
        variables: 1,
        domain_size: crate::count(domain.len()),
        domain,
        inequalities,
    };
    CertGoal::new(DEFINITIONS, FRAME, 1, 0, obligation)
}

fn farkas(goal: &CertGoal, multipliers: &[&str]) -> BoundCertificate {
    BoundCertificate {
        binding: goal.binding(),
        certificate: Certificate::FarkasLra {
            multipliers: multipliers.iter().map(ToString::to_string).collect(),
        },
    }
}

fn check(goal: &CertGoal, multipliers: &[&str]) -> Result<(), CertError> {
    verify(goal, &farkas(goal, multipliers), &CertBudget::default()).map(|_| ())
}

#[test]
fn valid_certificates_pass_and_seal_their_goal() {
    let goal = linear_goal(2);
    let mut refs = std::collections::BTreeSet::new();
    crate::check_property(1_i64..=16, |n| {
        let x = n.to_string();
        let twice = n.saturating_mul(2).to_string();
        let bound = farkas(&goal, &[&x, &twice, &x]);
        let verified = verify(&goal, &bound, &CertBudget::default()).unwrap();
        assert_eq!(verified.binding(), goal.binding());
        assert_eq!(verified.goal_hash(), goal.canonical_goal_hash());
        assert!(refs.insert(verified.certificate_ref()));
        let domain = (0..n).map(|i| vec![i]).collect();
        let finite = finite_goal(domain, vec![row(&[1], n.saturating_neg())]);
        let bound = BoundCertificate {
            binding: finite.binding(),
            certificate: Certificate::FiniteEnumeration {
                cases: crate::count(usize::try_from(n).unwrap()),
            },
        };
        assert_eq!(
            verify(&finite, &bound, &CertBudget::default())
                .unwrap()
                .binding(),
            finite.binding()
        );
    });
}

#[test]
fn substituted_certificates_are_rejected() {
    let issued = linear_goal(2);
    let bound = farkas(&issued, &["1/2", "1", "1/2"]);
    crate::check_property(0..32_u8, |mask| {
        let target = CertGoal::new(
            if mask & 1 == 0 { DEFINITIONS } else { [8; 32] },
            if mask & 2 == 0 { FRAME } else { [9; 32] },
            if mask & 4 == 0 { 1 } else { 2 },
            if mask & 8 == 0 { 2 } else { 3 },
            Obligation::LinearInfeasible {
                variables: 2,
                inequalities: vec![
                    row(&[2, 1], -3),
                    row(&[-1, 0], 0),
                    row(&[0, -1], if mask & 16 == 0 { 1 } else { 2 }),
                ],
            },
        );
        assert_eq!(target.binding() == issued.binding(), mask == 0);
        let result = verify(&target, &bound, &CertBudget::default());
        assert_eq!(
            result.err(),
            (mask != 0).then_some(CertError::BindingMismatch)
        );
    });
}

#[test]
fn adversarial_farkas_certificates_fail_closed() {
    let goal = linear_goal(2);
    crate::check_property(-1_i64..=3, |a| {
        for b in 0..=6 {
            for c in 0..=3 {
                let result = check(&goal, &[&a.to_string(), &b.to_string(), &c.to_string()]);
                let expected = if a < 0 {
                    Err(CertError::NegativeMultiplier { index: 0 })
                } else if a.saturating_mul(2) != b {
                    Err(CertError::VariableNotCancelled { variable: 0 })
                } else if a != c {
                    Err(CertError::VariableNotCancelled { variable: 1 })
                } else if a == 0 {
                    Err(CertError::NonNegativeConstant)
                } else {
                    Ok(())
                };
                assert_eq!(result, expected);
            }
        }
    });
    for n in 0..=6 {
        if n != 3 {
            assert_eq!(
                check(&goal, &vec!["1/2"; n]),
                Err(CertError::MalformedShape)
            );
        }
    }
    for offset in 0..=4 {
        let values =
            [0, 1, 2].map(|i| format!("1/{}", i64::MAX.saturating_sub(offset).saturating_sub(i)));
        assert_eq!(
            check(&goal, &values.each_ref().map(String::as_str)),
            Err(CertError::ArithmeticOverflow)
        );
    }
    for malformed in "2/4 1/0 01 -0 0/3 1/1 +1 1.5 - 1/-2 1/2/3 x 9223372036854775808"
        .split(' ')
        .chain([""])
    {
        for index in 0..3 {
            let mut values = ["1/2", "1", "1/2"];
            values[index] = malformed;
            assert_eq!(
                check(&goal, &values),
                Err(CertError::MalformedRational { index })
            );
        }
    }
}

#[test]
fn budgets_and_kinds_fail_closed() {
    let goal = linear_goal(2);
    let bound = farkas(&goal, &["1/2", "1", "1/2"]);
    let base = CertBudget::default();
    crate::check_property(0..=10, |steps| {
        for hypotheses in 2..=3 {
            for variables in 1..=2 {
                for multiplier_bytes in 2..=3 {
                    let budget = CertBudget {
                        hypotheses,
                        variables,
                        multiplier_bytes,
                        steps,
                        ..base
                    };
                    let expected = if hypotheses < 3 || variables < 2 || multiplier_bytes < 3 {
                        Some(CertError::Oversized)
                    } else {
                        (steps < 9).then_some(CertError::StepBudgetExceeded)
                    };
                    assert_eq!(verify(&goal, &bound, &budget).err(), expected);
                }
            }
        }
    });
    for last in -1..=3 {
        let finite = finite_goal(vec![vec![0], vec![last]], vec![row(&[1], -2)]);
        for cases in 1..=3 {
            let fin = BoundCertificate {
                binding: finite.binding(),
                certificate: Certificate::FiniteEnumeration { cases },
            };
            for limit in 1..=3 {
                for steps in 3..=4 {
                    let budget = CertBudget {
                        cases: limit,
                        steps,
                        ..base
                    };
                    let expected = if limit < 2 || cases > limit {
                        Some(CertError::Oversized)
                    } else if cases != 2 {
                        Some(CertError::IncompleteEnumeration { cases, domain: 2 })
                    } else if steps < 4 {
                        Some(CertError::StepBudgetExceeded)
                    } else if last == 0 {
                        Some(CertError::DuplicateDomainPoint { case_index: 1 })
                    } else if last >= 2 {
                        Some(CertError::CounterexampleFound { case_index: 1 })
                    } else {
                        None
                    };
                    assert_eq!(verify(&finite, &fin, &budget).err(), expected);
                }
            }
        }
        let wrong = BoundCertificate {
            binding: finite.binding(),
            ..bound.clone()
        };
        assert_eq!(
            verify(&finite, &wrong, &base),
            Err(CertError::ObligationMismatch)
        );
        let ext = BoundCertificate {
            binding: finite.binding(),
            certificate: Certificate::ExternalKernel {
                kernel: "lean".into(),
                digest: "00".into(),
            },
        };
        assert_eq!(
            verify(&finite, &ext, &base),
            Err(CertError::UnsupportedExternalKernel)
        );
        let empty = finite_goal(Vec::new(), vec![row(&[1], last)]);
        let proof = BoundCertificate {
            binding: empty.binding(),
            certificate: Certificate::FiniteEnumeration { cases: 0 },
        };
        assert_eq!(
            verify(&empty, &proof, &base),
            Err(CertError::MalformedShape)
        );
    }
}

#[test]
#[rustfmt::skip]
fn mutated_multiplier_is_rejected() {
    crate::assert_hegel(256, |tc| {
        let index = tc.draw(gs::integers::<usize>().min_value(0).max_value(2));
        let numerator = tc.draw(gs::integers::<u32>().min_value(0).max_value(49));
        let denominator = tc.draw(gs::integers::<u32>().min_value(1).max_value(49));
        let mut multipliers = ["1/2".to_owned(), "1".to_owned(), "1/2".to_owned()];
        let text = if denominator == 1 { numerator.to_string() } else { format!("{numerator}/{denominator}") };
        tc.assume(text != multipliers[index]);
        multipliers[index] = text;
        let refs: Vec<&str> = multipliers.iter().map(String::as_str).collect();
        assert!(check(&linear_goal(2), &refs).is_err());
    });
}

#[test]
fn trusted_base_log_audits_source_drift_and_taint() {
    let entry = |module: &str, source: &[u8], flags: &[&str]| ProofManifestEntry {
        module: module.to_owned(),
        source_sha256: source_sha256(source),
        tool: "verus".to_owned(),
        tool_version: "0.2026.11.22".to_owned(),
        axioms: Vec::new(),
        unstable_flags: flags.iter().map(ToString::to_string).collect(),
    };
    let current: BTreeMap<String, String> = [("a.rs", b"a"), ("b.rs", b"b"), ("c.rs", b"c")]
        .into_iter()
        .map(|(module, source)| (module.to_owned(), source_sha256(source)))
        .collect();
    crate::check_property(0..32_u8, |mask| {
        let mut entries = vec![
            entry("a.rs", b"a", &[]),
            entry("b.rs", b"b", &[]),
            entry("c.rs", b"c", &[]),
        ];
        let mut expected = Vec::new();
        let b = || "b.rs".to_owned();
        if mask & 1 != 0 {
            entries[1].source_sha256 = source_sha256(b"old");
            expected.push(ManifestFinding::StaleSource { module: b() });
        }
        if mask & 2 != 0 {
            entries[1].unstable_flags.push("--no-lifetime".into());
            expected.push(ManifestFinding::Tainted { module: b() });
        }
        if mask & 4 != 0 {
            entries.swap(0, 1);
            expected.push(ManifestFinding::Unsorted {
                module: "a.rs".into(),
            });
        }
        if mask & 8 != 0 {
            entries.pop();
            expected.push(ManifestFinding::Unrecorded {
                module: "c.rs".into(),
            });
        } else if mask & 16 != 0 {
            entries[2].source_sha256 = "ABC".into();
            expected.push(ManifestFinding::MalformedHash {
                module: "c.rs".into(),
            });
        }
        assert_eq!(TrustedBaseLog { entries }.audit(&current), expected);
    });
}
