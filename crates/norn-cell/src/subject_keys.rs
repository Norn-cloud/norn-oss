use norn_ir::RuntimeValue;
use norn_kernel::{CommitError, FactMutation};
use serde::{Deserialize, Serialize};

use crate::engine::{SqlEngine, params};
use crate::error::CellError;
use crate::host::to_runtime;
use crate::personal_core::{Change, admits};
use crate::personal_seal::{KeyName, Sealed};
use crate::promotion::{keep, read_kept};
use crate::promotion_core::Decision;
use crate::read::HostReader;
use crate::store::{CommitOutcome, HostStore, MAIN_WORLD};
use crate::subject_key_core::{KeyMove, KeyState, erased, looked, may_ask, moved};
use crate::system::META;

#[doc = "`pub const KEY_MOVED: &str`"]
pub const KEY_MOVED: &str = "personal.key_moved";
#[doc = "`pub const NOT_SEALED: &str`"]
pub const NOT_SEALED: &str = "personal.not_sealed";

const EVENT: &str = "norn.personal.key/v1";
const ROW: &str = "personal:";
const ENDING: &str = "personal-ending";
const ENDED: &str = "personal-ended";
const SERVICE_EVENT: &str = "norn.personal.service/v1";
const SERVICE: &str = "personal-service";
const DATES_IN_DOUBT: &str = "personal-dates-in-doubt";
#[doc = "`pub const SAME_PERSON: &str`"]
pub const SAME_PERSON: &str = "personal.same_person";
#[doc = "`pub const TOO_MANY: &str`"]
pub const TOO_MANY: &str = "personal.too_many";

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
        match by.core() {
            Some(by) => moved(self.core(), by).map(Self::of),
            None => matches!(self, Self::Destroying { .. }).then_some(self),
        }
    }
}

#[must_use]
#[doc = "`pub const fn looked_for(checked_at: u64, now: u64, doubted: bool) -> bool`"]
pub const fn looked_for(checked_at: u64, now: u64, doubted: bool) -> bool {
    looked(checked_at, now, doubted)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "move",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum SubjectKeyMove {
    Keep { wrapped: String },
    Suspend { now: u64, until: u64, by: String },
    Cancel { now: u64, by: String },
    Begin { now: u64 },
    Deleted { at: u64, backups_kept: u64 },
    Back,
    Stuck { why: String },
    Retry,
}

impl SubjectKeyMove {
    const fn core(&self) -> Option<KeyMove> {
        match *self {
            Self::Keep { .. } => Some(KeyMove::Keep),
            Self::Suspend { now, until, .. } => Some(KeyMove::Suspend { now, until }),
            Self::Cancel { now, .. } => Some(KeyMove::Cancel { now }),
            Self::Begin { now } => Some(KeyMove::Begin { now }),
            Self::Deleted { at, backups_kept } => Some(KeyMove::Deleted { at, backups_kept }),
            Self::Back => Some(KeyMove::Back),
            Self::Stuck { .. } | Self::Retry => None,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asked_by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stuck: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PersonalService {
    #[serde(rename = "type")]
    kind: String,
    pub origin: String,
    pub canary: String,
}

impl PersonalService {
    #[must_use]
    pub fn new(origin: String, canary: String) -> Self {
        Self {
            kind: SERVICE_EVENT.to_owned(),
            origin,
            canary,
        }
    }

    #[doc = "`pub fn canary_name(origin: &str) -> Result<KeyName, CellError>`\n\n# Errors\n\n`Result<KeyName, CellError>`"]
    pub fn canary_name(origin: &str) -> Result<KeyName, CellError> {
        KeyName::of(&crate::personal_seal::KeyOwner {
            organization: "",
            environment: "",
            home: origin,
            object_type: "",
            record: "canary",
        })
    }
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
        if !is_key_move(event) {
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
            asked_by: None,
            stuck: None,
        });
        if held.object_type != self.object_type || held.record != self.record {
            return Err(refused());
        }
        let state = held.state.after(&self.by).ok_or_else(refused)?;
        let mut row = SubjectKeyRow { state, ..held };
        match &self.by {
            SubjectKeyMove::Keep { wrapped } => row.wrapped = Some(wrapped.clone()),
            SubjectKeyMove::Suspend { by, .. } => row.asked_by = Some(by.clone()),
            SubjectKeyMove::Cancel { .. } => row.asked_by = None,
            SubjectKeyMove::Stuck { why } => row.stuck = Some(why.clone()),
            SubjectKeyMove::Retry | SubjectKeyMove::Deleted { .. } => row.stuck = None,
            SubjectKeyMove::Begin { .. } | SubjectKeyMove::Back => {}
        }
        Ok(row)
    }
}

fn is_key_move(event: &RuntimeValue) -> bool {
    event.get("type").and_then(RuntimeValue::as_str) == Some(EVENT)
}

pub(crate) fn is_key_event(event: &RuntimeValue) -> bool {
    is_key_move(event) || is_service_event(event)
}

fn is_service_event(event: &RuntimeValue) -> bool {
    event.get("type").and_then(RuntimeValue::as_str) == Some(SERVICE_EVENT)
}

impl<E: SqlEngine> HostReader<'_, E> {
    #[doc = "`pub fn subject_key(&self, name: &KeyName) -> Result<Option<SubjectKeyRow>, CellError>`\n\n# Errors\n\n`Result<Option<SubjectKeyRow>, CellError>`"]
    pub fn subject_key(&self, name: &KeyName) -> Result<Option<SubjectKeyRow>, CellError> {
        read_kept(self.conn, &format!("{ROW}{}", name.as_str()))
    }

    #[doc = "`pub fn personal_service(&self) -> Result<Option<PersonalService>, CellError>`\n\n# Errors\n\n`Result<Option<PersonalService>, CellError>`"]
    pub fn personal_service(&self) -> Result<Option<PersonalService>, CellError> {
        read_kept(self.conn, SERVICE)
    }

    #[doc = "`pub fn erase_doubt(&self) -> Result<u64, CellError>`\n\n# Errors\n\n`Result<u64, CellError>`"]
    pub fn erase_doubt(&self) -> Result<u64, CellError> {
        erase_doubt(self.conn)
    }

    #[doc = "`pub fn ending_subject_keys(&self, ended: bool, after: Option<&KeyName>, limit: u32) -> Result<Vec<(KeyName, SubjectKeyRow)>, CellError>`\n\n# Errors\n\n`Result<Vec<(KeyName, SubjectKeyRow)>, CellError>`"]
    pub fn ending_subject_keys(
        &self,
        ended: bool,
        after: Option<&KeyName>,
        limit: u32,
    ) -> Result<Vec<(KeyName, SubjectKeyRow)>, CellError> {
        let list = if ended { ENDED } else { ENDING };
        let from = format!("{list}:{}", after.map_or("", KeyName::as_str));
        let rows = self.conn.query(
            &format!(
                r#"SELECT "key","value" FROM "{META}" WHERE "key">?1 AND "key"<?3 ORDER BY "key" LIMIT ?2"#
            ),
            params![from, i64::from(limit), format!("{list};")],
        )?;
        rows.into_iter()
            .map(|values| {
                let row = crate::engine::SqlRow(values);
                let key: String = row.get(0)?;
                let name = key
                    .strip_prefix(list)
                    .and_then(|key| key.strip_prefix(':'))
                    .and_then(KeyName::stored)
                    .ok_or(CellError::ComputeRefused(KEY_MOVED))?;
                let held: SubjectKeyRow = serde_json::from_str(&row.get::<String>(1)?)?;
                if !crate::subject_key_core::waits(held.state.core()) {
                    return Err(CellError::ComputeRefused(KEY_MOVED));
                }
                Ok((name, held))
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

fn write<E: SqlEngine>(engine: &E, slot: &str, value: &impl Serialize) -> Result<(), CellError> {
    keep(engine, (slot, value), (None, Decision::Pending))
}

fn list_ending<E: SqlEngine>(engine: &E, name: &str, row: &SubjectKeyRow) -> Result<(), CellError> {
    let ended = matches!(row.state, SubjectKeyState::Destroyed { .. });
    let (list, other) = if ended {
        (ENDED, ENDING)
    } else {
        (ENDING, ENDED)
    };
    let slot = format!("{list}:{name}");
    let other = format!("{other}:{name}");
    let left = if crate::subject_key_core::waits(row.state.core()) {
        write(engine, &slot, row)?;
        &other
    } else {
        &slot
    };
    engine.execute(
        &format!(r#"DELETE FROM "{META}" WHERE "key" IN (?1,?2)"#),
        params![left, other],
    )
}

pub(crate) fn land<E: SqlEngine>(engine: &E, events: &[RuntimeValue]) -> Result<(), CellError> {
    for event in events {
        if is_service_event(event) {
            if read_kept::<E, PersonalService>(engine, SERVICE)?.is_some() {
                return Err(CellError::ComputeRefused(KEY_MOVED));
            }
            write(engine, SERVICE, event)?;
            continue;
        }
        let Some(event) = SubjectKeyEvent::read(event)? else {
            continue;
        };
        let slot = format!("{ROW}{}", event.name);
        let row = event.lands_on(read_kept(engine, &slot)?)?;
        write(engine, &slot, &row)?;
        list_ending(engine, &event.name, &row)?;
    }
    Ok(())
}

fn erase_doubt<E: SqlEngine>(engine: &E) -> Result<u64, CellError> {
    Ok(read_kept(engine, DATES_IN_DOUBT)?.unwrap_or_default())
}

pub(crate) fn doubt_erase_dates<E: SqlEngine>(engine: &E) -> Result<(), CellError> {
    if read_kept::<E, PersonalService>(engine, SERVICE)?.is_some() {
        let next = erase_doubt(engine)?.saturating_add(1);
        write(engine, DATES_IN_DOUBT, &next)?;
    }
    Ok(())
}

impl<E: SqlEngine> HostStore<E> {
    pub(crate) fn move_subject_key(
        &mut self,
        at: (&str, u64),
        event: &SubjectKeyEvent,
        held: SubjectKeyState,
    ) -> Result<CommitOutcome, CellError> {
        let name = KeyName::stored(&event.name).ok_or(CellError::ComputeRefused(KEY_MOVED))?;
        self.keep_personal_event(at, event.written()?, |reader| {
            let row = reader.subject_key(&name)?;
            let found = row
                .as_ref()
                .map_or(SubjectKeyState::Absent, |row| row.state);
            if found != held {
                return Err(CellError::ComputeRefused(KEY_MOVED));
            }
            if let SubjectKeyMove::Cancel { by, .. } = &event.by
                && row.and_then(|row| row.asked_by).as_ref() == Some(by)
                && crate::promotion::holders(reader.conn)? > 1
            {
                return Err(CellError::ComputeRefused(SAME_PERSON));
            }
            if let SubjectKeyMove::Suspend { by, .. } = &event.by {
                let ending = reader.ending_subject_keys(false, None, u32::MAX)?;
                let waiting = ending
                    .iter()
                    .filter(|(_name, row)| row.asked_by.as_ref() == Some(by));
                if !may_ask(waiting.count()) {
                    return Err(CellError::ComputeRefused(TOO_MANY));
                }
            }
            Ok(())
        })
    }

    pub(crate) fn keep_personal_service(
        &mut self,
        at: (&str, u64),
        service: &PersonalService,
    ) -> Result<CommitOutcome, CellError> {
        self.keep_personal_event(at, to_runtime(service)?, |reader| {
            if reader.personal_service()?.is_some() {
                return Err(CellError::ComputeRefused(KEY_MOVED));
            }
            Ok(())
        })
    }

    fn keep_personal_event(
        &mut self,
        (scope, now): (&str, u64),
        event: RuntimeValue,
        check: impl FnOnce(&HostReader<'_, E>) -> Result<(), CellError>,
    ) -> Result<CommitOutcome, CellError> {
        if self.fork_pin().is_some() {
            return Err(CellError::ComputeRefused(KEY_MOVED));
        }
        self.apply_system_guarded(
            &crate::store::At {
                world: MAIN_WORLD,
                scope,
                logical_time: now,
            },
            crate::store::SystemWrite::HostEvents {
                idempotency_key: None,
                events: vec![event],
            },
            check,
            &mut |_| Ok(()),
        )
    }

    #[doc = "`pub fn doubt_erase_dates(&self) -> Result<(), CellError>`\n\n# Errors\n\n`Result<(), CellError>`"]
    pub fn doubt_erase_dates(&self) -> Result<(), CellError> {
        self.write_tx(|| doubt_erase_dates(&self.conn))
    }

    #[doc = "`pub fn settle_erase_dates(&self, doubt: u64) -> Result<(), CellError>`\n\n# Errors\n\n`Result<(), CellError>`"]
    pub fn settle_erase_dates(&self, doubt: u64) -> Result<(), CellError> {
        self.write_tx(|| {
            if erase_doubt(&self.conn)? == doubt {
                write(&self.conn, DATES_IN_DOUBT, &0_u64)?;
            }
            Ok(())
        })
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
