use std::collections::{BTreeMap, BTreeSet};

use norn_ir::v2::claims::{ActionContractV2, ActionVersionV2, BindingMode, ResourceBinding};
use norn_ir::v2::core::{BinOp, Block, CoreProgram, Op, ReadPath, RulePayloadV3};
use norn_ir::v2::proof::OriginMap;
use norn_ir::v2::ty::CoreType;
use norn_ir::{MarkingId, ObjectTypeName, PropertyId, SliceDeclaration, SliceKey};
use tsrs_ast::{Kind, Node};
use tsrs_core::P;

use super::anf::{Core, Env, LexicalScope};
use super::core_ty;
use super::dx::{
    Registry, declared_property, local_id, name_error, object_ref, rule_payload, value_type,
};
use super::dx_effects::{ID_TYPE, Transfer, bound_target, is_ctx_member};
use super::lambda::{Lambda, input_uses, lambda};
use super::model::{
    ActionDecl, DomainDecl, GuardDecl, LinkWriteDecl, RefusalDecl, TransferDecl, WriteDecl,
};
use super::syntax::{Namespace, Record, Scope, is_core_identifier, is_dotted_id, is_member_id};
use super::used::used_parts;
use crate::compiler::types::CompileError;

const ACTION_MEMBERS: [&str; 20] = [
    "id",
    "review",
    "decisionBasis",
    "authority",
    "ownedRows",
    "consumes",
    "pins",
    "produces",
    "input",
    "refusal",
    "access",
    "decide",
    "commands",
    "timers",
    "acceptReceipt",
    "distinctFrom",
    "confidentialOutcome",
    "global",
    "preflightOnly",
    "reverses",
];
const MODES: [(&str, BindingMode); 3] = [
    ("consumes", BindingMode::Consume),
    ("pins", BindingMode::Pin),
    ("produces", BindingMode::Produce),
];

struct Target {
    binding: String,
    object_type: ObjectTypeName,
    property: String,
    ty: CoreType,
    value: P<Node>,
    link: Option<ObjectTypeName>,
}

struct Refuse {
    code: String,
    when: P<Node>,
    payload: Vec<(String, CoreType, P<Node>)>,
}

struct Pending {
    rule_id: String,
    output: CoreType,
    core: CoreProgram,
}

type PendingGuard = (String, Pending, Vec<(String, Pending)>);
pub(super) type LoweredAction = (String, ActionDecl, Vec<(String, CoreProgram)>);

struct Lowered {
    writes: Vec<(Target, Pending)>,
    guards: Vec<PendingGuard>,
    links: Vec<(Target, Pending)>,
    moves: Vec<(Transfer, Pending)>,
}

pub(super) fn action(
    scope: &Scope,
    registry: &Registry,
    domain: &DomainDecl,
    binding: &str,
    spec: P<Node>,
    origins: &mut OriginMap,
) -> Result<LoweredAction, CompileError> {
    let record = scope.record(spec, &ACTION_MEMBERS, &["id", "decide"])?;
    let action_id = local_id(scope, domain, record.require("id")?)?;
    let bindings = bindings(scope, registry, &record, binding, origins)?;
    let decide = lambda(scope, record.require("decide")?)?;
    origins
        .spans
        .insert(scope.origin_key(binding, "decide"), scope.span(decide.node));
    let decision = scope.record(decide.result, &["refuse", "write", "transfers"], &[])?;
    let (targets, bound) = targets(scope, registry, &bindings, &decide, decision.get("write"))?;
    let moves =
        super::dx_effects::transfers(scope, registry, &bindings, decision.get("transfers"))?;
    let receipt = super::dx_effects::receipt(scope, registry, &record, &bindings)?;
    let mut rows = BTreeMap::new();
    let owned_rows = super::dx_rows::action_rows(scope, registry, &record, &bindings, &mut rows)?;
    let mut inputs = inputs(scope, registry, &record, &decide, &targets, rows)?;
    if let Some(receipt) = &receipt {
        let field = receipt.reference_field.clone();
        if inputs.get(&field).is_some_and(|ty| *ty != ID_TYPE) {
            return Err(name_error(spec, &field));
        }
        inputs.insert(field, ID_TYPE);
    }
    let money = money_inputs(scope, registry, &record, &decide, &targets)?;
    let system = super::dx_effects::system_params(&decide);
    let mut params = inputs.clone();
    params.extend(system.clone());
    let refuses = refuses(scope, registry, decision.get("refuse"))?;
    let refusals = refusal_codes(scope, registry, &record, &refuses)?;
    let readable: BTreeMap<String, ObjectTypeName> = bindings
        .iter()
        .filter(|resource| resource.mode != BindingMode::Produce)
        .map(|resource| (resource.name.clone(), resource.object_type.clone()))
        .collect();
    let env = Env {
        lexical: LexicalScope::Decision(&decide),
        aliases: &readable,
        inputs: &params,
        objects: &registry.objects,
        base_objects: &registry.base_objects,
        settings: &registry.locals.settings,
        money: Some(&money),
    };
    let mut lowered = lower(scope, &env, &action_id, targets, refuses, moves)?;
    synthesize_snapshots(
        &SnapshotContext {
            registry,
            action_id: &action_id,
            bindings: &bindings,
            readable: &readable,
            bound: &bound,
            receipt: receipt.as_ref(),
        },
        &mut lowered,
        spec,
    )?;
    let read = read_aliases(&lowered);
    let written = lowered
        .writes
        .iter()
        .chain(&lowered.links)
        .map(|(target, _)| target.binding.as_str())
        .chain(bound.iter().map(|link| link.alias.as_str()))
        .chain(owned_rows.iter().map(|row| row.binding.as_str()))
        .collect();
    let slice = slice(registry, &bindings, &read, &written);
    let access = parse_action_access(scope, &record, domain)?;
    let commands = super::dx_effects::commands(scope, &record, &inputs, &bindings)?;
    let mut finished = finish(lowered, &params, &slice, spec)?;
    let timers = super::dx_effects::timers(scope, registry, &record, &bindings, &finished.writes)?;
    let mut link_writes = bound;
    link_writes.extend(finished.links);
    link_writes.sort_by(|a, b| (&a.alias, &a.link).cmp(&(&b.alias, &b.link)));
    let distinct_from = super::dx::distinct_from(scope, record.get("distinctFrom"), false)?;
    let confidential_outcome = parse_confidential_outcome(scope, registry, &record)?;
    let reverses = super::dx_agg_rev::parse_action_reverses(
        scope,
        registry,
        &bindings,
        record.get("reverses"),
    )?;
    let contract = ActionContractV2 {
        action_id: action_id.clone(),
        action_version: ActionVersionV2::V2,
        bindings,
        preflight_only: flag(scope, &record, "preflightOnly")?,
        global: flag(scope, &record, "global")?,
    };
    let blanks = super::dx_prose::blanks(
        registry,
        &contract,
        &params,
        &slice,
        &finished.writes,
        receipt.as_ref(),
        spec,
    )?;
    for (write, core) in blanks {
        finished.cores.push((write.rule.rule_id.clone(), core));
        finished.writes.push(write);
    }
    let (decision_basis, count_binding) = match record.get("decisionBasis") {
        Some(node) if scope.deref(node).kind() == Kind::ObjectLiteralExpression => {
            let (basis, binding) =
                super::dx_count::count_binding(scope, registry, node, &contract)?;
            (Some(basis), Some(binding))
        }
        Some(node) => {
            let name = scope.string(node)?;
            let basis = norn_ir::v2::decision::DecisionBasis::parse(name)
                .filter(|basis| !basis.is_count())
                .ok_or_else(|| name_error(node, name))?;
            (Some(basis), None)
        }
        None => (None, None),
    };
    let authority = record
        .get("authority")
        .map(|node| {
            let name = scope.string(node)?;
            contract
                .bindings
                .iter()
                .any(|binding| binding.name == name && binding.mode != BindingMode::Produce)
                .then(|| name.to_owned())
                .ok_or_else(|| name_error(node, name))
        })
        .transpose()?;
    let mut decl = ActionDecl {
        contract,
        input_schema: inputs,
        slice,
        writes: finished.writes,
        preconditions: finished.preconditions,
        refusals,
        access,
        scope: domain.scope.clone(),
        timezone: domain.timezone.clone(),
        system_params: system,
        link_writes,
        transfers: finished.transfers,
        commands,
        timers,
        accept_receipt: receipt,
        owned_rows,
        distinct_from,
        confidential_outcome,
        review: None,
        decision_basis,
        count_binding,
        authority,
        reverses,
        prose: None,
    };
    if decl.authority.is_some() {
        decl.system_params.insert(
            norn_ir::v2::decision::AUTHORITY_CAPABILITY.into(),
            CoreType::Bool,
        );
    }
    if decl.decision_basis.is_some() {
        decl.system_params.insert(
            norn_ir::v2::decision::DECISION_CAPABILITY.into(),
            CoreType::Bool,
        );
    }
    decl.review = super::dx_review::review(scope, registry, &record, &decl)?;
    Ok((action_id, decl, finished.cores))
}

fn read_aliases(lowered: &Lowered) -> BTreeSet<String> {
    let mut read = BTreeSet::new();
    for pending in lowered.programs() {
        let mut alias = |path: &ReadPath| {
            read.insert(path.alias.clone());
        };
        reads(&pending.core.body, &mut alias);
        for table in pending.core.tables.iter() {
            for arm in table.arms.iter() {
                reads(&arm.body, &mut alias);
            }
        }
    }
    read
}

fn flag(scope: &Scope, record: &Record, member: &str) -> Result<bool, CompileError> {
    record
        .get(member)
        .map_or(Ok(false), |node| scope.boolean(node))
}

fn parse_action_access(
    scope: &Scope,
    record: &Record,
    domain: &DomainDecl,
) -> Result<String, CompileError> {
    match record.get("access") {
        Some(node) => {
            let policy = scope.string(node)?;
            if !is_dotted_id(policy, 2) {
                return Err(name_error(node, policy));
            }
            Ok(policy.to_owned())
        }
        None => Ok(domain.access.clone()),
    }
}

fn parse_confidential_outcome(
    scope: &Scope,
    registry: &Registry,
    record: &Record,
) -> Result<Vec<MarkingId>, CompileError> {
    let Some(node) = record.get("confidentialOutcome") else {
        return Ok(Vec::new());
    };
    let ids = super::dx::marking_ids(scope, node)?;
    if ids.is_empty() {
        return Err(CompileError::new(
            "NORN-V2-LITERAL",
            "confidentialOutcome must list at least one non-public marking; omit confidentialOutcome for a public outcome",
            node,
        ));
    }
    let carried = |id: &MarkingId| {
        registry
            .objects
            .values()
            .chain(registry.base_objects.values())
            .any(|object| {
                object.markings.contains(id)
                    || object
                        .properties
                        .values()
                        .any(|property| property.markings.contains(id))
            })
    };
    if let Some(id) = ids.iter().find(|id| !carried(id)) {
        return Err(CompileError::new(
            "NORN-V2-ACCESS",
            format!(
                "confidentialOutcome names {}, which no object or property carries",
                id.0
            ),
            node,
        ));
    }
    Ok(ids)
}

struct Finished {
    writes: Vec<WriteDecl>,
    preconditions: Vec<GuardDecl>,
    links: Vec<LinkWriteDecl>,
    transfers: Vec<TransferDecl>,
    cores: Vec<(String, CoreProgram)>,
}

fn finish(
    lowered: Lowered,
    inputs: &BTreeMap<String, CoreType>,
    slice: &[SliceDeclaration],
    at: P<Node>,
) -> Result<Finished, CompileError> {
    let mut cores = Vec::new();
    let mut payload = |pending: Pending| -> Result<RulePayloadV3, CompileError> {
        let used = used_parts(&pending.core, inputs, slice).ok_or_else(|| {
            CompileError::new(
                "NORN-V2-INPUT",
                format!("the inputs of rule {} can't be numbered", pending.rule_id),
                at,
            )
        })?;
        let rule = rule_payload(
            &pending.rule_id,
            used.params,
            pending.output,
            used.slice,
            &used.core,
        );
        cores.push((pending.rule_id, used.core));
        Ok(rule)
    };
    let mut writes = Vec::new();
    for (target, pending) in lowered.writes {
        writes.push(WriteDecl {
            binding: target.binding,
            object_type: target.object_type,
            property: PropertyId(target.property),
            rule: payload(pending)?,
        });
    }
    let mut preconditions = Vec::new();
    for (refusal, when, fields) in lowered.guards {
        let rule = payload(when)?;
        let mut operands = BTreeMap::new();
        for (field, pending) in fields {
            operands.insert(field, payload(pending)?);
        }
        preconditions.push(GuardDecl {
            refusal,
            rule,
            payload: operands,
        });
    }
    let mut links = Vec::new();
    for (target, pending) in lowered.links {
        links.push(LinkWriteDecl {
            alias: target.binding,
            object_type: target.object_type,
            link: target.property,
            target_type: target.link.unwrap_or_else(|| ObjectTypeName(String::new())),
            target_binding: None,
            rule: Some(payload(pending)?),
        });
    }
    let mut transfers = Vec::new();
    for (transfer, pending) in lowered.moves {
        transfers.push(TransferDecl {
            ledger: transfer.ledger,
            from: transfer.from,
            to: transfer.to,
            property: PropertyId(transfer.property),
            amount: payload(pending)?,
        });
    }
    Ok(Finished {
        writes,
        preconditions,
        links,
        transfers,
        cores,
    })
}

impl Lowered {
    fn programs(&self) -> Vec<&Pending> {
        let mut out: Vec<&Pending> = self.writes.iter().map(|(_, pending)| pending).collect();
        for (_, when, fields) in &self.guards {
            out.push(when);
            out.extend(fields.iter().map(|(_, pending)| pending));
        }
        out.extend(self.links.iter().map(|(_, pending)| pending));
        out.extend(self.moves.iter().map(|(_, pending)| pending));
        out
    }
}

fn lower(
    scope: &Scope,
    env: &Env<'_>,
    action_id: &str,
    targets: Vec<Target>,
    refuses: Vec<Refuse>,
    moves: Vec<Transfer>,
) -> Result<Lowered, CompileError> {
    let program =
        |rule_id: String, output: Option<CoreType>, at: P<Node>| -> Result<Pending, CompileError> {
            let (core, ty) = Core::program_expect(scope, env, at, output.as_ref())?;
            let output = fit(&ty, output, at)?;
            Ok(Pending {
                rule_id,
                output,
                core,
            })
        };
    let mut writes = Vec::new();
    let mut links = Vec::new();
    for target in targets {
        if target.link.is_some() {
            let rule_id = format!("{action_id}.link.{}.{}", target.binding, target.property);
            let pending = program(rule_id, Some(target.ty.clone()), target.value)?;
            links.push((target, pending));
            continue;
        }
        let rule_id = format!("{action_id}.write.{}.{}", target.binding, target.property);
        let pending = program(rule_id, Some(target.ty.clone()), target.value)?;
        writes.push((target, pending));
    }
    let mut transfers = Vec::new();
    let mut written: BTreeSet<(String, String)> = writes
        .iter()
        .map(|(target, _): &(Target, Pending)| (target.binding.clone(), target.property.clone()))
        .collect();
    for (index, transfer) in moves.into_iter().enumerate() {
        for (binding, fun) in [(&transfer.from, BinOp::Sub), (&transfer.to, BinOp::Add)] {
            let at = transfer.amount;
            if !written.insert((binding.clone(), transfer.property.clone())) {
                return Err(CompileError::new(
                    "NORN-V2-TRANSFER",
                    format!(
                        "{binding}.{} is moved by a transfer; do not also write it",
                        transfer.property
                    ),
                    at,
                ));
            }
            let (core, ty) = Core::transfer(scope, env, (binding, &transfer.property), fun, at)?;
            let output = fit(&ty, Some(transfer.ty.clone()), at)?;
            let rule_id = format!("{action_id}.write.{binding}.{}", transfer.property);
            let target = Target {
                binding: binding.clone(),
                object_type: transfer.object_type.clone(),
                property: transfer.property.clone(),
                ty: transfer.ty.clone(),
                value: at,
                link: None,
            };
            writes.push((
                target,
                Pending {
                    rule_id,
                    output,
                    core,
                },
            ));
        }
        let rule_id = format!("{action_id}.transfer.{index}");
        let pending = program(rule_id, Some(transfer.ty.clone()), transfer.amount)?;
        transfers.push((transfer, pending));
    }
    lower_guards(action_id, writes, links, transfers, refuses, program)
}

pub(super) fn fit(
    ty: &CoreType,
    output: Option<CoreType>,
    at: P<Node>,
) -> Result<CoreType, CompileError> {
    if let Some(declared) = &output
        && let Some((from, to)) = core_ty::rescaled(ty, declared)
    {
        let message = if core_ty::is_int(declared) {
            format!(
                "this value is a decimal of scale {from} but the property is an integer; a decimal never narrows into an integer, so declare the property T.decimal({{ scale: {from} }}) or compute an integer"
            )
        } else {
            format!(
                "this value has scale {from} but is stored at scale {to}; state the rounding with E.round(value, {to}, mode) or E.div(num, den, {{ scale: {to}, rounding }})"
            )
        };
        return Err(CompileError::new("NORN-V2-SCALE", message, at));
    }
    let output = match output {
        Some(declared) if core_ty::fits(ty, &declared) => declared,
        Some(_) => {
            return Err(CompileError::new(
                "NORN-V2-TYPE",
                "this value does not fit the declared property or payload type",
                at,
            ));
        }
        None if *ty == CoreType::Bool => CoreType::Bool,
        None => {
            return Err(CompileError::new(
                "NORN-V2-TYPE",
                "a refusal condition computes a boolean",
                at,
            ));
        }
    };
    Ok(output)
}

fn lower_guards(
    action_id: &str,
    writes: Vec<(Target, Pending)>,
    links: Vec<(Target, Pending)>,
    moves: Vec<(Transfer, Pending)>,
    refuses: Vec<Refuse>,
    program: impl Fn(String, Option<CoreType>, P<Node>) -> Result<Pending, CompileError>,
) -> Result<Lowered, CompileError> {
    let mut guards = Vec::new();
    let mut seen: BTreeMap<String, usize> = BTreeMap::new();
    for refuse in refuses {
        let tail = refuse
            .code
            .rsplit_once('.')
            .map_or(refuse.code.as_str(), |(_, tail)| tail);
        let count = seen.entry(tail.to_owned()).or_default();
        *count = count.saturating_add(1);
        let rule_id = if *count == 1 {
            format!("{action_id}.refuse.{tail}")
        } else {
            format!("{action_id}.refuse.{tail}_{count}")
        };
        let mut fields = Vec::new();
        for (field, ty, node) in refuse.payload {
            let pending = program(format!("{rule_id}.{field}"), Some(ty), node)?;
            fields.push((field, pending));
        }
        let when = program(rule_id, None, refuse.when)?;
        guards.push((refuse.code, when, fields));
    }
    Ok(Lowered {
        writes,
        guards,
        links,
        moves,
    })
}

fn bindings(
    scope: &Scope,
    registry: &Registry,
    record: &Record,
    binding: &str,
    origins: &mut OriginMap,
) -> Result<Vec<ResourceBinding>, CompileError> {
    let mut out = Vec::new();
    let mut names = BTreeSet::new();
    for (key, mode) in MODES {
        let Some(node) = record.get(key) else {
            continue;
        };
        for (name, value, prop) in scope.entries(node)? {
            if !is_member_id(name) || is_ctx_member(name) || !names.insert(name) {
                return Err(name_error(prop, name));
            }
            let object_type = object_ref(scope, registry, value)?;
            if mode != BindingMode::Pin && registry.is_foreign_project_object(&object_type.0) {
                return Err(CompileError::new(
                    "NORN-V2-CLAIM",
                    format!(
                        "{} belongs to another module; import its module to consume or produce it",
                        object_type.0
                    ),
                    prop,
                ));
            }
            if mode == BindingMode::Consume
                && registry
                    .object(&object_type.0)
                    .is_some_and(|decl| decl.consumption.is_unrestricted())
            {
                return Err(CompileError::new(
                    "NORN-V2-CLAIM",
                    format!(
                        "{} is unrestricted; only an affine or linear object can be consumed",
                        object_type.0
                    ),
                    prop,
                ));
            }
            out.push(ResourceBinding {
                name: name.to_owned(),
                object_type,
                mode,
                object_id_field: None,
            });
            origins.spans.insert(
                scope.origin_key(binding, &format!("bindings.{name}")),
                scope.span(prop),
            );
        }
    }
    Ok(out)
}

fn targets(
    scope: &Scope,
    registry: &Registry,
    bindings: &[ResourceBinding],
    decide: &Lambda,
    node: Option<P<Node>>,
) -> Result<(Vec<Target>, Vec<LinkWriteDecl>), CompileError> {
    let Some(node) = node else {
        return Ok((Vec::new(), Vec::new()));
    };
    let by_name: BTreeMap<&str, &ResourceBinding> = bindings
        .iter()
        .map(|resource| (resource.name.as_str(), resource))
        .collect();
    let mut out = Vec::new();
    let mut bound = Vec::new();
    for (name, value, prop) in scope.entries(node)? {
        let Some(resource) = by_name.get(name) else {
            return Err(write_error(
                prop,
                format!("{name:?} is not a consumes, pins or produces binding"),
            ));
        };
        let entries = scope.entries(value)?;
        if !entries.is_empty() && registry.is_foreign_project_object(&resource.object_type.0) {
            return Err(write_error(
                prop,
                format!(
                    "{} belongs to another module; import its module to write to it",
                    resource.object_type.0
                ),
            ));
        }
        let decl = registry.local_or_base_object(&resource.object_type.0);
        for (property, expr, at) in entries {
            let mut target = Target {
                binding: name.to_owned(),
                object_type: resource.object_type.clone(),
                property: property.to_owned(),
                ty: ID_TYPE,
                value: expr,
                link: None,
            };
            if decl.is_some_and(|decl| decl.immutable) && resource.mode != BindingMode::Produce {
                return Err(write_error(
                    at,
                    format!(
                        "{} is immutable and cannot be modified after creation",
                        resource.object_type.0
                    ),
                ));
            }
            if decl.is_some_and(|decl| decl.through.contains_key(property)) {
                return Err(write_error(
                    at,
                    format!(
                        "{property:?} is a T.through read-through property and cannot be written directly"
                    ),
                ));
            }
            if let Some(declared) = decl.and_then(|decl| decl.properties.get(property)) {
                if declared.sealed_kernel {
                    return Err(write_error(
                        at,
                        format!(
                            "{property:?} on {} is maintained by the kernel and cannot be written directly",
                            resource.object_type.0
                        ),
                    ));
                }
                if declared.snapshot.is_some() {
                    return Err(write_error(
                        at,
                        format!(
                            "{property:?} is a T.snapshot property captured automatically on creation; do not write it manually"
                        ),
                    ));
                }
                if declared.create_only && resource.mode != BindingMode::Produce {
                    return Err(write_error(
                        at,
                        format!(
                            "{property:?} is createOnly and cannot be written on an existing {}",
                            resource.object_type.0
                        ),
                    ));
                }
                target.ty = declared.ty.clone();
                out.push(target);
                continue;
            }
            let Some(link) = decl.and_then(|decl| decl.link(property)) else {
                return Err(write_error(
                    at,
                    format!(
                        "{} has no declared property or link {property:?} to write",
                        resource.object_type.0
                    ),
                ));
            };
            if link.sealed_kernel {
                return Err(write_error(
                    at,
                    format!(
                        "{property:?} on {} is maintained by the kernel and cannot be written directly",
                        resource.object_type.0
                    ),
                ));
            }
            if link.cardinality.to != norn_ir::Multiplicity::One {
                return Err(write_error(
                    at,
                    format!(
                        "{property:?} is a many link; write re-points only one or optional links"
                    ),
                ));
            }
            match bound_target(decide, bindings, expr) {
                Some(other) if other.object_type == link.target => bound.push(LinkWriteDecl {
                    alias: name.to_owned(),
                    object_type: resource.object_type.clone(),
                    link: property.to_owned(),
                    target_type: link.target.clone(),
                    target_binding: Some(other.name.clone()),
                    rule: None,
                }),
                Some(other) => {
                    return Err(write_error(
                        at,
                        format!(
                            "{property:?} links to {}, but {} is a {}",
                            link.target.0, other.name, other.object_type.0
                        ),
                    ));
                }
                None => {
                    target.link = Some(link.target.clone());
                    out.push(target);
                }
            }
        }
    }
    Ok((out, bound))
}

fn related_types(registry: &Registry, left: &ObjectTypeName, right: &ObjectTypeName) -> bool {
    if left == right {
        return true;
    }
    for (start, goal) in [(left, right), (right, left)] {
        let mut cursor = registry
            .object(&start.0)
            .and_then(|decl| decl.extends.as_ref());
        let mut depth = 0_usize;
        while let Some(parent) = cursor {
            if parent == goal {
                return true;
            }
            depth = depth.saturating_add(1);
            if depth > 16 {
                break;
            }
            cursor = registry
                .object(&parent.0)
                .and_then(|decl| decl.extends.as_ref());
        }
    }
    false
}

struct SnapshotContext<'a> {
    registry: &'a Registry,
    action_id: &'a str,
    bindings: &'a [ResourceBinding],
    readable: &'a BTreeMap<String, ObjectTypeName>,
    bound: &'a [LinkWriteDecl],
    receipt: Option<&'a super::model::ReceiptDecl>,
}

fn check_snapshot_conflicts(
    ctx: &SnapshotContext<'_>,
    lowered: &Lowered,
    resource: &ResourceBinding,
    prop_name: &str,
    target_alias: &str,
    snap: &super::model::LinkFieldPath,
    spec: P<Node>,
) -> Result<(), CompileError> {
    let rest_hops = snap.hops.get(1..).unwrap_or_default();
    let mut hop_owners: Vec<(ObjectTypeName, String)> = Vec::new();
    let mut cur_type = ctx
        .readable
        .get(target_alias)
        .cloned()
        .unwrap_or_else(|| resource.object_type.clone());
    for hop in rest_hops {
        hop_owners.push((cur_type.clone(), hop.0.clone()));
        if let Some(next_type) = ctx
            .registry
            .object(&cur_type.0)
            .and_then(|obj| obj.link(hop.as_str()))
            .map(|link| link.target.clone())
        {
            cur_type = next_type;
        }
    }
    let leaf_type = cur_type;
    for (owner_type, hop_name) in &hop_owners {
        let relinked = ctx.bound.iter().any(|lw| {
            lw.alias != resource.name
                && lw.link == *hop_name
                && related_types(ctx.registry, &lw.object_type, owner_type)
        }) || lowered.links.iter().any(|(target, _)| {
            target.binding != resource.name
                && target.property == *hop_name
                && related_types(ctx.registry, &target.object_type, owner_type)
        });
        if relinked {
            return Err(write_error(
                spec,
                format!(
                    "snapshot property {}.{prop_name} cannot capture through link {:?} while the same action re-links it",
                    resource.object_type.0, hop_name
                ),
            ));
        }
    }
    let leaf_mutated = lowered.writes.iter().any(|(target, _)| {
        target.binding != resource.name
            && target.property == snap.property.0
            && related_types(ctx.registry, &target.object_type, &leaf_type)
    }) || lowered.moves.iter().any(|(mv, _)| {
        mv.property == snap.property.0 && related_types(ctx.registry, &mv.object_type, &leaf_type)
    }) || ctx.receipt.is_some_and(|rec| {
        ctx.bindings
            .iter()
            .find(|b| b.name == rec.binding)
            .is_some_and(|b| {
                b.name != resource.name
                    && related_types(ctx.registry, &b.object_type, &leaf_type)
                    && (rec.digest_property == snap.property
                        || rec
                            .result_bindings
                            .values()
                            .any(|field| *field == snap.property.0))
            })
    });
    if leaf_mutated {
        return Err(write_error(
            spec,
            format!(
                "snapshot property {}.{prop_name} cannot capture {}.{} in the same action that modifies it",
                resource.object_type.0, leaf_type.0, snap.property.0
            ),
        ));
    }
    Ok(())
}

fn synthesize_snapshots(
    ctx: &SnapshotContext<'_>,
    lowered: &mut Lowered,
    spec: P<Node>,
) -> Result<(), CompileError> {
    use norn_ir::v2::core::{Block, Let, Literal, Op, ReadPath};
    use norn_ir::v2::idx::{Idx as _, IdxVec, ValueId};

    let mut generated = Vec::new();
    for resource in ctx.bindings {
        if resource.mode != BindingMode::Produce {
            continue;
        }
        let Some(decl) = ctx.registry.local_or_base_object(&resource.object_type.0) else {
            continue;
        };
        for (prop_name, prop) in &decl.properties {
            let Some(snap) = &prop.snapshot else {
                continue;
            };
            let Some((first_hop, rest_hops)) = snap.hops.split_first() else {
                continue;
            };
            if lowered.links.iter().any(|(target, _)| {
                target.binding == resource.name && target.property == first_hop.0
            }) {
                return Err(write_error(
                    spec,
                    format!(
                        "snapshot property {}.{prop_name} requires binding link {:?} directly to a pinned or consumed binding",
                        resource.object_type.0, first_hop.0
                    ),
                ));
            }
            let linked = ctx
                .bound
                .iter()
                .find(|lw| lw.alias == resource.name && lw.link == first_hop.0);
            let op = if let Some(target_alias) = linked
                .and_then(|lw| lw.target_binding.as_deref())
                .filter(|alias| ctx.readable.contains_key(*alias))
            {
                check_snapshot_conflicts(
                    ctx,
                    lowered,
                    resource,
                    prop_name,
                    target_alias,
                    snap,
                    spec,
                )?;
                Op::Read {
                    path: ReadPath {
                        alias: target_alias.to_owned(),
                        hops: rest_hops.to_vec(),
                        property: snap.property.clone(),
                    },
                }
            } else if linked.is_none()
                && matches!(prop.ty, CoreType::Option { .. })
                && let Some(first_link) = decl
                    .link(first_hop.as_str())
                    .filter(|link| !link.cardinality.required)
            {
                if ctx.bindings.iter().any(|other| {
                    other.mode != BindingMode::Produce
                        && related_types(ctx.registry, &other.object_type, &first_link.target)
                }) {
                    return Err(write_error(
                        spec,
                        format!(
                            "snapshot property {}.{prop_name} on optional link {:?} cannot be omitted while a {} binding is in scope; bind {:?} explicitly",
                            resource.object_type.0, first_hop.0, first_link.target.0, first_hop.0
                        ),
                    ));
                }
                Op::Const {
                    value: Literal::None,
                }
            } else {
                return Err(write_error(
                    spec,
                    format!(
                        "snapshot property {}.{prop_name} requires binding link {:?} to a pinned or consumed object when producing {}",
                        resource.object_type.0, first_hop.0, resource.name
                    ),
                ));
            };
            let id = ValueId::from_raw(0);
            let core = CoreProgram {
                params: IdxVec::new(),
                tables: IdxVec::new(),
                body: Block {
                    lets: vec![Let {
                        id,
                        ty: prop.ty.clone(),
                        op,
                    }],
                    result: id,
                },
            };
            generated.push((
                Target {
                    binding: resource.name.clone(),
                    object_type: resource.object_type.clone(),
                    property: prop_name.clone(),
                    ty: prop.ty.clone(),
                    value: spec,
                    link: None,
                },
                Pending {
                    rule_id: format!("{}.write.{}.{prop_name}", ctx.action_id, resource.name),
                    output: prop.ty.clone(),
                    core,
                },
            ));
        }
    }
    lowered.writes.extend(generated);
    Ok(())
}

fn write_error(node: P<Node>, message: impl Into<String>) -> CompileError {
    CompileError::new("NORN-V2-WRITE", message, node)
}

fn inputs(
    scope: &Scope,
    registry: &Registry,
    record: &Record,
    decide: &Lambda,
    targets: &[Target],
    mut schema: BTreeMap<String, CoreType>,
) -> Result<BTreeMap<String, CoreType>, CompileError> {
    if let Some(node) = record.get("input") {
        for (name, value, prop) in scope.entries(node)? {
            if !is_core_identifier(name)
                || schema
                    .insert(name.to_owned(), value_type(scope, registry, value)?)
                    .is_some()
            {
                return Err(name_error(prop, name));
            }
        }
    }
    let mut inferred = BTreeMap::new();
    for target in targets {
        if let Some(segments) = decide.ctx_path(target.value)
            && let ["input", name] = segments.as_slice()
            && !schema.contains_key(*name)
        {
            let signature = (&target.ty, &target.link);
            if inferred
                .insert(*name, signature)
                .is_some_and(|prior| prior != signature)
            {
                return Err(CompileError::new(
                    "NORN-V2-INPUT",
                    format!(
                        "ctx.input.{name} writes to incompatible property definitions. Declare input: {{ {name}: Object.properties.<property> }} to select the source type"
                    ),
                    target.value,
                ));
            }
        }
    }
    schema.extend(
        inferred
            .into_iter()
            .map(|(name, (ty, _))| (name.to_owned(), ty.clone())),
    );
    for (name, node) in input_uses(decide) {
        if !schema.contains_key(name) {
            return Err(CompileError::new(
                "NORN-V2-INPUT",
                format!(
                    "cannot derive the type of ctx.input.{name}: write it to a property, or declare input: {{ {name}: Object.properties.<property> }}"
                ),
                node,
            ));
        }
        if !is_core_identifier(name) {
            return Err(name_error(node, name));
        }
    }
    Ok(schema)
}

fn money_inputs(
    scope: &Scope,
    registry: &Registry,
    record: &Record,
    decide: &Lambda,
    targets: &[Target],
) -> Result<BTreeSet<String>, CompileError> {
    let mut out = BTreeSet::new();
    if let Some(node) = record.get("input") {
        for (name, value, _) in scope.entries(node)? {
            if declared_property(scope, registry, Scope::unwrap(value))
                .is_some_and(|prop| prop.contract.currency_source.is_some())
            {
                out.insert(name.to_owned());
            }
        }
    }
    for target in targets {
        if let Some(segments) = decide.ctx_path(target.value)
            && let ["input", name] = segments.as_slice()
            && registry
                .local_or_base_object(&target.object_type.0)
                .and_then(|decl| decl.properties.get(&target.property))
                .is_some_and(|prop| prop.contract.currency_source.is_some())
        {
            out.insert((*name).to_owned());
        }
    }
    Ok(out)
}

fn refuses(
    scope: &Scope,
    registry: &Registry,
    node: Option<P<Node>>,
) -> Result<Vec<Refuse>, CompileError> {
    let Some(node) = node else {
        return Ok(Vec::new());
    };
    let mut out = Vec::new();
    for item in scope.list(node)? {
        let Some((Namespace::Norn, "refuseIf", call)) = scope.builder_call(item) else {
            return Err(CompileError::new(
                "NORN-V2-LITERAL",
                "refuse lists Norn.refuseIf(when, refusal, payload?) calls",
                item,
            ));
        };
        let (when, refusal, payload) = match call.as_call_expression().arguments().nodes() {
            [when, refusal] => (*when, *refusal, None),
            [when, refusal, payload] => (*when, *refusal, Some(*payload)),
            _ => {
                return Err(CompileError::new(
                    "NORN-V2-LITERAL",
                    "Norn.refuseIf(when, refusal, payload?) takes two or three arguments",
                    call,
                ));
            }
        };
        let decl = refusal_decl(scope, registry, refusal)?;
        let mut given: BTreeMap<&str, P<Node>> = BTreeMap::new();
        if let Some(payload) = payload {
            for (field, value, prop) in scope.entries(payload)? {
                if !decl.payload.contains_key(field) {
                    return Err(name_error(prop, field));
                }
                given.insert(field, value);
            }
        }
        let mut fields = Vec::new();
        for (field, ty) in &decl.payload {
            let Some(&value) = given.get(field.as_str()) else {
                return Err(CompileError::new(
                    "NORN-V2-LITERAL",
                    format!("refusal {} needs payload field {field:?}", decl.code),
                    call,
                ));
            };
            fields.push((field.clone(), ty.clone(), value));
        }
        out.push(Refuse {
            code: decl.code.clone(),
            when,
            payload: fields,
        });
    }
    Ok(out)
}

fn refusal_decl<'r>(
    scope: &Scope,
    registry: &'r Registry,
    input: P<Node>,
) -> Result<&'r RefusalDecl, CompileError> {
    let node = Scope::unwrap(input);
    (node.kind() == Kind::Identifier)
        .then(|| scope.symbol(node.text()))
        .flatten()
        .and_then(|key| registry.locals.refusals.get(key))
        .ok_or_else(|| {
            CompileError::new(
                "NORN-V2-NAME",
                "name a Norn.refusal(...) binding declared above",
                node,
            )
        })
}

fn refusal_codes(
    scope: &Scope,
    registry: &Registry,
    record: &Record,
    refuses: &[Refuse],
) -> Result<Vec<String>, CompileError> {
    let mut used: Vec<String> = Vec::new();
    let mut seen = BTreeSet::new();
    for refuse in refuses {
        if seen.insert(refuse.code.as_str()) {
            used.push(refuse.code.clone());
        }
    }
    let Some(node) = record.get("refusal") else {
        return Ok(used);
    };
    let mut declared = Vec::new();
    let mut listed = BTreeSet::new();
    for item in scope.list(node)? {
        let code = refusal_decl(scope, registry, item)?.code.clone();
        if !listed.insert(code.clone()) {
            return Err(name_error(item, &code));
        }
        declared.push(code);
    }
    if let Some(missing) = seen.iter().find(|code| !listed.contains(**code)) {
        return Err(CompileError::new(
            "NORN-V2-NAME",
            format!("decide raises {missing:?}, which refusal does not list"),
            node,
        ));
    }
    Ok(declared)
}

pub(super) fn reads(block: &Block, visit: &mut impl FnMut(&ReadPath)) {
    for binding in &block.lets {
        match &binding.op {
            Op::Read { path } | Op::Exists { path } => visit(path),
            Op::If {
                then, otherwise, ..
            } => {
                reads(then, visit);
                reads(otherwise, visit);
            }
            Op::Fold { step, .. } | Op::AgreeBy { step, .. } => reads(step, visit),
            Op::Const { .. }
            | Op::Param { .. }
            | Op::Un { .. }
            | Op::Bin { .. }
            | Op::Div { .. }
            | Op::ScaledBinary { .. }
            | Op::DateAddMonths { .. }
            | Op::IntervalsOverlap { .. }
            | Op::StartsWith { .. }
            | Op::Take { .. }
            | Op::Tokens { .. }
            | Op::DaysBetween { .. }
            | Op::SecondsBetween { .. }
            | Op::Tally { .. }
            | Op::ListQuery { .. }
            | Op::AddDays { .. }
            | Op::AddSeconds { .. }
            | Op::ResolveLocalTimestamp { .. }
            | Op::Match { .. }
            | Op::Unwrap { .. }
            | Op::Record { .. }
            | Op::List { .. }
            | Op::ListConcat { .. }
            | Op::Field { .. }
            | Op::Declassify { .. }
            | Op::Endorse { .. }
            | Op::ReadSetting { .. } => {}
        }
    }
}

fn slice(
    registry: &Registry,
    bindings: &[ResourceBinding],
    read: &BTreeSet<String>,
    written: &BTreeSet<&str>,
) -> Vec<SliceDeclaration> {
    let trigger = bindings
        .iter()
        .find(|resource| resource.mode == BindingMode::Consume)
        .or_else(|| {
            bindings
                .iter()
                .find(|resource| resource.mode == BindingMode::Pin)
        });
    let Some(trigger) = trigger else {
        return Vec::new();
    };
    let trigger_decl = registry.object(&trigger.object_type.0);
    let mut links: BTreeMap<&ObjectTypeName, Vec<&String>> = BTreeMap::new();
    for (id, link) in trigger_decl.into_iter().flat_map(|decl| &decl.links) {
        links.entry(&link.target).or_default().push(id);
    }
    let mut peers = BTreeMap::<_, (usize, usize)>::new();
    let mut candidates = BTreeMap::new();
    for resource in bindings {
        if resource.mode == BindingMode::Produce || resource.name == trigger.name {
            continue;
        }
        let reads = read.contains(&resource.name);
        if reads || written.contains(resource.name.as_str()) {
            let (readers, total) = peers.entry(&resource.object_type).or_default();
            *readers = readers.saturating_add(usize::from(reads));
            *total = total.saturating_add(1);
            candidates.insert(&resource.name, (resource, reads));
        }
    }
    let mut out = vec![SliceDeclaration {
        name: trigger.name.clone(),
        object_type: trigger.object_type.clone(),
        key: SliceKey::TriggerObject,
        optional: false,
    }];
    for (resource, reads) in candidates.into_values() {
        let named = trigger_decl
            .and_then(|decl| decl.links.get_key_value(&resource.name))
            .filter(|(_, link)| link.target == resource.object_type)
            .map(|(id, _)| id);
        let unambiguous = resource.object_type != trigger.object_type
            && peers
                .get(&resource.object_type)
                .is_some_and(
                    |&(readers, total)| {
                        if reads { readers == 1 } else { total == 1 }
                    },
                );
        let by_type = links
            .get(&resource.object_type)
            .filter(|ids| unambiguous && ids.len() == 1)
            .and_then(|ids| ids.first().copied());
        let selected = named.or(by_type).filter(|id| {
            reads
                || trigger_decl
                    .and_then(|decl| decl.links.get(*id))
                    .is_some_and(|link| link.cardinality.to == norn_ir::Multiplicity::One)
        });
        let key = match selected {
            Some(link) => SliceKey::Link {
                from: trigger.name.clone(),
                link: link.clone(),
            },
            None if reads => SliceKey::TriggerObject,
            None => continue,
        };
        out.push(SliceDeclaration {
            name: resource.name.clone(),
            object_type: resource.object_type.clone(),
            key,
            optional: false,
        });
    }
    out
}
