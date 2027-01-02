use std::collections::{BTreeMap, BTreeSet};

use norn_expr::temporal::{resolve_next_local_day_start_millis, validate_timezone};
use norn_ir::Keyed as _;
use norn_ir::v2::connector_function::duration_millis;
use norn_ir::v2::core::{Block, Literal, Op};
use norn_ir::v2::idx::{IdxVec, TableId, ValueId};
use norn_ir::v2::label::LabelSet;
use norn_ir::v2::matching::MatchTable;
use norn_ir::v2::timer::{
    ActionTimerDeadline, ActionTimerSchedule, ActionTimerScheduleError, ActionTimerSpec,
};
use serde_json::Value;

use super::{SLOT, Site, World, array, at, codes, law_flow, member};

struct TimerContext<'a> {
    action_id: &'a str,
    bindings: BTreeMap<&'a str, (&'a str, &'a str)>,
    writes: &'a law_flow::Writes,
    action_tz: Option<&'a str>,
}

pub(super) fn check(
    world: &World,
    site: &mut Site<'_>,
    action_id: &str,
    action: &Value,
    writes: &law_flow::Writes,
) {
    let raw = at(action, "/timers");
    if raw.is_null() {
        return;
    }
    let Some(entries) = raw.as_array() else {
        site.push(
            codes::CORE_ADMIT,
            &format!("{SLOT}/action/timers"),
            format!("{action_id}: action.timers must be an array"),
        );
        return;
    };
    let ctx = TimerContext {
        action_id,
        bindings: action_bindings(action),
        writes,
        action_tz: at(action, "/timezone").as_str(),
    };
    let mut seen_ids = BTreeSet::new();
    for (index, entry) in entries.iter().enumerate() {
        check_entry(world, site, &ctx, &mut seen_ids, (index, entry));
    }
}

fn check_entry(
    world: &World,
    site: &mut Site<'_>,
    ctx: &TimerContext<'_>,
    seen_ids: &mut BTreeSet<String>,
    (index, entry): (usize, &Value),
) {
    let action_id = ctx.action_id;
    let ptr = format!("{SLOT}/action/timers/{index}");
    let spec: ActionTimerSpec = match serde_json::from_value(entry.clone()) {
        Ok(spec) => spec,
        Err(error) => {
            site.push(
                codes::CORE_ADMIT,
                &ptr,
                format!("{action_id}: invalid action timer declaration: {error}"),
            );
            return;
        }
    };
    if spec.id.trim().is_empty() || !seen_ids.insert(spec.id.clone()) {
        site.push(
            codes::CORE_ADMIT,
            &format!("{ptr}/id"),
            format!(
                "{action_id}: timer id {:?} must be non-empty and unique",
                spec.id
            ),
        );
    }
    if spec.action.trim().is_empty() {
        site.push(
            codes::CORE_ADMIT,
            &format!("{ptr}/action"),
            format!("{action_id}: timer {} must name a target action", spec.id),
        );
    }
    match spec.schedule() {
        Err(ActionTimerScheduleError::MissingSchedule) => {
            site.push(
                codes::CORE_ADMIT,
                &ptr,
                format!(
                    "{action_id}: timer {} must declare either \"after\" or \"at\"",
                    spec.id
                ),
            );
        }
        Err(ActionTimerScheduleError::AmbiguousSchedule) => {
            site.push(
                codes::CORE_ADMIT,
                &ptr,
                format!(
                    "{action_id}: timer {} declares both \"after\" and \"at\"; choose one",
                    spec.id
                ),
            );
        }
        Ok(ActionTimerSchedule::After(after)) => {
            if duration_millis(after).is_none() {
                site.push(
                    codes::CORE_ADMIT,
                    &format!("{ptr}/after"),
                    format!(
                        "{action_id}: timer {} duration {after:?} is invalid, ambiguous, or overflows",
                        spec.id
                    ),
                );
            }
            check_target_arguments(world, site, ctx, (&spec, &ptr));
        }
        Ok(ActionTimerSchedule::At(ActionTimerDeadline::NextLocalDayStart {
            binding,
            property,
            timezone,
        })) => {
            check_next_local_day_start(
                world,
                site,
                ctx,
                (&spec, &ptr),
                (binding.as_str(), property.as_str(), timezone.as_deref()),
            );
        }
    }
}

fn check_timezone(
    site: &mut Site<'_>,
    action_id: &str,
    timer_id: &str,
    ptr: &str,
    timer_tz: Option<&str>,
    effective_tz: &str,
) -> bool {
    if let Some(tz) = timer_tz
        && validate_timezone(tz).is_err()
    {
        site.push(
            codes::CORE_ADMIT,
            &format!("{ptr}/at/timezone"),
            format!(
                "{action_id}: timer {timer_id} timezone {tz:?} is not present in the pinned IANA timezone database"
            ),
        );
        return false;
    }
    if validate_timezone(effective_tz).is_err() {
        site.push(
            codes::CORE_ADMIT,
            &format!("{ptr}/at"),
            format!(
                "{action_id}: timer {timer_id} effective timezone {effective_tz:?} is not present in the pinned IANA timezone database"
            ),
        );
        return false;
    }
    true
}

fn check_binding_date_property<'a>(
    world: &World,
    site: &mut Site<'_>,
    ctx: &TimerContext<'a>,
    (spec, ptr): (&ActionTimerSpec, &str),
    (binding, property): (&str, &str),
) -> Option<(&'a str, &'a str)> {
    let action_id = ctx.action_id;
    let Some(&(mode, object_type)) = ctx.bindings.get(binding) else {
        site.push(
            codes::CORE_ADMIT,
            &format!("{ptr}/at/binding"),
            format!(
                "{action_id}: timer {} binding {binding:?} is not declared on this action",
                spec.id
            ),
        );
        return None;
    };
    if mode == "consume" {
        site.push(
            codes::CORE_ADMIT,
            &format!("{ptr}/at/binding"),
            format!(
                "{action_id}: timer {} binding {binding:?} is consumed by this action; bind a produced or pinned instance",
                spec.id
            ),
        );
    }
    let Some(object) = world.objects.get(object_type) else {
        site.push(
            codes::CORE_ADMIT,
            &format!("{ptr}/at/property"),
            format!(
                "{action_id}: timer {} object type {object_type:?} is not declared in this artifact set",
                spec.id
            ),
        );
        return None;
    };
    let prop_decl = member(at(object, "/properties"), property);
    let is_non_optional_date = at(prop_decl, "/type/kind").as_str() == Some("date")
        && at(prop_decl, "/nullable").as_bool() != Some(true);
    if !is_non_optional_date {
        site.push(
            codes::CORE_ADMIT,
            &format!("{ptr}/at/property"),
            format!(
                "{action_id}: timer {} property {property:?} on {object_type} must be a non-optional date property",
                spec.id
            ),
        );
        return None;
    }
    Some((mode, object_type))
}

fn check_next_local_day_start(
    world: &World,
    site: &mut Site<'_>,
    ctx: &TimerContext<'_>,
    (spec, ptr): (&ActionTimerSpec, &str),
    (binding, property, timer_tz): (&str, &str, Option<&str>),
) {
    let action_id = ctx.action_id;
    let effective_tz = timer_tz.or(ctx.action_tz).unwrap_or("UTC");
    let tz_valid = check_timezone(site, action_id, &spec.id, ptr, timer_tz, effective_tz);
    let Some((mode, object_type)) =
        check_binding_date_property(world, site, ctx, (spec, ptr), (binding, property))
    else {
        return;
    };

    let written = ctx.writes.get(&(binding.to_owned(), property.to_owned()));
    if mode == "produce" && written.is_none() {
        site.push(
            codes::CORE_ADMIT,
            &format!("{ptr}/at/property"),
            format!(
                "{action_id}: timer {} produced binding {binding:?} must write date property {property:?}",
                spec.id
            ),
        );
    }

    if tz_valid
        && let Some(written) = written
        && let Some(program) = &written.program
    {
        let mut env = BTreeMap::new();
        let mut seen = BTreeSet::new();
        check_constant_dates(
            &program.body,
            &program.tables,
            &mut env,
            &mut seen,
            &mut |date_str| {
                if let Err(error) = resolve_next_local_day_start_millis(date_str, effective_tz) {
                    site.push(
                        codes::CORE_ADMIT,
                        &format!("{ptr}/at"),
                        format!(
                            "{action_id}: timer {} constant date {date_str:?} in {effective_tz:?} cannot resolve to a valid day boundary: {error}",
                            spec.id
                        ),
                    );
                }
            },
        );
    }

    check_target_arguments(world, site, ctx, (spec, ptr));
    check_target_and_ifc(
        world,
        site,
        (action_id, spec, ptr),
        (binding, object_type, property),
        written,
    );
}

fn check_target_start(
    site: &mut Site<'_>,
    action_id: &str,
    target_action: &Value,
    (spec, ptr): (&ActionTimerSpec, &str),
) {
    if target_action.get("review").is_some() {
        site.push(
            codes::CORE_ADMIT,
            &format!("{ptr}/action"),
            format!(
                "{action_id}: timer {} cannot target review-mapped action {}",
                spec.id, spec.action
            ),
        );
    }
    if !matches!(
        norn_ir::v2::label::ConfidentialOutcome::parse_serde_value(
            target_action.get("confidentialOutcome"),
        ),
        norn_ir::v2::label::ConfidentialOutcomeParse::Absent
    ) {
        site.push(
            codes::CORE_ADMIT,
            &format!("{ptr}/action"),
            format!(
                "{action_id}: timer {} cannot start {}, because its confidentialOutcome needs a caller who asks for the result",
                spec.id, spec.action
            ),
        );
    }
}

fn check_target_arguments(
    world: &World,
    site: &mut Site<'_>,
    ctx: &TimerContext<'_>,
    (spec, ptr): (&ActionTimerSpec, &str),
) {
    let Some(target_action) = world.actions.get(spec.action.as_str()) else {
        return;
    };
    let action_id = ctx.action_id;
    check_target_start(site, action_id, target_action, (spec, ptr));
    if let Some(fields) = at(target_action, "/inputSchema").as_object() {
        for (field, schema) in fields {
            if at(schema, "/kind").as_str() != Some("option") {
                site.push(
                    codes::CORE_ADMIT,
                    &format!("{ptr}/action"),
                    format!(
                        "{action_id}: timer {} target action {} requires input {field:?} that timer delivery cannot supply",
                        spec.id, spec.action
                    ),
                );
            }
        }
    }
    let link_sources: BTreeMap<&str, &str> = array(at(target_action, "/slice"))
        .iter()
        .filter_map(|entry| {
            let name = at(entry, "/name").as_str()?;
            let from = at(entry, "/key/link/from").as_str()?;
            at(entry, "/key/link/link").as_str()?;
            Some((name, from))
        })
        .keyed();
    let mut resolved = BTreeSet::new();
    for entry in array(at(target_action, "/contract/bindings")) {
        let (Some(name), Some(target_type)) = (
            at(entry, "/name").as_str(),
            at(entry, "/objectType").as_str(),
        ) else {
            continue;
        };
        if let Some(&from) = link_sources.get(name) {
            if resolved.contains(from) {
                resolved.insert(name);
            } else {
                site.push(
                    codes::CORE_ADMIT,
                    &format!("{ptr}/action"),
                    format!(
                        "{action_id}: timer {} target action {} binding {name:?} derives via link from unresolved binding {from:?}",
                        spec.id, spec.action
                    ),
                );
            }
            continue;
        }
        match ctx.bindings.get(name) {
            Some(&(_, source_type)) if source_type == target_type => {
                resolved.insert(name);
            }
            Some(&(_, source_type)) => {
                site.push(
                    codes::CORE_ADMIT,
                    &format!("{ptr}/action"),
                    format!(
                        "{action_id}: timer {} target action {} binding {name:?} expects type {target_type}, but source action binds {source_type}",
                        spec.id, spec.action
                    ),
                );
            }
            None => {
                site.push(
                    codes::CORE_ADMIT,
                    &format!("{ptr}/action"),
                    format!(
                        "{action_id}: timer {} target action {} requires binding {name:?} of type {target_type} that source action does not supply",
                        spec.id, spec.action
                    ),
                );
            }
        }
    }
}

fn check_target_and_ifc(
    world: &World,
    site: &mut Site<'_>,
    (action_id, spec, ptr): (&str, &ActionTimerSpec, &str),
    (binding, object_type, property): (&str, &str, &str),
    written: Option<&law_flow::Written>,
) {
    if let Some(target_action) = world.actions.get(spec.action.as_str()) {
        let target_bindings = action_bindings(target_action);
        let compatible = target_bindings
            .get(binding)
            .is_some_and(|&(target_mode, target_type)| {
                target_type == object_type && target_mode != "produce"
            });
        if !compatible {
            site.push(
                codes::CORE_ADMIT,
                &format!("{ptr}/action"),
                format!(
                    "{action_id}: timer {} target action {} must consume or pin binding {binding:?} of type {object_type}",
                    spec.id, spec.action
                ),
            );
        }
    }

    let prop_label = match world.sink(object_type, property) {
        Ok(sink) => match written {
            Some(written) => world.catalog.join(&sink, &written.label),
            None => sink,
        },
        Err(_) => world.every.clone(),
    };
    if !world.catalog.flows_to(&prop_label, &LabelSet::default()) {
        site.push(
            codes::IFC_FLOW,
            &format!("{ptr}/at"),
            format!(
                "{action_id}: timer {} derives its deadline from marked property {binding}.{property}, which leaks into public timer scheduling",
                spec.id
            ),
        );
    }
}

fn action_bindings(action: &Value) -> BTreeMap<&str, (&str, &str)> {
    array(at(action, "/contract/bindings"))
        .iter()
        .filter_map(|entry| {
            Some((
                at(entry, "/name").as_str()?,
                (
                    at(entry, "/mode").as_str()?,
                    at(entry, "/objectType").as_str()?,
                ),
            ))
        })
        .collect()
}

fn check_constant_dates<'a>(
    block: &'a Block,
    tables: &'a IdxVec<TableId, MatchTable>,
    env: &mut BTreeMap<ValueId, &'a Op>,
    seen: &mut BTreeSet<ValueId>,
    check: &mut impl FnMut(&str),
) {
    for entry in &block.lets {
        env.insert(entry.id, &entry.op);
    }
    if !seen.insert(block.result) {
        return;
    }
    let Some(op) = env.get(&block.result).copied() else {
        return;
    };
    match op {
        Op::Const {
            value: Literal::Date(date),
        } => check(date),
        Op::If {
            then, otherwise, ..
        } => {
            check_constant_dates(then, tables, env, seen, check);
            check_constant_dates(otherwise, tables, env, seen, check);
        }
        Op::Match { table, .. } => {
            if let Some(match_table) = tables.get(*table) {
                for arm in match_table.arms.iter() {
                    check_constant_dates(&arm.body, tables, env, seen, check);
                }
            }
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
        | Op::ListQuery { .. }
        | Op::AddDays { .. }
        | Op::AddSeconds { .. }
        | Op::ResolveLocalTimestamp { .. }
        | Op::Fold { .. }
        | Op::AgreeBy { .. }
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

#[cfg(test)]
mod tests {
    use norn_ir::ArtifactEnvelope;
    use serde_json::{Value, json};

    fn day_pass_entity() -> Value {
        json!({
            "artifactId": "passes.DayPass.entity",
            "dependencies": [],
            "irVersion": "0.1",
            "kind": "entity",
            "lifecycle": "draft",
            "name": "DayPass",
            "namespace": "passes",
            "payload": {
                "entityVersion": "2.0",
                "objectType": {
                    "name": "passes.DayPass",
                    "implements": ["commerce.Entitlement"],
                    "properties": [
                        {"id": "valid_through", "type": {"kind": "date"}},
                        {"id": "note", "type": {"kind": "text"}},
                        {"id": "status", "type": {"kind": "enum", "values": [{"value": "active"}, {"value": "expired"}]}}
                    ]
                },
                "extensions": {
                    "norn.v2/1.0.0": {
                        "object": {
                            "name": "passes.DayPass",
                            "implements": ["commerce.Entitlement"],
                            "consumption": "affine",
                            "properties": {
                                "valid_through": {"type": {"kind": "date"}},
                                "note": {"type": {"kind": "text", "maxBytes": 32}},
                                "status": {"type": {"kind": "enum", "values": ["active", "expired"]}}
                            },
                            "scope": ["org", "environment"],
                            "version": "1.0.0"
                        }
                    }
                }
            },
            "provenance": {"source": "authoring_sdk"},
            "scope": {"environmentId": "dev", "orgId": "org_demo"},
            "version": "1.0.0"
        })
    }

    fn expire_action_artifact() -> Value {
        json!({
            "artifactId": "passes.expire.action",
            "dependencies": [],
            "irVersion": "0.1",
            "kind": "action",
            "lifecycle": "draft",
            "name": "expire",
            "namespace": "passes",
            "payload": {
                "actionId": "passes.expire",
                "idempotent": false,
                "ledgered": true,
                "inputSchema": {"type": "object", "properties": {}, "additionalProperties": false},
                "outputSchema": {"type": "object", "properties": {}, "additionalProperties": false},
                "scopeRequired": ["orgId", "environmentId"],
                "extensions": {
                    "norn.v2/1.0.0": {
                        "action": {
                            "access": "passes.ops",
                            "contract": {
                                "actionId": "passes.expire",
                                "actionVersion": "2",
                                "bindings": [{"mode": "consume", "name": "pass", "objectType": "passes.DayPass"}]
                            },
                            "scope": ["org", "environment"],
                            "slice": [{"key": "triggerObject", "name": "pass", "objectType": "passes.DayPass"}],
                            "writes": []
                        }
                    }
                }
            },
            "provenance": {"source": "authoring_sdk"},
            "scope": {"environmentId": "dev", "orgId": "org_demo"},
            "version": "1.0.0"
        })
    }

    fn issue_action_artifact(
        timer: &Value,
        valid_through_write: Option<Value>,
        domain_tz: Option<&str>,
    ) -> Value {
        let mut issue_writes = vec![json!({
            "binding": "pass",
            "objectType": "passes.DayPass",
            "property": "status",
            "rule": {
                "ruleId": "passes.issue.write.pass.status",
                "ruleVersion": "3",
                "params": {},
                "output": {"kind": "enum", "values": ["active", "expired"]},
                "slice": [],
                "program": {
                    "params": [],
                    "body": {
                        "lets": [{"id": 0, "op": {"kind": "const", "value": {"kind": "enum", "value": "active"}}, "ty": {"kind": "enum", "values": ["active"]}}],
                        "result": 0
                    }
                }
            }
        })];
        if let Some(write) = valid_through_write {
            issue_writes.push(write);
        }
        let mut issue_action = json!({
            "access": "passes.ops",
            "contract": {
                "actionId": "passes.issue",
                "actionVersion": "2",
                "bindings": [{"mode": "produce", "name": "pass", "objectType": "passes.DayPass"}]
            },
            "inputSchema": {"valid_through": {"kind": "date"}},
            "scope": ["org", "environment"],
            "slice": [],
            "timers": [timer],
            "writes": issue_writes
        });
        if let Some(tz) = domain_tz {
            issue_action
                .as_object_mut()
                .unwrap()
                .insert("timezone".to_owned(), json!(tz));
        }
        json!({
            "artifactId": "passes.issue.action",
            "dependencies": [],
            "irVersion": "0.1",
            "kind": "action",
            "lifecycle": "draft",
            "name": "issue",
            "namespace": "passes",
            "payload": {
                "actionId": "passes.issue",
                "idempotent": false,
                "ledgered": true,
                "inputSchema": {"type": "object", "properties": {}, "additionalProperties": false},
                "outputSchema": {"type": "object", "properties": {}, "additionalProperties": false},
                "scopeRequired": ["orgId", "environmentId"],
                "extensions": {
                    "norn.v2/1.0.0": {
                        "action": issue_action
                    }
                }
            },
            "provenance": {"source": "authoring_sdk"},
            "scope": {"environmentId": "dev", "orgId": "org_demo"},
            "version": "1.0.0"
        })
    }

    fn base_artifacts(
        timer: &Value,
        valid_through_write: Option<Value>,
        domain_tz: Option<&str>,
    ) -> Vec<ArtifactEnvelope> {
        let docs = Value::Array(vec![
            day_pass_entity(),
            expire_action_artifact(),
            issue_action_artifact(timer, valid_through_write, domain_tz),
        ]);
        serde_json::from_value(docs).unwrap()
    }

    fn param_date_write() -> Value {
        json!({
            "binding": "pass",
            "objectType": "passes.DayPass",
            "property": "valid_through",
            "rule": {
                "ruleId": "passes.issue.write.pass.valid_through",
                "ruleVersion": "3",
                "params": {"valid_through": {"kind": "date"}},
                "output": {"kind": "date"},
                "slice": [],
                "program": {
                    "params": [{"name": "valid_through", "ty": {"kind": "date"}}],
                    "body": {
                        "lets": [{"id": 0, "op": {"kind": "param", "param": 0}, "ty": {"kind": "date"}}],
                        "result": 0
                    }
                }
            }
        })
    }

    fn const_date_write(date: &str) -> Value {
        json!({
            "binding": "pass",
            "objectType": "passes.DayPass",
            "property": "valid_through",
            "rule": {
                "ruleId": "passes.issue.write.pass.valid_through",
                "ruleVersion": "3",
                "params": {},
                "output": {"kind": "date"},
                "slice": [],
                "program": {
                    "params": [],
                    "body": {
                        "lets": [{"id": 0, "op": {"kind": "const", "value": {"kind": "date", "value": date}}, "ty": {"kind": "date"}}],
                        "result": 0
                    }
                }
            }
        })
    }

    fn rejected_timer_cases() -> [(&'static str, Value, Option<Value>); 10] {
        [
            (
                "ambiguous",
                json!({"id": "t", "after": "PT1H", "at": {"kind": "nextLocalDayStart", "binding": "pass", "property": "valid_through"}, "action": "passes.expire"}),
                Some(param_date_write()),
            ),
            (
                "missing",
                json!({"id": "t", "action": "passes.expire"}),
                Some(param_date_write()),
            ),
            (
                "unknown_tz",
                json!({"id": "t", "at": {"kind": "nextLocalDayStart", "binding": "pass", "property": "valid_through", "timezone": "Mars/Olympus"}, "action": "passes.expire"}),
                Some(param_date_write()),
            ),
            (
                "factory_tz",
                json!({"id": "t", "at": {"kind": "nextLocalDayStart", "binding": "pass", "property": "valid_through", "timezone": "Factory"}, "action": "passes.expire"}),
                Some(param_date_write()),
            ),
            (
                "non_date_prop",
                json!({"id": "t", "at": {"kind": "nextLocalDayStart", "binding": "pass", "property": "note"}, "action": "passes.expire"}),
                Some(param_date_write()),
            ),
            (
                "unwritten_produced",
                json!({"id": "t", "at": {"kind": "nextLocalDayStart", "binding": "pass", "property": "valid_through"}, "action": "passes.expire"}),
                None,
            ),
            (
                "date_overflow",
                json!({"id": "t", "at": {"kind": "nextLocalDayStart", "binding": "pass", "property": "valid_through"}, "action": "passes.expire"}),
                Some(const_date_write("9999-12-31")),
            ),
            (
                "date_underflow",
                json!({"id": "t", "at": {"kind": "nextLocalDayStart", "binding": "pass", "property": "valid_through"}, "action": "passes.expire"}),
                Some(const_date_write("1969-12-30")),
            ),
            (
                "duration_overflow",
                json!({"id": "t", "after": "P999999999999999D", "action": "passes.expire"}),
                Some(param_date_write()),
            ),
            (
                "calendar_month_duration",
                json!({"id": "t", "after": "P1M", "action": "passes.expire"}),
                Some(param_date_write()),
            ),
        ]
    }

    #[test]
    fn admits_valid_day_boundary_and_fixed_delay_timers_and_rejects_invalid_declarations() {
        let valid = base_artifacts(
            &json!({
                "id": "day_end",
                "at": {
                    "kind": "nextLocalDayStart",
                    "binding": "pass",
                    "property": "valid_through",
                    "timezone": "America/New_York"
                },
                "action": "passes.expire"
            }),
            Some(param_date_write()),
            Some("UTC"),
        );
        let diags = crate::v2_ext::check(&valid, &[]);
        assert!(diags.is_empty(), "valid timer failed check: {diags:?}");

        let fixed = base_artifacts(
            &json!({"id": "delay", "after": "PT1H", "action": "passes.expire"}),
            Some(param_date_write()),
            None,
        );
        let diags = crate::v2_ext::check(&fixed, &[]);
        assert!(diags.is_empty(), "fixed timer failed check: {diags:?}");

        for (name, timer, write) in rejected_timer_cases() {
            let arts = base_artifacts(&timer, write, Some("America/New_York"));
            let diags = crate::v2_ext::check(&arts, &[]);
            assert!(
                diags
                    .iter()
                    .any(|d| d.code.as_str() == super::codes::CORE_ADMIT),
                "case {name} expected v2.core.admit diagnostic, got: {diags:?}"
            );
        }
    }

    fn check_timer_with_expire_mutation(
        mutate_expire: impl FnOnce(&mut Value),
    ) -> Vec<crate::Diagnostic> {
        let day_timer = json!({
            "id": "day_end",
            "at": {"kind": "nextLocalDayStart", "binding": "pass", "property": "valid_through"},
            "action": "passes.expire"
        });
        let mut expire = expire_action_artifact();
        mutate_expire(&mut expire);
        let docs = Value::Array(vec![
            day_pass_entity(),
            expire,
            issue_action_artifact(&day_timer, Some(param_date_write()), Some("UTC")),
        ]);
        let arts: Vec<ArtifactEnvelope> = serde_json::from_value(docs).unwrap();
        crate::v2_ext::check(&arts, &[])
    }

    #[test]
    fn a_timer_is_refused_exactly_when_its_deadline_reads_a_marked_date() {
        let object = "/payload/extensions/norn.v2~11.0.0/object";
        let date = "/payload/extensions/norn.v2~11.0.0/object/properties/valid_through";
        let note = "/payload/extensions/norn.v2~11.0.0/object/properties/note";
        crate::hegel(64, |tc| {
            let [dated, on_type, on_date, on_note] =
                std::array::from_fn(|_| tc.draw(norn_testkit::hegel::generators::booleans()));
            let timer = if dated {
                json!({
                    "id": "day_end",
                    "at": {"kind": "nextLocalDayStart", "binding": "pass", "property": "valid_through"},
                    "action": "passes.expire"
                })
            } else {
                json!({"id": "day_end", "after": "PT1H", "action": "passes.expire"})
            };
            let mut entity = day_pass_entity();
            for (marked, target) in [(on_type, object), (on_date, date), (on_note, note)] {
                if marked {
                    entity
                        .pointer_mut(target)
                        .unwrap()
                        .as_object_mut()
                        .unwrap()
                        .insert("markings".to_owned(), json!(["passes.internal"]));
                }
            }
            let mut catalog = day_pass_entity();
            catalog.as_object_mut().unwrap().extend([
                ("artifactId".to_owned(), json!("passes.markings.entity")),
                ("name".to_owned(), json!("markings")),
                (
                    "payload".to_owned(),
                    json!({
                        "entityVersion": "2.0",
                        "markings": [{
                            "id": "passes.internal",
                            "label": "Internal",
                            "severity": "high",
                            "category": "confidential",
                            "mask": {"kind": "redacted"}
                        }]
                    }),
                ),
            ]);
            let docs = Value::Array(vec![
                catalog,
                entity,
                expire_action_artifact(),
                issue_action_artifact(&timer, Some(param_date_write()), Some("UTC")),
            ]);
            let arts: Vec<ArtifactEnvelope> = serde_json::from_value(docs).unwrap();
            let diags = crate::v2_ext::check(&arts, &[]);
            assert_eq!(
                diags
                    .iter()
                    .any(|d| d.code.as_str() == super::codes::IFC_FLOW
                        && d.message.contains("derives its deadline")),
                dated && (on_type || on_date),
                "{timer} type {on_type} date {on_date} note {on_note}: {diags:?}"
            );
        });
    }

    #[test]
    fn rejects_timer_targets_requiring_unsupplied_inputs_or_unlinked_bindings() {
        let required_input = check_timer_with_expire_mutation(|expire| {
            expire
                .pointer_mut("/payload/extensions/norn.v2~11.0.0/action")
                .unwrap()
                .as_object_mut()
                .unwrap()
                .insert(
                    "inputSchema".to_owned(),
                    json!({"notify": {"kind": "bool"}}),
                );
        });
        assert!(
            required_input
                .iter()
                .any(|d| d.code.as_str() == super::codes::CORE_ADMIT
                    && d.message.contains("requires input")),
            "expected required input refusal, got: {required_input:?}"
        );

        let extra_binding = check_timer_with_expire_mutation(|expire| {
            expire
                .pointer_mut("/payload/extensions/norn.v2~11.0.0/action/contract/bindings")
                .unwrap()
                .as_array_mut()
                .unwrap()
                .push(json!({"mode": "pin", "name": "extra", "objectType": "passes.DayPass"}));
        });
        assert!(
            extra_binding
                .iter()
                .any(|d| d.code.as_str() == super::codes::CORE_ADMIT
                    && d.message.contains("requires binding")),
            "expected extra binding refusal, got: {extra_binding:?}"
        );
    }

    #[test]
    fn rejects_review_mapped_timer_targets() {
        let diags = check_timer_with_expire_mutation(|expire| {
            expire
                .pointer_mut("/payload/extensions/norn.v2~11.0.0/action")
                .unwrap()
                .as_object_mut()
                .unwrap()
                .insert("review".to_owned(), json!({}));
        });
        assert!(
            diags.iter().any(
                |diagnostic| diagnostic.code.as_str() == super::codes::CORE_ADMIT
                    && diagnostic
                        .message
                        .contains("cannot target review-mapped action")
            ),
            "expected review timer target refusal, got: {diags:?}"
        );
    }

    #[test]
    fn admits_timer_targets_with_optional_inputs_or_link_derived_bindings() {
        let optional_input = check_timer_with_expire_mutation(|expire| {
            expire
                .pointer_mut("/payload/extensions/norn.v2~11.0.0/action")
                .unwrap()
                .as_object_mut()
                .unwrap()
                .insert(
                    "inputSchema".to_owned(),
                    json!({"note": {"kind": "option", "inner": {"kind": "text", "maxBytes": 32}}}),
                );
        });
        assert!(
            optional_input.is_empty(),
            "optional input should be admitted, got: {optional_input:?}"
        );

        let linked_binding = check_timer_with_expire_mutation(|expire| {
            expire
                .pointer_mut("/payload/extensions/norn.v2~11.0.0/action/contract/bindings")
                .unwrap()
                .as_array_mut()
                .unwrap()
                .push(json!({"mode": "pin", "name": "parent", "objectType": "passes.DayPass"}));
            expire
                .pointer_mut("/payload/extensions/norn.v2~11.0.0/action/slice")
                .unwrap()
                .as_array_mut()
                .unwrap()
                .push(json!({
                    "key": {"link": {"from": "pass", "link": "parent"}},
                    "name": "parent",
                    "objectType": "passes.DayPass"
                }));
        });
        assert!(
            linked_binding.is_empty(),
            "link-derived target binding should be admitted, got: {linked_binding:?}"
        );
    }

    #[test]
    fn rejects_inherited_enclosing_overflow_date_returned_from_if_branches() {
        let write = json!({
            "binding": "pass",
            "objectType": "passes.DayPass",
            "property": "valid_through",
            "rule": {
                "ruleId": "passes.issue.write.pass.valid_through",
                "ruleVersion": "3",
                "params": {},
                "output": {"kind": "date"},
                "slice": [],
                "program": {
                    "params": [],
                    "body": {
                        "lets": [
                            {"id": 0, "op": {"kind": "const", "value": {"kind": "date", "value": "9999-12-31"}}, "ty": {"kind": "date"}},
                            {"id": 1, "op": {"kind": "const", "value": {"kind": "bool", "value": true}}, "ty": {"kind": "bool"}},
                            {"id": 2, "op": {"kind": "if", "cond": 1, "then": {"lets": [], "result": 0}, "otherwise": {"lets": [], "result": 0}}, "ty": {"kind": "date"}}
                        ],
                        "result": 2
                    }
                }
            }
        });
        let timer = json!({
            "id": "day_end",
            "at": {"kind": "nextLocalDayStart", "binding": "pass", "property": "valid_through"},
            "action": "passes.expire"
        });
        let arts = base_artifacts(&timer, Some(write), Some("UTC"));
        let diags = crate::v2_ext::check(&arts, &[]);
        assert!(
            diags
                .iter()
                .any(|d| d.code.as_str() == super::codes::CORE_ADMIT
                    && d.message.contains("9999-12-31")),
            "expected inherited overflow date rejection, got: {diags:?}"
        );
    }
}
