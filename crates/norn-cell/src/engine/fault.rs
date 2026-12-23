use std::cell::Cell;

use super::{CellError, ReadIsolation, SqlEngine, SqlValue};

const DEFAULT_MAX_PAGE_COUNT: i64 = 1_073_741_823;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EngineFaultKind {
    Crash,
    Io,
    Commit,
    Pause,
    DiskFull { max_pages: u32 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EngineFault {
    pub kind: EngineFaultKind,
    pub transaction: u32,
    pub at_statement: u32,
}

pub const PAUSED: &str = "paused at ";
pub const PAUSED_BEFORE_COMMIT: &str = "commit";

pub fn await_kill(point: &str) -> ! {
    use std::io::Write as _;
    let mut out = std::io::stdout().lock();
    let _announced = writeln!(out, "{PAUSED}{point}").and_then(|()| out.flush());
    let _parent_gone = std::io::copy(&mut std::io::stdin().lock(), &mut std::io::sink());
    std::process::abort()
}

#[derive(Debug, Clone, Default)]
pub struct FaultSwitch(std::rc::Rc<FaultState>);

#[derive(Debug, Default)]
struct FaultState {
    armed: Cell<Option<EngineFault>>,
    transactions: Cell<u32>,
    statements: Cell<u32>,
    targeting: Cell<bool>,
    fired: Cell<bool>,
}

impl FaultSwitch {
    pub fn arm(&self, fault: EngineFault) {
        self.0.armed.set(Some(fault));
        self.0.transactions.set(0);
        self.0.statements.set(0);
        self.0.targeting.set(false);
        self.0.fired.set(false);
    }
    #[must_use = "the caller must branch on whether the fault fired"]
    pub fn disarm(&self) -> bool {
        self.0.armed.set(None);
        self.0.targeting.set(false);
        self.0.fired.replace(false)
    }
    #[must_use]
    pub fn fired(&self) -> bool {
        self.0.fired.get()
    }
    #[must_use = "a fired commit fault must fail the commit"]
    pub fn take_commit_fault(&self) -> bool {
        let due = self.0.targeting.get()
            && !self.0.fired.get()
            && self
                .0
                .armed
                .get()
                .is_some_and(|f| f.kind == EngineFaultKind::Commit);
        if due {
            self.0.fired.set(true);
        }
        due
    }
}

#[derive(Debug)]
pub struct FaultEngine<S> {
    inner: S,
    switch: FaultSwitch,
    crashed: Cell<bool>,
    saved_max_pages: Cell<Option<i64>>,
}

impl<S: SqlEngine> FaultEngine<S> {
    #[must_use]
    pub const fn new(inner: S, switch: FaultSwitch) -> Self {
        Self {
            inner,
            switch,
            crashed: Cell::new(false),
            saved_max_pages: Cell::new(None),
        }
    }
    #[must_use]
    pub const fn inner(&self) -> &S {
        &self.inner
    }

    fn error(kind: EngineFaultKind) -> CellError {
        CellError::Engine(match kind {
            EngineFaultKind::Crash => "injected fault: host crashed".to_owned(),
            EngineFaultKind::Io => "injected fault: disk I/O error".to_owned(),
            EngineFaultKind::Commit => "injected fault: COMMIT failed".to_owned(),
            EngineFaultKind::Pause => "injected fault: host paused".to_owned(),
            EngineFaultKind::DiskFull { max_pages } => {
                format!("injected fault: disk full (max_page_count={max_pages})")
            }
        })
    }

    fn apply_disk_full(&self, max_pages: u32) -> Result<(), CellError> {
        if self.saved_max_pages.get().is_some() {
            return Ok(());
        }
        let prev = self
            .inner
            .query("PRAGMA max_page_count", &[])?
            .into_iter()
            .next()
            .and_then(|r| r.into_iter().next())
            .and_then(|v| match v {
                SqlValue::Integer(p) if p > 0 => Some(p),
                SqlValue::Null
                | SqlValue::Integer(_)
                | SqlValue::Real(_)
                | SqlValue::Text(_)
                | SqlValue::Blob(_) => None,
            })
            .unwrap_or(DEFAULT_MAX_PAGE_COUNT);
        let _applied = self.inner.query(
            &format!("PRAGMA max_page_count = {}", max_pages.max(1)),
            &[],
        )?;
        self.saved_max_pages.set(Some(prev));
        Ok(())
    }

    fn restore_disk_full(&self) {
        if let Some(prev) = self.saved_max_pages.take() {
            let _restored = self
                .inner
                .query(&format!("PRAGMA max_page_count = {prev}"), &[]);
        }
    }

    fn observe_disk_full<T>(&self, result: Result<T, CellError>) -> Result<T, CellError> {
        if let Err(ref e) = result
            && self.saved_max_pages.get().is_some()
            && matches!(e, CellError::Sqlite(_) | CellError::Engine(_))
            && e.to_string()
                .to_ascii_lowercase()
                .contains("database or disk is full")
        {
            self.switch.0.fired.set(true);
        }
        result
    }

    fn fire(&self, kind: EngineFaultKind) -> CellError {
        self.switch.0.fired.set(true);
        if kind == EngineFaultKind::Crash {
            self.crashed.set(true);
        }
        Self::error(kind)
    }

    fn live(&self) -> Result<(), CellError> {
        if self.crashed.get() {
            Err(Self::error(EngineFaultKind::Crash))
        } else {
            Ok(())
        }
    }

    fn statement(&self) -> Result<(), CellError> {
        self.live()?;
        let st = &self.switch.0;
        let Some(fault) = st.armed.get() else {
            return Ok(());
        };
        if self.saved_max_pages.get().is_some() && st.fired.get() {
            return Err(Self::error(fault.kind));
        }
        if !st.targeting.get() || st.fired.get() || fault.kind == EngineFaultKind::Commit {
            return Ok(());
        }
        let idx = st.statements.get();
        st.statements.set(idx.saturating_add(1));
        if idx == fault.at_statement {
            match fault.kind {
                EngineFaultKind::DiskFull { max_pages } => self.apply_disk_full(max_pages)?,
                EngineFaultKind::Crash | EngineFaultKind::Io => return Err(self.fire(fault.kind)),
                EngineFaultKind::Pause => await_kill(&idx.to_string()),
                EngineFaultKind::Commit => {}
            }
        }
        Ok(())
    }
}

impl<S: SqlEngine> SqlEngine for FaultEngine<S> {
    fn admitted(&self) -> Result<(), CellError> {
        self.inner.admitted()
    }
    fn checkpoint_key(&self) -> Option<crate::open_checkpoint::CheckpointKey> {
        self.inner.checkpoint_key()
    }
    fn definition_writes<T>(
        &self,
        f: impl FnOnce() -> Result<T, CellError>,
    ) -> Result<T, CellError> {
        self.inner.definition_writes(f)
    }
    fn execute(&self, sql: &str, params: &[SqlValue]) -> Result<(), CellError> {
        self.statement()?;
        self.observe_disk_full(self.inner.execute(sql, params))
    }
    fn query(&self, sql: &str, params: &[SqlValue]) -> Result<Vec<Vec<SqlValue>>, CellError> {
        self.statement()?;
        self.observe_disk_full(self.inner.query(sql, params))
    }
    fn execute_batch(&self, sql: &str) -> Result<(), CellError> {
        self.statement()?;
        self.observe_disk_full(self.inner.execute_batch(sql))
    }
    fn platform_table_globs(&self) -> &'static [&'static str] {
        self.inner.platform_table_globs()
    }
    fn read_isolation(&self) -> ReadIsolation {
        self.inner.read_isolation()
    }
    fn read_snapshot<T>(&self, f: impl FnOnce() -> Result<T, CellError>) -> Result<T, CellError> {
        self.live()?;
        self.inner.read_snapshot(f)
    }
    fn read_cache_revision(&self) -> Result<Option<(u64, u64)>, CellError> {
        self.live()?;
        self.inner.read_cache_revision()
    }
    fn external_data_version(&self) -> Result<Option<u64>, CellError> {
        self.live()?;
        self.inner.external_data_version()
    }

    fn transaction<T, X: From<CellError>>(&self, f: impl FnOnce() -> Result<T, X>) -> Result<T, X> {
        struct Guard<'a, S: SqlEngine>(&'a FaultEngine<S>);
        impl<S: SqlEngine> Drop for Guard<'_, S> {
            fn drop(&mut self) {
                self.0.restore_disk_full();
                self.0.switch.0.targeting.set(false);
            }
        }
        self.live()?;
        let st = &self.switch.0;
        let Some(fault) = st.armed.get() else {
            return self.inner.transaction(f);
        };
        let idx = st.transactions.get();
        st.transactions.set(idx.saturating_add(1));
        if idx != fault.transaction || st.fired.get() {
            return self.inner.transaction(f);
        }
        st.statements.set(0);
        st.targeting.set(true);
        let _guard = Guard(self);
        if let EngineFaultKind::DiskFull { max_pages } = fault.kind
            && fault.at_statement == 0
        {
            self.apply_disk_full(max_pages)?;
        }
        let mut body_ok = false;
        let res = self.inner.transaction(|| match f() {
            Err(e) => Err(e),
            Ok(_) if st.fired.get() => Err(Self::error(fault.kind).into()),
            Ok(v) => match fault.kind {
                EngineFaultKind::Commit => Ok(v),
                EngineFaultKind::DiskFull { max_pages } => {
                    if self.saved_max_pages.get().is_none() {
                        self.apply_disk_full(max_pages)?;
                    }
                    body_ok = true;
                    Ok(v)
                }
                EngineFaultKind::Pause => await_kill(PAUSED_BEFORE_COMMIT),
                EngineFaultKind::Crash | EngineFaultKind::Io => Err(self.fire(fault.kind).into()),
            },
        });
        if body_ok && res.is_err() && self.saved_max_pages.get().is_some() && !st.fired.get() {
            st.fired.set(true);
        }
        res
    }
}

#[cfg(feature = "native")]
mod callback_native {
    use super::{CellError, FaultSwitch, ReadIsolation, SqlEngine, SqlValue};
    use std::cell::Cell;

    const ROLLBACK_MARKER: &str = "norn:rollback";

    impl super::super::NativeEngine {
        pub fn open_unsynced(
            path: &std::path::Path,
            options: crate::store::StoreOptions,
        ) -> Result<Self, CellError> {
            let engine = Self::open(path, options)?;
            engine.conn.execute_batch("PRAGMA synchronous = OFF")?;
            Ok(engine)
        }
    }

    #[derive(Debug, Clone, PartialEq, Eq)]
    pub enum Thrown {
        Callback(String),
        Storage(String),
    }
    impl From<CellError> for Thrown {
        fn from(e: CellError) -> Self {
            Self::Storage(e.to_string())
        }
    }

    #[allow(
        clippy::missing_errors_doc,
        reason = "storage trait methods return CellError on SQL failure"
    )]
    pub trait CallbackStorage: super::super::Transact {
        fn exec(&self, sql: &str, params: &[SqlValue]) -> Result<Vec<Vec<SqlValue>>, CellError>;
        fn exec_batch(&self, sql: &str) -> Result<(), CellError>;
        fn definition_writes<T>(
            &self,
            f: impl FnOnce() -> Result<T, CellError>,
        ) -> Result<T, CellError> {
            f()
        }
    }

    #[derive(Debug)]
    pub struct CallbackStorageEmulator {
        native: super::super::NativeEngine,
        in_transaction: Cell<bool>,
        faults: Option<FaultSwitch>,
    }

    impl CallbackStorageEmulator {
        #[must_use]
        pub const fn new(native: super::super::NativeEngine) -> Self {
            Self {
                native,
                in_transaction: Cell::new(false),
                faults: None,
            }
        }
        #[must_use]
        pub fn with_faults(mut self, faults: FaultSwitch) -> Self {
            self.faults = Some(faults);
            self
        }
    }

    impl super::super::Transact for CallbackStorageEmulator {
        type Thrown = Thrown;
        fn transaction_sync<F: FnMut() -> Result<(), Thrown>>(
            &self,
            callback: &mut F,
        ) -> Result<(), Thrown> {
            struct Open<'a>(&'a Cell<bool>);
            impl Drop for Open<'_> {
                fn drop(&mut self) {
                    self.0.set(false);
                }
            }
            if self.in_transaction.get() {
                return Err(Thrown::Storage(
                    "transactionSync cannot be nested".to_owned(),
                ));
            }
            self.in_transaction.set(true);
            let _open = Open(&self.in_transaction);
            self.native.transaction(|| {
                callback()?;
                if self
                    .faults
                    .as_ref()
                    .is_some_and(FaultSwitch::take_commit_fault)
                {
                    return Err(Thrown::Storage("injected fault: COMMIT failed".to_owned()));
                }
                Ok(())
            })
        }
        fn rollback_marker(&self) -> Thrown {
            Thrown::Callback(ROLLBACK_MARKER.to_owned())
        }
        fn is_rollback_marker(&self, thrown: &Thrown) -> bool {
            matches!(thrown, Thrown::Callback(v) if v == ROLLBACK_MARKER)
        }
        fn callback_reused(&self) -> Thrown {
            Thrown::Callback("transaction callback reused".to_owned())
        }
        fn engine_error(&self, thrown: &Thrown) -> CellError {
            CellError::Engine(format!("Callback SQLite: {thrown:?}"))
        }
    }

    impl CallbackStorage for CallbackStorageEmulator {
        fn exec(&self, sql: &str, params: &[SqlValue]) -> Result<Vec<Vec<SqlValue>>, CellError> {
            self.native.query(sql, params)
        }
        fn exec_batch(&self, sql: &str) -> Result<(), CellError> {
            self.native.execute_batch(sql)
        }
        fn definition_writes<T>(
            &self,
            f: impl FnOnce() -> Result<T, CellError>,
        ) -> Result<T, CellError> {
            self.native.definition_writes(f)
        }
    }

    #[derive(Debug)]
    pub struct CallbackEngine<S = CallbackStorageEmulator> {
        storage: S,
        active: Cell<bool>,
        revision: super::super::WriteRevision,
    }

    impl<S: CallbackStorage> CallbackEngine<S> {
        #[must_use]
        pub const fn new(storage: S) -> Self {
            Self {
                storage,
                active: Cell::new(false),
                revision: super::super::WriteRevision::new(),
            }
        }
        #[must_use]
        pub const fn storage(&self) -> &S {
            &self.storage
        }
    }

    impl<S: CallbackStorage> SqlEngine for CallbackEngine<S> {
        fn platform_table_globs(&self) -> &'static [&'static str] {
            &["_cf_*", "__cf_*", "_litestream_*", "__miniflare_*"]
        }
        fn definition_writes<T>(
            &self,
            f: impl FnOnce() -> Result<T, CellError>,
        ) -> Result<T, CellError> {
            self.storage.definition_writes(f)
        }
        fn read_isolation(&self) -> ReadIsolation {
            ReadIsolation::ExclusiveSynchronous
        }
        fn read_cache_revision(&self) -> Result<Option<(u64, u64)>, CellError> {
            Ok(self.revision.current(self.active.get()))
        }
        fn execute(&self, sql: &str, params: &[SqlValue]) -> Result<(), CellError> {
            self.query(sql, params).map(|_| ())
        }
        fn query(&self, sql: &str, params: &[SqlValue]) -> Result<Vec<Vec<SqlValue>>, CellError> {
            super::super::validate_bindings(sql, params)?;
            self.revision.note(sql);
            self.storage.exec(sql, params)
        }
        fn execute_batch(&self, sql: &str) -> Result<(), CellError> {
            super::super::validate_bindings(sql, &[])?;
            self.revision.bump();
            self.storage.exec_batch(sql)
        }
        fn transaction<T, X: From<CellError>>(
            &self,
            f: impl FnOnce() -> Result<T, X>,
        ) -> Result<T, X> {
            super::super::run_transaction(&self.storage, &self.active, f)
        }
    }
}

#[cfg(feature = "native")]
pub use callback_native::{CallbackEngine, CallbackStorage, CallbackStorageEmulator, Thrown};
