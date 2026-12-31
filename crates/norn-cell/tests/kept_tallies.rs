use std::collections::{BTreeMap, BTreeSet};

use norn_cell::disclosure::{CallerAuthority, PermittedTally};
use norn_cell::{HostStore, ObjectRecord, TallyPlan};
use norn_core::Dec;
use norn_core::bucket_sums::Totals;
use norn_ir::{RuntimeObject, RuntimeValue};

use super::kept_counts::{MEMO, Outcome, PAPER, SOURCE};
use crate::hegel_support::{TestCase, draw};

const AMOUNT_SCALE: u8 = 2;
const FILL_STEPS: usize = 64;
const ALWAYS_KEPT: usize = 2;

type Shown = (String, BTreeMap<String, Vec<String>>, BTreeSet<String>);
type Scanned = BTreeMap<Shown, BTreeMap<Option<String>, Totals>>;

fn plan(object_type: &str, keys: &[&str], sums: &[(&str, Option<u8>)]) -> TallyPlan {
    let keys = keys
        .iter()
        .map(|key| (*key).to_owned())
        .collect::<BTreeSet<_>>();
    let sums = sums
        .iter()
        .map(|(name, scale)| ((*name).to_owned(), *scale))
        .collect::<BTreeMap<_, _>>();
    TallyPlan {
        object_type: object_type.to_owned(),
        marked: keys.iter().chain(sums.keys()).cloned().collect(),
        keys,
        sums,
    }
}

pub(super) fn plans() -> Vec<TallyPlan> {
    let amount = ("amount", Some(AMOUNT_SCALE));
    vec![
        plan(PAPER, &["team"], &[amount, ("hours", None)]),
        plan(PAPER, &[], &[amount]),
        plan(MEMO, &["team", "hours"], &[amount]),
        plan(PAPER, &["code"], &[]),
        plan(PAPER, &["body"], &[("hours", None)]),
        plan(SOURCE, &["first"], &[]),
    ]
}

pub(super) fn fill_some(store: &HostStore, steps: usize) -> Outcome<()> {
    let definitions = store.read().active_definitions_identity()?;
    store.plan_tallies(definitions.as_ref(), plans())?;
    for _ in 0..steps {
        if !store.fill_next_tallies()? {
            break;
        }
    }
    Ok(())
}

pub(super) fn fill(store: &HostStore) -> Outcome<()> {
    fill_some(store, FILL_STEPS)?;
    assert!(!store.has_unfilled_tallies());
    Ok(())
}

fn amount(record: &ObjectRecord, property: &str, scale: Option<u8>) -> Outcome<Option<i128>> {
    let Some(value) = record
        .values
        .get(property)
        .filter(|value| **value != RuntimeValue::Null)
    else {
        return Ok(None);
    };
    let Some(scale) = scale else {
        return Ok(Some(i128::from(value.as_i64().ok_or("an integer")?)));
    };
    let value =
        Dec::parse(&value.as_decimal().ok_or("a decimal")?.to_string()).ok_or("a decimal")?;
    let factor = 10_i128.pow(u32::from(
        scale.checked_sub(value.scale()).ok_or("a scale")?,
    ));
    Ok(Some(value.mantissa().saturating_mul(factor)))
}

fn added(total: &mut Totals, more: Totals) {
    total.records = total.records.saturating_add(more.records);
    total.present = total.present.saturating_add(more.present);
    total.sum = total
        .sum
        .zip(more.sum)
        .and_then(|(left, right)| left.checked_add(right));
}

fn written(values: &RuntimeObject) -> Outcome<String> {
    Ok(serde_json::to_string(values)?)
}

const NOTHING: Totals = Totals {
    records: 0,
    present: 0,
    sum: Some(0),
};

fn scanned(
    store: &HostStore,
    (authority, reveals): (&CallerAuthority, &[String]),
    plan: &TallyPlan,
    reads: &impl Fn(&str, &str) -> (bool, bool),
) -> Outcome<Scanned> {
    let rows = store
        .read()
        .list_after(norn_cell::MAIN_WORLD, &plan.object_type, None, 1_000)?;
    let mut found = Scanned::new();
    for row in store.classified_for_read(authority, reveals, &rows.iter().collect::<Vec<_>>())? {
        let record = row.record;
        let Some(markings) = row.markings.filter(|_| {
            let (counts, values) = reads(&record.object_type, &record.scope);
            counts && values && !row.held
        }) else {
            continue;
        };
        let values = plan
            .keys
            .iter()
            .filter_map(|key| Some((key.clone(), record.values.get(key)?.clone())))
            .collect::<RuntimeObject>();
        let fields = markings
            .by_field()
            .iter()
            .filter(|(name, ids)| plan.marked.contains(*name) && !ids.is_empty())
            .map(|(name, ids)| (name.clone(), ids.clone()))
            .collect();
        let totals = found
            .entry((written(&values)?, fields, markings.deciding().clone()))
            .or_default();
        for (property, scale) in std::iter::once((None, None)).chain(
            plan.sums
                .iter()
                .map(|(name, scale)| (Some(name.clone()), *scale)),
        ) {
            let value = match &property {
                Some(name) => amount(record, name, scale)?,
                None => None,
            };
            let one = Totals {
                records: 1,
                present: u64::from(value.is_some()),
                sum: Some(value.unwrap_or_default()),
            };
            added(totals.entry(property).or_insert(NOTHING), one);
        }
    }
    Ok(found)
}

fn same_totals(tally: &PermittedTally, scanned: &Scanned) -> Outcome<()> {
    let mut rows = BTreeMap::<Shown, BTreeSet<usize>>::new();
    for (row, (values, markings)) in tally.rows().iter().enumerate() {
        let shown = (
            written(values)?,
            markings.by_field().clone(),
            markings.deciding().clone(),
        );
        assert!(rows.entry(shown).or_default().insert(row));
    }
    assert!(rows.keys().eq(scanned.keys()), "{rows:?} {scanned:?}");
    for every in [1, 2, 3] {
        let mut chosen = BTreeSet::new();
        let mut expected = BTreeMap::<Option<String>, Totals>::new();
        for (at, (shown, rows)) in rows.iter().enumerate() {
            for (property, total) in scanned.get(shown).into_iter().flatten() {
                assert_eq!(tally.total(property.as_deref(), rows), Some(*total));
                if at.is_multiple_of(every) {
                    added(expected.entry(property.clone()).or_insert(NOTHING), *total);
                }
            }
            if at.is_multiple_of(every) {
                chosen.extend(rows);
            }
        }
        for (property, total) in expected {
            assert_eq!(tally.total(property.as_deref(), &chosen), Some(total));
        }
    }
    let nowhere = BTreeSet::from([tally.rows().len()]);
    assert_eq!(tally.total(None, &BTreeSet::new()), Some(NOTHING));
    assert_eq!(tally.total(None, &nowhere), None);
    Ok(())
}

pub(super) fn same_as_full_scan(
    store: &HostStore,
    caller: (&CallerAuthority, &[String]),
) -> Outcome<()> {
    let filled = !store.wants_tally_plans()? && !store.has_unfilled_tallies();
    for (at, plan) in plans().into_iter().enumerate() {
        for (uncounted, withheld) in [(None, None), (Some(MEMO), None), (None, Some(PAPER))] {
            let reads = |name: &str, _: &str| (uncounted != Some(name), withheld != Some(name));
            let (authority, reveals) = caller;
            let Some(tally) = store.permitted_tally(authority, reveals, &plan, reads)? else {
                assert!(!filled || at >= ALWAYS_KEPT, "{plan:?} is not kept");
                continue;
            };
            let scanned = scanned(store, caller, &plan, &reads)?;
            same_totals(&tally, &scanned)?;
        }
    }
    Ok(())
}

pub(super) fn drawn_fill(store: &HostStore, tc: &TestCase) -> Outcome<()> {
    fill_some(store, draw(tc, 0..6_usize))
}
