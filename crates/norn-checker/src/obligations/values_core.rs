//! Lower the bounded arithmetic fragment of typed lifecycle predicates.
use super::{Node, Normal, Table, bound};
use std::collections::BTreeSet;

pub(super) fn typed_guard_normal(
    program: &norn_ir::v2::core::CoreProgram,
    fields: &Table<'_>,
) -> Result<Normal, String> {
    use crate::lifecycle_guard::Predicate as P;

    fn reads(
        predicate: &P,
        fields: &Table<'_>,
        found: &mut BTreeSet<String>,
        scale: &mut Option<u32>,
        literal_scale: &mut u32,
    ) -> Result<(), String> {
        match predicate {
            P::Read(path) => {
                if path.alias != "self" || !path.hops.is_empty() {
                    return Err("non-local lifecycle read".into());
                }
                let field = fields.get(path.property.as_str()).ok_or_else(|| {
                    format!(
                        "`{}` is not a non-nullable numeric field",
                        path.property.as_str()
                    )
                })?;
                if scale.is_some_and(|seen| seen != field.scale) {
                    return Err("the expression mixes decimal scales".into());
                }
                *scale = Some(field.scale);
                found.insert(path.property.as_str().to_owned());
            }
            P::Decimal(text) => {
                let fractional = text
                    .split_once('.')
                    .map_or(0, |(_, fraction)| fraction.len());
                *literal_scale =
                    (*literal_scale).max(u32::try_from(fractional).unwrap_or(u32::MAX));
            }
            P::Not(inner) => reads(inner, fields, found, scale, literal_scale)?,
            P::Add(a, b)
            | P::Sub(a, b)
            | P::And(a, b)
            | P::Or(a, b)
            | P::Eq(a, b)
            | P::Ne(a, b)
            | P::Lt(a, b)
            | P::Le(a, b)
            | P::Gt(a, b)
            | P::Ge(a, b) => {
                reads(a, fields, found, scale, literal_scale)?;
                reads(b, fields, found, scale, literal_scale)?;
            }
            P::Bool(_) | P::Int(_) | P::Text(_) | P::Enum(_) | P::None => {}
        }
        Ok(())
    }

    fn node(predicate: &P, fields: &Table<'_>, scale: u32) -> Result<Node, String> {
        use crate::obligations::explicit::expr::Compare;
        fn integer(value: i128, scale: u32) -> Result<Node, String> {
            let multiplier = 10i128
                .checked_pow(scale)
                .ok_or("decimal scale exceeds integer proof range")?;
            Ok(Node::Int(
                value
                    .checked_mul(multiplier)
                    .ok_or("integer literal exceeds proof range")?,
            ))
        }
        let comparison = |cmp, a: &P, b: &P| -> Result<Node, String> {
            Ok(Node::Compare(
                cmp,
                Box::new(node(a, fields, scale)?),
                Box::new(node(b, fields, scale)?),
            ))
        };
        match predicate {
            P::Bool(value) => Ok(Node::Bool(*value)),
            P::Read(path) => fields
                .get(path.property.as_str())
                .map(|field| Node::Slot(field.slot))
                .ok_or_else(|| {
                    format!(
                        "`{}` is not a non-nullable numeric field",
                        path.property.as_str()
                    )
                }),
            P::Int(value) => integer(i128::from(*value), scale),
            P::Decimal(text) => {
                let lower = bound(text, scale, false).ok_or("decimal literal is out of range")?;
                let upper = bound(text, scale, true).ok_or("decimal literal is out of range")?;
                (lower == upper)
                    .then_some(Node::Int(lower))
                    .ok_or_else(|| "decimal literal is inexact at the guard scale".to_owned())
            }
            P::Add(a, b) | P::Sub(a, b) => Ok(Node::Sum(
                Box::new(node(a, fields, scale)?),
                Box::new(node(b, fields, scale)?),
                matches!(predicate, P::Sub(..)),
            )),
            P::Not(inner) => Ok(Node::Not(Box::new(node(inner, fields, scale)?))),
            P::And(a, b) => Ok(Node::Logic(
                true,
                vec![node(a, fields, scale)?, node(b, fields, scale)?],
            )),
            P::Or(a, b) => Ok(Node::Logic(
                false,
                vec![node(a, fields, scale)?, node(b, fields, scale)?],
            )),
            P::Eq(a, b) => comparison(Compare::Eq, a, b),
            P::Ne(a, b) => comparison(Compare::Ne, a, b),
            P::Lt(a, b) => comparison(Compare::Lt, a, b),
            P::Le(a, b) => comparison(Compare::Le, a, b),
            P::Gt(a, b) => comparison(Compare::Gt, a, b),
            P::Ge(a, b) => comparison(Compare::Ge, a, b),
            P::Text(_) | P::Enum(_) | P::None => Err("non-numeric typed guard fragment".into()),
        }
    }

    crate::lifecycle_guard::admit(program)?;
    let predicate = crate::lifecycle_guard::predicate(program)
        .ok_or("typed guard is outside the straight-line predicate fragment")?;
    let mut names = BTreeSet::new();
    let mut scale = None;
    let mut literal_scale = 0;
    reads(
        &predicate,
        fields,
        &mut names,
        &mut scale,
        &mut literal_scale,
    )?;
    let scale = scale.unwrap_or(literal_scale);
    Ok(Normal {
        node: node(&predicate, fields, scale)?,
        scale,
        reads: names,
        source: crate::lifecycle_guard::fingerprint(program)?,
        root: "self",
        negated: false,
        typed: Some(program.clone()),
    })
}
