use std::collections::{BTreeMap, BTreeSet};

use norn_ir::{ResourceLimitProfile, RuntimeValue as Value};
use serde::{Deserialize, Serialize};

use crate::codec::canonical_json;
use crate::engine::SqlEngine;
use crate::error::CellError;
use crate::model::Model;
use crate::read::HostReader;

macro_rules! reactive_types { ($($item:item)*) => {$($item)*}; }

reactive_types! {
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    pub struct SliceQuery {
        pub object_type: String, #[serde(default)] pub filter: BTreeMap<String, Value>,
        pub limit: u32, #[serde(default, skip_serializing_if = "Option::is_none")] pub binding: Option<BindingQuery>,
    }
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    pub struct BindingQuery { pub widget_id: String, pub binding_id: String, #[serde(default)] pub params: BTreeMap<String, String> }
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "snake_case")]
    pub enum DependencyFilterOperator { Eq, Ne, Gt, Gte, Lt, Lte, In, Contains }
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub struct DependencyFilter { pub property_id: String, pub operator: DependencyFilterOperator, pub value: Value }
    #[derive(Debug, Clone, PartialEq, Eq, Default)]
    pub struct DependencySet { pub entries: Vec<Dependency>, bytes: usize, exhausted: bool }
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct ReactiveLimits {
        pub max_records: u32, pub max_canonical_bytes: u64, pub max_fanout_per_commit: usize,
        pub max_scan: usize, pub max_candidate_bytes_per_commit: u64,
    }
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct DecodeBudget { pub(crate) bytes: u64, pub(crate) rows: usize, pub(crate) dependencies: Option<DependencySet> }
    #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase")]
    pub struct SliceItem { pub object_type: String, pub key: String, pub version: u64, pub values: BTreeMap<String, Value> }
    #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase")]
    pub struct SliceResult { pub items: Vec<SliceItem>, pub complete: bool, pub commit_seq: u64 }
    #[derive(Debug, Clone, PartialEq)]
    pub struct Change { pub object_type: String, pub key: String, pub after: Option<BTreeMap<String, Value>> }
    #[derive(Debug, Clone, PartialEq, Eq, Default)]
    pub struct Plan { pub evaluate: Vec<QueryKey>, pub stale: Vec<QueryKey> }
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub enum Dependency {
        Object { object_type: String, key: String },
        Links { object_type: String, key: String, link: Option<String>, outgoing: bool, incoming: bool },
        IncomingLinks { source_type: String, target: String, link: String },
        Range { object_type: String, filters: Vec<DependencyFilter> },
    }
    #[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
    #[serde(transparent)]
    pub struct QueryKey(pub String);
    #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
    #[serde(transparent)]
    pub struct SubscriptionId(pub u64);
}

impl DependencySet {
    pub const MAX_ENTRIES: usize = 4_096;
    pub const MAX_BYTES: usize = 256 * 1024;

    #[doc = " Record one dependency, deduplicating before charging."]
    pub fn record(&mut self, dependency: Dependency) -> Result<(), CellError> {
        if self.exhausted {
            return Err(CellError::DependencyBudgetExceeded);
        }
        if self.entries.contains(&dependency) {
            return Ok(());
        }
        let bytes = canonical_json(&dependency)?.len();
        if self.entries.len() >= Self::MAX_ENTRIES
            || bytes > Self::MAX_BYTES.saturating_sub(self.bytes)
        {
            self.exhausted = true;
            return Err(CellError::DependencyBudgetExceeded);
        }
        self.bytes = self.bytes.saturating_add(bytes);
        self.entries.push(dependency);
        Ok(())
    }
}

impl SliceQuery {
    #[must_use]
    pub fn matches(&self, values: &BTreeMap<String, Value>) -> bool {
        self.filter
            .iter()
            .all(|(p, expected)| values.get(p) == Some(expected))
    }
}

impl ReactiveLimits {
    #[must_use]
    pub const fn from_profile(profile: &ResourceLimitProfile) -> Self {
        Self {
            max_records: profile.slice.max_records,
            max_canonical_bytes: profile.slice.max_canonical_bytes,
            max_fanout_per_commit: 64,
            max_scan: 10_000,
            max_candidate_bytes_per_commit: profile.slice.max_canonical_bytes,
        }
    }
}

impl DecodeBudget {
    #[must_use]
    pub const fn new(limits: &ReactiveLimits) -> Self {
        Self {
            bytes: limits.max_candidate_bytes_per_commit,
            rows: limits.max_scan,
            dependencies: None,
        }
    }

    pub fn capture(&mut self) {
        self.dependencies = Some(DependencySet::default());
    }

    #[doc = " Record a dependency when query capture is active."]
    pub fn depend(&mut self, dependency: Dependency) -> Result<(), CellError> {
        if let Some(deps) = &mut self.dependencies {
            deps.record(dependency)?;
        }
        Ok(())
    }

    #[doc = " Verify capture completeness."]
    pub fn check_dependencies(&self) -> Result<(), CellError> {
        if self.dependencies.as_ref().is_some_and(|d| d.exhausted) {
            return Err(CellError::DependencyBudgetExceeded);
        }
        Ok(())
    }

    pub fn charge_rows(&mut self, rows: usize) -> bool {
        if rows > self.rows {
            return false;
        }
        self.rows = self.rows.saturating_sub(rows);
        true
    }

    #[must_use]
    pub const fn remaining_bytes(&self) -> u64 {
        self.bytes
    }

    #[must_use]
    pub const fn remaining_rows(&self) -> usize {
        self.rows
    }

    pub fn charge(&mut self, bytes: u64) -> bool {
        if bytes > self.bytes {
            return false;
        }
        self.bytes = self.bytes.saturating_sub(bytes);
        true
    }
}

#[derive(Debug)]
pub enum BudgetedRead {
    Found(crate::ObjectRecord),
    Missing,
    Exhausted,
}

#[derive(Debug, PartialEq, Eq)]
pub enum BudgetedIdentityRead {
    Found { object_type: String, id: String },
    Missing,
    Exhausted,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SubscribeError {
    #[error("slice bound {limit} exceeds the profile's {max} records")]
    OverProfile { limit: u32, max: u32 },
    #[error("slice bound must be at least 1")]
    EmptyBound,
    #[error("unknown object type `{0}`")]
    UnknownType(String),
}

impl SubscribeError {
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::OverProfile { .. } => "subscription.over_profile",
            Self::EmptyBound => "subscription.empty_bound",
            Self::UnknownType(_) => "subscription.unknown_type",
        }
    }
}

#[derive(Debug, Clone)]
struct Entry {
    query: SliceQuery,
    subscribers: BTreeSet<SubscriptionId>,
    last: Option<SliceResult>,
}

#[derive(Debug, Clone)]
pub struct Registry {
    limits: ReactiveLimits,
    next_id: u64,
    entries: BTreeMap<QueryKey, Entry>,
    by_subscription: BTreeMap<SubscriptionId, QueryKey>,
}

impl Registry {
    #[must_use]
    pub const fn new(limits: ReactiveLimits) -> Self {
        Self {
            limits,
            next_id: 1,
            entries: BTreeMap::new(),
            by_subscription: BTreeMap::new(),
        }
    }

    #[must_use]
    pub const fn limits(&self) -> &ReactiveLimits {
        &self.limits
    }

    #[doc = " Canonical key of `query`."]
    pub fn key_of(query: &SliceQuery) -> Result<QueryKey, CellError> {
        Ok(QueryKey(canonical_json(query)?))
    }

    #[doc = " Declare a subscription to `query`."]
    pub fn subscribe(
        &mut self,
        model: &Model,
        query: SliceQuery,
    ) -> Result<Result<(SubscriptionId, QueryKey), SubscribeError>, CellError> {
        if query.limit == 0 {
            return Ok(Err(SubscribeError::EmptyBound));
        }
        if query.limit > self.limits.max_records {
            return Ok(Err(SubscribeError::OverProfile {
                limit: query.limit,
                max: self.limits.max_records,
            }));
        }
        if !model.has_type(&query.object_type) {
            return Ok(Err(SubscribeError::UnknownType(query.object_type)));
        }
        let key = Self::key_of(&query)?;
        let id = SubscriptionId(self.next_id);
        self.next_id = self.next_id.saturating_add(1);
        self.entries
            .entry(key.clone())
            .or_insert_with(|| Entry {
                query,
                subscribers: BTreeSet::new(),
                last: None,
            })
            .subscribers
            .insert(id);
        self.by_subscription.insert(id, key.clone());
        Ok(Ok((id, key)))
    }

    pub fn unsubscribe(&mut self, id: SubscriptionId) {
        let Some(key) = self.by_subscription.remove(&id) else {
            return;
        };
        if let Some(entry) = self.entries.get_mut(&key) {
            entry.subscribers.remove(&id);
            if entry.subscribers.is_empty() {
                self.entries.remove(&key);
            }
        }
    }

    #[must_use]
    pub fn query(&self, key: &QueryKey) -> Option<&SliceQuery> {
        self.entries.get(key).map(|e| &e.query)
    }

    #[must_use]
    pub fn last(&self, key: &QueryKey) -> Option<&SliceResult> {
        self.entries.get(key).and_then(|e| e.last.as_ref())
    }

    #[must_use]
    pub fn subscribers(&self, key: &QueryKey) -> Vec<SubscriptionId> {
        self.entries
            .get(key)
            .map_or_default(|e| e.subscribers.iter().copied().collect())
    }

    #[must_use]
    pub fn slice_count(&self) -> usize {
        self.entries.len()
    }

    #[must_use]
    pub fn invalidated(&self, model: &Model, changes: &[Change]) -> Vec<QueryKey> {
        self.entries
            .iter()
            .filter(|(_, entry)| {
                let slice_type = entry.query.object_type.as_str();
                changes.iter().any(|c| {
                    let Some(last) = entry.last.as_ref().filter(|l| l.complete) else {
                        return same_root(model, &c.object_type, slice_type);
                    };
                    if !(model.is_a(&c.object_type, slice_type)
                        || model.is_a(slice_type, &c.object_type))
                    {
                        return false;
                    }
                    last.items.iter().any(|i| i.key == c.key)
                        || (model.is_a(&c.object_type, slice_type)
                            && c.after.as_ref().is_some_and(|v| entry.query.matches(v)))
                })
            })
            .map(|(k, _)| k.clone())
            .collect()
    }

    #[must_use]
    pub fn plan(&self, mut evaluate: Vec<QueryKey>) -> Plan {
        let cap = self.limits.max_fanout_per_commit;
        let stale = if evaluate.len() > cap {
            evaluate.split_off(cap)
        } else {
            Vec::new()
        };
        Plan { evaluate, stale }
    }

    pub fn record(&mut self, key: &QueryKey, result: SliceResult) -> Vec<SubscriptionId> {
        let Some(entry) = self.entries.get_mut(key) else {
            return Vec::new();
        };
        entry.last = Some(result);
        entry.subscribers.iter().copied().collect()
    }
}

fn same_root(model: &Model, left: &str, right: &str) -> bool {
    match (model.chain(left), model.chain(right)) {
        (Ok(l), Ok(r)) => !l.is_empty() && l.first() == r.first(),
        (Err(_), Ok(_) | Err(_)) | (Ok(_), Err(_)) => false,
    }
}

#[doc = " Evaluate `query` in `world` against the committed state at `commit_seq`."]
pub fn evaluate<E: SqlEngine>(
    reader: &HostReader<'_, E>,
    world: &str,
    query: &SliceQuery,
    limits: &ReactiveLimits,
    commit_seq: u64,
) -> Result<SliceResult, CellError> {
    evaluate_with_budget(
        reader,
        world,
        query,
        limits,
        commit_seq,
        &mut DecodeBudget::new(limits),
    )
}

#[doc = " Evaluate a slice while charging the committing turn's shared decode budget."]
pub fn evaluate_with_budget<E: SqlEngine>(
    reader: &HostReader<'_, E>,
    world: &str,
    query: &SliceQuery,
    limits: &ReactiveLimits,
    commit_seq: u64,
    budget: &mut DecodeBudget,
) -> Result<SliceResult, CellError> {
    budget.depend(Dependency::Range {
        object_type: query.object_type.clone(),
        filters: query
            .filter
            .iter()
            .map(|(p, v)| DependencyFilter {
                property_id: p.clone(),
                operator: DependencyFilterOperator::Eq,
                value: v.clone(),
            })
            .collect(),
    })?;
    let scan = limits.max_scan.min(budget.rows);
    let mut scan_budget = DecodeBudget {
        bytes: budget.bytes.min(limits.max_canonical_bytes),
        rows: scan,
        dependencies: None,
    };
    let scan_bytes = scan_budget.bytes;
    let (rows, exhausted) =
        reader.root_rows_with_budget(world, &query.object_type, scan, &mut scan_budget)?;
    let charged = scan_bytes.saturating_sub(scan_budget.bytes);
    budget.bytes = budget.bytes.saturating_sub(charged);
    budget.rows = budget
        .rows
        .saturating_sub(scan.saturating_sub(scan_budget.rows));
    let mut slice_budget = DecodeBudget {
        bytes: limits.max_canonical_bytes.saturating_sub(charged),
        rows: scan_budget.rows,
        dependencies: None,
    };
    let limit = usize::try_from(query.limit).unwrap_or(usize::MAX);
    let (mut items, mut bytes, mut within_bytes) = (Vec::new(), 0_u64, true);
    for (id, concrete) in rows {
        if items.len() >= limit {
            break;
        }
        if !reader.model().is_a(&concrete, &query.object_type) {
            continue;
        }
        let before = budget.bytes;
        let mut cb = DecodeBudget {
            bytes: budget.bytes.min(slice_budget.bytes),
            rows: 0,
            dependencies: budget.dependencies.take(),
        };
        let avail = cb.bytes;
        let record = reader.object_with_budget(world, &query.object_type, &id, &mut cb)?;
        budget.dependencies = cb.dependencies.take();
        let used = avail.saturating_sub(cb.bytes);
        budget.bytes = before.saturating_sub(used);
        slice_budget.bytes = slice_budget.bytes.saturating_sub(used);
        let record = match record {
            BudgetedRead::Found(r) => r,
            BudgetedRead::Missing => continue,
            BudgetedRead::Exhausted => {
                within_bytes = false;
                break;
            }
        };
        let values: BTreeMap<_, _> = record
            .values
            .into_iter()
            .filter(|(_, v)| !v.is_null())
            .collect();
        if !query.matches(&values) {
            continue;
        }
        let item = SliceItem {
            object_type: record.object_type,
            version: reader.version(world, &query.object_type, &id)?,
            key: id,
            values,
        };
        bytes =
            bytes.saturating_add(u64::try_from(canonical_json(&item)?.len()).unwrap_or(u64::MAX));
        if bytes > limits.max_canonical_bytes {
            within_bytes = false;
            break;
        }
        items.push(item);
    }
    let complete = within_bytes && (exhausted || items.len() >= limit);
    Ok(SliceResult {
        items,
        complete,
        commit_seq,
    })
}
