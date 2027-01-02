use std::cell::{Cell as Held, RefCell};
use std::collections::{BTreeSet, VecDeque};
use std::io::{Read as _, Write as _};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use flate2::read::DeflateDecoder;
use hegel::generators as gs;
use http::StatusCode;
use norn_api::LocalActor;
use norn_api::auth_lease::{AuthLease, LeaseEnd};
use norn_api::http_server::{PrincipalResolver, StaticToken};
use norn_api::live::{
    CHANGES_PROTOCOL, Frame, Inbox, LiveCell, LiveRoom, LiveSession, Moment, Next, OUTBOX_BYTES,
    Opened, Outbox, Outlet, Pause, Purpose, Question, Reply, Rules, Seats, SignIn, Slice, Written,
};
use norn_api::refusal::{Refusal, codes};
use norn_api::scope::CellScope;
use norn_testkit::finite::check_property;
use serde_json::json;

use crate::carried_markings::Failure;
use crate::live_updates::{Cell, PEOPLE, Row, Screen, World, name_of, one_of, person};

const SEATS: Seats = Seats { all: 5, each: 3 };
const SLICE: Slice = Slice { seats: 2, ms: 2 };
const SIGNED_OUT: u16 = 4401;
const BROKEN: u16 = 1011;
const TOO_SLOW: u16 = 4408;
const TOO_MANY_WAITING: u16 = 1008;

const PAUSE_SECS: u64 = 30;
const LAST_PERSON: usize = PEOPLE.len() - 1;

fn beside(who: usize, places: usize) -> usize {
    one_of(who.saturating_add(places))
}

struct Fragile {
    cell: Cell,
    breaks: Held<Option<usize>>,
    ends: Held<Option<(usize, u64)>>,
}

impl Fragile {
    fn end_sign_ins(&self, (who, at): (usize, u64)) {
        let mut world = self.cell.0.borrow_mut();
        world.saved();
        world.ends = world.seq;
        let epoch = world.epochs.entry(name_of(who).to_owned()).or_default();
        *epoch = (*epoch).max(at.saturating_add(PAUSE_SECS));
        for place in 0..world.rows.len() {
            world.edit(place);
        }
    }

    fn ended(&self, reader: &Reader) -> bool {
        let epoch = self.cell.revocation_epoch(name_of(reader.who));
        epoch.is_none_or(|epoch| epoch > 0 && reader.issued <= epoch)
    }
}

fn is_marked(row: &Row) -> bool {
    row.id % 2 == 1
}

impl LiveCell for Fragile {
    fn revocation_epoch(&self, person: &str) -> Option<u64> {
        self.cell.revocation_epoch(person)
    }

    fn newest_end_of_sign_ins(&self) -> Option<u64> {
        self.cell.newest_end_of_sign_ins()
    }

    fn admits(&self, actor: Option<&LocalActor>) -> Result<(), Refusal> {
        self.cell.admits(actor)
    }

    fn now_ms(&self) -> u64 {
        self.cell.now_ms()
    }

    fn head(&self) -> u64 {
        self.cell.head()
    }

    fn rules(&self) -> Rules {
        self.cell.rules()
    }

    fn written_between(&self, after: u64, through: u64) -> Option<Vec<(u64, Written)>> {
        self.cell.written_between(after, through)
    }

    fn ask(&self, question: &Question) -> Reply {
        let who = person(question);
        if let Some(end) = self.ends.take() {
            self.end_sign_ins(end);
        }
        assert_ne!(self.breaks.get(), Some(who), "a broken answer");
        let world = self.cell.0.borrow();
        let marked = world
            .rows
            .iter()
            .any(|row| row.readers.contains(&who) && is_marked(row));
        drop(world);
        Reply {
            marked,
            ..self.cell.ask(question)
        }
    }
}

pub(crate) struct Door {
    resolver: Arc<PrincipalResolver>,
    file: tempfile::TempDir,
    version: u32,
}

fn secret(version: u32) -> String {
    format!("shared-secret-{version:08}")
}

fn save(directory: &Path, version: u32) -> Result<(), Failure> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    let mut file = options.open(directory.join("token"))?;
    Ok(file.write_all(secret(version).as_bytes())?)
}

impl Door {
    pub(crate) fn new() -> Result<Self, Failure> {
        let file = tempfile::tempdir()?;
        save(file.path(), 0)?;
        let token = StaticToken::load(&file.path().join("token"))?;
        let resolver = Arc::new(PrincipalResolver::serve(Some(token), None)?);
        Ok(Self {
            resolver,
            file,
            version: 0,
        })
    }

    fn change(&mut self) -> Result<(), Failure> {
        self.version = self.version.saturating_add(1);
        save(self.file.path(), self.version)?;
        let token = self.resolver.static_token.as_ref().ok_or("no token")?;
        Ok(token.reload()?)
    }

    pub(crate) fn lease(&self, sign_in: &SignIn, secs: u64) -> Option<AuthLease> {
        let scope = CellScope {
            org_id: "org".to_owned(),
            environment_id: "env".to_owned(),
        };
        self.resolver
            .lease(sign_in.request(), &scope, (secs, LeaseEnd::AtExpiry))
            .ok()
    }

    pub(crate) fn sign_in(&self, who: usize) -> SignIn {
        self.sign_in_with_role(who, "reader")
    }

    fn sign_in_with_role(&self, who: usize, role: &str) -> SignIn {
        let header = |name: &str, value: String| (name.to_owned(), vec![value]);
        SignIn::new(
            [
                header("authorization", format!("Bearer {}", secret(self.version))),
                header("x-norn-actor", name_of(who).to_owned()),
                header("x-norn-roles", role.to_owned()),
            ]
            .into(),
        )
    }
}

struct Reader {
    who: usize,
    screen: Screen,
    seat: u64,
    issued: u64,
    inbox: Arc<Inbox>,
    outbox: Arc<Outbox>,
    version: u32,
    stalled: bool,
    was_slow: bool,
    left: bool,
    rounds: usize,
    closed: Option<u16>,
}

struct Hall {
    fragile: Fragile,
    door: Door,
    room: Arc<LiveRoom<Outbox>>,
    now: Held<u64>,
    secs: u64,
    broke: Held<usize>,
    readers: Vec<Reader>,
}

fn opened(frame: Frame) -> (String, bool) {
    frame.joined().map_or_else(
        |packed| {
            let mut text = String::new();
            let read = DeflateDecoder::new(packed.as_slice()).read_to_string(&mut text);
            assert!(read.is_ok(), "a packed message does not open: {read:?}");
            (text, true)
        },
        |text| (text, false),
    )
}

impl Hall {
    fn new(world: World) -> Result<Self, Failure> {
        let door = Door::new()?;
        let room = LiveRoom::new(Arc::clone(&door.resolver), SEATS, Box::new(|| {}));
        Ok(Self {
            fragile: Fragile {
                cell: Cell(RefCell::new(world), RefCell::default()),
                breaks: Held::new(None),
                ends: Held::new(None),
            },
            door,
            room: Arc::new(room),
            now: Held::new(0),
            secs: 0,
            broke: Held::new(0),
            readers: Vec::new(),
        })
    }

    fn wait(&self, ms: u64) {
        self.now.set(self.now.get().saturating_add(ms));
    }

    fn moment(&self) -> Moment {
        Moment {
            ms: self.now.get(),
            wall_ms: self.now.get(),
        }
    }

    fn sit(&mut self, who: usize) {
        let sign_in = self.door.sign_in(who);
        let Some(lease) = self.door.lease(&sign_in, self.secs).map(Arc::new) else {
            unreachable!("a new sign-in is refused");
        };
        let session = LiveSession::opening(
            Some(CHANGES_PROTOCOL),
            lease.actor().map(|actor| (**actor).clone()),
        );
        let outbox = Arc::new(Outbox::new(Arc::clone(&lease)));
        let inbox = Arc::new(Inbox::default());
        let opened = Opened {
            session,
            lease,
            asserted: sign_in.asserted(),
        };
        let open = |reader: &&Reader| reader.closed.is_none() && !reader.left;
        let own = self.readers.iter().filter(open);
        let own = own.filter(|reader| reader.who == who).count();
        let fits = self.readers.iter().filter(open).count() < SEATS.all && own < SEATS.each;
        let seat = self
            .room
            .sit(opened, &inbox, Arc::clone(&outbox), self.moment());
        assert_eq!(seat.is_some(), fits);
        let Some(seat) = seat else {
            return;
        };
        let ask =
            json!({ "type": "subscribe", "id": "s", "path": "/v1/objects/demo.Row?limit=50" });
        assert!(inbox.push(ask.to_string()).is_ok());
        self.readers.push(Reader {
            who,
            screen: Screen::open(who, &self.fragile.cell),
            seat,
            issued: self.secs,
            inbox,
            outbox,
            version: self.door.version,
            stalled: false,
            was_slow: false,
            left: false,
            rounds: 0,
            closed: None,
        });
    }

    fn renew(&mut self) {
        for renewal in self.room.renewals() {
            let lease = self.door.lease(&renewal.sign_in, self.secs);
            let mut readers = self.readers.iter_mut();
            if let Some(reader) = readers.find(|reader| reader.seat == renewal.seat)
                && lease.is_some()
            {
                reader.issued = self.secs;
            }
            self.room.renewed(renewal.seat, lease);
        }
    }

    fn end_sign_ins(&mut self, who: usize, while_read: bool) {
        let end = (who, self.secs);
        if while_read {
            self.fragile.ends.set(Some(end));
            self.committed(who);
            for _ in 0..4 {
                self.turn();
                self.hear(true);
            }
        }
        if !while_read || self.fragile.ends.take().is_some() {
            self.fragile.end_sign_ins(end);
        }
        self.room.committed(&self.fragile, None);
        let resolver = &self.door.resolver;
        for reader in &mut self.readers {
            if reader.closed.is_some() || !self.fragile.ended(reader) {
                continue;
            }
            let told = reader.outbox.next(|lease| resolver.stands(lease, 0));
            let Some(Next::Close(code, _)) = told else {
                unreachable!("still open after its sign-in ended");
            };
            assert!(code == SIGNED_OUT || reader.left || reader.was_slow);
            reader.closed = Some(code);
        }
    }

    fn hear(&mut self, everything: bool) {
        let world = self.fragile.cell.0.borrow();
        for reader in &mut self.readers {
            if reader.stalled || reader.closed.is_some() {
                continue;
            }
            let resolver = &self.door.resolver;
            while let Some(next) = reader.outbox.next(|lease| resolver.stands(lease, 0)) {
                match next {
                    Next::Frame(frame) => {
                        assert_eq!(reader.version, self.door.version, "sent after signing out");
                        let (text, packed) = opened(frame);
                        if reader.outbox.has_room_again() {
                            self.room.wake(reader.seat);
                        }
                        if text == r#"{"type":"confirm"}"# {
                            let confirmed = json!({ "type": "confirmed" });
                            assert!(reader.inbox.push(confirmed.to_string()).is_ok());
                            continue;
                        }
                        let ended = self.fragile.ended(reader);
                        for row in &world.rows {
                            let held = format!("held-{}-", row.id);
                            let latest = format!("{held}{}-", row.edits);
                            assert!(
                                !ended || !text.contains(&latest),
                                "told more after its sign-in ended"
                            );
                            assert!(
                                !packed || !is_marked(row) || !text.contains(&held),
                                "a marked answer was compressed"
                            );
                        }
                        if everything {
                            for hidden in world.hidden_tokens(reader.who) {
                                assert!(!text.contains(&hidden), "{text} shows {hidden}");
                            }
                        }
                        reader.screen.hear(&text);
                    }
                    Next::Close(code, _) => {
                        reader.closed = Some(code);
                        break;
                    }
                    Next::Pong(_) => unreachable!("nobody asked"),
                }
            }
        }
    }

    fn turn(&self) -> Pause {
        let pause = self.room.turn(&self.fragile, &|| self.moment(), SLICE);
        let broke = usize::from(pause == Pause::Broken);
        self.broke.set(self.broke.get().saturating_add(broke));
        pause
    }

    fn settle(&mut self) {
        for _ in 0..2_000 {
            let pause = self.turn();
            self.renew();
            self.hear(true);
            match pause {
                Pause::More | Pause::Broken => {}
                Pause::Empty => return,
                Pause::Until(at) if at > self.now.get().saturating_add(200) => {
                    if self.turn() == pause {
                        return;
                    }
                }
                Pause::Until(at) => self.now.set(at.max(self.now.get().saturating_add(1))),
            }
        }
        unreachable!("the room never rests");
    }

    fn listen_again(&mut self) {
        for reader in &mut self.readers {
            reader.stalled = false;
        }
        self.hear(false);
        self.settle();
    }

    fn committed(&self, writer: usize) {
        self.fragile.cell.0.borrow_mut().saved();
        self.room
            .committed(&self.fragile.cell, Some(name_of(writer)));
    }
}

fn change(tc: &hegel::TestCase, world: &mut World, next: &mut u8) {
    let pick = tc.draw(crate::ints(0_usize, 255));
    let readers: BTreeSet<_> = (0..PEOPLE.len())
        .filter(|who| pick >> who & 1 == 0)
        .collect();
    let at = pick.checked_rem(world.rows.len()).unwrap_or_default();
    match (tc.draw(crate::ints(0_u8, 5)), world.rows.is_empty()) {
        (0, _) | (_, true) => {
            for _ in 0..=pick % 24 {
                world.rows.push(Row {
                    id: *next,
                    edits: 1,
                    readers: readers.clone(),
                });
                *next = next.saturating_add(if pick > 127 { 2 } else { 1 });
            }
        }
        (1, _) => world.edit(at),
        (2, _) => {
            if let Some(row) = world.rows.get_mut(at) {
                row.readers = readers;
            }
        }
        (3, _) => {
            world.rows.remove(at);
        }
        (4, _) => {
            let who = one_of(pick);
            if !world.barred.remove(&who) {
                world.barred.insert(who);
            }
        }
        _ => world.model = world.model.saturating_add(1),
    }
}

#[hegel::test(crate::hegel_cases(250))]
fn a_shared_room_shows_each_reader_the_truth_and_nothing_once_signed_out(tc: hegel::TestCase) {
    let world = World {
        named: tc.draw(gs::booleans()),
        ..World::default()
    };
    let mut hall = Hall::new(world).unwrap();
    let (mut next, mut broken) = (0_u8, BTreeSet::new());
    for _ in 0..tc.draw(crate::ints(1_usize, 24)) {
        let who = tc.draw(crate::ints(0_usize, LAST_PERSON));
        let chosen = tc.draw(crate::ints(0_usize, 5));
        match tc.draw(crate::ints(0_u8, 18)) {
            0..=2 => {
                hall.listen_again();
                hall.sit(who);
            }
            3..=8 => {
                change(&tc, &mut hall.fragile.cell.0.borrow_mut(), &mut next);
                hall.committed(who);
            }
            9 | 10 => {
                if let Some(reader) = hall.readers.get_mut(chosen) {
                    reader.stalled = true;
                    reader.was_slow = true;
                }
            }
            11 => hall.listen_again(),
            12 => {
                hall.wait(tc.draw(crate::ints(1_u64, 15_000)));
                let secs = tc.draw(crate::ints(0, PAUSE_SECS * 2));
                hall.secs = hall.secs.saturating_add(secs);
            }
            13 => {
                let token = if tc.draw(gs::booleans()) {
                    secret(hall.door.version)
                } else {
                    "a-token-nobody-has".to_owned()
                };
                if let Some(reader) = hall.readers.get_mut(chosen) {
                    let good = token == secret(hall.door.version);
                    let renew = json!({ "type": "renew", "id": "r", "token": token });
                    let _waiting = reader.inbox.push(renew.to_string());
                    if !good {
                        reader.version = u32::MAX;
                        reader.left = true;
                    }
                }
            }
            14 => {
                hall.fragile.breaks.set(Some(who));
                broken.insert(who);
                change(&tc, &mut hall.fragile.cell.0.borrow_mut(), &mut next);
                hall.committed(who);
                hall.settle();
                hall.fragile.breaks.set(None);
            }
            15..=17 => hall.end_sign_ins(who, tc.draw(gs::booleans())),
            _ => {
                if chosen == 0 {
                    hall.door.change().unwrap();
                } else if let Some(reader) = hall.readers.get_mut(chosen.saturating_sub(1)) {
                    reader.inbox.end(1000, "done");
                    reader.left = true;
                }
            }
        }
        hall.settle();
    }
    hall.listen_again();
    hall.wait(10_001);
    hall.settle();
    let broken_off = |reader: &&Reader| reader.closed == Some(BROKEN);
    assert!(hall.readers.iter().filter(broken_off).count() <= hall.broke.get());
    let world = hall.fragile.cell.0.borrow();
    for reader in &hall.readers {
        let signed_out = reader.version != hall.door.version || hall.fragile.ended(reader);
        match reader.closed {
            None => {
                assert!(!signed_out, "still open after its sign-in ended");
                assert!(!reader.left, "a reader who left stays");
                let (_, status, document) = reader.screen.held.as_ref().unwrap();
                assert_eq!((*status, document.clone()), world.body(reader.who));
            }
            Some(SIGNED_OUT) => assert!(signed_out),
            Some(BROKEN) => assert!(broken.contains(&reader.who)),
            Some(TOO_SLOW) => assert!(reader.was_slow),
            Some(_) => assert!(reader.left),
        }
    }
}

#[hegel::test(crate::hegel_cases(300))]
fn an_outbox_sends_in_order_and_only_what_the_current_sign_in_may_see(tc: hegel::TestCase) {
    let door = Door::new().unwrap();
    let lease = |who| Arc::new(door.lease(&door.sign_in(who), 0).unwrap());
    let mut current = lease(0);
    let mut earlier = lease(0);
    let outbox = Outbox::new(Arc::clone(&current));
    let mut waiting: VecDeque<(Purpose, String)> = VecDeque::new();
    let (mut closing, mut closed, mut allowed, mut stalled) = (None, false, true, false);
    for step in 0..tc.draw(crate::ints(1_usize, 40)) {
        let bytes = |waiting: &VecDeque<(Purpose, String)>| {
            waiting.iter().map(|(_, text)| text.len()).sum::<usize>()
        };
        match tc.draw(crate::ints(0_u8, 12)) {
            0..=4 => {
                let length = tc.draw(crate::ints(1_usize, 9_000));
                let text = format!("{step:0length$}");
                let purpose = match tc.draw(crate::ints(0_u8, 3)) {
                    0 => Purpose::Notice,
                    1 => Purpose::CaughtUp(step.to_string()),
                    _ => Purpose::Data,
                };
                let now = tc.draw(crate::ints(0_u8, 5)) > 0;
                let by = if now { &current } else { &earlier };
                let taken = outbox.send(by, purpose.clone(), Frame::text(text.clone()));
                assert_eq!(taken, now && !closed);
                if taken {
                    waiting.push_back((purpose, text));
                }
            }
            5 => {
                earlier = std::mem::replace(&mut current, lease(0));
                outbox.renew(&current);
            }
            6 => {
                earlier = std::mem::replace(&mut current, lease(1));
                let again = outbox.restart(&current);
                let expected = waiting.iter().filter_map(|(purpose, _)| match purpose {
                    Purpose::CaughtUp(id) => Some(id.clone()),
                    Purpose::Data | Purpose::Notice => None,
                });
                assert_eq!(again, expected.collect::<Vec<_>>());
                waiting.retain(|(purpose, _)| *purpose == Purpose::Notice);
            }
            7 if step > 20 => {
                outbox.close(1000, "done");
                if !closed {
                    closing = Some((1000, "done"));
                }
                closed = true;
                waiting.clear();
            }
            8 if step > 10 => allowed = !allowed,
            9 => {
                assert_eq!(outbox.has_room(), bytes(&waiting) < OUTBOX_BYTES);
                stalled = bytes(&waiting) >= OUTBOX_BYTES;
            }
            _ => {
                let next = outbox.next(|lease| {
                    assert!(std::ptr::eq(lease, Arc::as_ptr(&current)));
                    allowed
                });
                let expected = if let Some((code, reason)) = closing.take() {
                    Some(Next::Close(code, reason))
                } else if !waiting.is_empty() && !allowed {
                    closed = true;
                    waiting.clear();
                    Some(Next::Close(SIGNED_OUT, "token expired"))
                } else {
                    let text = waiting.pop_front().map(|(_, text)| text);
                    text.map(|text| Next::Frame(Frame::text(text)))
                };
                assert_eq!(next, expected);
                let again = stalled && bytes(&waiting) < OUTBOX_BYTES;
                assert_eq!(outbox.has_room_again(), again);
                stalled &= !again;
            }
        }
    }
}

fn rows(count: u8) -> World {
    let row = |id| Row {
        id,
        edits: 1,
        readers: [0, 1].into(),
    };
    World {
        rows: (0..count).map(row).collect(),
        ..World::default()
    }
}

#[hegel::test(crate::hegel_cases(100))]
fn a_reader_who_never_stops_asking_still_sees_every_change(tc: hegel::TestCase) {
    let mut hall = Hall::new(rows(3)).unwrap();
    hall.sit(0);
    hall.settle();
    for _ in 0..tc.draw(crate::ints(1_usize, 6)) {
        let row = tc.draw(crate::ints(0_usize, 2));
        hall.fragile.cell.0.borrow_mut().edit(row);
        hall.committed(1);
        for _ in 0..55 {
            let ask = json!({ "type": "catchUp", "id": "mine" }).to_string();
            hall.readers[0].inbox.push(ask).unwrap();
        }
        for _ in 0..20 {
            hall.turn();
            hall.hear(true);
            hall.wait(10);
        }
        let held = hall.readers[0].screen.held.as_ref().unwrap();
        assert_eq!(
            (held.1, held.2.clone()),
            hall.fragile.cell.0.borrow().body(0)
        );
        hall.settle();
    }
}

#[hegel::test(crate::hegel_cases(50))]
fn a_writer_who_never_stops_saving_holds_nobody_back(tc: hegel::TestCase) {
    let mut hall = Hall::new(rows(3)).unwrap();
    let people = tc.draw(crate::ints(2_usize, 3));
    for who in 0..people {
        hall.sit(one_of(who));
    }
    hall.settle();
    let one = Slice { seats: 1, ms: 2 };
    for _ in 0..tc.draw(crate::ints(1_usize, 5)) {
        let before = hall.fragile.cell.0.borrow().rows[0].edits;
        for _ in 0..people.saturating_mul(4) {
            hall.fragile.cell.0.borrow_mut().edit(0);
            hall.committed(0);
            hall.room.turn(&hall.fragile, &|| hall.moment(), one);
            hall.hear(true);
            hall.wait(1);
        }
        for reader in hall.readers.iter().filter(|reader| reader.who < 2) {
            let shown = &reader.screen.held.as_ref().unwrap().2;
            assert!(shown["records"][0]["version"].as_u64() > Some(before));
        }
    }
}

#[hegel::test(crate::hegel_cases(300))]
fn everyone_whose_save_landed_in_a_group_is_answered_first(tc: hegel::TestCase) {
    let mut world = rows(3);
    for row in &mut world.rows {
        row.readers = (0..PEOPLE.len()).collect();
    }
    let mut hall = Hall::new(world).unwrap();
    let quiet = tc.draw(crate::ints(0_usize, LAST_PERSON));
    for _ in 0..tc.draw(crate::ints(0_usize, SEATS.each)) {
        hall.sit(quiet);
    }
    for _ in 0..tc.draw(crate::ints(1_usize, SEATS.all - SEATS.each)) {
        hall.sit(beside(quiet, tc.draw(crate::ints(0_usize, 2))));
    }
    hall.settle();
    let one = Slice { seats: 1, ms: 2 };
    for _ in 0..tc.draw(crate::ints(1_usize, 5)) {
        let (mut writes, mut writers) = (Vec::new(), BTreeSet::new());
        let stays_quiet = usize::from(tc.draw(gs::booleans()));
        for _ in 0..tc.draw(crate::ints(1_usize, 4)) {
            let who = beside(quiet, tc.draw(crate::ints(stays_quiet, 2)));
            let mut world = hall.fragile.cell.0.borrow_mut();
            world.edit(who);
            world.saved();
            writes.push((Some(name_of(who)), world.seq));
            writers.insert(who);
        }
        if tc.draw(gs::booleans()) {
            writes.reverse();
        }
        hall.room.committed_together(&hall.fragile, &writes);
        let wrote = |reader: &&Reader| writers.contains(&reader.who);
        for reader in hall.readers.iter().filter(wrote) {
            let ask = json!({ "type": "catchUp", "id": "mine" }).to_string();
            reader.inbox.push(ask).unwrap();
        }
        let waits = hall.readers.iter().filter(wrote).count().saturating_mul(2);
        for _ in 0..waits {
            hall.room.turn(&hall.fragile, &|| hall.moment(), one);
            hall.hear(true);
        }
        for reader in &mut hall.readers {
            if !writers.contains(&reader.who) {
                continue;
            }
            reader.rounds = reader.rounds.saturating_add(1);
            assert_eq!(
                reader.screen.caught_up.len(),
                reader.rounds,
                "a writer waits behind people who saved nothing"
            );
            let edits = hall.fragile.cell.0.borrow().rows[reader.who].edits;
            let shown = reader.screen.caught_up.last().unwrap();
            assert!(
                shown.contains(&format!("held-{}-{edits}-", reader.who)),
                "called up to date without its own save"
            );
        }
        hall.settle();
        let world = hall.fragile.cell.0.borrow();
        for reader in &hall.readers {
            let held = reader.screen.held.as_ref().unwrap();
            assert_eq!((held.1, held.2.clone()), world.body(reader.who));
        }
    }
}

#[hegel::test(crate::hegel_cases(40))]
fn only_a_shared_token_is_renewed_with_the_named_caller(tc: hegel::TestCase) {
    let mut hall = Hall::new(rows(1)).unwrap();
    let who = tc.draw(crate::ints(0, LAST_PERSON));
    hall.sit(who);
    hall.settle();
    let version = tc.draw(crate::ints(0_u32, 2));
    let shared = version == hall.door.version;
    let token = secret(version);
    let renew = json!({ "type": "renew", "id": "r", "token": token });
    hall.readers[0].inbox.push(renew.to_string()).unwrap();
    while hall.turn() == Pause::More {}
    let renewals = hall.room.renewals();
    assert_eq!(renewals.len(), 1);
    for renewal in renewals {
        let request = renewal.sign_in.request();
        let header = |name: &str| request.headers.get(name).cloned();
        let named = shared.then(|| vec![name_of(who).to_owned()]);
        assert_eq!(header("x-norn-actor"), named);
        assert_eq!(header("x-norn-roles").is_some(), shared);
        assert_eq!(
            header("authorization"),
            Some(vec![format!("Bearer {token}")])
        );
    }
}

#[hegel::test(crate::hegel_cases(100))]
fn what_waited_under_old_rules_is_dropped_when_a_sign_in_is_renewed(tc: hegel::TestCase) {
    let mut hall = Hall::new(rows(3)).unwrap();
    hall.sit(0);
    hall.settle();
    hall.readers[0].stalled = true;
    for _ in 0..tc.draw(crate::ints(1_u8, 4)) {
        hall.fragile.cell.0.borrow_mut().edit(0);
        hall.committed(1);
        hall.settle();
    }
    let token = secret(hall.door.version);
    let renew = json!({ "type": "renew", "id": "r", "token": token });
    hall.readers[0].inbox.push(renew.to_string()).unwrap();
    while hall.turn() == Pause::More {}
    let rules_change = tc.draw(gs::booleans());
    if rules_change {
        hall.fragile.cell.0.borrow_mut().model = 1;
        hall.committed(1);
        while hall.turn() == Pause::More {}
    }
    hall.renew();
    while hall.turn() == Pause::More {}
    let resolver = &hall.door.resolver;
    let first = hall.readers[0]
        .outbox
        .next(|lease| resolver.stands(lease, 0));
    let Some(Next::Frame(frame)) = first else {
        panic!("nothing was waiting");
    };
    let (text, _) = opened(frame);
    assert_eq!(text.contains(r#""type":"access""#), rules_change, "{text}");
    hall.readers[0].screen.hear(&text);
    hall.listen_again();
    let held = hall.readers[0].screen.held.as_ref().unwrap();
    assert_eq!(
        (held.1, held.2.clone()),
        hall.fragile.cell.0.borrow().body(0)
    );
}

#[hegel::test(crate::hegel_cases(50))]
fn a_reader_whose_receipt_cannot_arrive_is_told_so(tc: hegel::TestCase) {
    let mut hall = Hall::new(rows(250)).unwrap();
    hall.sit(0);
    hall.readers[0].stalled = true;
    hall.settle();
    let more = tc.draw(crate::ints(0_usize, 3));
    for waiting in 0..more.saturating_add(64) {
        let id = format!("s{waiting}");
        let ask = json!({ "type": "subscribe", "id": id, "path": "/v1/objects/demo.Row?limit=9" });
        if hall.readers[0].inbox.push(ask.to_string()).is_err() {
            break;
        }
        if tc.draw(gs::booleans()) {
            hall.turn();
        }
    }
    for _ in 0..1_000 {
        hall.turn();
        let resolver = &hall.door.resolver;
        while let Some(next) = hall.readers[0]
            .outbox
            .next(|lease| resolver.stands(lease, 0))
        {
            if let Next::Close(code, _) = next {
                assert_eq!(code, TOO_MANY_WAITING);
                return;
            }
        }
        let ask = json!({ "type": "unsubscribe", "id": "s" }).to_string();
        let _full = hall.readers[0].inbox.push(ask);
        hall.room.wake(hall.readers[0].seat);
    }
    panic!("a connection that can no longer move stays open");
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum OutletEvent {
    Send(Purpose),
    HandedOver,
    Renew,
    Restart,
    Close(u16),
}

struct SpyOutlet {
    outbox: Arc<Outbox>,
    resolver: Arc<PrincipalResolver>,
    flush_on_hand_over: AtomicBool,
    events: Mutex<Vec<OutletEvent>>,
    flushed: Mutex<Vec<String>>,
}

impl SpyOutlet {
    fn new(outbox: Arc<Outbox>, resolver: Arc<PrincipalResolver>) -> Self {
        Self {
            outbox,
            resolver,
            flush_on_hand_over: AtomicBool::new(false),
            events: Mutex::new(Vec::new()),
            flushed: Mutex::new(Vec::new()),
        }
    }

    fn set_flush_on_hand_over(&self, enabled: bool) {
        self.flush_on_hand_over.store(enabled, Ordering::Release);
    }

    fn lock_events(&self) -> MutexGuard<'_, Vec<OutletEvent>> {
        self.events.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn lock_flushed(&self) -> MutexGuard<'_, Vec<String>> {
        self.flushed.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn clear(&self) {
        self.lock_events().clear();
        self.lock_flushed().clear();
    }

    fn events(&self) -> Vec<OutletEvent> {
        self.lock_events().clone()
    }

    fn flushed(&self) -> Vec<String> {
        self.lock_flushed().clone()
    }
}

impl Outlet for SpyOutlet {
    fn send(&self, lease: &Arc<AuthLease>, purpose: Purpose, frame: Frame) -> bool {
        self.lock_events().push(OutletEvent::Send(purpose.clone()));
        self.outbox.send(lease, purpose, frame)
    }

    fn close(&self, code: u16, reason: &'static str) {
        self.lock_events().push(OutletEvent::Close(code));
        self.outbox.close(code, reason);
    }

    fn handed_over(&self) {
        self.lock_events().push(OutletEvent::HandedOver);
        self.outbox.handed_over();
        if self.flush_on_hand_over.load(Ordering::Acquire) {
            let resolver = &self.resolver;
            while let Some(next) = self.outbox.next(|lease| resolver.stands(lease, 0)) {
                match next {
                    Next::Frame(frame) => {
                        let (text, _) = opened(frame);
                        self.lock_flushed().push(text);
                    }
                    Next::Close(_, _) | Next::Pong(_) => break,
                }
            }
        }
    }

    fn renew(&self, lease: &Arc<AuthLease>) {
        self.lock_events().push(OutletEvent::Renew);
        self.outbox.renew(lease);
    }

    fn restart(&self, lease: &Arc<AuthLease>) -> Vec<String> {
        self.lock_events().push(OutletEvent::Restart);
        self.outbox.restart(lease)
    }

    fn has_room(&self) -> bool {
        self.outbox.has_room()
    }
}

struct ControlledCell {
    cell: Cell,
    admits_error: RefCell<Option<&'static str>>,
    epoch_unknown_after: Held<Option<usize>>,
    revoke_on_admits: Held<bool>,
    revoke_on_ask: Held<bool>,
    deny_after_first_ask: Held<bool>,
    panic_on_ask: Held<bool>,
}

impl ControlledCell {
    fn new() -> Self {
        Self {
            cell: Cell(RefCell::new(rows(2)), RefCell::default()),
            admits_error: RefCell::new(None),
            epoch_unknown_after: Held::new(None),
            revoke_on_admits: Held::new(false),
            revoke_on_ask: Held::new(false),
            deny_after_first_ask: Held::new(false),
            panic_on_ask: Held::new(false),
        }
    }

    fn revoke_ana(&self) {
        let mut world = self.cell.0.borrow_mut();
        world.saved();
        world.ends = world.seq;
        world.epochs.insert(name_of(0).to_owned(), PAUSE_SECS);
    }
}

impl LiveCell for ControlledCell {
    fn revocation_epoch(&self, person: &str) -> Option<u64> {
        if let Some(left) = self.epoch_unknown_after.get() {
            let next = left.checked_sub(1)?;
            self.epoch_unknown_after.set(Some(next));
        }
        self.cell.revocation_epoch(person)
    }

    fn newest_end_of_sign_ins(&self) -> Option<u64> {
        self.cell.newest_end_of_sign_ins()
    }

    fn admits(&self, _: Option<&LocalActor>) -> Result<(), Refusal> {
        if self.revoke_on_admits.replace(false) {
            self.revoke_ana();
        }
        self.admits_error.borrow().map_or(Ok(()), |code| {
            Err(Refusal::new(StatusCode::FORBIDDEN, code, "", ""))
        })
    }

    fn now_ms(&self) -> u64 {
        self.cell.now_ms()
    }

    fn head(&self) -> u64 {
        self.cell.head()
    }

    fn rules(&self) -> Rules {
        self.cell.rules()
    }

    fn written_between(&self, after: u64, through: u64) -> Option<Vec<(u64, Written)>> {
        let written = (after..through).map(|at| {
            (
                at.saturating_add(1),
                Written {
                    kinds: ["demo.Row".to_owned()].into(),
                    key: "r0".to_owned(),
                },
            )
        });
        Some(written.collect())
    }

    fn ask(&self, question: &Question) -> Reply {
        assert!(!self.panic_on_ask.get(), "simulated handler panic");
        if self.revoke_on_ask.replace(false) {
            self.revoke_ana();
        }
        if self.deny_after_first_ask.replace(false) {
            *self.admits_error.borrow_mut() = Some(codes::NO_ACTIVE_ACCESS);
        }
        self.cell.ask(question)
    }
}

#[derive(Clone, Copy)]
enum ClosingCause {
    NoActiveAccess,
    AccessUnknown,
    RevocationEpochUnknown,
    RevokedDuringRenewal,
}

#[test]
fn closing_renewal_never_rearms_outbox_or_flushes_queued_data() {
    let causes = [
        ClosingCause::NoActiveAccess,
        ClosingCause::AccessUnknown,
        ClosingCause::RevocationEpochUnknown,
        ClosingCause::RevokedDuringRenewal,
    ];
    let domain = causes
        .into_iter()
        .flat_map(|cause| [(cause, true), (cause, false)]);
    check_property(domain, |(cause, same_actor)| {
        let door = Door::new().unwrap();
        let room = Arc::new(LiveRoom::new(
            Arc::clone(&door.resolver),
            SEATS,
            Box::new(|| {}),
        ));
        let cell = ControlledCell::new();
        let sign_in = door.sign_in_with_role(0, "admin");
        let lease = Arc::new(door.lease(&sign_in, 0).unwrap());
        let outbox = Arc::new(Outbox::new(Arc::clone(&lease)));
        let spy = Arc::new(SpyOutlet::new(
            Arc::clone(&outbox),
            Arc::clone(&door.resolver),
        ));
        let inbox = Arc::new(Inbox::default());
        let session = LiveSession::opening(
            Some(CHANGES_PROTOCOL),
            lease.actor().map(|actor| (**actor).clone()),
        );
        let opened_seat = Opened {
            session,
            lease,
            asserted: sign_in.asserted(),
        };
        let clock = || Moment { ms: 0, wall_ms: 0 };
        let seat = room
            .sit(opened_seat, &inbox, Arc::clone(&spy), clock())
            .unwrap();
        let subscribe =
            json!({ "type": "subscribe", "id": "s", "path": "/v1/objects/demo.Row?limit=50" });
        inbox.push(subscribe.to_string()).unwrap();
        while room.turn(&cell, &clock, SLICE) == Pause::More {}
        while outbox.next(|held| door.resolver.stands(held, 0)).is_some() {}

        spy.clear();
        cell.cell.0.borrow_mut().edit(0);
        cell.cell.0.borrow_mut().saved();
        room.committed(&cell, Some(name_of(1)));
        while room.turn(&cell, &clock, SLICE) == Pause::More {}
        assert!(spy.events().contains(&OutletEvent::Send(Purpose::Data)));

        let renew = json!({ "type": "renew", "id": "r", "token": secret(0) });
        inbox.push(renew.to_string()).unwrap();
        while room.turn(&cell, &clock, SLICE) == Pause::More {}
        let renewals = room.renewals();
        assert_eq!(renewals.len(), 1);
        assert_eq!(renewals[0].seat, seat);

        let role = if same_actor { "admin" } else { "viewer" };
        let next_lease = door.lease(&door.sign_in_with_role(0, role), 0).unwrap();
        let expected_code = match cause {
            ClosingCause::NoActiveAccess => {
                *cell.admits_error.borrow_mut() = Some(codes::NO_ACTIVE_ACCESS);
                SIGNED_OUT
            }
            ClosingCause::AccessUnknown => {
                *cell.admits_error.borrow_mut() = Some("cell.unavailable");
                1013
            }
            ClosingCause::RevocationEpochUnknown => {
                cell.epoch_unknown_after.set(Some(2));
                1013
            }
            ClosingCause::RevokedDuringRenewal => {
                cell.revoke_on_admits.set(true);
                SIGNED_OUT
            }
        };

        spy.clear();
        spy.set_flush_on_hand_over(true);
        room.renewed(seat, Some(next_lease));
        let _pause = room.turn(&cell, &clock, SLICE);

        let events = spy.events();
        assert!(!events.contains(&OutletEvent::Renew), "{events:?}");
        assert!(!events.contains(&OutletEvent::HandedOver), "{events:?}");
        assert!(
            events.contains(&OutletEvent::Close(expected_code)),
            "{events:?}"
        );
        assert!(spy.flushed().is_empty(), "{:?}", spy.flushed());
        let closed = outbox.next(|held| door.resolver.stands(held, 0));
        assert!(matches!(closed, Some(Next::Close(code, _)) if code == expected_code));
        assert!(outbox.next(|held| door.resolver.stands(held, 0)).is_none());
    });
}

#[derive(Clone, Copy)]
enum EndingKind {
    RevokedBeforeServe,
    RevokedMidTurn,
    AdmitsDeniedMidTurn,
    SecondTurnInARowEnded,
    PanicWithQueuedData,
}

struct SpySeat {
    room: Arc<LiveRoom<SpyOutlet>>,
    seat: u64,
    inbox: Arc<Inbox>,
    outbox: Arc<Outbox>,
    spy: Arc<SpyOutlet>,
}

fn seat_with_spy(door: &Door, role: &str, cell: &dyn LiveCell) -> Result<SpySeat, Failure> {
    let room = Arc::new(LiveRoom::new(
        Arc::clone(&door.resolver),
        SEATS,
        Box::new(|| {}),
    ));
    let sign_in = door.sign_in_with_role(0, role);
    let lease = Arc::new(door.lease(&sign_in, 0).ok_or("no lease")?);
    let outbox = Arc::new(Outbox::new(Arc::clone(&lease)));
    let spy = Arc::new(SpyOutlet::new(
        Arc::clone(&outbox),
        Arc::clone(&door.resolver),
    ));
    let inbox = Arc::new(Inbox::default());
    let session = LiveSession::opening(
        Some(CHANGES_PROTOCOL),
        lease.actor().map(|actor| (**actor).clone()),
    );
    let opened_seat = Opened {
        session,
        lease,
        asserted: sign_in.asserted(),
    };
    let clock = || Moment { ms: 0, wall_ms: 0 };
    let seat = room
        .sit(opened_seat, &inbox, Arc::clone(&spy), clock())
        .ok_or("no seat")?;
    let subscribe =
        json!({ "type": "subscribe", "id": "s", "path": "/v1/objects/demo.Row?limit=50" });
    inbox
        .push(subscribe.to_string())
        .map_err(|_full| "inbox full")?;
    while room.turn(cell, &clock, SLICE) == Pause::More {}
    Ok(SpySeat {
        room,
        seat,
        inbox,
        outbox,
        spy,
    })
}

#[test]
fn ending_or_panicking_turn_never_flushes_queued_data_before_close() {
    let domain = [
        EndingKind::RevokedBeforeServe,
        EndingKind::RevokedMidTurn,
        EndingKind::AdmitsDeniedMidTurn,
        EndingKind::SecondTurnInARowEnded,
        EndingKind::PanicWithQueuedData,
    ];
    check_property(domain, |kind| {
        let door = Door::new().unwrap();
        let cell = ControlledCell::new();
        let SpySeat {
            room,
            inbox,
            outbox,
            spy,
            ..
        } = seat_with_spy(&door, "reader", &cell).unwrap();
        let clock = || Moment { ms: 0, wall_ms: 0 };
        while outbox.next(|held| door.resolver.stands(held, 0)).is_some() {}

        if !matches!(kind, EndingKind::SecondTurnInARowEnded) {
            spy.clear();
            cell.cell.0.borrow_mut().edit(0);
            cell.cell.0.borrow_mut().saved();
            room.committed(&cell, Some(name_of(1)));
            while room.turn(&cell, &clock, SLICE) == Pause::More {}
            assert!(spy.events().contains(&OutletEvent::Send(Purpose::Data)));
        }

        spy.clear();
        spy.set_flush_on_hand_over(true);
        let sub2 =
            json!({ "type": "subscribe", "id": "s2", "path": "/v1/objects/demo.Row?limit=40" });
        let catch_up = json!({ "type": "catchUp", "id": "c1" });
        let expected_code = match kind {
            EndingKind::RevokedBeforeServe => {
                cell.revoke_ana();
                inbox.push(catch_up.to_string()).unwrap();
                SIGNED_OUT
            }
            EndingKind::RevokedMidTurn => {
                cell.revoke_on_ask.set(true);
                inbox.push(sub2.to_string()).unwrap();
                SIGNED_OUT
            }
            EndingKind::AdmitsDeniedMidTurn => {
                *cell.admits_error.borrow_mut() = Some(codes::NO_ACTIVE_ACCESS);
                inbox.push(catch_up.to_string()).unwrap();
                SIGNED_OUT
            }
            EndingKind::SecondTurnInARowEnded => {
                cell.deny_after_first_ask.set(true);
                inbox.push(sub2.to_string()).unwrap();
                inbox.push(catch_up.to_string()).unwrap();
                SIGNED_OUT
            }
            EndingKind::PanicWithQueuedData => {
                cell.panic_on_ask.set(true);
                inbox.push(sub2.to_string()).unwrap();
                BROKEN
            }
        };

        let pause = room.turn(&cell, &clock, Slice { seats: 1, ms: 10 });
        if matches!(kind, EndingKind::PanicWithQueuedData) {
            assert_eq!(pause, Pause::Broken);
        }
        let events = spy.events();
        if matches!(kind, EndingKind::SecondTurnInARowEnded) {
            assert!(
                events.contains(&OutletEvent::Send(Purpose::Data)),
                "{events:?}"
            );
        }
        assert!(!events.contains(&OutletEvent::HandedOver), "{events:?}");
        assert!(
            events.contains(&OutletEvent::Close(expected_code)),
            "{events:?}"
        );
        assert!(spy.flushed().is_empty(), "{:?}", spy.flushed());
        let closed = outbox.next(|held| door.resolver.stands(held, 0));
        assert!(matches!(closed, Some(Next::Close(code, _)) if code == expected_code));
        assert!(outbox.next(|held| door.resolver.stands(held, 0)).is_none());
    });
}

struct RoleDowngradeCell {
    seq: Held<u64>,
    viewer_admitted: Held<bool>,
    probe_during_renewal: Held<bool>,
    outbox: Arc<Outbox>,
    resolver: Arc<PrincipalResolver>,
    probed: RefCell<Vec<String>>,
}

impl RoleDowngradeCell {
    fn probe(&self) {
        if !self.probe_during_renewal.get() {
            return;
        }
        while let Some(next) = self.outbox.next(|held| self.resolver.stands(held, 0)) {
            match next {
                Next::Frame(frame) => {
                    let (text, _) = opened(frame);
                    self.probed.borrow_mut().push(text);
                }
                Next::Close(_, _) | Next::Pong(_) => break,
            }
        }
    }
}

impl LiveCell for RoleDowngradeCell {
    fn revocation_epoch(&self, _: &str) -> Option<u64> {
        Some(0)
    }

    fn newest_end_of_sign_ins(&self) -> Option<u64> {
        Some(0)
    }

    fn admits(&self, actor: Option<&LocalActor>) -> Result<(), Refusal> {
        self.probe();
        let is_admin = actor.is_some_and(|actor| actor.has_any(&["admin"]));
        if is_admin || self.viewer_admitted.get() {
            Ok(())
        } else {
            Err(Refusal::new(
                StatusCode::FORBIDDEN,
                codes::NO_ACTIVE_ACCESS,
                "",
                "",
            ))
        }
    }

    fn now_ms(&self) -> u64 {
        self.seq.get()
    }

    fn head(&self) -> u64 {
        self.seq.get()
    }

    fn rules(&self) -> Rules {
        self.probe();
        Rules {
            cell: "demo".to_owned(),
            policy: None,
            model: Some(1),
        }
    }

    fn written_between(&self, after: u64, through: u64) -> Option<Vec<(u64, Written)>> {
        let written = (after..through).map(|at| {
            (
                at.saturating_add(1),
                Written {
                    kinds: ["demo.Row".to_owned()].into(),
                    key: "r0".to_owned(),
                },
            )
        });
        Some(written.collect())
    }

    fn ask(&self, question: &Question) -> Reply {
        let is_admin = question
            .actor()
            .is_some_and(|actor| actor.has_any(&["admin"]));
        let version = self.seq.get();
        let body = if is_admin {
            json!({ "total": 1, "records": [{ "version": version, "secret": "admin-only-secret" }] })
        } else {
            json!({ "total": 1, "records": [{ "version": version, "public": "viewer-public" }] })
        };
        Reply {
            status: 200,
            body: body.to_string(),
            marked: false,
        }
    }
}

fn drain_outbox(
    room: &LiveRoom<SpyOutlet>,
    cell: &dyn LiveCell,
    outbox: &Outbox,
    resolver: &PrincipalResolver,
    delivered: &mut Vec<String>,
) -> Option<u16> {
    let clock = || Moment { ms: 0, wall_ms: 0 };
    let mut closed_code = None;
    for _ in 0..32 {
        while let Some(next) = outbox.next(|held| resolver.stands(held, 0)) {
            match next {
                Next::Frame(frame) => delivered.push(opened(frame).0),
                Next::Close(code, _) => closed_code = Some(code),
                Next::Pong(_) => unreachable!("nobody asked"),
            }
        }
        if closed_code.is_some() || room.turn(cell, &clock, SLICE) != Pause::More {
            break;
        }
    }
    while let Some(next) = outbox.next(|held| resolver.stands(held, 0)) {
        match next {
            Next::Frame(frame) => delivered.push(opened(frame).0),
            Next::Close(code, _) => closed_code = Some(code),
            Next::Pong(_) => unreachable!("nobody asked"),
        }
    }
    closed_code
}

fn seat_role_downgrade(door: &Door) -> Result<(SpySeat, RoleDowngradeCell), Failure> {
    let room = Arc::new(LiveRoom::new(
        Arc::clone(&door.resolver),
        SEATS,
        Box::new(|| {}),
    ));
    let admin_sign_in = door.sign_in_with_role(0, "admin");
    let admin_lease = Arc::new(door.lease(&admin_sign_in, 0).ok_or("no admin lease")?);
    let outbox = Arc::new(Outbox::new(Arc::clone(&admin_lease)));
    let spy = Arc::new(SpyOutlet::new(
        Arc::clone(&outbox),
        Arc::clone(&door.resolver),
    ));
    let inbox = Arc::new(Inbox::default());
    let cell = RoleDowngradeCell {
        seq: Held::new(1),
        viewer_admitted: Held::new(true),
        probe_during_renewal: Held::new(false),
        outbox: Arc::clone(&outbox),
        resolver: Arc::clone(&door.resolver),
        probed: RefCell::new(Vec::new()),
    };
    let session = LiveSession::opening(
        Some(CHANGES_PROTOCOL),
        admin_lease.actor().map(|actor| (**actor).clone()),
    );
    let opened_seat = Opened {
        session,
        lease: admin_lease,
        asserted: admin_sign_in.asserted(),
    };
    let clock = || Moment { ms: 0, wall_ms: 0 };
    let seat = room
        .sit(opened_seat, &inbox, Arc::clone(&spy), clock())
        .ok_or("no seat")?;
    let subscribe =
        json!({ "type": "subscribe", "id": "s", "path": "/v1/objects/demo.Row?limit=50" });
    inbox
        .push(subscribe.to_string())
        .map_err(|_full| "inbox full")?;
    while room.turn(&cell, &clock, SLICE) == Pause::More {}
    Ok((
        SpySeat {
            room,
            seat,
            inbox,
            outbox,
            spy,
        },
        cell,
    ))
}

#[test]
fn role_downgrade_renewal_drops_prior_role_data_before_db_work() {
    let domain = [
        (false, false, true),
        (false, false, false),
        (false, true, true),
        (false, true, false),
        (true, false, true),
        (true, false, false),
        (true, true, true),
        (true, true, false),
    ];
    check_property(domain, |(has_caught_up, has_notice, viewer_admitted)| {
        let door = Door::new().unwrap();
        let (
            SpySeat {
                room,
                seat,
                inbox,
                outbox,
                spy,
            },
            cell,
        ) = seat_role_downgrade(&door).unwrap();
        let clock = || Moment { ms: 0, wall_ms: 0 };
        let mut initial = Vec::new();
        while let Some(Next::Frame(frame)) = outbox.next(|held| door.resolver.stands(held, 0)) {
            initial.push(opened(frame).0);
        }
        assert!(
            initial
                .iter()
                .any(|text| text.contains("admin-only-secret"))
        );

        cell.seq.set(2);
        room.committed(&cell, Some(name_of(1)));
        while room.turn(&cell, &clock, SLICE) == Pause::More {}
        if has_caught_up {
            inbox
                .push(json!({ "type": "catchUp", "id": "c1" }).to_string())
                .unwrap();
            while room.turn(&cell, &clock, SLICE) == Pause::More {}
        }
        if has_notice {
            inbox
                .push(json!({ "type": "other", "id": "bad" }).to_string())
                .unwrap();
            while room.turn(&cell, &clock, SLICE) == Pause::More {}
        }

        let renew = json!({ "type": "renew", "id": "r", "token": secret(0) });
        inbox.push(renew.to_string()).unwrap();
        while room.turn(&cell, &clock, SLICE) == Pause::More {}
        assert_eq!(room.renewals().len(), 1);

        let viewer_lease = door.lease(&door.sign_in_with_role(0, "viewer"), 0).unwrap();
        spy.clear();
        cell.viewer_admitted.set(viewer_admitted);
        cell.probe_during_renewal.set(true);
        room.renewed(seat, Some(viewer_lease));
        let _pause = room.turn(&cell, &clock, SLICE);
        cell.probe_during_renewal.set(false);

        let mut delivered = cell.probed.borrow().clone();
        assert!(
            delivered
                .iter()
                .all(|text| !text.contains("admin-only-secret")),
            "admin data leaked during renewal DB work: {delivered:?}"
        );
        let closed_code = drain_outbox(&room, &cell, &outbox, &door.resolver, &mut delivered);
        assert!(
            delivered
                .iter()
                .all(|text| !text.contains("admin-only-secret")),
            "admin data delivered after downgrade: {delivered:?}"
        );
        if viewer_admitted {
            assert_eq!(closed_code, None);
            assert!(
                delivered
                    .iter()
                    .any(|text| text.contains(r#""type":"access""#))
            );
            assert!(delivered.iter().any(|text| text.contains("viewer-public")));
            if has_caught_up {
                assert!(
                    delivered
                        .iter()
                        .any(|text| text.contains(r#""type":"caughtUp""#))
                );
            }
        } else {
            assert_eq!(closed_code, Some(SIGNED_OUT));
            assert!(!spy.events().contains(&OutletEvent::Renew));
        }
    });
}
