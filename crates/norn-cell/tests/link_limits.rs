use std::collections::BTreeMap;
use std::error::Error;

use norn_cell::{HostStore, Model, SqliteCell, kernel_record_types_recording_claim_deltas};
use norn_ir::{ObjectTypeDef, RuntimeValue};
use norn_kernel::cell_host::{CommitError, JsonObject, LinkKey, LinkMutation, LinkWrite};
use norn_kernel::{CellCommit, CellHost as _, FactEvent, FactKey, FactVersion};
use norn_testkit::finite::check_oracle;
use serde_json::{Value, from_value, json};

use crate::builders::{put_row, writes_batch};
use crate::governed::GovernedCommit as _;

type TestResult<T = ()> = Result<T, Box<dyn Error>>;
type Cell = SqliteCell<FactEvent, JsonObject, JsonObject>;

const NOTE: &str = "stock.Note";
const SCOPE: &str = "org_demo/dev";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stated {
    Nowhere,
    Interface,
    ParentInterface,
}

#[derive(Clone, Copy, Debug)]
struct Case {
    stated: Stated,
    own: (bool, bool),
    shared: (bool, bool),
    same_source: bool,
    together: bool,
}

fn cases() -> impl Iterator<Item = Case> {
    let stated = [Stated::Nowhere, Stated::Interface, Stated::ParentInterface];
    stated.into_iter().flat_map(|stated| {
        (0_u8..64).map(move |bits| {
            let bit = |at: u8| bits & (1 << at) != 0;
            Case {
                stated,
                own: (bit(0), bit(1)),
                shared: (bit(2), bit(3)),
                same_source: bit(4),
                together: bit(5),
            }
        })
    })
}

fn link((to_one, from_one): (bool, bool), target: &str) -> Value {
    let side = |one: bool| if one { "one" } else { "many" };
    json!({"id": "corrects", "target": target,
        "cardinality": {"to": side(to_one), "from": side(from_one)}})
}

fn model(case: Case) -> TestResult<Model> {
    let stating = |here: bool| {
        if here {
            json!([link(case.shared, "stock.Correction")])
        } else {
            json!([])
        }
    };
    let interfaces = [
        json!({"name": "stock.Correction", "links": stating(case.stated == Stated::ParentInterface)}),
        json!({"name": "stock.Written", "extends": ["stock.Correction"],
            "links": stating(case.stated == Stated::Interface)}),
    ];
    let note: ObjectTypeDef = from_value(json!({"name": NOTE,
        "properties": [{"id": "text", "type": {"kind": "text"}}],
        "implements": ["stock.Written"], "links": [link(case.own, NOTE)]}))?;
    let mut types = vec![note];
    types.extend(kernel_record_types_recording_claim_deltas());
    let interfaces = interfaces
        .into_iter()
        .map(from_value)
        .collect::<Result<Vec<_>, _>>()?;
    Ok(Model::from_definitions_with_interfaces(
        &types,
        &[],
        &interfaces,
    )?)
}

fn adding((source, target): (&str, &str)) -> LinkWrite {
    LinkWrite {
        key: LinkKey::new(
            FactKey::new(NOTE, source),
            "corrects",
            FactKey::new(NOTE, target),
        ),
        expected: FactVersion::ABSENT,
        mutation: LinkMutation::Add {
            values: JsonObject::new(),
        },
    }
}

#[test]
fn a_link_keeps_the_narrowest_limit_its_type_or_its_interfaces_state() -> TestResult {
    check_oracle(cases(), |case| {
        let mut store = HostStore::open_in_memory(model(case)?)?;
        let text = || BTreeMap::from([("text".to_owned(), RuntimeValue::from("given"))]);
        let rows = ["a", "b", "x", "y"].map(|key| put_row(NOTE, key, text()));
        store.commit(&writes_batch(SCOPE, 1, rows.into()))?;
        let mut cell: Cell = SqliteCell::new(store, SCOPE, |_| JsonObject::new())?;
        let first = ("a", "x");
        let second = if case.same_source {
            ("a", "y")
        } else {
            ("b", "x")
        };
        let commits = if case.together {
            vec![vec![first, second]]
        } else {
            vec![vec![first], vec![second]]
        };
        let mut last = None;
        for links in commits {
            last = Some(cell.commit(CellCommit {
                links: links.into_iter().map(adding).collect(),
                ..CellCommit::empty()
            }));
        }
        let shared = case.stated != Stated::Nowhere;
        let limited = if case.same_source {
            case.own.0 || shared && case.shared.0
        } else {
            case.own.1 || shared && case.shared.1
        };
        match last.ok_or("nothing was saved")? {
            Ok(_) => assert!(!limited, "{case:?}"),
            Err(CommitError::LinkCardinality { .. }) => assert!(limited, "{case:?}"),
            Err(other) => return Err(format!("{case:?} {other}").into()),
        }
        Ok(())
    })
}
