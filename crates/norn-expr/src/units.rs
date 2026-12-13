//! VAL-UNIT / VAL-RATE: pure domain-typing helpers for decimal bindings,
//! exact environments, and `norn.expr.env` canonical version projections.

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::canonical::{CanonicalJsonError, JsonValue};
use norn_ir::{InterfaceDef, PropertyType, UnitRef, metric::DimensionPath};

use crate::env::TypeEnvVersion;
use crate::{RecordType, Type, ZenTypeEnv};

pub(crate) fn collect_decimal_binding_owners(
    interfaces: &BTreeMap<&str, &InterfaceDef>,
    intersections: &BTreeMap<String, BTreeSet<String>>,
    records: &BTreeMap<String, RecordType>,
) -> BTreeMap<(String, String), String> {
    let mut out = BTreeMap::new();
    for (name, def) in interfaces {
        let Ok(lineage) =
            crate::env::interface_lineage(def, |parent| interfaces.get(parent.as_str()).copied())
        else {
            continue;
        };
        let mut owners: BTreeMap<&str, Option<&str>> = BTreeMap::new();
        for definition in lineage {
            for property in &definition.properties {
                let next = matches!(property.property_type, PropertyType::DecimalBinding { .. })
                    .then_some(definition.name.as_str());
                owners
                    .entry(property.id.as_str())
                    .and_modify(|existing| {
                        if *existing != next {
                            *existing = None;
                        }
                    })
                    .or_insert(next);
            }
        }
        for (field, declaring) in owners {
            if let Some(declaring) = declaring {
                out.insert(((*name).to_owned(), field.to_owned()), declaring.to_owned());
            }
        }
    }
    for (inter_name, members) in intersections {
        let mut owners: BTreeMap<&str, Option<String>> = BTreeMap::new();
        for member in members {
            let Some(record) = records.get(member) else {
                continue;
            };
            for field in record.fields.keys() {
                let next = out.get(&(member.clone(), field.clone())).cloned();
                owners
                    .entry(field.as_str())
                    .and_modify(|existing| {
                        if *existing != next {
                            *existing = None;
                        }
                    })
                    .or_insert(next);
            }
        }
        for (field, declaring) in owners {
            if let Some(declaring) = declaring {
                out.insert((inter_name.clone(), field.to_owned()), declaring);
            }
        }
    }
    out
}

pub(crate) fn check_v1_canonical_compatibility(
    records: &BTreeMap<String, RecordType>,
    variables: &BTreeMap<String, Type>,
    owners: &BTreeMap<(String, String), String>,
) -> Result<(), CanonicalJsonError> {
    let is_rate = |mut ty: &Type| {
        while let Type::List(inner) | Type::Optional(inner) = ty {
            ty = inner;
        }
        matches!(
            ty,
            Type::Decimal {
                per_unit: Some(_),
                ..
            }
        )
    };
    let has_rate = variables.values().any(is_rate)
        || records
            .values()
            .flat_map(|record| record.fields.values())
            .any(|field| is_rate(&field.ty));
    if has_rate {
        return Err(CanonicalJsonError::Serialize {
            message: "Rate requires norn.expr.env/2".to_owned(),
        });
    }
    let is_binding = |mut ty: &Type| {
        while let Type::List(inner) | Type::Optional(inner) = ty {
            ty = inner;
        }
        matches!(ty, Type::DecimalBinding { .. })
    };
    let has_binding = !owners.is_empty()
        || variables.values().any(is_binding)
        || records
            .values()
            .flat_map(|record| record.fields.values())
            .any(|field| is_binding(&field.ty));
    if has_binding {
        return Err(CanonicalJsonError::Serialize {
            message: "DecimalBinding requires norn.expr.env/2".to_owned(),
        });
    }
    Ok(())
}

pub(crate) fn with_decimal_binding_owners(
    mut value: JsonValue,
    version: TypeEnvVersion,
    owners: &BTreeMap<(String, String), String>,
) -> JsonValue {
    if version != TypeEnvVersion::V3 || owners.is_empty() {
        return value;
    }
    let mut by_record: BTreeMap<String, BTreeMap<String, JsonValue>> = BTreeMap::new();
    for ((record, field), owner) in owners {
        by_record
            .entry(record.clone())
            .or_default()
            .insert(field.clone(), JsonValue::String(owner.clone()));
    }
    let serialized = JsonValue::Object(
        by_record
            .into_iter()
            .map(|(record, fields)| (record, JsonValue::Object(fields)))
            .collect(),
    );
    if let JsonValue::Object(map) = &mut value {
        map.insert("decimalBindingOwners".to_owned(), serialized);
    }
    value
}

pub(crate) fn decimal_destination(mut ty: &Type) -> Option<PropertyType> {
    while let Type::Optional(inner) = ty {
        ty = inner;
    }
    let Type::Decimal {
        scale,
        unit,
        rounding,
        currency_source,
        per_unit,
    } = ty
    else {
        return None;
    };
    Some(PropertyType::Decimal {
        additivity: norn_ir::PropertyAdditivity::Undeclared {},
        scale: norn_ir::WholeNumber(*scale),
        unit: unit.clone(),
        rounding: Some(*rounding),
        currency_source: currency_source.clone(),
        per_unit: per_unit.clone(),
        unit_source: Vec::new(),
    })
}

pub(crate) fn validate_exact_environment(env: &ZenTypeEnv, prefix: &str) -> Result<(), String> {
    for (name, record) in env
        .records()
        .iter()
        .filter(|(name, _)| name.starts_with(prefix))
    {
        for field in record.fields.values() {
            let mut ty = &field.ty;
            while let Type::Optional(inner) | Type::List(inner) = ty {
                ty = inner;
            }
            if let Type::Decimal {
                unit,
                currency_source,
                per_unit,
                ..
            } = ty
                && !is_resolved_decimal_dimension(
                    env,
                    Some(name),
                    unit.as_ref(),
                    currency_source.as_ref(),
                    per_unit.as_ref(),
                )
            {
                return Err(
                    "exact currency requires a fixed singleton currencySource and compatible Decimal bindings"
                        .to_owned(),
                );
            }
        }
    }
    Ok(())
}

fn is_resolved_decimal_dimension(
    env: &ZenTypeEnv,
    owner: Option<&str>,
    unit: Option<&UnitRef>,
    source: Option<&DimensionPath>,
    per: Option<&UnitRef>,
) -> bool {
    match (unit, source, per) {
        (Some(_) | None, None, None) => true,
        (None, Some(path), _) => currency(env, owner, path).is_some(),
        (Some(_), Some(_), _) | (Some(_) | None, None, Some(_)) => false,
    }
}

fn is_iso_currency_code(code: &str) -> bool {
    code.len() == 3 && code.bytes().all(|c| c.is_ascii_uppercase())
}

fn singleton_currency(values: &[String]) -> Option<String> {
    let [code] = values else {
        return None;
    };
    is_iso_currency_code(code).then(|| code.clone())
}

fn currency(env: &ZenTypeEnv, owner: Option<&str>, path: &DimensionPath) -> Option<String> {
    fn record_currency<'a>(
        env: &'a ZenTypeEnv,
        mut record: &'a str,
        path: &DimensionPath,
    ) -> Option<String> {
        for link in &path.links {
            let Type::Record(next) = &env.record(record)?.fields.get(link.as_str())?.ty else {
                return None;
            };
            record = next;
        }
        let Type::Enum { values } = &env.record(record)?.fields.get(path.property.as_str())?.ty
        else {
            return None;
        };
        singleton_currency(values)
    }
    if let Some(owner) = owner {
        return record_currency(env, owner, path);
    }
    let mut candidates = Vec::new();
    if path.links.is_empty()
        && let Some(Type::Enum { values }) = env.variables().get(path.property.as_str())
    {
        let code = singleton_currency(values)?;
        candidates.push(code);
    }
    for name in ["input", "self"] {
        if let Some(Type::Record(record)) = env.variables().get(name)
            && let Some(c) = record_currency(env, record, path)
        {
            candidates.push(c);
        }
    }
    let first = candidates.first()?;
    candidates.iter().all(|c| c == first).then(|| first.clone())
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use norn_ir::{PropertyId, metric::DimensionPath};

    use super::currency;
    use crate::{EnvOptions, Type, ZenTypeEnv};

    #[test]
    fn currency_singleton_validation_fails_closed() {
        let path = DimensionPath {
            links: Vec::new(),
            property: PropertyId("currency".to_owned()),
        };
        crate::check_property(
            [
                ("USD", true),
                ("usd", false),
                ("US", false),
                ("USDD", false),
                ("bad", false),
            ],
            |(code, ok)| {
                let env = ZenTypeEnv::input_only(BTreeMap::new(), EnvOptions::default()).and_then(
                    |env| {
                        env.bind_operand(
                            "currency",
                            Type::Enum {
                                values: vec![code.to_owned()],
                            },
                        )
                    },
                );
                assert!(env.is_ok(), "{code}");
                if let Ok(env) = env {
                    assert_eq!(
                        currency(&env, None, &path),
                        ok.then(|| code.to_owned()),
                        "{code}"
                    );
                }
            },
        );
    }
}
