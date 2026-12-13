use norn_cell::engine::{NativeEngine, SqlEngine, SqlValue};
use norn_cell::{CellError, JournalMode, StoreOptions};
use norn_testkit::hegel::generators::integers;
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::process::{ExitCode, Termination};

struct Run {
    root: tempfile::TempDir,
    options: StoreOptions,
    files: std::collections::BTreeSet<PathBuf>,
}

thread_local! { static ACTIVE: RefCell<Option<Run>> = const { RefCell::new(None) }; }

pub(crate) fn directory() -> std::io::Result<tempfile::TempDir> {
    ACTIVE.with_borrow(|run| {
        let Some(run) = run else {
            return tempfile::tempdir();
        };
        let mut dir = tempfile::tempdir_in(run.root.path())?;
        dir.disable_cleanup(true);
        Ok(dir)
    })
}

pub(crate) fn open(path: &Path, defaults: StoreOptions) -> Result<NativeEngine, CellError> {
    ACTIVE.with_borrow_mut(|run| {
        let Some(run) = run else {
            return NativeEngine::open(path, defaults);
        };
        let db = NativeEngine::open(path, run.options)?;
        run.files.insert(path.to_owned());
        Ok(db)
    })
}

pub(crate) fn next_path() -> Option<PathBuf> {
    ACTIVE.with_borrow(|run| {
        run.as_ref()
            .map(|run| run.root.path().join(format!("{}.sqlite", run.files.len())))
    })
}

pub(crate) fn engine() -> Result<NativeEngine, CellError> {
    match next_path() {
        Some(p) => open(&p, StoreOptions::default()),
        None => NativeEngine::open_in_memory(),
    }
}

fn exercise<T: Termination>(
    options: StoreOptions,
    law: &impl Fn() -> T,
) -> Result<(), Box<dyn std::error::Error>> {
    ACTIVE.set(Some(Run {
        root: tempfile::tempdir()?,
        options,
        files: std::collections::BTreeSet::default(),
    }));
    let outcome = law().report();
    let run = ACTIVE.take().ok_or("lost storage case")?;
    assert_eq!(outcome, ExitCode::SUCCESS);
    assert!(!run.files.is_empty(), "no generated store opened");
    for path in run.files {
        let db = NativeEngine::open_read_only(&path)?;
        assert_eq!(
            db.query("PRAGMA integrity_check", &[])?,
            [vec![SqlValue::from("ok")]]
        );
        assert_eq!(
            db.query("PRAGMA foreign_key_check", &[])?,
            Vec::<Vec<SqlValue>>::new()
        );
    }
    Ok(())
}

pub(crate) fn check_property<T: Termination>(law: impl Fn() -> T) {
    assert_hegel(3, |case| {
        let pages = u32::from(case.draw(integers::<u8>())).saturating_add(1);
        for journal_mode in [JournalMode::Delete, JournalMode::Wal] {
            let options = StoreOptions {
                journal_mode,
                cache_pages: Some(pages),
                checkpoint_key: None,
            };
            let result = exercise(options, &law);
            assert!(result.is_ok(), "{options:?}: {result:?}");
        }
    });
}

pub(crate) fn assert_hegel(cases: u64, property: impl FnMut(norn_testkit::hegel::TestCase)) {
    use norn_testkit::hegel::{Database, HealthCheck, Hegel, Settings};

    let settings = Settings::new()
        .test_cases(cases)
        .database(Database::Disabled)
        .suppress_health_check([HealthCheck::TooSlow]);
    Hegel::new(property).settings(settings).run();
}

pub(crate) fn run_property<T: Termination>(mut check: impl FnMut(&str) -> T) {
    assert_hegel(4, |case| {
        let n = case.draw(integers::<u32>());
        assert_eq!(check(&format!("command-{n}")).report(), ExitCode::SUCCESS);
    });
}

pub(crate) fn assert_laws<T: Termination>(laws: &[fn() -> T]) {
    for law in laws {
        check_property(*law);
    }
}

macro_rules! assert_oracle {
    ($input:expr, $observed:expr, $model:expr $(,)?) => {
        assert_eq!($observed, $model, "oracle divergence for {:?}", $input)
    };
}
pub(crate) use assert_oracle;
