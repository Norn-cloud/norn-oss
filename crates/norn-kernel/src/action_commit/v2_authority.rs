use std::collections::BTreeMap;

use norn_checker::ifc::v2::lattice::LabelCatalog;
use norn_core::{Date, Value};
use norn_ir::v2::claims::BindingMode;
use norn_ir::v2::label::LabelSet;

use super::rules::{ActionDecl, Guard, LinkLog, V2Policy, View};
use super::{ActionCall, ActionRefusal, Bound, Refused, denied, invalid, typed};
use crate::cell_host::{CellHost, FactKey, FactState};
use crate::refusal::RefusalCategory;
use crate::replay_decision::Recorded;

const ACCESS_ENDED: &str = "action.recorded_access_ended";
const ACCESS_ENDED_MESSAGE: &str =
    "This request was already recorded, but you no longer have access to its result.";

pub(super) fn validate<X>(decl: &ActionDecl, has_series: bool) -> Result<(), Refused<X>> {
    let Some(name) = decl.authority.as_deref() else {
        return Ok(());
    };
    let readable = decl
        .contract
        .bindings
        .iter()
        .any(|binding| binding.name == name && binding.mode != BindingMode::Produce);
    if readable && !has_series && decl.confidential_outcome.is_none() && decl.review.is_none() {
        Ok(())
    } else {
        Err(invalid("authority"))
    }
}

pub(super) fn still_holds<H: CellHost + ?Sized>(
    host: &H,
    (decl, guards): (&ActionDecl, &[Guard]),
    (bound, inputs, today): (&[Bound], &BTreeMap<String, Value>, Date),
    (policy, labels, clearance): (&V2Policy, &LabelCatalog, &LabelSet),
) -> Result<(), Refused<H::Error>> {
    let Some(name) = decl.authority.as_deref() else {
        return Ok(());
    };
    let log = LinkLog::default();
    let view = View {
        host,
        policy,
        aliases: bound
            .iter()
            .filter(|row| row.mode != BindingMode::Produce)
            .map(|row| (row.name.as_str(), &row.key))
            .collect(),
        types: bound
            .iter()
            .map(|row| (row.name.as_str(), &row.key.object_type))
            .collect(),
        pending: BTreeMap::new(),
        links: &[],
        log: &log,
        today,
    };
    let mut held = false;
    for (_, rule, _) in guards {
        if !rule.reads.keys().any(|path| path.alias == name) {
            continue;
        }
        let visible = rule.reads.keys().all(|path| {
            view.path_label(labels, path)
                .is_some_and(|label| labels.flows_to(&label, clearance))
        });
        let passes = match view.evaluate(rule, inputs) {
            Ok(value) => value == Value::Bool(false),
            Err(error @ ActionRefusal::Decision(_)) => return Err(error),
            Err(_) => false,
        };
        if !visible || !passes {
            return Err(denied(String::new()));
        }
        held = true;
    }
    if held {
        Ok(())
    } else {
        Err(denied(String::new()))
    }
}

pub(super) fn repeats(state: &FactState, call: &ActionCall<'_>) -> bool {
    match super::super::recorded_call(state) {
        Recorded::Record(record) => record.actor == call.actor && record.input == call.input,
        Recorded::Empty | Recorded::Unreadable => false,
    }
}

pub(super) fn ended<H: CellHost + ?Sized>(
    host: &H,
    decl: &ActionDecl,
    call: &ActionCall<'_>,
    record_key: &FactKey,
    error: Refused<H::Error>,
) -> Refused<H::Error> {
    if decl.authority.is_none()
        || !matches!(
            error,
            ActionRefusal::TargetNotFound | ActionRefusal::PermissionDenied { .. }
        )
    {
        return error;
    }
    let Ok(state) = host.load(record_key) else {
        return error;
    };
    if repeats(&state, call) {
        typed(
            ACCESS_ENDED,
            RefusalCategory::Permission,
            ACCESS_ENDED_MESSAGE,
        )
    } else {
        error
    }
}
