#![allow(
    clippy::arithmetic_side_effects,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    clippy::pedantic,
    clippy::unwrap_used,
    missing_docs,
    reason = "bounded property tests use compact generated vectors and assertion-oriented test failures"
)]
#![deny(
    clippy::match_wildcard_for_single_variants,
    clippy::format_collect,
    clippy::format_push_string,
    clippy::inefficient_to_string,
    clippy::large_types_passed_by_value,
    clippy::needless_pass_by_value,
    clippy::large_futures
)]

use std::collections::BTreeMap;

use norn_checker::quantity_ledger::{
    compile_ledger_pack, diagnostic_codes, evaluate_ledger_template, validate_ledger_pack,
};
use norn_ir::quantity_ledger::{
    LEDGER_PACK_IR_VERSION, LedgerAccountIr, LedgerLayerIr, LedgerLegIr, LedgerPackIr,
    LedgerParameterIr, LedgerParameterValue, LedgerTemplateIr, LedgerUnitIr, LinearAmountIr,
    LinearTermIr,
};

use proptest::prelude::*;

use super::quantity_ledger::{fixed_pack, ontology_pin};

const PARAMETERS: [&str; 2] = ["alpha", "zeta"];

#[derive(Clone, Debug)]
struct BalancedSeed {
    parameter_scales: [u8; 2],
    coefficient_scales: [u8; 2],
    precision_gap: u8,
    values: [i16; 9],
}

fn balanced_seed_strategy() -> impl Strategy<Value = BalancedSeed> {
    (
        (0_u8..=2, 0_u8..=2, 0_u8..=1, 0_u8..=1, 0_u8..=2),
        prop::array::uniform9(-4_i16..=4).prop_filter("nonzero first coefficient", |v| v[0] != 0),
    )
        .prop_map(
            |((alpha, zeta, coeff_alpha, coeff_zeta, precision_gap), values)| BalancedSeed {
                parameter_scales: [alpha, zeta],
                coefficient_scales: [coeff_alpha, coeff_zeta],
                precision_gap,
                values,
            },
        )
}

fn leg(
    id: &str,
    unit: &str,
    layer: &str,
    [constant, alpha, zeta]: [i128; 3],
    scales: [u8; 2],
    result_scale: u8,
) -> LedgerLegIr {
    LedgerLegIr {
        leg_id: id.into(),
        account_id: format!("account-{id}"),
        unit_id: unit.into(),
        layer: layer.into(),
        amount: LinearAmountIr {
            result_scale,
            constant_unscaled: constant.to_string(),
            constant_scale: 0,
            terms: PARAMETERS
                .into_iter()
                .zip([alpha, zeta])
                .zip(scales)
                .map(|((id, coefficient), coefficient_scale)| LinearTermIr {
                    parameter_id: id.into(),
                    coefficient_unscaled: coefficient.to_string(),
                    coefficient_scale,
                })
                .collect(),
        },
    }
}

fn generated_balanced_pack(seed: &BalancedSeed) -> LedgerPackIr {
    let [alpha, zeta] = seed.parameter_scales;
    let [coeff_alpha, coeff_zeta] = seed.coefficient_scales;
    let result_scale = (alpha + coeff_alpha).max(zeta + coeff_zeta);
    let precision = result_scale + seed.precision_gap;
    let [a, b, c, d, x, y, e, f, z] = seed.values.map(i128::from);
    let legs = [
        ("a-one", "unit-a", "posted", [x, a, b]),
        ("a-two", "unit-a", "posted", [y, c, d]),
        ("a-balance", "unit-a", "posted", [-x - y, -a - c, -b - d]),
        ("b-one", "unit-b", "pending", [z, e, f]),
        ("b-balance", "unit-b", "pending", [-z, -e, -f]),
    ]
    .into_iter()
    .map(|(id, unit, layer, amounts)| {
        leg(
            id,
            unit,
            layer,
            amounts,
            seed.coefficient_scales,
            result_scale,
        )
    })
    .collect::<Vec<_>>();
    LedgerPackIr {
        ir_version: LEDGER_PACK_IR_VERSION.into(),
        pack_id: "property.quantity-ledger".into(),
        ontology_artifact: ontology_pin(),
        units: [
            ("unit-a", "property-a", "mass"),
            ("unit-b", "property-b", "duration"),
        ]
        .into_iter()
        .map(|(id, term, kind)| LedgerUnitIr {
            unit_id: id.into(),
            unit_term_id: format!("norn.measure.unit.{term}"),
            quantity_kind_term_id: format!("norn.measure.quantity-kind.{kind}"),
            precision,
        })
        .collect(),
        accounts: legs
            .iter()
            .map(|leg| LedgerAccountIr {
                funding: norn_ir::quantity_ledger::LedgerFundingPolicy::Gross,
                account_id: leg.account_id.clone(),
                allowed_unit_ids: vec![leg.unit_id.clone()],
            })
            .collect(),
        layers: ["posted", "pending"]
            .map(|layer| LedgerLayerIr {
                layer_id: layer.into(),
            })
            .into(),
        templates: vec![LedgerTemplateIr {
            template_id: "generated-move".into(),
            parameters: [("zeta", zeta), ("alpha", alpha)]
                .into_iter()
                .map(|(id, scale)| LedgerParameterIr {
                    parameter_id: id.into(),
                    scale,
                    min_unscaled: "-2".into(),
                    max_unscaled: "2".into(),
                })
                .collect(),
            legs,
        }],
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OracleError {
    Invalid,
    Overflow,
}
use OracleError::{Invalid, Overflow};

type Affine = [i128; 3];

fn decimal(text: &str) -> Result<i128, OracleError> {
    text.parse().map_err(|_parse_error| Invalid)
}

fn scaled(text: &str, source: u8, result: u8, precision: u8) -> Result<i128, OracleError> {
    if source > result || result > precision {
        return Err(Invalid);
    }
    let factor = 10_i128
        .checked_pow(u32::from(precision - source))
        .ok_or(Overflow)?;
    decimal(text)?.checked_mul(factor).ok_or(Overflow)
}

fn parameters(pack: &LedgerPackIr) -> [&LedgerParameterIr; 2] {
    PARAMETERS.map(|id| {
        pack.templates[0]
            .parameters
            .iter()
            .find(|p| p.parameter_id == id)
            .expect(id)
    })
}

fn normalization(leg: &LedgerLegIr, precision: u8, scales: [u8; 2]) -> Result<Affine, OracleError> {
    let amount = &leg.amount;
    let normalize = |text, source| scaled(text, source, amount.result_scale, precision);
    let mut coefficients = [None; 2];
    for term in &amount.terms {
        let index = PARAMETERS
            .iter()
            .position(|&id| id == term.parameter_id)
            .ok_or(Invalid)?;
        let source = scales[index]
            .checked_add(term.coefficient_scale)
            .ok_or(Invalid)?;
        if coefficients[index]
            .replace(normalize(&term.coefficient_unscaled, source)?)
            .is_some()
        {
            return Err(Invalid);
        }
    }
    Ok([
        normalize(&amount.constant_unscaled, amount.constant_scale)?,
        coefficients[0].unwrap_or(0),
        coefficients[1].unwrap_or(0),
    ])
}

fn evaluate([constant, alpha, zeta]: Affine, [x, y]: [i128; 2]) -> Result<i128, OracleError> {
    let subtotal = constant
        .checked_add(alpha.checked_mul(x).ok_or(Overflow)?)
        .ok_or(Overflow)?;
    subtotal
        .checked_add(zeta.checked_mul(y).ok_or(Overflow)?)
        .ok_or(Overflow)
}

fn oracle_symbolically_balanced(pack: &LedgerPackIr) -> Result<bool, OracleError> {
    let [alpha, zeta] = parameters(pack);
    let scales = [alpha.scale, zeta.scale];
    let x_range = [decimal(&alpha.min_unscaled)?, decimal(&alpha.max_unscaled)?];
    let y_range = [decimal(&zeta.min_unscaled)?, decimal(&zeta.max_unscaled)?];
    if x_range[0] > x_range[1] || y_range[0] > y_range[1] {
        return Err(Invalid);
    }
    let mut residuals = BTreeMap::<_, Affine>::new();
    for leg in &pack.templates[0].legs {
        let amount = normalization(leg, precision(pack, leg)?, scales)?;
        let residual = residuals.entry((&leg.unit_id, &leg.layer)).or_default();
        for (sum, coefficient) in residual.iter_mut().zip(amount) {
            *sum = sum.checked_add(coefficient).ok_or(Overflow)?;
        }
        for x in x_range {
            for y in y_range {
                evaluate(amount, [x, y])?;
                evaluate(*residual, [x, y])?;
            }
        }
    }
    Ok(residuals.values().all(|residual| *residual == [0; 3]))
}

fn precision(pack: &LedgerPackIr, leg: &LedgerLegIr) -> Result<u8, OracleError> {
    pack.units
        .iter()
        .find(|unit| unit.unit_id == leg.unit_id)
        .map(|unit| unit.precision)
        .ok_or(Invalid)
}

fn assert_exhaustive_runtime_matches_oracle(pack: &LedgerPackIr) -> Result<(), TestCaseError> {
    let compiled =
        compile_ledger_pack(pack).map_err(|error| TestCaseError::fail(format!("{error:?}")))?;
    let params = parameters(pack);
    let scales = params.map(|param| param.scale);
    for alpha in -2_i128..=2 {
        for zeta in -2_i128..=2 {
            let input = params
                .into_iter()
                .rev()
                .zip([zeta, alpha])
                .map(|(param, value)| LedgerParameterValue {
                    parameter_id: param.parameter_id.clone(),
                    scale: param.scale,
                    unscaled: value.to_string(),
                })
                .collect::<Vec<_>>();
            let actual = evaluate_ledger_template(&compiled, "generated-move", &input)
                .map_err(|error| TestCaseError::fail(format!("{error:?}")))?;
            let legs = &pack.templates[0].legs;
            prop_assert_eq!(actual.legs.len(), legs.len());
            let mut residuals = BTreeMap::<_, i128>::new();
            for (expected, actual) in legs.iter().zip(actual.legs) {
                let evaluated = || {
                    let precision = precision(pack, expected)?;
                    let amount =
                        evaluate(normalization(expected, precision, scales)?, [alpha, zeta])?;
                    Ok::<_, OracleError>((precision, amount))
                };
                let (precision, amount) =
                    evaluated().map_err(|error| TestCaseError::fail(format!("{error:?}")))?;
                prop_assert_eq!(
                    (
                        &actual.leg_id,
                        &actual.account_id,
                        &actual.unit_id,
                        &actual.layer,
                        actual.unit_precision,
                        decimal(&actual.amount_unscaled)
                    ),
                    (
                        &expected.leg_id,
                        &expected.account_id,
                        &expected.unit_id,
                        &expected.layer,
                        precision,
                        Ok(amount)
                    ),
                    "alpha={}, zeta={}",
                    alpha,
                    zeta
                );
                let sum = residuals
                    .entry((&expected.unit_id, &expected.layer))
                    .or_default();
                *sum = sum
                    .checked_add(amount)
                    .ok_or_else(|| TestCaseError::fail("oracle residual overflow"))?;
            }
            prop_assert!(residuals.values().all(|&sum| sum == 0), "{residuals:?}");
        }
    }
    Ok(())
}

fn has_conservation_diagnostic(pack: &LedgerPackIr) -> bool {
    validate_ledger_pack(pack)
        .diagnostics
        .iter()
        .any(|diagnostic| {
            diagnostic.code == diagnostic_codes::UNBALANCED_COEFFICIENT
                || diagnostic.code == diagnostic_codes::UNBALANCED_CONSTANT
        })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn generated_balanced_packs_match_independent_oracle(seed in balanced_seed_strategy()) {
        let pack = generated_balanced_pack(&seed);
        let oracle_balanced = oracle_symbolically_balanced(&pack)
            .map_err(|error| TestCaseError::fail(format!("oracle seal failed: {error:?}")))?;
        prop_assert!(oracle_balanced);

        let validation = validate_ledger_pack(&pack);
        prop_assert!(validation.ok, "{:#?}", validation.diagnostics);
        prop_assert_eq!(validation.certificates.len(), 2);
        assert_exhaustive_runtime_matches_oracle(&pack)?;
    }

    #[test]
    fn coefficient_constant_unit_and_layer_mutations_fail_closed(seed in balanced_seed_strategy()) {
        let pack = generated_balanced_pack(&seed);

        let mut coefficient = pack.clone();
        let value = coefficient.templates[0].legs[0].amount.terms[0]
            .coefficient_unscaled.parse::<i128>().expect("generated coefficient");
        coefficient.templates[0].legs[0].amount.terms[0].coefficient_unscaled =
            (value + 1).to_string();

        let mut constant = pack.clone();
        let value = constant.templates[0].legs[0].amount.constant_unscaled
            .parse::<i128>().expect("generated constant");
        constant.templates[0].legs[0].amount.constant_unscaled = (value + 1).to_string();

        let mut unit = pack.clone();
        unit.templates[0].legs[0].unit_id = "unit-b".to_string();

        let mut layer = pack;
        layer.templates[0].legs[0].layer = "pending".to_string();

        for (name, mutation) in [
            ("coefficient", coefficient),
            ("constant", constant),
            ("unit", unit),
            ("layer", layer),
        ] {
            let oracle_balanced = oracle_symbolically_balanced(&mutation)
                .map_err(|error| TestCaseError::fail(format!("{name} oracle failed: {error:?}")))?;
            prop_assert!(!oracle_balanced, "{name} mutation remained oracle-balanced");
            prop_assert!(!validate_ledger_pack(&mutation).ok, "{name} mutation sealed");
            prop_assert!(has_conservation_diagnostic(&mutation), "{name} mutation lacked a conservation diagnostic");
        }
    }
}

#[test]
fn scaled_negative_multi_parameter_case_matches_brute_force_oracle() {
    let seed = BalancedSeed {
        parameter_scales: [2, 1],
        coefficient_scales: [1, 0],
        precision_gap: 2,
        values: [-3, 4, 2, -2, 1, -3, -4, 3, 2],
    };
    let pack = generated_balanced_pack(&seed);
    assert_eq!(oracle_symbolically_balanced(&pack), Ok(true));
    assert_exhaustive_runtime_matches_oracle(&pack).expect("all bounded assignments must agree");
}

#[test]
fn balanced_symbolic_expression_with_unsafe_bounds_is_rejected_by_both_checkers() {
    let seed = BalancedSeed {
        parameter_scales: [0, 0],
        coefficient_scales: [0, 0],
        precision_gap: 0,
        values: [2, 0, 0, 0, 0, 0, 0, 0, 0],
    };
    let mut pack = generated_balanced_pack(&seed);
    for parameter in &mut pack.templates[0].parameters {
        if parameter.parameter_id == "alpha" {
            parameter.min_unscaled = i128::MAX.to_string();
            parameter.max_unscaled = i128::MAX.to_string();
        }
    }

    assert_eq!(
        oracle_symbolically_balanced(&pack),
        Err(OracleError::Overflow)
    );
    let validation = validate_ledger_pack(&pack);
    assert!(!validation.ok);
    assert!(
        validation
            .diagnostics
            .iter()
            .any(|diagnostic| { diagnostic.code == diagnostic_codes::BOUND_OVERFLOW })
    );
}

#[test]
fn cross_leg_prefix_overflow_is_rejected_by_production_and_independent_oracle() {
    let pack = fixed_pack(
        &PARAMETERS,
        &[
            ("first", &[("alpha", i128::MAX)]),
            ("second", &[("zeta", 1)]),
            ("third", &[("alpha", -i128::MAX)]),
            ("fourth", &[("zeta", -1)]),
        ],
    );
    assert_eq!(
        oracle_symbolically_balanced(&pack),
        Err(OracleError::Overflow)
    );
    let validation = validate_ledger_pack(&pack);
    assert!(!validation.ok);
    assert_eq!(validation.certificates, []);
    assert!(validation.diagnostics.iter().any(|diagnostic| {
        diagnostic.code == diagnostic_codes::BOUND_OVERFLOW
            && diagnostic
                .message
                .contains("runtime partition prefix through leg `second`")
    }));
    assert!(compile_ledger_pack(&pack).is_err());
}
