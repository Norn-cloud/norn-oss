#![doc = " Parsing of question steps and principal attributes for `norn test` scenarios."]

use norn_ir::RuntimeValue;

use super::{
    RuntimeObject, ScenarioStep, parse_expect, parse_opt_actor, parse_step_scope,
    reject_unknown_keys,
};

pub(super) fn parse_upload_step(_obj: &RuntimeObject, ctx: &str) -> Result<ScenarioStep, String> {
    Err(format!("{ctx}: upload scenario steps were removed in v2"))
}

pub(super) fn parse_retain_step(_obj: &RuntimeObject, ctx: &str) -> Result<ScenarioStep, String> {
    Err(format!(
        "{ctx}: retain_function_receipt scenario steps were removed in v2"
    ))
}

pub(super) fn parse_connector_fault_step(
    _obj: &RuntimeObject,
    ctx: &str,
) -> Result<ScenarioStep, String> {
    Err(format!(
        "{ctx}: connector_fault scenario steps were removed in v2"
    ))
}

pub(super) fn parse_question_step(
    obj: &RuntimeObject,
    ctx: &str,
) -> Result<Box<crate::local::scenario::QuestionStep>, String> {
    reject_unknown_keys(
        obj,
        &["op", "actor", "org", "env", "question", "expect"],
        ctx,
    )?;
    let question = obj
        .get("question")
        .filter(|q| q.as_str().is_some() || q.as_object().is_some())
        .ok_or_else(|| format!("{ctx}: question requires a retained name or QuestionIR"))?
        .clone();
    Ok(Box::new(crate::local::scenario::QuestionStep {
        question,
        actor: parse_opt_actor(obj, ctx)?,
        scope: parse_step_scope(obj, ctx)?,
        expect: parse_expect(
            obj,
            &["ok", "refusalCode", "diagnosticCode", "outputContains"],
            ctx,
        )?,
    }))
}

pub(super) fn parse_actor_attributes(
    val: &RuntimeValue,
    actor_ctx: &str,
) -> Result<std::collections::BTreeMap<String, norn_api::principal::AttrValue>, String> {
    use norn_api::principal::AttrValue;
    let obj = val
        .as_object()
        .ok_or_else(|| format!("{actor_ctx}.attributes: must be a JSON object"))?;
    if obj.len() > norn_api::principal::MAX_PRINCIPAL_ATTRIBUTES {
        return Err(format!(
            "{actor_ctx}.attributes: exceeds maximum of {} attributes",
            norn_api::principal::MAX_PRINCIPAL_ATTRIBUTES
        ));
    }
    let mut out = std::collections::BTreeMap::new();
    for (key, item) in obj {
        if !norn_api::principal::is_valid_principal_attribute_name(key) {
            return Err(format!(
                "{actor_ctx}.attributes.{key}: invalid or reserved principal attribute name"
            ));
        }
        let attr = match item {
            RuntimeValue::Bool(flag) => AttrValue::Bool(*flag),
            RuntimeValue::Number(num) => {
                let parsed = item.as_i64().filter(|_| num.is_integer()).ok_or_else(|| {
                    format!("{actor_ctx}.attributes.{key}: numeric attribute must be an integer")
                })?;
                AttrValue::Long(parsed)
            }
            RuntimeValue::String(text) => AttrValue::String(text.clone()),
            RuntimeValue::Array(items) => {
                let mut strings = Vec::with_capacity(items.len());
                for (idx, elem) in items.iter().enumerate() {
                    let s = elem.as_str().ok_or_else(|| {
                        format!("{actor_ctx}.attributes.{key}[{idx}]: set elements must be strings")
                    })?;
                    strings.push(AttrValue::String(s.to_owned()));
                }
                AttrValue::Set(strings)
            }
            RuntimeValue::Null | RuntimeValue::Object(_) => {
                return Err(format!(
                    "{actor_ctx}.attributes.{key}: must be a string, integer, boolean, or string array"
                ));
            }
        };
        if !norn_api::principal::is_valid_principal_attribute_value(&attr) {
            return Err(format!(
                "{actor_ctx}.attributes.{key}: attribute value exceeds bounds or contains control characters"
            ));
        }
        out.insert(key.to_owned(), attr);
    }
    Ok(out)
}
