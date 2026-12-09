//! Governed Cell action traces as OCEL 2.0 logs: directly-follows discovery
//! with edge latency bottlenecks, lifecycle conformance, and counterfactual
//! replay comparison.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};

use norn_ir::{ConsumptionMode, Lifecycle};
use serde::{Deserialize, Serialize};

use super::ocel::{
    OcelAttribute, OcelAttributeType, OcelEvent, OcelLog, OcelObject, OcelRelationship, OcelType,
    object_key, ocel_time,
};
use super::{
    IntelligenceError, ObjectRef, Receipt, Snapshot, count, identifier, invalid, receipt, unique,
};
use crate::columnar::{ColumnarError, ColumnarEventLogView, EventColumns, RelationColumns};

/// How a governed call ended.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum TraceOutcome {
    /// The call committed its effects.
    Committed,
    /// The call was refused with a stable refusal code.
    Refused {
        /// Stable refusal code.
        refusal_code: String,
    },
}

/// One lifecycle state change a committed call made.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct ObjectTransition {
    /// Object whose lifecycle property changed.
    pub object: ObjectRef,
    /// State before the call; `None` when the call created the object.
    pub from_state: Option<String>,
    /// State after the call.
    pub to_state: String,
}

/// One governed Cell action execution.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct CellActionTrace {
    /// Action identifier: the OCEL event type.
    pub action_id: String,
    /// Unique call identifier: the OCEL event id.
    pub call_id: String,
    /// Commit (or refusal) time in milliseconds.
    pub committed_at_ms: i64,
    /// Calling actor.
    pub actor_id: String,
    /// Committed or refused.
    pub outcome: TraceOutcome,
    /// Objects the call consumed.
    #[serde(default)]
    pub consumed_objects: BTreeSet<ObjectRef>,
    /// Objects the call produced.
    #[serde(default)]
    pub produced_objects: BTreeSet<ObjectRef>,
    /// Objects the call pinned as read preconditions.
    #[serde(default)]
    pub pinned_objects: BTreeSet<ObjectRef>,
    /// Property paths the call read.
    #[serde(default)]
    pub read_paths: BTreeSet<String>,
    /// Service latency in microseconds.
    pub latency_us: u64,
    /// Lifecycle state changes of a committed call.
    #[serde(default)]
    pub transitions: Vec<ObjectTransition>,
    /// IFC markings of the trace.
    #[serde(default)]
    pub markings: BTreeSet<String>,
}

/// Declared lifecycles and consumption disciplines per object type.
#[derive(Debug, Clone, PartialEq, Default, Deserialize, Serialize)]
pub struct ConformanceModel {
    /// Effective lifecycle of each object type.
    #[serde(default)]
    pub lifecycles: BTreeMap<String, Lifecycle>,
    /// Consumption discipline of each object type; absent means unrestricted.
    #[serde(default)]
    pub consumption: BTreeMap<String, ConsumptionMode>,
}

/// One object-type-specific directly-follows edge with its waiting times.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DfgEdge {
    /// Object type whose traces contain the edge.
    pub object_type: String,
    /// Preceding activity.
    pub from_activity: String,
    /// Following activity.
    pub to_activity: String,
    /// Number of adjacencies.
    pub count: usize,
    /// Nearest-rank median waiting time.
    pub p50_ms: u64,
    /// Nearest-rank 95th percentile waiting time.
    pub p95_ms: u64,
    /// Longest waiting time.
    pub max_ms: u64,
}

/// One distinct activity sequence of an object type.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TraceVariant {
    /// Object type.
    pub object_type: String,
    /// Activities in trace order.
    pub activities: Vec<String>,
    /// Objects following the sequence.
    pub objects: usize,
}

/// Per-activity volume, refusals and service latency.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ActivityStats {
    /// Activity.
    pub activity: String,
    /// Events of the activity.
    pub events: usize,
    /// Refused events of the activity.
    pub refused: usize,
    /// Nearest-rank median latency.
    pub p50_latency_us: u64,
    /// Nearest-rank 95th percentile latency.
    pub p95_latency_us: u64,
    /// Longest latency.
    pub max_latency_us: u64,
}

/// Directly-follows graph, variants and activity statistics of a columnar log.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DirectlyFollows {
    /// Edges ordered by object type and activities.
    pub edges: Vec<DfgEdge>,
    /// Variants ordered by descending frequency.
    pub variants: Vec<TraceVariant>,
    /// Activities ordered by name.
    pub activities: Vec<ActivityStats>,
    /// Edge with the largest 95th percentile waiting time.
    pub bottleneck: Option<DfgEdge>,
}

fn nearest_rank<T: Copy>(sorted: &[T], per_hundred: usize) -> Option<T> {
    let rank = sorted
        .len()
        .checked_mul(per_hundred)?
        .div_ceil(100)
        .checked_sub(1)?;
    sorted.get(rank).copied()
}

fn spread(sorted: &[u64]) -> (u64, u64, u64) {
    (
        nearest_rank(sorted, 50).unwrap_or_default(),
        nearest_rank(sorted, 95).unwrap_or_default(),
        sorted.last().copied().unwrap_or_default(),
    )
}

type RelationRow<'a> = (&'a str, &'a str, i64, usize, &'a str);

fn relation_rows<'a>(
    events: EventColumns<'a>,
    relations: RelationColumns<'a>,
) -> Result<Vec<RelationRow<'a>>, ColumnarError> {
    relations
        .object_types
        .iter()
        .zip(relations.object_ids)
        .zip(relations.event)
        .enumerate()
        .map(|(row, ((&object_type, &object_id), &event))| {
            let event = usize::try_from(event).ok();
            event
                .and_then(|event| {
                    Some((
                        object_type,
                        object_id,
                        *events.timestamps_ms.get(event)?,
                        event,
                        *events.activities.get(event)?,
                    ))
                })
                .ok_or(ColumnarError::RelationOutOfRange { row })
        })
        .collect()
}

/// Discover the object-centric directly-follows graph over borrowed columns:
/// each object's events in time order, edge waiting-time percentiles, variant
/// frequencies and per-activity refusals and latencies.
///
/// # Errors
///
/// [`ColumnarError::RelationOutOfRange`] for a relation outside the event table.
pub fn discover_directly_follows(
    view: &ColumnarEventLogView<'_>,
) -> Result<DirectlyFollows, ColumnarError> {
    let events = view.events();
    let mut rows = relation_rows(events, view.relations())?;
    rows.sort_unstable();
    rows.dedup_by(|left, right| left.0 == right.0 && left.1 == right.1 && left.3 == right.3);
    let mut samples = Vec::new();
    let mut variants = BTreeMap::<(&str, Vec<&str>), usize>::new();
    let mut current = Vec::new();
    let nexts = rows.iter().skip(1).map(Some).chain([None]);
    for (row, next) in rows.iter().zip(nexts) {
        current.push(row.4);
        match next {
            Some(next) if next.0 == row.0 && next.1 == row.1 => {
                samples.push(((row.0, row.4, next.4), next.2.abs_diff(row.2)));
            }
            Some(_) | None => {
                let objects = variants
                    .entry((row.0, std::mem::take(&mut current)))
                    .or_default();
                *objects = objects.saturating_add(1);
            }
        }
    }
    samples.sort_unstable();
    let edges: Vec<DfgEdge> = samples
        .chunk_by(|left, right| left.0 == right.0)
        .map(|group| {
            let waits: Vec<u64> = group.iter().map(|sample| sample.1).collect();
            let (object_type, from, to) = group.first().map_or(("", "", ""), |sample| sample.0);
            let (p50_ms, p95_ms, max_ms) = spread(&waits);
            DfgEdge {
                object_type: object_type.to_owned(),
                from_activity: from.to_owned(),
                to_activity: to.to_owned(),
                count: group.len(),
                p50_ms,
                p95_ms,
                max_ms,
            }
        })
        .collect();
    let bottleneck = edges
        .iter()
        .max_by_key(|edge| (edge.p95_ms, edge.count))
        .cloned();
    let mut variants: Vec<TraceVariant> = variants
        .into_iter()
        .map(|((object_type, activities), objects)| TraceVariant {
            object_type: object_type.to_owned(),
            activities: activities.into_iter().map(str::to_owned).collect(),
            objects,
        })
        .collect();
    variants.sort_by_key(|variant| Reverse(variant.objects));
    Ok(DirectlyFollows {
        edges,
        variants,
        activities: activity_stats(events),
        bottleneck,
    })
}

fn activity_stats(events: EventColumns<'_>) -> Vec<ActivityStats> {
    let mut samples: Vec<(&str, u64, bool)> = events
        .activities
        .iter()
        .zip(events.latency_us)
        .zip(events.refused)
        .map(|((&activity, &latency), &refused)| (activity, latency, refused))
        .collect();
    samples.sort_unstable();
    samples
        .chunk_by(|left, right| left.0 == right.0)
        .map(|group| {
            let latencies: Vec<u64> = group.iter().map(|sample| sample.1).collect();
            let (p50_latency_us, p95_latency_us, max_latency_us) = spread(&latencies);
            ActivityStats {
                activity: group.first().map_or("", |sample| sample.0).to_owned(),
                events: group.len(),
                refused: group.iter().filter(|sample| sample.2).count(),
                p50_latency_us,
                p95_latency_us,
                max_latency_us,
            }
        })
        .collect()
}

/// Why an observed trace departs from the declared model.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum Deviation {
    /// An object was created in a state its lifecycle does not declare initial.
    UndeclaredInitialState {
        /// Observed creation state.
        state: String,
    },
    /// A committed change no declared transition allows.
    UndeclaredTransition {
        /// Source state.
        from: String,
        /// Target state.
        to: String,
    },
    /// A change whose source state is not the object's last observed state.
    DiscontinuousState {
        /// Last observed state.
        expected: String,
        /// Source state the call reported, if any.
        observed: Option<String>,
    },
    /// An affine or linear object consumed more than once.
    DoubleConsumption,
    /// A linear object left unconsumed in a non-terminal state.
    StrandedLinear {
        /// Last observed state.
        state: String,
    },
}

/// A deviation with its object and the calls that witness it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ConformanceViolation {
    /// Deviation kind and states.
    pub deviation: Deviation,
    /// Object concerned.
    pub object: ObjectRef,
    /// Witnessing call ids in trace order.
    pub witness_call_ids: Vec<String>,
}

/// Refusals of one action with one code.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RefusalHotspot {
    /// Refused action.
    pub action_id: String,
    /// Refusal code.
    pub refusal_code: String,
    /// Refused call ids in trace order.
    pub witness_call_ids: Vec<String>,
}

/// Lifecycle and consumption conformance of a trace slice.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ConformanceReport {
    /// Transitions of object types with a declared lifecycle.
    pub checked_transitions: usize,
    /// Violations ordered by detection.
    pub violations: Vec<ConformanceViolation>,
    /// Refusal hotspots ordered by descending frequency.
    pub refusal_hotspots: Vec<RefusalHotspot>,
}

fn violation(deviation: Deviation, object: &ObjectRef, calls: &[&str]) -> ConformanceViolation {
    ConformanceViolation {
        deviation,
        object: object.clone(),
        witness_call_ids: calls.iter().map(|&call| call.to_owned()).collect(),
    }
}

fn state_roles(model: &ConformanceModel) -> BTreeMap<(&str, &str), (bool, bool)> {
    let mut roles = BTreeMap::<_, (bool, bool)>::new();
    for (object_type, lifecycle) in &model.lifecycles {
        for state in &lifecycle.initial {
            roles
                .entry((object_type.as_str(), state.as_str()))
                .or_default()
                .0 = true;
        }
        for state in &lifecycle.terminal {
            roles
                .entry((object_type.as_str(), state.as_str()))
                .or_default()
                .1 = true;
        }
    }
    roles
}

fn check_transition(
    lifecycle: &Lifecycle,
    roles: &BTreeMap<(&str, &str), (bool, bool)>,
    transition: &ObjectTransition,
    previous: Option<(&str, &str)>,
    call: &str,
) -> Vec<ConformanceViolation> {
    let object = &transition.object;
    let to = transition.to_state.as_str();
    let from = transition.from_state.as_deref();
    let mut found = Vec::new();
    if let Some((expected, witness)) = previous
        && from != Some(expected)
    {
        found.push(violation(
            Deviation::DiscontinuousState {
                expected: expected.to_owned(),
                observed: from.map(str::to_owned),
            },
            object,
            &[witness, call],
        ));
    }
    match from {
        None if !roles
            .get(&(object.object_type.as_str(), to))
            .is_some_and(|role| role.0) =>
        {
            found.push(violation(
                Deviation::UndeclaredInitialState {
                    state: to.to_owned(),
                },
                object,
                &[call],
            ));
        }
        Some(from) if !lifecycle.allows(from, to) => found.push(violation(
            Deviation::UndeclaredTransition {
                from: from.to_owned(),
                to: to.to_owned(),
            },
            object,
            &[call],
        )),
        None | Some(_) => {}
    }
    found
}

/// Replay ordered traces against declared lifecycles: undeclared creations and
/// transitions, discontinuous states, double consumption of affine and linear
/// objects, stranded linear objects and refusal hotspots, each with witnesses.
#[must_use]
pub fn check_conformance(
    ordered: &[&CellActionTrace],
    model: &ConformanceModel,
) -> ConformanceReport {
    let roles = state_roles(model);
    let mut states = BTreeMap::<&ObjectRef, (&str, &str)>::new();
    let mut produced = BTreeMap::<&ObjectRef, &str>::new();
    let mut consumed = BTreeMap::<&ObjectRef, Vec<&str>>::new();
    let mut refused = BTreeMap::<(&str, &str), Vec<&str>>::new();
    let mut violations = Vec::new();
    let mut checked_transitions = 0_usize;
    for trace in ordered {
        let call = trace.call_id.as_str();
        if let TraceOutcome::Refused { refusal_code } = &trace.outcome {
            refused
                .entry((trace.action_id.as_str(), refusal_code.as_str()))
                .or_default()
                .push(call);
            continue;
        }
        for object in &trace.produced_objects {
            produced.entry(object).or_insert(call);
        }
        for object in &trace.consumed_objects {
            consumed.entry(object).or_default().push(call);
        }
        for transition in &trace.transitions {
            let Some(lifecycle) = model.lifecycles.get(&transition.object.object_type) else {
                continue;
            };
            checked_transitions = checked_transitions.saturating_add(1);
            let previous = states.insert(&transition.object, (transition.to_state.as_str(), call));
            violations.extend(check_transition(
                lifecycle, &roles, transition, previous, call,
            ));
        }
    }
    for (object, calls) in &consumed {
        let mode = model
            .consumption
            .get(&object.object_type)
            .copied()
            .unwrap_or_default();
        if calls.len() > 1 && matches!(mode, ConsumptionMode::Affine | ConsumptionMode::Linear) {
            violations.push(violation(Deviation::DoubleConsumption, object, calls));
        }
    }
    for (object, (state, call)) in &states {
        let mode = model
            .consumption
            .get(&object.object_type)
            .copied()
            .unwrap_or_default();
        let terminal = roles
            .get(&(object.object_type.as_str(), *state))
            .is_some_and(|role| role.1);
        if mode == ConsumptionMode::Linear && !terminal && !consumed.contains_key(object) {
            violations.push(violation(
                Deviation::StrandedLinear {
                    state: (*state).to_owned(),
                },
                object,
                &[*call],
            ));
        }
    }
    for (object, call) in &produced {
        if states.contains_key(object) || consumed.contains_key(object) {
            continue;
        }
        let mode = model
            .consumption
            .get(&object.object_type)
            .copied()
            .unwrap_or_default();
        if mode == ConsumptionMode::Linear {
            violations.push(violation(
                Deviation::StrandedLinear {
                    state: "produced".to_owned(),
                },
                object,
                &[*call],
            ));
        }
    }
    let mut refusal_hotspots: Vec<RefusalHotspot> = refused
        .into_iter()
        .map(|((action_id, refusal_code), calls)| RefusalHotspot {
            action_id: action_id.to_owned(),
            refusal_code: refusal_code.to_owned(),
            witness_call_ids: calls.into_iter().map(str::to_owned).collect(),
        })
        .collect();
    refusal_hotspots.sort_by_key(|hotspot| Reverse(hotspot.witness_call_ids.len()));
    ConformanceReport {
        checked_transitions,
        violations,
        refusal_hotspots,
    }
}

/// Owned column buffers borrowing every label from the traces.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TraceColumns<'t> {
    event_ids: Vec<&'t str>,
    activities: Vec<&'t str>,
    timestamps_ms: Vec<i64>,
    latency_us: Vec<u64>,
    refused: Vec<bool>,
    relation_event: Vec<u32>,
    relation_object_types: Vec<&'t str>,
    relation_object_ids: Vec<&'t str>,
}

impl<'t> TraceColumns<'t> {
    /// Columnar projection of ordered traces: one event row per call and one
    /// relation row per distinct consumed, produced, pinned or transitioned object.
    ///
    /// # Errors
    ///
    /// [`IntelligenceError::Arithmetic`] when the event count exceeds `u32`.
    pub fn from_traces(ordered: &[&'t CellActionTrace]) -> Result<Self, IntelligenceError> {
        let mut columns = Self::default();
        for (row, &trace) in ordered.iter().enumerate() {
            let event = u32::try_from(row)
                .ok()
                .ok_or(IntelligenceError::Arithmetic)?;
            columns.event_ids.push(&trace.call_id);
            columns.activities.push(&trace.action_id);
            columns.timestamps_ms.push(trace.committed_at_ms);
            columns.latency_us.push(trace.latency_us);
            columns
                .refused
                .push(matches!(trace.outcome, TraceOutcome::Refused { .. }));
            for object in touched(trace).into_keys() {
                columns.relation_event.push(event);
                columns.relation_object_types.push(&object.object_type);
                columns.relation_object_ids.push(&object.object_id);
            }
        }
        Ok(columns)
    }

    /// Borrow the buffers as a validated columnar view.
    ///
    /// # Errors
    ///
    /// [`ColumnarError`] when the buffers violate the view invariants.
    pub fn view(
        &self,
        markings: BTreeSet<String>,
    ) -> Result<ColumnarEventLogView<'_>, ColumnarError> {
        ColumnarEventLogView::new(
            EventColumns {
                event_ids: &self.event_ids,
                activities: &self.activities,
                timestamps_ms: &self.timestamps_ms,
                latency_us: &self.latency_us,
                refused: &self.refused,
            },
            RelationColumns {
                event: &self.relation_event,
                object_types: &self.relation_object_types,
                object_ids: &self.relation_object_ids,
            },
            markings,
        )
    }
}

fn touched(trace: &CellActionTrace) -> BTreeMap<&ObjectRef, &'static str> {
    let mut objects = BTreeMap::new();
    for object in trace
        .transitions
        .iter()
        .map(|transition| &transition.object)
    {
        objects.insert(object, "transitioned");
    }
    for (qualifier, set) in [
        ("pinned", &trace.pinned_objects),
        ("produced", &trace.produced_objects),
        ("consumed", &trace.consumed_objects),
    ] {
        for object in set {
            objects.insert(object, qualifier);
        }
    }
    objects
}

/// Headline indicators of a trace slice.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TraceKpis {
    /// Calls.
    pub events: usize,
    /// Committed calls.
    pub committed: usize,
    /// Refused calls.
    pub refused: usize,
    /// Refused calls over all calls.
    pub refusal_rate: f64,
    /// Objects consumed by committed calls.
    pub objects_consumed: usize,
    /// Objects produced by committed calls.
    pub objects_produced: usize,
    /// Nearest-rank 95th percentile call latency.
    pub p95_latency_us: u64,
}

/// Evidence of `POST /v1/intelligence/ocel/discover`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TraceDiscovery {
    /// Canonical OCEL 2.0 log.
    pub log: OcelLog,
    /// Directly-follows graph, variants and bottlenecks.
    pub directly_follows: DirectlyFollows,
    /// Lifecycle conformance.
    pub conformance: ConformanceReport,
    /// Headline indicators.
    pub kpis: TraceKpis,
    /// Markings of the slice, all within the caller's clearance.
    pub markings: BTreeSet<String>,
}

const EVENT_ATTRIBUTES: [&str; 3] = ["actor", "outcome", "latencyUs"];

fn admit<'t>(
    traces: &'t [CellActionTrace],
    clearance: &BTreeSet<String>,
) -> Result<(Vec<&'t CellActionTrace>, BTreeSet<String>), IntelligenceError> {
    if traces.is_empty() {
        return Err(invalid("empty trace scope"));
    }
    let markings: BTreeSet<String> = traces
        .iter()
        .flat_map(|trace| trace.markings.iter().cloned())
        .collect();
    if let Some(marking) = markings.difference(clearance).next() {
        return Err(invalid(format!(
            "trace marking {marking} exceeds the caller clearance"
        )));
    }
    unique(traces.iter().map(|trace| trace.call_id.as_str()))?;
    for trace in traces {
        identifier(&trace.action_id)?;
        identifier(&trace.actor_id)?;
        for object in touched(trace).into_keys() {
            object.validate()?;
        }
    }
    let mut ordered: Vec<&CellActionTrace> = traces.iter().collect();
    ordered.sort_by_key(|&trace| (trace.committed_at_ms, trace.call_id.as_str()));
    Ok((ordered, markings))
}

fn ocel_log(ordered: &[&CellActionTrace]) -> Result<OcelLog, IntelligenceError> {
    let mut objects = BTreeSet::new();
    let mut events = Vec::with_capacity(ordered.len());
    for trace in ordered {
        let relations = touched(trace);
        objects.extend(relations.keys().copied());
        let outcome = match &trace.outcome {
            TraceOutcome::Committed => "committed".to_owned(),
            TraceOutcome::Refused { refusal_code } => format!("refused:{refusal_code}"),
        };
        events.push(OcelEvent {
            id: trace.call_id.clone(),
            activity: trace.action_id.clone(),
            time: ocel_time(trace.committed_at_ms)?,
            attributes: EVENT_ATTRIBUTES
                .into_iter()
                .zip([
                    trace.actor_id.clone(),
                    outcome,
                    trace.latency_us.to_string(),
                ])
                .map(|(name, value)| OcelAttribute { name, value })
                .collect(),
            relationships: relations
                .into_iter()
                .map(|(object, qualifier)| OcelRelationship {
                    object_id: object_key(object),
                    qualifier,
                })
                .collect(),
        });
    }
    let activities: BTreeSet<&str> = ordered
        .iter()
        .map(|trace| trace.action_id.as_str())
        .collect();
    let object_types: BTreeSet<&str> = objects
        .iter()
        .map(|object| object.object_type.as_str())
        .collect();
    Ok(OcelLog {
        event_types: activities
            .into_iter()
            .map(|name| OcelType {
                name: name.to_owned(),
                attributes: EVENT_ATTRIBUTES
                    .into_iter()
                    .map(|name| OcelAttributeType {
                        name,
                        value_type: "string",
                    })
                    .collect(),
            })
            .collect(),
        object_types: object_types
            .into_iter()
            .map(|name| OcelType {
                name: name.to_owned(),
                attributes: Vec::new(),
            })
            .collect(),
        objects: objects
            .into_iter()
            .map(|object| OcelObject {
                id: object_key(object),
                object_type: object.object_type.clone(),
            })
            .collect(),
        events,
    })
}

fn kpis(ordered: &[&CellActionTrace]) -> Result<TraceKpis, IntelligenceError> {
    let committed: Vec<&&CellActionTrace> = ordered
        .iter()
        .filter(|trace| trace.outcome == TraceOutcome::Committed)
        .collect();
    let mut latencies: Vec<u64> = ordered.iter().map(|trace| trace.latency_us).collect();
    latencies.sort_unstable();
    let refused = ordered.len().saturating_sub(committed.len());
    Ok(TraceKpis {
        events: ordered.len(),
        committed: committed.len(),
        refused,
        refusal_rate: count(refused)? / count(ordered.len())?,
        objects_consumed: committed
            .iter()
            .map(|trace| trace.consumed_objects.len())
            .sum(),
        objects_produced: committed
            .iter()
            .map(|trace| trace.produced_objects.len())
            .sum(),
        p95_latency_us: nearest_rank(&latencies, 95).unwrap_or_default(),
    })
}

fn discovery(
    traces: &[CellActionTrace],
    model: &ConformanceModel,
    clearance: &BTreeSet<String>,
) -> Result<TraceDiscovery, IntelligenceError> {
    let (ordered, markings) = admit(traces, clearance)?;
    let columns = TraceColumns::from_traces(&ordered)?;
    let view = columns
        .view(markings.clone())
        .map_err(|error| invalid(error.to_string()))?;
    Ok(TraceDiscovery {
        log: ocel_log(&ordered)?,
        directly_follows: discover_directly_follows(&view)
            .map_err(|error| invalid(error.to_string()))?,
        conformance: check_conformance(&ordered, model),
        kpis: kpis(&ordered)?,
        markings,
    })
}

/// Discover the OCEL 2.0 log, directly-follows graph, bottlenecks and lifecycle
/// conformance of caller-cleared Cell action traces.
///
/// # Errors
///
/// [`IntelligenceError::InvalidInput`] for an empty scope, a marking outside
/// `clearance`, a duplicate call id or an invalid identifier.
pub fn discover(
    snapshot: &Snapshot,
    traces: &[CellActionTrace],
    model: &ConformanceModel,
    clearance: &BTreeSet<String>,
) -> Result<Receipt<TraceDiscovery>, IntelligenceError> {
    let evidence = discovery(traces, model, clearance)?;
    receipt(
        b"norn.intelligence.ocel-trace.v1\0",
        snapshot,
        &(traces, model),
        evidence,
    )
}

/// Waiting-time change of one directly-follows edge.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EdgeDelta {
    /// Object type.
    pub object_type: String,
    /// Preceding activity.
    pub from_activity: String,
    /// Following activity.
    pub to_activity: String,
    /// Baseline adjacencies.
    pub baseline_count: usize,
    /// Counterfactual adjacencies.
    pub counterfactual_count: usize,
    /// Baseline 95th percentile waiting time, if the edge occurs.
    pub baseline_p95_ms: Option<u64>,
    /// Counterfactual 95th percentile waiting time, if the edge occurs.
    pub counterfactual_p95_ms: Option<u64>,
}

/// Refusal count change of one action and code.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RefusalDelta {
    /// Action.
    pub action_id: String,
    /// Refusal code.
    pub refusal_code: String,
    /// Baseline refusals.
    pub baseline: usize,
    /// Counterfactual refusals.
    pub counterfactual: usize,
}

/// Baseline versus counterfactual comparison of two trace slices, such as a
/// copy-on-write fork replayed with a changed definition.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ReplayDiffReport {
    /// Edges whose count or 95th percentile waiting time differs.
    pub edges: Vec<EdgeDelta>,
    /// Baseline bottleneck edge.
    pub baseline_bottleneck: Option<DfgEdge>,
    /// Counterfactual bottleneck edge.
    pub counterfactual_bottleneck: Option<DfgEdge>,
    /// Refusal hotspots whose count differs.
    pub refusals: Vec<RefusalDelta>,
    /// Baseline conformance violations.
    pub baseline_violations: usize,
    /// Counterfactual conformance violations.
    pub counterfactual_violations: usize,
    /// Baseline indicators.
    pub baseline_kpis: TraceKpis,
    /// Counterfactual indicators.
    pub counterfactual_kpis: TraceKpis,
}

type EdgeKey<'a> = (&'a str, &'a str, &'a str);

fn edge_index(edges: &[DfgEdge]) -> BTreeMap<EdgeKey<'_>, &DfgEdge> {
    edges
        .iter()
        .map(|edge| {
            (
                (
                    edge.object_type.as_str(),
                    edge.from_activity.as_str(),
                    edge.to_activity.as_str(),
                ),
                edge,
            )
        })
        .collect()
}

fn refusal_index(report: &ConformanceReport) -> BTreeMap<(&str, &str), usize> {
    report
        .refusal_hotspots
        .iter()
        .map(|hotspot| {
            (
                (hotspot.action_id.as_str(), hotspot.refusal_code.as_str()),
                hotspot.witness_call_ids.len(),
            )
        })
        .collect()
}

fn diff(baseline: TraceDiscovery, counterfactual: TraceDiscovery) -> ReplayDiffReport {
    let before = edge_index(&baseline.directly_follows.edges);
    let after = edge_index(&counterfactual.directly_follows.edges);
    let keys: BTreeSet<&EdgeKey<'_>> = before.keys().chain(after.keys()).collect();
    let edges = keys
        .into_iter()
        .map(|key| {
            let (old, new) = (before.get(key), after.get(key));
            EdgeDelta {
                object_type: key.0.to_owned(),
                from_activity: key.1.to_owned(),
                to_activity: key.2.to_owned(),
                baseline_count: old.map_or(0, |edge| edge.count),
                counterfactual_count: new.map_or(0, |edge| edge.count),
                baseline_p95_ms: old.map(|edge| edge.p95_ms),
                counterfactual_p95_ms: new.map(|edge| edge.p95_ms),
            }
        })
        .filter(|delta| {
            delta.baseline_count != delta.counterfactual_count
                || delta.baseline_p95_ms != delta.counterfactual_p95_ms
        })
        .collect();
    let old_refusals = refusal_index(&baseline.conformance);
    let new_refusals = refusal_index(&counterfactual.conformance);
    let codes: BTreeSet<&(&str, &str)> = old_refusals.keys().chain(new_refusals.keys()).collect();
    let refusals = codes
        .into_iter()
        .map(|key| RefusalDelta {
            action_id: key.0.to_owned(),
            refusal_code: key.1.to_owned(),
            baseline: old_refusals.get(key).copied().unwrap_or_default(),
            counterfactual: new_refusals.get(key).copied().unwrap_or_default(),
        })
        .filter(|delta| delta.baseline != delta.counterfactual)
        .collect();
    ReplayDiffReport {
        edges,
        refusals,
        baseline_violations: baseline.conformance.violations.len(),
        counterfactual_violations: counterfactual.conformance.violations.len(),
        baseline_bottleneck: baseline.directly_follows.bottleneck,
        counterfactual_bottleneck: counterfactual.directly_follows.bottleneck,
        baseline_kpis: baseline.kpis,
        counterfactual_kpis: counterfactual.kpis,
    }
}

/// Compare a baseline trace slice with a counterfactual slice under the same
/// model and clearance: directly-follows, bottleneck, refusal and indicator deltas.
///
/// # Errors
///
/// As [`discover`], for either slice.
pub fn replay_diff(
    snapshot: &Snapshot,
    baseline: &[CellActionTrace],
    counterfactual: &[CellActionTrace],
    model: &ConformanceModel,
    clearance: &BTreeSet<String>,
) -> Result<Receipt<ReplayDiffReport>, IntelligenceError> {
    let evidence = diff(
        discovery(baseline, model, clearance)?,
        discovery(counterfactual, model, clearance)?,
    );
    receipt(
        b"norn.intelligence.replay-diff.v1\0",
        snapshot,
        &(baseline, counterfactual, model),
        evidence,
    )
}
