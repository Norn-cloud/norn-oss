use std::collections::BTreeMap;

use proptest::prelude::*;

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
    let finite_a = finite_goal(vec![vec![0], vec![1]], vec![row(&[1], -2)]);
    let finite_b = finite_goal(vec![vec![0], vec![1]], vec![row(&[1], -3)]);
    assert_ne!(
        finite_a.canonical_goal_hash(),
        finite_b.canonical_goal_hash()
    );
    let mut refs = Vec::new();
    for (target, bound) in [
        (&goal, farkas(&goal, &["1/2", "1", "1/2"])),
        (&goal, farkas(&goal, &["1", "2", "1"])),
        (
            &finite_a,
            BoundCertificate {
                binding: finite_a.binding(),
                certificate: Certificate::FiniteEnumeration { cases: 2 },
            },
        ),
    ] {
        let verified = verify(target, &bound, &CertBudget::default()).unwrap();
        assert_eq!(verified.binding(), target.binding());
        assert_eq!(verified.goal_hash(), target.canonical_goal_hash());
        refs.push(verified.certificate_ref());
    }
    assert_ne!(refs[0], refs[1]);
}

#[test]
fn substituted_certificates_are_rejected() {
    let issued = linear_goal(2);
    let bound = farkas(&issued, &["1/2", "1", "1/2"]);
    let other_goal = CertGoal::new(
        DEFINITIONS,
        FRAME,
        1,
        2,
        Obligation::LinearInfeasible {
            variables: 2,
            inequalities: vec![row(&[2, 1], -3), row(&[-1, 0], 0), row(&[0, -1], 2)],
        },
    );
    let other_definitions = CertGoal::new([8; 32], FRAME, 1, 2, issued.obligation.clone());
    let other_frame = CertGoal::new(DEFINITIONS, [9; 32], 1, 2, issued.obligation.clone());
    let other_semantics = CertGoal::new(DEFINITIONS, FRAME, 2, 2, issued.obligation.clone());
    for target in [
        other_goal,
        linear_goal(3),
        other_definitions,
        other_frame,
        other_semantics,
    ] {
        assert_ne!(target.binding(), issued.binding());
        let result = verify(&target, &bound, &CertBudget::default());
        assert_eq!(result, Err(CertError::BindingMismatch));
    }
}

#[test]
fn adversarial_farkas_certificates_fail_closed() {
    let goal = linear_goal(2);
    let cases: [(&[&str], CertError); 6] = [
        (
            &["-1/2", "1", "1/2"],
            CertError::NegativeMultiplier { index: 0 },
        ),
        (
            &["1", "1", "1/2"],
            CertError::VariableNotCancelled { variable: 0 },
        ),
        (&["0", "0", "0"], CertError::NonNegativeConstant),
        (&["1/2", "1"], CertError::MalformedShape),
        (&["1/2", "1", "1/2", "1"], CertError::MalformedShape),
        (
            &[
                "1/9223372036854775807",
                "1/9223372036854775806",
                "1/9223372036854775805",
            ],
            CertError::ArithmeticOverflow,
        ),
    ];
    for (multipliers, expected) in cases {
        assert_eq!(check(&goal, multipliers), Err(expected), "{multipliers:?}");
    }
    for malformed in [
        "2/4",
        "1/0",
        "01",
        "-0",
        "0/3",
        "1/1",
        "+1",
        "1.5",
        "",
        "-",
        "1/-2",
        "1/2/3",
        "x",
        "9223372036854775808",
    ] {
        let result = check(&goal, &[malformed, "1", "1/2"]);
        assert_eq!(
            result,
            Err(CertError::MalformedRational { index: 0 }),
            "{malformed}"
        );
    }
}

#[test]
fn budgets_and_kinds_fail_closed() {
    let goal = linear_goal(2);
    let bound = farkas(&goal, &["1/2", "1", "1/2"]);
    let base = CertBudget::default();
    let finite = finite_goal(vec![vec![0], vec![1]], vec![row(&[1], -2)]);
    let falsified = finite_goal(vec![vec![0], vec![2]], vec![row(&[1], -2)]);
    let duped = finite_goal(vec![vec![0], vec![0]], vec![row(&[1], -2)]);
    let empty = finite_goal(Vec::new(), vec![row(&[1], -2)]);
    let fin = |g: &CertGoal, cases: u64| BoundCertificate {
        binding: g.binding(),
        certificate: Certificate::FiniteEnumeration { cases },
    };
    let ext = BoundCertificate {
        binding: goal.binding(),
        certificate: Certificate::ExternalKernel {
            kernel: "lean".to_owned(),
            digest: "00".to_owned(),
        },
    };
    let wrong_kind = BoundCertificate {
        binding: finite.binding(),
        ..bound.clone()
    };
    let cases = [
        (
            &goal,
            bound.clone(),
            CertBudget {
                hypotheses: 2,
                ..base
            },
            CertError::Oversized,
        ),
        (
            &goal,
            bound.clone(),
            CertBudget {
                variables: 1,
                ..base
            },
            CertError::Oversized,
        ),
        (
            &goal,
            bound.clone(),
            CertBudget {
                multiplier_bytes: 2,
                ..base
            },
            CertError::Oversized,
        ),
        (
            &goal,
            bound,
            CertBudget { steps: 8, ..base },
            CertError::StepBudgetExceeded,
        ),
        (
            &finite,
            fin(&finite, 1),
            base,
            CertError::IncompleteEnumeration {
                cases: 1,
                domain: 2,
            },
        ),
        (
            &finite,
            fin(&finite, 2),
            CertBudget { cases: 1, ..base },
            CertError::Oversized,
        ),
        (
            &finite,
            fin(&finite, 2),
            CertBudget { steps: 3, ..base },
            CertError::StepBudgetExceeded,
        ),
        (
            &falsified,
            fin(&falsified, 2),
            base,
            CertError::CounterexampleFound { case_index: 1 },
        ),
        (
            &duped,
            fin(&duped, 2),
            base,
            CertError::DuplicateDomainPoint { case_index: 1 },
        ),
        (&empty, fin(&empty, 0), base, CertError::MalformedShape),
        (&finite, wrong_kind, base, CertError::ObligationMismatch),
        (&goal, ext, base, CertError::UnsupportedExternalKernel),
    ];
    for (target, cert, budget, expected) in cases {
        assert_eq!(verify(target, &cert, &budget), Err(expected));
    }
}

proptest! {
    #[test]
    fn mutated_multiplier_is_rejected(index in 0_usize..3, numerator in 0_u32..50, denominator in 1_u32..50) {
        let mut multipliers = ["1/2".to_owned(), "1".to_owned(), "1/2".to_owned()];
        let text = if denominator == 1 { numerator.to_string() } else { format!("{numerator}/{denominator}") };
        prop_assume!(text != multipliers[index]);
        multipliers[index] = text;
        let refs: Vec<&str> = multipliers.iter().map(String::as_str).collect();
        prop_assert!(check(&linear_goal(2), &refs).is_err());
    }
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
    let mut malformed = entry("c.rs", b"c", &[]);
    malformed.source_sha256 = "ABC".to_owned();
    let module = |name: &str| name.to_owned();
    let cases = [
        (
            vec![
                entry("a.rs", b"a", &[]),
                entry("b.rs", b"b", &[]),
                entry("c.rs", b"c", &[]),
            ],
            Vec::new(),
        ),
        (
            vec![
                entry("b.rs", b"old", &["--no-lifetime"]),
                entry("a.rs", b"a", &[]),
                malformed,
            ],
            vec![
                ManifestFinding::StaleSource {
                    module: module("b.rs"),
                },
                ManifestFinding::Tainted {
                    module: module("b.rs"),
                },
                ManifestFinding::Unsorted {
                    module: module("a.rs"),
                },
                ManifestFinding::MalformedHash {
                    module: module("c.rs"),
                },
            ],
        ),
        (
            vec![entry("a.rs", b"a", &[])],
            vec![
                ManifestFinding::Unrecorded {
                    module: module("b.rs"),
                },
                ManifestFinding::Unrecorded {
                    module: module("c.rs"),
                },
            ],
        ),
    ];
    for (entries, expected) in cases {
        assert_eq!(TrustedBaseLog { entries }.audit(&current), expected);
    }
}
