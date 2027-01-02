use crate::CellError;

#[derive(Debug, Default)]
pub struct WriteRevision {
    writes: std::cell::Cell<u64>,
    unsaved: std::cell::Cell<Option<bool>>,
    refusing: std::cell::Cell<bool>,
}

struct Unsaved<'a>(&'a WriteRevision);

impl WriteRevision {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            writes: std::cell::Cell::new(0),
            unsaved: std::cell::Cell::new(None),
            refusing: std::cell::Cell::new(false),
        }
    }
    pub fn note(&self, sql: &str) -> Result<(), CellError> {
        if statement::only_reads(sql) {
            Ok(())
        } else {
            self.writing()
        }
    }
    pub fn writing(&self) -> Result<(), CellError> {
        if self.refusing.get() {
            return Err(write_refused());
        }
        self.wrote();
        Ok(())
    }
    pub fn refuse(&self, refuse: bool) {
        self.refusing.set(refuse);
    }
    pub fn wrote(&self) {
        if self.unsaved.get().is_some() {
            self.unsaved.set(Some(true));
        } else {
            self.writes.set(self.writes.get().wrapping_add(1));
        }
    }
    pub fn saving<T, X>(&self, body: impl FnOnce() -> Result<T, X>) -> Result<T, X> {
        self.unsaved.set(Some(false));
        let unsaved = Unsaved(self);
        let value = body()?;
        unsaved.committing();
        Ok(value)
    }
    #[must_use]
    pub fn current(&self, in_transaction: bool) -> Option<(u64, u64)> {
        (!in_transaction).then(|| (self.writes.get(), 0))
    }
}

fn write_refused() -> CellError {
    CellError::Engine("a read may not save".to_owned())
}

impl Unsaved<'_> {
    fn committing(self) {
        if self.0.unsaved.take() == Some(true) {
            self.0.wrote();
        }
    }
}

impl Drop for Unsaved<'_> {
    fn drop(&mut self) {
        self.0.unsaved.set(None);
    }
}

pub const MAX_SAFE_INTEGER: i64 = 9_007_199_254_740_992;
pub const MAX_PARAMETERS: usize = 100;
pub const MAX_STATEMENT_BYTES: usize = 100_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadIsolation {
    Revisioned,
    ExclusiveSynchronous,
}

#[derive(Debug, Clone, PartialEq)]
pub enum SqlValue {
    Null,
    Integer(i64),
    Real(f64),
    Text(String),
    Blob(Vec<u8>),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SqlValueRef<'a> {
    Null,
    Integer(i64),
    Real(f64),
    Text(&'a str),
    Blob(&'a [u8]),
}

impl SqlValueRef<'_> {
    #[must_use]
    pub fn to_owned_value(self) -> SqlValue {
        match self {
            Self::Null => SqlValue::Null,
            Self::Integer(v) => SqlValue::Integer(v),
            Self::Real(v) => SqlValue::Real(v),
            Self::Text(v) => SqlValue::Text(v.to_owned()),
            Self::Blob(v) => SqlValue::Blob(v.to_vec()),
        }
    }
}

pub trait ToSqlValueRef {
    fn to_sql_value_ref(&self) -> SqlValueRef<'_>;
}

impl ToSqlValueRef for SqlValueRef<'_> {
    fn to_sql_value_ref(&self) -> SqlValueRef<'_> {
        *self
    }
}
impl ToSqlValueRef for SqlValue {
    fn to_sql_value_ref(&self) -> SqlValueRef<'_> {
        match self {
            Self::Null => SqlValueRef::Null,
            Self::Integer(v) => SqlValueRef::Integer(*v),
            Self::Real(v) => SqlValueRef::Real(*v),
            Self::Text(v) => SqlValueRef::Text(v.as_str()),
            Self::Blob(v) => SqlValueRef::Blob(v.as_slice()),
        }
    }
}
impl ToSqlValueRef for str {
    fn to_sql_value_ref(&self) -> SqlValueRef<'_> {
        SqlValueRef::Text(self)
    }
}
impl ToSqlValueRef for String {
    fn to_sql_value_ref(&self) -> SqlValueRef<'_> {
        SqlValueRef::Text(self.as_str())
    }
}
impl ToSqlValueRef for [u8] {
    fn to_sql_value_ref(&self) -> SqlValueRef<'_> {
        SqlValueRef::Blob(self)
    }
}
impl ToSqlValueRef for Vec<u8> {
    fn to_sql_value_ref(&self) -> SqlValueRef<'_> {
        SqlValueRef::Blob(self.as_slice())
    }
}
impl ToSqlValueRef for i64 {
    fn to_sql_value_ref(&self) -> SqlValueRef<'_> {
        SqlValueRef::Integer(*self)
    }
}
impl ToSqlValueRef for i32 {
    fn to_sql_value_ref(&self) -> SqlValueRef<'_> {
        SqlValueRef::Integer(i64::from(*self))
    }
}
impl ToSqlValueRef for u32 {
    fn to_sql_value_ref(&self) -> SqlValueRef<'_> {
        SqlValueRef::Integer(i64::from(*self))
    }
}
impl ToSqlValueRef for bool {
    fn to_sql_value_ref(&self) -> SqlValueRef<'_> {
        SqlValueRef::Integer(i64::from(*self))
    }
}
impl<T: ToSqlValueRef> ToSqlValueRef for Option<T> {
    fn to_sql_value_ref(&self) -> SqlValueRef<'_> {
        self.as_ref()
            .map_or(SqlValueRef::Null, ToSqlValueRef::to_sql_value_ref)
    }
}
impl<T: ToSqlValueRef + ?Sized> ToSqlValueRef for &T {
    fn to_sql_value_ref(&self) -> SqlValueRef<'_> {
        (*self).to_sql_value_ref()
    }
}

macro_rules! sql_from { ($($ty:ty => |$v:ident| $body:expr),* $(,)?) => { $(impl From<$ty> for SqlValue { fn from($v: $ty) -> Self { $body } })* }; }
sql_from! {
    &str => |v| Self::Text(v.to_owned()),
    String => |v| Self::Text(v),
    i64 => |v| Self::Integer(v),
    i32 => |v| Self::Integer(i64::from(v)),
    u32 => |v| Self::Integer(i64::from(v)),
    bool => |v| Self::Integer(i64::from(v)),
}
impl<T: Into<Self>> From<Option<T>> for SqlValue {
    fn from(value: Option<T>) -> Self {
        value.map_or(Self::Null, Into::into)
    }
}
impl<T: Clone> From<&T> for SqlValue
where
    Self: From<T>,
{
    fn from(value: &T) -> Self {
        Self::from(value.clone())
    }
}

pub fn validate_bindings(sql: &str, params: &[SqlValue]) -> Result<(), CellError> {
    if sql.len() > MAX_STATEMENT_BYTES {
        return Err(CellError::OutOfRange("SQL statement bytes"));
    }
    if params.len() > MAX_PARAMETERS {
        return Err(CellError::OutOfRange("SQL parameter count"));
    }
    for value in params {
        validate_value(value)?;
    }
    Ok(())
}

pub fn validate_value(value: &SqlValue) -> Result<(), CellError> {
    if let SqlValue::Integer(n) = value
        && !(-MAX_SAFE_INTEGER..=MAX_SAFE_INTEGER).contains(n)
    {
        return Err(CellError::OutOfRange("SQL integer"));
    }
    Ok(())
}

pub fn validate_bindings_ref(sql: &str, params: &[SqlValueRef<'_>]) -> Result<(), CellError> {
    if sql.len() > MAX_STATEMENT_BYTES {
        return Err(CellError::OutOfRange("SQL statement bytes"));
    }
    if params.len() > MAX_PARAMETERS {
        return Err(CellError::OutOfRange("SQL parameter count"));
    }
    for value in params {
        if let SqlValueRef::Integer(n) = value
            && !(-MAX_SAFE_INTEGER..=MAX_SAFE_INTEGER).contains(n)
        {
            return Err(CellError::OutOfRange("SQL integer"));
        }
    }
    Ok(())
}

#[cfg(feature = "native")]
mod reader;
#[cfg(feature = "native")]
mod snapshot_core;
mod state;
pub use state::{ReaderSource, StoreState};

pub trait SqlEngine {
    fn execute(&self, sql: &str, params: &[SqlValue]) -> Result<(), CellError>;
    fn query(&self, sql: &str, params: &[SqlValue]) -> Result<Vec<Vec<SqlValue>>, CellError>;
    fn execute_batch(&self, sql: &str) -> Result<(), CellError>;
    fn transaction<T, X: From<CellError>>(&self, f: impl FnOnce() -> Result<T, X>) -> Result<T, X>;
    fn read_snapshot<T>(&self, f: impl FnOnce() -> Result<T, CellError>) -> Result<T, CellError> {
        match self.read_isolation() {
            ReadIsolation::ExclusiveSynchronous => f(),
            ReadIsolation::Revisioned => {
                Err(CellError::ComputeRefused("object.snapshot_unavailable"))
            }
        }
    }
    fn platform_table_globs(&self) -> &'static [&'static str] {
        &[]
    }
    fn read_isolation(&self) -> ReadIsolation;
    fn refuse_writes(&self, refuse: bool);
    fn read_cache_revision(&self) -> Result<Option<(u64, u64)>, CellError> {
        Ok(None)
    }
    fn shrink_memory(&self) {}
    fn reader_source(&self) -> Option<ReaderSource> {
        None
    }
    fn open_reader(_: &ReaderSource) -> Result<Self, CellError>
    where
        Self: Sized,
    {
        Err(state::snapshot_unavailable())
    }
    fn begin_snapshot(&self, _: std::time::Duration) -> Result<(), CellError> {
        Err(state::snapshot_unavailable())
    }
    fn end_snapshot(&self) -> bool {
        true
    }
    fn snapshot_expired(&self) -> bool {
        false
    }
    fn external_data_version(&self) -> Result<Option<u64>, CellError> {
        Ok(match self.read_isolation() {
            ReadIsolation::ExclusiveSynchronous => Some(0),
            ReadIsolation::Revisioned => None,
        })
    }
    fn outside_writes(&self) -> Result<Option<(u64, u64)>, CellError> {
        Ok(self
            .external_data_version()?
            .map(|version| (version, version)))
    }
    fn edited_outside(&self) -> bool {
        false
    }
    fn admitted(&self) -> Result<(), CellError> {
        Ok(())
    }
    fn checkpoint_key(&self) -> Option<crate::open_checkpoint::CheckpointKey> {
        None
    }
    fn take_checked_history(&self) -> Option<crate::CheckedHistory> {
        None
    }
    fn payload_limit(&self) -> crate::PayloadLimit {
        crate::PayloadLimit::default()
    }
    fn definition_writes<T>(
        &self,
        f: impl FnOnce() -> Result<T, CellError>,
    ) -> Result<T, CellError> {
        f()
    }
    fn query_row<T>(
        &self,
        sql: &str,
        params: &[SqlValue],
        decode: impl FnOnce(&SqlRow) -> Result<T, CellError>,
    ) -> Result<T, CellError> {
        self.query_optional(sql, params, decode)?
            .ok_or_else(|| CellError::Engine("query returned no rows".to_owned()))
    }
    fn query_optional<T>(
        &self,
        sql: &str,
        params: &[SqlValue],
        decode: impl FnOnce(&SqlRow) -> Result<T, CellError>,
    ) -> Result<Option<T>, CellError> {
        self.query(sql, params)?
            .into_iter()
            .next()
            .map(|v| decode(&SqlRow(v)))
            .transpose()
    }
    fn execute_ref(&self, sql: &str, params: &[SqlValueRef<'_>]) -> Result<(), CellError> {
        let owned: Vec<SqlValue> = params
            .iter()
            .copied()
            .map(SqlValueRef::to_owned_value)
            .collect();
        self.execute(sql, &owned)
    }
    fn query_ref(
        &self,
        sql: &str,
        params: &[SqlValueRef<'_>],
    ) -> Result<Vec<Vec<SqlValue>>, CellError> {
        let owned: Vec<SqlValue> = params
            .iter()
            .copied()
            .map(SqlValueRef::to_owned_value)
            .collect();
        self.query(sql, &owned)
    }
    fn query_row_ref<T>(
        &self,
        sql: &str,
        params: &[SqlValueRef<'_>],
        decode: impl FnOnce(&SqlRow) -> Result<T, CellError>,
    ) -> Result<T, CellError> {
        self.query_optional_ref(sql, params, decode)?
            .ok_or_else(|| CellError::Engine("query returned no rows".to_owned()))
    }
    fn query_optional_ref<T>(
        &self,
        sql: &str,
        params: &[SqlValueRef<'_>],
        decode: impl FnOnce(&SqlRow) -> Result<T, CellError>,
    ) -> Result<Option<T>, CellError> {
        self.query_ref(sql, params)?
            .into_iter()
            .next()
            .map(|v| decode(&SqlRow(v)))
            .transpose()
    }
}

#[macro_export]
macro_rules! forward_sql_read_isolation {
    ($field:tt) => {
        fn read_isolation(&self) -> $crate::engine::ReadIsolation {
            self.$field.read_isolation()
        }
        fn refuse_writes(&self, refuse: bool) {
            self.$field.refuse_writes(refuse);
        }
        fn read_snapshot<T>(
            &self,
            f: impl FnOnce() -> Result<T, $crate::CellError>,
        ) -> Result<T, $crate::CellError> {
            self.$field.read_snapshot(f)
        }
    };
}

#[derive(Debug, Clone, PartialEq)]
pub struct SqlRow(pub Vec<SqlValue>);

impl SqlRow {
    pub fn get<T: FromSqlValue>(&self, index: usize) -> Result<T, CellError> {
        T::from_sql_value(self.get_ref(index)?)
    }
    pub fn get_ref(&self, index: usize) -> Result<&SqlValue, CellError> {
        self.0
            .get(index)
            .ok_or_else(|| CellError::Engine(format!("invalid column index: {index}")))
    }
}

pub trait FromSqlValue: Sized {
    fn from_sql_value(value: &SqlValue) -> Result<Self, CellError>;
}

impl FromSqlValue for i64 {
    fn from_sql_value(value: &SqlValue) -> Result<Self, CellError> {
        match value {
            SqlValue::Integer(n) => Ok(*n),
            SqlValue::Null | SqlValue::Real(_) | SqlValue::Text(_) | SqlValue::Blob(_) => {
                Err(CellError::Encoding("expected an integer column".to_owned()))
            }
        }
    }
}
impl FromSqlValue for String {
    fn from_sql_value(value: &SqlValue) -> Result<Self, CellError> {
        match value {
            SqlValue::Text(t) => Ok(t.clone()),
            SqlValue::Null | SqlValue::Integer(_) | SqlValue::Real(_) | SqlValue::Blob(_) => {
                Err(CellError::Encoding("expected a text column".to_owned()))
            }
        }
    }
}
impl FromSqlValue for Vec<u8> {
    fn from_sql_value(value: &SqlValue) -> Result<Self, CellError> {
        match value {
            SqlValue::Blob(b) => Ok(b.clone()),
            SqlValue::Null | SqlValue::Integer(_) | SqlValue::Real(_) | SqlValue::Text(_) => {
                Err(CellError::Encoding("expected a blob column".to_owned()))
            }
        }
    }
}
impl<T: FromSqlValue> FromSqlValue for Option<T> {
    fn from_sql_value(value: &SqlValue) -> Result<Self, CellError> {
        match value {
            SqlValue::Null => Ok(None),
            SqlValue::Integer(_) | SqlValue::Real(_) | SqlValue::Text(_) | SqlValue::Blob(_) => {
                T::from_sql_value(value).map(Some)
            }
        }
    }
}

macro_rules! params { ($($value:expr),* $(,)?) => { &[$($crate::engine::SqlValue::from(&$value)),*] }; }
pub(crate) use params;
macro_rules! params_ref { ($($value:expr),* $(,)?) => { &[$($crate::engine::ToSqlValueRef::to_sql_value_ref(&$value)),*] }; }
pub(crate) use params_ref;

#[cfg(any(target_arch = "wasm32", feature = "fault-injection"))]
#[cfg_attr(
    not(feature = "fault-injection"),
    allow(
        unreachable_pub,
        reason = "public only when the fault-injection feature re-exports it"
    )
)]
mod transact;
#[cfg(feature = "fault-injection")]
pub use transact::{Transact, run_transaction};
#[cfg(all(target_arch = "wasm32", not(feature = "fault-injection")))]
pub(crate) use transact::{Transact, run_transaction};

mod statement;
pub use statement::controls_transaction;

#[cfg(feature = "native")]
pub type DefaultEngine = NativeEngine;
#[cfg(not(feature = "native"))]
pub type DefaultEngine = NoEngine;

#[cfg(not(feature = "native"))]
#[derive(Debug)]
pub enum NoEngine {}

#[cfg(not(feature = "native"))]
impl SqlEngine for NoEngine {
    fn read_isolation(&self) -> ReadIsolation {
        match *self {}
    }
    fn refuse_writes(&self, _: bool) {
        match *self {}
    }
    fn execute(&self, _: &str, _: &[SqlValue]) -> Result<(), CellError> {
        match *self {}
    }
    fn query(&self, _: &str, _: &[SqlValue]) -> Result<Vec<Vec<SqlValue>>, CellError> {
        match *self {}
    }
    fn execute_batch(&self, _: &str) -> Result<(), CellError> {
        match *self {}
    }
    fn transaction<T, X: From<CellError>>(&self, _: impl FnOnce() -> Result<T, X>) -> Result<T, X> {
        match *self {}
    }
}

#[cfg(feature = "native")]
mod native {
    use std::cell::Cell;
    use std::path::{Path, PathBuf};
    use std::sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
    };
    use std::time::{Duration, Instant};

    use rusqlite::config::DbConfig;
    use rusqlite::hooks::{AuthAction, AuthContext, Authorization};
    use rusqlite::types::{ToSqlOutput, ValueRef};
    use rusqlite::{Connection, OpenFlags, Transaction, TransactionBehavior};

    use super::{
        ReadIsolation, ReaderSource, SqlEngine, SqlValue, SqlValueRef, StoreState, reader,
        validate_bindings, validate_bindings_ref, validate_value,
    };
    use crate::CellError;

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct WalCheckpoint {
        pub busy: bool,
        pub log_frames: u64,
        pub checkpointed_frames: u64,
    }

    const READ_ONLY_INTROSPECTION_PRAGMAS: &[&str] = &[
        "collation_list",
        "compile_options",
        "database_list",
        "foreign_key_list",
        "function_list",
        "index_info",
        "index_list",
        "index_xinfo",
        "module_list",
        "pragma_list",
        "table_info",
        "table_list",
        "table_xinfo",
    ];

    const READ_ONLY_VALUE_PRAGMAS: &[&str] = &[
        "application_id",
        "auto_vacuum",
        "busy_timeout",
        "cache_size",
        "data_version",
        "encoding",
        "foreign_keys",
        "freelist_count",
        "locking_mode",
        "max_page_count",
        "page_count",
        "page_size",
        "query_only",
        "schema_version",
        "synchronous",
        "temp_store",
        "user_version",
        "writable_schema",
    ];

    fn read_only_pragma(pragma_name: &str, pragma_value: Option<&str>) -> bool {
        if READ_ONLY_INTROSPECTION_PRAGMAS
            .iter()
            .any(|allowed| pragma_name.eq_ignore_ascii_case(allowed))
        {
            return true;
        }
        pragma_value.is_none()
            && READ_ONLY_VALUE_PRAGMAS
                .iter()
                .any(|allowed| pragma_name.eq_ignore_ascii_case(allowed))
    }

    fn read_only_auth_action(action: AuthAction<'_>, user_sql: bool) -> bool {
        if matches!(action, AuthAction::Select | AuthAction::Recursive) {
            return true;
        }
        if let AuthAction::Read { table_name, .. } = action {
            return !table_name
                .get(..7)
                .is_some_and(|prefix| prefix.eq_ignore_ascii_case("pragma_"))
                || super::statement::is_read_only_pragma_tvf(table_name);
        }
        if let AuthAction::Function { function_name } = action {
            return !function_name.eq_ignore_ascii_case("load_extension");
        }
        if let AuthAction::Pragma {
            pragma_name,
            pragma_value,
        } = action
        {
            return read_only_pragma(pragma_name, pragma_value);
        }
        if matches!(action, AuthAction::Transaction { .. }) {
            return !user_sql;
        }
        false
    }

    #[derive(Debug)]
    pub struct NativeEngine {
        pub(crate) conn: Connection,
        user_sql: Arc<AtomicBool>,
        definitions: Arc<AtomicBool>,
        target: Arc<Mutex<Option<String>>>,
        refusing: Arc<AtomicBool>,
        denied_write: Arc<AtomicBool>,
        journal_mode: Cell<Option<&'static str>>,
        reading: Cell<Option<ReadNumber>>,
        prepared_writable: Cell<bool>,
        checkpoint_key: Option<crate::open_checkpoint::CheckpointKey>,
        payload_limit: crate::PayloadLimit,
        state: Arc<StoreState>,
        shared_path: Option<PathBuf>,
        write_ahead: Cell<bool>,
        seen: Cell<Option<(i64, u64)>>,
        rebuilt: Cell<bool>,
        held: Cell<Option<(u64, u64)>>,
        began: Cell<bool>,
        deadline: Arc<Mutex<Option<Instant>>>,
        reads_beside: bool,
    }

    const READER_STATEMENTS: usize = 64;
    const DEADLINE_STEPS: i32 = 4_096;

    fn passed(deadline: &Mutex<Option<Instant>>) -> bool {
        deadline
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_some_and(|until| Instant::now() >= until)
    }

    fn retained_table(table: &str) -> bool {
        ["_norn_definition_", "_norn_retained_"].iter().any(|p| {
            table
                .get(..p.len())
                .is_some_and(|h| h.eq_ignore_ascii_case(p))
        })
    }

    impl NativeEngine {
        pub(crate) fn configured(mut conn: Connection) -> Result<Self, CellError> {
            conn.set_db_config(DbConfig::SQLITE_DBCONFIG_DQS_DML, false)?;
            conn.set_db_config(DbConfig::SQLITE_DBCONFIG_DQS_DDL, false)?;
            conn.set_db_config(DbConfig::SQLITE_DBCONFIG_ENABLE_QPSG, true)?;
            conn.set_prepared_statement_cache_capacity(512);
            let (user_sql, definitions, target, refusing, denied_write) = (
                Arc::new(AtomicBool::new(false)),
                Arc::new(AtomicBool::new(false)),
                Arc::new(Mutex::new(None::<String>)),
                Arc::new(AtomicBool::new(false)),
                Arc::new(AtomicBool::new(false)),
            );
            let (af, inst, st, ro, dw) = (
                Arc::clone(&user_sql),
                Arc::clone(&definitions),
                Arc::clone(&target),
                Arc::clone(&refusing),
                Arc::clone(&denied_write),
            );
            conn.authorizer(Some(move |ctx: AuthContext<'_>| {
                if ro.load(Ordering::Relaxed)
                    && !read_only_auth_action(ctx.action, af.load(Ordering::Relaxed))
                {
                    dw.store(true, Ordering::Relaxed);
                    return Authorization::Deny;
                }
                let written = if let AuthAction::Insert { table_name }
                | AuthAction::Update { table_name, .. }
                | AuthAction::Delete { table_name } = ctx.action
                {
                    Some(table_name)
                } else {
                    None
                };
                let refused = written.is_some_and(|table| {
                    if !inst.load(Ordering::Relaxed) {
                        return retained_table(table);
                    }
                    if ctx.accessor.is_some() {
                        return true;
                    }
                    if table
                        .get(..7)
                        .is_some_and(|h| h.eq_ignore_ascii_case("sqlite_"))
                    {
                        return false;
                    }
                    let Ok(mut cur) = st.lock() else { return true };
                    match cur.as_deref() {
                        None => {
                            *cur = Some(table.to_owned());
                            false
                        }
                        Some(own) => !own.eq_ignore_ascii_case(table),
                    }
                });
                let txn = af.load(Ordering::Relaxed)
                    && matches!(
                        ctx.action,
                        AuthAction::Transaction { .. } | AuthAction::Savepoint { .. }
                    );
                if refused || txn {
                    Authorization::Deny
                } else {
                    Authorization::Allow
                }
            }))?;
            let state = Arc::new(StoreState::opened_as(reader::fresh_number(&conn)?));
            Ok(Self {
                conn,
                user_sql,
                definitions,
                target,
                refusing,
                denied_write,
                journal_mode: Cell::new(None),
                reading: Cell::new(None),
                prepared_writable: Cell::new(false),
                checkpoint_key: None,
                payload_limit: crate::PayloadLimit::default(),
                state,
                shared_path: None,
                write_ahead: Cell::new(false),
                seen: Cell::new(None),
                rebuilt: Cell::new(false),
                held: Cell::new(None),
                began: Cell::new(false),
                deadline: Arc::default(),
                reads_beside: false,
            })
        }

        fn run_batch(&self, sql: &str) -> Result<(), CellError> {
            let mut batch = rusqlite::Batch::new(&self.conn, sql);
            while let Some(mut stmt) =
                rusqlite::fallible_iterator::FallibleIterator::next(&mut batch)?
            {
                self.next_statement();
                let mut rows = stmt.raw_query();
                while rows.next()?.is_some() {}
            }
            Ok(())
        }

        fn write_alone<T>(
            &self,
            run: impl FnOnce() -> Result<T, CellError>,
        ) -> Result<T, CellError> {
            if !self.conn.is_autocommit() {
                return run();
            }
            let _turn = self.state.publishing();
            let before = self.conn.total_changes();
            let out = run();
            if self.changed_rows(before) {
                self.state.raise();
            }
            out
        }

        fn changed_rows(&self, before: u64) -> bool {
            reader::rows_changed(&self.conn, self.rebuilt.replace(false), before)
        }

        fn held_number(&self) -> Result<Option<(u64, u64)>, CellError> {
            let held = self.held.get();
            let lost = match held {
                Some(_) => self.conn.is_autocommit(),
                None => self.reads_beside,
            };
            if lost {
                return Err(super::state::snapshot_unavailable());
            }
            Ok(held)
        }

        fn notice_outside_writes(&self) -> Result<(i64, u64), CellError> {
            let reading = self.reading.get();
            if let Some(ReadNumber {
                opened,
                looked: Some(now),
            }) = reading
            {
                return Ok((now, opened));
            }
            let before = reading.map_or_else(|| self.state.opened(), |read| read.opened);
            let (now, opened) = self.notice_since(before, 0)?;
            self.reading.set(reading.map(|_| ReadNumber {
                opened,
                looked: Some(now),
            }));
            Ok((now, opened))
        }

        fn notice_since(&self, before: u64, changes: u64) -> Result<(i64, u64), CellError> {
            let (now, outside) = reader::outside_change(&self.conn, self.seen.get(), changes)?;
            let opened = if outside {
                reader::fresh_number(&self.conn)?
            } else {
                before
            };
            if !outside || self.state.changed_outside(before, opened) {
                self.seen.set(Some((now, changes)));
            }
            Ok((now, opened))
        }

        fn may_run(&self, statement: &rusqlite::Statement<'_>) -> Result<(), CellError> {
            if self.refusing.load(Ordering::Relaxed) && !statement.readonly() {
                return Err(super::write_refused());
            }
            Ok(())
        }

        fn begin_user_sql(&self) -> UserSql<'_> {
            self.denied_write.store(false, Ordering::Relaxed);
            self.user_sql.store(true, Ordering::Relaxed);
            UserSql {
                user_sql: &self.user_sql,
                denied_write: &self.denied_write,
            }
        }

        fn map_auth_error<T>(&self, result: rusqlite::Result<T>) -> Result<T, CellError> {
            match result {
                Ok(value) => Ok(value),
                Err(error) => {
                    if self.denied_write.swap(false, Ordering::Relaxed) {
                        Err(super::write_refused())
                    } else {
                        Err(error.into())
                    }
                }
            }
        }

        fn prepare_cached_user(
            &self,
            sql: &str,
        ) -> Result<rusqlite::CachedStatement<'_>, CellError> {
            self.next_statement();
            if !self.refusing.load(Ordering::Relaxed) {
                self.prepared_writable.set(true);
            }
            let stmt = self.map_auth_error(self.conn.prepare_cached(sql))?;
            #[cfg(feature = "fault-injection")]
            told_apart(sql, &stmt)?;
            self.may_run(&stmt)?;
            Ok(stmt)
        }

        fn backup_into(&self, dst: &mut Connection, label: &str) -> Result<(), CellError> {
            if !self.conn.is_autocommit() {
                return Err(CellError::Engine(format!(
                    "{label} copies committed state; a transaction is open"
                )));
            }
            if rusqlite::backup::Backup::new(&self.conn, dst)?.step(-1)?
                != rusqlite::backup::StepResult::Done
            {
                return Err(CellError::Engine(format!(
                    "{label} copy did not complete in one step"
                )));
            }
            Ok(())
        }

        pub fn open(path: &Path, options: crate::store::StoreOptions) -> Result<Self, CellError> {
            let mut engine = Self::configured(Connection::open(path)?)?;
            engine.checkpoint_key = options.checkpoint_key;
            engine.payload_limit = options.payload_limit;
            engine.shared_path =
                (options.journal_mode == crate::store::JournalMode::Wal).then(|| path.to_owned());
            crate::engine_release::admission(&engine)?;
            engine.journal_mode.set(Some(match options.journal_mode {
                crate::store::JournalMode::Delete => "DELETE",
                crate::store::JournalMode::Wal => "WAL",
            }));
            engine.conn.execute_batch(
                "PRAGMA synchronous = FULL; PRAGMA foreign_keys = ON; PRAGMA temp_store = MEMORY; PRAGMA busy_timeout = 5000; PRAGMA wal_autocheckpoint = 1000; PRAGMA journal_size_limit = 8388608",
            )?;
            let cache = options.cache_pages.map_or_else(
                || format!("-{}", crate::store::DEFAULT_CACHE_KIB),
                |p| p.to_string(),
            );
            engine
                .conn
                .execute_batch(&format!("PRAGMA cache_size = {cache}"))?;
            Ok(engine)
        }

        pub fn backup_to_file(&self, dest: &Path) -> Result<(), CellError> {
            let mut file = Connection::open_with_flags(
                dest,
                OpenFlags::SQLITE_OPEN_READ_WRITE
                    | OpenFlags::SQLITE_OPEN_CREATE
                    | OpenFlags::SQLITE_OPEN_NO_MUTEX,
            )?;
            self.backup_into(&mut file, "backup")
        }

        pub fn checkpoint_wal(&self) -> Result<(), CellError> {
            self.checkpoint_wal_truncate().map(|_stats| ())
        }

        pub fn checkpoint_wal_passive(&self) -> Result<WalCheckpoint, CellError> {
            self.run_wal_checkpoint("PRAGMA wal_checkpoint(PASSIVE)")
        }

        pub fn checkpoint_wal_truncate(&self) -> Result<WalCheckpoint, CellError> {
            let stats = self.run_wal_checkpoint("PRAGMA wal_checkpoint(TRUNCATE)")?;
            if stats.busy {
                return Err(CellError::Engine(
                    "a reader blocked the WAL checkpoint".to_owned(),
                ));
            }
            Ok(stats)
        }

        fn run_wal_checkpoint(&self, pragma: &str) -> Result<WalCheckpoint, CellError> {
            if self.refusing.load(Ordering::Relaxed) {
                return Err(super::write_refused());
            }
            if !self.conn.is_autocommit() {
                return Err(CellError::Engine(
                    "a WAL checkpoint needs committed state; a transaction is open".to_owned(),
                ));
            }
            let (busy, log, checkpointed): (i64, i64, i64) =
                self.conn
                    .query_row(pragma, [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
            Ok(WalCheckpoint {
                busy: busy != 0,
                log_frames: u64::try_from(log).unwrap_or(0),
                checkpointed_frames: u64::try_from(checkpointed).unwrap_or(0),
            })
        }

        pub fn open_read_only(path: &Path) -> Result<Self, CellError> {
            Self::configured(Connection::open_with_flags(
                path,
                OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
            )?)
        }

        pub fn open_in_memory() -> Result<Self, CellError> {
            let conn = Connection::open_in_memory()?;
            conn.execute_batch("PRAGMA foreign_keys = ON; PRAGMA temp_store = MEMORY")?;
            Self::configured(conn)
        }

        #[must_use]
        pub fn with_checkpoint_key(
            mut self,
            key: Option<crate::open_checkpoint::CheckpointKey>,
        ) -> Self {
            self.checkpoint_key = key;
            self
        }

        pub fn close(self) -> Result<(), CellError> {
            self.conn.close().map_err(|(_conn, error)| error.into())
        }

        fn next_statement(&self) {
            if self.definitions.load(Ordering::Relaxed)
                && let Ok(mut target) = self.target.lock()
            {
                *target = None;
            }
        }
    }

    impl crate::fork::ForkEngine for NativeEngine {
        fn fork_bytes(&self) -> Result<u64, CellError> {
            let pages: i64 = self.conn.query_row("PRAGMA page_count", [], |r| r.get(0))?;
            let size: i64 = self.conn.query_row("PRAGMA page_size", [], |r| r.get(0))?;
            Ok(u64::try_from(pages.saturating_mul(size)).unwrap_or(u64::MAX))
        }
        fn cap_bytes(&self, bytes: u64) -> Result<(), CellError> {
            if self.refusing.load(Ordering::Relaxed) {
                return Err(super::write_refused());
            }
            let size: i64 = self.conn.query_row("PRAGMA page_size", [], |r| r.get(0))?;
            let pages = i64::try_from(bytes)
                .unwrap_or(i64::MAX)
                .checked_div(size.max(1))
                .unwrap_or(1)
                .max(1);
            let _capped: i64 =
                self.conn
                    .query_row(&format!("PRAGMA max_page_count = {pages}"), [], |r| {
                        r.get(0)
                    })?;
            Ok(())
        }
        fn fork_engine(&self) -> Result<Self, CellError> {
            let mut conn = Connection::open_in_memory()?;
            self.backup_into(&mut conn, "a fork")?;
            conn.execute_batch("PRAGMA foreign_keys = ON")?;
            let mut fork = Self::configured(conn)?.with_checkpoint_key(self.checkpoint_key);
            fork.payload_limit = self.payload_limit;
            Ok(fork)
        }
    }

    struct DefGuard<'a>(&'a NativeEngine);
    impl Drop for DefGuard<'_> {
        fn drop(&mut self) {
            self.0.next_statement();
            self.0.definitions.store(false, Ordering::Relaxed);
            self.0.conn.flush_prepared_statement_cache();
        }
    }
    struct UserSql<'a> {
        user_sql: &'a AtomicBool,
        denied_write: &'a AtomicBool,
    }
    impl Drop for UserSql<'_> {
        fn drop(&mut self) {
            self.user_sql.store(false, Ordering::Relaxed);
            self.denied_write.store(false, Ordering::Relaxed);
        }
    }

    impl rusqlite::types::ToSql for SqlValue {
        fn to_sql(&self) -> rusqlite::Result<ToSqlOutput<'_>> {
            Ok(ToSqlOutput::Borrowed(match self {
                Self::Null => ValueRef::Null,
                Self::Integer(v) => ValueRef::Integer(*v),
                Self::Real(v) => ValueRef::Real(*v),
                Self::Text(v) => ValueRef::Text(v.as_bytes()),
                Self::Blob(v) => ValueRef::Blob(v),
            }))
        }
    }

    impl rusqlite::types::ToSql for SqlValueRef<'_> {
        fn to_sql(&self) -> rusqlite::Result<ToSqlOutput<'_>> {
            Ok(ToSqlOutput::Borrowed(match self {
                Self::Null => ValueRef::Null,
                Self::Integer(v) => ValueRef::Integer(*v),
                Self::Real(v) => ValueRef::Real(*v),
                Self::Text(v) => ValueRef::Text(v.as_bytes()),
                Self::Blob(v) => ValueRef::Blob(v),
            }))
        }
    }

    struct StatementCount<'a> {
        #[cfg(feature = "counters")]
        conn: &'a Connection,
        #[cfg(feature = "counters")]
        before: u64,
        #[cfg(feature = "counters")]
        bytes: u64,
        #[cfg(not(feature = "counters"))]
        _p: std::marker::PhantomData<&'a Connection>,
    }
    impl<'a> StatementCount<'a> {
        #[inline]
        #[cfg_attr(
            not(feature = "counters"),
            allow(unused_variables, reason = "counting is compiled out")
        )]
        fn start(conn: &'a Connection, params: &[SqlValue]) -> Self {
            #[cfg(feature = "counters")]
            {
                norn_ir::counters::bump(norn_ir::counters::Counter::SqlStatements);
                let bytes = params
                    .iter()
                    .map(|v| match v {
                        SqlValue::Null => 0,
                        SqlValue::Integer(_) | SqlValue::Real(_) => 8,
                        SqlValue::Text(t) => u64::try_from(t.len()).unwrap_or(u64::MAX),
                        SqlValue::Blob(b) => u64::try_from(b.len()).unwrap_or(u64::MAX),
                    })
                    .fold(0_u64, u64::saturating_add);
                Self {
                    conn,
                    before: conn.total_changes(),
                    bytes,
                }
            }
            #[cfg(not(feature = "counters"))]
            Self {
                _p: std::marker::PhantomData,
            }
        }
        #[inline]
        #[cfg_attr(
            not(feature = "counters"),
            allow(unused_variables, reason = "counting is compiled out")
        )]
        fn start_ref(conn: &'a Connection, params: &[SqlValueRef<'_>]) -> Self {
            #[cfg(feature = "counters")]
            {
                norn_ir::counters::bump(norn_ir::counters::Counter::SqlStatements);
                let bytes = params
                    .iter()
                    .map(|v| match v {
                        SqlValueRef::Null => 0,
                        SqlValueRef::Integer(_) | SqlValueRef::Real(_) => 8,
                        SqlValueRef::Text(t) => u64::try_from(t.len()).unwrap_or(u64::MAX),
                        SqlValueRef::Blob(b) => u64::try_from(b.len()).unwrap_or(u64::MAX),
                    })
                    .fold(0_u64, u64::saturating_add);
                Self {
                    conn,
                    before: conn.total_changes(),
                    bytes,
                }
            }
            #[cfg(not(feature = "counters"))]
            Self {
                _p: std::marker::PhantomData,
            }
        }
    }
    #[cfg(feature = "counters")]
    impl Drop for StatementCount<'_> {
        fn drop(&mut self) {
            let rows = self.conn.total_changes().saturating_sub(self.before);
            norn_ir::counters::add(norn_ir::counters::Counter::RowsWritten, rows);
            if rows > 0 {
                norn_ir::counters::add(norn_ir::counters::Counter::BytesWritten, self.bytes);
            }
        }
    }

    #[cfg(feature = "fault-injection")]
    fn told_apart(sql: &str, statement: &rusqlite::Statement<'_>) -> Result<(), CellError> {
        if super::statement::may_read(sql)
            && !super::statement::uses_mutating_pragma_tvf(sql)
            && super::statement::only_reads(sql) != statement.readonly()
        {
            return Err(CellError::Engine(format!(
                "a read and a write were not told apart: {sql}"
            )));
        }
        Ok(())
    }

    struct Reading<'a>(&'a Cell<Option<ReadNumber>>);

    #[derive(Debug, Clone, Copy)]
    struct ReadNumber {
        opened: u64,
        looked: Option<i64>,
    }

    impl Drop for Reading<'_> {
        fn drop(&mut self) {
            self.0.set(None);
        }
    }

    impl SqlEngine for NativeEngine {
        fn read_isolation(&self) -> ReadIsolation {
            ReadIsolation::Revisioned
        }
        fn refuse_writes(&self, refuse: bool) {
            let refuse = refuse || self.reads_beside;
            if refuse && self.prepared_writable.replace(false) {
                self.conn.flush_prepared_statement_cache();
            }
            self.refusing.store(refuse, Ordering::Relaxed);
        }
        fn checkpoint_key(&self) -> Option<crate::open_checkpoint::CheckpointKey> {
            self.checkpoint_key
        }
        fn payload_limit(&self) -> crate::PayloadLimit {
            self.payload_limit
        }
        fn reader_source(&self) -> Option<ReaderSource> {
            let path = self.shared_path.clone().filter(|_| self.write_ahead.get());
            path.map(|path| ReaderSource {
                path,
                state: Arc::clone(&self.state),
                checkpoint_key: self.checkpoint_key,
            })
        }
        fn open_reader(source: &ReaderSource) -> Result<Self, CellError> {
            let mut engine = Self::open_read_only(&source.path)?;
            engine
                .conn
                .set_prepared_statement_cache_capacity(READER_STATEMENTS);
            reader::prepare(&engine.conn)?;
            engine.state = Arc::clone(&source.state);
            engine.reads_beside = true;
            engine.refusing.store(true, Ordering::Relaxed);
            engine.checkpoint_key = source.checkpoint_key;
            let deadline = Arc::clone(&engine.deadline);
            engine
                .conn
                .progress_handler(DEADLINE_STEPS, Some(move || passed(&deadline)))?;
            Ok(engine)
        }
        fn begin_snapshot(&self, longest: Duration) -> Result<(), CellError> {
            if !self.end_snapshot() {
                return Err(super::state::snapshot_unavailable());
            }
            let _turn = self.state.opening();
            let opened = || -> Result<(u64, u64), CellError> {
                let before = self.state.opened();
                let changes = reader::begin(&self.conn, &self.state, &self.began)?;
                let (_, opened) = self.notice_since(before, changes)?;
                Ok((changes, opened))
            }();
            match opened {
                Ok(revision) => {
                    self.held.set(Some(revision));
                    *self.deadline.lock().unwrap_or_else(PoisonError::into_inner) =
                        Instant::now().checked_add(longest);
                    Ok(())
                }
                Err(error) => {
                    let _usable = self.end_snapshot();
                    Err(error)
                }
            }
        }
        fn end_snapshot(&self) -> bool {
            *self.deadline.lock().unwrap_or_else(PoisonError::into_inner) = None;
            self.held.set(None);
            reader::end(&self.conn, self.began.replace(false))
        }
        fn snapshot_expired(&self) -> bool {
            passed(&self.deadline)
        }
        fn read_snapshot<T>(
            &self,
            f: impl FnOnce() -> Result<T, CellError>,
        ) -> Result<T, CellError> {
            let _still_open = self.held_number()?;
            if !self.conn.is_autocommit() {
                return f();
            }
            let opened = self.state.opened();
            let tx = Transaction::new_unchecked(&self.conn, TransactionBehavior::Deferred)?;
            self.reading.set(Some(ReadNumber {
                opened,
                looked: None,
            }));
            let reading = Reading(&self.reading);
            let out = f();
            drop(reading);
            let ended = tx.rollback();
            let value = out?;
            ended?;
            Ok(value)
        }
        fn admitted(&self) -> Result<(), CellError> {
            if self.journal_mode.get().is_some() {
                if self.refusing.load(Ordering::Relaxed) {
                    return Err(super::write_refused());
                }
                if let Some(mode) = self.journal_mode.take() {
                    let applied: String =
                        self.conn
                            .query_row(&format!("PRAGMA journal_mode = {mode}"), [], |r| {
                                r.get(0)
                            })?;
                    self.write_ahead.set(applied.eq_ignore_ascii_case("wal"));
                }
            }
            Ok(())
        }
        fn definition_writes<T>(
            &self,
            f: impl FnOnce() -> Result<T, CellError>,
        ) -> Result<T, CellError> {
            if self.refusing.load(Ordering::Relaxed) {
                return Err(super::write_refused());
            }
            if self.definitions.swap(true, Ordering::Relaxed) {
                return Err(CellError::Engine(
                    "nested definition writes refused".to_owned(),
                ));
            }
            let _scope = DefGuard(self);
            self.next_statement();
            f()
        }
        fn read_cache_revision(&self) -> Result<Option<(u64, u64)>, CellError> {
            if let Some(held) = self.held_number()? {
                return Ok(Some(held));
            }
            if !self.conn.is_autocommit() && self.reading.get().is_none() {
                return Ok(None);
            }
            let (_, opened) = self.notice_outside_writes()?;
            Ok(Some((self.state.changes(), opened)))
        }
        fn shrink_memory(&self) {
            if self.conn.is_autocommit() && !self.refusing.load(Ordering::Relaxed) {
                let _shrunk = self.conn.execute_batch("PRAGMA shrink_memory");
            }
        }
        fn external_data_version(&self) -> Result<Option<u64>, CellError> {
            let _c = StatementCount::start(&self.conn, &[]);
            if let Some((_, opened)) = self.held_number()? {
                return Ok(Some(opened));
            }
            let (_, opened) = self.notice_outside_writes()?;
            Ok(Some(opened))
        }
        fn edited_outside(&self) -> bool {
            self.state.edited_outside()
        }
        fn outside_writes(&self) -> Result<Option<(u64, u64)>, CellError> {
            let _c = StatementCount::start(&self.conn, &[]);
            if let Some((_, opened)) = self.held_number()? {
                return Ok(Some((opened, opened)));
            }
            let (seen, opened) = self.notice_outside_writes()?;
            let seen = u64::try_from(seen)
                .map_err(|_neg| CellError::OutOfRange("SQLite cache revision"))?;
            Ok(Some((seen, opened)))
        }
        fn execute(&self, sql: &str, params: &[SqlValue]) -> Result<(), CellError> {
            let _c = StatementCount::start(&self.conn, params);
            validate_bindings(sql, params)?;
            let _u = self.begin_user_sql();
            self.write_alone(|| {
                let mut stmt = self.prepare_cached_user(sql)?;
                self.map_auth_error(stmt.execute(rusqlite::params_from_iter(params)))?;
                Ok(())
            })
        }
        fn execute_ref(&self, sql: &str, params: &[SqlValueRef<'_>]) -> Result<(), CellError> {
            let _c = StatementCount::start_ref(&self.conn, params);
            validate_bindings_ref(sql, params)?;
            let _u = self.begin_user_sql();
            self.write_alone(|| {
                let mut stmt = self.prepare_cached_user(sql)?;
                self.map_auth_error(stmt.execute(rusqlite::params_from_iter(params)))?;
                Ok(())
            })
        }
        fn query(&self, sql: &str, params: &[SqlValue]) -> Result<Vec<Vec<SqlValue>>, CellError> {
            let _c = StatementCount::start(&self.conn, params);
            validate_bindings(sql, params)?;
            let _u = self.begin_user_sql();
            let mut stmt = self.prepare_cached_user(sql)?;
            let width = stmt.column_count();
            let mut rows = self.map_auth_error(stmt.query(rusqlite::params_from_iter(params)))?;
            let mut result = Vec::new();
            while let Some(row) = self.map_auth_error(rows.next())? {
                let mut values = Vec::with_capacity(width);
                for i in 0..width {
                    let v = match row.get_ref(i)? {
                        ValueRef::Null => SqlValue::Null,
                        ValueRef::Integer(v) => SqlValue::Integer(v),
                        ValueRef::Real(v) => SqlValue::Real(v),
                        ValueRef::Text(v) => SqlValue::Text(
                            std::str::from_utf8(v)
                                .map_err(|e| CellError::Encoding(e.to_string()))?
                                .to_owned(),
                        ),
                        ValueRef::Blob(v) => SqlValue::Blob(v.to_vec()),
                    };
                    validate_value(&v)?;
                    values.push(v);
                }
                result.push(values);
            }
            Ok(result)
        }
        fn query_ref(
            &self,
            sql: &str,
            params: &[SqlValueRef<'_>],
        ) -> Result<Vec<Vec<SqlValue>>, CellError> {
            let _c = StatementCount::start_ref(&self.conn, params);
            validate_bindings_ref(sql, params)?;
            let _u = self.begin_user_sql();
            let mut stmt = self.prepare_cached_user(sql)?;
            let width = stmt.column_count();
            let mut rows = self.map_auth_error(stmt.query(rusqlite::params_from_iter(params)))?;
            let mut result = Vec::new();
            while let Some(row) = self.map_auth_error(rows.next())? {
                let mut values = Vec::with_capacity(width);
                for i in 0..width {
                    let v = match row.get_ref(i)? {
                        ValueRef::Null => SqlValue::Null,
                        ValueRef::Integer(v) => SqlValue::Integer(v),
                        ValueRef::Real(v) => SqlValue::Real(v),
                        ValueRef::Text(v) => SqlValue::Text(
                            std::str::from_utf8(v)
                                .map_err(|e| CellError::Encoding(e.to_string()))?
                                .to_owned(),
                        ),
                        ValueRef::Blob(v) => SqlValue::Blob(v.to_vec()),
                    };
                    validate_value(&v)?;
                    values.push(v);
                }
                result.push(values);
            }
            Ok(result)
        }
        fn execute_batch(&self, sql: &str) -> Result<(), CellError> {
            if self.refusing.load(Ordering::Relaxed) {
                return Err(super::write_refused());
            }
            let _c = StatementCount::start(&self.conn, &[]);
            validate_bindings(sql, &[])?;
            let _u = self.begin_user_sql();
            self.prepared_writable.set(true);
            self.rebuilt.set(true);
            self.write_alone(|| {
                if self.definitions.load(Ordering::Relaxed) {
                    return self.run_batch(sql);
                }
                Ok(self.conn.execute_batch(sql)?)
            })
        }
        fn transaction<T, X: From<CellError>>(
            &self,
            f: impl FnOnce() -> Result<T, X>,
        ) -> Result<T, X> {
            if !self.conn.is_autocommit() {
                return Err(CellError::Engine("nested transaction refused".to_owned()).into());
            }
            let tx = Transaction::new_unchecked(&self.conn, TransactionBehavior::Immediate)
                .map_err(CellError::from)?;
            let before = self.conn.total_changes();
            self.rebuilt.set(false);
            match f() {
                Ok(v) => {
                    let turn = self.changed_rows(before).then(|| self.state.publishing());
                    let ended = tx.commit();
                    if turn.is_some() {
                        self.state.raise();
                    }
                    ended.map_err(CellError::from)?;
                    Ok(v)
                }
                Err(e) if self.conn.is_autocommit() => Err(e),
                Err(e) => {
                    tx.rollback().map_err(CellError::from)?;
                    Err(e)
                }
            }
        }
    }
}

#[cfg(feature = "native")]
pub use native::{NativeEngine, WalCheckpoint};

#[cfg(feature = "fault-injection")]
mod fault;
#[cfg(all(feature = "fault-injection", feature = "native"))]
pub use fault::{CallbackEngine, CallbackStorage, CallbackStorageEmulator, Thrown};
#[cfg(feature = "fault-injection")]
pub use fault::{EngineFault, EngineFaultKind, FaultEngine, FaultSwitch};
