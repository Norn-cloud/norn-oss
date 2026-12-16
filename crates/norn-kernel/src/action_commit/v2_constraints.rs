#![doc = " `unique` and `noOverlap` of a v2 action: the action's own, and every"]
#![doc = " entity `noOverlap` law of a written row's type. A row's post-state may not"]
#![doc = " repeat another row's key, nor overlap another row's half-open"]
#![doc = " `[start, end)` within its partition, whether that row is live (read at its"]
#![doc = " pending post-state when the commit writes it too) or written by the same"]
#![doc = " commit. The rows read are predicate reads the commit re-checks, and a"]
#![doc = " refusal names only the caller's own row."]

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

use norn_core::{Date, Dec, Value};
use norn_ir::{RefusalReason, RuntimeValue};

use crate::cell_host::{CellHost, FactKey, JsonObject};
use crate::predicate_read::{MAX_PREDICATE_MEMBERS, PredicateQuery, PredicateReadExpectation};
use crate::refusal::{Refusal, RefusalCategory};

use super::super::rules::{V2NoOverlap, V2Policy};
use super::super::{Bound, Refused, invalid, unwired};
use super::{Clauses, MAX_PREDICATE_BYTES, binding};
use norn_core::persisted::parse_instant_nanos;

type Changes<'a> = (&'a BTreeMap<FactKey, JsonObject>, &'a BTreeSet<FactKey>);

impl Clauses {
    #[doc = " Check `unique` and `noOverlap` (the action's own, and every entity"]
    #[doc = " `noOverlap` law of the type of a written bound or `owned` row) against"]
    #[doc = " the other rows of each row's type: live ones (excluding rows deleted in"]
    #[doc = " the same commit), at their post-state when this commit writes them too,"]
    #[doc = " and the rows of that type it writes. Returns the predicate reads the"]
    #[doc = " commit re-checks."]
    pub(in super::super) fn check_constraints<H: CellHost + ?Sized>(
        &self,
        host: &H,
        policy: &V2Policy,
        (bound, owned): (&[Bound], &[Bound]),
        changes: Changes<'_>,
    ) -> Result<Vec<PredicateReadExpectation>, Refused<H::Error>> {
        let (pending, _) = changes;
        let mut reads: Vec<PredicateReadExpectation> = Vec::new();
        for decl in &self.unique {
            let row = binding(bound, &decl.binding)?;
            let values = post(row, pending);
            let Some(filter) = filter(&values, &decl.fields) else {
                continue;
            };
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
            no_overlap(host, policy, (row, &law, code), changes, &mut reads)?;
        }
        Ok(reads)
    }
}

#[doc = " Equality terms over `fields`; `None` when one is absent or null."]
fn filter(values: &JsonObject, fields: &[String]) -> Option<JsonObject> {
    fields
        .iter()
        .map(|field| {
            let value = values.get(field).filter(|value| !value.is_null())?;
            Some((field.clone(), value.clone()))
        })
        .collect()
}

#[doc = " The post-state of `row`: its pending write, else its stored values."]
fn post(row: &Bound, pending: &BTreeMap<FactKey, JsonObject>) -> JsonObject {
    pending
        .get(&row.key)
        .or(row.state.values.as_ref())
        .cloned()
        .unwrap_or_default()
}

#[doc = " The post-state of every other row of `row`'s type matching `filter`: the"]
#[doc = " live ones the host reads (at their pending write when this commit writes"]
#[doc = " them too) and the ones this commit writes. Records the read for the"]
#[doc = " commit to re-check."]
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

#[doc = " Refuse when `row`'s post-state interval overlaps another row's in its"]
#[doc = " partition. A partition through a link is not one this host can read."]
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

#[doc = " `[start, end)` of a row; an absent or null end is open."]
pub(super) fn interval<'v>(values: &'v JsonObject, start: &str, end: &str) -> Option<Interval<'v>> {
    let start = values.get(start).filter(|value| !value.is_null())?;
    Some((start, values.get(end).filter(|value| !value.is_null())))
}

#[doc = " Whether two half-open intervals share a point; incomparable edges overlap."]
pub(super) fn overlaps(a: Interval<'_>, b: Interval<'_>) -> bool {
    let ends_before = |end: Option<&RuntimeValue>, start: &RuntimeValue| {
        end.is_some_and(|end| matches!(order(end, start), Some(Ordering::Less | Ordering::Equal)))
    };
    !ends_before(a.1, b.0) && !ends_before(b.1, a.0)
}

#[doc = " The order of two interval edges: numbers and decimal text by value, ISO"]
#[doc = " dates as dates, RFC 3339 instants as instants, other text lexically;"]
#[doc = " `None` across kinds."]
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

#[doc = " A constraint refusal about the caller's own row `subject`, carrying only"]
#[doc = " its own constrained values."]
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
            .collect(),
        pin: None,
    });
    super::super::ActionRefusal::V2Domain {
        category,
        refusal: Box::new(refusal),
    }
}
