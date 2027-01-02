use std::error::Error;

use norn_cell::{HostStore, Model, SqliteCell, kernel_record_types_recording_claim_deltas};
use norn_ir::ObjectTypeDef;
use norn_kernel::cell_host::{
    CommitError, FactMutation, FactWrite, JsonObject, LinkKey, LinkMutation, LinkWrite,
};
use norn_kernel::{CellCommit, CellHost as _, FactEvent, FactKey, FactVersion};
use norn_testkit::finite::check_oracle;
use serde_json::{from_value, json};

type TestResult<T = ()> = Result<T, Box<dyn Error>>;
type Cell = SqliteCell<FactEvent, JsonObject, JsonObject>;

const LINE: &str = "stock.Line";
const COUNTED: &str = "stock.CountedLine";
const SHELF: &str = "stock.Shelf";

#[derive(Clone, Copy, Debug)]
struct Case {
    by_interface: bool,
    kind: &'static str,
    named: &'static str,
    held: usize,
    removed: usize,
    replaced: bool,
    shelf_goes: bool,
}

fn cases() -> impl Iterator<Item = Case> {
    let kinds = [(LINE, LINE), (COUNTED, COUNTED), (COUNTED, LINE)];
    let counts = [(0, 0), (1, 0), (1, 1), (2, 1), (2, 2)];
    kinds.into_iter().flat_map(move |(kind, named)| {
        counts.into_iter().flat_map(move |(held, removed)| {
            (0_u8..8).map(move |bits| Case {
                by_interface: bits & 1 != 0,
                kind,
                named,
                held,
                removed,
                replaced: bits & 2 != 0,
                shelf_goes: bits & 4 != 0,
            })
        })
    })
}

fn model(by_interface: bool) -> TestResult<Model> {
    let link = |required: bool| {
        json!([{"id": "on", "target": SHELF,
            "cardinality": {"to": "many", "from": "many", "required": required}}])
    };
    let mut types = [
        json!({"name": SHELF, "properties": []}),
        json!({"name": LINE, "properties": [], "implements": ["stock.Placed"],
            "links": link(!by_interface)}),
        json!({"name": COUNTED, "extends": LINE, "properties": []}),
    ]
    .into_iter()
    .map(from_value::<ObjectTypeDef>)
    .collect::<Result<Vec<_>, _>>()?;
    types.extend(kernel_record_types_recording_claim_deltas());
    let placed = from_value(json!({"name": "stock.Placed", "links": link(by_interface)}))?;
    Ok(Model::from_definitions_with_interfaces(
        &types,
        &[],
        &[placed],
    )?)
}

fn put(kind: &str, key: &str) -> FactWrite {
    FactWrite {
        key: FactKey::new(kind, key),
        expected: FactVersion::ABSENT,
        mutation: FactMutation::Put {
            values: JsonObject::new(),
        },
    }
}

fn add(kind: &str, shelf: &str) -> LinkWrite {
    LinkWrite {
        key: LinkKey::new(FactKey::new(kind, "a"), "on", FactKey::new(SHELF, shelf)),
        expected: FactVersion::ABSENT,
        mutation: LinkMutation::Add {
            values: JsonObject::new(),
        },
    }
}

#[test]
fn a_saved_record_always_keeps_a_link_it_must_have() -> TestResult {
    check_oracle(cases(), |case| {
        let store = HostStore::open_in_memory(model(case.by_interface)?)?;
        let mut cell: Cell = SqliteCell::new(store, "org_demo/dev", |_| JsonObject::new())?;
        let shelves = ["x", "y", "z"];
        cell.commit(CellCommit {
            writes: shelves.map(|shelf| put(SHELF, shelf)).into(),
            ..CellCommit::empty()
        })?;
        let held = shelves.iter().take(case.held);
        let created = cell.commit(CellCommit {
            writes: vec![put(case.kind, "a")],
            links: held.map(|shelf| add(case.kind, shelf)).collect(),
            ..CellCommit::empty()
        });
        if case.held == 0 {
            assert!(
                matches!(created, Err(CommitError::LinkRequired { .. })),
                "{case:?} {:?}",
                created.err()
            );
            return Ok(());
        }
        created.map_err(|refused| format!("{case:?} {refused}"))?;
        if case.removed == 0 && !case.replaced {
            return Ok(());
        }
        let (mut links, mut writes) = (Vec::new(), Vec::new());
        for shelf in shelves.iter().take(case.removed) {
            let key = add(case.named, shelf).key;
            links.push(LinkWrite {
                expected: cell.load_link(&key)?.version,
                key,
                mutation: LinkMutation::Remove,
            });
            if case.shelf_goes {
                let key = FactKey::new(SHELF, *shelf);
                writes.push(FactWrite {
                    expected: cell.load(&key)?.version,
                    key,
                    mutation: FactMutation::Delete,
                });
            }
        }
        if case.replaced {
            links.push(add(case.named, "z"));
        }
        let changed = cell.commit(CellCommit {
            writes,
            links,
            ..CellCommit::empty()
        });
        let empty = case.held == case.removed && !case.replaced;
        match changed {
            Ok(_) => assert!(!empty, "{case:?}"),
            Err(CommitError::LinkRequired { .. }) => assert!(empty, "{case:?}"),
            Err(other) => return Err(format!("{case:?} {other}").into()),
        }
        Ok(())
    })
}
