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
use norn_ir::v2::connector_function::duration_millis;
use norn_ir::v2::core::{Block, Literal, Op};
use norn_ir::v2::timer::ActionTimerDeadline;
use norn_ir::v2::ty::CoreType;
use norn_ir::{ObjectTypeName, PropertyId};
use tsrs_ast::{Kind, Node};
use tsrs_core::P;

use super::dx::Registry;
use super::dx_policy::action_ref;
use super::expr::is_iso_date;
use super::lambda::Lambda;
use super::model::{CommandDecl, LedgerDecl, ReceiptDecl, TimerDecl, WriteDecl};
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

/// Parses `timers`: each fires a declared action either `after` a fixed ISO 8601
/// duration or `at` a typed deadline derived from a bound record.
pub(super) fn timers(
    scope: &Scope,
    registry: &Registry,
    record: &Record,
    bindings: &[ResourceBinding],
    writes: &[WriteDecl],
) -> Result<Vec<TimerDecl>, CompileError> {
    let Some(node) = record.get("timers") else {
        return Ok(Vec::new());
    };
    let mut out: Vec<TimerDecl> = Vec::new();
    let mut ids = BTreeSet::new();
    for item in scope.list(node)? {
        let timer = scope.record(item, &["id", "after", "at", "action"], &["id", "action"])?;
        let id_node = timer.require("id")?;
        let id = scope.string(id_node)?;
        if !is_member_id(id) || !ids.insert(id) {
            return Err(effect_error(id_node, "a timer has a unique snake_case id"));
        }
        let action = action_ref(scope, registry, timer.require("action")?)?;
        let (after, at) = match (timer.get("after"), timer.get("at")) {
            (Some(after_node), None) => {
                let after = scope.string(after_node)?;
                if duration_millis(after).is_none() {
                    return Err(effect_error(
                        after_node,
                        "timer \"after\" must be a non-overflowing ISO 8601 duration of weeks, days, hours, minutes or seconds such as \"PT24H\"",
                    ));
                }
                (Some(after.to_owned()), None)
            }
            (None, Some(at_node)) => {
                let deadline = timer_deadline(scope, registry, bindings, writes, at_node)?;
                (None, Some(deadline))
            }
            (Some(_), Some(_)) => {
                return Err(effect_error(
                    item,
                    "a timer declares either \"after\" or \"at\", never both",
                ));
            }
            (None, None) => {
                return Err(effect_error(
                    item,
                    "a timer requires either \"after\" or \"at\"",
                ));
            }
        };
        out.push(TimerDecl {
            id: id.to_owned(),
            after,
            at,
            action,
        });
    }
    Ok(out)
}

fn timer_deadline(
    scope: &Scope,
    registry: &Registry,
    bindings: &[ResourceBinding],
    writes: &[WriteDecl],
    at_node: P<Node>,
) -> Result<ActionTimerDeadline, CompileError> {
    let spec = scope.record(
        at_node,
        &["kind", "binding", "property", "timezone"],
        &["kind", "binding", "property"],
    )?;
    let kind_node = spec.require("kind")?;
    let kind = scope.string(kind_node)?;
    if kind != "nextLocalDayStart" {
        return Err(effect_error(
            kind_node,
            "timer deadline kind must be \"nextLocalDayStart\"",
        ));
    }
    let binding_node = spec.require("binding")?;
    let binding_name = scope.string(binding_node)?;
    let Some(resource) = bindings.iter().find(|b| b.name == binding_name) else {
        return Err(effect_error(
            binding_node,
            format!("{binding_name:?} is not a declared binding of this action"),
        ));
    };
    if resource.mode == BindingMode::Consume {
        return Err(effect_error(
            binding_node,
            format!(
                "timer deadline binding {binding_name:?} cannot be a consumed binding; bind a produced or pinned instance"
            ),
        ));
    }
    let prop_node = spec.require("property")?;
    let prop_name = scope.string(prop_node)?;
    let plain = is_member_id(prop_name) && !prop_name.starts_with(RESERVED);
    let is_date = registry
        .object(&resource.object_type.0)
        .and_then(|decl| decl.properties.get(prop_name))
        .is_some_and(|prop| prop.ty == CoreType::Date);
    if !plain || !is_date {
        return Err(effect_error(
            prop_node,
            format!(
                "{prop_name:?} must be a non-optional T.date() property of {}",
                resource.object_type.0
            ),
        ));
    }
    let prop_writes: Vec<&WriteDecl> = writes
        .iter()
        .filter(|w| w.binding == binding_name && w.property.as_str() == prop_name)
        .collect();
    if resource.mode == BindingMode::Produce && prop_writes.is_empty() {
        return Err(effect_error(
            prop_node,
            format!(
                "produced binding {binding_name:?} must write date property {prop_name:?} to derive a day-boundary timer"
            ),
        ));
    }
    for write in prop_writes {
        validate_constant_deadline_dates(&write.rule.program.body, prop_node)?;
    }
    let timezone = parse_timer_timezone(scope, &spec)?;
    Ok(ActionTimerDeadline::NextLocalDayStart {
        binding: binding_name.to_owned(),
        property: PropertyId(prop_name.to_owned()),
        timezone,
    })
}

fn parse_timer_timezone(scope: &Scope, spec: &Record) -> Result<Option<String>, CompileError> {
    let Some(tz_node) = spec.get("timezone") else {
        return Ok(None);
    };
    let tz = scope.string(tz_node)?;
    if tz.is_empty()
        || tz.bytes().any(|b| !b.is_ascii_graphic())
        || tz.starts_with('/')
        || tz.ends_with('/')
    {
        return Err(CompileError::new(
            "NORN-V2-TIMEZONE",
            "timezone must be a non-empty IANA timezone such as \"America/New_York\"",
            tz_node,
        ));
    }
    Ok(Some(tz.to_owned()))
}

fn parse_calendar_date(text: &str) -> Option<(i64, u32, u32)> {
    if !is_iso_date(text) {
        return None;
    }
    let year = text.get(0..4)?.parse::<i64>().ok()?;
    let month = text.get(5..7)?.parse::<u32>().ok()?;
    let day = text.get(8..10)?.parse::<u32>().ok()?;
    Some((year, month, day))
}

fn validate_constant_deadline_dates(block: &Block, node: P<Node>) -> Result<(), CompileError> {
    let Some(entry) = block.lets.iter().find(|entry| entry.id == block.result) else {
        return Ok(());
    };
    match &entry.op {
        Op::Const {
            value: Literal::Date(text),
        } => {
            let Some((year, month, day)) = parse_calendar_date(text) else {
                return Err(effect_error(
                    node,
                    format!("{text:?} is not a valid YYYY-MM-DD calendar date"),
                ));
            };
            let days = norn_ir::calendar::days_from_civil(year, month, day).ok_or_else(|| {
                effect_error(
                    node,
                    format!("day boundary after {text:?} overflows the supported calendar range"),
                )
            })?;
            let next_days = days.checked_add(1).ok_or_else(|| {
                effect_error(
                    node,
                    format!("day boundary after {text:?} overflows the supported calendar range"),
                )
            })?;
            let (next_year, _, _) =
                norn_ir::calendar::civil_from_days(next_days).ok_or_else(|| {
                    effect_error(
                        node,
                        format!(
                            "day boundary after {text:?} overflows the supported calendar range"
                        ),
                    )
                })?;
            if !(1..=9_999).contains(&year) || !(1..=9_999).contains(&next_year) || next_days < 0 {
                return Err(effect_error(
                    node,
                    format!("day boundary after {text:?} is outside the representable timer range"),
                ));
            }
            Ok(())
        }
        Op::If {
            then, otherwise, ..
        } => {
            validate_constant_deadline_dates(then, node)?;
            validate_constant_deadline_dates(otherwise, node)
        }
        Op::Const { .. }
        | Op::Param { .. }
        | Op::Read { .. }
        | Op::Exists { .. }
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
        | Op::AddDays { .. }
        | Op::AddSeconds { .. }
        | Op::ResolveLocalTimestamp { .. }
        | Op::Fold { .. }
        | Op::Match { .. }
        | Op::Unwrap { .. }
        | Op::Record { .. }
        | Op::List { .. }
        | Op::ListConcat { .. }
        | Op::Field { .. }
        | Op::Declassify { .. }
        | Op::Endorse { .. }
        | Op::ReadSetting { .. } => Ok(()),
    }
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
        None => BindingMode::PRIMARY_ORDER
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

fn transfer_error(node: P<Node>, message: impl Into<String>) -> CompileError {
    CompileError::new("NORN-V2-TRANSFER", message, node)
}

fn effect_error(node: P<Node>, message: impl Into<String>) -> CompileError {
    CompileError::new("NORN-V2-EFFECT", message, node)
}

#[cfg(test)]
mod tests {
    use norn_ir::v2::timer::{ActionTimerDeadline, ActionTimerSchedule};

    use super::super::{Options, Outcome, Payload, compile_source};

    fn compile_module(body: &str) -> Outcome {
        let source = format!(
            r#"import {{ Norn, T, E }} from "@norn/authoring/v2"
const passes = Norn.domain({{
  namespace: "passes",
  version: "1.0.0",
  scope: ["org", "environment"],
  access: "passes.ops",
  timezone: "America/New_York",
}})
const DayPass = Norn.object(passes, {{
  name: "DayPass",
  implements: ["commerce.Entitlement"],
  consumption: "affine",
  properties: {{
    valid_through: T.date(),
    maybe_date: T.option(T.date()),
    note: T.text({{ maxBytes: 32 }}),
  }},
  lifecycle: {{ states: ["active", "redeemed", "expired"], initial: "active" }},
}})
const expire = Norn.action(passes, {{
  id: "expire",
  consumes: {{ pass: DayPass }},
  decide: (ctx) => ({{ write: {{ pass: {{ status: "expired" }} }} }}),
}})
const ops = Norn.access(passes, {{ id: "ops", roles: ["issuer"] }})
{body}
"#
        );
        compile_source("/passes.ts", &source, &Options::default()).unwrap()
    }

    #[test]
    fn compiles_next_local_day_start_and_fixed_delay_timers() {
        let out = compile_module(
            r#"const issue = Norn.action(passes, {
  id: "issue",
  produces: { pass: DayPass },
  timers: [
    { id: "day_end", at: { kind: "nextLocalDayStart", binding: "pass", property: "valid_through" }, action: expire },
    { id: "tz_override", at: { kind: "nextLocalDayStart", binding: "pass", property: "valid_through", timezone: "America/Havana" }, action: expire },
    { id: "fixed_backup", after: "PT2H", action: expire },
  ],
  decide: ({ input }) => ({
    write: { pass: { valid_through: input.valid_through, maybe_date: null, note: "ok", status: "active" } },
  }),
})"#,
        );
        let Outcome::Ok(compiled) = out else {
            panic!("expected successful compile: {out:?}");
        };
        let issue = compiled
            .definitions
            .iter()
            .find_map(|d| {
                if let Payload::ActionDecl(a) = &d.payload
                    && a.contract.action_id == "passes.issue"
                {
                    Some(a)
                } else {
                    None
                }
            })
            .unwrap();
        assert_eq!(issue.timers.len(), 3);
        assert_eq!(
            issue.timers[0].schedule(),
            Ok(ActionTimerSchedule::At(
                &ActionTimerDeadline::NextLocalDayStart {
                    binding: "pass".to_owned(),
                    property: norn_ir::PropertyId("valid_through".to_owned()),
                    timezone: None,
                }
            ))
        );
        assert_eq!(
            issue.timers[1].schedule(),
            Ok(ActionTimerSchedule::At(
                &ActionTimerDeadline::NextLocalDayStart {
                    binding: "pass".to_owned(),
                    property: norn_ir::PropertyId("valid_through".to_owned()),
                    timezone: Some("America/Havana".to_owned()),
                }
            ))
        );
        assert_eq!(
            issue.timers[2].schedule(),
            Ok(ActionTimerSchedule::After("PT2H"))
        );
    }

    #[test]
    fn rejects_ambiguous_raw_string_invalid_binding_non_date_and_overflow_timers() {
        let bad_cases = [
            // Both after and at
            r#"const bad = Norn.action(passes, { id: "bad", produces: { pass: DayPass }, timers: [{ id: "t", after: "PT1H", at: { kind: "nextLocalDayStart", binding: "pass", property: "valid_through" }, action: expire }], decide: ({ input }) => ({ write: { pass: { valid_through: input.valid_through, maybe_date: null, note: "ok", status: "active" } } }) })"#,
            // Neither after nor at
            r#"const bad = Norn.action(passes, { id: "bad", produces: { pass: DayPass }, timers: [{ id: "t", action: expire }], decide: ({ input }) => ({ write: { pass: { valid_through: input.valid_through, maybe_date: null, note: "ok", status: "active" } } }) })"#,
            // Raw time string as at
            r#"const bad = Norn.action(passes, { id: "bad", produces: { pass: DayPass }, timers: [{ id: "t", at: "2026-06-16T00:00:00Z", action: expire }], decide: ({ input }) => ({ write: { pass: { valid_through: input.valid_through, maybe_date: null, note: "ok", status: "active" } } }) })"#,
            // Calendar year duration (ambiguous)
            r#"const bad = Norn.action(passes, { id: "bad", produces: { pass: DayPass }, timers: [{ id: "t", after: "P1Y", action: expire }], decide: ({ input }) => ({ write: { pass: { valid_through: input.valid_through, maybe_date: null, note: "ok", status: "active" } } }) })"#,
            // Consumed binding
            r#"const bad = Norn.action(passes, { id: "bad", consumes: { pass: DayPass }, timers: [{ id: "t", at: { kind: "nextLocalDayStart", binding: "pass", property: "valid_through" }, action: expire }], decide: (ctx) => ({ write: { pass: { status: "redeemed" } } }) })"#,
            // Non-date property
            r#"const bad = Norn.action(passes, { id: "bad", produces: { pass: DayPass }, timers: [{ id: "t", at: { kind: "nextLocalDayStart", binding: "pass", property: "note" }, action: expire }], decide: ({ input }) => ({ write: { pass: { valid_through: input.valid_through, maybe_date: null, note: "ok", status: "active" } } }) })"#,
            // Optional date property
            r#"const bad = Norn.action(passes, { id: "bad", produces: { pass: DayPass }, timers: [{ id: "t", at: { kind: "nextLocalDayStart", binding: "pass", property: "maybe_date" }, action: expire }], decide: ({ input }) => ({ write: { pass: { valid_through: input.valid_through, maybe_date: null, note: "ok", status: "active" } } }) })"#,
            // Produced binding does not write valid_through
            r#"const bad = Norn.action(passes, { id: "bad", produces: { pass: DayPass }, timers: [{ id: "t", at: { kind: "nextLocalDayStart", binding: "pass", property: "valid_through" }, action: expire }], decide: (ctx) => ({ write: { pass: { note: "ok", status: "active" } } }) })"#,
            // Overflowing constant date 9999-12-31
            r#"const bad = Norn.action(passes, { id: "bad", produces: { pass: DayPass }, timers: [{ id: "t", at: { kind: "nextLocalDayStart", binding: "pass", property: "valid_through" }, action: expire }], decide: (ctx) => ({ write: { pass: { valid_through: E.date("9999-12-31"), maybe_date: null, note: "ok", status: "active" } } }) })"#,
            // Pre-epoch constant date 1969-12-30
            r#"const bad = Norn.action(passes, { id: "bad", produces: { pass: DayPass }, timers: [{ id: "t", at: { kind: "nextLocalDayStart", binding: "pass", property: "valid_through" }, action: expire }], decide: (ctx) => ({ write: { pass: { valid_through: E.date("1969-12-30"), maybe_date: null, note: "ok", status: "active" } } }) })"#,
            // Bad timezone syntax
            r#"const bad = Norn.action(passes, { id: "bad", produces: { pass: DayPass }, timers: [{ id: "t", at: { kind: "nextLocalDayStart", binding: "pass", property: "valid_through", timezone: "/bad tz" }, action: expire }], decide: ({ input }) => ({ write: { pass: { valid_through: input.valid_through, maybe_date: null, note: "ok", status: "active" } } }) })"#,
        ];
        for (idx, body) in bad_cases.iter().enumerate() {
            let out = compile_module(body);
            assert!(
                matches!(out, Outcome::Err { diagnostics } if !diagnostics.is_empty()),
                "case {idx} should fail compilation: {body}"
            );
        }
    }
}
