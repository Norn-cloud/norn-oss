use std::collections::{BTreeMap, BTreeSet};

use norn_cell::classification::ClassificationLabel;
use norn_cell::disclosure::{AuthorityGrants, CallerAuthority, DisclosureRole};
use norn_cell::{HostStore, engine::SqlEngine};

use super::MarkingCatalog;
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

pub(crate) fn disclosed_batch<E: SqlEngine>(
    host: &DevHost<E>,
    store: &HostStore<E>,
    actor: &str,
    catalog: &MarkingCatalog,
    checks: &[&norn_cell::ObjectRecord],
) -> Vec<bool> {
    if catalog.is_empty() || checks.is_empty() {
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
        .map(|row| {
            governed
                .may_count(&row.object_type, &row.id, row.version)
                .unwrap_or(false)
        })
        .collect()
}
