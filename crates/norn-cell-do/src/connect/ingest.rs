//! Verified byte-upload intake into an already-admitted pinned typed mapping
//! (`POST /v1/uploads/{id}:ingest`) and deterministic recorded observation
//! replay (`POST /v1/observations:load`).

use norn_api::host::DevHost;
use norn_api::refusal::Refusal;
use norn_api::sources::{CELL_INSTANCE, REPORT_MAPPING, REPORT_SOURCE};
pub use norn_api::uploads::PinnedIngestRequest;
use norn_api::uploads::{PinnedUploadContext, ingest_pinned_upload, summarize_ingest_outcomes};
use norn_cell::engine::SqlEngine;
use serde_json::{Value, json};

use super::held::Upload;
use super::{json_response, refused};
use crate::server::Response;

/// What one load may carry (INGEST-BATCH-1): its rows, and, on a host that
/// runs a load inside one bounded call, a work budget charged for every row
/// captured and every commit the cell actually attempts. A load that reaches
/// the budget stops at a page boundary and answers `next`, the row the
/// caller resumes from.
pub(super) struct LoadBound {
    /// The most rows one load carries.
    pub(super) rows: usize,
    /// The work one load may take; `None` when the host releases the cell
    /// between commits and serves reads in between (INGEST-YIELD-1), so a
    /// load's length never holds a read.
    pub(super) budget: Option<norn_api::host::WorkBudget>,
}

/// A hosted cell runs a load inside one cell call: a commit costs about
/// 0.8 s and a row about 0.1 s there, so a load stops at the work of 100
/// rows and 8 commits (about 16 s), however the cell splits its pages.
pub(super) const HOSTED_LOAD: LoadBound = LoadBound {
    rows: 100,
    budget: Some(norn_api::host::WorkBudget {
        row_ms: 100,
        commit_ms: 800,
        total_ms: 100 * 100 + 8 * 800,
    }),
};

/// The dev host commits a page at a time and serves waiting reads between
/// commits, so one load carries up to one OBS-PAGE-1 page bound of rows.
pub(super) const DEV_LOAD: LoadBound = LoadBound {
    rows: norn_cell::mapping_page::MAX_PAGE_RECORDS,
    budget: None,
};

/// `POST /v1/observations:load`: rows of a recorded export, captured and
/// mapped through the cell's admitted mappings exactly as a source sync's
/// rows are (OBS-PAGE-1). Scoped to deterministic fixture replay.
pub(super) fn load_observations<E: SqlEngine>(
    host: &DevHost<E>,
    body: &str,
    bound: &LoadBound,
) -> Response {
    let answer = |refusal: &Refusal| crate::incident::respond(refusal.clone());
    let recorded = match serde_json::from_str::<Value>(body)
        .map_err(|error| error.to_string())
        .and_then(|document| crate::recorded::Recorded::parse(&document))
    {
        Ok(recorded) => recorded,
        Err(error) => return answer(&Refusal::invalid(error)),
    };
    if recorded.rows.is_empty() {
        return answer(&Refusal::invalid("a load carries at least one row"));
    }
    if recorded.source == REPORT_SOURCE
        || recorded.mapping == REPORT_MAPPING
        || recorded.instance == CELL_INSTANCE
    {
        return refused(
            403,
            norn_api::refusal::codes::AUTHZ_DENIED,
            "the cell's own records are written by the cell, never loaded",
        );
    }
    match host.installed_artifact(&recorded.mapping) {
        Ok(Some(_)) => {}
        Ok(None) => {
            return answer(&Refusal::invalid(format!(
                "the mapping {} is not admitted in this cell",
                recorded.mapping
            )));
        }
        Err(refusal) => return answer(&refusal),
    }
    let rows = match recorded.observations() {
        Ok(rows) => rows,
        Err(error) => return answer(&Refusal::invalid(error)),
    };
    if rows.len() > bound.rows {
        return refused(
            413,
            "observations.too_large",
            &format!(
                "a load carries at most {} rows (this one: {}); send it in smaller slices",
                bound.rows,
                rows.len()
            ),
        );
    }
    let report = match host.ingest_within(&rows, bound.budget) {
        Ok(report) => report,
        Err(refusal) => return answer(&refusal),
    };
    let summary = summarize_ingest_outcomes(&report.outcomes, &rows);
    json_response(
        200,
        &json!({
            "source": recorded.source, "mapping": recorded.mapping, "rows": report.outcomes.len(),
            "landed": summary.landed, "alreadyLanded": summary.already,
            "quarantined": summary.quarantined, "quarantineReasons": summary.reasons,
            "quarantine": summary.explained, "pages": report.pages, "commits": report.commits,
            "next": report.next,
        }),
    )
}

#[allow(
    clippy::too_many_arguments,
    reason = "one verified upload-ingest continuation's whole context"
)]
pub(super) fn ingest_verified<E: SqlEngine>(
    host: &DevHost<E>,
    upload_id: &str,
    upload: &Upload,
    request: &PinnedIngestRequest,
    actor: &str,
    body: &[u8],
    sha256: &str,
    (started_ms, now_ms): (u64, u64),
) -> Response {
    let Some((recorded, _, _)) = &upload.completed else {
        return refused(409, "upload.not_completed", "complete the upload first");
    };
    let ctx = PinnedUploadContext {
        upload_id,
        uri: &upload.uri,
        file_name: &upload.file_name,
        recorded_sha256: recorded,
        actor,
        started_ms,
        now_ms,
        max_rows: HOSTED_LOAD.rows,
        budget: HOSTED_LOAD.budget,
    };
    match ingest_pinned_upload(host, &ctx, request, body, sha256) {
        Ok(receipt) => json_response(200, &receipt.to_json()),
        Err(refusal) => crate::incident::respond(refusal),
    }
}
