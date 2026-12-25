use std::collections::{BTreeMap, BTreeSet};

use norn_core::Abs;
use norn_ir::v2::core::{ReadPath, RulePayloadV3};
use norn_ir::v2::ty::{CoreType, DecimalTy, IntRange, QuantityTy};
use norn_ir::{
    ArtifactEnvelope, ArtifactKind, DecimalLiteral, ISO_4217, Property, PropertyConstraints,
    PropertyType, SliceKey, UnitRef,
};

use crate::ifc::v2::admission::within;
use crate::v2_ext::{EXT, array, at, payload_json};

const MAX_UTF8_BYTES: u64 = 4;

struct ObjectLimits {
    parent: Option<String>,
    fields: BTreeMap<String, Option<CoreType>>,
}

pub(crate) struct FieldLimits(BTreeMap<String, Option<ObjectLimits>>);

pub(crate) struct UpgradeFields<'a> {
    pub(crate) owner: Option<&'a str>,
    pub(crate) installed: &'a FieldLimits,
    pub(crate) candidate: &'a FieldLimits,
}

impl UpgradeFields<'_> {
    pub(crate) fn installed(&self, rule: &RulePayloadV3, path: &ReadPath) -> Option<&CoreType> {
        self.installed.get(self.object(rule, path)?, path)
    }

    pub(crate) fn candidate(&self, rule: &RulePayloadV3, path: &ReadPath) -> Option<&CoreType> {
        self.candidate.get(self.object(rule, path)?, path)
    }

    fn object<'r>(&'r self, rule: &'r RulePayloadV3, path: &ReadPath) -> Option<&'r str> {
        let entry = rule.slice.iter().find(|entry| entry.name == path.alias)?;
        if entry.key != SliceKey::TriggerObject || !path.hops.is_empty() {
            return None;
        }
        Some(self.owner.unwrap_or(entry.object_type.as_str()))
    }
}

impl FieldLimits {
    pub(crate) fn of(artifacts: &[ArtifactEnvelope]) -> Self {
        let mut objects = BTreeMap::new();
        for artifact in artifacts
            .iter()
            .filter(|artifact| artifact.kind() == ArtifactKind::Entity)
        {
            let payload = payload_json(artifact);
            let Some(name) = at(&payload, "/objectType/name").as_str() else {
                continue;
            };
            let refined = at(at(&payload, EXT), "/object");
            let parent = at(&payload, "/objectType/extends")
                .as_str()
                .or_else(|| at(refined, "/extends").as_str())
                .map(str::to_owned);
            let mut fields = BTreeMap::new();
            for property in array(at(&payload, "/objectType/properties")) {
                if let Some(id) = at(property, "/id").as_str() {
                    let ty = at(refined, "/properties").get(id).and_then(|field| {
                        serde_json::from_value::<CoreType>(field.get("type")?.clone()).ok()
                    });
                    let limit = ty
                        .zip(serde_json::from_value::<Property>(property.clone()).ok())
                        .and_then(|(ty, property)| outer_limit(ty, &property));
                    fields
                        .entry(id.to_owned())
                        .and_modify(|field| *field = None)
                        .or_insert(limit);
                }
            }
            objects
                .entry(name.to_owned())
                .and_modify(|object| *object = None)
                .or_insert(Some(ObjectLimits { parent, fields }));
        }
        Self(objects)
    }

    fn get(&self, owner: &str, path: &ReadPath) -> Option<&CoreType> {
        let mut name = owner;
        let mut seen = BTreeSet::new();
        while seen.insert(name) {
            let object = self.0.get(name)?.as_ref()?;
            if let Some(limit) = object.fields.get(path.property.as_str()) {
                return limit.as_ref();
            }
            name = object.parent.as_deref()?;
        }
        None
    }
}

fn outer_limit(refined: CoreType, property: &Property) -> Option<CoreType> {
    let enforced = enforced(&refined, property)?;
    if covers(&refined, &enforced) {
        Some(refined)
    } else {
        covers(&enforced, &refined).then_some(enforced)
    }
}

fn enforced(ty: &CoreType, property: &Property) -> Option<CoreType> {
    if matches!(ty, CoreType::Option { .. }) != property.constraints.nullable {
        return None;
    }
    let limit = enforced_value(present(ty), property)?;
    Some(if property.constraints.nullable {
        CoreType::Option {
            inner: Box::new(limit),
        }
    } else {
        limit
    })
}

fn enforced_value(ty: &CoreType, property: &Property) -> Option<CoreType> {
    let constraints = &property.constraints;
    match (ty, &property.property_type) {
        (CoreType::Bool, PropertyType::Boolean {} | PropertyType::Ref { .. })
        | (CoreType::Date, PropertyType::Date {} | PropertyType::Ref { .. })
        | (CoreType::Instant, PropertyType::Timestamp { .. } | PropertyType::Ref { .. })
        | (CoreType::Duration, PropertyType::Duration {} | PropertyType::Ref { .. }) => {
            Some(ty.clone())
        }
        (CoreType::Currency, PropertyType::Enum { values }) => values
            .iter()
            .all(|entry| ISO_4217.contains(&entry.value.as_str()))
            .then_some(CoreType::Currency),
        (CoreType::Enum { .. }, PropertyType::Enum { values }) => Some(CoreType::Enum {
            values: values.iter().map(|entry| entry.value.clone()).collect(),
        }),
        (CoreType::Text { .. }, PropertyType::Text { .. } | PropertyType::Ref { .. }) => {
            let bytes = constraints.max_length?.0.checked_mul(MAX_UTF8_BYTES)?;
            Some(CoreType::Text {
                max_bytes: u32::try_from(bytes).ok()?,
            })
        }
        (CoreType::Int(_), PropertyType::Integer { .. } | PropertyType::Ref { .. }) => {
            Some(CoreType::Int(IntRange {
                lo: constraints.min.as_ref()?.as_str().parse().ok()?,
                hi: constraints.max.as_ref()?.as_str().parse().ok()?,
            }))
        }
        (CoreType::Decimal(spec), declared) => {
            let amount = enforced_decimal(spec, None, declared, constraints)?;
            Some(CoreType::Decimal(Box::new(amount)))
        }
        (CoreType::Quantity(spec), declared) => {
            let amount = enforced_decimal(&spec.amount, Some(&spec.unit), declared, constraints)?;
            Some(CoreType::Quantity(Box::new(QuantityTy {
                amount,
                unit: spec.unit.clone(),
            })))
        }
        _ => None,
    }
}

fn enforced_decimal(
    spec: &DecimalTy,
    expected: Option<&UnitRef>,
    declared: &PropertyType,
    constraints: &PropertyConstraints,
) -> Option<DecimalTy> {
    if let PropertyType::Decimal { scale, unit, .. } = declared {
        if scale.0 != u64::from(spec.scale) || unit.as_ref() != expected {
            return None;
        }
    } else if !matches!(declared, PropertyType::Ref { .. }) {
        return None;
    }
    Some(DecimalTy {
        lo: constraints.min.clone()?,
        hi: constraints.max.clone()?,
        ..spec.clone()
    })
}

pub(super) fn covers(read: &CoreType, limit: &CoreType) -> bool {
    Abs::of(present(read))
        .is_ok_and(|read| Abs::of(present(limit)).is_ok_and(|limit| within(&limit, &read)))
}

fn present(ty: &CoreType) -> &CoreType {
    if let CoreType::Option { inner } = ty {
        inner
    } else {
        ty
    }
}

pub(super) fn same_kind(left: &CoreType, right: &CoreType) -> bool {
    let (mut left, mut right) = (left.clone(), right.clone());
    clear_limits(&mut left);
    clear_limits(&mut right);
    left == right
}

pub(super) fn clear_limits(ty: &mut CoreType) {
    if let CoreType::Int(range) = ty {
        *range = IntRange { lo: 0, hi: 0 };
    } else if let CoreType::Decimal(decimal) = ty {
        clear_decimal_limits(decimal);
    } else if let CoreType::Quantity(quantity) = ty {
        clear_decimal_limits(&mut quantity.amount);
    } else if let CoreType::Text { max_bytes } = ty {
        *max_bytes = 0;
    } else if let CoreType::Enum { values } = ty {
        values.clear();
    } else if let CoreType::Option { inner } = ty {
        clear_limits(inner);
    }
}

fn clear_decimal_limits(ty: &mut DecimalTy) {
    ty.lo = DecimalLiteral(String::new());
    ty.hi = DecimalLiteral(String::new());
}
