use std::collections::{BTreeMap, BTreeSet};

use norn_cell::classification::ClassificationLabel;
use norn_cell::disclosure::{AuthorityGrants, CallerAuthority, DisclosureRole, ReadMarkings};
use norn_cell::{HostStore, engine::SqlEngine};

use super::MarkingCatalog;
use crate::host::DevHost;
use crate::refusal::Refusal;

fn actor_clearance<E: SqlEngine>(
    host: &DevHost<E>,
    actor: &str,
    catalog: &MarkingCatalog,
    ceiling: Option<&BTreeSet<String>>,
) -> (ClassificationLabel, Vec<String>) {
    let mut clearance = ClassificationLabel::default();
    let mut reveals = Vec::new();
    for (id, marking) in catalog.iter() {
        if id == marking.id.as_str()
            && ceiling.is_none_or(|allowed| allowed.contains(id))
            && host.reveals(actor, id)
        {
            clearance = clearance.join(&ClassificationLabel::from_marking(marking));
            reveals.push(id.clone());
        }
    }
    (clearance, reveals)
}

fn issue_authority<E: SqlEngine>(
    store: &HostStore<E>,
    scope_key: &str,
    principal: &str,
    role: DisclosureRole,
    clearance: ClassificationLabel,
    reveals: Vec<String>,
) -> CallerAuthority {
    store.issue_caller_authority(AuthorityGrants {
        principal: principal.to_owned(),
        clearance,
        reveals,
        roles: BTreeMap::from([(role, BTreeSet::from([scope_key.to_owned()]))]),
        declassifications: BTreeSet::new(),
    })
}

fn disclosure_refusal(error: norn_cell::CellError) -> Refusal {
    if let norn_cell::CellError::ComputeRefused(code) = &error {
        match *code {
            "disclosure.unavailable" => return crate::authz::read_denied(),
            "object.snapshot_moved" => return crate::object_routes::snapshot_moved(),
            "object.snapshot_unavailable" => return crate::object_routes::snapshot_unavailable(),
            _ => {}
        }
    }
    Refusal::host(error)
}

pub(crate) fn kept_total<E: SqlEngine>(
    host: &DevHost<E>,
    store: &HostStore<E>,
    (actor, object_type): (&str, &str),
    catalog: &MarkingCatalog,
    reads: impl FnMut(&str, &str) -> (bool, bool),
) -> Result<norn_cell::disclosure::TotalState, Refusal> {
    let scope_key = host.scope().key();
    if actor.trim().is_empty() || scope_key.trim().is_empty() {
        return Err(crate::authz::read_denied());
    }
    let (clearance, reveals) = actor_clearance(host, actor, catalog, None);
    let authority = issue_authority(
        store,
        &scope_key,
        actor,
        DisclosureRole::Read,
        clearance,
        reveals,
    );
    store
        .kept_total(&authority, authority.reveals(), object_type, reads)
        .map_err(disclosure_refusal)
}

#[cfg(all(feature = "datafusion", not(target_arch = "wasm32")))]
pub(crate) fn permitted_tally<E: SqlEngine>(
    host: &DevHost<E>,
    store: &HostStore<E>,
    actor: &str,
    (catalog, granted): (&MarkingCatalog, Option<&BTreeSet<String>>),
    plan: &norn_cell::TallyPlan,
    reads: impl FnMut(&str, &str) -> (bool, bool),
) -> Result<Option<norn_cell::disclosure::PermittedTally>, Refusal> {
    let scope_key = host.scope().key();
    if actor.trim().is_empty() || scope_key.trim().is_empty() {
        return Err(crate::authz::read_denied());
    }
    let (clearance, reveals) = actor_clearance(host, actor, catalog, granted);
    let authority = issue_authority(
        store,
        &scope_key,
        actor,
        DisclosureRole::Read,
        clearance,
        reveals,
    );
    store
        .permitted_tally(&authority, authority.reveals(), plan, reads)
        .map_err(disclosure_refusal)
}

type Evidence = super::row_visibility::RowEvidence<ReadMarkings>;

pub(crate) fn disclosed_batch<E: SqlEngine>(
    host: &DevHost<E>,
    store: &HostStore<E>,
    actor: &str,
    catalog: &MarkingCatalog,
    ceiling: Option<&BTreeSet<String>>,
    records: &[&norn_cell::ObjectRecord],
) -> Result<Vec<Evidence>, Refusal> {
    let scope_key = host.scope().key();
    if actor.trim().is_empty() || scope_key.trim().is_empty() {
        return Err(crate::authz::read_denied());
    }
    if records.is_empty() {
        return Ok(Vec::new());
    }
    let (clearance, reveals) = actor_clearance(host, actor, catalog, ceiling);
    let authority = issue_authority(
        store,
        &scope_key,
        actor,
        DisclosureRole::Read,
        clearance,
        reveals,
    );
    let checks = store
        .classified_for_read(&authority, authority.reveals(), records)
        .map_err(disclosure_refusal)?;
    Ok(checks
        .into_iter()
        .map(|check| {
            let record = check.record;
            let occurrence = record.scope == scope_key && check.markings.is_some();
            super::row_visibility::RowEvidence {
                object_type: record.object_type.clone(),
                id: record.id.clone(),
                scope: record.scope.clone(),
                version: record.version,
                held: check.held,
                occurrence,
                markings: check.markings,
            }
        })
        .collect())
}

pub(crate) fn search_changes<E: SqlEngine>(
    store: &HostStore<E>,
    scope_key: &str,
    followed: Option<&norn_cell::search::Followed>,
) -> Result<norn_cell::search::SearchChanges, Refusal> {
    let authority = issue_authority(
        store,
        scope_key,
        "norn.search-index",
        DisclosureRole::Read,
        ClassificationLabel::default(),
        Vec::new(),
    );
    store
        .search_changes(
            &authority,
            followed,
            norn_cell::search::AnswerLimits::default(),
        )
        .map_err(disclosure_refusal)
}
