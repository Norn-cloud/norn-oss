use crate::hegel_support::{TestCase, cases, draw};
use std::collections::BTreeMap;
use std::path::Path;

use norn_cell::test_door::TestCommit as _;
use norn_cell::{
    CellError, FactWriteRow, HostStore, MAIN_WORLD, Model, StoreOptions, WithoutSights,
};
use norn_ir::{ObjectTypeDef, RuntimeValue};
use serde_json::{Value, json};

use super::builders::{delete_row, install_input, put_row, world_writes_batch};
use super::common::model_of;

const PARTY: &str = "desk.Party";
const FIRM: &str = "desk.Firm";
const SCOPE: &str = "example/a";
const PLACES: [(&str, &str); 4] = [
    (MAIN_WORLD, SCOPE),
    ("other", SCOPE),
    (MAIN_WORLD, "example/\u{e9}"),
    (MAIN_WORLD, "example/e\u{301}"),
];
const RULES: [&[&str]; 3] = [&[], &["trim"], &["trim", "uppercase"]];

#[derive(Debug, Clone, Copy)]
struct Kind {
    rule: usize,
    inherited: bool,
}

impl Kind {
    fn types(self) -> [Value; 2] {
        let mut key = json!({"name": "code", "properties": ["code"]});
        let steps = RULES[self.rule];
        if !steps.is_empty() {
            key["rule"] = json!({"normalize": [{"property": "code", "steps": steps}]});
        }
        let code = json!([{"id": "code", "type": {"kind": "text"}}]);
        let mut party = json!({"name": PARTY, "properties": code});
        let mut firm = json!({"name": FIRM, "extends": PARTY});
        let owner = if self.inherited {
            &mut firm
        } else {
            &mut party
        };
        owner["identity"] = json!([key]);
        [party, firm]
    }

    fn model(self) -> Model {
        let types = self.types().map(serde_json::from_value::<ObjectTypeDef>);
        model_of(&types.map(|found| found.expect("type")))
    }

    fn open(self, path: &Path) -> Result<HostStore, CellError> {
        HostStore::open(path, self.model(), StoreOptions::default())
    }

    fn install(self, store: &mut HostStore, at: u64) -> Result<(), CellError> {
        let artifacts = self.types().map(|object| {
            json!({"irVersion": "0.1", "artifactId": object["name"], "kind": "entity",
                "namespace": "desk", "name": object["name"], "version": "1.0.0",
                "lifecycle": "active", "scope": {}, "dependencies": [],
                "provenance": {"source": "system"},
                "payload": {"entityVersion": "2.0", "objectType": object}})
        });
        let set = norn_cell::codec::canonical_json(&artifacts)?;
        let input = install_input(set, format!("{at:064x}"), json!({}), at);
        let live = store.read().active_definitions_version()?;
        store
            .install_definitions(self.model(), input, Some(live.unwrap_or_default()), SCOPE)
            .map(|_installed| ())
    }

    fn replace(self, store: &mut HostStore, path: &Path, at: Option<u64>) -> Result<(), CellError> {
        match at {
            Some(at) => self.install(store, at),
            None => self.open(path).map(|opened| *store = opened),
        }
    }

    fn told(self, code: &str) -> String {
        match self.rule {
            0 => code.to_owned(),
            1 => code.trim().to_owned(),
            _ => code.trim().to_uppercase(),
        }
    }
}

fn firm(id: usize, code: &str) -> FactWriteRow {
    let values = BTreeMap::from([("code".to_owned(), RuntimeValue::from(code))]);
    put_row(FIRM, format!("p{id:05}"), values)
}

fn save(
    store: &mut HostStore,
    at: u64,
    (world, scope): (&str, &str),
    rows: Vec<FactWriteRow>,
) -> Result<(), CellError> {
    store
        .commit(&world_writes_batch(world, scope, at, rows))
        .map(|_saved| ())
}

fn collides(outcome: &Result<(), CellError>, names: [usize; 2]) -> bool {
    let names = names.map(|id| format!("p{id:05}"));
    matches!(outcome, Err(CellError::IdentityCollision { conflicts, .. }) if *conflicts == names)
}

#[hegel::test(cases(2))]
fn a_store_opens_again_however_many_keyed_records_it_holds(tc: TestCase) {
    let (count, taken, inherited) = draw(&tc, (4_200usize..4_400, 0usize..4_200, 0u8..2));
    let kind = Kind {
        rule: 2,
        inherited: inherited == 1,
    };
    let dir = tempfile::tempdir().expect("tmp");
    let path = dir.path().join("cell.sqlite");
    let mut store = kind.open(&path).expect("open");
    let rows: Vec<_> = (0..count).map(|id| firm(id, &format!("c{id}"))).collect();
    for (at, page) in (1_u64..).zip(rows.chunks(500)) {
        save(&mut store, at, PLACES[0], page.to_vec()).expect("save");
    }
    drop(store);
    let mut store = kind.open(&path).expect("open again");
    let row = firm(count, &format!(" C{taken} "));
    let again = save(&mut store, 100, PLACES[0], vec![row]);
    assert!(collides(&again, [taken, count]), "{again:?}");
    save(&mut store, 101, PLACES[0], vec![firm(count, "new")]).expect("save");
}

struct Held {
    place: (&'static str, &'static str),
    id: usize,
    code: String,
}

fn in_every_place(count: usize, turn: usize) -> Vec<Held> {
    let places = PLACES.iter().enumerate().cycle().skip(turn);
    let mut held: Vec<Held> = Vec::new();
    for (number, (at, place)) in (0..count).zip(places) {
        let partner = held.last().filter(|_| at == 1 || at == 3);
        let code = partner.map_or_else(|| format!("c{number}"), |other| other.code.clone());
        let id = partner.filter(|_| at == 1).map_or(number, |other| other.id);
        held.push(Held {
            place: *place,
            id,
            code,
        });
    }
    held
}

fn forget_the_marks(path: &Path) {
    let raw = rusqlite::Connection::open(path).expect("raw");
    let edit = "DELETE FROM _norn_norm_key WHERE world = ''";
    assert_eq!(raw.execute(edit, []).expect("edit"), 1);
}

#[hegel::test(cases(48))]
fn a_new_rule_is_refused_exactly_when_two_records_share_a_key(tc: TestCase) {
    let counts = [4, 9, 255, 256, 257, 258, 511, 512, 513, 514, 600];
    let count = counts[draw(&tc, 0usize..11)];
    let (first, second, turn) = draw(&tc, (0..count, 0..count, 0usize..4));
    let (rule, unmarked, inherited) = draw(&tc, (0usize..2, 0u8..2, 0u8..2));
    let kind = |rule| Kind {
        rule,
        inherited: inherited == 1,
    };
    let dir = tempfile::tempdir().expect("tmp");
    let path = dir.path().join("cell.sqlite");
    let mut held = in_every_place(count, turn);
    let alike = held[first].code.clone();
    let place = held[second].place;
    let mut others = held.iter().enumerate().filter(|(at, _)| *at != second);
    let shared = others.find(|(_, row)| row.place == place && row.code == alike);
    let shared = shared.map(|(_, row)| [row.id, held[second].id]);
    held[second].code = format!(" {}", alike.to_uppercase());
    let mut store = kind(rule).open(&path).expect("open");
    for (at, wanted) in (1_u64..).zip(PLACES) {
        let rows = held.iter().rev().filter(|row| row.place == wanted);
        let rows = rows.map(|row| firm(row.id, &row.code)).collect();
        save(&mut store, at, wanted, rows).expect("save");
    }
    drop(store);
    if rule == 1 && unmarked == 1 {
        forget_the_marks(&path);
    }
    let changed = kind(2).open(&path);
    if let Some([one, other]) = shared {
        let names = [one.min(other), one.max(other)];
        assert!(collides(&changed.map(drop), names), "{names:?}");
        kind(rule).open(&path).expect("open again");
        return;
    }
    let mut store = changed.expect("changed");
    save(&mut store, 103, PLACES[0], vec![firm(9_998, "new")]).expect("save");
    for again in [104, 105] {
        for row in &held {
            let code = format!(" {} ", row.code.trim().to_uppercase());
            let taken = save(&mut store, again, row.place, vec![firm(9_999, &code)]);
            assert!(collides(&taken, [row.id, 9_999]), "{}: {taken:?}", row.id);
        }
        drop(store);
        store = kind(2).open(&path).expect("open again");
    }
}

#[hegel::test(cases(12))]
fn a_store_whose_records_shared_a_key_for_a_while_is_restored(tc: TestCase) {
    let (inherited, others) = draw(&tc, (0u8..2, 0usize..4));
    let kind = Kind {
        rule: 2,
        inherited: inherited == 1,
    };
    let dir = tempfile::tempdir().expect("tmp");
    let [path, target, staging] =
        ["cell.sqlite", "restored.sqlite", "export"].map(|name| dir.path().join(name));
    let mut store = kind.open(&path).expect("open");
    let more = (10..).take(others).map(|id| firm(id, &format!("d{id}")));
    let rows = std::iter::once(firm(0, "c1")).chain(more).collect();
    kind.install(&mut store, 1).expect("install");
    save(&mut store, 2, PLACES[0], rows).expect("save");
    let raw = rusqlite::Connection::open(&path).expect("raw");
    let edit = "DELETE FROM _norn_norm_key WHERE id = 'p00000'";
    assert_eq!(raw.execute(edit, []).expect("edit"), 1);
    drop(raw);
    save(&mut store, 3, PLACES[0], vec![firm(1, " C1")]).expect("save");
    save(&mut store, 4, PLACES[0], vec![firm(1, "c2")]).expect("save");
    drop(store);
    HostStore::restore_proven_prefix_sync(
        &path,
        &target,
        &staging,
        None,
        StoreOptions::default(),
        Some(WithoutSights { restored_at: None }),
    )
    .expect("restore");
    let mut store = kind.open(&target).expect("open restored");
    for (id, code) in [(0, " C1 "), (1, " C2 ")] {
        let taken = save(&mut store, 5, PLACES[0], vec![firm(20, code)]);
        assert!(collides(&taken, [id, 20]), "{code}: {taken:?}");
    }
    save(&mut store, 6, PLACES[0], vec![firm(20, "c3")]).expect("save");
}

#[hegel::test(cases(48))]
fn a_changed_rule_applies_to_every_later_save(tc: TestCase) {
    const CODES: [&str; 6] = ["c1", "C1", " c1", "c2", "C2 ", "c3"];
    let (inherited, installed) = draw(&tc, (0u8..2, 0u8..2));
    let (inherited, installed) = (inherited == 1, installed == 1);
    let dir = tempfile::tempdir().expect("tmp");
    let path = dir.path().join("cell.sqlite");
    let mut kind = Kind { rule: 0, inherited };
    let mut store = kind.open(&path).expect("open");
    let mut held: Vec<&str> = Vec::new();
    if installed {
        kind.install(&mut store, 1).expect("install");
    }
    for (step, at) in (1..draw(&tc, 2usize..12)).zip((10_u64..).step_by(10)) {
        let (rule, code) = draw(&tc, (0usize..3, 0usize..6));
        let next = Kind { rule, inherited };
        if rule != kind.rule {
            let mut told: Vec<_> = held.iter().map(|code| next.told(code)).collect();
            told.sort_unstable();
            told.dedup();
            let changed = next.replace(&mut store, &path, installed.then_some(at));
            assert_eq!(
                changed.is_ok(),
                told.len() == held.len(),
                "{held:?} {next:?}"
            );
            if changed.is_ok() {
                kind = next;
            }
        }
        let code = CODES[code];
        let free = held.iter().all(|other| kind.told(other) != kind.told(code));
        let outcome = save(&mut store, at, PLACES[0], vec![firm(step, code)]);
        assert_eq!(
            outcome.is_ok(),
            free,
            "{held:?} {code} {kind:?} {outcome:?}"
        );
        if free {
            held.push(code);
        }
    }
    drop(store);
    kind.open(&path).expect("open again");
}

#[hegel::test(cases(48))]
fn two_open_stores_with_different_rules_accept_no_shared_key(tc: TestCase) {
    const CODES: [&str; 6] = ["c1", "C1", " c1", "c2", "C2 ", "c3"];
    let (one, other, inherited) = draw(&tc, (0usize..3, 0usize..3, 0u8..2));
    let kinds = [one, other].map(|rule| Kind {
        rule,
        inherited: inherited == 1,
    });
    let dir = tempfile::tempdir().expect("tmp");
    let path = dir.path().join("cell.sqlite");
    let mut stores = kinds.map(|kind| kind.open(&path).expect("open"));
    let mut held: Vec<&str> = Vec::new();
    for (step, at) in (0..draw(&tc, 2usize..12)).zip(1_u64..) {
        let (second, code) = draw(&tc, (0u8..2, 0usize..6));
        let [first_store, second_store] = &mut stores;
        let (store, kind) = if second == 1 {
            (second_store, kinds[1])
        } else {
            (first_store, kinds[0])
        };
        let mut told: Vec<_> = held.iter().map(|code| kind.told(code)).collect();
        told.push(kind.told(CODES[code]));
        told.sort_unstable();
        told.dedup();
        let free = told.len() == held.len() + 1;
        let saved = save(store, at, PLACES[0], vec![firm(step, CODES[code])]);
        assert_eq!(saved.is_ok(), free, "{held:?} {code} {kind:?} {saved:?}");
        if free {
            held.push(CODES[code]);
        }
    }
}

#[hegel::test(cases(16))]
fn a_rule_taken_up_again_knows_what_was_saved_meanwhile(tc: TestCase) {
    let (inherited, installed, away, gone) = draw(&tc, (0u8..2, 0u8..2, 0usize..2, 0u8..2));
    let kind = |rule| Kind {
        rule,
        inherited: inherited == 1,
    };
    let at = |time: u64| (installed == 1).then_some(time);
    let dir = tempfile::tempdir().expect("tmp");
    let path = dir.path().join("cell.sqlite");
    let mut store = kind(2).open(&path).expect("open");
    if let Some(at) = at(1) {
        kind(2).install(&mut store, at).expect("install");
    }
    save(&mut store, 2, PLACES[0], vec![firm(0, "c0")]).expect("save");
    kind(away)
        .replace(&mut store, &path, at(3))
        .expect("another rule");
    save(&mut store, 4, PLACES[0], vec![firm(1, "c1")]).expect("save");
    kind(2)
        .replace(&mut store, &path, at(5))
        .expect("first rule");
    save(&mut store, 6, PLACES[0], vec![firm(2, "c2")]).expect("save");
    if gone == 1 {
        let row = delete_row(FIRM, "p00001");
        save(&mut store, 7, PLACES[0], vec![row]).expect("delete");
    }
    let taken = save(&mut store, 8, PLACES[0], vec![firm(3, " C1 ")]);
    if gone == 1 {
        taken.expect("the key is free again");
    } else {
        assert!(collides(&taken, [1, 3]), "{taken:?}");
    }
    let taken = save(&mut store, 9, PLACES[0], vec![firm(4, "C0")]);
    assert!(collides(&taken, [0, 4]), "{taken:?}");
}
