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

const PAPER: &str = "stock.Paper";
const MEMO: &str = "stock.Memo";
const LETTER: &str = "stock.Letter";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Limit {
    Many,
    One,
    Interface,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Saved {
    Together,
    InTurn,
    Replaced,
}

#[derive(Clone, Copy, Debug)]
struct Family {
    paper: Limit,
    memo: Option<Limit>,
    first: &'static str,
    second: Option<&'static str>,
    saved: Saved,
    letters: usize,
}

fn families() -> impl Iterator<Item = Family> {
    let limits = [Limit::Many, Limit::One, Limit::Interface];
    let memos = [None].into_iter().chain(limits.map(Some));
    let kinds = [PAPER, MEMO, LETTER];
    let ends: Vec<_> = kinds
        .into_iter()
        .flat_map(|first| {
            let second = [None].into_iter().chain(kinds.map(Some));
            second.map(move |second| (first, second))
        })
        .collect();
    let stated = memos.flat_map(move |memo| limits.map(|paper| (paper, memo)));
    stated.flat_map(move |(paper, memo)| {
        let ends = ends.clone().into_iter();
        ends.flat_map(move |(first, second)| {
            let letters = if paper == Limit::Many { 3 } else { 1 };
            [Saved::Together, Saved::InTurn, Saved::Replaced]
                .into_iter()
                .flat_map(move |saved| {
                    (0..letters).map(move |letters| Family {
                        paper,
                        memo,
                        first,
                        second,
                        saved,
                        letters,
                    })
                })
        })
    })
}

fn family_model(paper: Limit, memo: Option<Limit>) -> TestResult<Model> {
    let states = |limit: Limit| link((limit == Limit::One, limit == Limit::One), PAPER);
    let implements = |limit: Limit| {
        if limit == Limit::Interface {
            json!(["stock.Written"])
        } else {
            json!([])
        }
    };
    let restated = match memo {
        Some(limit @ (Limit::Many | Limit::One)) => json!([states(limit)]),
        Some(Limit::Interface) | None => json!([]),
    };
    let text = json!([{"id": "text", "type": {"kind": "text"}}]);
    let mut types = [
        json!({"name": PAPER, "properties": text, "implements": implements(paper),
            "links": [states(paper)]}),
        json!({"name": MEMO, "extends": PAPER, "properties": [],
            "implements": implements(memo.unwrap_or(Limit::Many)), "links": restated}),
        json!({"name": LETTER, "extends": PAPER, "properties": []}),
    ]
    .into_iter()
    .map(from_value::<ObjectTypeDef>)
    .collect::<Result<Vec<_>, _>>()?;
    types.extend(kernel_record_types_recording_claim_deltas());
    let written =
        from_value(json!({"name": "stock.Written", "links": [link((true, true), PAPER)]}))?;
    Ok(Model::from_definitions_with_interfaces(
        &types,
        &[],
        &[written],
    )?)
}

#[test]
fn a_limit_covers_every_type_below_the_one_that_states_it() -> TestResult {
    check_oracle(families(), |family| {
        let mut store = HostStore::open_in_memory(family_model(family.paper, family.memo)?)?;
        let text = || BTreeMap::from([("text".to_owned(), RuntimeValue::from("given"))]);
        let (first, second) = (family.first, family.second);
        let rows = [
            (first, "a"),
            (second.unwrap_or(PAPER), "b"),
            (PAPER, "x"),
            (PAPER, "y"),
            (LETTER, "l0"),
            (LETTER, "l1"),
        ];
        let rows = rows.map(|(kind, key)| put_row(kind, key, text()));
        store.commit(&writes_batch(SCOPE, 1, rows.into()))?;
        let mut cell: Cell = SqliteCell::new(store, SCOPE, |_| JsonObject::new())?;
        let add = |kind: &str, source: &str, target: &str| LinkWrite {
            key: LinkKey::new(
                FactKey::new(kind, source),
                "corrects",
                FactKey::new(PAPER, target),
            ),
            expected: FactVersion::ABSENT,
            mutation: LinkMutation::Add {
                values: JsonObject::new(),
            },
        };
        let held = add(first, "a", "x");
        let then = second.map_or_else(|| add(first, "a", "y"), |kind| add(kind, "b", "x"));
        let mut save = |links: Vec<LinkWrite>| {
            let saved = cell.commit(CellCommit {
                links,
                ..CellCommit::empty()
            });
            let version = cell.load_link(&held.key).map(|link| link.version);
            (saved.map(|_| ()), version)
        };
        for letter in ["l0", "l1"].into_iter().take(family.letters) {
            let saved = save(vec![add(LETTER, letter, "x")]).0;
            saved.map_err(|refused| format!("{family:?} {refused}"))?;
        }
        let last = if family.saved == Saved::Together {
            save(vec![held.clone(), then]).0
        } else {
            let (saved, version) = save(vec![held.clone()]);
            saved.map_err(|refused| format!("{family:?} {refused}"))?;
            let mut links = vec![then];
            if family.saved == Saved::Replaced {
                links.push(LinkWrite {
                    key: held.key.clone(),
                    expected: version?,
                    mutation: LinkMutation::Remove,
                });
            }
            save(links).0
        };
        let whole = family.paper != Limit::Many;
        let memo = matches!(family.memo, Some(Limit::One | Limit::Interface));
        let memos = first == MEMO && second.is_none_or(|kind| kind == MEMO);
        let limited = family.saved != Saved::Replaced && (whole || memo && memos);
        match last {
            Ok(()) => assert!(!limited, "{family:?}"),
            Err(CommitError::LinkCardinality { .. }) => assert!(limited, "{family:?}"),
            Err(other) => return Err(format!("{family:?} {other}").into()),
        }
        Ok(())
    })
}

const DRAFT: &str = "stock.Draft";
const SHEET: &str = "stock.Sheet";

#[derive(Clone, Copy, Debug)]
struct Shared {
    memo: Option<&'static str>,
    letter: Option<&'static str>,
    draft: Option<&'static str>,
    first: &'static str,
    second: &'static str,
    saved: Saved,
}

fn shared() -> impl Iterator<Item = Shared> {
    let stated = [None, Some("stock.Written"), Some("stock.Signed")];
    let kinds = [MEMO, LETTER, DRAFT];
    stated.into_iter().flat_map(move |memo| {
        stated.into_iter().flat_map(move |letter| {
            stated.into_iter().flat_map(move |draft| {
                kinds.into_iter().flat_map(move |first| {
                    kinds.into_iter().flat_map(move |second| {
                        [Saved::Together, Saved::InTurn, Saved::Replaced].map(|saved| Shared {
                            memo,
                            letter,
                            draft,
                            first,
                            second,
                            saved,
                        })
                    })
                })
            })
        })
    })
}

fn shared_model(case: Shared) -> TestResult<Model> {
    let text = json!([{"id": "text", "type": {"kind": "text"}}]);
    let held = |interface: Option<&'static str>| interface.into_iter().collect::<Vec<_>>();
    let links = json!([link((false, false), SHEET)]);
    let mut types = [
        json!({"name": SHEET, "properties": text}),
        json!({"name": MEMO, "properties": text, "implements": held(case.memo), "links": links}),
        json!({"name": LETTER, "properties": text, "implements": held(case.letter), "links": links}),
        json!({"name": DRAFT, "extends": LETTER, "properties": [],
            "implements": held(case.draft)}),
    ]
    .into_iter()
    .map(from_value::<ObjectTypeDef>)
    .collect::<Result<Vec<_>, _>>()?;
    types.extend(kernel_record_types_recording_claim_deltas());
    let interfaces = [
        json!({"name": "stock.Listed", "links": [link((false, true), SHEET)]}),
        json!({"name": "stock.Written", "extends": ["stock.Listed"]}),
        json!({"name": "stock.Signed", "links": [link((false, true), SHEET)]}),
    ]
    .into_iter()
    .map(from_value)
    .collect::<Result<Vec<_>, _>>()?;
    Ok(Model::from_definitions_with_interfaces(
        &types,
        &[],
        &interfaces,
    )?)
}

#[test]
fn a_limit_of_an_interface_covers_every_type_that_has_it() -> TestResult {
    check_oracle(shared(), |case| {
        let mut store = HostStore::open_in_memory(shared_model(case)?)?;
        let text = || BTreeMap::from([("text".to_owned(), RuntimeValue::from("given"))]);
        let rows = [(case.first, "a"), (case.second, "b"), (SHEET, "x")];
        let rows = rows.map(|(kind, key)| put_row(kind, key, text()));
        store.commit(&writes_batch(SCOPE, 1, rows.into()))?;
        let mut cell: Cell = SqliteCell::new(store, SCOPE, |_| JsonObject::new())?;
        let add = |kind: &str, source: &str| LinkWrite {
            key: LinkKey::new(
                FactKey::new(kind, source),
                "corrects",
                FactKey::new(SHEET, "x"),
            ),
            expected: FactVersion::ABSENT,
            mutation: LinkMutation::Add {
                values: JsonObject::new(),
            },
        };
        let (held, then) = (add(case.first, "a"), add(case.second, "b"));
        let mut save = |links: Vec<LinkWrite>| {
            let saved = cell.commit(CellCommit {
                links,
                ..CellCommit::empty()
            });
            let version = cell.load_link(&held.key).map(|link| link.version);
            (saved.map(|_| ()), version)
        };
        let last = if case.saved == Saved::Together {
            save(vec![held.clone(), then]).0
        } else {
            let (saved, version) = save(vec![held.clone()]);
            saved.map_err(|refused| format!("{case:?} {refused}"))?;
            let mut links = vec![then];
            if case.saved == Saved::Replaced {
                links.push(LinkWrite {
                    key: held.key.clone(),
                    expected: version?,
                    mutation: LinkMutation::Remove,
                });
            }
            save(links).0
        };
        let stated = |kind: &str| match kind {
            MEMO => [case.memo, None],
            DRAFT => [case.letter, case.draft],
            _ => [case.letter, None],
        };
        let (first, second) = (stated(case.first), stated(case.second));
        let shared = first
            .iter()
            .flatten()
            .any(|held| second.contains(&Some(*held)));
        let limited = case.saved != Saved::Replaced && shared;
        match last {
            Ok(()) => assert!(!limited, "{case:?}"),
            Err(CommitError::LinkCardinality { .. }) => assert!(limited, "{case:?}"),
            Err(other) => return Err(format!("{case:?} {other}").into()),
        }
        Ok(())
    })
}
