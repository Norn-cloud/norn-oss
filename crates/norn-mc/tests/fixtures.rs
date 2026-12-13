//! Model builders for the suites: escrows, payouts, a switch-gated job and
//! stock-backed orders, with core-program helpers.

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::v2::claims::ClaimRef;
use norn_ir::v2::core::{BinOp, Block, CoreProgram, Let, Literal, Op, ReadPath, UnOp};
use norn_ir::v2::idx::{Idx, IdxVec, ValueId};
use norn_ir::v2::ty::{CoreType, IntRange};
use norn_ir::{ConsumptionMode, Lifecycle, ObjectTypeName, PropertyId, TransitionId};
use norn_mc::{
    ActionModel, CounterexampleTrace, FairnessMode, FieldDomain, FieldSpec, FieldValue, LawSpec,
    LifecycleModel, McConfig, McModel, McOutcome, McProgram, ObjectTypeModel, Property, Update,
    ViolationKind, Write,
};
use serde_json::json;

pub(crate) const ACCOUNT: &str = "bank.Account";
pub(crate) const ESCROW: &str = "bank.Escrow";
pub(crate) const PAYOUT: &str = "pay.Payout";
pub(crate) const ORDER: &str = "shop.Order";
pub(crate) const STOCK: &str = "shop.Stock";

pub(crate) fn obj(ty: &str, id: &str) -> ClaimRef {
    ClaimRef {
        object_type: ObjectTypeName(ty.into()),
        object_id: id.into(),
    }
}

pub(crate) fn prop(name: &str) -> PropertyId {
    PropertyId(name.into())
}

pub(crate) fn path(alias: &str, property: &str) -> ReadPath {
    ReadPath {
        alias: alias.into(),
        hops: Vec::new(),
        property: prop(property),
    }
}

pub(crate) fn int(lo: i64, hi: i64) -> CoreType {
    CoreType::Int(IntRange { lo, hi })
}

pub(crate) fn v(id: u32) -> ValueId {
    ValueId::from_raw(id)
}

pub(crate) fn admit(lets: Vec<(CoreType, Op)>, aliases: &[&str]) -> McProgram {
    let lets: Vec<Let> = lets
        .into_iter()
        .zip(0..)
        .map(|((ty, op), id)| Let { id: v(id), ty, op })
        .collect();
    let result = v(u32::try_from(lets.len()).unwrap().saturating_sub(1));
    let body = Block { lets, result };
    let program = CoreProgram {
        params: IdxVec::new(),
        tables: IdxVec::new(),
        body,
    };
    McProgram::admit(program, aliases).unwrap()
}

pub(crate) fn absent(alias: &str, property: &str) -> McProgram {
    let exists = Op::Exists {
        path: path(alias, property),
    };
    let not = Op::Un {
        fun: UnOp::Not,
        arg: v(0),
    };
    admit(
        vec![(CoreType::Bool, exists), (CoreType::Bool, not)],
        &[alias],
    )
}

pub(crate) fn present(alias: &str, property: &str) -> McProgram {
    let exists = Op::Exists {
        path: path(alias, property),
    };
    admit(vec![(CoreType::Bool, exists)], &[alias])
}

pub(crate) fn flag(alias: &str, property: &str, negate: bool) -> McProgram {
    let mut lets = vec![(
        CoreType::Bool,
        Op::Read {
            path: path(alias, property),
        },
    )];
    if negate {
        let not = Op::Un {
            fun: UnOp::Not,
            arg: v(0),
        };
        lets.push((CoreType::Bool, not));
    }
    admit(lets, &[alias])
}

pub(crate) fn compare(alias: &str, property: &str, hi: i64, fun: BinOp, k: i64) -> McProgram {
    let read = Op::Read {
        path: path(alias, property),
    };
    let constant = Op::Const {
        value: Literal::Int(k),
    };
    let test = Op::Bin {
        fun,
        lhs: v(0),
        rhs: v(1),
    };
    let lets = vec![
        (int(0, hi), read),
        (int(k, k), constant),
        (CoreType::Bool, test),
    ];
    admit(lets, &[alias])
}

pub(crate) fn sum(a: &str, b: &str) -> Update {
    let read = |alias: &str, property: &str| Op::Read {
        path: path(alias, property),
    };
    let add = Op::Bin {
        fun: BinOp::Add,
        lhs: v(0),
        rhs: v(1),
    };
    let lets = vec![
        (int(0, 10), read(a, "balance")),
        (int(0, 10), read(b, "amount")),
        (int(0, 20), add),
    ];
    Update::Core(Box::new(admit(lets, &[a, b])))
}

pub(crate) fn lifecycle(
    initial: &str,
    terminal: &[&str],
    transitions: &serde_json::Value,
) -> LifecycleModel {
    let ir: Lifecycle = serde_json::from_value(json!({
        "property": "status",
        "initial": [initial],
        "terminal": terminal,
        "transitions": transitions,
    }))
    .unwrap();
    LifecycleModel::from_ir(&ir, 1000).unwrap()
}

pub(crate) fn edges(rows: &[(&str, &[&str], &str)]) -> serde_json::Value {
    rows.iter()
        .map(|(id, from, to)| json!({"id": id, "from": from, "to": to}))
        .collect()
}

pub(crate) fn ty(
    consumption: ConsumptionMode,
    lifecycle: Option<LifecycleModel>,
    fields: &[(&str, FieldDomain, FieldValue)],
) -> ObjectTypeModel {
    ObjectTypeModel {
        consumption,
        lifecycle,
        fields: fields
            .iter()
            .map(|(name, domain, initial)| {
                let spec = FieldSpec {
                    domain: domain.clone(),
                    initial: initial.clone(),
                };
                (prop(name), spec)
            })
            .collect(),
    }
}

pub(crate) fn states(values: &[&str]) -> FieldDomain {
    FieldDomain::Enum(values.iter().map(|value| (*value).to_owned()).collect())
}

pub(crate) fn enumv(value: &str) -> FieldValue {
    FieldValue::Enum(value.into())
}

pub(crate) fn action(name: &str, bindings: &[(&str, &ClaimRef)]) -> ActionModel {
    ActionModel {
        name: name.into(),
        bindings: bindings
            .iter()
            .map(|(slot, object)| ((*slot).to_owned(), (*object).clone()))
            .collect(),
        ..ActionModel::default()
    }
}

pub(crate) fn set(alias: &str, property: &str, update: Update) -> Write {
    Write {
        target: path(alias, property),
        update,
    }
}

pub(crate) fn slots(names: &[&str]) -> BTreeSet<String> {
    names.iter().map(|name| (*name).to_owned()).collect()
}

pub(crate) fn fires(mut action: ActionModel, slot: &str, transition: &str) -> ActionModel {
    action.transition = Some((slot.into(), TransitionId(transition.into())));
    action
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Escrow {
    Sound,
    Disputes,
    Leak,
    Overcredit,
    DoubleConsume,
    ConsumePinned,
    Resurrection,
}

impl Escrow {
    pub(crate) const ALL: [Self; 7] = [
        Self::Sound,
        Self::Disputes,
        Self::Leak,
        Self::Overcredit,
        Self::DoubleConsume,
        Self::ConsumePinned,
        Self::Resurrection,
    ];
}

pub(crate) fn escrow_actions(pair: &str, variant: Escrow) -> (Vec<ActionModel>, LawSpec) {
    let buyer = obj(ACCOUNT, &format!("buyer_{pair}"));
    let seller = obj(ACCOUNT, &format!("seller_{pair}"));
    let escrow = obj(ESCROW, &format!("escrow_{pair}"));
    let all = [("buyer", &buyer), ("seller", &seller), ("escrow", &escrow)];
    let named = |verb: &str| action(&format!("{verb}_{pair}"), &all);
    let mut open = named("open");
    open.guard = Some(absent("escrow", "status"));
    open.writes = vec![
        set("buyer", "balance", Update::Add(-3)),
        set("escrow", "amount", Update::Set(FieldValue::Int(3))),
    ];
    open.claims.produce = slots(&["escrow"]);
    let settle = |verb: &str, to: &str| {
        let mut settle = fires(named(verb), "escrow", verb);
        settle.writes = vec![
            set(to, "balance", sum(to, "escrow")),
            set("escrow", "amount", Update::Set(FieldValue::Int(0))),
        ];
        settle.claims.consume = slots(&["escrow"]);
        settle
    };
    let mut release = settle("release", "seller");
    let mut refund = settle("refund", "buyer");
    let mut extra = Vec::new();
    match variant {
        Escrow::Sound => {}
        Escrow::Leak => {
            release.writes.truncate(1);
        }
        Escrow::Overcredit => refund.writes[0] = set("buyer", "balance", Update::Add(4)),
        Escrow::DoubleConsume => {
            release.transition = None;
            release.guard = Some(present("escrow", "status"));
        }
        Escrow::Resurrection => {
            let mut reopen = named("reopen");
            reopen.guard = Some(compare("seller", "balance", 10, BinOp::Gt, 0));
            reopen.claims.produce = slots(&["escrow"]);
            extra.push(reopen);
        }
        Escrow::Disputes | Escrow::ConsumePinned => {
            let mut dispute = fires(named("dispute"), "escrow", "dispute");
            dispute.claims.pin = slots(&["escrow"]);
            let mut resolve = fires(named("resolve"), "escrow", "resolve");
            resolve.claims.release = slots(&["escrow"]);
            extra.extend([dispute, resolve]);
            if variant == Escrow::ConsumePinned {
                extra.push(settle("force", "seller"));
            }
        }
    }
    let mut actions = vec![open, release, refund];
    actions.append(&mut extra);
    let terms = vec![
        (buyer, prop("balance")),
        (seller, prop("balance")),
        (escrow, prop("amount")),
    ];
    let law = LawSpec::Conservation {
        name: format!("conservation_{pair}"),
        terms,
        total: 5,
    };
    (actions, law)
}

pub(crate) fn escrow(pairs: &[(&str, Escrow)]) -> McModel {
    let machine = edges(&[
        ("dispute", &["held"], "disputed"),
        ("resolve", &["disputed"], "held"),
        ("release", &["held"], "released"),
        ("refund", &["held"], "refunded"),
        ("force", &["disputed"], "released"),
    ]);
    let status = states(&["held", "disputed", "released", "refunded"]);
    let amount = (FieldDomain::Int { lo: 0, hi: 10 }, FieldValue::Int(0));
    let mut model = McModel::default();
    model.types.insert(
        ObjectTypeName(ESCROW.into()),
        ty(
            ConsumptionMode::Linear,
            Some(lifecycle("held", &["released", "refunded"], &machine)),
            &[
                ("status", status, enumv("held")),
                ("amount", amount.0.clone(), amount.1.clone()),
            ],
        ),
    );
    model.types.insert(
        ObjectTypeName(ACCOUNT.into()),
        ty(
            ConsumptionMode::Unrestricted,
            None,
            &[("balance", amount.0, amount.1)],
        ),
    );
    for (pair, variant) in pairs {
        let funded = BTreeMap::from([(prop("balance"), FieldValue::Int(5))]);
        model
            .initial
            .insert(obj(ACCOUNT, &format!("buyer_{pair}")), funded);
        model
            .initial
            .insert(obj(ACCOUNT, &format!("seller_{pair}")), BTreeMap::new());
        let (actions, law) = escrow_actions(pair, *variant);
        model.actions.extend(actions);
        model.laws.push(law);
    }
    model
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Payout {
    Bounded,
    Unbounded,
    NoEscalation,
}

pub(crate) fn payout(variant: Payout, ids: &[&str]) -> McModel {
    let mut machine = edges(&[
        ("attempt", &["pending"], "inflight"),
        ("succeed", &["inflight"], "settled"),
        ("fail", &["inflight"], "backoff"),
        ("retry", &["backoff"], "pending"),
        ("cancel", &["pending"], "written_off"),
        ("write_off", &["escalated"], "written_off"),
    ]);
    if variant != Payout::NoEscalation {
        let timer = json!({"id": "escalate", "from": ["backoff"], "to": "escalated",
            "trigger": {"kind": "timer", "millis": "1500"}});
        machine.as_array_mut().unwrap().push(timer);
    }
    let status = states(&[
        "pending",
        "inflight",
        "backoff",
        "escalated",
        "settled",
        "written_off",
    ]);
    let attempts = FieldDomain::Int { lo: 0, hi: 2 };
    let mut model = McModel::default();
    model.types.insert(
        ObjectTypeName(PAYOUT.into()),
        ty(
            ConsumptionMode::Linear,
            Some(lifecycle("pending", &["settled", "written_off"], &machine)),
            &[
                ("status", status, enumv("pending")),
                ("attempts", attempts, FieldValue::Int(0)),
            ],
        ),
    );
    for id in ids {
        let payout = obj(PAYOUT, id);
        let step = |verb: &str| {
            fires(
                action(&format!("{verb}_{id}"), &[("p", &payout)]),
                "p",
                verb,
            )
        };
        let mut fail = step("fail");
        let mut retry = step("retry");
        if variant == Payout::Bounded {
            fail.writes = vec![set("p", "attempts", Update::Add(1))];
            retry.guard = Some(compare("p", "attempts", 2, BinOp::Lt, 2));
        }
        let mut consuming: Vec<ActionModel> = ["succeed", "cancel", "write_off"]
            .map(step)
            .into_iter()
            .collect();
        for consume in &mut consuming {
            consume.claims.consume = slots(&["p"]);
        }
        model.actions.extend([step("attempt"), fail, retry]);
        model.actions.extend(consuming);
        model.initial.insert(payout, BTreeMap::new());
    }
    model
}

pub(crate) fn switch_job(guarded: bool) -> McModel {
    let job = obj("ops.Job", "j");
    let switch = obj("ops.Switch", "s");
    let machine = edges(&[("finish", &["open"], "done")]);
    let mut model = McModel::default();
    model.types.insert(
        ObjectTypeName("ops.Job".into()),
        ty(
            ConsumptionMode::Linear,
            Some(lifecycle("open", &["done"], &machine)),
            &[("status", states(&["open", "done"]), enumv("open"))],
        ),
    );
    model.types.insert(
        ObjectTypeName("ops.Switch".into()),
        ty(
            ConsumptionMode::Unrestricted,
            None,
            &[("ready", FieldDomain::Bool, FieldValue::Bool(false))],
        ),
    );
    let mut arm = action("arm", &[("s", &switch)]);
    arm.guard = Some(flag("s", "ready", true));
    arm.writes = vec![set("s", "ready", Update::Set(FieldValue::Bool(true)))];
    let mut disarm = action("disarm", &[("s", &switch)]);
    disarm.guard = Some(flag("s", "ready", false));
    disarm.writes = vec![set("s", "ready", Update::Set(FieldValue::Bool(false)))];
    let mut finish = fires(
        action("finish", &[("j", &job), ("s", &switch)]),
        "j",
        "finish",
    );
    finish.guard = guarded.then(|| flag("s", "ready", false));
    finish.claims.consume = slots(&["j"]);
    model.actions = vec![arm, disarm, finish];
    model.initial = BTreeMap::from([(job, BTreeMap::new()), (switch, BTreeMap::new())]);
    model
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Order {
    Sound,
    DoublePack,
    DoubleClose,
}

impl Order {
    pub(crate) const ALL: [Self; 3] = [Self::Sound, Self::DoublePack, Self::DoubleClose];
}

pub(crate) mod fairness {
    pub(crate) const ALL: [super::FairnessMode; 3] = [
        super::FairnessMode::None,
        super::FairnessMode::WeakFairness,
        super::FairnessMode::StrongFairness,
    ];
}

pub(crate) fn orders(rows: &[(&str, Order)]) -> McModel {
    let machine = edges(&[
        ("place", &["draft"], "placed"),
        ("pack", &["placed"], "packed"),
        ("ship", &["packed"], "shipped"),
        ("close", &["shipped"], "closed"),
    ]);
    let status = states(&["draft", "placed", "packed", "shipped", "closed"]);
    let mut model = McModel::default();
    model.types.insert(
        ObjectTypeName(ORDER.into()),
        ty(
            ConsumptionMode::Affine,
            Some(lifecycle("draft", &["closed"], &machine)),
            &[
                ("status", status, enumv("draft")),
                (
                    "units",
                    FieldDomain::Int { lo: 0, hi: 3 },
                    FieldValue::Int(0),
                ),
            ],
        ),
    );
    model.types.insert(
        ObjectTypeName(STOCK.into()),
        ty(
            ConsumptionMode::Unrestricted,
            None,
            &[("qty", FieldDomain::Int { lo: 0, hi: 5 }, FieldValue::Int(2))],
        ),
    );
    for (id, variant) in rows {
        let order = obj(ORDER, &format!("order_{id}"));
        let stock = obj(STOCK, &format!("stock_{id}"));
        let both = [("o", &order), ("s", &stock)];
        let step = |verb: &str| fires(action(&format!("{verb}_{id}"), &both), "o", verb);
        let mut pack = step("pack");
        let taken = if *variant == Order::DoublePack {
            -2
        } else {
            -1
        };
        pack.writes = vec![
            set("o", "units", Update::Add(1)),
            set("s", "qty", Update::Add(taken)),
        ];
        let mut close = step("close");
        if *variant == Order::DoubleClose {
            close.transition = None;
        }
        close.claims.consume = slots(&["o"]);
        model
            .actions
            .extend([step("place"), pack, step("ship"), close]);
        let terms = vec![(order.clone(), prop("units")), (stock.clone(), prop("qty"))];
        let name = format!("stock_{id}");
        model.laws.push(LawSpec::Conservation {
            name,
            terms,
            total: 2,
        });
        model.initial.insert(order, BTreeMap::new());
        model.initial.insert(stock, BTreeMap::new());
    }
    model
}

pub(crate) fn config(fairness: FairnessMode, enable_por: bool) -> McConfig {
    McConfig {
        max_depth: 64,
        max_states: 20_000,
        enable_por,
        fairness,
    }
}

pub(crate) fn violation(outcome: &McOutcome) -> &CounterexampleTrace {
    let McOutcome::Violation(trace) = outcome else {
        panic!("expected a violation, got {outcome:?}");
    };
    trace
}

pub(crate) fn verdict(outcome: &McOutcome) -> Option<(ViolationKind, Property)> {
    match outcome {
        McOutcome::VerifiedBounded { .. } => None,
        McOutcome::Violation(trace) => Some((trace.kind, trace.violated_property.clone())),
        McOutcome::BoundedExhausted { .. } | McOutcome::BudgetExceeded { .. } => {
            panic!("unexpected {outcome:?}")
        }
    }
}
