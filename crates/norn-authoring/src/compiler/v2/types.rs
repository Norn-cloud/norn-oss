use std::collections::{BTreeMap, BTreeSet};

use norn_ir::v2::ty::{CoreType, DecimalTy, IntRange, QuantityTy};
use norn_ir::{DecimalLiteral, Rounding};
use serde_json::Value;
use tsrs_ast::Node;
use tsrs_core::P;

use super::model::PropertyContract;
use super::syntax::{Namespace, Record, Scope, decimal_scale, is_core_identifier, is_member_id};
use crate::compiler::types::CompileError;

const MAX_TYPE_DEPTH: usize = 16;
pub(super) const MAX_DECIMAL_SCALE: u8 = 28;
pub(super) const NON_BLANK_TEXT_PATTERN: &str =
    r"[^\s\u0085\u00A0\u1680\u2000-\u200A\u2028\u2029\u202F\u205F\u3000]";

pub(super) fn core_type(scope: &Scope, input: P<Node>) -> Result<CoreType, CompileError> {
    nested(scope, input, 0)
}

fn option_member(scope: &Scope, node: P<Node>) -> Option<P<Node>> {
    let (Namespace::Type, "option", call) = scope.builder_call(scope.deref(node))? else {
        return None;
    };
    let [member] = call.as_call_expression().arguments().nodes() else {
        return None;
    };
    Some(scope.deref(*member))
}

pub(super) fn property_type(
    scope: &Scope,
    input: P<Node>,
) -> Result<(PropertyContract, CoreType, bool), CompileError> {
    let mut contract = PropertyContract::default();
    let mut optional = option_member(scope, input);
    let mut node = optional.unwrap_or_else(|| scope.deref(input));
    if let Some((Namespace::Type, "named", call)) = scope.builder_call(node) {
        let [id, spec] = call.as_call_expression().arguments().nodes() else {
            return Err(CompileError::new(
                "NORN-V2-LITERAL",
                "T.named takes a property type name and a bounded T.* type",
                call,
            ));
        };
        let name = scope.string(*id)?;
        if !super::syntax::is_dotted_id(name, 1) {
            return Err(CompileError::new(
                "NORN-V2-NAME",
                "expected a registry property type name",
                *id,
            ));
        }
        contract.named = Some(norn_ir::PropertyTypeName(name.to_owned()));
        node = scope.deref(*spec);
        if optional.is_none()
            && let Some(inner) = option_member(scope, node)
        {
            optional = Some(inner);
            node = inner;
        }
    }
    let mut prose = false;
    let ty = if let Some((Namespace::Type, "decimal", call)) = scope.builder_call(node)
        && let [spec] = call.as_call_expression().arguments().nodes()
    {
        decimal(scope, *spec, Some(&mut contract))?
    } else if let Some((Namespace::Type, "text", call)) = scope.builder_call(node)
        && let [spec] = call.as_call_expression().arguments().nodes()
    {
        text(scope, *spec, Some(&mut contract))?
    } else if let Some((Namespace::Type, "prose", call)) = scope.builder_call(node)
        && let [spec] = call.as_call_expression().arguments().nodes()
        && contract.named.is_none()
    {
        prose = true;
        super::dx_prose::prose_type(scope, *spec)?
    } else if let Some((Namespace::Type, "personal", call)) = scope.builder_call(node)
        && let [spec] = call.as_call_expression().arguments().nodes()
        && contract.named.is_none()
    {
        contract.personal = Some(personal(scope, *spec)?);
        CoreType::Text {
            max_bytes: norn_ir::SEALED_TEXT_MAX_BYTES,
        }
    } else {
        nested(scope, node, usize::from(optional.is_some()))?
    };
    if contract.named.is_some()
        && matches!(
            ty,
            CoreType::List { .. }
                | CoreType::Record { .. }
                | CoreType::Option { .. }
                | CoreType::Duration
                | CoreType::JsonExt
        )
    {
        return Err(CompileError::new(
            "NORN-V2-LITERAL",
            "T.named requires a supported scalar or optional scalar",
            node,
        ));
    }
    let ty = if optional.is_some() {
        CoreType::Option {
            inner: Box::new(ty),
        }
    } else {
        ty
    };
    Ok((contract, ty, prose))
}

fn personal(scope: &Scope, spec: P<Node>) -> Result<norn_ir::PersonalText, CompileError> {
    let record = scope.record(spec, &["maxBytes"], &["maxBytes"])?;
    let node = record.require("maxBytes")?;
    let stated = scope.integer(node)?;
    u32::try_from(stated)
        .ok()
        .filter(|max| (1..=norn_ir::PERSONAL_TEXT_MAX_BYTES).contains(max))
        .map(|max_bytes| norn_ir::PersonalText { max_bytes })
        .ok_or_else(|| {
            CompileError::new(
                "NORN-V2-LITERAL",
                format!(
                    "T.personal holds 1 to {} bytes, not {stated}",
                    norn_ir::PERSONAL_TEXT_MAX_BYTES
                ),
                node,
            )
        })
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
        ("decimal", [spec]) => decimal(scope, *spec, None)?,
        ("text", [spec]) => text(scope, *spec, None)?,
        ("prose", _) => {
            return Err(super::dx_prose::prose_error(
                call,
                "T.prose({ maxBytes }) types a whole object property; use T.text here",
            ));
        }
        ("personal", _) => {
            return Err(CompileError::new(
                "NORN-V2-LITERAL",
                "T.personal({ maxBytes }) types a whole object property; leave it out of an action's input, which takes its type from the property",
                call,
            ));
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

fn text(
    scope: &Scope,
    spec: P<Node>,
    contract: Option<&mut PropertyContract>,
) -> Result<CoreType, CompileError> {
    let record = scope.record(spec, &["maxBytes", "nonBlank"], &["maxBytes"])?;
    let max_bytes = scope.unsigned(record.require("maxBytes")?)?;
    if let Some(flag) = record.get("nonBlank") {
        let Some(contract) = contract else {
            return Err(CompileError::new(
                "NORN-V2-LITERAL",
                "nonBlank is supported on object properties; in action inputs or nested values, refuse blank text with E.len(E.trim(...)) === 0",
                flag,
            ));
        };
        if !scope.boolean(flag)? {
            return Err(CompileError::new(
                "NORN-V2-LITERAL",
                "nonBlank must be true; omit it to allow blank text",
                flag,
            ));
        }
        contract.non_blank = true;
    }
    Ok(CoreType::Text { max_bytes })
}

fn dimension_member(scope: &Scope, node: P<Node>) -> Result<String, CompileError> {
    let name = scope.string(node)?;
    if !is_member_id(name) {
        return Err(CompileError::new(
            "NORN-V2-NAME",
            "expected a currency path member",
            node,
        ));
    }
    Ok(name.to_owned())
}

fn decimal_contract(
    scope: &Scope,
    record: &Record,
    contract: &mut PropertyContract,
) -> Result<(), CompileError> {
    if let Some(node) = record.get("additivity") {
        let kind = scope.record(node, &["kind"], &["kind"])?.require("kind")?;
        contract.additivity = match scope.string(kind)? {
            "additive" => norn_ir::PropertyAdditivity::Additive {},
            "semi_additive" => norn_ir::PropertyAdditivity::SemiAdditive {},
            "non_additive" => norn_ir::PropertyAdditivity::NonAdditive {},
            _ => {
                return Err(CompileError::new(
                    "NORN-V2-LITERAL",
                    "expected additive, semi_additive or non_additive",
                    kind,
                ));
            }
        };
    }
    if let Some(node) = record.get("currencySource") {
        if record.get("unit").is_some() || contract.named.is_some() {
            return Err(CompileError::new(
                "NORN-V2-LITERAL",
                "currencySource requires an inline decimal without a fixed unit",
                node,
            ));
        }
        let source = scope.record(node, &["links", "property"], &["property"])?;
        let links = source
            .get("links")
            .map(|list| scope.list(list))
            .transpose()?
            .unwrap_or_default()
            .into_iter()
            .map(|link| dimension_member(scope, link).map(norn_ir::LinkId))
            .collect::<Result<_, _>>()?;
        let property = norn_ir::PropertyId(dimension_member(scope, source.require("property")?)?);
        contract.currency_source = Some(norn_ir::metric::DimensionPath { links, property });
    }
    Ok(())
}

fn decimal(
    scope: &Scope,
    spec: P<Node>,
    contract: Option<&mut PropertyContract>,
) -> Result<CoreType, CompileError> {
    let allowed: &[&str] = if contract.is_some() {
        &[
            "scale",
            "lo",
            "hi",
            "rounding",
            "unit",
            "additivity",
            "currencySource",
        ]
    } else {
        &["scale", "lo", "hi", "rounding", "unit"]
    };
    let record = scope.record(spec, allowed, &["scale", "lo", "hi"])?;
    if let Some(contract) = contract {
        decimal_contract(scope, &record, contract)?;
    }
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
    let amount = DecimalTy {
        scale,
        lo,
        hi,
        rounding: mode,
    };
    let Some(node) = record.get("unit") else {
        return Ok(CoreType::Decimal(Box::new(amount)));
    };
    let unit = scope.record(node, &["system", "code"], &["system", "code"])?;
    let system = match scope.string(unit.require("system")?)? {
        "ucum" => norn_ir::UnitSystem::Ucum,
        "qudt" => norn_ir::UnitSystem::Qudt,
        _ => {
            return Err(CompileError::new(
                "NORN-V2-LITERAL",
                "expected a ucum or qudt unit",
                node,
            ));
        }
    };
    let code = scope.string(unit.require("code")?)?.to_owned();
    if code.trim().is_empty() {
        return Err(CompileError::new(
            "NORN-V2-LITERAL",
            "expected a nonempty unit code",
            node,
        ));
    }
    let unit = norn_ir::UnitRef { system, code };
    Ok(CoreType::Quantity(Box::new(QuantityTy { amount, unit })))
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
