use std::collections::BTreeMap;

use norn_ir::v2::claims::{ActionContractV2, BindingMode};
use norn_ir::v2::decision::{CountBinding, CountEligibility, CountSource, DecisionBasis};
use norn_ir::v2::ty::CoreType;
use tsrs_ast::Node;
use tsrs_core::P;

use super::dx::Registry;
use super::syntax::{Record, Scope, is_dotted_id, is_member_id, is_object_type_name};
use crate::compiler::types::CompileError;

pub(super) fn count_binding(
    scope: &Scope,
    registry: &Registry,
    node: P<Node>,
    contract: &ActionContractV2,
) -> Result<(DecisionBasis, CountBinding), CompileError> {
    let allowed = [
        "kind",
        "subject",
        "authority",
        "actorField",
        "principalField",
        "issuerField",
        "activeField",
        "scopeField",
        "authorityScopeField",
        "eligibility",
        "source",
    ];
    let spec = scope.record(node, &allowed, &["kind", "subject", "authority"])?;
    let basis = match scope.string(spec.require("kind")?)? {
        "beginCount" => DecisionBasis::BeginCount,
        "recordCount" => DecisionBasis::RecordCount,
        name => return Err(name_error(spec.require("kind")?, name)),
    };
    let subject = identifier(scope, spec.require("subject")?)?;
    let authority = identifier(scope, spec.require("authority")?)?;
    let source = spec
        .get("source")
        .map(|source| parse_source(scope, source))
        .transpose()?;
    let binding = if let Some(owner) = spec.get("eligibility") {
        scope.record(
            node,
            &["kind", "subject", "authority", "source", "eligibility"],
            &[],
        )?;
        let ty = super::dx::object_ref(scope, registry, owner)?;
        let grant = registry
            .object(ty.as_str())
            .and_then(|object| object.count_eligibility.as_ref())
            .ok_or_else(|| eligibility_error(owner))?;
        let binding = CountBinding {
            subject,
            authority,
            source,
            eligibility: Some(ty),
            actor_field: grant.actor_field.clone(),
            principal_field: grant.principal_field.clone(),
            issuer_field: grant.issuer_field.clone(),
            active_field: grant.active_field.clone(),
            scope_field: grant.subject_branch_field.clone(),
            authority_scope_field: grant.branch_field.clone(),
        };
        if !grant.permits(contract, basis, &binding) {
            return Err(eligibility_error(owner));
        }
        binding
    } else {
        CountBinding {
            subject,
            authority,
            source,
            eligibility: None,
            actor_field: identifier(scope, spec.require("actorField")?)?,
            principal_field: identifier(scope, spec.require("principalField")?)?,
            issuer_field: identifier(scope, spec.require("issuerField")?)?,
            active_field: identifier(scope, spec.require("activeField")?)?,
            scope_field: identifier(scope, spec.require("scopeField")?)?,
            authority_scope_field: identifier(scope, spec.require("authorityScopeField")?)?,
        }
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
    Ok((basis, binding))
}

fn eligibility_error(node: P<Node>) -> CompileError {
    CompileError::new(
        "NORN-V2-COUNT",
        "countEligibility must name this count action and subject, with no row binding for the authority",
        node,
    )
}

fn qualified_action(scope: &Scope, spec: &Record, key: &str) -> Result<String, CompileError> {
    let node = spec.require(key)?;
    let name = scope.string(node)?;
    if !is_dotted_id(name, 2) {
        return Err(name_error(node, name));
    }
    Ok(name.to_owned())
}

pub(super) fn eligibility(scope: &Scope, node: P<Node>) -> Result<CountEligibility, CompileError> {
    let fields = [
        "beginAction",
        "recordAction",
        "subjectType",
        "actorField",
        "subjectCompanyField",
        "subjectBranchField",
        "principalField",
        "issuerField",
        "activeField",
        "companyField",
        "branchField",
        "grantScopeField",
        "roleField",
        "branchRoles",
        "validFromField",
        "validToField",
    ];
    let spec = scope.record(node, &fields, &fields)?;
    let ty = spec.require("subjectType")?;
    let name = scope.string(ty)?;
    if !is_object_type_name(name) {
        return Err(name_error(ty, name));
    }
    let field = |key| identifier(scope, spec.require(key)?);
    let branch_roles = scope
        .list(spec.require("branchRoles")?)?
        .into_iter()
        .map(|role| scope.string(role).map(str::to_owned))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(CountEligibility {
        begin_action: qualified_action(scope, &spec, "beginAction")?,
        record_action: qualified_action(scope, &spec, "recordAction")?,
        subject_type: norn_ir::ObjectTypeName(name.to_owned()),
        actor_field: field("actorField")?,
        subject_company_field: field("subjectCompanyField")?,
        subject_branch_field: field("subjectBranchField")?,
        principal_field: field("principalField")?,
        issuer_field: field("issuerField")?,
        active_field: field("activeField")?,
        company_field: field("companyField")?,
        branch_field: field("branchField")?,
        grant_scope_field: field("grantScopeField")?,
        role_field: field("roleField")?,
        branch_roles,
        valid_from_field: field("validFromField")?,
        valid_to_field: field("validToField")?,
    })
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
    if let Some(ty) = &binding.eligibility {
        aliases.insert(binding.authority.as_str(), ty);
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
