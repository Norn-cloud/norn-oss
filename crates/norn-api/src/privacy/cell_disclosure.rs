//! Cell-owned IFC disclosure checks wired into API read and export boundaries.

use std::collections::{BTreeMap, BTreeSet};

use norn_cell::classification::ClassificationLabel;
use norn_cell::disclosure::{AuthorityGrants, CallerAuthority, DisclosureRole, GovernedReadView};
use norn_cell::{HostReader, HostStore, MAIN_WORLD, engine::SqlEngine};

use super::{MarkingCatalog, declares};
use crate::host::DevHost;
use crate::refusal::Refusal;

const EXPORT_DISCLOSURE_PAGE: usize = 128;

fn actor_clearance<E: SqlEngine>(
    host: &DevHost<E>,
    actor: &str,
    catalog: &MarkingCatalog,
) -> ClassificationLabel {
    catalog.iter().fold(
        ClassificationLabel::default(),
        |clearance, (id, marking)| {
            if host.reveals(actor, id) {
                clearance.join(&ClassificationLabel::from_marking(marking))
            } else {
                clearance
            }
        },
    )
}

fn issue_authority<E: SqlEngine>(
    store: &HostStore<E>,
    scope_key: &str,
    principal: &str,
    role: DisclosureRole,
    clearance: ClassificationLabel,
) -> CallerAuthority {
    store.issue_caller_authority(AuthorityGrants {
        principal: principal.to_owned(),
        clearance,
        roles: BTreeMap::from([(role, BTreeSet::from([scope_key.to_owned()]))]),
        declassifications: BTreeSet::new(),
    })
}

/// Check whether one committed object is visible through the Cell-owned
/// disclosure boundary at the caller's resolved marking clearance.
///
/// Only enforced when the cell declares markings, so property-masked rows with
/// unmarked occurrences remain readable while classified occurrences and
/// identity properties fail closed as absent.
pub(crate) fn object_disclosed<E: SqlEngine>(
    host: &DevHost<E>,
    store: &HostStore<E>,
    actor: &str,
    catalog: &MarkingCatalog,
    (object_type, id): (&str, &str),
) -> bool {
    if !declares(catalog) {
        return true;
    }
    let scope_key = host.scope().key();
    let authority = issue_authority(
        store,
        &scope_key,
        actor,
        DisclosureRole::Read,
        actor_clearance(host, actor, catalog),
    );
    visible(&store.caller_store().read(&authority), object_type, id)
}

fn visible<E: SqlEngine>(view: &GovernedReadView<'_, E>, object_type: &str, id: &str) -> bool {
    matches!(view.object(object_type, id), Ok(Some(_)))
}

/// Check cell-owned disclosure for a queried/listed row when markings exist.
pub(crate) fn queried_row_disclosed<E: SqlEngine>(
    host: &DevHost<E>,
    actor: &str,
    catalog: Option<&MarkingCatalog>,
    has_markings: bool,
    key: (&str, &str),
) -> Result<bool, Refusal> {
    if !has_markings {
        return Ok(true);
    }
    let Some(catalog) = catalog else {
        return Ok(true);
    };
    let cell = host.cell()?;
    Ok(object_disclosed(host, cell.owner(), actor, catalog, key))
}

/// Evaluate Cell-owned IFC disclosure for a batch of `(needed, object_type, id)`
/// entries inside an already-locked store, computing caller clearance and
/// minting `CallerAuthority` once for the batch instead of once per row.
pub(crate) fn disclosed_batch<E: SqlEngine>(
    host: &DevHost<E>,
    store: &HostStore<E>,
    actor: &str,
    catalog: &MarkingCatalog,
    checks: &[(bool, &str, &str)],
) -> Vec<bool> {
    if !declares(catalog) || checks.iter().all(|(needed, _, _)| !*needed) {
        return vec![true; checks.len()];
    }
    let scope_key = host.scope().key();
    let authority = issue_authority(
        store,
        &scope_key,
        actor,
        DisclosureRole::Read,
        actor_clearance(host, actor, catalog),
    );
    let governed = store.caller_store().read(&authority);
    checks
        .iter()
        .map(|&(needed, object_type, id)| !needed || visible(&governed, object_type, id))
        .collect()
}

/// Check that every live cell-stored row of `object_type` passes the Cell-owned
/// public export disclosure boundary without withholding rows or fields
/// (including `local_only`, classified occurrence/identity, and unknown lineage).
pub(crate) fn export_ok<E: SqlEngine>(
    store: &HostStore<E>,
    reader: &HostReader<'_, E>,
    scope_key: &str,
    actor: Option<&str>,
    object_type: &str,
) -> Result<bool, Refusal> {
    if !reader.model().has_type(object_type) {
        return Ok(true);
    }
    let Some(principal) = actor.map(str::trim).filter(|id| !id.is_empty()) else {
        return Ok(false);
    };
    let authority = issue_authority(
        store,
        scope_key,
        principal,
        DisclosureRole::Export,
        ClassificationLabel::default(),
    );
    let view = store.caller_store().read(&authority);
    let mut cursor: Option<String> = None;
    loop {
        let raw_page = reader
            .list_after(
                MAIN_WORLD,
                object_type,
                cursor.as_deref(),
                EXPORT_DISCLOSURE_PAGE,
            )
            .map_err(Refusal::host)?;
        let Some(last) = raw_page.last() else {
            return Ok(true);
        };
        let Ok(batch) = view.export(object_type, cursor.as_deref(), EXPORT_DISCLOSURE_PAGE) else {
            return Ok(false);
        };
        let disclosed = batch.rows();
        if raw_page.len() != disclosed.len()
            || raw_page
                .iter()
                .zip(disclosed.iter())
                .any(|(raw, row)| raw.id != row.id() || raw.values.len() != row.fields().len())
        {
            return Ok(false);
        }
        if raw_page.len() < EXPORT_DISCLOSURE_PAGE {
            return Ok(true);
        }
        cursor = Some(last.id.clone());
    }
}
