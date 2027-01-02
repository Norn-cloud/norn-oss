#![allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::panic,
    reason = "the model check stops at the first difference"
)]

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, VecDeque};

use hegel::generators as gs;
use http::StatusCode;
use norn_api::LocalActor;
use norn_api::live::{
    CHANGES_PROTOCOL, Doorway, LiveCell, LiveReads, LiveSession, MAX_UNSIGNED, Outgoing, Question,
    Reply, Rules, SNAPSHOTS_PROTOCOL, Written, closing,
};
use norn_api::refusal::{Refusal, codes};
use norn_kernel::authz::ActorKind;
use norn_testkit::finite::check_property;
use serde_json::{Value, json};

pub(crate) const PEOPLE: [&str; 3] = ["ana", "ben", "cara"];

#[derive(Clone)]
pub(crate) struct Row {
    pub(crate) id: u8,
    pub(crate) edits: u64,
    pub(crate) readers: BTreeSet<usize>,
}

#[derive(Clone, Default)]
pub(crate) struct World {
    pub(crate) seq: u64,
    pub(crate) rows: Vec<Row>,
    pub(crate) barred: BTreeSet<usize>,
    pub(crate) named: bool,
    pub(crate) marked: bool,
    pub(crate) model: u64,
    pub(crate) epochs: BTreeMap<String, u64>,
    pub(crate) ends: u64,
}

pub(crate) struct Cell(pub(crate) RefCell<World>, pub(crate) RefCell<u64>);

fn token(row: &Row) -> String {
    format!("held-{}-{}-", row.id, row.edits)
}

pub(crate) fn one_of(pick: usize) -> usize {
    pick % PEOPLE.len()
}

pub(crate) fn name_of(who: usize) -> &'static str {
    PEOPLE[who]
}

impl World {
    pub(crate) fn edit(&mut self, place: usize) {
        self.rows[place].edits += 1;
    }

    pub(crate) fn saved(&mut self) {
        self.seq += 1;
    }

    pub(crate) fn body(&self, person: usize) -> (u16, Value) {
        if self.barred.contains(&person) {
            return (403, json!({ "code": "authz.denied" }));
        }
        let rows = self
            .rows
            .iter()
            .filter(|row| row.readers.contains(&person))
            .map(|row| {
                let mut record = json!({
                    "version": row.edits,
                    "values": { "held": token(row), "even": row.edits % 2 == 0 },
                });
                if row.edits % 3 == 0 {
                    record["values"]["third"] = json!([row.edits, { "id": "inner" }]);
                }
                if self.named {
                    record["id"] = json!(format!("r{}", row.id));
                }
                record
            })
            .collect::<Vec<_>>();
        (200, json!({ "total": rows.len(), "records": rows }))
    }

    pub(crate) fn hidden_tokens(&self, person: usize) -> Vec<String> {
        self.rows
            .iter()
            .filter(|row| self.barred.contains(&person) || !row.readers.contains(&person))
            .map(token)
            .collect()
    }
}

pub(crate) fn person(question: &Question) -> usize {
    let actor = question.actor().unwrap();
    PEOPLE
        .iter()
        .position(|name| *name == actor.user_id)
        .unwrap()
}

impl LiveCell for Cell {
    fn revocation_epoch(&self, person: &str) -> Option<u64> {
        Some(self.0.borrow().epochs.get(person).copied().unwrap_or(0))
    }

    fn newest_end_of_sign_ins(&self) -> Option<u64> {
        Some(self.0.borrow().ends)
    }

    fn admits(&self, _: Option<&LocalActor>) -> Result<(), Refusal> {
        Ok(())
    }

    fn now_ms(&self) -> u64 {
        self.0.borrow().seq
    }

    fn head(&self) -> u64 {
        self.0.borrow().seq
    }

    fn rules(&self) -> Rules {
        Rules {
            cell: "demo".to_owned(),
            policy: None,
            model: Some(self.0.borrow().model),
        }
    }

    fn written_between(&self, after: u64, through: u64) -> Option<Vec<(u64, Written)>> {
        let row = |kind: &str| Written {
            kinds: [kind.to_owned()].into(),
            key: "r0".to_owned(),
        };
        let written = (after..through).map(|at| {
            (
                at + 1,
                row(["demo.Row", "demo.Other"][usize::from(at % 3 == 0)]),
            )
        });
        Some(written.collect())
    }

    fn ask(&self, question: &Question) -> Reply {
        *self.1.borrow_mut() += 1;
        let world = self.0.borrow();
        let (status, body) = world.body(person(question));
        Reply {
            status,
            body: body.to_string(),
            marked: world.marked,
        }
    }
}

pub(crate) fn says(sent: Option<&Outgoing>, kind: &str) -> bool {
    matches!(sent, Some(Outgoing::Message(text)) if text.to_string().contains(&format!(r#""type":"{kind}""#)))
}

pub(crate) struct Screen {
    person: usize,
    pub(crate) session: LiveSession,
    pub(crate) held: Option<(String, u16, Value)>,
    scope: Option<String>,
    at: u64,
    covers: u64,
    behind: Option<u64>,
    pub(crate) caught_up: Vec<String>,
}

fn place(items: &[Value], step: &Value) -> usize {
    items.iter().position(|item| &item["id"] == step).unwrap()
}

fn follow<'a>(root: &'a mut Value, path: &[Value]) -> &'a mut Value {
    path.iter().fold(root, |held, step| {
        if held.is_array() {
            let index = place(held.as_array().unwrap(), step);
            &mut held[index]
        } else {
            &mut held[step.as_str().unwrap()]
        }
    })
}

fn put(items: &mut Vec<Value>, after: &Value, value: Value) {
    let index = if after.is_null() {
        0
    } else {
        place(items, after) + 1
    };
    items.insert(index, value);
}

fn apply(document: &mut Value, op: &Value) {
    let at = op["at"].as_array().unwrap();
    let (last, parent) = at
        .split_last()
        .map_or((&Value::Null, &[][..]), |(last, parent)| (last, parent));
    match op["op"].as_str().unwrap() {
        "set" => *follow(document, at) = op["value"].clone(),
        "remove" => match follow(document, parent) {
            Value::Array(items) => {
                items.remove(place(items, last));
            }
            Value::Object(members) => {
                members.remove(last.as_str().unwrap()).unwrap();
            }
            other => panic!("cannot remove from {other}"),
        },
        "insert" => put(
            follow(document, at).as_array_mut().unwrap(),
            &op["after"],
            op["value"].clone(),
        ),
        "move" => {
            let items = follow(document, parent).as_array_mut().unwrap();
            let moved = items.remove(place(items, last));
            put(items, &op["after"], moved);
        }
        "splice" => {
            let start = usize::try_from(op["start"].as_u64().unwrap()).unwrap();
            let removed = usize::try_from(op["remove"].as_u64().unwrap()).unwrap();
            let items = follow(document, at).as_array_mut().unwrap();
            items.splice(
                start..start + removed,
                op["insert"].as_array().unwrap().clone(),
            );
        }
        other => panic!("unknown change {other}"),
    }
}

impl Screen {
    pub(crate) fn open(person: usize, cell: &dyn LiveCell) -> Self {
        let actor = LocalActor::new(PEOPLE[person], vec![]);
        Self {
            person,
            session: LiveSession::admitted(Some(CHANGES_PROTOCOL), Some(actor), cell).unwrap(),
            held: None,
            scope: None,
            at: 0,
            covers: 0,
            behind: None,
            caught_up: Vec::new(),
        }
    }

    fn subscribe(&mut self, cell: &Cell, reads: &LiveReads, resume: bool) {
        let mut message =
            json!({ "type": "subscribe", "id": "s", "path": "/v1/objects/demo.Row?limit=50" });
        if resume && let Some((digest, _, _)) = &self.held {
            message["since"] = json!(digest);
        }
        let out = self.session.receive(reads, cell, &message.to_string());
        self.settle(cell, out);
    }

    pub(crate) fn settle(&mut self, cell: &Cell, out: Vec<Outgoing>) {
        self.take(cell, out);
        let world = cell.0.borrow();
        let (_, status, document) = self.held.as_ref().unwrap();
        assert_eq!((*status, document.clone()), world.body(self.person));
        self.covers = world.seq;
    }

    fn take(&mut self, cell: &Cell, out: Vec<Outgoing>) {
        for outgoing in out {
            let Outgoing::Message(text) = outgoing else {
                panic!("unexpected {outgoing:?}")
            };
            let text = text.to_string();
            for hidden in cell.0.borrow().hidden_tokens(self.person) {
                assert!(!text.contains(&hidden), "{text} shows {hidden}");
            }
            self.hear(&text);
        }
    }

    pub(crate) fn hear(&mut self, text: &str) {
        let message: Value = serde_json::from_str(text).unwrap();
        if message["type"] == "access" {
            let scope = message["scope"].as_str().unwrap().to_owned();
            if self
                .scope
                .replace(scope.clone())
                .is_some_and(|held| held != scope)
            {
                self.held = None;
            }
            return;
        }
        if message["type"] == "caughtUp" {
            let shown = self.held.as_ref().map(|(_, _, shown)| shown.to_string());
            self.caught_up.push(shown.unwrap_or_default());
            return;
        }
        if message["type"] == "behind" {
            let since = message["since"].as_u64().unwrap();
            assert_eq!(*self.behind.get_or_insert(since), since);
            return;
        }
        if message["type"] == "current" {
            assert_eq!(self.behind, None, "a waiting page was called current");
        } else {
            self.behind = None;
        }
        self.at = message["at"].as_u64().unwrap();
        let digest = || message["digest"].as_str().unwrap().to_owned();
        match message["type"].as_str().unwrap() {
            "snapshot" => {
                let status = u16::try_from(message["status"].as_u64().unwrap()).unwrap();
                self.held = Some((digest(), status, message["body"].clone()));
            }
            "change" => {
                let (held, _, document) = self.held.as_mut().unwrap();
                assert_eq!(message["from"], json!(held));
                for op in message["ops"].as_array().unwrap() {
                    apply(document, op);
                }
                *held = digest();
            }
            "current" => {}
            other => panic!("unknown message {other}"),
        }
    }
}

#[hegel::test(crate::hegel_cases(400))]
fn every_screen_equals_a_fresh_read_and_never_shows_a_hidden_value(tc: hegel::TestCase) {
    let first = World {
        named: tc.draw(gs::booleans()),
        ..World::default()
    };
    let mut worlds = vec![first.clone()];
    let mut wrote = [0_u64; PEOPLE.len()];
    let cell = Cell(RefCell::new(first), RefCell::default());
    let reads = LiveReads::default();
    let mut screens: BTreeMap<usize, Screen> = BTreeMap::new();
    let steps = tc.draw(crate::ints(1_usize, 24));
    let mut created = 0_u8;
    for _ in 0..steps {
        let action = tc.draw(crate::ints(0_u8, 11));
        let slot = tc.draw(crate::ints(0_usize, 3));
        let who = tc.draw(crate::ints(0_usize, PEOPLE.len() - 1));
        let pick = tc.draw(crate::ints(0_usize, 15));
        let mut world = cell.0.borrow_mut();
        let chosen = (!world.rows.is_empty()).then(|| pick % world.rows.len());
        let committed = match (action, chosen) {
            (0 | 1, _) => {
                let at = chosen.unwrap_or(0);
                let readers = (0..PEOPLE.len())
                    .filter(|person| (pick >> person) & 1 == 0)
                    .collect();
                world.rows.insert(
                    at,
                    Row {
                        id: created,
                        edits: 1,
                        readers,
                    },
                );
                created += 1;
                true
            }
            (2, Some(row)) => {
                world.rows[row].edits += 1;
                true
            }
            (3, Some(row)) => {
                if !world.rows[row].readers.remove(&who) {
                    world.rows[row].readers.insert(who);
                }
                true
            }
            (4, Some(row)) => {
                world.rows.remove(row);
                true
            }
            (5, Some(row)) => {
                world.rows.rotate_left(row);
                true
            }
            (6, _) => {
                if !world.barred.remove(&who) {
                    world.barred.insert(who);
                }
                true
            }
            (10, _) => {
                world.model += 1;
                true
            }
            _ => false,
        };
        world.seq += u64::from(committed);
        drop(world);
        if committed {
            let writer = tc.draw(crate::ints(0_usize, PEOPLE.len() - 1));
            let world = cell.0.borrow().clone();
            wrote[writer] = world.seq;
            worlds.push(world);
            reads.committed(&cell, Some(PEOPLE[writer]));
        }
        match action {
            7 => {
                let mut screen = Screen::open(who, &cell);
                screen.subscribe(&cell, &reads, false);
                screens.insert(slot, screen);
            }
            8 => {
                if let Some(screen) = screens.get_mut(&slot) {
                    let mut again = Screen::open(screen.person, &cell);
                    again.held = screen.held.take();
                    again.scope = screen.scope.take();
                    again.subscribe(&cell, &reads, true);
                    *screen = again;
                }
            }
            9 => {
                if let Some(screen) = screens.get_mut(&slot) {
                    screen.person = who;
                    let actor = Some(LocalActor::new(PEOPLE[who], vec![]));
                    let out = screen.session.renew(&reads, &cell, actor);
                    screen.settle(&cell, out);
                }
            }
            11 => {
                if let Some(screen) = screens.get_mut(&slot) {
                    let ask = r#"{"type":"catchUp","id":"mine"}"#;
                    let own = wrote[screen.person];
                    let before = *cell.1.borrow();
                    let same_rules = worlds[usize::try_from(screen.covers).unwrap()].model
                        == cell.0.borrow().model;
                    let out = screen.session.receive(&reads, &cell, ask);
                    if same_rules && own <= screen.covers {
                        assert_eq!(*cell.1.borrow(), before, "a hidden commit was read");
                    }
                    assert!(says(out.last(), r#"caughtUp","id":"mine"#), "{out:?}");
                    screen.take(&cell, out);
                    let (_, status, document) = screen.held.as_ref().unwrap();
                    let held = (*status, document.clone());
                    let since = usize::try_from(own).unwrap();
                    assert!(
                        worlds[since..]
                            .iter()
                            .any(|world| world.body(screen.person) == held),
                        "the answer misses the person's own change"
                    );
                }
            }
            _ => {}
        }
        for (slot, screen) in &mut screens {
            if (pick >> slot) & 1 == 0 {
                let out = screen.session.refresh_likely(&reads, &cell);
                screen.take(&cell, out);
            } else if pick.is_multiple_of(5) {
                let mut out = Vec::new();
                while screen.session.overdue(&reads) {
                    out.extend(screen.session.refresh_oldest(&reads, &cell));
                }
                screen.settle(&cell, out);
            }
        }
    }
    for screen in screens.values_mut() {
        let out = screen.session.pulse(&reads, &cell);
        screen.settle(&cell, out);
        assert_eq!(screen.at, cell.0.borrow().seq);
    }
}

#[hegel::test(crate::hegel_cases(200))]
fn a_finished_count_reaches_every_screen_without_a_commit(tc: hegel::TestCase) {
    let rows = (0..tc.draw(crate::ints(1_u8, 4))).map(|id| Row {
        id,
        edits: 1,
        readers: (0..PEOPLE.len())
            .filter(|_| tc.draw(gs::booleans()))
            .collect(),
    });
    let world = World {
        rows: rows.collect(),
        ..World::default()
    };
    let cell = Cell(RefCell::new(world), RefCell::default());
    let reads = LiveReads::default();
    let mut screens: Vec<_> = (0..tc.draw(crate::ints(1_usize, 4)))
        .map(|_| Screen::open(tc.draw(crate::ints(0_usize, PEOPLE.len() - 1)), &cell))
        .collect();
    for screen in &mut screens {
        screen.subscribe(&cell, &reads, false);
    }
    for row in &mut cell.0.borrow_mut().rows {
        row.edits += tc.draw(crate::ints(0_u64, 2));
    }
    reads.counted();
    for screen in &mut screens {
        let mut out = screen.session.refresh_likely(&reads, &cell);
        while screen.session.overdue(&reads) {
            out.extend(screen.session.refresh_oldest(&reads, &cell));
        }
        screen.settle(&cell, out);
    }
}

struct Busy {
    cell: Cell,
    moves: RefCell<u32>,
    late: RefCell<Option<u64>>,
    waited: RefCell<u64>,
}

impl LiveCell for Busy {
    fn revocation_epoch(&self, person: &str) -> Option<u64> {
        self.cell.revocation_epoch(person)
    }

    fn newest_end_of_sign_ins(&self) -> Option<u64> {
        self.cell.newest_end_of_sign_ins()
    }

    fn admits(&self, _: Option<&LocalActor>) -> Result<(), Refusal> {
        Ok(())
    }

    fn now_ms(&self) -> u64 {
        self.cell.now_ms() + *self.waited.borrow()
    }

    fn head(&self) -> u64 {
        self.late.borrow().unwrap_or_else(|| self.cell.head())
    }

    fn rules(&self) -> Rules {
        self.cell.rules()
    }

    fn written_between(&self, after: u64, through: u64) -> Option<Vec<(u64, Written)>> {
        self.cell.written_between(after, through)
    }

    fn ask(&self, question: &Question) -> Reply {
        let mut moves = self.moves.borrow_mut();
        let Some(left) = moves.checked_sub(1) else {
            return self.cell.ask(question);
        };
        *moves = left;
        self.cell.0.borrow_mut().seq += 1;
        Reply {
            status: 409,
            body: json!({ "code": "object.snapshot_moved" }).to_string(),
            marked: false,
        }
    }
}

impl Busy {
    fn show(&self, screen: &mut Screen, out: Vec<Outgoing>) {
        for outgoing in out {
            let before = screen.held.take().map(|(digest, status, document)| {
                screen.held = Some((digest, status, document.clone()));
                document
            });
            let current = says(Some(&outgoing), "current");
            let aside = says(Some(&outgoing), "access") || says(Some(&outgoing), "behind");
            let waited = screen.behind.is_some();
            screen.take(&self.cell, vec![outgoing]);
            if aside {
                continue;
            }
            let (_, status, document) = screen.held.as_ref().unwrap();
            assert_eq!(*status, 200, "an unfinished read was sent");
            if before.as_ref() == Some(document) {
                assert!(current || waited, "a message without a change");
            } else {
                assert!(!current, "a change without a message");
            }
            assert_eq!(
                (*status, document.clone()),
                self.cell.0.borrow().body(screen.person)
            );
        }
    }
}

#[hegel::test(crate::hegel_cases(300))]
fn a_read_that_keeps_moving_sends_nothing_and_loses_no_change(tc: hegel::TestCase) {
    let busy = Busy {
        cell: Cell(RefCell::default(), RefCell::default()),
        moves: RefCell::new(tc.draw(crate::ints(0_u32, 20))),
        late: RefCell::default(),
        waited: RefCell::default(),
    };
    for person in 0..2 {
        busy.cell.0.borrow_mut().rows.push(Row {
            id: u8::try_from(person).unwrap(),
            edits: 1,
            readers: [person].into(),
        });
    }
    let reads = LiveReads::default();
    let mut screen = Screen::open(0, &busy);
    let ask = r#"{"type":"subscribe","id":"s","path":"/v1/objects/demo.Row?limit=50"}"#;
    let first = screen.session.receive(&reads, &busy, ask);
    busy.show(&mut screen, first);
    for _ in 0..tc.draw(crate::ints(0_usize, 12)) {
        let row = tc.draw(crate::ints(0_usize, 1));
        let mut world = busy.cell.0.borrow_mut();
        world.rows[row].edits += 1;
        world.seq += 1;
        drop(world);
        reads.committed(&busy, Some(PEOPLE[1]));
        *busy.moves.borrow_mut() = tc.draw(crate::ints(0_u32, 20));
        let out = match tc.draw(crate::ints(0_u8, 2)) {
            0 => screen.session.refresh_likely(&reads, &busy),
            1 => screen.session.refresh_oldest(&reads, &busy),
            _ => screen.session.pulse(&reads, &busy),
        };
        busy.show(&mut screen, out);
    }
    *busy.moves.borrow_mut() = 0;
    let out = screen.session.pulse(&reads, &busy);
    assert!(says(out.last(), "current"), "{out:?}");
    busy.show(&mut screen, out);
}

#[hegel::test(crate::hegel_cases(200))]
fn a_writer_is_caught_up_only_with_every_own_change_shown(tc: hegel::TestCase) {
    let busy = Busy {
        cell: Cell(RefCell::default(), RefCell::default()),
        moves: RefCell::new(0),
        late: RefCell::default(),
        waited: RefCell::default(),
    };
    busy.cell.0.borrow_mut().rows.push(Row {
        id: 0,
        edits: 1,
        readers: [0].into(),
    });
    let reads = LiveReads::default();
    let mut screen = Screen::open(0, &busy);
    screen.subscribe(&busy.cell, &reads, false);
    for _ in 0..tc.draw(crate::ints(1_usize, 6)) {
        let before = busy.cell.head();
        for _ in 0..tc.draw(crate::ints(1_u8, 4)) {
            let mut world = busy.cell.0.borrow_mut();
            world.rows[0].edits += 1;
            world.seq += 1;
        }
        let mut told = vec![busy.cell.head()];
        for _ in 0..tc.draw(crate::ints(0_usize, 3)) {
            told.push(tc.draw(crate::ints(before, busy.cell.head())));
        }
        let unread = tc.draw(gs::booleans());
        if unread {
            told[0] = 0;
        }
        if tc.draw(gs::booleans()) {
            told.reverse();
        }
        for head in told {
            *busy.late.borrow_mut() = Some(head);
            reads.committed(&busy, Some(PEOPLE[0]));
        }
        let ask = r#"{"type":"catchUp","id":"mine"}"#;
        if unread {
            *busy.late.borrow_mut() = Some(0);
            let mut out = screen.session.receive(&reads, &busy, ask);
            let last = out.pop();
            assert!(
                matches!(&last, Some(Outgoing::Message(text)) if text.to_string().contains("live.still_moving")),
                "{last:?}"
            );
            screen.settle(&busy.cell, out);
        }
        *busy.late.borrow_mut() = None;
        let out = screen.session.receive(&reads, &busy, ask);
        assert!(says(out.last(), "caughtUp"), "{out:?}");
        screen.settle(&busy.cell, out);
        busy.cell.0.borrow_mut().rows[0].edits += 1;
        busy.cell.0.borrow_mut().seq += 1;
        reads.committed(&busy, Some(PEOPLE[1]));
        let asked = *busy.cell.1.borrow();
        let out = screen.session.receive(&reads, &busy, ask);
        assert_eq!(out.len(), 1, "{out:?}");
        assert_eq!(*busy.cell.1.borrow(), asked, "a hidden commit was read");
    }
}

#[hegel::test(crate::hegel_cases(200))]
fn every_writer_of_one_commit_is_caught_up_only_with_their_own_changes(tc: hegel::TestCase) {
    let cell = Cell(RefCell::default(), RefCell::default());
    for id in 0..3 {
        cell.0.borrow_mut().rows.push(Row {
            id,
            edits: 1,
            readers: [0, 1, 2].into(),
        });
    }
    let reads = LiveReads::default();
    let mut screens = [0, 1, 2].map(|who| Screen::open(who, &cell));
    for screen in &mut screens {
        screen.subscribe(&cell, &reads, false);
    }
    for _ in 0..tc.draw(crate::ints(1_usize, 6)) {
        let mut writes = Vec::new();
        for _ in 0..tc.draw(crate::ints(1_u8, 5)) {
            let who = tc.draw(crate::ints(0_usize, 2));
            let mut world = cell.0.borrow_mut();
            world.rows[who].edits += 1;
            world.seq += 1;
            writes.push((Some(PEOPLE[who]), world.seq));
        }
        if tc.draw(gs::booleans()) {
            writes.reverse();
        }
        reads.committed_together(&cell, &writes);
        for (who, screen) in screens.iter_mut().enumerate() {
            if tc.draw(gs::booleans()) {
                continue;
            }
            let ask = r#"{"type":"catchUp","id":"mine"}"#;
            let out = screen.session.receive(&reads, &cell, ask);
            assert!(says(out.last(), "caughtUp"), "{out:?}");
            screen.take(&cell, out);
            let shown = screen.held.as_ref().unwrap().2.to_string();
            assert!(shown.contains(&token(&cell.0.borrow().rows[who])));
        }
    }
}

#[hegel::test(crate::hegel_cases(200))]
fn a_pulse_ends_whoever_leaves_during_it(tc: hegel::TestCase) {
    let cell = Cell(RefCell::default(), RefCell::default());
    let reads = LiveReads::default();
    let mut session = Screen::open(0, &cell).session;
    for id in 0..tc.draw(crate::ints(1_u8, 5)) {
        let path = format!("/v1/objects/demo.Row?limit={}", id + 1);
        let ask = json!({ "type": "subscribe", "id": id.to_string(), "path": path });
        session.receive(&reads, &cell, &ask.to_string());
    }
    let mut out = session.begin_pulse(&reads, &cell);
    while !says(out.last(), "current") {
        for _ in 0..tc.draw(crate::ints(0_u8, 3)) {
            let leaves = tc.draw(crate::ints(0_u8, 4));
            let leave = json!({ "type": "unsubscribe", "id": leaves.to_string() });
            session.receive(&reads, &cell, &leave.to_string());
        }
        out = session.next_due(&reads, &cell).unwrap();
    }
}

#[hegel::test(crate::hegel_cases(100))]
fn pulses_that_start_over_still_read_every_page(tc: hegel::TestCase) {
    let cell = Cell(RefCell::default(), RefCell::default());
    cell.0.borrow_mut().rows.push(Row {
        id: 0,
        edits: 1,
        readers: [0].into(),
    });
    let reads = LiveReads::default();
    let mut session = Screen::open(0, &cell).session;
    let pages = tc.draw(crate::ints(1_u8, 6));
    for id in 0..pages {
        let path = format!("/v1/objects/demo.Row?limit={}", id + 1);
        let ask = json!({ "type": "subscribe", "id": id.to_string(), "path": path });
        session.receive(&reads, &cell, &ask.to_string());
    }
    for _ in 0..tc.draw(crate::ints(1_usize, 4)) {
        let mut world = cell.0.borrow_mut();
        world.rows[0].edits += 1;
        world.seq += 1;
        drop(world);
        reads.committed(&cell, Some(PEOPLE[1]));
        for _ in 0..pages {
            session.begin_pulse(&reads, &cell);
            let out = session.next_due(&reads, &cell).unwrap();
            assert!(says(out.first(), "change") || says(out.first(), "snapshot"));
        }
    }
}

#[hegel::test(crate::hegel_cases(200))]
fn a_page_is_called_current_as_of_its_read(tc: hegel::TestCase) {
    let busy = Busy {
        cell: Cell(RefCell::default(), RefCell::default()),
        moves: RefCell::new(0),
        late: RefCell::default(),
        waited: RefCell::default(),
    };
    let reads = LiveReads::default();
    let mut screens = [0, 0].map(|who| Screen::open(who, &busy));
    for screen in &mut screens {
        screen.subscribe(&busy.cell, &reads, false);
    }
    let mut read_at = busy.now_ms();
    for _ in 0..tc.draw(crate::ints(1_usize, 12)) {
        *busy.waited.borrow_mut() += tc.draw(crate::ints(0_u64, 400));
        let asked = *busy.cell.1.borrow();
        let screen = &mut screens[tc.draw(crate::ints(0_usize, 1))];
        let out = screen.session.pulse(&reads, &busy);
        screen.take(&busy.cell, out);
        if *busy.cell.1.borrow() != asked {
            read_at = busy.now_ms();
        }
        assert_eq!(screen.at, read_at);
    }
}

#[hegel::test(crate::hegel_cases(100))]
fn a_screen_that_returns_during_a_moving_read_is_not_told_its_answer_is_current(
    tc: hegel::TestCase,
) {
    let busy = Busy {
        cell: Cell(RefCell::default(), RefCell::default()),
        moves: RefCell::new(0),
        late: RefCell::default(),
        waited: RefCell::default(),
    };
    busy.cell.0.borrow_mut().rows.push(Row {
        id: 0,
        edits: 1,
        readers: [0].into(),
    });
    let reads = LiveReads::default();
    let mut screen = Screen::open(0, &busy);
    screen.subscribe(&busy.cell, &reads, false);
    let held = screen.held.as_ref().unwrap().0.clone();
    {
        let mut world = busy.cell.0.borrow_mut();
        world.rows[0].edits += 1;
        world.seq += 1;
    }
    reads.committed(&busy, Some(PEOPLE[1]));
    *busy.moves.borrow_mut() = tc.draw(crate::ints(0_u32, 20));
    screen.session = Screen::open(0, &busy).session;
    let ask = json!({
        "type": "subscribe", "id": "s", "path": "/v1/objects/demo.Row?limit=50", "since": held
    });
    let out = screen.session.receive(&reads, &busy, &ask.to_string());
    busy.show(&mut screen, out);
    *busy.moves.borrow_mut() = 0;
    let out = screen.session.pulse(&reads, &busy);
    screen.settle(&busy.cell, out);
}

#[hegel::test(crate::hegel_cases(300))]
fn a_waiting_page_hears_so_at_every_pulse_and_again_when_it_is_current(tc: hegel::TestCase) {
    let busy = Busy {
        cell: Cell(RefCell::default(), RefCell::default()),
        moves: RefCell::new(0),
        late: RefCell::default(),
        waited: RefCell::default(),
    };
    busy.cell.0.borrow_mut().rows.push(Row {
        id: 0,
        edits: 1,
        readers: [0].into(),
    });
    let reads = LiveReads::default();
    let mut screen = Screen::open(0, &busy);
    screen.subscribe(&busy.cell, &reads, false);
    let mut missed_at = None;
    for _ in 0..tc.draw(crate::ints(1_usize, 16)) {
        let shown = tc.draw(gs::booleans());
        let mut world = busy.cell.0.borrow_mut();
        world.rows[0].edits += u64::from(shown);
        world.seq += 1;
        drop(world);
        reads.committed(&busy, Some(PEOPLE[1]));
        *busy.waited.borrow_mut() += tc.draw(crate::ints(0_u64, 700));
        *busy.moves.borrow_mut() = [0, 100][tc.draw(crate::ints(0_usize, 1))];
        let turn = tc.draw(crate::ints(0_u8, 2));
        let before = screen.behind;
        let started = busy.now_ms();
        let out = match turn {
            0 => screen.session.refresh_likely(&reads, &busy),
            1 => screen.session.refresh_behind(&reads, &busy),
            _ => screen.session.pulse(&reads, &busy),
        };
        let spoke = !out.is_empty();
        busy.show(&mut screen, out);
        if screen.session.behind() {
            let since = *missed_at.get_or_insert(started);
            let long = busy.now_ms() - since >= 1_100;
            assert!(
                !long || screen.behind.is_some(),
                "a long wait stayed silent"
            );
        } else {
            missed_at = None;
            assert_eq!(
                screen.behind, None,
                "a current page still counts as waiting"
            );
        }
        assert!(before.is_none() || screen.behind.is_none() || before == screen.behind);
        if turn == 2 {
            assert!(spoke, "a pulse stayed silent");
            assert_eq!(screen.session.behind(), screen.behind.is_some());
        }
    }
    *busy.moves.borrow_mut() = 0;
    let out = screen.session.refresh_behind(&reads, &busy);
    busy.show(&mut screen, out);
    assert!(!screen.session.behind() && screen.behind.is_none());
}

#[hegel::test(crate::hegel_cases(60))]
fn a_waiting_page_reads_less_the_longer_it_waits(tc: hegel::TestCase) {
    let busy = Busy {
        cell: Cell(RefCell::default(), RefCell::default()),
        moves: RefCell::new(u32::MAX),
        late: RefCell::default(),
        waited: RefCell::default(),
    };
    let reads = LiveReads::default();
    let mut screens = (0..tc.draw(crate::ints(1_usize, 4)))
        .map(|_| Screen::open(0, &busy))
        .collect::<Vec<_>>();
    let ask = r#"{"type":"subscribe","id":"s","path":"/v1/objects/demo.Row?limit=50"}"#;
    for screen in &mut screens {
        let first = screen.session.receive(&reads, &busy, ask);
        busy.show(screen, first);
    }
    let commits = tc.draw(crate::ints(1_u32, 200));
    let before = *busy.moves.borrow();
    for _ in 0..commits {
        reads.committed(&busy, Some(PEOPLE[1]));
        for screen in &mut screens {
            let out = screen.session.refresh_likely(&reads, &busy);
            busy.show(screen, out);
        }
    }
    let asked = before - *busy.moves.borrow();
    assert!(
        asked <= 9 * (commits / 8 + 4),
        "{asked} reads for {commits}"
    );
}

struct Refuses {
    cell: Cell,
    code: &'static str,
    moves: bool,
}

impl LiveCell for Refuses {
    fn revocation_epoch(&self, person: &str) -> Option<u64> {
        self.cell.revocation_epoch(person)
    }

    fn newest_end_of_sign_ins(&self) -> Option<u64> {
        self.cell.newest_end_of_sign_ins()
    }

    fn admits(&self, _: Option<&LocalActor>) -> Result<(), Refusal> {
        Ok(())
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

    fn ask(&self, _: &Question) -> Reply {
        self.cell.0.borrow_mut().seq += u64::from(self.moves);
        Reply {
            status: 409,
            body: json!({ "code": self.code }).to_string(),
            marked: false,
        }
    }
}

#[hegel::test(crate::hegel_cases(60))]
fn only_a_read_that_moved_is_held_back(tc: hegel::TestCase) {
    const CODES: [&str; 3] = [
        "object.snapshot_moved",
        "definitions.version_conflict",
        "object.snapshot_moved_elsewhere",
    ];
    let refuses = Refuses {
        cell: Cell(RefCell::default(), RefCell::default()),
        code: CODES[tc.draw(crate::ints(0_usize, 2))],
        moves: tc.draw(gs::booleans()),
    };
    let reads = LiveReads::default();
    let mut screen = Screen::open(0, &refuses);
    let ask = r#"{"type":"subscribe","id":"s","path":"/v1/objects/demo.Row?limit=50"}"#;
    let out = screen.session.receive(&reads, &refuses, ask);
    screen.take(&refuses.cell, out);
    let held_back = refuses.moves && refuses.code == CODES[0];
    assert_eq!(screen.session.behind(), held_back);
    assert_eq!(
        screen.held.map(|(_, status, _)| status),
        (!held_back).then_some(409)
    );
}

struct Door {
    cell: Cell,
    refuses: RefCell<Option<&'static str>>,
}

impl LiveCell for Door {
    fn revocation_epoch(&self, person: &str) -> Option<u64> {
        self.cell.revocation_epoch(person)
    }

    fn newest_end_of_sign_ins(&self) -> Option<u64> {
        self.cell.newest_end_of_sign_ins()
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
        self.cell.ask(question)
    }

    fn admits(&self, _: Option<&LocalActor>) -> Result<(), Refusal> {
        self.refuses.borrow().map_or(Ok(()), |code| {
            Err(Refusal::new(StatusCode::FORBIDDEN, code, "", ""))
        })
    }
}

#[hegel::test(crate::hegel_cases(300))]
fn a_page_stays_open_only_while_its_reader_is_admitted(tc: hegel::TestCase) {
    const ANSWERS: [(Option<&str>, u16); 3] = [
        (None, 0),
        (Some(codes::NO_ACTIVE_ACCESS), 4401),
        (Some("cell.unavailable"), 1013),
    ];
    let door = Door {
        cell: Cell(RefCell::default(), RefCell::default()),
        refuses: RefCell::default(),
    };
    let reads = LiveReads::default();
    let answer = || ANSWERS[tc.draw(crate::ints(0_usize, 5)).saturating_sub(3)];
    let actor = |roles: Vec<String>| Some(LocalActor::new(PEOPLE[0], roles));
    let (refusal, code) = answer();
    *door.refuses.borrow_mut() = refusal;
    let mut session = match LiveSession::admitted(Some(CHANGES_PROTOCOL), actor(vec![]), &door) {
        Ok(session) => session,
        Err(told) => {
            assert_eq!(Some(told.code.as_str()), refusal);
            assert_eq!(closing(&told).0, code);
            return;
        }
    };
    assert_eq!(refusal, None);
    if tc.draw(gs::booleans()) {
        let ask = r#"{"type":"subscribe","id":"s","path":"/v1/objects/demo.Row?limit=50"}"#;
        assert_eq!(session.receive(&reads, &door, ask).len(), 2);
    }
    for step in 0..tc.draw(crate::ints(1_usize, 8)) {
        if tc.draw(gs::booleans()) {
            door.cell.0.borrow_mut().seq += 1;
            reads.committed(&door, None);
        }
        let (refusal, code) = answer();
        *door.refuses.borrow_mut() = refusal;
        let turn = tc.draw(crate::ints(0_u8, 4));
        let out = match turn {
            0 => session.refresh_likely(&reads, &door),
            1 => session.refresh(&reads, &door),
            2 => session.pulse(&reads, &door),
            3 => session.hold(&reads, &door, actor(vec![format!("role-{step}")])),
            _ => session.renew(&reads, &door, actor(vec![format!("role-{step}")])),
        };
        let closed = |sent: &Outgoing| match sent {
            Outgoing::Close { code, .. } => Some(*code),
            Outgoing::Message(_) | Outgoing::Renew { .. } => None,
        };
        if refusal.is_none() {
            assert!(out.iter().all(|sent| closed(sent).is_none()), "{out:?}");
            continue;
        }
        assert_eq!(out.first().and_then(closed), Some(code), "{turn}: {out:?}");
        assert!(out.iter().all(|sent| closed(sent).is_some()), "{out:?}");
        return;
    }
}

#[hegel::test(crate::hegel_cases(100))]
fn a_screen_hears_at_once_when_its_answer_may_no_longer_stay(tc: hegel::TestCase) {
    let cell = Cell(RefCell::default(), RefCell::default());
    cell.0.borrow_mut().named = true;
    cell.0.borrow_mut().rows.extend((0..16).map(|id| Row {
        id,
        edits: 1,
        readers: [0].into(),
    }));
    let reads = LiveReads::default();
    let [mut changes, mut snapshots] = [CHANGES_PROTOCOL, SNAPSHOTS_PROTOCOL].map(|protocol| {
        let actor = LocalActor::new(PEOPLE[0], vec![]);
        LiveSession::admitted(Some(protocol), Some(actor), &cell).unwrap()
    });
    let told = |out: Vec<Outgoing>| -> Vec<Value> {
        out.into_iter()
            .map(|sent| match sent {
                Outgoing::Message(text) => {
                    serde_json::from_str::<Value>(&text.to_string()).unwrap()
                }
                other => panic!("unexpected {other:?}"),
            })
            .filter(|message| message["digest"].is_string())
            .collect()
    };
    let ask = r#"{"type":"subscribe","id":"s","path":"/v1/objects/demo.Row?limit=50"}"#;
    let first = told(changes.receive(&reads, &cell, ask));
    assert_eq!(first[0]["keep"], "device");
    assert_eq!(told(snapshots.receive(&reads, &cell, ask)).len(), 1);
    for _ in 0..tc.draw(crate::ints(1_usize, 8)) {
        let (edited, marked) = (tc.draw(gs::booleans()), tc.draw(gs::booleans()));
        let mut world = cell.0.borrow_mut();
        let moved = world.marked != marked;
        world.marked = marked;
        world.rows[0].edits += u64::from(edited);
        world.seq += 1;
        drop(world);
        reads.committed(&cell, None);
        let heard = told(changes.refresh(&reads, &cell));
        assert_eq!(heard.len(), usize::from(edited || moved), "{heard:?}");
        for message in &heard {
            assert_eq!(message["keep"], ["device", "memory"][usize::from(marked)]);
            assert_eq!(message["type"], "change");
            assert_eq!(message["ops"] == json!([]), !edited, "{message}");
            assert_eq!(message["from"] == message["digest"], !edited, "{message}");
        }
        let heard = told(snapshots.refresh(&reads, &cell));
        assert_eq!(heard.len(), usize::from(edited), "{heard:?}");
    }
}

#[hegel::test(crate::hegel_cases(200))]
fn a_read_that_asks_for_marks_is_not_followed(tc: hegel::TestCase) {
    let written = |name: &str| -> String {
        name.bytes()
            .map(|byte| match tc.draw(crate::ints(0_u8, 2)) {
                0 => format!("%{byte:02x}"),
                1 => format!("%{byte:02X}"),
                _ => char::from(byte).to_string(),
            })
            .collect()
    };
    let marked = format!("{}={}", written("seen"), written("true"));
    let unmarked = format!("{}={}", written("seen"), written("false"));
    let bare = written("seen");
    let other = format!("{}=1", written("seem"));
    let path = ["demo.Row", "demo.Row/r1"][tc.draw(crate::ints(0_usize, 1))];
    let first = tc.draw(gs::booleans());
    let kinds = [&marked, &unmarked, &bare, &other].map(|asked| {
        let query = if first {
            format!("{asked}&limit=50")
        } else {
            format!("limit=50&{asked}")
        };
        let cell = Cell(RefCell::default(), RefCell::default());
        let ask = json!({
            "type": "subscribe", "id": "s", "path": format!("/v1/objects/{path}?{query}"),
        });
        let out =
            Screen::open(0, &cell)
                .session
                .receive(&LiveReads::default(), &cell, &ask.to_string());
        let codes: Vec<Value> = out
            .into_iter()
            .map(|sent| match sent {
                Outgoing::Message(text) => {
                    serde_json::from_str::<Value>(&text.to_string()).unwrap()
                }
                other => panic!("unexpected {other:?}"),
            })
            .filter(|message| message["type"] == "refused")
            .map(|message| message["code"].clone())
            .collect();
        assert_eq!(*cell.1.borrow() > 0, codes.is_empty(), "{query}");
        codes
    });
    let refused = vec![json!("live.not_subscribable")];
    assert_eq!(kinds, [refused.clone(), refused.clone(), refused, vec![]]);
}

const FOLLOWED: [&str; 2] = ["demo.Row", "demo.Other"];

#[derive(Default)]
struct Saves {
    kinds: RefCell<Vec<usize>>,
    asked: RefCell<[u32; 2]>,
    head_fails: RefCell<bool>,
    read_fails: RefCell<bool>,
}

impl Saves {
    fn of(&self, kind: usize, from: usize, to: usize) -> usize {
        let kinds = self.kinds.borrow();
        kinds[from..to].iter().filter(|held| **held == kind).count()
    }
}

impl LiveCell for Saves {
    fn revocation_epoch(&self, _: &str) -> Option<u64> {
        Some(0)
    }

    fn newest_end_of_sign_ins(&self) -> Option<u64> {
        Some(0)
    }

    fn admits(&self, _: Option<&LocalActor>) -> Result<(), Refusal> {
        Ok(())
    }

    fn now_ms(&self) -> u64 {
        0
    }

    fn head(&self) -> u64 {
        if *self.head_fails.borrow() {
            0
        } else {
            u64::try_from(self.kinds.borrow().len()).unwrap()
        }
    }

    fn rules(&self) -> Rules {
        Rules {
            cell: "demo".to_owned(),
            policy: None,
            model: Some(1),
        }
    }

    fn written_between(&self, after: u64, through: u64) -> Option<Vec<(u64, Written)>> {
        let span = through.checked_sub(after)?;
        (span <= 512 && !*self.read_fails.borrow()).then(|| {
            let kinds = self.kinds.borrow();
            (after + 1..=through)
                .map(|at| {
                    let kind = kinds[usize::try_from(at - 1).unwrap()];
                    let name = FOLLOWED.get(kind).unwrap_or(&"demo.Unseen");
                    let written = Written {
                        kinds: [(*name).to_owned()].into(),
                        key: "r0".to_owned(),
                    };
                    (at, written)
                })
                .collect()
        })
    }

    fn ask(&self, question: &Question) -> Reply {
        let kind = usize::from(question.pathname.ends_with(FOLLOWED[1]));
        self.asked.borrow_mut()[kind] += 1;
        let count = self.of(kind, 0, self.kinds.borrow().len());
        Reply {
            status: 200,
            body: json!({ "count": count }).to_string(),
            marked: false,
        }
    }
}

#[derive(Debug, Clone, Copy)]
enum Step {
    Save(usize, usize),
    Notify,
    NotifyWithoutHead,
    NotifyWithoutReceipts,
    Look,
}

fn follow_saves(steps: &[Step]) {
    let cell = Saves::default();
    cell.kinds.borrow_mut().push(2);
    let reads = LiveReads::default();
    let actor = LocalActor::new(PEOPLE[0], vec![]);
    let mut session = LiveSession::admitted(Some(SNAPSHOTS_PROTOCOL), Some(actor), &cell).unwrap();
    let mut shown = [0_u64; 2];
    let mut show = |out: Vec<Outgoing>| {
        for sent in out {
            let Outgoing::Message(text) = sent else {
                panic!("unexpected {sent:?}")
            };
            let message: Value = serde_json::from_str(&text.to_string()).unwrap();
            if let Some(count) = message["body"]["count"].as_u64() {
                let kind: usize = message["id"].as_str().unwrap().parse().unwrap();
                shown[kind] = count;
            }
        }
        shown.map(|count| usize::try_from(count).unwrap())
    };
    for (id, kind) in FOLLOWED.iter().enumerate() {
        let path = format!("/v1/objects/{kind}");
        let ask = json!({ "type": "subscribe", "id": id.to_string(), "path": path });
        show(session.receive(&reads, &cell, &ask.to_string()));
    }
    let (mut told, mut looked) = (1, 1);
    let (mut lost, mut failed) = (true, true);
    for step in steps {
        match *step {
            Step::Save(kind, times) => {
                let more = std::iter::repeat_n(kind, times);
                cell.kinds.borrow_mut().extend(more);
            }
            Step::Notify | Step::NotifyWithoutHead | Step::NotifyWithoutReceipts => {
                *cell.head_fails.borrow_mut() = matches!(step, Step::NotifyWithoutHead);
                *cell.read_fails.borrow_mut() = matches!(step, Step::NotifyWithoutReceipts);
                failed = !matches!(step, Step::Notify);
                lost |= failed;
                reads.committed(&cell, None);
                *cell.head_fails.borrow_mut() = false;
                *cell.read_fails.borrow_mut() = false;
                told = cell.kinds.borrow().len();
            }
            Step::Look => {
                let before = *cell.asked.borrow();
                let shown = show(session.refresh_likely(&reads, &cell));
                let after = *cell.asked.borrow();
                let precise = !lost && told - looked <= 512;
                for kind in 0..FOLLOWED.len() {
                    assert!(shown[kind] >= cell.of(kind, 0, told), "{steps:?}");
                    if precise && cell.of(kind, looked, told) == 0 {
                        assert_eq!(after[kind], before[kind], "{steps:?}");
                    }
                }
                (lost, looked) = (failed, told);
            }
        }
    }
    reads.committed(&cell, None);
    while session.overdue(&reads) {
        show(session.refresh_oldest(&reads, &cell));
    }
    let all = cell.kinds.borrow().len();
    assert_eq!(show(vec![]), [0, 1].map(|kind| cell.of(kind, 0, all)));
}

#[hegel::test(crate::hegel_cases(200))]
fn a_look_shows_every_save_of_a_batch_and_reads_no_other_page(tc: hegel::TestCase) {
    use Step::{Look, Notify, NotifyWithoutHead, NotifyWithoutReceipts, Save};
    let one = Save(0, 1);
    follow_saves(&[Look, one, Notify, Look]);
    follow_saves(&[Notify, Look, Save(1, 127), one, Notify, Look]);
    follow_saves(&[Notify, Look, one, Notify, Save(1, 512), Notify, Look]);
    let steps: Vec<Step> = (0..tc.draw(crate::ints(1_usize, 16)))
        .map(|_| match tc.draw(crate::ints(0_u8, 9)) {
            0..=3 => {
                let sizes = vec![1, 1, 1, 2, 63, 64, 65, 128, 511, 512, 513];
                let kind = tc.draw(crate::ints(0_usize, 2));
                Save(kind, tc.draw(gs::sampled_from(sizes)))
            }
            4 | 5 => Notify,
            6 => NotifyWithoutHead,
            7 => NotifyWithoutReceipts,
            _ => Look,
        })
        .collect();
    follow_saves(&steps);
}

#[hegel::test(crate::hegel_cases(200))]
fn a_newcomer_waits_at_the_door_however_many_never_sign_in(tc: hegel::TestCase) {
    let doorway = Doorway::default();
    let mut waiting = VecDeque::new();
    for visitor in 0..tc.draw(crate::ints(0_usize, 3 * MAX_UNSIGNED)) {
        if !waiting.is_empty() && tc.draw(crate::ints(0_u8, 3)) == 0 {
            let place = tc.draw(crate::ints(0_usize, waiting.len() - 1));
            let (turn, _) = waiting.remove(place).unwrap();
            doorway.leave(turn);
        }
        let (turn, turned_away) = doorway.enter(visitor);
        let longest = (waiting.len() == MAX_UNSIGNED)
            .then(|| waiting.pop_front())
            .flatten();
        assert_eq!(turned_away, longest.map(|(_, visitor)| visitor));
        waiting.push_back((turn, visitor));
        assert!(waiting.len() <= MAX_UNSIGNED);
    }
    let newcomer = usize::MAX;
    let (turn, _) = doorway.enter(newcomer);
    for visitor in 0..tc.draw(crate::ints(0_usize, MAX_UNSIGNED - 1)) {
        assert_ne!(doorway.enter(visitor).1, Some(newcomer));
    }
    doorway.leave(turn);
}

struct ResponsibleCell {
    epochs: RefCell<BTreeMap<String, u64>>,
    unknown: RefCell<Option<String>>,
    asks: RefCell<usize>,
}

impl ResponsibleCell {
    fn new(user_id: &str, user_epoch: u64, responsible: &str, resp_epoch: u64) -> Self {
        let mut epochs = BTreeMap::new();
        epochs.insert(user_id.to_owned(), user_epoch);
        epochs.insert(responsible.to_owned(), resp_epoch);
        Self {
            epochs: RefCell::new(epochs),
            unknown: RefCell::new(None),
            asks: RefCell::new(0),
        }
    }
}

impl LiveCell for ResponsibleCell {
    fn revocation_epoch(&self, person: &str) -> Option<u64> {
        if self.unknown.borrow().as_deref() == Some(person) {
            return None;
        }
        Some(self.epochs.borrow().get(person).copied().unwrap_or(0))
    }

    fn newest_end_of_sign_ins(&self) -> Option<u64> {
        Some(0)
    }

    fn admits(&self, _: Option<&LocalActor>) -> Result<(), Refusal> {
        Ok(())
    }

    fn now_ms(&self) -> u64 {
        1
    }

    fn head(&self) -> u64 {
        1
    }

    fn rules(&self) -> Rules {
        Rules {
            cell: "demo".to_owned(),
            policy: None,
            model: Some(1),
        }
    }

    fn written_between(&self, _: u64, _: u64) -> Option<Vec<(u64, Written)>> {
        Some(Vec::new())
    }

    fn ask(&self, _: &Question) -> Reply {
        *self.asks.borrow_mut() += 1;
        Reply {
            status: 200,
            body: json!({ "total": 1, "records": [{ "id": "r0", "version": 1 }] }).to_string(),
            marked: false,
        }
    }
}

fn parsed_messages(out: &[Outgoing]) -> Vec<Value> {
    out.iter()
        .map(|sent| match sent {
            Outgoing::Message(text) => serde_json::from_str::<Value>(&text.to_string()).unwrap(),
            other @ (Outgoing::Renew { .. } | Outgoing::Close { .. }) => {
                panic!("unexpected {other:?}")
            }
        })
        .collect()
}

#[test]
fn revoking_responsible_person_invalidates_session_scope_and_cache_lines() {
    let mut domain = Vec::new();
    for kind in [ActorKind::Agent, ActorKind::Service] {
        for user_epoch in [0_u64, 50_u64] {
            for resp_epoch in [1_u64, 20_u64] {
                for unknown in [None, Some(true), Some(false)] {
                    domain.push((kind, user_epoch, resp_epoch, unknown));
                }
            }
        }
    }
    check_property(domain, |(kind, user_epoch, resp_epoch, unknown)| {
        let prefix = match kind {
            ActorKind::Agent => "agent",
            ActorKind::Service => "service",
            ActorKind::User | ActorKind::System => unreachable!("only delegated actors"),
        };
        let user_id = format!("{prefix}:bot");
        let responsible = "user:ana";
        let actor = LocalActor {
            actor_kind: kind,
            responsible: Some(responsible.to_owned()),
            ..LocalActor::new(user_id.clone(), vec!["viewer".to_owned()])
        };
        let cell = ResponsibleCell::new(&user_id, user_epoch, responsible, 0);
        let reads = LiveReads::default();
        let subscribe =
            json!({ "type": "subscribe", "id": "s", "path": "/v1/objects/demo.Row?limit=50" });

        if let Some(is_user) = unknown {
            let missing = if is_user { &user_id } else { responsible };
            *cell.unknown.borrow_mut() = Some(missing.to_owned());
            let mut fresh =
                LiveSession::admitted(Some(CHANGES_PROTOCOL), Some(actor.clone()), &cell).unwrap();
            let closed = fresh.receive(&reads, &cell, &subscribe.to_string());
            assert_eq!(
                closed,
                vec![Outgoing::Close {
                    code: 1013,
                    reason: "access could not be checked"
                }]
            );
            assert_eq!(fresh.authority(), 0);

            *cell.unknown.borrow_mut() = None;
            let mut bound =
                LiveSession::admitted(Some(CHANGES_PROTOCOL), Some(actor.clone()), &cell).unwrap();
            let opened = parsed_messages(&bound.receive(&reads, &cell, &subscribe.to_string()));
            assert_eq!(opened[0]["type"], "access");
            let authority_before = bound.authority();
            *cell.unknown.borrow_mut() = Some(missing.to_owned());
            let closed_renew = bound.become_actor(&reads, &cell, Some(actor));
            assert_eq!(
                closed_renew,
                vec![Outgoing::Close {
                    code: 1013,
                    reason: "access could not be checked"
                }]
            );
            assert_eq!(bound.authority(), authority_before);
            return;
        }

        let mut session1 =
            LiveSession::admitted(Some(CHANGES_PROTOCOL), Some(actor.clone()), &cell).unwrap();
        let first = parsed_messages(&session1.receive(&reads, &cell, &subscribe.to_string()));
        assert_eq!(first[0]["type"], "access");
        assert_eq!(first[1]["type"], "snapshot");
        let scope1 = first[0]["scope"].as_str().unwrap().to_owned();
        let digest1 = first[1]["digest"].as_str().unwrap().to_owned();
        let auth1 = session1.authority();
        let asks1 = *cell.asks.borrow();

        cell.epochs
            .borrow_mut()
            .insert(responsible.to_owned(), resp_epoch);

        let mut session2 =
            LiveSession::admitted(Some(CHANGES_PROTOCOL), Some(actor.clone()), &cell).unwrap();
        let resume = json!({
            "type": "subscribe",
            "id": "s",
            "path": "/v1/objects/demo.Row?limit=50",
            "since": digest1,
        });
        let reconnected = parsed_messages(&session2.receive(&reads, &cell, &resume.to_string()));
        assert_eq!(reconnected[0]["type"], "access");
        assert_eq!(reconnected[1]["type"], "snapshot");
        let scope2 = reconnected[0]["scope"].as_str().unwrap().to_owned();
        let digest2 = reconnected[1]["digest"].as_str().unwrap().to_owned();
        assert_ne!(scope2, scope1);
        assert_ne!(digest2, digest1);
        assert!(*cell.asks.borrow() > asks1);

        let renewed = parsed_messages(&session1.become_actor(&reads, &cell, Some(actor)));
        assert!(session1.authority() > auth1);
        assert_eq!(renewed.len(), 1);
        assert_eq!(renewed[0]["type"], "access");
        assert_eq!(renewed[0]["scope"], json!(scope2));
        let refreshed = parsed_messages(&session1.refresh(&reads, &cell));
        assert_eq!(refreshed[0]["type"], "snapshot");
        assert_eq!(refreshed[0]["digest"], json!(digest2));
    });
}
