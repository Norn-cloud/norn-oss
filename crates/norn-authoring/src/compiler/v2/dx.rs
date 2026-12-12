//! The functional "define it once" builders: `Norn.domain` declares a
//! namespace's version, scope and access once; `Norn.object`, `Norn.refusal`,
//! `Norn.action` and the domain form of `Norn.law` inherit them. Objects must
//! name their L1/L2 interface anchors, invariants and laws are pure row
//! lambdas, and every lambda lowers to a structured [`CoreProgram`].

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::v2::core::{CoreProgram, RulePayloadV3, RuleVersionV3};
use norn_ir::v2::proof::OriginMap;
use norn_ir::v2::ty::CoreType;
use norn_ir::{
    ConsumptionMode, InterfaceName, MarkingId, ObjectTypeName, SliceDeclaration, SliceKey,
    ZenExpression,
};
use tsrs_ast::{Kind, Node};
use tsrs_core::P;

use super::anf::{Core, Env, SettingConst, flatten};
use super::core_zen;
use super::lambda::lambda;
use super::model::{
    CollaborativeDecl, DomainDecl, InheritedMembers, LifecycleDecl, LinkDecl, ObjectDecl,
    PropertyDecl, RefusalDecl, cardinality,
};
use super::syntax::{
    Builder, Namespace, Record, Scope, is_dotted_id, is_member_id, is_object_type_name,
    is_zen_identifier,
};
use super::types::core_type;
use super::{DefinitionKind, Payload};
use crate::compiler::types::{CompileError, is_string_literal_like};

const DOMAIN_REQUIRED: [&str; 4] = ["namespace", "version", "scope", "access"];
const DOMAIN_MEMBERS: [&str; 5] = ["namespace", "version", "scope", "access", "timezone"];
const OBJECT_MEMBERS: [&str; 14] = [
    "catalog",
    "name",
    "namingSeries",
    "ownedRows",
    "extends",
    "unique",
    "implements",
    "consumption",
    "properties",
    "lifecycle",
    "links",
    "markings",
    "invariants",
    "distinctFrom",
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
const STATUS: &str = "status";
/// The kernel scope dimensions a domain may require, in scope-key order.
const SCOPE_DIMENSIONS: [&str; 5] = ["org", "tenant", "workspace", "environment", "business_unit"];

/// Declarations visible to later builders of the same module.
#[derive(Default)]
pub(super) struct Registry {
    domains: BTreeMap<String, DomainDecl>,
    /// Object declarations by qualified type name.
    pub(super) objects: BTreeMap<String, ObjectDecl>,
    /// External base object schemas (from `--base` / `--foundation`) by qualified type name.
    pub(super) base_objects: BTreeMap<String, ObjectDecl>,
    object_bindings: BTreeMap<String, ObjectTypeName>,
    /// Refusal declarations by binding.
    pub(super) refusals: BTreeMap<String, RefusalDecl>,
    /// Action ids by binding.
    pub(super) actions: BTreeMap<String, String>,
    /// Setting constants by binding.
    pub(super) settings: BTreeMap<String, SettingConst>,
    /// The claim bindings of every action, by action id.
    pub(super) action_bindings: BTreeMap<String, Vec<norn_ir::v2::claims::ResourceBinding>>,
    /// Ledger declarations by binding.
    pub(super) ledgers: BTreeMap<String, super::model::LedgerDecl>,
}

impl Registry {
    /// Looks up a local object declaration first, then an external base object schema.
    pub(super) fn object(&self, name: &str) -> Option<&ObjectDecl> {
        self.objects
            .get(name)
            .or_else(|| self.base_objects.get(name))
    }
}

/// One lowered declaration and the core programs it owns, by rule id.
pub(super) struct Declared {
    pub(super) kind: DefinitionKind,
    pub(super) id: String,
    pub(super) payload: Payload,
    pub(super) cores: Vec<(String, CoreProgram)>,
}

/// Lowers one domain-form builder call bound to `binding`.
pub(super) fn lower(
    scope: &Scope,
    registry: &mut Registry,
    builder: Builder,
    binding: &str,
    call: P<Node>,
    origins: &mut OriginMap,
) -> Result<Declared, CompileError> {
    origins
        .spans
        .insert(scope.origin_key(binding, ""), scope.span(call));
    if builder == Builder::Domain {
        let decl = domain(scope, call)?;
        registry.domains.insert(binding.to_owned(), decl.clone());
        return Ok(Declared {
            kind: DefinitionKind::Domain,
            id: decl.namespace.clone(),
            payload: Payload::Domain(decl),
            cores: Vec::new(),
        });
    }
    let (domain, spec) = domain_args(scope, registry, call)?;
    match builder {
        Builder::Object => object(scope, registry, &domain, binding, spec),
        Builder::Refusal => {
            let decl = refusal(scope, registry, &domain, spec)?;
            registry.refusals.insert(binding.to_owned(), decl.clone());
            Ok(Declared {
                kind: DefinitionKind::Refusal,
                id: decl.code.clone(),
                payload: Payload::Refusal(decl),
                cores: Vec::new(),
            })
        }
        Builder::Action => {
            let (id, decl, cores) =
                super::dx_action::action(scope, registry, &domain, binding, spec, origins)?;
            registry.actions.insert(binding.to_owned(), id.clone());
            registry
                .action_bindings
                .insert(id.clone(), decl.contract.bindings.clone());
            Ok(Declared {
                kind: DefinitionKind::Action,
                id,
                payload: Payload::ActionDecl(Box::new(decl)),
                cores,
            })
        }
        Builder::Law => {
            let record = scope.record(
                spec,
                &["id", "on", "invariant", "onUnknown"],
                &["id", "on", "invariant"],
            )?;
            let id = local_id(scope, &domain, record.require("id")?)?;
            let on_node = record.require("on")?;
            let on = object_ref(scope, registry, on_node)?;
            if !registry.objects.contains_key(&on.0) {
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
        Builder::Setting => super::dx_policy::setting_decl(scope, registry, &domain, binding, spec),
        Builder::Ledger => super::dx_policy::ledger_decl(scope, registry, &domain, binding, spec),
        Builder::NoOverlap => super::dx_object::no_overlap(scope, registry, &domain, spec),
        Builder::Access => super::dx_policy::access_decl(scope, registry, &domain, spec),
        Builder::View => super::dx_view::view(scope, registry, &domain, binding, spec, origins),
        Builder::Lexicon => {
            super::dx_lexicon::lexicon(scope, Some(&domain), binding, spec, origins)
        }
        Builder::Rule | Builder::Affine | Builder::Domain => Err(CompileError::new(
            "NORN-V2-DOMAIN",
            "this builder does not take a Norn.domain(...) binding",
            call,
        )),
    }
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
        .and_then(|key| registry.domains.get(key))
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
    let timezone = match record.get("timezone") {
        Some(node) => {
            let tz = scope.string(node)?;
            if tz.is_empty()
                || tz.bytes().any(|b| !b.is_ascii_graphic())
                || tz.starts_with('/')
                || tz.ends_with('/')
            {
                return Err(CompileError::new(
                    "NORN-V2-TIMEZONE",
                    "timezone must be a non-empty IANA timezone such as \"Africa/Cairo\"",
                    node,
                ));
            }
            Some(tz.to_owned())
        }
        None => None,
    };
    Ok(DomainDecl {
        namespace: namespace.to_owned(),
        version: version.to_owned(),
        scope: dimensions,
        access: access.to_owned(),
        timezone,
    })
}

fn object(
    scope: &Scope,
    registry: &mut Registry,
    domain: &DomainDecl,
    binding: &str,
    spec: P<Node>,
) -> Result<Declared, CompileError> {
    let record = scope.record(spec, &OBJECT_MEMBERS, &["name", "properties"])?;
    let name_node = record.require("name")?;
    let name = scope.string(name_node)?;
    let type_name = format!("{}.{name}", domain.namespace);
    if !is_object_type_name(&type_name) || registry.objects.contains_key(&type_name) {
        return Err(CompileError::new(
            "NORN-V2-NAME",
            format!("{name:?} must be a new PascalCase type name"),
            name_node,
        ));
    }
    let consumption = match record.get("consumption") {
        None => ConsumptionMode::Unrestricted,
        Some(node) => consumption(scope, node)?,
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
        implements,
        consumption,
        properties: BTreeMap::new(),
        links: BTreeMap::new(),
        lifecycle: None,
        markings,
        extends: None,
        catalog: BTreeMap::new(),
        unique: Vec::new(),
        invariants: Vec::new(),
        version: domain.version.clone(),
        scope: domain.scope.clone(),
        naming_series: None,
        owned_rows: BTreeMap::new(),
        distinct_from,
        inherited: InheritedMembers::default(),
    };
    members(scope, registry, &mut decl, &record)?;
    let rows = parent
        .as_ref()
        .map(|parent| (parent.naming_series.clone(), parent.owned_rows.clone()));
    let inherited = super::dx_object::inherit(&mut decl, parent, record.get("consumption"), spec)?;
    super::dx_rows::object_rows(scope, registry, &mut decl, rows, &record)?;
    super::dx_object::unique(scope, &mut decl, record.get("unique"))?;
    if let Some(node) = record.get("catalog") {
        decl.catalog = super::dx_catalog::lower(scope, &decl, node)?;
    }
    let object_type = decl.name.clone();
    registry.objects.insert(type_name.clone(), decl);
    registry
        .object_bindings
        .insert(binding.to_owned(), object_type.clone());
    let (mut invariants, mut cores) =
        invariants(scope, registry, domain, name, &object_type, &record)?;
    super::dx_object::rebind(inherited, &object_type, &mut invariants, &mut cores, spec)?;
    let decl = registry
        .objects
        .get_mut(&type_name)
        .map(|decl| {
            decl.invariants = invariants;
            decl.clone()
        })
        .ok_or_else(|| CompileError::new("NORN-V2-NAME", "object vanished", spec))?;
    Ok(Declared {
        kind: DefinitionKind::Object,
        id: type_name,
        payload: Payload::Object(Box::new(decl)),
        cores,
    })
}

fn members(
    scope: &Scope,
    registry: &Registry,
    decl: &mut ObjectDecl,
    record: &Record,
) -> Result<(), CompileError> {
    for (member, value, prop) in scope.entries(record.require("properties")?)? {
        property(scope, registry, decl, member, value, prop)?;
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
            property(scope, registry, decl, member, value, prop)?;
        }
    }
    if let Some(node) = record.get("lifecycle") {
        let lifecycle = lifecycle(scope, node)?;
        let ty = CoreType::Enum {
            values: lifecycle.states.iter().cloned().collect(),
        };
        if decl.properties.contains_key(STATUS) || decl.links.contains_key(STATUS) {
            return Err(CompileError::new(
                "NORN-V2-NAME",
                "a lifecycle owns the status property; rename the declared one",
                node,
            ));
        }
        let status = PropertyDecl {
            ty,
            markings: Vec::new(),
            collaborative: None,
        };
        decl.properties.insert(STATUS.to_owned(), status);
        decl.lifecycle = Some(lifecycle);
    }
    Ok(())
}

type Invariants = (Vec<RulePayloadV3>, Vec<(String, CoreProgram)>);

fn invariants(
    scope: &Scope,
    registry: &Registry,
    domain: &DomainDecl,
    name: &str,
    object_type: &ObjectTypeName,
    record: &Record,
) -> Result<Invariants, CompileError> {
    let mut cores = Vec::new();
    let mut invariants = Vec::new();
    if let Some(node) = record.get("invariants") {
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
) -> Result<(), CompileError> {
    if !is_member_id(member)
        || decl.properties.contains_key(member)
        || decl.links.contains_key(member)
    {
        return Err(name_error(prop, member));
    }
    if let Some(link) = link_spec(scope, registry, value)? {
        decl.links.insert(member.to_owned(), link);
        return Ok(());
    }
    let mut ty_node = value;
    let mut markings = Vec::new();
    let mut collaborative = None;
    loop {
        if let Some(call) = scope.marking_call(ty_node) {
            let [id, inner] = call.as_call_expression().arguments().nodes() else {
                return Err(CompileError::new(
                    "NORN-V2-LITERAL",
                    "marking(id, type) takes a marking id and a T.* type",
                    call,
                ));
            };
            markings.push(marking_id(scope, *id)?);
            ty_node = *inner;
            continue;
        }
        if let Some(call) = scope.collaborative_call(ty_node) {
            if collaborative.is_some() {
                return Err(CompileError::new(
                    "NORN-V2-LITERAL",
                    "a property may declare collaborative(...) at most once",
                    call,
                ));
            }
            let (inner, decl_meta) = parse_collaborative(scope, call)?;
            collaborative = Some(decl_meta);
            ty_node = inner;
            continue;
        }
        break;
    }
    let ty = core_type(scope, ty_node)?;
    decl.properties.insert(
        member.to_owned(),
        PropertyDecl {
            ty,
            markings,
            collaborative,
        },
    );
    Ok(())
}

fn parse_collaborative(
    scope: &Scope,
    call: P<Node>,
) -> Result<(P<Node>, CollaborativeDecl), CompileError> {
    let args = call.as_call_expression().arguments().nodes();
    let (inner, opts) = match args {
        [inner] => (*inner, None),
        [inner, opts] => (*inner, Some(*opts)),
        _ => {
            return Err(CompileError::new(
                "NORN-V2-LITERAL",
                "collaborative(type, options?) takes a T.* type and optional options object",
                call,
            ));
        }
    };
    let mut driver = "loro".to_owned();
    let mut checkpoint_action = None;
    let mut presence = true;
    if let Some(opts_node) = opts {
        let record = scope.record(opts_node, &["driver", "checkpointAction", "presence"], &[])?;
        if let Some(node) = record.get("driver") {
            let value = scope.string(node)?;
            if !matches!(value, "loro" | "yrs") {
                return Err(CompileError::new(
                    "NORN-V2-LITERAL",
                    "collaborative driver must be \"loro\" or \"yrs\"",
                    node,
                ));
            }
            value.clone_into(&mut driver);
        }
        if let Some(node) = record.get("checkpointAction") {
            let action = scope.string(node)?;
            if !is_dotted_id(action, 2) {
                return Err(CompileError::new(
                    "NORN-V2-NAME",
                    "checkpointAction must be a dotted action id",
                    node,
                ));
            }
            checkpoint_action = Some(action.to_owned());
        }
        if let Some(node) = record.get("presence") {
            presence = scope.boolean(node)?;
        }
    }
    Ok((
        inner,
        CollaborativeDecl {
            driver,
            checkpoint_action,
            presence,
        },
    ))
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
    }))
}

/// The object type a binding identifier or a qualified type string names.
pub(super) fn object_ref(
    scope: &Scope,
    registry: &Registry,
    input: P<Node>,
) -> Result<ObjectTypeName, CompileError> {
    let node = Scope::unwrap(input);
    if node.kind() == Kind::Identifier
        && let Some(name) = scope
            .symbol(node.text())
            .and_then(|key| registry.object_bindings.get(key))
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

fn lifecycle(scope: &Scope, node: P<Node>) -> Result<LifecycleDecl, CompileError> {
    let record = scope.record(node, &["states", "initial"], &["states", "initial"])?;
    let states = names(scope, record.require("states")?)?;
    let initial_node = record.require("initial")?;
    let initial = scope.string(initial_node)?;
    if !states.iter().any(|state| state == initial) {
        return Err(CompileError::new(
            "NORN-V2-NAME",
            format!("initial state {initial:?} is not one of the states"),
            initial_node,
        ));
    }
    Ok(LifecycleDecl {
        states,
        initial: initial.to_owned(),
    })
}

pub(super) fn marking_id(scope: &Scope, node: P<Node>) -> Result<MarkingId, CompileError> {
    let id = scope.string(node)?;
    if is_dotted_id(id, 1) {
        Ok(MarkingId(id.to_owned()))
    } else {
        Err(name_error(node, id))
    }
}

fn marking_ids(scope: &Scope, node: P<Node>) -> Result<Vec<MarkingId>, CompileError> {
    scope
        .list(node)?
        .into_iter()
        .map(|item| marking_id(scope, item))
        .collect()
}

/// A non-empty list of distinct `snake_case` names.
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
    let record = scope.record(spec, &["code", "status", "payload"], &["code"])?;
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
        payload,
    })
}

/// A `T.*` type, a `marking(...)`-wrapped one, or `Object.properties.<name>`.
pub(super) fn value_type(
    scope: &Scope,
    registry: &Registry,
    input: P<Node>,
) -> Result<CoreType, CompileError> {
    let node = Scope::unwrap(input);
    if node.kind() == Kind::PropertyAccessExpression {
        if let Some((root, segments)) = flatten(node)
            && let ["properties", property] = segments.as_slice()
            && let Some(type_name) = scope
                .symbol(root.text())
                .and_then(|key| registry.object_bindings.get(key))
            && let Some(prop) = registry
                .objects
                .get(&type_name.0)
                .and_then(|decl| decl.properties.get(*property))
        {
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

/// `namespace.<id>` for a `snake_case` id written against `domain`.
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

/// A boolean rule over one row of `object`, read through the lambda parameter.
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

/// A rule of any type over one row of `object`, read through the lambda
/// parameter, with the returned expression's node.
pub(super) fn row_program(
    scope: &Scope,
    registry: &Registry,
    rule_id: &str,
    object: &ObjectTypeName,
    node: P<Node>,
) -> Result<(RulePayloadV3, CoreProgram, P<Node>), CompileError> {
    let row = lambda(scope, node)?;
    if !row.members.is_empty() || !is_member_id(row.param) || !is_zen_identifier(row.param) {
        return Err(name_error(row.node, row.param));
    }
    let aliases = BTreeMap::from([(row.param.to_owned(), object.clone())]);
    let inputs = BTreeMap::new();
    let env = Env {
        ctx: None,
        members: &row.members,
        aliases: &aliases,
        locals: &row.locals,
        inputs: &inputs,
        objects: &registry.objects,
        base_objects: &registry.base_objects,
        settings: &registry.settings,
    };
    let (core, ty) = Core::program(scope, &env, row.result)?;
    let slice = vec![SliceDeclaration {
        name: row.param.to_owned(),
        object_type: object.clone(),
        key: SliceKey::TriggerObject,
        optional: false,
    }];
    let payload = rule_payload(rule_id, inputs, ty, slice, &core, row.node)?;
    Ok((payload, core, row.result))
}

/// The `RuleIR` v3 payload whose ZEN body prints `core`.
pub(super) fn rule_payload(
    rule_id: &str,
    params: BTreeMap<String, CoreType>,
    output: CoreType,
    slice: Vec<SliceDeclaration>,
    core: &CoreProgram,
    at: P<Node>,
) -> Result<RulePayloadV3, CompileError> {
    let body = match core_zen::render(core) {
        Ok(body) => Some(ZenExpression(body)),
        Err(_) if core_zen::has_fold(core) => None,
        Err(message) => return Err(CompileError::new("NORN-V2-LAMBDA", message, at)),
    };
    Ok(RulePayloadV3 {
        rule_id: rule_id.to_owned(),
        rule_version: RuleVersionV3::V3,
        params,
        output,
        slice,
        program: Some(core.clone()),
        body,
        bound: None,
        on_unknown: norn_ir::v2::closure::LawPolicy::ImplicitRefusal,
    })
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
