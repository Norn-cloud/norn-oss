use serde::{Deserialize, Serialize};

use crate::engine::{SqlEngine, SqlValue, params};
use crate::error::CellError;
use crate::system::META;

pub const STAMP_KEY: &str = "engine";
pub const STAMP_FORMAT: &str = "norn.cell.engine/1";
pub const STORAGE_VERSION: u32 = 14;
pub const UPGRADES_FROM: u32 = 14;
pub const JOINED_MARKINGS_VERSION: u32 = 15;
pub const LINK_ORDER_VERSION: u32 = 16;
pub const OPENED_REPORTS_VERSION: u32 = 17;
pub const RESULT_SOURCES_VERSION: u32 = 18;
pub const RECORD_VERSIONS: [(u32, &str); 4] = [
    (
        JOINED_MARKINGS_VERSION,
        "the commit joins installed markings to records",
    ),
    (
        LINK_ORDER_VERSION,
        "the commit adds a link before it removes the one that held its place",
    ),
    (
        OPENED_REPORTS_VERSION,
        "the commit records reports opened with their protected values",
    ),
    (
        RESULT_SOURCES_VERSION,
        "the commit names what an action's result came from",
    ),
];
pub const WRITER: &str = match option_env!("NORN_RELEASE") {
    Some(r) => r,
    None => "dev",
};
pub const THIS_ENGINE: EngineVersion = EngineVersion {
    storage: STORAGE_VERSION,
    reads_through: newest_version(STORAGE_VERSION, &RECORD_VERSIONS),
    upgrades_from: UPGRADES_FROM,
};

const fn newest_version(storage: u32, records: &[(u32, &str)]) -> u32 {
    let (mut newest, mut below, mut rest) = (storage, 0_u32, records);
    while let [(version, _), later @ ..] = rest {
        assert!(
            below == 0 || *version == below.saturating_add(1),
            "record versions must follow each other without a gap"
        );
        assert!(
            *version != storage,
            "a record version must differ from the storage version"
        );
        newest = crate::marking_evidence::raised_version(newest, *version);
        (below, rest) = (*version, later);
    }
    newest
}

pub(crate) fn record_version(needs: &[(bool, u32)]) -> u32 {
    needs
        .iter()
        .filter(|(needed, _)| *needed)
        .fold(STORAGE_VERSION, |held, (_, version)| {
            crate::marking_evidence::raised_version(held, *version)
        })
}

macro_rules! release_types { ($($item:item)*) => {$($item)*}; }

release_types! {
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct EngineVersion { pub storage: u32, pub reads_through: u32, pub upgrades_from: u32 }
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    pub struct EngineStamp { pub format: String, pub storage: u32, pub writer: String }
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub enum StoredVersion { Fresh, Unstamped, Stamped(String) }
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Admission { Fresh, Current, Upgrade { from: u32 } }
}

impl EngineStamp {
    #[must_use]
    pub fn of(storage: u32) -> Self {
        Self {
            format: STAMP_FORMAT.to_owned(),
            storage,
            writer: WRITER.to_owned(),
        }
    }
}

fn unknown(found: &str) -> CellError {
    CellError::EngineUnknownVersion {
        found: found.chars().take(128).collect(),
    }
}

fn order(cell: u32, writer: String, engine: EngineVersion) -> Result<Admission, CellError> {
    if cell > engine.reads_through {
        return Err(CellError::EngineDowngrade {
            cell,
            writer,
            engine: engine.reads_through,
        });
    }
    if cell < engine.upgrades_from {
        return Err(CellError::EngineUpgradeUnsupported {
            cell,
            engine: engine.storage,
            reason: format!(
                "requires storage version {}..={}",
                engine.upgrades_from, engine.reads_through
            ),
        });
    }
    Ok(if cell >= engine.storage {
        Admission::Current
    } else {
        Admission::Upgrade { from: cell }
    })
}

pub fn admit(stored: &StoredVersion, engine: EngineVersion) -> Result<Admission, CellError> {
    let (cell, writer) = match stored {
        StoredVersion::Fresh => return Ok(Admission::Fresh),
        StoredVersion::Unstamped => (1, "a release before the engine stamp".to_owned()),
        StoredVersion::Stamped(text) => {
            let s: EngineStamp = serde_json::from_str(text).map_err(|_err| unknown(text))?;
            if s.format != STAMP_FORMAT || s.storage == 0 {
                return Err(unknown(text));
            }
            (s.storage, s.writer)
        }
    };
    order(cell, writer, engine)
}

pub fn admit_export(storage: Option<u32>, engine: EngineVersion) -> Result<Admission, CellError> {
    match storage {
        None => order(
            1,
            "a release before export storage versions".to_owned(),
            engine,
        ),
        Some(0) => Err(unknown("export storageVersion 0")),
        Some(v) => order(v, "the exporting engine".to_owned(), engine),
    }
}

pub fn stored_version<E: SqlEngine>(engine: &E) -> Result<StoredVersion, CellError> {
    if engine
        .query_optional(
            "SELECT 1 FROM sqlite_master WHERE type='table' AND name=?1",
            params![META],
            |r| r.get::<i64>(0),
        )?
        .is_none()
    {
        return Ok(StoredVersion::Fresh);
    }
    let meta = |k: &str| {
        engine.query_optional(
            &format!("SELECT \"value\" FROM \"{META}\" WHERE \"key\"=?1"),
            params![k],
            |r| r.get_ref(0).cloned(),
        )
    };
    let text = |v: SqlValue| match v {
        SqlValue::Text(s) => Ok(s),
        SqlValue::Null | SqlValue::Integer(_) | SqlValue::Real(_) | SqlValue::Blob(_) => {
            Err(unknown("a stamp that is not text"))
        }
    };
    match (meta("format")?, meta(STAMP_KEY)?) {
        (None, None) => Ok(StoredVersion::Fresh),
        (Some(_), None) => Ok(StoredVersion::Unstamped),
        (Some(_), Some(s)) => Ok(StoredVersion::Stamped(text(s)?)),
        (None, Some(s)) => Err(unknown(&text(s)?)),
    }
}

pub fn admission<E: SqlEngine>(engine: &E) -> Result<Admission, CellError> {
    admit(&stored_version(engine)?, THIS_ENGINE)
}

pub(crate) fn require_current<E: SqlEngine>(engine: &E) -> Result<(), CellError> {
    match admission(engine)? {
        Admission::Current => Ok(()),
        Admission::Upgrade { from } => Err(CellError::EngineUpgradeUnsupported {
            cell: from,
            engine: STORAGE_VERSION,
            reason: "a copy is never migrated; open the cell first".to_owned(),
        }),
        Admission::Fresh => Err(CellError::Engine("the copy holds no cell store".to_owned())),
    }
}

pub(crate) fn upgrade<E: SqlEngine>(engine: &E) -> Result<(), CellError> {
    match admission(engine)? {
        Admission::Fresh | Admission::Current => Ok(()),
        Admission::Upgrade { from } => Err(CellError::EngineUpgradeUnsupported {
            cell: from,
            engine: STORAGE_VERSION,
            reason: format!("pre-launch storage version {from} is not upgraded in place"),
        }),
    }
}

pub(crate) fn stamp_fresh<E: SqlEngine>(engine: &E) -> Result<(), CellError> {
    engine.execute(
        &format!("INSERT OR REPLACE INTO \"{META}\" (\"key\",\"value\") VALUES (?1,?2)"),
        params![
            STAMP_KEY,
            serde_json::to_string(&EngineStamp::of(STORAGE_VERSION))?
        ],
    )
}

pub(crate) fn raise_stamp<E: SqlEngine>(engine: &E, needed: u32) -> Result<(), CellError> {
    let held = match stored_version(engine)? {
        StoredVersion::Stamped(text) => serde_json::from_str::<EngineStamp>(&text)?.storage,
        StoredVersion::Fresh | StoredVersion::Unstamped => STORAGE_VERSION,
    };
    let storage = crate::marking_evidence::raised_version(held, needed);
    engine.execute(
        &format!("UPDATE \"{META}\" SET \"value\" = ?2 WHERE \"key\" = ?1"),
        params![STAMP_KEY, serde_json::to_string(&EngineStamp::of(storage))?],
    )
}
