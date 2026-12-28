use serde::{Deserialize, Serialize};

use crate::action_sight::{INSERT, puts};
use crate::codec::canonical_json;
use crate::engine::{SqlEngine, SqlRow, params};
use crate::error::CellError;
use crate::export::ExportRecord;
use crate::read::{to_i64, to_u64};
use crate::store::{has_table, meta_get, meta_insert};

const TABLE: &str = "_norn_action_sight";
const GAPS_SLOT: &str = "restore:action_sight_gaps";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SightGap {
    pub from_commit: u64,
    pub through_commit: u64,
    pub head_hash: String,
    pub restored_at: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct StoredSight {
    commit_seq: u64,
    call: String,
    body: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StoredSights {
    gaps: Vec<SightGap>,
    rows: Vec<StoredSight>,
}

impl StoredSights {
    pub(crate) fn missing(gap: SightGap) -> Self {
        Self {
            gaps: vec![gap],
            rows: Vec::new(),
        }
    }

    pub(crate) fn through(self, cut: u64) -> Self {
        Self {
            gaps: self
                .gaps
                .into_iter()
                .filter_map(|gap| {
                    crate::companion_core::within(gap.from_commit, gap.through_commit, cut).map(
                        |end| SightGap {
                            through_commit: end,
                            ..gap
                        },
                    )
                })
                .collect(),
            rows: self
                .rows
                .into_iter()
                .filter(|row| row.commit_seq <= cut)
                .collect(),
        }
    }

    pub(crate) fn into_gaps(self) -> Vec<SightGap> {
        self.gaps
    }
}

pub(crate) fn read_gaps<E: SqlEngine>(conn: &E) -> Result<Vec<SightGap>, CellError> {
    if !has_table(conn, crate::system::META)? {
        return Ok(Vec::new());
    }
    meta_get(conn, GAPS_SLOT)?.map_or_else(
        || Ok(Vec::new()),
        |kept| {
            serde_json::from_str(&kept)
                .map_err(|error| CellError::Encoding(format!("recorded sight gaps: {error}")))
        },
    )
}

pub(crate) fn read_sights<E: SqlEngine>(conn: &E, through: u64) -> Result<StoredSights, CellError> {
    let rows = if has_table(conn, TABLE)? {
        conn.query(
            r#"SELECT "commit_seq","call","body" FROM "_norn_action_sight" WHERE "commit_seq" <= ?1 ORDER BY "commit_seq""#,
            params![to_i64(through, "sight cut")?],
        )?
        .into_iter()
        .map(|values| {
            let row = SqlRow(values);
            Ok(StoredSight {
                commit_seq: to_u64(row.get(0)?, "sight commit")?,
                call: row.get(1)?,
                body: row.get(2)?,
            })
        })
        .collect::<Result<_, CellError>>()?
    } else {
        Vec::new()
    };
    Ok(StoredSights {
        gaps: read_gaps(conn)?
            .into_iter()
            .filter_map(|gap| {
                crate::companion_core::within(gap.from_commit, gap.through_commit, through).map(
                    |end| SightGap {
                        through_commit: end,
                        ..gap
                    },
                )
            })
            .collect(),
        rows,
    })
}

pub(crate) fn restore_sights<E: SqlEngine>(
    conn: &E,
    sights: &StoredSights,
    records: &[ExportRecord],
) -> Result<(), CellError> {
    for row in &sights.rows {
        let written = row
            .commit_seq
            .checked_sub(1)
            .and_then(|index| usize::try_from(index).ok())
            .and_then(|index| records.get(index))
            .map_or_default(|record| puts(&record.batch));
        if !crate::sight_core::writes_call(&written, norn_kernel::ACTION_CALL_TYPE, &row.call) {
            return Err(CellError::HistoricalValueUnproven(format!(
                "no action call at commit {} matches its sight",
                row.commit_seq
            )));
        }
        conn.execute(
            INSERT,
            params![to_i64(row.commit_seq, "sight commit")?, row.call, row.body],
        )?;
    }
    if !sights.gaps.is_empty() {
        meta_insert(conn, GAPS_SLOT, &canonical_json(&sights.gaps)?)?;
    }
    Ok(())
}
