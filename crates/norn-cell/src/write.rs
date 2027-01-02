use std::collections::{BTreeMap, BTreeSet};

use norn_ir::Keyed as _;
use norn_ir::{FactChange, RuntimeValue as Value};
use norn_kernel::world::outbox::Queue;
use norn_kernel::{EffectiveValuesError, TypeCatalog};
use norn_projections::PropertyColumn;
use norn_projections::sqlite_ddl::{
    ID_COLUMN, OVERFLOW_COLUMN, SCOPE_COLUMN, SOURCE_COLUMN, TARGET_COLUMN, TYPE_COLUMN,
    VERSION_COLUMN, WORLD_COLUMN, quote_identifier,
};

use crate::codec::{
    DecodeContext, ValueOwner, canonical_json, canonical_json_and_hash, decode,
    decode_stored_value, encode,
};
use crate::engine::{SqlEngine, SqlRow, SqlValue, params, params_ref};
use crate::error::CellError;
use crate::model::{ColumnRef, Model};
use crate::read::{HostReader, LedgerEntry, column_list, next, placeholders, to_i64, to_u64};
use crate::store::{
    CommitBatch, Consumption, EffectRow, FactWriteRow, LinkChange, LinkedRow, OutboxCommand,
    Receipt, ReceiptBody, TimerEntry, WrittenRow,
};
use crate::system::{
    INBOX, LINK_CREATION, LINK_VERSIONS, MARKING_CURRENT, MARKING_OCCURRENCE, MARKING_SNAPSHOT,
    META, MarkingSlot, MarkingTarget, OUTBOX, RUN, SlotEdit, TIMER, apply_sparse_declassification,
    edit_marking_slot, ensure_marking_subject, has_marking_snapshot, marking_subject,
    persist_sparse_marking_rows, query_marking_slot,
};

type DestinationMarkings = BTreeMap<(String, String), BTreeSet<String>>;
type WriteValueMarkings = BTreeMap<(String, String, String), BTreeSet<String>>;

struct SplitLineage {
    counter: BTreeSet<String>,
    values: WriteValueMarkings,
    complete: bool,
}

impl SplitLineage {
    fn occurrence<'s>(&'s self, whole: &'s BTreeSet<String>) -> &'s BTreeSet<String> {
        if self.complete { &self.counter } else { whole }
    }
}

fn unknown_lineage() -> BTreeSet<String> {
    BTreeSet::from(["norn.unknown-lineage".to_owned()])
}

fn encode_row<'c>(
    owner: &str,
    table: &str,
    columns: &'c [PropertyColumn],
    has_overflow: bool,
    row: &mut (Vec<&'c str>, Vec<SqlValue>),
    kept_empty: &BTreeSet<String>,
    value_of: impl Fn(&str) -> Result<Value, CellError>,
) -> Result<(), CellError> {
    let mut overflow = BTreeMap::new();
    for col in columns {
        let name = col.property.as_str();
        let val = value_of(name)?;
        let encoded = if val.is_null() && kept_empty.contains(name) {
            SqlValue::Null
        } else {
            encode(owner, col, &val)?
        };
        if let Some(col_name) = &col.column {
            row.0.push(col_name);
            row.1.push(encoded);
        } else {
            overflow.insert(name.to_owned(), decode(table, col, &encoded)?);
        }
    }
    if has_overflow {
        row.0.push(OVERFLOW_COLUMN);
        row.1
            .push(SqlValue::Text(canonical_json(&Value::Object(overflow))?));
    }
    Ok(())
}

fn values_error(object_type: &str, error: EffectiveValuesError) -> CellError {
    match error {
        e
        @ (EffectiveValuesError::Unsupported { .. } | EffectiveValuesError::ValueBound { .. }) => {
            CellError::EffectiveValues(e)
        }
        EffectiveValuesError::Runtime(e) => CellError::Value(e),
        EffectiveValuesError::ViewRefused(r) => CellError::EffectiveViewRefused(r),
        EffectiveValuesError::Required { property } => CellError::MissingValue {
            owner: object_type.to_owned(),
            property,
        },
        EffectiveValuesError::ValueType { property, expected } => CellError::ValueType {
            owner: object_type.to_owned(),
            property,
            expected,
        },
    }
}

struct PreparedPut {
    changed: BTreeSet<String>,
    effective: BTreeMap<String, Value>,
    saved: BTreeMap<String, Value>,
    kept_empty: BTreeSet<String>,
}

pub(crate) fn in_one_form(text: &str) -> bool {
    text.is_ascii() || norn_ir::canonical::nfc(text) == text
}

fn accept_new_id(object_type: &str, key: &str) -> Result<(), CellError> {
    if in_one_form(key) {
        return Ok(());
    }
    Err(CellError::RecordIdForm {
        object_type: object_type.to_owned(),
    })
}

pub(crate) struct Writer<'a, E: SqlEngine> {
    pub(crate) conn: &'a E,
    pub(crate) model: &'a Model,
    batch: &'a CommitBatch,
    pub(crate) world: &'a str,
    pub(crate) commit_seq: u64,
    pending_snapshot_digests: crate::read::PendingDigests,
    verified_receipts: Option<&'a std::cell::RefCell<crate::history::VerifiedReceipts>>,
    scopes_verified: bool,
    catalog: std::cell::OnceCell<TypeCatalog<'a>>,
    pub(crate) link_read_markings: BTreeSet<String>,
    traversed_link_markings: BTreeSet<String>,
    joined_markings: Option<&'a std::cell::Cell<bool>>,
    pub(crate) recorded: Option<&'a [WrittenRow]>,
    pub(crate) link_order_needed: bool,
    keeps: Option<crate::store::KeptValues>,
    pub(crate) keeps_values: bool,
    pub(crate) outside: OutsideWork,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OutsideWork {
    NotServed,
    Unused,
    Used,
}

type KnownSnapshot = (
    Option<(String, Option<BTreeMap<String, Value>>)>,
    Option<usize>,
);

impl<'a, E: SqlEngine> Writer<'a, E> {
    pub(crate) fn new(
        conn: &'a E,
        model: &'a Model,
        permit: crate::store::WritePermit<'a>,
    ) -> Self {
        let (batch, commit_seq, traversed_link_markings, keeps) = permit.into_parts();
        Self {
            conn,
            model,
            batch,
            world: &batch.world,
            commit_seq,
            pending_snapshot_digests: BTreeMap::new(),
            verified_receipts: None,
            scopes_verified: false,
            catalog: std::cell::OnceCell::new(),
            link_read_markings: BTreeSet::new(),
            traversed_link_markings,
            joined_markings: None,
            recorded: None,
            link_order_needed: false,
            keeps,
            keeps_values: false,
            outside: OutsideWork::Unused,
        }
    }

    pub(crate) const fn batch(&self) -> &'a CommitBatch {
        self.batch
    }

    pub(crate) const fn with_joined_markings(mut self, joined: &'a std::cell::Cell<bool>) -> Self {
        self.joined_markings = Some(joined);
        self
    }

    pub(crate) const fn with_verified_receipts(
        mut self,
        cache: &'a std::cell::RefCell<crate::history::VerifiedReceipts>,
    ) -> Self {
        self.verified_receipts = Some(cache);
        self
    }

    pub(crate) const fn reader(&self) -> HostReader<'_, E> {
        let r = HostReader::new(self.conn, self.model)
            .with_pending_digests(self.commit_seq, &self.pending_snapshot_digests)
            .with_joined_markings(self.joined_markings);
        match self.verified_receipts {
            Some(cache) => r.with_transaction_verified_receipts(cache),
            None => r,
        }
    }

    pub(crate) const fn counting_reader<'r>(&'r self, model: &'r Model) -> HostReader<'r, E> {
        let mut reader = self.reader().with_joined_markings(None);
        reader.model = model;
        reader
    }

    pub(crate) fn commit_seq_sql(&self) -> Result<i64, CellError> {
        to_i64(self.commit_seq, "commit_seq")
    }

    fn obj_exists(&self, object_type: &str, key: &str) -> CellError {
        CellError::ObjectExists {
            object_type: object_type.to_owned(),
            id: key.to_owned(),
            world: self.world.to_owned(),
        }
    }

    fn obj_missing(&self, object_type: &str, key: &str) -> CellError {
        CellError::ObjectMissing {
            object_type: object_type.to_owned(),
            id: key.to_owned(),
            world: self.world.to_owned(),
        }
    }

    #[allow(
        clippy::too_many_lines,
        reason = "resolves lineage atomically before snapshots"
    )]
    pub(crate) fn apply_writes(&mut self) -> Result<Vec<WrittenRow>, CellError> {
        self.verify_mutation_scopes()?;
        for (key, props) in &self.batch.marking_derived_properties {
            let written = self.batch.writes.iter().find_map(|w| match w {
                FactWriteRow::Put {
                    object_type,
                    key: id,
                    values,
                } if object_type == key.object_type.as_str() && id == &key.key => Some(values),
                FactWriteRow::Put { .. } | FactWriteRow::Delete { .. } => None,
            });
            if written.is_none_or(|v| props.iter().any(|p| !v.contains_key(p))) {
                return Err(CellError::HistoricalValueUnproven("derived-property lineage must name properties present in an exact written destination".to_owned()));
            }
        }
        let mut inherited = self.read_lineage_markings_at(&self.batch.marking_reads, true)?;
        inherited
            .extend(self.read_lineage_markings_at(&self.batch.marking_historical_reads, false)?);
        for read in self
            .batch
            .marking_reference_reads
            .iter()
            .filter(|r| r.expected.0 != 0)
        {
            inherited.extend(self.property_lineage_markings(read, &[])?);
        }
        for (read, props) in &self.batch.marking_property_reads {
            inherited.extend(self.property_lineage_markings(read, props)?);
        }
        inherited.extend(crate::link_guard::predicate_filter_lineage_markings(
            &self.reader(),
            self.world,
            &self.batch.marking_predicate_reads,
        )?);
        inherited.extend(self.traversed_link_markings.iter().cloned());
        let counter = inherited.clone();
        let mut split_values = WriteValueMarkings::new();
        for (target, prop, reads) in &self.batch.marking_write_reads {
            let root = self
                .reader()
                .root_type(target.object_type.as_str())?
                .to_owned();
            let labels = split_values
                .entry((root, target.key.clone(), prop.clone()))
                .or_default();
            for (read, props) in reads {
                labels.extend(self.property_lineage_markings(read, props)?);
            }
        }
        for labels in split_values.values() {
            inherited.extend(labels.iter().cloned());
        }
        let split = SplitLineage {
            counter,
            values: split_values,
            complete: !self.batch.marking_write_reads.is_empty(),
        };
        let occ_inherited = split.occurrence(&inherited).clone();
        let destinations = self.value_lineage_markings()?;
        if !self.batch.links.is_empty() {
            self.link_read_markings.clone_from(&split.counter);
            self.link_read_markings
                .extend(crate::link_lineage::endpoint_markings(self)?);
        }
        if let Some(c) = &self.batch.consumes {
            if !self.reader().is_pending(c)? {
                return Err(CellError::NotPending(c.clone()));
            }
            self.consume(c)?;
        }
        let mut written = Vec::with_capacity(
            self.batch
                .writes
                .len()
                .saturating_add(self.batch.facts.len()),
        );
        for (place, write) in self.batch.writes.iter().enumerate() {
            let (ty, key) = write.target();
            let derived: BTreeSet<String> = self
                .batch
                .marking_derived_properties
                .iter()
                .filter(|(k, _)| k.object_type.as_str() == ty && k.key == key)
                .flat_map(|(_, ps)| ps.iter().cloned())
                .collect();
            let prepared = self.prepare_write_put(write)?;
            let created = matches!(write, FactWriteRow::Put { .. })
                && self.reader().version(self.world, ty, key)? == 0;
            let kept_scope = match write {
                FactWriteRow::Delete { .. } => self.proven_scope(ty, key)?,
                FactWriteRow::Put { .. } => None,
            };
            let mut row = self.write_with_effective(write, prepared.as_ref())?;
            let (changed, cached_snapshot) = match prepared {
                Some(put) => (
                    put.changed,
                    Some((self.batch.scope.clone(), Some(put.saved))),
                ),
                None => (BTreeSet::new(), kept_scope.map(|scope| (scope, None))),
            };
            self.finalize_written_row(
                &mut row,
                created,
                matches!(write, FactWriteRow::Put { .. }),
                (cached_snapshot, Some(place)),
                (&changed, &derived),
                (&inherited, &occ_inherited),
                (&split, &destinations),
            )?;
            written.push(row);
        }
        for fact in &self.batch.facts {
            let (ty, key) = Self::fact_target(fact);
            let changed = self.fact_changed_properties(fact)?;
            let concrete_before = self.live(ty, key)?;
            let created = matches!(fact, FactChange::Create { .. }) && concrete_before.is_none();
            self.apply_fact(fact)?;
            let (cty, ver) = match self.reader().root_row(self.world, ty, key)? {
                Some((c, _, v)) => (c, v),
                None => (
                    concrete_before.unwrap_or_else(|| ty.to_owned()),
                    self.reader().high_water(self.world, ty, key)?,
                ),
            };
            let mut row = WrittenRow::new(cty, key.to_owned(), ver);
            self.finalize_written_row(
                &mut row,
                created,
                matches!(fact, FactChange::Set { .. }),
                (None, None),
                (&changed, &BTreeSet::new()),
                (&inherited, &occ_inherited),
                (&split, &destinations),
            )?;
            written.push(row);
        }
        for row in &written {
            if row.version > 1
                && let Some(prev) = self.previous_markings(
                    &row.object_type,
                    &row.key,
                    row.version.saturating_sub(1),
                )?
            {
                for (prop, labels) in prev.into_iter().filter(|(_, l)| !l.is_empty()) {
                    self.extend_marking_snapshot(
                        &row.object_type,
                        &row.key,
                        &prop,
                        row.version,
                        &labels.into_iter().collect(),
                    )?;
                }
            }
            self.propagate_computed_markings_at(&row.object_type, &row.key, row.version)?;
            if row.object_type == norn_kernel::ACTION_CALL_TYPE
                && !self.batch.marking_action_call_labels.is_empty()
            {
                let call_labels = &self.batch.marking_action_call_labels;
                self.apply_occurrence_lineage_to_version(
                    &row.object_type,
                    &row.key,
                    row.version,
                    call_labels,
                )?;
                if let Some(rec) = self
                    .reader()
                    .object(self.world, &row.object_type, &row.key)?
                {
                    for prop in rec.values.keys() {
                        self.extend_marking_snapshot(
                            &row.object_type,
                            &row.key,
                            prop,
                            row.version,
                            call_labels,
                        )?;
                    }
                }
            }
        }
        self.apply_marking_declassifications()?;
        Ok(written)
    }

    fn dest_lineage(
        &self,
        base: &BTreeSet<String>,
        destinations: &DestinationMarkings,
        object_type: &str,
        key: &str,
    ) -> Result<BTreeSet<String>, CellError> {
        let mut labels = base.clone();
        let root = self.reader().root_type(object_type)?;
        if let Some(d) = destinations.get(&(root.to_owned(), key.to_owned())) {
            labels.extend(d.iter().cloned());
        }
        Ok(labels)
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "finalizes lineage and value commitment with optional pre-materialized values"
    )]
    fn finalize_written_row(
        &mut self,
        row: &mut WrittenRow,
        created: bool,
        in_place: bool,
        cached_snapshot: KnownSnapshot,
        (changed, derived): (&BTreeSet<String>, &BTreeSet<String>),
        (inherited, occ_inherited): (&BTreeSet<String>, &BTreeSet<String>),
        (split, destinations): (&SplitLineage, &DestinationMarkings),
    ) -> Result<(), CellError> {
        row.snapshot_sha256 = Some(self.capture_value_commitment(row, cached_snapshot)?);
        let root = self.reader().root_type(&row.object_type)?.to_owned();
        let whole = self.dest_lineage(inherited, destinations, &row.object_type, &row.key)?;
        let write_inherited = self.dest_lineage(
            split.occurrence(inherited),
            destinations,
            &row.object_type,
            &row.key,
        )?;
        let targets: BTreeSet<String> = split
            .values
            .keys()
            .filter(|(r, k, _)| *r == root && k == &row.key)
            .map(|(_, _, p)| p.clone())
            .collect();
        if changed.is_empty() && in_place && targets.is_empty() {
            self.apply_occurrence_lineage_to_version(
                &row.object_type,
                &row.key,
                row.version,
                occ_inherited,
            )?;
            if !derived.is_empty() {
                self.apply_read_lineage_to_version(
                    &row.object_type,
                    &row.key,
                    row.version,
                    derived,
                    &write_inherited,
                )?;
            }
        } else {
            let props: BTreeSet<String> = changed.union(derived).cloned().collect();
            if targets.is_empty() {
                self.apply_read_lineage_to_version(
                    &row.object_type,
                    &row.key,
                    row.version,
                    &props,
                    &write_inherited,
                )?;
            } else {
                let counter =
                    self.dest_lineage(&split.counter, destinations, &row.object_type, &row.key)?;
                if !whole.is_empty() {
                    for p in props.intersection(derived) {
                        self.extend_marking_snapshot(
                            &row.object_type,
                            &row.key,
                            p,
                            row.version,
                            &whole,
                        )?;
                    }
                }
                let touched: BTreeSet<String> = props.union(&targets).cloned().collect();
                for p in touched.difference(derived) {
                    let mut labels = counter.clone();
                    if let Some(v) = split
                        .values
                        .get(&(root.clone(), row.key.clone(), p.clone()))
                    {
                        labels.extend(v.iter().cloned());
                    }
                    if !labels.is_empty() {
                        self.extend_marking_snapshot(
                            &row.object_type,
                            &row.key,
                            p,
                            row.version,
                            &labels,
                        )?;
                    }
                }
            }
        }
        crate::link_lineage::apply_created_occurrence_lineage(
            self,
            created,
            row,
            &write_inherited,
        )?;
        if (!changed.is_empty() || !derived.is_empty())
            && let Some(c) = self.live(&row.object_type, &row.key)?
        {
            let ver = self.reader().version(self.world, &c, &row.key)?;
            self.propagate_computed_markings_at(&c, &row.key, ver)?;
        }
        Ok(())
    }

    pub(crate) fn admit_created_identities(&mut self) -> Result<(), CellError> {
        self.verify_mutation_scopes()?;
        for fact in &self.batch.facts {
            if let FactChange::Create {
                object_type, key, ..
            } = fact
            {
                let ver = self
                    .reader()
                    .high_water(self.world, object_type.as_str(), key)?;
                let live = self
                    .reader()
                    .root_row(self.world, object_type.as_str(), key)?
                    .is_some();
                if norn_kernel::FactVersion(ver).has_committed_deletion(live) {
                    return Err(CellError::IdentityReuse);
                }
            }
        }
        Ok(())
    }

    fn verify_mutation_scopes(&mut self) -> Result<(), CellError> {
        if self.scopes_verified {
            return Ok(());
        }
        if (!self.batch.writes.is_empty()
            || !self.batch.facts.is_empty()
            || !self.batch.marking_declassifications.is_empty())
            && let Some(found) = self.conn.query_optional(
                &format!("SELECT value FROM \"{META}\" WHERE key=?1"),
                params!["binding:scope"],
                |r| r.get::<String>(0),
            )?
            && found != self.batch.scope
        {
            return Err(CellError::BindingMismatch {
                key: "scope".to_owned(),
                expected: self.batch.scope.clone(),
                found,
            });
        }
        for (ty, key) in self
            .batch
            .writes
            .iter()
            .map(FactWriteRow::target)
            .chain(self.batch.facts.iter().map(Self::fact_target))
            .chain(
                self.batch
                    .marking_declassifications
                    .iter()
                    .map(|c| (c.object_type.as_str(), c.key.as_str())),
            )
        {
            let scope = if let Some((concrete, s, _)) =
                self.reader().root_row(self.world, ty, key)?
                && self.model.is_a(&concrete, ty)
            {
                Some(s)
            } else {
                let ver = self.reader().high_water(self.world, ty, key)?;
                (ver != 0)
                    .then(|| self.reader().retained_fact_scope(self.world, ty, key, ver))
                    .transpose()?
            };
            if scope.is_some_and(|s| s != self.batch.scope) {
                return Err(CellError::HistoricalValueUnproven(
                    "mutation scope differs from retained fact scope".to_owned(),
                ));
            }
        }
        self.scopes_verified = true;
        Ok(())
    }

    pub(crate) fn apply_quantity(
        &self,
    ) -> Result<Option<crate::store::QuantityBatch<norn_kernel::quantity::QuantityResult>>, CellError>
    {
        self.batch
            .quantity
            .as_ref()
            .map(|reqs| {
                let plans = reqs
                    .iter()
                    .map(|r| crate::quantity::plan(self.conn, self.batch, r))
                    .collect::<Result<Vec<_>, _>>()?;
                reqs.iter()
                    .zip(plans)
                    .map(|(r, p)| {
                        crate::quantity::apply(self.conn, self.batch, r, self.commit_seq, p)
                    })
                    .collect::<Result<Vec<_>, _>>()
                    .map(crate::store::QuantityBatch)
            })
            .transpose()
    }

    pub(crate) fn consume(&self, consumption: &Consumption) -> Result<(), CellError> {
        let seq = self.commit_seq_sql()?;
        match consumption {
            Consumption::Timer { timer_id, .. } => {
                crate::timer_hold::untrack(self.conn, timer_id)?;
                self.conn.execute(
                    &format!("DELETE FROM \"{TIMER}\" WHERE \"timer_id\"=?1"),
                    params![timer_id],
                )
            }
            Consumption::Result {
                command_id,
                generation,
            } => {
                crate::outbox_ledger::record_consumed(
                    self.conn,
                    command_id,
                    *generation,
                    self.commit_seq,
                )?;
                let g = to_i64(*generation, "generation")?;
                self.conn.execute(
                    &format!(
                        "UPDATE \"{OUTBOX}\" SET \"consumed_commit_seq\"=?1 WHERE \"command_id\"=?2"
                    ),
                    params![seq, command_id],
                )?;
                self.conn.execute(&format!("UPDATE \"{RUN}\" SET \"consumed_commit_seq\"=?1 WHERE \"command_id\"=?2 AND \"generation\"=?3 AND \"consumed_commit_seq\" IS NULL"), params![seq, command_id, g])
            }
            Consumption::Observation { observation_id } => self.conn.execute(
                &format!(
                    "UPDATE \"{INBOX}\" SET \"consumed_commit_seq\"=?1 WHERE \"observation_id\"=?2"
                ),
                params![seq, observation_id],
            ),
        }
    }

    fn write_with_effective(
        &mut self,
        write: &FactWriteRow,
        prepared: Option<&PreparedPut>,
    ) -> Result<WrittenRow, CellError> {
        let (ty, key) = write.target();
        let current = self.reader().version(self.world, ty, key)?;
        let version = next(current, "version")?;
        let live = self.live(ty, key)?;
        let mut concrete = live.clone().unwrap_or_else(|| ty.to_owned());
        match write {
            FactWriteRow::Put { values, .. } => match live {
                Some(c) if c != ty => return Err(self.obj_exists(ty, key)),
                Some(_) => self.replace_with_effective(ty, key, values, prepared, version)?,
                None => self.create_with_effective(ty, key, values, prepared)?,
            },
            FactWriteRow::Delete { .. } => {
                if let Some(c) = live {
                    self.delete(ty, &c, key)?;
                } else {
                    if self.reader().root_row(self.world, ty, key)?.is_some() {
                        return Err(self.obj_missing(ty, key));
                    }
                    accept_new_id(ty, key)?;
                    concrete = self.reader().deleted_type(
                        self.world,
                        self.recorded,
                        ty,
                        key,
                        current,
                        version,
                    )?;
                    self.persist_marking_snapshot(&concrete, key, version)?;
                    self.record_version(&concrete, key, version)?;
                    self.clear_current_markings(&concrete, key)?;
                }
            }
        }
        Ok(WrittenRow::new(concrete, key.to_owned(), version))
    }

    fn apply_fact(&mut self, fact: &FactChange) -> Result<(), CellError> {
        match fact {
            FactChange::Create {
                object_type,
                key,
                values,
            } => {
                if self.live(object_type.as_str(), key)?.is_some() {
                    return Err(self.obj_exists(object_type.as_str(), key));
                }
                self.create(object_type.as_str(), key, values)
            }
            FactChange::Set {
                object_type,
                key,
                property,
                value,
            } => self.set(object_type.as_str(), key, property.as_str(), value),
            FactChange::Delete { object_type, key } => {
                let c = self.existing(object_type.as_str(), key)?;
                self.delete(object_type.as_str(), &c, key)
            }
            FactChange::Transition {
                object_type,
                key,
                lifecycle,
                transition,
            } => self.transition(
                object_type.as_str(),
                key,
                lifecycle.as_str(),
                transition.as_str(),
            ),
        }
    }

    pub(crate) fn live(&self, object_type: &str, key: &str) -> Result<Option<String>, CellError> {
        Ok(self
            .reader()
            .root_row(self.world, object_type, key)?
            .map(|(c, _, _)| c)
            .filter(|c| self.model.is_a(c, object_type)))
    }

    fn existing(&self, object_type: &str, key: &str) -> Result<String, CellError> {
        self.live(object_type, key)?
            .ok_or_else(|| self.obj_missing(object_type, key))
    }

    fn retained_snapshot_type(
        &self,
        object_type: &str,
        key: &str,
        version: u64,
    ) -> Result<Option<String>, CellError> {
        self.reader()
            .snapshot_type_at(self.world, object_type, key, version)
    }

    fn previous_markings(
        &self,
        object_type: &str,
        key: &str,
        version: u64,
    ) -> Result<Option<BTreeMap<String, Vec<String>>>, CellError> {
        if let Some(snap) =
            self.reader()
                .lineage_markings(self.world, object_type, key, Some(version))?
        {
            return Ok(Some(snap));
        }
        let Some(rt) =
            self.retained_snapshot_type(self.reader().root_type(object_type)?, key, version)?
        else {
            return Ok(None);
        };
        let Some(snap) = self
            .reader()
            .lineage_markings(self.world, &rt, key, Some(version))?
        else {
            return Ok(None);
        };
        let labels: Vec<_> = snap
            .into_values()
            .flatten()
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        Ok(Some(
            self.model
                .effective_property_markings(object_type)?
                .into_keys()
                .map(|p| (p, labels.clone()))
                .keyed(),
        ))
    }

    fn effective_values(
        &self,
        object_type: &str,
        values: &BTreeMap<String, Value>,
    ) -> Result<BTreeMap<String, Value>, CellError> {
        self.catalog
            .get_or_init(|| self.model.type_catalog())
            .effective_object_values(&norn_ir::ObjectTypeName(object_type.to_owned()), values)
            .map_err(|error| values_error(object_type, error))
    }

    fn create(
        &mut self,
        object_type: &str,
        key: &str,
        values: &BTreeMap<String, Value>,
    ) -> Result<(), CellError> {
        self.create_with_effective(object_type, key, values, None)
    }

    fn create_with_effective(
        &mut self,
        object_type: &str,
        key: &str,
        raw_values: &BTreeMap<String, Value>,
        prepared: Option<&PreparedPut>,
    ) -> Result<(), CellError> {
        accept_new_id(object_type, key)?;
        for name in raw_values.keys() {
            self.model.column(object_type, name)?;
        }
        let (strict, none_kept);
        let (values, kept_empty) = if let Some(put) = prepared {
            (&put.effective, &put.kept_empty)
        } else {
            (strict, none_kept) = (
                self.effective_values(object_type, raw_values)?,
                BTreeSet::new(),
            );
            (&strict, &none_kept)
        };
        let version = next(
            self.reader().high_water(self.world, object_type, key)?,
            "version",
        )?;
        self.record_version(object_type, key, version)?;
        let tables = self.model.tables(object_type)?;
        for &table in &tables {
            let mut row = (
                vec![WORLD_COLUMN, ID_COLUMN],
                vec![
                    SqlValue::Text(self.world.to_owned()),
                    SqlValue::Text(key.to_owned()),
                ],
            );
            if table.is_root() {
                row.0.extend([TYPE_COLUMN, SCOPE_COLUMN, VERSION_COLUMN]);
                row.1.extend([
                    SqlValue::Text(object_type.to_owned()),
                    SqlValue::Text(self.batch.scope.clone()),
                    SqlValue::Integer(to_i64(version, "version")?),
                ]);
            } else {
                row.0.push(SCOPE_COLUMN);
                row.1.push(SqlValue::Text(self.batch.scope.clone()));
            }
            encode_row(
                object_type,
                &table.table,
                &table.columns,
                table.has_overflow,
                &mut row,
                kept_empty,
                |n| Ok(values.get(n).cloned().unwrap_or(Value::Null)),
            )?;
            self.conn
                .execute(
                    &format!(
                        "INSERT INTO {} ({}) VALUES ({})",
                        quote_identifier(&table.table),
                        column_list(&row.0),
                        placeholders(row.0.len())
                    ),
                    &row.1,
                )
                .map_err(CellError::unique_key_conflict)?;
        }
        crate::identity::subtype::sync(self.conn, self.model, &tables, self.world, key)
            .map_err(CellError::unique_key_conflict)?;
        self.persist_marking_snapshot(object_type, key, version)
    }

    fn replace_with_effective(
        &mut self,
        object_type: &str,
        key: &str,
        raw_values: &BTreeMap<String, Value>,
        prepared: Option<&PreparedPut>,
        version: u64,
    ) -> Result<(), CellError> {
        for name in raw_values.keys() {
            self.model.column(object_type, name)?;
        }
        let (strict, none_kept);
        let (values, kept_empty) = if let Some(put) = prepared {
            (&put.effective, &put.kept_empty)
        } else {
            (strict, none_kept) = (
                self.effective_values(object_type, raw_values)?,
                BTreeSet::new(),
            );
            (&strict, &none_kept)
        };
        self.record_version(object_type, key, version)?;
        let tables = self.model.tables(object_type)?;
        for &table in &tables {
            let mut row = (Vec::new(), Vec::new());
            if table.is_root() {
                row.0.push(VERSION_COLUMN);
                row.1.push(SqlValue::Integer(to_i64(version, "version")?));
            }
            encode_row(
                object_type,
                &table.table,
                &table.columns,
                table.has_overflow,
                &mut row,
                kept_empty,
                |n| Ok(values.get(n).cloned().unwrap_or(Value::Null)),
            )?;
            if row.0.is_empty() {
                continue;
            }
            let assigns: Vec<_> = row
                .0
                .iter()
                .map(|c| format!("{}=?", quote_identifier(c)))
                .collect();
            row.1.extend([
                SqlValue::Text(self.world.to_owned()),
                SqlValue::Text(key.to_owned()),
            ]);
            self.conn
                .execute(
                    &format!(
                        "UPDATE {} SET {} WHERE {}=? AND {}=?",
                        quote_identifier(&table.table),
                        assigns.join(", "),
                        quote_identifier(WORLD_COLUMN),
                        quote_identifier(ID_COLUMN)
                    ),
                    &row.1,
                )
                .map_err(CellError::unique_key_conflict)?;
        }
        crate::identity::subtype::sync(self.conn, self.model, &tables, self.world, key)
            .map_err(CellError::unique_key_conflict)?;
        self.persist_marking_snapshot(object_type, key, version)
    }

    fn delete(&mut self, object_type: &str, concrete: &str, key: &str) -> Result<(), CellError> {
        let version = next(
            self.reader().version(self.world, object_type, key)?,
            "version",
        )?;
        let tables = self.model.tables(concrete)?;
        let root = tables
            .first()
            .ok_or_else(|| CellError::UnknownObjectType(concrete.to_owned()))?;
        self.persist_marking_snapshot(concrete, key, version)?;
        self.conn.execute(
            &format!(
                "DELETE FROM {} WHERE {}=?1 AND {}=?2",
                quote_identifier(&root.table),
                quote_identifier(WORLD_COLUMN),
                quote_identifier(ID_COLUMN)
            ),
            params![self.world, key],
        )?;
        self.record_version(concrete, key, version)?;
        self.clear_current_markings(concrete, key)
    }

    fn clear_current_markings(&self, concrete: &str, key: &str) -> Result<(), CellError> {
        if let Some(sub) = marking_subject(self.conn, self.world, concrete, key)? {
            self.conn.execute(&format!("DELETE FROM \"{MARKING_CURRENT}\" WHERE \"world\"=?1 AND \"object_type\"=?2 AND \"subject\"=?3"), params![self.world, concrete, sub])?;
        }
        self.conn.execute(&format!("DELETE FROM \"{MARKING_SNAPSHOT}\" WHERE \"world\"=?1 AND \"object_type\"=?2 AND \"id\"=?3 AND \"is_current\"=1"), params![self.world, concrete, key])
    }

    fn record_version(&self, object_type: &str, key: &str, version: u64) -> Result<(), CellError> {
        let root = self.reader().root_type(object_type)?;
        self.conn.execute(
            &crate::saved_versions::keep_version(),
            params![self.world, root, key, to_i64(version, "version")?],
        )
    }

    fn persist_marking_snapshot(
        &self,
        object_type: &str,
        key: &str,
        version: u64,
    ) -> Result<(), CellError> {
        let existing_sub = marking_subject(self.conn, self.world, object_type, key)?;
        let (mut stored, mut markings) =
            (BTreeSet::new(), BTreeMap::<String, BTreeSet<String>>::new());
        if let Some(sub) = existing_sub {
            for raw in self.conn.query(
                &format!("SELECT \"property\",\"markings\" FROM \"{MARKING_CURRENT}\" WHERE \"world\"=?1 AND \"object_type\"=?2 AND \"subject\"=?3 ORDER BY \"property\""),
                params![self.world, object_type, sub],
            )? {
                let r = SqlRow(raw);
                let (prop, enc): (String, String) = (r.get(0)?, r.get(1)?);
                let labels: Vec<String> = serde_json::from_str(&enc).map_err(CellError::Json)?;
                stored.insert(prop.clone());
                if !labels.is_empty() {
                    markings.insert(prop, labels.into_iter().collect());
                }
            }
        }
        let declared = self.model.effective_property_markings(object_type)?;
        let prev_ver = version.checked_sub(1).filter(|p| *p != 0);
        if let Some(pv) = prev_ver {
            match self.previous_markings(object_type, key, pv)? {
                Some(prev) => {
                    for (prop, labels) in prev {
                        if !labels.is_empty() && declared.contains_key(&prop) {
                            markings.entry(prop).or_default().extend(labels);
                        }
                    }
                }
                None => {
                    for prop in declared.keys() {
                        markings
                            .entry(prop.clone())
                            .or_default()
                            .insert("norn.unknown-lineage".to_owned());
                    }
                }
            }
        }
        for (prop, d) in declared.into_iter().filter(|(_, d)| !d.is_empty()) {
            markings.entry(prop).or_default().extend(d);
        }
        let mut occ = self.model.object_markings(object_type)?;
        if let Some(pv) = prev_ver {
            let prev_occ = match self.reader().fact_occurrence_markings(
                self.world,
                object_type,
                key,
                Some(pv),
            )? {
                Some(l) => l,
                None => match self.retained_snapshot_type(
                    self.reader().root_type(object_type)?,
                    key,
                    pv,
                )? {
                    Some(pt) => self
                        .reader()
                        .fact_occurrence_markings(self.world, &pt, key, Some(pv))?
                        .unwrap_or_else(unknown_lineage),
                    None => unknown_lineage(),
                },
            };
            occ.extend(prev_occ);
        }
        if !occ.is_empty() {
            markings
                .entry(MARKING_OCCURRENCE.to_owned())
                .or_default()
                .extend(occ);
        }
        markings.retain(|_, l| !l.is_empty());
        let target = MarkingTarget {
            world: self.world,
            object_type,
            key,
            version: to_i64(version, "marking snapshot version")?,
        };
        persist_sparse_marking_rows(self.conn, &target, existing_sub, &stored, &markings)
    }

    fn value_lineage_markings(&self) -> Result<DestinationMarkings, CellError> {
        let mut dests = DestinationMarkings::new();
        for read in &self.batch.marking_value_reads {
            let root = self.reader().root_type(read.key.object_type.as_str())?;
            let is_dest = self.batch.writes.iter().any(|w| {
                w.target().1 == read.key.key.as_str()
                    && self
                        .reader()
                        .root_type(w.target().0)
                        .is_ok_and(|a| a == root)
            });
            if !is_dest
                || read.expected.0 == 0
                || self.reader().version(
                    self.world,
                    read.key.object_type.as_str(),
                    &read.key.key,
                )? != read.expected.0
            {
                return Err(CellError::HistoricalValueUnproven(
                    "value-only lineage must name an exact current written destination".to_owned(),
                ));
            }
            dests
                .entry((root.to_owned(), read.key.key.clone()))
                .or_default()
                .extend(self.labels_for_reference(
                    read.key.object_type.as_str(),
                    &read.key.key,
                    read.expected.0,
                    true,
                )?);
        }
        Ok(dests)
    }

    pub(crate) fn property_lineage_markings(
        &self,
        read: &norn_kernel::FactExpectation,
        properties: &[String],
    ) -> Result<BTreeSet<String>, CellError> {
        if read.expected.0 == 0 {
            return Ok(unknown_lineage());
        }
        let (ty, id, reader) = (read.key.object_type.as_str(), &read.key.key, self.reader());
        let mut labels = BTreeSet::new();
        let identity = self.model.identity_properties(ty)?;
        let live = reader.version(self.world, ty, id)? == read.expected.0;
        for ver in std::iter::once(Some(read.expected.0)).chain(live.then_some(None)) {
            let Some((snap, occurrence)) =
                reader.lineage_and_occurrence(self.world, ty, id, ver)?
            else {
                labels.extend(unknown_lineage());
                continue;
            };
            labels.extend(occurrence);
            let ops = properties
                .iter()
                .filter(|p| !p.is_empty() && (!live || ver.is_none()));
            for prop in identity.iter().chain(ops) {
                match snap.get(prop) {
                    Some(m) => labels.extend(m.iter().cloned()),
                    None => labels.extend(unknown_lineage()),
                }
            }
        }
        Ok(labels)
    }

    fn read_lineage_markings_at(
        &self,
        reads: &[norn_kernel::FactExpectation],
        current_if_exact: bool,
    ) -> Result<BTreeSet<String>, CellError> {
        let mut inherited = BTreeSet::new();
        for seq in &self.batch.marking_events {
            let entry = seq
                .checked_sub(1)
                .map(|after| self.reader().ledger_page(after, 1))
                .transpose()?
                .and_then(|es| es.into_iter().find(|e| e.seq == *seq));
            let labels = match entry {
                Some(e) if e.world == self.world => self.reader().fact_event_markings(&e)?,
                Some(_) | None => None,
            };
            inherited.extend(labels.unwrap_or_else(unknown_lineage));
        }
        for read in reads.iter().filter(|r| r.expected.0 != 0) {
            inherited.extend(self.labels_for_reference(
                read.key.object_type.as_str(),
                &read.key.key,
                read.expected.0,
                current_if_exact,
            )?);
        }
        Ok(inherited)
    }

    fn apply_read_lineage_to_version(
        &self,
        ty: &str,
        key: &str,
        ver: u64,
        properties: &BTreeSet<String>,
        inherited: &BTreeSet<String>,
    ) -> Result<(), CellError> {
        if inherited.is_empty() {
            return Ok(());
        }
        let all_props;
        let props = if properties.is_empty() {
            all_props = self
                .model
                .effective_property_markings(ty)?
                .into_keys()
                .collect::<BTreeSet<_>>();
            &all_props
        } else {
            properties
        };
        if props.is_empty() {
            return self.apply_occurrence_lineage_to_version(ty, key, ver, inherited);
        }
        for prop in props {
            self.extend_marking_snapshot(ty, key, prop, ver, inherited)?;
        }
        Ok(())
    }

    fn has_effective_snapshot(
        &self,
        ty: &str,
        key: &str,
        ver: u64,
        current: bool,
    ) -> Result<bool, CellError> {
        let v_sql = to_i64(ver, "marking snapshot version")?;
        if has_marking_snapshot(self.conn, self.world, ty, key, v_sql, current)? {
            return Ok(true);
        }
        self.reader()
            .has_stored_markings(self.world, ty, key, (!current).then_some(ver))
    }

    fn write_marking_slot(
        &self,
        ty: &str,
        key: &str,
        prop: &str,
        ver: u64,
        labels: &BTreeSet<String>,
    ) -> Result<(), CellError> {
        let sub = ensure_marking_subject(self.conn, self.world, ty, key)?;
        let v_sql = to_i64(ver, "marking snapshot version")?;
        let target = MarkingTarget {
            world: self.world,
            object_type: ty,
            key,
            version: v_sql,
        };
        edit_marking_slot(self.conn, &target, sub, prop, SlotEdit::Historical(labels))?;
        if self.has_effective_snapshot(ty, key, ver, true)? {
            edit_marking_slot(self.conn, &target, sub, prop, SlotEdit::Current(labels))?;
        }
        Ok(())
    }

    pub(crate) fn apply_occurrence_lineage_to_version(
        &self,
        ty: &str,
        key: &str,
        ver: u64,
        inherited: &BTreeSet<String>,
    ) -> Result<(), CellError> {
        if inherited.is_empty() {
            return Ok(());
        }
        let mut labels = self
            .reader()
            .fact_occurrence_markings(self.world, ty, key, Some(ver))?
            .ok_or_else(|| {
                CellError::Engine("emitted version lacks complete marking snapshot".to_owned())
            })?;
        labels.extend(inherited.iter().cloned());
        self.write_marking_slot(ty, key, MARKING_OCCURRENCE, ver, &labels)
    }

    fn materialized_value(
        &self,
        object_type: &str,
        property: &str,
        value: &Value,
    ) -> Result<Value, CellError> {
        let col = self.model.column(object_type, property)?;
        decode_stored_value(
            DecodeContext {
                model: self.model,
                owner: ValueOwner::Object { object_type },
            },
            &col.table.table,
            col.column,
            &encode(object_type, col.column, value)?,
        )
    }

    fn prepare_write_put(
        &mut self,
        write: &FactWriteRow,
    ) -> Result<Option<PreparedPut>, CellError> {
        let FactWriteRow::Put {
            object_type,
            key,
            values,
        } = write
        else {
            return Ok(None);
        };
        let (effective, beyond) = if self.keeps.is_some() {
            self.catalog
                .get_or_init(|| self.model.type_catalog())
                .normalized_object_values(&norn_ir::ObjectTypeName(object_type.clone()), values)
                .map_err(|error| values_error(object_type, error))?
        } else {
            (self.effective_values(object_type, values)?, BTreeMap::new())
        };
        let existing = self.reader().object(self.world, object_type, key)?;
        let held = |name: &str| existing.as_ref()?.values.get(name);
        let keeps = self.keeps.is_some()
            && existing
                .as_ref()
                .is_some_and(|row| row.object_type == *object_type);
        let (mut saved, mut kept_empty) = (BTreeMap::new(), BTreeSet::new());
        for table in self.model.tables(object_type)? {
            for col in &table.columns {
                let name = col.property.as_str();
                let value = effective.get(name).unwrap_or(&Value::Null);
                let empty = value.is_null() && !col.nullable;
                let value = if keeps && empty && held(name).is_none_or(Value::is_null) {
                    kept_empty.insert(name.to_owned());
                    Value::Null
                } else {
                    self.materialized_value(object_type, name, value)?
                };
                saved.insert(name.to_owned(), value);
            }
        }
        let keeps_values = !beyond.is_empty() || !kept_empty.is_empty();
        for (name, error) in beyond {
            if !keeps || held(&name) != saved.get(&name) {
                return Err(values_error(object_type, error));
            }
        }
        let changed = saved
            .iter()
            .filter(|(name, value)| match held(name) {
                Some(before) => before != *value,
                None => !value.is_null(),
            })
            .map(|(name, _)| name.clone())
            .collect();
        self.keeps_values |= keeps_values;
        Ok(Some(PreparedPut {
            changed,
            effective,
            saved,
            kept_empty,
        }))
    }

    pub(crate) fn fact_target(fact: &FactChange) -> (&str, &str) {
        match fact {
            FactChange::Create {
                object_type, key, ..
            }
            | FactChange::Set {
                object_type, key, ..
            }
            | FactChange::Delete { object_type, key }
            | FactChange::Transition {
                object_type, key, ..
            } => (object_type.as_str(), key),
        }
    }

    fn fact_changed_properties(&self, fact: &FactChange) -> Result<BTreeSet<String>, CellError> {
        match fact {
            FactChange::Create {
                object_type,
                values,
                ..
            } => Ok(self
                .effective_values(object_type.as_str(), values)?
                .into_iter()
                .filter(|(_, v)| !v.is_null())
                .map(|(p, _)| p)
                .collect()),
            FactChange::Set {
                object_type,
                key,
                property,
                value,
            } => {
                let existing = self
                    .reader()
                    .object(self.world, object_type.as_str(), key)?;
                let incoming =
                    self.materialized_value(object_type.as_str(), property.as_str(), value)?;
                Ok(
                    if existing
                        .as_ref()
                        .and_then(|r| r.values.get(property.as_str()))
                        == Some(&incoming)
                    {
                        BTreeSet::new()
                    } else {
                        BTreeSet::from([property.0.clone()])
                    },
                )
            }
            FactChange::Transition { lifecycle, .. } => Ok(BTreeSet::from([lifecycle.0.clone()])),
            FactChange::Delete { .. } => Ok(BTreeSet::new()),
        }
    }

    fn labels_for_reference(
        &self,
        ty: &str,
        key: &str,
        version: u64,
        current_if_exact: bool,
    ) -> Result<BTreeSet<String>, CellError> {
        let reader = self.reader();
        let concrete = reader
            .root_row(self.world, ty, key)?
            .map_or_else(|| ty.to_owned(), |(c, _, _)| c);
        let selected = if current_if_exact && reader.version(self.world, &concrete, key)? == version
        {
            None
        } else {
            Some(version)
        };
        let Some((snap, mut labels)) =
            reader.lineage_and_occurrence(self.world, &concrete, key, selected)?
        else {
            return Ok(unknown_lineage());
        };
        labels.extend(snap.into_values().flatten());
        Ok(labels)
    }

    fn propagate_computed_markings_at(
        &self,
        ty: &str,
        key: &str,
        version: u64,
    ) -> Result<(), CellError> {
        if self.model.computed_property_inputs(ty)?.is_empty() {
            return Ok(());
        }
        if version == 0 {
            return Err(self.obj_missing(ty, key));
        }
        let initial: BTreeMap<_, BTreeSet<_>> = self
            .reader()
            .lineage_markings(self.world, ty, key, Some(version))?
            .ok_or_else(|| {
                CellError::Engine("emitted version lacks complete marking snapshot".to_owned())
            })?
            .into_iter()
            .map(|(p, l)| (p, l.into_iter().collect()))
            .collect();
        let mut eff = initial.clone();
        for prop in self.model.close_computed_markings(ty, &mut eff)? {
            let add: BTreeSet<_> = eff
                .get(&prop)
                .into_iter()
                .flatten()
                .filter(|m| !initial.get(&prop).is_some_and(|l| l.contains(*m)))
                .cloned()
                .collect();
            if !add.is_empty() {
                self.extend_marking_snapshot(ty, key, &prop, version, &add)?;
            }
        }
        Ok(())
    }

    pub(crate) fn pending_snapshots(&self) -> Vec<&crate::history::FactSnapshot> {
        self.pending_snapshot_digests
            .values()
            .filter_map(|pending| pending.snapshot.as_ref())
            .collect()
    }

    fn proven_scope(&self, object_type: &str, key: &str) -> Result<Option<String>, CellError> {
        let reader = self.reader();
        let Some(record) = reader.object(self.world, object_type, key)? else {
            return Ok(None);
        };
        Ok(reader
            .live_record_is_receipted(self.world, &record)?
            .then_some(record.scope))
    }

    fn capture_value_commitment(
        &mut self,
        row: &WrittenRow,
        (cached_snapshot, place): KnownSnapshot,
    ) -> Result<String, CellError> {
        let root = self.reader().root_type(&row.object_type)?.to_owned();
        let (scope, values) = if let Some(known) = cached_snapshot {
            known
        } else {
            let record = self
                .reader()
                .object(self.world, &row.object_type, &row.key)?;
            let scope = match &record {
                Some(r) => r.scope.clone(),
                None if row.version == 1 => self.batch.scope.clone(),
                None => self.reader().retained_fact_scope(
                    self.world,
                    &row.object_type,
                    &row.key,
                    row.version.saturating_sub(1),
                )?,
            };
            (scope, record.map(|r| r.values))
        };
        let snapshot = crate::history::FactSnapshot {
            world: self.world.to_owned(),
            root_type: root.clone(),
            object_type: row.object_type.clone(),
            lineage: self.model.chain(&row.object_type)?.to_vec(),
            model_hash: self.model.model_hash().to_owned(),
            key: row.key.clone(),
            scope,
            version: row.version,
            values,
        };
        let version = to_i64(snapshot.version, "snapshot version")?;
        let new = self.new_row(snapshot, place)?;
        let hash = crate::commit_log::hash_bytes(&new.hash)
            .ok_or(CellError::OutOfRange("snapshot hash"))?;
        self.conn.execute_ref(
            &crate::saved_versions::insert(),
            params_ref![
                self.world,
                root,
                row.key,
                version,
                new.kind,
                new.root,
                self.commit_seq_sql()?,
                new.place,
                new.charge,
                crate::engine::SqlValueRef::Blob(&hash),
                new.rest
            ],
        )?;
        crate::saved_versions::keep_name(self.conn, (self.world, &root, &row.key), version)?;
        self.pending_snapshot_digests.insert(
            (root, row.key.clone(), row.version),
            crate::saved_versions::Pending {
                hash: new.hash.clone(),
                snapshot: new.pending,
            },
        );
        Ok(new.hash)
    }

    fn extend_marking_snapshot(
        &self,
        ty: &str,
        key: &str,
        prop: &str,
        ver: u64,
        additions: &BTreeSet<String>,
    ) -> Result<(), CellError> {
        let v_sql = to_i64(ver, "marking snapshot version")?;
        if !self
            .model
            .effective_property_markings(ty)?
            .contains_key(prop)
            || !self.has_effective_snapshot(ty, key, ver, false)?
        {
            return Err(CellError::MarkingDeclassificationInvalid(format!(
                "mapping provenance names unknown property `{ty}.{prop}`"
            )));
        }
        if additions.is_empty() {
            return Ok(());
        }
        let slot = MarkingSlot {
            world: self.world,
            object_type: ty,
            subject: ensure_marking_subject(self.conn, self.world, ty, key)?,
            property: prop,
            version: v_sql,
        };
        let mut labels: BTreeSet<String> = query_marking_slot(self.conn, false, &slot)?
            .map(|e| serde_json::from_str(&e).map_err(CellError::Json))
            .transpose()?
            .unwrap_or_default();
        labels.extend(additions.iter().cloned());
        self.write_marking_slot(ty, key, prop, ver, &labels)
    }

    fn store_late_markings(&self, target: &MarkingTarget<'_>) -> Result<(), CellError> {
        let late = self
            .reader()
            .late_markings(self.world, target.object_type, target.key)?;
        if late.is_empty() {
            return Ok(());
        }
        let subject =
            ensure_marking_subject(self.conn, self.world, target.object_type, target.key)?;
        for (property, labels) in &late {
            for current in [false, true] {
                let slot = target.slot(subject, property);
                let mut all: BTreeSet<String> = query_marking_slot(self.conn, current, &slot)?
                    .map(|encoded| serde_json::from_str(&encoded))
                    .transpose()?
                    .unwrap_or_default();
                all.extend(labels.iter().cloned());
                let edit = if current {
                    SlotEdit::Current(&all)
                } else {
                    SlotEdit::Historical(&all)
                };
                edit_marking_slot(self.conn, target, subject, property, edit)?;
            }
        }
        Ok(())
    }

    fn apply_marking_declassifications(&self) -> Result<(), CellError> {
        let bad = |s: &str| CellError::MarkingDeclassificationInvalid(s.to_owned());
        let canonical_events = self
            .batch
            .marking_declassifications
            .iter()
            .map(crate::store::MarkingDeclassification::ledger_event)
            .collect::<Result<Vec<_>, _>>()?;
        let mut seen = BTreeSet::new();
        for c in &self.batch.marking_declassifications {
            if !seen.insert((
                self.reader().root_type(&c.object_type)?.to_owned(),
                &c.key,
                &c.property,
                c.expected_version,
            )) {
                return Err(bad(
                    "a declassification event does not match an authorized typed change one-to-one",
                ));
            }
        }
        let audits: Vec<_> = self
            .batch
            .events
            .iter()
            .filter(|e| e.get("type").and_then(Value::as_str) == Some("marking.declassified"))
            .collect();
        if audits.len() != canonical_events.len()
            || canonical_events
                .iter()
                .any(|e| audits.iter().filter(|a| **a == e).count() != 1)
        {
            return Err(bad(
                "a declassification event does not match an authorized typed change one-to-one",
            ));
        }
        for c in &self.batch.marking_declassifications {
            if c.property == MARKING_OCCURRENCE {
                return Err(bad(
                    "fact occurrence lineage is not a property and cannot be declassified",
                ));
            }
            if c.reason.trim().is_empty()
                || c.actor.trim().is_empty()
                || c.markings.is_empty()
                || c.markings.iter().any(|m| m == "norn.unknown-lineage")
            {
                return Err(bad(
                    "actor, reason, and declared markings are required; unknown lineage cannot be declassified",
                ));
            }
            let actual = self.reader().version(self.world, &c.object_type, &c.key)?;
            if actual != c.expected_version {
                return Err(CellError::MarkingVersionConflict {
                    object_type: c.object_type.clone(),
                    key: c.key.clone(),
                    expected: c.expected_version,
                    actual: (actual != 0).then_some(actual),
                });
            }
            let target = MarkingTarget {
                world: self.world,
                object_type: &c.object_type,
                key: &c.key,
                version: to_i64(c.expected_version, "marking snapshot version")?,
            };
            if !self
                .model
                .effective_property_markings(target.object_type)?
                .contains_key(&c.property)
                || !self.has_effective_snapshot(
                    target.object_type,
                    target.key,
                    c.expected_version,
                    true,
                )?
            {
                return Err(bad("the current property marking snapshot is unavailable"));
            }
            self.store_late_markings(&target)?;
            apply_sparse_declassification(self.conn, &target, &c.property, &c.markings)?;
        }
        Ok(())
    }

    fn set(&mut self, ty: &str, key: &str, prop: &str, value: &Value) -> Result<(), CellError> {
        let concrete = self.existing(ty, key)?;
        if self.model.lifecycle(&concrete, prop)?.is_some() {
            return Err(CellError::LifecycleWrite {
                object_type: ty.to_owned(),
                property: prop.to_owned(),
            });
        }
        self.write_value(&concrete, self.model.column(ty, prop)?, key, value)?;
        let ver = self.bump_version(ty, key)?;
        self.persist_marking_snapshot(&concrete, key, ver)
    }

    fn transition(
        &mut self,
        ty: &str,
        key: &str,
        lifecycle: &str,
        transition: &str,
    ) -> Result<(), CellError> {
        let concrete = self.existing(ty, key)?;
        let unknown = || CellError::UnknownTransition {
            object_type: ty.to_owned(),
            lifecycle: lifecycle.to_owned(),
            transition: transition.to_owned(),
        };
        let step = self
            .model
            .lifecycle(&concrete, lifecycle)?
            .ok_or_else(unknown)?
            .transitions
            .iter()
            .find(|c| c.id.as_str() == transition)
            .ok_or_else(unknown)?;
        let col = self.model.column(&concrete, lifecycle)?;
        let cur = self
            .reader()
            .read_row(
                col.table,
                self.world,
                key,
                ValueOwner::Object {
                    object_type: &concrete,
                },
            )?
            .get(col.column.property.as_str())
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        if !step.from.contains(&cur) {
            return Err(CellError::TransitionNotAllowed {
                transition: transition.to_owned(),
                state: cur,
            });
        }
        self.write_value(&concrete, col, key, &Value::String(step.to.clone()))?;
        let ver = self.bump_version(ty, key)?;
        self.persist_marking_snapshot(&concrete, key, ver)
    }

    fn write_value(
        &self,
        owner: &str,
        col: ColumnRef<'_>,
        key: &str,
        value: &Value,
    ) -> Result<(), CellError> {
        let encoded = encode(owner, col.column, value)?;
        let (target, written) = if let Some(name) = &col.column.column {
            (name.as_str(), encoded)
        } else {
            let mut overflow: BTreeMap<_, _> = self
                .reader()
                .read_row(
                    col.table,
                    self.world,
                    key,
                    ValueOwner::Object { object_type: owner },
                )?
                .into_iter()
                .filter(|(n, _)| {
                    col.table
                        .columns
                        .iter()
                        .any(|c| c.column.is_none() && c.property.as_str() == n)
                })
                .keyed();
            overflow.insert(
                col.column.property.as_str().to_owned(),
                decode(&col.table.table, col.column, &encoded)?,
            );
            (
                OVERFLOW_COLUMN,
                SqlValue::Text(canonical_json(&Value::Object(overflow))?),
            )
        };
        self.conn.execute(
            &format!(
                "UPDATE {} SET {}=?1 WHERE {}=?2 AND {}=?3",
                quote_identifier(&col.table.table),
                quote_identifier(target),
                quote_identifier(WORLD_COLUMN),
                quote_identifier(ID_COLUMN)
            ),
            params![written, self.world, key],
        )?;
        crate::identity::subtype::sync(
            self.conn,
            self.model,
            &self.model.tables(owner)?,
            self.world,
            key,
        )
    }

    fn bump_version(&self, ty: &str, key: &str) -> Result<u64, CellError> {
        let tables = self.model.tables(ty)?;
        let root = tables
            .first()
            .ok_or_else(|| CellError::UnknownObjectType(ty.to_owned()))?;
        let ver = next(self.reader().version(self.world, ty, key)?, "version")?;
        self.conn.execute(
            &format!(
                "UPDATE {} SET {}=?1 WHERE {}=?2 AND {}=?3",
                quote_identifier(&root.table),
                quote_identifier(VERSION_COLUMN),
                quote_identifier(WORLD_COLUMN),
                quote_identifier(ID_COLUMN)
            ),
            params![to_i64(ver, "version")?, self.world, key],
        )?;
        self.record_version(ty, key, ver)?;
        Ok(ver)
    }

    #[allow(
        clippy::too_many_lines,
        reason = "link state, version and creation are atomic"
    )]
    pub(crate) fn apply_links(
        &mut self,
        check_slot_targets: bool,
    ) -> Result<Vec<LinkedRow>, CellError> {
        crate::link_guard::check_link_read_markings(&self.batch.links, &self.link_read_markings)?;
        let mut linked = Vec::with_capacity(self.batch.links.len());
        let (w_col, s_col, t_col) = (
            quote_identifier(WORLD_COLUMN),
            quote_identifier(SOURCE_COLUMN),
            quote_identifier(TARGET_COLUMN),
        );
        for (index, change) in self.link_order()? {
            let (ty, link, src, tgt, tgt_ty, values) = match change {
                LinkChange::Add {
                    object_type,
                    link,
                    source,
                    target,
                    values,
                    target_type,
                } => (object_type, link, source, target, target_type, Some(values)),
                LinkChange::Remove {
                    object_type,
                    link,
                    source,
                    target,
                    target_type,
                } => (object_type, link, source, target, target_type, None),
            };
            let (decl, table) = self.model.link(ty, link)?;
            let target_type = tgt_ty
                .clone()
                .unwrap_or_else(|| decl.target.as_str().to_owned());
            let (tname, qtable) = (table.table.clone(), quote_identifier(&table.table));
            let ver = next(
                self.reader()
                    .link_version(self.world, ty, link, src, &target_type, tgt)?,
                "link version",
            )?;
            let live_id = self.conn.query_optional(
                &format!("SELECT v.\"version\",v.\"target_type\" FROM {qtable} AS p LEFT JOIN \"{LINK_VERSIONS}\" AS v ON v.\"world\"=p.{w_col} AND v.\"link_table\"=?4 AND v.\"source\"=p.{s_col} AND v.\"target\"=p.{t_col} WHERE p.{w_col}=?1 AND p.{s_col}=?2 AND p.{t_col}=?3"),
                params![self.world, src, tgt, tname],
                |r| Ok((r.get::<Option<i64>>(0)?, r.get::<Option<String>>(1)?)),
            )?;
            let replaces_same = live_id.as_ref().is_some_and(|(_, pt)| {
                pt.as_ref().is_some_and(|pt| {
                    self.reader().canonical_type(pt) == self.reader().canonical_type(&target_type)
                })
            });
            let creation = if values.is_none() {
                None
            } else if live_id
                .as_ref()
                .is_some_and(|(v, t)| v.is_none() || t.is_none())
            {
                Some((None, None))
            } else if replaces_same {
                self.conn
                    .query_optional(
                        &format!("SELECT \"created_commit\",\"creation_version\" FROM \"{LINK_CREATION}\" WHERE \"world\"=?1 AND \"link_table\"=?2 AND \"source\"=?3 AND \"target\"=?4"),
                        params![self.world, tname, src, tgt],
                        |r| Ok((r.get::<Option<i64>>(0)?, r.get::<Option<i64>>(1)?)),
                    )?
                    .or_else(|| Some((None, (live_id.and_then(|(v, _)| v) == Some(1)).then_some(1))))
            } else {
                Some((
                    Some(self.commit_seq_sql()?),
                    Some(to_i64(ver, "link version")?),
                ))
            };
            if check_slot_targets {
                crate::link_guard::check_slot_target_match(
                    &self.reader(),
                    self.world,
                    &tname,
                    decl.target.as_str(),
                    src,
                    tgt,
                    &target_type,
                )?;
            }
            self.conn.execute(
                &format!("DELETE FROM {qtable} WHERE {w_col}=?1 AND {s_col}=?2 AND {t_col}=?3"),
                params![self.world, src, tgt],
            )?;
            if let Some(vals) = values
                && let Err(error) = self.add_link(ty, link, src, tgt, vals)
            {
                let error = error.unique_key_conflict();
                return Err(if matches!(error, CellError::UniqueConflict) {
                    self.link_taken(ty, link, src, (&target_type, tgt))?
                } else {
                    error
                });
            }
            self.conn.execute(&format!("DELETE FROM \"{LINK_VERSIONS}\" WHERE \"world\"=?1 AND \"link_table\"=?2 AND \"source\"=?3 AND \"target\"=?4"), params![self.world, tname, src, tgt])?;
            self.conn.execute(
                &format!("INSERT INTO \"{LINK_VERSIONS}\" (\"world\",\"link_table\",\"source\",\"target\",\"link\",\"source_type\",\"target_type\",\"version\") VALUES (?1,?2,?3,?4,?5,?6,?7,?8)"),
                params![self.world, tname, src, tgt, link, ty, target_type, to_i64(ver, "link version")?],
            )?;
            crate::link_lineage::record_link_metadata(
                self,
                &tname,
                (src, tgt),
                creation,
                (values.is_some(), replaces_same),
            )?;
            linked.push((
                index,
                LinkedRow {
                    object_type: ty.clone(),
                    link: link.clone(),
                    source: src.clone(),
                    target_type,
                    target: tgt.clone(),
                    version: ver,
                },
            ));
        }
        linked.sort_by_key(|(index, _)| *index);
        Ok(linked.into_iter().map(|(_, row)| row).collect())
    }

    fn link_order(&mut self) -> Result<Vec<(usize, &'a LinkChange)>, CellError> {
        #[cfg(test)]
        if crate::test_door::earlier_link_order() {
            return Ok(self.batch.links.iter().enumerate().collect());
        }
        let mut edges = BTreeSet::new();
        let (mut sources, mut targets) = (BTreeSet::new(), BTreeSet::new());
        let mut needed = false;
        let (mut removes, mut adds) = (Vec::new(), Vec::new());
        for (index, change) in self.batch.links.iter().enumerate() {
            let (LinkChange::Add {
                object_type,
                link,
                source,
                target,
                ..
            }
            | LinkChange::Remove {
                object_type,
                link,
                source,
                target,
                ..
            }) = change;
            let (decl, table) = self.model.link(object_type, link)?;
            let table = table.table.as_str();
            let root = self.reader().root_type(object_type)?;
            if !edges.insert((root, link.as_str(), source.as_str(), target.as_str())) {
                return Ok(self.batch.links.iter().enumerate().collect());
            }
            if matches!(change, LinkChange::Remove { .. }) {
                let held = sources.contains(&(table, source.as_str()))
                    || targets.contains(&(table, target.as_str()));
                needed = needed
                    || (held
                        && self
                            .reader()
                            .link_row_live(self.world, table, source, target)?);
                removes.push((index, change));
            } else {
                if decl.cardinality.to == norn_ir::Multiplicity::One {
                    sources.insert((table, source.as_str()));
                }
                if decl.cardinality.from == norn_ir::Multiplicity::One {
                    targets.insert((table, target.as_str()));
                }
                adds.push((index, change));
            }
        }
        removes.append(&mut adds);
        self.link_order_needed = needed;
        Ok(removes)
    }

    fn link_taken(
        &self,
        ty: &str,
        link: &str,
        src: &str,
        (target_type, tgt): (&str, &str),
    ) -> Result<CellError, CellError> {
        let (decl, _) = self.model.link(ty, link)?;
        let source_taken = decl.cardinality.to == norn_ir::Multiplicity::One
            && self
                .reader()
                .link_targets(self.world, ty, link, src, 1, u64::MAX)?
                .is_some_and(|targets| !targets.is_empty());
        let source = norn_kernel::FactKey::new(ty, src);
        let target = norn_kernel::FactKey::new(target_type, tgt);
        let endpoint = if source_taken { &source } else { &target }.clone();
        Ok(CellError::LinkTaken {
            key: Box::new(norn_kernel::LinkKey::new(source, link, target)),
            endpoint: Box::new(endpoint),
        })
    }

    fn add_link(
        &self,
        ty: &str,
        link: &str,
        src: &str,
        tgt: &str,
        values: &BTreeMap<String, Value>,
    ) -> Result<(), CellError> {
        self.existing(ty, src)?;
        let (decl, table) = self.model.link(ty, link)?;
        let owner = format!("{ty}.{link}");
        if let Some(name) = values.keys().find(|n| {
            !table
                .columns
                .iter()
                .any(|c| c.property.as_str() == n.as_str())
        }) {
            return Err(CellError::UnknownProperty {
                object_type: owner,
                property: (*name).clone(),
            });
        }
        let mut row = (
            vec![WORLD_COLUMN, SOURCE_COLUMN, TARGET_COLUMN],
            vec![
                SqlValue::Text(self.world.to_owned()),
                SqlValue::Text(src.to_owned()),
                SqlValue::Text(tgt.to_owned()),
            ],
        );
        encode_row(
            &owner,
            &table.table,
            &table.columns,
            table.has_overflow,
            &mut row,
            &BTreeSet::new(),
            |name| {
                if let Some(v) = values.get(name) {
                    return Ok(v.clone());
                }
                decl.properties
                    .iter()
                    .find(|p| p.id.as_str() == name)
                    .and_then(|p| p.default.as_ref().map(|d| (p, d)))
                    .map(|(p, d)| {
                        let eff = norn_checker::EffectiveProperty::from_declared_property(
                            p,
                            self.model.property_types(),
                        );
                        eff.runtime_default_literal(&d.0)
                            .map(|v| eff.canonical_runtime_value(&v))
                    })
                    .transpose()
                    .map(|v| v.unwrap_or(Value::Null))
                    .map_err(CellError::Value)
            },
        )?;
        self.conn.execute(
            &format!(
                "INSERT INTO {} ({}) VALUES ({})",
                quote_identifier(&table.table),
                column_list(&row.0),
                placeholders(row.0.len())
            ),
            &row.1,
        )
    }

    pub(crate) fn append_events(
        &mut self,
        fork_pin: Option<&crate::fork::ForkPin>,
    ) -> Result<(u64, String, Vec<LedgerEntry>), CellError> {
        for ev in &self.batch.events {
            self.reader()
                .verify_durable_event(self.world, self.commit_seq, ev)?;
        }
        self.reader().verify_fact_event_multiset(
            self.world,
            self.commit_seq,
            &self.batch.events,
        )?;
        let (mut seq, mut prev) = self.reader().ledger_tail()?;
        let (first, mut entries) = (
            next(seq, "seq")?,
            Vec::with_capacity(self.batch.events.len()),
        );
        for ev in &self.batch.events {
            seq = next(seq, "seq")?;
            let encoded = canonical_json(ev)?;
            let stored =
                Value::from_json_text(&encoded).map_err(|e| CellError::Encoding(e.to_string()))?;
            let hash = crate::read::entry_hash_with_pin(
                seq,
                self.commit_seq,
                self.world,
                &stored,
                &prev,
                fork_pin,
            )?;
            let entry = LedgerEntry {
                seq,
                commit_seq: self.commit_seq,
                world: self.world.to_owned(),
                event: stored,
                prev_hash: prev,
                hash: hash.clone(),
                fork_pin: fork_pin.cloned(),
            };
            crate::commit_log::index_event(self.conn, &entry)?;
            prev = hash;
            entries.push(entry);
        }
        Ok((first, prev, entries))
    }

    pub(crate) fn apply_effects(&mut self) -> Result<(), CellError> {
        for effect in &self.batch.effects {
            match effect {
                EffectRow::Enqueue { command } => {
                    if self.queue_of(command) == Queue::External {
                        self.outside = OutsideWork::Used;
                    }
                    self.enqueue(command)?;
                }
                EffectRow::External { change } => {
                    self.outside = OutsideWork::Used;
                    self.apply_external(change)?;
                }
                EffectRow::ClaimPerform {
                    command_id,
                    generation,
                } => self.claim_perform(command_id, *generation)?,
                EffectRow::ReconcileOutbox {
                    command_id,
                    generation,
                    decision,
                    confirmed_outcome,
                    fenced_at,
                } => {
                    self.refuse_external(command_id, *generation)?;
                    self.reconcile_outbox(
                        command_id,
                        *generation,
                        *decision,
                        confirmed_outcome.as_ref(),
                        *fenced_at,
                    )?;
                }
                EffectRow::RecordCompensation {
                    command_id,
                    generation,
                    ok,
                    fenced_at,
                } => {
                    self.refuse_external(command_id, *generation)?;
                    self.record_compensation(command_id, *generation, *ok, *fenced_at)?;
                }
                EffectRow::RecordLateOutcome {
                    command_id,
                    proof,
                    ok,
                    outcome,
                } => {
                    self.refuse_external(command_id, proof.generation)?;
                    self.record_late_outcome(command_id, *proof, *ok, outcome)?;
                }
                EffectRow::Schedule { timer } => self.schedule(timer)?,
                EffectRow::CancelTimer { timer_id } => {
                    crate::timer_hold::untrack(self.conn, timer_id)?;
                    self.conn.execute(
                        &format!("DELETE FROM \"{TIMER}\" WHERE \"timer_id\"=?1"),
                        params![timer_id],
                    )?;
                }
            }
        }
        Ok(())
    }

    fn queue_of(&self, command: &OutboxCommand) -> Queue {
        if self.outside != OutsideWork::NotServed
            && crate::external_work::is_external(&command.command)
        {
            Queue::External
        } else {
            crate::read::classify(&command.command)
        }
    }

    pub(crate) fn enqueue(&self, cmd: &OutboxCommand) -> Result<(), CellError> {
        let (commit_seq, gen_sql) = (
            self.commit_seq_sql()?,
            to_i64(cmd.generation, "generation")?,
        );
        let deadline = cmd.deadline.map(|d| to_i64(d, "deadline")).transpose()?;
        let serialized = canonical_json(&cmd.command)?;
        let queue = self.queue_of(cmd);
        let stored_queue = match queue {
            Queue::Fifo => Queue::Fifo,
            Queue::Parked | Queue::External => Queue::Parked,
        };
        let pos =
            match crate::outbox_ledger::record_enqueue(self.conn, cmd, queue, self.commit_seq)? {
                crate::outbox_ledger::EnqueueAction::Noop => return Ok(()),
                crate::outbox_ledger::EnqueueAction::ReplaceInPlace => None,
                crate::outbox_ledger::EnqueueAction::InsertNew => {
                    let max = self.conn.query_row(
                        &format!("SELECT COALESCE(MAX(\"position\"),0) FROM \"{OUTBOX}\""),
                        params![],
                        |r| r.get::<i64>(0),
                    )?;
                    let next_pos = next(to_u64(max, "outbox position")?, "outbox position")?;
                    let p = cmd.enqueue_position.unwrap_or(next_pos);
                    if p < next_pos {
                        return Err(CellError::ComputeRefused("mitosis.outbox_position_reused"));
                    }
                    Some(to_i64(p, "outbox position")?)
                }
            };
        self.conn.execute(&format!("DELETE FROM \"{OUTBOX}\" WHERE \"command_id\"=?1 AND \"consumed_commit_seq\" IS NOT NULL"), params![cmd.command_id])?;
        if let Some(p) = pos {
            self.conn.execute(
                &format!("INSERT INTO \"{OUTBOX}\" (\"command_id\",\"position\",\"generation\",\"commit_seq\",\"idempotency_key\",\"deadline\",\"command\",\"result\",\"consumed_commit_seq\",\"queue\") VALUES (?1,?2,?3,?4,?5,?6,?7,NULL,NULL,?8)"),
                params![cmd.command_id, p, gen_sql, commit_seq, cmd.idempotency_key, deadline, serialized, stored_queue.as_str()],
            )?;
        } else {
            self.conn.execute(
                &format!("UPDATE \"{OUTBOX}\" SET \"generation\"=?1,\"commit_seq\"=?2,\"idempotency_key\"=?3,\"deadline\"=?4,\"command\"=?5,\"result\"=NULL WHERE \"command_id\"=?6"),
                params![gen_sql, commit_seq, cmd.idempotency_key, deadline, serialized, cmd.command_id],
            )?;
        }
        if queue == Queue::External {
            self.track_external(cmd)?;
        }
        Ok(())
    }

    fn schedule(&self, timer: &TimerEntry) -> Result<(), CellError> {
        crate::timer_hold::track(self.conn, timer, self.commit_seq)?;
        self.conn.execute(
            &format!("DELETE FROM \"{TIMER}\" WHERE \"timer_id\"=?1"),
            params![timer.timer_id],
        )?;
        self.conn.execute(
            &format!("INSERT INTO \"{TIMER}\" (\"timer_id\",\"due\",\"timer\",\"commit_seq\") VALUES (?1,?2,?3,?4)"),
            params![timer.timer_id, to_i64(timer.due, "due")?, canonical_json(&timer.timer)?, self.commit_seq_sql()?],
        )
    }

    pub(crate) fn write_receipt(&mut self, body: ReceiptBody) -> Result<(Receipt, u32), CellError> {
        let key = body.idempotency_key.as_deref();
        if !in_one_form(&body.world) || !key.is_none_or(in_one_form) {
            return Err(CellError::ReceiptForm);
        }
        let (encoded, hash) = canonical_json_and_hash(&body)?;
        let charge = crate::compression::stored_bytes(
            &encoded,
            self.model.pack_dictionary(),
            self.conn.payload_limit(),
        )?
        .saturating_add(hash.len());
        let charge =
            u32::try_from(charge).map_err(|_err| CellError::OutOfRange("receipt bytes"))?;
        crate::commit_log::index_receipt(self.conn, &body)?;
        Ok((Receipt { body, hash }, charge))
    }
}

impl<E: SqlEngine> HostReader<'_, E> {
    pub(crate) fn deleted_type(
        &self,
        world: &str,
        recorded: Option<&[WrittenRow]>,
        ty: &str,
        key: &str,
        current: u64,
        version: u64,
    ) -> Result<String, CellError> {
        let earlier = || -> Result<String, CellError> {
            Ok(self
                .snapshot_type_at(world, ty, key, current)?
                .unwrap_or_else(|| ty.to_owned()))
        };
        #[cfg(test)]
        if crate::test_door::earlier_deletion_types() {
            return earlier();
        }
        if let Some(rows) = recorded {
            let earlier = earlier()?;
            if rows
                .iter()
                .any(|row| row.object_type == earlier && row.key == key && row.version == version)
            {
                return Ok(earlier);
            }
        }
        if self.ever_held_values(world, ty, key)?
            && let Some(last) = self.snapshot_type_at(world, self.root_type(ty)?, key, current)?
        {
            return Ok(last);
        }
        Ok(ty.to_owned())
    }

    fn snapshot_type_at(
        &self,
        world: &str,
        object_type: &str,
        key: &str,
        version: u64,
    ) -> Result<Option<String>, CellError> {
        if version == 0 {
            return Ok(None);
        }
        let mut found = None;
        for def in self
            .model()
            .object_types()
            .filter(|d| self.model().is_a(d.name.as_str(), object_type))
        {
            if self
                .lineage_markings(world, def.name.as_str(), key, Some(version))?
                .is_some()
                && found.replace(def.name.as_str().to_owned()).is_some()
            {
                return Ok(None);
            }
        }
        Ok(found)
    }
}
