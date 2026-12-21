use norn_core::{TurnFuel, Value as Cell};

use super::{FUEL_ERROR, Row, candidates, linked::Link, peer_key, reach::MAX_ROWS};

const LINKS: [Link<'static>; 2] = [
    Link {
        name: "left",
        target: "demo.Account",
    },
    Link {
        name: "right",
        target: "demo.Account",
    },
];

fn row(fields: impl IntoIterator<Item = (&'static str, Cell)>) -> Row {
    fields
        .into_iter()
        .map(|(name, value)| (name.to_owned(), value))
        .collect()
}

fn combined(left: &Row, right: &Row) -> Row {
    let mut out = Row::new();
    for (name, value) in left {
        out.insert(peer_key("left", name), value.clone());
    }
    for (name, value) in right {
        out.insert(peer_key("right", name), value.clone());
    }
    out
}

fn keys(groups: &[&[&str]]) -> Vec<Vec<String>> {
    groups
        .iter()
        .map(|group| group.iter().copied().map(str::to_owned).collect())
        .collect()
}

fn numbered_rows(count: usize) -> Result<Vec<Row>, String> {
    (0..count)
        .map(|index| {
            let id = i64::try_from(index).map_err(|err| err.to_string())?;
            Ok(row([("id", Cell::Int(id))]))
        })
        .collect()
}

#[test]
fn incompatible_ancestor_histories_never_form_a_pair() -> Result<(), String> {
    let left = row([("id", Cell::Int(1))]);
    let right = row([("id", Cell::Int(2))]);
    let together = [vec![left.clone(), right.clone()]];
    let separate = [vec![left.clone()], vec![right.clone()]];
    let mut fuel = TurnFuel::new(1_000);
    let linked = super::grouped(&LINKS, &together, &[], &mut fuel).map_err(|why| why.reason)?;
    assert_eq!(linked.len(), 4);
    let same = vec![combined(&left, &left), combined(&right, &right)];
    let isolated = super::grouped(&LINKS, &separate, &[], &mut fuel).map_err(|why| why.reason)?;
    assert_eq!(isolated, same);
    let mutable =
        super::grouped(&LINKS, &together, &[Vec::new()], &mut fuel).map_err(|why| why.reason)?;
    assert_eq!(mutable, same);
    let groups = [numbered_rows(7)?, numbered_rows(5)?];
    let limited = super::grouped(&LINKS, &groups, &[], &mut TurnFuel::new(100_000))
        .map_err(|why| why.reason)?;
    assert_eq!(limited.len(), MAX_ROWS);
    Ok(())
}

#[test]
fn separate_slots_preserve_values_and_reverse_order() -> Result<(), String> {
    let alpha = row([
        ("id", Cell::Int(1)),
        ("active", Cell::Bool(true)),
        ("label", Cell::Text("alpha".into())),
    ]);
    let beta = row([
        ("id", Cell::Int(2)),
        ("active", Cell::Bool(false)),
        ("label", Cell::Text("beta".into())),
    ]);
    let rows = [alpha.clone(), beta.clone()];
    let unique = keys(&[&["id"]]);

    let out =
        candidates(&LINKS, &rows, &unique, &mut TurnFuel::new(1_000)).map_err(|why| why.reason)?;
    let expected = vec![
        combined(&alpha, &alpha),
        combined(&beta, &beta),
        combined(&beta, &alpha),
        combined(&alpha, &beta),
    ];
    assert_eq!(out, expected);

    let [_, _, reverse, forward] = out.as_slice() else {
        return Err("expected four candidate rows".into());
    };
    assert_eq!(reverse.get(&peer_key("left", "id")), Some(&Cell::Int(2)));
    assert_eq!(reverse.get(&peer_key("right", "id")), Some(&Cell::Int(1)));
    assert_eq!(
        reverse.get(&peer_key("left", "active")),
        Some(&Cell::Bool(false))
    );
    assert_eq!(
        reverse.get(&peer_key("right", "active")),
        Some(&Cell::Bool(true))
    );
    assert_eq!(
        reverse.get(&peer_key("left", "label")),
        Some(&Cell::Text("beta".into()))
    );
    assert_eq!(
        reverse.get(&peer_key("right", "label")),
        Some(&Cell::Text("alpha".into()))
    );
    assert_eq!(forward.get(&peer_key("left", "id")), Some(&Cell::Int(1)));
    assert_eq!(forward.get(&peer_key("right", "id")), Some(&Cell::Int(2)));
    assert_eq!(
        forward.get(&peer_key("left", "active")),
        Some(&Cell::Bool(true))
    );
    assert_eq!(
        forward.get(&peer_key("right", "active")),
        Some(&Cell::Bool(false))
    );

    let unconstrained =
        candidates(&LINKS, &rows, &[], &mut TurnFuel::new(1_000)).map_err(|why| why.reason)?;
    assert_eq!(unconstrained, expected);
    Ok(())
}

#[test]
fn colliding_unique_field_excludes_cross_pairs_only() -> Result<(), String> {
    let first = row([
        ("email", Cell::Text("same@example.com".into())),
        ("rank", Cell::Int(1)),
    ]);
    let duplicate = row([
        ("email", Cell::Text("same@example.com".into())),
        ("rank", Cell::Int(2)),
    ]);
    let distinct = row([
        ("email", Cell::Text("other@example.com".into())),
        ("rank", Cell::Int(3)),
    ]);
    let rows = [first.clone(), duplicate.clone(), distinct.clone()];
    let unique = keys(&[&["email"]]);

    let out =
        candidates(&LINKS, &rows, &unique, &mut TurnFuel::new(1_000)).map_err(|why| why.reason)?;

    assert_eq!(
        out,
        vec![
            combined(&first, &first),
            combined(&distinct, &distinct),
            combined(&distinct, &first),
            combined(&first, &distinct),
            combined(&duplicate, &duplicate),
            combined(&duplicate, &distinct),
            combined(&distinct, &duplicate),
        ]
    );
    assert!(!out.contains(&combined(&first, &duplicate)));
    assert!(!out.contains(&combined(&duplicate, &first)));
    Ok(())
}

#[test]
fn missing_unique_field_excludes_cross_pairs() -> Result<(), String> {
    let present = row([("code", Cell::Text("k1".into())), ("rank", Cell::Int(1))]);
    let missing_one = row([("rank", Cell::Int(2))]);
    let missing_two = row([("rank", Cell::Int(3))]);
    let rows = [present.clone(), missing_one.clone(), missing_two.clone()];
    let unique = keys(&[&["code"]]);

    let out =
        candidates(&LINKS, &rows, &unique, &mut TurnFuel::new(1_000)).map_err(|why| why.reason)?;

    assert_eq!(
        out,
        vec![
            combined(&present, &present),
            combined(&missing_two, &missing_two),
            combined(&missing_one, &missing_one),
        ]
    );
    assert!(!out.contains(&combined(&present, &missing_one)));
    assert!(!out.contains(&combined(&missing_one, &present)));
    assert!(!out.contains(&combined(&missing_one, &missing_two)));
    assert!(!out.contains(&combined(&missing_two, &missing_one)));
    Ok(())
}

#[test]
fn multi_column_keys_handle_partial_collisions_and_multiple_constraints() -> Result<(), String> {
    let base = row([
        ("tenant", Cell::Text("t1".into())),
        ("code", Cell::Text("c1".into())),
        ("rank", Cell::Int(1)),
    ]);
    let full_collision = row([
        ("tenant", Cell::Text("t1".into())),
        ("code", Cell::Text("c1".into())),
        ("rank", Cell::Int(2)),
    ]);
    let diff_code = row([
        ("tenant", Cell::Text("t1".into())),
        ("code", Cell::Text("c2".into())),
        ("rank", Cell::Int(3)),
    ]);
    let missing_code_same_tenant =
        row([("tenant", Cell::Text("t1".into())), ("rank", Cell::Int(4))]);
    let missing_code_diff_tenant =
        row([("tenant", Cell::Text("t2".into())), ("rank", Cell::Int(5))]);
    let composite = keys(&[&["tenant", "code"]]);
    let composite_rows = [
        base.clone(),
        full_collision.clone(),
        diff_code.clone(),
        missing_code_same_tenant.clone(),
        missing_code_diff_tenant.clone(),
    ];

    let out = candidates(
        &LINKS,
        &composite_rows,
        &composite,
        &mut TurnFuel::new(10_000),
    )
    .map_err(|why| why.reason)?;

    assert_eq!(out.len(), 17);
    assert!(out.contains(&combined(&base, &diff_code)));
    assert!(out.contains(&combined(&diff_code, &base)));
    assert!(out.contains(&combined(&base, &missing_code_diff_tenant)));
    assert!(out.contains(&combined(&missing_code_diff_tenant, &base)));
    assert!(!out.contains(&combined(&base, &full_collision)));
    assert!(!out.contains(&combined(&full_collision, &base)));
    assert!(!out.contains(&combined(&base, &missing_code_same_tenant)));
    assert!(!out.contains(&combined(&missing_code_same_tenant, &base)));
    assert!(!out.contains(&combined(&diff_code, &missing_code_same_tenant)));

    let anchor = row([
        ("tenant", Cell::Text("t1".into())),
        ("code", Cell::Text("c1".into())),
        ("email", Cell::Text("shared@example.com".into())),
    ]);
    let same_email = row([
        ("tenant", Cell::Text("t1".into())),
        ("code", Cell::Text("c2".into())),
        ("email", Cell::Text("shared@example.com".into())),
    ]);
    let distinct_both = row([
        ("tenant", Cell::Text("t1".into())),
        ("code", Cell::Text("c2".into())),
        ("email", Cell::Text("other@example.com".into())),
    ]);
    let multi_keys = keys(&[&["tenant", "code"], &["email"]]);
    let multi_rows = [anchor.clone(), same_email.clone(), distinct_both.clone()];

    let multi_out = candidates(&LINKS, &multi_rows, &multi_keys, &mut TurnFuel::new(10_000))
        .map_err(|why| why.reason)?;

    assert_eq!(
        multi_out,
        vec![
            combined(&anchor, &anchor),
            combined(&distinct_both, &distinct_both),
            combined(&distinct_both, &anchor),
            combined(&anchor, &distinct_both),
            combined(&same_email, &same_email),
        ]
    );
    assert!(!multi_out.contains(&combined(&anchor, &same_email)));
    assert!(!multi_out.contains(&combined(&same_email, &distinct_both)));
    Ok(())
}

#[test]
fn same_physical_row_binds_both_aliases() -> Result<(), String> {
    let only = row([("code", Cell::Text("solo".into())), ("count", Cell::Int(7))]);
    let unique = keys(&[&["code"], &["absent"]]);

    let out = candidates(
        &LINKS,
        std::slice::from_ref(&only),
        &unique,
        &mut TurnFuel::new(1_000),
    )
    .map_err(|why| why.reason)?;

    assert_eq!(out, vec![combined(&only, &only)]);
    let [pair] = out.as_slice() else {
        return Err("expected one self-paired candidate".into());
    };
    assert_eq!(pair.len(), 4);
    assert_eq!(
        pair.get(&peer_key("left", "code")),
        Some(&Cell::Text("solo".into()))
    );
    assert_eq!(
        pair.get(&peer_key("right", "code")),
        Some(&Cell::Text("solo".into()))
    );
    assert_eq!(pair.get(&peer_key("left", "count")), Some(&Cell::Int(7)));
    assert_eq!(pair.get(&peer_key("right", "count")), Some(&Cell::Int(7)));
    Ok(())
}

#[test]
fn caps_at_sixty_four_with_deterministic_bounds() -> Result<(), String> {
    assert_eq!(MAX_ROWS, 64);
    let rows = numbered_rows(20)?;
    let unique = keys(&[&["id"]]);

    let mut first_fuel = TurnFuel::new(100_000);
    let first_run =
        candidates(&LINKS, &rows, &unique, &mut first_fuel).map_err(|why| why.reason)?;
    let mut second_fuel = TurnFuel::new(100_000);
    let second_run =
        candidates(&LINKS, &rows, &unique, &mut second_fuel).map_err(|why| why.reason)?;

    assert_eq!(first_run.len(), MAX_ROWS);
    assert_eq!(first_run, second_run);
    assert_eq!(first_fuel.spent(), second_fuel.spent());

    let lowest = rows.first().ok_or("missing first sample")?;
    let highest = rows.last().ok_or("missing last sample")?;
    let [low_self, high_self, high_low, low_high, ..] = first_run.as_slice() else {
        return Err("expected at least four candidates".into());
    };
    assert_eq!(low_self, &combined(lowest, lowest));
    assert_eq!(high_self, &combined(highest, highest));
    assert_eq!(high_low, &combined(highest, lowest));
    assert_eq!(low_high, &combined(lowest, highest));

    let left_id = peer_key("left", "id");
    let right_id = peer_key("right", "id");
    for entry in &first_run {
        for slot in [&left_id, &right_id] {
            let Some(Cell::Int(id)) = entry.get(slot) else {
                return Err("missing id cell in candidate".into());
            };
            assert!((0..=3).contains(id) || (16..=19).contains(id));
        }
    }

    let odd_cap_rows: Vec<Row> = (0_i64..9)
        .map(|rank| {
            let code = if rank == 8 { 0 } else { rank };
            row([("code", Cell::Int(code)), ("rank", Cell::Int(rank))])
        })
        .collect();
    let odd_out = candidates(
        &LINKS,
        &odd_cap_rows,
        &keys(&[&["code"]]),
        &mut TurnFuel::new(100_000),
    )
    .map_err(|why| why.reason)?;
    let first_row = odd_cap_rows.first().ok_or("missing row zero")?;
    let middle_row = odd_cap_rows.get(4).ok_or("missing middle row")?;
    let last_row = odd_cap_rows.last().ok_or("missing row eight")?;
    assert_eq!(odd_out.len(), MAX_ROWS);
    assert!(odd_out.contains(&combined(middle_row, middle_row)));
    assert!(odd_out.contains(&combined(middle_row, first_row)));
    assert!(!odd_out.contains(&combined(first_row, middle_row)));
    assert!(!odd_out.contains(&combined(first_row, last_row)));
    Ok(())
}

#[test]
fn enforces_parent_sample_count_bounds() -> Result<(), String> {
    let mut empty_fuel = TurnFuel::new(0);
    let empty_err = candidates(&LINKS, &[], &[], &mut empty_fuel)
        .err()
        .ok_or("empty parent samples unexpectedly succeeded")?;
    assert_eq!(empty_err.reason, "unsupported number of parent samples");
    assert_eq!(empty_fuel.spent(), 0);

    let oversized = numbered_rows(MAX_ROWS.saturating_add(1))?;
    let mut oversized_fuel = TurnFuel::new(100_000);
    let oversized_err = candidates(&LINKS, &oversized, &[], &mut oversized_fuel)
        .err()
        .ok_or("oversized parent samples unexpectedly succeeded")?;
    assert_eq!(oversized_err.reason, "unsupported number of parent samples");
    assert_eq!(oversized_fuel.spent(), 0);

    let max_input = numbered_rows(MAX_ROWS)?;
    let out = candidates(&LINKS, &max_input, &[], &mut TurnFuel::new(100_000))
        .map_err(|why| why.reason)?;
    assert_eq!(out.len(), MAX_ROWS);
    let lowest = max_input.first().ok_or("missing first sample")?;
    let highest = max_input.last().ok_or("missing last sample")?;
    let [low_self, high_self, high_low, low_high, ..] = out.as_slice() else {
        return Err("expected at least four candidates".into());
    };
    assert_eq!(low_self, &combined(lowest, lowest));
    assert_eq!(high_self, &combined(highest, highest));
    assert_eq!(high_low, &combined(highest, lowest));
    assert_eq!(low_high, &combined(lowest, highest));
    Ok(())
}

#[test]
fn insufficient_fuel_fails_with_budget_error() -> Result<(), String> {
    let alpha = row([("id", Cell::Int(1)), ("tag", Cell::Text("a".into()))]);
    let beta = row([("id", Cell::Int(2)), ("tag", Cell::Text("b".into()))]);
    let colliding = row([("id", Cell::Int(1)), ("tag", Cell::Text("b".into()))]);
    let unique = keys(&[&["id"]]);
    let compatible_rows = [alpha.clone(), beta];
    let colliding_rows = [alpha, colliding];

    let zero_err = candidates(&LINKS, &compatible_rows, &unique, &mut TurnFuel::new(0))
        .err()
        .ok_or("zero fuel unexpectedly succeeded")?;
    assert_eq!(zero_err.reason, FUEL_ERROR);

    let short_err = candidates(&LINKS, &compatible_rows, &unique, &mut TurnFuel::new(17))
        .err()
        .ok_or("insufficient fuel unexpectedly succeeded")?;
    assert_eq!(short_err.reason, FUEL_ERROR);

    let mut exact_fuel = TurnFuel::new(18);
    let exact_out =
        candidates(&LINKS, &compatible_rows, &unique, &mut exact_fuel).map_err(|why| why.reason)?;
    assert_eq!(exact_out.len(), 4);
    assert_eq!(exact_fuel.spent(), 18);
    assert_eq!(exact_fuel.remaining(), 0);

    let colliding_short_err = candidates(&LINKS, &colliding_rows, &unique, &mut TurnFuel::new(17))
        .err()
        .ok_or("colliding pair skipped fuel accounting")?;
    assert_eq!(colliding_short_err.reason, FUEL_ERROR);

    let mut colliding_exact_fuel = TurnFuel::new(18);
    let colliding_out = candidates(&LINKS, &colliding_rows, &unique, &mut colliding_exact_fuel)
        .map_err(|why| why.reason)?;
    assert_eq!(colliding_out.len(), 2);
    assert_eq!(colliding_exact_fuel.spent(), 18);
    assert_eq!(colliding_exact_fuel.remaining(), 0);
    Ok(())
}
