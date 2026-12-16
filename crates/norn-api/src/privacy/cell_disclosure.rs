#![doc = " Cell-owned IFC disclosure checks wired into API read boundaries."]

use std::collections::{BTreeMap, BTreeSet};

use norn_cell::classification::ClassificationLabel;
use norn_cell::disclosure::{AuthorityGrants, CallerAuthority, DisclosureRole, GovernedReadView};
use norn_cell::{HostStore, engine::SqlEngine};

use super::{MarkingCatalog, declares};
use crate::host::DevHost;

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

#[doc = " Check whether one committed object is visible through the Cell-owned"]
#[doc = " disclosure boundary at the caller's resolved marking clearance."]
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

#[doc = " Evaluate Cell-owned IFC disclosure for a batch of `(needed, object_type, id)`"]
#[doc = " entries inside an already-locked store."]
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
