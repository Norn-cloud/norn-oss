use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::action_sight::puts;
use crate::codec::canonical_json;
use crate::engine::SqlEngine;
use crate::error::CellError;
use crate::export::ExportRecord;
use crate::store::{has_table, meta_get, meta_insert};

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
    #[serde(skip)]
    unread_at: Option<u64>,
}

impl StoredSights {
    pub(crate) fn missing(gap: SightGap) -> Self {
        Self {
            gaps: vec![gap],
            rows: Vec::new(),
            unread_at: None,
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
            unread_at: self.unread_at.filter(|at| *at <= cut),
        }
    }

    pub(crate) const fn unread_at(&self) -> Option<u64> {
        self.unread_at
    }

    pub(crate) fn by_commit(&self) -> BTreeMap<u64, (String, String)> {
        self.rows
            .iter()
            .map(|row| (row.commit_seq, (row.call.clone(), row.body.clone())))
            .collect()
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
    let (mut rows, mut unread_at) = (Vec::new(), None);
    let last = through.min(crate::commit_log::newest_commit(conn)?);
    for commit_seq in 1..=last {
        let Ok(Some(sight)) = crate::commit_log::sight_at(conn, commit_seq) else {
            unread_at = Some(commit_seq);
            break;
        };
        if let Some((call, body)) = sight.into_texts()? {
            rows.push(StoredSight {
                commit_seq,
                call,
                body,
            });
        }
    }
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
        unread_at,
    })
}

pub(crate) fn keep_gaps<E: SqlEngine>(
    conn: &E,
    sights: &StoredSights,
    records: &[ExportRecord],
    restoring: &mut Option<u64>,
) -> Result<(), CellError> {
    for row in &sights.rows {
        *restoring = Some(row.commit_seq);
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
    }
    *restoring = None;
    if !sights.gaps.is_empty() {
        meta_insert(conn, GAPS_SLOT, &canonical_json(&sights.gaps)?)?;
    }
    Ok(())
}
