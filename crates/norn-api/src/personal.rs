use std::cell::{Cell, RefCell};
use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet};

use http::StatusCode;
use norn_cell::engine::SqlEngine;
use norn_cell::subject_keys::{SubjectKeyRow, SubjectKeyState};
use norn_cell::{DataKey, KeyName, ObjectRecord, Sealed};
use norn_ir::RuntimeValue;
use sha2::{Digest as _, Sha256};
use zeroize::Zeroizing;

use crate::refusal::Refusal;
use crate::runtime::CellRuntime;
use crate::text_release_core::Holder;

#[doc = "`pub const KEY_NEEDED: &str`"]
pub const KEY_NEEDED: &str = "personal.key_needed";
const SHOWN: &str = "personal";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ask {
    pub name: KeyName,
    pub wrapped: Option<String>,
    pub opened: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Asks {
    pub setup: bool,
    pub keys: Vec<Ask>,
}

#[derive(Debug)]
pub struct Fetched {
    pub name: KeyName,
    pub wrapped: String,
    pub key: DataKey,
    pub opened: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shown {
    pub token: String,
    pub property: String,
    pub object_type: String,
    pub record: Option<String>,
    pub sealed: Sealed,
    pub row: Option<SubjectKeyRow>,
}

#[derive(Default)]
pub(crate) struct Turn {
    pub(crate) checked: bool,
    pub(crate) fetched: Vec<Fetched>,
    pub(crate) asks: Asks,
    shown: BTreeMap<String, Shown>,
}

thread_local! {
    static TURN: RefCell<Option<Turn>> = const { RefCell::new(None) };
    static DIRECT: Cell<bool> = const { Cell::new(false) };
}

struct Before(Option<Turn>);

impl Drop for Before {
    fn drop(&mut self) {
        TURN.set(self.0.take());
    }
}

struct WasDirect(bool);

impl Drop for WasDirect {
    fn drop(&mut self) {
        DIRECT.set(self.0);
    }
}

#[doc = "`pub fn in_turn<T>(checked: bool, fetched: Vec<Fetched>, act: impl FnOnce() -> T) -> (T, Asks, Vec<Shown>)`"]
pub fn in_turn<T>(
    checked: bool,
    fetched: Vec<Fetched>,
    act: impl FnOnce() -> T,
) -> (T, Asks, Vec<Shown>) {
    let _before = Before(TURN.replace(Some(Turn {
        checked,
        fetched,
        ..Turn::default()
    })));
    let answer = act();
    let turn = TURN.take().unwrap_or_default();
    (answer, turn.asks, turn.shown.into_values().collect())
}

pub(crate) fn turn<T>(act: impl FnOnce(Option<&mut Turn>) -> T) -> T {
    TURN.with_borrow_mut(|turn| act(turn.as_mut()))
}

pub(crate) fn is_direct() -> bool {
    DIRECT.get()
}

pub(crate) fn directly<T>(act: impl FnOnce() -> T) -> T {
    let _was = WasDirect(DIRECT.replace(true));
    act()
}

pub(crate) fn not_here() -> Refusal {
    Refusal::new(
        StatusCode::FORBIDDEN,
        "personal.not_here",
        "personal text cannot be saved here",
        "a signed-in person saves it in the live cell by calling the action directly",
    )
}

pub(crate) fn key_needed() -> Refusal {
    let mut refusal = Refusal::new(
        StatusCode::SERVICE_UNAVAILABLE,
        KEY_NEEDED,
        "the key for this person's text was not ready",
        "send the same call again",
    );
    refusal.retryable = true;
    refusal
}

pub(crate) fn setup_needed() -> Refusal {
    turn(|turn| {
        turn.map_or_else(not_here, |turn| {
            turn.asks.setup = true;
            key_needed()
        })
    })
}

fn withheld(state: SubjectKeyState, checked: bool, now: u64) -> (&'static str, Option<u64>) {
    match state {
        SubjectKeyState::Absent | SubjectKeyState::Active => ("withheld", None),
        SubjectKeyState::Suspended { .. } => ("suspended", None),
        SubjectKeyState::Destroying { .. } => ("destroying", None),
        SubjectKeyState::Destroyed { .. } if state.is_erased(checked, now) => ("erased", None),
        SubjectKeyState::Destroyed { recoverable_until } => ("destroyed", Some(recoverable_until)),
    }
}

impl Shown {
    #[must_use]
    #[doc = "`pub fn opens_with(&self) -> Option<(KeyName, &str)>`"]
    pub fn opens_with(&self) -> Option<(KeyName, &str)> {
        let row = self.row.as_ref()?;
        let wrapped = row.wrapped.as_deref()?;
        crate::text_release_core::releases(self.holder())
            .then(|| self.sealed.key().map(|key| (key, wrapped)))?
    }

    fn holder(&self) -> Holder {
        let row = self.row.as_ref();
        Holder {
            key_in_use: row.is_some_and(|row| row.state == SubjectKeyState::Active),
            wrapped: row.is_some_and(|row| row.wrapped.is_some()),
            same_type: row.is_some_and(|row| row.object_type == self.object_type),
            other_record: row
                .zip(self.record.as_ref())
                .is_some_and(|(row, record)| row.record != *record),
        }
    }

    #[doc = "`pub fn text(&self, key: &DataKey) -> Option<Zeroizing<String>>`"]
    pub fn text(&self, key: &DataKey) -> Option<Zeroizing<String>> {
        if !crate::text_release_core::releases(self.holder()) {
            return None;
        }
        let text = key.open(&self.sealed.key()?, &self.property, &self.sealed)?;
        serde_json::to_string(text.as_str())
            .ok()
            .map(Zeroizing::new)
    }

    #[must_use]
    #[doc = "`pub fn key_missing() -> String`"]
    pub fn key_missing() -> String {
        serde_json::json!({ SHOWN: "missing" }).to_string()
    }

    #[must_use]
    #[doc = "`pub fn without_text(&self, checked: bool, now: u64) -> String`"]
    pub fn without_text(&self, checked: bool, now: u64) -> String {
        let state = self
            .row
            .as_ref()
            .map_or(SubjectKeyState::Absent, |row| row.state);
        let (word, until) = withheld(state, checked, now);
        match until {
            Some(until) => {
                serde_json::json!({ SHOWN: word, "recoverableUntil": until }).to_string()
            }
            None => serde_json::json!({ SHOWN: word }).to_string(),
        }
    }
}

#[must_use]
#[doc = "`pub fn named_in(body: &str, mut shown: Vec<Shown>) -> Vec<Shown>`"]
pub fn named_in(body: &str, mut shown: Vec<Shown>) -> Vec<Shown> {
    let opening = format!("{{\"{SHOWN}\":\"");
    let named: BTreeSet<&str> = body
        .split(opening.as_str())
        .skip(1)
        .filter_map(|after| after.split_once("\"}"))
        .map(|(token, _rest)| token)
        .collect();
    shown.retain(|one| named.contains(one.token.as_str()));
    shown
}

#[must_use]
#[doc = "`pub fn filled(body: &str, text: &BTreeMap<String, Zeroizing<String>>) -> Zeroizing<String>`"]
pub fn filled(body: &str, text: &BTreeMap<String, Zeroizing<String>>) -> Zeroizing<String> {
    let opening = format!("{{\"{SHOWN}\":\"");
    let room = text.values().map(|held| held.len()).sum::<usize>();
    let mut out = Zeroizing::new(String::with_capacity(body.len().saturating_add(room)));
    let mut rest = body;
    while let Some((before, after)) = rest.split_once(opening.as_str()) {
        out.push_str(before);
        let found = after
            .split_once("\"}")
            .and_then(|(token, rest)| text.get(token).map(|held| (held, rest)));
        if let Some((held, after)) = found {
            out.push_str(held);
            rest = after;
        } else {
            out.push_str(&opening);
            rest = after;
        }
    }
    out.push_str(rest);
    out
}

fn shown(
    (object_type, record): (&str, Option<&str>),
    property: &str,
    value: RuntimeValue,
) -> RuntimeValue {
    let sealed = value
        .as_str()
        .and_then(Sealed::stored)
        .filter(|sealed| sealed.property() == Some(property));
    let Some(sealed) = sealed else {
        return value;
    };
    let word = TURN.with_borrow_mut(|turn| {
        let turn = turn.as_mut()?;
        let asked_of = [
            object_type,
            record.unwrap_or_default(),
            property,
            sealed.as_str(),
        ]
        .join("\0");
        let token = format!("{:x}", Sha256::digest(asked_of));
        turn.shown.entry(token.clone()).or_insert_with(|| Shown {
            token: token.clone(),
            property: property.to_owned(),
            object_type: object_type.to_owned(),
            record: record.map(str::to_owned),
            sealed,
            row: None,
        });
        Some(token)
    });
    RuntimeValue::Object(BTreeMap::from([(
        SHOWN.to_owned(),
        RuntimeValue::String(word.unwrap_or_else(|| "withheld".to_owned())),
    )]))
}

pub(crate) fn shown_in_row(row: &mut ObjectRecord) {
    for (property, value) in &mut row.values {
        let found = std::mem::replace(value, RuntimeValue::Null);
        *value = shown((&row.object_type, Some(&row.id)), property, found);
    }
}

#[cfg(all(feature = "datafusion", not(target_arch = "wasm32")))]
pub(crate) fn shown_in_view(
    object_type: &str,
    name: &str,
    value: &serde_json::Value,
) -> Option<serde_json::Value> {
    let text = value
        .as_str()
        .filter(|text| Sealed::stored(text).is_some())?;
    let shown = shown(
        (object_type, None),
        name,
        RuntimeValue::String(text.to_owned()),
    );
    serde_json::to_value(shown).ok()
}

impl<E: SqlEngine> CellRuntime<E> {
    #[doc = "`pub fn in_personal_turn<T>(&self, checked: bool, fetched: Vec<Fetched>, act: impl FnOnce(&Self) -> T) -> Result<(T, Asks, Vec<Shown>), Refusal>`\n\n# Errors\n\n`Result<(T, Asks, Vec<Shown>), Refusal>`"]
    pub fn in_personal_turn<T>(
        &self,
        checked: bool,
        fetched: Vec<Fetched>,
        act: impl FnOnce(&Self) -> T,
    ) -> Result<(T, Asks, Vec<Shown>), Refusal> {
        let (answer, asks, mut shown) = in_turn(checked, fetched, || act(self));
        if !shown.is_empty() {
            let cell = self.host().cell()?;
            let reader = cell.owner().read();
            let mut rows = BTreeMap::new();
            for one in &mut shown {
                let Some(name) = one.sealed.key() else {
                    continue;
                };
                one.row = match rows.entry(name.as_str().to_owned()) {
                    Entry::Occupied(held) => Option::clone(held.get()),
                    Entry::Vacant(free) => free
                        .insert(reader.subject_key(&name).map_err(Refusal::host)?)
                        .clone(),
                };
            }
        }
        Ok((answer, asks, shown))
    }
}
