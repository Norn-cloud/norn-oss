use std::collections::BTreeMap;

use norn_ir::quantity_ledger::{
    EvaluatedLedgerLeg, LEDGER_PACK_IR_VERSION, LedgerAccountIr, LedgerFundingPolicy,
    LedgerLayerIr, LedgerOntologyArtifactPin, LedgerPackIr, LedgerUnitIr, QUANTITY_CELL_VERSION,
    QuantityBalanceVersion, QuantityOperation, QuantityRequest, QuantityResolution, QuantitySlice,
};

use super::{
    OriginalPostingState, QuantityBalance, QuantityError, QuantityKey, QuantityPlan,
    QuantityPosting, QuantityReservation, QuantityState, ReservationStatus, prepare_quantity,
};

mod expiry;

type Unit = (&'static str, &'static str, &'static str, u8);
type Leg = (&'static str, &'static str, &'static str, u8, i128);
type Fence = (&'static str, &'static str, &'static str);

const KG: Unit = ("kg", "qudt:unit:KiloGM", "qudt:qk:Mass", 3);
const UNITS: [Unit; 3] = [
    KG,
    ("lb", "qudt:unit:LB", "qudt:qk:Mass", 3),
    ("usd", "iso4217:USD", "qudt:qk:Currency", 2),
];
const KG_OUT: Leg = ("alice", "kg", "actual", 3, -50);

fn key(acct: &str, u: &str, layer: &str) -> QuantityKey {
    QuantityKey {
        account: acct.into(),
        unit: u.into(),
        layer: layer.into(),
    }
}

fn bal_held(version: u64, posted: &str, held: &str) -> QuantityBalance {
    QuantityBalance {
        version,
        posted: posted.into(),
        held: held.into(),
    }
}

fn bal(version: u64, posted: &str) -> QuantityBalance {
    bal_held(version, posted, "0")
}

fn eval_legs(rows: &[Leg]) -> Vec<EvaluatedLedgerLeg> {
    rows.iter()
        .enumerate()
        .map(|(i, &(acct, u, layer, prec, amt))| EvaluatedLedgerLeg {
            leg_id: format!("l{i}"),
            account_id: acct.into(),
            unit_id: u.into(),
            layer: layer.into(),
            unit_precision: prec,
            amount_unscaled: amt.to_string(),
        })
        .collect()
}

fn pack(units: &[Unit]) -> LedgerPackIr {
    let layer = |id: &str| LedgerLayerIr {
        layer_id: id.into(),
    };
    LedgerPackIr {
        ir_version: LEDGER_PACK_IR_VERSION.into(),
        pack_id: "warehouse-units".into(),
        ontology_artifact: LedgerOntologyArtifactPin {
            artifact_id: "urn:norn:ontology:units".into(),
            artifact_version: "1.0.0".into(),
            artifact_sha256: "0".repeat(64),
        },
        units: units
            .iter()
            .map(|&(id, term, kind, precision)| LedgerUnitIr {
                unit_id: id.into(),
                unit_term_id: term.into(),
                quantity_kind_term_id: kind.into(),
                precision,
            })
            .collect(),
        accounts: ["alice", "bob"]
            .map(|id| LedgerAccountIr {
                account_id: id.into(),
                allowed_unit_ids: ["kg", "lb", "usd"].map(str::to_owned).into(),
                funding: LedgerFundingPolicy::Gross,
            })
            .into(),
        layers: vec![layer("actual"), layer("forecast")],
        templates: Vec::new(),
    }
}

fn rev(units: &[Unit], rows: &[Leg]) -> Result<QuantityPlan, QuantityError> {
    let (mut balances, mut balance_versions) = (BTreeMap::new(), Vec::new());
    for &(acct, u, layer, _, _) in rows {
        let k = key(acct, u, layer);
        if balances.insert(k, bal(1, "1000")).is_none() {
            balance_versions.push(QuantityBalanceVersion {
                account: acct.into(),
                unit: u.into(),
                layer: layer.into(),
                version: 1,
            });
        }
    }
    let req = QuantityRequest {
        version: QUANTITY_CELL_VERSION.into(),
        ledger_id: "warehouse".into(),
        balance_versions,
        operation: QuantityOperation::Reverse {
            original_id: "post-1".into(),
            posting_id: "rev-1".into(),
        },
    };
    let state = QuantityState {
        version: 1,
        pack: Some(pack(units)),
        balances,
        original: OriginalPostingState::Active(QuantityPosting {
            legs: eval_legs(rows),
            reverses: None,
        }),
        ..QuantityState::default()
    };
    prepare_quantity(&req, &state, 50)
}

#[test]
fn valid_separate_partitions_accept_with_net_zero_and_healthy_state() -> Result<(), QuantityError> {
    let plan = rev(
        &UNITS,
        &[
            KG_OUT,
            ("bob", "kg", "actual", 3, 50),
            ("alice", "kg", "forecast", 3, -20),
            ("bob", "kg", "forecast", 3, 20),
            ("alice", "lb", "actual", 3, -30),
            ("bob", "lb", "actual", 3, 30),
            ("alice", "usd", "actual", 2, -400),
            ("bob", "usd", "actual", 2, 400),
        ],
    )?;
    assert_eq!(plan.version, 2);
    assert_eq!(plan.reservation, None);
    let (id, posting) = plan.posting.as_ref().ok_or(QuantityError::Corrupt)?;
    assert_eq!(id, "rev-1");
    assert_eq!(posting.reverses.as_deref(), Some("post-1"));
    let mut nets = BTreeMap::new();
    for leg in &posting.legs {
        let amt = leg.amount_unscaled.parse::<i128>();
        let amt = amt.map_err(|_e| QuantityError::Corrupt)?;
        let k = (leg.unit_id.as_str(), leg.layer.as_str());
        let net = nets.entry(k).or_insert(0_i128);
        *net = net.checked_add(amt).ok_or(QuantityError::Overflow)?;
    }
    assert_eq!(nets.len(), 4);
    assert_eq!(plan.balances.len(), 8);
    for (u, l, a, b) in [
        ("kg", "actual", "1050", "950"),
        ("kg", "forecast", "1020", "980"),
        ("lb", "actual", "1030", "970"),
        ("usd", "actual", "1400", "600"),
    ] {
        assert_eq!(nets.get(&(u, l)), Some(&0_i128));
        assert_eq!(plan.balances.get(&key("alice", u, l)), Some(&bal(2, a)));
        assert_eq!(plan.balances.get(&key("bob", u, l)), Some(&bal(2, b)));
    }
    Ok(())
}

#[test]
fn publication_and_replay_consume_the_same_ordered_result() -> Result<(), QuantityError> {
    let rows = [
        ("bob", "usd", "actual", 2, 400),
        ("alice", "usd", "actual", 2, -400),
        ("bob", "kg", "forecast", 3, 20),
        ("alice", "kg", "forecast", 3, -20),
        KG_OUT,
        ("bob", "kg", "actual", 3, 50),
    ];
    let prepared = rev(&UNITS, &rows)?;
    let (balances, replay) = rev(&UNITS, &rows)?.into_parts();
    assert_eq!(prepared.balances(), &balances);
    assert_eq!(prepared.version(), replay.version);
    assert_eq!(prepared.posting(), replay.posting.as_ref());
    assert_eq!(prepared.reservation(), replay.reservation.as_ref());
    assert_eq!(prepared.into_result(), replay);
    assert_eq!(
        replay.balance_keys,
        vec![
            key("alice", "kg", "actual"),
            key("alice", "kg", "forecast"),
            key("alice", "usd", "actual"),
            key("bob", "kg", "actual"),
            key("bob", "kg", "forecast"),
            key("bob", "usd", "actual"),
        ]
    );
    Ok(())
}

#[test]
fn cross_layer_and_same_dimension_cancellation_reject_invalid_contract() {
    for rows in [
        [KG_OUT, ("bob", "kg", "forecast", 3, 50)],
        [KG_OUT, ("bob", "lb", "actual", 3, 50)],
    ] {
        let err = rev(&UNITS, &rows).err();
        assert_eq!(err, Some(QuantityError::InvalidContract));
    }
}

#[test]
fn wrong_leg_precision_and_corrupt_unit_bindings_reject_corrupt() {
    let wrong = [KG_OUT, ("bob", "kg", "actual", 2, 50)];
    assert_eq!(rev(&UNITS, &wrong).err(), Some(QuantityError::Corrupt));
    let pair = [KG_OUT, ("bob", "kg", "actual", 3, 50)];
    for bad in [
        vec![KG, ("kg", "qudt:unit:GM", "qudt:qk:Mass", 3)],
        vec![KG, ("kg", "qudt:unit:KiloGM", "qudt:qk:Force", 3)],
        vec![("kg", "", "qudt:qk:Mass", 3)],
        vec![("kg", "qudt:unit:KiloGM", "", 3)],
    ] {
        assert_eq!(rev(&bad, &pair).err(), Some(QuantityError::Corrupt));
    }
}

const TWO_PARTITIONS: [Leg; 4] = [
    KG_OUT,
    ("bob", "kg", "actual", 3, 50),
    ("alice", "usd", "actual", 2, -400),
    ("bob", "usd", "actual", 2, 400),
];
const WRONG_UNSELECTED_PRECISION: [Leg; 4] = [
    KG_OUT,
    ("bob", "kg", "actual", 3, 50),
    ("alice", "usd", "actual", 3, -400),
    ("bob", "usd", "actual", 3, 400),
];
const DRIFTED_AMOUNT: [Leg; 4] = [
    KG_OUT,
    ("bob", "kg", "actual", 3, 50),
    ("alice", "usd", "actual", 2, -500),
    ("bob", "usd", "actual", 2, 500),
];
const DRIFTED_LAYER: [Leg; 4] = [
    KG_OUT,
    ("bob", "kg", "actual", 3, 50),
    ("alice", "usd", "forecast", 2, -400),
    ("bob", "usd", "forecast", 2, 400),
];
const POST_FENCES: [Fence; 2] = [("alice", "kg", "actual"), ("bob", "kg", "actual")];
const VOID_FENCES: [Fence; 1] = [("alice", "kg", "actual")];
const EXPIRE_FENCES: [Fence; 2] = [("alice", "kg", "actual"), ("alice", "usd", "actual")];
const DRIFTED_LAYER_EXPIRE_FENCES: [Fence; 2] =
    [("alice", "kg", "actual"), ("alice", "usd", "forecast")];

fn kg_subset() -> QuantityResolution {
    QuantityResolution::Subset {
        legs: vec![
            QuantitySlice {
                leg_id: "l0".into(),
                amount_unscaled: "-50".into(),
            },
            QuantitySlice {
                leg_id: "l1".into(),
                amount_unscaled: "50".into(),
            },
        ],
    }
}

fn post_subset() -> QuantityOperation {
    QuantityOperation::PostReservation {
        reservation_id: "res-1".into(),
        posting_id: "post-res-1".into(),
        resolution: kg_subset(),
    }
}

fn void_subset() -> QuantityOperation {
    QuantityOperation::Void {
        reservation_id: "res-1".into(),
        resolution: kg_subset(),
    }
}

fn expire_op() -> QuantityOperation {
    QuantityOperation::Expire {
        reservation_id: "res-1".into(),
    }
}

fn resolve(
    original: &[Leg],
    remaining: &[Leg],
    operation: QuantityOperation,
    fences: &[Fence],
    now: u64,
) -> Result<QuantityPlan, QuantityError> {
    let mut holds = BTreeMap::<QuantityKey, i128>::new();
    for &(acct, u, layer, _, amt) in remaining {
        let held = holds.entry(key(acct, u, layer)).or_insert(0);
        if amt < 0 {
            *held = held.checked_sub(amt).ok_or(QuantityError::Overflow)?;
        }
    }
    let balances = holds
        .into_iter()
        .map(|(k, held)| (k, bal_held(1, "1000", &held.to_string())))
        .collect();
    let balance_versions = fences
        .iter()
        .map(|&(acct, u, layer)| QuantityBalanceVersion {
            account: acct.into(),
            unit: u.into(),
            layer: layer.into(),
            version: 1,
        })
        .collect();
    let req = QuantityRequest {
        version: QUANTITY_CELL_VERSION.into(),
        ledger_id: "warehouse".into(),
        balance_versions,
        operation,
    };
    let state = QuantityState {
        version: 1,
        pack: Some(pack(&UNITS)),
        balances,
        reservation: Some(QuantityReservation {
            legs: eval_legs(original),
            remaining: eval_legs(remaining),
            expires_at: 100,
            status: ReservationStatus::Open,
        }),
        ..QuantityState::default()
    };
    prepare_quantity(&req, &state, now)
}

#[test]
fn reservation_subset_and_expire_accept_healthy_two_partition_state() -> Result<(), QuantityError> {
    let expected = eval_legs(&TWO_PARTITIONS);
    let debited = key("alice", "kg", "actual");
    let paid = key("bob", "kg", "actual");
    let cash = key("alice", "usd", "actual");
    for (operation, fences, now, status, balances) in [
        (
            post_subset(),
            POST_FENCES.as_slice(),
            50,
            ReservationStatus::Open,
            BTreeMap::from([(debited.clone(), bal(2, "950")), (paid, bal(2, "1050"))]),
        ),
        (
            void_subset(),
            VOID_FENCES.as_slice(),
            50,
            ReservationStatus::Open,
            BTreeMap::from([(debited.clone(), bal(2, "1000"))]),
        ),
        (
            expire_op(),
            EXPIRE_FENCES.as_slice(),
            100,
            ReservationStatus::Expired,
            BTreeMap::from([(debited, bal(2, "1000")), (cash, bal(2, "1000"))]),
        ),
    ] {
        let posts = matches!(&operation, QuantityOperation::PostReservation { .. });
        let plan = resolve(&TWO_PARTITIONS, &TWO_PARTITIONS, operation, fences, now)?;
        assert_eq!(plan.version, 2);
        assert_eq!(plan.balances, balances);
        let receipt = plan.into_result();
        assert_eq!(receipt.version, 2);
        assert!(receipt.balance_keys.iter().eq(balances.keys()));
        if posts {
            let (id, posting) = receipt.posting.ok_or(QuantityError::Corrupt)?;
            assert_eq!(id, "post-res-1");
            assert_eq!(posting.reverses, None);
            assert_eq!(Some(posting.legs.as_slice()), expected.get(..2));
        } else {
            assert_eq!(receipt.posting, None);
        }
        let (res_id, res) = receipt.reservation.ok_or(QuantityError::Corrupt)?;
        assert_eq!(res_id, "res-1");
        assert_eq!(res.status, status);
        assert_eq!(res.expires_at, 100);
        assert_eq!(res.legs, expected);
        if status == ReservationStatus::Expired {
            assert_eq!(res.remaining, Vec::new());
        } else {
            assert_eq!(Some(res.remaining.as_slice()), expected.get(2..));
        }
    }
    Ok(())
}

#[test]
fn reservation_drifted_remaining_rejects_corrupt() {
    let unbalanced = [
        KG_OUT,
        ("bob", "kg", "actual", 3, 50),
        ("alice", "usd", "actual", 2, -399),
        ("bob", "usd", "actual", 2, 400),
    ];
    let zeroed = [
        KG_OUT,
        ("bob", "kg", "actual", 3, 50),
        ("alice", "usd", "actual", 2, 0),
        ("bob", "usd", "actual", 2, 0),
    ];
    for (original, remaining, expire_fences) in [
        (&TWO_PARTITIONS, &zeroed, &EXPIRE_FENCES),
        (
            &WRONG_UNSELECTED_PRECISION,
            &WRONG_UNSELECTED_PRECISION,
            &EXPIRE_FENCES,
        ),
        (&TWO_PARTITIONS, &DRIFTED_AMOUNT, &EXPIRE_FENCES),
        (&TWO_PARTITIONS, &unbalanced, &EXPIRE_FENCES),
        (
            &TWO_PARTITIONS,
            &DRIFTED_LAYER,
            &DRIFTED_LAYER_EXPIRE_FENCES,
        ),
    ] {
        for (op, fences, now) in [
            (post_subset(), POST_FENCES.as_slice(), 50),
            (void_subset(), VOID_FENCES.as_slice(), 50),
            (expire_op(), expire_fences.as_slice(), 100),
        ] {
            let res = resolve(original, remaining, op, fences, now);
            assert_eq!(res.err(), Some(QuantityError::Corrupt));
        }
    }
}
