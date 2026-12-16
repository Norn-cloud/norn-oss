#![doc = " `Norn.rule`, `Norn.law` and `Norn.affine` lowered to [`RulePayloadV3`] and"]
#![doc = " [`ActionContractV2`], recording each member's source span out of band."]

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::v2::claims::{ActionContractV2, ActionVersionV2, BindingMode, ResourceBinding};
use norn_ir::v2::core::{DerivationBound, RulePayloadV3, RuleVersionV3};
use norn_ir::v2::proof::OriginMap;
use norn_ir::v2::ty::CoreType;
use norn_ir::{ObjectTypeName, PropertyId, SliceDeclaration, SliceKey};
use tsrs_ast::Node;
use tsrs_core::P;

use super::anf::{Core, Env};
use super::dx::Registry;
use super::syntax::{
    Builder, Namespace, Record, Scope, is_core_identifier, is_dotted_id, is_member_id,
    is_object_type_name,
};
use super::types::core_type;
use super::{DefinitionKind, Payload};
use crate::compiler::types::CompileError;

const RULE_MEMBERS: [&str; 6] = ["id", "params", "output", "slice", "body", "bound"];
const LAW_MEMBERS: [&str; 5] = ["id", "params", "slice", "holds", "onUnknown"];
const SLICE_MEMBERS: [&str; 6] = ["objectType", "key", "from", "property", "link", "optional"];
const BINDING_MODES: [(&str, BindingMode); 3] = [
    ("consumes", BindingMode::Consume),
    ("produces", BindingMode::Produce),
    ("pins", BindingMode::Pin),
];

#[doc = " Lowers one definition call bound to `binding`."]
pub(super) fn lower(
    scope: &Scope,
    registry: &Registry,
    builder: Builder,
    binding: &str,
    call: P<Node>,
    origins: &mut OriginMap,
) -> Result<(DefinitionKind, String, Payload), CompileError> {
    let [spec] = call.as_call_expression().arguments().nodes() else {
        return Err(CompileError::new(
            "NORN-V2-LITERAL",
            "a v2 definition takes one spec object",
            call,
        ));
    };
    origins
        .spans
        .insert(scope.origin_key(binding, ""), scope.span(call));
    match builder {
        Builder::Rule => {
            let (id, payload) = rule(scope, registry, binding, *spec, false, origins)?;
            Ok((DefinitionKind::Rule, id, Payload::Rule(payload)))
        }
        Builder::Law => {
            let (id, payload) = rule(scope, registry, binding, *spec, true, origins)?;
            Ok((DefinitionKind::Law, id, Payload::Rule(payload)))
        }
        Builder::Affine => {
            let (id, payload) = affine(scope, binding, *spec, origins)?;
            Ok((DefinitionKind::Affine, id, Payload::Action(payload)))
        }
        Builder::Lexicon => {
            let declared = super::dx_lexicon::lexicon(scope, None, binding, *spec, origins)?;
            Ok((declared.kind, declared.id, declared.payload))
        }
        Builder::Domain
        | Builder::Object
        | Builder::Refusal
        | Builder::Action
        | Builder::Setting
        | Builder::Ledger
        | Builder::Access
        | Builder::NoOverlap
        | Builder::View => Err(CompileError::new(
            "NORN-V2-DOMAIN",
            "this builder takes its Norn.domain(...) binding first",
            call,
        )),
    }
}

pub(super) fn unknown_policy(
    scope: &Scope,
    record: &Record,
) -> Result<norn_ir::v2::closure::LawPolicy, CompileError> {
    use norn_ir::v2::closure::{LawPolicy, UnknownPolicy};
    let Some(node) = record.get("onUnknown") else {
        return Ok(LawPolicy::ImplicitRefusal);
    };
    match scope.string(node)? {
        "refuse" => Ok(UnknownPolicy::Refuse),
        "require_approval" => Ok(UnknownPolicy::RequireApproval),
        _ => Err(CompileError::new(
            "NORN-V2-LAW",
            "onUnknown must be refuse or require_approval",
            node,
        )),
    }
    .map(LawPolicy::Explicit)
}

fn rule(
    scope: &Scope,
    registry: &Registry,
    binding: &str,
    spec: P<Node>,
    law: bool,
    origins: &mut OriginMap,
) -> Result<(String, RulePayloadV3), CompileError> {
    let record = if law {
        scope.record(spec, &LAW_MEMBERS, &["id", "params", "holds"])?
    } else {
        scope.record(spec, &RULE_MEMBERS, &["id", "params", "output", "body"])?
    };
    let rule_id = qualified_id(scope, &record)?;
    let mut params = BTreeMap::new();
    for (name, ty, prop) in scope.entries(record.require("params")?)? {
        if !is_core_identifier(name) {
            return Err(CompileError::new(
                "NORN-V2-NAME",
                format!("parameter {name:?} is not an identifier the rule body can name"),
                prop,
            ));
        }
        params.insert(name.to_owned(), core_type(scope, ty)?);
        origins.spans.insert(
            scope.origin_key(binding, &format!("params.{name}")),
            scope.span(prop),
        );
    }
    let slice = match record.get("slice") {
        Some(node) => slices(scope, node)?,
        None => Vec::new(),
    };
    let aliases = slice
        .iter()
        .map(|entry| (entry.name.clone(), entry.object_type.clone()))
        .collect();
    let output = if law {
        CoreType::Bool
    } else {
        core_type(scope, record.require("output")?)?
    };
    let bound = record
        .get("bound")
        .map(|node| derivation_bound(scope, node, &output))
        .transpose()?;
    let body_node = record.require(if law { "holds" } else { "body" })?;
    let env = Env {
        ctx: None,
        members: &BTreeMap::new(),
        locals: &BTreeMap::new(),
        inputs: &params,
        aliases: &aliases,
        objects: &registry.objects,
        base_objects: &registry.base_objects,
        settings: &registry.settings,
    };
    let (program, ty) = Core::program_expect(scope, &env, body_node, Some(&output))?;
    let output = super::dx_action::fit(&ty, Some(output), body_node)?;
    origins
        .spans
        .insert(scope.origin_key(binding, "body"), scope.span(body_node));
    let payload = RulePayloadV3 {
        rule_id: rule_id.clone(),
        rule_version: RuleVersionV3::V3,
        params,
        output,
        slice,
        program,
        bound,
        on_unknown: unknown_policy(scope, &record)?,
    };
    Ok((rule_id, payload))
}

#[doc = " `Norn.bounded(lo, hi)` or `Norn.nonNegative()` on a rule with an integer output."]
fn derivation_bound(
    scope: &Scope,
    node: P<Node>,
    output: &CoreType,
) -> Result<DerivationBound, CompileError> {
    let Some((Namespace::Norn, name, call)) = scope.builder_call(node) else {
        return Err(CompileError::new(
            "NORN-V2-LITERAL",
            "bound must be Norn.bounded(lo, hi) or Norn.nonNegative()",
            node,
        ));
    };
    if !matches!(output, CoreType::Int(_)) {
        return Err(CompileError::new(
            "NORN-V2-NUMERIC",
            "a bound needs an integer output such as T.int({ lo, hi })",
            call,
        ));
    }
    match (name, call.as_call_expression().arguments().nodes()) {
        ("bounded", [lo, hi]) => {
            let (lo, hi) = (scope.integer(*lo)?, scope.integer(*hi)?);
            if lo > hi {
                return Err(CompileError::new(
                    "NORN-V2-NUMERIC",
                    format!("empty bound {lo}..={hi}"),
                    call,
                ));
            }
            Ok(DerivationBound::Bounded { lo, hi })
        }
        ("nonNegative", []) => Ok(DerivationBound::NonNegative),
        _ => Err(CompileError::new(
            "NORN-V2-LITERAL",
            format!("Norn.{name} is not a bound; use Norn.bounded(lo, hi) or Norn.nonNegative()"),
            call,
        )),
    }
}

fn qualified_id(scope: &Scope, record: &Record) -> Result<String, CompileError> {
    let node = record.require("id")?;
    let id = scope.string(node)?;
    if is_dotted_id(id, 2) {
        Ok(id.to_owned())
    } else {
        Err(CompileError::new(
            "NORN-V2-NAME",
            format!("id {id:?} must be dotted snake_case such as \"lending.late_fee\""),
            node,
        ))
    }
}

fn slices(scope: &Scope, node: P<Node>) -> Result<Vec<SliceDeclaration>, CompileError> {
    let mut out: Vec<SliceDeclaration> = Vec::new();
    for (alias, value, prop) in scope.entries(node)? {
        if !is_member_id(alias) {
            return Err(CompileError::new(
                "NORN-V2-NAME",
                format!("slice alias {alias:?} must be snake_case"),
                prop,
            ));
        }
        let entry = scope.record(value, &SLICE_MEMBERS, &["objectType"])?;
        let object_type = object_type(scope, entry.require("objectType")?)?;
        let key = slice_key(scope, &entry, &out, value)?;
        let optional = match entry.get("optional") {
            Some(flag) => scope.boolean(flag)?,
            None => false,
        };
        out.push(SliceDeclaration {
            name: alias.to_owned(),
            object_type,
            key,
            optional,
        });
    }
    Ok(out)
}

fn slice_key(
    scope: &Scope,
    entry: &Record,
    earlier: &[SliceDeclaration],
    at: P<Node>,
) -> Result<SliceKey, CompileError> {
    let member = |node: P<Node>| -> Result<String, CompileError> {
        let id = scope.string(node)?;
        if is_member_id(id) {
            Ok(id.to_owned())
        } else {
            Err(CompileError::new(
                "NORN-V2-NAME",
                format!("{id:?} is not a property or link id"),
                node,
            ))
        }
    };
    let from = |node: P<Node>| -> Result<String, CompileError> {
        let alias = scope.string(node)?;
        if earlier.iter().any(|entry| entry.name == alias) {
            Ok(alias.to_owned())
        } else {
            Err(CompileError::new(
                "NORN-V2-NAME",
                format!(
                    "slice entry {alias:?} must be declared before the entry that reads through it"
                ),
                node,
            ))
        }
    };
    match (
        entry.get("key"),
        entry.get("from"),
        entry.get("property"),
        entry.get("link"),
    ) {
        (Some(key), None, None, None) if scope.string(key)? == "trigger" => {
            Ok(SliceKey::TriggerObject)
        }
        (None, Some(source), Some(property), None) => Ok(SliceKey::Property {
            from: from(source)?,
            property: PropertyId(member(property)?),
        }),
        (None, Some(source), None, Some(link)) => Ok(SliceKey::Link {
            from: from(source)?,
            link: member(link)?,
        }),
        _ => Err(CompileError::new(
            "NORN-V2-LITERAL",
            "a slice entry is keyed by exactly one of key: \"trigger\", { from, property } or { from, link }",
            at,
        )),
    }
}

fn affine(
    scope: &Scope,
    binding: &str,
    spec: P<Node>,
    origins: &mut OriginMap,
) -> Result<(String, ActionContractV2), CompileError> {
    let record = scope.record(spec, &["id", "consumes", "produces", "pins"], &["id"])?;
    let action_id = qualified_id(scope, &record)?;
    let mut bindings = Vec::new();
    let mut names = BTreeSet::new();
    for (key, mode) in BINDING_MODES {
        let Some(node) = record.get(key) else {
            continue;
        };
        for (name, value, prop) in scope.entries(node)? {
            if !is_member_id(name) || !names.insert(name) {
                return Err(CompileError::new(
                    "NORN-V2-NAME",
                    format!("binding {name:?} must be a snake_case name used once"),
                    prop,
                ));
            }
            bindings.push(ResourceBinding {
                name: name.to_owned(),
                object_type: object_type(scope, value)?,
                mode,
                object_id_field: None,
            });
            origins.spans.insert(
                scope.origin_key(binding, &format!("bindings.{name}")),
                scope.span(prop),
            );
        }
    }
    if bindings.is_empty() {
        return Err(CompileError::new(
            "NORN-V2-LITERAL",
            "an affine action binds at least one resource through consumes, produces or pins",
            spec,
        ));
    }
    let payload = ActionContractV2 {
        action_id: action_id.clone(),
        action_version: ActionVersionV2::V2,
        bindings,
    };
    Ok((action_id, payload))
}

fn object_type(scope: &Scope, node: P<Node>) -> Result<ObjectTypeName, CompileError> {
    let name = scope.string(node)?;
    if is_object_type_name(name) {
        Ok(ObjectTypeName(name.to_owned()))
    } else {
        Err(CompileError::new(
            "NORN-V2-NAME",
            format!("{name:?} is not a qualified object type such as \"inventory.Lot\""),
            node,
        ))
    }
}
