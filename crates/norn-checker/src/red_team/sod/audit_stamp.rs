use std::collections::BTreeSet;

use norn_ir::{JsonValue, ObjectTypeDef, PropertyType};

use super::super::{
    ExtractedSet, effective_object_key_props, effective_object_lifecycles,
    effective_object_properties, effective_protected_props,
};
use super::emergency_stop::policy_resource_props;
use super::v2_creators::{is_exact_host_audit_stamp_rule, parse_v2_bindings};

pub(in crate::red_team) fn audit_stamp_props<'a>(
    set: &'a ExtractedSet,
    ty: &'a ObjectTypeDef,
) -> BTreeSet<&'a str> {
    let keys = effective_object_key_props(set, ty);
    let lifecycles: BTreeSet<&str> = effective_object_lifecycles(set, ty)
        .into_iter()
        .map(|lc| lc.property.as_str())
        .collect();
    let protected = effective_protected_props(set, ty);
    let policy_read = policy_resource_props(set, ty.name.as_str());
    effective_object_properties(set, ty)
        .into_iter()
        .filter(|prop| {
            matches!(
                prop.property_type,
                PropertyType::Text { .. } | PropertyType::Timestamp { .. } | PropertyType::Date {}
            )
        })
        .map(|prop| prop.id.as_str())
        .filter(|&id| {
            [&keys, &lifecycles, &protected, &policy_read]
                .into_iter()
                .all(|excluded| !BTreeSet::contains(excluded, id))
        })
        .collect()
}

pub(in crate::red_team) fn writes_host_stamp(v2_action: &JsonValue, rule: &JsonValue) -> bool {
    let parsed = parse_v2_bindings(v2_action);
    !parsed.malformed && is_exact_host_audit_stamp_rule(v2_action, &parsed, rule)
}
