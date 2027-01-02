use std::ops::{Deref, DerefMut};
use std::sync::MutexGuard;

use norn_cell::engine::SqlEngine;

use super::{ActionCell, door::Door};
use crate::refusal::Refusal;

pub(crate) struct CellGuard<'a, E: SqlEngine> {
    held: MutexGuard<'a, Option<ActionCell<E>>>,
    door: &'a Door,
}

impl<'a, E: SqlEngine> CellGuard<'a, E> {
    pub(super) fn taken(
        held: MutexGuard<'a, Option<ActionCell<E>>>,
        door: &'a Door,
    ) -> Result<Self, Refusal> {
        let cell = held
            .as_ref()
            .ok_or_else(|| Refusal::host("the cell is unavailable"))?;
        cell.owner().refuse_writes(door.reads());
        Ok(Self { held, door })
    }
}

impl<E: SqlEngine> Drop for CellGuard<'_, E> {
    fn drop(&mut self) {
        if let Some(cell) = self.held.as_ref() {
            self.door.follow(cell);
            cell.owner().refuse_writes(false);
        }
    }
}

impl<E: SqlEngine> Deref for CellGuard<'_, E> {
    type Target = ActionCell<E>;
    fn deref(&self) -> &ActionCell<E> {
        self.held
            .as_ref()
            .unwrap_or_else(|| unreachable!("a cell guard always holds the cell"))
    }
}

impl<E: SqlEngine> DerefMut for CellGuard<'_, E> {
    fn deref_mut(&mut self) -> &mut ActionCell<E> {
        self.held
            .as_mut()
            .unwrap_or_else(|| unreachable!("a cell guard always holds the cell"))
    }
}
#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use std::sync::{Arc, Mutex};

    use norn_cell::CellError;
    use norn_cell::engine::{NativeEngine, ReadIsolation, SqlEngine, SqlValue};
    use norn_ir::RuntimeObject;
    use norn_kernel::{CellCommit, CellHost as _, FactKey, FactMutation, FactWrite};

    use crate::action_cell::admitted_store_on;
    use crate::clock::ManualClock;
    use crate::host::DevHost;
    use crate::runtime::{CellRuntime, DEFAULT_LOCAL_CLOCK_MS, HttpRequest, LocalCellPacks};
    use crate::scope::demo_scope;

    struct ObservedEngine {
        inner: NativeEngine,
        refusals: Arc<Mutex<Vec<bool>>>,
    }

    impl SqlEngine for ObservedEngine {
        fn execute(&self, sql: &str, params: &[SqlValue]) -> Result<(), CellError> {
            self.inner.execute(sql, params)
        }
        fn query(&self, sql: &str, params: &[SqlValue]) -> Result<Vec<Vec<SqlValue>>, CellError> {
            self.inner.query(sql, params)
        }
        fn execute_batch(&self, sql: &str) -> Result<(), CellError> {
            self.inner.execute_batch(sql)
        }
        fn transaction<T, X: From<CellError>>(
            &self,
            f: impl FnOnce() -> Result<T, X>,
        ) -> Result<T, X> {
            self.inner.transaction(f)
        }
        fn read_snapshot<T>(
            &self,
            f: impl FnOnce() -> Result<T, CellError>,
        ) -> Result<T, CellError> {
            self.inner.read_snapshot(f)
        }
        fn platform_table_globs(&self) -> &'static [&'static str] {
            self.inner.platform_table_globs()
        }
        fn read_isolation(&self) -> ReadIsolation {
            self.inner.read_isolation()
        }
        fn refuse_writes(&self, refuse: bool) {
            if let Ok(mut log) = self.refusals.lock() {
                log.push(refuse);
            }
            self.inner.refuse_writes(refuse);
        }
        fn read_cache_revision(&self) -> Result<Option<(u64, u64)>, CellError> {
            self.inner.read_cache_revision()
        }
        fn external_data_version(&self) -> Result<Option<u64>, CellError> {
            self.inner.external_data_version()
        }
        fn outside_writes(&self) -> Result<Option<(u64, u64)>, CellError> {
            self.inner.outside_writes()
        }
        fn edited_outside(&self) -> bool {
            self.inner.edited_outside()
        }
        fn definition_writes<T>(
            &self,
            f: impl FnOnce() -> Result<T, CellError>,
        ) -> Result<T, CellError> {
            self.inner.definition_writes(f)
        }
    }

    fn write_card(cell: &mut super::ActionCell<ObservedEngine>, id: &str) -> Result<(), String> {
        let key = FactKey::new("sample.Card", id);
        let expected = cell.load(&key).map_err(|error| error.to_string())?.version;
        let values = [("label".to_owned(), "after-read".into())]
            .into_iter()
            .collect();
        let commit = CellCommit {
            writes: vec![FactWrite {
                key,
                expected,
                mutation: FactMutation::Put { values },
            }],
            ..CellCommit::empty()
        };
        cell.commit(commit)
            .map(drop)
            .map_err(|error| format!("{error:?}"))
    }

    #[test]
    fn cell_guard_drop_clears_refuse_writes_and_admit_request_enforces_it() -> Result<(), String> {
        let documents: Vec<serde_json::Value> =
            serde_json::from_str(include_str!("../../tests/fixtures/members.json"))
                .map_err(|error| error.to_string())?;
        norn_testkit::finite::check_oracle([false, true], |via_admit_request| {
            let refusals = Arc::new(Mutex::new(Vec::new()));
            let engine = ObservedEngine {
                inner: NativeEngine::open_in_memory().map_err(|error| error.to_string())?,
                refusals: Arc::clone(&refusals),
            };
            let store = admitted_store_on(engine, &documents, |model| {
                Ok::<_, CellError>(model.clone())
            });
            let clock = Arc::new(ManualClock::at(DEFAULT_LOCAL_CLOCK_MS));
            let host = DevHost::from_store(store, demo_scope(), |_| RuntimeObject::new())
                .map(|host| host.with_clock(Arc::clone(&clock)))
                .map_err(|refusal| refusal.explanation)?;
            let held = clock.hold();
            if let Ok(mut log) = refusals.lock() {
                log.clear();
            }
            if via_admit_request {
                host.admit_request()
                    .map_err(|refusal| refusal.explanation)?;
            } else {
                let mut guard = host.cell().map_err(|refusal| refusal.explanation)?;
                let while_held = write_card(&mut guard, "blocked");
                assert!(
                    matches!(&while_held, Err(why) if why.contains("a read may not save")),
                    "write during read guard must be refused: {while_held:?}"
                );
                let seen_before_drop = refusals.lock().map_err(|error| error.to_string())?.clone();
                assert_eq!(seen_before_drop, vec![true]);
                drop(guard);
            }
            let seen_after_drop = refusals.lock().map_err(|error| error.to_string())?.clone();
            assert_eq!(
                seen_after_drop,
                vec![true, false],
                "via_admit_request={via_admit_request}"
            );
            drop(held);
            let mut slot = host.cell.lock().map_err(|error| error.to_string())?;
            let direct = slot.as_mut().ok_or_else(|| "missing cell".to_owned())?;
            write_card(direct, "direct-after-drop")?;
            Ok(())
        })
    }

    #[test]
    fn readyz_holds_read_mode_and_clears_refuse_writes_after_response() -> Result<(), String> {
        let documents: Vec<serde_json::Value> =
            serde_json::from_str(include_str!("../../tests/fixtures/members.json"))
                .map_err(|error| error.to_string())?;
        let raw = documents
            .iter()
            .map(serde_json::value::to_raw_value)
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| error.to_string())?;
        norn_testkit::finite::check_oracle(["/readyz"], |path| {
            let refusals = Arc::new(Mutex::new(Vec::new()));
            let engine = ObservedEngine {
                inner: NativeEngine::open_in_memory().map_err(|error| error.to_string())?,
                refusals: Arc::clone(&refusals),
            };
            let packs = LocalCellPacks {
                app_artifacts: &raw,
                ..LocalCellPacks::default()
            };
            let runtime = CellRuntime::open_engine(
                engine,
                demo_scope(),
                DEFAULT_LOCAL_CLOCK_MS,
                &packs,
                None,
            )
            .map_err(|refusal| refusal.explanation)?;
            if let Ok(mut log) = refusals.lock() {
                log.clear();
            }
            let response = runtime.dispatch(
                &HttpRequest {
                    method: "GET".to_owned(),
                    path: path.to_owned(),
                    ..HttpRequest::default()
                },
                None,
            );
            assert_eq!(response.status, 200, "{}", response.body);
            let seen = refusals.lock().map_err(|error| error.to_string())?.clone();
            assert_eq!(seen, vec![true, false]);
            Ok(())
        })
    }
}
