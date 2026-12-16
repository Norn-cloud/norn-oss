#![doc = " Literal and declassification checks shared by Core expression builders."]
use super::syntax::{Namespace, Scope};
use crate::compiler::types::{CompileError, is_string_literal_like};
use tsrs_ast::{Kind, Node};
use tsrs_core::P;
const MAX_EXPR_DEPTH: usize = 64;
const CONSTANTS: [&str; 5] = ["bool", "int", "dec", "text", "date"];

pub(super) fn is_constant(scope: &Scope, input: P<Node>) -> bool {
    is_constant_depth(scope, input, 0)
}

fn is_constant_depth(scope: &Scope, input: P<Node>, depth: usize) -> bool {
    if depth > MAX_EXPR_DEPTH {
        return false;
    }
    let node = scope.deref(input);
    if Scope::numeric(node).is_some()
        || is_string_literal_like(node)
        || node.kind() == Kind::TrueKeyword
        || node.kind() == Kind::FalseKeyword
    {
        return true;
    }
    let Some((namespace, name, call)) = scope.builder_call(node) else {
        return false;
    };
    if namespace == Namespace::Expr && CONSTANTS.contains(&name) {
        return true;
    }
    if namespace == Namespace::Expr && matches!(name, "param" | "read" | "exists") {
        return false;
    }
    if namespace == Namespace::Norn && name == "declassify" {
        return false;
    }
    let next = depth.saturating_add(1);
    call.as_call_expression()
        .arguments()
        .nodes()
        .iter()
        .all(|&arg| is_constant_depth(scope, arg, next))
}

pub(super) fn missing_overflow_mode(node: P<Node>) -> CompileError {
    CompileError::new(
        "NORN-V2-OVERFLOW-MODE",
        "E.dateAddMonths(date, months, mode) needs mode \"clamp\" or \"reject\" for days the target month lacks",
        node,
    )
}

pub(super) fn is_iso_date(text: &str) -> bool {
    let digits = |range: std::ops::Range<usize>| {
        text.get(range)
            .filter(|part| part.bytes().all(|b| b.is_ascii_digit()))
            .and_then(|part| part.parse::<u16>().ok())
    };
    if text.len() != 10 || text.get(4..5) != Some("-") || text.get(7..8) != Some("-") {
        return false;
    }
    let (Some(year), Some(month), Some(day)) = (digits(0..4), digits(5..7), digits(8..10)) else {
        return false;
    };
    let leap = (year % 4 == 0 && year % 100 != 0) || year % 400 == 0;
    let max_day = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if leap {
                29
            } else {
                28
            }
        }
        _ => return false,
    };
    (1..=max_day).contains(&day)
}
