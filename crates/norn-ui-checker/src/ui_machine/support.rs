//! Outcome helpers, field/call validation, and ZEN expression typing for `ui_machine`.

use std::collections::{BTreeMap, BTreeSet};

use norn_expr::{EnvOptions, Type, ZenTypeEnv};
use norn_ir::v2::core::CoreProgram;
use norn_ir::{
    JsonValue, RuntimeValue, WidgetCallOutcome, WidgetMachine, WidgetMachineCall,
    WidgetMachineEffect, WidgetMachineEvent, WidgetMachineEventSource, WidgetMachineField,
    WidgetMachineTransition, WidgetRefusalCategory, WidgetUx, WidgetValueType,
};

use super::{
    DUPLICATE_ID, Env, Finding, INVALID_EXPRESSION, INVALID_FIELD, OutcomeValue, UNKNOWN_REFERENCE,
};

const REFUSAL_CATEGORIES: [WidgetRefusalCategory; 7] = [
    WidgetRefusalCategory::Visibility,
    WidgetRefusalCategory::Permission,
    WidgetRefusalCategory::Precondition,
    WidgetRefusalCategory::Conflict,
    WidgetRefusalCategory::Invalid,
    WidgetRefusalCategory::Limit,
    WidgetRefusalCategory::Internal,
];

pub(crate) fn field_type(field: &WidgetMachineField) -> Type {
    crate::widget_ux::value_type(field.value_type, field.required)
}

pub(crate) fn machine_env(env: Env<'_>) -> Result<ZenTypeEnv, String> {
    ZenTypeEnv::input_only_with_records(
        BTreeMap::from([
            ("machine.fields".to_owned(), env.0.clone()),
            ("machine.event".to_owned(), env.1.clone()),
        ]),
        BTreeMap::from([
            (
                "fields".to_owned(),
                Type::Record("machine.fields".to_owned()),
            ),
            ("event".to_owned(), Type::Record("machine.event".to_owned())),
        ]),
        EnvOptions::default(),
    )
    .map_err(|e| format!("{e:?}"))
}

pub(super) fn outcome_name(o: WidgetCallOutcome) -> &'static str {
    match o {
        WidgetCallOutcome::Accepted => "accepted",
        WidgetCallOutcome::Refused => "refused",
        WidgetCallOutcome::PendingApproval => "pending_approval",
        WidgetCallOutcome::AnswerMoved => "answer_moved",
        WidgetCallOutcome::NetworkFailure => "network_failure",
        WidgetCallOutcome::NotServed => "not_served",
        WidgetCallOutcome::Stale => "stale",
        WidgetCallOutcome::SubscriptionRefused => "subscription_refused",
        WidgetCallOutcome::Timeout => "timeout",
        WidgetCallOutcome::Cancelled => "cancelled",
    }
}

pub(super) fn show_outcome((o, cat): OutcomeValue) -> String {
    match cat {
        Some(c) => format!(
            "{}:{}",
            outcome_name(o),
            match c {
                WidgetRefusalCategory::Visibility => "visibility",
                WidgetRefusalCategory::Permission => "permission",
                WidgetRefusalCategory::Precondition => "precondition",
                WidgetRefusalCategory::Conflict => "conflict",
                WidgetRefusalCategory::Invalid => "invalid",
                WidgetRefusalCategory::Limit => "limit",
                WidgetRefusalCategory::Internal => "internal",
            }
        ),
        None => outcome_name(o).to_owned(),
    }
}

pub(super) const fn is_failure(o: WidgetCallOutcome) -> bool {
    matches!(
        o,
        WidgetCallOutcome::Refused
            | WidgetCallOutcome::NetworkFailure
            | WidgetCallOutcome::NotServed
            | WidgetCallOutcome::Timeout
            | WidgetCallOutcome::SubscriptionRefused
    )
}

pub(super) fn matched_outcomes(
    o: WidgetCallOutcome,
    cat: Option<WidgetRefusalCategory>,
) -> Vec<OutcomeValue> {
    match (o, cat) {
        (WidgetCallOutcome::Refused, None) => REFUSAL_CATEGORIES
            .iter()
            .map(|c| (WidgetCallOutcome::Refused, Some(*c)))
            .collect(),
        (o, c) => vec![(o, c.filter(|_| o == WidgetCallOutcome::Refused))],
    }
}

pub(super) fn subscribed(machine: &WidgetMachine, call: &WidgetMachineCall) -> bool {
    let WidgetMachineCall::Read { binding_id } = call else {
        return false;
    };
    machine.events.iter().any(|e| {
        matches!(
            &e.source,
            WidgetMachineEventSource::Subscription { binding_id: r } if r == binding_id
        )
    })
}

pub(super) fn is_outcome_possible(
    machine: &WidgetMachine,
    call: &WidgetMachineCall,
    (o, _): OutcomeValue,
) -> bool {
    match o {
        WidgetCallOutcome::Accepted
        | WidgetCallOutcome::Refused
        | WidgetCallOutcome::NetworkFailure
        | WidgetCallOutcome::NotServed
        | WidgetCallOutcome::Timeout
        | WidgetCallOutcome::Cancelled => true,
        WidgetCallOutcome::PendingApproval => {
            matches!(
                call,
                WidgetMachineCall::Action { .. } | WidgetMachineCall::Operation { .. }
            )
        }
        WidgetCallOutcome::AnswerMoved => matches!(call, WidgetMachineCall::Read { .. }),
        WidgetCallOutcome::Stale | WidgetCallOutcome::SubscriptionRefused => {
            matches!(call, WidgetMachineCall::Read { .. }) && subscribed(machine, call)
        }
    }
}

fn event_payload(event: &WidgetMachineEvent) -> BTreeMap<String, Type> {
    if let WidgetMachineEventSource::Outcome { outcome, .. } = &event.source {
        return match outcome {
            WidgetCallOutcome::Refused => BTreeMap::from([
                ("code".to_owned(), Type::text()),
                ("retryable".to_owned(), Type::Bool),
            ]),
            WidgetCallOutcome::SubscriptionRefused | WidgetCallOutcome::AnswerMoved => {
                BTreeMap::from([("code".to_owned(), Type::text())])
            }
            WidgetCallOutcome::PendingApproval => {
                BTreeMap::from([("decisionId".to_owned(), Type::text())])
            }
            WidgetCallOutcome::Accepted
            | WidgetCallOutcome::NetworkFailure
            | WidgetCallOutcome::NotServed
            | WidgetCallOutcome::Stale
            | WidgetCallOutcome::Timeout
            | WidgetCallOutcome::Cancelled => BTreeMap::new(),
        };
    }
    event
        .payload
        .iter()
        .map(|m| (m.field_id.clone(), field_type(m)))
        .collect()
}

fn initial_fits(val: &JsonValue, vt: WidgetValueType, req: bool) -> bool {
    match (val, vt) {
        (JsonValue::Null, _) => !req,
        (_, WidgetValueType::Json)
        | (JsonValue::Bool(_), WidgetValueType::Boolean)
        | (JsonValue::Number(_), WidgetValueType::Number)
        | (
            JsonValue::String(_),
            WidgetValueType::Text
            | WidgetValueType::Date
            | WidgetValueType::Timestamp
            | WidgetValueType::Duration,
        ) => true,
        (JsonValue::Number(_), WidgetValueType::Integer) => {
            matches!(RuntimeValue::from_ir(val), Ok(RuntimeValue::Number(n)) if n.is_integer())
        }
        _ => false,
    }
}

pub(super) fn check_unique<'i>(
    ids: impl IntoIterator<Item = &'i str>,
    base: &str,
    list: &str,
    member: &str,
    findings: &mut Vec<Finding>,
) {
    let mut seen = BTreeSet::new();
    for (i, id) in ids.into_iter().enumerate() {
        if !seen.insert(id) {
            findings.push((
                DUPLICATE_ID,
                format!("{base}/{list}/{i}/{member}"),
                format!("{list} id `{id}` is declared twice"),
            ));
        }
    }
}

pub(super) fn check_call(
    owner: Option<&WidgetUx>,
    call: &WidgetMachineCall,
    pointer: &str,
    findings: &mut Vec<Finding>,
) {
    let known = match call {
        WidgetMachineCall::Action { binding_id } => owner.is_none_or(|ux| {
            ux.action_bindings
                .iter()
                .any(|b| &b.binding_id == binding_id)
        }),
        WidgetMachineCall::Read { binding_id } => owner.is_none_or(|ux| {
            ux.data_bindings.iter().any(|b| &b.binding_id == binding_id)
                || ux.context_reads.iter().any(|r| &r.binding_id == binding_id)
        }),
        WidgetMachineCall::Operation { operation_id } => {
            !operation_id.is_empty()
                && operation_id
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.')
        }
    };
    if !known {
        findings.push((
            UNKNOWN_REFERENCE,
            pointer.to_owned(),
            format!("{call:?} names no declared binding or valid operation id"),
        ));
    }
}

pub(super) fn check_fields(
    fields: &[WidgetMachineField],
    base: &str,
    list: &str,
    payload: bool,
    findings: &mut Vec<Finding>,
) {
    for (i, f) in fields.iter().enumerate() {
        let ptr = format!("{base}/{list}/{i}");
        match (&f.initial, payload) {
            (Some(_), true) => findings.push((
                INVALID_FIELD,
                format!("{ptr}/initial"),
                format!(
                    "payload member `{}` cannot carry an initial value",
                    f.field_id
                ),
            )),
            (None, false) if f.required => findings.push((
                INVALID_FIELD,
                ptr,
                format!("required field `{}` needs an initial value", f.field_id),
            )),
            (Some(v), false) if !initial_fits(v, f.value_type, f.required) => findings.push((
                INVALID_FIELD,
                format!("{ptr}/initial"),
                format!(
                    "initial value of `{}` does not fit its declared type",
                    f.field_id
                ),
            )),
            (Some(_) | None, false) | (None, true) => {}
        }
    }
}

fn check_expr(
    program: &CoreProgram,
    env: &Result<ZenTypeEnv, String>,
    expected: &Type,
    ptr: String,
    findings: &mut Vec<Finding>,
) {
    let env = match env {
        Ok(env) => env,
        Err(e) => {
            findings.push((
                INVALID_EXPRESSION,
                ptr,
                format!("expression environment is invalid: {e}"),
            ));
            return;
        }
    };
    if let Err(errors) = crate::ui_core::check_ui_program(program, env, expected) {
        for e in errors {
            findings.push((
                INVALID_EXPRESSION,
                ptr.clone(),
                format!("expression does not type-check: {e}"),
            ));
        }
    }
}

pub(super) fn check_transition_exprs(
    ux: &WidgetUx,
    binding_owner: Option<&WidgetUx>,
    tr: &WidgetMachineTransition,
    event: Option<&WidgetMachineEvent>,
    field_types: &BTreeMap<String, Type>,
    ptr: &str,
    findings: &mut Vec<Finding>,
) {
    let has = tr.guard.is_some()
        || !tr.assign.is_empty()
        || tr
            .effects
            .iter()
            .any(|e| matches!(e, WidgetMachineEffect::Start { input, .. } if !input.is_empty()));
    let env = has.then(|| machine_env((field_types, &event.map_or_default(event_payload))));
    if let (Some(g), Some(env)) = (&tr.guard, &env) {
        check_expr(g, env, &Type::Bool, format!("{ptr}/guard"), findings);
    }
    for (f, expr) in &tr.assign {
        match field_types.get(f) {
            None => findings.push((
                UNKNOWN_REFERENCE,
                format!("{ptr}/assign/{f}"),
                format!("field `{f}` is not declared"),
            )),
            Some(expected) => {
                if let Some(env) = &env {
                    check_expr(expr, env, expected, format!("{ptr}/assign/{f}"), findings);
                }
            }
        }
    }
    for (i, eff) in tr.effects.iter().enumerate() {
        let at = format!("{ptr}/effects/{i}");
        match eff {
            WidgetMachineEffect::Start { call, input } => {
                check_call(binding_owner, call, &format!("{at}/call"), findings);
                if !input.is_empty() && matches!(call, WidgetMachineCall::Action { .. }) {
                    findings.push((
                        INVALID_EXPRESSION,
                        format!("{at}/input"),
                        "an action binding maps its own inputs; start it without input".to_owned(),
                    ));
                }
                if let Some(env) = &env {
                    for (m, expr) in input {
                        check_expr(expr, env, &Type::Json, format!("{at}/input/{m}"), findings);
                    }
                }
            }
            WidgetMachineEffect::Navigate { item_id } => {
                if !has_nav_item(ux, item_id) {
                    findings.push((
                        UNKNOWN_REFERENCE,
                        format!("{at}/itemId"),
                        format!("navigation item `{item_id}` is not declared"),
                    ));
                }
            }
            WidgetMachineEffect::Cancel => {}
        }
    }
}

fn has_nav_item(ux: &WidgetUx, item_id: &str) -> bool {
    ux.navigation_items
        .iter()
        .any(|item| item.item_id == item_id)
}
