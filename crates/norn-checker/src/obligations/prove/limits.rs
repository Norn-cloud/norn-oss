use std::collections::{BTreeMap, BTreeSet};

use norn_core::Abs;
use norn_ir::v2::core::{ReadPath, RulePayloadV3};
use norn_ir::v2::ty::{CoreType, DecimalTy, IntRange};
use norn_ir::{ArtifactEnvelope, ArtifactKind, DecimalLiteral, PropertyConstraints, SliceKey};
use serde_json::Value;

use crate::ifc::v2::admission::within;
use crate::v2_ext::{EXT, array, at, payload_json};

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
            for (id, property) in at(refined, "/properties").as_object().into_iter().flatten() {
                fields.insert(
                    id.clone(),
                    serde_json::from_value::<CoreType>(at(property, "/type").clone()).ok(),
                );
            }
            for property in array(at(&payload, "/objectType/properties")) {
                if let Some(id) = at(property, "/id").as_str() {
                    let limit = fields
                        .remove(id)
                        .flatten()
                        .and_then(|ty| outer_limit(ty, property));
                    fields.insert(id.to_owned(), limit);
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

fn outer_limit(refined: CoreType, property: &Value) -> Option<CoreType> {
    let mut declared = refined.clone();
    restate(&mut declared, property)?;
    if covers(&refined, &declared) {
        Some(refined)
    } else {
        covers(&declared, &refined).then_some(declared)
    }
}

fn restate(ty: &mut CoreType, property: &Value) -> Option<()> {
    let constraints: Option<PropertyConstraints> =
        serde_json::from_value(at(property, "/constraints").clone()).ok()?;
    let (min, max) = constraints.map_or((None, None), |declared| (declared.min, declared.max));
    if let CoreType::Option { inner } = ty {
        restate(inner, property)?;
    } else if let CoreType::Int(range) = ty {
        if let Some(min) = min {
            range.lo = min.as_str().parse().ok()?;
        }
        if let Some(max) = max {
            range.hi = max.as_str().parse().ok()?;
        }
    } else if let CoreType::Decimal(decimal) = ty {
        restate_decimal(decimal, min, max);
    } else if let CoreType::Quantity(quantity) = ty {
        restate_decimal(&mut quantity.amount, min, max);
    } else if let CoreType::Enum { values } = ty
        && at(property, "/type/kind").as_str() == Some("enum")
    {
        *values = array(at(property, "/type/values"))
            .iter()
            .map(|entry| at(entry, "/value").as_str().map(str::to_owned))
            .collect::<Option<_>>()?;
    }
    Some(())
}

fn restate_decimal(ty: &mut DecimalTy, min: Option<DecimalLiteral>, max: Option<DecimalLiteral>) {
    if let Some(min) = min {
        ty.lo = min;
    }
    if let Some(max) = max {
        ty.hi = max;
    }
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
