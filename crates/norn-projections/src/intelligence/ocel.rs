//! OCEL 2.0 JSON export and process metrics from Action and Lifecycle evidence.

use std::collections::{BTreeMap, BTreeSet};

use jiff::Timestamp;
use serde::{Deserialize, Serialize};

use super::{
    IntelligenceError, ObjectRef, Receipt, Snapshot, count, identifier, invalid, receipt, sha256,
    unique,
};

/// One governed Lifecycle transition and all additional event-to-Object links.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct Transition {
    pub event_id: String,
    pub timestamp_ms: i64,
    /// Order of the event in the ledger, used to break timestamp ties.
    pub ledger_order: u64,
    pub activity: String,
    pub actor: String,
    pub object: ObjectRef,
    pub linked_objects: BTreeSet<ObjectRef>,
    pub from_state: String,
    pub to_state: String,
    pub receipt_sha256: String,
}

/// Exchangeable OCEL JSON log.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OcelLog {
    pub(super) event_types: Vec<OcelType>,
    pub(super) object_types: Vec<OcelType>,
    pub(super) objects: Vec<OcelObject>,
    pub(super) events: Vec<OcelEvent>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(super) struct OcelType {
    pub(super) name: String,
    pub(super) attributes: Vec<OcelAttributeType>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(super) struct OcelAttributeType {
    pub(super) name: &'static str,
    #[serde(rename = "type")]
    pub(super) value_type: &'static str,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(super) struct OcelObject {
    pub(super) id: String,
    #[serde(rename = "type")]
    pub(super) object_type: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(super) struct OcelEvent {
    pub(super) id: String,
    #[serde(rename = "type")]
    pub(super) activity: String,
    pub(super) time: String,
    pub(super) attributes: Vec<OcelAttribute>,
    pub(super) relationships: Vec<OcelRelationship>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(super) struct OcelAttribute {
    pub(super) name: &'static str,
    pub(super) value: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct OcelRelationship {
    pub(super) object_id: String,
    pub(super) qualifier: &'static str,
}

/// Object-type-specific direct-follows edge. Each adjacency in each Object trace contributes one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DirectFollow {
    pub object_type: String,
    pub from_activity: String,
    pub to_activity: String,
    pub count: usize,
}

/// Completed visits provide the empirical percentiles and Little's Law estimate.
/// Open visits are counted separately and excluded from those estimates.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct StateMetrics {
    pub object_type: String,
    pub state: String,
    pub completed_visits: usize,
    pub open_visits: usize,
    pub p50_ms: Option<u64>,
    pub p95_ms: Option<u64>,
    pub mean_sojourn_ms: Option<f64>,
    pub throughput_per_ms: f64,
    pub wip: f64,
    pub reentries: usize,
}

/// Standard log and computed process metrics.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ProcessMining {
    pub log: OcelLog,
    pub direct_follows: Vec<DirectFollow>,
    pub states: Vec<StateMetrics>,
}

#[derive(Default)]
struct Visits {
    completed: Vec<u64>,
    open: usize,
    reentries: usize,
}

const ATTRIBUTE_NAMES: [&str; 4] = ["actor", "fromState", "toState", "receiptSha256"];

impl OcelLog {
    /// Canonical OCEL 2.0 JSON, independently exchangeable from the analytics receipt.
    pub fn to_canonical_json_bytes(&self) -> Result<Vec<u8>, IntelligenceError> {
        norn_ir::canonical::canonical_json_of(self)
            .map_err(|error| IntelligenceError::Canonical(error.to_string()))
    }
}

/// Project transitions in the half-open observation window `[start_ms, end_ms)`.
/// The state before an Object's first event is left-censored and contributes no dwell time.
pub fn project(
    snapshot: &Snapshot,
    transitions: &[Transition],
    start_ms: i64,
    end_ms: i64,
) -> Result<Receipt<ProcessMining>, IntelligenceError> {
    if start_ms >= end_ms {
        return Err(invalid("empty process observation window"));
    }
    let ordered = ordered_transitions(transitions)?;

    let mut log = OcelLog {
        event_types: Vec::new(),
        object_types: Vec::new(),
        objects: Vec::new(),
        events: Vec::new(),
    };
    let mut traces = BTreeMap::<_, Vec<&Transition>>::new();
    let mut lifecycle = BTreeMap::<_, Vec<&Transition>>::new();
    let mut activities = BTreeSet::new();
    for &event in &ordered {
        if event.ledger_order > snapshot.sequence {
            return Err(invalid("transition beyond process snapshot"));
        }
        if !(start_ms..end_ms).contains(&event.timestamp_ms) {
            return Err(invalid("event outside process observation window"));
        }
        for id in [
            &event.activity,
            &event.actor,
            &event.from_state,
            &event.to_state,
        ] {
            identifier(id)?;
        }
        sha256(&event.receipt_sha256)?;
        event.object.validate()?;
        let mut relations = vec![relationship(&event.object, "primary")];
        traces.entry(&event.object).or_default().push(event);
        for object in &event.linked_objects {
            object.validate()?;
            if object != &event.object {
                relations.push(relationship(object, "linked"));
                traces.entry(object).or_default().push(event);
            }
        }
        lifecycle.entry(&event.object).or_default().push(event);
        activities.insert(&event.activity);
        log.events.push(export_event(event, relations)?);
    }

    log.event_types = activities
        .into_iter()
        .map(|activity| OcelType {
            name: activity.clone(),
            attributes: ATTRIBUTE_NAMES
                .into_iter()
                .map(|name| OcelAttributeType {
                    name,
                    value_type: "string",
                })
                .collect(),
        })
        .collect();
    let mut object_types = BTreeSet::new();
    let mut follows = BTreeMap::<_, usize>::new();
    for (object, trace) in traces {
        object_types.insert(&object.object_type);
        log.objects.push(OcelObject {
            id: object_key(object),
            object_type: object.object_type.clone(),
        });
        for (from, to) in trace.iter().zip(trace.iter().skip(1)) {
            let count = follows
                .entry((&object.object_type, &from.activity, &to.activity))
                .or_default();
            *count = count.saturating_add(1);
        }
    }
    log.object_types = object_types
        .into_iter()
        .map(|name| OcelType {
            name: name.clone(),
            attributes: Vec::new(),
        })
        .collect();
    let direct_follows = follows
        .into_iter()
        .map(|((object_type, from, to), count)| DirectFollow {
            object_type: object_type.clone(),
            from_activity: from.clone(),
            to_activity: to.clone(),
            count,
        })
        .collect();
    let states = state_metrics(lifecycle, end_ms.abs_diff(start_ms))?;
    receipt(
        b"norn.intelligence.ocel.v1\0",
        snapshot,
        &(start_ms, end_ms, ordered),
        ProcessMining {
            log,
            direct_follows,
            states,
        },
    )
}

fn ordered_transitions(transitions: &[Transition]) -> Result<Vec<&Transition>, IntelligenceError> {
    let mut ordered: Vec<_> = transitions.iter().collect();
    ordered.sort_by_key(|event| (event.timestamp_ms, event.ledger_order));
    let orders: BTreeSet<_> = ordered.iter().map(|event| event.ledger_order).collect();
    if orders.len() != ordered.len() {
        return Err(invalid("duplicate transition ledger order"));
    }
    unique(ordered.iter().map(|event| event.event_id.as_str()))?;

    Ok(ordered)
}

pub(super) fn object_key(object: &ObjectRef) -> String {
    format!(
        "{}:{}{}",
        object.object_type.len(),
        object.object_type,
        object.object_id
    )
}

fn relationship(object: &ObjectRef, qualifier: &'static str) -> OcelRelationship {
    OcelRelationship {
        object_id: object_key(object),
        qualifier,
    }
}

/// RFC 3339 OCEL time of a millisecond timestamp within the four-digit year range.
pub(super) fn ocel_time(timestamp_ms: i64) -> Result<String, IntelligenceError> {
    let time = Timestamp::from_millisecond(timestamp_ms)
        .map_err(|error| invalid(error.to_string()))?
        .to_string();
    if time.starts_with('-') {
        return Err(invalid("event timestamp outside four-digit year range"));
    }
    Ok(time)
}

fn export_event(
    event: &Transition,
    relationships: Vec<OcelRelationship>,
) -> Result<OcelEvent, IntelligenceError> {
    let time = ocel_time(event.timestamp_ms)?;
    let values = [
        &event.actor,
        &event.from_state,
        &event.to_state,
        &event.receipt_sha256,
    ];
    let attributes = ATTRIBUTE_NAMES
        .into_iter()
        .zip(values)
        .map(|(name, value)| OcelAttribute {
            name,
            value: value.clone(),
        })
        .collect();
    Ok(OcelEvent {
        id: event.event_id.clone(),
        activity: event.activity.clone(),
        time,
        attributes,
        relationships,
    })
}

fn state_metrics(
    lifecycle: BTreeMap<&ObjectRef, Vec<&Transition>>,
    window_ms: u64,
) -> Result<Vec<StateMetrics>, IntelligenceError> {
    let mut visits = BTreeMap::<_, Visits>::new();
    for (object, trace) in lifecycle {
        let Some(first) = trace.first() else { continue };
        let mut seen = BTreeSet::from([&first.from_state]);
        let mut entered = None;
        let mut state = &first.from_state;
        for event in trace {
            if state != &event.from_state {
                return Err(invalid(format!(
                    "discontinuous lifecycle at {}",
                    event.event_id
                )));
            }
            if event.from_state == event.to_state {
                continue;
            }
            if let Some(time) = entered {
                visits
                    .entry((&object.object_type, state))
                    .or_default()
                    .completed
                    .push(event.timestamp_ms.abs_diff(time));
            }
            state = &event.to_state;
            entered = Some(event.timestamp_ms);
            let next = visits.entry((&object.object_type, state)).or_default();
            if !seen.insert(state) {
                next.reentries = next.reentries.saturating_add(1);
            }
        }
        let last = visits.entry((&object.object_type, state)).or_default();
        last.open = last.open.saturating_add(1);
    }
    visits
        .into_iter()
        .map(|((object_type, state), visits)| summarize(object_type, state, visits, window_ms))
        .collect()
}

#[expect(
    clippy::as_conversions,
    clippy::cast_precision_loss,
    reason = "only empirical mean and rate use floating point; dwell percentiles preserve exact milliseconds"
)]
fn summarize(
    object_type: &str,
    state: &str,
    mut visits: Visits,
    window_ms: u64,
) -> Result<StateMetrics, IntelligenceError> {
    visits.completed.sort_unstable();
    let sample_size = count(visits.completed.len())?;
    let mean = (sample_size > 0.0)
        .then(|| visits.completed.iter().map(|&ms| ms as f64).sum::<f64>() / sample_size);
    let throughput = sample_size / window_ms as f64;
    let percentile = |per_hundred: u64| {
        let n = u64::try_from(visits.completed.len()).ok()?;
        let rank = n.checked_mul(per_hundred)?.div_ceil(100).checked_sub(1)?;
        visits.completed.get(usize::try_from(rank).ok()?).copied()
    };
    Ok(StateMetrics {
        object_type: object_type.to_owned(),
        state: state.to_owned(),
        completed_visits: visits.completed.len(),
        open_visits: visits.open,
        p50_ms: percentile(50),
        p95_ms: percentile(95),
        mean_sojourn_ms: mean,
        throughput_per_ms: throughput,
        wip: throughput * mean.unwrap_or(0.0),
        reentries: visits.reentries,
    })
}
