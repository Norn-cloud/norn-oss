use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value as Json;

use crate::catalog::Catalog;
use crate::decimal::Dec;
use crate::eval::{Context, rule};
use crate::store::{Key, Rows, dimension, field, path};
use crate::value::{Ty, Value};
use crate::{Result, ensure};

/// Signed opening contra account keyed by book then unit, fixed at genesis.
pub(crate) type Offsets = BTreeMap<String, BTreeMap<String, String>>;

pub(crate) fn check(
    c: &Catalog,
    rows: &Rows,
    offsets: &Offsets,
    today: Option<i32>,
    fuel: &mut u64,
) -> Result<()> {
    for (name, instances) in rows {
        let obj = c.object(name)?;
        let mut unique = vec![BTreeSet::new(); obj.unique.len()];
        for (id, row) in instances {
            let key = Key::from(name, id)?;
            for k in row.values.keys() {
                field(obj, row, k)?;
            }
            for (prop, spec) in &obj.properties {
                ensure(
                    matches!(spec.ty, Ty::Option { .. }) || row.values.contains_key(prop),
                    "missing-property",
                )?;
            }
            for (link, target) in &row.links {
                let t = &obj
                    .links
                    .get(link)
                    .ok_or(crate::Fault::Code("link"))?
                    .target;
                Key::from(t, target)?.get(rows)?;
            }
            for (seen, props) in unique.iter_mut().zip(&obj.unique) {
                let tuple = props
                    .iter()
                    .map(|p| field(obj, row, p))
                    .collect::<Result<Vec<_>>>()?;
                ensure(seen.insert(tuple), "unique")?;
            }
            let reader =
                |p: &crate::ir::Path| path(c, rows, &key, &p.hops, &p.property, |_, _| Ok(()));
            let ctx = Context {
                input: &Json::Null,
                read: &reader,
                settings: &c.settings,
                today,
            };
            for law in obj
                .invariants
                .iter()
                .chain(c.laws.get(name).into_iter().flatten())
            {
                ensure(rule(law, &ctx, fuel)?.boolean()?, "invariant")?;
            }
        }
    }
    intervals(c, rows)?;
    conserve(c, rows, offsets)
}

fn check_ranges(ranges: &mut [(Value, Value)]) -> Result<()> {
    ranges.sort();
    ensure(!ranges.windows(2).any(|w| w[1].0 < w[0].1), "no-overlap")
}

fn intervals(c: &Catalog, rows: &Rows) -> Result<()> {
    for law in &c.intervals {
        let obj = c.object(&law.object_type)?;
        let mut partitions = BTreeMap::<Vec<Value>, Vec<(Value, Value)>>::new();
        for row in rows
            .get(&law.object_type)
            .into_iter()
            .flat_map(BTreeMap::values)
        {
            let key = law
                .partition_by
                .iter()
                .map(|p| dimension(obj, row, p))
                .collect::<Result<_>>()?;
            let (start, end) = (field(obj, row, &law.start)?, field(obj, row, &law.end)?);
            ensure(
                matches!(
                    (&start, &end),
                    (Value::Date(_), Value::Date(_)) | (Value::Instant(_), Value::Instant(_))
                ) && start < end,
                "interval",
            )?;
            partitions.entry(key).or_default().push((start, end));
        }
        for ranges in partitions.values_mut() {
            check_ranges(ranges)?;
        }
    }
    Ok(())
}

fn conserve(c: &Catalog, rows: &Rows, offsets: &Offsets) -> Result<()> {
    for (book, units) in offsets {
        let expected = c
            .ledgers
            .get(book)
            .ok_or(crate::Fault::Code("ledger"))?
            .unit
            .as_deref()
            .unwrap_or("");
        for u in units.keys() {
            ensure(u == expected, "ledger-unit")?;
        }
    }
    for ledger in c.ledgers.values() {
        let obj = c.object(&ledger.object_type)?;
        let zero = Dec::from(0);
        let unit = ledger.unit.as_deref().unwrap_or("");
        let mut sum = offsets
            .get(&ledger.id)
            .and_then(|u| u.get(unit))
            .map(|s| s.parse())
            .transpose()?
            .unwrap_or(zero);
        for row in rows.get(&obj.name).into_iter().flat_map(BTreeMap::values) {
            let balance = field(obj, row, &ledger.property)?.number()?;
            ensure(ledger.negative || balance >= zero, "negative-balance")?;
            sum = sum.arithmetic(balance, "add")?;
        }
        ensure(sum == zero, "unbalanced")?;
    }
    Ok(())
}
