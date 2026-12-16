#![doc = " `T.*` type builders lowered to refined [`CoreType`]s."]

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::v2::ty::{CoreType, DecimalTy, IntRange};
use norn_ir::{DecimalLiteral, Rounding};
use serde_json::Value;
use tsrs_ast::Node;
use tsrs_core::P;

use super::syntax::{Namespace, Record, Scope, decimal_scale, is_core_identifier};
use crate::compiler::types::CompileError;

const MAX_TYPE_DEPTH: usize = 16;
pub(super) const MAX_DECIMAL_SCALE: u8 = 28;

#[doc = " Lowers one `T.*` call."]
pub(super) fn core_type(scope: &Scope, input: P<Node>) -> Result<CoreType, CompileError> {
    nested(scope, input, 0)
}

fn nested(scope: &Scope, input: P<Node>, depth: usize) -> Result<CoreType, CompileError> {
    let node = scope.deref(input);
    if depth > MAX_TYPE_DEPTH {
        return Err(CompileError::new(
            "NORN-V2-UNBOUNDED",
            "types nest deeper than the compiler bound",
            node,
        ));
    }
    let Some((Namespace::Type, name, call)) = scope.builder_call(node) else {
        return Err(CompileError::new(
            "NORN-V2-LITERAL",
            "expected a T.* type such as T.decimal({ scale, lo, hi })",
            node,
        ));
    };
    let args = call.as_call_expression().arguments().nodes();
    let next = depth.saturating_add(1);
    let ty = match (name, args) {
        ("bool", []) => CoreType::Bool,
        ("currency", []) => CoreType::Currency,
        ("instant", []) => CoreType::Instant,
        ("date", []) => CoreType::Date,
        ("duration", []) => CoreType::Duration,
        ("int", [spec]) => int(scope, *spec)?,
        ("decimal", [spec]) => CoreType::Decimal(Box::new(decimal(scope, *spec)?)),
        ("text", [spec]) => {
            let spec = scope.record(*spec, &["maxBytes"], &["maxBytes"])?;
            CoreType::Text {
                max_bytes: scope.unsigned(spec.require("maxBytes")?)?,
            }
        }
        ("enum", [values]) => enumeration(scope, *values)?,
        ("option", [inner]) => CoreType::Option {
            inner: Box::new(nested(scope, *inner, next)?),
        },
        ("list", [elem, spec]) => {
            let spec = scope.record(*spec, &["maxLen"], &["maxLen"])?;
            CoreType::List {
                elem: Box::new(nested(scope, *elem, next)?),
                max_len: scope.unsigned(spec.require("maxLen")?)?,
            }
        }
        ("record", [members]) => {
            let mut out = BTreeMap::new();
            for (member, value, prop) in scope.entries(*members)? {
                if !is_core_identifier(member) {
                    return Err(CompileError::new(
                        "NORN-V2-NAME",
                        format!("record member {member:?} is not an identifier"),
                        prop,
                    ));
                }
                out.insert(member.to_owned(), nested(scope, value, next)?);
            }
            CoreType::Record { members: out }
        }
        _ => {
            return Err(CompileError::new(
                "NORN-V2-LITERAL",
                format!("T.{name} with {} arguments is not a v2 type", args.len()),
                call,
            ));
        }
    };
    Ok(ty)
}

fn int(scope: &Scope, spec: P<Node>) -> Result<CoreType, CompileError> {
    let record = scope.record(spec, &["lo", "hi"], &["lo", "hi"])?;
    let lo = scope.integer(record.require("lo")?)?;
    let hi = scope.integer(record.require("hi")?)?;
    if lo > hi {
        return Err(CompileError::new(
            "NORN-V2-NUMERIC",
            format!("empty integer range {lo}..={hi}"),
            spec,
        ));
    }
    Ok(CoreType::Int(IntRange { lo, hi }))
}

fn decimal(scope: &Scope, spec: P<Node>) -> Result<DecimalTy, CompileError> {
    let record = scope.record(
        spec,
        &["scale", "lo", "hi", "rounding"],
        &["scale", "lo", "hi"],
    )?;
    let scale_node = record.require("scale")?;
    let scale: u8 = scope.unsigned(scale_node)?;
    if scale > MAX_DECIMAL_SCALE {
        return Err(CompileError::new(
            "NORN-V2-NUMERIC",
            format!("scale {scale} exceeds {MAX_DECIMAL_SCALE}"),
            scale_node,
        ));
    }
    let lo = bound(scope, &record, "lo", scale)?;
    let hi = bound(scope, &record, "hi", scale)?;
    if cmp_decimal(lo.as_str(), hi.as_str()).is_gt() {
        return Err(CompileError::new(
            "NORN-V2-NUMERIC",
            format!("empty decimal range {}..={}", lo.as_str(), hi.as_str()),
            spec,
        ));
    }
    let mode = record
        .get("rounding")
        .map(|node| rounding(scope, node))
        .transpose()?;
    Ok(DecimalTy {
        scale,
        lo,
        hi,
        rounding: mode,
    })
}

fn cmp_decimal(lhs: &str, rhs: &str) -> std::cmp::Ordering {
    fn parts(text: &str) -> (bool, &str, &str) {
        let (neg, body) = match text.strip_prefix('-') {
            Some(rest) => (true, rest),
            None => (false, text.strip_prefix('+').unwrap_or(text)),
        };
        let (int_raw, frac_raw) = body.split_once('.').unwrap_or((body, ""));
        let int_part = int_raw.trim_start_matches('0');
        let frac_part = frac_raw.trim_end_matches('0');
        let is_zero = int_part.is_empty() && frac_part.is_empty();
        (neg && !is_zero, int_part, frac_part)
    }
    let (l_neg, l_int, l_frac) = parts(lhs);
    let (r_neg, r_int, r_frac) = parts(rhs);
    match (l_neg, r_neg) {
        (true, false) => std::cmp::Ordering::Less,
        (false, true) => std::cmp::Ordering::Greater,
        (neg, _) => {
            let mag = l_int
                .len()
                .cmp(&r_int.len())
                .then_with(|| l_int.cmp(r_int))
                .then_with(|| l_frac.cmp(r_frac));
            if neg { mag.reverse() } else { mag }
        }
    }
}

fn bound(
    scope: &Scope,
    record: &Record,
    key: &str,
    scale: u8,
) -> Result<DecimalLiteral, CompileError> {
    let node = record.require(key)?;
    let literal = scope.decimal(node)?;
    if decimal_scale(literal.as_str()) > usize::from(scale) {
        return Err(CompileError::new(
            "NORN-V2-NUMERIC",
            format!(
                "{key} {} has more fraction digits than scale {scale}",
                literal.as_str()
            ),
            node,
        ));
    }
    Ok(literal)
}

#[doc = " A rounding mode name (`half_even`, `floor`, ...)."]
pub(super) fn rounding(scope: &Scope, node: P<Node>) -> Result<Rounding, CompileError> {
    let name = scope.string(node)?;
    serde_json::from_value(Value::String(name.to_owned())).map_err(|err| {
        CompileError::new(
            "NORN-V2-ROUNDING",
            format!(
                "unknown rounding {name:?} ({err}); use refuse, toward_zero, half_even, half_away_from_zero or floor"
            ),
            node,
        )
    })
}

fn enumeration(scope: &Scope, values: P<Node>) -> Result<CoreType, CompileError> {
    let mut out = BTreeSet::new();
    for item in scope.list(values)? {
        let value = scope.string(item)?;
        if !out.insert(value.to_owned()) {
            return Err(CompileError::new(
                "NORN-V2-LITERAL",
                format!("duplicate enum value {value:?}"),
                item,
            ));
        }
    }
    if out.is_empty() {
        return Err(CompileError::new(
            "NORN-V2-LITERAL",
            "an enum needs at least one value",
            values,
        ));
    }
    Ok(CoreType::Enum { values: out })
}
