use std::collections::BTreeMap;

use norn_ir::v2::claims::{ActionContractV2, BindingMode};
use norn_ir::v2::decision::{CountBinding, CountSource, DecisionBasis};
use norn_ir::v2::ty::CoreType;
use tsrs_ast::Node;
use tsrs_core::P;

use super::dx::Registry;
use super::syntax::{Record, Scope, is_member_id};
use crate::compiler::types::CompileError;

pub(super) fn count_binding(
    scope: &Scope,
    registry: &Registry,
    node: P<Node>,
    contract: &ActionContractV2,
) -> Result<(DecisionBasis, CountBinding), CompileError> {
    let fields = [
        "kind",
        "subject",
        "actorField",
        "authority",
        "principalField",
        "issuerField",
        "activeField",
        "scopeField",
        "authorityScopeField",
        "source",
    ];
    let spec = scope.record(
        node,
        &fields,
        &[
            "kind",
            "subject",
            "actorField",
            "authority",
            "principalField",
            "issuerField",
            "activeField",
            "scopeField",
            "authorityScopeField",
        ],
    )?;
    let basis = match scope.string(spec.require("kind")?)? {
        "beginCount" => DecisionBasis::BeginCount,
        "recordCount" => DecisionBasis::RecordCount,
        name => return Err(name_error(spec.require("kind")?, name)),
    };
    let subject = identifier(scope, spec.require("subject")?)?;
    let actor_field = identifier(scope, spec.require("actorField")?)?;
    let authority = identifier(scope, spec.require("authority")?)?;
    let principal_field = identifier(scope, spec.require("principalField")?)?;
    let issuer_field = identifier(scope, spec.require("issuerField")?)?;
    let active_field = identifier(scope, spec.require("activeField")?)?;
    let scope_field = identifier(scope, spec.require("scopeField")?)?;
    let authority_scope_field = identifier(scope, spec.require("authorityScopeField")?)?;
    let source = spec
        .get("source")
        .map(|source| parse_source(scope, source))
        .transpose()?;
    let binding = CountBinding {
        subject,
        actor_field,
        authority,
        principal_field,
        issuer_field,
        active_field,
        scope_field,
        authority_scope_field,
        source,
    };
    if (basis == DecisionBasis::RecordCount) != binding.source.is_some()
        || contract
            .bindings
            .first()
            .is_none_or(|b| b.name != binding.subject)
    {
        return Err(CompileError::new(
            "NORN-V2-LITERAL",
            "bind the count subject first and supply a source only for recordCount",
            node,
        ));
    }
    validate_properties(registry, contract, &binding, node)?;
    refuse_prose(scope, registry, &spec, contract, &binding)?;
    Ok((basis, binding))
}

fn parse_source(scope: &Scope, node: P<Node>) -> Result<CountSource, CompileError> {
    let fields = ["binding", "key", "measurementField"];
    let source = scope.record(node, &fields, &fields)?;
    let binding = identifier(scope, source.require("binding")?)?;
    let measurement_field = identifier(scope, source.require("measurementField")?)?;
    let mut key = BTreeMap::new();
    for (from, to, entry) in scope.entries(source.require("key")?)? {
        if !is_member_id(from) {
            return Err(name_error(entry, from));
        }
        let to = identifier(scope, to)?;
        if key.insert(from.to_owned(), to).is_some() {
            return Err(name_error(entry, from));
        }
    }
    Ok(CountSource {
        binding,
        key,
        measurement_field,
    })
}

fn refuse_prose(
    scope: &Scope,
    registry: &Registry,
    spec: &Record,
    contract: &ActionContractV2,
    binding: &CountBinding,
) -> Result<(), CompileError> {
    let object = |alias: &str| {
        contract
            .bindings
            .iter()
            .find(|resource| resource.name == alias)
            .and_then(|resource| registry.object(resource.object_type.as_str()))
    };
    for (member, alias) in [
        ("actorField", &binding.subject),
        ("scopeField", &binding.subject),
        ("principalField", &binding.authority),
        ("issuerField", &binding.authority),
        ("authorityScopeField", &binding.authority),
    ] {
        let at = spec.require(member)?;
        super::dx_prose::refuse(object(alias), scope.string(at)?, "a count field", at)?;
    }
    if let Some(source) = &binding.source {
        let at = spec.require("source")?;
        for (from, to) in &source.key {
            super::dx_prose::refuse(object(&source.binding), from, "a count source key", at)?;
            super::dx_prose::refuse(object(&binding.subject), to, "a count source key", at)?;
        }
    }
    Ok(())
}

fn validate_properties(
    registry: &Registry,
    contract: &ActionContractV2,
    binding: &CountBinding,
    node: P<Node>,
) -> Result<(), CompileError> {
    let mut aliases = BTreeMap::new();
    for resource in &contract.bindings {
        aliases.insert(resource.name.as_str(), &resource.object_type);
    }
    let require = |alias: &str, property: &str| {
        aliases
            .get(alias)
            .and_then(|object_type| registry.object(object_type.as_str()))
            .is_some_and(|object| object.properties.contains_key(property))
    };
    for (alias, property) in [
        (binding.subject.as_str(), binding.actor_field.as_str()),
        (binding.subject.as_str(), binding.scope_field.as_str()),
        (binding.authority.as_str(), binding.principal_field.as_str()),
        (binding.authority.as_str(), binding.issuer_field.as_str()),
        (binding.authority.as_str(), binding.active_field.as_str()),
        (
            binding.authority.as_str(),
            binding.authority_scope_field.as_str(),
        ),
    ] {
        if !require(alias, property) {
            return Err(CompileError::new(
                "NORN-V2-LITERAL",
                format!("unknown property {alias}.{property} in count binding"),
                node,
            ));
        }
    }
    if let Some(source) = &binding.source {
        let produced = contract
            .bindings
            .iter()
            .find(|resource| resource.mode == BindingMode::Produce)
            .and_then(|resource| registry.object(resource.object_type.as_str()));
        if !produced.is_some_and(|object| {
            object
                .properties
                .get(&source.measurement_field)
                .is_some_and(|property| {
                    matches!(
                        &property.ty,
                        CoreType::Int(_) | CoreType::Decimal(_) | CoreType::Quantity(_)
                    )
                })
        }) || source
            .key
            .keys()
            .any(|property| !require(&source.binding, property))
            || source
                .key
                .values()
                .any(|property| !require(&binding.subject, property))
        {
            return Err(CompileError::new(
                "NORN-V2-LITERAL",
                "unknown property in count source binding or key",
                node,
            ));
        }
    }
    Ok(())
}

fn identifier(scope: &Scope, node: P<Node>) -> Result<String, CompileError> {
    let value = scope.string(node)?;
    if !is_member_id(value) {
        return Err(name_error(node, value));
    }
    Ok(value.to_owned())
}

fn name_error(node: P<Node>, name: &str) -> CompileError {
    CompileError::new(
        "NORN-V2-LITERAL",
        format!("invalid count binding name {name}"),
        node,
    )
}
