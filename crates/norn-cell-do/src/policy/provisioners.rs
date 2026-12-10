use std::sync::Arc;

use norn_api::authz::{AccessRequest, Authorizer, DenyAll, Operation};
use norn_api::refusal::Refusal;

use super::{CallerSlot, GrantTable};

/// Whether the request's verified principal is `actor` and holds a declared
/// provisioner role.
pub(super) fn provisioner(table: &GrantTable, caller: &CallerSlot, actor: &str) -> bool {
    caller
        .current()
        .filter(|caller| caller.subject_id == actor)
        .is_some_and(|caller| table.provisions(&caller.roles))
}

/// The server policy of a scope with no cell: the declared provisioners may
/// create it, and nothing else is granted to anyone.
pub struct Provisioners {
    table: &'static GrantTable,
    caller: Arc<CallerSlot>,
}

impl Provisioners {
    /// The provisioner grant of `table`, read against the principal the
    /// resolver records in `caller`.
    #[must_use]
    pub const fn new(table: &'static GrantTable, caller: Arc<CallerSlot>) -> Self {
        Self { table, caller }
    }
}

impl Authorizer for Provisioners {
    fn authorize(&self, request: &AccessRequest<'_>) -> Result<(), Refusal> {
        let granted = matches!(request.operation, Operation::ProvisionCell)
            && request
                .actor
                .is_some_and(|actor| provisioner(self.table, &self.caller, actor));
        if granted {
            Ok(())
        } else {
            DenyAll.authorize(request)
        }
    }
}
