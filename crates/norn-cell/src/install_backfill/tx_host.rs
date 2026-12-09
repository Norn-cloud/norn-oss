//! In-transaction sealed `CellHost` used to execute governed backfill actions
//! inside the same SQLite transaction as definition installation.

use std::cell::RefCell;
use std::collections::BTreeMap;

use norn_ir::{ArtifactEnvelope, ObjectTypeName, RuntimeValue as Value};
use norn_kernel::action_commit::ActionReferenceReads;
use norn_kernel::cell_host::JsonObject;
use norn_kernel::{
    BoundedFact, CellCommit, CellHost, Checked, CommitError, CommitModel, CommitReceipt,
    CommitSeal, DueTimer, FactEvent, FactKey, FactMutation, FactState, FactVersion, LedgerSeq,
    LinkKey, LinkMutation, LinkReadTarget, LinkState, LogicalTime, Observed, OwnedRowsCommitProof,
    Performed, PredicateActionRead, PredicateObject, PredicateQuery, Proposed,
    check_commit_identifiers,
};

use super::{run_candidate_validator, update_clock_and_journal};
use crate::codec::hash_json;
use crate::engine::SqlEngine;
use crate::error::CellError;
use crate::host::{GuardView, link_state, sort_link_read_targets, to_runtime, version_of};
use crate::model::Model;
use crate::predicate_scan::predicate_objects;
use crate::reactive::{BudgetedRead, DecodeBudget, ReactiveLimits};
use crate::read::StoreReader;
use crate::store::{
    CandidateValidator, CommitBatch, FactWriteRow, LinkChange, MAIN_WORLD, Receipt, ReceiptBody,
};
use crate::write::Writer;

pub(super) struct BackfillTxHost<'a, S: SqlEngine> {
    pub(super) conn: &'a S,
    pub(super) model: &'a Model,
    pub(super) step_laws: &'a [ArtifactEnvelope],
    pub(super) mapping_plans: &'a RefCell<crate::mapping_bundle::MappingPlanCache>,
    pub(super) candidate_validator: Option<CandidateValidator<S>>,
    pub(super) fork: Option<&'a crate::fork::ForkPin>,
    pub(super) scope: &'a str,
    pub(super) definitions_version: u64,
    pub(super) atomic_through: Option<u64>,
    pub(super) now: LogicalTime,
    pub(super) receipts: &'a crate::function_receipt::ReceiptHost,
    pub(super) committed_receipts: Vec<Receipt>,
}

impl<S: SqlEngine> BackfillTxHost<'_, S> {
    fn reader(&self) -> StoreReader<'_, S> {
        StoreReader::new(self.conn, self.model).with_mapping_plans(self.mapping_plans)
    }

    fn commit_in_tx(
        &mut self,
        mut commit: CellCommit<FactEvent, JsonObject, JsonObject>,
        stamp: Option<norn_kernel::CreatorStampProof>,
        owned_rows: Option<OwnedRowsCommitProof>,
        proof: Option<&ActionReferenceReads>,
    ) -> Result<CommitReceipt, CommitError<CellError>> {
        if commit.consumes.is_some() || !commit.effects.is_empty() {
            return Err(CommitError::Host(CellError::DefinitionMigrationRefused(
                "migration backfill actions may not consume deliveries or enqueue effects/timers"
                    .to_owned(),
            )));
        }
        if proof.is_some_and(|p| !p.validates(&commit)) {
            return Err(CommitError::ObservationAuthorization);
        }
        check_commit_identifiers(&commit)?;
        let (references, property_reads) = proof
            .filter(|p| {
                p.matches_governing_laws_and_settings(
                    self.step_laws,
                    self.model.setting_artifacts(),
                )
            })
            .map_or((&[][..], &[][..]), |p| {
                (p.reference_reads(), p.property_reads())
            });

        let catalog = self
            .model
            .type_catalog()
            .with_governing_laws(self.step_laws);
        let commit_model = CommitModel::new(&catalog);
        let transaction_disputes = RefCell::default();
        let reader = StoreReader::new(self.conn, self.model)
            .with_mapping_plans(self.mapping_plans)
            .with_transaction_source_disputes(&transaction_disputes);
        materialize_effective_values(commit_model, &catalog, &reader, &mut commit)?;
        if let Some(stamp_proof) = &stamp {
            stamp_proof.check_events::<CellError>(
                commit.events.len().saturating_add(commit.links.len()),
            )?;
        }
        if self.now.as_millis() < reader.clock_floor().map_err(CommitError::Host)? {
            return Err(CommitError::Host(CellError::Quantity(
                norn_kernel::quantity::QuantityError::ClockRegression,
            )));
        }
        refuse_disputed_inputs(&reader, &commit, references, property_reads)?;
        crate::link_guard::check_commit_link_slots(&reader, &commit)?;

        let (seal, versions) = Proposed::new(&commit)
            .authorize_with(None, owned_rows, stamp)?
            .check(&commit_model, &GuardView(&reader))
            .map(Checked::seal)?;

        let batch = build_backfill_batch(
            self.scope,
            self.now.as_millis(),
            &commit,
            references,
            property_reads,
        )
        .map_err(CommitError::Host)?;
        let receipt_check = (
            self.receipts,
            self.scope,
            self.now,
            crate::function_receipt::ReceiptCommitMode::default(),
        );
        crate::function_receipt::check_consumption(&reader, &commit, &batch, receipt_check)?;

        let commit_seq = reader.next_commit_seq().map_err(CommitError::Host)?;
        let receipt = self.apply_backfill_batch(seal, &batch, commit_seq)?;
        self.committed_receipts.push(receipt);
        Ok(CommitReceipt {
            seq: LedgerSeq(commit_seq),
            written: versions.written,
            linked: versions.linked,
            attribution: None,
        })
    }

    fn apply_backfill_batch(
        &self,
        _seal: CommitSeal,
        batch: &CommitBatch,
        commit_seq: u64,
    ) -> Result<Receipt, CommitError<CellError>> {
        let request_hash = hash_json(batch).map_err(CommitError::Host)?;
        let mut writer = Writer::new(self.conn, self.model, batch, commit_seq);
        writer
            .admit_created_identities()
            .map_err(CellError::into_commit_error)?;
        crate::flow_run::check_starts(&writer.reader(), batch)
            .map_err(CellError::into_commit_error)?;
        crate::decision_ledger::check(&writer.reader(), batch)
            .map_err(CellError::into_commit_error)?;
        let watch = crate::automation_outbox::capture_before(
            &writer.reader(),
            batch,
            crate::automation_outbox::preimage_limit(None),
        )
        .map_err(CellError::into_commit_error)?;
        let mut written = writer
            .apply_writes()
            .map_err(CellError::into_commit_error)?;
        crate::fork_evidence::tag_written_for_fork(&mut written, self.fork);
        crate::flow_run::apply(&writer.reader(), batch, &written, commit_seq)
            .map_err(CellError::into_commit_error)?;
        crate::decision_ledger::apply(&writer.reader(), batch, commit_seq)
            .map_err(CellError::into_commit_error)?;
        let automation = crate::automation_outbox::record(
            &writer.reader(),
            batch,
            &written,
            commit_seq,
            self.definitions_version,
            &watch,
            None,
        )
        .map_err(CellError::into_commit_error)?;
        let triggered_candidates = writer
            .reader()
            .automation_triggers_for_commit(&batch.world, commit_seq)
            .map_err(CellError::into_commit_error)?;
        if automation.continuation.is_some() || !triggered_candidates.is_empty() {
            return Err(CommitError::Host(CellError::DefinitionMigrationRefused(
                "migration backfill actions may not queue automation triggers".to_owned(),
            )));
        }
        let quantity_result = writer
            .apply_quantity()
            .map_err(CellError::into_commit_error)?;
        let linked = writer
            .apply_links(crate::link_guard::LinkGuardMode::Host)
            .map_err(CellError::into_commit_error)?;
        run_candidate_validator(
            self.candidate_validator,
            &writer,
            self.mapping_plans,
            batch,
            false,
        )
        .map_err(CommitError::Host)?;
        crate::identity::validate(&writer.reader()).map_err(CellError::into_commit_error)?;
        let (first_event_seq, ledger_head, entries) = writer
            .append_events(self.fork)
            .map_err(CellError::into_commit_error)?;
        let body = self.backfill_receipt_body(BackfillReceiptSpec {
            commit_seq,
            batch,
            request_hash,
            quantity_result,
            written,
            linked,
            first_event_seq,
            ledger_head,
        })?;
        let receipt = writer
            .write_receipt(body)
            .map_err(CellError::into_commit_error)?;
        update_clock_and_journal(
            self.conn,
            self.model,
            batch,
            &receipt,
            (None, None),
            &automation,
            &entries,
        )
        .map_err(CellError::into_commit_error)?;
        Ok(receipt)
    }

    fn backfill_receipt_body(
        &self,
        spec: BackfillReceiptSpec<'_>,
    ) -> Result<ReceiptBody, CommitError<CellError>> {
        let BackfillReceiptSpec {
            commit_seq,
            batch,
            request_hash,
            quantity_result,
            written,
            linked,
            first_event_seq,
            ledger_head,
        } = spec;
        let event_count = u64::try_from(batch.events.len())
            .map_err(|_overflow| CommitError::Host(CellError::OutOfRange("event count")))?;
        Ok(ReceiptBody {
            commit_seq,
            definitions_version: self.definitions_version,
            world: batch.world.clone(),
            logical_time: batch.logical_time,
            idempotency_key: batch.idempotency_key.clone(),
            request_hash,
            quantity: crate::store::ReceiptQuantityRequests::from_option(batch.quantity.clone()),
            quantity_result: crate::store::ReceiptQuantityResults::from_option(quantity_result),
            quantity_intent: batch.quantity_intent.clone(),
            consumed: None,
            written,
            linked,
            first_event_seq,
            event_count,
            ledger_head,
            enqueued: Vec::new(),
            scheduled: Vec::new(),
            fork_pin: self.fork.cloned(),
            atomic_through: crate::store::AtomicBackfillSpan::from_option(self.atomic_through),
        })
    }
}

struct BackfillReceiptSpec<'a> {
    commit_seq: u64,
    batch: &'a CommitBatch,
    request_hash: String,
    quantity_result: Option<crate::store::QuantityBatch<norn_kernel::quantity::QuantityResult>>,
    written: Vec<crate::store::WrittenRow>,
    linked: Vec<crate::store::LinkedRow>,
    first_event_seq: u64,
    ledger_head: String,
}

fn materialize_effective_values<S: SqlEngine>(
    commit_model: CommitModel<'_, '_>,
    catalog: &norn_kernel::TypeCatalog<'_>,
    reader: &StoreReader<'_, S>,
    commit: &mut CellCommit<FactEvent, JsonObject, JsonObject>,
) -> Result<(), CommitError<CellError>> {
    for write in &mut commit.writes {
        if let FactMutation::Put { values } = &mut write.mutation {
            *values = catalog
                .effective_object_values(&write.key.object_type, values)
                .map_err(|error| CommitError::EffectiveValues {
                    key: write.key.clone(),
                    reason: error.to_string(),
                })?;
        }
    }
    let view = GuardView(reader);
    let link_values = commit
        .links
        .iter()
        .map(|write| match &write.mutation {
            LinkMutation::Add { values } => commit_model
                .effective_link_values(commit, &view, &write.key, values)
                .map(Some),
            LinkMutation::Remove => Ok(None),
        })
        .collect::<Result<Vec<_>, _>>()?;
    for (write, values) in commit.links.iter_mut().zip(link_values) {
        if let (LinkMutation::Add { values: stored }, Some(values)) = (&mut write.mutation, values)
        {
            *stored = values;
        }
    }
    Ok(())
}

fn refuse_disputed_inputs<S: SqlEngine>(
    reader: &StoreReader<'_, S>,
    commit: &CellCommit<FactEvent, JsonObject, JsonObject>,
    references: &[norn_kernel::FactExpectation],
    property_reads: &[(norn_kernel::FactExpectation, Vec<String>)],
) -> Result<(), CommitError<CellError>> {
    for key in commit
        .reads
        .iter()
        .map(|r| &r.key)
        .chain(commit.writes.iter().map(|w| &w.key))
        .chain(references.iter().map(|r| &r.key))
        .chain(property_reads.iter().map(|(r, _)| &r.key))
        .chain(
            commit
                .links
                .iter()
                .flat_map(|w| [&w.key.source, &w.key.target]),
        )
    {
        reader
            .refuse_disputed_subject(key)
            .map_err(CommitError::Host)?;
    }
    for read in &commit.link_reads {
        reader
            .refuse_disputed_subject(&read.source)
            .map_err(CommitError::Host)?;
        for target in &read.targets {
            reader
                .refuse_disputed_subject(&target.key.target)
                .map_err(CommitError::Host)?;
        }
    }
    for member in commit.predicate_reads.iter().flat_map(|read| &read.members) {
        if reader
            .model()
            .object_types()
            .any(|defined| defined.name == member.key.object_type)
        {
            reader
                .refuse_disputed_subject(&member.key)
                .map_err(CommitError::Host)?;
        }
    }
    Ok(())
}

fn build_backfill_batch(
    scope: &str,
    logical_time: u64,
    commit: &CellCommit<FactEvent, JsonObject, JsonObject>,
    references: &[norn_kernel::FactExpectation],
    property_reads: &[(norn_kernel::FactExpectation, Vec<String>)],
) -> Result<CommitBatch, CellError> {
    let writes = commit
        .writes
        .iter()
        .map(|write| match &write.mutation {
            FactMutation::Put { values } => FactWriteRow::Put {
                object_type: write.key.object_type.as_str().to_owned(),
                key: write.key.key.clone(),
                values: values.clone(),
            },
            FactMutation::Delete => FactWriteRow::Delete {
                object_type: write.key.object_type.as_str().to_owned(),
                key: write.key.key.clone(),
            },
        })
        .collect();
    let links = commit
        .links
        .iter()
        .map(|write| {
            let object_type = write.key.source.object_type.as_str().to_owned();
            let link = write.key.link.clone();
            let source = write.key.source.key.clone();
            let target = write.key.target.key.clone();
            let target_type = Some(write.key.target.object_type.as_str().to_owned());
            match &write.mutation {
                LinkMutation::Add { values } => LinkChange::Add {
                    object_type,
                    link,
                    source,
                    target,
                    values: values.clone(),
                    target_type,
                },
                LinkMutation::Remove => LinkChange::Remove {
                    object_type,
                    link,
                    source,
                    target,
                    target_type,
                },
            }
        })
        .collect();
    let mut marking_value_reads: Vec<_> = commit
        .writes
        .iter()
        .filter(|write| write.expected.0 != 0)
        .map(|write| norn_kernel::FactExpectation {
            key: write.key.clone(),
            expected: write.expected,
        })
        .collect();
    marking_value_reads.retain(|read| !property_reads.iter().any(|(source, _)| source == read));
    let mut marking_reads = commit.reads.clone();
    crate::link_guard::extend_predicate_marking_reads(&commit.predicate_reads, &mut marking_reads);
    marking_reads.retain(|read| !references.contains(read));
    let events = commit
        .events
        .iter()
        .map(to_runtime)
        .collect::<Result<Vec<Value>, _>>()?;
    Ok(CommitBatch {
        world: MAIN_WORLD.to_owned(),
        scope: scope.to_owned(),
        logical_time,
        writes,
        links,
        events,
        marking_reads,
        marking_reference_reads: references.to_vec(),
        marking_property_reads: property_reads.to_vec(),
        marking_predicate_reads: crate::link_guard::predicate_marking_specs(
            &commit.predicate_reads,
        ),
        marking_value_reads,
        ..CommitBatch::default()
    })
}

impl<S: SqlEngine> CellHost for BackfillTxHost<'_, S> {
    type Event = FactEvent;
    type Command = JsonObject;
    type Input = JsonObject;
    type Error = CellError;

    fn load(&self, key: &FactKey) -> Result<FactState, CellError> {
        let reader = self.reader();
        reader.refuse_disputed_subject(key)?;
        let version = version_of(&reader, key)?;
        let values = reader
            .object(MAIN_WORLD, key.object_type.as_str(), &key.key)?
            .map(|record| record.values);
        Ok(FactState { version, values })
    }

    fn supports_reference_reads(&self) -> bool {
        true
    }

    fn supports_projected_read(&self, object_type: &ObjectTypeName, properties: &[&str]) -> bool {
        let mut found = false;
        for def in self.model.object_types() {
            if !self.model.is_a(def.name.as_str(), object_type.as_str()) {
                continue;
            }
            found = true;
            let Ok(tables) = self.model.tables(def.name.as_str()) else {
                return false;
            };
            let physical = |property: &str| {
                tables.iter().any(|table| {
                    table
                        .columns
                        .iter()
                        .any(|col| col.property.as_str() == property && col.column.is_some())
                })
            };
            if !properties.iter().all(|property| physical(property)) {
                return false;
            }
        }
        found
    }

    fn load_reference(
        &self,
        key: &FactKey,
        max_bytes: u64,
    ) -> Result<Option<BoundedFact>, CellError> {
        let reader = self.reader();
        let mut limits =
            ReactiveLimits::from_profile(&norn_ir::ResourceLimitProfile::norn_limits_v1());
        limits.max_candidate_bytes_per_commit = max_bytes;
        limits.max_scan = 1;
        let mut budget = DecodeBudget::new(&limits);
        let version = version_of(&reader, key)?;
        let identity = reader.object_identity_with_budget(
            MAIN_WORLD,
            key.object_type.as_str(),
            &key.key,
            &mut budget,
        )?;
        let (concrete_type, values) = match identity {
            crate::reactive::BudgetedIdentityRead::Found { object_type, .. } => {
                (Some(ObjectTypeName(object_type)), Some(BTreeMap::new()))
            }
            crate::reactive::BudgetedIdentityRead::Missing => (None, None),
            crate::reactive::BudgetedIdentityRead::Exhausted => return Ok(None),
        };
        reader.refuse_disputed_subject(key)?;
        Ok(Some(BoundedFact {
            concrete_type,
            state: FactState { version, values },
        }))
    }

    fn load_projected(
        &self,
        key: &FactKey,
        properties: &[&str],
        max_bytes: u64,
    ) -> Result<Option<BoundedFact>, CellError> {
        if properties.is_empty() {
            return self.load_reference(key, max_bytes);
        }
        let reader = self.reader();
        let mut limits =
            ReactiveLimits::from_profile(&norn_ir::ResourceLimitProfile::norn_limits_v1());
        limits.max_candidate_bytes_per_commit = max_bytes;
        limits.max_scan = 1;
        let mut budget = DecodeBudget::new(&limits);
        let version = version_of(&reader, key)?;
        let state = match reader.object_properties_with_budget(
            MAIN_WORLD,
            key.object_type.as_str(),
            &key.key,
            properties,
            &mut budget,
        )? {
            BudgetedRead::Found(record) => BoundedFact {
                concrete_type: Some(ObjectTypeName(record.object_type)),
                state: FactState {
                    version,
                    values: Some(record.values),
                },
            },
            BudgetedRead::Missing => BoundedFact {
                concrete_type: None,
                state: FactState {
                    version,
                    values: None,
                },
            },
            BudgetedRead::Exhausted => return Ok(None),
        };
        reader.refuse_disputed_subject(key)?;
        Ok(Some(state))
    }

    fn load_bounded(
        &self,
        key: &FactKey,
        max_bytes: u64,
    ) -> Result<Option<BoundedFact>, CellError> {
        let reader = self.reader();
        let mut limits =
            ReactiveLimits::from_profile(&norn_ir::ResourceLimitProfile::norn_limits_v1());
        limits.max_candidate_bytes_per_commit = max_bytes;
        limits.max_scan = 1;
        let mut budget = DecodeBudget::new(&limits);
        let version = version_of(&reader, key)?;
        let state = match reader.object_with_budget(
            MAIN_WORLD,
            key.object_type.as_str(),
            &key.key,
            &mut budget,
        )? {
            BudgetedRead::Found(record) => BoundedFact {
                concrete_type: Some(ObjectTypeName(record.object_type)),
                state: FactState {
                    version,
                    values: Some(record.values),
                },
            },
            BudgetedRead::Missing => BoundedFact {
                concrete_type: None,
                state: FactState {
                    version,
                    values: None,
                },
            },
            BudgetedRead::Exhausted => return Ok(None),
        };
        reader.refuse_disputed_subject(key)?;
        Ok(Some(state))
    }

    fn load_link(&self, key: &LinkKey) -> Result<LinkState, CellError> {
        let reader = self.reader();
        reader.refuse_disputed_subject(&key.source)?;
        reader.refuse_disputed_subject(&key.target)?;
        link_state(&reader, key)
    }

    fn read_predicate(
        &self,
        predicate: &PredicateQuery,
        max_members: usize,
        max_bytes: u64,
    ) -> Result<Option<Vec<PredicateObject>>, CellError> {
        let reader = self.reader();
        let objects =
            predicate_objects(&reader, predicate, max_members.saturating_add(1), max_bytes)?;
        if let Some(objects) = &objects {
            for object in objects {
                reader.refuse_disputed_subject(&object.key)?;
            }
        }
        Ok(objects)
    }

    fn read_predicate_for_action(
        &self,
        predicate: &PredicateQuery,
        max_members: usize,
        max_bytes: u64,
        authorize: &mut dyn FnMut(&PredicateObject) -> bool,
    ) -> Result<PredicateActionRead, CellError> {
        crate::link_guard::read_predicate_for_action(
            &self.reader(),
            predicate,
            max_members,
            max_bytes,
            authorize,
            predicate_objects,
        )
    }

    fn read_link_targets(
        &self,
        source: &FactKey,
        link: &str,
        max_targets: usize,
        max_key_bytes: u64,
    ) -> Result<Option<Vec<LinkReadTarget>>, CellError> {
        let reader = self.reader();
        reader.refuse_disputed_subject(source)?;
        let Some(targets) = reader.link_targets_with_versions(
            MAIN_WORLD,
            source.object_type.as_str(),
            link,
            &source.key,
            max_targets.saturating_add(1),
            max_key_bytes,
        )?
        else {
            return Ok(None);
        };
        if targets.len() > max_targets {
            return Ok(None);
        }
        let mut reads = Vec::with_capacity(targets.len());
        for (target, target_type, version) in targets {
            let key = LinkKey::new(source.clone(), link, FactKey::new(target_type, target));
            reader.refuse_disputed_subject(&key.target)?;
            reads.push(LinkReadTarget {
                version: FactVersion(version),
                key,
            });
        }
        sort_link_read_targets(&reader, &mut reads);
        Ok(Some(reads))
    }

    fn fact_property_markings(
        &self,
        key: &FactKey,
        version: FactVersion,
        properties: Option<&[&str]>,
    ) -> Result<Option<std::collections::BTreeSet<String>>, CellError> {
        crate::link_lineage::fact_property_markings(&self.reader(), key, version, properties)
    }

    fn presence_preserving_markings(
        &self,
    ) -> Result<std::collections::BTreeSet<String>, CellError> {
        crate::disclosure::presence_preserving(&self.reader())
    }

    fn link_markings(
        &self,
        key: &LinkKey,
    ) -> Result<norn_kernel::cell_host::LinkMarkingsLookup, CellError> {
        self.reader()
            .link_markings(
                MAIN_WORLD,
                key.source.object_type.as_str(),
                &key.link,
                &key.source.key,
                &key.target.key,
            )
            .map(norn_kernel::cell_host::LinkMarkingsLookup::Known)
    }

    fn commit(
        &mut self,
        commit: CellCommit<FactEvent, JsonObject, JsonObject>,
    ) -> Result<CommitReceipt, CommitError<CellError>> {
        self.commit_in_tx(commit, None, None, None)
    }

    fn commit_action_references(
        &mut self,
        commit: CellCommit<FactEvent, JsonObject, JsonObject>,
        proof: ActionReferenceReads,
        quantity: Option<(&norn_ir::quantity_ledger::QuantityRequest, &str)>,
    ) -> Result<CommitReceipt, CommitError<CellError>> {
        if quantity.is_some() {
            return Err(CommitError::Host(CellError::DefinitionMigrationRefused(
                "migration backfill actions may not post quantity reservations".to_owned(),
            )));
        }
        self.commit_in_tx(commit, None, None, Some(&proof))
    }

    fn commit_action_quantity(
        &mut self,
        _commit: CellCommit<FactEvent, JsonObject, JsonObject>,
        _requests: &[norn_ir::quantity_ledger::QuantityRequest],
        _idempotency_key: &str,
    ) -> Result<CommitReceipt, CommitError<CellError>> {
        Err(CommitError::Host(CellError::DefinitionMigrationRefused(
            "migration backfill actions may not post quantity reservations".to_owned(),
        )))
    }

    fn commit_stamped(
        &mut self,
        commit: CellCommit<FactEvent, JsonObject, JsonObject>,
        proof: norn_kernel::CreatorStampProof,
        references: Option<ActionReferenceReads>,
        quantity: Option<(&norn_ir::quantity_ledger::QuantityRequest, &str)>,
    ) -> Result<CommitReceipt, CommitError<CellError>> {
        if quantity.is_some() {
            return Err(CommitError::Host(CellError::DefinitionMigrationRefused(
                "migration backfill actions may not post quantity reservations".to_owned(),
            )));
        }
        self.commit_in_tx(commit, Some(proof), None, references.as_ref())
    }

    fn commit_action_with_quantity_mode(
        &mut self,
        commit: CellCommit<FactEvent, JsonObject, JsonObject>,
        stamp: Option<norn_kernel::CreatorStampProof>,
        references: Option<ActionReferenceReads>,
        quantity: Option<(
            &norn_ir::quantity_ledger::QuantityRequest,
            &str,
            norn_kernel::QuantityFenceMode,
        )>,
    ) -> Result<CommitReceipt, CommitError<CellError>> {
        if quantity.is_some() {
            return Err(CommitError::Host(CellError::DefinitionMigrationRefused(
                "migration backfill actions may not post quantity reservations".to_owned(),
            )));
        }
        self.commit_in_tx(commit, stamp, None, references.as_ref())
    }

    fn commit_owned_rows(
        &mut self,
        commit: CellCommit<FactEvent, JsonObject, JsonObject>,
        proof: OwnedRowsCommitProof,
    ) -> Result<CommitReceipt, CommitError<CellError>> {
        if proof.quantity().is_some() {
            return Err(CommitError::Host(CellError::DefinitionMigrationRefused(
                "migration backfill actions may not post quantity reservations".to_owned(),
            )));
        }
        self.commit_in_tx(commit, None, Some(proof), None)
    }

    fn perform(&mut self) -> Result<Option<Performed<JsonObject>>, CellError> {
        Ok(None)
    }

    fn observe(&mut self) -> Result<Option<Observed<JsonObject>>, CellError> {
        Ok(None)
    }

    fn clock(&mut self) -> Result<Option<DueTimer<JsonObject>>, CellError> {
        Ok(None)
    }

    fn publish(&mut self, _receipt: &CommitReceipt) -> Result<(), CellError> {
        Ok(())
    }
}
