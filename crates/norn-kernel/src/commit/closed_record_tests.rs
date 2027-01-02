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

const ENTRY: &str = "books.Entry";
const LINE: &str = "books.Line";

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
struct Change {
    flips_mark: bool,
    makes_reversal: bool,
    edits_amount: bool,
    edits_line: bool,
    deletes: bool,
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

fn line(amount: i64) -> JsonObject {
    [
        ("row_id".to_owned(), "line".into()),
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
        Ok((key.key != "new").then(|| key.object_type.clone()))
    }

    fn object_values(&self, key: &FactKey) -> Result<Option<JsonObject>, Infallible> {
        Ok(match key.key.as_str() {
            "entry" => Some(values(
                10,
                self.past == Past::Reversed,
                self.past == Past::AReversal,
            )),
            "line" => Some(line(10)),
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
        let owner = FactKey::new(holder.as_str(), "entry");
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

fn types(kind: Kind) -> Result<[ObjectTypeDef; 2], serde_json::Error> {
    let closed = if kind == Kind::ClosedState {
        json!(["posted"])
    } else {
        json!([])
    };
    let entry = json!({
        "name": ENTRY,
        "immutable": kind == Kind::NeverChanges,
        "properties": [
            {"id": "amount", "type": {"kind": "integer"}},
            {"id": "reversed", "type": {"kind": "boolean"}},
            {"id": "is_reversal", "type": {"kind": "boolean"}},
            {"id": "status", "type": {"kind": "enum", "values": [{"value": "posted"}]}}
        ],
        "links": [
            {"id": "reverses", "target": ENTRY, "cardinality": {"from": "one", "to": "one"}},
            {"id": "lines", "target": LINE, "cardinality": {"from": "one", "to": "many"}}
        ],
        "lifecycles": [{"property": "status", "initial": ["posted"], "terminal": ["posted"],
            "immutable": closed}],
        "ownedCollections": [{"id": "lines", "childType": LINE, "rowIdProperty": "row_id",
            "orderingKey": "position", "maxRows": 10, "cascadeOnParentDelete": true}]
    });
    let line = json!({
        "name": LINE,
        "properties": [
            {"id": "row_id", "type": {"kind": "text"}},
            {"id": "position", "type": {"kind": "integer"}},
            {"id": "amount", "type": {"kind": "integer"}}
        ]
    });
    Ok([from_value(entry)?, from_value(line)?])
}

fn put(key: FactKey, version: u64, values: JsonObject) -> FactWrite {
    FactWrite {
        key,
        expected: FactVersion(version),
        mutation: FactMutation::Put { values },
    }
}

fn commit(past: Past, change: Change, line: Option<&FactWrite>) -> CellCommit<(), (), ()> {
    let touched = change.flips_mark || change.edits_amount;
    let after = values(
        if change.edits_amount { 11 } else { 10 },
        (past == Past::Reversed) != change.flips_mark,
        past == Past::AReversal,
    );
    let gone = change.deletes.then(|| FactWrite {
        key: entry("entry"),
        expected: FactVersion(1),
        mutation: FactMutation::Delete,
    });
    let changed = touched.then(|| put(entry("entry"), 1, after));
    let new = change.makes_reversal;
    let created = new.then(|| put(entry("new"), 0, values(10, false, true)));
    let undoes = new.then(|| LinkWrite {
        key: LinkKey::new(entry("new"), "reverses", entry("entry")),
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
        links: undoes.into_iter().collect(),
        ..CellCommit::empty()
    }
}

fn is_allowed(kind: Kind, past: Past, change: Change, owner_is_readable: bool) -> bool {
    let edits = change.edits_amount || change.edits_line;
    let is_open = kind == Kind::Open && past == Past::Fresh;
    !change.deletes
        && (owner_is_readable || !change.edits_line)
        && change.flips_mark == change.makes_reversal
        && (!change.flips_mark || past == Past::Fresh && !edits)
        && (!edits || is_open)
}

#[test]
fn a_closed_record_changes_only_by_being_reversed() -> Result<(), Box<dyn Error>> {
    let pasts = [Past::Fresh, Past::Reversed, Past::AReversal];
    let domain = [Kind::Open, Kind::NeverChanges, Kind::ClosedState]
        .into_iter()
        .flat_map(|kind| pasts.map(|past| (kind, past)))
        .flat_map(|(kind, past)| (0_u8..64).map(move |bits| (kind, past, bits)));
    let changes = domain.map(|(kind, past, bits)| {
        let has = |bit: u8| bits & bit != 0;
        let change = Change {
            flips_mark: has(1),
            makes_reversal: has(2),
            edits_amount: has(4),
            edits_line: has(8),
            deletes: has(16),
        };
        (kind, past, change, has(32))
    });
    let possible = changes
        .filter(|(.., change, _)| !change.deletes || !change.flips_mark && !change.edits_amount);
    let spec: ReversalSpec = from_value(json!({
        "event": ENTRY, "link": "reverses", "reversedProperty": "reversed",
        "isReversalProperty": "is_reversal"
    }))?;
    check_oracle(possible, |(kind, past, change, owner_is_readable)| {
        let objects = types(kind)?;
        let catalog = TypeCatalog::new(&objects).with_reversals(slice::from_ref(&spec));
        let row = put(FactKey::new(LINE, "line"), 1, line(11));
        let row = change.edits_line.then_some(&row);
        let proof = row.map(|row| OwnedRowsCommitProof::new(slice::from_ref(row), &[], None));
        let view = Saved {
            past,
            owner_is_readable,
        };
        let commit = commit(past, change, row);
        let saved = Proposed::new(&commit)
            .authorize(proof, None)
            .and_then(|held| held.check(&CommitModel::new(&catalog), &view));
        assert_eq!(
            saved.is_ok(),
            is_allowed(kind, past, change, owner_is_readable),
            "{kind:?} {past:?} {change:?} {owner_is_readable} {saved:?}"
        );
        Ok(())
    })
}
