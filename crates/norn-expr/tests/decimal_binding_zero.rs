use std::collections::BTreeMap;

use norn_expr::{EnvOptions, EvaluationBudget, Expression, Type, Value, ZenTypeEnv};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

#[test]
fn decimal_ledger_amounts_keep_scale_and_sign() -> TestResult {
    let decimal = Type::Decimal {
        scale: 6,
        unit: None,
        currency_source: None,
        per_unit: None,
        rounding: norn_ir::Rounding::Refuse,
    };
    let env = ZenTypeEnv::input_only(
        BTreeMap::from([("amount".to_owned(), decimal)]),
        EnvOptions::default(),
    )?;
    let source = "string(trunc(input.amount, 28)) != string(trunc(trunc(input.amount, 6), 28)) ? '' : \
        (startsWith(string(trunc(input.amount, 28)), '-') ? '-' : '') + \
        (extract(string(trunc(input.amount)) + take((tokens(string(trunc(input.amount, 28)), 'alnum', 2, 29)[1] ?? '') + '000000', 6), '^-?0*([0-9]+)$')[1] ?? '')";
    let expr = compile(source)?;
    let values = (-25_i64..=25).flat_map(|whole| {
        [-1_i64, 0, 1, 100_000, 240_001]
            .map(move |frac| whole.saturating_mul(1_000_000).saturating_add(frac))
    });
    crate::check_oracle(values, |units| -> TestResult {
        let abs = units.unsigned_abs();
        let sign = if units < 0 { "-" } else { "" };
        let base = format!("{sign}{}.{:06}", abs / 1_000_000, abs % 1_000_000);
        for amount in [base.clone(), format!("{base}1")] {
            let expected = if amount == base {
                units.to_string()
            } else {
                String::new()
            };
            let value = Value::Number(amount.parse()?);
            let context = Value::object([("input", Value::object([("amount", value)]))]);
            let attempt = expr.evaluate_admitted_metered(
                &context,
                EvaluationBudget::default(),
                &env,
                &Type::Text { format: None },
            );
            assert_eq!(attempt.result?.value(), &Value::from(expected), "{amount}");
        }
        Ok(())
    })?;
    Ok(())
}

fn compile(source: &str) -> TestResult<Expression> {
    Expression::compile(source).map_err(|err| format!("compile `{source}`: {err:?}").into())
}
