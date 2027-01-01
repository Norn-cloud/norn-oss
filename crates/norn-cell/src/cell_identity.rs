use crate as norn_cell;
use crate::engine::{SqlEngine, params};
use crate::system::META;
use crate::{CellError, HostStore};
use norn_cell::federation;
pub use norn_ir::cell_id::CellId;
pub use norn_kernel::cell_commitment::{CellOwnership, OwnershipGeneration};

pub(crate) const KEY: &str = "cell_id";
pub(crate) const FORMAT_KEY: &str = "cell_identity_format";
pub const FORMAT: &str = "norn.cell.identity/v1";

pub(crate) fn from_bindings(
    bindings: &std::collections::BTreeMap<String, String>,
) -> Result<Option<CellId>, CellError> {
    parse_binding(
        bindings.get(FORMAT_KEY).map(String::as_str),
        bindings.get(KEY).map(String::as_str),
    )
}

fn parse_binding(format: Option<&str>, value: Option<&str>) -> Result<Option<CellId>, CellError> {
    let Some(format) = format else {
        return Ok(None);
    };
    if format != FORMAT {
        return Err(CellError::BindingMismatch {
            key: FORMAT_KEY.to_owned(),
            expected: FORMAT.to_owned(),
            found: format.to_owned(),
        });
    }
    let val = value
        .ok_or_else(|| CellError::Encoding("versioned cell binding has no identity".to_owned()))?;
    CellId::try_from(val.to_owned())
        .map(Some)
        .map_err(|r| CellError::Encoding(r.to_owned()))
}

pub(crate) fn read(engine: &impl SqlEngine) -> Result<Option<CellId>, CellError> {
    let meta = |k: &str| {
        engine.query_optional(
            &format!("SELECT value FROM \"{META}\" WHERE key=?1"),
            params![k],
            |r| r.get::<String>(0),
        )
    };
    parse_binding(
        meta("binding:cell_identity_format")?.as_deref(),
        meta("binding:cell_id")?.as_deref(),
    )
}

pub(crate) fn check_export_record_identity(
    record: &crate::export::ExportRecord,
    current: Option<&CellId>,
) -> Result<(), CellError> {
    let retained = from_bindings(&record.bindings)?;
    if retained.as_ref() != current {
        return Err(CellError::BindingMismatch {
            key: KEY.to_owned(),
            expected: current.map_or_else(String::new, |id| id.as_str().to_owned()),
            found: retained.map_or_else(String::new, String::from),
        });
    }
    federation::verify_export_record(record, current)
}

pub(crate) fn verify_records_after(
    engine: &impl SqlEngine,
    after_commit: u64,
) -> Result<(), CellError> {
    let current = read(engine)?;
    let mut ahead = crate::export_journal::HistoryAhead::many();
    let mut cursor = crate::read::to_i64(after_commit, "commit sequence")?;
    let last = crate::export_journal::last_read_together(
        ("_norn_export_journal", "commit_seq"),
        &["hash", "record"],
        (r#""commit_seq" > ?1"#, "64"),
    );
    let page = format!(
        r#"SELECT "commit_seq", "hash", "record" FROM "_norn_export_journal" WHERE "commit_seq" > ?1 AND "commit_seq" <= {last} ORDER BY "commit_seq""#
    );
    loop {
        let rows = engine.query_ref(&page, crate::engine::params_ref![cursor])?;
        if rows.is_empty() {
            break;
        }
        for values in rows {
            let row = crate::engine::SqlRow(values);
            let seq_i64: i64 = row.get(0)?;
            let seq = crate::read::to_u64(seq_i64, "commit sequence")?;
            let stored_hash: String = row.get(1)?;
            let raw_record = row.get_ref(2)?;
            let record = crate::export_journal::decode_stored_record(
                engine,
                seq,
                &stored_hash,
                raw_record,
                &mut ahead,
            )?;
            check_export_record_identity(&record, current.as_ref())?;
            cursor = seq_i64;
        }
    }
    Ok(())
}

pub(crate) fn verify_all_records(engine: &impl SqlEngine) -> Result<(), CellError> {
    verify_records_after(engine, 0)
}

pub(crate) fn generate(engine: &impl SqlEngine) -> Result<CellId, CellError> {
    let value: String = engine
        .query_optional("SELECT lower(hex(randomblob(16)))", params![], |r| r.get(0))?
        .ok_or_else(|| CellError::Engine("cell identity source returned no value".to_owned()))?;
    CellId::try_from(value).map_err(|r| CellError::Encoding(r.to_owned()))
}

impl<E: SqlEngine> HostStore<E> {
    pub fn from_engine_bound(
        engine: E,
        model: crate::Model,
        expected: &CellId,
    ) -> Result<Self, CellError> {
        Self::open_admitted(engine, model, &mut |_| Ok(expected.clone()), Some(expected))
    }

    pub fn cell_id(&self) -> Result<Option<CellId>, CellError> {
        self.read().check_live()?;
        read(&self.conn)
    }

    pub fn ledger_head(&self) -> Result<Option<(u64, String)>, CellError> {
        self.read().check_live()?;
        crate::export_journal::head_hash(&self.conn)
    }

    pub fn require_cell_id(&self, expected: &CellId) -> Result<(), CellError> {
        let found = self.cell_id()?;
        if found.as_ref() == Some(expected) {
            Ok(())
        } else {
            Err(CellError::BindingMismatch {
                key: KEY.to_owned(),
                expected: expected.as_str().to_owned(),
                found: found.map_or_else(String::new, String::from),
            })
        }
    }
}

#[cfg(feature = "native")]
impl HostStore<crate::engine::NativeEngine> {
    pub fn open_bound(
        path: &std::path::Path,
        model: crate::Model,
        options: crate::StoreOptions,
        expected: &CellId,
    ) -> Result<Self, CellError> {
        Self::from_engine_bound(
            crate::engine::NativeEngine::open(path, options)?,
            model,
            expected,
        )
    }
}
