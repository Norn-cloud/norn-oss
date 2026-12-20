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

pub(super) fn unmarked<'a>(
    catalog: &crate::EffectiveCatalog,
    object: &Value,
    fields: impl IntoIterator<Item = &'a str>,
) -> Result<(), String> {
    let ty = at(object, "/name").as_str().ok_or("missing count type")?;
    let entity = catalog
        .object_type_named(ty)
        .and_then(Result::ok)
        .ok_or_else(|| format!("count needs a resolved entity for {ty}"))?;
    if !entity.markings.is_empty() || !array(at(object, "/markings")).is_empty() {
        return Err(format!("count eligibility needs an unmarked entity {ty}"));
    }
    let clear = |name: &str| {
        let declared = member(at(object, "/properties"), name);
        !declared.is_null()
            && array(at(declared, "/markings")).is_empty()
            && entity.property(name).is_some_and(|p| p.markings.is_empty())
    };
    for name in fields {
        if !clear(name) {
            return Err(format!(
                "count eligibility needs an unmarked property {ty}.{name}"
            ));
        }
    }
    let identity = entity
        .keys
        .iter()
        .flat_map(|key| &key.components)
        .map(norn_ir::PropertyId::as_str);
    let unique = array(at(object, "/unique"))
        .iter()
        .flat_map(array)
        .map(|name| name.as_str().unwrap_or_default());
    for name in identity.chain(unique) {
        if !clear(name) {
            return Err(format!(
                "count eligibility needs an unmarked identity property {name}"
            ));
        }
    }
    Ok(())
}

pub(in crate::v2_ext) fn check_owner(
    catalog: &crate::EffectiveCatalog,
    object: &Value,
) -> Result<CountEligibility, String> {
    let owner = declaration(object)?;
    unmarked(catalog, object, owner.fields())?;
    Ok(owner)
}
