use super::Result;
use super::coupled::{CAPACITY, COUPLED_SOURCE, assert_all_proved, assert_unproved_pair, rewrite};

const POOL_PROPERTIES: &str = "used: T.int({ lo: 0, hi: 1000 }), region: T.text({ maxBytes: 32 }), tier: T.text({ maxBytes: 32 }), channel: T.text({ maxBytes: 32 }), lane: T.text({ maxBytes: 32 })";
const CREATE_WRITE: &str = r#"write: { pool: { capacity: ctx.input.capacity, used: 0, region: "north", tier: "gold", channel: "direct", lane: "express" } }"#;
const RESERVE_INPUTS: &str = "input: { amount: Reservation.properties.amount, zone: T.text({ maxBytes: 32 }), grade: T.text({ maxBytes: 32 }), route: T.text({ maxBytes: 32 }), track: T.text({ maxBytes: 32 }) },";
const CAPACITY_REFUSAL: &str =
    "Norn.refuseIf(E.add(ctx.pool.used, ctx.input.amount) > ctx.pool.capacity, invalid)";
const ALIGNED_REFUSALS: &str = "Norn.refuseIf(ctx.pool.region !== ctx.input.zone, invalid), Norn.refuseIf(ctx.input.grade !== ctx.pool.tier, invalid), Norn.refuseIf(ctx.pool.channel !== ctx.input.route, invalid), Norn.refuseIf(ctx.input.track !== ctx.pool.lane, invalid)";
const CONTRADICTORY_REFUSALS: [&str; 2] = [
    "Norn.refuseIf(ctx.pool.region === ctx.input.zone, invalid)",
    "Norn.refuseIf(ctx.input.grade === ctx.pool.tier, invalid)",
];

fn aligned_source(extra: Option<&str>) -> String {
    let refusals = match extra {
        Some(guard) => format!("{CAPACITY_REFUSAL}, {ALIGNED_REFUSALS}, {guard}"),
        None => format!("{CAPACITY_REFUSAL}, {ALIGNED_REFUSALS}"),
    };
    rewrite(
        COUPLED_SOURCE,
        &[
            ("used: T.int({ lo: 0, hi: 1000 })", POOL_PROPERTIES),
            (
                "write: { pool: { capacity: ctx.input.capacity, used: 0 } }",
                CREATE_WRITE,
            ),
            (
                "input: { amount: Reservation.properties.amount },",
                RESERVE_INPUTS,
            ),
            (CAPACITY_REFUSAL, &refusals),
        ],
    )
}

#[test]
fn simultaneous_parent_input_identity_guards_prove_both_rows() -> Result<()> {
    let (base_pool, base_reservation, base_binding) = assert_all_proved(COUPLED_SOURCE, &CAPACITY)?;
    let source = aligned_source(None);
    let (pool, reservation, binding) = assert_all_proved(&source, &CAPACITY)?;
    assert_ne!(pool, base_pool);
    assert_ne!(reservation, base_reservation);
    assert_ne!(binding, base_binding);
    Ok(())
}

#[test]
fn contradictory_equality_rejection_on_matched_field_denies_both() -> Result<()> {
    for guard in CONTRADICTORY_REFUSALS {
        let source = aligned_source(Some(guard));
        assert_unproved_pair(&source, &CAPACITY)?;
    }
    Ok(())
}
