use std::collections::{BTreeMap, BTreeSet};
use std::convert::Infallible;
use std::error::Error;

use norn_ir::{InterfaceDef, InterfaceName, ObjectTypeDef, ObjectTypeName};
use norn_testkit::finite::check_oracle;
use serde_json::{from_value, json};

use crate::cell_host::{
    CellCommit, CommitError, Consumed, FactKey, FactMutation, FactVersion, FactWrite, JsonObject,
    LinkKey, LinkMutation, LinkWrite,
};
use crate::commit::{CommitModel, CommitView, Proposed};
use crate::decision_commit::TypeCatalog;

const LINE: &str = "stock.Line";
const COUNTED: &str = "stock.CountedLine";
const SHELF: &str = "stock.Shelf";
const SAVED: [&str; 2] = ["x", "y"];

struct Stored {
    exists: bool,
    targets: Option<&'static [&'static str]>,
}

impl Stored {
    fn has(&self, key: &FactKey) -> bool {
        key.object_type.as_str() == SHELF || self.exists
    }
}

impl CommitView for Stored {
    type Error = Infallible;

    fn pending(&self, _: &Consumed) -> Result<bool, Infallible> {
        Ok(true)
    }

    fn version(&self, key: &FactKey) -> Result<FactVersion, Infallible> {
        Ok(FactVersion(u64::from(self.has(key))))
    }

    fn concrete(&self, key: &FactKey) -> Result<Option<ObjectTypeName>, Infallible> {
        let name = if key.object_type.as_str() == SHELF {
            SHELF
        } else {
            COUNTED
        };
        Ok(self.has(key).then(|| ObjectTypeName(name.to_owned())))
    }

    fn link_version(&self, key: &LinkKey) -> Result<FactVersion, Infallible> {
        let held = self.targets.unwrap_or(&SAVED).iter();
        let held = held.filter(|held| self.exists && **held == key.target.key);
        Ok(FactVersion(u64::from(held.count() > 0)))
    }

    fn has_link_target(
        &self,
        source: &FactKey,
        link: &str,
        excluded: &BTreeSet<FactKey>,
    ) -> Result<Option<bool>, Infallible> {
        if !self.exists || source.key != "a" || link != "on" {
            return Ok(Some(false));
        }
        Ok(self.targets.map(|held| {
            let mut held = held.iter();
            held.any(|held| !excluded.contains(&FactKey::new(SHELF, *held)))
        }))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Asks {
    Nobody,
    TheType,
    ItsParent,
    AnInterface,
    AnInterfaceAbove,
    AnInterfaceStatedApart,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Row {
    Created,
    Changed,
    Untouched,
    Deleted,
}

fn types(asks: Asks) -> Result<(Vec<ObjectTypeDef>, Vec<InterfaceDef>), Box<dyn Error>> {
    let on = |by: Asks| {
        json!([{"id": "on", "target": SHELF,
            "cardinality": {"to": "many", "from": "many", "required": asks == by}}])
    };
    let parent = json!({"name": LINE, "properties": [], "links": on(Asks::ItsParent)});
    let child = json!({"name": COUNTED, "properties": [], "extends": LINE,
        "implements": ["stock.Placed"], "links": on(Asks::TheType)});
    let shelf = json!({"name": SHELF, "properties": []});
    let above = json!({"name": "stock.Kept", "links": on(Asks::AnInterfaceAbove)});
    let placed = json!({"name": "stock.Placed", "extends": ["stock.Kept"],
        "links": on(Asks::AnInterface)});
    let apart = json!({"name": "stock.Apart", "links": on(Asks::AnInterfaceStatedApart)});
    Ok((
        vec![from_value(parent)?, from_value(child)?, from_value(shelf)?],
        vec![from_value(above)?, from_value(placed)?, from_value(apart)?],
    ))
}

fn change(row: Row, added: bool, removed: &[&str]) -> CellCommit<(), (), ()> {
    let line = FactKey::new(COUNTED, "a");
    let version = FactVersion(u64::from(row != Row::Created));
    let mutation = match row {
        Row::Created | Row::Changed => Some(FactMutation::Put {
            values: JsonObject::new(),
        }),
        Row::Deleted => Some(FactMutation::Delete),
        Row::Untouched => None,
    };
    let link = |target: &str, expected, mutation| LinkWrite {
        key: LinkKey::new(line.clone(), "on", FactKey::new(SHELF, target)),
        expected,
        mutation,
    };
    let taken = removed.iter();
    let taken = taken.map(|target| link(target, FactVersion(1), LinkMutation::Remove));
    let new = added.then(|| {
        let values = JsonObject::new();
        link("z", FactVersion::ABSENT, LinkMutation::Add { values })
    });
    CellCommit {
        writes: mutation
            .map(|mutation| FactWrite {
                key: line.clone(),
                expected: version,
                mutation,
            })
            .into_iter()
            .collect(),
        links: taken.chain(new).collect(),
        ..CellCommit::empty()
    }
}

#[test]
fn a_record_is_never_left_without_a_link_it_must_have() -> Result<(), Box<dyn Error>> {
    let asks = [
        Asks::Nobody,
        Asks::TheType,
        Asks::ItsParent,
        Asks::AnInterface,
        Asks::AnInterfaceAbove,
        Asks::AnInterfaceStatedApart,
    ];
    let stored: [Option<&'static [&'static str]>; 4] =
        [None, Some(&[]), Some(&["x"]), Some(&SAVED)];
    let removed: [&'static [&'static str]; 3] = [&[], &["x"], &SAVED];
    let domain = asks.into_iter().flat_map(|asks| {
        let rows = [Row::Created, Row::Changed, Row::Untouched, Row::Deleted];
        rows.into_iter().flat_map(move |row| {
            stored.into_iter().flat_map(move |held| {
                let removals = removed.into_iter();
                removals.flat_map(move |taken| {
                    [false, true].map(move |added| (asks, row, held, taken, added))
                })
            })
        })
    });
    let possible = domain.filter(|(_, row, held, taken, added)| {
        let known = held.unwrap_or(&SAVED);
        let real = taken.iter().all(|target| known.contains(target));
        match row {
            Row::Created => held.is_some_and(<[_]>::is_empty) && taken.is_empty(),
            Row::Deleted => !added && real && known.len() == taken.len(),
            Row::Changed | Row::Untouched => real,
        }
    });
    check_oracle(possible, |(asks, row, held, taken, added)| {
        let (objects, interfaces) = types(asks)?;
        let apart = BTreeSet::from([InterfaceName("stock.Apart".to_owned())]);
        let apart = BTreeMap::from([(COUNTED.to_owned(), apart)]);
        let catalog = TypeCatalog::new(&objects)
            .with_interfaces(&interfaces)
            .with_stated_interfaces(&apart);
        let view = Stored {
            exists: row != Row::Created,
            targets: held,
        };
        let commit = change(row, added, taken);
        let saved = Proposed::new(&commit)
            .authorize(None, None)
            .and_then(|held| held.check(&CommitModel::new(&catalog), &view));
        let judged = asks != Asks::Nobody
            && !added
            && match row {
                Row::Created => true,
                Row::Changed | Row::Untouched => !taken.is_empty(),
                Row::Deleted => false,
            };
        let case = format!("{asks:?} {row:?} {held:?} {taken:?} {added} {saved:?}");
        match held.map(|held| held.len() > taken.len()) {
            Some(false) if judged => assert!(
                matches!(&saved, Err(CommitError::LinkRequired { link, .. }) if link == "on"),
                "{case}"
            ),
            None if judged => assert!(
                matches!(saved, Err(CommitError::TraversalLimitExceeded { .. })),
                "{case}"
            ),
            _ => assert!(saved.is_ok(), "{case}"),
        }
        Ok(())
    })
}
