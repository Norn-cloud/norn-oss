use std::collections::BTreeSet;

use norn_ir::v2::decision::CountEligibility;
use serde_json::Value;

use super::{array, at, member};

pub(super) fn field(object: &Value, name: &str, kind: &str) -> Result<(), String> {
    let prop = member(at(object, "/properties"), name);
    if at(prop, "/type/kind") != kind
        || !array(at(prop, "/markings")).is_empty()
        || !array(at(object, "/markings")).is_empty()
    {
        let ty = at(object, "/name").as_str().unwrap_or_default();
        return Err(format!("count needs unmarked {kind} {ty}.{name}"));
    }
    Ok(())
}

fn choices<'a>(object: &'a Value, name: &str) -> Result<&'a [Value], String> {
    field(object, name, "enum")?;
    Ok(array(at(
        member(at(object, "/properties"), name),
        "/type/values",
    )))
}

pub(super) fn active(object: &Value, name: &str) -> Result<(), String> {
    if !choices(object, name)?.iter().any(|value| value == "active") {
        return Err("count authority needs an active state".into());
    }
    Ok(())
}

fn qualified(name: &str) -> bool {
    name.contains('.')
        && name.split('.').all(|segment| {
            segment.starts_with(|c: char| c.is_ascii_lowercase())
                && segment
                    .bytes()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_')
        })
}

pub(super) fn declaration(object: &Value) -> Result<CountEligibility, String> {
    let spec: CountEligibility = serde_json::from_value(at(object, "/countEligibility").clone())
        .map_err(|error| format!("invalid count eligibility: {error}"))?;
    let subject = [
        spec.actor_field.as_str(),
        &spec.subject_company_field,
        &spec.subject_branch_field,
        "status",
    ];
    let fields = spec.fields();
    if spec.begin_action == spec.record_action
        || !qualified(&spec.begin_action)
        || !qualified(&spec.record_action)
        || spec.subject_type.as_str() == at(object, "/name").as_str().unwrap_or_default()
        || object.get("extends").is_some()
        || subject
            .iter()
            .chain(&fields)
            .any(|name| name.trim().is_empty())
        || subject.iter().collect::<BTreeSet<_>>().len() != subject.len()
        || fields.iter().collect::<BTreeSet<_>>().len() != fields.len()
    {
        return Err("count eligibility needs two named actions and distinct subject and grant fields on a dedicated authority".into());
    }
    for name in [
        &spec.principal_field,
        &spec.issuer_field,
        &spec.company_field,
        &spec.branch_field,
    ] {
        field(object, name, "text")?;
    }
    active(object, &spec.active_field)?;
    let scopes = choices(object, &spec.grant_scope_field)?;
    if !["company", "branch"]
        .iter()
        .all(|name| scopes.iter().any(|value| value.as_str() == Some(*name)))
    {
        return Err("count eligibility requires company and branch scopes".into());
    }
    let roles = choices(object, &spec.role_field)?;
    let mut seen = BTreeSet::new();
    if spec.branch_roles.iter().any(|role| {
        role.trim().is_empty()
            || !seen.insert(role)
            || !roles
                .iter()
                .any(|item| item.as_str() == Some(role.as_str()))
    }) {
        return Err(
            "count branch roles must be distinct members of the authority role enumeration".into(),
        );
    }
    for name in [&spec.valid_from_field, &spec.valid_to_field] {
        field(object, name, "option")?;
        if at(member(at(object, "/properties"), name), "/type/inner/kind") != "date" {
            return Err(format!(
                "count eligibility requires an optional date for {name}"
            ));
        }
    }
    Ok(spec)
}

pub(in crate::v2_ext) fn check_owner(object: &Value, payload: &Value) -> Result<(), String> {
    if object.get("countEligibility").is_none() {
        return Ok(());
    }
    declaration(object)?;
    let identity = array(at(payload, "/objectType/identity"))
        .iter()
        .flat_map(|key| array(at(key, "/properties")));
    let unique = array(at(object, "/unique")).iter().flat_map(array);
    for id in identity.chain(unique) {
        let Some(name) = id.as_str() else {
            return Err("count eligibility needs named identity properties".into());
        };
        let declared = member(at(object, "/properties"), name);
        if declared.is_null()
            || !array(at(declared, "/markings")).is_empty()
            || array(at(payload, "/objectType/properties"))
                .iter()
                .any(|prop| at(prop, "/id") == name && !array(at(prop, "/markings")).is_empty())
        {
            return Err(format!(
                "count eligibility needs an unmarked identity property {name}"
            ));
        }
    }
    Ok(())
}
