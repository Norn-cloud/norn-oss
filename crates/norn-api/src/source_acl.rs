//! Runtime source-ACL enforcement: every read the host decides on a governed
//! object type is `MappedSourceACL ∩ NornOntologyAuthz` (strictest wins).
//!
//! The trusted host governs an object type with its admitted
//! [`SourceAclMapping`](norn_ir::mapping::source_acl::SourceAclMapping) and records each mirrored object's
//! [`SourceAclEnvelope`](norn_ir::mapping::source_acl::SourceAclEnvelope) from ingest, delta sync, or webhooks. The host's
//! read decision ([`DevHost`](crate::host::DevHost)) consults this mirror
//! beneath every object, page, grid, view, and MCP route, so none of them can
//! bypass it:
//! - a row allows only when the source ACL grants the principal, Norn's own
//!   policy allows, and the principal reveals every marking mapped from the
//!   record's sensitivity labels;
//! - the collection's Population gate stays Norn's alone, so pages, views,
//!   and counts filter row by row and never count a denied row;
//! - a type-wide or every-member read never passes, since no per-row ACL can
//!   make it unconditional, and no envelope may be recorded under either
//!   sentinel id.
//!
//! A row with no envelope, and every unknown, malformed, stale, or revoked
//! envelope, denies. A poisoned mirror denies every governed read.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, RwLock};

use norn_cell::compute::ALL_MEMBERS;
use norn_ir::mapping::source_acl::{SourceAclEnvelope, SourceAclMapping};
use norn_kernel::authz::{
    NornAuthz, SourceAclAccess, SourceAclDecision, SourceAclDirectory, effective_access,
};

use crate::authz::ReadCapability;
use crate::clock::Clock;
use crate::refusal::Refusal;

/// One governed object type: its directory and mirrored envelopes by object id.
struct Governed {
    directory: SourceAclDirectory,
    envelopes: BTreeMap<String, SourceAclEnvelope>,
}

#[derive(Default)]
struct State {
    governed: BTreeMap<String, Governed>,
    members: BTreeMap<String, BTreeSet<String>>,
    invalidated: BTreeMap<String, u64>,
}

/// One cell's mirrored source ACLs. See the module docs.
pub struct SourceAclMirror {
    clock: Arc<dyn Clock>,
    state: RwLock<State>,
}

/// One read the host decides: who asks for what on which resource.
pub(crate) struct SourceAclRead<'a> {
    pub(crate) actor: &'a str,
    pub(crate) capability: ReadCapability,
    pub(crate) object_type: &'a str,
    pub(crate) id: &'a str,
}

impl SourceAclMirror {
    /// An empty mirror reading freshness from the host's `clock`.
    #[must_use]
    pub fn new(clock: Arc<dyn Clock>) -> Self {
        Self {
            clock,
            state: RwLock::new(State::default()),
        }
    }

    fn write(&self) -> Result<std::sync::RwLockWriteGuard<'_, State>, Refusal> {
        self.state.write().map_err(Refusal::host)
    }

    /// Govern `object_type` by `mapping`: from now on each of its rows reads
    /// only within its mirrored source ACL. Re-governing keeps the recorded
    /// envelopes and re-applies the current group memberships and every
    /// invalidation received so far.
    ///
    /// # Errors
    /// `request.invalid` for an inadmissible mapping; a poisoned mirror.
    pub fn govern(&self, object_type: &str, mapping: &SourceAclMapping) -> Result<(), Refusal> {
        let mut directory = SourceAclDirectory::from_mapping(mapping).map_err(|reason| {
            Refusal::invalid(format!("source ACL mapping refused: {reason:?}"))
        })?;
        let mut state = self.write()?;
        for (group, members) in &state.members {
            directory.set_group_members(group, members.clone());
        }
        for (source_object_id, at_ms) in &state.invalidated {
            directory.invalidate(source_object_id, *at_ms);
        }
        let envelopes = state
            .governed
            .remove(object_type)
            .map_or_else(BTreeMap::new, |governed| governed.envelopes);
        state.governed.insert(
            object_type.to_owned(),
            Governed {
                directory,
                envelopes,
            },
        );
        Ok(())
    }

    /// Record the source ACL mirrored for one object of a governed type.
    ///
    /// # Errors
    /// `request.invalid` when the type is not governed, or when `object_id`
    /// is a sentinel ([`ALL_MEMBERS`] or the type itself) that names the
    /// whole-type or collection gate rather than one row; a poisoned mirror.
    pub fn record(
        &self,
        object_type: &str,
        object_id: &str,
        envelope: SourceAclEnvelope,
    ) -> Result<(), Refusal> {
        if object_id == ALL_MEMBERS || object_id == object_type {
            return Err(Refusal::invalid(
                "a source ACL envelope cannot name a whole-type or collection gate",
            ));
        }
        let mut state = self.write()?;
        let governed = state
            .governed
            .get_mut(object_type)
            .ok_or_else(|| Refusal::invalid("the object type mirrors no source ACL"))?;
        governed.envelopes.insert(object_id.to_owned(), envelope);
        Ok(())
    }

    /// Quarantine every envelope of `source_object_id` synced at or before
    /// `at_ms`, in every governed type and every type governed later, until
    /// it is re-synced. The latest invalidation time wins.
    ///
    /// # Errors
    /// A poisoned mirror.
    pub fn invalidate(&self, source_object_id: &str, at_ms: u64) -> Result<(), Refusal> {
        let mut state = self.write()?;
        for governed in state.governed.values_mut() {
            governed.directory.invalidate(source_object_id, at_ms);
        }
        let latest = state
            .invalidated
            .entry(source_object_id.to_owned())
            .or_insert(at_ms);
        *latest = (*latest).max(at_ms);
        Ok(())
    }

    /// Replace a Norn group's current membership in every governed type.
    ///
    /// # Errors
    /// A poisoned mirror.
    pub fn set_group_members(
        &self,
        group: &str,
        members: &BTreeSet<String>,
    ) -> Result<(), Refusal> {
        let mut state = self.write()?;
        for governed in state.governed.values_mut() {
            governed.directory.set_group_members(group, members.clone());
        }
        state.members.insert(group.to_owned(), members.clone());
        Ok(())
    }

    /// Remove `principal` from a Norn group; its grants through that group
    /// stop at once.
    ///
    /// # Errors
    /// A poisoned mirror.
    pub fn revoke_membership(&self, group: &str, principal: &str) -> Result<(), Refusal> {
        let mut state = self.write()?;
        for governed in state.governed.values_mut() {
            governed.directory.revoke_membership(group, principal);
        }
        if let Some(members) = state.members.get_mut(group) {
            members.remove(principal);
        }
        Ok(())
    }

    /// Whether `object_type` mirrors a source ACL; a poisoned mirror governs all.
    pub(crate) fn governs(&self, object_type: &str) -> bool {
        self.state
            .read()
            .ok()
            .is_none_or(|state| state.governed.contains_key(object_type))
    }

    /// The strictest-wins decision for `read`, given Norn's own verdict and
    /// whether the principal reveals a marking.
    pub(crate) fn admits(
        &self,
        read: &SourceAclRead<'_>,
        norn: bool,
        reveals: &dyn Fn(&str) -> bool,
    ) -> bool {
        let Ok(state) = self.state.read() else {
            return false;
        };
        let Some(governed) = state.governed.get(read.object_type) else {
            return norn;
        };
        if read.id == ALL_MEMBERS {
            return false;
        }
        if read.id == read.object_type {
            return norn && read.capability == ReadCapability::Population;
        }
        let Some(envelope) = governed.envelopes.get(read.id) else {
            return false;
        };
        let now = self.clock.now().as_millis();
        let source = governed
            .directory
            .decide(envelope, read.actor, SourceAclAccess::Read, now);
        let cleared = match &source {
            SourceAclDecision::Allow { required_markings } => required_markings
                .iter()
                .filter(|marking| reveals(&marking.0))
                .cloned()
                .collect(),
            SourceAclDecision::Deny(_) => BTreeSet::new(),
        };
        let norn = if norn {
            NornAuthz::Allow
        } else {
            NornAuthz::Deny
        };
        effective_access(&source, norn, &cleared).is_allow()
    }
}
