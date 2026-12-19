use norn_ir::access::SeparationOfDutiesDecl;
use norn_ir::v2::claims::{BindingMode, ResourceBinding};
use norn_ir::v2::ty::CoreType;
use norn_ir::{ObjectTypeName, PropertyId};
use tsrs_ast::Node;
use tsrs_core::P;

use super::dx::{Registry, names, object_ref};
use super::dx_policy::{action_ref, is_failed_action};
use super::syntax::{Record, Scope, is_member_id};
use crate::compiler::types::CompileError;

const INDEPENDENT_MEMBERS: [&str; 6] = [
    "kind",
    "action",
    "resource",
    "binding",
    "actorFields",
    "cycleField",
];
const PRIOR_APPROVAL_MEMBERS: [&str; 13] = [
    "kind",
    "action",
    "resource",
    "binding",
    "lifecycle",
    "approvalActions",
    "approvalResource",
    "approvalBinding",
    "subjectBindingField",
    "subjectIdField",
    "cycleField",
    "approvalCycleField",
    "immutableTerms",
];
const EMERGENCY_STOP_MEMBERS: [&str; 5] = ["kind", "action", "resource", "binding", "lifecycle"];

pub(super) fn separation_of_duties(
    scope: &Scope,
    registry: &Registry,
    node: P<Node>,
    saw_failed: &mut bool,
) -> Result<Vec<SeparationOfDutiesDecl>, CompileError> {
    let mut out = Vec::new();
    let mut skipped = false;
    for item in scope.list(node)? {
        if let Some(decl) = entry(scope, registry, item, &mut skipped)? {
            out.push(decl);
        }
    }
    if skipped {
        *saw_failed = true;
    }
    if out.is_empty() && !skipped {
        return Err(sod_error(
            node,
            "separationOfDuties declares at least one entry",
        ));
    }
    Ok(out)
}

fn entry(
    scope: &Scope,
    registry: &Registry,
    node: P<Node>,
    saw_failed: &mut bool,
) -> Result<Option<SeparationOfDutiesDecl>, CompileError> {
    let kind_node = scope
        .entries(node)?
        .into_iter()
        .find(|(key, _, _)| *key == "kind")
        .map(|(_, value, _)| value)
        .ok_or_else(|| sod_error(node, "separationOfDuties entry requires `kind`"))?;
    match scope.string(kind_node)? {
        "independentActor" => independent_actor(scope, registry, node, saw_failed),
        "priorApproval" => prior_approval(scope, registry, node, saw_failed),
        "emergencyStop" => emergency_stop(scope, registry, node, saw_failed),
        other => Err(sod_error(
            kind_node,
            format!(
                "unknown separationOfDuties kind {other:?}; expected independentActor, priorApproval, or emergencyStop"
            ),
        )),
    }
}

fn independent_actor(
    scope: &Scope,
    registry: &Registry,
    node: P<Node>,
    saw_failed: &mut bool,
) -> Result<Option<SeparationOfDutiesDecl>, CompileError> {
    let record = scope.record(
        node,
        &INDEPENDENT_MEMBERS,
        &["kind", "action", "actorFields"],
    )?;
    let action_node = record.require("action")?;
    if is_failed_action(scope, registry, action_node) {
        *saw_failed = true;
        return Ok(None);
    }
    let action = action_ref(scope, registry, action_node)?;
    let (binding, resource_type) = resolve_binding(
        scope,
        registry,
        &action,
        action_node,
        &record,
        "resource",
        "binding",
    )?;
    let actor_fields_node = record.require("actorFields")?;
    let mut actor_fields = Vec::new();
    for field in names(scope, actor_fields_node)? {
        if !matches!(
            property(registry, &resource_type, &field),
            Some(CoreType::Text { .. })
        ) {
            return Err(sod_error(
                actor_fields_node,
                format!(
                    "actorField {field:?} is not a required text property of {}",
                    resource_type.0
                ),
            ));
        }
        actor_fields.push(PropertyId(field));
    }
    let cycle_field = optional_property(scope, registry, &resource_type, record.get("cycleField"))?;
    Ok(Some(SeparationOfDutiesDecl::IndependentActor {
        action,
        resource_type,
        binding: Some(binding),
        actor_fields,
        cycle_field,
    }))
}

fn prior_approval(
    scope: &Scope,
    registry: &Registry,
    node: P<Node>,
    saw_failed: &mut bool,
) -> Result<Option<SeparationOfDutiesDecl>, CompileError> {
    let record = scope.record(
        node,
        &PRIOR_APPROVAL_MEMBERS,
        &["kind", "action", "approvalActions"],
    )?;
    let action_node = record.require("action")?;
    if is_failed_action(scope, registry, action_node) {
        *saw_failed = true;
        return Ok(None);
    }
    let action = action_ref(scope, registry, action_node)?;
    let (binding, resource_type) = resolve_binding(
        scope,
        registry,
        &action,
        action_node,
        &record,
        "resource",
        "binding",
    )?;
    let lifecycle = optional_member_prop(scope, record.get("lifecycle"))?;
    let approval_node = record.require("approvalActions")?;
    let mut approval_actions = Vec::new();
    let mut skipped_approval = false;
    for item in scope.list(approval_node)? {
        if is_failed_action(scope, registry, item) {
            skipped_approval = true;
            *saw_failed = true;
            continue;
        }
        approval_actions.push(action_ref(scope, registry, item)?);
    }
    if approval_actions.is_empty() {
        if skipped_approval {
            return Ok(None);
        }
        return Err(sod_error(
            approval_node,
            "priorApproval requires at least one approval action",
        ));
    }
    let (approval_resource_type, approval_binding) = resolve_approval_target(
        scope,
        registry,
        &action,
        action_node,
        &resource_type,
        &record,
    )?;
    let app_ty = approval_resource_type.as_ref().unwrap_or(&resource_type);
    let subject_binding_field =
        optional_prop_or_link(scope, registry, app_ty, record.get("subjectBindingField"))?;
    let subject_id_field = optional_property(
        scope,
        registry,
        &resource_type,
        record.get("subjectIdField"),
    )?;
    let cycle_field = optional_property(scope, registry, &resource_type, record.get("cycleField"))?;
    let approval_cycle_field =
        optional_property(scope, registry, app_ty, record.get("approvalCycleField"))?;
    let immutable_terms = optional_immutable_terms(
        scope,
        registry,
        &resource_type,
        record.get("immutableTerms"),
    )?;
    Ok(Some(SeparationOfDutiesDecl::PriorApproval {
        action,
        resource_type,
        binding: Some(binding),
        lifecycle,
        approval_actions,
        approval_resource_type,
        approval_binding,
        subject_binding_field,
        subject_id_field,
        cycle_field,
        approval_cycle_field,
        immutable_terms,
    }))
}

fn optional_immutable_terms(
    scope: &Scope,
    registry: &Registry,
    resource_type: &ObjectTypeName,
    node: Option<P<Node>>,
) -> Result<Vec<PropertyId>, CompileError> {
    let Some(list) = node else {
        return Ok(Vec::new());
    };
    let mut terms = Vec::new();
    for item in scope.list(list)? {
        let field = scope.string(item)?;
        if property(registry, resource_type, field).is_none() {
            return Err(sod_error(
                item,
                format!("{field:?} is not a property of {}", resource_type.0),
            ));
        }
        terms.push(PropertyId(field.to_owned()));
    }
    Ok(terms)
}

fn emergency_stop(
    scope: &Scope,
    registry: &Registry,
    node: P<Node>,
    saw_failed: &mut bool,
) -> Result<Option<SeparationOfDutiesDecl>, CompileError> {
    let record = scope.record(node, &EMERGENCY_STOP_MEMBERS, &["kind", "action"])?;
    let action_node = record.require("action")?;
    if is_failed_action(scope, registry, action_node) {
        *saw_failed = true;
        return Ok(None);
    }
    let action = action_ref(scope, registry, action_node)?;
    let (binding, resource_type) = resolve_binding(
        scope,
        registry,
        &action,
        action_node,
        &record,
        "resource",
        "binding",
    )?;
    let lifecycle = optional_member_prop(scope, record.get("lifecycle"))?;
    Ok(Some(SeparationOfDutiesDecl::EmergencyStop {
        action,
        resource_type,
        binding: Some(binding),
        lifecycle,
    }))
}

fn resolve_approval_target(
    scope: &Scope,
    registry: &Registry,
    action: &str,
    action_node: P<Node>,
    resource_type: &ObjectTypeName,
    record: &Record,
) -> Result<(Option<ObjectTypeName>, Option<String>), CompileError> {
    let has_app_res = record.get("approvalResource").is_some();
    let has_app_bind = record.get("approvalBinding").is_some();
    if !has_app_res && !has_app_bind {
        return Ok((None, None));
    }
    let (binding, app_ty) = resolve_binding(
        scope,
        registry,
        action,
        action_node,
        record,
        "approvalResource",
        "approvalBinding",
    )?;
    let res = (&app_ty != resource_type).then_some(app_ty);
    Ok((res, Some(binding)))
}

fn resolve_binding(
    scope: &Scope,
    registry: &Registry,
    action: &str,
    action_node: P<Node>,
    record: &Record,
    resource_key: &str,
    binding_key: &str,
) -> Result<(String, ObjectTypeName), CompileError> {
    let bindings = registry.locals.action_bindings.get(action).ok_or_else(|| {
        sod_error(
            action_node,
            format!("{action} is not a Norn.action declared above"),
        )
    })?;
    let explicit_resource = match record.get(resource_key) {
        Some(node) => Some((object_ref(scope, registry, node)?, node)),
        None => None,
    };
    if let Some(binding_node) = record.get(binding_key) {
        let name = scope.string(binding_node)?;
        let found = bindings
            .iter()
            .find(|b| b.name == name && b.mode != BindingMode::Produce)
            .ok_or_else(|| {
                sod_error(
                    binding_node,
                    format!("{action} has no non-produce binding named {name:?}"),
                )
            })?;
        if let Some((ref expected, res_node)) = explicit_resource
            && found.object_type != *expected
        {
            return Err(sod_error(
                res_node,
                format!(
                    "binding {name:?} of {action} has type {}, not {}",
                    found.object_type.0, expected.0
                ),
            ));
        }
        return Ok((found.name.clone(), found.object_type.clone()));
    }
    if let Some((expected, res_node)) = explicit_resource {
        let matches: Vec<&ResourceBinding> = bindings
            .iter()
            .filter(|b| b.mode != BindingMode::Produce && b.object_type == expected)
            .collect();
        return match matches.as_slice() {
            [single] => Ok((single.name.clone(), single.object_type.clone())),
            [] => Err(sod_error(
                res_node,
                format!("{action} binds no existing object of type {}", expected.0),
            )),
            _ => Err(sod_error(
                res_node,
                format!(
                    "{action} binds multiple rows of {}; name `binding` explicitly",
                    expected.0
                ),
            )),
        };
    }
    let primary = BindingMode::PRIMARY_ORDER
        .into_iter()
        .filter(|mode| *mode != BindingMode::Produce)
        .find_map(|mode| bindings.iter().find(|b| b.mode == mode))
        .ok_or_else(|| sod_error(action_node, format!("{action} binds no existing resource")))?;
    Ok((primary.name.clone(), primary.object_type.clone()))
}

fn optional_member_prop(
    scope: &Scope,
    node: Option<P<Node>>,
) -> Result<Option<PropertyId>, CompileError> {
    let Some(node) = node else {
        return Ok(None);
    };
    let name = scope.string(node)?;
    if !is_member_id(name) {
        return Err(sod_error(node, format!("invalid property name {name:?}")));
    }
    Ok(Some(PropertyId(name.to_owned())))
}

fn optional_property(
    scope: &Scope,
    registry: &Registry,
    object_type: &ObjectTypeName,
    node: Option<P<Node>>,
) -> Result<Option<PropertyId>, CompileError> {
    let Some(node) = node else {
        return Ok(None);
    };
    let name = scope.string(node)?;
    if property(registry, object_type, name).is_none() {
        return Err(sod_error(
            node,
            format!("{name:?} is not a property of {}", object_type.0),
        ));
    }
    Ok(Some(PropertyId(name.to_owned())))
}

fn optional_prop_or_link(
    scope: &Scope,
    registry: &Registry,
    object_type: &ObjectTypeName,
    node: Option<P<Node>>,
) -> Result<Option<PropertyId>, CompileError> {
    let Some(node) = node else {
        return Ok(None);
    };
    let name = scope.string(node)?;
    let has_prop = property(registry, object_type, name).is_some();
    let has_link = registry
        .object(&object_type.0)
        .is_some_and(|decl| decl.links.contains_key(name));
    if !has_prop && !has_link {
        return Err(sod_error(
            node,
            format!("{name:?} is not a property or link of {}", object_type.0),
        ));
    }
    Ok(Some(PropertyId(name.to_owned())))
}

fn property<'r>(
    registry: &'r Registry,
    object_type: &ObjectTypeName,
    name: &str,
) -> Option<&'r CoreType> {
    registry
        .object(&object_type.0)
        .and_then(|decl| decl.properties.get(name))
        .map(|prop| &prop.ty)
}

fn sod_error(node: P<Node>, message: impl Into<String>) -> CompileError {
    CompileError::new("NORN-V2-ACCESS", message, node)
}
