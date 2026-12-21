use std::collections::BTreeMap;

use norn_ir::access::ResourceCompareOp;
use norn_ir::v2::claims::{BindingMode, ResourceBinding};
use norn_ir::v2::ty::CoreType;
use norn_ir::{ObjectTypeName, PropertyId};
use tsrs_ast::{Kind, Node};
use tsrs_core::P;

use super::dx::{Registry, names, object_ref};
use super::dx_policy::action_ref;
use super::model::{AbacDecl, AbacRuleDecl, AccessDecl, MakerCheckerDecl, PrincipalMatch};
use super::syntax::Scope;
use crate::compiler::types::CompileError;

const RESERVED_ATTRIBUTES: [&str; 9] = [
    "scope",
    "represents",
    "acted_by",
    "roles",
    "org",
    "entitlement_roles",
    "entitlement_groups",
    "entitlement_kinds",
    "verified_subject",
];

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

pub(super) fn conflict(registry: &Registry, declared: &AccessDecl) -> Option<String> {
    let policies = || registry.locals.access.iter().chain([declared]);
    let mut matched: BTreeMap<&str, (ResourceCompareOp, &str)> = BTreeMap::new();
    for policy in policies() {
        let rules = policy.abac.iter().flat_map(|abac| &abac.rules);
        for found in rules.flat_map(|rule| rule.principal.values()) {
            let (op, first) = *matched
                .entry(found.attribute.as_str())
                .or_insert((found.op, policy.policy_id.as_str()));
            if op != found.op {
                return Some(format!(
                    "principal attribute {:?} is matched as a single value and as a set, in {first} and {}",
                    found.attribute, policy.policy_id
                ));
            }
        }
    }
    for scoped in policies() {
        let rules = scoped.abac.iter().flat_map(|abac| &abac.rules);
        for (index, rule) in rules.enumerate() {
            if !rule.reads && rule.principal.is_empty() {
                continue;
            }
            for (action, role) in rule
                .actions
                .iter()
                .flat_map(|action| rule.roles.iter().map(move |role| (action, role)))
            {
                for other in policies() {
                    let blanket = other.roles.contains(role)
                        && registry.locals.action_access.get(action) == Some(&other.policy_id)
                        && !registry.locals.global_actions.contains(action);
                    let granted = other
                        .grants
                        .get(role)
                        .is_some_and(|actions| actions.contains(action));
                    if blanket || granted {
                        return Some(format!(
                            "abac rule {index} of {} scopes {action} for role {role:?}, and {} of {} permits it on every record",
                            scoped.policy_id,
                            if blanket { "roles" } else { "grants" },
                            other.policy_id
                        ));
                    }
                }
            }
        }
    }
    None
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
        &["roles", "actions", "reads", "resource"],
        &["roles", "resource"],
    )?;
    let roles = names(scope, record.require("roles")?)?;
    let mut actions = Vec::new();
    let mut resource_type: Option<ObjectTypeName> = None;
    let mut global = None;
    if let Some(list) = record.get("actions") {
        for item in scope.list(list)? {
            let action = action_ref(scope, registry, item)?;
            let binding = primary(registry, &action, item)?;
            if binding.mode == BindingMode::Produce {
                return Err(access_error(
                    item,
                    "an abac rule cannot govern an action that creates its primary record",
                ));
            }
            if registry.locals.global_actions.contains(&action) {
                global = Some(item);
            }
            let object_type = binding.object_type.clone();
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
    }
    let reads = record.get("reads");
    if let Some(item) = reads {
        let object_type = object_ref(scope, registry, item)?;
        if registry
            .object(&object_type.0)
            .is_some_and(|object| object.extends.is_some())
        {
            return Err(access_error(
                item,
                "reads names an object type that extends no other",
            ));
        }
        if resource_type
            .as_ref()
            .is_some_and(|seen| *seen != object_type)
        {
            return Err(access_error(
                item,
                "reads names the primary object type of the rule's actions",
            ));
        }
        resource_type = Some(object_type);
    }
    let Some(resource_type) = resource_type else {
        return Err(access_error(
            node,
            "an abac rule names at least one action or reads an object",
        ));
    };
    let mut resource = BTreeMap::new();
    let mut principal = BTreeMap::new();
    let conditions = record.require("resource")?;
    for (name, value, prop) in scope.entries(conditions)? {
        let ty = property(registry, &resource_type, name);
        if scope.deref(value).kind() == Kind::ObjectLiteralExpression {
            if !matches!(ty, Some(CoreType::Text { .. } | CoreType::Enum { .. })) {
                return Err(access_error(
                    prop,
                    format!(
                        "{name:?} is not a text or enum property of {}",
                        resource_type.0
                    ),
                ));
            }
            principal.insert(name.to_owned(), principal_match(scope, value)?);
            continue;
        }
        let literal = scope.string(value)?;
        if !literal_fits(ty, literal) {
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
    if resource.is_empty() && principal.is_empty() {
        return Err(access_error(
            conditions,
            "an abac rule states at least one resource condition",
        ));
    }
    if let Some(item) = global
        && !principal.is_empty()
    {
        return Err(access_error(
            item,
            "a principal-relative rule cannot govern a global action",
        ));
    }
    Ok(AbacRuleDecl {
        roles,
        actions,
        resource_type,
        resource,
        principal,
        reads: reads.is_some(),
    })
}

fn principal_match(scope: &Scope, node: P<Node>) -> Result<PrincipalMatch, CompileError> {
    let record = scope.record(node, &["principal", "match"], &["principal"])?;
    let attribute_node = record.require("principal")?;
    let attribute = scope.string(attribute_node)?;
    let named = attribute
        .bytes()
        .enumerate()
        .all(|(index, byte)| match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'_' => true,
            b'0'..=b'9' => index > 0,
            _ => false,
        });
    if attribute.is_empty() || !named {
        return Err(access_error(
            attribute_node,
            format!("{attribute:?} is not a principal attribute name"),
        ));
    }
    if RESERVED_ATTRIBUTES.contains(&attribute) {
        return Err(access_error(
            attribute_node,
            format!("{attribute:?} is a reserved principal attribute"),
        ));
    }
    let op = match record.get("match") {
        None => ResourceCompareOp::Eq,
        Some(node) => match scope.string(node)? {
            "eq" => ResourceCompareOp::Eq,
            "in" if !matches!(attribute, "id" | "subject_id") => ResourceCompareOp::In,
            _ => {
                return Err(access_error(
                    node,
                    "match is \"eq\", or \"in\" for a string-set attribute",
                ));
            }
        },
    };
    Ok(PrincipalMatch {
        attribute: attribute.to_owned(),
        op,
    })
}

fn primary<'r>(
    registry: &'r Registry,
    action: &str,
    at: P<Node>,
) -> Result<&'r ResourceBinding, CompileError> {
    let bindings =
        registry.locals.action_bindings.get(action).ok_or_else(|| {
            access_error(at, format!("{action} is not a Norn.action declared above"))
        })?;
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
        .object(&object_type.0)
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
