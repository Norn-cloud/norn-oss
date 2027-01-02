use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{Arc, Mutex, PoisonError};

use norn_ir::{RuntimeObject, RuntimeValue};

use crate::bucket_sums::{BucketSum, Placed, Totals, joined_buckets, new_bucket, write_record};
use crate::count_groups::{CountedAt, ShownAt, counted_after_commit, counted_now, shown_now};
use crate::engine::SqlEngine;
use crate::error::CellError;
use crate::kept_count::{RecordGroup, counted_type, written_records};
use crate::read::{ClassifiedRecord, HostReader};
use crate::store::CommitBatch;
use crate::{HostStore, MAIN_WORLD, ObjectRecord};

const FILL_WINDOW: usize = if cfg!(test) { 50 } else { 128 };
const BUCKETS_PER_GROUP: usize = if cfg!(test) { 64 } else { 512 };
const BUCKETS: usize = 65_536;
const TALLIES_PER_TYPE: usize = 16;
const TALLIES: usize = 64;
const BUCKET_BYTES: usize = 1_024;
const UNMARKED: usize = 4_096;
pub const AMOUNT_BYTES: usize = 40;
const LARGEST_AMOUNT: u128 = 10_u128.pow(33);
const NULL_BYTES: usize = 4;
const TRUE_BYTES: usize = 4;
const FALSE_BYTES: usize = 5;
const STRING_FRAME_BYTES: usize = 2;
const CONTAINER_FRAME_BYTES: usize = 2;
const ARRAY_ITEM_BYTES: usize = 1;
const OBJECT_ENTRY_BYTES: usize = 4;
const MARKING_FIELD_BYTES: usize = 4;
const MARKING_ID_BYTES: usize = 3;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct TallyPlan {
    pub object_type: String,
    pub keys: BTreeSet<String>,
    pub sums: BTreeMap<String, Option<u8>>,
    pub marked: BTreeSet<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub(crate) struct Bucket {
    pub(crate) values: RuntimeObject,
    pub(crate) markings: BTreeMap<String, Vec<String>>,
    pub(crate) unreadable: bool,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct Lists {
    records: Vec<BucketSum>,
    sums: BTreeMap<String, Vec<BucketSum>>,
}

#[derive(Debug, Clone)]
pub(crate) struct Buckets {
    places: HashMap<Arc<Bucket>, usize>,
    shown: Vec<Option<Arc<Bucket>>>,
    free: Vec<usize>,
    lists: Lists,
}

#[derive(Debug, Clone)]
pub(crate) struct Kept {
    pub(crate) examined: u64,
    groups: BTreeMap<Arc<RecordGroup>, Option<Arc<Buckets>>>,
    size: usize,
    room: usize,
    pub(crate) too_large: bool,
}

type Marked = (RecordGroup, BTreeMap<String, Vec<String>>);

struct Seen {
    record: ObjectRecord,
    marked: Option<Marked>,
}

type SeenRecords = BTreeMap<String, Seen>;
type Moves = Vec<(Option<Seen>, Option<Seen>)>;

struct Place {
    group: RecordGroup,
    bucket: Arc<Bucket>,
    amounts: BTreeMap<String, Option<i128>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Filled {
    Until(Option<String>),
    Failed { again: u64 },
    All,
}

#[derive(Debug)]
struct Root {
    tallies: BTreeMap<Arc<TallyPlan>, Arc<Kept>>,
    filled: Filled,
    unmarked: BTreeSet<String>,
    pause: u64,
}

#[derive(Debug, Default)]
pub(crate) struct KeptTallies {
    external: Option<u64>,
    opened: Option<u64>,
    rules: String,
    at: Option<CountedAt>,
    planned: bool,
    follows: bool,
    roots: BTreeMap<String, Root>,
}

#[derive(Debug)]
pub(crate) struct Shown {
    label: ShownAt,
    rules: String,
    tallies: BTreeMap<Arc<TallyPlan>, Arc<Kept>>,
}

pub(crate) type ShownTallies = Arc<Mutex<Option<Arc<Shown>>>>;

pub(crate) struct Before {
    records: BTreeMap<String, (BTreeSet<String>, SeenRecords)>,
    at: CountedAt,
}

pub(crate) struct After {
    moves: BTreeMap<String, Moves>,
    at: CountedAt,
}

fn amount(value: Option<&RuntimeValue>, scale: Option<u8>) -> Result<Option<i128>, ()> {
    let Some(value) = value.filter(|value| **value != RuntimeValue::Null) else {
        return Ok(None);
    };
    if value_bytes(value, AMOUNT_BYTES).is_none() {
        return Err(());
    }
    match scale {
        None => value.as_i64().map(i128::from),
        Some(scale) => value.as_decimal().and_then(|value| {
            let digits = u32::from(scale).checked_sub(value.scale())?;
            value.mantissa().checked_mul(10_i128.checked_pow(digits)?)
        }),
    }
    .filter(|amount| amount.unsigned_abs() <= LARGEST_AMOUNT)
    .map(Some)
    .ok_or(())
}

fn add_bytes(total: usize, extra: usize, limit: usize) -> Option<usize> {
    total.checked_add(extra).filter(|next| *next <= limit)
}

fn add_value_bytes<'a>(
    mut total: usize,
    root: &'a RuntimeValue,
    limit: usize,
    stack: &mut Vec<&'a RuntimeValue>,
) -> Option<usize> {
    let mut current = root;
    loop {
        match current {
            RuntimeValue::Null => {
                total = add_bytes(total, NULL_BYTES, limit)?;
            }
            RuntimeValue::Bool(flag) => {
                let bytes = if *flag { TRUE_BYTES } else { FALSE_BYTES };
                total = add_bytes(total, bytes, limit)?;
            }
            RuntimeValue::Number(number) => {
                let mut buf = [0_u8; AMOUNT_BYTES];
                let bytes = number.format_to_buf(&mut buf).len();
                total = add_bytes(total, bytes, limit)?;
            }
            RuntimeValue::String(text) => {
                total = add_bytes(total, STRING_FRAME_BYTES, limit)?;
                total = add_bytes(total, text.len(), limit)?;
            }
            RuntimeValue::Array(values) => {
                let items = values.len().checked_mul(ARRAY_ITEM_BYTES)?;
                total = add_bytes(total, CONTAINER_FRAME_BYTES, limit)?;
                total = add_bytes(total, items, limit)?;
                stack.extend(values);
            }
            RuntimeValue::Object(entries) => {
                let slots = entries.len().checked_mul(OBJECT_ENTRY_BYTES)?;
                total = add_bytes(total, CONTAINER_FRAME_BYTES, limit)?;
                total = add_bytes(total, slots, limit)?;
                for (key, value) in entries {
                    total = add_bytes(total, key.len(), limit)?;
                    stack.push(value);
                }
            }
        }
        let Some(next) = stack.pop() else {
            return Some(total);
        };
        current = next;
    }
}

fn value_bytes(value: &RuntimeValue, limit: usize) -> Option<usize> {
    let mut stack = Vec::new();
    add_value_bytes(0, value, limit, &mut stack)
}

fn bucket_bytes(bucket: &Bucket, limit: usize) -> Option<usize> {
    let value_slots = bucket.values.len().checked_mul(OBJECT_ENTRY_BYTES)?;
    let marking_slots = bucket.markings.len().checked_mul(MARKING_FIELD_BYTES)?;
    let mut total = add_bytes(0, value_slots, limit)?;
    total = add_bytes(total, marking_slots, limit)?;
    let mut stack = Vec::new();
    for (key, value) in &bucket.values {
        total = add_bytes(total, key.len(), limit)?;
        total = add_value_bytes(total, value, limit, &mut stack)?;
    }
    for (property, ids) in &bucket.markings {
        total = add_bytes(total, property.len(), limit)?;
        let id_slots = ids.len().checked_mul(MARKING_ID_BYTES)?;
        total = add_bytes(total, id_slots, limit)?;
        for id in ids {
            total = add_bytes(total, id.len(), limit)?;
        }
    }
    Some(total)
}

impl TallyPlan {
    fn place(&self, seen: &Seen) -> Option<Place> {
        let (group, markings) = seen.marked.as_ref()?;
        let read = self
            .sums
            .iter()
            .map(|(name, scale)| {
                amount(seen.record.values.get(name), *scale).map(|amount| (name.clone(), amount))
            })
            .collect::<Result<BTreeMap<_, _>, ()>>();
        let bucket = Bucket {
            values: self
                .keys
                .iter()
                .filter_map(|name| Some((name.clone(), seen.record.values.get(name)?.clone())))
                .collect(),
            markings: markings
                .iter()
                .filter(|(name, ids)| !ids.is_empty() && self.marked.contains(*name))
                .map(|(name, ids)| (name.clone(), ids.clone()))
                .collect(),
            unreadable: read.is_err(),
        };
        Some(Place {
            group: group.clone(),
            bucket: Arc::new(bucket),
            amounts: read.unwrap_or_default(),
        })
    }
}

impl Place {
    fn at(&self, bucket: usize, property: Option<&str>) -> Placed {
        Placed {
            bucket,
            value: property.and_then(|name| self.amounts.get(name).copied().flatten()),
        }
    }
}

impl Lists {
    pub(crate) fn new(plan: &TallyPlan) -> Self {
        let names = plan.sums.keys().cloned();
        Self {
            records: Vec::new(),
            sums: names.map(|name| (name, Vec::new())).collect(),
        }
    }

    pub(crate) fn total(&self, property: Option<&str>, at: &[usize]) -> Option<Totals> {
        let kept = match property {
            None => &self.records,
            Some(name) => self.sums.get(name)?,
        };
        Some(BucketSum::totals(joined_buckets(kept, at)?))
    }

    fn opened(&mut self) -> Option<usize> {
        let at = new_bucket(&mut self.records);
        self.sums
            .values_mut()
            .all(|sums| new_bucket(sums) == at)
            .then_some(at)
    }

    fn write(&mut self, from: Option<(usize, &Place)>, into: Option<(usize, &Place)>) -> bool {
        let placed = |found: Option<(usize, &Place)>, property: Option<&str>| {
            found.map(|(at, place)| place.at(at, property))
        };
        write_record(&mut self.records, placed(from, None), placed(into, None))
            && self.sums.iter_mut().all(|(name, sums)| {
                write_record(sums, placed(from, Some(name)), placed(into, Some(name)))
            })
    }

    fn copy_from(&mut self, other: &Self, at: usize) -> Option<()> {
        self.records.push(*other.records.get(at)?);
        for (name, sums) in &mut self.sums {
            sums.push(*other.sums.get(name)?.get(at)?);
        }
        Some(())
    }
}

impl Buckets {
    fn find(&self, place: &Place) -> Option<usize> {
        bucket_bytes(&place.bucket, BUCKET_BYTES)?;
        self.places.get(&place.bucket).copied()
    }

    fn takes(&self, place: &Place) -> bool {
        bucket_bytes(&place.bucket, BUCKET_BYTES).is_some()
            && (self.places.len() < BUCKETS_PER_GROUP || self.places.contains_key(&place.bucket))
    }

    fn opened(&mut self, place: &Place) -> Option<usize> {
        bucket_bytes(&place.bucket, BUCKET_BYTES)?;
        if let Some(&at) = self.places.get(&place.bucket) {
            return Some(at);
        }
        let at = if let Some(at) = self.free.pop() {
            at
        } else {
            self.shown.push(None);
            self.lists.opened()?
        };
        *self.shown.get_mut(at)? = Some(Arc::clone(&place.bucket));
        self.places.insert(Arc::clone(&place.bucket), at);
        Some(at)
    }

    fn close_if_empty(&mut self, at: usize, place: &Place) -> bool {
        let empty = |kept: &Vec<BucketSum>| kept.get(at) == Some(&BucketSum::default());
        if !empty(&self.lists.records) {
            return true;
        }
        match self.shown.get_mut(at) {
            Some(bucket) if self.lists.sums.values().all(empty) => {
                *bucket = None;
                self.places.remove(&place.bucket);
                self.free.push(at);
                true
            }
            Some(_) | None => false,
        }
    }

    fn write(&mut self, before: Option<&Place>, after: Option<&Place>) -> bool {
        let from = before.map(|place| (self.find(place), place));
        let into = after.map(|place| (self.opened(place), place));
        let (from, into) = match (from, into) {
            (Some((None, _)), _) | (_, Some((None, _))) => return false,
            (from, into) => {
                let found = |(at, place): (Option<usize>, _)| at.map(|at| (at, place));
                (from.and_then(found), into.and_then(found))
            }
        };
        self.lists.write(from, into)
            && from.is_none_or(|(at, place)| self.close_if_empty(at, place))
    }

    pub(crate) fn copied_to(&self, lists: &mut Lists) -> Result<Option<Vec<&Bucket>>, CellError> {
        self.shown
            .iter()
            .enumerate()
            .filter_map(|(at, bucket)| Some((at, bucket.as_deref()?)))
            .map(|(at, bucket)| {
                lists
                    .copy_from(&self.lists, at)
                    .ok_or(CellError::OutOfRange("kept total"))?;
                Ok((!bucket.unreadable).then_some(bucket))
            })
            .collect()
    }
}

impl Kept {
    const fn within(room: usize) -> Self {
        Self {
            examined: 0,
            groups: BTreeMap::new(),
            size: 0,
            room,
            too_large: false,
        }
    }

    pub(crate) fn groups(&self) -> impl Iterator<Item = (&RecordGroup, Option<&Buckets>)> {
        self.groups
            .iter()
            .map(|(group, buckets)| (group.as_ref(), buckets.as_deref()))
    }

    fn size_of(&self, group: &RecordGroup) -> usize {
        self.groups.get(group).map_or(0, |buckets| {
            buckets
                .as_ref()
                .map_or(1, |buckets| buckets.shown.len().max(1))
        })
    }

    fn write(&mut self, plan: &TallyPlan, before: Option<&Place>, after: Option<&Place>) -> bool {
        match (before, after) {
            (Some(old), Some(new)) if old.group == new.group => {
                self.write_in(plan, &new.group, before, after)
            }
            _ => {
                before.is_none_or(|place| self.write_in(plan, &place.group, before, None))
                    && after.is_none_or(|place| self.write_in(plan, &place.group, None, after))
            }
        }
    }

    fn write_in(
        &mut self,
        plan: &TallyPlan,
        group: &RecordGroup,
        before: Option<&Place>,
        after: Option<&Place>,
    ) -> bool {
        if self.too_large {
            return true;
        }
        let others = self.size.saturating_sub(self.size_of(group));
        let written = self.write_group(plan, group, before, after);
        self.size = others.saturating_add(self.size_of(group));
        if self.size > self.room {
            self.groups.clear();
            self.size = 0;
            self.too_large = true;
        }
        written
    }

    fn write_group(
        &mut self,
        plan: &TallyPlan,
        group: &RecordGroup,
        before: Option<&Place>,
        after: Option<&Place>,
    ) -> bool {
        if !self.groups.contains_key(group) {
            let empty = Buckets {
                places: HashMap::new(),
                shown: Vec::new(),
                free: Vec::new(),
                lists: Lists::new(plan),
            };
            self.groups
                .insert(Arc::new(group.clone()), Some(Arc::new(empty)));
        }
        let Some(Some(kept)) = self.groups.get_mut(group) else {
            return true;
        };
        if after.is_some_and(|place| !kept.takes(place)) {
            self.groups.insert(Arc::new(group.clone()), None);
            return true;
        }
        let kept = Arc::make_mut(kept);
        let written = kept.write(before, after);
        if kept.places.is_empty() {
            self.groups.remove(group);
        }
        written
    }
}

impl Root {
    fn covers(&self, id: &str) -> bool {
        match &self.filled {
            Filled::All => true,
            Filled::Until(last) => last.as_ref().is_some_and(|last| id <= last.as_str()),
            Filled::Failed { .. } => false,
        }
    }

    fn failed(&mut self, commit: u64) {
        self.unmarked.clear();
        for kept in self.tallies.values_mut() {
            *kept = Arc::new(Kept::within(kept.room));
        }
        self.filled = Filled::Failed {
            again: commit.saturating_add(self.pause),
        };
        self.pause = self.pause.saturating_mul(2).max(1);
    }

    fn write<E: SqlEngine>(
        &mut self,
        reader: &HostReader<'_, E>,
        before: Option<&Seen>,
        after: Option<&Seen>,
    ) -> Result<(), CellError> {
        let unmarked = |seen: &&Seen| seen.marked.is_none();
        if let Some(seen) = before.filter(unmarked) {
            self.unmarked.remove(&seen.record.id);
        }
        if let Some(seen) = after.filter(unmarked) {
            self.unmarked.insert(seen.record.id.clone());
            if self.unmarked.len() > UNMARKED {
                return Err(CellError::OutOfRange("records without readable markings"));
            }
        }
        for (plan, kept) in &mut self.tallies {
            let counted = |seen: &&Seen| {
                let object_type = &seen.record.object_type;
                reader.model().is_a(object_type, &plan.object_type)
            };
            let (before, after) = (before.filter(counted), after.filter(counted));
            if before.is_none() && after.is_none() {
                continue;
            }
            let kept = Arc::make_mut(kept);
            let place = |seen: Option<&Seen>| seen.and_then(|seen| plan.place(seen));
            kept.examined = kept
                .examined
                .checked_sub(u64::from(before.is_some()))
                .and_then(|others| others.checked_add(u64::from(after.is_some())))
                .filter(|_| kept.write(plan, place(before).as_ref(), place(after).as_ref()))
                .ok_or(CellError::OutOfRange("kept total"))?;
        }
        Ok(())
    }
}

impl KeptTallies {
    fn restarted(&self) -> Self {
        Self {
            follows: self.follows,
            ..Self::default()
        }
    }

    fn untouched(&self, external: Option<u64>, rules: &str, now: CountedAt) -> bool {
        external.is_some()
            && self.external == external
            && self.rules == rules
            && self.at.is_some_and(|kept| counted_now(kept, now))
    }

    fn tally(&self, root: &str, plan: &TallyPlan) -> Option<&Arc<Kept>> {
        self.roots
            .get(root)
            .filter(|root| root.filled == Filled::All)?
            .tallies
            .get(plan)
    }

    fn label(&self) -> Option<ShownAt> {
        Some(ShownAt {
            counted: self.at?,
            opened: self.opened?,
        })
    }

    fn shown(&self) -> Option<Arc<Shown>> {
        let tallies = self
            .roots
            .values()
            .filter(|root| root.filled == Filled::All)
            .flat_map(|root| &root.tallies)
            .map(|(plan, kept)| (Arc::clone(plan), Arc::clone(kept)))
            .collect::<BTreeMap<_, _>>();
        if tallies.is_empty() {
            return None;
        }
        Some(Arc::new(Shown {
            label: self.label()?,
            rules: self.rules.clone(),
            tallies,
        }))
    }

    fn adopted(&self, shown: &Shown, plan: &TallyPlan) -> Option<Arc<Kept>> {
        let same_state = self.rules == shown.rules && shown_now(shown.label, self.label()?);
        same_state
            .then(|| shown.tallies.get(plan).map(Arc::clone))
            .flatten()
    }

    fn unfilled(&self) -> Option<(String, Option<String>)> {
        self.roots
            .iter()
            .find_map(|(name, root)| match &root.filled {
                Filled::Until(last) => Some((name.clone(), last.clone())),
                Filled::Failed { again } => self
                    .at
                    .filter(|at| at.commit >= *again)
                    .map(|_| (name.clone(), None)),
                Filled::All => None,
            })
    }
}

impl<E: SqlEngine> HostReader<'_, E> {
    fn seen(&self, records: Vec<ObjectRecord>) -> Result<SeenRecords, CellError> {
        let found = self
            .classified_records(MAIN_WORLD, &records.iter().collect::<Vec<_>>())?
            .into_iter()
            .map(|check| self.seen_as(check))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(records
            .into_iter()
            .zip(found)
            .map(|(record, marked)| (record.id.clone(), Seen { record, marked }))
            .collect())
    }

    fn seen_as(&self, check: ClassifiedRecord<'_>) -> Result<Option<Marked>, CellError> {
        let Some(fields) = check.markings else {
            return Ok(None);
        };
        let mut markings = check.occurrence;
        for property in self.identity_properties(&check.record.object_type)? {
            let Some(ids) = fields.get(&property) else {
                return Ok(None);
            };
            markings.extend(ids.iter().cloned());
        }
        let group = RecordGroup {
            object_type: check.record.object_type.clone(),
            scope: check.record.scope.clone(),
            markings,
        };
        Ok(Some((group, fields)))
    }

    fn seen_in(&self, root: &str, ids: &BTreeSet<String>) -> Result<SeenRecords, CellError> {
        let ids = ids.iter().map(String::as_str).collect::<Vec<_>>();
        self.seen(self.governed_objects(MAIN_WORLD, root, &ids)?)
    }
}

impl<E: SqlEngine> HostStore<E> {
    fn refresh_kept_tallies(&self, commit: u64) -> Result<CountedAt, CellError> {
        let (external, opened) = self.conn.outside_writes()?.unzip();
        let rules = self.counting_rules()?;
        let now = self.counted_at(commit)?;
        let mut kept = self.kept_tallies.borrow_mut();
        let untouched = kept.untouched(external, &rules, now);
        if untouched && kept.opened == opened {
            return Ok(now);
        }
        if untouched {
            kept.opened = opened;
        } else {
            *kept = KeptTallies {
                external,
                opened,
                rules,
                at: Some(now),
                ..kept.restarted()
            };
        }
        drop(kept);
        self.show_tallies();
        Ok(now)
    }

    pub(crate) fn show_tallies(&self) {
        let kept = self.kept_tallies.borrow();
        if kept.follows && Arc::strong_count(&self.shown_tallies) > 1 {
            *self
                .shown_tallies
                .lock()
                .unwrap_or_else(PoisonError::into_inner) = kept.shown();
        }
    }

    pub fn wants_tally_plans(&self) -> Result<bool, CellError> {
        let reader = self.served_reader();
        reader.check_live()?;
        if self.fork.is_some() || self.conn.external_data_version()?.is_none() {
            return Ok(false);
        }
        self.conn.read_snapshot(|| {
            self.refresh_kept_tallies(reader.head_commit_seq()?)?;
            Ok(!self.kept_tallies.borrow().planned)
        })
    }

    pub fn plan_tallies(
        &self,
        definitions: Option<&(u64, String)>,
        plans: Vec<TallyPlan>,
    ) -> Result<(), CellError> {
        if !self.wants_tally_plans()? {
            return Ok(());
        }
        let reader = self.served_reader();
        if reader.active_definitions_identity()?.as_ref() != definitions {
            return Ok(());
        }
        let mut taken = BTreeMap::<String, BTreeSet<TallyPlan>>::new();
        let mut count = 0_usize;
        for plan in plans {
            if count == TALLIES
                || !counted_type(&plan.object_type)
                || !self.model.has_type(&plan.object_type)
            {
                continue;
            }
            let root = reader.root_type(&plan.object_type)?.to_owned();
            let taken = taken.entry(root).or_default();
            if taken.len() < TALLIES_PER_TYPE && taken.insert(plan) {
                count = count.saturating_add(1);
            }
        }
        let room = BUCKETS.checked_div(count).unwrap_or_default();
        let kept = Arc::new(Kept::within(room));
        let states = taken
            .into_iter()
            .map(|(name, plans)| {
                let tallies = plans
                    .into_iter()
                    .map(|plan| (Arc::new(plan), Arc::clone(&kept)))
                    .collect();
                let root = Root {
                    tallies,
                    filled: Filled::Until(None),
                    unmarked: BTreeSet::new(),
                    pause: 0,
                };
                (name, root)
            })
            .collect();
        let mut kept = self.kept_tallies.borrow_mut();
        kept.planned = true;
        kept.follows = true;
        kept.roots = states;
        Ok(())
    }

    pub(crate) fn has_unplanned_tallies(&self) -> bool {
        let kept = self.kept_tallies.borrow();
        self.fork.is_none() && kept.follows && !kept.planned
    }

    pub(crate) fn has_unfilled_tallies(&self) -> bool {
        self.fork.is_none() && self.kept_tallies.borrow().unfilled().is_some()
    }

    pub(crate) fn fill_next_tallies(&self) -> Result<bool, CellError> {
        if !self.has_unfilled_tallies() {
            return Ok(false);
        }
        let reader = self.unshared_reader();
        reader.check_live()?;
        self.conn.read_snapshot(|| {
            let now = self.refresh_kept_tallies(reader.head_commit_seq()?)?;
            let next = self.kept_tallies.borrow().unfilled();
            let Some((name, last)) = next else {
                return Ok(true);
            };
            let read = reader
                .governed_objects_after(MAIN_WORLD, &name, last.as_deref(), FILL_WINDOW)
                .and_then(|records| {
                    #[cfg(test)]
                    crate::test_door::fail_the_fill()?;
                    let last = records.last().map(|record| record.id.clone());
                    let ended = records.len() < FILL_WINDOW;
                    Ok((reader.seen(records)?, last, ended))
                });
            let mut kept = self.kept_tallies.borrow_mut();
            let Some(root) = kept.roots.get_mut(&name) else {
                return Ok(true);
            };
            let filled = read.and_then(|(seen, last, ended)| {
                for record in seen.values() {
                    root.write(&reader, None, Some(record))?;
                }
                root.filled = if ended {
                    Filled::All
                } else {
                    Filled::Until(last)
                };
                Ok(())
            });
            if let Err(error) = filled {
                root.failed(now.commit);
                self.report_untallied(&error);
            }
            let ended = root.filled == Filled::All;
            drop(kept);
            if ended {
                self.show_tallies();
            }
            Ok(true)
        })
    }

    pub(crate) fn tallied_before_write(
        &self,
        reader: &HostReader<'_, E>,
        batch: &CommitBatch,
        commit: u64,
    ) -> Option<Before> {
        if self.fork.is_some() || !self.kept_tallies.borrow().planned {
            return None;
        }
        self.tallied_targets(reader, batch, commit)
            .map_err(|error| self.report_untallied(&error))
            .ok()
    }

    fn tallied_targets(
        &self,
        reader: &HostReader<'_, E>,
        batch: &CommitBatch,
        commit: u64,
    ) -> Result<Before, CellError> {
        let at = self.refresh_kept_tallies(commit)?;
        let mut touched = BTreeMap::<String, BTreeSet<String>>::new();
        if batch.world == MAIN_WORLD {
            let kept = self.kept_tallies.borrow();
            for (object_type, id) in written_records::<E>(batch) {
                let root = reader.root_type(object_type)?;
                if kept.roots.get(root).is_some_and(|state| state.covers(id)) {
                    touched
                        .entry(root.to_owned())
                        .or_default()
                        .insert(id.to_owned());
                }
            }
        }
        let records = touched
            .into_iter()
            .map(|(root, ids)| {
                let seen = reader.seen_in(&root, &ids)?;
                let kept = self.kept_tallies.borrow();
                let unmarked = kept.roots.get(&root).map(|state| &state.unmarked);
                let counted_so = |(id, seen): (&String, &Seen)| {
                    seen.marked.is_none() == unmarked.is_some_and(|ids| ids.contains(id))
                };
                if !seen.iter().all(counted_so) {
                    return Err(CellError::OutOfRange("record that was counted"));
                }
                Ok((root, (ids, seen)))
            })
            .collect::<Result<_, CellError>>()?;
        Ok(Before { records, at })
    }

    pub(crate) fn tallied_after_write(
        &self,
        reader: &HostReader<'_, E>,
        before: Before,
    ) -> Option<After> {
        let read = |before: Before| -> Result<After, CellError> {
            let at = counted_after_commit(before.at).ok_or(CellError::OutOfRange("commit_seq"))?;
            let moves = before
                .records
                .into_iter()
                .map(|(root, (ids, mut old))| {
                    let mut new = reader.seen_in(&root, &ids)?;
                    let moves = ids
                        .iter()
                        .map(|id| (old.remove(id), new.remove(id)))
                        .collect();
                    Ok((root, moves))
                })
                .collect::<Result<_, CellError>>()?;
            Ok(After { moves, at })
        };
        read(before)
            .map_err(|error| self.report_untallied(&error))
            .ok()
    }

    pub(crate) fn keep_tallies(&self, after: Option<After>) {
        let reader = self.served_reader();
        let mut shown = self
            .shown_tallies
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        drop(shown.take());
        let mut kept = self.kept_tallies.borrow_mut();
        let Some(after) = after else {
            *kept = kept.restarted();
            return;
        };
        for (name, moves) in after.moves {
            let Some(root) = kept.roots.get_mut(&name) else {
                continue;
            };
            let written = moves
                .iter()
                .try_for_each(|(before, now)| root.write(&reader, before.as_ref(), now.as_ref()));
            if let Err(error) = written {
                root.failed(after.at.commit);
                self.report_untallied(&error);
            }
        }
        kept.at = Some(after.at);
        if Arc::strong_count(&self.shown_tallies) > 1 {
            *shown = kept.shown();
        }
    }

    pub(crate) fn kept_tally(&self, plan: &TallyPlan) -> Result<Option<Arc<Kept>>, CellError> {
        let reader = self.served_reader();
        reader.check_live()?;
        if self.fork.is_some() || !self.model.has_type(&plan.object_type) {
            return Ok(None);
        }
        self.refresh_kept_tallies(reader.head_commit_seq()?)?;
        let kept = self.kept_tallies.borrow();
        let tally = if kept.follows {
            let root = reader.root_type(&plan.object_type)?;
            kept.tally(root, plan).map(Arc::clone)
        } else {
            let shown = self
                .shown_tallies
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone();
            shown.and_then(|shown| kept.adopted(&shown, plan))
        };
        Ok(tally.filter(|kept| !kept.too_large))
    }

    fn report_untallied(&self, error: &CellError) {
        let _reported = self.enforce_invariant_failed_fmt(
            "CELL-KEPT-TALLY-1",
            format_args!("kept totals could not follow the records and start again: {error}"),
        );
    }
}

#[cfg(all(test, kernel_trace))]
pub(crate) struct Progress {
    pub(crate) portions: usize,
    pub(crate) sum: i128,
    pub(crate) at: Option<(u64, u64)>,
}

#[cfg(all(test, kernel_trace))]
impl<E: SqlEngine> HostStore<E> {
    pub(crate) fn kept_progress(
        &self,
        plan: &TallyPlan,
        property: &str,
    ) -> Result<Progress, CellError> {
        let root = self.read().root_type(&plan.object_type)?.to_owned();
        let kept = self.kept_tallies.borrow();
        let root = kept.roots.get(&root);
        let portions = root.map_or(0, |root| match &root.filled {
            Filled::Until(None) | Filled::Failed { .. } => 0,
            Filled::Until(Some(_)) => 1,
            Filled::All => 2,
        });
        let sum = root
            .and_then(|root| root.tallies.get(plan))
            .into_iter()
            .flat_map(|kept| kept.groups.values().flatten())
            .try_fold(0_i128, |sum, kept| {
                let every = (0..kept.shown.len()).collect::<Vec<_>>();
                sum.checked_add(kept.lists.total(Some(property), &every)?.sum?)
            })
            .ok_or(CellError::OutOfRange("kept total"))?;
        let at = kept
            .at
            .filter(|_| kept.planned)
            .and_then(|at| Some((at.commit, kept.opened?)));
        Ok(Progress { portions, sum, at })
    }
}

#[cfg(test)]
mod tests {
    use norn_ir::Decimal;

    use super::*;
    use crate::hegel_support::{TestCase, assert_hegel, draw};

    fn test_plan() -> TallyPlan {
        TallyPlan {
            object_type: "desk.Paper".to_owned(),
            keys: BTreeSet::from(["code".to_owned()]),
            sums: BTreeMap::from([("hours".to_owned(), None)]),
            marked: BTreeSet::new(),
        }
    }

    fn empty_buckets(plan: &TallyPlan) -> Buckets {
        Buckets {
            places: HashMap::new(),
            shown: Vec::new(),
            free: Vec::new(),
            lists: Lists::new(plan),
        }
    }

    fn place_with(
        plan: &TallyPlan,
        values: RuntimeObject,
        markings: BTreeMap<String, Vec<String>>,
    ) -> Place {
        Place {
            group: RecordGroup {
                object_type: plan.object_type.clone(),
                scope: "main".to_owned(),
                markings: BTreeSet::new(),
            },
            bucket: Arc::new(Bucket {
                values,
                markings,
                unreadable: false,
            }),
            amounts: BTreeMap::from([("hours".to_owned(), Some(1))]),
        }
    }

    fn nested_value(depth: usize, kind: u8, leaf: RuntimeValue) -> RuntimeValue {
        let mut current = leaf;
        for step in 0..depth {
            let as_object = match kind {
                0 => false,
                1 => true,
                _ => step.is_multiple_of(2),
            };
            current = if as_object {
                let mut entries = RuntimeObject::new();
                entries.insert(String::new(), current);
                RuntimeValue::Object(entries)
            } else {
                RuntimeValue::Array(vec![current])
            };
        }
        current
    }

    fn drain_place(place: Place) {
        if let Ok(bucket) = Arc::try_unwrap(place.bucket) {
            let mut stack = bucket.values.into_values().collect::<Vec<_>>();
            while let Some(node) = stack.pop() {
                match node {
                    RuntimeValue::Array(items) => stack.extend(items),
                    RuntimeValue::Object(entries) => stack.extend(entries.into_values()),
                    RuntimeValue::Null
                    | RuntimeValue::Bool(_)
                    | RuntimeValue::Number(_)
                    | RuntimeValue::String(_) => {}
                }
            }
        }
    }

    fn oracle_scalar_bytes(value: &RuntimeValue) -> Option<usize> {
        match value {
            RuntimeValue::Null => Some(NULL_BYTES),
            RuntimeValue::Bool(true) => Some(TRUE_BYTES),
            RuntimeValue::Bool(false) => Some(FALSE_BYTES),
            RuntimeValue::Number(number) => Some(number.canonical().len()),
            RuntimeValue::String(text) => Some(STRING_FRAME_BYTES.saturating_add(text.len())),
            RuntimeValue::Array(_) | RuntimeValue::Object(_) => None,
        }
    }

    fn a_tally_holds_no_more_than_its_room(tc: &TestCase) {
        let plan = test_plan();
        let mut kept = Kept::within(draw(tc, 1..200_usize));
        let mut stored = Vec::<Place>::new();
        for _ in 0..draw(tc, 1..12_usize) {
            let kind = draw(tc, 0..4_u8);
            for _ in 0..draw(tc, 1..80_usize) {
                let before = (kind < 2 && !stored.is_empty())
                    .then(|| stored.swap_remove(draw(tc, 0..stored.len())));
                let after = (kind > 0).then(|| {
                    let bytes = if draw(tc, 0..40_u8) == 0 {
                        BUCKET_BYTES
                    } else {
                        0
                    };
                    let code = format!("{}{}", "c".repeat(bytes), draw(tc, 0..90_u8));
                    let values = [("code".to_owned(), RuntimeValue::from(code.as_str()))];
                    Place {
                        group: RecordGroup {
                            object_type: plan.object_type.clone(),
                            scope: draw(tc, 0..6_u8).to_string(),
                            markings: BTreeSet::new(),
                        },
                        bucket: Arc::new(Bucket {
                            values: values.into_iter().collect(),
                            ..Bucket::default()
                        }),
                        amounts: BTreeMap::from([("hours".to_owned(), Some(1))]),
                    }
                });
                assert!(kept.write(&plan, before.as_ref(), after.as_ref()));
                stored.extend(after);
                let held = kept.groups().map(|(_, buckets)| {
                    buckets.map_or(1, |buckets| {
                        assert_eq!(buckets.lists.records.len(), buckets.shown.len());
                        buckets.lists.records.len()
                    })
                });
                assert_eq!(kept.size, held.sum::<usize>());
                assert!(kept.size <= kept.room);
                assert!(!kept.too_large || kept.groups.is_empty());
            }
        }
    }

    fn assert_bucket_refused(buckets: &mut Buckets, place: &Place) {
        assert!(bucket_bytes(&place.bucket, BUCKET_BYTES).is_none());
        assert!(buckets.find(place).is_none());
        assert!(!buckets.takes(place));
        assert!(!buckets.write(None, Some(place)));
        assert!(!buckets.write(Some(place), None));
    }

    fn assert_kept_refuses_in_populated_group(plan: &TallyPlan, resident: &Place, place: &Place) {
        let mut kept = Kept::within(BUCKETS_PER_GROUP);
        assert!(kept.write(plan, None, Some(resident)));
        assert!(!kept.write(plan, Some(place), None));
        assert!(kept.write(plan, Some(place), Some(place)));
        assert!(
            kept.groups()
                .all(|(_, group_buckets)| group_buckets.is_none())
        );

        let mut kept_insert = Kept::within(BUCKETS_PER_GROUP);
        assert!(kept_insert.write(plan, None, Some(resident)));
        assert!(kept_insert.write(plan, None, Some(place)));
        assert!(
            kept_insert
                .groups()
                .all(|(_, group_buckets)| group_buckets.is_none())
        );
    }

    fn assert_oversized_values(
        tc: &TestCase,
        plan: &TallyPlan,
        resident: &Place,
        buckets: &mut Buckets,
        extra: usize,
    ) {
        let elem = match draw(tc, 0..3_u8) {
            0 => RuntimeValue::Null,
            1 => RuntimeValue::Bool(true),
            _ => RuntimeValue::Bool(false),
        };
        let array_len = match draw(tc, 0..3_u8) {
            0 => draw(tc, 220..500_usize),
            1 => BUCKET_BYTES.saturating_add(extra),
            _ => 100_000_usize,
        };
        let wide_array = place_with(
            plan,
            RuntimeObject::from([(
                "code".to_owned(),
                RuntimeValue::Array(vec![elem; array_len]),
            )]),
            BTreeMap::new(),
        );
        assert_bucket_refused(buckets, &wide_array);
        assert_kept_refuses_in_populated_group(plan, resident, &wide_array);

        let nested_key = "a".repeat(BUCKET_BYTES.saturating_add(extra));
        let nested_big_key = place_with(
            plan,
            RuntimeObject::from([(
                "code".to_owned(),
                RuntimeValue::Object(RuntimeObject::from([(nested_key, RuntimeValue::Null)])),
            )]),
            BTreeMap::new(),
        );
        assert_bucket_refused(buckets, &nested_big_key);

        let entry_count = draw(tc, 150..350_usize);
        let many_entries = (0..entry_count)
            .map(|index| (format!("k{index}"), RuntimeValue::Null))
            .collect::<RuntimeObject>();
        let wide_object = place_with(
            plan,
            RuntimeObject::from([("code".to_owned(), RuntimeValue::Object(many_entries))]),
            BTreeMap::new(),
        );
        assert_bucket_refused(buckets, &wide_object);

        let prop_big_key = place_with(
            plan,
            RuntimeObject::from([(
                "p".repeat(BUCKET_BYTES.saturating_add(extra)),
                RuntimeValue::Null,
            )]),
            BTreeMap::new(),
        );
        assert_bucket_refused(buckets, &prop_big_key);
    }

    fn assert_oversized_markings(
        tc: &TestCase,
        plan: &TallyPlan,
        buckets: &mut Buckets,
        extra: usize,
    ) {
        let long_marking_id = place_with(
            plan,
            RuntimeObject::from([("code".to_owned(), RuntimeValue::from("ok"))]),
            BTreeMap::from([(
                "code".to_owned(),
                vec!["m".repeat(BUCKET_BYTES.saturating_add(extra))],
            )]),
        );
        assert_bucket_refused(buckets, &long_marking_id);

        let long_marking_prop = place_with(
            plan,
            RuntimeObject::from([("code".to_owned(), RuntimeValue::from("ok"))]),
            BTreeMap::from([(
                "p".repeat(BUCKET_BYTES.saturating_add(extra)),
                vec!["m".to_owned()],
            )]),
        );
        assert_bucket_refused(buckets, &long_marking_prop);

        let marking_count = draw(tc, 350..600_usize);
        let marking_text = if draw(tc, 0..2_u8) == 0 {
            String::new()
        } else {
            "m".to_owned()
        };
        let many_markings = place_with(
            plan,
            RuntimeObject::from([("code".to_owned(), RuntimeValue::from("ok"))]),
            BTreeMap::from([("code".to_owned(), vec![marking_text; marking_count])]),
        );
        assert_bucket_refused(buckets, &many_markings);

        let half = BUCKET_BYTES.saturating_div(2).saturating_add(64);
        let combined = place_with(
            plan,
            RuntimeObject::from([("code".to_owned(), RuntimeValue::String("v".repeat(half)))]),
            BTreeMap::from([("code".to_owned(), vec!["m".repeat(half)])]),
        );
        assert_bucket_refused(buckets, &combined);
    }

    fn buckets_refuse_oversized_entries(tc: &TestCase) {
        let plan = test_plan();
        let mut buckets = empty_buckets(&plan);
        let resident = place_with(
            &plan,
            RuntimeObject::from([("code".to_owned(), RuntimeValue::from("ok"))]),
            BTreeMap::new(),
        );
        assert!(buckets.takes(&resident));
        assert!(buckets.write(None, Some(&resident)));
        assert!(buckets.takes(&resident));

        let extra = draw(tc, 1..256_usize);
        assert_oversized_values(tc, &plan, &resident, &mut buckets, extra);
        assert_oversized_markings(tc, &plan, &mut buckets, extra);

        for index in 1..BUCKETS_PER_GROUP {
            let fill = place_with(
                &plan,
                RuntimeObject::from([(
                    "code".to_owned(),
                    RuntimeValue::String(format!("f{index}")),
                )]),
                BTreeMap::new(),
            );
            assert!(buckets.takes(&fill));
            assert!(buckets.write(None, Some(&fill)));
        }
        assert!(buckets.takes(&resident));
        let overflow = place_with(
            &plan,
            RuntimeObject::from([("code".to_owned(), RuntimeValue::from("extra"))]),
            BTreeMap::new(),
        );
        assert!(!buckets.takes(&overflow));
        let oversized_at_full = place_with(
            &plan,
            RuntimeObject::from([(
                "code".to_owned(),
                RuntimeValue::Array(vec![RuntimeValue::Null; 250]),
            )]),
            BTreeMap::new(),
        );
        assert_bucket_refused(&mut buckets, &oversized_at_full);
    }

    fn deeply_nested_values_are_refused(tc: &TestCase) {
        let plan = test_plan();
        let mut buckets = empty_buckets(&plan);
        let resident = place_with(
            &plan,
            RuntimeObject::from([("code".to_owned(), RuntimeValue::from("ok"))]),
            BTreeMap::new(),
        );
        assert!(buckets.write(None, Some(&resident)));

        let depth = draw(tc, 8_000..10_000_usize);
        let kind = draw(tc, 0..3_u8);
        let leaf = match draw(tc, 0..4_u8) {
            0 => RuntimeValue::Null,
            1 => RuntimeValue::Bool(draw(tc, 0..2_u8) == 0),
            2 => RuntimeValue::from(draw(tc, -100_i64..=100_i64)),
            _ => RuntimeValue::from("x"),
        };
        let nested = nested_value(depth, kind, leaf);
        assert!(value_bytes(&nested, BUCKET_BYTES).is_none());
        assert!(value_bytes(&nested, AMOUNT_BYTES).is_none());
        assert!(amount(Some(&nested), None).is_err());
        assert!(amount(Some(&nested), Some(2)).is_err());

        let place = place_with(
            &plan,
            RuntimeObject::from([("code".to_owned(), nested)]),
            BTreeMap::new(),
        );
        assert_bucket_refused(&mut buckets, &place);
        assert_kept_refuses_in_populated_group(&plan, &resident, &place);
        drain_place(place);
    }

    fn assert_scalar_amounts(tc: &TestCase) {
        assert_eq!(amount(None, None), Ok(None));
        assert_eq!(amount(None, Some(2)), Ok(None));
        assert_eq!(amount(Some(&RuntimeValue::Null), None), Ok(None));
        assert_eq!(amount(Some(&RuntimeValue::Null), Some(2)), Ok(None));

        let integer = draw(tc, i64::MIN..=i64::MAX);
        assert_eq!(
            amount(Some(&RuntimeValue::from(integer)), None),
            Ok(Some(i128::from(integer)))
        );

        let negative = draw(tc, 0..2_u8) == 0;
        let whole = draw(tc, 0..1_000_000_000_u64);
        let frac = draw(tc, 0..100_u32);
        let scale = draw(tc, 2..=6_u8);
        let prefix = if negative && (whole > 0 || frac > 0) {
            "-"
        } else {
            ""
        };
        let text = format!("{prefix}{whole}.{frac:02}");
        let cents = i128::from(whole)
            .saturating_mul(100)
            .saturating_add(i128::from(frac));
        let signed = if negative {
            cents.saturating_neg()
        } else {
            cents
        };
        let expected_amount =
            signed.saturating_mul(10_i128.pow(u32::from(scale.saturating_sub(2))));
        let parsed = Decimal::parse(&text);
        assert!(parsed.is_ok());
        if let Ok(decimal) = parsed {
            assert_eq!(
                amount(Some(&RuntimeValue::Number(decimal)), Some(scale)),
                Ok(Some(expected_amount))
            );
        }

        assert!(amount(Some(&RuntimeValue::Bool(draw(tc, 0..2_u8) == 0)), None).is_err());
        assert!(
            amount(
                Some(&RuntimeValue::String(
                    "x".repeat(AMOUNT_BYTES.saturating_add(1)),
                )),
                None,
            )
            .is_err()
        );
        assert!(
            amount(
                Some(&RuntimeValue::Array(vec![
                    RuntimeValue::Null;
                    AMOUNT_BYTES.saturating_add(1)
                ])),
                None,
            )
            .is_err()
        );
        assert!(
            amount(
                Some(&RuntimeValue::Object(RuntimeObject::from([(
                    "k".repeat(AMOUNT_BYTES.saturating_add(1)),
                    RuntimeValue::Null,
                )]))),
                Some(2),
            )
            .is_err()
        );
    }

    fn scalar_buckets_and_amounts_follow_oracle(tc: &TestCase) {
        let plan = test_plan();
        let mut buckets = empty_buckets(&plan);
        let mut values = RuntimeObject::new();
        let mut expected = 0_usize;
        let field_count = draw(tc, 0..5_usize);
        for index in 0..field_count {
            let key = format!("k{index}");
            let value = match draw(tc, 0..4_u8) {
                0 => RuntimeValue::Null,
                1 => RuntimeValue::Bool(draw(tc, 0..2_u8) == 0),
                2 => RuntimeValue::from(draw(tc, i64::MIN..=i64::MAX)),
                _ => RuntimeValue::String("s".repeat(draw(tc, 0..24_usize))),
            };
            let scalar = oracle_scalar_bytes(&value);
            assert!(scalar.is_some());
            expected = expected
                .saturating_add(OBJECT_ENTRY_BYTES)
                .saturating_add(key.len())
                .saturating_add(scalar.unwrap_or_default());
            values.insert(key, value);
        }
        let mut markings = BTreeMap::new();
        let marking_fields = draw(tc, 0..4_usize);
        for index in 0..marking_fields {
            let property = format!("m{index}");
            let id_count = draw(tc, 0..4_usize);
            let ids = (0..id_count)
                .map(|item| format!("id-{item}-{}", "x".repeat(draw(tc, 0..10_usize))))
                .collect::<Vec<_>>();
            expected = expected
                .saturating_add(MARKING_FIELD_BYTES)
                .saturating_add(property.len())
                .saturating_add(ids.len().saturating_mul(MARKING_ID_BYTES));
            for id in &ids {
                expected = expected.saturating_add(id.len());
            }
            markings.insert(property, ids);
        }
        let place = place_with(&plan, values, markings);
        assert!(expected <= BUCKET_BYTES);
        assert_eq!(bucket_bytes(&place.bucket, BUCKET_BYTES), Some(expected));
        assert!(buckets.takes(&place));
        assert!(buckets.write(None, Some(&place)));
        assert!(buckets.takes(&place));
        assert_scalar_amounts(tc);
    }

    #[test]
    fn a_tally_never_holds_more_than_its_room() {
        assert_hegel(48, |tc| a_tally_holds_no_more_than_its_room(&tc));
    }

    #[test]
    fn buckets_refuse_oversized_values_and_markings() {
        assert_hegel(48, |tc| buckets_refuse_oversized_entries(&tc));
    }

    #[test]
    fn deeply_nested_values_refuse_without_stack_overflow() {
        assert_hegel(16, |tc| deeply_nested_values_are_refused(&tc));
    }

    #[test]
    fn scalar_buckets_and_amounts_match_oracle() {
        assert_hegel(64, |tc| scalar_buckets_and_amounts_follow_oracle(&tc));
    }
}
