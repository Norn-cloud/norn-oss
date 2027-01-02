use norn_kernel::limits::{
    AdmittedEngineRelease, ENGINE_STAMP_FORMAT, EngineReleaseWindow, ReleaseAdmissionKind,
    ReleaseCompatibilityError, StoredReleaseStamp,
};
use serde::{Deserialize, Serialize};

use crate::engine::{SqlEngine, SqlValue, params};
use crate::error::CellError;
use crate::store::{HostStore, has_table};
use crate::system::META;

pub const STAMP_KEY: &str = "engine";
pub const STAMP_FORMAT: &str = ENGINE_STAMP_FORMAT;
pub const STORAGE_VERSION: u32 = 14;
pub const LAYOUT_VERSION: u32 = 22;
pub(crate) const FIRST_LAYOUT_VERSION: u32 = 21;
pub(crate) const CONVERTING: &str = "converting";
pub(crate) const OLD_HISTORY: &str = "_norn_fact_values";
pub const JOINED_MARKINGS_VERSION: u32 = 15;
pub const LINK_ORDER_VERSION: u32 = 16;
pub const OPENED_REPORTS_VERSION: u32 = 17;
pub const RESULT_SOURCES_VERSION: u32 = 18;
pub const MEMBERSHIP_VERSION: u32 = 19;
pub const KEPT_VALUES_VERSION: u32 = 20;
pub const EXTERNAL_WORK_VERSION: u32 = 23;
pub const RECORD_VERSIONS: [(u32, &str); 7] = [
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
    (
        MEMBERSHIP_VERSION,
        "the commit installs who has active access to the company",
    ),
    (
        KEPT_VALUES_VERSION,
        "the commit keeps saved values that today's definitions would not accept",
    ),
    (
        EXTERNAL_WORK_VERSION,
        "the commit queues, claims, reports or settles work for an external service",
    ),
];
pub const WRITER: &str = match option_env!("NORN_RELEASE") {
    Some(r) => r,
    None => "dev",
};
pub const THIS_ENGINE: EngineVersion = EngineVersion {
    storage: LAYOUT_VERSION,
    reads_through: newest_version(LAYOUT_VERSION, &RECORD_VERSIONS),
    upgrades_from: LAYOUT_VERSION,
};
pub const EXPORTS: EngineVersion = EngineVersion {
    storage: STORAGE_VERSION,
    reads_through: newest_version(STORAGE_VERSION, &RECORD_VERSIONS),
    upgrades_from: STORAGE_VERSION,
};

const _: () = assert!(
    0 < THIS_ENGINE.upgrades_from
        && THIS_ENGINE.upgrades_from <= THIS_ENGINE.storage
        && THIS_ENGINE.storage <= THIS_ENGINE.reads_through,
    "engine release window must satisfy 0 < upgrades_from <= storage <= reads_through"
);

const fn newest_version(storage: u32, records: &[(u32, &str)]) -> u32 {
    let (mut newest, mut below, mut rest) = (storage, 0_u32, records);
    while let [(version, _), later @ ..] = rest {
        assert!(
            below == 0
                || *version == below.saturating_add(1)
                || (below.saturating_add(1) == FIRST_LAYOUT_VERSION
                    && *version == LAYOUT_VERSION.saturating_add(1)),
            "record versions must follow each other, with a gap only at the layout versions"
        );
        assert!(
            *version != storage && (*version < FIRST_LAYOUT_VERSION || *version > LAYOUT_VERSION),
            "a record version must differ from the storage and the layout versions"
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

const fn to_window(engine: EngineVersion) -> EngineReleaseWindow {
    EngineReleaseWindow {
        storage: engine.storage,
        reads_through: engine.reads_through,
        upgrades_from: engine.upgrades_from,
    }
}

const fn from_admission(admitted: AdmittedEngineRelease) -> Admission {
    match admitted.admission() {
        ReleaseAdmissionKind::Fresh => Admission::Fresh,
        ReleaseAdmissionKind::Current => Admission::Current,
        ReleaseAdmissionKind::Upgrade { from } => Admission::Upgrade { from },
    }
}

fn map_rejection(
    err: ReleaseCompatibilityError,
    writer: String,
    found: &str,
    engine: EngineVersion,
) -> CellError {
    match err {
        ReleaseCompatibilityError::InvalidEngineWindow
        | ReleaseCompatibilityError::UnknownVersion => unknown(found),
        ReleaseCompatibilityError::Downgrade {
            cell,
            reads_through,
        } => CellError::EngineDowngrade {
            cell,
            writer,
            engine: reads_through,
        },
        ReleaseCompatibilityError::UpgradeUnsupported {
            cell,
            engine_storage,
        } => CellError::EngineUpgradeUnsupported {
            cell,
            engine: engine_storage,
            reason: if cell >= STORAGE_VERSION && engine_storage == LAYOUT_VERSION {
                "close everything that uses the file and run `norn cell convert` on it".to_owned()
            } else {
                format!(
                    "requires storage version {}..={}",
                    engine.upgrades_from, engine.reads_through
                )
            },
        },
    }
}

fn order(cell: u32, writer: String, engine: EngineVersion) -> Result<Admission, CellError> {
    let admitted = AdmittedEngineRelease::order(cell, to_window(engine))
        .map_err(|err| map_rejection(err, writer, &format!("storageVersion {cell}"), engine))?;
    Ok(from_admission(admitted))
}

pub fn admit(stored: &StoredVersion, engine: EngineVersion) -> Result<Admission, CellError> {
    let (stamp, writer, found) = match stored {
        StoredVersion::Fresh => (StoredReleaseStamp::Fresh, String::new(), ""),
        StoredVersion::Unstamped => (
            StoredReleaseStamp::Unstamped,
            "a release before the engine stamp".to_owned(),
            "unstamped cell",
        ),
        StoredVersion::Stamped(text) => {
            let s: EngineStamp = serde_json::from_str(text).map_err(|_err| unknown(text))?;
            let admitted = AdmittedEngineRelease::admit(
                StoredReleaseStamp::Stamped {
                    format: &s.format,
                    storage: s.storage,
                },
                to_window(engine),
            )
            .map_err(|err| map_rejection(err, s.writer, text, engine))?;
            return Ok(from_admission(admitted));
        }
    };
    let admitted = AdmittedEngineRelease::admit(stamp, to_window(engine))
        .map_err(|err| map_rejection(err, writer, found, engine))?;
    Ok(from_admission(admitted))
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
    let without_stamp = || {
        HostStore::<E>::engine_is_fresh(engine).map(|fresh| {
            if fresh {
                StoredVersion::Fresh
            } else {
                StoredVersion::Unstamped
            }
        })
    };
    if !has_table(engine, META)? {
        return without_stamp();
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
        (None, None) => without_stamp(),
        (Some(_), None) => Ok(StoredVersion::Unstamped),
        (Some(_), Some(s)) => {
            let stamp = text(s)?;
            let converted = serde_json::from_str::<EngineStamp>(&stamp)
                .is_ok_and(|stamp| stamp.storage >= LAYOUT_VERSION);
            let marked = meta(CONVERTING)?;
            if marked.is_some() || (converted && has_table(engine, OLD_HISTORY)?) {
                let before = marked.map(text).transpose()?;
                let before = before.and_then(|stamp| serde_json::from_str(&stamp).ok());
                return Err(CellError::EngineUpgradeUnsupported {
                    cell: before.map_or(STORAGE_VERSION, |stamp: EngineStamp| stamp.storage),
                    engine: LAYOUT_VERSION,
                    reason: "its conversion was stopped; run `norn cell convert` on the file again"
                        .to_owned(),
                });
            }
            Ok(StoredVersion::Stamped(stamp))
        }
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
            engine: LAYOUT_VERSION,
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
            engine: LAYOUT_VERSION,
            reason: format!("storage version {from} is not upgraded in place"),
        }),
    }
}

pub(crate) fn stamp_fresh<E: SqlEngine>(engine: &E) -> Result<(), CellError> {
    engine.execute(
        &format!("INSERT OR REPLACE INTO \"{META}\" (\"key\",\"value\") VALUES (?1,?2)"),
        params![
            STAMP_KEY,
            serde_json::to_string(&EngineStamp::of(LAYOUT_VERSION))?
        ],
    )
}

pub(crate) fn raise_stamp<E: SqlEngine>(engine: &E, needed: u32) -> Result<(), CellError> {
    let held = match stored_version(engine)? {
        StoredVersion::Stamped(text) => serde_json::from_str::<EngineStamp>(&text)?.storage,
        StoredVersion::Fresh | StoredVersion::Unstamped => LAYOUT_VERSION,
    };
    let storage = crate::marking_evidence::raised_version(held, needed);
    engine.execute(
        &format!("UPDATE \"{META}\" SET \"value\" = ?2 WHERE \"key\" = ?1"),
        params![STAMP_KEY, serde_json::to_string(&EngineStamp::of(storage))?],
    )
}

#[cfg(test)]
mod tests {
    use super::{
        Admission, EngineStamp, EngineVersion, STAMP_FORMAT, StoredVersion, admit, admit_export,
    };
    use crate::error::CellError;
    use crate::hegel_support::{assert_hegel, draw};

    #[test]
    fn engine_release_admit_and_export_delegate_to_verified_kernel_gate() {
        assert_hegel(128, |tc| {
            let upgrades_from = draw(&tc, 1_u32..=20_u32);
            let storage = upgrades_from.saturating_add(draw(&tc, 0_u32..=10_u32));
            let reads_through = storage.saturating_add(draw(&tc, 0_u32..=10_u32));
            let engine = EngineVersion {
                storage,
                reads_through,
                upgrades_from,
            };
            let cell = draw(&tc, 0_u32..=45_u32);

            let stamp_json = serde_json::to_string(&EngineStamp {
                format: STAMP_FORMAT.to_owned(),
                storage: cell,
                writer: "test-writer".to_owned(),
            })
            .expect("serialize stamp");
            let admitted = admit(&StoredVersion::Stamped(stamp_json), engine);
            let exported = admit_export(Some(cell), engine);

            if cell == 0 {
                assert!(
                    matches!(admitted, Err(CellError::EngineUnknownVersion { .. })),
                    "zero storage stamp must be refused"
                );
                assert!(
                    matches!(exported, Err(CellError::EngineUnknownVersion { .. })),
                    "zero export storage must be refused"
                );
            } else if cell > reads_through {
                assert!(
                    matches!(
                        admitted,
                        Err(CellError::EngineDowngrade {
                            cell: got_cell,
                            engine: got_engine,
                            ..
                        }) if got_cell == cell && got_engine == reads_through
                    ),
                    "store open must refuse engine downgrade"
                );
                assert!(
                    matches!(
                        exported,
                        Err(CellError::EngineDowngrade {
                            cell: got_cell,
                            engine: got_engine,
                            ..
                        }) if got_cell == cell && got_engine == reads_through
                    ),
                    "export admit must refuse engine downgrade"
                );
            } else if cell < upgrades_from {
                assert!(
                    matches!(
                        admitted,
                        Err(CellError::EngineUpgradeUnsupported {
                            cell: got_cell,
                            engine: got_engine,
                            ..
                        }) if got_cell == cell && got_engine == storage
                    ),
                    "store open must refuse unsupported upgrade"
                );
                assert!(
                    matches!(
                        exported,
                        Err(CellError::EngineUpgradeUnsupported {
                            cell: got_cell,
                            engine: got_engine,
                            ..
                        }) if got_cell == cell && got_engine == storage
                    ),
                    "export admit must refuse unsupported upgrade"
                );
            } else if cell >= storage {
                assert_eq!(admitted.expect("current stamp admits"), Admission::Current);
                assert_eq!(exported.expect("current export admits"), Admission::Current);
            } else {
                assert_eq!(
                    admitted.expect("supported upgrade admits"),
                    Admission::Upgrade { from: cell }
                );
                assert_eq!(
                    exported.expect("supported export upgrade admits"),
                    Admission::Upgrade { from: cell }
                );
            }

            let bad_format = serde_json::to_string(&EngineStamp {
                format: "norn.cell.engine/0".to_owned(),
                storage,
                writer: "test-writer".to_owned(),
            })
            .expect("serialize bad format stamp");
            assert!(
                matches!(
                    admit(&StoredVersion::Stamped(bad_format), engine),
                    Err(CellError::EngineUnknownVersion { .. })
                ),
                "store open must refuse unknown stamp format"
            );
            assert_eq!(
                admit(&StoredVersion::Fresh, engine).expect("fresh store admits"),
                Admission::Fresh
            );
            let newer = reads_through.saturating_add(1);
            assert!(
                matches!(
                    admit_export(Some(newer), engine),
                    Err(CellError::EngineDowngrade {
                        cell: got_cell,
                        engine: got_engine,
                        ..
                    }) if got_cell == newer && got_engine == reads_through
                ),
                "export admit must refuse engine downgrade"
            );
        });
    }

    #[test]
    fn engine_release_missing_version_and_stamp_format_parity() {
        assert_eq!(STAMP_FORMAT, "norn.cell.engine/1");
        assert_hegel(64, |tc| {
            let upgrades_from = draw(&tc, 1_u32..=20_u32);
            let storage = upgrades_from.saturating_add(draw(&tc, 0_u32..=10_u32));
            let reads_through = storage.saturating_add(draw(&tc, 0_u32..=10_u32));
            let engine = EngineVersion {
                storage,
                reads_through,
                upgrades_from,
            };

            let unstamped = admit(&StoredVersion::Unstamped, engine);
            let missing_export = admit_export(None, engine);
            if upgrades_from > 1 {
                assert!(
                    matches!(
                        unstamped,
                        Err(CellError::EngineUpgradeUnsupported {
                            cell: 1,
                            engine: got_engine,
                            ..
                        }) if got_engine == storage
                    ),
                    "unstamped store must be refused when upgrades_from > 1"
                );
                assert!(
                    matches!(
                        missing_export,
                        Err(CellError::EngineUpgradeUnsupported {
                            cell: 1,
                            engine: got_engine,
                            ..
                        }) if got_engine == storage
                    ),
                    "export without storageVersion must be refused when upgrades_from > 1"
                );
            } else if storage == 1 {
                assert_eq!(
                    unstamped.expect("unstamped v1 store admits as current"),
                    Admission::Current
                );
                assert_eq!(
                    missing_export.expect("v1 export without version admits as current"),
                    Admission::Current
                );
            } else {
                assert_eq!(
                    unstamped.expect("unstamped store admits as upgrade from v1"),
                    Admission::Upgrade { from: 1 }
                );
                assert_eq!(
                    missing_export.expect("export without version admits as upgrade from v1"),
                    Admission::Upgrade { from: 1 }
                );
            }
        });
    }
}
