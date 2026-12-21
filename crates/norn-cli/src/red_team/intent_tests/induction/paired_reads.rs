use super::Result;
use super::coupled::{
    CAPACITY, COUPLED_SOURCE, Family, assert_all_proved, assert_unproved_pair, rewrite,
};

const PAIRED: Family = Family {
    root: (
        "alloc.QuantityPool",
        "alloc.quantity_pool.within_capacity",
        &[
            "alloc.create_pool",
            "alloc.release",
            "alloc.reserve",
            "alloc.set_capacity",
        ],
    ),
    child: (
        "alloc.Reservation",
        "alloc.reservation.positive_amount",
        &["alloc.mark_reviewed", "alloc.release", "alloc.reserve"],
    ),
    ..CAPACITY
};

const PAIRED_ACTIONS: &str = r#"export const markReviewed = Norn.action(alloc, {
  id: "mark_reviewed", pins: { reservation: Reservation, pool: QuantityPool }, refusal: [inactive, invalid],
  decide: (ctx) => ({ refuse: [Norn.refuseIf(!ctx.reservation.active, inactive), Norn.refuseIf(ctx.pool.used < ctx.reservation.amount, invalid)], write: { reservation: { reviewed: true } } }),
})
export const setCapacity = Norn.action(alloc, {
  id: "set_capacity", pins: { reservation: Reservation, pool: QuantityPool }, refusal: [inactive, invalid], input: { capacity: QuantityPool.properties.capacity },
  decide: (ctx) => ({ refuse: [Norn.refuseIf(!ctx.reservation.reviewed, inactive), Norn.refuseIf(ctx.pool.used > ctx.input.capacity, invalid)], write: { pool: { capacity: ctx.input.capacity } } }),
})
export const access = "#;

fn paired_source() -> String {
    rewrite(
        COUPLED_SOURCE,
        &[
            ("active: T.bool()", "active: T.bool(), reviewed: T.bool()"),
            (
                "active: true, pool: ctx.pool",
                "active: true, reviewed: false, pool: ctx.pool",
            ),
            ("export const access = ", PAIRED_ACTIONS),
            (
                "reserve, release]",
                "reserve, release, markReviewed, setCapacity]",
            ),
        ],
    )
}

#[test]
fn paired_read_actions_prove_both_rows_without_widening_shared_writers() -> Result<()> {
    assert_eq!(PAIRED.shared, &["alloc.release", "alloc.reserve"]);
    let (base_pool, base_reservation, base_binding) = assert_all_proved(COUPLED_SOURCE, &CAPACITY)?;
    let source = paired_source();
    let (pool, reservation, binding) = assert_all_proved(&source, &PAIRED)?;
    assert_ne!(pool, base_pool);
    assert_ne!(reservation, base_reservation);
    assert_ne!(binding, base_binding);
    Ok(())
}

#[test]
fn removing_parent_capacity_guard_from_paired_read_action_denies_both() -> Result<()> {
    let source = rewrite(
        &paired_source(),
        &[
            (
                "refusal: [inactive, invalid], input: { capacity: QuantityPool.properties.capacity },",
                "refusal: [inactive], input: { capacity: QuantityPool.properties.capacity },",
            ),
            (
                ", Norn.refuseIf(ctx.pool.used > ctx.input.capacity, invalid)",
                "",
            ),
        ],
    );
    assert_unproved_pair(&source, &PAIRED)
}

#[test]
fn unreachable_parent_only_paired_read_action_denies_both() -> Result<()> {
    let base = paired_source();
    for guard in [
        "Norn.refuseIf(!ctx.reservation.reviewed, inactive), Norn.refuseIf(ctx.reservation.reviewed, inactive),",
        "Norn.refuseIf(ctx.reservation.amount > 0, inactive),",
        "Norn.refuseIf(!ctx.reservation.active || ctx.pool.used !== 0, inactive),",
    ] {
        let source = rewrite(
            &base,
            &[("Norn.refuseIf(!ctx.reservation.reviewed, inactive),", guard)],
        );
        assert_unproved_pair(&source, &PAIRED)?;
    }
    Ok(())
}
