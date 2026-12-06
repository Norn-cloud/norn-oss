//! Normalize an object's closed fluent fields before projecting any artifacts.
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use serde_json::{Value, json};
use tsrs_ast::{Kind, Node};
use tsrs_checker::Checker;
use tsrs_core::P;

use super::canonical::is_snake_ident;
use super::def_helpers::{DefinitionCompiler, OBJECT_TYPES};
use super::schema::{MAX_SCHEMA_DEPTH, ProjectedProperty, PropertyProjection};
use super::types::CompileError;
use super::value_schema::ExpansionBudget;
use super::value_types::{PropertyAdditivity, PropertyType, registry_value_type};

#[derive(Default)]
pub(super) struct ObjectFields {
    pub projected: Vec<ProjectedProperty>,
    pub defaults: BTreeMap<String, Value>,
    pub marks: BTreeMap<String, Vec<String>>,
    pub links: Vec<Value>,
}

#[derive(Default)]
struct Modifiers {
    optional: bool,
    default: Option<P<Node>>,
    marks: BTreeSet<String>,
    aggregation: Option<PropertyAdditivity>,
}

impl DefinitionCompiler<'_> {
    pub(super) fn object_fields(
        &mut self,
        checker: &mut Checker,
        expansion: &mut ExpansionBudget,
        fields: P<Node>,
    ) -> Result<Rc<ObjectFields>, CompileError> {
        if let Some(known) = self.fields.get(&fields) {
            return Ok(Rc::clone(known));
        }
        let mut result = ObjectFields::default();
        for (name, field) in self.record(checker, fields)?.iter() {
            if !is_snake_ident(name) {
                return Err(field_error("field names must be snake_case", field));
            }
            let (base, mods) = self.field_modifiers(checker, field)?;
            if base.kind() == Kind::CallExpression
                && self.call_id(checker, base).as_deref() == Some("@norn/authoring#Norn.refTo")
            {
                if mods.default.is_some()
                    || !mods.marks.is_empty()
                    || mods.optional
                    || mods.aggregation.is_some()
                {
                    return Err(field_error(
                        "scalar modifiers require a scalar field",
                        field,
                    ));
                }
                let [target] = base.as_call_expression().arguments().nodes() else {
                    return Err(field_error("refTo takes one object handle", field));
                };
                let (target_name, _) =
                    self.type_ref(checker, *target, OBJECT_TYPES, "an object handle")?;
                result.links.push(json!({"id":name,"target":target_name,"cardinality":{"from":"many","to":"one","required":true}}));
                continue;
            }
            let schema = self.schemas.read(checker, base)?;
            self.schemas.bounded(&schema, expansion)?;
            let mut projection = self.schemas.property(&schema)?;
            projection.nullable |= mods.optional;
            if let Some(aggregation) = mods.aggregation {
                set_aggregation(&mut projection.prop_type, aggregation, field)?;
            }
            if let Some(node) = mods.default {
                let value = self.default_value(checker, node)?;
                if !valid_default(&projection, &value) {
                    return Err(field_error(
                        "default is incompatible with the declared field",
                        node,
                    ));
                }
                result.defaults.insert(name.to_owned(), value);
            }
            if !mods.marks.is_empty() {
                result
                    .marks
                    .insert(name.to_owned(), mods.marks.into_iter().collect());
            }
            result.projected.push(ProjectedProperty {
                id: name.to_owned(),
                projection,
            });
        }
        validate_bindings(&result, fields)?;
        let result = Rc::new(result);
        self.fields.insert(fields, Rc::clone(&result));
        Ok(result)
    }

    fn field_modifiers(
        &self,
        checker: &mut Checker,
        field: P<Node>,
    ) -> Result<(P<Node>, Modifiers), CompileError> {
        let mut mods = Modifiers::default();
        let mut expr = self.deref(checker, field)?;
        for _ in 0..MAX_SCHEMA_DEPTH {
            if expr.kind() != Kind::CallExpression {
                return Ok((expr, mods));
            }
            let id = self.call_id(checker, expr);
            let Some(method) = id
                .as_deref()
                .and_then(|s| s.strip_prefix("@norn/authoring#Norn.Field."))
            else {
                return Ok((expr, mods));
            };
            let call = expr.as_call_expression();
            let callee = call.expression();
            if callee.kind() != Kind::PropertyAccessExpression {
                return Err(field_error("a modifier needs its field receiver", expr));
            }
            match (method, call.arguments().nodes()) {
                ("optional", []) if !mods.optional => mods.optional = true,
                ("default", [value]) if mods.default.is_none() => mods.default = Some(*value),
                ("marked", [mark]) => {
                    mods.marks.insert(self.marking_id(checker, *mark)?);
                }
                ("additive", []) if mods.aggregation.is_none() => {
                    mods.aggregation = Some(PropertyAdditivity::Additive);
                }
                ("semiAdditive", []) if mods.aggregation.is_none() => {
                    mods.aggregation = Some(PropertyAdditivity::SemiAdditive);
                }
                ("ratio", [n, d]) if mods.aggregation.is_none() => {
                    let numerator = self.string(checker, *n)?;
                    let denominator = self.string(checker, *d)?;
                    if !is_snake_ident(&numerator) || !is_snake_ident(&denominator) {
                        return Err(field_error("ratio operands must be property IDs", expr));
                    }
                    mods.aggregation = Some(PropertyAdditivity::Ratio {
                        numerator,
                        denominator,
                    });
                }
                _ => {
                    return Err(field_error(
                        "repeated, conflicting or invalid field modifier",
                        expr,
                    ));
                }
            }
            expr = self.deref(checker, callee.as_property_access_expression().expression())?;
        }
        Err(field_error(
            "field modifier chain exceeds the compiler bound",
            field,
        ))
    }

    fn marking_id(&self, checker: &mut Checker, symbol: P<Node>) -> Result<String, CompileError> {
        let resolved = self.deref(checker, symbol)?;
        if !matches!(
            symbol.kind(),
            Kind::Identifier | Kind::PropertyAccessExpression
        ) || resolved.kind() != Kind::CallExpression
            || self.call_id(checker, resolved).as_deref() != Some("@norn/authoring#Norn.marking")
        {
            return Err(field_error(
                "marked needs a named stable Marking symbol",
                symbol,
            ));
        }
        let [id] = resolved.as_call_expression().arguments().nodes() else {
            return Err(field_error("a marking needs one stable ID", resolved));
        };
        let id = self.string(checker, *id)?;
        if !id.split('.').all(is_snake_ident) {
            return Err(field_error(
                "a marking ID needs lower-case identifier segments",
                symbol,
            ));
        }
        Ok(id)
    }
}

pub(super) fn field_error(message: &str, node: P<Node>) -> CompileError {
    CompileError::new("NORN-FLOW-LITERAL", message, node)
}

fn valid_default(projection: &PropertyProjection, value: &Value) -> bool {
    let ty = &projection.prop_type;
    let resolved = if let PropertyType::Ref { name, .. } = ty {
        registry_value_type(name)
    } else {
        None
    };
    let ty = resolved.as_ref().unwrap_or(ty);
    match ty {
        PropertyType::Text { .. } => value.is_string(),
        PropertyType::Boolean => value.is_boolean(),
        PropertyType::Enum { values } => values
            .iter()
            .any(|v| Some(v.value.as_str()) == value.as_str()),
        PropertyType::Integer { .. } | PropertyType::Decimal(_) => {
            let Some(text) = value.as_str() else {
                return false;
            };
            let unsigned = text.strip_prefix('-').unwrap_or(text);
            if !super::def_literals::is_unsigned_decimal_text(unsigned) {
                return false;
            }
            if let PropertyType::Decimal(d) = ty {
                unsigned
                    .split_once('.')
                    .is_none_or(|(_, frac)| u32::try_from(frac.len()).is_ok_and(|n| n <= d.scale))
            } else {
                text.parse::<i64>().is_ok()
            }
        }
        PropertyType::JsonExt => true,
        PropertyType::Date => value.as_str().is_some_and(|s| {
            s.len() == 10
                && s.as_bytes().get(4) == Some(&b'-')
                && s.as_bytes().get(7) == Some(&b'-')
                && s.parse::<jiff::civil::Date>().is_ok()
        }),
        PropertyType::Timestamp { .. } => value.as_str().is_some_and(|s| {
            (20..=35).contains(&s.len())
                && s.as_bytes().get(10) == Some(&b'T')
                && !s.ends_with("-00:00")
                && !s.ends_with('z')
                && s.parse::<jiff::Timestamp>().is_ok()
        }),
        PropertyType::DecimalBinding { .. } | PropertyType::Duration | PropertyType::Ref { .. } => {
            false
        }
    }
}

fn set_aggregation(
    ty: &mut PropertyType,
    aggregation: PropertyAdditivity,
    field: P<Node>,
) -> Result<(), CompileError> {
    let slot = match ty {
        PropertyType::Integer { additivity } => additivity,
        PropertyType::Decimal(d) => &mut d.additivity,
        PropertyType::Ref {
            name, additivity, ..
        } if matches!(registry_value_type(name), Some(PropertyType::Decimal(_))) => additivity,
        PropertyType::Text { .. }
        | PropertyType::DecimalBinding { .. }
        | PropertyType::Boolean
        | PropertyType::Timestamp { .. }
        | PropertyType::Date
        | PropertyType::Duration
        | PropertyType::JsonExt
        | PropertyType::Enum { .. }
        | PropertyType::Ref { .. } => {
            return Err(field_error("aggregation requires a numeric field", field));
        }
    };
    if slot.replace(aggregation).is_some() {
        return Err(field_error("duplicate additivity declaration", field));
    }
    Ok(())
}

fn validate_bindings(fields: &ObjectFields, at: P<Node>) -> Result<(), CompileError> {
    let properties: BTreeMap<_, _> = fields
        .projected
        .iter()
        .map(|p| (p.id.as_str(), &p.projection.prop_type))
        .collect();
    for field in &fields.projected {
        let ty = &field.projection.prop_type;
        if let PropertyType::Decimal(d) = ty
            && d.additivity.is_some()
            && let Some(cs) = &d.denomination.currency_source
            && !properties
                .get(cs.property.as_str())
                .is_some_and(|ty| currency_or_unit_type(ty))
        {
            return Err(field_error(
                "monetary aggregation requires a declared currency field",
                at,
            ));
        }
        let (aggregation, unit_source): (_, &[String]) = match ty {
            PropertyType::Decimal(d) => (&d.additivity, d.unit_source.as_slice()),
            PropertyType::Ref {
                additivity,
                unit_source,
                ..
            } => (additivity, unit_source.as_slice()),
            PropertyType::Integer { additivity } => (additivity, &[]),
            PropertyType::Date
            | PropertyType::Text { .. }
            | PropertyType::Boolean
            | PropertyType::JsonExt
            | PropertyType::Enum { .. }
            | PropertyType::Timestamp { .. }
            | PropertyType::DecimalBinding { .. }
            | PropertyType::Duration => continue,
        };
        if matches!(ty, PropertyType::Ref { name, .. } if name == "core.money_amount")
            && matches!(
                aggregation,
                Some(
                    PropertyAdditivity::Additive
                        | PropertyAdditivity::SemiAdditive
                        | PropertyAdditivity::Ratio { .. }
                )
            )
            && unit_source.is_empty()
        {
            return Err(field_error(
                "monetary aggregation needs a currency or unit binding",
                at,
            ));
        }
        if !unit_source.iter().all(|id| {
            properties
                .get(id.as_str())
                .is_some_and(|ty| currency_or_unit_type(ty))
        }) {
            return Err(field_error(
                "unitSource must name declared currency or unit fields",
                at,
            ));
        }
        if let Some(PropertyAdditivity::Ratio {
            numerator,
            denominator,
        }) = aggregation
            && ![numerator, denominator].into_iter().all(|id| {
                properties
                    .get(id.as_str())
                    .is_some_and(|ty| numeric_type(ty))
            })
        {
            return Err(field_error(
                "ratio operands must name declared numeric fields",
                at,
            ));
        }
    }
    Ok(())
}

fn numeric_type(ty: &PropertyType) -> bool {
    matches!(ty, PropertyType::Decimal(_) | PropertyType::Integer { .. })
        || matches!(ty, PropertyType::Ref { name, .. } if matches!(registry_value_type(name), Some(PropertyType::Decimal(_))))
}

fn currency_or_unit_type(ty: &PropertyType) -> bool {
    matches!(ty, PropertyType::Text { .. } | PropertyType::Enum { .. })
        || matches!(ty, PropertyType::Ref { name, .. } if name == "iso4217.currency_code" || matches!(registry_value_type(name), Some(PropertyType::Text { .. })))
}
