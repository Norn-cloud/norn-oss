#![allow(
    clippy::arithmetic_side_effects,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    clippy::pedantic,
    clippy::unwrap_used,
    missing_docs,
    reason = "focused contract and property tests use assertion-oriented exact arithmetic"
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

use norn_checker::quantity_ledger::lower_ledger_amount_expression;
use norn_ir::quantity_ledger::{
    LEDGER_AMOUNT_EXPRESSION_VERSION, LedgerAmountExpressionIr, LedgerAmountExpressionNode,
    LedgerParameterIr, LinearAmountIr,
};
use norn_testkit::hegel::generators as gs;

fn parameter(parameter_id: &str, scale: u8) -> LedgerParameterIr {
    LedgerParameterIr {
        parameter_id: parameter_id.to_string(),
        scale,
        min_unscaled: "-1000000".to_string(),
        max_unscaled: "1000000".to_string(),
    }
}

fn literal(unscaled: &impl ToString, scale: u8) -> LedgerAmountExpressionNode {
    LedgerAmountExpressionNode::Literal {
        unscaled: unscaled.to_string(),
        scale,
    }
}

fn parameter_node(parameter_id: &str) -> LedgerAmountExpressionNode {
    LedgerAmountExpressionNode::Parameter {
        parameter_id: parameter_id.to_string(),
    }
}

fn source(result_scale: u8, expression: LedgerAmountExpressionNode) -> LedgerAmountExpressionIr {
    LedgerAmountExpressionIr {
        expression_version: LEDGER_AMOUNT_EXPRESSION_VERSION.to_string(),
        result_scale,
        expression,
    }
}

fn evaluate_scale_zero(amount: &LinearAmountIr, x: i128, y: i128) -> i128 {
    let mut result = amount
        .constant_unscaled
        .parse::<i128>()
        .expect("lowered constant is canonical i128");
    for term in &amount.terms {
        let coefficient = term
            .coefficient_unscaled
            .parse::<i128>()
            .expect("lowered coefficient is canonical i128");
        let parameter_value = match term.parameter_id.as_str() {
            "x" => x,
            "y" => y,
            other => panic!("unexpected generated parameter {other}"),
        };
        result += coefficient * parameter_value;
    }
    result
}

#[test]
fn small_affine_programs_lower_to_the_same_exact_value() {
    crate::checker_fixture::hegel(96, |tc| {
        let coefficient_x = tc.draw(gs::integers::<i16>().min_value(-100_i16).max_value(100));
        let coefficient_y = tc.draw(gs::integers::<i16>().min_value(-100_i16).max_value(100));
        let constant = tc.draw(gs::integers::<i16>().min_value(-100_i16).max_value(100));
        let x = tc.draw(gs::integers::<i16>().min_value(-100_i16).max_value(100));
        let y = tc.draw(gs::integers::<i16>().min_value(-100_i16).max_value(100));

        let expression = LedgerAmountExpressionNode::Add {
            left: Box::new(LedgerAmountExpressionNode::Add {
                left: Box::new(LedgerAmountExpressionNode::Multiply {
                    left: Box::new(parameter_node("x")),
                    right: Box::new(literal(&coefficient_x, 0)),
                }),
                right: Box::new(LedgerAmountExpressionNode::Multiply {
                    left: Box::new(literal(&coefficient_y, 0)),
                    right: Box::new(parameter_node("y")),
                }),
            }),
            right: Box::new(literal(&constant, 0)),
        };
        let lowered = lower_ledger_amount_expression(
            &source(0, expression),
            &[parameter("y", 0), parameter("x", 0)],
        )
        .expect("property fixture");

        let expected = i128::from(coefficient_x) * i128::from(x)
            + i128::from(coefficient_y) * i128::from(y)
            + i128::from(constant);
        assert_eq!(
            evaluate_scale_zero(&lowered, i128::from(x), i128::from(y)),
            expected
        );
        assert!(
            lowered
                .terms
                .windows(2)
                .all(|pair| pair[0].parameter_id < pair[1].parameter_id)
        );
    });
}
