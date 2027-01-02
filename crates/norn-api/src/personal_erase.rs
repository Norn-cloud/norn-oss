use http::StatusCode;
use norn_cell::engine::SqlEngine;
use norn_cell::subject_keys::{
    KEY_MOVED, PersonalService, SAME_PERSON, SubjectKeyEvent, SubjectKeyMove, SubjectKeyRow,
    SubjectKeyState, TOO_MANY,
};
use norn_cell::{CellError, KeyName, KeyOwner};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::{
    authz::{AccessRequest, Operation, read_denied},
    personal::{not_here, turn},
    policy::{LocalActor, with_actor},
    refusal::Refusal,
    runtime::CellRuntime,
    scope::ScopeQuery,
};

#[doc = "`pub const ERASE_PATH: &str`"]
pub const ERASE_PATH: &str = "/v1/cell/personal:erase";
#[doc = "`pub const KEEP_PATH: &str`"]
pub const KEEP_PATH: &str = "/v1/cell/personal:keep";
#[doc = "`pub const STATE_PATH: &str`"]
pub const STATE_PATH: &str = "/v1/cell/personal:state";
#[doc = "`pub const RECHECK_PATH: &str`"]
pub const RECHECK_PATH: &str = "/v1/cell/personal:recheck";

const DAY_MS: u64 = 86_400_000;
const CHECK_AGAIN_MS: u64 = 900_000;
const ROUND: u32 = 64;

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[doc = "`pub struct PersonalErase`"]
pub struct PersonalErase {
    #[doc = "`pub object_type: String`"]
    pub object_type: String,
    #[doc = "`pub record: String`"]
    pub record: String,
    #[schema(minimum = 7, maximum = 14)]
    #[doc = "`pub wait_days: Option<u64>`"]
    pub wait_days: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[doc = "`pub struct PersonalRecord`"]
pub struct PersonalRecord {
    #[doc = "`pub object_type: String`"]
    pub object_type: String,
    #[doc = "`pub record: String`"]
    pub record: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
#[doc = "`pub enum PersonalTextState`"]
pub enum PersonalTextState {
    #[doc = "`Empty`"]
    Empty,
    #[doc = "`Kept`"]
    Kept,
    #[doc = "`Suspended`"]
    Suspended,
    #[doc = "`Destroying`"]
    Destroying,
    #[doc = "`Destroyed`"]
    Destroyed,
    #[doc = "`Erased`"]
    Erased,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
#[doc = "`pub struct PersonalStanding`"]
pub struct PersonalStanding {
    #[doc = "`pub state: PersonalTextState`"]
    pub state: PersonalTextState,
    #[doc = "`pub destroys_at_ms: Option<u64>`"]
    pub destroys_at_ms: Option<u64>,
    #[doc = "`pub recoverable_until_ms: Option<u64>`"]
    pub recoverable_until_ms: Option<u64>,
    #[doc = "`pub asked_by: Option<String>`"]
    pub asked_by: Option<String>,
    #[doc = "`pub stuck: Option<String>`"]
    pub stuck: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
#[doc = "`pub struct PersonalRecheck`"]
pub struct PersonalRecheck {
    #[doc = "`pub dates_in_doubt: bool`"]
    pub dates_in_doubt: bool,
}

#[derive(Debug)]
pub struct Ending {
    pub service: PersonalService,
    pub doubt: u64,
    pub rows: Vec<(KeyName, SubjectKeyRow)>,
}

impl PersonalStanding {
    fn of(row: Option<SubjectKeyRow>, checked: bool, now: u64) -> Self {
        let mut told = Self {
            state: PersonalTextState::Empty,
            destroys_at_ms: None,
            recoverable_until_ms: None,
            asked_by: None,
            stuck: None,
        };
        let Some(row) = row else { return told };
        match row.state {
            SubjectKeyState::Absent => {}
            SubjectKeyState::Active => told.state = PersonalTextState::Kept,
            SubjectKeyState::Suspended { until } => {
                told.state = PersonalTextState::Suspended;
                told.destroys_at_ms = Some(until);
            }
            SubjectKeyState::Destroying { .. } => told.state = PersonalTextState::Destroying,
            SubjectKeyState::Destroyed { recoverable_until } => {
                told.recoverable_until_ms = Some(recoverable_until);
                told.state = if row.state.is_erased(checked, now) {
                    PersonalTextState::Erased
                } else {
                    PersonalTextState::Destroyed
                };
            }
        }
        told.asked_by = row.asked_by;
        told.stuck = row.stuck;
        told
    }
}

fn told(error: &CellError) -> Refusal {
    let conflict = |code: &str, message: &str, then: &str| {
        Refusal::new(StatusCode::CONFLICT, code, message, then)
    };
    match error {
        CellError::ComputeRefused(KEY_MOVED) => conflict(
            KEY_MOVED,
            "this person's text is not in a state that allows that",
            "read its state first; once its deletion has started it cannot be stopped",
        ),
        CellError::ComputeRefused(SAME_PERSON) => conflict(
            SAME_PERSON,
            "the person who asked for the erasure cannot stop it alone",
            "another person who may manage storage stops it",
        ),
        CellError::ComputeRefused(TOO_MANY) => conflict(
            TOO_MANY,
            "one person may have at most 100 erasures waiting",
            "another person who may manage storage asks for the rest, or wait until some are done",
        ),
        other => Refusal::from_cell_error(other),
    }
}

fn read<T: serde::de::DeserializeOwned>(body: &str) -> Result<T, Refusal> {
    serde_json::from_str(body).map_err(|error| Refusal::invalid(format!("the body: {error}")))
}

fn due(row: &SubjectKeyRow, checked_at: u64, now: u64) -> u64 {
    match row.state {
        SubjectKeyState::Suspended { until } => until,
        SubjectKeyState::Destroying { .. } if row.stuck.is_none() => {
            now.saturating_add(CHECK_AGAIN_MS)
        }
        SubjectKeyState::Absent
        | SubjectKeyState::Active
        | SubjectKeyState::Destroying { .. }
        | SubjectKeyState::Destroyed { .. } => checked_at.saturating_add(DAY_MS),
    }
}

impl<E: SqlEngine> CellRuntime<E> {
    fn may_manage_personal_text<'a>(
        &self,
        scope: &ScopeQuery,
        actor: Option<&'a LocalActor>,
    ) -> Result<&'a LocalActor, Refusal> {
        let actor = actor
            .filter(|actor| actor.verified && actor.is_valid())
            .ok_or_else(read_denied)?;
        self.scope()
            .admit(scope.org_id.as_deref(), scope.environment_id.as_deref())?;
        with_actor(Some(actor), || {
            self.host().authorizer.authorize(&AccessRequest {
                scope: self.scope(),
                actor: Some(&actor.user_id),
                operation: Operation::ManageStorage,
            })
        })?;
        Ok(actor)
    }

    fn key_name_of(
        &self,
        object_type: &str,
        record: &str,
    ) -> Result<(KeyName, Option<SubjectKeyRow>), Refusal> {
        let cell = self.host().cell()?;
        let reader = cell.owner().read();
        let personal = cell
            .owner()
            .model()
            .effective_property_types(object_type)
            .map_err(|error| Refusal::from_cell_error(&error))?
            .iter()
            .any(|(property, _ty)| {
                cell.owner()
                    .model()
                    .personal_limit(object_type, property)
                    .is_some()
            });
        if !personal {
            return Err(Refusal::invalid(format!(
                "{object_type} has no personal text"
            )));
        }
        let Some(service) = reader
            .personal_service()
            .map_err(|error| Refusal::from_cell_error(&error))?
        else {
            return Err(crate::personal::setup_needed());
        };
        let stored = reader
            .object(norn_cell::MAIN_WORLD, object_type, record)
            .map_err(Refusal::host)?;
        if let Some(stored) = stored.filter(|stored| stored.object_type != object_type) {
            return Err(Refusal::invalid(format!(
                "this record is a {}; name that type",
                stored.object_type
            )));
        }
        let scope = self.scope();
        let name = KeyName::of(&KeyOwner {
            organization: &scope.org_id,
            environment: &scope.environment_id,
            home: &service.origin,
            object_type,
            record,
        })
        .map_err(Refusal::host)?;
        let row = reader.subject_key(&name).map_err(Refusal::host)?;
        let known = row.is_some()
            || reader
                .version(norn_cell::MAIN_WORLD, object_type, record)
                .map_err(Refusal::host)?
                != 0;
        if !known {
            return Err(Refusal::new(
                StatusCode::NOT_FOUND,
                "personal.no_record",
                "there is no such record",
                "name the type and id of a saved record",
            ));
        }
        Ok((name, row))
    }

    fn standing(&self, row: Option<SubjectKeyRow>) -> PersonalStanding {
        let checked = turn(|turn| turn.is_some_and(|turn| turn.checked));
        PersonalStanding::of(row, checked, self.clock_ms())
    }

    #[doc = "`pub fn move_subject_key(&self, event: &SubjectKeyEvent, held: SubjectKeyState, now: u64) -> Result<(), Refusal>`\n\n# Errors\n\n`Result<(), Refusal>`"]
    pub fn move_subject_key(
        &self,
        event: &SubjectKeyEvent,
        held: SubjectKeyState,
        now: u64,
    ) -> Result<(), Refusal> {
        let mut cell = self.host().cell()?;
        cell.advance_to(norn_kernel::LogicalTime::from_millis(now));
        let moved = cell.move_subject_key(event, held).map_err(|e| told(&e));
        drop(cell);
        self.follow_store()?;
        moved.map(drop)
    }

    #[doc = "`pub fn keep_personal_service(&self, service: &PersonalService) -> Result<(), Refusal>`\n\n# Errors\n\n`Result<(), Refusal>`"]
    pub fn keep_personal_service(&self, service: &PersonalService) -> Result<(), Refusal> {
        let kept = {
            let mut cell = self.host().cell()?;
            let held = cell.owner().read().personal_service();
            match held {
                Ok(Some(_held)) => Ok(()),
                Ok(None) => cell
                    .keep_personal_service(service)
                    .map(drop)
                    .map_err(|e| told(&e)),
                Err(error) => Err(told(&error)),
            }
        };
        self.follow_store()?;
        kept
    }

    #[doc = "`pub fn erase_personal_text(&self, scope: &ScopeQuery, actor: Option<&LocalActor>, body: &str) -> Result<PersonalStanding, Refusal>`\n\n# Errors\n\n`Result<PersonalStanding, Refusal>`"]
    pub fn erase_personal_text(
        &self,
        scope: &ScopeQuery,
        actor: Option<&LocalActor>,
        body: &str,
    ) -> Result<PersonalStanding, Refusal> {
        let actor = self.may_manage_personal_text(scope, actor)?;
        let PersonalErase {
            object_type,
            record,
            wait_days,
        } = read(body)?;
        let wait_days = wait_days.unwrap_or(7);
        if !(7..=14).contains(&wait_days) {
            return Err(Refusal::invalid("waitDays is from 7 to 14"));
        }
        if turn(|turn| turn.is_none()) {
            return Err(not_here());
        }
        let now = self.clock_ms();
        let (name, row) = self.key_name_of(&object_type, &record)?;
        let held = row.map_or(SubjectKeyState::Absent, |row| row.state);
        let by = match held {
            SubjectKeyState::Absent => SubjectKeyMove::Begin { now },
            SubjectKeyState::Destroying { .. } => SubjectKeyMove::Retry,
            SubjectKeyState::Active
            | SubjectKeyState::Suspended { .. }
            | SubjectKeyState::Destroyed { .. } => SubjectKeyMove::Suspend {
                now,
                until: now.saturating_add(wait_days.saturating_mul(DAY_MS)),
                by: actor.user_id.clone(),
            },
        };
        let event = SubjectKeyEvent::new(&name, (&object_type, &record), by);
        self.move_subject_key(&event, held, now)?;
        let (_name, row) = self.key_name_of(&object_type, &record)?;
        Ok(self.standing(row))
    }

    #[doc = "`pub fn keep_personal_text(&self, scope: &ScopeQuery, actor: Option<&LocalActor>, body: &str) -> Result<PersonalStanding, Refusal>`\n\n# Errors\n\n`Result<PersonalStanding, Refusal>`"]
    pub fn keep_personal_text(
        &self,
        scope: &ScopeQuery,
        actor: Option<&LocalActor>,
        body: &str,
    ) -> Result<PersonalStanding, Refusal> {
        let actor = self.may_manage_personal_text(scope, actor)?;
        let PersonalRecord {
            object_type,
            record,
        } = read(body)?;
        let now = self.clock_ms();
        let (name, row) = self.key_name_of(&object_type, &record)?;
        let held = row.map_or(SubjectKeyState::Absent, |row| row.state);
        let event = SubjectKeyEvent::new(
            &name,
            (&object_type, &record),
            SubjectKeyMove::Cancel {
                now,
                by: actor.user_id.clone(),
            },
        );
        self.move_subject_key(&event, held, now)?;
        let (_name, row) = self.key_name_of(&object_type, &record)?;
        Ok(self.standing(row))
    }

    #[doc = "`pub fn personal_text_state(&self, scope: &ScopeQuery, actor: Option<&LocalActor>, body: &str) -> Result<PersonalStanding, Refusal>`\n\n# Errors\n\n`Result<PersonalStanding, Refusal>`"]
    pub fn personal_text_state(
        &self,
        scope: &ScopeQuery,
        actor: Option<&LocalActor>,
        body: &str,
    ) -> Result<PersonalStanding, Refusal> {
        self.may_manage_personal_text(scope, actor)?;
        let PersonalRecord {
            object_type,
            record,
        } = read(body)?;
        let (_name, row) = self.key_name_of(&object_type, &record)?;
        Ok(self.standing(row))
    }

    #[doc = "`pub fn recheck_erasures(&self, scope: &ScopeQuery, actor: Option<&LocalActor>) -> Result<PersonalRecheck, Refusal>`\n\n# Errors\n\n`Result<PersonalRecheck, Refusal>`"]
    pub fn recheck_erasures(
        &self,
        scope: &ScopeQuery,
        actor: Option<&LocalActor>,
    ) -> Result<PersonalRecheck, Refusal> {
        self.may_manage_personal_text(scope, actor)?;
        self.host()
            .cell()?
            .owner()
            .doubt_erase_dates()
            .map_err(Refusal::host)?;
        Ok(PersonalRecheck {
            dates_in_doubt: true,
        })
    }

    #[doc = "`pub fn settle_erase_dates(&self, doubt: u64) -> Result<(), Refusal>`\n\n# Errors\n\n`Result<(), Refusal>`"]
    pub fn settle_erase_dates(&self, doubt: u64) -> Result<(), Refusal> {
        self.host()
            .cell()?
            .owner()
            .settle_erase_dates(doubt)
            .map_err(Refusal::host)
    }

    #[doc = "`pub fn ending_personal_text(&self, ended: bool, after: Option<&KeyName>) -> Result<Option<Ending>, Refusal>`\n\n# Errors\n\n`Result<Option<Ending>, Refusal>`"]
    pub fn ending_personal_text(
        &self,
        ended: bool,
        after: Option<&KeyName>,
    ) -> Result<Option<Ending>, Refusal> {
        let cell = self.host().cell()?;
        let reader = cell.owner().read();
        let Some(service) = reader.personal_service().map_err(Refusal::host)? else {
            return Ok(None);
        };
        Ok(Some(Ending {
            service,
            doubt: reader.erase_doubt().map_err(Refusal::host)?,
            rows: reader
                .ending_subject_keys(ended, after, ROUND)
                .map_err(Refusal::host)?,
        }))
    }

    fn erase_doubt(&self) -> Result<u64, Refusal> {
        self.host()
            .cell()?
            .owner()
            .read()
            .erase_doubt()
            .map_err(Refusal::host)
    }

    #[must_use]
    #[doc = "`pub fn erasures_checked(&self, checked_at: u64, now: u64) -> bool`"]
    pub fn erasures_checked(&self, checked_at: u64, now: u64) -> bool {
        let doubted = self.erase_doubt().map_or(true, |doubt| doubt > 0);
        norn_cell::subject_keys::looked_for(checked_at, now, doubted)
    }

    #[doc = "`pub fn next_erasure(&self, checked_at: u64, now: u64) -> Result<Option<u64>, Refusal>`\n\n# Errors\n\n`Result<Option<u64>, Refusal>`"]
    pub fn next_erasure(&self, checked_at: u64, now: u64) -> Result<Option<u64>, Refusal> {
        let checked_at = if self.erase_doubt()? > 0 {
            0
        } else {
            checked_at
        };
        let mut next: Option<u64> = None;
        let mut after = None;
        while let Some(ending) = self.ending_personal_text(false, after.as_ref())? {
            let Some((last, _row)) = ending.rows.last() else {
                break;
            };
            after = Some(last.clone());
            for (_name, row) in &ending.rows {
                let at = due(row, checked_at, now);
                next = Some(next.map_or(at, |next| next.min(at)));
            }
        }
        let ended = self
            .ending_personal_text(true, None)?
            .is_some_and(|ending| !ending.rows.is_empty());
        if ended {
            let at = checked_at.saturating_add(DAY_MS);
            next = Some(next.map_or(at, |next| next.min(at)));
        }
        Ok(next)
    }
}

pub(crate) fn answered<E: SqlEngine>(
    runtime: &CellRuntime<E>,
    path: &str,
    scope: &ScopeQuery,
    actor: Option<&LocalActor>,
    body: &str,
) -> Option<crate::runtime::HttpResponse> {
    Some(match path {
        ERASE_PATH => crate::runtime::encode_json_result(erase_route(runtime, scope, actor, body)),
        KEEP_PATH => crate::runtime::encode_json_result(keep_route(runtime, scope, actor, body)),
        STATE_PATH => crate::runtime::encode_json_result(state_route(runtime, scope, actor, body)),
        RECHECK_PATH => crate::runtime::encode_json_result(recheck_route(runtime, scope, actor)),
        _ => return None,
    })
}

#[utoipa::path(post, path = "/v1/cell/personal:erase", operation_id = "erase_personal_text", params(ScopeQuery), request_body = PersonalErase, responses((status = 200, description = "The person's text is hidden now and its key is deleted after the wait. Sent again for a stuck deletion, it is tried again.", body = PersonalStanding), (status = 400, description = "The request was refused as invalid, or the type has no personal text.", body = Refusal), (status = 403, description = "The request was refused: scope or authority denied, or this host keeps no keys.", body = Refusal), (status = 404, description = "There is no such record.", body = Refusal), (status = 409, description = "The request was refused: the text is not in a state that allows it, or the same person asked.", body = Refusal), (status = 413, description = "The request was refused: the body exceeds the host bound.", body = Refusal), (status = 500, description = "The request was refused: host failure.", body = Refusal), (status = 503, description = "The request was refused (retryable): the key service does not answer.", body = Refusal)))]
pub(crate) fn erase_route<E: SqlEngine>(
    runtime: &CellRuntime<E>,
    scope: &ScopeQuery,
    actor: Option<&LocalActor>,
    body: &str,
) -> Result<PersonalStanding, Refusal> {
    runtime.erase_personal_text(scope, actor, body)
}

#[utoipa::path(post, path = "/v1/cell/personal:keep", operation_id = "keep_personal_text", params(ScopeQuery), request_body = PersonalRecord, responses((status = 200, description = "The erasure is stopped and the text is readable again.", body = PersonalStanding), (status = 400, description = "The request was refused as invalid, or the type has no personal text.", body = Refusal), (status = 403, description = "The request was refused: scope or authority denied, or this host keeps no keys.", body = Refusal), (status = 404, description = "There is no such record.", body = Refusal), (status = 409, description = "The request was refused: the text is not in a state that allows it, or the same person asked.", body = Refusal), (status = 413, description = "The request was refused: the body exceeds the host bound.", body = Refusal), (status = 500, description = "The request was refused: host failure.", body = Refusal), (status = 503, description = "The request was refused (retryable): the key service does not answer.", body = Refusal)))]
pub(crate) fn keep_route<E: SqlEngine>(
    runtime: &CellRuntime<E>,
    scope: &ScopeQuery,
    actor: Option<&LocalActor>,
    body: &str,
) -> Result<PersonalStanding, Refusal> {
    runtime.keep_personal_text(scope, actor, body)
}

#[utoipa::path(post, path = "/v1/cell/personal:state", operation_id = "personal_text_state", params(ScopeQuery), request_body = PersonalRecord, responses((status = 200, description = "Where this person's text stands. Destroyed means the key service's own backups may still hold the key until recoverableUntilMs; erased means that date has passed and the key was looked for since this cell started.", body = PersonalStanding), (status = 400, description = "The request was refused as invalid, or the type has no personal text.", body = Refusal), (status = 403, description = "The request was refused: scope or authority denied, or this host keeps no keys.", body = Refusal), (status = 404, description = "There is no such record.", body = Refusal), (status = 409, description = "The request was refused: the text is not in a state that allows it, or the same person asked.", body = Refusal), (status = 413, description = "The request was refused: the body exceeds the host bound.", body = Refusal), (status = 500, description = "The request was refused: host failure.", body = Refusal), (status = 503, description = "The request was refused (retryable): the key service does not answer.", body = Refusal)))]
pub(crate) fn state_route<E: SqlEngine>(
    runtime: &CellRuntime<E>,
    scope: &ScopeQuery,
    actor: Option<&LocalActor>,
    body: &str,
) -> Result<PersonalStanding, Refusal> {
    runtime.personal_text_state(scope, actor, body)
}

#[utoipa::path(post, path = "/v1/cell/personal:recheck", operation_id = "recheck_erasures", params(ScopeQuery), responses((status = 200, description = "Every finished erasure is looked for, deleted and dated again now. None is called erased until that is done. Send this after the cell's storage or the key service was restored.", body = PersonalRecheck), (status = 400, description = "The request was refused as invalid, or the type has no personal text.", body = Refusal), (status = 403, description = "The request was refused: scope or authority denied, or this host keeps no keys.", body = Refusal), (status = 404, description = "There is no such record.", body = Refusal), (status = 409, description = "The request was refused: the text is not in a state that allows it, or the same person asked.", body = Refusal), (status = 413, description = "The request was refused: the body exceeds the host bound.", body = Refusal), (status = 500, description = "The request was refused: host failure.", body = Refusal), (status = 503, description = "The request was refused (retryable): the key service does not answer.", body = Refusal)))]
pub(crate) fn recheck_route<E: SqlEngine>(
    runtime: &CellRuntime<E>,
    scope: &ScopeQuery,
    actor: Option<&LocalActor>,
) -> Result<PersonalRecheck, Refusal> {
    runtime.recheck_erasures(scope, actor)
}
