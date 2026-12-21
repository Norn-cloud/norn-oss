use super::super::super::customization::{check_report, replace_once};
use super::super::Result;
use super::{
    ExpectedPreservation, Spec, assert_partial, assert_proved, base_spec, resource_source,
};

const OPTIONAL_CURRENCY: &str = r#"currency: T.option(T.named("core.code", T.currency()))"#;
const REQUIRED_CURRENCY: &str = r#"currency: T.named("core.code", T.currency())"#;
const OPTIONAL_TEXT_UNIT: &str =
    r#"unit: T.option(T.named("ucum.unit_code", T.text({ maxBytes: 16 })))"#;
const OPTIONAL_ENUM_UNIT: &str =
    r#"unit: T.option(T.named("ucum.unit_code", T.enum(["g", "kg"])))"#;
const CREATE_INPUT: &str =
    "quantity: Asset.properties.quantity, valuation_method: Asset.properties.valuation_method";
const CREATE_INPUT_WITH_CURRENCY: &str = "quantity: Asset.properties.quantity, currency: Asset.properties.currency, valuation_method: Asset.properties.valuation_method";
const CREATE_UNIT_MEASURE: &str =
    r#"quantity: ctx.input.quantity, unit: "g", currency: null, valuation_method:"#;
const CREATE_CURRENCY_MEASURE: &str =
    "quantity: ctx.input.quantity, unit: null, currency: ctx.input.currency, valuation_method:";

fn required_currency_source(spec: &Spec<'_>) -> String {
    let source = resource_source(spec);
    let source = replace_once(&source, OPTIONAL_CURRENCY, REQUIRED_CURRENCY);
    let source = replace_once(&source, CREATE_INPUT, CREATE_INPUT_WITH_CURRENCY);
    replace_once(&source, CREATE_UNIT_MEASURE, CREATE_CURRENCY_MEASURE)
}

fn optional_enum_unit_source(spec: &Spec<'_>) -> String {
    replace_once(
        &resource_source(spec),
        OPTIONAL_TEXT_UNIT,
        OPTIONAL_ENUM_UNIT,
    )
}

#[test]
fn narrowed_currency_and_enum_unit_prove_direct_and_inherited_resource_laws() -> Result<()> {
    let required_currency = assert_proved(&check_report(&required_currency_source(&base_spec()))?)?;
    let optional_enum_unit = assert_proved(&check_report(&optional_enum_unit_source(&Spec {
        revalue_unit: r#""kg""#,
        revalue_currency: "null",
        ..base_spec()
    }))?)?;
    assert_ne!(required_currency.label, optional_enum_unit.label);
    assert_ne!(
        required_currency.non_negative,
        optional_enum_unit.non_negative
    );
    assert_ne!(
        required_currency.single_measure,
        optional_enum_unit.single_measure
    );
    Ok(())
}

#[test]
fn invalid_measure_writers_on_narrowed_resource_withdraw_only_single_measure() -> Result<()> {
    for source in [
        required_currency_source(&Spec {
            revalue_unit: r#""g""#,
            revalue_currency: r#""USD""#,
            ..base_spec()
        }),
        optional_enum_unit_source(&Spec {
            revalue_unit: r#""kg""#,
            revalue_currency: r#""USD""#,
            ..base_spec()
        }),
        optional_enum_unit_source(&Spec {
            revalue_unit: "null",
            revalue_currency: "null",
            ..base_spec()
        }),
    ] {
        assert_partial(
            &check_report(&source)?,
            ExpectedPreservation {
                label: true,
                non_negative: true,
                single_measure: false,
            },
        )?;
    }
    Ok(())
}
