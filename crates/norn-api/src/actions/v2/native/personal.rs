use std::collections::BTreeMap;

use http::StatusCode;
use norn_cell::engine::SqlEngine;
use norn_cell::subject_keys::{SubjectKeyEvent, SubjectKeyMove, SubjectKeyRow, SubjectKeyState};
use norn_cell::{KeyName, KeyOwner};
use norn_ir::RuntimeValue;
use zeroize::Zeroizing;

use crate::host::{ActionCell, DevHost};
use crate::personal::{Ask, Fetched, KEY_NEEDED, Turn, is_direct, turn};
use crate::refusal::Refusal;
use crate::scope::CellScope;

const PENDING: &str = "norn-sealed-1:pending";

fn not_here() -> Refusal {
    Refusal::new(
        StatusCode::FORBIDDEN,
        "personal.not_here",
        "personal text cannot be saved here",
        "a signed-in person saves it in the live cell by calling the action directly",
    )
}

pub(super) enum Inputs {
    Plain,
    Checked(Vec<Input>),
    Sealed(Vec<RuntimeValue>),
}

pub(super) struct Input {
    name: KeyName,
    row: Option<SubjectKeyRow>,
}

struct Given {
    property: String,
    object_type: String,
    record: String,
}

fn given<E: SqlEngine>(
    cell: &ActionCell<E>,
    action: &norn_ir::ActionRoot,
    ids: &BTreeMap<String, String>,
    input: &BTreeMap<String, RuntimeValue>,
) -> Result<Vec<Given>, Refusal> {
    let model = cell.owner().model();
    let mut found = Vec::new();
    for (binding, object_type, property) in crate::actions::timers::written_properties(action) {
        let Some(limit) = model.personal_limit(&object_type, &property) else {
            continue;
        };
        let text = match input.get(&property) {
            None | Some(RuntimeValue::Null) => continue,
            Some(RuntimeValue::String(text)) => text,
            Some(_other) => return Err(Refusal::invalid(format!("{property} is not text"))),
        };
        if u32::try_from(text.len()).map_or(true, |size| size > limit) {
            return Err(Refusal::invalid(format!(
                "{property} is longer than {} bytes",
                limit
            )));
        }
        let record = ids
            .get(&binding)
            .cloned()
            .ok_or_else(|| Refusal::invalid(format!("the id of {binding} is missing")))?;
        found.push(Given {
            property,
            object_type,
            record,
        });
    }
    Ok(found)
}

pub(super) fn inputs<E: SqlEngine>(
    host: &DevHost<E>,
    cell: &ActionCell<E>,
    action: &norn_ir::ActionRoot,
    (ids, input): (
        &BTreeMap<String, String>,
        &mut BTreeMap<String, RuntimeValue>,
    ),
    preview: bool,
) -> Result<Inputs, Refusal> {
    let given = given(cell, action, ids, input)?;
    if given.is_empty() {
        return Ok(Inputs::Plain);
    }
    if !is_direct() || cell.owner().fork_state().map_err(Refusal::host)?.is_some() {
        return Err(not_here());
    }
    let hide = |input: &mut BTreeMap<String, RuntimeValue>| {
        for one in &given {
            input.insert(
                one.property.clone(),
                RuntimeValue::String(PENDING.to_owned()),
            );
        }
    };
    if preview {
        hide(input);
        return Ok(Inputs::Plain);
    }
    let reader = cell.owner().read();
    turn(|turn| {
        let turn = turn.ok_or_else(not_here)?;
        let CellScope {
            org_id,
            environment_id,
        } = host.scope();
        let mut wanted: BTreeMap<String, (Input, &Given)> = BTreeMap::new();
        let mut named = Vec::new();
        for one in &given {
            let name = KeyName::of(&KeyOwner {
                organization: org_id,
                environment: environment_id,
                home: &turn.home,
                object_type: &one.object_type,
                record: &one.record,
            })
            .map_err(Refusal::host)?;
            if !wanted.contains_key(name.as_str()) {
                let row = reader.subject_key(&name).map_err(Refusal::host)?;
                wanted.insert(
                    name.as_str().to_owned(),
                    (
                        Input {
                            name: name.clone(),
                            row,
                        },
                        one,
                    ),
                );
            }
            named.push((one, name));
        }
        let held = |name: &KeyName| {
            let (wanted, _given) = wanted.get(name.as_str())?;
            turn.fetched
                .iter()
                .find(|fetched| fetched.name == *name && fits(fetched, wanted, host.opened()))
        };
        let keys = named
            .iter()
            .map(|(one, name)| Some((*one, held(name)?)))
            .collect::<Option<Vec<_>>>();
        let Some(keys) = keys else {
            hide(input);
            return Ok(Inputs::Checked(
                wanted
                    .into_values()
                    .map(|(wanted, _given)| wanted)
                    .collect(),
            ));
        };
        for (one, fetched) in keys {
            if let Some(RuntimeValue::String(text)) = input.get_mut(&one.property) {
                let plain = Zeroizing::new(std::mem::take(text));
                fetched
                    .key
                    .seal(&fetched.name, &one.property, &plain)
                    .map_err(Refusal::host)?
                    .as_str()
                    .clone_into(text);
            }
        }
        Ok(Inputs::Sealed(
            wanted
                .into_values()
                .filter(|(wanted, _given)| wanted.row.is_none())
                .filter_map(|(wanted, one)| {
                    let wrapped = held_wrapped(turn, &wanted.name)?;
                    Some(
                        SubjectKeyEvent::new(
                            &wanted.name,
                            (&one.object_type, &one.record),
                            SubjectKeyMove::Keep { wrapped },
                        )
                        .written()
                        .map_err(Refusal::host),
                    )
                })
                .collect::<Result<Vec<_>, _>>()?,
        ))
    })
}

fn held_wrapped(turn: &Turn, name: &KeyName) -> Option<String> {
    turn.fetched
        .iter()
        .find(|fetched| fetched.name == *name)
        .map(|fetched| fetched.wrapped.clone())
}

fn fits(fetched: &Fetched, wanted: &Input, opened: u64) -> bool {
    match &wanted.row {
        None => fetched.opened == opened,
        Some(row) => {
            row.state == SubjectKeyState::Active
                && row.wrapped.as_deref() == Some(fetched.wrapped.as_str())
        }
    }
}

pub(super) fn needed<E: SqlEngine>(
    host: &DevHost<E>,
    inputs: Vec<Input>,
    recorded: bool,
    checked: Result<(), Refusal>,
) -> Refusal {
    if let Err(refused) = checked
        && !(recorded && refused.code == "commit.v2.replay_mismatch")
    {
        return refused;
    }
    let mut asks = Vec::with_capacity(inputs.len());
    for Input { name, row } in inputs {
        let state = row.as_ref().map(|row| row.state);
        match state {
            None if recorded => {
                return Refusal::new(
                    StatusCode::CONFLICT,
                    "commit.v2.replay_mismatch",
                    "another call is already committed under this turn",
                    "use a new idempotency key",
                );
            }
            None | Some(SubjectKeyState::Active) => {}
            Some(SubjectKeyState::Suspended { .. }) => {
                return gone(
                    "personal.suspended",
                    "this person's personal text is being erased",
                );
            }
            Some(
                SubjectKeyState::Absent
                | SubjectKeyState::Destroying { .. }
                | SubjectKeyState::Destroyed { .. },
            ) => {
                return gone(
                    "personal.destroyed",
                    "this person's personal text was erased",
                );
            }
        }
        asks.push(Ask {
            name,
            wrapped: row.and_then(|row| row.wrapped),
            opened: host.opened(),
        });
    }
    turn(|turn| {
        if let Some(turn) = turn {
            turn.asks = asks;
        }
    });
    let mut refusal = Refusal::new(
        StatusCode::SERVICE_UNAVAILABLE,
        KEY_NEEDED,
        "the key for this person's text was not ready",
        "send the same call again",
    );
    refusal.retryable = true;
    refusal
}

fn gone(code: &str, message: &str) -> Refusal {
    Refusal::new(
        StatusCode::CONFLICT,
        code,
        message,
        "new personal text cannot be saved on this record; its other fields still can",
    )
}
