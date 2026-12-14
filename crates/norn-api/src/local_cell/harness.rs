//! `norn test` scenario seam (OBS-EVIDENCE-1): trusted local-fixture intake and
//! reviewed quarantine assertions over an isolated in-memory [`LocalCell`].
//!
//! The seam is reachable only through [`ScenarioCell`], compiled only with the
//! `scenario-harness` feature (enabled by `norn-cli` alone) and constructible
//! only in memory, so no file-backed or served cell ever exposes it.
//! Inspection is not a privileged read: it runs the findings review route
//! (`GET /v1/objects/{type}/{id}/findings`) for the step's actor under the same
//! read policy, and returns only counts and the quarantine flag.

use std::collections::{BTreeMap, BTreeSet};
use std::ops::Deref;
use std::sync::{Arc, Mutex, RwLock};

use http::StatusCode;
use norn_cell::MAIN_WORLD;

use super::function_fixture::{
    Answers, ConnectorChaosReport, ConnectorFaultSpec, Fixture, FixtureAuthorities,
    FixtureDispatch, run_connector_chaos,
};
use super::policy::{LocalObjectAccess, with_actor, with_authority};
use super::{LocalActor, LocalCell, LocalCellPacks};
use crate::authz::{Operation, read_denied};
use crate::clock::Clock as _;
use crate::definition_routes::authorize;
use crate::object_review::get_object_findings;
use crate::refusal::Refusal;
use crate::scope::{CellScope, ScopeQuery};
use crate::sources::{KeptUpload, kept_upload};
use crate::uploads::{
    self, PinnedIngestReceipt, PinnedIngestRequest, PinnedUploadContext, S3Config, Store,
    UploadObject,
};

/// Most versions of one subject inspected for the observation that wrote it,
/// matching the SOURCE-AGREE-1 history bound. A longer history is refused
/// explicitly rather than answered from a partial scan.
const MAX_SOURCE_HISTORY: u64 = 4_096;
const MAX_FIXTURE_STORAGE_BYTES: usize = 64 * 1024 * 1024;

/// Result of trusted local Core 07 capture, including inbox replay identity.
#[derive(Debug)]
pub struct LocalObservationCapture {
    /// Cell-derived retained evidence identity.
    pub observation_id: String,
    /// Whether this exact capture was already retained, pending or consumed.
    pub replayed: bool,
}

/// What a quarantine assertion may see of one reviewed source subject: no
/// values, findings bodies or lineage.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LocalObservationQuality {
    /// Whether current findings exclude this subject from authoritative reads.
    pub quarantined: bool,
    /// How many findings the caller's review read discloses.
    pub finding_count: usize,
}

/// An in-memory [`LocalCell`] that also carries the scenario-harness seam.
pub struct ScenarioCell {
    cell: LocalCell,
    answers: Answers,
    function_grants: RwLock<BTreeSet<String>>,
    upload_objects: Mutex<BTreeMap<String, Vec<u8>>>,
}

impl Deref for ScenarioCell {
    type Target = LocalCell;

    fn deref(&self) -> &LocalCell {
        &self.cell
    }
}

impl LocalCell {
    fn with_question_runtime<T>(
        &self,
        snapshot: Arc<super::PolicySnapshot>,
        run: impl FnOnce(
            &dyn crate::question_routes::AdHocQuestions<norn_cell::engine::NativeEngine>,
        ) -> Result<T, Refusal>,
    ) -> Result<T, Refusal> {
        let authority = crate::question_routes::revision::DerivedQuestions::with_access(
            self.disclosure.handle_key,
            self.scope().clone(),
            super::policy::ScenarioReadPolicy(snapshot),
        )
        .with_cache(self.question_cache.clone());
        run(&authority.questions_at(&self.host, self.clock_ms())?)
    }

    fn with_copied_host(
        &self,
        host: crate::host::DevHost<norn_cell::engine::NativeEngine>,
        clock_ms: u64,
        snapshot: &Arc<super::PolicySnapshot>,
    ) -> Result<Self, Refusal> {
        let snapshot = {
            let child = host.cell()?;
            let reader = child.owner().read();
            let identity = reader
                .active_definitions_identity()
                .map_err(Refusal::host)?;
            let foreign = reader
                .database_revision()
                .map_err(Refusal::host)?
                .map(|(_, revision)| revision);
            if identity.as_ref() != snapshot.identity() {
                return Err(Refusal::host("the scenario copy has different definitions"));
            }
            let identity = identity
                .ok_or_else(|| Refusal::host("the scenario copy has no active definitions"))?;
            if snapshot.foreign_revision == foreign {
                Arc::clone(snapshot)
            } else {
                Arc::new(snapshot.for_revision(identity, foreign))
            }
        };
        let mut cell = Self::new(host, clock_ms, snapshot);
        cell.question_cache = self.question_cache.clone();
        Ok(cell)
    }

    /// Evaluate a retained name or an inline question under this world's policy.
    pub fn scenario_question(
        &self,
        scope: &ScopeQuery,
        actor: Option<&LocalActor>,
        question: &norn_ir::RuntimeValue,
    ) -> Result<norn_ir::RuntimeValue, Refusal> {
        use crate::privacy::serialize_disclosed;
        use crate::question_routes::{
            EvaluateRequest, evaluate_fork_question, evaluate_question, get_world_answer,
            get_world_fork_answer,
        };
        self.admit_read(scope, actor)?;
        let _epoch = self.definitions_epoch.read().map_err(Refusal::host)?;
        let (_, snapshot) = self.prepare_read()?;
        let id = actor.map(|a| a.user_id.as_str());
        let doc = with_authority(actor, &self.policies, &snapshot, || {
            self.with_question_runtime(Arc::clone(&snapshot), |runtime| {
                if let Some(name) = question.as_str() {
                    if self.host.is_scenario() {
                        serialize_disclosed(&get_world_fork_answer(
                            &self.host, scope, id, name, runtime,
                        )?)
                    } else {
                        serialize_disclosed(&get_world_answer(
                            &self.host, scope, id, name, runtime,
                        )?)
                    }
                } else {
                    let request = EvaluateRequest {
                        question: norn_ir::runtime::decode(question).map_err(Refusal::invalid)?,
                    };
                    if self.host.is_scenario() {
                        serialize_disclosed(&evaluate_fork_question(
                            &self.host, scope, id, &request, runtime,
                        )?)
                    } else {
                        serialize_disclosed(&evaluate_question(
                            &self.host, scope, id, &request, runtime,
                        )?)
                    }
                }
            })
        })?;
        norn_ir::RuntimeValue::from_json_text(&doc).map_err(Refusal::host)
    }
}

impl ScenarioCell {
    /// Install a question from the compiled pack through the same admission route as hosted cells.
    pub fn install_question(&self, id: &str, payload: &str) -> Result<(), Refusal> {
        let _epoch = self.definitions_epoch.write().map_err(Refusal::host)?;
        let (_, snapshot) = self.prepare_read()?;
        let owner = LocalActor::owner(super::LOCAL_OWNER_ACTOR);
        let scope = ScopeQuery {
            org_id: Some(self.scope().org_id.clone()),
            environment_id: Some(self.scope().environment_id.clone()),
        };
        let request = crate::definition_routes::InstallDefinitionRequest {
            kind: "question".into(),
            id: id.into(),
            payload: serde_json::value::RawValue::from_string(payload.to_owned())
                .map_err(Refusal::host)?,
            expected_version: None,
            signoff: None,
        };
        with_authority(Some(&owner), &self.policies, &snapshot, || {
            super::policy::with_pack_question_bootstrap(|| {
                self.with_question_runtime(Arc::clone(&snapshot), |runtime| {
                    crate::definition_routes::install_definition(
                        &self.host,
                        &scope,
                        Some(&owner.user_id),
                        &self.kinds,
                        Some(runtime),
                        &request,
                        self.clock_ms(),
                    )
                })
            })
        })?;
        Ok(())
    }

    /// Copy the verified current revision into a fixture-only cell for a bounded set of steps.
    pub fn fork_at(&self, world: &str, at_commit: Option<u64>) -> Result<LocalCell, Refusal> {
        let _epoch = self.definitions_epoch.read().map_err(Refusal::host)?;
        let (_, snapshot) = self.prepare_read()?;
        let parent = self.host.cell()?;
        let store = parent.owner();
        let base = store.verified_head().map_err(Refusal::from_compute)?;
        if at_commit.is_some_and(|pin| pin != base.commits) {
            return Err(Refusal::new(
                StatusCode::CONFLICT,
                "scenario.stale_base",
                "fork base has moved",
                "the requested commit must be the current head",
            ));
        }
        let bytes = store
            .fork_bytes()
            .map_err(Refusal::from_compute)?
            .saturating_add(crate::scenarios::FORK_GROWTH_BYTES);
        if bytes > crate::scenarios::MAX_FORK_BYTES {
            return Err(Refusal::invalid("scenario fork exceeds its storage budget"));
        }
        let reader = store.read();
        let host = self.host.scenario_host(
            &reader,
            || {
                let child = store.fork(world, &base).map_err(Refusal::from_compute)?;
                child.cap_fork_bytes(bytes).map_err(Refusal::from_compute)?;
                Ok(child)
            },
            super::echo_payload,
        )?;
        self.cell.with_copied_host(host, self.clock_ms(), &snapshot)
    }

    /// Copy the committed main world into an isolated scenario at `clock_ms`.
    ///
    /// The copy starts with empty fixture answers, function grants and upload
    /// storage. Use a provisioned template before running scenario steps.
    ///
    /// # Errors
    /// The template's authority cannot be verified or SQLite cannot copy it.
    pub fn clone_fresh_in_memory(&self, clock_ms: u64) -> Result<Self, Refusal> {
        let _epoch = self.definitions_epoch.read().map_err(Refusal::host)?;
        let (_, snapshot) = self.prepare_read()?;
        let parent = self.host.cell()?;
        let store = parent.owner();
        let reader = store.read();
        self.host.retained(&reader)?;
        self.host.marking_catalog(&reader)?;
        let answers = Answers::default();
        let responder = answers.clone();
        let host = self.host.scenario_host(
            &reader,
            || {
                let backup = tempfile::NamedTempFile::new().map_err(Refusal::host)?;
                store.backup_to_file(backup.path()).map_err(Refusal::host)?;
                let engine =
                    norn_cell::engine::NativeEngine::open_in_memory_from_file(backup.path())
                        .map_err(Refusal::host)?;
                norn_cell::HostStore::from_engine(engine, store.model().clone())
                    .map_err(Refusal::host)
            },
            move |command| responder.respond(command),
        )?;
        Ok(Self {
            cell: self.cell.with_copied_host(host, clock_ms, &snapshot)?,
            answers,
            function_grants: RwLock::default(),
            upload_objects: Mutex::default(),
        })
    }

    /// Boot an isolated in-memory scenario cell; see [`LocalCell::open_in_memory`].
    ///
    /// # Errors
    /// As [`LocalCell::open_in_memory`].
    pub fn open_in_memory(
        scope: CellScope,
        clock_ms: u64,
        packs: &LocalCellPacks<'_>,
    ) -> Result<Self, Refusal> {
        let answers = Answers::default();
        let responder = answers.clone();
        Ok(Self {
            cell: LocalCell::open_in_memory_answering(scope, clock_ms, packs, move |command| {
                responder.respond(command)
            })?,
            answers,
            function_grants: RwLock::new(BTreeSet::new()),
            upload_objects: Mutex::default(),
        })
    }

    /// Save this committed scenario cell's SQLite state to a standalone snapshot file.
    ///
    /// # Errors
    /// Returns a [`Refusal`] when the cell lock or SQLite backup fails.
    pub fn save_snapshot(&self, dest: &std::path::Path) -> Result<(), Refusal> {
        let cell = self.host.cell()?;
        cell.owner().backup_to_file(dest).map_err(Refusal::host)
    }

    /// Boot an isolated in-memory scenario cell from a pre-provisioned SQLite snapshot.
    ///
    /// The active definition set's model hash, receipt digest, and scope are re-verified
    /// fail-closed before serving any action or read.
    ///
    /// # Errors
    /// Returns a [`Refusal`] when the snapshot is unreadable, unprovisioned, or fails verification.
    pub fn open_in_memory_from_snapshot(
        src: &std::path::Path,
        scope: CellScope,
        clock_ms: u64,
    ) -> Result<Self, Refusal> {
        let answers = Answers::default();
        let responder = answers.clone();
        Ok(Self {
            cell: LocalCell::reopen_in_memory_answering(src, scope, clock_ms, move |command| {
                responder.respond(command)
            })?,
            answers,
            function_grants: RwLock::new(BTreeSet::new()),
            upload_objects: Mutex::default(),
        })
    }

    pub fn grant_function_authorities(&self, authorities: &[String]) -> Result<(), Refusal> {
        let granted: BTreeSet<String> = authorities.iter().cloned().collect();
        let mut slot = self.function_grants.write().map_err(Refusal::host)?;
        self.cell
            .host
            .set_result_authorizer(Box::new(FixtureAuthorities(granted.clone())))?;
        *slot = granted;
        Ok(())
    }

    pub fn retain_fixture_receipt(&self, dispatch: &FixtureDispatch) -> Result<String, Refusal> {
        let cell = &self.cell;
        let _epoch = cell.definitions_epoch.read().map_err(Refusal::host)?;
        let grants = self.function_grants.read().map_err(Refusal::host)?.clone();
        let mut guard = cell.host.cell()?;
        Fixture {
            cell: &mut guard,
            tenant: &cell.host.scope().key(),
            now: cell.clock.now(),
            grants,
            answers: &self.answers,
        }
        .retain(dispatch)
    }

    /// Run one deterministic connector chaos fault over the cell's real outbox ledger,
    /// proving single remote effect and matching durable local reconciliation.
    ///
    /// # Errors
    /// Returns [`Refusal`] if another command is pending or outbox reconciliation fails.
    pub fn run_connector_fault(
        &self,
        spec: &ConnectorFaultSpec,
    ) -> Result<ConnectorChaosReport, Refusal> {
        let cell = &self.cell;
        let _epoch = cell.definitions_epoch.read().map_err(Refusal::host)?;
        let mut guard = cell.host.cell()?;
        run_connector_chaos(&mut guard, cell.clock.now(), spec)
    }

    /// Upload fixture bytes to this scenario's in-memory store, then complete
    /// them through the shared upload record path under the local policy and clock.
    pub fn retain_fixture_upload(
        &self,
        scope: &ScopeQuery,
        actor: Option<&LocalActor>,
        (file_name, content_type, sha256): (&str, &str, &str),
        read: impl FnOnce() -> Result<Vec<u8>, Refusal>,
    ) -> Result<KeptUpload, Refusal> {
        let cell = &self.cell;
        let actor = actor.ok_or_else(read_denied)?;
        cell.scope()
            .admit(scope.org_id.as_deref(), scope.environment_id.as_deref())?;
        with_actor(Some(actor), || {
            authorize(
                &cell.host,
                scope,
                Some(&actor.user_id),
                Operation::SyncSource("upload".to_owned()),
            )
        })?;
        let store = Store::for_content_type(content_type);
        let bucket = match store {
            Store::Uploads => "scenario-uploads",
            Store::Documents => "scenario-documents",
        };
        let storage = S3Config::fixed(
            "https://scenario.invalid",
            bucket,
            "auto",
            "local",
            "scenario",
        );
        let name = uploads::upload_key_name(file_name);
        let mut objects = self.upload_objects.lock().map_err(Refusal::host)?;
        let key = format!("uploads/{}/{}-{name}", cell.scope().key(), objects.len());
        if key.contains("..") {
            return Err(Refusal::invalid(
                "the fixture upload key contains consecutive dots",
            ));
        }
        let bytes = read()?;
        uploads::check_upload_size(u64::try_from(bytes.len()).unwrap_or(u64::MAX))?;
        let used = objects.values().map(Vec::len).sum::<usize>();
        if used.saturating_add(bytes.len()) > MAX_FIXTURE_STORAGE_BYTES {
            return Err(Refusal::new(
                StatusCode::PAYLOAD_TOO_LARGE,
                "upload.too_large",
                "a scenario keeps at most 64 MiB of upload fixtures",
                "use fewer or smaller upload fixtures",
            ));
        }
        let _epoch = cell.definitions_epoch.write().map_err(Refusal::host)?;
        let id = uploads::upload_id(store, &key, &storage);
        let object = UploadObject {
            id: &id,
            store,
            uri: &storage.uri(&key),
            content_type,
            file_name,
            owner: &actor.user_id,
            prior_columns: &[],
        };
        let stored = objects.entry(id.clone()).or_insert(bytes);
        match uploads::complete_upload(&cell.host, object, stored, Some(sha256), cell.clock_ms()) {
            Ok((kept, _profile)) => {
                let _refreshed = cell.refresh_policies();
                Ok(kept)
            }
            Err(error) => {
                objects.remove(&id);
                Err(error)
            }
        }
    }

    /// Pipe retained verified upload bytes into an already-admitted `Norn.mapping`
    /// through the shared pinned-ingest pipeline.
    pub fn ingest_fixture_upload(
        &self,
        scope: &ScopeQuery,
        actor: Option<&LocalActor>,
        upload_id: &str,
        request: &PinnedIngestRequest,
    ) -> Result<PinnedIngestReceipt, Refusal> {
        let cell = &self.cell;
        let actor = actor.ok_or_else(read_denied)?;
        cell.scope()
            .admit(scope.org_id.as_deref(), scope.environment_id.as_deref())?;
        with_actor(Some(actor), || {
            authorize(
                &cell.host,
                scope,
                Some(&actor.user_id),
                Operation::SyncSource("upload".to_owned()),
            )
        })?;
        let bytes = {
            let objects = self.upload_objects.lock().map_err(Refusal::host)?;
            objects.get(upload_id).cloned().ok_or_else(|| {
                Refusal::new(
                    StatusCode::NOT_FOUND,
                    "upload.not_found",
                    "no such retained upload",
                    "no such retained upload",
                )
            })?
        };
        let _epoch = cell.definitions_epoch.read().map_err(Refusal::host)?;
        let kept = kept_upload(&cell.host, upload_id)
            .map_err(Refusal::host)?
            .ok_or_else(|| {
                Refusal::new(
                    StatusCode::NOT_FOUND,
                    "upload.not_found",
                    "no such completed upload",
                    "no such completed upload",
                )
            })?;
        let sha256 = uploads::sha256_hex(&bytes);
        let now_ms = cell.clock_ms();
        let ctx = PinnedUploadContext {
            upload_id: &kept.upload_id,
            uri: &kept.uri,
            file_name: &kept.file_name,
            recorded_sha256: &kept.sha256,
            actor: &actor.user_id,
            started_ms: now_ms,
            now_ms,
            max_rows: norn_cell::mapping_page::MAX_PAGE_RECORDS,
            budget: None,
        };
        uploads::ingest_pinned_upload(&cell.host, &ctx, request, &bytes, &sha256)
    }

    /// Capture a trusted local source fixture through the real Core 07 boundary.
    /// It accepts raw evidence only: the admitted mapping derives every fact.
    ///
    /// # Errors
    /// Invalid framing, missing admitted mapping pins, or cell/store failure.
    pub fn capture_observation(
        &self,
        observed: &norn_kernel::Observed<norn_ir::RuntimeValue>,
        mapping: &norn_cell::mapping_bundle::MappingInput,
    ) -> Result<LocalObservationCapture, Refusal> {
        let cell = &self.cell;
        let _epoch = cell.definitions_epoch.read().map_err(Refusal::host)?;
        let (observation_id, replayed) =
            cell.host
                .capture_local_observation(observed, mapping, cell.clock.now())?;
        Ok(LocalObservationCapture {
            observation_id,
            replayed,
        })
    }

    /// Review one subject as `actor` and report its quarantine and finding count.
    ///
    /// The findings review route decides disclosure (Population, Values and
    /// Sources on the row): a caller it refuses gets that same refusal. A
    /// subject no retained observation wrote is refused, so an action-created
    /// row can never satisfy a quarantine assertion by having no findings.
    ///
    /// # Errors
    /// The review route's refusal, `request.invalid` for a subject that was
    /// not captured by observation, or a store failure.
    pub fn inspect_observation(
        &self,
        scope: &ScopeQuery,
        actor: Option<&LocalActor>,
        object_type: &str,
        id: &str,
    ) -> Result<LocalObservationQuality, Refusal> {
        let cell = &self.cell;
        let _epoch = cell.definitions_epoch.read().map_err(Refusal::host)?;
        let (version, snapshot) = cell.prepare_read()?;
        let actor_id = actor.map(|caller| caller.user_id.as_str());
        let reviewed = with_authority(actor, &cell.policies, &snapshot, || {
            get_object_findings(
                &cell.host,
                scope,
                actor_id,
                object_type,
                id,
                &LocalObjectAccess {
                    snapshot: Arc::clone(&snapshot),
                    host: &cell.host,
                    version,
                },
            )
        })?;
        if !self.observed_source_subject(object_type, id)? {
            return Err(Refusal::invalid(format!(
                "`{object_type}` `{id}` is not a retained source subject: no captured observation wrote it"
            )));
        }
        Ok(LocalObservationQuality {
            quarantined: reviewed.quarantined,
            finding_count: reviewed.findings.len(),
        })
    }

    /// Whether a commit that consumed an observation wrote any version of the
    /// subject. Every version is checked, oldest first (an observed write is
    /// usually version 1), so the observed version is never skipped.
    fn observed_source_subject(&self, object_type: &str, id: &str) -> Result<bool, Refusal> {
        let host = &self.cell.host;
        let _reading = host.reading();
        let guard = host.cell()?;
        let reader = guard.owner().read();
        let Some(row) = reader
            .object(MAIN_WORLD, object_type, id)
            .map_err(Refusal::host)?
        else {
            return Ok(false);
        };
        if row.version > MAX_SOURCE_HISTORY {
            return Err(Refusal::invalid(format!(
                "`{object_type}` `{id}` has {} versions, beyond the {MAX_SOURCE_HISTORY}-version bound of a quarantine assertion",
                row.version
            )));
        }
        for version in 1..=row.version {
            let receipt = reader
                .receipt_for_fact_version(MAIN_WORLD, object_type, id, version)
                .map_err(Refusal::host)?;
            if matches!(
                receipt.body.consumed,
                Some(norn_cell::Consumption::Observation { .. })
            ) {
                return Ok(true);
            }
        }
        Ok(false)
    }
}

impl ScenarioCell {
    /// Capture committed state for the isolated exploration session.
    pub(crate) fn explore_snapshot(&self) -> Result<crate::explore::Snapshot, Refusal> {
        use serde_json::{Value, json};
        const MAX_ROWS: usize = 4_096;
        const MAX_COMMITS: u64 = 4_096;
        let host = &self.cell.host;
        let _reading = host.reading();
        let guard = host.cell()?;
        let reader = guard.owner().read();
        let head = guard.owner().verified_head().map_err(Refusal::host)?;
        if head.commits > MAX_COMMITS {
            return Err(Refusal::invalid("exploration commit limit exceeded"));
        }
        let mut rows = std::collections::BTreeMap::new();
        let mut object_types = Vec::new();
        let catalog = reader.model().type_catalog();
        for kind in reader.model().object_types() {
            object_types.push(json!({"name":kind.name,"immutable":kind.immutable,
                "lifecycles":catalog.lifecycles(&kind.name).into_values().collect::<Vec<_>>(),
                "properties":kind.properties, "lineage":catalog.lineage(&kind.name)}));
            let (keys, exhausted) = reader
                .root_rows(MAIN_WORLD, kind.name.as_str(), MAX_ROWS)
                .map_err(Refusal::host)?;
            if !exhausted {
                return Err(Refusal::invalid("exploration row limit exceeded"));
            }
            for (id, object_type) in keys {
                let key = (object_type, id);
                if rows.contains_key(&key) {
                    continue;
                }
                if let Some(record) = reader
                    .object(MAIN_WORLD, &key.0, &key.1)
                    .map_err(Refusal::host)?
                {
                    rows.insert(
                        key,
                        crate::explore::ObjectRow {
                            object_type: record.object_type,
                            id: record.id,
                            scope: record.scope,
                            version: record.version,
                            values: record.values,
                        },
                    );
                }
            }
            if rows.len() > MAX_ROWS {
                return Err(Refusal::invalid("exploration row limit exceeded"));
            }
        }
        let artifacts = reader
            .installed_definitions(None)
            .map_err(Refusal::host)?
            .map(|set| serde_json::from_str::<Vec<Value>>(&set.canonical_set))
            .transpose()
            .map_err(Refusal::host)?
            .unwrap_or_default();
        let effects = reader
            .receipts()
            .map_err(Refusal::host)?
            .into_iter()
            .filter(|receipt| {
                !(receipt.body.enqueued.is_empty() && receipt.body.scheduled.is_empty())
            })
            .map(|receipt| {
                let effect = norn_ir::runtime::encode(&json!({
                    "commitSeq":receipt.body.commit_seq, "enqueued":receipt.body.enqueued,
                    "scheduled":receipt.body.scheduled,
                }))
                .map_err(Refusal::host)?;
                Ok((receipt.hash, effect))
            })
            .collect::<Result<_, Refusal>>()?;
        Ok(crate::explore::Snapshot {
            rows,
            commits: head.commits,
            sequence: head.seq,
            effects,
            artifacts,
            object_types,
        })
    }
}

impl ScenarioCell {
    /// Evaluate a bounded candidate predicate over all matching committed rows.
    pub fn explore_invariant_holds(
        &self,
        program: &norn_ir::v2::core::CoreProgram,
        object_type: Option<&str>,
    ) -> Result<bool, Refusal> {
        crate::explore::invariant_holds(&self.explore_snapshot()?, program, object_type)
    }
}

impl ScenarioCell {
    /// Capture ephemeral decision provenance for an operation on this scenario.
    pub fn explore_trace<T>(&self, run: impl FnOnce(&Self) -> T) -> (T, serde_json::Value) {
        super::explore_trace::capture(|| run(self))
    }
}

impl ScenarioCell {
    /// Commit one fixture object and its links straight to the cell: a v2
    /// object type has no generic upsert action to seed it through.
    ///
    /// # Errors
    /// The cell refuses the commit.
    pub fn seed_object(
        &self,
        (object_type, id): (&str, &str),
        values: norn_ir::RuntimeObject,
        links: Vec<(String, String, String)>,
    ) -> Result<(), Refusal> {
        use norn_kernel::CellHost as _;
        let key = norn_kernel::FactKey::new(object_type, id);
        let _epoch = self.cell.definitions_epoch.read().map_err(Refusal::host)?;
        let mut cell = self.cell.host.cell()?;
        let expected = cell.load(&key).map_err(Refusal::host)?.version;
        let mut commit = norn_kernel::CellCommit::empty();
        commit.links = links
            .into_iter()
            .map(|(link, target_type, target)| norn_kernel::LinkWrite {
                key: norn_kernel::LinkKey::new(
                    key.clone(),
                    link,
                    norn_kernel::FactKey::new(target_type, target),
                ),
                expected: norn_kernel::FactVersion(0),
                mutation: norn_kernel::LinkMutation::Add {
                    values: norn_ir::RuntimeObject::new(),
                },
            })
            .collect();
        commit.writes.push(norn_kernel::FactWrite {
            key,
            expected,
            mutation: norn_kernel::FactMutation::Put { values },
        });
        cell.commit(commit)
            .map(drop)
            .map_err(|error| Refusal::host(format!("{error:?}")))
    }
}
