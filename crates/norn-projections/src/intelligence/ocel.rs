//! OCEL 2.0 JSON export and process metrics from Action and Lifecycle evidence.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::hash::Hash;

use jiff::Timestamp;
use serde::{Deserialize, Serialize};

use super::{
    IntelligenceError, ObjectRef, Receipt, Snapshot, count, identifier, invalid, receipt, sha256,
    unique,
};
use crate::columnar::{ColumnarError, ColumnarEventLogView, EventColumns, RelationColumns};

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

    let object_types: BTreeSet<&str> = traces
        .keys()
        .map(|object| object.object_type.as_str())
        .collect();
    let mut follows = BTreeMap::<_, usize>::new();
    for (object, trace) in &traces {
        for (from, to) in trace.iter().zip(trace.iter().skip(1)) {
            let count = follows
                .entry((&object.object_type, &from.activity, &to.activity))
                .or_default();
            *count = count.saturating_add(1);
        }
    }
    let log = build_ocel_log(
        activities.into_iter().map(String::as_str),
        &ATTRIBUTE_NAMES,
        object_types,
        traces.keys().copied(),
        log.events,
    );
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
    let sample_size = count(visits.completed.len())?;
    let mean = (sample_size > 0.0)
        .then(|| visits.completed.iter().map(|&ms| ms as f64).sum::<f64>() / sample_size);
    let throughput = sample_size / window_ms as f64;
    let (p50_ms, p95_ms) = if visits.completed.is_empty() {
        (None, None)
    } else {
        let (p50, p95, _) = spread_in_place(&mut visits.completed);
        (Some(p50), Some(p95))
    };
    Ok(StateMetrics {
        object_type: object_type.to_owned(),
        state: state.to_owned(),
        completed_visits: visits.completed.len(),
        open_visits: visits.open,
        p50_ms,
        p95_ms,
        mean_sojourn_ms: mean,
        throughput_per_ms: throughput,
        wip: throughput * mean.unwrap_or(0.0),
        reentries: visits.reentries,
    })
}

pub(super) fn build_ocel_log<'a>(
    activities: impl IntoIterator<Item = &'a str>,
    event_attrs: &[&'static str],
    object_types: impl IntoIterator<Item = &'a str>,
    objects: impl IntoIterator<Item = &'a ObjectRef>,
    events: Vec<OcelEvent>,
) -> OcelLog {
    OcelLog {
        event_types: activities
            .into_iter()
            .map(|name| OcelType {
                name: name.to_owned(),
                attributes: event_attrs
                    .iter()
                    .map(|&name| OcelAttributeType {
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
    }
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

fn nearest_rank_index(len: usize, per_hundred: usize) -> Option<usize> {
    len.checked_mul(per_hundred)?.div_ceil(100).checked_sub(1)
}

pub(super) fn nearest_rank_in_place(values: &mut [u64], per_hundred: usize) -> u64 {
    let Some(rank) = nearest_rank_index(values.len(), per_hundred) else {
        return 0;
    };
    let (_, &mut val, _) = values.select_nth_unstable(rank);
    val
}

fn spread_in_place(values: &mut [u64]) -> (u64, u64, u64) {
    let len = values.len();
    let (Some(r50), Some(r95)) = (nearest_rank_index(len, 50), nearest_rank_index(len, 95)) else {
        return (0, 0, 0);
    };
    let (le95, &mut p95, gt95) = values.select_nth_unstable(r95);
    let max_val = gt95.iter().copied().max().unwrap_or(p95);
    let p50 = if r50 == r95 {
        p95
    } else {
        let (_, &mut val, _) = le95.select_nth_unstable(r50);
        val
    };
    (p50, p95, max_val)
}

trait InternId: Copy + Eq + Hash + Default {
    fn from_usize(v: usize) -> Option<Self>;
    fn to_usize(self) -> usize;
}

impl InternId for u16 {
    fn from_usize(v: usize) -> Option<Self> {
        Self::try_from(v).ok()
    }
    fn to_usize(self) -> usize {
        usize::from(self)
    }
}

impl InternId for u32 {
    fn from_usize(v: usize) -> Option<Self> {
        Self::try_from(v).ok()
    }
    fn to_usize(self) -> usize {
        usize::try_from(self).unwrap_or(usize::MAX)
    }
}

#[derive(Clone, Copy)]
struct CompactEvent<Id: Copy> {
    timestamp_ms: i64,
    event: u32,
    act_id: Id,
}

#[derive(Default)]
struct Interner<'a, Id> {
    map: HashMap<&'a str, Id>,
    names: Vec<&'a str>,
    last: Option<(&'a str, Id)>,
}

impl<'a, Id: InternId> Interner<'a, Id> {
    fn intern(&mut self, value: &'a str) -> Option<Id> {
        if let Some((prev, id)) = self.last
            && prev == value
        {
            return Some(id);
        }
        let id = if let Some(&id) = self.map.get(value) {
            id
        } else {
            let id = Id::from_usize(self.names.len())?;
            self.names.push(value);
            self.map.insert(value, id);
            id
        };
        self.last = Some((value, id));
        Some(id)
    }

    fn name(&self, id: Id) -> &'a str {
        self.names.get(id.to_usize()).copied().unwrap_or_default()
    }
}

fn normalize_trace<Id: Copy>(slice: &mut [CompactEvent<Id>]) -> usize {
    slice.sort_unstable_by_key(|row| (row.timestamp_ms, row.event));
    let mut write = 0_usize;
    let mut prev_event: Option<u32> = None;
    for read in 0..slice.len() {
        if let Some(&item) = slice.get(read)
            && prev_event != Some(item.event)
        {
            prev_event = Some(item.event);
            if let Some(slot) = slice.get_mut(write) {
                *slot = item;
            }
            write = write.saturating_add(1);
        }
    }
    write
}

fn is_strictly_ordered<Id: Copy>(slice: &[CompactEvent<Id>]) -> bool {
    slice
        .windows(2)
        .all(|w| matches!(w, [a, b] if (a.timestamp_ms, a.event) < (b.timestamp_ms, b.event)))
}

struct InternedEvents<'a, Id> {
    interner: Interner<'a, Id>,
    event_acts: Vec<Id>,
    latencies: Vec<Vec<u64>>,
    refused: Vec<usize>,
}

fn intern_events<Id: InternId>(events: EventColumns<'_>) -> Option<InternedEvents<'_, Id>> {
    let mut interner = Interner::<Id>::default();
    let mut event_acts = Vec::with_capacity(events.activities.len());
    let (mut latencies, mut refused) = (Vec::new(), Vec::new());
    for ((&activity, &latency), &is_refused) in events
        .activities
        .iter()
        .zip(events.latency_us)
        .zip(events.refused)
    {
        let act_id = interner.intern(activity)?;
        event_acts.push(act_id);
        let idx = act_id.to_usize();
        if idx == latencies.len() {
            latencies.push(Vec::new());
            refused.push(0_usize);
        }
        if let Some(slot) = latencies.get_mut(idx) {
            slot.push(latency);
        }
        if is_refused && let Some(slot) = refused.get_mut(idx) {
            *slot = slot.saturating_add(1);
        }
    }
    Some(InternedEvents {
        interner,
        event_acts,
        latencies,
        refused,
    })
}

struct ObjectCsr<'a, Id: Copy> {
    types: Interner<'a, Id>,
    obj_types: Vec<Id>,
    offsets: Vec<usize>,
    entries: Vec<CompactEvent<Id>>,
}

fn build_object_csr<'a, Id: InternId>(
    events: EventColumns<'a>,
    relations: RelationColumns<'a>,
    event_acts: &[Id],
) -> Result<Option<ObjectCsr<'a, Id>>, ColumnarError> {
    let event_count = events.activities.len();
    let rel_count = relations.event.len();
    let mut types = Interner::<Id>::default();
    let mut obj_map: HashMap<(Id, &str), usize> =
        HashMap::with_capacity(rel_count.checked_div(2).unwrap_or(0).saturating_add(1));
    let (mut obj_types, mut obj_counts) = (Vec::new(), Vec::new());
    let mut rel_objs = Vec::with_capacity(rel_count);
    for (row, ((&object_type, &object_id), &event)) in relations
        .object_types
        .iter()
        .zip(relations.object_ids)
        .zip(relations.event)
        .enumerate()
    {
        if !usize::try_from(event).is_ok_and(|idx| idx < event_count) {
            return Err(ColumnarError::RelationOutOfRange { row });
        }
        let Some(type_id) = types.intern(object_type) else {
            return Ok(None);
        };
        let obj_idx = *obj_map.entry((type_id, object_id)).or_insert_with(|| {
            let idx = obj_counts.len();
            obj_types.push(type_id);
            obj_counts.push(0_usize);
            idx
        });
        if let Some(slot) = obj_counts.get_mut(obj_idx) {
            *slot = slot.saturating_add(1);
        }
        rel_objs.push(obj_idx);
    }

    let num_objects = obj_counts.len();
    let mut offsets = Vec::with_capacity(num_objects.saturating_add(1));
    let mut total = 0_usize;
    offsets.push(0);
    for &c in &obj_counts {
        total = total.saturating_add(c);
        offsets.push(total);
    }
    let mut cursors = offsets
        .get(..num_objects)
        .map_or_else(Vec::new, <[_]>::to_vec);
    let mut entries = vec![
        CompactEvent {
            timestamp_ms: 0,
            event: 0,
            act_id: Id::default(),
        };
        rel_count
    ];
    for (&obj_idx, &event) in rel_objs.iter().zip(relations.event) {
        if let Ok(ev_idx) = usize::try_from(event)
            && let (Some(&timestamp_ms), Some(&act_id), Some(pos)) = (
                events.timestamps_ms.get(ev_idx),
                event_acts.get(ev_idx),
                cursors.get_mut(obj_idx),
            )
        {
            if let Some(slot) = entries.get_mut(*pos) {
                *slot = CompactEvent {
                    timestamp_ms,
                    event,
                    act_id,
                };
            }
            *pos = pos.saturating_add(1);
        }
    }
    Ok(Some(ObjectCsr {
        types,
        obj_types,
        offsets,
        entries,
    }))
}

fn finalize_dfg<Id: InternId>(
    act_interner: &Interner<'_, Id>,
    type_interner: &Interner<'_, Id>,
    edge_waits: HashMap<(Id, Id, Id), Vec<u64>>,
    variants_by_type: Vec<HashMap<Vec<Id>, usize>>,
    act_latencies: Vec<Vec<u64>>,
    act_refused: Vec<usize>,
) -> DirectlyFollows {
    let mut edges: Vec<DfgEdge> = edge_waits
        .into_iter()
        .map(|((type_id, from_id, to_id), mut waits)| {
            let count = waits.len();
            let (p50_ms, p95_ms, max_ms) = spread_in_place(&mut waits);
            DfgEdge {
                object_type: type_interner.name(type_id).to_owned(),
                from_activity: act_interner.name(from_id).to_owned(),
                to_activity: act_interner.name(to_id).to_owned(),
                count,
                p50_ms,
                p95_ms,
                max_ms,
            }
        })
        .collect();
    edges.sort_by(|a, b| {
        (&a.object_type, &a.from_activity, &a.to_activity).cmp(&(
            &b.object_type,
            &b.from_activity,
            &b.to_activity,
        ))
    });
    let bottleneck = edges.iter().max_by_key(|e| (e.p95_ms, e.count)).cloned();

    let mut variants: Vec<TraceVariant> = variants_by_type
        .into_iter()
        .enumerate()
        .flat_map(|(type_idx, map)| {
            let object_type = type_interner
                .names
                .get(type_idx)
                .copied()
                .unwrap_or_default();
            map.into_iter().map(move |(acts, objects)| TraceVariant {
                object_type: object_type.to_owned(),
                activities: acts
                    .into_iter()
                    .map(|id| act_interner.name(id).to_owned())
                    .collect(),
                objects,
            })
        })
        .collect();
    variants.sort_by(|a, b| {
        (Reverse(a.objects), &a.object_type, &a.activities).cmp(&(
            Reverse(b.objects),
            &b.object_type,
            &b.activities,
        ))
    });

    let mut activities: Vec<ActivityStats> = act_latencies
        .into_iter()
        .zip(act_refused)
        .enumerate()
        .map(|(idx, (mut latencies, refused))| {
            let events = latencies.len();
            let (p50_latency_us, p95_latency_us, max_latency_us) = spread_in_place(&mut latencies);
            ActivityStats {
                activity: act_interner
                    .names
                    .get(idx)
                    .copied()
                    .unwrap_or_default()
                    .to_owned(),
                events,
                refused,
                p50_latency_us,
                p95_latency_us,
                max_latency_us,
            }
        })
        .collect();
    activities.sort_by(|a, b| a.activity.cmp(&b.activity));

    DirectlyFollows {
        edges,
        variants,
        activities,
        bottleneck,
    }
}

fn discover_with_id<Id: InternId>(
    events: EventColumns<'_>,
    relations: RelationColumns<'_>,
) -> Result<Option<DirectlyFollows>, ColumnarError> {
    let Some(ev) = intern_events::<Id>(events) else {
        return Ok(None);
    };
    let Some(mut csr) = build_object_csr::<Id>(events, relations, &ev.event_acts)? else {
        return Ok(None);
    };
    let mut edge_waits: HashMap<(Id, Id, Id), Vec<u64>> = HashMap::new();
    let mut variants_by_type: Vec<HashMap<Vec<Id>, usize>> =
        (0..csr.types.names.len()).map(|_| HashMap::new()).collect();
    let mut scratch: Vec<Id> = Vec::new();
    for obj_idx in 0..csr.obj_types.len() {
        let (Some(&start), Some(&end), Some(&type_id)) = (
            csr.offsets.get(obj_idx),
            csr.offsets.get(obj_idx.saturating_add(1)),
            csr.obj_types.get(obj_idx),
        ) else {
            continue;
        };
        let Some(slice) = csr.entries.get_mut(start..end) else {
            continue;
        };
        let trace_len = if is_strictly_ordered(slice) {
            slice.len()
        } else {
            normalize_trace(slice)
        };
        let Some(trace) = slice.get(..trace_len) else {
            continue;
        };
        scratch.clear();
        for (i, item) in trace.iter().enumerate() {
            scratch.push(item.act_id);
            if let Some(next) = trace.get(i.saturating_add(1)) {
                edge_waits
                    .entry((type_id, item.act_id, next.act_id))
                    .or_default()
                    .push(next.timestamp_ms.abs_diff(item.timestamp_ms));
            }
        }
        if let Some(map) = variants_by_type.get_mut(type_id.to_usize()) {
            if let Some(cnt) = map.get_mut(scratch.as_slice()) {
                *cnt = cnt.saturating_add(1);
            } else {
                map.insert(scratch.clone(), 1);
            }
        }
    }
    Ok(Some(finalize_dfg(
        &ev.interner,
        &csr.types,
        edge_waits,
        variants_by_type,
        ev.latencies,
        ev.refused,
    )))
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
    let relations = view.relations();
    if let Some(dfg) = discover_with_id::<u16>(events, relations)? {
        return Ok(dfg);
    }
    discover_with_id::<u32>(events, relations)?.ok_or(ColumnarError::Empty("event log"))
}
