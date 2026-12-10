//! Per-role read inspection (`GET /v1/access?objectType=`) for hosted cells.

use std::sync::Arc;

use norn_api::authz::ReadCapability;
use norn_kernel::authz::{self, ScopeKey};

use crate::actions::collection_access_key;
use crate::caller::Caller;
use crate::policy::{GrantTable, ReadRules, role_subject};

/// The cell's read PDP, asked what one declared role alone may read
/// (`GET /v1/access?objectType=`). Each answer is the PDP's own decision for
/// a principal holding exactly the grant the table gives that role, as a
/// caller holding only that role would be decided; nothing here grants.
pub struct RoleReads {
    base: Arc<ReadRules>,
    reads: crate::reads::ReadsSlot,
    key: ScopeKey,
    table: &'static GrantTable,
}

impl std::fmt::Debug for RoleReads {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RoleReads")
            .field("table", &self.table.version)
            .finish_non_exhaustive()
    }
}

impl RoleReads {
    /// Construct a role-reads inspector for a hosted cell.
    pub(crate) const fn new(
        base: Arc<ReadRules>,
        reads: crate::reads::ReadsSlot,
        key: ScopeKey,
        table: &'static GrantTable,
    ) -> Self {
        Self {
            base,
            reads,
            key,
            table,
        }
    }

    /// The roles the declared table names, in its order.
    #[must_use]
    pub fn roles(&self) -> Vec<&'static str> {
        self.table.entries.iter().map(|(role, _)| *role).collect()
    }

    /// The table's identity.
    #[must_use]
    pub fn table(&self) -> &'static str {
        self.table.version
    }

    /// The declared grant table backing this cell's read policy.
    #[must_use]
    pub const fn grant_table(&self) -> &'static GrantTable {
        self.table
    }

    /// Whether `role` alone may read `capability` of `object_type`: the PDP's
    /// decision, as for any caller holding only that role. The kernel's own
    /// call records are read by definition writers only, as for a caller. A
    /// type the declared read rules govern is permitted only when
    /// they let the role read every row whatever its values.
    #[must_use]
    pub fn permits(&self, role: &str, capability: ReadCapability, object_type: &str) -> bool {
        self.granted(role, capability, object_type)
            && crate::reads::current(&self.reads).is_some_and(|reads| {
                let subject = role_subject(role);
                let caller = Caller::for_role(subject.clone(), role.to_owned(), self.table.version);
                reads.unconditional(
                    &caller,
                    &collection_access_key(&self.key, &subject, capability, object_type),
                )
            })
    }

    /// The grant table's and the host rules' answer for `role` alone.
    fn granted(&self, role: &str, capability: ReadCapability, object_type: &str) -> bool {
        let roles = [role.to_owned()];
        let kernel_record = object_type == norn_kernel::ACTION_CALL_TYPE
            || object_type == norn_kernel::OWNED_ROWS_TYPE;
        if kernel_record && !self.table.writes_definitions(&roles) {
            return false;
        }
        let capabilities = self.table.capabilities(&roles);
        if capabilities.is_empty() {
            return false;
        }
        let subject = role_subject(role);
        self.base
            .granted(
                &self.key,
                &subject,
                ("user", authz::ActorKind::User),
                &capabilities,
            )
            .is_some_and(|pdp| {
                authz::authorize(
                    &pdp,
                    &collection_access_key(&self.key, &subject, capability, object_type),
                )
                .is_ok()
            })
    }
}
