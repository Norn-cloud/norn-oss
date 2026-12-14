//! Strictest-wins source-ACL intersection:
//! `EffectiveAccess(p, r) = MappedSourceACL(p, r) ∩ NornOntologyAuthz(p, r)`.
//!
//! A [`SourceAclDirectory`] is one tenant's admitted
//! [`SourceAclMapping`]: exact `(connectorId, externalId)` bindings to Norn
//! principals and groups, the current Norn group memberships, and ACL
//! invalidations received from delta sync or webhooks. [`SourceAclDirectory::decide`]
//! evaluates one mirrored [`SourceAclEnvelope`] and fails closed on every
//! unknown, malformed, unmapped, stale, or revoked input; [`effective_access`]
//! then intersects that verdict with Norn's own decision and the markings the
//! principal has cleared, so ingest can never widen access beyond either side.

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::MarkingId;
use norn_ir::mapping::source_acl::{
    ExternalSubjectKind, SourceAclEnvelope, SourceAclMapping, freshness_ttl_in_bounds,
    valid_external_id, valid_sensitivity_label,
};

/// The access a principal requests on a mirrored record.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SourceAclAccess {
    /// Granted to owners, writers, and readers.
    Read,
    /// Granted to owners and writers.
    Write,
    /// Granted to owners only.
    Own,
}

/// Why the mirrored source ACL denies. Every variant is a fail-closed deny.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SourceAclDenyReason {
    /// The mapping itself is not admissible (invalid or duplicate binding,
    /// out-of-bounds TTL).
    InvalidMapping,
    /// The envelope was synced through another connector or source system.
    ConnectorMismatch,
    /// The envelope is malformed: empty object id or version, a public or
    /// invalid entry, an out-of-bounds TTL, or a sync time in the future.
    Malformed,
    /// The envelope names no owner, reader, or writer.
    MissingAcl,
    /// An entry has no reviewed binding, or a containing group binds to a
    /// principal.
    UnmappedSubject,
    /// A sensitivity label has no reviewed marking binding.
    UnmappedLabel,
    /// The ACL is older than the strictest freshness TTL.
    Stale,
    /// The object's ACL was invalidated at or after this sync.
    Revoked,
    /// The principal holds no grant for the requested access.
    NotGranted,
    /// The principal is not a current member of any containing group.
    OutsideGroups,
}

/// The mirrored source ACL's verdict for one principal and access.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SourceAclDecision {
    /// The source grants access, subject to clearing every listed marking.
    Allow {
        /// Markings mapped from the record's sensitivity labels.
        required_markings: BTreeSet<MarkingId>,
    },
    /// The source denies.
    Deny(SourceAclDenyReason),
}

/// Norn's own ontology, field, and policy decision for the same request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum NornAuthz {
    /// Norn's authorization allows.
    Allow,
    /// Norn's authorization denies.
    Deny,
}

#[cfg(feature = "cedar")]
impl From<crate::PdpDecision> for NornAuthz {
    fn from(decision: crate::PdpDecision) -> Self {
        if decision.is_allow() {
            Self::Allow
        } else {
            Self::Deny
        }
    }
}

/// The intersected verdict.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EffectiveAccess {
    /// Both the source ACL and Norn allow, and every mapped marking is cleared.
    Allow,
    /// The source ACL denies.
    SourceDenied(SourceAclDenyReason),
    /// Norn's authorization denies.
    NornDenied,
    /// A marking mapped from the source is not cleared by the principal.
    MarkingNotCleared(MarkingId),
}

impl EffectiveAccess {
    /// Whether access is allowed.
    #[must_use]
    pub const fn is_allow(&self) -> bool {
        matches!(self, Self::Allow)
    }
}

/// Intersect a source verdict with Norn's: allow only when the source allows,
/// Norn allows, and `cleared` holds every marking the source requires.
#[must_use]
pub fn effective_access(
    source: &SourceAclDecision,
    norn: NornAuthz,
    cleared: &BTreeSet<MarkingId>,
) -> EffectiveAccess {
    match (source, norn) {
        (SourceAclDecision::Deny(reason), NornAuthz::Allow | NornAuthz::Deny) => {
            EffectiveAccess::SourceDenied(*reason)
        }
        (SourceAclDecision::Allow { .. }, NornAuthz::Deny) => EffectiveAccess::NornDenied,
        (SourceAclDecision::Allow { required_markings }, NornAuthz::Allow) => required_markings
            .difference(cleared)
            .next()
            .map_or(EffectiveAccess::Allow, |marking| {
                EffectiveAccess::MarkingNotCleared(marking.clone())
            }),
    }
}

/// A Norn subject an external id resolves to.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Subject {
    kind: ExternalSubjectKind,
    key: String,
}

/// One tenant's admitted source-ACL directory. See the module docs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceAclDirectory {
    connector_id: String,
    source_system: String,
    freshness_ttl_ms: u64,
    subjects: BTreeMap<String, Subject>,
    markings: BTreeMap<String, MarkingId>,
    members: BTreeMap<String, BTreeSet<String>>,
    invalidated: BTreeMap<String, u64>,
}

impl SourceAclDirectory {
    /// Admit a declared mapping.
    ///
    /// # Errors
    ///
    /// [`SourceAclDenyReason::InvalidMapping`] when the TTL is out of bounds,
    /// a binding is invalid, public, or duplicated, or a label is inexact or
    /// duplicated.
    pub fn from_mapping(mapping: &SourceAclMapping) -> Result<Self, SourceAclDenyReason> {
        let mut subjects = BTreeMap::new();
        let mut markings = BTreeMap::new();
        let admissible = freshness_ttl_in_bounds(mapping.freshness_ttl_ms)
            && valid_external_id(&mapping.connector_id)
            && valid_external_id(&mapping.source_system)
            && mapping.bindings.iter().all(|binding| {
                valid_external_id(&binding.external_id)
                    && valid_external_id(&binding.norn_key)
                    && !binding.evidence.trim().is_empty()
                    && subjects
                        .insert(
                            binding.external_id.clone(),
                            Subject {
                                kind: binding.kind,
                                key: binding.norn_key.clone(),
                            },
                        )
                        .is_none()
            })
            && mapping.markings.iter().all(|binding| {
                valid_sensitivity_label(&binding.label)
                    && markings
                        .insert(binding.label.clone(), binding.marking.clone())
                        .is_none()
            });
        if !admissible {
            return Err(SourceAclDenyReason::InvalidMapping);
        }
        Ok(Self {
            connector_id: mapping.connector_id.clone(),
            source_system: mapping.source_system.clone(),
            freshness_ttl_ms: mapping.freshness_ttl_ms,
            subjects,
            markings,
            members: BTreeMap::new(),
            invalidated: BTreeMap::new(),
        })
    }

    /// Replace a Norn group's current membership snapshot.
    pub fn set_group_members(&mut self, group: &str, members: BTreeSet<String>) {
        self.members.insert(group.to_owned(), members);
    }

    /// Remove one principal from a Norn group; its grants through that group
    /// stop at once. Returns whether the principal was a member.
    pub fn revoke_membership(&mut self, group: &str, principal: &str) -> bool {
        self.members
            .get_mut(group)
            .is_some_and(|members| members.remove(principal))
    }

    /// Record that the object's source ACL changed at `at_ms`: every envelope
    /// synced at or before then is quarantined until re-synced.
    pub fn invalidate(&mut self, source_object_id: &str, at_ms: u64) {
        let entry = self
            .invalidated
            .entry(source_object_id.to_owned())
            .or_insert(at_ms);
        *entry = (*entry).max(at_ms);
    }

    /// Evaluate the mirrored source ACL for `principal` at `now_ms`.
    #[must_use]
    pub fn decide(
        &self,
        envelope: &SourceAclEnvelope,
        principal: &str,
        access: SourceAclAccess,
        now_ms: u64,
    ) -> SourceAclDecision {
        match self.evaluate(envelope, principal, access, now_ms) {
            Ok(required_markings) => SourceAclDecision::Allow { required_markings },
            Err(reason) => SourceAclDecision::Deny(reason),
        }
    }

    fn evaluate(
        &self,
        envelope: &SourceAclEnvelope,
        principal: &str,
        access: SourceAclAccess,
        now_ms: u64,
    ) -> Result<BTreeSet<MarkingId>, SourceAclDenyReason> {
        if envelope.connector_id != self.connector_id
            || envelope.source_system != self.source_system
        {
            return Err(SourceAclDenyReason::ConnectorMismatch);
        }
        let Some(age) = now_ms.checked_sub(envelope.synced_at_ms) else {
            return Err(SourceAclDenyReason::Malformed);
        };
        if !valid_external_id(&envelope.source_object_id)
            || !valid_external_id(&envelope.acl_version)
            || !freshness_ttl_in_bounds(envelope.freshness_ttl_ms)
        {
            return Err(SourceAclDenyReason::Malformed);
        }
        if self
            .invalidated
            .get(&envelope.source_object_id)
            .is_some_and(|at| *at >= envelope.synced_at_ms)
        {
            return Err(SourceAclDenyReason::Revoked);
        }
        if age > envelope.freshness_ttl_ms.min(self.freshness_ttl_ms) {
            return Err(SourceAclDenyReason::Stale);
        }
        let grants = [&envelope.owners, &envelope.writers, &envelope.readers];
        if grants.iter().all(|list| list.is_empty()) {
            return Err(SourceAclDenyReason::MissingAcl);
        }
        let mut resolved = Vec::new();
        for (rank, list) in grants.into_iter().enumerate() {
            for id in list {
                resolved.push((rank, self.resolve(id)?));
            }
        }
        let mut containing = Vec::new();
        for id in &envelope.groups {
            let subject = self.resolve(id)?;
            if subject.kind != ExternalSubjectKind::Group {
                return Err(SourceAclDenyReason::UnmappedSubject);
            }
            containing.push(subject);
        }
        let mut required = BTreeSet::new();
        for label in &envelope.sensitivity_markings {
            if !valid_sensitivity_label(label) {
                return Err(SourceAclDenyReason::Malformed);
            }
            let marking = self
                .markings
                .get(label)
                .ok_or(SourceAclDenyReason::UnmappedLabel)?;
            required.insert(marking.clone());
        }
        let max_rank = match access {
            SourceAclAccess::Own => 0,
            SourceAclAccess::Write => 1,
            SourceAclAccess::Read => 2,
        };
        if !resolved
            .iter()
            .any(|(rank, subject)| *rank <= max_rank && self.covers(subject, principal))
        {
            return Err(SourceAclDenyReason::NotGranted);
        }
        if !containing.is_empty()
            && !containing
                .iter()
                .any(|subject| self.covers(subject, principal))
        {
            return Err(SourceAclDenyReason::OutsideGroups);
        }
        Ok(required)
    }

    fn resolve(&self, id: &str) -> Result<&Subject, SourceAclDenyReason> {
        if !valid_external_id(id) {
            return Err(SourceAclDenyReason::Malformed);
        }
        self.subjects
            .get(id)
            .ok_or(SourceAclDenyReason::UnmappedSubject)
    }

    fn covers(&self, subject: &Subject, principal: &str) -> bool {
        match subject.kind {
            ExternalSubjectKind::Principal => subject.key == principal,
            ExternalSubjectKind::Group => self
                .members
                .get(&subject.key)
                .is_some_and(|members| members.contains(principal)),
        }
    }
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::indexing_slicing, reason = "fixtures")]
mod tests {
    use std::collections::BTreeSet;

    use norn_ir::MarkingId;
    use serde_json::json;

    use super::{NornAuthz, SourceAclAccess as A, SourceAclDecision as D, SourceAclDirectory};

    use super::SourceAclDenyReason as R;

    #[test]
    fn strictest_wins_intersection_fails_closed_on_unknown_stale_and_revoked_acls() {
        let bind = |id: &str, kind: &str, key: &str| json!({"externalId": id, "kind": kind, "nornKey": key, "evidence": "ok"});
        let mapping = json!({"connectorId": "drive", "sourceSystem": "docs", "dataset": "files",
            "freshnessTtlMs": 500, "sourceObjectIdField": "id", "aclVersionField": "v", "syncedAtField": "at",
            "markings": [{"label": "Public", "marking": "pii.contact"}],
            "bindings": [bind("u-alice", "principal", "alice"), bind("u-bob", "principal", "bob"), bind("g-eng", "group", "eng")]});
        let mapping = serde_json::from_value(mapping).expect("mapping");
        let marking = BTreeSet::from([MarkingId("pii.contact".to_owned())]);
        crate::check_property(0..256_u16, |mask| {
            let flag = |bit: u16| mask & bit != 0;
            let mut directory = SourceAclDirectory::from_mapping(&mapping).expect("admitted");
            directory.set_group_members("eng", ["alice", "bob"].map(str::to_owned).into());
            if flag(1) {
                directory.invalidate("doc-1", 1000);
            }
            let mut envelope = json!({"connectorId": if flag(2) {"chat"} else {"drive"}, "sourceSystem":"docs","sourceObjectId":"doc-1","aclVersion":"7","syncedAtMs":1000,"freshnessTtlMs":900,
"readers":["g-eng"],"writers":["u-alice"],"groups":["g-eng"],"sensitivityMarkings":["Public"]});
            if flag(4) {
                envelope["owners"] = json!(["u-carol"]);
            }
            if flag(8) {
                envelope["readers"] = json!(["Everyone"]);
            }
            if flag(16) {
                envelope["groups"] = json!(["u-bob"]);
            }
            if flag(32) {
                envelope["sensitivityMarkings"] = json!(["secret"]);
            }
            if flag(64) {
                for key in ["owners", "readers", "writers"] {
                    envelope[key] = json!([]);
                }
            }
            let envelope = serde_json::from_value(envelope).expect("envelope");
            for who in ["alice", "bob"] {
                if flag(128) {
                    assert!(directory.revoke_membership("eng", who));
                }
                for now in [999, 1000, 1200, 1500, 1501] {
                    for access in [A::Own, A::Write, A::Read] {
                        let granted = matches!(access, A::Read) && !flag(128)
                            || who == "alice" && !matches!(access, A::Own);
                        let denial = [
                            (flag(2), R::ConnectorMismatch),
                            (now < 1000, R::Malformed),
                            (flag(1), R::Revoked),
                            (now > 1500, R::Stale),
                            (flag(64), R::MissingAcl),
                            (flag(4), R::UnmappedSubject),
                            (flag(8), R::Malformed),
                            (flag(16), R::UnmappedSubject),
                            (flag(32), R::UnmappedLabel),
                            (!granted, R::NotGranted),
                            (flag(128), R::OutsideGroups),
                        ]
                        .into_iter()
                        .find_map(|(fails, reason)| fails.then_some(reason));
                        let decision = directory.decide(&envelope, who, access, now);
                        assert_eq!(
                            decision,
                            denial.map_or_else(
                                || D::Allow {
                                    required_markings: marking.clone()
                                },
                                D::Deny
                            )
                        );
                        for norn in [NornAuthz::Allow, NornAuthz::Deny] {
                            for cleared in [BTreeSet::new(), marking.clone()] {
                                assert_eq!(
                                    super::effective_access(&decision, norn, &cleared).is_allow(),
                                    denial.is_none()
                                        && norn == NornAuthz::Allow
                                        && cleared == marking
                                );
                            }
                        }
                    }
                }
            }
        });
    }
}
