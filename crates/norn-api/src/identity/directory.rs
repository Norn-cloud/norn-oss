use std::collections::{BTreeMap, BTreeSet};

use http::StatusCode;
use norn_ir::MarkingId;
use norn_ir::mapping::source_acl::SourceAclEnvelope;
use norn_kernel::authz::{
    ActorKind, EffectiveAccess, NornAuthz, SourceAclAccess, SourceAclDenyReason,
    SourceAclDirectory, effective_access,
};

use super::scim::{
    SCIM_GROUP_SCHEMA, SCIM_LIST_SCHEMA, SCIM_USER_SCHEMA, ScimGroup, ScimGroupMember,
    ScimListQuery, ScimListResponse, ScimMeta, ScimPatchOp, ScimPatchOpKind, ScimUser,
    parse_member_filter_value, valid_scim_external_id, valid_scim_text,
};
use super::scim_auth::{BreakGlassRecoveryPolicy, BreakGlassRecoveryWitness, ScimSyncWitness};
use crate::policy::{LocalActor, SessionBinding};
use crate::principal::registry::{VerifiedTokenIdentity, is_valid_provider_id};
use crate::principal::{Principal, TIMER_ROLE};
use crate::refusal::{Refusal, codes};
use crate::scope::CellScope;

pub const DIRECTORY_ROLE_TABLE: &str = "cell-directory/1";

#[must_use]
pub fn canonical_principal_id(provider_id: &str, external_id: &str) -> String {
    format!("user:{provider_id}:{external_id}")
}

#[must_use]
pub fn scim_resource_id(provider_id: &str, external_id: &str) -> String {
    format!("{provider_id}__{external_id}")
}

fn valid_mapped_role(role: &str) -> bool {
    let bytes = role.as_bytes();
    let Some(&first) = bytes.first() else {
        return false;
    };
    bytes.len() <= 128
        && first.is_ascii_alphanumeric()
        && bytes
            .iter()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
        && role != TIMER_ROLE
        && !role.starts_with("norn.")
}

fn directory_denied() -> Refusal {
    Refusal::new(
        StatusCode::FORBIDDEN,
        codes::AUTHZ_DENIED,
        "the request is not authorized",
        "the principal has no active directory access or mapped role in this cell",
    )
}

fn last_owner_refusal() -> Refusal {
    Refusal::new(
        StatusCode::CONFLICT,
        codes::LAST_KEEPER,
        "At least one active owner authentication path must remain enabled.",
        "this change would deactivate or remove the last active owner; supply a verified break-glass recovery witness or assign another active owner first",
    )
}

fn not_found(detail: &str) -> Refusal {
    Refusal::new(
        StatusCode::NOT_FOUND,
        codes::OBJECT_NOT_FOUND,
        "SCIM resource not found",
        detail,
    )
}

fn conflict(detail: &str) -> Refusal {
    Refusal::new(
        StatusCode::CONFLICT,
        "scim.conflict",
        "SCIM resource already exists",
        detail,
    )
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MappedGroupRole {
    norn_group_key: String,
    roles: BTreeSet<String>,
    clearances: BTreeSet<MarkingId>,
}

impl MappedGroupRole {
    #[must_use]
    pub fn norn_group_key(&self) -> &str {
        &self.norn_group_key
    }

    #[must_use]
    pub const fn roles(&self) -> &BTreeSet<String> {
        &self.roles
    }

    #[must_use]
    pub const fn clearances(&self) -> &BTreeSet<MarkingId> {
        &self.clearances
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DirectoryRoleMapping {
    mappings: BTreeMap<(String, String), MappedGroupRole>,
}

impl DirectoryRoleMapping {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn admit_group_mapping(
        &mut self,
        provider_id: &str,
        external_group_id: &str,
        norn_group_key: &str,
        roles: BTreeSet<String>,
        clearances: BTreeSet<MarkingId>,
    ) -> Result<(), Refusal> {
        if !is_valid_provider_id(provider_id)
            || !valid_scim_external_id(external_group_id)
            || !norn_ir::mapping::source_acl::valid_external_id(norn_group_key)
        {
            return Err(Refusal::invalid(
                "group role mapping requires exact provider_id, external_group_id, and norn_group_key",
            ));
        }
        if roles.is_empty() || !roles.iter().all(|role| valid_mapped_role(role)) {
            return Err(Refusal::invalid(
                "group role mapping requires at least one valid non-reserved Norn role",
            ));
        }
        let key = (provider_id.to_owned(), external_group_id.to_owned());
        if self.mappings.contains_key(&key) {
            return Err(conflict(
                "a mapping already exists for this provider and external group",
            ));
        }
        self.mappings.insert(
            key,
            MappedGroupRole {
                norn_group_key: norn_group_key.to_owned(),
                roles,
                clearances,
            },
        );
        Ok(())
    }

    #[must_use]
    pub fn get(&self, provider_id: &str, external_group_id: &str) -> Option<&MappedGroupRole> {
        self.mappings
            .get(&(provider_id.to_owned(), external_group_id.to_owned()))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccountStatus {
    Active,
    Deactivated { at_secs: u64 },
    Deleted { at_secs: u64 },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirectoryUser {
    id: String,
    provider_id: String,
    external_id: String,
    principal_id: String,
    user_name: String,
    display_name: Option<String>,
    status: AccountStatus,
    revocation_epoch: u64,
    min_token_iat_secs: u64,
    version: u64,
}

impl DirectoryUser {
    #[must_use]
    pub fn id(&self) -> &str {
        &self.id
    }

    #[must_use]
    pub fn provider_id(&self) -> &str {
        &self.provider_id
    }

    #[must_use]
    pub fn external_id(&self) -> &str {
        &self.external_id
    }

    #[must_use]
    pub fn principal_id(&self) -> &str {
        &self.principal_id
    }

    #[must_use]
    pub const fn status(&self) -> AccountStatus {
        self.status
    }

    #[must_use]
    pub const fn revocation_epoch(&self) -> u64 {
        self.revocation_epoch
    }

    #[must_use]
    pub const fn min_token_iat_secs(&self) -> u64 {
        self.min_token_iat_secs
    }

    #[must_use]
    pub fn to_scim(&self) -> ScimUser {
        ScimUser {
            schemas: vec![SCIM_USER_SCHEMA.to_owned()],
            id: Some(self.id.clone()),
            external_id: self.external_id.clone(),
            user_name: self.user_name.clone(),
            display_name: self.display_name.clone(),
            name: None,
            emails: Vec::new(),
            active: self.status == AccountStatus::Active,
            meta: Some(ScimMeta {
                resource_type: "User".to_owned(),
                version: Some(format!("W/\"{}\"", self.version)),
            }),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirectoryGroup {
    id: String,
    provider_id: String,
    external_id: String,
    display_name: String,
    member_user_ids: BTreeSet<String>,
    version: u64,
}

impl DirectoryGroup {
    #[must_use]
    pub fn id(&self) -> &str {
        &self.id
    }

    #[must_use]
    pub fn provider_id(&self) -> &str {
        &self.provider_id
    }

    #[must_use]
    pub fn external_id(&self) -> &str {
        &self.external_id
    }

    #[must_use]
    pub const fn member_user_ids(&self) -> &BTreeSet<String> {
        &self.member_user_ids
    }

    #[must_use]
    pub fn to_scim(&self) -> ScimGroup {
        ScimGroup {
            schemas: vec![SCIM_GROUP_SCHEMA.to_owned()],
            id: Some(self.id.clone()),
            external_id: self.external_id.clone(),
            display_name: self.display_name.clone(),
            members: self
                .member_user_ids
                .iter()
                .map(|member| ScimGroupMember {
                    value: member.clone(),
                    display: None,
                    member_type: Some("User".to_owned()),
                })
                .collect(),
            meta: Some(ScimMeta {
                resource_type: "Group".to_owned(),
                version: Some(format!("W/\"{}\"", self.version)),
            }),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BreakGlassAuditEntry {
    pub operator_id: String,
    pub reason: String,
    pub target_resource: String,
    pub at_secs: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedDirectoryPrincipal {
    pub principal: Principal,
    pub revocation_epoch: u64,
    pub clearances: BTreeSet<MarkingId>,
}

fn conflict_uniqueness(detail: &str) -> Refusal {
    Refusal::new(
        StatusCode::CONFLICT,
        "scim.uniqueness",
        detail,
        "the requested SCIM userName is already assigned to another user",
    )
}

#[derive(Default)]
pub struct IdentityDirectory {
    users: BTreeMap<String, DirectoryUser>,
    user_id_by_principal: BTreeMap<String, String>,
    groups: BTreeMap<String, DirectoryGroup>,
    role_mapping: DirectoryRoleMapping,
    source_acls: BTreeMap<String, SourceAclDirectory>,
    principal_source_objects: BTreeMap<(String, String), BTreeSet<String>>,
    revocation_epoch: u64,
    break_glass_policy: Option<BreakGlassRecoveryPolicy>,
    break_glass_audit: Vec<BreakGlassAuditEntry>,
}

#[derive(Debug, Clone, Copy)]
pub struct SourceAccessQuery<'a> {
    pub connector_id: &'a str,
    pub envelope: &'a SourceAclEnvelope,
    pub principal_id: &'a str,
    pub access: SourceAclAccess,
    pub norn: NornAuthz,
    pub cleared: &'a BTreeSet<MarkingId>,
    pub now_ms: u64,
}

impl IdentityDirectory {
    #[must_use]
    pub fn new(role_mapping: DirectoryRoleMapping) -> Self {
        Self {
            role_mapping,
            ..Self::default()
        }
    }

    pub fn set_break_glass_policy(&mut self, policy: BreakGlassRecoveryPolicy) {
        self.break_glass_policy = Some(policy);
    }

    #[must_use]
    pub const fn break_glass_policy(&self) -> Option<&BreakGlassRecoveryPolicy> {
        self.break_glass_policy.as_ref()
    }

    #[must_use]
    pub fn break_glass_audit(&self) -> &[BreakGlassAuditEntry] {
        &self.break_glass_audit
    }

    #[must_use]
    pub const fn revocation_epoch(&self) -> u64 {
        self.revocation_epoch
    }

    #[must_use]
    pub const fn role_mapping(&self) -> &DirectoryRoleMapping {
        &self.role_mapping
    }

    pub fn admit_group_mapping(
        &mut self,
        provider_id: &str,
        external_group_id: &str,
        norn_group_key: &str,
        roles: BTreeSet<String>,
        clearances: BTreeSet<MarkingId>,
    ) -> Result<(), Refusal> {
        self.role_mapping.admit_group_mapping(
            provider_id,
            external_group_id,
            norn_group_key,
            roles,
            clearances,
        )?;
        self.sync_norn_group_to_source_acls(norn_group_key, &[]);
        Ok(())
    }

    pub fn attach_source_acl_directory(
        &mut self,
        connector_id: impl Into<String>,
        mut directory: SourceAclDirectory,
    ) {
        for user in self.users.values() {
            if user.status != AccountStatus::Active {
                directory.revoke_principal(&user.principal_id);
            }
        }
        let mut by_norn_group: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for group in self.groups.values() {
            if let Some(mapped) = self
                .role_mapping
                .get(&group.provider_id, &group.external_id)
            {
                let slot = by_norn_group
                    .entry(mapped.norn_group_key.clone())
                    .or_default();
                for user_id in &group.member_user_ids {
                    if let Some(user) = self.users.get(user_id)
                        && user.status == AccountStatus::Active
                    {
                        slot.insert(user.principal_id.clone());
                    }
                }
            }
        }
        for (group_key, members) in by_norn_group {
            directory.set_group_members(&group_key, members);
        }
        self.source_acls.insert(connector_id.into(), directory);
    }

    pub fn track_principal_source_object(
        &mut self,
        connector_id: &str,
        principal_id: &str,
        source_object_id: &str,
    ) {
        self.principal_source_objects
            .entry((connector_id.to_owned(), principal_id.to_owned()))
            .or_default()
            .insert(source_object_id.to_owned());
    }

    pub fn invalidate_source_object(
        &mut self,
        connector_id: &str,
        source_object_id: &str,
        at_ms: u64,
    ) -> bool {
        let Some(dir) = self.source_acls.get_mut(connector_id) else {
            return false;
        };
        dir.invalidate(source_object_id, at_ms);
        true
    }

    #[must_use]
    pub fn source_acl_directory(&self, connector_id: &str) -> Option<&SourceAclDirectory> {
        self.source_acls.get(connector_id)
    }

    #[must_use]
    pub fn decide_source_access(&self, query: &SourceAccessQuery<'_>) -> EffectiveAccess {
        if let Some(user) = self.user_by_principal(query.principal_id)
            && user.status != AccountStatus::Active
        {
            return EffectiveAccess::SourceDenied(SourceAclDenyReason::Revoked);
        }
        let Some(dir) = self.source_acls.get(query.connector_id) else {
            return EffectiveAccess::SourceDenied(SourceAclDenyReason::InvalidMapping);
        };
        let decision = dir.decide(
            query.envelope,
            query.principal_id,
            query.access,
            query.now_ms,
        );
        effective_access(&decision, query.norn, query.cleared)
    }

    #[must_use]
    pub fn user_by_principal(&self, principal_id: &str) -> Option<&DirectoryUser> {
        let id = self.user_id_by_principal.get(principal_id)?;
        self.users.get(id)
    }

    #[must_use]
    pub fn user_by_id(&self, user_id: &str) -> Option<&DirectoryUser> {
        self.users.get(user_id)
    }

    #[must_use]
    pub fn group_by_id(&self, group_id: &str) -> Option<&DirectoryGroup> {
        self.groups.get(group_id)
    }

    #[must_use]
    pub fn principal_revocation_epoch(&self, principal_id: &str) -> Option<u64> {
        self.user_by_principal(principal_id)
            .map(DirectoryUser::revocation_epoch)
    }

    #[must_use]
    pub fn check_principal_active(&self, principal_id: &str, iat: u64) -> bool {
        let Some(user) = self.user_by_principal(principal_id) else {
            return true;
        };
        user.status == AccountStatus::Active && iat >= user.min_token_iat_secs
    }

    #[must_use]
    pub fn effective_authority_for_user(
        &self,
        user: &DirectoryUser,
    ) -> (BTreeSet<String>, BTreeSet<MarkingId>) {
        if user.status != AccountStatus::Active {
            return (BTreeSet::new(), BTreeSet::new());
        }
        let mut roles = BTreeSet::new();
        let mut clearances = BTreeSet::new();
        for group in self.groups.values() {
            if group.provider_id != user.provider_id || !group.member_user_ids.contains(&user.id) {
                continue;
            }
            if let Some(mapped) = self
                .role_mapping
                .get(&group.provider_id, &group.external_id)
            {
                roles.extend(mapped.roles.iter().cloned());
                clearances.extend(mapped.clearances.iter().cloned());
            }
        }
        (roles, clearances)
    }

    #[must_use]
    pub fn active_owner_count(&self) -> usize {
        self.users
            .values()
            .filter(|user| {
                user.status == AccountStatus::Active
                    && self.effective_authority_for_user(user).0.contains("owner")
            })
            .count()
    }

    fn active_owners_excluding_user(&self, excluded_user_id: &str) -> usize {
        self.users
            .values()
            .filter(|user| {
                user.id != excluded_user_id
                    && user.status == AccountStatus::Active
                    && self.effective_authority_for_user(user).0.contains("owner")
            })
            .count()
    }

    fn active_owners_with_group_members(
        &self,
        target_group_id: &str,
        next_members: Option<&BTreeSet<String>>,
    ) -> usize {
        self.users
            .values()
            .filter(|user| {
                if user.status != AccountStatus::Active {
                    return false;
                }
                self.groups.values().any(|group| {
                    if group.provider_id != user.provider_id {
                        return false;
                    }
                    let is_member = if group.id == target_group_id {
                        next_members.is_some_and(|members| members.contains(&user.id))
                    } else {
                        group.member_user_ids.contains(&user.id)
                    };
                    is_member
                        && self
                            .role_mapping
                            .get(&group.provider_id, &group.external_id)
                            .is_some_and(|mapped| mapped.roles.contains("owner"))
                })
            })
            .count()
    }

    fn enforce_owner_break_glass(
        &mut self,
        remaining_owners: usize,
        target_resource: &str,
        now_secs: u64,
        break_glass: Option<&BreakGlassRecoveryWitness>,
    ) -> Result<(), Refusal> {
        if self.active_owner_count() == 0 || remaining_owners > 0 {
            return Ok(());
        }
        let Some(witness) = break_glass else {
            return Err(last_owner_refusal());
        };
        self.break_glass_audit.push(BreakGlassAuditEntry {
            operator_id: witness.operator_id().to_owned(),
            reason: witness.reason().to_owned(),
            target_resource: target_resource.to_owned(),
            at_secs: now_secs,
        });
        Ok(())
    }

    pub fn resolve_oidc_principal(
        &self,
        provider_id: &str,
        subject: &str,
        iat: u64,
        auth_method: &str,
        cell: &CellScope,
        environment_id: Option<String>,
    ) -> Result<ResolvedDirectoryPrincipal, Refusal> {
        let principal_id = canonical_principal_id(provider_id, subject);
        let user = self
            .user_by_principal(&principal_id)
            .ok_or_else(directory_denied)?;
        if user.status != AccountStatus::Active || iat < user.min_token_iat_secs {
            return Err(directory_denied());
        }
        let (roles, clearances) = self.effective_authority_for_user(user);
        if roles.is_empty() {
            return Err(directory_denied());
        }
        let principal = Principal {
            subject_id: user.principal_id.clone(),
            actor_kind: ActorKind::User,
            org_id: cell.org_id.clone(),
            environment_id,
            roles: roles.into_iter().collect(),
            auth_method: auth_method.to_owned(),
            role_table: DIRECTORY_ROLE_TABLE,
            accountable_person: None,
            responsible_person: None,
            attributes: BTreeMap::new(),
        };
        Ok(ResolvedDirectoryPrincipal {
            principal,
            revocation_epoch: user.revocation_epoch,
            clearances,
        })
    }

    pub fn authorize_session(
        &self,
        identity: &VerifiedTokenIdentity,
    ) -> Result<LocalActor, Refusal> {
        let principal = identity.principal();
        let user = self
            .user_by_principal(&principal.subject_id)
            .ok_or_else(directory_denied)?;
        if user.status != AccountStatus::Active
            || user.revocation_epoch != identity.revocation_epoch()
            || identity.issued_at() < user.min_token_iat_secs
        {
            return Err(directory_denied());
        }
        let (live_roles, _) = self.effective_authority_for_user(user);
        if live_roles.is_empty() {
            return Err(directory_denied());
        }
        let claimed: BTreeSet<&str> = principal.roles.iter().map(String::as_str).collect();
        let live: BTreeSet<&str> = live_roles.iter().map(String::as_str).collect();
        if claimed != live {
            return Err(directory_denied());
        }
        Ok(
            LocalActor::from_principal(principal).with_session_binding(SessionBinding::directory(
                user.revocation_epoch,
                identity.issued_at(),
            )),
        )
    }

    #[must_use]
    pub fn authorize_live_actor(&self, actor: &LocalActor, strict_directory_users: bool) -> bool {
        let Some(user) = self.user_by_principal(&actor.user_id) else {
            return !(strict_directory_users && actor.user_id.starts_with("user:"));
        };
        if user.status != AccountStatus::Active {
            return false;
        }
        let Some(binding) = actor.session_binding() else {
            return false;
        };
        if binding.issuer().is_some()
            || user.revocation_epoch != binding.revocation_epoch()
            || binding.token_iat_secs() < user.min_token_iat_secs
        {
            return false;
        }
        let (live_roles, _) = self.effective_authority_for_user(user);
        !live_roles.is_empty()
            && !actor.roles.is_empty()
            && actor.roles.iter().all(|role| live_roles.contains(role))
    }

    fn has_conflicting_user_name(
        &self,
        provider_id: &str,
        user_name: &str,
        excluding_user_id: Option<&str>,
    ) -> bool {
        self.users.values().any(|existing| {
            existing.provider_id == provider_id
                && !matches!(existing.status, AccountStatus::Deleted { .. })
                && excluding_user_id != Some(existing.id.as_str())
                && existing.user_name.eq_ignore_ascii_case(user_name)
        })
    }

    pub fn create_user(
        &mut self,
        witness: &ScimSyncWitness,
        user: &ScimUser,
        now_secs: u64,
        now_ms: u64,
    ) -> Result<ScimUser, Refusal> {
        witness.verify_live()?;
        self.create_user_for_provider(witness.provider_id(), user, now_secs, now_ms)
    }

    pub(crate) fn create_user_for_provider(
        &mut self,
        provider_id: &str,
        user: &ScimUser,
        now_secs: u64,
        now_ms: u64,
    ) -> Result<ScimUser, Refusal> {
        user.validate()?;
        let id = scim_resource_id(provider_id, &user.external_id);
        let (prior_epoch, prior_min_iat, prior_version) = match self.users.get(&id) {
            Some(existing) if matches!(existing.status, AccountStatus::Deleted { .. }) => (
                existing.revocation_epoch.saturating_add(1),
                existing.min_token_iat_secs.max(now_secs.saturating_add(1)),
                existing.version.saturating_add(1),
            ),
            Some(_) => {
                return Err(conflict(
                    "user already exists for this provider and externalId",
                ));
            }
            None => (
                0,
                if user.active {
                    0
                } else {
                    now_secs.saturating_add(1)
                },
                1,
            ),
        };
        if self.has_conflicting_user_name(provider_id, &user.user_name, Some(&id)) {
            return Err(conflict_uniqueness(
                "userName already exists for this provider",
            ));
        }
        let principal_id = canonical_principal_id(provider_id, &user.external_id);
        let status = if user.active {
            AccountStatus::Active
        } else {
            AccountStatus::Deactivated { at_secs: now_secs }
        };
        let min_token_iat_secs = if user.active {
            prior_min_iat
        } else {
            prior_min_iat.max(now_secs.saturating_add(1))
        };
        let record = DirectoryUser {
            id: id.clone(),
            provider_id: provider_id.to_owned(),
            external_id: user.external_id.clone(),
            principal_id: principal_id.clone(),
            user_name: user.user_name.clone(),
            display_name: user.display_name.clone(),
            status,
            revocation_epoch: prior_epoch,
            min_token_iat_secs,
            version: prior_version,
        };
        let response = record.to_scim();
        self.user_id_by_principal
            .insert(principal_id.clone(), id.clone());
        self.users.insert(id, record);
        if user.active {
            if prior_epoch > 0 {
                self.reinstate_principal_in_source_acls(&principal_id);
            }
        } else {
            self.revoke_principal_in_source_acls(&principal_id, now_ms);
        }
        Ok(response)
    }

    pub fn get_user(&self, witness: &ScimSyncWitness, user_id: &str) -> Result<ScimUser, Refusal> {
        witness.verify_live()?;
        let user = self
            .users
            .get(user_id)
            .filter(|user| !matches!(user.status, AccountStatus::Deleted { .. }))
            .ok_or_else(|| not_found("SCIM user does not exist"))?;
        if user.provider_id != witness.provider_id() {
            return Err(directory_denied());
        }
        Ok(user.to_scim())
    }

    pub fn list_users(
        &self,
        witness: &ScimSyncWitness,
        query: &ScimListQuery,
    ) -> Result<ScimListResponse<ScimUser>, Refusal> {
        witness.verify_live()?;
        let provider_id = witness.provider_id();
        let matched: Vec<ScimUser> = self
            .users
            .values()
            .filter(|user| {
                user.provider_id == provider_id
                    && !matches!(user.status, AccountStatus::Deleted { .. })
            })
            .map(DirectoryUser::to_scim)
            .filter(|scim| {
                query
                    .filter
                    .as_ref()
                    .is_none_or(|filter| filter.matches_user(scim))
            })
            .collect();
        let total_results = matched.len();
        let start_index = query.start_index.max(1);
        let offset = start_index.saturating_sub(1);
        let resources: Vec<ScimUser> = matched.into_iter().skip(offset).take(query.count).collect();
        let items_per_page = resources.len();
        Ok(ScimListResponse {
            schemas: vec![SCIM_LIST_SCHEMA.to_owned()],
            total_results,
            start_index,
            items_per_page,
            resources,
        })
    }

    pub fn replace_user(
        &mut self,
        witness: &ScimSyncWitness,
        user_id: &str,
        replacement: &ScimUser,
        now_secs: u64,
        now_ms: u64,
        break_glass: Option<&BreakGlassRecoveryWitness>,
    ) -> Result<ScimUser, Refusal> {
        witness.verify_live()?;
        replacement.validate()?;
        let (provider_id, external_id, was_active) = {
            let existing = self
                .users
                .get(user_id)
                .filter(|user| !matches!(user.status, AccountStatus::Deleted { .. }))
                .ok_or_else(|| not_found("SCIM user does not exist"))?;
            if existing.provider_id != witness.provider_id() {
                return Err(directory_denied());
            }
            (
                existing.provider_id.clone(),
                existing.external_id.clone(),
                existing.status == AccountStatus::Active,
            )
        };
        if replacement.external_id != external_id {
            return Err(Refusal::invalid(
                "SCIM User externalId is immutable and cannot be changed",
            ));
        }
        if self.has_conflicting_user_name(&provider_id, &replacement.user_name, Some(user_id)) {
            return Err(conflict_uniqueness(
                "userName already exists for this provider",
            ));
        }
        if was_active && !replacement.active {
            let remaining = self.active_owners_excluding_user(user_id);
            self.enforce_owner_break_glass(remaining, user_id, now_secs, break_glass)?;
        }
        let principal_id = canonical_principal_id(&provider_id, &external_id);
        let Some(existing) = self.users.get_mut(user_id) else {
            return Err(not_found("SCIM user does not exist"));
        };
        existing.user_name.clone_from(&replacement.user_name);
        existing.display_name.clone_from(&replacement.display_name);
        existing.version = existing.version.saturating_add(1);
        if was_active && !replacement.active {
            existing.status = AccountStatus::Deactivated { at_secs: now_secs };
            existing.revocation_epoch = existing.revocation_epoch.saturating_add(1);
            existing.min_token_iat_secs =
                existing.min_token_iat_secs.max(now_secs.saturating_add(1));
            let response = existing.to_scim();
            self.revocation_epoch = self.revocation_epoch.saturating_add(1);
            self.revoke_principal_in_source_acls(&principal_id, now_ms);
            return Ok(response);
        }
        if !was_active && replacement.active {
            existing.status = AccountStatus::Active;
            existing.revocation_epoch = existing.revocation_epoch.saturating_add(1);
            let response = existing.to_scim();
            self.revocation_epoch = self.revocation_epoch.saturating_add(1);
            self.reinstate_principal_in_source_acls(&principal_id);
            return Ok(response);
        }
        Ok(existing.to_scim())
    }

    pub fn patch_user(
        &mut self,
        witness: &ScimSyncWitness,
        user_id: &str,
        patch: &ScimPatchOp,
        now_secs: u64,
        now_ms: u64,
        break_glass: Option<&BreakGlassRecoveryWitness>,
    ) -> Result<ScimUser, Refusal> {
        witness.verify_live()?;
        patch.validate()?;
        let current = {
            let existing = self
                .users
                .get(user_id)
                .filter(|user| !matches!(user.status, AccountStatus::Deleted { .. }))
                .ok_or_else(|| not_found("SCIM user does not exist"))?;
            if existing.provider_id != witness.provider_id() {
                return Err(directory_denied());
            }
            existing.to_scim()
        };
        let mut next = current;
        for op in &patch.operations {
            apply_user_patch_op(&mut next, op)?;
        }
        self.replace_user(witness, user_id, &next, now_secs, now_ms, break_glass)
    }

    pub fn delete_user(
        &mut self,
        witness: &ScimSyncWitness,
        user_id: &str,
        now_secs: u64,
        now_ms: u64,
        break_glass: Option<&BreakGlassRecoveryWitness>,
    ) -> Result<(), Refusal> {
        witness.verify_live()?;
        let (provider_id, principal_id, was_active) = {
            let existing = self
                .users
                .get(user_id)
                .filter(|user| !matches!(user.status, AccountStatus::Deleted { .. }))
                .ok_or_else(|| not_found("SCIM user does not exist"))?;
            if existing.provider_id != witness.provider_id() {
                return Err(directory_denied());
            }
            (
                existing.provider_id.clone(),
                existing.principal_id.clone(),
                existing.status == AccountStatus::Active,
            )
        };
        if was_active {
            let remaining = self.active_owners_excluding_user(user_id);
            self.enforce_owner_break_glass(remaining, user_id, now_secs, break_glass)?;
        }
        let mut affected_groups = Vec::new();
        for group in self.groups.values_mut() {
            if group.provider_id == provider_id && group.member_user_ids.remove(user_id) {
                group.version = group.version.saturating_add(1);
                affected_groups.push(group.external_id.clone());
            }
        }
        if let Some(existing) = self.users.get_mut(user_id) {
            existing.status = AccountStatus::Deleted { at_secs: now_secs };
            existing.revocation_epoch = existing.revocation_epoch.saturating_add(1);
            existing.min_token_iat_secs =
                existing.min_token_iat_secs.max(now_secs.saturating_add(1));
            existing.version = existing.version.saturating_add(1);
        }
        self.revocation_epoch = self.revocation_epoch.saturating_add(1);
        for external_group_id in affected_groups {
            if let Some(mapped) = self.role_mapping.get(&provider_id, &external_group_id) {
                let norn_group = mapped.norn_group_key.clone();
                self.sync_norn_group_to_source_acls(
                    &norn_group,
                    std::slice::from_ref(&principal_id),
                );
            }
        }
        self.revoke_principal_in_source_acls(&principal_id, now_ms);
        Ok(())
    }

    fn resolve_member_user_id(
        &self,
        provider_id: &str,
        raw_value: &str,
    ) -> Result<String, Refusal> {
        if let Some(user) = self
            .users
            .get(raw_value)
            .filter(|user| !matches!(user.status, AccountStatus::Deleted { .. }))
        {
            if user.provider_id != provider_id {
                return Err(directory_denied());
            }
            return Ok(user.id.clone());
        }
        let candidate = scim_resource_id(provider_id, raw_value);
        if let Some(user) = self
            .users
            .get(&candidate)
            .filter(|user| !matches!(user.status, AccountStatus::Deleted { .. }))
            && user.provider_id == provider_id
        {
            return Ok(user.id.clone());
        }
        Err(Refusal::invalid(format!(
            "SCIM group member `{raw_value}` does not match a provisioned user for this provider"
        )))
    }

    pub fn create_group(
        &mut self,
        witness: &ScimSyncWitness,
        group: &ScimGroup,
        _now_secs: u64,
        _now_ms: u64,
    ) -> Result<ScimGroup, Refusal> {
        witness.verify_live()?;
        self.create_group_for_provider(witness.provider_id(), group)
    }

    pub(crate) fn create_group_for_provider(
        &mut self,
        provider_id: &str,
        group: &ScimGroup,
    ) -> Result<ScimGroup, Refusal> {
        group.validate()?;
        let id = scim_resource_id(provider_id, &group.external_id);
        if self.groups.contains_key(&id) {
            return Err(conflict(
                "group already exists for this provider and externalId",
            ));
        }
        let mut member_user_ids = BTreeSet::new();
        for member in &group.members {
            let resolved = self.resolve_member_user_id(provider_id, &member.value)?;
            member_user_ids.insert(resolved);
        }
        let record = DirectoryGroup {
            id: id.clone(),
            provider_id: provider_id.to_owned(),
            external_id: group.external_id.clone(),
            display_name: group.display_name.clone(),
            member_user_ids,
            version: 1,
        };
        let response = record.to_scim();
        self.groups.insert(id, record);
        if let Some(mapped) = self.role_mapping.get(provider_id, &group.external_id) {
            let norn_group = mapped.norn_group_key.clone();
            self.sync_norn_group_to_source_acls(&norn_group, &[]);
        }
        Ok(response)
    }

    pub fn get_group(
        &self,
        witness: &ScimSyncWitness,
        group_id: &str,
    ) -> Result<ScimGroup, Refusal> {
        witness.verify_live()?;
        let group = self
            .groups
            .get(group_id)
            .ok_or_else(|| not_found("SCIM group does not exist"))?;
        if group.provider_id != witness.provider_id() {
            return Err(directory_denied());
        }
        Ok(group.to_scim())
    }

    pub fn list_groups(
        &self,
        witness: &ScimSyncWitness,
        query: &ScimListQuery,
    ) -> Result<ScimListResponse<ScimGroup>, Refusal> {
        witness.verify_live()?;
        let provider_id = witness.provider_id();
        let matched: Vec<ScimGroup> = self
            .groups
            .values()
            .filter(|group| group.provider_id == provider_id)
            .map(DirectoryGroup::to_scim)
            .filter(|scim| {
                query
                    .filter
                    .as_ref()
                    .is_none_or(|filter| filter.matches_group(scim))
            })
            .collect();
        let total_results = matched.len();
        let start_index = query.start_index.max(1);
        let offset = start_index.saturating_sub(1);
        let resources: Vec<ScimGroup> =
            matched.into_iter().skip(offset).take(query.count).collect();
        let items_per_page = resources.len();
        Ok(ScimListResponse {
            schemas: vec![SCIM_LIST_SCHEMA.to_owned()],
            total_results,
            start_index,
            items_per_page,
            resources,
        })
    }

    pub fn replace_group(
        &mut self,
        witness: &ScimSyncWitness,
        group_id: &str,
        replacement: &ScimGroup,
        now_secs: u64,
        _now_ms: u64,
        break_glass: Option<&BreakGlassRecoveryWitness>,
    ) -> Result<ScimGroup, Refusal> {
        witness.verify_live()?;
        replacement.validate()?;
        let (provider_id, external_id, previous_members) = {
            let existing = self
                .groups
                .get(group_id)
                .ok_or_else(|| not_found("SCIM group does not exist"))?;
            if existing.provider_id != witness.provider_id() {
                return Err(directory_denied());
            }
            (
                existing.provider_id.clone(),
                existing.external_id.clone(),
                existing.member_user_ids.clone(),
            )
        };
        if replacement.external_id != external_id {
            return Err(Refusal::invalid(
                "SCIM Group externalId is immutable and cannot be changed",
            ));
        }
        let mut next_members = BTreeSet::new();
        for member in &replacement.members {
            let resolved = self.resolve_member_user_id(&provider_id, &member.value)?;
            next_members.insert(resolved);
        }
        let remaining_owners = self.active_owners_with_group_members(group_id, Some(&next_members));
        self.enforce_owner_break_glass(remaining_owners, group_id, now_secs, break_glass)?;
        let removed_user_ids: Vec<String> = previous_members
            .difference(&next_members)
            .cloned()
            .collect();
        let mut removed_principals = Vec::new();
        for removed_id in &removed_user_ids {
            if let Some(user) = self.users.get_mut(removed_id) {
                user.revocation_epoch = user.revocation_epoch.saturating_add(1);
                user.min_token_iat_secs = user.min_token_iat_secs.max(now_secs.saturating_add(1));
                removed_principals.push(user.principal_id.clone());
            }
        }
        if !removed_user_ids.is_empty() {
            self.revocation_epoch = self.revocation_epoch.saturating_add(1);
        }
        let Some(existing) = self.groups.get_mut(group_id) else {
            return Err(not_found("SCIM group does not exist"));
        };
        existing.display_name.clone_from(&replacement.display_name);
        existing.member_user_ids = next_members;
        existing.version = existing.version.saturating_add(1);
        let response = existing.to_scim();
        if let Some(mapped) = self.role_mapping.get(&provider_id, &external_id) {
            let norn_group = mapped.norn_group_key.clone();
            self.sync_norn_group_to_source_acls(&norn_group, &removed_principals);
        }
        Ok(response)
    }

    pub fn patch_group(
        &mut self,
        witness: &ScimSyncWitness,
        group_id: &str,
        patch: &ScimPatchOp,
        now_secs: u64,
        now_ms: u64,
        break_glass: Option<&BreakGlassRecoveryWitness>,
    ) -> Result<ScimGroup, Refusal> {
        witness.verify_live()?;
        patch.validate()?;
        let (provider_id, mut next) = {
            let existing = self
                .groups
                .get(group_id)
                .ok_or_else(|| not_found("SCIM group does not exist"))?;
            if existing.provider_id != witness.provider_id() {
                return Err(directory_denied());
            }
            (existing.provider_id.clone(), existing.to_scim())
        };
        let mut members: BTreeSet<String> = next
            .members
            .iter()
            .map(|member| member.value.clone())
            .collect();
        for op in &patch.operations {
            apply_group_patch_op(self, &provider_id, &mut next.display_name, &mut members, op)?;
        }
        next.members = members
            .into_iter()
            .map(|value| ScimGroupMember {
                value,
                display: None,
                member_type: Some("User".to_owned()),
            })
            .collect();
        self.replace_group(witness, group_id, &next, now_secs, now_ms, break_glass)
    }

    pub fn delete_group(
        &mut self,
        witness: &ScimSyncWitness,
        group_id: &str,
        now_secs: u64,
        _now_ms: u64,
        break_glass: Option<&BreakGlassRecoveryWitness>,
    ) -> Result<(), Refusal> {
        witness.verify_live()?;
        let (provider_id, external_id, previous_members) = {
            let existing = self
                .groups
                .get(group_id)
                .ok_or_else(|| not_found("SCIM group does not exist"))?;
            if existing.provider_id != witness.provider_id() {
                return Err(directory_denied());
            }
            (
                existing.provider_id.clone(),
                existing.external_id.clone(),
                existing.member_user_ids.clone(),
            )
        };
        let remaining_owners = self.active_owners_with_group_members(group_id, None);
        self.enforce_owner_break_glass(remaining_owners, group_id, now_secs, break_glass)?;
        self.groups.remove(group_id);
        let mut removed_principals = Vec::new();
        for member_id in &previous_members {
            if let Some(user) = self.users.get_mut(member_id) {
                user.revocation_epoch = user.revocation_epoch.saturating_add(1);
                user.min_token_iat_secs = user.min_token_iat_secs.max(now_secs.saturating_add(1));
                removed_principals.push(user.principal_id.clone());
            }
        }
        if !previous_members.is_empty() {
            self.revocation_epoch = self.revocation_epoch.saturating_add(1);
        }
        if let Some(mapped) = self.role_mapping.get(&provider_id, &external_id) {
            let norn_group = mapped.norn_group_key.clone();
            self.sync_norn_group_to_source_acls(&norn_group, &removed_principals);
        }
        Ok(())
    }

    fn sync_norn_group_to_source_acls(
        &mut self,
        norn_group_key: &str,
        removed_principals: &[String],
    ) {
        let mut active_members = BTreeSet::new();
        for group in self.groups.values() {
            let matches_group = self
                .role_mapping
                .get(&group.provider_id, &group.external_id)
                .is_some_and(|mapped| mapped.norn_group_key == norn_group_key);
            if !matches_group {
                continue;
            }
            for user_id in &group.member_user_ids {
                if let Some(user) = self.users.get(user_id)
                    && user.status == AccountStatus::Active
                {
                    active_members.insert(user.principal_id.clone());
                }
            }
        }
        for dir in self.source_acls.values_mut() {
            for principal in removed_principals {
                if !active_members.contains(principal) {
                    dir.revoke_membership(norn_group_key, principal);
                }
            }
            dir.set_group_members(norn_group_key, active_members.clone());
        }
    }

    fn revoke_principal_in_source_acls(&mut self, principal_id: &str, now_ms: u64) {
        for (connector_id, dir) in &mut self.source_acls {
            dir.revoke_principal(principal_id);
            if let Some(objects) = self
                .principal_source_objects
                .get(&(connector_id.clone(), principal_id.to_owned()))
            {
                for object_id in objects {
                    dir.invalidate(object_id, now_ms);
                }
            }
        }
    }

    fn reinstate_principal_in_source_acls(&mut self, principal_id: &str) {
        for dir in self.source_acls.values_mut() {
            dir.reinstate_principal(principal_id);
        }
        let affected_groups: Vec<String> = self
            .groups
            .values()
            .filter_map(|group| {
                let mapped = self
                    .role_mapping
                    .get(&group.provider_id, &group.external_id)?;
                Some(mapped.norn_group_key.clone())
            })
            .collect();
        for group_key in affected_groups {
            self.sync_norn_group_to_source_acls(&group_key, &[]);
        }
    }
}

fn apply_user_patch_op(
    user: &mut ScimUser,
    op: &super::scim::ScimPatchOperation,
) -> Result<(), Refusal> {
    match (op.op, op.path.as_deref()) {
        (ScimPatchOpKind::Replace | ScimPatchOpKind::Add, Some("active")) => {
            let active = op
                .value
                .as_ref()
                .and_then(serde_json::Value::as_bool)
                .ok_or_else(|| Refusal::invalid("active patch value must be a boolean"))?;
            user.active = active;
            Ok(())
        }
        (ScimPatchOpKind::Replace | ScimPatchOpKind::Add, Some("userName")) => {
            let name = op
                .value
                .as_ref()
                .and_then(serde_json::Value::as_str)
                .filter(|value| valid_scim_text(value))
                .ok_or_else(|| Refusal::invalid("userName patch value must be a valid string"))?;
            name.clone_into(&mut user.user_name);
            Ok(())
        }
        (ScimPatchOpKind::Replace | ScimPatchOpKind::Add, Some("displayName")) => {
            let name = op
                .value
                .as_ref()
                .and_then(serde_json::Value::as_str)
                .filter(|value| valid_scim_text(value))
                .ok_or_else(|| {
                    Refusal::invalid("displayName patch value must be a valid string")
                })?;
            user.display_name = Some(name.to_owned());
            Ok(())
        }
        (ScimPatchOpKind::Remove, Some("displayName")) => {
            user.display_name = None;
            Ok(())
        }
        (ScimPatchOpKind::Replace | ScimPatchOpKind::Add, None) => {
            let object = op
                .value
                .as_ref()
                .and_then(serde_json::Value::as_object)
                .ok_or_else(|| Refusal::invalid("pathless SCIM User patch requires an object"))?;
            if object.is_empty() {
                return Err(Refusal::invalid("pathless SCIM User patch cannot be empty"));
            }
            for (key, value) in object {
                match key.as_str() {
                    "active" => {
                        user.active = value
                            .as_bool()
                            .ok_or_else(|| Refusal::invalid("active must be a boolean"))?;
                    }
                    "userName" => {
                        let text = value
                            .as_str()
                            .filter(|s| valid_scim_text(s))
                            .ok_or_else(|| Refusal::invalid("userName must be a valid string"))?;
                        text.clone_into(&mut user.user_name);
                    }
                    "displayName" => {
                        let text =
                            value
                                .as_str()
                                .filter(|s| valid_scim_text(s))
                                .ok_or_else(|| {
                                    Refusal::invalid("displayName must be a valid string")
                                })?;
                        user.display_name = Some(text.to_owned());
                    }
                    _ => {
                        return Err(Refusal::invalid(format!(
                            "unsupported SCIM User patch field `{key}`"
                        )));
                    }
                }
            }
            Ok(())
        }
        _ => Err(Refusal::invalid("unsupported SCIM User patch operation")),
    }
}

fn extract_member_values(value: Option<&serde_json::Value>) -> Result<Vec<String>, Refusal> {
    let entries = value
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| Refusal::invalid("SCIM group members patch requires an array"))?;
    let mut out = Vec::with_capacity(entries.len());
    for entry in entries {
        let member = entry
            .get("value")
            .and_then(serde_json::Value::as_str)
            .filter(|text| valid_scim_text(text))
            .ok_or_else(|| Refusal::invalid("SCIM group member entry requires a string value"))?;
        out.push(member.to_owned());
    }
    Ok(out)
}

fn apply_group_patch_op(
    directory: &IdentityDirectory,
    provider_id: &str,
    display_name: &mut String,
    members: &mut BTreeSet<String>,
    op: &super::scim::ScimPatchOperation,
) -> Result<(), Refusal> {
    match (op.op, op.path.as_deref()) {
        (ScimPatchOpKind::Replace, Some("displayName")) => {
            let name = op
                .value
                .as_ref()
                .and_then(serde_json::Value::as_str)
                .filter(|value| valid_scim_text(value))
                .ok_or_else(|| {
                    Refusal::invalid("displayName patch value must be a valid string")
                })?;
            name.clone_into(display_name);
            Ok(())
        }
        (ScimPatchOpKind::Add, Some("members")) => {
            for raw in extract_member_values(op.value.as_ref())? {
                let resolved = directory.resolve_member_user_id(provider_id, &raw)?;
                members.insert(resolved);
            }
            Ok(())
        }
        (ScimPatchOpKind::Replace, Some("members")) => {
            let mut next = BTreeSet::new();
            for raw in extract_member_values(op.value.as_ref())? {
                let resolved = directory.resolve_member_user_id(provider_id, &raw)?;
                next.insert(resolved);
            }
            *members = next;
            Ok(())
        }
        (ScimPatchOpKind::Remove, Some("members")) => {
            if let Some(value) = op.value.as_ref() {
                for raw in extract_member_values(Some(value))? {
                    let resolved = directory.resolve_member_user_id(provider_id, &raw)?;
                    members.remove(&resolved);
                }
            } else {
                members.clear();
            }
            Ok(())
        }
        (ScimPatchOpKind::Remove, Some(filter_path)) => {
            let raw = parse_member_filter_value(filter_path)
                .ok_or_else(|| Refusal::invalid("unsupported SCIM Group remove path"))?;
            let resolved = directory.resolve_member_user_id(provider_id, raw)?;
            members.remove(&resolved);
            Ok(())
        }
        (op_kind @ (ScimPatchOpKind::Replace | ScimPatchOpKind::Add), None) => {
            let object = op
                .value
                .as_ref()
                .and_then(serde_json::Value::as_object)
                .ok_or_else(|| Refusal::invalid("pathless SCIM Group patch requires an object"))?;
            if object.is_empty() {
                return Err(Refusal::invalid(
                    "pathless SCIM Group patch cannot be empty",
                ));
            }
            for (key, value) in object {
                match key.as_str() {
                    "displayName" => {
                        let name = value
                            .as_str()
                            .filter(|text| valid_scim_text(text))
                            .ok_or_else(|| {
                                Refusal::invalid("displayName patch value must be a valid string")
                            })?;
                        name.clone_into(display_name);
                    }
                    "members" => {
                        let extracted = extract_member_values(Some(value))?;
                        if op_kind == ScimPatchOpKind::Replace {
                            members.clear();
                        }
                        for raw in extracted {
                            let resolved = directory.resolve_member_user_id(provider_id, &raw)?;
                            members.insert(resolved);
                        }
                    }
                    _ => {
                        return Err(Refusal::invalid(format!(
                            "unsupported SCIM Group patch field `{key}`"
                        )));
                    }
                }
            }
            Ok(())
        }
        _ => Err(Refusal::invalid("unsupported SCIM Group patch operation")),
    }
}
