use std::sync::{Mutex, PoisonError};

use anyhow::Result;
use norn_api::HttpRequest;
use norn_api::route_table::{RouteEffect, effect, installing};
use norn_cell::CellError;

use crate::access::{ADMISSION, PROJECTIONS};
use crate::alarm::Covered;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Plan {
    Refuse,
    Pass,
    Guard,
}

pub(crate) enum Outcome {
    Untouched,
    WroteUncovered,
    WroteCovered,
    Unarmed(anyhow::Error),
}

type GuardFn<C> = Box<dyn FnOnce() -> Result<C> + Send>;

enum State<C> {
    Idle,
    Refuse,
    Pass { wrote: bool },
    Armed(GuardFn<C>),
    Covered,
    Failed(anyhow::Error),
}

pub(crate) struct WriteGate<C = Covered>(Mutex<State<C>>);

impl<C> Default for WriteGate<C> {
    fn default() -> Self {
        Self(Mutex::new(State::Idle))
    }
}

pub(crate) struct WriteScope<'a, C = Covered>(&'a WriteGate<C>);

impl<C> WriteGate<C> {
    pub(crate) fn enter(
        &self,
        plan: Plan,
        guard: impl FnOnce() -> Result<C> + Send + 'static,
    ) -> WriteScope<'_, C> {
        let next = match plan {
            Plan::Refuse => State::Refuse,
            Plan::Pass => State::Pass { wrote: false },
            Plan::Guard => State::Armed(Box::new(guard)),
        };
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = next;
        WriteScope(self)
    }

    pub(crate) fn before_write(&self) -> Result<(), CellError> {
        let pending = {
            let mut state = self.0.lock().unwrap_or_else(PoisonError::into_inner);
            match &mut *state {
                State::Idle | State::Covered => return Ok(()),
                State::Refuse => {
                    return Err(CellError::Engine("a read may not save".to_owned()));
                }
                State::Pass { wrote } => {
                    *wrote = true;
                    return Ok(());
                }
                State::Failed(_) => return Err(unarmed_error()),
                State::Armed(_) => match std::mem::replace(&mut *state, State::Refuse) {
                    State::Armed(guard) => guard,
                    State::Idle
                    | State::Refuse
                    | State::Pass { .. }
                    | State::Covered
                    | State::Failed(_) => return Err(unarmed_error()),
                },
            }
        };
        match pending() {
            Ok(_covered) => {
                *self.0.lock().unwrap_or_else(PoisonError::into_inner) = State::Covered;
                Ok(())
            }
            Err(error) => {
                *self.0.lock().unwrap_or_else(PoisonError::into_inner) = State::Failed(error);
                Err(unarmed_error())
            }
        }
    }
}

impl<C> WriteScope<'_, C> {
    pub(crate) fn finish(self) -> Outcome {
        let state = std::mem::replace(
            &mut *self.0.0.lock().unwrap_or_else(PoisonError::into_inner),
            State::Idle,
        );
        match state {
            State::Idle | State::Refuse | State::Pass { wrote: false } | State::Armed(_) => {
                Outcome::Untouched
            }
            State::Pass { wrote: true } => Outcome::WroteUncovered,
            State::Covered => Outcome::WroteCovered,
            State::Failed(error) => Outcome::Unarmed(error),
        }
    }
}

impl<C> Drop for WriteScope<'_, C> {
    fn drop(&mut self) {
        *self.0.0.lock().unwrap_or_else(PoisonError::into_inner) = State::Idle;
    }
}

fn unarmed_error() -> CellError {
    CellError::Engine("the wake for this cell's timers could not be stored".to_owned())
}

pub(crate) fn may_save(method: &str, path: &str) -> bool {
    !matches!((method, path), ("POST", PROJECTIONS) | ("GET", ADMISSION))
        && effect(method, path) == Some(RouteEffect::Commits)
}

pub(crate) fn plan(request: &HttpRequest, needs_timers: impl FnOnce() -> Option<bool>) -> Plan {
    let (method, path) = (&request.method, &request.path);
    if installing(method, path).is_some() {
        return Plan::Guard;
    }
    if !may_save(method, path) {
        return Plan::Refuse;
    }
    if needs_timers().unwrap_or(true) {
        Plan::Guard
    } else {
        Plan::Pass
    }
}

#[cfg(test)]
mod laws {
    use std::cell::Cell;
    use std::collections::BTreeMap;
    use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex as StdMutex};

    use anyhow::{Context as _, anyhow, ensure};
    use norn_api::route_table::ROUTE_TABLE;
    use norn_api::scope::CellScope;
    use norn_api::{CellRuntime, LocalActor, LocalCellPacks};
    use norn_cell::engine::{
        ReadIsolation, SqlEngine, SqlValue, WriteRevision, controls_transaction, validate_bindings,
    };
    use rivet_envoy_protocol as protocol;
    use rivetkit::{BindParam, ColumnValue};
    use sqlite_embedded::database::{NativeDatabaseHandle, open_database_from_transport};
    use sqlite_embedded::vfs::SqliteTransport;
    use tokio::runtime::Handle;
    use tokio::sync::Mutex as AsyncMutex;

    use super::*;

    #[test]
    fn every_request_that_may_leave_a_timer_is_planned_and_reads_or_unknowns_refuse_writes()
    -> Result<()> {
        let known = ROUTE_TABLE
            .iter()
            .map(|route| (route.method, route.template, Some(route.effect)));
        let others = [
            ("POST", PROJECTIONS, Some(RouteEffect::Reads)),
            ("GET", ADMISSION, Some(RouteEffect::Reads)),
            ("POST", "/v9/noop", None),
            ("GET", "/v9/noop", None),
            ("DELETE", PROJECTIONS, None),
            ("PUT", "/v1/definitions", None),
        ];
        crate::check_oracle(known.chain(others), |(method, path, route_effect)| {
            let request = HttpRequest {
                method: method.to_owned(),
                path: path.to_owned(),
                query: String::new(),
                headers: BTreeMap::new(),
                body: String::new(),
            };
            let installs = method == "POST" && path == "/v1/cell/definitions:apply";
            let commits = route_effect == Some(RouteEffect::Commits);
            for needs in [None, Some(false), Some(true)] {
                let asked = Cell::new(false);
                let planned = plan(&request, || {
                    asked.set(true);
                    needs
                });
                let wanted = if installs {
                    Plan::Guard
                } else if !commits {
                    Plan::Refuse
                } else if needs == Some(false) {
                    Plan::Pass
                } else {
                    Plan::Guard
                };
                ensure!(
                    planned == wanted,
                    "{method} {path} with timers {needs:?}: got {planned:?}, wanted {wanted:?}"
                );
                ensure!(
                    asked.get() == (commits && !installs),
                    "{method} {path}: needs_timers asked {}",
                    asked.get()
                );
            }
            anyhow::Ok(())
        })
    }

    #[test]
    fn write_gate_guards_only_before_a_write_and_resets_after_each_request() -> Result<()> {
        let cases = [Plan::Refuse, Plan::Pass, Plan::Guard]
            .into_iter()
            .flat_map(|planned| {
                (0_usize..=3).flat_map(move |writes| {
                    [true, false]
                        .into_iter()
                        .map(move |guard_ok| (planned, writes, guard_ok))
                })
            });
        crate::check_oracle(cases, |(planned, writes, guard_ok)| {
            let gate = WriteGate::<()>::default();
            let guard_calls = Arc::new(AtomicUsize::new(0));
            let counter = Arc::clone(&guard_calls);
            let scope = gate.enter(planned, move || {
                counter.fetch_add(1, Ordering::AcqRel);
                if guard_ok {
                    Ok(())
                } else {
                    Err(anyhow!("alarm store refused"))
                }
            });
            let mut results = Vec::with_capacity(writes);
            for _ in 0..writes {
                results.push(gate.before_write().is_ok());
            }
            let outcome = scope.finish();
            let expected_ok = match planned {
                Plan::Refuse => false,
                Plan::Pass => true,
                Plan::Guard => guard_ok,
            };
            ensure!(
                results.iter().all(|&ok| ok == expected_ok),
                "{planned:?} writes={writes} guard_ok={guard_ok}: {results:?}"
            );
            let expected_guard_calls = usize::from(planned == Plan::Guard && writes > 0);
            ensure!(
                guard_calls.load(Ordering::Acquire) == expected_guard_calls,
                "{planned:?} writes={writes} guard_ok={guard_ok}: guard calls {}",
                guard_calls.load(Ordering::Acquire)
            );
            let matched = matches!(
                (planned, writes, guard_ok, outcome),
                (_, 0, _, Outcome::Untouched)
                    | (Plan::Refuse, _, _, Outcome::Untouched)
                    | (Plan::Pass, _, _, Outcome::WroteUncovered)
                    | (Plan::Guard, _, true, Outcome::WroteCovered)
                    | (Plan::Guard, _, false, Outcome::Unarmed(_))
            );
            ensure!(
                matched,
                "{planned:?} writes={writes} guard_ok={guard_ok}: unexpected outcome"
            );
            ensure!(
                gate.before_write().is_ok(),
                "gate stayed locked after finish"
            );
            let dropped = gate.enter(Plan::Refuse, || Ok(()));
            ensure!(gate.before_write().is_err());
            drop(dropped);
            ensure!(gate.before_write().is_ok(), "gate stayed locked after drop");
            anyhow::Ok(())
        })
    }

    #[derive(Default)]
    struct PageState {
        head: u64,
        pages: BTreeMap<u32, protocol::SqliteDirtyPage>,
        staged: BTreeMap<u64, Vec<protocol::SqliteDirtyPage>>,
    }

    #[derive(Default)]
    struct Memory(AsyncMutex<PageState>);

    #[async_trait::async_trait]
    impl SqliteTransport for Memory {
        async fn get_pages(
            &self,
            request: protocol::SqliteGetPagesRequest,
        ) -> Result<protocol::SqliteGetPagesResponse> {
            let state = self.0.lock().await;
            ensure!(
                request
                    .expected_head_txid
                    .is_none_or(|head| head == state.head)
            );
            let pages = request
                .pgnos
                .into_iter()
                .map(|pgno| protocol::SqliteFetchedPage {
                    pgno,
                    bytes: state.pages.get(&pgno).map(|page| page.bytes.clone()),
                })
                .collect();
            Ok(protocol::SqliteGetPagesResponse::SqliteGetPagesOk(
                protocol::SqliteGetPagesOk {
                    pages,
                    head_txid: Some(state.head),
                },
            ))
        }

        async fn commit(
            &self,
            request: protocol::SqliteCommitRequest,
        ) -> Result<protocol::SqliteCommitResponse> {
            let mut state = self.0.lock().await;
            ensure!(
                request
                    .expected_head_txid
                    .is_none_or(|head| head == state.head)
            );
            state.head = state.head.checked_add(1).context("head overflow")?;
            state.pages.extend(
                request
                    .dirty_pages
                    .into_iter()
                    .map(|page| (page.pgno, page)),
            );
            state.pages.retain(|&pgno, _| pgno <= request.db_size_pages);
            Ok(protocol::SqliteCommitResponse::SqliteCommitOk(
                protocol::SqliteCommitOk {
                    head_txid: Some(state.head),
                },
            ))
        }

        async fn commit_stage_begin(
            &self,
            request: protocol::SqliteCommitStageBeginRequest,
        ) -> Result<protocol::SqliteCommitStageBeginResponse> {
            let mut state = self.0.lock().await;
            ensure!(
                request
                    .expected_head_txid
                    .is_none_or(|head| head == state.head)
            );
            let txid = state.head.checked_add(1).context("head overflow")?;
            let _prior = state.staged.insert(txid, Vec::new());
            Ok(
                protocol::SqliteCommitStageBeginResponse::SqliteCommitStageBeginOk(
                    protocol::SqliteCommitStageBeginOk { txid },
                ),
            )
        }

        async fn commit_stage_segment(
            &self,
            request: protocol::SqliteCommitStageSegmentRequest,
        ) -> Result<protocol::SqliteCommitStageSegmentResponse> {
            let mut state = self.0.lock().await;
            let staged_bytes = request
                .dirty_pages
                .iter()
                .map(|page| u64::try_from(page.bytes.len()).unwrap_or(u64::MAX))
                .fold(0_u64, u64::saturating_add);
            state
                .staged
                .entry(request.txid)
                .or_default()
                .extend(request.dirty_pages);
            Ok(
                protocol::SqliteCommitStageSegmentResponse::SqliteCommitStageSegmentOk(
                    protocol::SqliteCommitStageSegmentOk { staged_bytes },
                ),
            )
        }

        async fn commit_finalize(
            &self,
            request: protocol::SqliteCommitFinalizeRequest,
        ) -> Result<protocol::SqliteCommitFinalizeResponse> {
            let mut state = self.0.lock().await;
            let pages = state
                .staged
                .remove(&request.txid)
                .context("missing staged commit")?;
            state.head = request.txid;
            state
                .pages
                .extend(pages.into_iter().map(|page| (page.pgno, page)));
            state
                .pages
                .retain(|&pgno, _| pgno <= request.new_db_size_pages);
            Ok(
                protocol::SqliteCommitFinalizeResponse::SqliteCommitFinalizeOk(
                    protocol::SqliteCommitFinalizeOk {
                        head_txid: Some(state.head),
                    },
                ),
            )
        }
    }

    struct ProbeEngine {
        db: NativeDatabaseHandle,
        runtime: Handle,
        in_tx: Cell<bool>,
        revision: WriteRevision,
        gate: Arc<WriteGate<()>>,
        events: Arc<StdMutex<Vec<&'static str>>>,
        last_error: Arc<StdMutex<Option<String>>>,
    }

    impl ProbeEngine {
        fn open(
            runtime: Handle,
            gate: Arc<WriteGate<()>>,
            events: Arc<StdMutex<Vec<&'static str>>>,
            last_error: Arc<StdMutex<Option<String>>>,
        ) -> Result<Self> {
            static NEXT: AtomicU64 = AtomicU64::new(1);
            let id = format!("cover-test-{}", NEXT.fetch_add(1, Ordering::Relaxed));
            let db = runtime.block_on(open_database_from_transport(
                Arc::new(Memory::default()),
                id,
                1,
                runtime.clone(),
                None,
            ))?;
            Ok(Self {
                db,
                runtime,
                in_tx: Cell::new(false),
                revision: WriteRevision::new(),
                gate,
                events,
                last_error,
            })
        }

        fn fail(&self, context: &str, error: impl std::fmt::Display) -> CellError {
            let text = format!("{context}: {error}");
            *self
                .last_error
                .lock()
                .unwrap_or_else(PoisonError::into_inner) = Some(text.clone());
            CellError::Engine(text)
        }

        fn record(&self, event: &'static str) {
            self.events
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(event);
        }

        fn run(&self, sql: &str, params: &[SqlValue]) -> Result<Vec<Vec<SqlValue>>, CellError> {
            validate_bindings(sql, params)?;
            if controls_transaction(sql) {
                return Err(CellError::Engine(
                    "transaction control is the adapter's".to_owned(),
                ));
            }
            if self.in_tx.get() {
                self.revision.note(sql)?;
            } else {
                let before = self.revision.current(false);
                self.revision.note(sql)?;
                if self.revision.current(false) != before {
                    self.gate.before_write()?;
                }
            }
            let bindings: Vec<BindParam> = params
                .iter()
                .map(|value| match value {
                    SqlValue::Null => BindParam::Null,
                    SqlValue::Integer(n) => BindParam::Integer(*n),
                    SqlValue::Real(n) => BindParam::Float(*n),
                    SqlValue::Text(text) => BindParam::Text(text.clone()),
                    SqlValue::Blob(bytes) => BindParam::Blob(bytes.clone()),
                })
                .collect();
            let result = self
                .runtime
                .block_on(self.db.execute(sql.to_owned(), Some(bindings)))
                .map_err(|error| self.fail(sql, error))?;
            Ok(result
                .rows
                .into_iter()
                .map(|row| {
                    row.into_iter()
                        .map(|value| match value {
                            ColumnValue::Null => SqlValue::Null,
                            ColumnValue::Integer(n) => SqlValue::Integer(n),
                            ColumnValue::Float(n) => SqlValue::Real(n),
                            ColumnValue::Text(text) => SqlValue::Text(text),
                            ColumnValue::Blob(bytes) => SqlValue::Blob(bytes),
                        })
                        .collect()
                })
                .collect())
        }
    }

    impl SqlEngine for ProbeEngine {
        fn platform_table_globs(&self) -> &'static [&'static str] {
            crate::engine::PLATFORM_TABLE_GLOBS
        }

        fn read_isolation(&self) -> ReadIsolation {
            ReadIsolation::ExclusiveSynchronous
        }

        fn refuse_writes(&self, refuse: bool) {
            self.revision.refuse(refuse);
        }

        fn read_cache_revision(&self) -> Result<Option<(u64, u64)>, CellError> {
            Ok(self.revision.current(self.in_tx.get()))
        }

        fn execute(&self, sql: &str, params: &[SqlValue]) -> Result<(), CellError> {
            self.run(sql, params).map(|_| ())
        }

        fn query(&self, sql: &str, params: &[SqlValue]) -> Result<Vec<Vec<SqlValue>>, CellError> {
            self.run(sql, params)
        }

        fn execute_batch(&self, sql: &str) -> Result<(), CellError> {
            validate_bindings(sql, &[])?;
            if controls_transaction(sql) {
                return Err(CellError::Engine(
                    "transaction control is the adapter's".to_owned(),
                ));
            }
            self.revision.writing()?;
            if !self.in_tx.get() {
                self.gate.before_write()?;
            }
            let _result = self
                .runtime
                .block_on(self.db.exec(sql.to_owned()))
                .map_err(|error| self.fail("exec_batch", error))?;
            Ok(())
        }

        fn transaction<T, X: From<CellError>>(
            &self,
            f: impl FnOnce() -> Result<T, X>,
        ) -> Result<T, X> {
            if self.in_tx.get() {
                return Err(CellError::Engine("nested transaction refused".to_owned()).into());
            }
            self.gate.before_write()?;
            self.record("begin_tx");
            let _begun = self
                .runtime
                .block_on(self.db.exec("BEGIN IMMEDIATE".to_owned()))
                .map_err(|error| self.fail("BEGIN IMMEDIATE", error))?;
            self.in_tx.set(true);
            let done = self.revision.saving(f);
            self.in_tx.set(false);
            match done {
                Ok(value) => {
                    let _committed = self
                        .runtime
                        .block_on(self.db.exec("COMMIT".to_owned()))
                        .map_err(|error| self.fail("COMMIT", error))?;
                    self.record("commit_tx");
                    Ok(value)
                }
                Err(error) => {
                    let _rolled = self.runtime.block_on(self.db.exec("ROLLBACK".to_owned()));
                    Err(error)
                }
            }
        }
    }

    #[derive(Clone, Copy, Debug)]
    enum StepCase {
        ViewerApplyEmpty,
        ViewerApplyValid,
        ViewerUnknownRoute,
        OwnerUnknownRoute,
        OwnerApplyEmpty,
        OwnerApplyMalformed,
        OwnerApplyGuardFails,
        OwnerApplyGuardSucceeds,
        OwnerApplyUnchanged,
        ViewerActionEmpty,
        ViewerActionValid,
        ClerkUnknownAction,
        ClerkReadDefinitionsDenied,
        OwnerReadDefinitions,
        ClerkPreflightAction,
        ClerkOpenGuardFails,
        ClerkOpenGuardSucceeds,
        ClerkOpenReplay,
        ClerkWaitGuardFails,
        ClerkWaitGuardSucceeds,
    }

    #[derive(Clone, Copy)]
    enum GuardExpectation {
        Untouched,
        GuardRefused,
        GuardedCommit,
    }

    struct StepSpec<'a> {
        method: &'static str,
        path: &'static str,
        body: &'a str,
        actor: &'a LocalActor,
        status: u16,
        expect: GuardExpectation,
    }

    struct Fixture {
        query: String,
        viewer: LocalActor,
        owner: LocalActor,
        clerk: LocalActor,
        apply_v1: String,
        apply_v2: String,
        open_body: String,
        wait_body: String,
        preflight_body: String,
    }

    impl Fixture {
        fn new(timed_pack: &serde_json::Value) -> Self {
            Self {
                query: "orgId=org_demo&environmentId=dev".to_owned(),
                viewer: LocalActor::new("viewer-1", vec!["viewer".to_owned()]).attested(),
                owner: LocalActor::owner("owner-1").attested(),
                clerk: LocalActor::new("clerk-1", vec!["clerk".to_owned()]).attested(),
                apply_v1: serde_json::json!({
                    "artifacts": timed_pack,
                    "expectedVersion": 1,
                })
                .to_string(),
                apply_v2: serde_json::json!({
                    "artifacts": timed_pack,
                    "expectedVersion": 2,
                })
                .to_string(),
                open_body: serde_json::json!({
                    "ids": { "order": "ord-1" },
                    "input": { "note": "hello" },
                    "idempotencyKey": "open-1",
                })
                .to_string(),
                wait_body: serde_json::json!({
                    "ids": { "order": "ord-1" },
                    "input": {},
                    "idempotencyKey": "wait-1",
                })
                .to_string(),
                preflight_body: serde_json::json!({
                    "ids": { "order": "ord-2" },
                    "input": { "note": "preview" },
                })
                .to_string(),
            }
        }

        fn spec(&self, step: StepCase) -> StepSpec<'_> {
            use GuardExpectation::{
                GuardRefused as Fail, GuardedCommit as Save, Untouched as Skip,
            };
            let apply = "/v1/cell/definitions:apply";
            let open = "/v2/actions/bench.open";
            let (v, o, c) = (&self.viewer, &self.owner, &self.clerk);
            let (a1, a2) = (self.apply_v1.as_str(), self.apply_v2.as_str());
            let (ob, wb, pb) = (
                self.open_body.as_str(),
                self.wait_body.as_str(),
                self.preflight_body.as_str(),
            );
            let (method, path, body, actor, status, expect) = match step {
                StepCase::ViewerApplyEmpty => ("POST", apply, "", v, 403, Skip),
                StepCase::ViewerApplyValid => ("POST", apply, a1, v, 403, Skip),
                StepCase::ViewerUnknownRoute => ("POST", "/v9/noop", "", v, 404, Skip),
                StepCase::OwnerUnknownRoute => ("POST", "/v9/noop", "", o, 404, Skip),
                StepCase::OwnerApplyEmpty => ("POST", apply, "", o, 400, Skip),
                StepCase::OwnerApplyMalformed => ("POST", apply, "{}", o, 400, Skip),
                StepCase::OwnerApplyGuardFails => ("POST", apply, a1, o, 503, Fail),
                StepCase::OwnerApplyGuardSucceeds => ("POST", apply, a1, o, 200, Save),
                StepCase::OwnerApplyUnchanged => ("POST", apply, a2, o, 200, Skip),
                StepCase::ViewerActionEmpty => ("POST", open, "", v, 400, Skip),
                StepCase::ViewerActionValid => ("POST", open, ob, v, 403, Skip),
                StepCase::ClerkUnknownAction => {
                    ("POST", "/v2/actions/bench.missing", ob, c, 400, Skip)
                }
                StepCase::ClerkReadDefinitionsDenied => {
                    ("GET", "/v1/definitions", "", c, 403, Skip)
                }
                StepCase::OwnerReadDefinitions => ("GET", "/v1/definitions", "", o, 200, Skip),
                StepCase::ClerkPreflightAction => {
                    ("POST", "/v2/actions/bench.open/preflight", pb, c, 200, Skip)
                }
                StepCase::ClerkOpenGuardFails => ("POST", open, ob, c, 503, Fail),
                StepCase::ClerkOpenGuardSucceeds => ("POST", open, ob, c, 200, Save),
                StepCase::ClerkOpenReplay => ("POST", open, ob, c, 200, Skip),
                StepCase::ClerkWaitGuardFails => {
                    ("POST", "/v2/actions/bench.wait", wb, c, 503, Fail)
                }
                StepCase::ClerkWaitGuardSucceeds => {
                    ("POST", "/v2/actions/bench.wait", wb, c, 200, Save)
                }
            };
            StepSpec {
                method,
                path,
                body,
                actor,
                status,
                expect,
            }
        }
    }

    fn verify_step(
        runtime: &CellRuntime<ProbeEngine>,
        gate: &WriteGate<()>,
        events: &Arc<StdMutex<Vec<&'static str>>>,
        fixture: &Fixture,
        step: StepCase,
    ) -> Result<()> {
        let spec = fixture.spec(step);
        let guard_ok = !matches!(spec.expect, GuardExpectation::GuardRefused);
        let expect_guard = !matches!(spec.expect, GuardExpectation::Untouched);
        let expect_commit = matches!(spec.expect, GuardExpectation::GuardedCommit);

        events
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
        let before_head = runtime.head_commit_seq();
        let request = HttpRequest {
            method: spec.method.to_owned(),
            path: spec.path.to_owned(),
            query: fixture.query.clone(),
            headers: BTreeMap::new(),
            body: spec.body.to_owned(),
        };
        let planned = plan(&request, || runtime.needs_timers().ok());
        let guard_calls = Arc::new(AtomicUsize::new(0));
        let calls = Arc::clone(&guard_calls);
        let log = Arc::clone(events);
        let scope_guard = gate.enter(planned, move || {
            calls.fetch_add(1, Ordering::AcqRel);
            log.lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push("guard");
            if guard_ok {
                Ok(())
            } else {
                Err(anyhow!("alarm store refused"))
            }
        });
        let response = runtime.dispatch(&request, Some(spec.actor));
        let status = match scope_guard.finish() {
            Outcome::Unarmed(_) => 503,
            Outcome::Untouched | Outcome::WroteUncovered | Outcome::WroteCovered => response.status,
        };
        let after_head = runtime.head_commit_seq();
        let recorded = events
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();

        ensure!(
            status == spec.status,
            "{step:?}: status {status}, wanted {}, body {}",
            spec.status,
            response.body
        );
        ensure!(
            guard_calls.load(Ordering::Acquire) == usize::from(expect_guard),
            "{step:?}: guard calls {}, wanted {}",
            guard_calls.load(Ordering::Acquire),
            usize::from(expect_guard)
        );
        ensure!(
            (after_head != before_head) == expect_commit,
            "{step:?}: head {before_head:?} -> {after_head:?}, wanted commit={expect_commit}"
        );
        match spec.expect {
            GuardExpectation::GuardedCommit => ensure!(
                recorded.as_slice() == ["guard", "begin_tx", "commit_tx"],
                "{step:?}: unexpected order {recorded:?}"
            ),
            GuardExpectation::GuardRefused => ensure!(
                recorded.as_slice() == ["guard"],
                "{step:?}: failed guard still touched tx: {recorded:?}"
            ),
            GuardExpectation::Untouched => ensure!(
                recorded.is_empty(),
                "{step:?}: unexpected events {recorded:?}"
            ),
        }
        if matches!(step, StepCase::ClerkWaitGuardFails) {
            ensure!(
                runtime
                    .next_timer_wake()
                    .map_err(|r| anyhow!("{}", r.message))?
                    .is_none(),
                "failed guard left a timer wake"
            );
        }
        if matches!(step, StepCase::ClerkWaitGuardSucceeds) {
            ensure!(
                runtime
                    .next_timer_wake()
                    .map_err(|r| anyhow!("{}", r.message))?
                    .is_some(),
                "committed timed action has no timer wake"
            );
        }
        Ok(())
    }

    #[test]
    fn real_cell_requests_arm_the_guard_only_for_authorized_valid_commits() -> Result<()> {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()?;
        let base_artifacts: Vec<Box<serde_json::value::RawValue>> = serde_json::from_slice(
            include_bytes!(concat!(env!("OUT_DIR"), "/foundation_artifacts.json")),
        )?;
        let timed_pack: serde_json::Value =
            serde_json::from_slice(include_bytes!("../tests/fixtures/hosted_fork.json"))?;
        let gate = Arc::new(WriteGate::<()>::default());
        let events = Arc::new(StdMutex::new(Vec::<&'static str>::new()));
        let last_error = Arc::new(StdMutex::new(None::<String>));
        let scope = CellScope {
            org_id: "org_demo".to_owned(),
            environment_id: "dev".to_owned(),
        };
        let engine = ProbeEngine::open(
            rt.handle().clone(),
            Arc::clone(&gate),
            Arc::clone(&events),
            Arc::clone(&last_error),
        )?;
        let packs = LocalCellPacks {
            base_artifacts: &base_artifacts,
            ..LocalCellPacks::default()
        };
        let runtime = CellRuntime::open_engine(engine, scope, 1_000_000, &packs, None).map_err(
            |refusal| {
                let detail = last_error
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .clone();
                anyhow!("open runtime: {} (engine: {detail:?})", refusal.message)
            },
        )?;
        let fixture = Fixture::new(&timed_pack);
        let steps = [
            StepCase::ViewerApplyEmpty,
            StepCase::ViewerApplyValid,
            StepCase::ViewerUnknownRoute,
            StepCase::OwnerUnknownRoute,
            StepCase::OwnerApplyEmpty,
            StepCase::OwnerApplyMalformed,
            StepCase::OwnerApplyGuardFails,
            StepCase::OwnerApplyGuardSucceeds,
            StepCase::OwnerApplyUnchanged,
            StepCase::ViewerActionEmpty,
            StepCase::ViewerActionValid,
            StepCase::ClerkUnknownAction,
            StepCase::ClerkReadDefinitionsDenied,
            StepCase::OwnerReadDefinitions,
            StepCase::ClerkPreflightAction,
            StepCase::ClerkOpenGuardFails,
            StepCase::ClerkOpenGuardSucceeds,
            StepCase::ClerkOpenReplay,
            StepCase::ClerkWaitGuardFails,
            StepCase::ClerkWaitGuardSucceeds,
        ];
        crate::check_oracle(steps, |step| {
            verify_step(&runtime, &gate, &events, &fixture, step)
        })
    }
}
