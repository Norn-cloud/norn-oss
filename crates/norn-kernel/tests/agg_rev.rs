use std::collections::BTreeMap;
use std::convert::Infallible;
use std::fmt::Debug;

use norn_ir::v2::core::{Block, CoreProgram, Let, Op, ReadPath};
use norn_ir::v2::idx::{Idx, IdxVec, ValueId};
use norn_ir::v2::ty::CoreType;
use norn_ir::v2::{
    DerivedAggregate, DerivedAggregateOp, ReversalChainSpec, ReversalOrder, ReversalSpec,
};
use norn_ir::{LinkId, ObjectTypeDef, ObjectTypeName, PropertyId, RuntimeObject, RuntimeValue};
use norn_kernel::{
    CellCommit, CellHost as _, CommitError, FactKey, FactMutation, FactVersion, FactWrite, LinkKey,
    LinkMutation, LinkWrite,
};
use norn_testkit::cell_host::MemoryCell;
use norn_testkit::finite::check_property;
use serde_json::json;

type Res<T = ()> = Result<T, String>;

const PARENT: &str = "demo.Bucket";
const CHILD: &str = "demo.Line";
const SUB_CHILD: &str = "demo.SubLine";
const EVENT: &str = "demo.Entry";
const ACCOUNT: &str = "demo.Account";

fn map_err<T, E: Debug>(res: Result<T, E>) -> Res<T> {
    res.map_err(|err| format!("{err:?}"))
}

fn some<T>(opt: Option<T>, label: &str) -> Res<T> {
    opt.ok_or_else(|| format!("missing {label}"))
}

fn type_name(s: &str) -> Res<ObjectTypeName> {
    map_err(serde_json::from_value(json!(s)))
}

fn prop_id(s: &str) -> Res<PropertyId> {
    map_err(serde_json::from_value(json!(s)))
}

fn link_id(s: &str) -> Res<LinkId> {
    map_err(serde_json::from_value(json!(s)))
}

fn add_link_ver(source: FactKey, link: &str, target: FactKey, expected: FactVersion) -> LinkWrite {
    LinkWrite {
        key: LinkKey::new(source, link, target),
        expected,
        mutation: LinkMutation::Add {
            values: RuntimeObject::new(),
        },
    }
}

fn add_link(source: FactKey, link: &str, target: FactKey) -> LinkWrite {
    add_link_ver(source, link, target, FactVersion::ABSENT)
}

fn remove_link(source: FactKey, link: &str, target: FactKey, expected: FactVersion) -> LinkWrite {
    LinkWrite {
        key: LinkKey::new(source, link, target),
        expected,
        mutation: LinkMutation::Remove,
    }
}

fn read_bool_program(property: &str) -> Res<CoreProgram> {
    Ok(CoreProgram {
        params: IdxVec::new(),
        tables: IdxVec::new(),
        body: Block {
            lets: vec![Let {
                id: ValueId::from_raw(0),
                ty: CoreType::Bool,
                op: Op::Read {
                    path: ReadPath {
                        alias: "self".to_owned(),
                        hops: Vec::new(),
                        property: prop_id(property)?,
                    },
                },
            }],
            result: ValueId::from_raw(0),
        },
    })
}

fn aggregate_types() -> Res<Vec<ObjectTypeDef>> {
    let parent: ObjectTypeDef = map_err(serde_json::from_value(json!({
        "name": PARENT,
        "properties": [
            { "id": "count", "type": { "kind": "integer" } },
            { "id": "total", "type": { "kind": "integer" } }
        ]
    })))?;
    let child: ObjectTypeDef = map_err(serde_json::from_value(json!({
        "name": CHILD,
        "properties": [
            { "id": "amount", "type": { "kind": "integer" } },
            { "id": "active", "type": { "kind": "boolean" } },
            { "id": "negate", "type": { "kind": "boolean" } }
        ],
        "links": [{
            "id": "bucket",
            "target": PARENT,
            "cardinality": { "from": "many", "to": "one", "required": true }
        }]
    })))?;
    let sub_child: ObjectTypeDef = map_err(serde_json::from_value(json!({
        "name": SUB_CHILD,
        "extends": CHILD,
        "properties": []
    })))?;
    Ok(vec![parent, child, sub_child])
}

fn aggregate_specs() -> Res<Vec<DerivedAggregate>> {
    Ok(vec![
        DerivedAggregate {
            parent: type_name(PARENT)?,
            property: prop_id("count")?,
            from: type_name(CHILD)?,
            via: link_id("bucket")?,
            op: DerivedAggregateOp::Count {},
            filter: Some(read_bool_program("active")?),
        },
        DerivedAggregate {
            parent: type_name(PARENT)?,
            property: prop_id("total")?,
            from: type_name(CHILD)?,
            via: link_id("bucket")?,
            op: DerivedAggregateOp::Sum {
                field: prop_id("amount")?,
                negate_when: Some(read_bool_program("negate")?),
            },
            filter: Some(read_bool_program("active")?),
        },
    ])
}

fn obj(pairs: &[(&str, RuntimeValue)]) -> RuntimeObject {
    pairs
        .iter()
        .map(|(k, v)| ((*k).to_owned(), v.clone()))
        .collect()
}

fn parent_key(id: &str) -> FactKey {
    FactKey::new(PARENT, id)
}

fn child_key(sub: bool, id: &str) -> FactKey {
    FactKey::new(if sub { SUB_CHILD } else { CHILD }, id)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ParentSlot {
    P0,
    P1,
}

impl ParentSlot {
    const ALL: [Self; 2] = [Self::P0, Self::P1];

    const fn key_name(self) -> &'static str {
        match self {
            Self::P0 => "p0",
            Self::P1 => "p1",
        }
    }
}

#[derive(Clone, Copy)]
struct Pair<T>(T, T);

impl<T: Copy> Pair<T> {
    const fn get(self, slot: ParentSlot) -> T {
        match slot {
            ParentSlot::P0 => self.0,
            ParentSlot::P1 => self.1,
        }
    }

    fn set(&mut self, slot: ParentSlot, val: T) {
        match slot {
            ParentSlot::P0 => self.0 = val,
            ParentSlot::P1 => self.1 = val,
        }
    }
}

#[derive(Clone, Copy)]
struct ChildModel {
    sub: bool,
    parent: ParentSlot,
    amount: i64,
    active: bool,
    negate: bool,
    version: FactVersion,
    link_version: FactVersion,
}

impl ChildModel {
    const fn count_contrib(&self) -> i64 {
        if self.active { 1 } else { 0 }
    }

    const fn sum_contrib(&self) -> i64 {
        if !self.active {
            0
        } else if self.negate {
            0_i64.saturating_sub(self.amount)
        } else {
            self.amount
        }
    }
}

fn seed_two_parents(cell: &mut MemoryCell<(), (), ()>) -> Res<Pair<FactVersion>> {
    let receipt = map_err(cell.commit(CellCommit {
        writes: vec![
            FactWrite {
                key: parent_key("p0"),
                expected: FactVersion::ABSENT,
                mutation: FactMutation::Put {
                    values: obj(&[("count", 0_i64.into()), ("total", 0_i64.into())]),
                },
            },
            FactWrite {
                key: parent_key("p1"),
                expected: FactVersion::ABSENT,
                mutation: FactMutation::Put {
                    values: obj(&[("count", 0_i64.into()), ("total", 0_i64.into())]),
                },
            },
        ],
        ..CellCommit::empty()
    }))?;
    let v0 = some(
        receipt.written.iter().find(|w| w.key == parent_key("p0")),
        "p0",
    )?
    .version;
    let v1 = some(
        receipt.written.iter().find(|w| w.key == parent_key("p1")),
        "p1",
    )?
    .version;
    Ok(Pair(v0, v1))
}

fn run_aggregate_transition_seed(seed: u64) -> Res {
    let mut rng = seed
        .wrapping_mul(6_364_136_223_846_793_005)
        .wrapping_add(1_442_695_040_888_963_407);
    let mut next = || {
        rng = rng
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        rng >> 32
    };

    let mut cell = MemoryCell::<(), (), ()>::new(|_| ())
        .with_types(aggregate_types()?)
        .with_derived_aggregates(aggregate_specs()?);
    let mut p_ver = seed_two_parents(&mut cell)?;
    let mut p_count = Pair(0_i64, 0_i64);
    let mut p_total = Pair(0_i64, 0_i64);
    let mut children: BTreeMap<usize, (String, ChildModel)> = BTreeMap::new();
    let mut next_id: u64 = 0;

    for step in 0..10 {
        let slot = map_err(usize::try_from(next().rem_euclid(3)))?;
        let new_parent = if next().rem_euclid(2) == 0 {
            ParentSlot::P0
        } else {
            ParentSlot::P1
        };
        let new_amount = map_err(i64::try_from(next().rem_euclid(90)))?.saturating_add(1);
        let new_active = next().rem_euclid(2) == 0;
        let new_negate = next().rem_euclid(2) == 0;
        let delete_existing = children.contains_key(&slot) && next().rem_euclid(4) == 0;

        let (id, old) = match children.get(&slot) {
            Some((existing_id, model)) => (existing_id.clone(), Some(*model)),
            None => {
                let fresh = format!("c{next_id}");
                next_id = next_id.saturating_add(1);
                (fresh, None)
            }
        };
        let sub = old.map_or_else(|| next().rem_euclid(2) == 0, |c| c.sub);

        let mut dc = Pair(0_i64, 0_i64);
        let mut dt = Pair(0_i64, 0_i64);
        if let Some(prev) = old {
            dc.set(
                prev.parent,
                dc.get(prev.parent).saturating_sub(prev.count_contrib()),
            );
            dt.set(
                prev.parent,
                dt.get(prev.parent).saturating_sub(prev.sum_contrib()),
            );
        }
        if !delete_existing {
            let next_c = if new_active { 1 } else { 0 };
            let next_t = if !new_active {
                0
            } else if new_negate {
                0_i64.saturating_sub(new_amount)
            } else {
                new_amount
            };
            dc.set(new_parent, dc.get(new_parent).saturating_add(next_c));
            dt.set(new_parent, dt.get(new_parent).saturating_add(next_t));
        }

        let mut writes = Vec::new();
        let mut links = Vec::new();
        let ckey = child_key(sub, &id);
        if delete_existing {
            let prev = some(old, "old child")?;
            writes.push(FactWrite {
                key: ckey.clone(),
                expected: prev.version,
                mutation: FactMutation::Delete,
            });
            links.push(remove_link(
                ckey.clone(),
                "bucket",
                parent_key(prev.parent.key_name()),
                prev.link_version,
            ));
        } else {
            let c_expected = map_err(cell.load(&ckey))?.version;
            writes.push(FactWrite {
                key: ckey.clone(),
                expected: c_expected,
                mutation: FactMutation::Put {
                    values: obj(&[
                        ("amount", new_amount.into()),
                        ("active", new_active.into()),
                        ("negate", new_negate.into()),
                    ]),
                },
            });
            match old {
                None => {
                    let lk =
                        LinkKey::new(ckey.clone(), "bucket", parent_key(new_parent.key_name()));
                    let l_exp = map_err(cell.load_link(&lk))?.version;
                    links.push(add_link_ver(
                        ckey.clone(),
                        "bucket",
                        parent_key(new_parent.key_name()),
                        l_exp,
                    ));
                }
                Some(prev) if prev.parent != new_parent => {
                    let new_lk =
                        LinkKey::new(ckey.clone(), "bucket", parent_key(new_parent.key_name()));
                    let l_exp = map_err(cell.load_link(&new_lk))?.version;
                    links.push(remove_link(
                        ckey.clone(),
                        "bucket",
                        parent_key(prev.parent.key_name()),
                        prev.link_version,
                    ));
                    links.push(add_link_ver(
                        ckey.clone(),
                        "bucket",
                        parent_key(new_parent.key_name()),
                        l_exp,
                    ));
                }
                Some(_) => {}
            }
        }

        for pslot in ParentSlot::ALL {
            if dc.get(pslot) != 0 || dt.get(pslot) != 0 {
                writes.push(FactWrite {
                    key: parent_key(pslot.key_name()),
                    expected: p_ver.get(pslot),
                    mutation: FactMutation::Put {
                        values: obj(&[
                            (
                                "count",
                                p_count.get(pslot).saturating_add(dc.get(pslot)).into(),
                            ),
                            (
                                "total",
                                p_total.get(pslot).saturating_add(dt.get(pslot)).into(),
                            ),
                        ]),
                    },
                });
            }
        }

        let receipt = cell
            .commit(CellCommit {
                writes,
                links,
                ..CellCommit::empty()
            })
            .map_err(|err| format!("seed {seed} step {step} valid delta failed: {err:?}"))?;

        for pslot in ParentSlot::ALL {
            if dc.get(pslot) != 0 || dt.get(pslot) != 0 {
                p_count.set(pslot, p_count.get(pslot).saturating_add(dc.get(pslot)));
                p_total.set(pslot, p_total.get(pslot).saturating_add(dt.get(pslot)));
                let pk = parent_key(pslot.key_name());
                p_ver.set(
                    pslot,
                    some(receipt.written.iter().find(|w| w.key == pk), "parent ver")?.version,
                );
            }
        }

        if delete_existing {
            children.remove(&slot);
        } else {
            let cv = some(receipt.written.iter().find(|w| w.key == ckey), "child ver")?.version;
            let lk = LinkKey::new(ckey, "bucket", parent_key(new_parent.key_name()));
            let lv = match receipt.linked.iter().find(|w| w.key == lk) {
                Some(w) => w.version,
                None => some(old, "existing link ver")?.link_version,
            };
            children.insert(
                slot,
                (
                    id,
                    ChildModel {
                        sub,
                        parent: new_parent,
                        amount: new_amount,
                        active: new_active,
                        negate: new_negate,
                        version: cv,
                        link_version: lv,
                    },
                ),
            );
        }

        for pslot in ParentSlot::ALL {
            let expected_c: i64 = children
                .values()
                .filter(|(_, c)| c.parent == pslot)
                .map(|(_, c)| c.count_contrib())
                .fold(0_i64, i64::saturating_add);
            let expected_t: i64 = children
                .values()
                .filter(|(_, c)| c.parent == pslot)
                .map(|(_, c)| c.sum_contrib())
                .fold(0_i64, i64::saturating_add);
            assert_eq!(p_count.get(pslot), expected_c);
            assert_eq!(p_total.get(pslot), expected_t);
        }
    }
    Ok(())
}

#[test]
fn aggregate_guard_matches_reference_model_over_state_transitions() {
    let seeds: Vec<u64> = (0_u64..32).collect();
    check_property(seeds, |seed| {
        let res = run_aggregate_transition_seed(seed);
        assert!(res.is_ok(), "{res:?}");
    });
}

fn run_aggregate_tamper_case(case: u8) -> Res<Result<(), CommitError<Infallible>>> {
    let mut cell = MemoryCell::<(), (), ()>::new(|_| ())
        .with_types(aggregate_types()?)
        .with_derived_aggregates(aggregate_specs()?);
    let p_ver = seed_two_parents(&mut cell)?;
    let c0 = child_key(true, "c0");

    let seed = map_err(cell.commit(CellCommit {
        writes: vec![
            FactWrite {
                key: c0.clone(),
                expected: FactVersion::ABSENT,
                mutation: FactMutation::Put {
                    values: obj(&[
                        ("amount", 25_i64.into()),
                        ("active", true.into()),
                        ("negate", false.into()),
                    ]),
                },
            },
            FactWrite {
                key: parent_key("p0"),
                expected: p_ver.get(ParentSlot::P0),
                mutation: FactMutation::Put {
                    values: obj(&[("count", 1_i64.into()), ("total", 25_i64.into())]),
                },
            },
        ],
        links: vec![add_link(c0.clone(), "bucket", parent_key("p0"))],
        ..CellCommit::empty()
    }))?;
    let c0_ver = some(seed.written.iter().find(|w| w.key == c0), "c0")?.version;
    let p0_ver = some(
        seed.written.iter().find(|w| w.key == parent_key("p0")),
        "p0",
    )?
    .version;
    let l0_ver = some(seed.linked.first(), "l0")?.version;

    let tampered = match case {
        0 => cell.commit(CellCommit {
            writes: vec![FactWrite {
                key: c0,
                expected: c0_ver,
                mutation: FactMutation::Put {
                    values: obj(&[
                        ("amount", 40_i64.into()),
                        ("active", true.into()),
                        ("negate", false.into()),
                    ]),
                },
            }],
            ..CellCommit::empty()
        }),
        1 => cell.commit(CellCommit {
            writes: vec![
                FactWrite {
                    key: c0,
                    expected: c0_ver,
                    mutation: FactMutation::Put {
                        values: obj(&[
                            ("amount", 40_i64.into()),
                            ("active", true.into()),
                            ("negate", false.into()),
                        ]),
                    },
                },
                FactWrite {
                    key: parent_key("p0"),
                    expected: p0_ver,
                    mutation: FactMutation::Put {
                        values: obj(&[("count", 1_i64.into()), ("total", 41_i64.into())]),
                    },
                },
            ],
            ..CellCommit::empty()
        }),
        2 => cell.commit(CellCommit {
            writes: vec![FactWrite {
                key: parent_key("p1"),
                expected: p_ver.get(ParentSlot::P1),
                mutation: FactMutation::Put {
                    values: obj(&[("count", 1_i64.into()), ("total", 25_i64.into())]),
                },
            }],
            links: vec![
                remove_link(c0.clone(), "bucket", parent_key("p0"), l0_ver),
                add_link(c0, "bucket", parent_key("p1")),
            ],
            ..CellCommit::empty()
        }),
        3 => cell.commit(CellCommit {
            writes: vec![FactWrite {
                key: parent_key("p0"),
                expected: p0_ver,
                mutation: FactMutation::Put {
                    values: obj(&[("count", 99_i64.into()), ("total", 25_i64.into())]),
                },
            }],
            ..CellCommit::empty()
        }),
        4 => cell.commit(CellCommit {
            writes: vec![
                FactWrite {
                    key: c0.clone(),
                    expected: c0_ver,
                    mutation: FactMutation::Delete,
                },
                FactWrite {
                    key: parent_key("p0"),
                    expected: p0_ver,
                    mutation: FactMutation::Put {
                        values: obj(&[("count", (-1_i64).into()), ("total", 0_i64.into())]),
                    },
                },
            ],
            links: vec![remove_link(c0, "bucket", parent_key("p0"), l0_ver)],
            ..CellCommit::empty()
        }),
        5 => cell.commit(CellCommit {
            writes: vec![
                FactWrite {
                    key: c0,
                    expected: c0_ver,
                    mutation: FactMutation::Put {
                        values: obj(&[
                            ("amount", 25_i64.into()),
                            ("active", true.into()),
                            ("negate", true.into()),
                        ]),
                    },
                },
                FactWrite {
                    key: parent_key("p0"),
                    expected: p0_ver,
                    mutation: FactMutation::Put {
                        values: obj(&[("count", 1_i64.into()), ("total", 25_i64.into())]),
                    },
                },
            ],
            ..CellCommit::empty()
        }),
        _ => cell.commit(CellCommit {
            links: vec![
                remove_link(c0.clone(), "bucket", parent_key("p0"), l0_ver),
                add_link(c0, "bucket", parent_key("p1")),
            ],
            ..CellCommit::empty()
        }),
    };
    Ok(tampered.map(|_| ()))
}

#[test]
fn aggregate_guard_refuses_every_tampering_mode() {
    check_property([0_u8, 1, 2, 3, 4, 5, 6], |case| {
        let tampered = run_aggregate_tamper_case(case);
        assert!(
            matches!(
                tampered,
                Ok(Err(CommitError::DerivedAggregateViolation { .. }))
            ),
            "case {case} must fail with DerivedAggregateViolation, got {tampered:?}"
        );
    });
}

fn reversal_types() -> Res<Vec<ObjectTypeDef>> {
    let account: ObjectTypeDef = map_err(serde_json::from_value(json!({
        "name": ACCOUNT,
        "properties": [
            { "id": "rev_entry", "type": { "kind": "integer" } }
        ],
        "links": [{
            "id": "latest_entry",
            "target": EVENT,
            "cardinality": { "from": "many", "to": "one" }
        }]
    })))?;
    let event: ObjectTypeDef = map_err(serde_json::from_value(json!({
        "name": EVENT,
        "properties": [
            { "id": "qty", "type": { "kind": "integer" } },
            { "id": "reversed", "type": { "kind": "boolean" } },
            { "id": "is_reversal", "type": { "kind": "boolean" } }
        ],
        "links": [
            {
                "id": "account",
                "target": ACCOUNT,
                "cardinality": { "from": "many", "to": "one", "required": true }
            },
            {
                "id": "ledger",
                "target": ACCOUNT,
                "cardinality": { "from": "many", "to": "one" }
            },
            {
                "id": "reverses",
                "target": EVENT,
                "cardinality": { "from": "one", "to": "one" }
            },
            {
                "id": "prev_entry",
                "target": EVENT,
                "cardinality": { "from": "one", "to": "one" }
            }
        ]
    })))?;
    Ok(vec![account, event])
}

fn reversal_spec(order: ReversalOrder) -> Res<ReversalSpec> {
    Ok(ReversalSpec {
        event: type_name(EVENT)?,
        link: link_id("reverses")?,
        reversed_property: prop_id("reversed")?,
        is_reversal_property: prop_id("is_reversal")?,
        order,
        chain: match order {
            ReversalOrder::Any => None,
            ReversalOrder::LatestFirst => Some(ReversalChainSpec {
                parent: type_name(ACCOUNT)?,
                parent_link: link_id("account")?,
                previous_link: link_id("prev_entry")?,
                latest_link: link_id("latest_entry")?,
                revision_property: prop_id("rev_entry")?,
            }),
        },
    })
}

fn acct_key() -> FactKey {
    FactKey::new(ACCOUNT, "a1")
}

fn ev_key(id: &str) -> FactKey {
    FactKey::new(EVENT, id)
}

fn run_reversal_case(case: u8) -> Res {
    let mut cell = MemoryCell::<(), (), ()>::new(|_| ())
        .with_types(reversal_types()?)
        .with_reversals(vec![reversal_spec(ReversalOrder::LatestFirst)?]);

    let a_init = map_err(cell.commit(CellCommit {
        writes: vec![FactWrite {
            key: acct_key(),
            expected: FactVersion::ABSENT,
            mutation: FactMutation::Put {
                values: obj(&[("rev_entry", 0_i64.into())]),
            },
        }],
        ..CellCommit::empty()
    }))?;
    let a_v0 = some(a_init.written.first(), "a_v0")?.version;

    let push1 = map_err(cell.commit(CellCommit {
        writes: vec![
            FactWrite {
                key: ev_key("e1"),
                expected: FactVersion::ABSENT,
                mutation: FactMutation::Put {
                    values: obj(&[
                        ("qty", 10_i64.into()),
                        ("reversed", false.into()),
                        ("is_reversal", false.into()),
                    ]),
                },
            },
            FactWrite {
                key: acct_key(),
                expected: a_v0,
                mutation: FactMutation::Put {
                    values: obj(&[("rev_entry", 1_i64.into())]),
                },
            },
        ],
        links: vec![
            add_link(ev_key("e1"), "account", acct_key()),
            add_link(acct_key(), "latest_entry", ev_key("e1")),
        ],
        ..CellCommit::empty()
    }))?;
    let e1_v0 = some(push1.written.iter().find(|w| w.key == ev_key("e1")), "e1")?.version;
    let a_v1 = some(push1.written.iter().find(|w| w.key == acct_key()), "a_v1")?.version;
    let lat1_v = some(
        push1.linked.iter().find(|w| w.key.link == "latest_entry"),
        "lat1",
    )?
    .version;

    let push2 = map_err(cell.commit(CellCommit {
        writes: vec![
            FactWrite {
                key: ev_key("e2"),
                expected: FactVersion::ABSENT,
                mutation: FactMutation::Put {
                    values: obj(&[
                        ("qty", 20_i64.into()),
                        ("reversed", false.into()),
                        ("is_reversal", false.into()),
                    ]),
                },
            },
            FactWrite {
                key: acct_key(),
                expected: a_v1,
                mutation: FactMutation::Put {
                    values: obj(&[("rev_entry", 2_i64.into())]),
                },
            },
        ],
        links: vec![
            add_link(ev_key("e2"), "account", acct_key()),
            add_link(ev_key("e2"), "prev_entry", ev_key("e1")),
            remove_link(acct_key(), "latest_entry", ev_key("e1"), lat1_v),
            add_link(acct_key(), "latest_entry", ev_key("e2")),
        ],
        ..CellCommit::empty()
    }))?;
    let e2_v0 = some(push2.written.iter().find(|w| w.key == ev_key("e2")), "e2")?.version;
    let a_v2 = some(push2.written.iter().find(|w| w.key == acct_key()), "a_v2")?.version;
    let lat1_removed_v = some(
        push2
            .linked
            .iter()
            .find(|w| w.key == LinkKey::new(acct_key(), "latest_entry", ev_key("e1"))),
        "lat1_removed",
    )?
    .version;
    let lat2_v = some(
        push2
            .linked
            .iter()
            .find(|w| w.key == LinkKey::new(acct_key(), "latest_entry", ev_key("e2"))),
        "lat2",
    )?
    .version;

    match case {
        0 => {
            let non_head = cell.commit(CellCommit {
                writes: vec![
                    FactWrite {
                        key: ev_key("e1"),
                        expected: e1_v0,
                        mutation: FactMutation::Put {
                            values: obj(&[
                                ("qty", 10_i64.into()),
                                ("reversed", true.into()),
                                ("is_reversal", false.into()),
                            ]),
                        },
                    },
                    FactWrite {
                        key: ev_key("r1"),
                        expected: FactVersion::ABSENT,
                        mutation: FactMutation::Put {
                            values: obj(&[
                                ("qty", 10_i64.into()),
                                ("reversed", false.into()),
                                ("is_reversal", true.into()),
                            ]),
                        },
                    },
                    FactWrite {
                        key: acct_key(),
                        expected: a_v2,
                        mutation: FactMutation::Put {
                            values: obj(&[("rev_entry", 3_i64.into())]),
                        },
                    },
                ],
                links: vec![
                    add_link(ev_key("r1"), "account", acct_key()),
                    add_link(ev_key("r1"), "reverses", ev_key("e1")),
                ],
                ..CellCommit::empty()
            });
            assert!(
                matches!(non_head, Err(CommitError::ReversalViolation { .. })),
                "non-head latest_first reversal must fail with ReversalViolation"
            );
        }
        1 => {
            let stale_occ = cell.commit(CellCommit {
                writes: vec![FactWrite {
                    key: ev_key("e2"),
                    expected: FactVersion::ABSENT,
                    mutation: FactMutation::Put {
                        values: obj(&[
                            ("qty", 99_i64.into()),
                            ("reversed", true.into()),
                            ("is_reversal", false.into()),
                        ]),
                    },
                }],
                ..CellCommit::empty()
            });
            assert!(matches!(stale_occ, Err(CommitError::Conflict { .. })));
        }
        2 => {
            let payload_mutate = cell.commit(CellCommit {
                writes: vec![
                    FactWrite {
                        key: ev_key("e2"),
                        expected: e2_v0,
                        mutation: FactMutation::Put {
                            values: obj(&[
                                ("qty", 999_i64.into()),
                                ("reversed", true.into()),
                                ("is_reversal", false.into()),
                            ]),
                        },
                    },
                    FactWrite {
                        key: ev_key("r2"),
                        expected: FactVersion::ABSENT,
                        mutation: FactMutation::Put {
                            values: obj(&[
                                ("qty", 20_i64.into()),
                                ("reversed", false.into()),
                                ("is_reversal", true.into()),
                            ]),
                        },
                    },
                    FactWrite {
                        key: acct_key(),
                        expected: a_v2,
                        mutation: FactMutation::Put {
                            values: obj(&[("rev_entry", 3_i64.into())]),
                        },
                    },
                ],
                links: vec![
                    add_link(ev_key("r2"), "account", acct_key()),
                    add_link(ev_key("r2"), "reverses", ev_key("e2")),
                    remove_link(acct_key(), "latest_entry", ev_key("e2"), lat2_v),
                    add_link_ver(acct_key(), "latest_entry", ev_key("e1"), lat1_removed_v),
                ],
                ..CellCommit::empty()
            });
            assert!(
                matches!(payload_mutate, Err(CommitError::ReversalViolation { .. })),
                "payload mutation after reversal must fail with ReversalViolation"
            );
        }
        3 => {
            let no_rev_bump = cell.commit(CellCommit {
                writes: vec![
                    FactWrite {
                        key: ev_key("e2"),
                        expected: e2_v0,
                        mutation: FactMutation::Put {
                            values: obj(&[
                                ("qty", 20_i64.into()),
                                ("reversed", true.into()),
                                ("is_reversal", false.into()),
                            ]),
                        },
                    },
                    FactWrite {
                        key: ev_key("r2"),
                        expected: FactVersion::ABSENT,
                        mutation: FactMutation::Put {
                            values: obj(&[
                                ("qty", 20_i64.into()),
                                ("reversed", false.into()),
                                ("is_reversal", true.into()),
                            ]),
                        },
                    },
                    FactWrite {
                        key: acct_key(),
                        expected: a_v2,
                        mutation: FactMutation::Put {
                            values: obj(&[("rev_entry", 2_i64.into())]),
                        },
                    },
                ],
                links: vec![
                    add_link(ev_key("r2"), "account", acct_key()),
                    add_link(ev_key("r2"), "reverses", ev_key("e2")),
                    remove_link(acct_key(), "latest_entry", ev_key("e2"), lat2_v),
                    add_link_ver(acct_key(), "latest_entry", ev_key("e1"), lat1_removed_v),
                ],
                ..CellCommit::empty()
            });
            assert!(matches!(
                no_rev_bump,
                Err(CommitError::ReversalViolation { .. })
            ));
        }
        _ => {
            let pop2 = map_err(cell.commit(CellCommit {
                writes: vec![
                    FactWrite {
                        key: ev_key("e2"),
                        expected: e2_v0,
                        mutation: FactMutation::Put {
                            values: obj(&[
                                ("qty", 20_i64.into()),
                                ("reversed", true.into()),
                                ("is_reversal", false.into()),
                            ]),
                        },
                    },
                    FactWrite {
                        key: ev_key("r2"),
                        expected: FactVersion::ABSENT,
                        mutation: FactMutation::Put {
                            values: obj(&[
                                ("qty", 20_i64.into()),
                                ("reversed", false.into()),
                                ("is_reversal", true.into()),
                            ]),
                        },
                    },
                    FactWrite {
                        key: acct_key(),
                        expected: a_v2,
                        mutation: FactMutation::Put {
                            values: obj(&[("rev_entry", 3_i64.into())]),
                        },
                    },
                ],
                links: vec![
                    add_link(ev_key("r2"), "account", acct_key()),
                    add_link(ev_key("r2"), "reverses", ev_key("e2")),
                    remove_link(acct_key(), "latest_entry", ev_key("e2"), lat2_v),
                    add_link_ver(acct_key(), "latest_entry", ev_key("e1"), lat1_removed_v),
                ],
                ..CellCommit::empty()
            }))?;
            let e2_v1 = some(pop2.written.iter().find(|w| w.key == ev_key("e2")), "e2_v1")?.version;
            let r2_v0 = some(pop2.written.iter().find(|w| w.key == ev_key("r2")), "r2_v0")?.version;
            let a_v3 = some(pop2.written.iter().find(|w| w.key == acct_key()), "a_v3")?.version;
            let lat1_v2 = some(
                pop2.linked
                    .iter()
                    .find(|w| w.key == LinkKey::new(acct_key(), "latest_entry", ev_key("e1"))),
                "lat1_v2",
            )?
            .version;

            if case == 4 {
                let unreverse = cell.commit(CellCommit {
                    writes: vec![FactWrite {
                        key: ev_key("e2"),
                        expected: e2_v1,
                        mutation: FactMutation::Put {
                            values: obj(&[
                                ("qty", 20_i64.into()),
                                ("reversed", false.into()),
                                ("is_reversal", false.into()),
                            ]),
                        },
                    }],
                    ..CellCommit::empty()
                });
                assert!(matches!(
                    unreverse,
                    Err(CommitError::ReversalViolation { .. })
                ));
            } else if case == 5 {
                let rev_of_rev = cell.commit(CellCommit {
                    writes: vec![
                        FactWrite {
                            key: ev_key("r2"),
                            expected: r2_v0,
                            mutation: FactMutation::Put {
                                values: obj(&[
                                    ("qty", 20_i64.into()),
                                    ("reversed", true.into()),
                                    ("is_reversal", true.into()),
                                ]),
                            },
                        },
                        FactWrite {
                            key: ev_key("r2b"),
                            expected: FactVersion::ABSENT,
                            mutation: FactMutation::Put {
                                values: obj(&[
                                    ("qty", 20_i64.into()),
                                    ("reversed", false.into()),
                                    ("is_reversal", true.into()),
                                ]),
                            },
                        },
                        FactWrite {
                            key: acct_key(),
                            expected: a_v3,
                            mutation: FactMutation::Put {
                                values: obj(&[("rev_entry", 4_i64.into())]),
                            },
                        },
                    ],
                    links: vec![
                        add_link(ev_key("r2b"), "account", acct_key()),
                        add_link(ev_key("r2b"), "reverses", ev_key("r2")),
                    ],
                    ..CellCommit::empty()
                });
                assert!(matches!(
                    rev_of_rev,
                    Err(CommitError::ReversalViolation { .. })
                ));
            } else if case == 7 {
                let a2 = FactKey::new(ACCOUNT, "a2");
                let _ = map_err(cell.commit(CellCommit {
                    writes: vec![FactWrite {
                        key: a2.clone(),
                        expected: FactVersion::ABSENT,
                        mutation: FactMutation::Put {
                            values: obj(&[("rev_entry", 0_i64.into())]),
                        },
                    }],
                    ..CellCommit::empty()
                }))?;
                let link_on_reversed = cell.commit(CellCommit {
                    links: vec![add_link(ev_key("e2"), "ledger", a2.clone())],
                    ..CellCommit::empty()
                });
                assert!(
                    matches!(link_on_reversed, Err(CommitError::ReversalViolation { .. })),
                    "outgoing link repoint on reversed event must fail with ReversalViolation"
                );
                let link_on_reversal = cell.commit(CellCommit {
                    links: vec![add_link(ev_key("r2"), "ledger", a2)],
                    ..CellCommit::empty()
                });
                assert!(
                    matches!(link_on_reversal, Err(CommitError::ReversalViolation { .. })),
                    "outgoing link repoint on reversed event must fail with ReversalViolation"
                );
            } else {
                let pop1 = cell.commit(CellCommit {
                    writes: vec![
                        FactWrite {
                            key: ev_key("e1"),
                            expected: e1_v0,
                            mutation: FactMutation::Put {
                                values: obj(&[
                                    ("qty", 10_i64.into()),
                                    ("reversed", true.into()),
                                    ("is_reversal", false.into()),
                                ]),
                            },
                        },
                        FactWrite {
                            key: ev_key("r1"),
                            expected: FactVersion::ABSENT,
                            mutation: FactMutation::Put {
                                values: obj(&[
                                    ("qty", 10_i64.into()),
                                    ("reversed", false.into()),
                                    ("is_reversal", true.into()),
                                ]),
                            },
                        },
                        FactWrite {
                            key: acct_key(),
                            expected: a_v3,
                            mutation: FactMutation::Put {
                                values: obj(&[("rev_entry", 4_i64.into())]),
                            },
                        },
                    ],
                    links: vec![
                        add_link(ev_key("r1"), "account", acct_key()),
                        add_link(ev_key("r1"), "reverses", ev_key("e1")),
                        remove_link(acct_key(), "latest_entry", ev_key("e1"), lat1_v2),
                    ],
                    ..CellCommit::empty()
                });
                assert!(pop1.is_ok(), "popping final head must succeed: {pop1:?}");
            }
        }
    }
    Ok(())
}

fn run_any_order_link_freeze() -> Res {
    let mut cell = MemoryCell::<(), (), ()>::new(|_| ())
        .with_types(reversal_types()?)
        .with_reversals(vec![reversal_spec(ReversalOrder::Any)?]);
    let a1 = FactKey::new(ACCOUNT, "a1");
    let a2 = FactKey::new(ACCOUNT, "a2");
    let _ = map_err(cell.commit(CellCommit {
        writes: vec![
            FactWrite {
                key: a1.clone(),
                expected: FactVersion::ABSENT,
                mutation: FactMutation::Put {
                    values: obj(&[("rev_entry", 0_i64.into())]),
                },
            },
            FactWrite {
                key: a2.clone(),
                expected: FactVersion::ABSENT,
                mutation: FactMutation::Put {
                    values: obj(&[("rev_entry", 0_i64.into())]),
                },
            },
        ],
        ..CellCommit::empty()
    }))?;
    let c1 = map_err(cell.commit(CellCommit {
        writes: vec![FactWrite {
            key: ev_key("e1"),
            expected: FactVersion::ABSENT,
            mutation: FactMutation::Put {
                values: obj(&[
                    ("qty", 100_i64.into()),
                    ("reversed", false.into()),
                    ("is_reversal", false.into()),
                ]),
            },
        }],
        links: vec![add_link(ev_key("e1"), "account", a1.clone())],
        ..CellCommit::empty()
    }))?;
    let e1_v0 = some(c1.written.first(), "e1_v0")?.version;
    let l1_v0 = some(c1.linked.first(), "l1_v0")?.version;

    let _ = map_err(cell.commit(CellCommit {
        writes: vec![
            FactWrite {
                key: ev_key("e1"),
                expected: e1_v0,
                mutation: FactMutation::Put {
                    values: obj(&[
                        ("qty", 100_i64.into()),
                        ("reversed", true.into()),
                        ("is_reversal", false.into()),
                    ]),
                },
            },
            FactWrite {
                key: ev_key("r1"),
                expected: FactVersion::ABSENT,
                mutation: FactMutation::Put {
                    values: obj(&[
                        ("qty", 100_i64.into()),
                        ("reversed", false.into()),
                        ("is_reversal", true.into()),
                    ]),
                },
            },
        ],
        links: vec![
            add_link(ev_key("r1"), "account", a1.clone()),
            add_link(ev_key("r1"), "reverses", ev_key("e1")),
        ],
        ..CellCommit::empty()
    }))?;

    let repoint = cell.commit(CellCommit {
        links: vec![
            remove_link(ev_key("e1"), "account", a1, l1_v0),
            add_link(ev_key("e1"), "account", a2),
        ],
        ..CellCommit::empty()
    });
    assert!(
        matches!(repoint, Err(CommitError::ReversalViolation { .. })),
        "outgoing link repoint on reversed event must fail with ReversalViolation"
    );
    Ok(())
}

#[test]
fn reversal_guard_enforces_lifo_single_reversal_payload_freeze_and_occ_precedence() {
    check_property([0_u8, 1, 2, 3, 4, 5, 6, 7, 8], |case| {
        let res = if case == 8 {
            run_any_order_link_freeze()
        } else {
            run_reversal_case(case)
        };
        assert!(res.is_ok(), "{res:?}");
    });
}
