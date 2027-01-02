use norn_ir::RuntimeValue;
use norn_kernel::{CommitError, FactMutation};
use serde::{Deserialize, Serialize};

use crate::engine::{SqlEngine, params};
use crate::error::CellError;
use crate::host::to_runtime;
use crate::personal_core::{Change, admits};
use crate::personal_seal::{KeyName, Sealed};
use crate::read::HostReader;
use crate::store::{CommitOutcome, HostStore, MAIN_WORLD};
use crate::subject_key_core::{KeyMove, KeyState, erased, moved};
use crate::system::META;

#[doc = "`pub const KEY_MOVED: &str`"]
pub const KEY_MOVED: &str = "personal.key_moved";
#[doc = "`pub const NOT_SEALED: &str`"]
pub const NOT_SEALED: &str = "personal.not_sealed";

const EVENT: &str = "norn.personal.key/v1";
const ROW: &str = "personal:";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "state",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum SubjectKeyState {
    Absent,
    Active,
    Suspended { until: u64 },
    Destroying { recoverable_until: u64 },
    Destroyed { recoverable_until: u64 },
}

impl SubjectKeyState {
    const fn core(self) -> KeyState {
        match self {
            Self::Absent => KeyState::Absent,
            Self::Active => KeyState::Active,
            Self::Suspended { until } => KeyState::Suspended { until },
            Self::Destroying { recoverable_until } => KeyState::Destroying { recoverable_until },
            Self::Destroyed { recoverable_until } => KeyState::Destroyed { recoverable_until },
        }
    }

    const fn of(state: KeyState) -> Self {
        match state {
            KeyState::Absent => Self::Absent,
            KeyState::Active => Self::Active,
            KeyState::Suspended { until } => Self::Suspended { until },
            KeyState::Destroying { recoverable_until } => Self::Destroying { recoverable_until },
            KeyState::Destroyed { recoverable_until } => Self::Destroyed { recoverable_until },
        }
    }

    #[must_use]
    #[doc = "`pub const fn is_erased(self, checked: bool, now: u64) -> bool`"]
    pub const fn is_erased(self, checked: bool, now: u64) -> bool {
        erased(self.core(), checked, now)
    }

    #[must_use]
    #[doc = "`pub fn after(self, by: &SubjectKeyMove) -> Option<Self>`"]
    pub fn after(self, by: &SubjectKeyMove) -> Option<Self> {
        moved(self.core(), by.core()).map(Self::of)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "move",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum SubjectKeyMove {
    Keep { wrapped: String },
    Suspend { now: u64, until: u64 },
    Cancel { now: u64 },
    Begin { now: u64 },
    Deleted { at: u64, backups_kept: u64 },
    Back,
}

impl SubjectKeyMove {
    const fn core(&self) -> KeyMove {
        match *self {
            Self::Keep { .. } => KeyMove::Keep,
            Self::Suspend { now, until } => KeyMove::Suspend { now, until },
            Self::Cancel { now } => KeyMove::Cancel { now },
            Self::Begin { now } => KeyMove::Begin { now },
            Self::Deleted { at, backups_kept } => KeyMove::Deleted { at, backups_kept },
            Self::Back => KeyMove::Back,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SubjectKeyRow {
    pub object_type: String,
    pub record: String,
    pub state: SubjectKeyState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wrapped: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubjectKeyEvent {
    #[serde(rename = "type")]
    kind: String,
    name: String,
    object_type: String,
    record: String,
    by: SubjectKeyMove,
}

impl SubjectKeyEvent {
    #[must_use]
    pub fn new(name: &KeyName, (object_type, record): (&str, &str), by: SubjectKeyMove) -> Self {
        Self {
            kind: EVENT.to_owned(),
            name: name.as_str().to_owned(),
            object_type: object_type.to_owned(),
            record: record.to_owned(),
            by,
        }
    }

    #[doc = "`pub fn written(&self) -> Result<RuntimeValue, CellError>`\n\n# Errors\n\n`Result<RuntimeValue, CellError>`"]
    pub fn written(&self) -> Result<RuntimeValue, CellError> {
        to_runtime(self)
    }

    fn read(event: &RuntimeValue) -> Result<Option<Self>, CellError> {
        if !is_key_event(event) {
            return Ok(None);
        }
        norn_ir::runtime::decode(event)
            .map(Some)
            .map_err(CellError::Encoding)
    }

    fn lands_on(&self, held: Option<SubjectKeyRow>) -> Result<SubjectKeyRow, CellError> {
        let refused = || CellError::ComputeRefused(KEY_MOVED);
        KeyName::stored(&self.name).ok_or_else(refused)?;
        let held = held.unwrap_or_else(|| SubjectKeyRow {
            object_type: self.object_type.clone(),
            record: self.record.clone(),
            state: SubjectKeyState::Absent,
            wrapped: None,
        });
        if held.object_type != self.object_type || held.record != self.record {
            return Err(refused());
        }
        let state = held.state.after(&self.by).ok_or_else(refused)?;
        let wrapped = match &self.by {
            SubjectKeyMove::Keep { wrapped } => Some(wrapped.clone()),
            SubjectKeyMove::Suspend { .. }
            | SubjectKeyMove::Cancel { .. }
            | SubjectKeyMove::Begin { .. }
            | SubjectKeyMove::Deleted { .. }
            | SubjectKeyMove::Back => held.wrapped.clone(),
        };
        Ok(SubjectKeyRow {
            state,
            wrapped,
            ..held
        })
    }
}

pub(crate) fn is_key_event(event: &RuntimeValue) -> bool {
    event.get("type").and_then(RuntimeValue::as_str) == Some(EVENT)
}

fn decoded(text: &str) -> Result<SubjectKeyRow, CellError> {
    serde_json::from_str(text).map_err(|error| CellError::Encoding(error.to_string()))
}

impl<E: SqlEngine> HostReader<'_, E> {
    #[doc = "`pub fn subject_key(&self, name: &KeyName) -> Result<Option<SubjectKeyRow>, CellError>`\n\n# Errors\n\n`Result<Option<SubjectKeyRow>, CellError>`"]
    pub fn subject_key(&self, name: &KeyName) -> Result<Option<SubjectKeyRow>, CellError> {
        read_row(self.conn, name.as_str())
    }

    #[doc = "`pub fn subject_keys(&self, after: Option<&KeyName>, limit: u32) -> Result<Vec<(KeyName, SubjectKeyRow)>, CellError>`\n\n# Errors\n\n`Result<Vec<(KeyName, SubjectKeyRow)>, CellError>`"]
    pub fn subject_keys(
        &self,
        after: Option<&KeyName>,
        limit: u32,
    ) -> Result<Vec<(KeyName, SubjectKeyRow)>, CellError> {
        let from = format!("{ROW}{}", after.map_or("", KeyName::as_str));
        let rows = self.conn.query(
            &format!(
                r#"SELECT "key","value" FROM "{META}" WHERE "key">?1 AND "key"<'personal;' ORDER BY "key" LIMIT ?2"#
            ),
            params![from, i64::from(limit)],
        )?;
        rows.into_iter()
            .map(|values| {
                let row = crate::engine::SqlRow(values);
                let key: String = row.get(0)?;
                let name = key
                    .strip_prefix(ROW)
                    .and_then(KeyName::stored)
                    .ok_or(CellError::ComputeRefused(KEY_MOVED))?;
                Ok((name, decoded(&row.get::<String>(1)?)?))
            })
            .collect()
    }
}

impl crate::Model {
    #[must_use]
    #[doc = "`pub fn personal_limit(&self, object_type: &str, property: &str) -> Option<u32>`"]
    pub fn personal_limit(&self, object_type: &str, property: &str) -> Option<u32> {
        self.query_contract(object_type)
            .ok()?
            .property(property)?
            .personal
            .map(|personal| personal.max_bytes)
    }
}

fn read_row<E: SqlEngine>(engine: &E, name: &str) -> Result<Option<SubjectKeyRow>, CellError> {
    engine
        .query_optional(
            &format!(r#"SELECT "value" FROM "{META}" WHERE "key"=?1"#),
            params![format!("{ROW}{name}")],
            |row| row.get::<String>(0),
        )?
        .map(|text| decoded(&text))
        .transpose()
}

pub(crate) fn land<E: SqlEngine>(engine: &E, events: &[RuntimeValue]) -> Result<(), CellError> {
    for event in events {
        let Some(event) = SubjectKeyEvent::read(event)? else {
            continue;
        };
        let row = event.lands_on(read_row(engine, &event.name)?)?;
        let text =
            serde_json::to_string(&row).map_err(|error| CellError::Encoding(error.to_string()))?;
        engine.execute(
            &format!(r#"INSERT OR REPLACE INTO "{META}" ("key","value") VALUES (?1,?2)"#),
            params![format!("{ROW}{}", event.name), text],
        )?;
    }
    Ok(())
}

impl<E: SqlEngine> HostStore<E> {
    pub(crate) fn move_subject_key(
        &mut self,
        (scope, now): (&str, u64),
        event: &SubjectKeyEvent,
        held: SubjectKeyState,
    ) -> Result<CommitOutcome, CellError> {
        let name = KeyName::stored(&event.name)
            .filter(|_name| self.fork_pin().is_none())
            .ok_or(CellError::ComputeRefused(KEY_MOVED))?;
        self.apply_system_guarded(
            &crate::store::At {
                world: MAIN_WORLD,
                scope,
                logical_time: now,
            },
            crate::store::SystemWrite::HostEvents {
                idempotency_key: None,
                events: vec![event.written()?],
            },
            |reader| {
                let found = reader
                    .subject_key(&name)?
                    .map_or(SubjectKeyState::Absent, |row| row.state);
                if found == held {
                    Ok(())
                } else {
                    Err(CellError::ComputeRefused(KEY_MOVED))
                }
            },
            &mut |_| Ok(()),
        )
    }
}

pub(crate) fn guard_writes<Ev, C, I, E: SqlEngine>(
    reader: &HostReader<'_, E>,
    commit: &norn_kernel::CellCommit<Ev, C, I>,
    events: &[RuntimeValue],
    direct: bool,
) -> Result<(), CommitError<CellError>> {
    let host = CommitError::Host;
    let model = reader.model();
    for write in &commit.writes {
        let FactMutation::Put { values } = &write.mutation else {
            continue;
        };
        let (object_type, record) = (write.key.object_type.as_str(), write.key.key.as_str());
        let Ok(contract) = model.query_contract(object_type) else {
            continue;
        };
        let mut stored = None;
        for property in &contract.properties {
            if property.personal.is_none() {
                continue;
            }
            let name = property.id.as_str();
            if stored.is_none() {
                stored = Some(
                    reader
                        .object(MAIN_WORLD, object_type, record)
                        .map_err(host)?,
                );
            }
            let before = stored
                .as_ref()
                .and_then(Option::as_ref)
                .and_then(|row| row.values.get(name));
            let next = values.get(name);
            let empty = |value: Option<&RuntimeValue>| value.is_none_or(RuntimeValue::is_null);
            let sealed = next.and_then(RuntimeValue::as_str).and_then(Sealed::stored);
            let key = sealed.as_ref().and_then(Sealed::key);
            let row = key
                .as_ref()
                .map(|key| row_after(reader, key, events))
                .transpose()
                .map_err(host)?
                .flatten()
                .filter(|row| row.object_type == object_type && row.record == record);
            let change = Change {
                changed: before != next && !(empty(before) && empty(next)),
                empty: empty(next),
                direct,
                sealed_for_this_person: row.is_some()
                    && sealed
                        .zip(key)
                        .is_some_and(|(sealed, key)| sealed.is_for(&key, name)),
                key_in_use: row.is_some_and(|row| row.state == SubjectKeyState::Active),
            };
            if !admits(change) {
                return Err(host(CellError::ComputeRefused(NOT_SEALED)));
            }
        }
    }
    Ok(())
}

fn row_after<E: SqlEngine>(
    reader: &HostReader<'_, E>,
    name: &KeyName,
    events: &[RuntimeValue],
) -> Result<Option<SubjectKeyRow>, CellError> {
    let mut row = reader.subject_key(name)?;
    for event in events {
        if let Some(event) = SubjectKeyEvent::read(event)?
            && event.name == name.as_str()
        {
            row = Some(event.lands_on(row)?);
        }
    }
    Ok(row)
}
