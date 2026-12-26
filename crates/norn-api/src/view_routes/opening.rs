use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};

use norn_cell::engine::SqlEngine;
use norn_cell::{HostReader, MAIN_WORLD, OpenedReport, OpenedReports};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use utoipa::ToSchema;

use super::{NornViewLookup, NornViewRows, ReadOf, ViewRequest, text_key, with_view};
use crate::host::DevHost;
use crate::object_routes::{ObjectAccess, snapshot_moved};
use crate::privacy::{MAX_PURPOSE_CHARS, recorded, reveal_conflict};
use crate::refusal::Refusal;
use crate::scope::ScopeQuery;

pub const REVEAL_VIEWS_PATH: &str = "/v1/views/reveal";
pub const MAX_REVEALED_VIEWS: usize = 8;
const OPENING_ATTEMPTS: usize = 8;
pub(super) const OPENING_RECORDS: usize = 40_000;

#[doc = " One view to open: a page of it, or the row of one complete key."]
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NornViewToReveal {
    #[doc = " The view to open."]
    pub view_id: String,
    #[doc = " At most this many rows, within the view's maxLimit; not together with `key`."]
    #[serde(default)]
    pub limit: Option<u32>,
    #[doc = " A complete declared text key, as in a view lookup."]
    #[serde(default, deserialize_with = "present_key")]
    pub key: Option<BTreeMap<String, String>>,
}

fn present_key<'de, D: serde::Deserializer<'de>>(
    input: D,
) -> Result<Option<BTreeMap<String, String>>, D::Error> {
    text_key(input).map(Some)
}

#[doc = " `POST /v1/views/reveal` request body."]
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NornViewsRevealRequest {
    #[doc = " The views to open together: one to eight, none twice."]
    pub views: Vec<NornViewToReveal>,
    #[doc = " Why the caller needs the values; kept in the receipt."]
    pub purpose: String,
    #[doc = " The caller's key for this opening. A call with the same key opens and"]
    #[doc = " records the views again; other views or another purpose are refused."]
    #[doc = " Another `key` of the same view passes as a repeat if either opening found"]
    #[doc = " no row; each opening records what it found."]
    pub idempotency_key: String,
}

#[doc = " One opened view."]
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct NornRevealedView {
    #[doc = " The view that answered."]
    pub view_id: String,
    #[doc = " The limit applied: the caller's, or the view's default."]
    pub limit: u32,
    #[doc = " The answered rows, each mapping a selected column to its value."]
    #[schema(schema_with = super::view_rows_schema)]
    pub rows: Vec<serde_json::Map<String, Value>>,
    #[doc = " The store version every row was read at."]
    pub snapshot_version: u64,
    #[doc = " The declared markings of each selected column that carries any."]
    pub field_markings: BTreeMap<String, Vec<String>>,
    #[doc = " The purposes each selected column's program declassifies under."]
    pub reveal_purposes: BTreeMap<String, Vec<String>>,
}

#[doc = " The receipt an opening wrote to the ledger."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct NornViewsRevealReceipt {
    #[doc = " The ledger position of the receipt. It is later than `snapshotVersion`."]
    pub commit_seq: u64,
    #[doc = " The receipt's hash."]
    pub receipt_hash: String,
    #[doc = " When the views were opened (the commit's logical time, ms)."]
    pub revealed_at: u64,
    #[doc = " Who opened them."]
    pub actor: String,
    #[doc = " The purpose given."]
    pub purpose: String,
}

#[doc = " The opened views and the receipt of the opening."]
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct NornRevealedViews {
    #[doc = " The store version every view was read at."]
    pub snapshot_version: u64,
    #[doc = " The opened views, in the order asked for."]
    pub views: Vec<NornRevealedView>,
    #[doc = " The ledger receipt of this opening."]
    pub receipt: NornViewsRevealReceipt,
}

impl NornViewsRevealRequest {
    fn parse(body: &str) -> Result<Self, Refusal> {
        if body.len() > crate::route_table::DEFAULT_MAX_BODY_BYTES {
            return Err(Refusal::invalid("reveal request too large"));
        }
        let request: Self =
            serde_json::from_str(body).map_err(|error| Refusal::invalid(error.to_string()))?;
        if request.idempotency_key.is_empty() || request.idempotency_key.len() > 128 {
            return Err(Refusal::invalid("idempotencyKey must be 1..=128 bytes"));
        }
        let purpose = request.purpose.as_str();
        if purpose.trim().is_empty()
            || purpose.chars().count() > MAX_PURPOSE_CHARS
            || purpose.chars().any(char::is_control)
        {
            return Err(Refusal::invalid(format!(
                "purpose must be 1..={MAX_PURPOSE_CHARS} characters without control characters"
            )));
        }
        if request.views.is_empty() || request.views.len() > MAX_REVEALED_VIEWS {
            return Err(Refusal::invalid(format!(
                "open between 1 and {MAX_REVEALED_VIEWS} views"
            )));
        }
        let mut asked = BTreeSet::new();
        for view in &request.views {
            if view.limit.is_some() && view.key.is_some() {
                return Err(Refusal::invalid("a view takes a limit or a key, not both"));
            }
            if !asked.insert((&view.view_id, &view.key)) {
                return Err(Refusal::invalid("a view is named twice"));
            }
        }
        Ok(request)
    }
}

fn first_opening<E: SqlEngine>(
    reader: &HostReader<'_, E>,
    key: &str,
) -> Result<Option<OpenedReports>, Refusal> {
    let Some(receipt) = reader
        .receipt_by_idempotency_key(MAIN_WORLD, key)
        .map_err(Refusal::host)?
    else {
        return Ok(None);
    };
    reader
        .ledger_page(receipt.body.first_event_seq.saturating_sub(1), 1)
        .map_err(Refusal::host)?
        .iter()
        .find(|entry| entry.commit_seq == receipt.body.commit_seq)
        .and_then(|entry| OpenedReports::from_ledger_event(&entry.event))
        .map(Some)
        .ok_or_else(|| Refusal::host("the stored receipt has no opening"))
}

fn same_request(first: &OpenedReports, now: &OpenedReports) -> bool {
    first.actor == now.actor
        && first.purpose == now.purpose
        && first.reports.len() == now.reports.len()
        && first.reports.iter().zip(&now.reports).all(|(old, new)| {
            old.view_id == new.view_id
                && old.limit == new.limit
                && old.key_fields == new.key_fields
                && (old.found.is_none() || new.found.is_none() || old.found == new.found)
        })
}

fn settled_within<T>(
    mut attempt: impl FnMut(&Cell<usize>) -> Result<T, Refusal>,
) -> Result<T, Refusal> {
    let moved = snapshot_moved().code;
    let read = Cell::new(0);
    for _ in 1..OPENING_ATTEMPTS {
        match attempt(&read) {
            Err(refusal) if refusal.code == moved && read.get() < OPENING_RECORDS => {}
            settled => return settled,
        }
    }
    attempt(&read)
}

fn moved_between(views: usize) -> impl Fn(Refusal) -> Refusal {
    let moved = snapshot_moved().code;
    move |mut refusal| {
        if views > 1 && refusal.code == moved {
            "the data changed while the views were read; try again, or open fewer views at once"
                .clone_into(&mut refusal.explanation);
        }
        refusal
    }
}

#[utoipa::path(post, path = "/v1/views/reveal", operation_id = "reveal_views", params(ScopeQuery), request_body = NornViewsRevealRequest,
    responses(
        (status = 200, description = "Every asked view with its protected values, read at one snapshot, and the ledger receipt of the opening: who, what, when and why.", body = NornRevealedViews),
        (status = 400, description = "The request was refused as invalid (`request.invalid`), or a limit is outside the view's bounds (`view.limit`).", body = Refusal),
        (status = 403, description = "The request was refused: scope or authority denied, or the caller may not open one of the views (`view.withheld`). No view is opened and nothing is recorded.", body = Refusal),
        (status = 404, description = "The active definitions declare no such view (`view.not_found`).", body = Refusal),
        (status = 409, description = "The data or the definitions changed between the reads (`object.snapshot_moved`, retryable), or the key was used for another opening (`reveal.idempotency_conflict`).", body = Refusal),
        (status = 413, description = "A view's object type exceeds the scan bound.", body = Refusal),
        (status = 422, description = "A view's program refused the read (`view.refused`).", body = Refusal),
        (status = 500, description = "Host failure.", body = Refusal),
        (status = 501, description = "Views are unavailable on this host.", body = Refusal)
    )
)]
pub fn reveal_views<E: SqlEngine>(
    host: &DevHost<E>,
    caller: (&ScopeQuery, Option<&str>),
    body: &str,
    access: &dyn ObjectAccess,
) -> Result<NornRevealedViews, Refusal> {
    let request = NornViewsRevealRequest::parse(body)?;
    settled_within(|read| open_once(host, caller, &request, access, read))
        .map_err(moved_between(request.views.len()))
}

fn open_once<E: SqlEngine>(
    host: &DevHost<E>,
    caller: (&ScopeQuery, Option<&str>),
    request: &NornViewsRevealRequest,
    access: &dyn ObjectAccess,
    records: &Cell<usize>,
) -> Result<NornRevealedViews, Refusal> {
    let mut reads: Vec<(NornViewRows, ReadOf)> = Vec::with_capacity(request.views.len());
    for view in &request.views {
        let key = view.key.clone().map(|key| NornViewLookup { key });
        let read = with_view(
            host,
            caller,
            &view.view_id,
            ViewRequest::Open(view.limit, key.as_ref(), records),
            access,
            |_, _, rows, read| Ok((rows, read)),
        )?;
        if reads
            .first()
            .is_some_and(|(first, _)| first.snapshot_version != read.0.snapshot_version)
        {
            return Err(snapshot_moved());
        }
        reads.push(read);
    }
    record(host, request, reads)
}

fn record<E: SqlEngine>(
    host: &DevHost<E>,
    request: &NornViewsRevealRequest,
    reads: Vec<(NornViewRows, ReadOf)>,
) -> Result<NornRevealedViews, Refusal> {
    let (snapshot_version, definitions, actor) = reads
        .first()
        .map(|(rows, read)| (rows.snapshot_version, read.definitions, read.actor.clone()))
        .ok_or_else(snapshot_moved)?;
    if reads.iter().any(|(rows, read)| {
        rows.snapshot_version != snapshot_version
            || read.definitions != definitions
            || read.actor != actor
    }) {
        return Err(snapshot_moved());
    }
    let asked = request.views.iter().zip(&reads);
    let opened = OpenedReports {
        reports: asked
            .map(|(view, (rows, read))| OpenedReport {
                view_id: rows.view_id.clone(),
                limit: rows.limit,
                key_fields: view.key.iter().flat_map(BTreeMap::keys).cloned().collect(),
                found: read.found.clone(),
                markings: read.markings.iter().cloned().collect(),
            })
            .collect(),
        snapshot_version,
        actor,
        purpose: request.purpose.clone(),
        revealed_at: 0,
    };
    let key = format!("reports:{}:{}", opened.actor, request.idempotency_key);
    let mut cell = host.cell()?;
    {
        let reader = cell.owner().read();
        let current = reader
            .active_definitions_identity()
            .map_err(Refusal::host)?;
        if current.is_none_or(|(version, _)| version != definitions) {
            return Err(snapshot_moved());
        }
        if first_opening(&reader, &key)?.is_some_and(|first| !same_request(&first, &opened)) {
            return Err(reveal_conflict());
        }
    }
    let mut allowed = reads.iter().flat_map(|(_, read)| &read.allowed);
    if !allowed.all(|marking| host.reveals(&opened.actor, marking)) {
        return Err(snapshot_moved());
    }
    let receipt = recorded(
        cell.record_opened_reports(&key, &opened)
            .map_err(Refusal::host)?,
    )?;
    drop(cell);
    Ok(NornRevealedViews {
        snapshot_version,
        views: reads
            .into_iter()
            .map(|(rows, _)| NornRevealedView {
                view_id: rows.view_id,
                limit: rows.limit,
                rows: rows.rows,
                snapshot_version: rows.snapshot_version,
                field_markings: rows.field_markings,
                reveal_purposes: rows.reveal_purposes,
            })
            .collect(),
        receipt: NornViewsRevealReceipt {
            commit_seq: receipt.body.commit_seq,
            receipt_hash: receipt.hash,
            revealed_at: receipt.body.logical_time,
            actor: opened.actor,
            purpose: opened.purpose,
        },
    })
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::{OPENING_ATTEMPTS, OPENING_RECORDS, settled_within, snapshot_moved};

    #[hegel::test(crate::hegel_cases(400))]
    fn tries_end_at_the_shared_limit_and_small_openings_keep_all_of_them(tc: hegel::TestCase) {
        let largest = tc.draw(crate::ints(1_usize, 90_000));
        let passes: [usize; OPENING_ATTEMPTS] =
            std::array::from_fn(|_| tc.draw(crate::ints(0_usize, largest)));
        let settles = tc.draw(crate::ints(1_usize, 12));
        let mut tries = 0_usize;
        let mut total = 0_usize;
        let result = settled_within(|read| {
            assert!(tries < OPENING_ATTEMPTS);
            let pass = passes.get(tries).copied().unwrap_or(0);
            assert!(total < OPENING_RECORDS || tries == 0);
            total = total.saturating_add(pass);
            read.set(read.get().saturating_add(pass));
            tries = tries.saturating_add(1);
            if tries == settles {
                Ok(tries)
            } else {
                Err(snapshot_moved())
            }
        });
        let longest = passes.iter().copied().max().unwrap_or(0);
        assert!(total <= OPENING_RECORDS.saturating_add(longest));
        assert_eq!(result.is_ok(), tries == settles);
        if result.is_err() {
            assert!(tries == OPENING_ATTEMPTS || total >= OPENING_RECORDS);
        }
        if passes.iter().sum::<usize>() < OPENING_RECORDS {
            assert_eq!(tries, settles.min(OPENING_ATTEMPTS));
        }
    }
}
