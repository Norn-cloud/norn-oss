use std::collections::{BTreeMap, BTreeSet};

use norn_cell::classification::ClassificationLabel;
use norn_cell::disclosure::{AuthorityGrants, CallerAuthority, DisclosureRole};
use norn_cell::{HostStore, engine::SqlEngine};

use super::MarkingCatalog;
use crate::host::DevHost;
use crate::refusal::Refusal;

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

type Evidence = super::row_visibility::RowEvidence<BTreeMap<String, Vec<String>>>;

pub(crate) fn disclosed_batch<E: SqlEngine>(
    host: &DevHost<E>,
    store: &HostStore<E>,
    actor: &str,
    catalog: &MarkingCatalog,
    records: &[&norn_cell::ObjectRecord],
) -> Result<Vec<Evidence>, Refusal> {
    if records.is_empty() {
        return Ok(Vec::new());
    }
    let scope_key = host.scope().key();
    let authority = issue_authority(
        store,
        &scope_key,
        actor,
        DisclosureRole::Read,
        actor_clearance(host, actor, catalog),
    );
    let checks = store
        .classified_for_read(&authority, records)
        .map_err(Refusal::host)?;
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
