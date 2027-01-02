use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering};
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

mod budget;
mod budget_core;
mod changes;
mod doorway;
#[cfg(all(feature = "http-server", not(target_arch = "wasm32")))]
mod frames_core;
#[cfg(all(feature = "http-server", not(target_arch = "wasm32")))]
mod inbox;
#[cfg(all(feature = "http-server", not(target_arch = "wasm32")))]
mod outbox;
#[cfg(all(feature = "http-server", not(target_arch = "wasm32")))]
mod pack;
#[cfg(all(feature = "http-server", not(target_arch = "wasm32")))]
mod room;
#[cfg(all(feature = "http-server", not(target_arch = "wasm32")))]
mod sign_in;
mod text;

pub use budget::{HeldBudget, HeldUse};
use budget::{Pinned, Shelf, hit};
use budget_core::Ticket;
use changes::{Document, quoted};
pub use doorway::{Doorway, MAX_UNSIGNED};
#[cfg(all(feature = "http-server", not(target_arch = "wasm32")))]
pub use inbox::{Inbox, MAX_WAITING_MESSAGES};
#[cfg(all(feature = "http-server", not(target_arch = "wasm32")))]
pub use outbox::{Next, OUTBOX_BYTES, Outbox, Outlet};
#[cfg(all(feature = "http-server", not(target_arch = "wasm32")))]
pub use pack::Frame;
#[cfg(all(feature = "http-server", not(target_arch = "wasm32")))]
pub use room::{LiveRoom, Moment, Opened, Pause, Renewal, Seats, Slice};
#[cfg(all(feature = "http-server", not(target_arch = "wasm32")))]
pub use sign_in::{Asserted, SignIn};
use text::{Memory, Shared};
pub use text::{Purpose, Text};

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
pub const SIGNED_OUT: (u16, &str) = (4401, "token expired");

const MAX_PATH: usize = 512;
const MAX_FIELDS: usize = 128;
const SHARED_FOR_MS: u64 = 250;
const MOVED_RETRIES: usize = 8;
const MAX_SKIPPED_COMMITS: u64 = 8;
const TELL_BEHIND_AFTER_MS: u64 = 1_000;
const MAX_HELD_ANSWERS: usize = 64;
const MAX_LINE_BYTES: usize = 512 * 1_024;
const SHARED_OVERHEAD: usize = 2 * size_of::<usize>();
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
    pub access: Arc<Access>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Access {
    actor: Option<LocalActor>,
    rules: Option<Rules>,
    revocation_epochs: (u64, u64),
    scope: String,
}

impl Access {
    fn unchecked(actor: Option<LocalActor>) -> Arc<Self> {
        Arc::new(Self {
            actor,
            rules: None,
            revocation_epochs: (0, 0),
            scope: String::new(),
        })
    }

    fn checked(
        actor: Option<LocalActor>,
        rules: Rules,
        revocation_epochs: (u64, u64),
    ) -> Arc<Self> {
        let (user, responsible) = revocation_epochs;
        let scope = short_digest(&format!("{actor:?}\n{rules:?}\n{user}\n{responsible}"));
        Arc::new(Self {
            actor,
            rules: Some(rules),
            revocation_epochs,
            scope,
        })
    }

    fn is_under(&self, rules: &Rules) -> bool {
        self.rules.as_ref() == Some(rules)
    }

    fn scope(&self) -> &str {
        &self.scope
    }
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

    fn revocation_epoch(&self, person: &str) -> Option<u64>;
    fn newest_end_of_sign_ins(&self) -> Option<u64>;

    fn position(&self) -> Position {
        Position {
            head: self.head(),
            rules: self.rules(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outgoing {
    Message(Text),
    Renew { id: String, token: String },
    Close { code: u16, reason: &'static str },
}

const EXPIRED: Outgoing = Outgoing::Close {
    code: SIGNED_OUT.0,
    reason: SIGNED_OUT.1,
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

fn revocation_epochs(cell: &dyn LiveCell, actor: Option<&LocalActor>) -> Option<(u64, u64)> {
    let Some(actor) = actor else {
        return Some((0, 0));
    };
    let user = cell.revocation_epoch(&actor.user_id)?;
    let responsible = match actor.responsible.as_deref() {
        Some(person) => cell.revocation_epoch(person)?,
        None => 0,
    };
    Some((user, responsible))
}

struct Answer {
    status: u16,
    ended: bool,
    digest: String,
    keep: &'static str,
    at: u64,
    readable: bool,
    tail: Arc<Shared>,
}

const BODY_KEY: &str = r#""body":"#;

fn short_digest(text: &str) -> String {
    let full = sha256_hex(text.as_bytes());
    full.get(..24).unwrap_or(&full).to_owned()
}

impl Answer {
    fn new(reply: Reply, question: &Question, (at, memory): (u64, &Memory)) -> Self {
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
        let readable = document.is_some() || serde_json::from_str::<&RawValue>(&body).is_ok();
        let records = question.pathname.starts_with("/v1/objects/");
        let restricted = document.is_none_or(|document| document.holds_restricted_values());
        let marked = marked || restricted || status != 200;
        let keep = match status {
            200 if records && !marked => "device",
            200 => "memory",
            _ => "none",
        };
        let scope = question.access.scope();
        let digest = short_digest(&format!("{scope}\n{status}\n{body}"));
        let shown = if readable { body.as_str() } else { "null" };
        let tail = memory.share(format!("{BODY_KEY}{shown}}}"), marked);
        Self {
            status,
            ended,
            digest,
            keep,
            at,
            readable,
            tail,
        }
    }

    fn size(&self) -> usize {
        self.tail
            .size()
            .saturating_add(self.digest.capacity())
            .saturating_add(size_of::<Self>())
            .saturating_add(SHARED_OVERHEAD)
    }

    fn body(&self) -> Option<&str> {
        let text = self.tail.text().strip_prefix(BODY_KEY)?;
        text.strip_suffix('}').filter(|_| self.readable)
    }

    fn snapshot(&self, id: &str, changes: bool) -> Text {
        let Self {
            status,
            digest,
            keep,
            at,
            ..
        } = self;
        let id = quoted(id);
        let version = if changes {
            format!(r#""at":{at},"keep":"{keep}","#)
        } else {
            String::new()
        };
        let head = format!(
            r#"{{"type":"snapshot","id":{id},"status":{status},"digest":"{digest}",{version}"#
        );
        Text::data(head, Some(Arc::clone(&self.tail)))
    }

    fn unchanged(&self, id: &str) -> Text {
        let mut text = self.change_head(id, &self.digest);
        text.push_str(r#""ops":[]}"#);
        Text::data(text, None)
    }

    fn change(&self, id: &str, from: &str, ops: Arc<Shared>) -> Text {
        Text::data(self.change_head(id, from), Some(ops))
    }

    fn change_head(&self, id: &str, from: &str) -> String {
        let Self {
            digest, keep, at, ..
        } = self;
        let id = quoted(id);
        format!(
            r#"{{"type":"change","id":{id},"from":"{from}","digest":"{digest}","at":{at},"keep":"{keep}","#
        )
    }
}

#[derive(Clone, Copy)]
struct Read {
    epoch: u64,
    seq: u64,
    at: u64,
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

struct Held {
    asked: usize,
    read: Option<Read>,
    missed: Option<Missed>,
    answers: VecDeque<Arc<Answer>>,
}

impl Held {
    fn of(question: &Question) -> Self {
        let fields = question.fields.iter().flatten().map(String::capacity);
        let asked = question
            .pathname
            .capacity()
            .saturating_add(question.query.capacity());
        Self {
            asked: fields.fold(asked, usize::saturating_add),
            read: None,
            missed: None,
            answers: VecDeque::new(),
        }
    }

    fn size(&self) -> usize {
        let answers: usize = self.answers.iter().map(|answer| answer.size()).sum();
        let places = self
            .answers
            .capacity()
            .saturating_mul(size_of::<Arc<Answer>>());
        size_of::<Line>()
            .saturating_add(self.asked)
            .saturating_add(SHARED_OVERHEAD)
            .saturating_add(answers)
            .saturating_add(places)
    }

    fn keep_latest(&mut self) {
        let latest = self.answers.pop_back();
        self.answers = latest.into_iter().collect();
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
    ticket: Option<Ticket>,
    used: AtomicU64,
    hits: AtomicU8,
    held: Mutex<Held>,
}

impl Line {
    const fn new(question: Question, held: Held, ticket: Option<Ticket>, now: u64) -> Self {
        Self {
            question,
            ticket,
            used: AtomicU64::new(now),
            hits: AtomicU8::new(0),
            held: Mutex::new(held),
        }
    }

    fn held(&self) -> MutexGuard<'_, Held> {
        self.held.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn since(&self, digest: &str) -> Option<Arc<Answer>> {
        self.held()
            .answers
            .iter()
            .filter(|answer| answer.digest == digest)
            .max_by_key(|answer| answer.tail.is_marked())
            .map(Arc::clone)
    }
}

impl LiveReads {
    fn difference(&self, from: &Answer, to: &Answer) -> Option<Arc<Shared>> {
        if from.status != 200 || to.status != 200 {
            return None;
        }
        let (before, after) = from.body().zip(to.body())?;
        self.shelf.change((&from.tail, before), (&to.tail, after))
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

pub struct LiveReads {
    epoch: AtomicU64,
    shelf: Arc<Shelf>,
    recent: Mutex<Recent>,
    turn: Mutex<()>,
    writers: Mutex<Writers>,
}

impl Default for LiveReads {
    fn default() -> Self {
        Self::within(HeldBudget::of_process())
    }
}

impl LiveReads {
    #[must_use]
    pub fn within(budget: Arc<HeldBudget>) -> Self {
        Self {
            epoch: AtomicU64::default(),
            shelf: Shelf::new(budget),
            recent: Mutex::default(),
            turn: Mutex::default(),
            writers: Mutex::default(),
        }
    }

    #[must_use]
    pub fn held_bytes(&self) -> usize {
        self.shelf.held_bytes()
    }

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
        self.committed_together(cell, &[(writer, cell.head())]);
    }

    pub fn committed_together(&self, cell: &dyn LiveCell, writes: &[(Option<&str>, u64)]) {
        let mut recent = self.recent.lock().unwrap_or_else(PoisonError::into_inner);
        let head = cell.head();
        let mut writers = self.writers.lock().unwrap_or_else(PoisonError::into_inner);
        for (writer, seq) in writes {
            writers.wrote(*writer, if *seq == 0 { UNREAD } else { *seq });
        }
        drop(writers);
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

    fn line(&self, question: Question, now: u64) -> Pinned {
        self.shelf.line(question, now)
    }

    fn answer(&self, line: &Line, cell: &dyn LiveCell, ask: Ask) -> Option<(Arc<Answer>, Read)> {
        let answer = self.read(line, cell, ask);
        self.shelf.budget().stay_within();
        answer
    }

    fn read(&self, line: &Line, cell: &dyn LiveCell, ask: Ask) -> Option<(Arc<Answer>, Read)> {
        let mut held = line.held();
        let now = cell.now_ms();
        if let Some(read) = held.read
            && read.epoch == self.epoch()
            && read.seq == cell.head()
            && now.saturating_sub(read.at) < SHARED_FOR_MS
            && let Some(latest) = held.answers.back()
        {
            hit(&line.hits);
            return Some((Arc::clone(latest), read));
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
            let answer = Arc::new(Answer::new(
                reply,
                &line.question,
                (now, self.shelf.memory()),
            ));
            held.missed = None;
            let read = Read {
                epoch,
                seq,
                at: now,
            };
            held.read = Some(read);
            line.used.store(now, Ordering::Release);
            if let Some(latest) = held.answers.back()
                && latest.digest == answer.digest
                && latest.tail.is_marked() == answer.tail.is_marked()
            {
                return Some((Arc::clone(latest), read));
            }
            held.keep(&answer);
            self.shelf.weigh(line, &held);
            return Some((answer, read));
        }
    }
}

impl<E: SqlEngine> LiveCell for CellRuntime<E> {
    fn admits(&self, actor: Option<&LocalActor>) -> Result<(), Refusal> {
        with_actor(actor, || self.host().admit_request())
    }

    fn revocation_epoch(&self, person: &str) -> Option<u64> {
        self.host().revocation_epoch(person).ok()
    }

    fn newest_end_of_sign_ins(&self) -> Option<u64> {
        self.host().newest_end_of_sign_ins().ok()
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
            noting_marked_records(|| self.dispatch(&request, question.actor()));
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
    sent: Option<Arc<Answer>>,
    seen: u64,
    covers: Option<u64>,
    read_at: u64,
    behind: Option<Behind>,
    line: Pinned,
}

pub struct LiveSession {
    changes: bool,
    access: Arc<Access>,
    glanced: Glance,
    unconfirmed: usize,
    asked: bool,
    due: VecDeque<String>,
    pulsing: Option<u64>,
    authority: u64,
    subscriptions: BTreeMap<String, Subscription>,
}

impl Question {
    #[must_use]
    pub fn actor(&self) -> Option<&LocalActor> {
        self.access.actor.as_ref()
    }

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
    let refused = json!({ "type": "refused", "id": id, "code": code, "message": message });
    vec![Outgoing::Message(Text::notice(refused.to_string()))]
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
        Ok(Self::opening(protocol, actor))
    }

    #[must_use]
    pub fn opening(protocol: Option<&str>, actor: Option<LocalActor>) -> Self {
        Self {
            changes: protocol == Some(CHANGES_PROTOCOL),
            access: Access::unchecked(actor),
            glanced: Glance::default(),
            unconfirmed: 0,
            asked: false,
            due: VecDeque::new(),
            pulsing: None,
            authority: 0,
            subscriptions: BTreeMap::new(),
        }
    }

    #[must_use]
    pub const fn authority(&self) -> u64 {
        self.authority
    }

    #[must_use]
    pub const fn speaks_changes(&self) -> bool {
        self.changes
    }

    #[must_use]
    pub fn person(&self) -> Option<&str> {
        self.access
            .actor
            .as_ref()
            .map(|actor| actor.user_id.as_str())
    }

    #[cfg(all(feature = "http-server", not(target_arch = "wasm32")))]
    fn actor(&self) -> Option<&LocalActor> {
        self.access.actor.as_ref()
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
        let mut out = if self.access.is_under(&cell.rules()) {
            turned_away(cell, self.access.actor.as_ref()).unwrap_or_default()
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
            self.access = Access::unchecked(actor);
            return closing;
        }
        let Some(ended) = revocation_epochs(cell, actor.as_ref()) else {
            self.access = Access::unchecked(actor);
            let (code, reason) = ACCESS_UNKNOWN;
            return vec![Outgoing::Close { code, reason }];
        };
        self.authority = self.authority.saturating_add(1);
        let model = rules.model;
        self.access = Access::checked(actor, rules, ended);
        for subscription in self.subscriptions.values_mut() {
            let question = Question {
                access: Arc::clone(&self.access),
                ..subscription.line.question.clone()
            };
            subscription.line = reads.line(question, cell.now_ms());
            subscription.sent = None;
        }
        let access = json!({ "type": "access", "scope": self.access.scope(), "model": model });
        if self.changes {
            vec![Outgoing::Message(Text::data(access.to_string(), None))]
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
            let ask = self.sent(0).map(|ask| Text::notice(ask.to_owned()));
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
        let own = reads.last_write_of(self.access.actor.as_ref(), cell);
        let unseen = |held: &Subscription| held.covers < Some(own) || held.sent.is_none();
        let mut out = self.refresh_where(reads, cell, unseen);
        if closes(&out) {
            return out;
        }
        if self.subscriptions.values().any(unseen) {
            out.extend(refused(
                Some(id),
                "live.still_moving",
                "an answer kept changing while it was read, ask again",
            ));
            return out;
        }
        out.push(Outgoing::Message(Text::caught_up(id)));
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
            access: Arc::clone(&self.access),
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
            read_at: 0,
            behind: None,
        };
        let resumed = subscription.sent.is_some();
        let mut out = self.update((reads, cell), &id, &mut subscription, Ask::Now);
        if resumed
            && subscription.behind.is_none()
            && out.is_empty()
            && let Some(held) = &subscription.sent
        {
            out.push(Outgoing::Message(held.unchanged(&id)));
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
        let Some((answer, read)) = reads.answer(&subscription.line, cell, ask) else {
            subscription.behind.get_or_insert_with(|| Behind {
                since: cell.now_ms(),
                told: false,
            });
            return Vec::new();
        };
        subscription.covers = Some(read.seq);
        subscription.read_at = read.at;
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
                Some(answer.unchanged(id))
            }
            Some(held) if self.changes => reads
                .difference(held, &answer)
                .map(|ops| answer.change(id, &held.digest, ops)),
            Some(_) | None => None,
        };
        vec![Outgoing::Message(
            ops.unwrap_or_else(|| answer.snapshot(id, self.changes)),
        )]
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
        self.pulsing = None;
        let mut out = rebound.unwrap_or_default();
        self.finish_round(cell, &mut out);
        out
    }

    pub fn begin_pulse(&mut self, reads: &LiveReads, cell: &dyn LiveCell) -> Vec<Outgoing> {
        self.pulsing = Some(cell.now_ms());
        (self.glanced, _) = reads.written_after(self.glanced);
        let mut out = self.follow_rules(reads, cell).unwrap_or_default();
        let waiting = std::mem::take(&mut self.due);
        let held = |id: &String| self.subscriptions.contains_key(id);
        let waiting = waiting.into_iter().filter(held).collect::<VecDeque<_>>();
        let others = self.subscriptions.keys();
        let others = others.filter(|id| !waiting.contains(id)).cloned();
        let others = others.collect::<Vec<_>>();
        self.due = waiting.into_iter().chain(others).collect();
        self.finish_round(cell, &mut out);
        out
    }

    fn finish_round(&mut self, cell: &dyn LiveCell, out: &mut Vec<Outgoing>) {
        if closes(out) {
            self.due.clear();
        }
        if !self.due.is_empty() {
            return;
        }
        let pulsing = self.pulsing.take();
        self.tell_behind(cell, pulsing.is_some(), out);
        if let Some(at) = pulsing
            && self.changes
            && !self.behind()
            && !closes(out)
        {
            let read_at = self.subscriptions.values().map(|held| held.read_at);
            let at = read_at.fold(at, u64::min);
            let current = format!(r#"{{"type":"current","at":{at}}}"#);
            out.push(Outgoing::Message(Text::data(current, None)));
        }
    }

    pub fn next_due(&mut self, reads: &LiveReads, cell: &dyn LiveCell) -> Option<Vec<Outgoing>> {
        let mut found = None;
        while found.is_none()
            && let Some(id) = self.due.pop_front()
        {
            found = self.subscriptions.remove_entry(&id);
        }
        let Some((id, mut subscription)) = found else {
            self.pulsing?;
            let mut out = Vec::new();
            self.finish_round(cell, &mut out);
            return Some(out);
        };
        subscription.seen = reads.epoch();
        let ask = if self.pulsing.is_some() {
            Ask::Now
        } else {
            Ask::WhenDue
        };
        let mut out = self.update((reads, cell), &id, &mut subscription, ask);
        self.subscriptions.insert(id, subscription);
        self.finish_round(cell, &mut out);
        Some(out)
    }

    pub fn refresh_likely(&mut self, reads: &LiveReads, cell: &dyn LiveCell) -> Vec<Outgoing> {
        let mut out = self.begin_likely(reads, cell);
        while let Some(next) = self.next_due(reads, cell) {
            out.extend(next);
        }
        out
    }

    fn follow_rules(&mut self, reads: &LiveReads, cell: &dyn LiveCell) -> Option<Vec<Outgoing>> {
        let rules = cell.rules();
        if self.access.is_under(&rules) {
            return turned_away(cell, self.access.actor.as_ref());
        }
        let actor = self.access.actor.clone();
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
                let behind = format!(r#"{{"type":"behind","id":{id},"since":{since}}}"#);
                out.push(Outgoing::Message(Text::data(behind, None)));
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
        if !self.access.is_under(&cell.rules()) {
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
        let mut out = self.begin_pulse(reads, cell);
        while let Some(next) = self.next_due(reads, cell) {
            out.extend(next);
        }
        out
    }

    pub fn become_actor(
        &mut self,
        reads: &LiveReads,
        cell: &dyn LiveCell,
        actor: Option<LocalActor>,
    ) -> Vec<Outgoing> {
        if self.access.actor == actor
            && self.access.rules.is_some()
            && revocation_epochs(cell, actor.as_ref()) == Some(self.access.revocation_epochs)
        {
            return Vec::new();
        }
        self.rebind(reads, cell, actor, cell.rules())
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
        let before = self.authority;
        let mut out = self.become_actor(reads, cell, actor);
        if self.authority != before {
            out.extend(self.refresh(reads, cell));
        }
        out
    }
}
