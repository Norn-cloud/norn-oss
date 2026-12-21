#![allow(clippy::arithmetic_side_effects, reason = "fixtures")]
#![allow(clippy::expect_used, reason = "fixtures")]
#![allow(clippy::indexing_slicing, clippy::pedantic, reason = "fixtures")]
#![deny(
    clippy::match_wildcard_for_single_variants,
    clippy::format_collect,
    clippy::format_push_string,
    clippy::inefficient_to_string,
    clippy::large_types_passed_by_value,
    clippy::needless_pass_by_value,
    clippy::large_futures
)]
use super::quantity_ledger::{account, fixed_pack, layer, ontology_pin, parameter};
use norn_checker::quantity_ledger::{
    compile_ledger_pack, diagnostic_codes, evaluate_ledger_template, validate_ledger_pack,
};
use norn_ir::quantity_ledger::{
    LEDGER_PACK_IR_VERSION, LedgerLegIr, LedgerPackIr, LedgerParameterIr, LedgerParameterValue,
    LedgerTemplateIr, LedgerUnitIr, LinearAmountIr, LinearTermIr,
};
use norn_testkit::hegel::generators::{self as gs, Generator as _};
use std::collections::BTreeMap;
const PARAMETERS: [&str; 2] = ["alpha", "zeta"];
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
fn generated_balanced_pack(tc: &norn_testkit::hegel::TestCase) -> LedgerPackIr {
    let scale = |max: u8| gs::integers::<u8>().max_value(max);
    let parameter_scales = [tc.draw(scale(2)), tc.draw(scale(2))];
    let coefficient_scales = [tc.draw(scale(1)), tc.draw(scale(1))];
    let precision_gap = tc.draw(scale(2));
    let values = tc.draw(
        gs::arrays::<_, i16, 9>(crate::checker_fixture::ints::<i16>(-4, 4))
            .filter(|values: &[i16; 9]| values[0] != 0),
    );

    let [alpha, zeta] = parameter_scales;
    let [coeff_alpha, coeff_zeta] = coefficient_scales;
    let result_scale = (alpha + coeff_alpha).max(zeta + coeff_zeta);
    let precision = result_scale + precision_gap;
    let [a, b, c, d, x, y, e, f, z] = values.map(i128::from);
    let legs = [
        ("a-one", "unit-a", "posted", [x, a, b]),
        ("a-two", "unit-a", "posted", [y, c, d]),
        ("a-balance", "unit-a", "posted", [-x - y, -a - c, -b - d]),
        ("b-one", "unit-b", "pending", [z, e, f]),
        ("b-balance", "unit-b", "pending", [-z, -e, -f]),
    ]
    .into_iter()
    .map(|(id, unit, layer, amounts)| {
        leg(id, unit, layer, amounts, coefficient_scales, result_scale)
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
            .map(|leg| account(&leg.account_id, [leg.unit_id.clone()]))
            .collect(),
        layers: ["posted", "pending"].map(layer).into(),
        templates: vec![LedgerTemplateIr {
            template_id: "generated-move".into(),
            parameters: vec![
                parameter("zeta", zeta, "-2", "2"),
                parameter("alpha", alpha, "-2", "2"),
            ],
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
fn assert_exhaustive_runtime_matches_oracle(pack: &LedgerPackIr) {
    let compiled = compile_ledger_pack(pack).expect("property fixture");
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
                .expect("property fixture");
            let legs = &pack.templates[0].legs;
            assert_eq!(actual.legs.len(), legs.len());
            let mut residuals = BTreeMap::<_, i128>::new();
            for (expected, actual) in legs.iter().zip(actual.legs) {
                let precision = precision(pack, expected).expect("unit");
                let affine = normalization(expected, precision, scales).expect("normalization");
                let amount = evaluate(affine, [alpha, zeta]).expect("oracle amount");
                assert_eq!(actual.leg_id, expected.leg_id);
                assert_eq!(actual.account_id, expected.account_id);
                assert_eq!(actual.unit_id, expected.unit_id);
                assert_eq!(actual.layer, expected.layer);
                assert_eq!(actual.unit_precision, precision);
                assert_eq!(
                    decimal(&actual.amount_unscaled),
                    Ok(amount),
                    "alpha={alpha}, zeta={zeta}"
                );
                let sum = residuals
                    .entry((&expected.unit_id, &expected.layer))
                    .or_default();
                *sum = sum.checked_add(amount).expect("oracle residual overflow");
            }
            assert!(residuals.values().all(|&sum| sum == 0), "{residuals:?}");
        }
    }
}
#[test]
fn generated_balanced_packs_match_independent_oracle() {
    crate::checker_fixture::hegel(64, |tc| {
        let pack = generated_balanced_pack(&tc);
        let oracle_balanced = oracle_symbolically_balanced(&pack).expect("property fixture");
        assert!(oracle_balanced);
        let validation = validate_ledger_pack(&pack);
        assert!(validation.ok, "{:#?}", validation.diagnostics);
        assert_eq!(validation.certificates.len(), 2);
        assert_exhaustive_runtime_matches_oracle(&pack);
    });
}
#[test]
fn coefficient_constant_unit_and_layer_mutations_fail_closed() {
    crate::checker_fixture::hegel(64, |tc| {
        let pack = generated_balanced_pack(&tc);
        let increment = |value: &mut String| {
            *value = (decimal(value).expect("generated integer") + 1).to_string()
        };
        for name in ["coefficient", "constant", "unit", "layer"] {
            let mut mutation = pack.clone();
            let leg = &mut mutation.templates[0].legs[0];
            match name {
                "coefficient" => increment(&mut leg.amount.terms[0].coefficient_unscaled),
                "constant" => increment(&mut leg.amount.constant_unscaled),
                "unit" => leg.unit_id = "unit-b".into(),
                _ => leg.layer = "pending".into(),
            }
            let oracle_balanced =
                oracle_symbolically_balanced(&mutation).expect("property fixture");
            assert!(!oracle_balanced, "{name} mutation remained oracle-balanced");
            let validation = validate_ledger_pack(&mutation);
            assert!(!validation.ok, "{name} mutation sealed");
            assert!(
                validation
                    .diagnostics
                    .iter()
                    .any(|d| d.code == diagnostic_codes::UNBALANCED_COEFFICIENT
                        || d.code == diagnostic_codes::UNBALANCED_CONSTANT),
                "{name} mutation lacked a conservation diagnostic"
            );
        }
    });
}
#[test]
fn admitting_a_ledger_requires_every_leg_and_partition_prefix_to_fit() {
    let overflow = |pack: &LedgerPackIr, context: &str| {
        assert_eq!(
            oracle_symbolically_balanced(pack),
            Err(OracleError::Overflow)
        );
        let validation = validate_ledger_pack(pack);
        assert!(!validation.ok);
        assert!(validation.certificates.is_empty());
        assert!(
            validation
                .diagnostics
                .iter()
                .any(|d| d.code == diagnostic_codes::BOUND_OVERFLOW && d.message.contains(context)),
            "{:?}",
            validation.diagnostics
        );
        assert!(compile_ledger_pack(pack).is_err());
        assert!(norn_checker::quantity_ledger::seal_ledger_pack(pack).is_err());
    };
    for (coefficient, endpoint) in [(2, i128::MAX), (-1, i128::MIN)] {
        let mut pack = fixed_pack(
            &PARAMETERS,
            &[
                ("first", &[("alpha", coefficient)]),
                ("second", &[("alpha", -coefficient)]),
            ],
        );
        let alpha = &mut pack.templates[0].parameters[0];
        alpha.min_unscaled = endpoint.min(0).to_string();
        alpha.max_unscaled = endpoint.max(0).to_string();
        overflow(&pack, "leg `first` amount");
    }
    let mut subtotal = fixed_pack(
        &PARAMETERS,
        &[
            ("first", &[("zeta", -1), ("alpha", i128::MAX)]),
            ("second", &[("zeta", 1), ("alpha", -i128::MAX)]),
        ],
    );
    subtotal.templates[0].legs[0].amount.constant_unscaled = "1".into();
    subtotal.templates[0].legs[1].amount.constant_unscaled = "-1".into();
    overflow(&subtotal, "leg `first` amount");
    for (large, step) in [(i128::MAX, 1), (-i128::MAX, -2)] {
        overflow(
            &fixed_pack(
                &PARAMETERS,
                &[
                    ("first", &[("alpha", large)]),
                    ("second", &[("zeta", step)]),
                    ("third", &[("alpha", -large)]),
                    ("fourth", &[("zeta", -step)]),
                ],
            ),
            "runtime partition prefix through leg `second`",
        );
    }
}

#[test]
fn exact_runtime_limits_and_correlated_cancellation_still_admit() {
    for (large, step) in [(i128::MAX - 1, 1), (-i128::MAX, -1), (i128::MAX, 0)] {
        let mut pack = fixed_pack(
            &PARAMETERS,
            &[
                ("first", &[("alpha", large)]),
                ("second", &[("zeta", step)]),
                ("third", &[("alpha", -large)]),
                ("fourth", &[("zeta", -step)]),
            ],
        );
        pack.templates[0].parameters[0].min_unscaled = "0".into();
        assert_eq!(oracle_symbolically_balanced(&pack), Ok(true));
        let compiled = compile_ledger_pack(&pack).expect("exact prefix fits");
        for x in ["0", "1"] {
            let inputs = [("alpha", x), ("zeta", "1")].map(|(key, value)| LedgerParameterValue {
                parameter_id: key.into(),
                scale: 0,
                unscaled: value.into(),
            });
            let receipt =
                evaluate_ledger_template(&compiled, "move", &inputs).expect("prefix is bounded");
            assert_eq!(receipt.legs.len(), 4);
        }
    }
}

#[test]
fn prefix_checks_use_completed_amounts_and_preserve_correlated_extrema() {
    for large in [i128::MAX, -i128::MAX] {
        let mut pack = fixed_pack(
            &PARAMETERS,
            &[
                ("first", &[("alpha", large)]),
                ("second", &[("zeta", -large)]),
                ("third", &[("alpha", -large)]),
                ("fourth", &[("zeta", large)]),
            ],
        );
        pack.templates[0].legs[1].amount.constant_unscaled = large.to_string();
        pack.templates[0].legs[3].amount.constant_unscaled = (-large).to_string();
        assert!(validate_ledger_pack(&pack).ok);
        assert!(norn_checker::quantity_ledger::seal_ledger_pack(&pack).is_ok());
        let compiled = compile_ledger_pack(&pack).expect("completed leg amounts fit");
        let inputs = PARAMETERS.map(|id| LedgerParameterValue {
            parameter_id: id.into(),
            scale: 0,
            unscaled: "1".into(),
        });
        let receipt = evaluate_ledger_template(&compiled, "move", &inputs).expect("safe prefixes");
        let amounts: Vec<_> = receipt
            .legs
            .iter()
            .map(|l| decimal(&l.amount_unscaled).expect("leg"))
            .collect();
        assert_eq!(amounts, [large, 0, -large, 0]);

        pack.templates[0].parameters[1].min_unscaled = "0".into();
        let validation = validate_ledger_pack(&pack);
        assert!(!validation.ok);
        assert!(validation.certificates.is_empty());
        assert!(
            validation
                .diagnostics
                .iter()
                .any(|d| d.code == diagnostic_codes::BOUND_OVERFLOW
                    && d.message.contains("prefix through leg `second`"))
        );
        assert!(compile_ledger_pack(&pack).is_err());
        assert!(norn_checker::quantity_ledger::seal_ledger_pack(&pack).is_err());
    }
    let mut pack = fixed_pack(
        &["alpha"],
        &[("first", &[("alpha", 1)]), ("second", &[("alpha", -1)])],
    );
    let alpha = &mut pack.templates[0].parameters[0];
    alpha.min_unscaled = (-i128::MAX).to_string();
    alpha.max_unscaled = i128::MAX.to_string();
    let compiled =
        compile_ledger_pack(&pack).expect("opposite amounts cancel across the entire range");
    for value in [-i128::MAX, 0, i128::MAX] {
        let input = LedgerParameterValue {
            parameter_id: "alpha".into(),
            scale: 0,
            unscaled: value.to_string(),
        };
        let result = evaluate_ledger_template(&compiled, "move", &[input]).expect("bounded");
        assert_eq!(result.legs[0].amount_unscaled, value.to_string());
        assert_eq!(result.legs[1].amount_unscaled, (-value).to_string());
    }
}

#[test]
fn unsafe_parameter_bounds_that_overflow_the_oracle_are_refused() {
    crate::checker_fixture::hegel(64, |tc| {
        let mut pack = generated_balanced_pack(&tc);
        for parameter in &mut pack.templates[0].parameters {
            if parameter.parameter_id == "alpha" {
                parameter.min_unscaled = i128::MAX.to_string();
                parameter.max_unscaled = i128::MAX.to_string();
            }
        }
        if oracle_symbolically_balanced(&pack) == Err(OracleError::Overflow) {
            let validation = validate_ledger_pack(&pack);
            assert!(!validation.ok);
            assert!(
                validation
                    .diagnostics
                    .iter()
                    .any(|diagnostic| diagnostic.code == diagnostic_codes::BOUND_OVERFLOW)
            );
        }
    });
}
#[test]
fn cross_leg_prefix_overflow_is_rejected_by_production_and_independent_oracle() {
    crate::checker_fixture::hegel(64, |tc| {
        let slack = tc.draw(crate::checker_fixture::ints::<i128>(0, 1_000));
        let past = tc.draw(crate::checker_fixture::ints::<i128>(1, 1_000_000));
        let big = i128::MAX - slack;
        let step = slack + past;
        let pack = fixed_pack(
            &PARAMETERS,
            &[
                ("first", &[("alpha", big)]),
                ("second", &[("zeta", step)]),
                ("third", &[("alpha", -big)]),
                ("fourth", &[("zeta", -step)]),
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
    });
}
