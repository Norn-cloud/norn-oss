use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, TryLockError};

use norn_cell::engine::SqlEngine;
use serde::Deserialize;
use serde_json::value::RawValue;
use serde_json::{Value, json};

use crate::policy::{LocalActor, with_actor};
use crate::privacy::disclosure::noting_marked_records;
use crate::refusal::{Refusal, codes};
use crate::route_table::{self, RouteEffect};
use crate::runtime::{CellRuntime, HttpRequest, HttpResponse};
use crate::uploads::sha256_hex;

mod changes;
mod doorway;

use changes::{Document, between, quoted};
pub use doorway::{Doorway, MAX_UNSIGNED};

pub const SUBSCRIBE_PATH: &str = "/v1/subscribe";
pub const CHANGES_PROTOCOL: &str = "norn.live.v2";
pub const SNAPSHOTS_PROTOCOL: &str = "norn.live.v1";
pub const MAX_MESSAGE: usize = 4096;
pub const MAX_SUBSCRIPTIONS: usize = 64;
pub const MAX_PERSON_CONNECTIONS: usize = 16;
pub const PULSE_MS: u64 = 10_000;
pub const QUIET_MS: u64 = 15;
pub const TOO_SLOW_MS: u64 = 60_000;
pub const TOO_SLOW: (u16, &str) = (4408, "reader too slow");

const COMPRESS_FROM: usize = 256;
const MAX_PATH: usize = 512;
const MAX_FIELDS: usize = 128;
const SHARED_FOR_MS: u64 = 250;
const MOVED_RETRIES: usize = 8;
const MAX_SKIPPED_COMMITS: u64 = 8;
const TELL_BEHIND_AFTER_MS: u64 = 1_000;
const MAX_LINES: usize = 1_024;
const MAX_HELD_ANSWERS: usize = 64;
const MAX_LINE_BYTES: usize = 512 * 1_024;
const MAX_HELD_BYTES: usize = 16 * 1_024 * 1_024;
const HELD_STEP: usize = 2 * 1_024 * 1_024;
const SHARED_OVERHEAD: usize = 2 * size_of::<usize>();
const MAX_CACHED_CHANGES: usize = 4;
const MAX_RECENT: usize = 512;
const RECEIPTS_TOGETHER: u64 = 64;
const MAX_WRITERS: usize = 4_096;
const UNREAD: u64 = u64::MAX;
const UNCONFIRMED_BYTES: usize = 16 * 1_024;
const CONFIRM: &str = r#"{"type":"confirm"}"#;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Question {
    pub pathname: String,
    pub query: String,
    pub fields: Option<BTreeSet<String>>,
    pub actor: Option<LocalActor>,
    pub scope: Arc<str>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reply {
    pub status: u16,
    pub body: String,
    pub marked: bool,
}

impl Reply {
    fn moved(&self) -> bool {
        self.refuses(409, "object.snapshot_moved")
    }

    fn refuses(&self, status: u16, code: &str) -> bool {
        #[derive(Deserialize)]
        struct Refused {
            code: String,
        }
        self.status == status
            && serde_json::from_str::<Refused>(&self.body).is_ok_and(|refused| refused.code == code)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Rules {
    pub cell: String,
    pub policy: Option<(u64, String)>,
    pub model: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Written {
    pub kinds: BTreeSet<String>,
    pub key: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Position {
    head: u64,
    rules: Rules,
}

pub trait LiveCell {
    fn now_ms(&self) -> u64;
    fn head(&self) -> u64;
    fn rules(&self) -> Rules;
    fn written_between(&self, after: u64, through: u64) -> Option<Vec<(u64, Written)>>;
    fn ask(&self, question: &Question) -> Reply;

    fn admits(&self, actor: Option<&LocalActor>) -> Result<(), Refusal>;

    fn position(&self) -> Position {
        Position {
            head: self.head(),
            rules: self.rules(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Text {
    text: String,
    unmarked: bool,
}

impl Text {
    #[must_use]
    pub const fn is_unmarked(&self) -> bool {
        self.unmarked
    }

    #[must_use]
    pub const fn may_be_compressed(&self) -> bool {
        self.unmarked && self.text.len() >= COMPRESS_FROM
    }
}

impl std::ops::Deref for Text {
    type Target = str;

    fn deref(&self) -> &str {
        &self.text
    }
}

impl std::fmt::Display for Text {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.text)
    }
}

impl From<String> for Text {
    fn from(text: String) -> Self {
        Self {
            text,
            unmarked: false,
        }
    }
}

impl From<Text> for String {
    fn from(message: Text) -> Self {
        message.text
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outgoing {
    Message(Text),
    Renew { id: String, token: String },
    Close { code: u16, reason: &'static str },
}

const EXPIRED: Outgoing = Outgoing::Close {
    code: 4401,
    reason: "token expired",
};

const ACCESS_ENDED: (u16, &str) = (4401, "access ended");
const ACCESS_UNKNOWN: (u16, &str) = (1013, "access could not be checked");

const ENDED: Outgoing = Outgoing::Close {
    code: ACCESS_ENDED.0,
    reason: ACCESS_ENDED.1,
};

#[must_use]
pub fn closing(refusal: &Refusal) -> (u16, &'static str) {
    if refusal.code == codes::NO_ACTIVE_ACCESS {
        ACCESS_ENDED
    } else {
        ACCESS_UNKNOWN
    }
}

fn turned_away(cell: &dyn LiveCell, actor: Option<&LocalActor>) -> Option<Vec<Outgoing>> {
    let refusal = cell.admits(actor).err()?;
    let (code, reason) = closing(&refusal);
    Some(vec![Outgoing::Close { code, reason }])
}

fn closes(out: &[Outgoing]) -> bool {
    matches!(out.last(), Some(Outgoing::Close { .. }))
}

struct Answer {
    status: u16,
    ended: bool,
    marked: bool,
    digest: String,
    keep: &'static str,
    at: u64,
    body: Option<String>,
}

fn short_digest(text: &str) -> String {
    let full = sha256_hex(text.as_bytes());
    full.get(..24).unwrap_or(&full).to_owned()
}

impl Answer {
    fn new(reply: Reply, question: &Question, at: u64) -> Self {
        let ended = reply.refuses(403, codes::NO_ACTIVE_ACCESS);
        let Reply {
            status,
            mut body,
            marked,
        } = reply;
        let mut document = Document::parse(&body);
        if let Some(fields) = &question.fields
            && let Some(document) = &mut document
        {
            document.keep_fields(fields);
            body.clear();
            document.write(&mut body);
        }
        body.shrink_to_fit();
        let readable = document.is_some() || serde_json::from_str::<&RawValue>(&body).is_ok();
        let records = question.pathname.starts_with("/v1/objects/");
        let restricted = document.is_none_or(|document| document.holds_restricted_values());
        let marked = marked || restricted || status != 200;
        let keep = match status {
            200 if records && !marked => "device",
            200 => "memory",
            _ => "none",
        };
        let scope = &question.scope;
        Self {
            status,
            ended,
            marked,
            digest: short_digest(&format!("{scope}\n{status}\n{body}")),
            keep,
            at,
            body: readable.then_some(body),
        }
    }

    fn size(&self) -> usize {
        self.body
            .as_ref()
            .map_or(0, String::capacity)
            .saturating_add(self.digest.capacity())
            .saturating_add(size_of::<Self>())
            .saturating_add(SHARED_OVERHEAD)
    }

    fn snapshot(&self, id: &str, changes: bool) -> String {
        let Self {
            status,
            digest,
            keep,
            at,
            body,
            ..
        } = self;
        let id = quoted(id);
        let body = body.as_deref().unwrap_or("null");
        let version = if changes {
            format!(r#""at":{at},"keep":"{keep}","#)
        } else {
            String::new()
        };
        format!(
            r#"{{"type":"snapshot","id":{id},"status":{status},"digest":"{digest}",{version}"body":{body}}}"#
        )
    }

    fn change(&self, id: &str, from: &str, ops: &str) -> String {
        let Self {
            digest, keep, at, ..
        } = self;
        let id = quoted(id);
        format!(
            r#"{{"type":"change","id":{id},"from":"{from}","digest":"{digest}","at":{at},"keep":"{keep}","ops":{ops}}}"#
        )
    }
}

#[derive(Clone, Copy)]
struct Read {
    epoch: u64,
    seq: u64,
    at: u64,
}

struct Difference {
    from: String,
    to: String,
    ops: Option<Arc<str>>,
}

impl Difference {
    fn size(&self) -> usize {
        self.ops
            .as_ref()
            .map_or(0, |ops| ops.len().saturating_add(SHARED_OVERHEAD))
            .saturating_add(self.from.capacity())
            .saturating_add(self.to.capacity())
    }
}

#[derive(Clone, Copy)]
struct Missed {
    next: u64,
    skip: u64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Ask {
    Now,
    WhenDue,
}

#[derive(Default)]
struct Held {
    read: Option<Read>,
    missed: Option<Missed>,
    answers: VecDeque<Arc<Answer>>,
    differences: VecDeque<Difference>,
}

impl Held {
    fn size(&self) -> usize {
        let answers: usize = self.answers.iter().map(|answer| answer.size()).sum();
        let differences: usize = self.differences.iter().map(Difference::size).sum();
        let places = self
            .answers
            .capacity()
            .saturating_mul(size_of::<Arc<Answer>>())
            .saturating_add(
                self.differences
                    .capacity()
                    .saturating_mul(size_of::<Difference>()),
            );
        size_of::<Line>()
            .saturating_add(SHARED_OVERHEAD)
            .saturating_add(answers)
            .saturating_add(differences)
            .saturating_add(places)
    }

    fn keep_latest(&mut self) {
        let latest = self.answers.pop_back();
        self.answers = latest.into_iter().collect();
        self.differences = VecDeque::new();
    }

    fn keep(&mut self, answer: &Arc<Answer>) {
        self.answers.push_back(Arc::clone(answer));
        while self.answers.len() > 1
            && (self.answers.len() > MAX_HELD_ANSWERS || self.size() > MAX_LINE_BYTES)
        {
            self.answers.pop_front();
        }
    }
}

struct Line {
    question: Question,
    used: AtomicU64,
    bytes: AtomicUsize,
    held: Mutex<Held>,
}

impl Line {
    fn held(&self) -> MutexGuard<'_, Held> {
        self.held.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn since(&self, digest: &str) -> Option<Arc<Answer>> {
        self.held()
            .answers
            .iter()
            .filter(|answer| answer.digest == digest)
            .max_by_key(|answer| answer.marked)
            .map(Arc::clone)
    }
}

impl LiveReads {
    fn difference(&self, line: &Line, from: &Answer, to: &Answer) -> Option<Arc<str>> {
        if from.status != 200 || to.status != 200 {
            return None;
        }
        let mut held = line.held();
        if let Some(known) = held
            .differences
            .iter()
            .find(|known| known.from == from.digest && known.to == to.digest)
        {
            return known.ops.as_ref().map(Arc::clone);
        }
        let ops = from
            .body
            .as_deref()
            .zip(to.body.as_deref())
            .and_then(|(before, after)| between(before, after))
            .map(Arc::from);
        if held.differences.len() >= MAX_CACHED_CHANGES {
            held.differences.pop_front();
        }
        held.differences.push_back(Difference {
            from: from.digest.clone(),
            to: to.digest.clone(),
            ops: ops.as_ref().map(Arc::clone),
        });
        self.weigh(line, &held);
        ops
    }

    fn weigh(&self, line: &Line, held: &Held) {
        let now = held.size();
        self.bytes.fetch_add(now, Ordering::AcqRel);
        let before = line.bytes.swap(now, Ordering::AcqRel);
        self.bytes.fetch_sub(before, Ordering::AcqRel);
    }

    fn over_limit(&self) -> bool {
        self.bytes.load(Ordering::Acquire) > MAX_HELD_BYTES
    }

    fn drop_unused(&self, lines: &mut Vec<Arc<Line>>) -> bool {
        let oldest = lines
            .iter()
            .enumerate()
            .filter(|(_, line)| Arc::strong_count(line) == 1)
            .min_by_key(|(_, line)| line.used.load(Ordering::Acquire))
            .map(|(index, _)| index);
        let Some(oldest) = oldest else {
            return false;
        };
        let dropped = lines.swap_remove(oldest);
        self.bytes
            .fetch_sub(dropped.bytes.load(Ordering::Acquire), Ordering::AcqRel);
        true
    }

    fn stay_within_limit(&self) {
        let trimmed = self.trimmed.load(Ordering::Acquire);
        if !self.over_limit()
            || self.bytes.load(Ordering::Acquire) <= trimmed.saturating_add(HELD_STEP)
        {
            return;
        }
        let mut lines = self.lines.lock().unwrap_or_else(PoisonError::into_inner);
        while self.over_limit() && self.drop_unused(&mut lines) {}
        let mut oldest_first = lines.iter().collect::<Vec<_>>();
        oldest_first.sort_by_cached_key(|line| line.used.load(Ordering::Acquire));
        for line in oldest_first {
            if !self.over_limit() {
                break;
            }
            if let Ok(mut held) = line.held.try_lock() {
                held.keep_latest();
                self.weigh(line, &held);
            }
        }
        let left = self.bytes.load(Ordering::Acquire);
        self.trimmed.store(
            if left > MAX_HELD_BYTES { left } else { 0 },
            Ordering::Release,
        );
    }
}

#[derive(Debug, Clone, Copy, Default)]
struct Glance {
    gaps: u64,
    seq: u64,
}

#[derive(Default)]
struct Recent {
    gaps: u64,
    from: u64,
    to: u64,
    rows: VecDeque<(u64, Arc<Written>)>,
}

#[derive(Default)]
struct Writers {
    others: u64,
    last: BTreeMap<Option<String>, u64>,
}

impl Writers {
    fn wrote(&mut self, writer: Option<&str>, seq: u64) {
        let latest = seq.max(self.others);
        self.last
            .entry(writer.map(str::to_owned))
            .and_modify(|held| *held = (*held).max(seq))
            .or_insert(latest);
        while self.last.len() > MAX_WRITERS {
            let oldest = self.last.iter().min_by_key(|(_, seq)| **seq);
            let Some((oldest, seq)) = oldest.map(|(writer, seq)| (writer.clone(), *seq)) else {
                break;
            };
            self.last.remove(&oldest);
            self.others = self.others.max(seq);
        }
    }
}

#[derive(Default)]
pub struct LiveReads {
    epoch: AtomicU64,
    lines: Mutex<Vec<Arc<Line>>>,
    bytes: AtomicUsize,
    trimmed: AtomicUsize,
    recent: Mutex<Recent>,
    turn: Mutex<()>,
    writers: Mutex<Writers>,
}

impl LiveReads {
    pub fn committed_since(
        &self,
        before: &Position,
        cell: &dyn LiveCell,
        writer: Option<&str>,
    ) -> bool {
        let now = cell.position();
        let moved = now.head == 0 || now != *before;
        if moved {
            self.committed(cell, writer);
        }
        moved
    }

    pub fn committed(&self, cell: &dyn LiveCell, writer: Option<&str>) {
        let mut recent = self.recent.lock().unwrap_or_else(PoisonError::into_inner);
        let head = cell.head();
        self.writers
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .wrote(writer, if head == 0 { UNREAD } else { head });
        if recent.to == 0 {
            recent.from = head.saturating_sub(1);
            recent.to = recent.from;
        }
        let written = (head > 0)
            .then(|| cell.written_between(recent.to, head))
            .flatten();
        recent.to = recent.to.max(head);
        if let Some(written) = written {
            let written = written.into_iter().map(|(at, row)| (at, Arc::new(row)));
            recent.rows.extend(written);
        } else {
            recent.rows.clear();
            recent.from = recent.to;
            recent.gaps = recent.gaps.saturating_add(1);
        }
        while recent.rows.len() > MAX_RECENT {
            if let Some((seq, _)) = recent.rows.pop_front() {
                recent.from = seq;
            }
        }
        drop(recent);
        self.counted();
    }

    pub fn counted(&self) {
        self.epoch.fetch_add(1, Ordering::AcqRel);
    }

    fn written_after(&self, last: Glance) -> (Glance, Option<Vec<Arc<Written>>>) {
        let recent = self.recent.lock().unwrap_or_else(PoisonError::into_inner);
        let whole = last.gaps == recent.gaps && last.seq >= recent.from;
        let written = whole.then(|| {
            let rows = recent.rows.iter().filter(|(at, _)| *at > last.seq);
            rows.map(|(_, row)| Arc::clone(row)).collect()
        });
        let glance = Glance {
            gaps: recent.gaps,
            seq: recent.to,
        };
        (glance, written)
    }

    fn last_write_of(&self, person: Option<&LocalActor>, cell: &dyn LiveCell) -> u64 {
        let person = person.map(|actor| actor.user_id.clone());
        let mut writers = self.writers.lock().unwrap_or_else(PoisonError::into_inner);
        let Writers { others, last } = &mut *writers;
        let known = last.get_mut(&person).unwrap_or(others);
        if *known == UNREAD {
            let head = cell.head();
            if head > 0 {
                *known = head;
            }
        }
        *known
    }

    #[must_use]
    pub fn epoch(&self) -> u64 {
        self.epoch.load(Ordering::Acquire)
    }

    fn line(&self, question: Question, now: u64) -> Arc<Line> {
        let mut lines = self.lines.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(known) = lines.iter().find(|line| line.question == question) {
            known.used.store(now, Ordering::Release);
            return Arc::clone(known);
        }
        while lines.len() >= MAX_LINES && self.drop_unused(&mut lines) {}
        let line = Arc::new(Line {
            question,
            used: AtomicU64::new(now),
            bytes: AtomicUsize::new(0),
            held: Mutex::default(),
        });
        lines.push(Arc::clone(&line));
        line
    }

    fn answer(&self, line: &Line, cell: &dyn LiveCell, ask: Ask) -> Option<(Arc<Answer>, u64)> {
        let answer = self.read(line, cell, ask);
        self.stay_within_limit();
        answer
    }

    fn read(&self, line: &Line, cell: &dyn LiveCell, ask: Ask) -> Option<(Arc<Answer>, u64)> {
        let mut held = line.held();
        let now = cell.now_ms();
        if let Some(read) = held.read
            && read.epoch == self.epoch()
            && read.seq == cell.head()
            && now.saturating_sub(read.at) < SHARED_FOR_MS
            && let Some(latest) = held.answers.back()
        {
            return Some((Arc::clone(latest), read.seq));
        }
        if ask == Ask::WhenDue && held.missed.is_some_and(|missed| self.epoch() < missed.next) {
            return None;
        }
        let mut retries = MOVED_RETRIES;
        loop {
            let epoch = self.epoch();
            let seq = cell.head();
            let reply = cell.ask(&line.question);
            if reply.moved() && cell.head() != seq {
                if retries > 0 {
                    retries = retries.saturating_sub(1);
                    continue;
                }
                let skip = held
                    .missed
                    .map_or(1, |missed| missed.skip.saturating_mul(2))
                    .min(MAX_SKIPPED_COMMITS);
                held.missed = Some(Missed {
                    next: self.epoch().saturating_add(skip),
                    skip,
                });
                return None;
            }
            let answer = Arc::new(Answer::new(reply, &line.question, now));
            held.missed = None;
            held.read = Some(Read {
                epoch,
                seq,
                at: now,
            });
            line.used.store(now, Ordering::Release);
            if let Some(latest) = held.answers.back()
                && latest.digest == answer.digest
                && latest.marked == answer.marked
            {
                return Some((Arc::clone(latest), seq));
            }
            held.keep(&answer);
            self.weigh(line, &held);
            return Some((answer, seq));
        }
    }
}

impl<E: SqlEngine> LiveCell for CellRuntime<E> {
    fn admits(&self, actor: Option<&LocalActor>) -> Result<(), Refusal> {
        with_actor(actor, || self.host().admit_request())
    }

    fn now_ms(&self) -> u64 {
        self.clock_ms()
    }

    fn head(&self) -> u64 {
        self.head_commit_seq().unwrap_or(0)
    }

    fn rules(&self) -> Rules {
        Rules {
            cell: self.scope().key(),
            policy: self.host().authorizer.authority_identity(),
            model: self.active_definitions_version().ok().flatten(),
        }
    }

    fn written_between(&self, after: u64, through: u64) -> Option<Vec<(u64, Written)>> {
        let most = u64::try_from(MAX_RECENT).unwrap_or(u64::MAX);
        if through.checked_sub(after)? > most {
            return None;
        }
        let cell = self.host().cell().ok()?;
        let reader = cell.owner().read();
        let model = reader.model();
        let names = model
            .object_types()
            .map(|kind| kind.name.as_str())
            .chain(model.interfaces().map(|kind| kind.name.as_str()))
            .collect::<Vec<_>>();
        let mut written = Vec::new();
        let mut last = after;
        while last < through {
            let next = last.saturating_add(RECEIPTS_TOGETHER).min(through);
            for receipt in reader.receipts_between(last, next).ok()?? {
                let at = receipt.body.commit_seq;
                if written.len().saturating_add(receipt.body.written.len()) > MAX_RECENT {
                    return None;
                }
                written.extend(receipt.body.written.into_iter().map(|row| {
                    let kinds = names
                        .iter()
                        .filter(|name| model.is_a(&row.object_type, name))
                        .map(|name| (*name).to_owned())
                        .collect();
                    (
                        at,
                        Written {
                            kinds,
                            key: row.key,
                        },
                    )
                }));
            }
            last = next;
        }
        Some(written)
    }

    fn ask(&self, question: &Question) -> Reply {
        let request = HttpRequest {
            method: "GET".to_owned(),
            path: question.pathname.clone(),
            query: question.query.clone(),
            headers: BTreeMap::new(),
            body: String::new(),
        };
        let (HttpResponse { status, body, .. }, marked) =
            noting_marked_records(|| self.dispatch(&request, question.actor.as_ref()));
        Reply {
            status,
            body,
            marked: marked || !question.reads_records(),
        }
    }
}

#[derive(Clone, Copy)]
struct Behind {
    since: u64,
    told: bool,
}

struct Subscription {
    line: Arc<Line>,
    sent: Option<Arc<Answer>>,
    seen: u64,
    covers: Option<u64>,
    behind: Option<Behind>,
}

pub struct LiveSession {
    changes: bool,
    actor: Option<LocalActor>,
    rules: Option<Rules>,
    scope: Arc<str>,
    glanced: Glance,
    unconfirmed: usize,
    asked: bool,
    due: VecDeque<String>,
    subscriptions: BTreeMap<String, Subscription>,
}

impl Question {
    fn reads_records(&self) -> bool {
        self.pathname
            .strip_prefix("/v1/objects/")
            .is_some_and(|route| route.split('/').count() <= 2)
    }

    fn likely_changed_by(&self, written: &[Arc<Written>]) -> bool {
        let Some(route) = self
            .pathname
            .strip_prefix("/v1/objects/")
            .filter(|route| !route.contains('%'))
        else {
            return true;
        };
        let (kind, key) = route
            .split_once('/')
            .map_or((route, None), |(kind, key)| (kind, Some(key)));
        written
            .iter()
            .any(|row| row.kinds.contains(kind) && key.is_none_or(|key| row.key == key))
    }
}

#[derive(Deserialize)]
struct Subscribe {
    path: String,
    #[serde(default)]
    fields: Option<BTreeSet<String>>,
    #[serde(default)]
    since: Option<String>,
}

fn refused(id: Option<&str>, code: &str, message: &str) -> Vec<Outgoing> {
    vec![Outgoing::Message(
        json!({ "type": "refused", "id": id, "code": code, "message": message })
            .to_string()
            .into(),
    )]
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"_.:-".contains(&byte))
}

fn before_fragment(text: &str) -> &str {
    text.split_once('#').map_or(text, |(before, _)| before)
}

fn subscribable(path: &str) -> Option<(String, String)> {
    if path.len() > MAX_PATH || !path.starts_with("/v1/") || path.starts_with(SUBSCRIBE_PATH) {
        return None;
    }
    let (pathname, query) = path.split_once('?').unwrap_or((path, ""));
    let pathname = before_fragment(pathname);
    let query = before_fragment(query);
    let commits = route_table::effect("GET", pathname) == Some(RouteEffect::Commits);
    let marked = crate::runtime::parse_query(query).contains_key("seen");
    (!pathname.contains("..") && !commits && !marked)
        .then(|| (pathname.to_owned(), query.to_owned()))
}

impl LiveSession {
    pub fn admitted(
        protocol: Option<&str>,
        actor: Option<LocalActor>,
        cell: &dyn LiveCell,
    ) -> Result<Self, Refusal> {
        cell.admits(actor.as_ref())?;
        Ok(Self {
            changes: protocol == Some(CHANGES_PROTOCOL),
            actor,
            rules: None,
            scope: Arc::from(""),
            glanced: Glance::default(),
            unconfirmed: 0,
            asked: false,
            due: VecDeque::new(),
            subscriptions: BTreeMap::new(),
        })
    }

    #[must_use]
    pub fn person(&self) -> Option<&str> {
        self.actor.as_ref().map(|actor| actor.user_id.as_str())
    }

    #[must_use]
    pub const fn keeps_up(&self) -> bool {
        !self.asked || self.unconfirmed < UNCONFIRMED_BYTES
    }

    #[must_use]
    pub fn confirms(message: &str) -> bool {
        serde_json::from_str::<Value>(message)
            .is_ok_and(|message| message.get("type").and_then(Value::as_str) == Some("confirmed"))
    }

    pub const fn sent(&mut self, bytes: usize) -> Option<&'static str> {
        self.unconfirmed = self.unconfirmed.saturating_add(bytes);
        if !self.changes || self.asked || self.unconfirmed < UNCONFIRMED_BYTES {
            return None;
        }
        self.asked = true;
        self.unconfirmed = 0;
        Some(CONFIRM)
    }

    pub fn receive(
        &mut self,
        reads: &LiveReads,
        cell: &dyn LiveCell,
        message: &str,
    ) -> Vec<Outgoing> {
        let Ok(message) = serde_json::from_str::<Value>(message) else {
            return vec![Outgoing::Close {
                code: 1007,
                reason: "not JSON",
            }];
        };
        let mut out = if self.rules.as_ref() == Some(&cell.rules()) {
            turned_away(cell, self.actor.as_ref()).unwrap_or_default()
        } else {
            self.refresh(reads, cell)
        };
        if closes(&out) {
            return out;
        }
        out.extend(self.take_message(reads, cell, message));
        out
    }

    fn rebind(
        &mut self,
        reads: &LiveReads,
        cell: &dyn LiveCell,
        actor: Option<LocalActor>,
        rules: Rules,
    ) -> Vec<Outgoing> {
        if let Some(closing) = turned_away(cell, actor.as_ref()) {
            self.actor = actor;
            self.rules = None;
            return closing;
        }
        self.scope = Arc::from(short_digest(&format!("{actor:?}\n{rules:?}")));
        self.actor = actor;
        for subscription in self.subscriptions.values_mut() {
            let question = Question {
                actor: self.actor.clone(),
                scope: Arc::clone(&self.scope),
                ..subscription.line.question.clone()
            };
            subscription.line = reads.line(question, cell.now_ms());
            subscription.sent = None;
        }
        let access = json!({ "type": "access", "scope": &*self.scope, "model": rules.model });
        self.rules = Some(rules);
        if self.changes {
            vec![Outgoing::Message(access.to_string().into())]
        } else {
            Vec::new()
        }
    }

    fn take_message(
        &mut self,
        reads: &LiveReads,
        cell: &dyn LiveCell,
        message: Value,
    ) -> Vec<Outgoing> {
        let kind = message.get("type").and_then(Value::as_str);
        if self.changes && kind == Some("confirmed") {
            self.asked = false;
            let ask = self.sent(0).map(|ask| Text::from(ask.to_owned()));
            return ask.map(Outgoing::Message).into_iter().collect();
        }
        let Some(id) = message
            .get("id")
            .and_then(Value::as_str)
            .filter(|id| valid_id(id))
            .map(str::to_owned)
        else {
            return refused(
                None,
                "live.invalid_id",
                "a subscription id is 1 to 64 letters, digits or _.:-",
            );
        };
        match kind {
            Some("unsubscribe") => {
                self.subscriptions.remove(&id);
                Vec::new()
            }
            Some("subscribe") => self.open(reads, cell, id, message),
            Some("catchUp") if self.changes => self.catch_up(reads, cell, &id),
            Some("renew") if self.changes => {
                let token = message.get("token").and_then(Value::as_str);
                token.map_or_else(
                    || {
                        refused(
                            Some(&id),
                            "live.unknown_message",
                            "renew carries a fresh token",
                        )
                    },
                    |token| {
                        vec![Outgoing::Renew {
                            id: id.clone(),
                            token: token.to_owned(),
                        }]
                    },
                )
            }
            Some(_) | None => refused(
                Some(&id),
                "live.unknown_message",
                "messages are subscribe or unsubscribe",
            ),
        }
    }

    fn catch_up(&mut self, reads: &LiveReads, cell: &dyn LiveCell, id: &str) -> Vec<Outgoing> {
        let own = reads.last_write_of(self.actor.as_ref(), cell);
        let mut out = self.refresh_where(reads, cell, |held| held.covers < Some(own));
        if closes(&out) {
            return out;
        }
        if self
            .subscriptions
            .values()
            .any(|held| held.covers < Some(own))
        {
            out.extend(refused(
                Some(id),
                "live.still_moving",
                "an answer kept changing while it was read, ask again",
            ));
            return out;
        }
        let id = quoted(id);
        out.push(Outgoing::Message(
            format!(r#"{{"type":"caughtUp","id":{id}}}"#).into(),
        ));
        out
    }

    fn open(
        &mut self,
        reads: &LiveReads,
        cell: &dyn LiveCell,
        id: String,
        message: Value,
    ) -> Vec<Outgoing> {
        let request = serde_json::from_value::<Subscribe>(message)
            .ok()
            .filter(|request| {
                request
                    .fields
                    .as_ref()
                    .is_none_or(|fields| fields.len() <= MAX_FIELDS)
            });
        let Some((request, (pathname, query))) = request.and_then(|request| {
            let route = subscribable(&request.path)?;
            Some((request, route))
        }) else {
            return refused(
                Some(&id),
                "live.not_subscribable",
                "a subscription names one of this cell's GET routes, without `seen`",
            );
        };
        if !self.subscriptions.contains_key(&id) && self.subscriptions.len() >= MAX_SUBSCRIPTIONS {
            return refused(
                Some(&id),
                "live.too_many_subscriptions",
                &format!("at most {MAX_SUBSCRIPTIONS} subscriptions per socket"),
            );
        }
        let question = Question {
            pathname,
            query,
            fields: request.fields.filter(|_| self.changes),
            actor: self.actor.clone(),
            scope: Arc::clone(&self.scope),
        };
        let seen = reads.epoch();
        let line = reads.line(question, cell.now_ms());
        let sent = request.since.filter(|_| self.changes).and_then(|digest| {
            line.since(&digest).or_else(|| {
                let (now, _) = reads.answer(&line, cell, Ask::Now)?;
                Some(now).filter(|now| now.digest == digest)
            })
        });
        let mut subscription = Subscription {
            line,
            sent,
            seen,
            covers: None,
            behind: None,
        };
        let resumed = subscription.sent.is_some();
        let mut out = self.update((reads, cell), &id, &mut subscription, Ask::Now);
        if resumed
            && subscription.behind.is_none()
            && out.is_empty()
            && let Some(held) = &subscription.sent
        {
            out.push(Outgoing::Message(
                held.change(&id, &held.digest, "[]").into(),
            ));
        }
        self.subscriptions.insert(id, subscription);
        out
    }

    fn update(
        &self,
        (reads, cell): (&LiveReads, &dyn LiveCell),
        id: &str,
        subscription: &mut Subscription,
        ask: Ask,
    ) -> Vec<Outgoing> {
        let Some((answer, covers)) = reads.answer(&subscription.line, cell, ask) else {
            subscription.behind.get_or_insert_with(|| Behind {
                since: cell.now_ms(),
                told: false,
            });
            return Vec::new();
        };
        subscription.covers = Some(covers);
        let told = subscription.behind.take().is_some_and(|behind| behind.told);
        if answer.status == 401 {
            return vec![EXPIRED];
        }
        if answer.ended {
            return vec![ENDED];
        }
        let sent = subscription.sent.replace(Arc::clone(&answer));
        let ops = match &sent {
            Some(held) if held.digest == answer.digest => {
                if !told && (!self.changes || held.keep == answer.keep) {
                    return Vec::new();
                }
                Some(answer.change(id, &held.digest, "[]"))
            }
            Some(held) if self.changes => reads
                .difference(&subscription.line, held, &answer)
                .map(|ops| answer.change(id, &held.digest, &ops)),
            Some(_) | None => None,
        };
        let marked = answer.marked || (ops.is_some() && sent.is_some_and(|held| held.marked));
        vec![Outgoing::Message(Text {
            text: ops.unwrap_or_else(|| answer.snapshot(id, self.changes)),
            unmarked: !marked,
        })]
    }

    pub fn begin_likely(&mut self, reads: &LiveReads, cell: &dyn LiveCell) -> Vec<Outgoing> {
        let (glance, recent) = reads.written_after(self.glanced);
        self.glanced = glance;
        let rebound = self.follow_rules(reads, cell);
        let moved = rebound.is_some();
        let wanted = |held: &Subscription| {
            moved
                || held.behind.is_some()
                || recent
                    .as_ref()
                    .is_none_or(|written| held.line.question.likely_changed_by(written))
        };
        let (records, others): (Vec<_>, Vec<_>) = self
            .subscriptions
            .iter()
            .filter(|(_, held)| wanted(held))
            .partition(|(_, held)| held.line.question.pathname.starts_with("/v1/objects/"));
        self.due = records
            .into_iter()
            .chain(others)
            .map(|(id, _)| id.clone())
            .collect();
        let mut out = rebound.unwrap_or_default();
        if closes(&out) {
            self.due.clear();
        } else if self.due.is_empty() {
            self.tell_behind(cell, false, &mut out);
        }
        out
    }

    pub fn next_likely(&mut self, reads: &LiveReads, cell: &dyn LiveCell) -> Option<Vec<Outgoing>> {
        let (id, mut subscription) = loop {
            let id = self.due.pop_front()?;
            if let Some(found) = self.subscriptions.remove_entry(&id) {
                break found;
            }
        };
        subscription.seen = reads.epoch();
        let mut out = self.update((reads, cell), &id, &mut subscription, Ask::WhenDue);
        self.subscriptions.insert(id, subscription);
        if closes(&out) {
            self.due.clear();
        } else if self.due.is_empty() {
            self.tell_behind(cell, false, &mut out);
        }
        Some(out)
    }

    pub fn refresh_likely(&mut self, reads: &LiveReads, cell: &dyn LiveCell) -> Vec<Outgoing> {
        let mut out = self.begin_likely(reads, cell);
        while let Some(next) = self.next_likely(reads, cell) {
            out.extend(next);
        }
        out
    }

    fn follow_rules(&mut self, reads: &LiveReads, cell: &dyn LiveCell) -> Option<Vec<Outgoing>> {
        let rules = cell.rules();
        if self.rules.as_ref() == Some(&rules) {
            return turned_away(cell, self.actor.as_ref());
        }
        let actor = self.actor.clone();
        Some(self.rebind(reads, cell, actor, rules))
    }

    pub fn refresh(&mut self, reads: &LiveReads, cell: &dyn LiveCell) -> Vec<Outgoing> {
        self.refresh_where(reads, cell, |_| true)
    }

    #[must_use]
    pub fn behind(&self) -> bool {
        self.subscriptions
            .values()
            .any(|held| held.behind.is_some())
    }

    pub fn refresh_behind(&mut self, reads: &LiveReads, cell: &dyn LiveCell) -> Vec<Outgoing> {
        self.refresh_where(reads, cell, |held| held.behind.is_some())
    }

    fn tell_behind(&mut self, cell: &dyn LiveCell, again: bool, out: &mut Vec<Outgoing>) {
        if !self.changes || closes(out) {
            return;
        }
        let now = cell.now_ms();
        for (id, subscription) in &mut self.subscriptions {
            let Some(behind) = &mut subscription.behind else {
                continue;
            };
            let long = now.saturating_sub(behind.since) >= TELL_BEHIND_AFTER_MS;
            if again || (long && !behind.told) {
                behind.told = true;
                let (id, since) = (quoted(id), behind.since);
                out.push(Outgoing::Message(
                    format!(r#"{{"type":"behind","id":{id},"since":{since}}}"#).into(),
                ));
            }
        }
    }

    fn refresh_where(
        &mut self,
        reads: &LiveReads,
        cell: &dyn LiveCell,
        wanted: impl Fn(&Subscription) -> bool,
    ) -> Vec<Outgoing> {
        let mut out = self.update_where((reads, cell), Ask::Now, wanted);
        self.tell_behind(cell, false, &mut out);
        out
    }

    fn update_where(
        &mut self,
        (reads, cell): (&LiveReads, &dyn LiveCell),
        ask: Ask,
        wanted: impl Fn(&Subscription) -> bool,
    ) -> Vec<Outgoing> {
        let epoch = reads.epoch();
        let rebound = self.follow_rules(reads, cell);
        let moved = rebound.is_some();
        let mut out = rebound.unwrap_or_default();
        if closes(&out) {
            return out;
        }
        let mut subscriptions = std::mem::take(&mut self.subscriptions);
        for (id, subscription) in &mut subscriptions {
            if !moved && !wanted(subscription) {
                continue;
            }
            subscription.seen = epoch;
            out.extend(self.update((reads, cell), id, subscription, ask));
            if closes(&out) {
                break;
            }
        }
        self.subscriptions = subscriptions;
        out
    }

    #[must_use]
    pub fn overdue(&self, reads: &LiveReads) -> bool {
        let epoch = reads.epoch();
        self.subscriptions.values().any(|held| held.seen < epoch)
    }

    pub fn refresh_oldest(&mut self, reads: &LiveReads, cell: &dyn LiveCell) -> Vec<Outgoing> {
        if self.rules.as_ref() != Some(&cell.rules()) {
            return self.refresh(reads, cell);
        }
        let turn = match reads.turn.try_lock() {
            Ok(turn) => turn,
            Err(TryLockError::Poisoned(turn)) => turn.into_inner(),
            Err(TryLockError::WouldBlock) => return Vec::new(),
        };
        let epoch = reads.epoch();
        let oldest = self
            .subscriptions
            .iter()
            .filter(|(_, held)| held.seen < epoch)
            .min_by_key(|(_, held)| held.seen)
            .map(|(id, _)| id.clone());
        let Some((id, mut subscription)) =
            oldest.and_then(|id| self.subscriptions.remove_entry(&id))
        else {
            return Vec::new();
        };
        subscription.seen = epoch;
        let mut out = self.update((reads, cell), &id, &mut subscription, Ask::WhenDue);
        drop(turn);
        self.subscriptions.insert(id, subscription);
        self.tell_behind(cell, false, &mut out);
        out
    }

    pub fn pulse(&mut self, reads: &LiveReads, cell: &dyn LiveCell) -> Vec<Outgoing> {
        let at = cell.now_ms();
        let mut out = self.update_where((reads, cell), Ask::Now, |_| true);
        self.tell_behind(cell, true, &mut out);
        if self.changes && !self.behind() && !closes(&out) {
            out.push(Outgoing::Message(
                format!(r#"{{"type":"current","at":{at}}}"#).into(),
            ));
        }
        out
    }

    pub fn renew(
        &mut self,
        reads: &LiveReads,
        cell: &dyn LiveCell,
        actor: Option<LocalActor>,
    ) -> Vec<Outgoing> {
        let mut out = self.hold(reads, cell, actor);
        out.extend(self.pulse(reads, cell));
        out
    }

    pub fn hold(
        &mut self,
        reads: &LiveReads,
        cell: &dyn LiveCell,
        actor: Option<LocalActor>,
    ) -> Vec<Outgoing> {
        if self.actor == actor && self.rules.is_some() {
            return Vec::new();
        }
        let mut out = self.rebind(reads, cell, actor, cell.rules());
        if closes(&out) {
            return out;
        }
        out.extend(self.refresh(reads, cell));
        out
    }
}
