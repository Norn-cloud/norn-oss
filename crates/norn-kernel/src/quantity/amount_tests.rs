use super::amount_core::{
    BalanceStep, Movement, OriginalStatus, Refusal, add_leg, required, reversal_eligible,
    reverse_amount, settle,
};

const EXAMPLE: BalanceStep = BalanceStep {
    movement: Movement::Capture,
    restricted: true,
    posted: 100,
    held: 70,
    net: -30,
    outgoing: 30,
    old_hold: 50,
    new_hold: 20,
};

#[test]
fn settlement_preserves_unrelated_holds_and_checks_funding_twice() {
    assert_eq!(settle(EXAMPLE), Ok((70, 40)));
    assert_eq!(
        settle(BalanceStep {
            movement: Movement::Post,
            ..EXAMPLE
        }),
        Ok((70, 70))
    );
    assert_eq!(
        settle(BalanceStep {
            movement: Movement::Reserve,
            ..EXAMPLE
        }),
        Ok((100, 100))
    );
    assert_eq!(
        settle(BalanceStep {
            movement: Movement::Release,
            ..EXAMPLE
        }),
        Ok((100, 40))
    );
    assert_eq!(
        settle(BalanceStep {
            old_hold: 71,
            ..EXAMPLE
        }),
        Err(Refusal::Corrupt)
    );
    assert_eq!(
        settle(BalanceStep {
            outgoing: 81,
            ..EXAMPLE
        }),
        Err(Refusal::Insufficient)
    );
    assert_eq!(
        settle(BalanceStep {
            new_hold: 51,
            ..EXAMPLE
        }),
        Err(Refusal::Insufficient)
    );
    assert_eq!(
        settle(BalanceStep {
            new_hold: 51,
            restricted: false,
            ..EXAMPLE
        }),
        Ok((70, 71))
    );
}

#[test]
fn kernel_reverses_each_active_leg_exactly_once_in_original_order() {
    use super::{
        OriginalPostingState, QuantityError, QuantityPosting, QuantityState, quantity_legs,
    };
    use norn_ir::quantity_ledger::{
        EvaluatedLedgerLeg, QUANTITY_CELL_VERSION, QuantityOperation, QuantityRequest,
    };

    let request = QuantityRequest {
        version: QUANTITY_CELL_VERSION.to_owned(),
        ledger_id: "inventory".to_owned(),
        operation: QuantityOperation::Reverse {
            original_id: "posted".to_owned(),
            posting_id: "undo".to_owned(),
        },
        balance_versions: Vec::new(),
    };
    let legs = |original| {
        quantity_legs(
            &request,
            &QuantityState {
                original,
                ..QuantityState::default()
            },
        )
    };
    let leg = |id: &str, account: &str, unit: &str, layer: &str, precision, amount: i128| {
        EvaluatedLedgerLeg {
            leg_id: id.to_owned(),
            account_id: account.to_owned(),
            unit_id: unit.to_owned(),
            layer: layer.to_owned(),
            unit_precision: precision,
            amount_unscaled: amount.to_string(),
        }
    };
    let posting = |[one, two, three, four]: [i128; 4]| QuantityPosting {
        legs: vec![
            leg("one", "a", "usd", "actual", 2, one),
            leg("two", "b", "kg", "forecast", 3, two),
            leg("three", "b", "usd", "actual", 2, three),
            leg("four", "a", "kg", "forecast", 3, four),
        ],
        reverses: None,
    };
    let entries = [i128::MAX, -7, -i128::MAX, 7];
    let opposite = [-i128::MAX, 7, i128::MAX, -7];
    assert_eq!(
        legs(OriginalPostingState::Active(posting(entries))),
        Ok(posting(opposite).legs)
    );
    for original in [
        OriginalPostingState::Absent,
        OriginalPostingState::AlreadyReversed(posting(entries)),
        OriginalPostingState::Active(QuantityPosting {
            reverses: Some("initial".to_owned()),
            ..posting(opposite)
        }),
    ] {
        assert_eq!(legs(original), Err(QuantityError::InvalidReversal));
    }
    for (text, expected) in [
        (i128::MIN.to_string(), QuantityError::Overflow),
        ("01".to_owned(), QuantityError::InvalidContract),
    ] {
        let mut original = posting(entries);
        let Some(last) = original.legs.last_mut() else {
            panic!("missing last leg")
        };
        last.amount_unscaled = text;
        assert_eq!(legs(OriginalPostingState::Active(original)), Err(expected));
    }
}

#[test]
fn paired_reversal_restores_posted_without_reopening_a_capture() -> Result<(), Refusal> {
    assert_eq!(reverse_amount(i128::MIN), None);
    assert_eq!(reverse_amount(i128::MAX), Some(-i128::MAX));
    assert_eq!(reverse_amount(-i128::MAX), Some(i128::MAX));
    assert_eq!(reverse_amount(0), Some(0));
    let mut forward = (0_i128, 0_i128);
    let mut undo = (0_i128, 0_i128);
    for value in [-40_i128, 10_i128] {
        let reverse = reverse_amount(value).ok_or(Refusal::Overflow)?;
        forward = add_leg(forward.0, forward.1, value).ok_or(Refusal::Overflow)?;
        undo = add_leg(undo.0, undo.1, reverse).ok_or(Refusal::Overflow)?;
    }
    assert_eq!(forward, (-30, 40));
    assert_eq!(undo, (30, 10));
    for movement in [Movement::Post, Movement::Capture] {
        let step = BalanceStep {
            movement,
            net: forward.0,
            outgoing: required(forward.0, forward.1, false).ok_or(Refusal::Overflow)?,
            ..EXAMPLE
        };
        let (posted, held) = settle(step)?;
        assert_eq!(held, if movement == Movement::Post { 70 } else { 40 });
        let reversal = BalanceStep {
            movement: Movement::Post,
            posted,
            held,
            net: undo.0,
            outgoing: required(undo.0, undo.1, false).ok_or(Refusal::Overflow)?,
            old_hold: 0,
            new_hold: 0,
            ..EXAMPLE
        };
        assert_eq!(settle(reversal), Ok((step.posted, held)));
    }
    Ok(())
}

#[test]
fn exact_amounts_decline_overflow_before_materialization() {
    assert_eq!(add_leg(40, 10, -70), Some((-30, 80)));
    assert_eq!(add_leg(-30, 80, 31), Some((1, 80)));
    assert_eq!(required(-30, 80, true), Some(80));
    assert_eq!(required(-30, 80, false), Some(30));
    assert_eq!(required(1, 80, false), Some(0));
    assert_eq!(required(i128::MIN, 0, false), None);
    assert_eq!(add_leg(0, i128::MAX, -1), None);
    let accumulate = |values: [i128; 3]| {
        values
            .into_iter()
            .try_fold((0_i128, 0_i128), |(net, gross), value| {
                add_leg(net, gross, value)
            })
    };
    assert_eq!(accumulate([i128::MAX, -1, 1]), Some((i128::MAX, 1)));
    assert_eq!(accumulate([-i128::MAX, 1, -1]), None);
    assert_eq!(add_leg(i128::MAX, 0, 1), None);
    assert_eq!(
        settle(BalanceStep {
            net: i128::MAX,
            ..EXAMPLE
        }),
        Err(Refusal::Overflow)
    );
    assert_eq!(
        settle(BalanceStep {
            new_hold: i128::MAX,
            ..EXAMPLE
        }),
        Err(Refusal::Overflow)
    );
    assert_eq!(
        settle(BalanceStep {
            posted: i128::MIN,
            restricted: false,
            ..EXAMPLE
        }),
        Err(Refusal::Overflow)
    );
}

#[test]
fn reversal_eligibility_accepts_only_active_non_reversal() {
    assert!(reversal_eligible(OriginalStatus::Active, false));
    for (status, is_reversal) in [
        (OriginalStatus::Active, true),
        (OriginalStatus::Absent, false),
        (OriginalStatus::Absent, true),
        (OriginalStatus::AlreadyReversed, false),
        (OriginalStatus::AlreadyReversed, true),
    ] {
        assert!(!reversal_eligible(status, is_reversal));
    }
}
