use std::collections::BTreeMap;

use norn_checker::quantity_ledger::compile_ledger_pack;
use norn_ir::quantity_ledger::{
    LedgerAccountIr, LedgerFundingPolicy, LedgerLegIr, LedgerPackIr, LedgerTemplateIr,
    LinearAmountIr, QUANTITY_CELL_VERSION, QuantityBalanceVersion, QuantityOperation,
    QuantityRequest, QuantityResolution, QuantitySlice,
};

use super::super::{
    QuantityError, QuantityPlan, QuantityState, ReservationStatus, prepare_quantity,
    quantity_balance_keys,
};
use super::{UNITS, bal, bal_held, expire_op, key, pack};

const MAX: i128 = i128::MAX;
const NEG_MAX: i128 = 0_i128.saturating_sub(MAX);
const LEGS: [(&str, &str, i128); 6] = [
    ("l0", "a0", MAX),
    ("l1", "a1", -10),
    ("l2", "a2", 10),
    ("l3", "a3", NEG_MAX),
    ("l4", "a4", 10),
    ("l5", "a5", -10),
];

fn six_leg_pack() -> LedgerPackIr {
    let mut ledger_pack = pack(&UNITS);
    ledger_pack.accounts = LEGS
        .iter()
        .map(|&(_, account, _)| LedgerAccountIr {
            account_id: account.into(),
            allowed_unit_ids: vec!["kg".into()],
            funding: LedgerFundingPolicy::Gross,
        })
        .collect();
    ledger_pack.templates = vec![LedgerTemplateIr {
        template_id: "rebalance-six".into(),
        parameters: Vec::new(),
        legs: LEGS
            .iter()
            .map(|&(leg_id, account, amount)| LedgerLegIr {
                leg_id: leg_id.into(),
                account_id: account.into(),
                unit_id: "kg".into(),
                layer: "actual".into(),
                amount: LinearAmountIr {
                    result_scale: 3,
                    constant_unscaled: amount.to_string(),
                    constant_scale: 3,
                    terms: Vec::new(),
                },
            })
            .collect(),
    }];
    ledger_pack
}

fn initial_state(max_str: &str) -> QuantityState {
    let ledger_pack = six_leg_pack();
    assert!(compile_ledger_pack(&ledger_pack).is_ok());
    QuantityState {
        version: 1,
        pack: Some(ledger_pack),
        balances: BTreeMap::from([
            (key("a0", "kg", "actual"), bal(1, "0")),
            (key("a1", "kg", "actual"), bal(1, "100")),
            (key("a2", "kg", "actual"), bal(1, "0")),
            (key("a3", "kg", "actual"), bal(1, max_str)),
            (key("a4", "kg", "actual"), bal(1, "0")),
            (key("a5", "kg", "actual"), bal(1, "100")),
        ]),
        ..QuantityState::default()
    }
}

fn partial_void() -> QuantityOperation {
    QuantityOperation::Void {
        reservation_id: "res-1".into(),
        resolution: QuantityResolution::Subset {
            legs: vec![
                QuantitySlice {
                    leg_id: "l1".into(),
                    amount_unscaled: "-10".into(),
                },
                QuantitySlice {
                    leg_id: "l4".into(),
                    amount_unscaled: "10".into(),
                },
            ],
        },
    }
}

fn run(
    state: &QuantityState,
    operation: QuantityOperation,
    now: u64,
) -> Result<QuantityPlan, QuantityError> {
    let mut request = QuantityRequest {
        version: QUANTITY_CELL_VERSION.into(),
        ledger_id: "warehouse".into(),
        balance_versions: Vec::new(),
        operation,
    };
    request.balance_versions = quantity_balance_keys(&request, state)?
        .into_iter()
        .map(|k| {
            let version = state.balances.get(&k).map_or(0, |b| b.version);
            QuantityBalanceVersion {
                account: k.account,
                unit: k.unit,
                layer: k.layer,
                version,
            }
        })
        .collect();
    prepare_quantity(&request, state, now)
}

fn apply(state: &mut QuantityState, plan: QuantityPlan) -> Result<(), QuantityError> {
    let (id, reservation) = plan.reservation.ok_or(QuantityError::Corrupt)?;
    assert_eq!(id, "res-1");
    assert_eq!(reservation.status, ReservationStatus::Open);
    assert_eq!(reservation.expires_at, 100);
    assert_eq!(plan.posting, None);
    state.version = plan.version;
    state.balances.extend(plan.balances);
    state.reservation = Some(reservation);
    Ok(())
}

#[test]
fn partial_void_leaving_overflowing_prefix_resolves_and_expires() -> Result<(), QuantityError> {
    let max = MAX.to_string();
    let mut state = initial_state(&max);
    let account = |id: &str| key(id, "kg", "actual");
    let reserve = QuantityOperation::Reserve {
        reservation_id: "res-1".into(),
        template_id: "rebalance-six".into(),
        parameters: Vec::new(),
        expires_at: 100,
    };
    let reserved = run(&state, reserve, 50)?;
    assert_eq!(reserved.version, 2);
    assert_eq!(
        reserved.balances,
        BTreeMap::from([
            (account("a1"), bal_held(2, "100", "10")),
            (account("a3"), bal_held(2, &max, &max)),
            (account("a5"), bal_held(2, "100", "10")),
        ])
    );
    apply(&mut state, reserved)?;
    let original = state.reservation.as_ref().ok_or(QuantityError::Corrupt)?;
    assert_eq!(original.legs.len(), 6);
    assert_eq!(original.remaining, original.legs);
    let original = original.legs.clone();
    let partial = run(&state, partial_void(), 50)?;
    assert_eq!(partial.version, 3);
    assert_eq!(
        partial.balances,
        BTreeMap::from([(account("a1"), bal(3, "100"))])
    );
    apply(&mut state, partial)?;
    let open = state.reservation.as_ref().ok_or(QuantityError::Corrupt)?;
    assert_eq!(open.legs, original);
    let order: Vec<_> = open
        .remaining
        .iter()
        .map(|l| (l.leg_id.as_str(), l.amount_unscaled.as_str()))
        .collect();
    assert_eq!(
        order,
        [
            ("l0", max.as_str()),
            ("l2", "10"),
            ("l3", NEG_MAX.to_string().as_str()),
            ("l5", "-10")
        ]
    );
    let post = QuantityOperation::PostReservation {
        reservation_id: "res-1".into(),
        posting_id: "post-res-1".into(),
        resolution: QuantityResolution::All,
    };
    let void = QuantityOperation::Void {
        reservation_id: "res-1".into(),
        resolution: QuantityResolution::All,
    };
    for (op, now, status) in [
        (post, 50, ReservationStatus::Posted),
        (void, 50, ReservationStatus::Void),
        (expire_op(), 100, ReservationStatus::Expired),
    ] {
        let plan = run(&state, op, now)?;
        let (id, res) = plan.reservation.ok_or(QuantityError::Corrupt)?;
        assert_eq!(plan.version, 4);
        assert_eq!(id, "res-1");
        assert_eq!(res.status, status);
        assert_eq!(res.expires_at, 100);
        assert_eq!(res.legs, original);
        assert_eq!(res.remaining, Vec::new());
        if status == ReservationStatus::Posted {
            let (id, posting) = plan.posting.ok_or(QuantityError::Corrupt)?;
            assert_eq!(id, "post-res-1");
            assert_eq!(posting.reverses, None);
            assert_eq!(posting.legs, open.remaining);
            assert_eq!(
                plan.balances,
                BTreeMap::from([
                    (account("a0"), bal(2, &max)),
                    (account("a2"), bal(2, "10")),
                    (account("a3"), bal(3, "0")),
                    (account("a5"), bal(3, "90")),
                ])
            );
        } else {
            assert_eq!(plan.posting, None);
            assert_eq!(
                plan.balances,
                BTreeMap::from([
                    (account("a3"), bal(3, &max)),
                    (account("a5"), bal(3, "100")),
                ])
            );
        }
    }
    Ok(())
}
