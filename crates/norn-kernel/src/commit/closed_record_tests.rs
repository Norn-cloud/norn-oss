use std::collections::BTreeSet;
use std::convert::Infallible;
use std::error::Error;
use std::slice;

use norn_ir::v2::ReversalSpec;
use norn_ir::{ObjectTypeDef, ObjectTypeName};
use norn_testkit::finite::check_oracle;
use serde_json::{from_value, json};

use crate::cell_host::{
    CellCommit, Consumed, FactKey, FactMutation, FactVersion, FactWrite, JsonObject, LinkKey,
    LinkMutation, LinkReadTarget, LinkWrite, OwnedRowsCommitProof,
};
use crate::commit::{CommitModel, CommitView, Proposed};
use crate::decision_commit::TypeCatalog;

const DOCUMENT: &str = "books.Document";
const ENTRY: &str = "books.Entry";
const SPECIAL: &str = "books.SpecialEntry";
const LINE: &str = "books.Line";
const PART: &str = "books.Part";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Open,
    NeverChanges,
    ClosedState,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Past {
    Fresh,
    Reversed,
    AReversal,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Own {
    Same,
    Edited,
    Deleted,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Row {
    Same,
    Edited,
    Dropped,
    PartEdited,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Change {
    flips_mark: bool,
    makes_reversal: bool,
    own: Own,
    row: Row,
}

#[derive(Clone, Copy, Debug)]
struct Case {
    kind: Kind,
    past: Past,
    is_reversible: bool,
    owner_is_readable: bool,
}

struct Saved {
    past: Past,
    owner_is_readable: bool,
}

fn entry(name: &str) -> FactKey {
    FactKey::new(ENTRY, name)
}

fn values(amount: i64, reversed: bool, is_reversal: bool) -> JsonObject {
    [
        ("amount".to_owned(), amount.into()),
        ("reversed".to_owned(), reversed.into()),
        ("is_reversal".to_owned(), is_reversal.into()),
        ("status".to_owned(), "posted".into()),
    ]
    .into_iter()
    .collect()
}

fn line(name: &str, amount: i64) -> JsonObject {
    [
        ("row_id".to_owned(), name.into()),
        ("position".to_owned(), 1_i64.into()),
        ("amount".to_owned(), amount.into()),
    ]
    .into_iter()
    .collect()
}

fn held(source: FactKey, link: &str, target: FactKey) -> LinkReadTarget {
    LinkReadTarget {
        key: LinkKey::new(source, link, target),
        version: FactVersion(1),
    }
}

impl CommitView for Saved {
    type Error = Infallible;

    fn pending(&self, _: &Consumed) -> Result<bool, Infallible> {
        Ok(true)
    }

    fn version(&self, key: &FactKey) -> Result<FactVersion, Infallible> {
        Ok(FactVersion(u64::from(key.key != "new")))
    }

    fn concrete(&self, key: &FactKey) -> Result<Option<ObjectTypeName>, Infallible> {
        Ok(match key.key.as_str() {
            "new" => None,
            "entry" => Some(ObjectTypeName(SPECIAL.to_owned())),
            "line" => Some(ObjectTypeName(LINE.to_owned())),
            "part" => Some(ObjectTypeName(PART.to_owned())),
            _ => Some(ObjectTypeName(ENTRY.to_owned())),
        })
    }

    fn link_version(&self, key: &LinkKey) -> Result<FactVersion, Infallible> {
        Ok(FactVersion(u64::from(key.link == "lines")))
    }

    fn object_values(&self, key: &FactKey) -> Result<Option<JsonObject>, Infallible> {
        Ok(match key.key.as_str() {
            "entry" => Some(values(
                10,
                self.past == Past::Reversed,
                self.past == Past::AReversal,
            )),
            row @ ("line" | "part") => Some(line(row, 10)),
            _ => None,
        })
    }

    fn link_targets(
        &self,
        source: &FactKey,
        link: &str,
    ) -> Result<Option<Vec<LinkReadTarget>>, Infallible> {
        let undoes = self.past == Past::AReversal && source.key == "entry" && link == "reverses";
        let found = undoes.then(|| held(source.clone(), link, entry("older")));
        Ok(Some(found.into_iter().collect()))
    }

    fn link_sources(
        &self,
        target: &FactKey,
        (holder, link): (&ObjectTypeName, &str),
    ) -> Result<Option<Vec<LinkReadTarget>>, Infallible> {
        let owner = match (holder.as_str(), link, target.key.as_str()) {
            (DOCUMENT, "lines", "line") => "entry",
            (LINE, "parts", "part") => "line",
            _ => return Ok(None),
        };
        let owner = FactKey::new(holder.as_str(), owner);
        Ok(self
            .owner_is_readable
            .then(|| vec![held(owner, link, target.clone())]))
    }

    fn has_link_source(
        &self,
        _: &[ObjectTypeName],
        target: &FactKey,
        link: &str,
        _: &BTreeSet<FactKey>,
    ) -> Result<Option<bool>, Infallible> {
        let undone = self.past == Past::Reversed && target.key == "entry";
        Ok(Some(undone && link == "reverses"))
    }
}

fn types(kind: Kind) -> Result<[ObjectTypeDef; 5], serde_json::Error> {
    let closed = if kind == Kind::ClosedState {
        json!(["posted"])
    } else {
        json!([])
    };
    let document = json!({
        "name": DOCUMENT,
        "properties": [],
        "links": [
            {"id": "lines", "target": LINE, "cardinality": {"from": "one", "to": "many"}}
        ]
    });
    let special = json!({"name": SPECIAL, "extends": ENTRY, "properties": []});
    let entry = json!({
        "name": ENTRY,
        "extends": DOCUMENT,
        "immutable": kind == Kind::NeverChanges,
        "properties": [
            {"id": "amount", "type": {"kind": "integer"}},
            {"id": "note", "type": {"kind": "text"}, "default": "none"},
            {"id": "reversed", "type": {"kind": "boolean"}},
            {"id": "is_reversal", "type": {"kind": "boolean"}},
            {"id": "status", "type": {"kind": "enum", "values": [{"value": "posted"}]}}
        ],
        "links": [
            {"id": "reverses", "target": ENTRY, "cardinality": {"from": "one", "to": "one"}}
        ],
        "lifecycles": [{"property": "status", "initial": ["posted"], "terminal": ["posted"],
            "immutable": closed}],
        "ownedCollections": [{"id": "lines", "childType": LINE, "rowIdProperty": "row_id",
            "orderingKey": "position", "maxRows": 10, "cascadeOnParentDelete": true}]
    });
    let amounts = json!([
        {"id": "row_id", "type": {"kind": "text"}},
        {"id": "position", "type": {"kind": "integer"}},
        {"id": "amount", "type": {"kind": "integer"}}
    ]);
    let line = json!({
        "name": LINE,
        "properties": amounts,
        "links": [
            {"id": "parts", "target": PART, "cardinality": {"from": "one", "to": "many"}}
        ],
        "ownedCollections": [{"id": "parts", "childType": PART, "rowIdProperty": "row_id",
            "orderingKey": "position", "maxRows": 10, "cascadeOnParentDelete": true}]
    });
    let part = json!({"name": PART, "properties": amounts});
    Ok([
        from_value(document)?,
        from_value(entry)?,
        from_value(special)?,
        from_value(line)?,
        from_value(part)?,
    ])
}

fn put(key: FactKey, version: u64, values: JsonObject) -> FactWrite {
    FactWrite {
        key,
        expected: FactVersion(version),
        mutation: FactMutation::Put { values },
    }
}

fn commit(
    past: Past,
    change: Change,
    line: Option<&FactWrite>,
    dropped: Option<&LinkWrite>,
) -> CellCommit<(), (), ()> {
    let touched = change.flips_mark || change.own == Own::Edited;
    let after = values(
        if change.own == Own::Edited { 11 } else { 10 },
        (past == Past::Reversed) != change.flips_mark,
        past == Past::AReversal,
    );
    let gone = (change.own == Own::Deleted).then(|| FactWrite {
        key: FactKey::new(SPECIAL, "entry"),
        expected: FactVersion(1),
        mutation: FactMutation::Delete,
    });
    let changed = touched.then(|| put(FactKey::new(SPECIAL, "entry"), 1, after));
    let new = change.makes_reversal;
    let created = new.then(|| put(entry("new"), 0, values(10, false, true)));
    let undoes = new.then(|| LinkWrite {
        key: LinkKey::new(entry("new"), "reverses", FactKey::new(SPECIAL, "entry")),
        expected: FactVersion::ABSENT,
        mutation: LinkMutation::Add {
            values: JsonObject::new(),
        },
    });
    CellCommit {
        writes: gone
            .into_iter()
            .chain(changed)
            .chain(created)
            .chain(line.cloned())
            .collect(),
        links: undoes.into_iter().chain(dropped.cloned()).collect(),
        ..CellCommit::empty()
    }
}

fn is_allowed(case: Case, change: Change) -> bool {
    let edits = change.own == Own::Edited || change.row != Row::Same;
    if !case.is_reversible {
        return change.own != Own::Deleted
            && (case.kind == Kind::Open || !change.flips_mark && !edits);
    }
    let is_fresh = case.past == Past::Fresh;
    change.own != Own::Deleted
        && (case.owner_is_readable || change.row == Row::Same)
        && change.flips_mark == change.makes_reversal
        && (!change.flips_mark || is_fresh && !edits)
        && (!edits || case.kind == Kind::Open && is_fresh)
}

fn cases() -> impl Iterator<Item = (Case, Change)> {
    let pasts = [Past::Fresh, Past::Reversed, Past::AReversal];
    let rows = [Row::Same, Row::Edited, Row::Dropped, Row::PartEdited];
    let kinds = [Kind::Open, Kind::NeverChanges, Kind::ClosedState];
    let records = kinds.into_iter().flat_map(move |kind| {
        let reversible = pasts.map(|past| (kind, past, true));
        reversible.into_iter().chain([(kind, Past::Fresh, false)])
    });
    let changes = rows
        .into_iter()
        .flat_map(|row| [Own::Same, Own::Edited, Own::Deleted].map(|own| (own, row)))
        .flat_map(|(own, row)| (0_u8..8).map(move |bits| (own, row, bits)));
    let all = records.flat_map(move |record| changes.clone().map(move |change| (record, change)));
    let all = all.map(|((kind, past, is_reversible), (own, row, bits))| {
        let case = Case {
            kind,
            past,
            is_reversible,
            owner_is_readable: bits & 4 == 0,
        };
        let change = Change {
            flips_mark: bits & 1 != 0,
            makes_reversal: bits & 2 != 0,
            own,
            row,
        };
        (case, change)
    });
    all.filter(|(case, change)| {
        change.own != Own::Deleted
            || !change.flips_mark && (case.is_reversible || case.kind != Kind::Open)
    })
}

fn row_change(row: Row) -> (Option<FactWrite>, Option<LinkWrite>) {
    let held = FactKey::new(LINE, "line");
    match row {
        Row::Same => (None, None),
        Row::Edited => (Some(put(held, 1, line("line", 11))), None),
        Row::PartEdited => {
            let part = FactKey::new(PART, "part");
            (Some(put(part, 1, line("part", 11))), None)
        }
        Row::Dropped => {
            let gone = FactWrite {
                key: held.clone(),
                expected: FactVersion(1),
                mutation: FactMutation::Delete,
            };
            let taken = LinkWrite {
                key: LinkKey::new(FactKey::new(SPECIAL, "entry"), "lines", held),
                expected: FactVersion(1),
                mutation: LinkMutation::Remove,
            };
            (Some(gone), Some(taken))
        }
    }
}

#[test]
fn a_closed_record_changes_only_by_being_reversed() -> Result<(), Box<dyn Error>> {
    let spec: ReversalSpec = from_value(json!({
        "event": ENTRY, "link": "reverses", "reversedProperty": "reversed",
        "isReversalProperty": "is_reversal"
    }))?;
    check_oracle(cases(), |(case, change)| {
        let objects = types(case.kind)?;
        let specs = if case.is_reversible {
            slice::from_ref(&spec)
        } else {
            &[]
        };
        let catalog = TypeCatalog::new(&objects).with_reversals(specs);
        let (row, taken) = row_change(change.row);
        let links = taken.as_ref().map_or(&[][..], slice::from_ref);
        let proof = row
            .as_ref()
            .map(|row| OwnedRowsCommitProof::new(slice::from_ref(row), links, None));
        let commit = commit(case.past, change, row.as_ref(), taken.as_ref());
        let view = Saved {
            past: case.past,
            owner_is_readable: case.owner_is_readable,
        };
        let saved = Proposed::new(&commit)
            .authorize(proof, None)
            .and_then(|held| held.check(&CommitModel::new(&catalog), &view));
        assert_eq!(
            saved.is_ok(),
            is_allowed(case, change),
            "{case:?} {change:?} {saved:?}"
        );
        Ok(())
    })
}
