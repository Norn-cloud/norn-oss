#![doc = " `P.*` match patterns and bare literals lowered to [`Pat`], typed by the"]
#![doc = " scrutinee column they test."]

use std::collections::BTreeSet;

use norn_ir::DecimalLiteral;
use norn_ir::v2::matching::Pat;
use norn_ir::v2::ty::{CoreType, IntRange};
use tsrs_ast::{Kind, Node};
use tsrs_core::P;

use super::syntax::{Namespace, Scope, decimal_scale};
use crate::compiler::types::{CompileError, is_string_literal_like};

const MAX_PATTERN_DEPTH: usize = 8;

#[doc = " Lowers one pattern for a column of type `column`."]
pub(super) fn pattern(
    scope: &Scope,
    input: P<Node>,
    column: &CoreType,
    depth: usize,
) -> Result<Pat, CompileError> {
    let node = scope.deref(input);
    if depth > MAX_PATTERN_DEPTH {
        return Err(CompileError::new(
            "NORN-V2-UNBOUNDED",
            "patterns nest deeper than the compiler bound",
            node,
        ));
    }
    let Some((Namespace::Pat, name, call)) = scope.builder_call(node) else {
        return literal(scope, node, column);
    };
    let args = call.as_call_expression().arguments().nodes();
    match (name, args) {
        ("any", []) => Ok(Pat::Wild),
        ("none", []) => Ok(Pat::None),
        ("some", [inner]) => {
            let CoreType::Option { inner: ty } = column else {
                return Err(mismatch(call, "P.some", column));
            };
            Ok(Pat::Some {
                inner: Box::new(pattern(scope, *inner, ty, depth.saturating_add(1))?),
            })
        }
        ("is", [value]) => literal(scope, *value, column),
        ("range", [lo, hi]) => range(scope, call, *lo, *hi, column),
        ("oneOf", values) if !values.is_empty() => {
            let mut set = BTreeSet::new();
            for &value in values {
                set.insert(scope.string(value)?.to_owned());
            }
            match column {
                CoreType::Enum { values: declared } => {
                    member_of(call, &set, declared)?;
                    Ok(Pat::EnumIn { values: set })
                }
                CoreType::Text { .. } => Ok(Pat::TextIn { values: set }),
                CoreType::Bool
                | CoreType::Int(_)
                | CoreType::Decimal(_)
                | CoreType::Quantity(_)
                | CoreType::Currency
                | CoreType::Instant
                | CoreType::Date
                | CoreType::Duration
                | CoreType::Option { .. }
                | CoreType::List { .. }
                | CoreType::Record { .. }
                | CoreType::JsonExt => Err(mismatch(call, "P.oneOf", column)),
            }
        }
        _ => Err(CompileError::new(
            "NORN-V2-MATCH",
            format!(
                "P.{name} with {} arguments is not a pattern; use P.any, P.none, P.some, P.is, P.oneOf or P.range",
                args.len()
            ),
            call,
        )),
    }
}

fn literal(scope: &Scope, input: P<Node>, column: &CoreType) -> Result<Pat, CompileError> {
    let node = scope.deref(input);
    if node.kind() == Kind::TrueKeyword || node.kind() == Kind::FalseKeyword {
        if !matches!(column, CoreType::Bool | CoreType::JsonExt) {
            return Err(mismatch(node, "a boolean pattern", column));
        }
        return Ok(Pat::Bool {
            value: scope.boolean(node)?,
        });
    }
    if Scope::numeric(node).is_some() {
        if !matches!(column, CoreType::Int(_) | CoreType::JsonExt) {
            return Err(mismatch(node, "an integer pattern", column));
        }
        let value = scope.integer(node)?;
        return Ok(Pat::IntRange(IntRange {
            lo: value,
            hi: value,
        }));
    }
    if !is_string_literal_like(node) {
        return Err(CompileError::new(
            "NORN-V2-MATCH",
            "a pattern is a P.* call or an exact literal",
            node,
        ));
    }
    let text = node.text().to_owned();
    match column {
        CoreType::Enum { values } => {
            let set = BTreeSet::from([text]);
            member_of(node, &set, values)?;
            Ok(Pat::EnumIn { values: set })
        }
        CoreType::Text { .. } => Ok(Pat::TextIn {
            values: BTreeSet::from([text]),
        }),
        CoreType::Decimal(_) | CoreType::Quantity(_) => range(scope, node, node, node, column),
        CoreType::Bool
        | CoreType::Int(_)
        | CoreType::Currency
        | CoreType::Instant
        | CoreType::Date
        | CoreType::Duration
        | CoreType::Option { .. }
        | CoreType::List { .. }
        | CoreType::Record { .. }
        | CoreType::JsonExt => Err(mismatch(node, "a string pattern", column)),
    }
}

fn range(
    scope: &Scope,
    at: P<Node>,
    lo: P<Node>,
    hi: P<Node>,
    column: &CoreType,
) -> Result<Pat, CompileError> {
    let scale = match column {
        CoreType::Int(_) => {
            return Ok(Pat::IntRange(IntRange {
                lo: scope.integer(lo)?,
                hi: scope.integer(hi)?,
            }));
        }
        CoreType::Decimal(dec) => dec.scale,
        CoreType::Quantity(quantity) => quantity.amount.scale,
        CoreType::Bool
        | CoreType::Currency
        | CoreType::Text { .. }
        | CoreType::Enum { .. }
        | CoreType::Instant
        | CoreType::Date
        | CoreType::Duration
        | CoreType::Option { .. }
        | CoreType::List { .. }
        | CoreType::Record { .. }
        | CoreType::JsonExt => return Err(mismatch(at, "P.range", column)),
    };
    Ok(Pat::DecInterval {
        scale,
        lo: padded(scope, lo, scale)?,
        hi: padded(scope, hi, scale)?,
    })
}

#[doc = " An exact decimal bound written at exactly `scale` fraction digits."]
fn padded(scope: &Scope, node: P<Node>, scale: u8) -> Result<DecimalLiteral, CompileError> {
    let literal = scope.decimal(node)?;
    let text = literal.as_str();
    let Some(missing) = usize::from(scale).checked_sub(decimal_scale(text)) else {
        return Err(CompileError::new(
            "NORN-V2-NUMERIC",
            format!("{text} has more fraction digits than the scrutinee's scale {scale}"),
            node,
        ));
    };
    let point = if missing > 0 && !text.contains('.') {
        "."
    } else {
        ""
    };
    Ok(DecimalLiteral(format!(
        "{text}{point}{}",
        "0".repeat(missing)
    )))
}

#[doc = " Every pattern value is one of the scrutinee's declared enum values."]
fn member_of(
    node: P<Node>,
    values: &BTreeSet<String>,
    declared: &BTreeSet<String>,
) -> Result<(), CompileError> {
    match values.difference(declared).next() {
        Some(unknown) => Err(CompileError::new(
            "NORN-V2-MATCH",
            format!("{unknown:?} is not a value of the scrutinee's enum"),
            node,
        )),
        None => Ok(()),
    }
}

fn mismatch(node: P<Node>, what: &str, column: &CoreType) -> CompileError {
    let kind = serde_json::to_value(column)
        .ok()
        .and_then(|value| {
            value
                .get("kind")
                .and_then(|kind| kind.as_str().map(str::to_owned))
        })
        .unwrap_or_default();
    CompileError::new(
        "NORN-V2-MATCH",
        format!("{what} cannot test a {kind} scrutinee"),
        node,
    )
}
