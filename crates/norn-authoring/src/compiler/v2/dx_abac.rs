#![doc = " `abac` of `Norn.access`: maker-checker separations and resource-attribute"]
#![doc = " permits, both over an action's primary resource (its first consumed, then"]
#![doc = " pinned, then produced binding), the resource its permit rule governs."]
#![doc = ""]
#![doc = " A maker-checker names the text property recording who requested the"]
#![doc = " object; the policy refuses a runner whose subject id equals it. A rule"]
#![doc = " permits extra roles on resources whose text or enum properties equal the"]
#![doc = " stated literals. Both lower to checker-native `resource` conditions and"]
#![doc = " ride in the policy's v2 extension for runtime enforcement."]

use std::collections::BTreeMap;

use norn_ir::v2::claims::{BindingMode, ResourceBinding};
use norn_ir::v2::ty::CoreType;
use norn_ir::{ObjectTypeName, PropertyId};
use tsrs_ast::Node;
use tsrs_core::P;

use super::dx::{Registry, names};
use super::dx_policy::action_ref;
use super::model::{AbacDecl, AbacRuleDecl, MakerCheckerDecl};
use super::syntax::Scope;
use crate::compiler::types::CompileError;

#[doc = " Lowers the `abac` member of one `Norn.access` spec."]
pub(super) fn abac(
    scope: &Scope,
    registry: &Registry,
    node: P<Node>,
) -> Result<AbacDecl, CompileError> {
    let record = scope.record(node, &["makerChecker", "rules"], &[])?;
    let mut decl = AbacDecl {
        maker_checker: Vec::new(),
        rules: Vec::new(),
    };
    if let Some(list) = record.get("makerChecker") {
        for item in scope.list(list)? {
            decl.maker_checker
                .push(maker_checker(scope, registry, item)?);
        }
    }
    if let Some(list) = record.get("rules") {
        for item in scope.list(list)? {
            decl.rules.push(rule(scope, registry, item)?);
        }
    }
    if decl.maker_checker.is_empty() && decl.rules.is_empty() {
        return Err(access_error(
            node,
            "abac declares at least one makerChecker or rules entry",
        ));
    }
    Ok(decl)
}

fn maker_checker(
    scope: &Scope,
    registry: &Registry,
    node: P<Node>,
) -> Result<MakerCheckerDecl, CompileError> {
    let record = scope.record(
        node,
        &["action", "requesterField", "binding"],
        &["action", "requesterField"],
    )?;
    let action_node = record.require("action")?;
    let action = action_ref(scope, registry, action_node)?;
    let primary = primary(registry, &action, action_node)?;
    if let Some(binding) = record.get("binding")
        && scope.string(binding)? != primary.name
    {
        return Err(access_error(
            binding,
            format!(
                "maker-checker separates on the primary resource of {action}, binding {:?}",
                primary.name
            ),
        ));
    }
    let field_node = record.require("requesterField")?;
    let field = scope.string(field_node)?;
    if !matches!(
        property(registry, &primary.object_type, field),
        Some(CoreType::Text { .. })
    ) {
        return Err(access_error(
            field_node,
            format!(
                "requesterField {field:?} is not a required text property of {}",
                primary.object_type.0
            ),
        ));
    }
    Ok(MakerCheckerDecl {
        action,
        binding: primary.name.clone(),
        object_type: primary.object_type.clone(),
        requester_field: PropertyId(field.to_owned()),
    })
}

fn rule(scope: &Scope, registry: &Registry, node: P<Node>) -> Result<AbacRuleDecl, CompileError> {
    let record = scope.record(
        node,
        &["roles", "actions", "resource"],
        &["roles", "actions"],
    )?;
    let roles = names(scope, record.require("roles")?)?;
    let mut actions = Vec::new();
    let mut resource_type: Option<ObjectTypeName> = None;
    for item in scope.list(record.require("actions")?)? {
        let action = action_ref(scope, registry, item)?;
        let object_type = primary(registry, &action, item)?.object_type.clone();
        if resource_type
            .as_ref()
            .is_some_and(|seen| *seen != object_type)
        {
            return Err(access_error(
                item,
                "every action of one abac rule governs the same primary object type",
            ));
        }
        resource_type = Some(object_type);
        actions.push(action);
    }
    let Some(resource_type) = resource_type else {
        return Err(access_error(node, "an abac rule names at least one action"));
    };
    let mut resource = BTreeMap::new();
    if let Some(node) = record.get("resource") {
        for (name, value, prop) in scope.entries(node)? {
            let literal = scope.string(value)?;
            if !literal_fits(property(registry, &resource_type, name), literal) {
                return Err(access_error(
                    prop,
                    format!(
                        "{name:?} = {literal:?} is not a value of a text or enum property of {}",
                        resource_type.0
                    ),
                ));
            }
            resource.insert(name.to_owned(), literal.to_owned());
        }
    }
    Ok(AbacRuleDecl {
        roles,
        actions,
        resource_type,
        resource,
    })
}

#[doc = " The primary binding of a module action: its first consumed, then pinned, then produced binding."]
fn primary<'r>(
    registry: &'r Registry,
    action: &str,
    at: P<Node>,
) -> Result<&'r ResourceBinding, CompileError> {
    let bindings = registry
        .action_bindings
        .get(action)
        .ok_or_else(|| access_error(at, format!("{action} is not a Norn.action declared above")))?;
    BindingMode::PRIMARY_ORDER
        .into_iter()
        .find_map(|mode| bindings.iter().find(|binding| binding.mode == mode))
        .ok_or_else(|| access_error(at, format!("{action} binds no resource")))
}

fn property<'r>(
    registry: &'r Registry,
    object_type: &ObjectTypeName,
    name: &str,
) -> Option<&'r CoreType> {
    registry
        .objects
        .get(&object_type.0)
        .and_then(|decl| decl.properties.get(name))
        .map(|prop| &prop.ty)
}

fn access_error(node: P<Node>, message: impl Into<String>) -> CompileError {
    CompileError::new("NORN-V2-ACCESS", message, node)
}

fn literal_fits(ty: Option<&CoreType>, literal: &str) -> bool {
    match ty {
        Some(CoreType::Text { max_bytes }) => {
            u32::try_from(literal.len()).is_ok_and(|len| len <= *max_bytes)
        }
        Some(CoreType::Enum { values }) => values.contains(literal),
        Some(_) | None => false,
    }
}
