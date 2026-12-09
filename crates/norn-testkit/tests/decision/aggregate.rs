//! Exact aggregate folds: order independence, the final range check, and
//! non-numeric members.

use norn_expr::decision::{AggregateError, fold_aggregate};
use norn_ir::runtime::Decimal;
use norn_ir::{AggregateFunction, RuntimeObject, RuntimeValue};

#[test]
fn fold_aggregate_preserves_exactness_and_checks_the_final_range() {
    let property = norn_ir::PropertyId("amount".into());
    let function = AggregateFunction::Sum { property };
    let sum = |members: &[RuntimeObject]| fold_aggregate(&function, members);
    let number = |text| RuntimeValue::Number(Decimal::parse(text).expect("decimal"));
    let member = |value| RuntimeObject::from([("amount".into(), value)]);
    let amount = |text| member(number(text));

    let max = "79228162514264337593543950335";
    let mut terms = [max, "1", "-1"];
    for _ in 0..terms.len() {
        let [a, b, c] = terms;
        for order in [terms, [a, c, b]] {
            assert_eq!(sum(&order.map(amount)), Ok(number(max)), "{order:?}");
        }
        terms.rotate_left(1);
    }
    let overflow = sum(&[max, "1"].map(amount));
    assert!(matches!(overflow, Err(AggregateError::Overflow { .. })));

    let members = ["0.1", "0.2", "10.25"].map(amount);
    assert_eq!(sum(&members), Ok(number("10.55")));
    assert_eq!(sum(&[]), Ok(RuntimeValue::Number(Decimal::ZERO)));
    let count = fold_aggregate(&AggregateFunction::Count {}, &members).expect("count");
    assert_eq!(count, number("3"));

    let text = member(RuntimeValue::String("1".into()));
    let error = Err(AggregateError::NotNumeric {
        index: 0,
        property: "amount".into(),
    });
    for bad in [RuntimeObject::new(), text] {
        assert_eq!(sum(&[bad]), error);
    }
}
