use std::collections::{BTreeMap, BTreeSet};

use norn_ir::v2::core::{CoreProgram, RulePayloadV3, RuleVersionV3};
use norn_ir::v2::proof::OriginMap;
use norn_ir::v2::ty::CoreType;
use norn_ir::{
    ConsumptionMode, InterfaceName, MarkingId, ObjectTypeName, SliceDeclaration, SliceKey,
};
use tsrs_ast::{Kind, Node};
use tsrs_core::P;

use super::anf::{Core, Env, LexicalScope, SettingConst, flatten};
use super::lambda::lambda;
use super::lifecycle::{self, STATUS};
use super::model::{
    DomainDecl, InheritedMembers, LinkDecl, ObjectDecl, PropertyDecl, RefusalDecl, cardinality,
};
use super::syntax::{
    Builder, Namespace, Record, Scope, is_core_identifier, is_dotted_id, is_member_id,
    is_object_type_name,
};
use super::types::core_type;
use super::{DefinitionKind, Payload};
use crate::compiler::types::{CompileError, is_string_literal_like};

const DOMAIN_REQUIRED: [&str; 4] = ["namespace", "version", "scope", "access"];
const DOMAIN_MEMBERS: [&str; 5] = ["namespace", "version", "scope", "access", "timezone"];
const OBJECT_MEMBERS: [&str; 23] = [
    "conceptId",
    "title",
    "description",
    "titleProperty",
    "summaryColumns",
    "fields",
    "catalog",
    "name",
    "namingSeries",
    "ownedRows",
    "extends",
    "unique",
    "implements",
    "consumption",
    "immutable",
    "createOnly",
    "properties",
    "lifecycle",
    "links",
    "markings",
    "invariants",
    "distinctFrom",
    "reversible",
];
const CATEGORIES: [&str; 7] = [
    "visibility",
    "permission",
    "precondition",
    "conflict",
    "invalid",
    "limit",
    "internal",
];
const SCOPE_DIMENSIONS: [&str; 5] = ["org", "tenant", "workspace", "environment", "business_unit"];

#[derive(Default)]
pub(super) struct Registry {
    pub(super) objects: BTreeMap<String, ObjectDecl>,
    pub(super) base_objects: BTreeMap<String, ObjectDecl>,
    pub(super) locals: LocalNames,
}

#[derive(Default)]
pub(super) struct LocalNames {
    pub(super) references: super::dx_goal::References,
    objects: BTreeSet<String>,
    pub(super) domains: BTreeMap<String, DomainDecl>,
    object_bindings: BTreeMap<String, ObjectTypeName>,
    pub(super) refusals: BTreeMap<String, RefusalDecl>,
    pub(super) actions: BTreeMap<String, String>,
    pub(super) failed_actions: BTreeSet<String>,
    pub(super) settings: BTreeMap<String, SettingConst>,
    pub(super) action_bindings: BTreeMap<String, Vec<norn_ir::v2::claims::ResourceBinding>>,
    pub(super) global_actions: BTreeSet<String>,
    unattended_actions: BTreeSet<String>,
    timer_targets: BTreeSet<String>,
    pub(super) ledgers: BTreeMap<String, super::model::LedgerDecl>,
}

impl Registry {
    pub(super) fn object(&self, name: &str) -> Option<&ObjectDecl> {
        self.objects
            .get(name)
            .or_else(|| self.base_objects.get(name))
    }

    pub(super) fn local_object(&self, name: &str) -> Option<&ObjectDecl> {
        self.objects
            .get(name)
            .filter(|_| self.locals.objects.contains(name))
    }

    pub(super) fn local_or_base_object(&self, name: &str) -> Option<&ObjectDecl> {
        self.local_object(name)
            .or_else(|| self.base_objects.get(name))
    }

    pub(super) fn is_foreign_project_object(&self, name: &str) -> bool {
        !self.locals.objects.contains(name) && self.objects.contains_key(name)
    }

    pub(super) fn object_binding(&self, key: &str) -> Option<&ObjectTypeName> {
        self.locals.object_bindings.get(key)
    }
}

enum InvariantSource {
    Local(ObjectTypeName),
    Base(ObjectTypeName),
}

pub(super) struct DeferredInvariants {
    pub(super) domain: DomainDecl,
    pub(super) name: String,
    pub(super) object_type: ObjectTypeName,
    pub(super) invariants_node: Option<P<Node>>,
    parent: Option<InvariantSource>,
    pub(super) spec: P<Node>,
    pub(super) aggregates: Vec<super::dx_agg_rev::PendingAggregate>,
    pub(super) parent_chain: Option<super::dx_agg_rev::PendingParentChain>,
}

pub(super) struct LoweredInvariants {
    pub(super) invariants: Vec<RulePayloadV3>,
    pub(super) inherited: BTreeSet<String>,
    pub(super) cores: Vec<(String, CoreProgram)>,
}

pub(super) struct Declared {
    pub(super) kind: DefinitionKind,
    pub(super) id: String,
    pub(super) payload: Payload,
    pub(super) cores: Vec<(String, CoreProgram)>,
}

pub(super) fn lower(
    scope: &Scope,
    registry: &mut Registry,
    builder: Builder,
    binding: &str,
    call: P<Node>,
    origins: &mut OriginMap,
) -> Result<(Declared, Option<DeferredInvariants>), CompileError> {
    origins
        .spans
        .insert(scope.origin_key(binding, ""), scope.span(call));
    if builder == Builder::Domain {
        let decl = domain(scope, call)?;
        registry
            .locals
            .domains
            .insert(binding.to_owned(), decl.clone());
        return Ok((
            Declared {
                kind: DefinitionKind::Domain,
                id: decl.namespace.clone(),
                payload: Payload::Domain(decl),
                cores: Vec::new(),
            },
            None,
        ));
    }
    let (domain, spec) = domain_args(scope, registry, call)?;
    if builder == Builder::Object {
        return object(scope, registry, &domain, binding, spec);
    }
    let declared = match builder {
        Builder::Refusal => {
            let decl = refusal(scope, registry, &domain, spec)?;
            registry
                .locals
                .refusals
                .insert(binding.to_owned(), decl.clone());
            Declared {
                kind: DefinitionKind::Refusal,
                id: decl.code.clone(),
                payload: Payload::Refusal(decl),
                cores: Vec::new(),
            }
        }
        Builder::Action => {
            let (id, decl, cores) =
                super::dx_action::action(scope, registry, &domain, binding, spec, origins)?;
            registry
                .locals
                .actions
                .insert(binding.to_owned(), id.clone());
            registry
                .locals
                .action_bindings
                .insert(id.clone(), decl.contract.bindings.clone());
            let unattended = decl.contract.global || decl.contract.preflight_only;
            if (unattended && registry.locals.timer_targets.contains(&id))
                || decl.timers.iter().any(|timer| {
                    registry.locals.unattended_actions.contains(&timer.action)
                        || (unattended && timer.action == id)
                })
            {
                return Err(CompileError::new(
                    "NORN-V2-ACCESS",
                    "a timer cannot fire a global or preflight-only action",
                    spec,
                ));
            }
            registry
                .locals
                .timer_targets
                .extend(decl.timers.iter().map(|timer| timer.action.clone()));
            if unattended {
                registry.locals.unattended_actions.insert(id.clone());
            }
            if decl.contract.global {
                registry.locals.global_actions.insert(id.clone());
            }
            Declared {
                kind: DefinitionKind::Action,
                id,
                payload: Payload::ActionDecl(Box::new(decl)),
                cores,
            }
        }
        Builder::Law => domain_law(scope, registry, &domain, binding, spec, origins)?,
        Builder::Setting => {
            super::dx_policy::setting_decl(scope, registry, &domain, binding, spec)?
        }
        Builder::Ledger => super::dx_policy::ledger_decl(scope, registry, &domain, binding, spec)?,
        Builder::NoOverlap => super::dx_object::no_overlap(scope, registry, &domain, spec)?,
        Builder::Access => super::dx_policy::access_decl(scope, registry, &domain, spec)?,
        Builder::View => super::dx_view::view(scope, registry, &domain, binding, spec, origins)?,
        Builder::Goal => super::dx_goal::goal(scope, registry, &domain, spec)?,
        Builder::Lexicon => {
            super::dx_lexicon::lexicon(scope, Some(&domain), binding, spec, origins)?
        }
        Builder::Membership => super::dx_membership::membership(scope, registry, &domain, spec)?,
        Builder::Object | Builder::Rule | Builder::Affine | Builder::Domain => {
            return Err(CompileError::new(
                "NORN-V2-DOMAIN",
                "this builder does not take a Norn.domain(...) binding",
                call,
            ));
        }
    };
    Ok((declared, None))
}

fn domain_law(
    scope: &Scope,
    registry: &Registry,
    domain: &DomainDecl,
    binding: &str,
    spec: P<Node>,
    origins: &mut OriginMap,
) -> Result<Declared, CompileError> {
    let record = scope.record(
        spec,
        &["id", "on", "invariant", "onUnknown"],
        &["id", "on", "invariant"],
    )?;
    let id = local_id(scope, domain, record.require("id")?)?;
    let on_node = record.require("on")?;
    let on = object_ref(scope, registry, on_node)?;
    if registry.local_object(&on.0).is_none() {
        return Err(CompileError::new(
            "NORN-V2-LAW",
            format!(
                "law {id} holds on {}, which no Norn.object of this module declares; the law would bind no rows",
                on.0
            ),
            on_node,
        ));
    }
    let invariant = record.require("invariant")?;
    let (mut payload, core) = row_rule(scope, registry, &id, &on, invariant)?;
    payload.on_unknown = super::defs::unknown_policy(scope, &record)?;
    origins.spans.insert(
        scope.origin_key(binding, "invariant"),
        scope.span(invariant),
    );
    Ok(Declared {
        kind: DefinitionKind::Law,
        id: id.clone(),
        payload: Payload::Rule(payload),
        cores: vec![(id, core)],
    })
}

fn domain_args(
    scope: &Scope,
    registry: &Registry,
    call: P<Node>,
) -> Result<(DomainDecl, P<Node>), CompileError> {
    let [domain, spec] = call.as_call_expression().arguments().nodes() else {
        return Err(CompileError::new(
            "NORN-V2-DOMAIN",
            "pass the Norn.domain(...) binding first, then one spec object",
            call,
        ));
    };
    let name = Scope::unwrap(*domain);
    let decl = (name.kind() == Kind::Identifier)
        .then(|| scope.symbol(name.text()))
        .flatten()
        .and_then(|key| registry.locals.domains.get(key))
        .ok_or_else(|| {
            CompileError::new(
                "NORN-V2-DOMAIN",
                "the first argument names a Norn.domain(...) binding declared above",
                *domain,
            )
        })?;
    Ok((decl.clone(), *spec))
}

fn domain(scope: &Scope, call: P<Node>) -> Result<DomainDecl, CompileError> {
    let [spec] = call.as_call_expression().arguments().nodes() else {
        return Err(CompileError::new(
            "NORN-V2-LITERAL",
            "Norn.domain takes one spec object",
            call,
        ));
    };
    let record = scope.record(*spec, &DOMAIN_MEMBERS, &DOMAIN_REQUIRED)?;
    let namespace_node = record.require("namespace")?;
    let namespace = scope.string(namespace_node)?;
    let version_node = record.require("version")?;
    let version = scope.string(version_node)?;
    let access_node = record.require("access")?;
    let access = scope.string(access_node)?;
    let checks = [
        (
            is_dotted_id(namespace, 1),
            namespace_node,
            "a snake_case namespace",
        ),
        (
            is_version(version),
            version_node,
            "a MAJOR.MINOR.PATCH version",
        ),
        (
            is_dotted_id(access, 2),
            access_node,
            "a dotted access policy id",
        ),
    ];
    if let Some((_, node, what)) = checks.iter().find(|(ok, _, _)| !ok) {
        return Err(CompileError::new(
            "NORN-V2-NAME",
            format!("expected {what}"),
            *node,
        ));
    }
    let scope_node = record.require("scope")?;
    let dimensions = names(scope, scope_node)?;
    if let Some(unknown) = dimensions
        .iter()
        .find(|name| !SCOPE_DIMENSIONS.contains(&name.as_str()))
    {
        return Err(CompileError::new(
            "NORN-V2-SCOPE",
            format!(
                "{unknown:?} is not a kernel scope dimension; a domain is scoped by {}, and a business partition such as a site or branch is business_unit",
                SCOPE_DIMENSIONS.join(", ")
            ),
            scope_node,
        ));
    }
    let (timezone, timezone_node) = match record.get("timezone") {
        Some(node) => (Some(scope.string(node)?), node),
        None => (scope.timezone(), scope_node),
    };
    if timezone.is_some_and(|name| !super::is_timezone_name(name)) {
        return Err(CompileError::new(
            "NORN-V2-TIMEZONE",
            "timezone must be a non-empty IANA timezone such as \"Africa/Cairo\"",
            timezone_node,
        ));
    }
    Ok(DomainDecl {
        namespace: namespace.to_owned(),
        version: version.to_owned(),
        scope: dimensions,
        access: access.to_owned(),
        timezone: timezone.map(str::to_owned),
    })
}

fn object_type_name(
    scope: &Scope,
    registry: &Registry,
    domain: &DomainDecl,
    name_node: P<Node>,
) -> Result<(String, String), CompileError> {
    let name = scope.string(name_node)?;
    let type_name = format!("{}.{name}", domain.namespace);
    if !is_object_type_name(&type_name) {
        return Err(CompileError::new(
            "NORN-V2-NAME",
            format!("{name:?} must be a new PascalCase type name"),
            name_node,
        ));
    }
    if registry.objects.contains_key(&type_name) {
        return Err(CompileError::new(
            "NORN-V2-NAME",
            format!("duplicate definition id {type_name:?}"),
            name_node,
        ));
    }
    Ok((name.to_owned(), type_name))
}

fn object(
    scope: &Scope,
    registry: &mut Registry,
    domain: &DomainDecl,
    binding: &str,
    spec: P<Node>,
) -> Result<(Declared, Option<DeferredInvariants>), CompileError> {
    let record = scope.record(spec, &OBJECT_MEMBERS, &["name", "properties"])?;
    let (name, type_name) = object_type_name(scope, registry, domain, record.require("name")?)?;
    let consumption = match record.get("consumption") {
        None => ConsumptionMode::Unrestricted,
        Some(node) => consumption(scope, node)?,
    };
    let immutable_flag = match record.get("immutable") {
        None => None,
        Some(node) => Some((scope.boolean(node)?, node)),
    };
    let markings = match record.get("markings") {
        Some(node) => marking_ids(scope, node)?,
        None => Vec::new(),
    };
    let parent = match record.get("extends") {
        Some(node) => Some(super::dx_object::parent(scope, registry, node)?),
        None => None,
    };
    let implements = match (record.get("implements"), &parent) {
        (None, Some(_)) => Vec::new(),
        (node, _) => anchors(scope, node, spec)?,
    };
    let distinct_from = distinct_from(scope, record.get("distinctFrom"), true)?;
    let mut decl = ObjectDecl {
        name: ObjectTypeName(type_name.clone()),
        concept_id: match record.get("conceptId") {
            Some(node) => {
                let id = scope.string(node)?;
                if !is_object_type_name(id) {
                    return Err(CompileError::new(
                        "NORN-V2-NAME",
                        format!("conceptId {id:?} must be a qualified concept name"),
                        node,
                    ));
                }
                Some(norn_ir::ConceptId(id.to_owned()))
            }
            None => None,
        },
        implements,
        consumption,
        immutable: immutable_flag.is_some_and(|(flag, _)| flag),
        properties: BTreeMap::new(),
        through: BTreeMap::new(),
        links: BTreeMap::new(),
        lifecycle: None,
        markings,
        extends: None,
        presentation: None,
        catalog: BTreeMap::new(),
        unique: Vec::new(),
        invariants: Vec::new(),
        version: domain.version.clone(),
        scope: domain.scope.clone(),
        naming_series: None,
        owned_rows: BTreeMap::new(),
        distinct_from,
        derived_aggregates: Vec::new(),
        reversal: None,
        inherited: InheritedMembers::default(),
    };
    let (aggregates, pending_link_fields) = members(scope, registry, &mut decl, &record)?;
    let rows = parent
        .as_ref()
        .map(|parent| (parent.naming_series.clone(), parent.owned_rows.clone()));
    let invariant_source = parent.as_ref().map(|object| {
        if registry.locals.objects.contains(&object.name.0) {
            InvariantSource::Local(object.name.clone())
        } else {
            InvariantSource::Base(object.name.clone())
        }
    });
    let ancestor_has_reversal = parent
        .as_ref()
        .is_some_and(|p| super::dx_agg_rev::has_reversal_in_lineage(registry, &p.name));
    super::dx_object::inherit(
        &mut decl,
        parent,
        record.get("consumption"),
        immutable_flag,
        spec,
    )?;
    let parent_chain = match record.get("reversible") {
        Some(node) => {
            if ancestor_has_reversal {
                return Err(CompileError::new(
                    "NORN-V2-REVERSAL",
                    "an ancestor already declares reversible; a subtype inherits it",
                    node,
                ));
            }
            super::dx_agg_rev::parse_object_reversal(scope, &mut decl, node)?
        }
        None => None,
    };
    resolve_link_fields(registry, &mut decl, pending_link_fields)?;
    if let Some(node) = record.get("createOnly") {
        for field in names(scope, node)? {
            if field == STATUS {
                return Err(CompileError::new(
                    "NORN-V2-LIFECYCLE",
                    "createOnly cannot name the lifecycle status property",
                    node,
                ));
            }
            let Some(prop) = decl.properties.get_mut(&field) else {
                return Err(CompileError::new(
                    "NORN-V2-NAME",
                    format!(
                        "createOnly names {field:?}, which is not a stored property on {}",
                        decl.name.0
                    ),
                    node,
                ));
            };
            if prop.sealed_kernel {
                return Err(CompileError::new(
                    "NORN-V2-NAME",
                    format!(
                        "createOnly cannot name kernel-maintained property {field:?} on {}",
                        decl.name.0
                    ),
                    node,
                ));
            }
            prop.create_only = true;
            decl.inherited.properties.remove(&field);
        }
    }
    super::dx_rows::object_rows(scope, registry, &mut decl, rows, &record)?;
    super::dx_object::unique(scope, &mut decl, record.get("unique"))?;
    if let Some(node) = record.get("catalog") {
        decl.catalog = super::dx_catalog::lower(scope, &decl, node)?;
    }
    decl.presentation = super::dx_presentation::lower(
        scope,
        &record,
        spec,
        decl.properties
            .iter()
            .map(|(name, prop)| (name.as_str(), &prop.ty)),
    )?;
    super::dx_prose::check(&decl, &record, spec)?;
    let invariants_node = record.get("invariants");
    let object_type = decl.name.clone();
    registry.locals.objects.insert(type_name.clone());
    registry.objects.insert(type_name.clone(), decl.clone());
    registry
        .locals
        .object_bindings
        .insert(binding.to_owned(), object_type.clone());
    let pending = (invariants_node.is_some()
        || decl.extends.is_some()
        || !aggregates.is_empty()
        || parent_chain.is_some())
    .then(|| DeferredInvariants {
        domain: domain.clone(),
        name,
        object_type,
        invariants_node,
        parent: invariant_source,
        spec,
        aggregates,
        parent_chain,
    });
    Ok((
        Declared {
            kind: DefinitionKind::Object,
            id: type_name,
            payload: Payload::Object(Box::new(decl)),
            cores: Vec::new(),
        },
        pending,
    ))
}

pub(super) fn lower_deferred_invariants(
    scope: &Scope,
    registry: &Registry,
    deferred: &DeferredInvariants,
) -> Result<LoweredInvariants, CompileError> {
    let (mut invariants, mut cores) = invariants(
        scope,
        registry,
        &deferred.domain,
        &deferred.name,
        &deferred.object_type,
        deferred.invariants_node,
    )?;
    let inherited_rules = if let Some(source) = &deferred.parent {
        let parent = match source {
            InvariantSource::Local(name) => registry.local_object(&name.0),
            InvariantSource::Base(name) => registry.base_objects.get(&name.0),
        }
        .ok_or_else(|| {
            CompileError::new(
                "NORN-V2-EXTENDS",
                "invariant source is unavailable",
                deferred.spec,
            )
        })?;
        parent.invariants.clone()
    } else {
        Vec::new()
    };
    let inherited = super::dx_object::rebind(
        inherited_rules,
        &deferred.object_type,
        &mut invariants,
        &mut cores,
        deferred.spec,
    )?;
    Ok(LoweredInvariants {
        invariants,
        inherited,
        cores,
    })
}

struct PendingLinkField {
    member: String,
    is_snapshot: bool,
    path: super::model::LinkFieldPath,
    markings: Vec<MarkingId>,
    node: P<Node>,
}

fn members(
    scope: &Scope,
    registry: &Registry,
    decl: &mut ObjectDecl,
    record: &Record,
) -> Result<
    (
        Vec<super::dx_agg_rev::PendingAggregate>,
        Vec<PendingLinkField>,
    ),
    CompileError,
> {
    let mut aggregates = Vec::new();
    let mut pending = Vec::new();
    for (member, value, prop) in scope.entries(record.require("properties")?)? {
        if let Some(agg) = property(scope, registry, decl, member, value, prop, &mut pending)? {
            aggregates.push(agg);
        }
    }
    if let Some(links) = record.get("links") {
        for (member, value, prop) in scope.entries(links)? {
            if link_spec(scope, registry, value)?.is_none() {
                return Err(CompileError::new(
                    "NORN-V2-LITERAL",
                    "links holds T.link(target, cardinality) entries",
                    value,
                ));
            }
            let _ = property(scope, registry, decl, member, value, prop, &mut pending)?;
        }
    }
    if let Some(node) = record.get("lifecycle") {
        let lifecycle = lifecycle::parse_decl(scope, node)?;
        let ty = CoreType::Enum {
            values: lifecycle.states.iter().cloned().collect(),
        };
        if decl.properties.contains_key(STATUS)
            || decl.links.contains_key(STATUS)
            || pending.iter().any(|field| field.member == STATUS)
        {
            return Err(CompileError::new(
                "NORN-V2-NAME",
                "a lifecycle owns the status property; rename the declared one",
                node,
            ));
        }
        let status = PropertyDecl {
            contract: super::PropertyContract::default(),
            ty,
            markings: Vec::new(),
            prose: false,
            sealed_kernel: false,
            create_only: false,
            snapshot: None,
        };
        decl.properties.insert(STATUS.to_owned(), status);
        decl.lifecycle = Some(lifecycle);
    }
    Ok((aggregates, pending))
}

type Invariants = (Vec<RulePayloadV3>, Vec<(String, CoreProgram)>);

fn invariants(
    scope: &Scope,
    registry: &Registry,
    domain: &DomainDecl,
    name: &str,
    object_type: &ObjectTypeName,
    node: Option<P<Node>>,
) -> Result<Invariants, CompileError> {
    let mut cores = Vec::new();
    let mut invariants = Vec::new();
    if let Some(node) = node {
        for (invariant, value, prop) in scope.entries(node)? {
            if !is_member_id(invariant) {
                return Err(name_error(prop, invariant));
            }
            let rule_id = format!("{}.{}.{invariant}", domain.namespace, snake(name));
            let (payload, core) = if scope.deref(value).kind() == Kind::ObjectLiteralExpression {
                let keys = ["invariant", "onUnknown"];
                let spec = scope.record(value, &keys, &keys)?;
                let (mut rule, core) = row_rule(
                    scope,
                    registry,
                    &rule_id,
                    object_type,
                    spec.require("invariant")?,
                )?;
                rule.on_unknown = super::defs::unknown_policy(scope, &spec)?;
                (rule, core)
            } else {
                row_rule(scope, registry, &rule_id, object_type, value)?
            };
            invariants.push(payload);
            cores.push((rule_id, core));
        }
    }
    Ok((invariants, cores))
}

fn property(
    scope: &Scope,
    registry: &Registry,
    decl: &mut ObjectDecl,
    member: &str,
    value: P<Node>,
    prop: P<Node>,
    pending: &mut Vec<PendingLinkField>,
) -> Result<Option<super::dx_agg_rev::PendingAggregate>, CompileError> {
    if !is_member_id(member)
        || decl.properties.contains_key(member)
        || decl.links.contains_key(member)
        || pending.iter().any(|field| field.member == member)
    {
        return Err(name_error(prop, member));
    }
    if let Some(link) = link_spec(scope, registry, value)? {
        decl.links.insert(member.to_owned(), link);
        return Ok(None);
    }
    let mut ty_node = value;
    let mut markings = Vec::new();
    while let Some(call) = scope.marking_call(ty_node) {
        let [id, inner] = call.as_call_expression().arguments().nodes() else {
            return Err(CompileError::new(
                "NORN-V2-LITERAL",
                "marking(id, type) takes a marking id and a T.* type",
                call,
            ));
        };
        markings.push(marking_id(scope, *id)?);
        ty_node = *inner;
    }
    if let Some((derived_prop, agg)) = super::dx_agg_rev::parse_derived_property(
        scope,
        &decl.name,
        member,
        ty_node,
        markings.clone(),
    )? {
        decl.properties.insert(member.to_owned(), derived_prop);
        return Ok(Some(agg));
    }
    if let Some((is_snapshot, path)) = link_field_spec(scope, ty_node)? {
        if !is_snapshot && !markings.is_empty() {
            return Err(CompileError::new(
                "NORN-V2-LITERAL",
                "T.through inherits markings from the linked property; do not wrap it in T.protected",
                prop,
            ));
        }
        pending.push(PendingLinkField {
            member: member.to_owned(),
            is_snapshot,
            path,
            markings,
            node: prop,
        });
        return Ok(None);
    }
    let (contract, ty, prose) = super::types::property_type(scope, ty_node)?;
    decl.properties.insert(
        member.to_owned(),
        PropertyDecl {
            contract,
            ty,
            markings,
            prose,
            sealed_kernel: false,
            create_only: false,
            snapshot: None,
        },
    );
    Ok(None)
}

fn link_field_spec(
    scope: &Scope,
    value: P<Node>,
) -> Result<Option<(bool, super::model::LinkFieldPath)>, CompileError> {
    let Some((Namespace::Type, kind @ ("through" | "snapshot"), call)) =
        scope.builder_call(scope.deref(value))
    else {
        return Ok(None);
    };
    let [hops_node, prop_node] = call.as_call_expression().arguments().nodes() else {
        return Err(CompileError::new(
            "NORN-V2-LITERAL",
            format!("T.{kind}(hops, property) takes a link path and a property name"),
            call,
        ));
    };
    let hops_raw = scope.deref(*hops_node);
    let mut hops = Vec::new();
    if hops_raw.kind() == Kind::ArrayLiteralExpression {
        let items = scope.list(hops_raw)?;
        if items.is_empty() || items.len() > 8 {
            return Err(CompileError::new(
                "NORN-V2-LITERAL",
                format!("T.{kind} link path must contain 1 to 8 hops"),
                hops_raw,
            ));
        }
        for item in items {
            let hop = scope.string(item)?;
            if !is_member_id(hop) {
                return Err(name_error(item, hop));
            }
            hops.push(norn_ir::LinkId(hop.to_owned()));
        }
    } else {
        let hop = scope.string(hops_raw)?;
        if !is_member_id(hop) {
            return Err(name_error(hops_raw, hop));
        }
        hops.push(norn_ir::LinkId(hop.to_owned()));
    }
    let prop_name = scope.string(*prop_node)?;
    if !is_member_id(prop_name) {
        return Err(name_error(*prop_node, prop_name));
    }
    Ok(Some((
        kind == "snapshot",
        super::model::LinkFieldPath {
            hops,
            property: norn_ir::PropertyId(prop_name.to_owned()),
        },
    )))
}

fn resolve_link_fields(
    registry: &Registry,
    decl: &mut ObjectDecl,
    mut pending: Vec<PendingLinkField>,
) -> Result<(), CompileError> {
    for field in &pending {
        if decl.links.contains_key(&field.member) {
            return Err(CompileError::new(
                "NORN-V2-EXTENDS",
                format!(
                    "{:?} is an inherited link; it cannot become a property",
                    field.member
                ),
                field.node,
            ));
        }
        if field.is_snapshot && decl.through.contains_key(&field.member) {
            return Err(CompileError::new(
                "NORN-V2-EXTENDS",
                format!(
                    "{:?} is an inherited T.through property; it cannot become a T.snapshot",
                    field.member
                ),
                field.node,
            ));
        }
        if !field.is_snapshot && decl.properties.contains_key(&field.member) {
            return Err(CompileError::new(
                "NORN-V2-EXTENDS",
                format!(
                    "{:?} is an inherited stored property; it cannot become a T.through",
                    field.member
                ),
                field.node,
            ));
        }
    }
    let mut snapshot_nodes: Vec<(String, P<Node>)> = Vec::new();
    while !pending.is_empty() {
        let pending_names: BTreeSet<String> = pending.iter().map(|f| f.member.clone()).collect();
        let mut next_pending = Vec::new();
        let mut progressed = false;
        let mut deferred_error: Option<CompileError> = None;
        for field in pending {
            match resolve_one_link_field(registry, decl, &field, &pending_names)? {
                LinkFieldStep::Deferred => {
                    if deferred_error.is_none() {
                        deferred_error = Some(CompileError::new(
                            "NORN-V2-UNBOUNDED",
                            format!(
                                "T.through/T.snapshot {:?} forms a cycle on {}",
                                field.member, decl.name.0
                            ),
                            field.node,
                        ));
                    }
                    next_pending.push(field);
                }
                LinkFieldStep::ResolvedThrough(through_decl) => {
                    if let Some(inherited) = decl.through.get(&field.member)
                        && (!super::dx_object::narrows(&through_decl.ty, &inherited.ty)
                            || through_decl.path != inherited.path)
                    {
                        return Err(CompileError::new(
                            "NORN-V2-EXTENDS",
                            format!(
                                "{:?} redeclares an inherited T.through without preserving its path and type",
                                field.member
                            ),
                            field.node,
                        ));
                    }
                    decl.inherited.through.remove(&field.member);
                    decl.through.insert(field.member, through_decl);
                    progressed = true;
                }
                LinkFieldStep::ResolvedSnapshot(prop_decl) => {
                    if let Some(inherited) = decl.properties.get(&field.member)
                        && !super::dx_object::property_compatible(&prop_decl, inherited)
                    {
                        return Err(CompileError::new(
                            "NORN-V2-EXTENDS",
                            format!(
                                "{:?} redeclares an inherited property without preserving its type, bounds and markings",
                                field.member
                            ),
                            field.node,
                        ));
                    }
                    decl.inherited.properties.remove(&field.member);
                    snapshot_nodes.push((field.member.clone(), field.node));
                    decl.properties.insert(field.member, prop_decl);
                    progressed = true;
                }
            }
        }
        if !progressed {
            if let Some(err) = deferred_error {
                return Err(err);
            }
            if let Some(first) = next_pending.first() {
                return Err(CompileError::new(
                    "NORN-V2-UNBOUNDED",
                    "T.through/T.snapshot resolution stalled",
                    first.node,
                ));
            }
            break;
        }
        pending = next_pending;
    }
    bind_snapshot_currency_sources(decl, &snapshot_nodes)
}

enum LinkFieldStep {
    Deferred,
    ResolvedThrough(super::model::ThroughDecl),
    ResolvedSnapshot(PropertyDecl),
}

fn resolve_one_link_field(
    registry: &Registry,
    decl: &ObjectDecl,
    field: &PendingLinkField,
    pending_names: &BTreeSet<String>,
) -> Result<LinkFieldStep, CompileError> {
    let mut hops = field.path.hops.clone();
    let mut prop_id = field.path.property.clone();
    let mut optional = false;
    let mut hop_markings: Vec<MarkingId> = Vec::new();
    let mut depth = 0_usize;
    let leaf = loop {
        depth = depth.saturating_add(1);
        if depth > 8 {
            return Err(CompileError::new(
                "NORN-V2-UNBOUNDED",
                "T.through/T.snapshot chains exceed maximum depth",
                field.node,
            ));
        }
        hop_markings.clear();
        let mut current: Option<&ObjectDecl> = Some(decl);
        for hop in &hops {
            let Some(owner) = current else {
                return Err(CompileError::new(
                    "NORN-V2-NAME",
                    format!("cannot resolve link hop {:?} on unknown object type", hop.0),
                    field.node,
                ));
            };
            let Some(link) = owner.link(hop.as_str()) else {
                return Err(CompileError::new(
                    "NORN-V2-NAME",
                    format!("{} has no link {:?}", owner.name.0, hop.0),
                    field.node,
                ));
            };
            if link.cardinality.to == norn_ir::Multiplicity::Many {
                return Err(CompileError::new(
                    "NORN-V2-NAME",
                    format!(
                        "{}.{} is a many link; T.through/T.snapshot requires one or optional links",
                        owner.name.0, hop.0
                    ),
                    field.node,
                ));
            }
            if !link.cardinality.required {
                optional = true;
            }
            current = if link.target == decl.name {
                Some(decl)
            } else {
                registry.object(&link.target.0)
            };
            if let Some(target_obj) = current {
                for marking in &target_obj.markings {
                    if !hop_markings.contains(marking) {
                        hop_markings.push(marking.clone());
                    }
                }
            }
        }
        let Some(target) = current else {
            return Err(CompileError::new(
                "NORN-V2-NAME",
                "T.through/T.snapshot target object type is not declared in this module or base",
                field.node,
            ));
        };
        if let Some(target_through) = target.through.get(prop_id.as_str()) {
            hops.extend(target_through.path.hops.iter().cloned());
            if hops.len() > 8 {
                return Err(CompileError::new(
                    "NORN-V2-UNBOUNDED",
                    "T.through/T.snapshot chains exceed maximum length of 8 hops",
                    field.node,
                ));
            }
            prop_id = target_through.path.property.clone();
            continue;
        }
        if target.name == decl.name && pending_names.contains(prop_id.as_str()) {
            return Ok(LinkFieldStep::Deferred);
        }
        let Some(target_prop) = target.properties.get(prop_id.as_str()) else {
            return Err(CompileError::new(
                "NORN-V2-NAME",
                format!("{} has no property {:?}", target.name.0, prop_id.0),
                field.node,
            ));
        };
        if target_prop.prose {
            return Err(CompileError::new(
                "NORN-V2-LITERAL",
                "T.through and T.snapshot cannot target a T.prose property",
                field.node,
            ));
        }
        break target_prop.clone();
    };
    let mut ty = leaf.ty;
    if optional && !matches!(ty, CoreType::Option { .. } | CoreType::JsonExt) {
        ty = CoreType::Option {
            inner: Box::new(ty),
        };
    }
    let resolved_path = super::model::LinkFieldPath {
        hops,
        property: prop_id,
    };
    if !field.is_snapshot {
        return Ok(LinkFieldStep::ResolvedThrough(super::model::ThroughDecl {
            path: resolved_path,
            ty,
        }));
    }
    let mut markings = hop_markings;
    for marking in leaf
        .markings
        .into_iter()
        .chain(field.markings.iter().cloned())
    {
        if !markings.contains(&marking) {
            markings.push(marking);
        }
    }
    Ok(LinkFieldStep::ResolvedSnapshot(PropertyDecl {
        contract: leaf.contract,
        ty,
        markings,
        prose: false,
        sealed_kernel: false,
        create_only: true,
        snapshot: Some(resolved_path),
    }))
}

fn bind_snapshot_currency_sources(
    decl: &mut ObjectDecl,
    snapshots: &[(String, P<Node>)],
) -> Result<(), CompileError> {
    let mut rewrites: Vec<(String, norn_ir::metric::DimensionPath)> = Vec::new();
    for (member, node) in snapshots {
        let Some(prop) = decl.properties.get(member) else {
            continue;
        };
        let Some(snap) = &prop.snapshot else {
            continue;
        };
        let Some(source) = &prop.contract.currency_source else {
            continue;
        };
        let expected = super::model::LinkFieldPath {
            hops: snap
                .hops
                .iter()
                .chain(source.links.iter())
                .cloned()
                .collect(),
            property: source.property.clone(),
        };
        let sibling = decl.properties.iter().find_map(|(name, candidate)| {
            (candidate.snapshot.as_ref() == Some(&expected)).then(|| name.clone())
        });
        let Some(sibling_name) = sibling else {
            return Err(CompileError::new(
                "NORN-V2-LITERAL",
                format!(
                    "T.snapshot {member:?} copies a currency-bound property; also declare a T.snapshot for its currency source on {}",
                    decl.name.0
                ),
                *node,
            ));
        };
        rewrites.push((
            member.clone(),
            norn_ir::metric::DimensionPath {
                links: Vec::new(),
                property: norn_ir::PropertyId(sibling_name),
            },
        ));
    }
    for (member, source) in rewrites {
        if let Some(prop) = decl.properties.get_mut(&member) {
            prop.contract.currency_source = Some(source);
        }
    }
    Ok(())
}

fn link_spec(
    scope: &Scope,
    registry: &Registry,
    value: P<Node>,
) -> Result<Option<LinkDecl>, CompileError> {
    let Some((Namespace::Type, "link", call)) = scope.builder_call(value) else {
        return Ok(None);
    };
    let [target, card] = call.as_call_expression().arguments().nodes() else {
        return Err(CompileError::new(
            "NORN-V2-LITERAL",
            "T.link(target, cardinality) takes two arguments",
            call,
        ));
    };
    let target = object_ref(scope, registry, *target)?;
    let card_name = scope.string(*card)?;
    let cardinality = cardinality(card_name).ok_or_else(|| {
        CompileError::new(
            "NORN-V2-LITERAL",
            format!("cardinality {card_name:?} is not one, optional, many or oneOrMore"),
            *card,
        )
    })?;
    Ok(Some(LinkDecl {
        target,
        cardinality,
        sealed_kernel: false,
    }))
}

pub(super) fn object_ref(
    scope: &Scope,
    registry: &Registry,
    input: P<Node>,
) -> Result<ObjectTypeName, CompileError> {
    let node = Scope::unwrap(input);
    if node.kind() == Kind::Identifier
        && let Some(name) = scope
            .symbol(node.text())
            .and_then(|key| registry.locals.object_bindings.get(key))
    {
        return Ok(name.clone());
    }
    if is_string_literal_like(node) && is_object_type_name(node.text()) {
        return Ok(ObjectTypeName(node.text().to_owned()));
    }
    Err(CompileError::new(
        "NORN-V2-NAME",
        "name a Norn.object binding declared above or a qualified type such as \"inventory.Lot\"",
        node,
    ))
}

fn anchors(
    scope: &Scope,
    node: Option<P<Node>>,
    at: P<Node>,
) -> Result<Vec<InterfaceName>, CompileError> {
    let anchor = |node: P<Node>| {
        CompileError::new(
            "NORN-V2-ANCHOR",
            "Norn.object names its L1/L2 interface anchors: implements: [\"finance.CashContainer\"]",
            node,
        )
    };
    let Some(node) = node else {
        return Err(anchor(at));
    };
    let mut out = Vec::new();
    for item in scope.list(node)? {
        let name = scope.string(item)?;
        if !is_object_type_name(name) {
            return Err(anchor(item));
        }
        out.push(InterfaceName(name.to_owned()));
    }
    if out.is_empty() {
        return Err(anchor(node));
    }
    Ok(out)
}

pub(super) fn distinct_from(
    scope: &Scope,
    node: Option<P<Node>>,
    target_is_object: bool,
) -> Result<Vec<super::model::DistinctFromDecl>, CompileError> {
    let Some(node) = node else {
        return Ok(Vec::new());
    };
    let mut out = Vec::new();
    for item in scope.list(node)? {
        let record = scope.record(item, &["target", "reason"], &["target", "reason"])?;
        let target_node = record.require("target")?;
        let target = scope.string(target_node)?;
        let valid_target = if target_is_object {
            is_object_type_name(target)
        } else {
            is_dotted_id(target, 2)
        };
        if !valid_target {
            return Err(CompileError::new(
                "NORN-V2-WAIVER",
                format!("distinctFrom target {target:?} must be a qualified name"),
                target_node,
            ));
        }
        let reason_node = record.require("reason")?;
        let reason = scope.string(reason_node)?.trim();
        if reason.is_empty() {
            return Err(CompileError::new(
                "NORN-V2-WAIVER",
                "distinctFrom waiver reason must be non-empty",
                reason_node,
            ));
        }
        out.push(super::model::DistinctFromDecl {
            target: target.to_owned(),
            reason: reason.to_owned(),
        });
    }
    Ok(out)
}

fn consumption(scope: &Scope, node: P<Node>) -> Result<ConsumptionMode, CompileError> {
    match scope.string(node)? {
        "unrestricted" => Ok(ConsumptionMode::Unrestricted),
        "affine" => Ok(ConsumptionMode::Affine),
        "linear" => Ok(ConsumptionMode::Linear),
        other => Err(CompileError::new(
            "NORN-V2-LITERAL",
            format!("consumption {other:?} is not unrestricted, affine or linear"),
            node,
        )),
    }
}

pub(super) fn marking_id(scope: &Scope, node: P<Node>) -> Result<MarkingId, CompileError> {
    let id = scope.string(node)?;
    if is_dotted_id(id, 1) {
        Ok(MarkingId(id.to_owned()))
    } else {
        Err(name_error(node, id))
    }
}

pub(super) fn marking_ids(scope: &Scope, node: P<Node>) -> Result<Vec<MarkingId>, CompileError> {
    scope
        .list(node)?
        .into_iter()
        .map(|item| marking_id(scope, item))
        .collect()
}

pub(super) fn names(scope: &Scope, node: P<Node>) -> Result<Vec<String>, CompileError> {
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    for item in scope.list(node)? {
        let name = scope.string(item)?;
        if !is_member_id(name) || !seen.insert(name) {
            return Err(name_error(item, name));
        }
        out.push(name.to_owned());
    }
    if out.is_empty() {
        return Err(CompileError::new(
            "NORN-V2-LITERAL",
            "expected at least one name",
            node,
        ));
    }
    Ok(out)
}

fn refusal(
    scope: &Scope,
    registry: &Registry,
    domain: &DomainDecl,
    spec: P<Node>,
) -> Result<RefusalDecl, CompileError> {
    let record = scope.record(spec, &["code", "status", "message", "payload"], &["code"])?;
    let code = local_id(scope, domain, record.require("code")?)?;
    let category = match record.get("status") {
        None => "precondition",
        Some(node) => {
            let status = scope.string(node)?;
            if !CATEGORIES.contains(&status) {
                return Err(CompileError::new(
                    "NORN-V2-LITERAL",
                    format!("status {status:?} is not a norn/refusal@2 category"),
                    node,
                ));
            }
            status
        }
    };
    let message = match record.get("message") {
        None => None,
        Some(node) => {
            let text = scope.string(node)?;
            norn_ir::v2::refusal::check_refusal_message(text)
                .map_err(|error| CompileError::new("NORN-V2-LITERAL", error.to_string(), node))?;
            Some(text.to_owned())
        }
    };
    let mut payload = BTreeMap::new();
    if let Some(node) = record.get("payload") {
        for (field, value, prop) in scope.entries(node)? {
            if !is_member_id(field) {
                return Err(name_error(prop, field));
            }
            payload.insert(field.to_owned(), value_type(scope, registry, value)?);
        }
    }
    Ok(RefusalDecl {
        code,
        category: category.to_owned(),
        message,
        payload,
    })
}

pub(super) fn declared_property<'a>(
    scope: &Scope,
    registry: &'a Registry,
    node: P<Node>,
) -> Option<&'a PropertyDecl> {
    let (root, segments) = flatten(node)?;
    let ["properties", property] = segments.as_slice() else {
        return None;
    };
    let key = scope.symbol(root.text())?;
    let name = registry.locals.object_bindings.get(key)?;
    registry.local_object(&name.0)?.properties.get(*property)
}

pub(super) fn value_type(
    scope: &Scope,
    registry: &Registry,
    input: P<Node>,
) -> Result<CoreType, CompileError> {
    let node = Scope::unwrap(input);
    if node.kind() == Kind::PropertyAccessExpression {
        if let Some(prop) = declared_property(scope, registry, node) {
            return Ok(prop.ty.clone());
        }
        return Err(CompileError::new(
            "NORN-V2-NAME",
            "reference a declared property as Object.properties.<name>",
            node,
        ));
    }
    if let Some(call) = scope.marking_call(node)
        && let [_, inner] = call.as_call_expression().arguments().nodes()
    {
        return core_type(scope, *inner);
    }
    core_type(scope, node)
}

pub(super) fn local_id(
    scope: &Scope,
    domain: &DomainDecl,
    node: P<Node>,
) -> Result<String, CompileError> {
    let id = scope.string(node)?;
    if is_member_id(id) {
        Ok(format!("{}.{id}", domain.namespace))
    } else {
        Err(name_error(node, id))
    }
}

pub(super) fn row_rule(
    scope: &Scope,
    registry: &Registry,
    rule_id: &str,
    object: &ObjectTypeName,
    node: P<Node>,
) -> Result<(RulePayloadV3, CoreProgram), CompileError> {
    let (payload, core, result) = row_program(scope, registry, rule_id, object, node)?;
    if payload.output != CoreType::Bool {
        return Err(CompileError::new(
            "NORN-V2-TYPE",
            "an invariant or law computes a boolean",
            result,
        ));
    }
    Ok((payload, core))
}

pub(super) fn row_program(
    scope: &Scope,
    registry: &Registry,
    rule_id: &str,
    object: &ObjectTypeName,
    node: P<Node>,
) -> Result<(RulePayloadV3, CoreProgram, P<Node>), CompileError> {
    let row = lambda(scope, node)?;
    if !row.members.is_empty() || !is_member_id(row.param) || !is_core_identifier(row.param) {
        return Err(name_error(row.node, row.param));
    }
    let aliases = BTreeMap::from([(row.param.to_owned(), object.clone())]);
    let inputs = BTreeMap::new();
    let env = Env {
        lexical: LexicalScope::Row(&row),
        aliases: &aliases,
        inputs: &inputs,
        objects: &registry.objects,
        base_objects: &registry.base_objects,
        settings: &registry.locals.settings,
        money: None,
    };
    let (core, ty) = Core::program(scope, &env, row.result)?;
    let slice = vec![SliceDeclaration {
        name: row.param.to_owned(),
        object_type: object.clone(),
        key: SliceKey::TriggerObject,
        optional: false,
    }];
    let payload = rule_payload(rule_id, inputs, ty, slice, &core);
    Ok((payload, core, row.result))
}

pub(super) fn rule_payload(
    rule_id: &str,
    params: BTreeMap<String, CoreType>,
    output: CoreType,
    slice: Vec<SliceDeclaration>,
    core: &CoreProgram,
) -> RulePayloadV3 {
    RulePayloadV3 {
        rule_id: rule_id.to_owned(),
        rule_version: RuleVersionV3::V3,
        params,
        output,
        slice,
        program: core.clone(),
        bound: None,
        on_unknown: norn_ir::v2::closure::LawPolicy::ImplicitRefusal,
    }
}

pub(super) fn is_version(text: &str) -> bool {
    let parts: Vec<&str> = text.split('.').collect();
    parts.len() == 3
        && parts
            .iter()
            .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
}

pub(super) fn snake(name: &str) -> String {
    let mut out = String::new();
    for (index, ch) in name.chars().enumerate() {
        if ch.is_ascii_uppercase() {
            if index > 0 {
                out.push('_');
            }
            out.push(ch.to_ascii_lowercase());
        } else {
            out.push(ch);
        }
    }
    out
}

pub(super) fn name_error(node: P<Node>, name: &str) -> CompileError {
    CompileError::new(
        "NORN-V2-NAME",
        format!("{name:?} is not a valid name here"),
        node,
    )
}
