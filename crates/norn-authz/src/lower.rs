#![doc = " `AccessIR` → Cedar policy compiler."]
#![doc = ""]
#![doc = " Every [`AccessRule`] lowers to exactly one Cedar `permit`:"]
#![doc = ""]
#![doc = " ```text"]
#![doc = " @id(\"<ruleId>\")"]
#![doc = " permit ("]
#![doc = "   principal is Norn::Actor,"]
#![doc = "   action in [Norn::Action::\"<actionId>\", ...],"]
#![doc = "   resource is <a::b::Type>"]
#![doc = " )"]
#![doc = " when {"]
#![doc = "   principal.scope == context.scope &&"]
#![doc = "   resource.scope == context.scope &&"]
#![doc = "   context.scope has tenant &&          // one per listed optional dimension"]
#![doc = "   <allOf conjuncts, in order>"]
#![doc = " };"]
#![doc = " ```"]
#![doc = ""]
#![doc = " The first two lines are the **mandatory structural scope conjunct**: they"]
#![doc = " are emitted for every rule and cannot be weakened by the IR. Cedar is"]
#![doc = " default-deny and the compiler emits no `forbid`, so a request is allowed"]
#![doc = " only by a rule whose whole conjunction holds; zero rules deny everything."]
#![doc = ""]
#![doc = " Identifiers and literals from the IR are never spliced as Cedar syntax:"]
#![doc = " entity references are rendered by `cedar-policy`'s `EntityUid` printer,"]
#![doc = " attribute names and strings as escaped string literals (`resource[\"role\"]`,"]
#![doc = " `context has \"name\"`), with the same `escape_debug` escaping Cedar's own"]
#![doc = " printer uses."]

use std::collections::{BTreeMap, BTreeSet};
use std::str::FromStr;
use std::sync::OnceLock;

use cedar_policy::EntityTypeName;
use norn_ir::access::{
    AccessCondition, AccessIr, AccessLiteral, AccessRule, CompareOp, ContextCondition,
    EntitlementMatchKind, MarkingCondition, PrincipalAttributeOperand, RelCondition, RelEndpoint,
    ResourceCompareOp, ResourceCondition, ResourceOperand, RoleCondition, ScopeDimension,
};
use norn_projections::{CedarAttribute, CedarPrincipalAttribute, CedarSchemaProjection};

use crate::admit::{CompiledPolicy, ValidatedPolicySet, admit};
use crate::base::AuthzSchema;
use crate::diag::{AuthzCode, AuthzDiagnostic, AuthzError};
use crate::grants::cached_uid;
use crate::request::EntitlementCatalog;

mod generic;

pub use self::generic::expand_generic_access_rules;
use self::generic::{entitlement_kind_spec, lower_generic_rules};

#[doc = " Cedar entity type of every principal."]
pub const ACTOR_TYPE: &str = "Norn::Actor";
#[doc = " Cedar entity type of roles; an actor is a member of its roles."]
pub const ROLE_TYPE: &str = "Norn::Role";
#[doc = " Cedar entity type of every action."]
pub const ACTION_TYPE: &str = "Norn::Action";
#[doc = " The context value, principal attribute, and resource attribute holding a"]
#[doc = " `Norn::Scope`. Reserved: a context condition may not name it."]
pub const SCOPE_ATTRIBUTE: &str = "scope";
#[doc = " Synthetic resource type used for per-marking authorization."]
pub const MARKING_RESOURCE_TYPE: &str = "norn.Marking";
#[doc = " Scoped capability and `AccessIR` action for revealing marked values."]
pub const REVEAL_ACTION_ID: &str = "norn.reveal";
#[doc = " Scoped capability and `AccessIR` action for declassifying marked values."]
pub const DECLASSIFY_ACTION_ID: &str = "norn.declassify";
#[doc = " Entity literal whose `scope` attribute is typed `Norn::Scope` in the base"]
#[doc = " fragment; used only by the admission-time scope-type probe."]
const SCOPE_WITNESS: &str = r#"Norn::ScopeWitness::"scope""#;

static ACTION_NAME: OnceLock<Option<EntityTypeName>> = OnceLock::new();
static ROLE_NAME: OnceLock<Option<EntityTypeName>> = OnceLock::new();

#[doc = " Compile an `AccessIR` document and admit the result at T2: lower every rule"]
#[doc = " to one Cedar `permit`, then parse and strictly validate the set against"]
#[doc = " `schema`."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = ""]
#[doc = " Structural findings (`authz.access.*`) for every malformed rule, reported"]
#[doc = " together; otherwise the admission findings of [`AuthzSchema`] validation"]
#[doc = " (`authz.policy.invalid`, `authz.policy.lint`)."]
pub fn compile(schema: &AuthzSchema, access: &AccessIr) -> Result<ValidatedPolicySet, AuthzError> {
    compile_all(schema, std::slice::from_ref(access))
}

#[doc = " [`compile`] for several `AccessIR` documents admitted together (for"]
#[doc = " example every `policy` artifact of a definition set), into one policy set."]
#[doc = " Policy ids must be unique across the documents."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = ""]
#[doc = " As [`compile`]; a repeated `policyId` is `authz.access.rule_duplicate`."]
pub fn compile_all(
    schema: &AuthzSchema,
    documents: &[AccessIr],
) -> Result<ValidatedPolicySet, AuthzError> {
    compile_all_with_projection(schema, documents, None, None)
}

#[doc = " Compile several `AccessIR` documents with the metadata emitted by the"]
#[doc = " `EntityIR` → Cedar projection. Resource comparisons and ontology links are"]
#[doc = " admitted only when this metadata identifies their declared kinds."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = ""]
#[doc = " As [`compile_all`], plus stable findings for unprojected resource"]
#[doc = " conditions, unsupported relations, and decimal comparisons."]
pub fn compile_all_projected(
    schema: &AuthzSchema,
    documents: &[AccessIr],
    projection: &CedarSchemaProjection,
) -> Result<ValidatedPolicySet, AuthzError> {
    let catalog = EntitlementCatalog::from_projection(projection);
    compile_all_with_projection(schema, documents, Some(projection), Some(&catalog))
}

#[doc = " Compile projected `AccessIR` and expand its fixed generic entitlement rules"]
#[doc = " against the admitted type/action pairs. Source entitlement rows never"]
#[doc = " create or change Cedar policies."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = ""]
#[doc = " Rejects a catalog that differs from the admitted projection, invalid rule"]
#[doc = " templates, or policies that fail Cedar parsing and strict validation."]
pub fn compile_all_projected_with_entitlements(
    schema: &AuthzSchema,
    documents: &[AccessIr],
    projection: &CedarSchemaProjection,
    catalog: &EntitlementCatalog,
) -> Result<ValidatedPolicySet, AuthzError> {
    if catalog != &EntitlementCatalog::from_projection(projection) {
        return Err(AuthzError::one(
            AuthzCode::AccessGenericRuleInvalid,
            "entitlement catalog does not match the admitted Cedar projection",
        ));
    }
    compile_all_with_projection(schema, documents, Some(projection), Some(catalog))
}

#[doc = " Infer the Cedar types of all trusted principal attributes referenced by"]
#[doc = " resource conditions. The resource property's projected scalar type supplies"]
#[doc = " the value type; `eq`/`ne` infer a scalar and `in` infers a set."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = ""]
#[doc = " Returns stable `AccessIR` diagnostics for an absent/unprojected property,"]
#[doc = " decimal or link property, invalid/reserved principal name, unsupported"]
#[doc = " operator, or conflicting uses across policies."]
pub fn infer_principal_attributes(
    documents: &[AccessIr],
    projection: &CedarSchemaProjection,
) -> Result<BTreeMap<String, CedarPrincipalAttribute>, AuthzError> {
    infer_principal_attributes_with_projection(documents, Some(projection))
}

fn infer_principal_attributes_with_projection(
    documents: &[AccessIr],
    projection: Option<&CedarSchemaProjection>,
) -> Result<BTreeMap<String, CedarPrincipalAttribute>, AuthzError> {
    let mut inferred: BTreeMap<String, CedarPrincipalAttribute> = BTreeMap::new();
    let mut diagnostics = Vec::new();
    for document in documents {
        if !document.generic_rules.is_empty()
            && let Some(diagnostic) = register_principal_attribute(
                &mut inferred,
                "entitlement_kinds",
                CedarPrincipalAttribute::StringSet,
            )
        {
            diagnostics.push(diagnostic.for_policy(&document.policy_id));
        }
        for rule in &document.rules {
            for condition in &rule.all_of {
                let AccessCondition::Resource(resource) = condition else {
                    continue;
                };
                let ResourceOperand::PrincipalAttribute(principal) = &resource.value else {
                    continue;
                };
                let policy = format!("{}/{}", document.policy_id, rule.rule_id);
                match inferred_principal_attribute(
                    rule.resource_type.as_str(),
                    resource,
                    principal,
                    projection,
                ) {
                    Ok((name, expected)) => {
                        if let Some(diagnostic) =
                            register_principal_attribute(&mut inferred, &name, expected)
                        {
                            diagnostics.push(diagnostic.for_policy(policy));
                        }
                    }
                    Err(diagnostic) => diagnostics.push(diagnostic.for_policy(policy)),
                }
            }
        }
    }
    if diagnostics.is_empty() {
        Ok(inferred)
    } else {
        Err(AuthzError::new(diagnostics))
    }
}

pub(crate) fn is_reserved_principal_attribute(name: &str) -> bool {
    matches!(
        name,
        SCOPE_ATTRIBUTE
            | "represents"
            | "acted_by"
            | "entitlement_kinds"
            | "entitlement_roles"
            | "entitlement_groups"
    )
}

pub(crate) fn validate_principal_attribute_name(name: &str) -> Result<(), AuthzDiagnostic> {
    if !is_context_name(name) {
        return Err(AuthzDiagnostic::new(
            AuthzCode::AccessNameInvalid,
            format!("principal attribute '{name}' is not an identifier ([A-Za-z_][A-Za-z0-9_]*)"),
        ));
    }
    if is_reserved_principal_attribute(name) {
        return Err(AuthzDiagnostic::new(
            AuthzCode::AccessPrincipalReserved,
            format!("principal attribute '{name}' is reserved"),
        ));
    }
    Ok(())
}

fn push_diag(diagnostics: &mut Vec<AuthzDiagnostic>, code: AuthzCode, message: impl Into<String>) {
    diagnostics.push(AuthzDiagnostic::new(code, message));
}

#[derive(Clone, Copy)]
enum ScalarKind {
    Bool,
    Long,
    String,
}

fn projected_scalar_attribute(
    resource_type: &str,
    property: &str,
    projection: Option<&CedarSchemaProjection>,
    missing_projection_msg: &str,
    decimal_msg: &str,
    missing_property_msg: &str,
) -> Result<ScalarKind, AuthzDiagnostic> {
    if !is_context_name(property) {
        return Err(AuthzDiagnostic::new(
            AuthzCode::AccessNameInvalid,
            format!("resource property '{property}' is not an identifier ([A-Za-z_][A-Za-z0-9_]*)"),
        ));
    }
    let Some(projection) = projection else {
        return Err(AuthzDiagnostic::new(
            AuthzCode::AccessProjectionRequired,
            missing_projection_msg,
        ));
    };
    match projection
        .attributes
        .get(resource_type)
        .and_then(|attributes| attributes.get(property))
    {
        Some(CedarAttribute::Bool) => Ok(ScalarKind::Bool),
        Some(CedarAttribute::Long) => Ok(ScalarKind::Long),
        Some(CedarAttribute::String) => Ok(ScalarKind::String),
        Some(CedarAttribute::Decimal) => Err(AuthzDiagnostic::new(
            AuthzCode::AccessDecimalComparison,
            decimal_msg,
        )),
        Some(CedarAttribute::Link { .. }) => Err(AuthzDiagnostic::new(
            AuthzCode::AccessNameInvalid,
            format!("resource property '{resource_type}.{property}' is a link, not a scalar"),
        )),
        None => Err(AuthzDiagnostic::new(
            AuthzCode::AccessNameInvalid,
            missing_property_msg,
        )),
    }
}

fn inferred_principal_attribute(
    resource_type: &str,
    resource: &ResourceCondition,
    principal: &PrincipalAttributeOperand,
    projection: Option<&CedarSchemaProjection>,
) -> Result<(String, CedarPrincipalAttribute), AuthzDiagnostic> {
    let property = resource.name.as_str();
    let kind = projected_scalar_attribute(
        resource_type,
        property,
        projection,
        "principal comparisons require EntityIR Cedar projection metadata",
        &format!(
            "decimal property '{resource_type}.{property}' cannot be compared to a principal attribute"
        ),
        &format!("'{resource_type}.{property}' is not a projected scalar property"),
    )?;
    let expected = match (kind, resource.op) {
        (ScalarKind::Bool, ResourceCompareOp::Eq | ResourceCompareOp::Ne) => {
            CedarPrincipalAttribute::Bool
        }
        (ScalarKind::Long, ResourceCompareOp::Eq | ResourceCompareOp::Ne) => {
            CedarPrincipalAttribute::Long
        }
        (ScalarKind::String, ResourceCompareOp::Eq | ResourceCompareOp::Ne) => {
            CedarPrincipalAttribute::String
        }
        (ScalarKind::Bool, ResourceCompareOp::In) => CedarPrincipalAttribute::BoolSet,
        (ScalarKind::Long, ResourceCompareOp::In) => CedarPrincipalAttribute::LongSet,
        (ScalarKind::String, ResourceCompareOp::In) => CedarPrincipalAttribute::StringSet,
        (
            ScalarKind::Bool | ScalarKind::Long | ScalarKind::String,
            ResourceCompareOp::Lt
            | ResourceCompareOp::Le
            | ResourceCompareOp::Gt
            | ResourceCompareOp::Ge,
        ) => {
            return Err(AuthzDiagnostic::new(
                AuthzCode::AccessPrincipalOperator,
                "principal operands support only `eq`, `ne`, and `in`",
            ));
        }
    };
    let name = principal.principal_attribute.as_str();
    validate_principal_attribute_name(name)?;
    Ok((name.to_owned(), expected))
}

fn register_principal_attribute(
    inferred: &mut BTreeMap<String, CedarPrincipalAttribute>,
    name: &str,
    expected: CedarPrincipalAttribute,
) -> Option<AuthzDiagnostic> {
    match inferred.get(name) {
        Some(previous) if *previous != expected => Some(AuthzDiagnostic::new(
            AuthzCode::AccessPrincipalConflict,
            format!(
                "principal attribute '{name}' is inferred as both {previous:?} and {expected:?}"
            ),
        )),
        Some(_) => None,
        None => {
            inferred.insert(name.to_owned(), expected);
            None
        }
    }
}

fn compile_all_with_projection(
    schema: &AuthzSchema,
    documents: &[AccessIr],
    projection: Option<&CedarSchemaProjection>,
    catalog: Option<&EntitlementCatalog>,
) -> Result<ValidatedPolicySet, AuthzError> {
    let principal_attributes = infer_principal_attributes_with_projection(documents, projection)?;
    if let Some(projection) = projection
        && projection.principal_attributes != principal_attributes
    {
        return Err(AuthzError::one(
            AuthzCode::AccessPrincipalProjectionRequired,
            format!(
                "Cedar projection principal attributes {:?} do not match inferred attributes {:?}",
                projection.principal_attributes, principal_attributes
            ),
        ));
    }

    let mut diagnostics = Vec::new();
    let mut compiled = Vec::new();
    let mut policy_ids = BTreeSet::new();
    for access in documents {
        if !policy_ids.insert(access.policy_id.as_str()) {
            diagnostics.push(AuthzDiagnostic::new(
                AuthzCode::AccessRuleDuplicate,
                format!("policy id '{}' is declared twice", access.policy_id),
            ));
            continue;
        }
        lower_document(access, projection, catalog, &mut compiled, &mut diagnostics);
    }
    if !diagnostics.is_empty() {
        return Err(AuthzError::new(diagnostics));
    }
    admit(schema, compiled)
}

fn has_entitlement_condition(conditions: &[AccessCondition]) -> bool {
    conditions
        .iter()
        .any(|condition| matches!(condition, AccessCondition::Entitlement(_)))
}

fn lower_document(
    access: &AccessIr,
    projection: Option<&CedarSchemaProjection>,
    catalog: Option<&EntitlementCatalog>,
    compiled: &mut Vec<CompiledPolicy>,
    diagnostics: &mut Vec<AuthzDiagnostic>,
) {
    if access.policy_id.trim().is_empty() {
        push_diag(diagnostics, AuthzCode::AccessIdEmpty, "policyId is empty");
    }
    let mut seen = BTreeSet::new();
    for rule in &access.rules {
        let id = format!("{}/{}", access.policy_id, rule.rule_id);
        if !seen.insert(rule.rule_id.as_str()) {
            diagnostics.push(
                AuthzDiagnostic::new(
                    AuthzCode::AccessRuleDuplicate,
                    format!("rule id '{}' is declared twice", rule.rule_id),
                )
                .for_policy(id.as_str()),
            );
            continue;
        }
        if has_entitlement_condition(&rule.all_of) {
            diagnostics.push(
                AuthzDiagnostic::new(
                    AuthzCode::AccessGenericRuleInvalid,
                    "entitlement conditions are only valid in the three fixed generic rules",
                )
                .for_policy(id.as_str()),
            );
            continue;
        }
        let mut rule_diagnostics = Vec::new();
        let lowered = lower_rule(rule, projection, &mut rule_diagnostics);
        CompiledPolicy::record(
            id,
            &access.policy_id,
            &rule.rule_id,
            &rule.actions,
            lowered,
            false,
            rule_diagnostics,
            compiled,
            diagnostics,
        );
    }
    lower_generic_rules(
        access,
        projection,
        catalog,
        &mut seen,
        compiled,
        diagnostics,
    );
}

#[doc = " Lower one rule to its policy text, its scope-type probe, and its Cedar"]
#[doc = " resource entity type name. Findings go to `diagnostics`; the texts are"]
#[doc = " meaningful only when none were pushed."]
fn lower_rule(
    rule: &AccessRule,
    projection: Option<&CedarSchemaProjection>,
    diagnostics: &mut Vec<AuthzDiagnostic>,
) -> (String, String, String) {
    if rule.rule_id.trim().is_empty() {
        push_diag(diagnostics, AuthzCode::AccessIdEmpty, "ruleId is empty");
    }
    if rule.actions.is_empty() {
        push_diag(
            diagnostics,
            AuthzCode::AccessActionsEmpty,
            "a rule must permit at least one action",
        );
    }
    let actions: Vec<String> = rule
        .actions
        .iter()
        .filter_map(|action| cached_entity_uid(&ACTION_NAME, ACTION_TYPE, action, diagnostics))
        .collect();
    let resource = parse_cedar_type_name(rule.resource_type.as_str(), diagnostics)
        .map(|name| name.to_string());

    let mut conjuncts = scope_conjuncts(&rule.scope.dimensions, diagnostics);
    let has_marking_condition = rule
        .all_of
        .iter()
        .any(|condition| matches!(condition, AccessCondition::Marking(_)));
    if has_marking_condition {
        if rule.resource_type.as_str() != MARKING_RESOURCE_TYPE {
            push_diag(
                diagnostics,
                AuthzCode::AccessMarkingResource,
                format!("a marking condition requires resourceType '{MARKING_RESOURCE_TYPE}'"),
            );
        }
        if rule
            .actions
            .iter()
            .any(|action| !matches!(action.as_str(), REVEAL_ACTION_ID | DECLASSIFY_ACTION_ID))
        {
            push_diag(
                diagnostics,
                AuthzCode::AccessMarkingAction,
                format!(
                    "a marking condition is only valid for '{REVEAL_ACTION_ID}' or '{DECLASSIFY_ACTION_ID}'"
                ),
            );
        }
    }
    for condition in &rule.all_of {
        if let Some(conjunct) = lower_condition(
            condition,
            rule.resource_type.as_str(),
            projection,
            diagnostics,
        ) {
            conjuncts.push(conjunct);
        }
    }

    let resource_type = resource.unwrap_or_default();
    let head = format!(
        "permit (\n  principal is {ACTOR_TYPE},\n  action in [{actions}],\n  resource is {resource_type}\n)",
        actions = actions.join(", "),
    );
    let text = format!(
        "@id({id})\n{head}\nwhen {{\n  {when}\n}};\n",
        id = string_literal(&rule.rule_id),
        when = conjuncts.join(" &&\n  "),
    );
    (text, scope_type_probe(&head), resource_type)
}

#[doc = " A validation-only policy over the same head that type-checks only when the"]
#[doc = " principal, resource, and context `scope` are all exactly `Norn::Scope`:"]
#[doc = " each is compared with the base fragment's `Norn::ScopeWitness` attribute,"]
#[doc = " and strict validation rejects `==` between different types. Never"]
#[doc = " admitted or evaluated."]
fn scope_type_probe(head: &str) -> String {
    let witness = format!("{SCOPE_WITNESS}.{SCOPE_ATTRIBUTE}");
    let when = ["principal", "resource", "context"]
        .map(|subject| format!("{subject}.{SCOPE_ATTRIBUTE} == {witness}"))
        .join(" &&\n  ");
    format!("{head}\nwhen {{\n  {when}\n}};\n")
}

#[doc = " The mandatory structural scope conjunct: exact three-way scope equality,"]
#[doc = " then presence of every listed optional dimension in the request scope."]
fn scope_conjuncts(
    dimensions: &[ScopeDimension],
    diagnostics: &mut Vec<AuthzDiagnostic>,
) -> Vec<String> {
    let listed: BTreeSet<ScopeDimension> = dimensions.iter().copied().collect();
    if !listed.contains(&ScopeDimension::Org) {
        push_diag(
            diagnostics,
            AuthzCode::AccessScopeOrgRequired,
            "the scope conjunct must list `org`",
        );
    }
    let mut conjuncts = vec![
        format!("principal.{SCOPE_ATTRIBUTE} == context.{SCOPE_ATTRIBUTE}"),
        format!("resource.{SCOPE_ATTRIBUTE} == context.{SCOPE_ATTRIBUTE}"),
    ];
    conjuncts.extend(
        listed
            .into_iter()
            .filter_map(optional_dimension_attribute)
            .map(|attribute| format!("context.{SCOPE_ATTRIBUTE} has {attribute}")),
    );
    conjuncts
}

const fn optional_dimension_attribute(dimension: ScopeDimension) -> Option<&'static str> {
    match dimension {
        ScopeDimension::Org => None,
        ScopeDimension::Tenant => Some("tenant"),
        ScopeDimension::Workspace => Some("workspace"),
        ScopeDimension::Environment => Some("environment"),
        ScopeDimension::BusinessUnit => Some("businessUnit"),
    }
}

fn lower_condition(
    condition: &AccessCondition,
    resource_type: &str,
    projection: Option<&CedarSchemaProjection>,
    diagnostics: &mut Vec<AuthzDiagnostic>,
) -> Option<String> {
    match condition {
        AccessCondition::Role(role) => lower_role(role, diagnostics),
        AccessCondition::Rel(rel) => lower_rel(rel, resource_type, projection, diagnostics),
        AccessCondition::Context(context) => lower_context(context, diagnostics),
        AccessCondition::Resource(resource) => {
            lower_resource(resource, resource_type, projection, diagnostics)
        }
        AccessCondition::Marking(marking) => lower_marking(marking, resource_type, diagnostics),
        AccessCondition::Entitlement(kind) => Some(lower_entitlement_kind(*kind)),
    }
}

#[doc = " Semantic admission of the IR's `MARKING_ID_PATTERN` at the authorization"]
#[doc = " boundary, including directly constructed policies and PDP requests."]
pub(crate) fn canonical_marking_id(value: &str) -> bool {
    value.split('.').all(is_member_id)
}

#[doc = " A marking condition is compiled only against the synthetic, scoped marking"]
#[doc = " resource. Its `id` is data, never Cedar syntax."]
fn lower_marking(
    marking: &MarkingCondition,
    resource_type: &str,
    diagnostics: &mut Vec<AuthzDiagnostic>,
) -> Option<String> {
    if resource_type != MARKING_RESOURCE_TYPE {
        return None;
    }
    if marking.any_of.is_empty() {
        push_diag(
            diagnostics,
            AuthzCode::AccessMarkingsEmpty,
            "a marking condition must name at least one marking id",
        );
        return None;
    }
    let mut comparisons = Vec::with_capacity(marking.any_of.len());
    for id in &marking.any_of {
        let id = id.as_str();
        if !canonical_marking_id(id) {
            push_diag(
                diagnostics,
                AuthzCode::AccessMarkingIdInvalid,
                "a marking condition requires a canonical lowercase dotted marking id",
            );
            continue;
        }
        comparisons.push(format!(
            "resource[{}] == {}",
            string_literal("id"),
            string_literal(id)
        ));
    }
    if comparisons.is_empty() {
        return None;
    }
    Some(format!(
        "(resource has {} && ({}))",
        string_literal("id"),
        comparisons.join(" || ")
    ))
}

#[doc = " This reserved principal set is populated only by the PDP from its typed"]
#[doc = " entitlement snapshot; caller-supplied values are rejected before Cedar."]
fn lower_entitlement_kind(kind: EntitlementMatchKind) -> String {
    let (value, _) = entitlement_kind_spec(kind);
    format!(
        "(principal has \"entitlement_kinds\" && principal[\"entitlement_kinds\"].contains({}))",
        string_literal(value)
    )
}

#[doc = " `principal in [Norn::Role::\"a\", ...]`: membership in any listed role."]
fn lower_role(role: &RoleCondition, diagnostics: &mut Vec<AuthzDiagnostic>) -> Option<String> {
    if role.any_of.is_empty() {
        push_diag(
            diagnostics,
            AuthzCode::AccessRolesEmpty,
            "a role condition must name at least one role",
        );
        return None;
    }
    let mut roles = Vec::with_capacity(role.any_of.len());
    for name in &role.any_of {
        if name.trim().is_empty() {
            push_diag(diagnostics, AuthzCode::AccessIdEmpty, "a role id is empty");
        } else if let Some(uid) = cached_entity_uid(&ROLE_NAME, ROLE_TYPE, name, diagnostics) {
            roles.push(uid);
        }
    }
    Some(format!("principal in [{}]", roles.join(", ")))
}

#[doc = " Directional `rel(from, role)`: the other endpoint is (a member of) the"]
#[doc = " entity or entity set reached from `from` by the link role. `in` covers"]
#[doc = " both a single-entity and a set-valued role."]
fn lower_rel(
    rel: &RelCondition,
    resource_type: &str,
    projection: Option<&CedarSchemaProjection>,
    diagnostics: &mut Vec<AuthzDiagnostic>,
) -> Option<String> {
    let role = rel.role.as_str();
    if !is_member_id(role) {
        push_diag(
            diagnostics,
            AuthzCode::AccessNameInvalid,
            format!("link role '{role}' is not a member id ([a-z][a-z0-9_]*)"),
        );
        return None;
    }
    let attribute = string_literal(role);
    let Some(projection) = projection else {
        let (start, other) = match rel.from {
            RelEndpoint::Resource => ("resource", "principal"),
            RelEndpoint::Principal => ("principal", "resource"),
        };
        return Some(format!(
            "({start} has {attribute} && {other} in {start}[{attribute}])"
        ));
    };

    if role == "acted_by" && rel.from == RelEndpoint::Resource {
        return Some(format!(
            "(resource has {attribute} && principal in resource[{attribute}])"
        ));
    }
    if rel.from != RelEndpoint::Resource {
        push_diag(
            diagnostics,
            AuthzCode::AccessRelUnsupported,
            "projected rel conditions currently require a resource-side ontology link",
        );
        return None;
    }
    let Some(CedarAttribute::Link { many }) = projection
        .attributes
        .get(resource_type)
        .and_then(|attributes| attributes.get(role))
    else {
        push_diag(
            diagnostics,
            AuthzCode::AccessNameInvalid,
            format!("'{resource_type}.{role}' is not a projected ontology link"),
        );
        return None;
    };
    let represents = string_literal("represents");
    let relation_test = if *many {
        format!("resource[{attribute}].contains(principal[{represents}])")
    } else {
        format!("resource[{attribute}] == principal[{represents}]")
    };
    Some(format!(
        "(resource has {attribute} && principal has {represents} && {relation_test})"
    ))
}

#[doc = " `context.<name> <op> <literal>` over a typed context value."]
fn lower_context(
    context: &ContextCondition,
    diagnostics: &mut Vec<AuthzDiagnostic>,
) -> Option<String> {
    let name = context.name.as_str();
    if !is_context_name(name) {
        push_diag(
            diagnostics,
            AuthzCode::AccessNameInvalid,
            format!("context name '{name}' is not an identifier ([A-Za-z_][A-Za-z0-9_]*)"),
        );
        return None;
    }
    if name == SCOPE_ATTRIBUTE {
        push_diag(
            diagnostics,
            AuthzCode::AccessContextReserved,
            "context `scope` is the structural scope conjunct; it is not a condition",
        );
        return None;
    }
    let op = match context.op {
        CompareOp::Eq => "==",
        CompareOp::Ne => "!=",
        CompareOp::Lt => "<",
        CompareOp::Le => "<=",
        CompareOp::Gt => ">",
        CompareOp::Ge => ">=",
    };
    Some(lower_typed_comparison("context", name, op, &context.value))
}

#[doc = " `resource.<name> <op> <operand>` over a declared projected scalar."]
fn lower_resource(
    resource: &ResourceCondition,
    resource_type: &str,
    projection: Option<&CedarSchemaProjection>,
    diagnostics: &mut Vec<AuthzDiagnostic>,
) -> Option<String> {
    let name = resource.name.as_str();
    if let Err(diagnostic) = projected_scalar_attribute(
        resource_type,
        name,
        projection,
        "resource comparisons require EntityIR Cedar projection metadata",
        &format!("decimal property '{resource_type}.{name}' cannot be compared in AccessIR"),
        &format!("resource property '{resource_type}.{name}' is not projected"),
    ) {
        diagnostics.push(diagnostic);
        return None;
    }
    match &resource.value {
        ResourceOperand::Literal(value) => {
            let Some(op) = resource_literal_op(resource.op) else {
                push_diag(
                    diagnostics,
                    AuthzCode::AccessResourceOperator,
                    "`in` requires a principal attribute operand",
                );
                return None;
            };
            Some(lower_typed_comparison("resource", name, op, value))
        }
        ResourceOperand::PrincipalAttribute(principal) => {
            lower_principal_comparison(resource, principal, diagnostics)
        }
    }
}

fn lower_typed_comparison(subject: &str, name: &str, op: &str, value: &AccessLiteral) -> String {
    let value = match value {
        AccessLiteral::Bool(value) => value.to_string(),
        AccessLiteral::Long(value) => value.to_string(),
        AccessLiteral::String(value) => string_literal(value),
    };
    let attribute = string_literal(name);
    format!("({subject} has {attribute} && {subject}[{attribute}] {op} {value})")
}

const fn resource_literal_op(op: ResourceCompareOp) -> Option<&'static str> {
    Some(match op {
        ResourceCompareOp::Eq => "==",
        ResourceCompareOp::Ne => "!=",
        ResourceCompareOp::Lt => "<",
        ResourceCompareOp::Le => "<=",
        ResourceCompareOp::Gt => ">",
        ResourceCompareOp::Ge => ">=",
        ResourceCompareOp::In => return None,
    })
}

fn lower_principal_comparison(
    resource: &ResourceCondition,
    principal: &PrincipalAttributeOperand,
    diagnostics: &mut Vec<AuthzDiagnostic>,
) -> Option<String> {
    let name = principal.principal_attribute.as_str();
    if let Err(diagnostic) = validate_principal_attribute_name(name) {
        diagnostics.push(diagnostic);
        return None;
    }
    let resource_name = string_literal(&resource.name);
    let principal_name = string_literal(name);
    let relation = match resource.op {
        ResourceCompareOp::Eq => {
            format!("principal[{principal_name}] == resource[{resource_name}]")
        }
        ResourceCompareOp::Ne => {
            format!("principal[{principal_name}] != resource[{resource_name}]")
        }
        ResourceCompareOp::In => {
            format!("principal[{principal_name}].contains(resource[{resource_name}])")
        }
        ResourceCompareOp::Lt
        | ResourceCompareOp::Le
        | ResourceCompareOp::Gt
        | ResourceCompareOp::Ge => {
            push_diag(
                diagnostics,
                AuthzCode::AccessPrincipalOperator,
                "principal operands support only `eq`, `ne`, and `in`",
            );
            return None;
        }
    };
    Some(format!(
        "(resource has {resource_name} && principal has {principal_name} && {relation})"
    ))
}

#[doc = " `a.b.C` → the parsed Cedar [`EntityTypeName`] `a::b::C`, checked by Cedar's"]
#[doc = " own parser (which also rejects Cedar-reserved segments)."]
pub(crate) fn parse_cedar_type_name(
    object_type: &str,
    diagnostics: &mut Vec<AuthzDiagnostic>,
) -> Option<EntityTypeName> {
    if !is_object_type_name(object_type) {
        push_diag(
            diagnostics,
            AuthzCode::AccessNameInvalid,
            format!("resource type '{object_type}' is not an object type name (domain.Type)"),
        );
        return None;
    }
    let cedar = object_type.replace('.', "::");
    match EntityTypeName::from_str(&cedar) {
        Ok(name) => Some(name),
        Err(error) => {
            push_diag(
                diagnostics,
                AuthzCode::AccessNameInvalid,
                format!("resource type '{object_type}' is not a Cedar type name: {error}"),
            );
            None
        }
    }
}

#[doc = " `Type::\"id\"` rendered by `cedar-policy` using a cached [`EntityTypeName`]."]
fn cached_entity_uid(
    cache: &OnceLock<Option<EntityTypeName>>,
    entity_type: &str,
    id: &str,
    diagnostics: &mut Vec<AuthzDiagnostic>,
) -> Option<String> {
    if let Some(uid) = cached_uid(cache, entity_type, id) {
        return Some(uid.to_string());
    }
    push_diag(
        diagnostics,
        AuthzCode::AccessNameInvalid,
        format!("entity type '{entity_type}' is not a valid Cedar type name"),
    );
    None
}

#[doc = " A Cedar string literal, escaped exactly as Cedar's printer escapes one"]
#[doc = " (`escape_debug`, `cedar-policy-core` `ast/literal.rs`)."]
pub(crate) fn string_literal(value: &str) -> String {
    format!("\"{}\"", value.escape_debug())
}

#[doc = " `EntityIR` v2 object type name: one or more `[a-z][a-z0-9_]*` domain"]
#[doc = " segments, then a `[A-Z][A-Za-z0-9]*` local name, joined by `.`."]
pub(crate) fn is_object_type_name(value: &str) -> bool {
    match value.rsplit_once('.') {
        Some((domain, local)) => {
            let mut chars = local.chars();
            domain.split('.').all(is_member_id)
                && chars.next().is_some_and(|first| first.is_ascii_uppercase())
                && chars.all(|c| c.is_ascii_alphanumeric())
        }
        None => false,
    }
}

#[doc = " `[a-z][a-z0-9_]*`, the `EntityIR` v2 member id grammar."]
pub(crate) fn is_member_id(value: &str) -> bool {
    let mut chars = value.chars();
    chars.next().is_some_and(|first| first.is_ascii_lowercase())
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}

#[doc = " `[A-Za-z_][A-Za-z0-9_]*`."]
pub(crate) fn is_context_name(value: &str) -> bool {
    let mut chars = value.chars();
    chars
        .next()
        .is_some_and(|first| first.is_ascii_alphabetic() || first == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}
