use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

use norn_core::{Date, Dec, Value};
use norn_ir::Keyed as _;
use norn_ir::{RefusalReason, RuntimeValue};

use crate::cell_host::{CellHost, FactKey, JsonObject};
use crate::decision_commit::TypeCatalog;
use crate::predicate_read::{MAX_PREDICATE_MEMBERS, PredicateQuery, PredicateReadExpectation};
use crate::refusal::{Refusal, RefusalCategory};

use super::super::rules::{V2NoOverlap, V2Policy};
use super::super::{Bound, Refused, invalid, unwired};
use super::{Clauses, MAX_PREDICATE_BYTES, binding};
use norn_core::persisted::parse_instant_nanos;

type Changes<'a> = (&'a BTreeMap<FactKey, JsonObject>, &'a BTreeSet<FactKey>);

impl Clauses {
    pub(in super::super) const fn compares_records(&self) -> bool {
        !self.unique.is_empty() || !self.no_overlap.is_empty()
    }

    pub(in super::super) fn check_constraints<H: CellHost + ?Sized>(
        &self,
        host: &H,
        (catalog, policy): (&TypeCatalog<'_>, &V2Policy),
        (bound, owned): (&[Bound], &[Bound]),
        changes: Changes<'_>,
    ) -> Result<Vec<PredicateReadExpectation>, Refused<H::Error>> {
        let (pending, _) = changes;
        let mut reads: Vec<PredicateReadExpectation> = Vec::new();
        for decl in &self.unique {
            let row = binding(bound, &decl.binding)?;
            settle(row, &decl.fields);
            let values = post(row, pending);
            let Some(filter) = filter(&values, &decl.fields) else {
                continue;
            };
            for held in family(catalog, (bound, owned), row) {
                settle(held, &decl.fields);
            }
            if !others(host, row, changes, filter, &mut reads)?.is_empty() {
                let code = decl.refusal.as_deref().unwrap_or("v2.unique");
                return Err(conflict(code, &row.key, &values, &decl.fields));
            }
        }
        let own = self.no_overlap.iter().map(|decl| {
            let law = V2NoOverlap {
                id: decl.binding.clone(),
                partition_by: decl.partition.clone(),
                start: decl.start.clone(),
                end: decl.end.clone(),
            };
            binding(bound, &decl.binding).map(|row| (row, law, decl.refusal.as_deref()))
        });
        let declared = bound
            .iter()
            .chain(owned)
            .filter(|row| pending.contains_key(&row.key))
            .flat_map(|row| {
                policy
                    .no_overlap
                    .get(&row.key.object_type)
                    .into_iter()
                    .flatten()
                    .map(move |law| Ok((row, law.clone(), None)))
            });
        for checked in own.chain(declared) {
            let (row, law, refusal) = checked?;
            let code = refusal.unwrap_or("v2.no_overlap");
            let own = filter(&post(row, pending), &law.partition_by);
            settle(row, [&law.start, &law.end]);
            settle(row, &law.partition_by);
            let peers = own.is_some().then(|| family(catalog, (bound, owned), row));
            for held in peers.into_iter().flatten() {
                settle(held, &law.partition_by);
                if filter(&post(held, pending), &law.partition_by) == own {
                    settle(held, [&law.start, &law.end]);
                }
            }
            no_overlap(host, policy, (row, &law, code), changes, &mut reads)?;
        }
        Ok(reads)
    }
}

fn family<'r>(
    catalog: &TypeCatalog<'_>,
    (bound, owned): (&'r [Bound], &'r [Bound]),
    row: &Bound,
) -> Vec<&'r Bound> {
    let family = catalog.storage_family(&row.key.object_type);
    let rows = bound.iter().chain(owned);
    rows.filter(|held| family.contains(&held.key.object_type))
        .collect()
}

fn settle<'f>(row: &Bound, fields: impl IntoIterator<Item = &'f String>) {
    for field in fields {
        row.state.settles(field);
    }
}

fn filter(values: &JsonObject, fields: &[String]) -> Option<JsonObject> {
    fields
        .iter()
        .map(|field| {
            let value = values.get(field).filter(|value| !value.is_null())?;
            Some((field.clone(), value.clone()))
        })
        .all_keyed()
}

fn post(row: &Bound, pending: &BTreeMap<FactKey, JsonObject>) -> JsonObject {
    pending
        .get(&row.key)
        .or_else(|| row.state.carried())
        .cloned()
        .unwrap_or_default()
}

fn others<H: CellHost + ?Sized>(
    host: &H,
    row: &Bound,
    changes: Changes<'_>,
    filter: JsonObject,
    reads: &mut Vec<PredicateReadExpectation>,
) -> Result<Vec<JsonObject>, Refused<H::Error>> {
    let (pending, deleted) = changes;
    let predicate = PredicateQuery {
        object_type: row.key.object_type.clone(),
        filter,
        window: None,
    };
    let objects = host
        .read_predicate(&predicate, MAX_PREDICATE_MEMBERS, MAX_PREDICATE_BYTES)
        .map_err(super::super::super::host_failure)?
        .filter(|objects| objects.len() <= MAX_PREDICATE_MEMBERS)
        .ok_or_else(|| unwired("the host cannot read the constrained rows"))?;
    if !reads.iter().any(|read| read.predicate == predicate) {
        reads.push(PredicateReadExpectation {
            predicate: predicate.clone(),
            members: objects
                .iter()
                .map(crate::predicate_read::PredicateObject::member)
                .collect(),
        });
    }
    let mut found: Vec<JsonObject> = objects
        .into_iter()
        .filter(|object| object.key.key != row.key.key)
        .filter(|object| !pending.contains_key(&object.key))
        .filter(|object| deleted.get(&object.key).is_none())
        .map(|object| object.values)
        .collect();
    found.extend(
        pending
            .iter()
            .filter(|&(key, values)| {
                key.object_type == row.key.object_type
                    && *key != row.key
                    && predicate
                        .filter
                        .iter()
                        .all(|(field, want)| values.get(field) == Some(want))
            })
            .map(|(_, values)| values.clone()),
    );
    Ok(found)
}

fn no_overlap<H: CellHost + ?Sized>(
    host: &H,
    policy: &V2Policy,
    (row, law, code): (&Bound, &V2NoOverlap, &str),
    changes: Changes<'_>,
    reads: &mut Vec<PredicateReadExpectation>,
) -> Result<(), Refused<H::Error>> {
    let (pending, _) = changes;
    let linked = |field: &String| {
        policy
            .links
            .contains_key(&(row.key.object_type.clone(), field.clone()))
    };
    if law.partition_by.iter().any(linked) {
        return Err(unwired(&format!(
            "{} partitions by a link this host does not read",
            law.id
        )));
    }
    let values = post(row, pending);
    let own = interval(&values, &law.start, &law.end).ok_or_else(|| invalid(&law.start))?;
    if own
        .1
        .is_some_and(|end| order(own.0, end) != Some(Ordering::Less))
    {
        return Err(invalid(&law.end));
    }
    let Some(filter) = filter(&values, &law.partition_by) else {
        return Ok(());
    };
    for other in others(host, row, changes, filter, reads)? {
        let theirs = interval(&other, &law.start, &law.end);
        if theirs.is_none_or(|theirs| overlaps(own, theirs)) {
            return Err(conflict(code, &row.key, &values, &law.partition_by));
        }
    }
    Ok(())
}

type Interval<'v> = (&'v RuntimeValue, Option<&'v RuntimeValue>);

pub(super) fn interval<'v>(values: &'v JsonObject, start: &str, end: &str) -> Option<Interval<'v>> {
    let start = values.get(start).filter(|value| !value.is_null())?;
    Some((start, values.get(end).filter(|value| !value.is_null())))
}

enum Endpoint<'v> {
    Finite(&'v RuntimeValue),
    Unbounded,
}

fn compare_endpoint(left: &Endpoint<'_>, right: &Endpoint<'_>) -> Option<Ordering> {
    match (left, right) {
        (Endpoint::Finite(a), Endpoint::Finite(b)) => order(a, b),
        (Endpoint::Finite(_), Endpoint::Unbounded) => Some(Ordering::Less),
        (Endpoint::Unbounded, Endpoint::Finite(_)) => Some(Ordering::Greater),
        (Endpoint::Unbounded, Endpoint::Unbounded) => Some(Ordering::Equal),
    }
}

pub(super) fn overlaps(a: Interval<'_>, b: Interval<'_>) -> bool {
    let a_start = Endpoint::Finite(a.0);
    let a_end = a.1.map_or(Endpoint::Unbounded, Endpoint::Finite);
    let b_start = Endpoint::Finite(b.0);
    let b_end = b.1.map_or(Endpoint::Unbounded, Endpoint::Finite);
    if let Some(relation) =
        norn_expr::temporal::allen_relation_by(&a_start, &a_end, &b_start, &b_end, compare_endpoint)
    {
        return relation.shares_instant();
    }
    let ends_before = |end: Option<&RuntimeValue>, start: &RuntimeValue| {
        end.is_some_and(|end| matches!(order(end, start), Some(Ordering::Less | Ordering::Equal)))
    };
    !ends_before(a.1, b.0) && !ends_before(b.1, a.0)
}

pub(super) fn order(a: &RuntimeValue, b: &RuntimeValue) -> Option<Ordering> {
    let typed = |value: &RuntimeValue| match value {
        RuntimeValue::Number(number) => Dec::parse(&number.to_string()).map(Value::Dec),
        RuntimeValue::String(text) => Date::parse(text)
            .map(Value::Date)
            .or_else(|| parse_instant_nanos(text).map(Value::Instant))
            .or_else(|| Dec::parse(text).map(Value::Dec)),
        RuntimeValue::Null
        | RuntimeValue::Bool(_)
        | RuntimeValue::Array(_)
        | RuntimeValue::Object(_) => None,
    };
    let (left, right) = (typed(a), typed(b));
    if let (Some(left), Some(right)) = (&left, &right) {
        return left.compare(right);
    }
    if let (None, None, RuntimeValue::String(a), RuntimeValue::String(b)) = (&left, &right, a, b) {
        return Some(a.cmp(b));
    }
    None
}

fn conflict<X>(
    code: &str,
    subject: &FactKey,
    values: &JsonObject,
    fields: &[String],
) -> Refused<X> {
    let category = RefusalCategory::Conflict;
    let mut refusal = Refusal::new(code, category, format!("{code} refused the action"));
    refusal.reason = Some(RefusalReason {
        law: code.to_owned(),
        subject: format!("{}/{}", subject.object_type.as_str(), subject.key),
        values: fields
            .iter()
            .filter_map(|field| Some((field.clone(), values.get(field)?.clone())))
            .keyed(),
        pin: None,
    });
    super::super::ActionRefusal::V2Domain {
        category,
        refusal: Box::new(refusal),
    }
}

#[cfg(test)]
mod tests {
    use norn_ir::RuntimeValue;

    use super::overlaps;

    fn int(value: i64) -> RuntimeValue {
        RuntimeValue::Number(value.into())
    }

    #[test]
    fn overlaps_preserves_valid_inverted_and_incomparable_semantics() {
        let (n1, n2, n3, n5, n6, n10, n20) =
            (int(1), int(2), int(3), int(5), int(6), int(10), int(20));
        let bad = RuntimeValue::Bool(true);
        assert!(overlaps((&n1, Some(&n6)), (&n5, Some(&n10))));
        assert!(!overlaps((&n1, Some(&n5)), (&n5, Some(&n10))));
        assert!(!overlaps((&n1, Some(&n3)), (&n5, Some(&n10))));
        assert!(overlaps((&n1, None), (&n5, Some(&n10))));
        assert!(!overlaps((&n10, None), (&n1, Some(&n5))));
        assert!(!overlaps((&n5, Some(&n3)), (&n10, Some(&n20))));
        assert!(!overlaps((&n5, Some(&n5)), (&n5, Some(&n10))));
        assert!(!overlaps((&n1, Some(&n2)), (&n10, Some(&bad))));
    }
}
