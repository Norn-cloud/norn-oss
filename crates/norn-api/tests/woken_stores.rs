use std::cell::RefCell;
use std::path::Path;

use norn_api::runtime::{CellRuntime, DEFAULT_LOCAL_CLOCK_MS, LocalCellPacks};
use norn_cell::engine::{NativeEngine, SqlEngine, SqlValue};
use norn_cell::{CellError, CheckedHistory, StoreOptions};

use crate::carried_markings::{Failure, kept, opened};
use crate::cell_fixture::demo_scope;
use crate::earlier_reads::{answered, card_saved_and_removed, documents, installed, more};

struct Waking {
    inner: NativeEngine,
    history: RefCell<Option<CheckedHistory>>,
}

impl SqlEngine for Waking {
    forward_engine_metadata!();
    fn execute(&self, sql: &str, params: &[SqlValue]) -> Result<(), CellError> {
        self.inner.execute(sql, params)
    }
    fn query(&self, sql: &str, params: &[SqlValue]) -> Result<Vec<Vec<SqlValue>>, CellError> {
        self.inner.query(sql, params)
    }
    fn transaction<T, X: From<CellError>>(&self, f: impl FnOnce() -> Result<T, X>) -> Result<T, X> {
        self.inner.transaction(f)
    }
    fn take_checked_history(&self) -> Option<CheckedHistory> {
        self.history.take()
    }
}

fn woken(stored: &Path, history: Option<CheckedHistory>) -> Result<CellRuntime<Waking>, Failure> {
    let inner = NativeEngine::open(stored, StoreOptions::default())?;
    let packs = LocalCellPacks {
        base_artifacts: &[],
        app_artifacts: &[],
    };
    let history = RefCell::new(history);
    let engine = Waking { inner, history };
    CellRuntime::open_engine(engine, demo_scope(), DEFAULT_LOCAL_CLOCK_MS, &packs, None)
        .map_err(|error| format!("{error:?}").into())
}

fn slept(applied: bool, changed_elsewhere: bool) -> Result<(), Failure> {
    let given = format!("{applied} {changed_elsewhere}");
    let directory = tempfile::tempdir()?;
    let stored = directory.path().join("sample.sqlite");
    let first = documents()?;
    let provisioned = opened(&stored, &first)?.checked_history();
    assert!(provisioned.is_some(), "{given}");
    assert_eq!(woken(&stored, None)?.checked_history(), provisioned);
    card_saved_and_removed(&stored)?;
    let runtime = woken(&stored, None)?;
    if applied {
        let version = runtime.active_definitions_version();
        let version = version.map_err(|refusal| refusal.message)?;
        let (status, body) = answered(&runtime, "apply", &more(&first, 1)?, version);
        assert_eq!(status, 200, "{given}: {body}");
    }
    let history = runtime.checked_history();
    assert!(history.is_some(), "{given}");
    drop(runtime);
    if changed_elsewhere {
        installed(&stored, &[more(&first, 2)?])?;
    }
    let again = woken(&stored, history.clone())?;
    let kept_again = again.checked_history();
    assert_eq!(
        kept_again == history,
        !changed_elsewhere,
        "{given} {kept_again:?} {history:?}"
    );
    drop(again);
    let changed = kept(&stored)?.read().installed_definition_versions()?;
    let active = changed.last().ok_or("no definitions")?;
    let policy = active
        .canonical_set
        .replace(r#""anyOf":["holder"]"#, r#""anyOf":["clerk"]"#);
    assert_ne!(policy, active.canonical_set, "{given}");
    let set = r#"UPDATE "_norn_definition_version" SET "canonical_set" = ?1 WHERE "version" = ?2"#;
    let version = SqlValue::Integer(i64::try_from(active.version)?);
    let write = |set_text: &str| -> Result<(), Failure> {
        let other = NativeEngine::open(&stored, StoreOptions::default())?;
        other.definition_writes(|| {
            other.execute(set, &[SqlValue::from(set_text), version.clone()])
        })?;
        Ok(())
    };
    write(&policy)?;
    assert!(woken(&stored, None).is_err(), "{given}");
    assert!(woken(&stored, history.clone()).is_err(), "{given}");
    write(&active.canonical_set)?;
    assert!(woken(&stored, None).is_ok(), "{given}");
    NativeEngine::open(&stored, StoreOptions::default())?.execute(
        r#"UPDATE "_norn_receipt" SET "receipt_hash" = 'other' WHERE "commit_seq" = 3"#,
        &[],
    )?;
    assert!(woken(&stored, None).is_err(), "{given}");
    assert_eq!(
        woken(&stored, history).is_ok(),
        !changed_elsewhere,
        "{given}"
    );
    Ok(())
}

#[test]
fn a_woken_store_goes_on_from_its_kept_history() -> Result<(), Failure> {
    norn_testkit::finite::check_oracle(
        [(false, false), (true, false), (false, true), (true, true)],
        |(applied, changed_elsewhere)| slept(applied, changed_elsewhere),
    )
}
