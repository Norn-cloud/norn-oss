use super::super::journal::find;
use super::coupled::{CAPACITY, COUPLED_SOURCE, assert_all_proved, assert_unproved_pair, rewrite};
use super::{Result, check};

const MIXED_OR_GUARD: &str = "ctx.pool.marker !== ctx.input.marker || E.add(ctx.pool.used, ctx.input.amount) > ctx.pool.capacity";
const UNCONSTRAINED_BRANCH_GUARD: &str =
    "ctx.pool.marker !== ctx.input.marker || ctx.pool.used > ctx.pool.capacity";
const MIXED_AND_GUARD: &str = "ctx.pool.marker !== ctx.input.marker && E.add(ctx.pool.used, ctx.input.amount) > ctx.pool.capacity";

fn mixed_source(guard: &str) -> String {
    let refusal = format!("Norn.refuseIf({guard}, invalid)");
    rewrite(
        COUPLED_SOURCE,
        &[
            (
                "used: T.int({ lo: 0, hi: 1000 })",
                "used: T.int({ lo: 0, hi: 1000 }), marker: T.text({ maxBytes: 32 })",
            ),
            (
                "produces: { pool: QuantityPool }, input: { capacity: QuantityPool.properties.capacity },",
                "produces: { pool: QuantityPool }, refusal: [invalid], input: { capacity: QuantityPool.properties.capacity, marker: QuantityPool.properties.marker },",
            ),
            (
                "write: { pool: { capacity: ctx.input.capacity, used: 0 } }",
                "refuse: [Norn.refuseIf(E.len(E.trim(ctx.input.marker)) === 0, invalid)], write: { pool: { capacity: ctx.input.capacity, used: 0, marker: ctx.input.marker } }",
            ),
            (
                "input: { amount: Reservation.properties.amount },",
                "input: { amount: Reservation.properties.amount, marker: QuantityPool.properties.marker },",
            ),
            (
                "Norn.refuseIf(E.add(ctx.pool.used, ctx.input.amount) > ctx.pool.capacity, invalid)",
                &refusal,
            ),
        ],
    )
}

#[test]
fn top_level_or_refusal_with_out_of_projection_identity_check_proves_both_rows() -> Result<()> {
    let (base_pool, base_reservation, base_binding) = assert_all_proved(COUPLED_SOURCE, &CAPACITY)?;
    let source = mixed_source(MIXED_OR_GUARD);
    let (pool, reservation, binding) = assert_all_proved(&source, &CAPACITY)?;
    assert_ne!(pool, base_pool);
    assert_ne!(reservation, base_reservation);
    assert_ne!(binding, base_binding);
    let report = check(&source, true)?;
    let parent = find(
        &report,
        "/obligations/intent/objects",
        "/objectType",
        CAPACITY.root.0,
    )?;
    assert_eq!(
        parent
            .pointer("/analysis/weakenedRefusals/alloc.reserve")
            .and_then(serde_json::Value::as_u64),
        Some(1)
    );
    assert!(
        parent
            .pointer("/analysis/omittedRefusals/alloc.reserve")
            .is_none()
    );
    Ok(())
}

#[test]
fn total_conditional_alternative_cannot_hide_or_replace_the_capacity_guard() -> Result<()> {
    let source = mixed_source(
        r#"(ctx.pool.marker === "hold" ? true : ctx.input.marker !== ctx.pool.marker) || E.add(ctx.pool.used, ctx.input.amount) > ctx.pool.capacity"#,
    );
    assert_all_proved(&source, &CAPACITY)?;
    let report = check(&source, true)?;
    let parent = find(
        &report,
        "/obligations/intent/objects",
        "/objectType",
        CAPACITY.root.0,
    )?;
    assert_eq!(
        parent
            .pointer("/analysis/weakenedRefusals/alloc.reserve")
            .and_then(serde_json::Value::as_u64),
        Some(1)
    );
    let invalid = rewrite(
        &source,
        &[(
            "|| E.add(ctx.pool.used, ctx.input.amount) > ctx.pool.capacity",
            "|| ctx.pool.used > ctx.pool.capacity",
        )],
    );
    assert_unproved_pair(&invalid, &CAPACITY)
}

#[test]
fn weakening_does_not_turn_a_contradictory_refusal_into_a_witness() -> Result<()> {
    let source = mixed_source(&format!(
        "ctx.input.marker === ctx.pool.marker || {MIXED_OR_GUARD}"
    ));
    assert_unproved_pair(&source, &CAPACITY)
}

#[test]
fn replacing_capacity_branch_without_constraining_amount_denies_both() -> Result<()> {
    let source = mixed_source(UNCONSTRAINED_BRANCH_GUARD);
    assert_unproved_pair(&source, &CAPACITY)
}

#[test]
fn conjunctive_identity_and_capacity_guard_denies_both() -> Result<()> {
    let source = mixed_source(MIXED_AND_GUARD);
    assert_unproved_pair(&source, &CAPACITY)
}
