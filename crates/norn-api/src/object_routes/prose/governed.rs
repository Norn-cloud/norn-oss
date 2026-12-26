use std::collections::{BTreeMap, BTreeSet};

use http::StatusCode;
use norn_cell::{HostReader, MAIN_WORLD, ObjectRecord, engine::SqlEngine};
use norn_ir::RuntimeValue;
use norn_kernel::edit_core::{EditError, MAX_TEXT_OPS, TextEdit, TextOp, rebase};

use super::{Caller, ProseAt, ProseChange, ProseEdited, ProseText};
use crate::actions::v2::native::prose::{Ground, ProseEdit, admits, editor, written};
use crate::authz::ReadCapability;
use crate::host::DevHost;
use crate::object_routes::lineage::{revealed_markings, withheld_fields};
use crate::object_routes::{
    get_queried_object, locked, not_found, permitted, row_readable, snapshot_moved,
};
use crate::refusal::{Refusal, RefusalExtra};

const REBASE_WINDOW: u64 = 128;
const ATTEMPTS: usize = 8;

type Pin = Option<(u64, Option<(u64, u64)>)>;

struct Opened {
    edit: ProseEdit,
    version: u64,
    text: String,
}

impl Opened {
    fn admitted<E: SqlEngine>(
        &self,
        host: &DevHost<E>,
        actor: Option<&str>,
        id: &str,
        now_ms: u64,
    ) -> Result<(), Refusal> {
        let other = if self.text.is_empty() { "a" } else { "" };
        admits(host, actor, &self.edit, id, other, now_ms)
    }
}

fn stated(values: &BTreeMap<String, RuntimeValue>, field: &str) -> Option<String> {
    match values.get(field) {
        None | Some(RuntimeValue::Null) => Some(String::new()),
        Some(value) => value.as_str().map(str::to_owned),
    }
}

fn unmarked<E: SqlEngine>(
    reader: &HostReader<'_, E>,
    at: ProseAt<'_>,
    version: Option<u64>,
) -> bool {
    reader
        .field_and_occurrence_markings(MAIN_WORLD, at.object_type, at.id, version)
        .ok()
        .flatten()
        .is_some_and(|(fields, occurrence)| {
            occurrence.is_empty() && fields.get(at.field).is_some_and(Vec::is_empty)
        })
}

fn open<E: SqlEngine>(
    host: &DevHost<E>,
    caller: &Caller<'_>,
    at: ProseAt<'_>,
    start: &mut Pin,
) -> Result<Opened, Refusal> {
    let (scope, actor, access) = (caller.scope, caller.actor, caller.access);
    locked(host, access, start, |_reader| Ok(()))?;
    let shown = get_queried_object(host, scope, actor, at.object_type, at.id, access)?;
    let row = shown.as_inner();
    let open = row.object_type == at.object_type
        && !row.withheld
        && !row.withheld_properties.iter().any(|name| name == at.field)
        && !row.masked.contains_key(at.field)
        && locked(host, access, start, |reader| Ok(unmarked(reader, at, None)))?;
    let text = row
        .values
        .as_ref()
        .filter(|_values| open)
        .and_then(|values| stated(values, at.field));
    let (Some(version), Some(text)) = (row.version, text) else {
        return Err(not_found());
    };
    let edit = editor(host, at.object_type, at.field)?.ok_or_else(not_found)?;
    Ok(Opened {
        edit,
        version,
        text,
    })
}

fn settled<T>(mut attempt: impl FnMut() -> Result<T, Refusal>) -> Result<T, Refusal> {
    let moved = snapshot_moved().code;
    let mut result = attempt();
    for _ in 1..ATTEMPTS {
        if !matches!(&result, Err(refusal) if refusal.code == moved) {
            break;
        }
        result = attempt();
    }
    result
}

pub(super) fn read<E: SqlEngine>(
    host: &DevHost<E>,
    caller: &Caller<'_>,
    at: ProseAt<'_>,
    now_ms: u64,
) -> Result<ProseText, Refusal> {
    let opened = settled(|| open(host, caller, at, &mut None))?;
    let can_edit = opened.admitted(host, caller.actor, at.id, now_ms).is_ok();
    Ok(ProseText {
        text: opened.text,
        version: opened.version,
        max_bytes: opened.edit.max_bytes,
        prose: true,
        can_edit,
    })
}

fn stale(current_version: u64) -> Refusal {
    let mut refusal = Refusal::new(
        StatusCode::CONFLICT,
        "prose.base_stale",
        "the text cannot be edited against this version",
        "read the text again and make the edit against its current version",
    );
    refusal.retryable = true;
    refusal.extra = Some(Box::new(RefusalExtra {
        current_version: Some(current_version),
        ..RefusalExtra::default()
    }));
    refusal
}

fn unusable(error: EditError) -> Refusal {
    match error {
        EditError::TooManyOps => {
            Refusal::invalid(format!("an edit holds at most {MAX_TEXT_OPS} splices"))
        }
        EditError::Unordered => {
            Refusal::invalid("splices are in ascending order and do not overlap")
        }
        EditError::OutOfBounds => {
            Refusal::invalid("a splice reaches past the end of the text at baseVersion")
        }
        EditError::TooLong { max_bytes } => Refusal::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            "prose.too_long",
            "the edited text is too long",
            format!("this field holds at most {max_bytes} UTF-8 bytes"),
        ),
    }
}

fn asked(change: &ProseChange) -> Result<TextEdit, Refusal> {
    if change.reason.is_some() {
        return Err(Refusal::invalid(
            "a generated edit action records no reason; send the edit without one",
        ));
    }
    if change.ops.is_empty() {
        return Err(Refusal::invalid("an edit holds at least one splice"));
    }
    let ops = change
        .ops
        .iter()
        .map(|op| TextOp {
            pos: op.pos,
            delete: op.delete,
            insert: op.insert.clone(),
        })
        .collect();
    TextEdit::new(ops).map_err(unusable)
}

fn past<E: SqlEngine>(
    reader: &HostReader<'_, E>,
    at: ProseAt<'_>,
    (version, current): (u64, u64),
    revealed: &BTreeSet<String>,
) -> Option<ObjectRecord> {
    let held = (version != current).then_some(version);
    let row = reader
        .object_at_version(MAIN_WORLD, at.object_type, at.id, version)
        .ok()?
        .filter(|row| {
            row.object_type == at.object_type && row.id == at.id && row.version == version
        })?;
    let shown = withheld_fields(reader, &row, held, revealed)
        .ok()
        .flatten()
        .is_some_and(|withheld| !withheld.contains(at.field));
    (shown && unmarked(reader, at, held)).then_some(row)
}

fn attempt<E: SqlEngine>(
    host: &DevHost<E>,
    caller: &Caller<'_>,
    at: ProseAt<'_>,
    (change, edit): (&ProseChange, &TextEdit),
    now_ms: u64,
) -> Result<ProseEdited, Refusal> {
    let mut start = None;
    let opened = open(host, caller, at, &mut start)?;
    if let Err(refusal) = opened.admitted(host, caller.actor, at.id, now_ms)
        && refusal.status == StatusCode::FORBIDDEN.as_u16()
    {
        return Err(refusal);
    }
    let actor = caller.actor.unwrap_or_default();
    let key = change.idempotency_key.as_str();
    let (base, access) = (change.base_version, caller.access);
    let (earlier, last, rows) = locked(host, access, &mut start, |reader| {
        let earlier = written(reader, actor, &opened.edit, at.id, key)?;
        let last = earlier.map_or(opened.version, |version| version.saturating_sub(1));
        let revealed = revealed_markings(host, actor, &host.marking_catalog(reader)?);
        let rows = (base..=last.min(base.saturating_add(REBASE_WINDOW)))
            .map(|version| past(reader, at, (version, opened.version), &revealed))
            .collect::<Option<Vec<_>>>();
        Ok((earlier, last, rows))
    })?;
    let texts = rows
        .filter(|rows| {
            u64::try_from(rows.len())
                .is_ok_and(|seen| crate::prose_guard::covered(base, last, REBASE_WINDOW, seen))
        })
        .filter(|rows| {
            rows.iter().all(|row| {
                row_readable(host, access, actor, row)
                    && permitted(host, access, actor, row, ReadCapability::Sources)
            })
        })
        .and_then(|rows| {
            rows.iter()
                .map(|row| stated(&row.values, at.field))
                .collect::<Option<Vec<_>>>()
        })
        .ok_or_else(|| stale(opened.version))?;
    let [seen, later @ ..] = texts.as_slice() else {
        return Err(stale(opened.version));
    };
    let max_bytes = opened.edit.max_bytes;
    let text = rebase(edit.clone(), seen, later, max_bytes)
        .map_err(unusable)?
        .ok_or_else(|| stale(opened.version))?;
    let ground = Ground {
        last,
        earlier,
        expected: start.filter(|_pin| earlier.is_none()),
    };
    let receipt = crate::actions::v2::native::prose::commit(
        host,
        caller.actor,
        &opened.edit,
        at.id,
        (&text, key),
        now_ms,
        &ground,
    )?;
    Ok(ProseEdited {
        text,
        version: receipt.version,
        rebased: base != last,
        receipt,
    })
}

pub(super) fn write<E: SqlEngine>(
    host: &DevHost<E>,
    caller: &Caller<'_>,
    at: ProseAt<'_>,
    change: &ProseChange,
    now_ms: u64,
) -> Result<ProseEdited, Refusal> {
    let edit = asked(change)?;
    settled(|| attempt(host, caller, at, (change, &edit), now_ms))
}
