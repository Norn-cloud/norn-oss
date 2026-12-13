//! PROOF-TRANSITION-1: checker-owned, backend-neutral finite declaration relation.
mod expr;

use super::transition::{
    AssignmentOrigin, Bindings, CreateRelation, Derivation, FiniteInput, Number, Predicate,
    ScalarState,
};
use super::{ApprovedContract, Challenge, ChallengeError, DefinitionSource};
use norn_ir::{ActionRoot, ArtifactKind, LawIR};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

/// One-create, empty-store bounds. Missing fields are explicitly absent inputs.
#[derive(Debug, Clone)]
pub struct Bounds {
    /// Selected admitted action artifact.
    pub action: String,
    /// Inclusive decimal-text input intervals, keyed by declared property ID.
    pub inputs: BTreeMap<String, (String, String)>,
    /// Singleton identity; arbitrary identity predicates are unsupported.
    pub identity: String,
    /// Reproducibility pin, never a sampling limit.
    pub seed: u64,
}
/// Complete generated inventory, including unsupported goals.
#[derive(Debug)]
pub struct Batch {
    /// Fresh checker-owned challenge.
    pub challenge: Challenge,
    /// Exact bounds and declaration interpretation for evidence binding.
    pub bounds: Value,
    /// One result per generated obligation, in challenge order.
    pub goals: Vec<Result<CreateRelation, String>>,
}
impl ApprovedContract {
    /// PROOF-BIND-1: reconstruct admission and challenge before lowering declarations.
    /// Each supported goal returns a closed finite relation; errors remain visible unknowns.
    /// # Errors
    /// Returns the ordinary admission/challenge error, never a solver verdict.
    pub fn finite(
        &self,
        source: &DefinitionSource,
        registry: &BTreeSet<norn_ir::PropertyTypeName>,
        bounds: &Bounds,
    ) -> Result<Batch, ChallengeError> {
        let challenge = self.challenge(source, registry)?;
        let models: BTreeMap<_, _> = at(challenge.body(), "lawStatements")
            .as_array()
            .ok_or(ChallengeError::Closure)?
            .iter()
            .filter_map(|law| at(law, "artifactId").as_str())
            .map(|id| (id.to_owned(), lower(source, registry, bounds, id)))
            .collect();
        let goals = at(challenge.body(), "obligations")
            .as_array()
            .ok_or(ChallengeError::Closure)?
            .iter()
            .map(|goal| {
                let kind = at(at(goal, "goal"), "kind").as_str().unwrap_or("");
                let law = at(goal, "law")
                    .as_u64()
                    .and_then(|i| usize::try_from(i).ok())
                    .and_then(|i| at(challenge.body(), "lawStatements").get(i));
                let writer = at(at(goal, "goal"), "writer")
                    .as_u64()
                    .and_then(|i| usize::try_from(i).ok())
                    .and_then(|i| at(challenge.body(), "writerStatements").get(i));
                let model = law
                    .and_then(|law| at(law, "artifactId").as_str())
                    .and_then(|id| models.get(id));
                match model {
                    Some(Ok(model))
                        if law.is_some_and(|l| {
                            at(l, "artifactId").as_str() == Some(model.law_artifact.as_str())
                        }) && (kind == "initialization"
                            || kind == "non_vacuity"
                            || (kind == "preservation"
                                && writer.is_some_and(|w| {
                                    at(at(w, "identity"), "artifactId").as_str()
                                        == Some(bounds.action.as_str())
                                }))) =>
                    {
                        Ok(model.clone())
                    }
                    Some(Ok(_)) => Err(format!(
                        "unsupported goal {kind}: outside selected one-create pointwise relation"
                    )),
                    Some(Err(reason)) => Err(reason.clone()),
                    None => Err("generated goal has no governing law identity".into()),
                }
            })
            .collect();
        let interpretation = models
            .values()
            .find_map(|model| model.as_ref().ok())
            .map_or(Value::Null, |model| {
                let types: BTreeMap<_, _> = model
                    .state
                    .iter()
                    .map(|field| {
                        (
                            &field.symbol,
                            json!({"property":field.property,"type":field.property_type}),
                        )
                    })
                    .collect();
                json!(types)
            });
        Ok(Batch {
            challenge,
            bounds: json!({"profile":"norn.quint.one-create/1","action":bounds.action,"inputs":bounds.inputs,"identity":bounds.identity,"seed":bounds.seed,"initialStore":"empty","maxObjects":1,"maxSteps":1,"authorization":"pre-authorized; permission policy outside profile","absentInputs":"all non-identity fields not in inputs","interpretation":interpretation}),
            goals,
        })
    }
}
fn at<'a>(value: &'a Value, key: &str) -> &'a Value {
    value.get(key).unwrap_or(&Value::Null)
}
fn text(value: &Value) -> Result<&str, String> {
    value
        .as_str()
        .ok_or_else(|| "unsupported or absent declaration".into())
}
fn demand(ok: bool, reason: &str) -> Result<(), String> {
    if ok { Ok(()) } else { Err(reason.into()) }
}
pub(super) fn scaled(text: &str, scale: u32) -> Result<i64, String> {
    demand(
        scale <= 6 && text.len() <= 64,
        "decimal exceeds exact bounded profile",
    )?;
    norn_ir::RuntimeValue::from_json_text(text).map_err(|_error| "invalid exact decimal")?;
    let (whole, fraction) = text.split_once('.').unwrap_or((text, ""));
    let fraction = fraction.trim_end_matches('0');
    let padding = scale
        .checked_sub(u32::try_from(fraction.len()).map_err(|_error| "decimal scale")?)
        .ok_or("inexact decimal literal")?;
    let zeros = "0".repeat(usize::try_from(padding).map_err(|_error| "decimal scale")?);
    let result = format!("{whole}{fraction}{zeros}")
        .parse::<i64>()
        .map_err(|_error| "bounded decimal overflow")?;
    demand(
        result.unsigned_abs() <= 1_000_000,
        "decimal exceeds bounded arithmetic range",
    )?;
    Ok(result)
}
fn parse_scaled_i128(text: &str, scale: u32) -> Result<i128, String> {
    demand(
        scale <= 6 && text.len() <= 64,
        "decimal bounds exceed exact bounded profile",
    )?;
    let (negative, digits) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text),
    };
    demand(!digits.ends_with('.'), "invalid decimal bound")?;
    let (whole, frac) = digits.split_once('.').unwrap_or((digits, ""));
    demand(
        !whole.is_empty()
            && whole
                .bytes()
                .chain(frac.bytes())
                .all(|byte| byte.is_ascii_digit()),
        "invalid decimal bound",
    )?;
    let frac_len = u32::try_from(frac.len()).map_err(|_error| "decimal scale")?;
    let pad = scale.checked_sub(frac_len).ok_or("inexact decimal bound")?;
    let mut mantissa = 0_i128;
    for byte in whole.bytes().chain(frac.bytes()) {
        let digit = i128::from(byte.checked_sub(b'0').ok_or("invalid decimal bound")?);
        mantissa = mantissa
            .checked_mul(10)
            .and_then(|value| value.checked_add(digit))
            .ok_or("bounded decimal overflow")?;
    }
    let factor = 10_i128.checked_pow(pad).ok_or("decimal scale")?;
    let mantissa = mantissa
        .checked_mul(factor)
        .filter(|value| *value <= norn_core::MAX_MANTISSA)
        .ok_or("bounded decimal overflow")?;
    if negative {
        mantissa
            .checked_neg()
            .ok_or_else(|| "bounded decimal overflow".into())
    } else {
        Ok(mantissa)
    }
}
fn format_scaled_i128(value: i128, scale: u32) -> Result<String, String> {
    demand(
        value.unsigned_abs() <= norn_core::MAX_MANTISSA.unsigned_abs(),
        "bounded decimal overflow",
    )?;
    let digits = value.unsigned_abs().to_string();
    let sign = if value < 0 { "-" } else { "" };
    let width = usize::try_from(scale).map_err(|_error| "decimal scale")?;
    if width == 0 {
        return Ok(format!("{sign}{digits}"));
    }
    let padded = format!("{digits:0>len$}", len = width.saturating_add(1));
    let split = padded.len().checked_sub(width).ok_or("decimal scale")?;
    let (whole, frac) = padded.split_at_checked(split).ok_or("decimal scale")?;
    Ok(format!("{sign}{whole}.{frac}"))
}
fn rescale_bound_i128(value: i128, from: u32, to: u32) -> Result<i128, String> {
    let rescaled = if from <= to {
        let shift = to.checked_sub(from).ok_or("decimal scale")?;
        let factor = 10_i128.checked_pow(shift).ok_or("decimal scale")?;
        value
            .checked_mul(factor)
            .ok_or("bounded decimal overflow")?
    } else {
        let shift = from.checked_sub(to).ok_or("decimal scale")?;
        let factor = 10_i128.checked_pow(shift).ok_or("decimal scale")?;
        demand(
            value.checked_rem(factor) == Some(0),
            "inexact decimal range",
        )?;
        value.checked_div(factor).ok_or("decimal scale")?
    };
    demand(
        rescaled.unsigned_abs() <= norn_core::MAX_MANTISSA.unsigned_abs(),
        "bounded decimal overflow",
    )?;
    Ok(rescaled)
}
fn narrow_program_reads(
    program: &norn_ir::v2::core::CoreProgram,
    intervals: &BTreeMap<String, (i128, i128)>,
    scale: u32,
    unit: Option<&norn_ir::UnitRef>,
) -> Result<norn_ir::v2::core::CoreProgram, String> {
    let mut narrowed = program.clone();
    for binding in &mut narrowed.body.lets {
        let norn_ir::v2::core::Op::Read { path } = &binding.op else {
            continue;
        };
        let &(lo, hi) = intervals
            .get(path.property.as_str())
            .ok_or("missing finite field bounds")?;
        demand(lo <= hi, "invalid finite interval")?;
        if let norn_ir::v2::ty::CoreType::Decimal(dec) = &mut binding.ty
            && unit.is_none()
        {
            narrow_decimal(dec, lo, hi, scale)?;
        } else if let norn_ir::v2::ty::CoreType::Quantity(quantity) = &mut binding.ty
            && Some(&quantity.unit) == unit
        {
            narrow_decimal(&mut quantity.amount, lo, hi, scale)?;
        } else {
            return Err("read field type or unit mismatch".into());
        }
    }
    Ok(narrowed)
}
fn narrow_decimal(
    dec: &mut norn_ir::v2::ty::DecimalTy,
    lo: i128,
    hi: i128,
    scale: u32,
) -> Result<(), String> {
    demand(
        dec.rounding.is_none(),
        "rounded decimal unsupported in exact profile",
    )?;
    demand(u32::from(dec.scale) == scale, "read field scale mismatch")?;
    let ty_lo = parse_scaled_i128(dec.lo.as_str(), scale)?;
    let ty_hi = parse_scaled_i128(dec.hi.as_str(), scale)?;
    demand(
        ty_lo <= lo && hi <= ty_hi,
        "finite bounds exceed declared Core read range",
    )?;
    dec.lo = norn_ir::DecimalLiteral(format_scaled_i128(lo, scale)?);
    dec.hi = norn_ir::DecimalLiteral(format_scaled_i128(hi, scale)?);
    Ok(())
}
fn extract_scaled_range(
    abs: &norn_core::Abs,
    scale: u32,
    expected_unit: Option<&norn_ir::UnitRef>,
) -> Result<Option<(i128, i128)>, String> {
    match abs {
        norn_core::Abs::Bool => Ok(None),
        norn_core::Abs::Int { lo, hi } => {
            demand(
                expected_unit.is_none(),
                "incompatible numeric or unit types",
            )?;
            Ok(Some((
                rescale_bound_i128(i128::from(*lo), 0, scale)?,
                rescale_bound_i128(i128::from(*hi), 0, scale)?,
            )))
        }
        norn_core::Abs::Dec {
            scale: out_scale,
            lo,
            hi,
            unit,
        } => {
            demand(
                unit.as_ref() == expected_unit,
                "incompatible numeric or unit types",
            )?;
            let from = u32::from(*out_scale);
            Ok(Some((
                rescale_bound_i128(*lo, from, scale)?,
                rescale_bound_i128(*hi, from, scale)?,
            )))
        }
        norn_core::Abs::Currency
        | norn_core::Abs::Text { .. }
        | norn_core::Abs::Enum(_)
        | norn_core::Abs::Instant
        | norn_core::Abs::Date { .. }
        | norn_core::Abs::Duration
        | norn_core::Abs::Opt { .. }
        | norn_core::Abs::List { .. }
        | norn_core::Abs::Record(_)
        | norn_core::Abs::Json => Err("unsupported Core type in exact affine lowering".into()),
    }
}
pub(super) fn expression(
    program: &norn_ir::v2::core::CoreProgram,
    fields: &BTreeMap<String, String>,
    scale: u32,
    alias: &str,
) -> Result<String, String> {
    expr::expression(program, fields, scale, alias)
}
fn core_predicate_tokens(
    pred: &crate::lifecycle_guard::Predicate,
    fields: &BTreeMap<String, String>,
    scale: u32,
) -> Result<String, String> {
    use crate::lifecycle_guard::Predicate as P;
    let binary = |lhs: &P, op: &str, rhs: &P, parens: bool| -> Result<String, String> {
        let l = core_predicate_tokens(lhs, fields, scale)?;
        let r = core_predicate_tokens(rhs, fields, scale)?;
        let out = if parens {
            format!("({l}) {op} ({r})")
        } else {
            format!("{l} {op} {r}")
        };
        demand(
            out.len() <= 4096,
            "expanded expression exceeds exact arithmetic budget",
        )?;
        Ok(out)
    };
    match pred {
        P::Bool(true) => Ok("true".to_owned()),
        P::Bool(false) => Ok("false".to_owned()),
        P::Read(path) if path.alias == "self" && path.hops.is_empty() => fields
            .get(path.property.as_str())
            .cloned()
            .ok_or_else(|| "unsupported field read".into()),
        P::Int(value) => Ok(scaled(&value.to_string(), scale)?.to_string()),
        P::Decimal(text) => Ok(scaled(text, scale)?.to_string()),
        P::Add(a, b) => binary(a, "+", b, false),
        P::Sub(a, b) => {
            let l = core_predicate_tokens(a, fields, scale)?;
            let r = core_predicate_tokens(b, fields, scale)?;
            let out = if matches!(b.as_ref(), P::Add(_, _) | P::Sub(_, _)) {
                format!("{l} - ({r})")
            } else {
                format!("{l} - {r}")
            };
            demand(
                out.len() <= 4096,
                "expanded expression exceeds exact arithmetic budget",
            )?;
            Ok(out)
        }
        P::Eq(a, b) => binary(a, "==", b, false),
        P::Ne(a, b) => binary(a, "!=", b, false),
        P::Lt(a, b) => binary(a, "<", b, false),
        P::Le(a, b) => binary(a, "<=", b, false),
        P::Gt(a, b) => binary(a, ">", b, false),
        P::Ge(a, b) => binary(a, ">=", b, false),
        P::And(a, b) => binary(a, "and", b, true),
        P::Or(a, b) => binary(a, "or", b, true),
        P::Not(inner) => Ok(format!(
            "not ({})",
            core_predicate_tokens(inner, fields, scale)?
        )),
        _ => Err("unsupported law Core program construct".into()),
    }
}

fn core_expression(
    program: &norn_ir::v2::core::CoreProgram,
    fields: &BTreeMap<String, String>,
    scale: u32,
) -> Result<String, String> {
    crate::lifecycle_guard::admit(program)?;
    let pred = crate::lifecycle_guard::predicate(program)
        .ok_or("unsupported law Core program construct")?;
    let result = core_predicate_tokens(&pred, fields, scale)?;
    demand(
        result.len() <= 4096,
        "expanded expression exceeds exact arithmetic budget",
    )?;
    Ok(result)
}

#[allow(
    clippy::too_many_lines,
    reason = "one closed lowering profile with explicit refusal at every unsupported declaration"
)]
fn lower(
    source: &DefinitionSource,
    registry: &BTreeSet<norn_ir::PropertyTypeName>,
    bounds: &Bounds,
    law_id: &str,
) -> Result<CreateRelation, String> {
    let pool: Vec<_> = source
        .base
        .iter()
        .chain(&source.artifacts)
        .cloned()
        .collect();
    let selected = pool
        .iter()
        .find(|a| a.artifact_id == bounds.action && a.kind() == ArtifactKind::Action)
        .ok_or("selected action absent")?;
    let action_json =
        serde_json::to_value(selected.payload.to_json_value()).map_err(|_error| "action")?;
    let action: ActionRoot =
        serde_json::from_value(action_json.clone()).map_err(|_error| "action")?;
    demand(
        action.slice.is_empty()
            && action.commands.is_empty()
            && action.synchronous_rule.is_none()
            && action.quantity_effect.is_none()
            && action.create_links.is_empty()
            && action.extensions.is_none()
            && action.access.is_none(),
        "unsupported transitive action effects or reads",
    )?;
    let effect = at(&action_json, "effectProgram");
    demand(
        at(effect, "kind") == "upsert_input_object"
            && at(at(effect, "writeMode"), "kind") == "create_only",
        "only create-only input writers supported",
    )?;
    let subject = text(at(effect, "objectKind"))?;
    let identity = text(at(effect, "objectIdField"))?;
    demand(
        !bounds.identity.is_empty() && bounds.identity.len() <= 128 && bounds.inputs.len() <= 16,
        "bounds exceed profile",
    )?;
    let catalog = crate::EffectiveCatalog::from_artifacts_with_registry(&pool, registry);
    let object = catalog
        .object_type_named(subject)
        .and_then(Result::ok)
        .ok_or("effective object missing")?;
    demand(
        object.properties.len() <= 16
            && !object.links.is_declared()
            && !object.invariants.is_declared()
            && object.keys.iter().all(|key| key.match_policy.is_none())
            && object.lifecycles.is_empty()
            && object.owned_collections.is_empty(),
        "unsupported effective object contract",
    )?;
    let mut fields = BTreeMap::new();
    let mut field_bounds = BTreeMap::new();
    let mut assignments = BTreeMap::new();
    let mut seen_properties = BTreeSet::new();
    let mut choices = Vec::new();
    let mut state = Vec::new();
    let mut origins = BTreeMap::new();
    let mut absent_inputs = Vec::new();
    let mut derivations = Vec::new();
    let mut numeric: Option<(u32, Option<norn_ir::UnitRef>)> = None;
    let schema = at(at(&action_json, "inputSchema"), "properties");
    demand(
        schema
            .as_object()
            .is_some_and(|p| p.len() == object.properties.len()),
        "input/stored property mismatch",
    )?;
    for (index, property) in object.properties.iter().enumerate() {
        let id = property.id.as_str();
        demand(seen_properties.insert(id), "duplicate property id")?;
        demand(
            !property.is_computed()
                && !property.nullable
                && property
                    .constraints
                    .iter()
                    .all(norn_ir::PropertyConstraints::is_empty),
            "unsupported property constraints",
        )?;
        let crate::EffectiveKind::Base(kind) = &property.kind else {
            return Err("unresolved property type".into());
        };
        let declared = serde_json::to_value(kind).map_err(|_error| "property")?;
        if id == identity {
            demand(
                at(&declared, "kind") == "text"
                    && !bounds.inputs.contains_key(id)
                    && at(schema, id) == &json!({"type":"string"}),
                "identity must be singleton text",
            )?;
            object
                .check_stored_property_value(
                    id,
                    &norn_ir::RuntimeValue::String(bounds.identity.clone()),
                )
                .map_err(|_error| "identity outside declaration")?;
            continue;
        }
        let norn_ir::PropertyType::Decimal {
            scale: decimal_scale,
            rounding,
            unit,
            currency_source,
            per_unit,
            unit_source,
            ..
        } = kind
        else {
            return Err("only fixed-unit decimals supported".into());
        };
        demand(
            currency_source.is_none()
                && per_unit.is_none()
                && rounding.is_none()
                && unit_source.is_empty(),
            "only fixed-unit decimals supported",
        )?;
        demand(
            serde_json::from_value::<norn_ir::PropertyType>(at(at(schema, id), "nornType").clone())
                .ok()
                .as_ref()
                == Some(kind)
                && at(schema, id)
                    .as_object()
                    .is_some_and(|s| s.keys().all(|k| k == "type" || k == "nornType")),
            "input decimal contract differs",
        )?;
        let scale = u32::try_from(decimal_scale.0).map_err(|_error| "scale")?;
        let interpretation = (scale, unit.clone());
        demand(
            numeric.as_ref().is_none_or(|n| n == &interpretation),
            "mixed scales or units unsupported",
        )?;
        numeric = Some(interpretation);
        let variable = format!("v{index}");
        state.push(ScalarState {
            symbol: variable.clone(),
            property: property.id.clone(),
            property_type: kind.clone(),
        });
        if let Some((lo, hi)) = bounds.inputs.get(id) {
            let (lo, hi) = (scaled(lo, scale)?, scaled(hi, scale)?);
            demand(
                lo <= hi && hi.checked_sub(lo).is_some_and(|width| width <= 1024),
                "invalid finite interval",
            )?;
            choices.push(FiniteInput {
                symbol: format!("i{index}"),
                property: property.id.clone(),
                lower: lo,
                upper: hi,
            });
            fields.insert(id.to_owned(), format!("i{index}"));
            field_bounds.insert(id.to_owned(), (i128::from(lo), i128::from(hi)));
            origins.insert(variable.clone(), AssignmentOrigin::Input);
        } else {
            absent_inputs.push(property.id.clone());
        }
        assignments.insert(id.to_owned(), variable);
    }
    demand(
        bounds.inputs.keys().all(|k| assignments.contains_key(k)),
        "unknown bounds field",
    )?;
    let (scale, expected_unit) = numeric.ok_or("no numeric properties")?;
    let input_symbols = Bindings::bind(choices.iter().map(|field| field.symbol.clone()).collect());
    let state_symbols = Bindings::bind(state.iter().map(|field| field.symbol.clone()).collect());
    let mut derived_fields = BTreeSet::new();
    for (index, derivation) in action.derive.iter().enumerate() {
        demand(
            derived_fields.insert(derivation.field.as_str()),
            "duplicate derivation target",
        )?;
        demand(
            !derivation.input_required || fields.contains_key(&derivation.field),
            "required derivation input absent",
        )?;
        demand(
            assignments.contains_key(&derivation.field),
            "unsupported derivation target",
        )?;
        let lowered = expr::expression_bounded(
            &derivation.expression,
            &expr::BoundedBounds {
                fields: &fields,
                intervals: &field_bounds,
                scale,
                unit: expected_unit.as_ref(),
                alias: "input",
            },
        )?;
        let range = lowered.range.ok_or("numeric derivation required")?;
        let value = lowered.text;
        derivations.push(Derivation {
            property: norn_ir::PropertyId(derivation.field.clone()),
            expression: Number::parse(&value, &input_symbols)?,
            input_required: derivation.input_required,
        });
        origins.insert(
            assignments
                .get(&derivation.field)
                .ok_or("derivation target")?
                .clone(),
            AssignmentOrigin::Derivation(index),
        );
        fields.insert(derivation.field.clone(), format!("({value})"));
        field_bounds.insert(derivation.field.clone(), range);
    }
    for required in at(at(&action_json, "inputSchema"), "required")
        .as_array()
        .ok_or("required input")?
    {
        let id = text(required)?;
        demand(
            id == identity || fields.contains_key(id),
            "required action input absent",
        )?;
    }
    let mut guards = Vec::new();
    for guard in &action.preconditions {
        let lowered = expr::expression_bounded(
            guard,
            &expr::BoundedBounds {
                fields: &fields,
                intervals: &field_bounds,
                scale,
                unit: expected_unit.as_ref(),
                alias: "input",
            },
        )?;
        demand(lowered.range.is_none(), "Boolean precondition required")?;
        guards.push(Predicate::parse(&lowered.text, &input_symbols)?);
    }
    for property in &object.properties {
        let id = property.id.as_str();
        if id != identity && !fields.contains_key(id) {
            let default = serde_json::to_value(property.default()).map_err(|_error| "default")?;
            let value = scaled(text(&default)?, scale)?;
            fields.insert(id.to_owned(), value.to_string());
            field_bounds.insert(id.to_owned(), (i128::from(value), i128::from(value)));
            origins.insert(
                assignments.get(id).ok_or("default target")?.clone(),
                AssignmentOrigin::DefaultAbsentInput,
            );
        }
    }
    let artifact = pool
        .iter()
        .find(|artifact| artifact.kind() == ArtifactKind::Law && artifact.artifact_id == law_id)
        .ok_or("governing law artifact absent")?;
    let law: LawIR = serde_json::from_value(
        serde_json::to_value(artifact.payload.to_json_value()).map_err(|_error| "law payload")?,
    )
    .map_err(|_error| "law payload")?;
    demand(
        law.subject == subject,
        "law outside selected writer subject",
    )?;
    demand(
        law.timing.is_none()
            && law.exceptions.is_empty()
            && law.scope.object_types == [subject]
            && law.scope.lifecycle_states.is_empty()
            && law.scope.commitments.is_empty()
            && matches!(&law.scope.root, norn_ir::LawRoot::Entity(s) if s == subject),
        "unsupported law scope, timing or exceptions",
    )?;
    let norn_ir::LawResponse::Predicate {
        expression: predicate,
    } = &law.response
    else {
        return Err("unsupported law response".into());
    };
    let self_bounds = expr::BoundedBounds {
        fields: &assignments,
        intervals: &field_bounds,
        scale,
        unit: expected_unit.as_ref(),
        alias: "self",
    };
    let response = expr::expression_bounded(predicate, &self_bounds)?;
    demand(response.range.is_none(), "Boolean law response required")?;
    let response = match law.modality {
        norn_ir::LawModality::Always {} => response.text,
        norn_ir::LawModality::Never {} => format!("not({})", response.text),
        norn_ir::LawModality::Eventually {} | norn_ir::LawModality::Until { .. } => {
            return Err("unsupported temporal law".into());
        }
    };
    let condition = law
        .condition
        .as_ref()
        .map(|condition| {
            let lowered = expr::expression_bounded(condition, &self_bounds)?;
            demand(lowered.range.is_none(), "Boolean law condition required")?;
            Ok::<_, String>(lowered.text)
        })
        .transpose()?
        .unwrap_or_else(|| "true".into());
    let updates = assignments
        .iter()
        .map(|(id, variable)| {
            let value = fields.get(id).ok_or("missing writer field")?;
            Number::parse(value, &input_symbols).map(|term| (variable.clone(), term))
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok(CreateRelation {
        law_artifact: artifact.artifact_id.clone(),
        writer_artifact: bounds.action.clone(),
        object_type: object.name.clone(),
        identity: bounds.identity.clone(),
        state,
        inputs: choices,
        absent_inputs,
        derivations,
        origins,
        updates,
        guards,
        condition: Predicate::parse(&condition, &state_symbols)?,
        response: Predicate::parse(&response, &state_symbols)?,
    })
}
