//! The effects of `Norn.action` beyond scalar writes: runtime context, link
//! re-pointing, ledger transfers, outbound commands, timers and receipts.
//!
//! - `ctx.actor.id`, `ctx.actor.roles`, `ctx.now` and `ctx.today` lower to
//!   reserved typed program parameters (`__norn_*`) the host supplies; they are
//!   recorded in `systemParams` and never enter the caller's input schema.
//! - A link in a `write` shape takes a binding (`ctx.vault`) or a text id
//!   operand (`ctx.input.vault_id`), never a scalar write.
//! - `transfers` move `amount` between two readable bindings of one ledger's
//!   object type: the debit and the credit are derived writes of its balance.
//! - `commands`, `timers` and `acceptReceipt` are declared once on the action;
//!   command members reference the call as `input.<field>` or `ids.<binding>`.

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::v2::claims::{BindingMode, ResourceBinding};
use norn_ir::v2::ty::CoreType;
use norn_ir::{ObjectTypeName, PropertyId};
use tsrs_ast::{Kind, Node};
use tsrs_core::P;

use super::dx::Registry;
use super::dx_policy::action_ref;
use super::lambda::Lambda;
use super::model::{CommandDecl, LedgerDecl, ReceiptDecl, TimerDecl};
use super::syntax::{Record, Scope, is_core_identifier, is_member_id};
use crate::compiler::types::CompileError;

/// The prefix of every reserved runtime parameter.
pub(super) const RESERVED: &str = "__norn_";
/// Names a binding may not take: `ctx` already uses them.
pub(super) fn is_ctx_member(name: &str) -> bool {
    matches!(name, "input" | "actor" | "now" | "today")
}
/// The type of an object id written to a link.
pub(super) const ID_TYPE: CoreType = CoreType::Text { max_bytes: 256 };

/// The reserved parameter a `ctx.<segments>` path reads, if it is one.
pub(super) fn system_param(segments: &[&str]) -> Option<&'static str> {
    match segments {
        ["actor", "id"] => Some("__norn_actor_id"),
        ["actor", "roles"] => Some("__norn_actor_roles"),
        ["now"] => Some("__norn_now"),
        ["today"] => Some("__norn_today"),
        _ => None,
    }
}

fn system_type(name: &str) -> CoreType {
    match name {
        "__norn_actor_roles" => CoreType::List {
            elem: Box::new(CoreType::Text { max_bytes: 128 }),
            max_len: 64,
        },
        "__norn_now" => CoreType::Instant,
        "__norn_today" => CoreType::Date,
        _ => ID_TYPE,
    }
}

/// Every reserved parameter `decide` reads.
pub(super) fn system_params(decide: &Lambda) -> BTreeMap<String, CoreType> {
    decide
        .ctx_paths()
        .into_iter()
        .filter_map(|(segments, _)| system_param(&segments))
        .map(|name| (name.to_owned(), system_type(name)))
        .collect()
}

/// The binding a link value names (`ctx.<binding>`), if it names one.
pub(super) fn bound_target<'b>(
    decide: &Lambda,
    bindings: &'b [ResourceBinding],
    value: P<Node>,
) -> Option<&'b ResourceBinding> {
    let segments = decide.ctx_path(value)?;
    let [name] = segments.as_slice() else {
        return None;
    };
    bindings.iter().find(|binding| binding.name == *name)
}

/// One `{ ledger, from, to, amount }` of `transfers`.
pub(super) struct Transfer {
    pub(super) ledger: String,
    pub(super) from: String,
    pub(super) to: String,
    pub(super) object_type: ObjectTypeName,
    pub(super) property: String,
    pub(super) ty: CoreType,
    pub(super) amount: P<Node>,
}

/// Parses `transfers`; both sides are distinct readable bindings of the ledger's type.
pub(super) fn transfers(
    scope: &Scope,
    registry: &Registry,
    bindings: &[ResourceBinding],
    node: Option<P<Node>>,
) -> Result<Vec<Transfer>, CompileError> {
    let Some(node) = node else {
        return Ok(Vec::new());
    };
    let mut out = Vec::new();
    let mut moved = BTreeSet::new();
    let readable: BTreeMap<&str, &ResourceBinding> = bindings
        .iter()
        .filter(|binding| binding.mode != BindingMode::Produce)
        .map(|binding| (binding.name.as_str(), binding))
        .collect();
    for item in scope.list(node)? {
        let record = scope.record(
            item,
            &["ledger", "from", "to", "amount"],
            &["ledger", "from", "to", "amount"],
        )?;
        let ledger = ledger(scope, registry, record.require("ledger")?)?;
        let ty = registry
            .objects
            .get(&ledger.object_type.0)
            .and_then(|decl| decl.properties.get(&ledger.property.0))
            .map(|prop| prop.ty.clone())
            .ok_or_else(|| transfer_error(item, "the ledger's balance property is not declared"))?;
        let mut side = |key: &str| -> Result<String, CompileError> {
            let side_node = record.require(key)?;
            let name = scope.string(side_node)?;
            let readable = readable
                .get(name)
                .is_some_and(|binding| binding.object_type == ledger.object_type);
            if !readable || !moved.insert(name.to_owned()) {
                return Err(transfer_error(
                    side_node,
                    format!(
                        "{key} {name:?} is not a consumed or pinned {} binding that no other transfer moves",
                        ledger.object_type.0
                    ),
                ));
            }
            Ok(name.to_owned())
        };
        let from = side("from")?;
        let to = side("to")?;
        out.push(Transfer {
            ledger: ledger.id.clone(),
            from,
            to,
            object_type: ledger.object_type.clone(),
            property: ledger.property.0.clone(),
            ty,
            amount: record.require("amount")?,
        });
    }
    Ok(out)
}

fn ledger<'r>(
    scope: &Scope,
    registry: &'r Registry,
    input: P<Node>,
) -> Result<&'r LedgerDecl, CompileError> {
    let node = Scope::unwrap(input);
    let found = if node.kind() == Kind::Identifier {
        scope
            .symbol(node.text())
            .and_then(|key| registry.ledgers.get(key))
    } else {
        let id = scope.string(node)?;
        registry.ledgers.values().find(|ledger| ledger.id == id)
    };
    found.ok_or_else(|| transfer_error(node, "name a Norn.ledger binding declared above or its id"))
}

/// Parses `commands`; every reference is a declared input or binding id.
pub(super) fn commands(
    scope: &Scope,
    record: &Record,
    inputs: &BTreeMap<String, CoreType>,
    bindings: &[ResourceBinding],
) -> Result<Vec<CommandDecl>, CompileError> {
    let Some(node) = record.get("commands") else {
        return Ok(Vec::new());
    };
    let reference = |node: P<Node>| -> Result<String, CompileError> {
        let text = scope.string(node)?;
        let known = match text.split_once('.') {
            Some(("input", field)) => inputs.contains_key(field),
            Some(("ids", binding)) => bindings.iter().any(|resource| resource.name == binding),
            Some(_) | None => false,
        };
        if known {
            Ok(text.to_owned())
        } else {
            Err(effect_error(
                node,
                format!("{text:?} is not input.<declared input> or ids.<binding>"),
            ))
        }
    };
    let mut out = Vec::new();
    for item in scope.list(node)? {
        let command = scope.record(
            item,
            &[
                "connector",
                "operation",
                "doctype",
                "name",
                "fields",
                "sessionKind",
            ],
            &["connector", "operation", "doctype"],
        )?;
        let operation_node = command.require("operation")?;
        let operation = scope.string(operation_node)?;
        let name = command.get("name").map(reference).transpose()?;
        let known = matches!(operation, "create" | "submit" | "update" | "cancel");
        if !known || (operation != "create" && name.is_none()) {
            return Err(effect_error(
                operation_node,
                "operation is create, or submit, update or cancel with a name",
            ));
        }
        let mut fields = BTreeMap::new();
        if let Some(node) = command.get("fields") {
            for (field, value, _) in scope.entries(node)? {
                fields.insert(field.to_owned(), reference(value)?);
            }
        }
        let session_kind = match command.get("sessionKind") {
            Some(node) => {
                let kind = scope.string(node)?;
                if !matches!(kind, "connector" | "stream") {
                    return Err(effect_error(
                        node,
                        "sessionKind must be \"connector\" or \"stream\"",
                    ));
                }
                Some(kind.to_owned())
            }
            None => None,
        };
        out.push(CommandDecl {
            connector: non_empty(scope, command.require("connector")?)?,
            operation: operation.to_owned(),
            doctype: non_empty(scope, command.require("doctype")?)?,
            name,
            fields,
            session_kind,
        });
    }
    Ok(out)
}

/// Parses `timers`: each fires a declared action after an ISO 8601 duration.
pub(super) fn timers(
    scope: &Scope,
    registry: &Registry,
    record: &Record,
) -> Result<Vec<TimerDecl>, CompileError> {
    let Some(node) = record.get("timers") else {
        return Ok(Vec::new());
    };
    let mut out: Vec<TimerDecl> = Vec::new();
    let mut ids = BTreeSet::new();
    for item in scope.list(node)? {
        let timer = scope.record(item, &["id", "after", "action"], &["id", "after", "action"])?;
        let id = scope.string(timer.require("id")?)?;
        let after_node = timer.require("after")?;
        let after = scope.string(after_node)?;
        if !is_member_id(id) || !ids.insert(id) || !is_duration(after) {
            return Err(effect_error(
                item,
                "a timer has a new snake_case id and an ISO 8601 duration such as \"PT24H\"",
            ));
        }
        out.push(TimerDecl {
            id: id.to_owned(),
            after: after.to_owned(),
            action: action_ref(scope, registry, timer.require("action")?)?,
        });
    }
    Ok(out)
}

/// Parses `acceptReceipt` onto the primary (or named) binding.
pub(super) fn receipt(
    scope: &Scope,
    registry: &Registry,
    record: &Record,
    bindings: &[ResourceBinding],
) -> Result<Option<ReceiptDecl>, CompileError> {
    let Some(node) = record.get("acceptReceipt") else {
        return Ok(None);
    };
    let spec = scope.record(
        node,
        &[
            "binding",
            "referenceField",
            "manifestDigest",
            "digestProperty",
            "resultBindings",
        ],
        &["referenceField", "manifestDigest", "digestProperty"],
    )?;
    let binding = match spec.get("binding") {
        Some(name) => {
            let name = scope.string(name)?;
            bindings.iter().find(|resource| resource.name == name)
        }
        None => [BindingMode::Consume, BindingMode::Pin, BindingMode::Produce]
            .into_iter()
            .find_map(|mode| bindings.iter().find(|resource| resource.mode == mode)),
    }
    .ok_or_else(|| effect_error(node, "acceptReceipt writes onto a binding of the action"))?;
    let decl = registry.objects.get(&binding.object_type.0);
    let property = |name: &str, node: P<Node>, text: bool| -> Result<String, CompileError> {
        let ty = decl
            .and_then(|decl| decl.properties.get(name))
            .map(|prop| &prop.ty);
        let plain = is_member_id(name) && !name.starts_with(RESERVED);
        if plain && ty.is_some_and(|ty| !text || matches!(ty, CoreType::Text { .. })) {
            Ok(name.to_owned())
        } else {
            Err(effect_error(
                node,
                format!(
                    "{name:?} is not a property of {} it can hold",
                    binding.object_type.0
                ),
            ))
        }
    };
    let reference = scope.string(spec.require("referenceField")?)?;
    if !is_core_identifier(reference) || reference.starts_with(RESERVED) {
        return Err(effect_error(
            node,
            "referenceField is a plain input field name",
        ));
    }
    let digest_node = spec.require("digestProperty")?;
    let digest = property(scope.string(digest_node)?, digest_node, true)?;
    let mut result_bindings = BTreeMap::new();
    if let Some(node) = spec.get("resultBindings") {
        for (target, member, prop) in scope.entries(node)? {
            if target == digest {
                return Err(effect_error(
                    prop,
                    format!("resultBindings may not overwrite digestProperty {digest:?}"),
                ));
            }
            property(target, prop, false)?;
            result_bindings.insert(target.to_owned(), non_empty(scope, member)?);
        }
    }
    Ok(Some(ReceiptDecl {
        binding: binding.name.clone(),
        reference_field: reference.to_owned(),
        manifest_digest: non_empty(scope, spec.require("manifestDigest")?)?,
        digest_property: PropertyId(digest),
        result_bindings,
    }))
}

fn non_empty(scope: &Scope, node: P<Node>) -> Result<String, CompileError> {
    let text = scope.string(node)?;
    if text.trim().is_empty() || text.chars().any(char::is_whitespace) {
        return Err(effect_error(
            node,
            "expected a non-empty name without whitespace",
        ));
    }
    Ok(text.to_owned())
}

/// `P[nY][nM][nW][nD][T[nH][nM][nS]]` with at least one component.
fn is_duration(text: &str) -> bool {
    let Some(body) = text.strip_prefix('P') else {
        return false;
    };
    let (date, time) = body.split_once('T').unwrap_or((body, ""));
    let parts = |part: &str, units: &str| {
        let mut digits = 0_usize;
        let mut units = units.chars();
        for ch in part.chars() {
            if ch.is_ascii_digit() {
                digits = digits.saturating_add(1);
            } else if digits == 0 || !units.by_ref().any(|unit| unit == ch) {
                return None;
            } else {
                digits = 0;
            }
        }
        (digits == 0).then_some(!part.is_empty())
    };
    let (Some(has_date), Some(has_time)) = (parts(date, "YMWD"), parts(time, "HMS")) else {
        return false;
    };
    (has_date || has_time) && (body.contains('T') == has_time)
}

fn transfer_error(node: P<Node>, message: impl Into<String>) -> CompileError {
    CompileError::new("NORN-V2-TRANSFER", message, node)
}

fn effect_error(node: P<Node>, message: impl Into<String>) -> CompileError {
    CompileError::new("NORN-V2-EFFECT", message, node)
}
