//! `Norn.action`: the claim contract comes from `consumes`, `pins` and
//! `produces`; the input schema, slice, writes and refusal preconditions all
//! come from the pure `decide` lambda, so nothing is declared twice.
//!
//! `decide` returns `{ refuse?: [Norn.refuseIf(...)], write?: { binding: { property: value } } }`.
//! An input's type is the type of the property it is written to, unless
//! `input` names it (`input: { amount: Object.properties.amount }`).

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::v2::claims::{ActionContractV2, ActionVersionV2, BindingMode, ResourceBinding};
use norn_ir::v2::core::{Block, CoreProgram, Op, RulePayloadV3};
use norn_ir::v2::proof::OriginMap;
use norn_ir::v2::ty::CoreType;
use norn_ir::{ObjectTypeName, PropertyId, SliceDeclaration, SliceKey};
use tsrs_ast::{Kind, Node};
use tsrs_core::P;

use super::anf::{Core, Env, flatten};
use super::core_ty;
use super::dx::{Registry, local_id, name_error, object_ref, rule_payload, value_type};
use super::lambda::{Lambda, input_uses, lambda};
use super::model::{ActionDecl, DomainDecl, GuardDecl, RefusalDecl, WriteDecl};
use super::syntax::{Namespace, Record, Scope, is_dotted_id, is_member_id, is_zen_identifier};
use crate::compiler::types::CompileError;

const ACTION_MEMBERS: [&str; 8] = [
    "id", "consumes", "pins", "produces", "input", "refusal", "access", "decide",
];
const MODES: [(&str, BindingMode); 3] = [
    ("consumes", BindingMode::Consume),
    ("pins", BindingMode::Pin),
    ("produces", BindingMode::Produce),
];

/// One property `decide` writes.
struct Target {
    binding: String,
    object_type: ObjectTypeName,
    property: String,
    ty: CoreType,
    value: P<Node>,
}

/// One `Norn.refuseIf(when, refusal, payload?)`.
struct Refuse {
    code: String,
    when: P<Node>,
    payload: Vec<(String, CoreType, P<Node>)>,
}

/// A lowered program waiting for the derived slice.
struct Pending {
    rule_id: String,
    output: CoreType,
    core: CoreProgram,
    at: P<Node>,
}

type PendingGuard = (String, Pending, Vec<(String, Pending)>);
pub(super) type LoweredAction = (String, ActionDecl, Vec<(String, CoreProgram)>);

/// Everything `decide` lowers to, before payloads are printed.
struct Lowered {
    writes: Vec<(Target, Pending)>,
    guards: Vec<PendingGuard>,
}

/// Lowers one `Norn.action(domain, spec)` to its declaration and core programs.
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
    let decision = scope.record(decide.result, &["refuse", "write"], &[])?;
    let targets = targets(scope, registry, &bindings, decision.get("write"))?;
    let inputs = inputs(scope, registry, &record, &decide, &targets)?;
    let refuses = refuses(scope, registry, decision.get("refuse"))?;
    let refusals = refusal_codes(scope, registry, &record, &refuses)?;
    let readable: BTreeMap<String, ObjectTypeName> = bindings
        .iter()
        .filter(|resource| resource.mode != BindingMode::Produce)
        .map(|resource| (resource.name.clone(), resource.object_type.clone()))
        .collect();
    let env = Env {
        ctx: Some(decide.param),
        aliases: &readable,
        locals: &decide.locals,
        inputs: &inputs,
        objects: &registry.objects,
        settings: &registry.settings,
    };
    let lowered = lower(scope, &env, &action_id, targets, refuses)?;
    let mut read = BTreeSet::new();
    for pending in lowered.programs() {
        reads(&pending.core.body, &mut read);
        for table in pending.core.tables.iter() {
            for arm in table.arms.iter() {
                reads(&arm.body, &mut read);
            }
        }
    }
    let slice = slice(registry, &bindings, &read, spec)?;
    let access = match record.get("access") {
        Some(node) => {
            let policy = scope.string(node)?;
            if !is_dotted_id(policy, 2) {
                return Err(name_error(node, policy));
            }
            policy.to_owned()
        }
        None => domain.access.clone(),
    };
    let (writes, preconditions, cores) = finish(lowered, &inputs, &slice)?;
    let decl = ActionDecl {
        contract: ActionContractV2 {
            action_id: action_id.clone(),
            action_version: ActionVersionV2::V2,
            bindings,
        },
        input_schema: inputs,
        slice,
        writes,
        preconditions,
        refusals,
        access,
        scope: domain.scope.clone(),
    };
    Ok((action_id, decl, cores))
}

type Finished = (Vec<WriteDecl>, Vec<GuardDecl>, Vec<(String, CoreProgram)>);

/// Prints every pending program as a payload over the derived inputs and slice.
fn finish(
    lowered: Lowered,
    inputs: &BTreeMap<String, CoreType>,
    slice: &[SliceDeclaration],
) -> Result<Finished, CompileError> {
    let mut cores = Vec::new();
    let mut payload = |pending: Pending| -> Result<RulePayloadV3, CompileError> {
        let rule = rule_payload(
            &pending.rule_id,
            inputs.clone(),
            pending.output,
            slice.to_vec(),
            &pending.core,
            pending.at,
        )?;
        cores.push((pending.rule_id, pending.core));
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
    Ok((writes, preconditions, cores))
}

impl Lowered {
    fn programs(&self) -> Vec<&Pending> {
        let mut out: Vec<&Pending> = self.writes.iter().map(|(_, pending)| pending).collect();
        for (_, when, fields) in &self.guards {
            out.push(when);
            out.extend(fields.iter().map(|(_, pending)| pending));
        }
        out
    }
}

fn lower(
    scope: &Scope,
    env: &Env<'_>,
    action_id: &str,
    targets: Vec<Target>,
    refuses: Vec<Refuse>,
) -> Result<Lowered, CompileError> {
    let program = |rule_id: String,
                   output: Option<CoreType>,
                   at: P<Node>|
     -> Result<Pending, CompileError> {
        let (core, ty) = Core::program(scope, env, at)?;
        if let Some(declared) = &output
            && let Some((from, to)) = core_ty::rescaled(&ty, declared)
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
            Some(declared) if core_ty::fits(&ty, &declared) => declared,
            Some(_) => {
                return Err(CompileError::new(
                    "NORN-V2-TYPE",
                    "this value does not fit the declared property or payload type",
                    at,
                ));
            }
            None if ty == CoreType::Bool => ty,
            None => {
                return Err(CompileError::new(
                    "NORN-V2-TYPE",
                    "a refusal condition computes a boolean",
                    at,
                ));
            }
        };
        Ok(Pending {
            rule_id,
            output,
            core,
            at,
        })
    };
    let mut writes = Vec::new();
    for target in targets {
        let rule_id = format!("{action_id}.write.{}.{}", target.binding, target.property);
        let pending = program(rule_id, Some(target.ty.clone()), target.value)?;
        writes.push((target, pending));
    }
    let mut guards = Vec::new();
    let mut seen = BTreeSet::new();
    for refuse in refuses {
        let tail = refuse
            .code
            .rsplit_once('.')
            .map_or(refuse.code.as_str(), |(_, tail)| tail);
        if !seen.insert(tail.to_owned()) {
            return Err(CompileError::new(
                "NORN-V2-NAME",
                format!(
                    "refusal {:?} is raised twice; join the conditions with E.or",
                    refuse.code
                ),
                refuse.when,
            ));
        }
        let rule_id = format!("{action_id}.refuse.{tail}");
        let mut fields = Vec::new();
        for (field, ty, node) in refuse.payload {
            let pending = program(format!("{rule_id}.{field}"), Some(ty), node)?;
            fields.push((field, pending));
        }
        let when = program(rule_id, None, refuse.when)?;
        guards.push((refuse.code, when, fields));
    }
    Ok(Lowered { writes, guards })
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
            if !is_member_id(name) || name == "input" || !names.insert(name) {
                return Err(name_error(prop, name));
            }
            let object_type = object_ref(registry, value)?;
            if mode == BindingMode::Consume
                && registry
                    .objects
                    .get(&object_type.0)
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
    node: Option<P<Node>>,
) -> Result<Vec<Target>, CompileError> {
    let Some(node) = node else {
        return Ok(Vec::new());
    };
    let by_name: BTreeMap<&str, &ResourceBinding> = bindings
        .iter()
        .map(|resource| (resource.name.as_str(), resource))
        .collect();
    let mut out = Vec::new();
    for (name, value, prop) in scope.entries(node)? {
        let Some(resource) = by_name.get(name) else {
            return Err(CompileError::new(
                "NORN-V2-WRITE",
                format!("{name:?} is not a consumes, pins or produces binding"),
                prop,
            ));
        };
        let decl = registry.objects.get(&resource.object_type.0);
        for (property, expr, at) in scope.entries(value)? {
            let Some(declared) = decl.and_then(|decl| decl.properties.get(property)) else {
                return Err(CompileError::new(
                    "NORN-V2-WRITE",
                    format!(
                        "{} has no declared property {property:?} to write",
                        resource.object_type.0
                    ),
                    at,
                ));
            };
            out.push(Target {
                binding: name.to_owned(),
                object_type: resource.object_type.clone(),
                property: property.to_owned(),
                ty: declared.ty.clone(),
                value: expr,
            });
        }
    }
    Ok(out)
}

fn inputs(
    scope: &Scope,
    registry: &Registry,
    record: &Record,
    decide: &Lambda,
    targets: &[Target],
) -> Result<BTreeMap<String, CoreType>, CompileError> {
    let mut schema = BTreeMap::new();
    if let Some(node) = record.get("input") {
        for (name, value, prop) in scope.entries(node)? {
            if !is_zen_identifier(name) {
                return Err(name_error(prop, name));
            }
            schema.insert(name.to_owned(), value_type(scope, registry, value)?);
        }
    }
    for target in targets {
        if let Some((root, segments)) = flatten(target.value)
            && root.text() == decide.param
            && let ["input", name] = segments.as_slice()
        {
            schema
                .entry((*name).to_owned())
                .or_insert_with(|| target.ty.clone());
        }
    }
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
        if !is_zen_identifier(name) {
            return Err(name_error(node, name));
        }
    }
    Ok(schema)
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
        let decl = refusal_decl(registry, refusal)?;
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

fn refusal_decl(registry: &Registry, input: P<Node>) -> Result<&RefusalDecl, CompileError> {
    let node = Scope::unwrap(input);
    (node.kind() == Kind::Identifier)
        .then(|| registry.refusals.get(node.text()))
        .flatten()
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
        let code = refusal_decl(registry, item)?.code.clone();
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

fn reads(block: &Block, out: &mut BTreeSet<String>) {
    for binding in &block.lets {
        match &binding.op {
            Op::Read { path } | Op::Exists { path } => {
                out.insert(path.alias.clone());
            }
            Op::If {
                then, otherwise, ..
            } => {
                reads(then, out);
                reads(otherwise, out);
            }
            Op::Fold { step, .. } => reads(step, out),
            Op::Const { .. }
            | Op::Param { .. }
            | Op::Un { .. }
            | Op::Bin { .. }
            | Op::Div { .. }
            | Op::DateAddMonths { .. }
            | Op::Match { .. }
            | Op::Unwrap { .. }
            | Op::Field { .. }
            | Op::Declassify { .. } => {}
        }
    }
}

/// The trigger binding (first consumed, else first pinned) and every other
/// read binding, each loaded through a link of the trigger's type.
fn slice(
    registry: &Registry,
    bindings: &[ResourceBinding],
    read: &BTreeSet<String>,
    at: P<Node>,
) -> Result<Vec<SliceDeclaration>, CompileError> {
    let trigger = bindings
        .iter()
        .find(|resource| resource.mode == BindingMode::Consume)
        .or_else(|| {
            bindings
                .iter()
                .find(|resource| resource.mode == BindingMode::Pin)
        });
    let Some(trigger) = trigger else {
        return Ok(Vec::new());
    };
    let links: BTreeMap<&ObjectTypeName, &String> = registry
        .objects
        .get(&trigger.object_type.0)
        .map_or_else(BTreeMap::new, |decl| {
            decl.links
                .iter()
                .map(|(id, link)| (&link.target, id))
                .collect()
        });
    let mut out = vec![SliceDeclaration {
        name: trigger.name.clone(),
        object_type: trigger.object_type.clone(),
        key: SliceKey::TriggerObject,
        optional: false,
    }];
    let by_name: BTreeMap<&str, &ResourceBinding> = bindings
        .iter()
        .map(|resource| (resource.name.as_str(), resource))
        .collect();
    for name in read {
        let Some(resource) = by_name.get(name.as_str()) else {
            continue;
        };
        if resource.name == trigger.name {
            continue;
        }
        let Some(link) = links.get(&resource.object_type) else {
            return Err(CompileError::new(
                "NORN-V2-SLICE",
                format!(
                    "cannot derive how to load {}: {} has no link to {}; read it as ctx.{}.<link>.<property>",
                    resource.name, trigger.object_type.0, resource.object_type.0, trigger.name
                ),
                at,
            ));
        };
        out.push(SliceDeclaration {
            name: resource.name.clone(),
            object_type: resource.object_type.clone(),
            key: SliceKey::Link {
                from: trigger.name.clone(),
                link: (*link).clone(),
            },
            optional: false,
        });
    }
    Ok(out)
}
