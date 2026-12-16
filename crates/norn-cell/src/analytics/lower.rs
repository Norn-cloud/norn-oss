#![doc = " Table schema lowering for `HostStore::analytics_tables`."]

use norn_checker::entity_instance::{EffectiveKind, EffectiveProperty};
use norn_ir::PropertyType;

use super::{Column, ColumnKind, PointLaw, TableSchema};
use crate::CellError;

const MIRROR_FORMAT: u32 = 2;

fn column_kind(property: &EffectiveProperty) -> Option<ColumnKind> {
    if property.is_computed() {
        return None;
    }
    Some(match &property.kind {
        EffectiveKind::Base(PropertyType::Text { .. } | PropertyType::Enum { .. }) => {
            ColumnKind::Text
        }
        EffectiveKind::Base(PropertyType::Integer { .. }) => ColumnKind::Integer,
        EffectiveKind::Base(PropertyType::Decimal { scale, .. }) => match u32::try_from(scale.0) {
            Ok(s) if s <= 37 => ColumnKind::Decimal { scale: s },
            Ok(_) | Err(_) => ColumnKind::Opaque,
        },
        EffectiveKind::Base(PropertyType::Boolean {}) => ColumnKind::Boolean,
        EffectiveKind::Base(PropertyType::Timestamp { .. }) => ColumnKind::Timestamp,
        EffectiveKind::Base(PropertyType::Date {}) => ColumnKind::Date,
        EffectiveKind::Base(_) | EffectiveKind::Registry(_) | EffectiveKind::Unresolved => {
            ColumnKind::Opaque
        }
    })
}

fn point_laws(property: &EffectiveProperty) -> Vec<PointLaw> {
    let mut laws = Vec::new();
    if let EffectiveKind::Base(PropertyType::Enum { values }) = &property.kind {
        laws.push(PointLaw::OneOf(
            values.iter().map(|v| v.value.clone()).collect(),
        ));
    }
    let decimal = |lit: &norn_ir::DecimalLiteral| {
        norn_ir::Decimal::parse(lit.as_str())
            .map(|d| d.canonical())
            .ok()
    };
    for c in &property.constraints {
        if let Some(m) = c.min.as_ref() {
            laws.push(decimal(m).map_or(PointLaw::Unchecked, PointLaw::Min));
        }
        if let Some(m) = c.max.as_ref() {
            laws.push(decimal(m).map_or(PointLaw::Unchecked, PointLaw::Max));
        }
        if let Some(m) = &c.min_length {
            laws.push(PointLaw::MinLength(m.0));
        }
        if let Some(m) = &c.max_length {
            laws.push(PointLaw::MaxLength(m.0));
        }
        if c.pattern.is_some() {
            laws.push(PointLaw::Unchecked);
        }
    }
    laws
}

#[doc = " Analytical table schema for `name` with its stored properties and pin."]
pub fn table_schema(
    name: &str,
    properties: &[EffectiveProperty],
) -> Result<TableSchema, CellError> {
    let columns: Vec<Column> = properties
        .iter()
        .filter_map(|p| {
            column_kind(p).map(|kind| Column {
                id: p.id.as_str().to_owned(),
                kind,
                nullable: p.nullable,
                laws: point_laws(p),
            })
        })
        .collect();
    let pin = crate::codec::hash_json(&(name, &columns, MIRROR_FORMAT))?;
    Ok(TableSchema {
        name: name.to_owned(),
        columns,
        pin,
    })
}
