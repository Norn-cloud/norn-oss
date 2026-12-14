//! Strict membership-bounded visibility scope (`scope <= group_members`),
//! compiled Cedar policy enforcement via `norn-authz`, and pre-filtered
//! multimodal embedding search.

use std::collections::{BTreeMap, BTreeSet};

pub use norn_authz::ScopeKey;
use norn_authz::{
    AccessRequest, ActorKind, AuthzSchema, Binding, CapabilityGrant, DenyReason, Pdp, PdpDecision,
    ResourceInput, UnboundProfile, VerifiedPrincipal, compile,
};
use norn_ir::access::{
    AccessCondition, AccessIr, AccessRule, AccessScope, MARKING_RESOURCE_TYPE, MarkingCondition,
    REVEAL_ACTION, RoleCondition, ScopeDimension,
};
use norn_ir::{MarkingId, MarkingIr, MarkingSeverity, MaskPolicy, ObjectTypeName};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::gateway::{IntakeItemKind, MultimodalEmbedding};

const MARKING_CEDAR_SCHEMA: &str = r#"
namespace norn {
  entity Marking = {
    scope: Norn::Scope,
    id: String
  };
}
namespace Norn {
  entity Actor in [Role] = {
    scope: Scope
  };
  action "norn.reveal" appliesTo {
    principal: [Actor],
    resource: [norn::Marking],
    context: { scope: Scope }
  };
  action "norn.declassify" appliesTo {
    principal: [Actor],
    resource: [norn::Marking],
    context: { scope: Scope }
  };
}
"#;

/// Errors returned when constructing or enforcing membership-bounded group scopes.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum ScopeError {
    /// Group identifier could not be canonicalized to a safe non-empty slug.
    #[error("invalid WhatsApp group identifier `{0}`")]
    InvalidGroupId(String),
    /// Member identifier was empty or contained wildcard/control characters.
    #[error("invalid group member identifier `{0}`")]
    InvalidMemberId(String),
    /// Group scope requires at least one verified member in its roster.
    #[error("group scope `{0}` must contain at least one verified member")]
    EmptyRoster(String),
    /// Structural tenant scope requires a non-empty `org` dimension.
    #[error("tenant scope must specify a non-empty org dimension")]
    MissingOrgScope,
    /// Cedar schema or `AccessIR` compilation failed in `norn-authz`.
    #[error("Cedar policy compilation failed: {0}")]
    CedarCompile(String),
    /// Caller attempted to disclose group data wider than `group_members` without governed promotion.
    #[error(
        "refused to widen disclosure scope beyond `{group_scope}` for unauthorized principals: {unauthorized_principals:?}"
    )]
    ScopeWideningRefused {
        /// Canonical group scope URN (`whatsapp_group:<canonical_group_id>`).
        group_scope: String,
        /// Principals outside the group's verified member roster.
        unauthorized_principals: Vec<String>,
    },
    /// Embedding entry failed membership or vector validation.
    #[error("invalid membership-bounded index entry: {0}")]
    InvalidIndexEntry(String),
}

/// Verified principal identity of one `WhatsApp` group member.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct MemberId(String);

impl MemberId {
    /// Validate and construct a canonical member identifier.
    pub fn new(raw: impl AsRef<str>) -> Result<Self, ScopeError> {
        let trimmed = raw.as_ref().trim();
        if trimmed.is_empty()
            || trimmed == "*"
            || trimmed.chars().any(char::is_control)
            || trimmed.contains('"')
        {
            return Err(ScopeError::InvalidMemberId(raw.as_ref().to_owned()));
        }
        Ok(Self(trimmed.to_owned()))
    }

    /// Borrow the underlying member identifier string.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Canonical visibility scope derived from a `WhatsApp` group's verified member roster.
///
/// Enforces the core invariant `scope <= group_members` across messages,
/// extracted observations, `core.Evidence` media handles, and embeddings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupScope {
    /// Canonical lowercase group slug.
    pub canonical_group_id: String,
    /// Canonical visibility scope URN (`whatsapp_group:<canonical_group_id>`).
    pub scope_urn: String,
    /// Norn data marking identifier (`whatsapp_group.<slug>`).
    pub marking_id: MarkingId,
    /// Dedicated Cedar role granted exclusively to verified members of this group.
    pub member_role: String,
    /// Structural Norn tenant scope (`org`, `tenant`, `environment`, ...).
    pub tenant_scope: ScopeKey,
    /// Verified non-empty set of `WhatsApp` group members permitted to view data.
    pub members: BTreeSet<MemberId>,
}

impl GroupScope {
    /// Derive a canonical [`GroupScope`] from a group identifier, tenant scope, and verified roster.
    pub fn new(
        raw_group_id: &str,
        tenant_scope: ScopeKey,
        members: BTreeSet<MemberId>,
    ) -> Result<Self, ScopeError> {
        if tenant_scope.org.trim().is_empty() {
            return Err(ScopeError::MissingOrgScope);
        }
        let canonical_group_id = canonicalize_group_id(raw_group_id)?;
        if members.is_empty() {
            return Err(ScopeError::EmptyRoster(canonical_group_id));
        }
        let scope_urn = format!("whatsapp_group:{canonical_group_id}");
        let marking_segment = canonical_group_id.replace('-', "_");
        let marking_id = MarkingId(format!("whatsapp_group.{marking_segment}"));
        let member_role = format!("whatsapp_group:{canonical_group_id}:member");
        Ok(Self {
            canonical_group_id,
            scope_urn,
            marking_id,
            member_role,
            tenant_scope,
            members,
        })
    }

    /// Return `true` iff `member` belongs to this group's verified roster.
    #[must_use]
    pub fn contains_member(&self, member: &MemberId) -> bool {
        self.members.contains(member)
    }

    /// Return `true` iff every principal in `audience` is contained within `self.members`.
    #[must_use]
    pub fn covers_audience(&self, audience: &BTreeSet<MemberId>) -> bool {
        audience.is_subset(&self.members)
    }

    /// Emit the strict Norn [`MarkingIr`] tagging every artifact imported from this group.
    #[must_use]
    pub fn disclosure_marking(&self) -> MarkingIr {
        MarkingIr {
            id: self.marking_id.clone(),
            label: format!("WhatsApp Group Scope ({})", self.scope_urn),
            severity: MarkingSeverity::High,
            category: "whatsapp_group".to_owned(),
            mask: MaskPolicy::Refuse {},
        }
    }

    /// Emit the typed [`AccessIr`] policy restricting `norn.reveal` strictly to group members.
    #[must_use]
    pub fn access_ir_policy(&self) -> AccessIr {
        let dimensions = active_scope_dimensions(&self.tenant_scope);
        let rule_suffix = self.canonical_group_id.replace('-', "_");
        AccessIr::with_rules(
            format!("whatsapp_group_scope_{rule_suffix}"),
            vec![
                AccessRule {
                    rule_id: format!("reveal_{rule_suffix}"),
                    actions: vec![REVEAL_ACTION.to_owned()],
                    resource_type: ObjectTypeName(MARKING_RESOURCE_TYPE.to_owned()),
                    scope: AccessScope {
                        dimensions: dimensions.clone(),
                    },
                    all_of: vec![
                        AccessCondition::Role(RoleCondition {
                            any_of: vec![self.member_role.clone()],
                        }),
                        AccessCondition::Marking(MarkingCondition {
                            any_of: vec![self.marking_id.clone()],
                        }),
                    ],
                },
                AccessRule {
                    rule_id: format!("declassify_{rule_suffix}"),
                    actions: vec!["norn.declassify".to_owned()],
                    resource_type: ObjectTypeName(MARKING_RESOURCE_TYPE.to_owned()),
                    scope: AccessScope { dimensions },
                    all_of: vec![
                        AccessCondition::Role(RoleCondition {
                            any_of: vec![format!(
                                "whatsapp_group:{}:governed_promoter",
                                self.canonical_group_id
                            )],
                        }),
                        AccessCondition::Marking(MarkingCondition {
                            any_of: vec![self.marking_id.clone()],
                        }),
                    ],
                },
            ],
        )
    }

    /// Render an explicit auditable Cedar policy document enforcing `scope <= group_members`.
    #[must_use]
    pub fn render_cedar_policy(&self) -> String {
        let member_literals: Vec<String> = self
            .members
            .iter()
            .map(|member| format!("Norn::Actor::\"{}\"", member.as_str()))
            .collect();
        let member_set = member_literals.join(", ");
        format!(
            "permit (\n  principal in Norn::Role::\"{}\",\n  action == Norn::Action::\"norn.reveal\",\n  resource == norn::Marking::\"{}\"\n) when {{\n  principal.scope == resource.scope &&\n  context.scope == resource.scope &&\n  [{}].contains(principal)\n}};\n\nforbid (\n  principal,\n  action == Norn::Action::\"norn.reveal\",\n  resource == norn::Marking::\"{}\"\n) unless {{\n  principal in Norn::Role::\"{}\" &&\n  [{}].contains(principal)\n}};\n",
            self.member_role,
            self.marking_id.as_str(),
            member_set,
            self.marking_id.as_str(),
            self.member_role,
            member_set,
        )
    }

    /// Compile this group's [`AccessIr`] into a real [`norn_authz::Pdp`] enforcer.
    pub fn compile_enforcer(&self) -> Result<CedarScopeEnforcer, ScopeError> {
        let schema = AuthzSchema::from_projected_cedarschema(MARKING_CEDAR_SCHEMA)
            .map_err(|err| ScopeError::CedarCompile(err.to_string()))?;
        let access_ir = self.access_ir_policy();
        let policies = compile(&schema, &access_ir)
            .map_err(|err| ScopeError::CedarCompile(err.to_string()))?;
        let grants: Vec<CapabilityGrant> = self
            .members
            .iter()
            .map(|member| CapabilityGrant {
                subject_id: member.as_str().to_owned(),
                actor_kind: ActorKind::User,
                agent_session_id: None,
                scope: Some(self.tenant_scope.clone()),
                capabilities: vec![REVEAL_ACTION.to_owned()],
                binding: None,
            })
            .collect();
        let pdp =
            Pdp::new(policies, &grants).map_err(|err| ScopeError::CedarCompile(err.to_string()))?;
        Ok(CedarScopeEnforcer {
            group_scope: self.clone(),
            pdp,
        })
    }
}

/// Principal context presented by a caller attempting to read group-scoped artifacts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallerPrincipal {
    /// Authenticated caller subject identity.
    pub member_id: MemberId,
    /// Structural tenant scope bound to the caller's session.
    pub tenant_scope: ScopeKey,
    /// Cedar roles held by the caller.
    pub roles: Vec<String>,
}

impl CallerPrincipal {
    /// Construct a verified group-member caller holding the group's membership role.
    #[must_use]
    pub fn group_member(member_id: MemberId, group_scope: &GroupScope) -> Self {
        Self {
            member_id,
            tenant_scope: group_scope.tenant_scope.clone(),
            roles: vec![group_scope.member_role.clone()],
        }
    }

    /// Construct a non-member principal inside the same tenant scope (for negative tests).
    #[must_use]
    pub fn non_member(member_id: MemberId, tenant_scope: ScopeKey) -> Self {
        Self {
            member_id,
            tenant_scope,
            roles: vec!["tenant_viewer".to_owned()],
        }
    }
}

/// Reason a read or search request was denied by [`CedarScopeEnforcer`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScopeDenyReason {
    /// Caller identity is absent from the `WhatsApp` group's verified member roster.
    NotGroupMember,
    /// Caller tenant scope does not match the group's structural scope.
    TenantScopeMismatch,
    /// Compiled Cedar PDP in `norn-authz` denied the reveal check.
    CedarPolicyDenied(DenyReason),
}

/// Fail-closed authorization outcome from [`CedarScopeEnforcer`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScopeDecision {
    /// Caller is a verified group member and permitted by the compiled Cedar PDP.
    Allow,
    /// Caller is denied access; zero records may be disclosed.
    Deny(ScopeDenyReason),
}

impl ScopeDecision {
    /// Return `true` iff disclosure is permitted.
    #[must_use]
    pub const fn is_allow(self) -> bool {
        matches!(self, Self::Allow)
    }
}

/// Compiled Cedar PDP wrapper enforcing `scope <= group_members` at read time.
#[derive(Debug, Clone)]
pub struct CedarScopeEnforcer {
    group_scope: GroupScope,
    pdp: Pdp,
}

impl CedarScopeEnforcer {
    /// Borrow the underlying [`GroupScope`].
    #[must_use]
    pub const fn group_scope(&self) -> &GroupScope {
        &self.group_scope
    }

    /// Authorize whether `caller` may reveal messages, observations, evidence, or embeddings.
    #[must_use]
    pub fn authorize_read(&self, caller: &CallerPrincipal) -> ScopeDecision {
        if !self.group_scope.contains_member(&caller.member_id) {
            return ScopeDecision::Deny(ScopeDenyReason::NotGroupMember);
        }
        if caller.tenant_scope != self.group_scope.tenant_scope {
            return ScopeDecision::Deny(ScopeDenyReason::TenantScopeMismatch);
        }
        let verified = VerifiedPrincipal::new(
            caller.member_id.as_str(),
            ActorKind::User,
            None,
            caller.roles.clone(),
            BTreeMap::new(),
        );
        let request = AccessRequest::new(
            &verified,
            Some(caller.tenant_scope.clone()),
            REVEAL_ACTION,
            REVEAL_ACTION,
            ResourceInput {
                object_type: MARKING_RESOURCE_TYPE.to_owned(),
                id: self.group_scope.marking_id.as_str().to_owned(),
                scope: self.group_scope.tenant_scope.clone(),
                attributes: BTreeMap::new(),
            },
            BTreeMap::new(),
            Binding::Unbound(UnboundProfile::MarkingDecision),
        );
        match self.pdp.decide_marking(
            &request,
            self.group_scope.marking_id.as_str(),
            REVEAL_ACTION,
        ) {
            PdpDecision::Allow => ScopeDecision::Allow,
            PdpDecision::Deny(reason) => {
                ScopeDecision::Deny(ScopeDenyReason::CedarPolicyDenied(reason))
            }
        }
    }
}

/// Disclosure extent permitted by an explicit governed promotion record.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PromotionMode {
    /// Only redacted structured facts may leave the group scope.
    RedactedSummaryOnly,
    /// Full governed record explicitly declassified by an authorized approver.
    FullRecordAuthorized,
}

/// Governed declassification record required before widening visibility past `group_members`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GovernedPromotionRecord {
    /// Stable governed action or approval identifier.
    pub promotion_id: String,
    /// Group member who explicitly approved widening disclosure.
    pub approved_by: MemberId,
    /// Target visibility scope receiving the promoted artifact.
    pub target_scope_urn: String,
    /// Degree of redaction enforced during promotion.
    pub mode: PromotionMode,
    /// SHA-256 digest of the promoted artifact or evidence handle.
    pub evidence_sha256: String,
}

/// Fail-closed check refusing any disclosure wider than `group.members` without governed promotion.
pub fn verify_disclosure_scope(
    group: &GroupScope,
    requested_audience: &BTreeSet<MemberId>,
    promotion: Option<&GovernedPromotionRecord>,
) -> Result<(), ScopeError> {
    let unauthorized: Vec<String> = requested_audience
        .iter()
        .filter(|member| !group.contains_member(member))
        .map(|member| member.as_str().to_owned())
        .collect();
    if unauthorized.is_empty() {
        return Ok(());
    }
    let valid_promotion = promotion.is_some_and(|record| {
        !record.promotion_id.trim().is_empty()
            && !record.target_scope_urn.trim().is_empty()
            && !record.evidence_sha256.trim().is_empty()
            && group.contains_member(&record.approved_by)
    });
    if valid_promotion {
        Ok(())
    } else {
        Err(ScopeError::ScopeWideningRefused {
            group_scope: group.scope_urn.clone(),
            unauthorized_principals: unauthorized,
        })
    }
}

/// One indexed 768-dim multimodal embedding tagged with its mandatory membership scope.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BoundedEmbeddingEntry {
    /// Stable index entry identifier.
    pub entry_id: String,
    /// Source `WhatsApp` message identifier.
    pub message_id: String,
    /// Canonical visibility scope URN (`whatsapp_group:<canonical_group_id>`).
    pub group_scope_urn: String,
    /// Data marking identifier attached to this vector.
    pub marking_id: MarkingId,
    /// Exact verified member set allowed to search or observe this vector.
    pub allowed_members: BTreeSet<MemberId>,
    /// Classified intake item kind.
    pub kind: IntakeItemKind,
    /// SHA-256 provenance digest of the underlying message or media.
    pub evidence_sha256: String,
    /// Shared 768-dim `EmbeddingGemma 2` vector.
    pub embedding: MultimodalEmbedding,
}

/// One ranked search hit returned by [`MembershipBoundedIndex::search`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BoundedSearchHit {
    /// Indexed entry identifier.
    pub entry_id: String,
    /// Source `WhatsApp` message identifier.
    pub message_id: String,
    /// Canonical visibility scope URN.
    pub group_scope_urn: String,
    /// Classified item kind.
    pub kind: IntakeItemKind,
    /// SHA-256 provenance digest.
    pub evidence_sha256: String,
    /// Cosine similarity score in `[-1.0, 1.0]`.
    pub cosine_similarity: f64,
}

/// Serializable multimodal vector index that filters by `caller ∈ allowed_members` BEFORE scoring.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MembershipBoundedIndex {
    entries: Vec<BoundedEmbeddingEntry>,
}

impl BoundedEmbeddingEntry {
    fn is_visible_to(&self, caller: &MemberId) -> bool {
        self.allowed_members.contains(caller)
    }
}

impl MembershipBoundedIndex {
    /// Create an empty membership-bounded vector index.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            entries: Vec::new(),
        }
    }

    /// Insert a validated, scope-tagged multimodal embedding entry.
    pub fn insert(&mut self, entry: BoundedEmbeddingEntry) -> Result<(), ScopeError> {
        if entry.allowed_members.is_empty() {
            return Err(ScopeError::InvalidIndexEntry(
                "allowed_members must not be empty".to_owned(),
            ));
        }
        entry
            .embedding
            .validate()
            .map_err(|err| ScopeError::InvalidIndexEntry(err.to_string()))?;
        self.entries.push(entry);
        Ok(())
    }

    /// Count entries visible to `caller` without exposing unauthorized entries.
    #[must_use]
    pub fn visible_len_for(&self, caller: &MemberId) -> usize {
        self.entries
            .iter()
            .filter(|entry| entry.is_visible_to(caller))
            .count()
    }

    /// Search multimodal embeddings strictly within `caller`'s authorized membership scope.
    ///
    /// Membership filtering (`entry.is_visible_to(caller)`) executes
    /// BEFORE any cosine similarity computation, ranking, or truncation so
    /// non-members learn zero information (not even counts or scores).
    #[must_use]
    pub fn search(
        &self,
        caller: &MemberId,
        query: &MultimodalEmbedding,
        top_k: usize,
    ) -> Vec<BoundedSearchHit> {
        if top_k == 0 || query.validate().is_err() {
            return Vec::new();
        }
        let mut heap: std::collections::BinaryHeap<RankedEntry<'_>> =
            std::collections::BinaryHeap::with_capacity(top_k.min(self.entries.len()));
        for entry in self
            .entries
            .iter()
            .filter(|entry| entry.is_visible_to(caller))
        {
            let candidate = RankedEntry {
                score: entry.embedding.cosine_similarity(query),
                entry,
            };
            if heap.len() < top_k {
                heap.push(candidate);
            } else if heap.peek().is_some_and(|worst| candidate < *worst) {
                let _evicted = heap.pop();
                heap.push(candidate);
            }
        }
        heap.into_sorted_vec()
            .into_iter()
            .map(|ranked| BoundedSearchHit {
                entry_id: ranked.entry.entry_id.clone(),
                message_id: ranked.entry.message_id.clone(),
                group_scope_urn: ranked.entry.group_scope_urn.clone(),
                kind: ranked.entry.kind,
                evidence_sha256: ranked.entry.evidence_sha256.clone(),
                cosine_similarity: ranked.score,
            })
            .collect()
    }
}

struct RankedEntry<'a> {
    score: f64,
    entry: &'a BoundedEmbeddingEntry,
}

impl PartialEq for RankedEntry<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other).is_eq()
    }
}

impl Eq for RankedEntry<'_> {}

impl PartialOrd for RankedEntry<'_> {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for RankedEntry<'_> {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        other
            .score
            .total_cmp(&self.score)
            .then_with(|| self.entry.message_id.cmp(&other.entry.message_id))
    }
}

fn canonicalize_group_id(raw: &str) -> Result<String, ScopeError> {
    let mut slug = String::new();
    let mut prev_dash = false;
    for ch in raw.trim().chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if (ch == '-' || ch == '_' || ch.is_whitespace()) && !slug.is_empty() && !prev_dash {
            slug.push('-');
            prev_dash = true;
        }
    }
    let trimmed = slug.trim_matches('-').to_owned();
    let starts_with_letter = trimmed
        .chars()
        .next()
        .is_some_and(|ch| ch.is_ascii_lowercase());
    if trimmed.is_empty() || !starts_with_letter {
        return Err(ScopeError::InvalidGroupId(raw.to_owned()));
    }
    Ok(trimmed)
}

fn active_scope_dimensions(scope: &ScopeKey) -> Vec<ScopeDimension> {
    let mut dims = vec![ScopeDimension::Org];
    if scope.tenant.is_some() {
        dims.push(ScopeDimension::Tenant);
    }
    if scope.workspace.is_some() {
        dims.push(ScopeDimension::Workspace);
    }
    if scope.environment.is_some() {
        dims.push(ScopeDimension::Environment);
    }
    if scope.business_unit.is_some() {
        dims.push(ScopeDimension::BusinessUnit);
    }
    dims
}
