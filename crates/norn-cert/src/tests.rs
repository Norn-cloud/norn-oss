use hegel::generators as gs;
use std::collections::BTreeMap;

use crate::cert_core;
use crate::farkas;
use crate::proof_log::{ManifestFinding, ProofManifestEntry, TrustedBaseLog, source_sha256};
use crate::{
    BoundCertificate, CertBudget, CertError, CertGoal, Certificate, LinearInequality, Obligation,
    count, verify,
};

const DEFINITIONS: [u8; 32] = [7; 32];
const FRAME: [u8; 32] = [3; 32];
const MULTIPLIER: &str = r"[-+]?([0-9]{1,3}|[1-9][0-9]{17,19})(/[-+]?[0-9]{0,3}){0,2}|[x. ]{0,2}";

fn dot<'a>(left: impl IntoIterator<Item = i128>, right: impl IntoIterator<Item = &'a i64>) -> i128 {
    let terms = left.into_iter().zip(right);
    terms.map(|(a, b)| a.saturating_mul(i128::from(*b))).sum()
}

fn gcd(a: i128, b: i128) -> i128 {
    a.checked_rem(b).map_or(a, |rest| gcd(b, rest))
}

fn ratio(numerator: i128, denominator: i128) -> String {
    let divisor = gcd(numerator.checked_abs().unwrap(), denominator);
    let numerator = numerator.checked_div(divisor).unwrap();
    match denominator.checked_div(divisor).unwrap() {
        1 => numerator.to_string(),
        reduced => format!("{numerator}/{reduced}"),
    }
}

fn canonical(text: &str) -> Option<(i128, i128)> {
    let (numerator, denominator) = text.split_once('/').unwrap_or((text, "1"));
    let numerator = i128::from(numerator.parse::<i64>().ok().filter(|n| *n != i64::MIN)?);
    let denominator = i128::from(denominator.parse::<i64>().ok().filter(|d| *d > 0)?);
    (ratio(numerator, denominator) == text).then_some((numerator, denominator))
}

fn combination(multipliers: &[String], rows: &[LinearInequality]) -> Result<(), CertError> {
    let parsed = multipliers
        .iter()
        .enumerate()
        .map(|(index, text)| canonical(text).ok_or(CertError::MalformedRational { index }))
        .collect::<Result<Vec<_>, _>>()?;
    let product: i128 = parsed.iter().map(|(_, d)| d).product();
    let scaled = |(n, d): &(i128, i128)| product.checked_div(*d)?.checked_mul(*n);
    let weights = parsed.iter().map(|pair| scaled(pair).unwrap());
    if let Some(index) = weights.clone().position(|w| w < 0) {
        return Err(CertError::NegativeMultiplier { index });
    }
    let column = |j: usize| dot(weights.clone(), rows.iter().map(|r| &r.coefficients[j]));
    if let Some(variable) = (0..rows[0].coefficients.len()).find(|j| column(*j) != 0) {
        return Err(CertError::VariableNotCancelled { variable });
    }
    let constant = dot(weights, rows.iter().map(|line| &line.constant));
    (constant < 0)
        .then_some(())
        .ok_or(CertError::NonNegativeConstant)
}

fn pointwise(domain: &[Vec<i64>], rows: &[LinearInequality]) -> Option<CertError> {
    domain.iter().enumerate().find_map(|(case_index, point)| {
        if domain[..case_index].contains(point) {
            return Some(CertError::DuplicateDomainPoint { case_index });
        }
        let values = || point.iter().copied().map(i128::from).chain([1]);
        let holds = |line: &LinearInequality| {
            dot(values(), line.coefficients.iter().chain([&line.constant])) >= 0
        };
        rows.iter()
            .all(holds)
            .then_some(CertError::CounterexampleFound { case_index })
    })
}

fn rows(tc: &hegel::TestCase, width: usize, size: (usize, usize)) -> Vec<LinearInequality> {
    let coefficients = gs::vecs(ints(-4_i64, 4)).min_size(width).max_size(width);
    let rows = gs::vecs(hegel::tuples!(coefficients, ints(-4_i64, 4)))
        .min_size(size.0)
        .max_size(size.1);
    let rows = tc.draw(rows).into_iter();
    rows.map(|(coefficients, constant)| LinearInequality {
        coefficients,
        constant,
    })
    .collect()
}

fn system(tc: &hegel::TestCase, width: usize) -> (Vec<LinearInequality>, Vec<i128>, bool) {
    let base = tc.draw(ints(1_usize, 3));
    let mut rows = rows(tc, width, (base, base));
    let weights = tc.draw(gs::vecs(ints(0_i64, 3)).min_size(base).max_size(base));
    let weights: Vec<i128> = weights.into_iter().map(i128::from).collect();
    let closing = |pick: &dyn Fn(&LinearInequality) -> &i64| {
        i64::try_from(dot(weights.iter().copied(), rows.iter().map(pick)))
            .unwrap()
            .saturating_neg()
    };
    let constant = closing(&|line| &line.constant).saturating_sub(tc.draw(ints(-1_i64, 3)));
    let coefficients = (0..width)
        .map(|j| closing(&|line| &line.coefficients[j]))
        .collect();
    rows.push(LinearInequality {
        coefficients,
        constant,
    });
    let feasible = tc.draw(gs::booleans());
    let point = tc.draw(gs::vecs(ints(-3_i64, 3)).min_size(width).max_size(width));
    for line in rows.iter_mut().filter(|_| feasible) {
        let value = i64::try_from(dot(
            point.iter().copied().map(i128::from),
            &line.coefficients,
        ));
        line.constant = tc.draw(ints(0_i64, 3)).saturating_sub(value.unwrap());
    }
    (rows, weights, feasible)
}

fn budget(tc: &hegel::TestCase) -> CertBudget {
    if !tc.draw(gs::booleans()) {
        return CertBudget::default();
    }
    CertBudget {
        hypotheses: tc.draw(ints(0_u64, 5)),
        variables: tc.draw(ints(0_u64, 4)),
        multiplier_bytes: tc.draw(ints(0_u64, 24)),
        steps: tc.draw(ints(0_u64, 20)),
        ..CertBudget::default()
    }
}

#[hegel::test(hegel_cases(256))]
fn farkas_verdict_matches_exact_rational_reference(tc: hegel::TestCase) {
    let width = tc.draw(ints(1_usize, 3));
    let (rows, weights, feasible) = system(&tc, width);
    let scale = i128::from(tc.draw(ints(1_i64, 4)));
    let mut multipliers: Vec<String> = weights
        .iter()
        .chain(&[1])
        .map(|w| ratio(*w, scale))
        .collect();
    let mode = tc.draw(ints(0_u8, 5));
    let overflow = mode == 3 && multipliers.len() >= 3;
    match mode {
        1 => {
            multipliers[tc.draw(ints(0_usize, weights.len()))] =
                tc.draw(gs::from_regex(MULTIPLIER));
        }
        2 if tc.draw(gs::booleans()) => drop(multipliers.pop()),
        2 => multipliers.push("1".to_owned()),
        _ if overflow => {
            for (offset, text) in (0_i64..).zip(&mut multipliers).take(3) {
                *text = format!("1/{}", i64::MAX.saturating_sub(offset));
            }
        }
        _ => {}
    }
    let budget = budget(&tc);
    let obligation = Obligation::LinearInfeasible {
        variables: u32::try_from(width).unwrap(),
        inequalities: rows.clone(),
    };
    let goal = CertGoal::new(DEFINITIONS, FRAME, 1, 2, obligation);
    let mut binding = goal.binding();
    match tc.draw(ints(0_u8, 9)) {
        1 => binding.goal_hash[tc.draw(ints(0_usize, 31))] ^= tc.draw(ints(1_u8, 255)),
        2 => binding.definition_digest[tc.draw(ints(0_usize, 31))] ^= tc.draw(ints(1_u8, 255)),
        3 => binding.frame_assumptions_digest[tc.draw(ints(0_usize, 31))] ^= 1,
        4 => binding.semantics_version ^= tc.draw(ints(1_u32, u32::MAX)),
        5 => binding.arithmetic_scale ^= 1,
        _ => {}
    }
    let longest = count(multipliers.iter().map(String::len).max().unwrap_or(0));
    let steps = count(rows.len()).saturating_mul(count(width).saturating_add(1));
    let expected = match mode {
        _ if binding != goal.binding() => Err(CertError::BindingMismatch),
        4 => Err(CertError::UnsupportedExternalKernel),
        5 => Err(CertError::ObligationMismatch),
        _ if count(rows.len().max(multipliers.len())) > budget.hypotheses
            || count(width) > budget.variables
            || longest > budget.multiplier_bytes =>
        {
            Err(CertError::Oversized)
        }
        _ if multipliers.len() != rows.len() => Err(CertError::MalformedShape),
        _ if steps > budget.steps => Err(CertError::StepBudgetExceeded),
        _ if overflow => Err(CertError::ArithmeticOverflow),
        _ => combination(&multipliers, &rows),
    };
    let certificate = match mode {
        4 => Certificate::ExternalKernel {
            kernel: tc.draw(gs::from_regex("[a-z]{1,8}")),
            digest: String::new(),
        },
        5 => Certificate::FiniteEnumeration { cases: steps },
        _ => Certificate::FarkasLra { multipliers },
    };
    let bound = BoundCertificate {
        binding,
        certificate,
    };
    let verdict = verify(&goal, &bound, &budget).map(|sealed| sealed.binding());
    assert_eq!(verdict, expected.map(|()| goal.binding()));
    assert!(!feasible || verdict.is_err());
}

#[hegel::test(hegel_cases(128))]
fn finite_enumeration_matches_pointwise_reference(tc: hegel::TestCase) {
    let width = tc.draw(ints(1_usize, 2));
    let point = gs::vecs(ints(-2_i64, 2)).min_size(width).max_size(width);
    let domain = tc.draw(gs::vecs(point).max_size(5));
    let rows = rows(&tc, width, (0, 2));
    let size = count(domain.len());
    let cases = size
        .saturating_add(tc.draw(ints(0_u64, 2)))
        .saturating_sub(1);
    let budget = CertBudget {
        cases: tc.draw(ints(0_u64, 6)),
        steps: tc.draw(ints(0_u64, 40)),
        ..CertBudget::default()
    };
    let per_case = count(rows.len()).saturating_mul(count(width).saturating_add(1));
    let expected = if cases > budget.cases || size > budget.cases {
        Some(CertError::Oversized)
    } else if cases != size {
        Some(CertError::IncompleteEnumeration {
            cases,
            domain: size,
        })
    } else if size == 0 || rows.is_empty() {
        Some(CertError::MalformedShape)
    } else if size.saturating_mul(per_case) > budget.steps {
        Some(CertError::StepBudgetExceeded)
    } else {
        pointwise(&domain, &rows)
    };
    let obligation = Obligation::FiniteDomain {
        variables: u32::try_from(width).unwrap(),
        domain_size: size,
        domain,
        inequalities: rows,
    };
    let goal = CertGoal::new(DEFINITIONS, FRAME, 1, 0, obligation);
    let certificate = Certificate::FiniteEnumeration { cases };
    let bound = BoundCertificate {
        binding: goal.binding(),
        certificate,
    };
    let verdict = verify(&goal, &bound, &budget).map(|sealed| sealed.binding());
    assert_eq!(verdict, expected.map_or_else(|| Ok(goal.binding()), Err));
}

#[test]
fn trusted_base_log_audits_source_drift_and_taint() {
    let sources = [("a.rs", b"a"), ("b.rs", b"b"), ("c.rs", b"c")];
    let m = |module: &str| module.to_owned();
    let entry = |module: &str, source: &[u8]| ProofManifestEntry {
        module: m(module),
        source_sha256: source_sha256(source),
        tool: m("verus"),
        tool_version: m("0.2026.11.22"),
        axioms: Vec::new(),
        unstable_flags: Vec::new(),
    };
    let current: BTreeMap<String, String> = sources
        .iter()
        .map(|(module, source)| (m(module), source_sha256(*source)))
        .collect();
    crate::check_property(0..64_u8, |mask| {
        let mut entries: Vec<_> = sources
            .iter()
            .map(|(module, source)| entry(module, *source))
            .collect();
        let mut expected = Vec::new();
        if mask & 1 != 0 {
            entries[1].source_sha256 = source_sha256(b"old");
            expected.push(ManifestFinding::StaleSource { module: m("b.rs") });
        }
        if mask & 2 != 0 {
            entries[1].unstable_flags.push(m("--no-lifetime"));
            expected.push(ManifestFinding::Tainted { module: m("b.rs") });
        }
        if mask & 32 != 0 {
            entries[1].axioms.push(m("admit"));
            expected.push(ManifestFinding::UnverifiedAxioms { module: m("b.rs") });
        }
        if mask & 4 != 0 {
            entries.swap(0, 1);
            expected.push(ManifestFinding::Unsorted { module: m("a.rs") });
        }
        if mask & 8 != 0 {
            entries.pop();
            expected.push(ManifestFinding::Unrecorded { module: m("c.rs") });
        } else if mask & 16 != 0 {
            entries[2].source_sha256 = m("ABC");
            expected.push(ManifestFinding::MalformedHash { module: m("c.rs") });
        }
        assert_eq!(TrustedBaseLog { entries }.audit(&current), expected);
    });
}

fn mod_inv_u64(a: u64) -> u64 {
    let mut inv = 1_u64;
    for _ in 0..6 {
        inv = inv.wrapping_mul(2_u64.wrapping_sub(a.wrapping_mul(inv)));
    }
    inv
}

fn un_xorshift_right(mut x: u64, shift: u32) -> u64 {
    let mut step = shift;
    while step < 64 {
        x ^= x >> step;
        step = step.saturating_mul(2);
    }
    x
}

fn legacy_hash_point(point: &[i64]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &v in point {
        let mut x = v.cast_unsigned().wrapping_add(0x9e37_79b9_7f4a_7c15);
        x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        x ^= x >> 31;
        h ^= x;
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

fn bucket_zero_preimage(k: u64, shift: u32) -> i64 {
    let fnv_inv = mod_inv_u64(0x0100_0000_01b3);
    let m2_inv = mod_inv_u64(0x94d0_49bb_1331_11eb);
    let m1_inv = mod_inv_u64(0xbf58_476d_1ce4_e5b9);
    let h = (k << shift).wrapping_mul(fnv_inv);
    let mut x = h ^ 0xcbf2_9ce4_8422_2325;
    x = un_xorshift_right(x, 31);
    x = x.wrapping_mul(m2_inv);
    x = un_xorshift_right(x, 27);
    x = x.wrapping_mul(m1_inv);
    x = un_xorshift_right(x, 30);
    x.wrapping_sub(0x9e37_79b9_7f4a_7c15).cast_signed()
}

#[test]
fn finite_enumeration_resists_legacy_hash_collision_preimages() {
    let size = 4096_usize;
    let cap = size.saturating_mul(2).max(16).next_power_of_two();
    let shift = cap.trailing_zeros();
    let mask = u64::try_from(cap.saturating_sub(1)).unwrap();
    let base_domain: Vec<Vec<i64>> = (0..size)
        .map(|idx| {
            let value = bucket_zero_preimage(u64::try_from(idx).unwrap(), shift);
            assert_eq!(legacy_hash_point(&[value]) & mask, 0);
            vec![value]
        })
        .collect();
    crate::check_property([false, true], |duplicate_last| {
        let mut domain = base_domain.clone();
        if duplicate_last {
            domain[size.saturating_sub(1)] = domain[0].clone();
        }
        let goal = CertGoal::new(
            DEFINITIONS,
            FRAME,
            1,
            0,
            Obligation::FiniteDomain {
                variables: 1,
                domain_size: count(size),
                domain,
                inequalities: vec![LinearInequality {
                    coefficients: vec![0],
                    constant: -1,
                }],
            },
        );
        let bound = BoundCertificate {
            binding: goal.binding(),
            certificate: Certificate::FiniteEnumeration { cases: count(size) },
        };
        let verdict = verify(&goal, &bound, &CertBudget::default()).map(|sealed| sealed.binding());
        if duplicate_last {
            assert_eq!(
                verdict,
                Err(CertError::DuplicateDomainPoint {
                    case_index: size.saturating_sub(1),
                })
            );
        } else {
            assert_eq!(verdict, Ok(goal.binding()));
        }
    });
}

#[hegel::test(hegel_cases(256))]
fn finite_enumeration_error_precedence_matches_naive_oracle(tc: hegel::TestCase) {
    let width = tc.draw(ints(0_usize, 3));
    let domain_len = tc.draw(ints(1_usize, 7));
    let point_gen = gs::vecs(ints(-2_i64, 2)).min_size(width).max_size(width);
    let mut domain = tc.draw(
        gs::vecs(point_gen)
            .min_size(domain_len)
            .max_size(domain_len),
    );
    let mut ineqs = rows(&tc, width, (1, 3));
    match tc.draw(ints(0_u8, 4)) {
        1 => {
            let idx = tc.draw(ints(0_usize, domain_len.saturating_sub(1)));
            if width == 0 || tc.draw(gs::booleans()) {
                domain[idx].push(0);
            } else {
                domain[idx].pop();
            }
        }
        2 => {
            let idx = tc.draw(ints(0_usize, ineqs.len().saturating_sub(1)));
            ineqs[idx].coefficients.push(0);
        }
        3 if domain_len >= 2 => {
            let src = tc.draw(ints(0_usize, domain_len.saturating_sub(2)));
            let dst = tc.draw(ints(src.saturating_add(1), domain_len.saturating_sub(1)));
            domain[dst] = domain[src].clone();
        }
        _ => {}
    }
    let expected = if ineqs.iter().any(|row| row.coefficients.len() != width)
        || domain.iter().any(|point| point.len() != width)
    {
        Some(CertError::MalformedShape)
    } else {
        pointwise(&domain, &ineqs)
    };
    let size = count(domain.len());
    let goal = CertGoal::new(
        DEFINITIONS,
        FRAME,
        1,
        0,
        Obligation::FiniteDomain {
            variables: u32::try_from(width).unwrap(),
            domain_size: size,
            domain,
            inequalities: ineqs,
        },
    );
    let bound = BoundCertificate {
        binding: goal.binding(),
        certificate: Certificate::FiniteEnumeration { cases: size },
    };
    let verdict = verify(&goal, &bound, &CertBudget::default()).map(|sealed| sealed.binding());
    assert_eq!(verdict, expected.map_or_else(|| Ok(goal.binding()), Err));
}

fn dense_farkas_oracle(
    multipliers: &[String],
    inequalities: &[LinearInequality],
    variables: usize,
) -> Result<(), CertError> {
    let parsed = multipliers
        .iter()
        .enumerate()
        .map(|(index, text)| canonical(text).ok_or(CertError::MalformedRational { index }))
        .collect::<Result<Vec<_>, _>>()?;
    let common = parsed.iter().try_fold(1_i128, |acc, &(_, denom)| {
        if denom == 1 {
            Ok(acc)
        } else {
            let d = gcd(acc, denom);
            acc.checked_div(d)
                .and_then(|q| q.checked_mul(denom))
                .ok_or(CertError::ArithmeticOverflow)
        }
    })?;
    let mut scaled = Vec::with_capacity(parsed.len());
    for &(num, denom) in &parsed {
        let value = if num == 0 {
            0_i128
        } else if denom == 1 {
            common
                .checked_mul(num)
                .ok_or(CertError::ArithmeticOverflow)?
        } else {
            common
                .checked_div(denom)
                .and_then(|f| f.checked_mul(num))
                .ok_or(CertError::ArithmeticOverflow)?
        };
        scaled.push(value);
    }
    let mat: Vec<Vec<i128>> = inequalities
        .iter()
        .map(|line| line.coefficients.iter().copied().map(i128::from).collect())
        .collect();
    let rhs: Vec<i128> = inequalities
        .iter()
        .map(|line| i128::from(line.constant))
        .collect();
    if mat.iter().any(|row| row.len() != variables) {
        return Err(CertError::MalformedShape);
    }
    if cert_core::verify_farkas_matrix(&mat, &rhs, &scaled) {
        return Ok(());
    }
    if mat.is_empty() {
        return Err(CertError::NonNegativeConstant);
    }
    if mat.len() != scaled.len() {
        return Err(CertError::MalformedShape);
    }
    let mut uncancelled = None;
    for variable in 0..variables {
        let Some(sum) = cert_core::farkas_column_sum(&mat, &scaled, variable) else {
            return Err(CertError::ArithmeticOverflow);
        };
        if sum != 0 && uncancelled.is_none() {
            uncancelled = Some(variable);
        }
    }
    if cert_core::farkas_weighted_sum(&rhs, &scaled).is_none() {
        return Err(CertError::ArithmeticOverflow);
    }
    let first_negative = scaled.iter().position(|multiplier| *multiplier < 0);
    Err(match (first_negative, uncancelled) {
        (Some(index), _) => CertError::NegativeMultiplier { index },
        (None, Some(variable)) => CertError::VariableNotCancelled { variable },
        (None, None) => CertError::NonNegativeConstant,
    })
}

#[hegel::test(hegel_cases(256))]
fn farkas_sparse_check_matches_dense_oracle(tc: hegel::TestCase) {
    let width = tc.draw(ints(0_usize, 5));
    let mode = tc.draw(ints(0_u8, 7));
    let (mut ineqs, mut multipliers) = if mode == 4 && tc.draw(gs::booleans()) {
        let m_len = tc.draw(ints(0_usize, 3));
        (Vec::new(), vec!["0".to_owned(); m_len])
    } else {
        let base_rows = tc.draw(ints(1_usize, 4));
        let mut active_rows = rows(&tc, width, (base_rows, base_rows));
        let active_weights: Vec<i128> = tc
            .draw(
                gs::vecs(ints(0_i64, 3))
                    .min_size(base_rows)
                    .max_size(base_rows),
            )
            .into_iter()
            .map(i128::from)
            .collect();
        let closing = |pick: &dyn Fn(&LinearInequality) -> &i64| {
            i64::try_from(dot(
                active_weights.iter().copied(),
                active_rows.iter().map(pick),
            ))
            .unwrap()
            .saturating_neg()
        };
        let constant = closing(&|line| &line.constant).saturating_sub(tc.draw(ints(1_i64, 3)));
        let coefficients = (0..width)
            .map(|j| closing(&|line| &line.coefficients[j]))
            .collect();
        active_rows.push(LinearInequality {
            coefficients,
            constant,
        });
        let scale = i128::from(tc.draw(ints(1_i64, 4)));
        let active_mults: Vec<String> = active_weights
            .iter()
            .chain(&[1])
            .map(|w| ratio(*w, scale))
            .collect();
        let pad = tc.draw(ints(0_usize, 12));
        let padding_rows = rows(&tc, width, (pad, pad));
        let mut combined_rows = Vec::with_capacity(active_rows.len().saturating_add(pad));
        let mut combined_mults = Vec::with_capacity(active_mults.len().saturating_add(pad));
        let mut active_iter = active_rows.into_iter().zip(active_mults);
        let mut pad_iter = padding_rows.into_iter();
        loop {
            let pick_pad = tc.draw(gs::booleans());
            if pick_pad && let Some(row) = pad_iter.next() {
                combined_rows.push(row);
                combined_mults.push("0".to_owned());
                continue;
            }
            if let Some((row, mult)) = active_iter.next() {
                combined_rows.push(row);
                combined_mults.push(mult);
            } else if let Some(row) = pad_iter.next() {
                combined_rows.push(row);
                combined_mults.push("0".to_owned());
            } else {
                break;
            }
        }
        (combined_rows, combined_mults)
    };
    match mode {
        1 => {
            for text in &mut multipliers {
                *text = "0".to_owned();
            }
        }
        2 if !multipliers.is_empty() => {
            let idx = tc.draw(ints(0_usize, multipliers.len().saturating_sub(1)));
            multipliers[idx] = format!("-{}", tc.draw(ints(1_i64, 5)));
            if tc.draw(gs::booleans()) && !ineqs.is_empty() && width > 0 {
                ineqs[0].coefficients[0] = ineqs[0].coefficients[0].saturating_add(3);
            }
        }
        3 if !ineqs.is_empty() => {
            let idx = tc.draw(ints(0_usize, ineqs.len().saturating_sub(1)));
            if width == 0 || tc.draw(gs::booleans()) {
                ineqs[idx].coefficients.push(1);
            } else {
                ineqs[idx].coefficients.pop();
            }
        }
        4 => {
            if !multipliers.is_empty() && tc.draw(gs::booleans()) {
                multipliers.pop();
            } else {
                multipliers.push("1".to_owned());
            }
        }
        5 if ineqs.len() >= 2 && multipliers.len() >= 2 => {
            if tc.draw(gs::booleans()) {
                let take = multipliers.len().min(3);
                for (offset, text) in (0_i64..).zip(multipliers.iter_mut().take(take)) {
                    *text = format!("1/{}", i64::MAX.saturating_sub(offset));
                }
            } else {
                let big = i64::MAX;
                multipliers[0] = format!("{big}/2");
                multipliers[1] = format!("{big}/3");
                if multipliers.len() >= 3 {
                    multipliers[2] = "-1".to_owned();
                }
                ineqs[0].constant = big;
                ineqs[1].constant = big;
                if width > 0 {
                    ineqs[0].coefficients[0] = big;
                    ineqs[1].coefficients[0] = big;
                }
            }
        }
        6 if !multipliers.is_empty() => {
            let idx = tc.draw(ints(0_usize, multipliers.len().saturating_sub(1)));
            multipliers[idx] = tc.draw(gs::from_regex(MULTIPLIER));
        }
        7 if !ineqs.is_empty() && width > 0 => {
            let col = tc.draw(ints(0_usize, width.saturating_sub(1)));
            if let Some(pos) = multipliers.iter().position(|m| m != "0") {
                ineqs[pos].coefficients[col] = ineqs[pos].coefficients[col].saturating_add(1);
            }
        }
        _ => {}
    }
    let actual = farkas::check(&multipliers, &ineqs, width);
    let expected = dense_farkas_oracle(&multipliers, &ineqs, width);
    assert_eq!(actual, expected);
}

fn ints<T: hegel::generators::Integer>(lo: T, hi: T) -> hegel::generators::IntegerGenerator<T> {
    gs::integers().min_value(lo).max_value(hi)
}

fn hegel_cases(cases: u64) -> hegel::Settings {
    use hegel::{Database::Disabled, HealthCheck::TooSlow};
    let settings = hegel::Settings::new().test_cases(cases).database(Disabled);
    settings.suppress_health_check([TooSlow])
}
