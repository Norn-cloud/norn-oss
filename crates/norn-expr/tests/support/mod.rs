#![allow(dead_code, reason = "shared by several integration-test crates")]
use norn_expr::check::{CHECKER_PROFILE, codes};
use norn_expr::{
    EntityDefinitions, EnvOptions, EvaluationBudget, ExprError, Expression, Type, Value,
    ZenTypeEnv, check_expression_with,
};
use norn_ir::{
    InterfaceDef, ObjectTypeDef, ObjectTypeExtension, ObjectTypeName, PropertyTypeDef,
    ResourceLimitProfile,
};
use serde::Deserialize;
use std::collections::BTreeMap;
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
pub(crate) fn roomy_limits() -> ResourceLimitProfile {
    let mut limits = ResourceLimitProfile::norn_limits_v1();
    limits.decide.fuel_units = u64::MAX;
    limits
}
pub(super) fn verdict(
    env: &ZenTypeEnv,
    source: &str,
    expected: &Type,
) -> Result<(), Vec<&'static str>> {
    let Ok(expr) = Expression::compile(source) else {
        return Err(vec![codes::SYNTAX]);
    };
    check_expression_with(&expr, env, expected, &roomy_limits())
        .map(|_| ())
        .map_err(|diagnostics| diagnostics.iter().map(|d| d.code).collect())
}
#[track_caller]
pub(super) fn refused(env: &ZenTypeEnv, source: &str, expected: &Type, allowed: &[&str]) {
    match verdict(env, source, expected) {
        Ok(()) => panic!("`{source}` is outside {CHECKER_PROFILE} but was admitted"),
        Err(found) => assert!(
            found.iter().any(|code| allowed.contains(code)),
            "`{source}`: expected one of {allowed:?}, got {found:?}"
        ),
    }
}
pub(super) fn eval(source: &str, input: Value) -> Result<Value, ExprError> {
    Expression::compile(source)?
        .evaluate(
            &Value::object([("input", input)]),
            EvaluationBudget::default(),
        )
        .map(|evaluation| evaluation.value().clone())
}
