#![allow(dead_code, reason = "shared by several integration-test crates")]
//! Shared fixture loading for the type-environment and Core integration tests.

use std::collections::BTreeMap;

use norn_expr::{EntityDefinitions, EnvOptions, Type, Value, ZenTypeEnv};
use norn_ir::v2::idx::Idx;
use norn_ir::{
    InterfaceDef, ObjectTypeDef, ObjectTypeExtension, ObjectTypeName, PropertyTypeDef,
    ResourceLimitProfile,
};
use serde::Deserialize;

macro_rules! core_let {
    ($id:expr, $ty:expr, $op:expr) => {
        norn_ir::v2::core::Let {
            id: norn_ir::v2::idx::ValueId::from_raw($id),
            ty: $ty,
            op: $op,
        }
    };
}
pub(crate) use core_let;

macro_rules! core_program {
    ([$($let:expr),* $(,)?], $result:expr) => {
        norn_ir::v2::core::CoreProgram {
            params: norn_ir::v2::idx::IdxVec::new(),
            tables: norn_ir::v2::idx::IdxVec::new(),
            body: norn_ir::v2::core::Block {
                lets: vec![$($let),*],
                result: norn_ir::v2::idx::ValueId::from_raw($result),
            },
        }
    };
}
pub(crate) use core_program;

pub(crate) fn literal_let(
    id: u32,
    ty: norn_ir::v2::ty::CoreType,
    value: norn_ir::v2::core::Literal,
) -> norn_ir::v2::core::Let {
    norn_ir::v2::core::Let {
        id: norn_ir::v2::idx::ValueId::from_raw(id),
        ty,
        op: norn_ir::v2::core::Op::Const { value },
    }
}

/// The decoded fixture artifact set.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Model {
    pub(crate) property_types: Vec<PropertyTypeDef>,
    pub(crate) interfaces: Vec<InterfaceDef>,
    pub(crate) object_types: Vec<ObjectTypeDef>,
    pub(crate) extensions: Vec<ObjectTypeExtension>,
}

impl Model {
    pub(crate) fn retail() -> Self {
        serde_json::from_str(include_str!("../fixtures/retail_model.json"))
            .unwrap_or_else(|err| panic!("fixture model does not decode: {err}"))
    }

    pub(crate) fn definitions(&self) -> EntityDefinitions<'_> {
        EntityDefinitions {
            property_types: &self.property_types,
            interfaces: &self.interfaces,
            object_types: &self.object_types,
            extensions: &self.extensions,
        }
    }

    pub(crate) fn env(&self) -> ZenTypeEnv {
        ZenTypeEnv::from_artifact_set(&self.definitions(), EnvOptions::default())
            .unwrap_or_else(|errors| panic!("fixture env does not derive: {errors:?}"))
    }
}

pub(crate) fn name(value: &str) -> ObjectTypeName {
    ObjectTypeName(value.to_owned())
}

/// The retail env with `self` bound to `object_type`.
pub(crate) fn env_for(object_type: &str) -> ZenTypeEnv {
    Model::retail()
        .env()
        .bind_self(&name(object_type))
        .unwrap_or_else(|err| panic!("bind self: {err}"))
}

pub(crate) fn fields<const N: usize>(entries: [(&str, Type); N]) -> BTreeMap<String, Type> {
    entries
        .into_iter()
        .map(|(name, ty)| (name.to_owned(), ty))
        .collect()
}

/// `norn.limits/1` with unlimited decide fuel for non-budget fixtures.
pub(crate) fn roomy_limits() -> ResourceLimitProfile {
    let mut limits = ResourceLimitProfile::norn_limits_v1();
    limits.decide.fuel_units = u64::MAX;
    limits
}

/// The length of `value`'s compact JSON (the Norn1 canonical form's length:
/// same tokens, sorted keys, no whitespace).
pub(crate) fn slice_bytes(value: &Value) -> u64 {
    fn string(text: &str) -> u64 {
        serde_json::to_string(text).expect("string").len() as u64
    }
    match value {
        Value::Null | Value::Bool(true) => 4,
        Value::Bool(false) => 5,
        Value::Number(number) => number.as_str().len() as u64,
        Value::String(text) => string(text),
        Value::Array(items) => {
            2 + items.iter().map(slice_bytes).sum::<u64>() + items.len().saturating_sub(1) as u64
        }
        Value::Object(entries) => {
            2 + entries
                .iter()
                .map(|(key, value)| string(key) + 1 + slice_bytes(value))
                .sum::<u64>()
                + entries.len().saturating_sub(1) as u64
        }
    }
}
