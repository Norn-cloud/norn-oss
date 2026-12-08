//! `E.*` expression builders and `Norn.declassify`, lowered to canonical ZEN
//! expression text: exact literals only, and every division and month shift
//! states its rounding or overflow mode.

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::v2::ty::CoreType;
use serde_json::Value;
use tsrs_ast::{Kind, Node};
use tsrs_core::P;

use super::syntax::{Namespace, Scope, is_dotted_id, is_member_id};
use super::types::{MAX_DECIMAL_SCALE, rounding};
use crate::compiler::types::{CompileError, is_string_literal_like};

const MAX_EXPR_DEPTH: usize = 64;
const BINARY: [(&str, &str); 11] = [
    ("add", "+"),
    ("sub", "-"),
    ("mul", "*"),
    ("eq", "=="),
    ("ne", "!="),
    ("lt", "<"),
    ("le", "<="),
    ("gt", ">"),
    ("ge", ">="),
    ("and", "and"),
    ("or", "or"),
];
const CALLS: [&str; 5] = ["min", "max", "not", "abs", "len"];
const CONSTANTS: [&str; 5] = ["bool", "int", "dec", "text", "date"];

/// The names a rule body may reference.
pub(super) struct Env<'a> {
    pub(super) params: &'a BTreeMap<String, CoreType>,
    pub(super) aliases: &'a BTreeSet<String>,
}

/// Lowers one expression to ZEN text.
pub(super) fn lower(scope: &Scope, env: &Env<'_>, input: P<Node>) -> Result<String, CompileError> {
    expr(scope, env, input, 0)
}

fn expr(
    scope: &Scope,
    env: &Env<'_>,
    input: P<Node>,
    depth: usize,
) -> Result<String, CompileError> {
    let node = scope.deref(input);
    if depth > MAX_EXPR_DEPTH {
        return Err(CompileError::new(
            "NORN-V2-UNBOUNDED",
            "expressions nest deeper than the compiler bound",
            node,
        ));
    }
    if let Some((negative, text)) = Scope::numeric(node) {
        if text.contains(['.', 'e', 'E']) {
            let sign = if negative { "-" } else { "" };
            return Err(CompileError::new(
                "NORN-V2-NUMERIC",
                format!("{sign}{text} is an imprecise binary float; write E.dec(\"{sign}{text}\")"),
                node,
            ));
        }
        return scope.integer(node).map(int_text);
    }
    if is_string_literal_like(node) {
        return Ok(quote(node.text()));
    }
    if node.kind() == Kind::TrueKeyword || node.kind() == Kind::FalseKeyword {
        return scope.boolean(node).map(|value| value.to_string());
    }
    let Some((namespace, name, call)) = scope.builder_call(node) else {
        return Err(CompileError::new(
            "NORN-V2-LITERAL",
            "expected an E.* expression, an exact literal or Norn.declassify(...)",
            node,
        ));
    };
    let args = call.as_call_expression().arguments().nodes();
    let next = depth.saturating_add(1);
    if namespace == Namespace::Norn && name == "declassify" {
        return declassify(scope, env, call, args, next);
    }
    if namespace != Namespace::Expr {
        return Err(CompileError::new(
            "NORN-V2-LITERAL",
            format!("{name} is not an expression builder"),
            call,
        ));
    }
    builder(scope, env, name, call, next)
}

fn builder(
    scope: &Scope,
    env: &Env<'_>,
    name: &str,
    call: P<Node>,
    next: usize,
) -> Result<String, CompileError> {
    let args = call.as_call_expression().arguments().nodes();
    let sub = |arg: P<Node>| expr(scope, env, arg, next);
    if let Some((_, op)) = BINARY.iter().find(|(key, _)| *key == name)
        && let [lhs, rhs] = args
    {
        return Ok(format!("({} {op} {})", sub(*lhs)?, sub(*rhs)?));
    }
    match (name, args) {
        ("param", [param]) => {
            let param_name = scope.string(*param)?;
            if env.params.contains_key(param_name) {
                Ok(param_name.to_owned())
            } else {
                Err(CompileError::new(
                    "NORN-V2-NAME",
                    format!("unknown parameter {param_name:?}; declare it in params"),
                    *param,
                ))
            }
        }
        ("read", [alias, path @ ..]) if !path.is_empty() => read(scope, env, *alias, path),
        ("exists", [alias, path @ ..]) if !path.is_empty() => {
            Ok(format!("({} != null)", read(scope, env, *alias, path)?))
        }
        ("bool", [value]) => scope.boolean(*value).map(|value| value.to_string()),
        ("int", [value]) => scope.integer(*value).map(int_text),
        ("dec", [value]) => {
            let literal = scope.decimal(*value)?;
            Ok(if literal.as_str().starts_with('-') {
                format!("({})", literal.as_str())
            } else {
                literal.as_str().to_owned()
            })
        }
        ("text", [value]) => Ok(quote(scope.string(*value)?)),
        ("date", [value]) => {
            let text = scope.string(*value)?;
            if is_iso_date(text) {
                Ok(format!("date({})", quote(text)))
            } else {
                Err(CompileError::new(
                    "NORN-V2-LITERAL",
                    format!("{text:?} is not a YYYY-MM-DD date"),
                    *value,
                ))
            }
        }
        ("min" | "max", [lhs, rhs]) => Ok(format!("{name}([{}, {}])", sub(*lhs)?, sub(*rhs)?)),
        ("neg", [value]) => Ok(format!("(-{})", sub(*value)?)),
        ("isSome", [value]) => Ok(format!("({} != null)", sub(*value)?)),
        (call_name, [value]) if CALLS.contains(&call_name) => {
            Ok(format!("{call_name}({})", sub(*value)?))
        }
        ("if", [cond, then, otherwise]) => Ok(format!(
            "({} ? {} : {})",
            sub(*cond)?,
            sub(*then)?,
            sub(*otherwise)?
        )),
        ("div", [num, den, spec]) => {
            let spec_record = scope.record(*spec, &["scale", "rounding"], &[])?;
            let Some(mode) = spec_record.get("rounding") else {
                return Err(missing_rounding(*spec));
            };
            rounding(scope, mode)?;
            let scale_node = spec_record.require("scale")?;
            let scale: u8 = scope.unsigned(scale_node)?;
            if scale > MAX_DECIMAL_SCALE {
                return Err(CompileError::new(
                    "NORN-V2-NUMERIC",
                    format!("scale {scale} exceeds {MAX_DECIMAL_SCALE}"),
                    scale_node,
                ));
            }
            Ok(format!(
                "divRound({}, {}, {scale}, {})",
                sub(*num)?,
                sub(*den)?,
                quote(scope.string(mode)?)
            ))
        }
        ("div", [_, _]) => Err(missing_rounding(call)),
        ("dateAddMonths", [date, months, mode]) => {
            let mode_name = scope.string(*mode)?;
            if mode_name != "clamp" && mode_name != "reject" {
                return Err(missing_overflow_mode(*mode));
            }
            Ok(format!(
                "dateAddMonths({}, {}, {})",
                sub(*date)?,
                sub(*months)?,
                quote(mode_name)
            ))
        }
        ("dateAddMonths", [_, _]) => Err(missing_overflow_mode(call)),
        _ => Err(CompileError::new(
            "NORN-V2-LITERAL",
            format!(
                "E.{name} with {} arguments is not a v2 expression",
                args.len()
            ),
            call,
        )),
    }
}

fn read(
    scope: &Scope,
    env: &Env<'_>,
    alias: P<Node>,
    path: &[P<Node>],
) -> Result<String, CompileError> {
    let alias_name = scope.string(alias)?;
    if !env.aliases.contains(alias_name) {
        return Err(CompileError::new(
            "NORN-V2-NAME",
            format!("unknown slice alias {alias_name:?}; declare it in slice"),
            alias,
        ));
    }
    let mut out = format!("slice.{alias_name}");
    for &segment in path {
        let id = scope.string(segment)?;
        if !is_member_id(id) {
            return Err(CompileError::new(
                "NORN-V2-NAME",
                format!("{id:?} is not a link or property id"),
                segment,
            ));
        }
        out.push('.');
        out.push_str(id);
    }
    Ok(out)
}

fn declassify(
    scope: &Scope,
    env: &Env<'_>,
    call: P<Node>,
    args: &[P<Node>],
    depth: usize,
) -> Result<String, CompileError> {
    let [value, marking, purpose] = args else {
        return Err(CompileError::new(
            "NORN-V2-DECLASSIFY",
            "Norn.declassify(value, marking, purpose) takes exactly three arguments",
            call,
        ));
    };
    if is_constant(scope, *value) {
        return Err(CompileError::new(
            "NORN-V2-DECLASSIFY",
            "declassifying a constant releases nothing; declassify a parameter or a read",
            *value,
        ));
    }
    let marking_id = scope.string(*marking)?;
    if !is_dotted_id(marking_id, 1) {
        return Err(CompileError::new(
            "NORN-V2-DECLASSIFY",
            format!("{marking_id:?} is not a marking id"),
            *marking,
        ));
    }
    let purpose_id = scope.string(*purpose)?;
    if !is_member_id(purpose_id) {
        return Err(CompileError::new(
            "NORN-V2-DECLASSIFY",
            format!("{purpose_id:?} is not a snake_case purpose"),
            *purpose,
        ));
    }
    Ok(format!(
        "declassify({}, {}, {})",
        expr(scope, env, *value, depth)?,
        quote(marking_id),
        quote(purpose_id)
    ))
}

fn is_constant(scope: &Scope, input: P<Node>) -> bool {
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

fn missing_rounding(node: P<Node>) -> CompileError {
    CompileError::new(
        "NORN-V2-ROUNDING",
        "a division states its result: E.div(num, den, { scale, rounding })",
        node,
    )
}

fn missing_overflow_mode(node: P<Node>) -> CompileError {
    CompileError::new(
        "NORN-V2-OVERFLOW-MODE",
        "E.dateAddMonths(date, months, mode) needs mode \"clamp\" or \"reject\" for days the target month lacks",
        node,
    )
}

pub(super) fn int_text(value: i64) -> String {
    if value < 0 {
        format!("({value})")
    } else {
        value.to_string()
    }
}

pub(super) fn quote(text: &str) -> String {
    Value::String(text.to_owned()).to_string()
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
