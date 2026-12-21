use std::collections::BTreeSet;

use norn_core::{TurnFuel, Value as Cell};

use super::{Analysis, FUEL_ERROR, Link, MAX_ROWS, Row, combine, extend, options, peer_key};

const PARTY: &str = "demo.Party";
const ROLES: [&str; 3] = ["buyer", "observer", "seller"];

fn record(code: i64, revision: i64) -> Row {
    Row::from([
        ("code".to_owned(), Cell::Int(code)),
        ("revision".to_owned(), Cell::Int(revision)),
    ])
}

fn product(groups: &[Vec<Row>], keys: &[Vec<String>], fuel: &mut TurnFuel) -> Analysis<Vec<Row>> {
    let mut prefixes = vec![Vec::new()];
    for name in ROLES {
        let choices = options(
            Link {
                name,
                target: PARTY,
            },
            groups,
        )?;
        prefixes = extend(&prefixes, &choices, keys, fuel)?;
    }
    Ok(prefixes.into_iter().map(combine).collect())
}

fn revisions(row: &Row) -> Result<Vec<i64>, String> {
    ROLES
        .iter()
        .map(|name| {
            let Some(Cell::Int(value)) = row.get(&peer_key(name, "revision")) else {
                return Err(format!("missing {name}"));
            };
            Ok(*value)
        })
        .collect()
}

#[test]
fn three_roles_keep_every_parent_context_intact() -> Result<(), String> {
    let groups = [vec![record(1, 1), record(2, 2)], vec![record(3, 3)]];
    let rows = product(&groups, &[], &mut TurnFuel::new(100_000)).map_err(|why| why.reason)?;
    let actual = rows
        .iter()
        .map(revisions)
        .collect::<Result<BTreeSet<_>, _>>()?;
    let mut expected = BTreeSet::from([vec![3, 3, 3]]);
    for first in 1..=2 {
        for second in 1..=2 {
            for third in 1..=2 {
                expected.insert(vec![first, second, third]);
            }
        }
    }
    assert_eq!(rows.len(), expected.len());
    assert_eq!(actual, expected);
    Ok(())
}

#[test]
fn non_adjacent_roles_cannot_splice_two_versions_of_a_unique_record() -> Result<(), String> {
    let groups = [vec![record(1, 10), record(2, 20), record(1, 30)]];
    let rows = product(
        &groups,
        &[vec!["code".to_owned()]],
        &mut TurnFuel::new(100_000),
    )
    .map_err(|why| why.reason)?;
    let values = rows
        .iter()
        .map(revisions)
        .collect::<Result<BTreeSet<_>, _>>()?;
    assert_eq!(values.len(), 15);
    assert!(values.contains(&vec![10, 20, 10]));
    assert!(values.contains(&vec![30, 20, 30]));
    assert!(
        values
            .iter()
            .all(|tuple| !tuple.contains(&10) || !tuple.contains(&30))
    );
    let fixed =
        product(&groups, &[vec![]], &mut TurnFuel::new(100_000)).map_err(|why| why.reason)?;
    assert_eq!(fixed.len(), 3);
    for row in fixed {
        let values = revisions(&row)?;
        assert!(values.iter().all(|value| Some(value) == values.first()));
    }
    Ok(())
}

#[test]
fn different_types_have_separate_histories_even_when_keys_match() -> Result<(), String> {
    let groups = [vec![record(1, 1)], vec![record(1, 2)]];
    let mut fuel = TurnFuel::new(100_000);
    let mut prefixes = vec![Vec::new()];
    for (name, target) in ROLES.into_iter().zip([PARTY, "demo.Other", PARTY]) {
        let choices = options(Link { name, target }, &groups).map_err(|why| why.reason)?;
        prefixes = extend(&prefixes, &choices, &[vec!["code".to_owned()]], &mut fuel)
            .map_err(|why| why.reason)?;
    }
    let values = prefixes
        .into_iter()
        .map(|p| revisions(&combine(p)))
        .collect::<Result<BTreeSet<_>, _>>()?;
    assert_eq!(
        values,
        BTreeSet::from([vec![1, 1, 1], vec![1, 2, 1], vec![2, 1, 2], vec![2, 2, 2]])
    );
    Ok(())
}

#[test]
fn full_parent_sets_keep_diagonals_and_alternating_witnesses() -> Result<(), String> {
    let groups = [(1..=64).map(|id| record(id, id)).collect::<Vec<_>>()];
    let rows = product(&groups, &[], &mut TurnFuel::new(100_000)).map_err(|why| why.reason)?;
    let actual = rows
        .iter()
        .map(revisions)
        .collect::<Result<BTreeSet<_>, _>>()?;
    assert_eq!(actual.len(), MAX_ROWS);
    for first in [1, 64] {
        for second in [1, 64] {
            for third in [1, 64] {
                assert!(actual.contains(&vec![first, second, third]));
            }
        }
    }
    let fixed =
        product(&groups, &[Vec::new()], &mut TurnFuel::new(10_000)).map_err(|why| why.reason)?;
    assert_eq!(fixed.len(), MAX_ROWS);
    for row in fixed {
        let values = revisions(&row)?;
        assert!(
            values
                .windows(2)
                .all(|pair| matches!(pair, [left, right] if left == right))
        );
    }
    Ok(())
}

#[test]
fn role_search_is_bounded_and_unfinished_search_cannot_publish_partial_rows() -> Result<(), String>
{
    let groups = [(1..=8).map(|id| record(id, id)).collect::<Vec<_>>()];
    let mut fuel = TurnFuel::new(100_000);
    let rows = product(&groups, &[], &mut fuel).map_err(|why| why.reason)?;
    assert_eq!(rows.len(), MAX_ROWS);
    let cost = 100_000u64.saturating_sub(fuel.remaining());
    let short = product(&groups, &[], &mut TurnFuel::new(cost.saturating_sub(1)));
    assert_eq!(short.err().ok_or("unmetered search")?.reason, FUEL_ERROR);
    let exact = product(&groups, &[], &mut TurnFuel::new(cost)).map_err(|why| why.reason)?;
    assert_eq!(rows, exact);
    let over = [vec![record(0, 0); MAX_ROWS], vec![record(1, 1)]];
    for invalid in [over.as_slice(), &[Vec::new()], &[]] {
        assert!(product(invalid, &[], &mut fuel).is_err());
    }
    Ok(())
}
