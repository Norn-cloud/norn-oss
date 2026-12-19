use super::amount_core::{BalanceStep, Movement, Refusal, add_leg, required, settle};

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
fn exact_amounts_decline_overflow_before_materialization() {
    assert_eq!(add_leg(40, 10, -70), Some((-30, 80)));
    assert_eq!(add_leg(-30, 80, 31), Some((1, 80)));
    assert_eq!(required(-30, 80, true), Some(80));
    assert_eq!(required(-30, 80, false), Some(30));
    assert_eq!(required(1, 80, false), Some(0));
    assert_eq!(required(i128::MIN, 0, false), None);
    assert_eq!(add_leg(0, i128::MAX, -1), None);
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
