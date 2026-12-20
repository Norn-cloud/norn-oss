use std::collections::BTreeSet;

use norn_ir::MarkingId;
use norn_ir::canonical::domain_hash_hex;
use norn_ir::mapping::source_acl::{
    ExternalPrincipalBinding, ExternalSubjectKind, SensitivityMarkingBinding, SourceAclEnvelope,
    SourceAclMapping,
};
use norn_kernel::authz::{NornAuthz, SourceAclAccess, SourceAclDirectory, effective_access};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{DriveHost, denied};
use crate::object_routes::uniform_gate;
use crate::policy::{PolicyObjectAccess, with_actor};
use crate::principal::enterprise::{MAX_AGE_MS, Session, collection, guid, principal_id};
use crate::refusal::Refusal;

const MARKING: &str = "drive.restricted";
const SYSTEM: &str = "Microsoft Graph";
const SELECT: &str =
    "$select=id,name,eTag,parentReference,sharepointIds,file,deleted,remoteItem,folder";

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Target {
    pub(super) drive: String,
    parent: String,
    pub(super) item: String,
    users: Vec<String>,
}

#[derive(PartialEq, Eq)]
pub(super) struct Item {
    pub(super) name: String,
    pub(super) revision: String,
}

pub(super) struct Observation<'a> {
    session: &'a Session<'a>,
    item: Item,
}

pub(super) struct WriteAccess<'a>(Observation<'a>);

impl<'a> WriteAccess<'a> {
    pub(super) fn observation(&self) -> &Observation<'a> {
        &self.0
    }
}

impl Observation<'_> {
    pub(super) fn item(&self) -> &Item {
        &self.item
    }

    pub(super) fn session(&self, host: &DriveHost) -> Result<&Session<'_>, Refusal> {
        self.session
            .require_binding(&host.config.directory, host.current_time()?)?;
        Ok(self.session)
    }
}

struct Permissions {
    directory: SourceAclDirectory,
    envelope: SourceAclEnvelope,
}

pub(super) fn path_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 256
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'!' | b'-' | b'_'))
}

pub(super) fn strong_tag(revision: &str) -> bool {
    revision.len() <= 512
        && revision
            .strip_prefix('"')
            .and_then(|s| s.strip_suffix('"'))
            .is_some_and(|inner| {
                !inner.is_empty()
                    && inner.bytes().all(|b| {
                        b.is_ascii_alphanumeric()
                            || matches!(b, b'-' | b'_' | b'.' | b'{' | b'}' | b',')
                    })
            })
}

pub(super) fn filename(name: &str) -> bool {
    name.len() <= 128
        && name.strip_suffix(".txt").is_some_and(|stem| {
            !stem.is_empty()
                && stem
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        })
}

fn named_permission(value: &Value) -> Result<(&str, &str, &str), Refusal> {
    let id = value
        .get("id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(denied)?;
    let named = value
        .get("grantedToV2")
        .and_then(Value::as_object)
        .ok_or_else(denied)?;
    let user = named
        .get("user")
        .and_then(|u| u.get("id"))
        .and_then(Value::as_str)
        .ok_or_else(denied)?;
    let roles = value
        .get("roles")
        .and_then(Value::as_array)
        .ok_or_else(denied)?;
    if !guid(user)
        || roles.len() != 1
        || named
            .keys()
            .any(|name| !matches!(name.as_str(), "user" | "siteUser"))
        || [
            "link",
            "invitation",
            "grantedToIdentitiesV2",
            "grantedToIdentities",
            "@removed",
        ]
        .iter()
        .any(|key| value.get(*key).is_some())
        || value
            .get("hasPassword")
            .is_some_and(|v| v.as_bool() != Some(false))
        || value
            .get("expirationDateTime")
            .is_some_and(|v| v.as_str() != Some("0001-01-01T00:00:00Z"))
        || value
            .get("grantedTo")
            .is_some_and(|v| v.pointer("/user/id").and_then(Value::as_str) != Some(user))
    {
        return Err(denied());
    }
    Ok((
        id,
        user,
        roles.first().and_then(Value::as_str).ok_or_else(denied)?,
    ))
}

impl Target {
    pub(super) fn validate(&self) -> Result<(), Refusal> {
        if !path_id(&self.drive)
            || !path_id(&self.parent)
            || !path_id(&self.item)
            || self.item == self.parent
            || self.users.is_empty()
            || self.users.len() > 256
            || !self.users.iter().all(|user| guid(user))
            || self.users.iter().collect::<BTreeSet<_>>().len() != self.users.len()
        {
            return Err(Refusal::invalid(
                "invalid drive, item, parent or reviewed source identities",
            ));
        }
        Ok(())
    }

    fn path(&self) -> String {
        format!("/drives/{}/items/{}", self.drive, self.item)
    }

    fn selected_file(&self, tenant: &str, session: &Session<'_>) -> Result<Item, Refusal> {
        let value = session.graph().get(&format!("{}?{SELECT}", self.path()))?;
        if value
            .pointer("/sharepointIds/tenantId")
            .and_then(Value::as_str)
            != Some(tenant)
        {
            return Err(denied());
        }
        self.file(&value)
    }

    fn file(&self, value: &Value) -> Result<Item, Refusal> {
        let field = |key| {
            value
                .pointer(key)
                .and_then(Value::as_str)
                .ok_or_else(denied)
        };
        let name = field("/name")?;
        let revision = field("/eTag")?;
        if field("/id")? != self.item
            || field("/parentReference/driveId")? != self.drive
            || field("/parentReference/id")? != self.parent
            || !value.get("file").is_some_and(Value::is_object)
            || ["deleted", "remoteItem", "folder"]
                .iter()
                .any(|key| value.get(*key).is_some())
            || !strong_tag(revision)
            || !filename(name)
        {
            return Err(denied());
        }
        Ok(Item {
            name: name.to_owned(),
            revision: revision.to_owned(),
        })
    }

    fn permissions(&self, tenant: &str, session: &Session<'_>) -> Result<Permissions, Refusal> {
        let value = session
            .graph()
            .get(&format!("{}/permissions", self.path()))?;
        let mapping = SourceAclMapping {
            connector_id: format!("{tenant}:{}", self.drive),
            source_system: SYSTEM.into(),
            dataset: "driveItem".into(),
            freshness_ttl_ms: MAX_AGE_MS,
            source_object_id_field: "id".into(),
            acl_version_field: "permissionsHash".into(),
            synced_at_field: "fetchedAt".into(),
            owner_fields: vec!["owner".into()],
            reader_fields: vec!["read".into()],
            writer_fields: vec!["write".into()],
            group_fields: Vec::new(),
            sensitivity_fields: vec!["classification".into()],
            bindings: self
                .users
                .iter()
                .map(|user| ExternalPrincipalBinding {
                    external_id: user.clone(),
                    kind: ExternalSubjectKind::Principal,
                    norn_key: principal_id(tenant, user),
                    evidence: "reviewed tenant object ID".into(),
                })
                .collect(),
            markings: vec![SensitivityMarkingBinding {
                label: MARKING.into(),
                marking: MarkingId(MARKING.into()),
            }],
        };
        let directory = SourceAclDirectory::from_mapping(&mapping).map_err(|_reason| denied())?;
        let mut envelope = SourceAclEnvelope {
            connector_id: mapping.connector_id,
            source_system: mapping.source_system,
            source_object_id: self.item.clone(),
            acl_version: domain_hash_hex(b"drive.permissions/1", &value).map_err(Refusal::host)?,
            synced_at_ms: session.started_ms(),
            freshness_ttl_ms: MAX_AGE_MS,
            owners: Vec::new(),
            readers: Vec::new(),
            writers: Vec::new(),
            groups: Vec::new(),
            sensitivity_markings: vec![MARKING.into()],
        };
        let mut ids = BTreeSet::new();
        for row in collection(&value)? {
            let (id, user, role) = named_permission(row)?;
            if !ids.insert(id) {
                return Err(denied());
            }
            match role {
                "read" => envelope.readers.push(user.into()),
                "write" => envelope.writers.push(user.into()),
                "owner" => envelope.owners.push(user.into()),
                _ => return Err(denied()),
            }
        }
        Ok(Permissions {
            directory,
            envelope,
        })
    }

    pub(super) fn rename(
        &self,
        session: &Session<'_>,
        tenant: &str,
        request: &super::Intent,
        change: super::ClaimedRename<'_>,
    ) -> Result<Item, Refusal> {
        let answer = session.graph().update(&self.drive, &self.item, change)?;
        let item = self.file(&answer)?;
        if item.name != request.requested
            || item.revision == request.revision
            || answer
                .get("sharepointIds")
                .is_some_and(|ids| ids.get("tenantId").and_then(Value::as_str) != Some(tenant))
            || self.selected_file(tenant, session)? != item
        {
            return Err(denied());
        }
        Ok(item)
    }
}

impl DriveHost {
    pub(super) fn read_source<'a>(
        &'a self,
        session: &'a Session<'a>,
    ) -> Result<Observation<'a>, Refusal> {
        self.observe(session, SourceAclAccess::Read)
    }

    pub(super) fn write_access<'a>(
        &'a self,
        session: &'a Session<'a>,
    ) -> Result<WriteAccess<'a>, Refusal> {
        self.observe(session, SourceAclAccess::Write)
            .map(WriteAccess)
    }

    fn observe<'a>(
        &'a self,
        session: &'a Session<'a>,
        access: SourceAclAccess,
    ) -> Result<Observation<'a>, Refusal> {
        session.require_binding(&self.config.directory, self.current_time()?)?;
        let target = &self.config.target;
        let tenant = &self.config.directory.tenant;
        if !target.users.iter().any(|id| id == session.user()) {
            return Err(denied());
        }
        let actor = session.actor();
        let host = self.cell.host();
        let (local, cleared) = with_actor(Some(actor), || {
            let can_read = actor
                .roles
                .iter()
                .any(|role| matches!(role.as_str(), "drive_requester" | "drive_reviewer"))
                && uniform_gate(
                    host,
                    &self.scope(),
                    Some(&actor.user_id),
                    "drive.Rename",
                    &PolicyObjectAccess,
                )
                .unwrap_or(false);
            let mut cleared = BTreeSet::new();
            if host.reveals(&actor.user_id, MARKING) {
                cleared.insert(MarkingId(MARKING.into()));
            }
            (
                if can_read {
                    NornAuthz::Allow
                } else {
                    NornAuthz::Deny
                },
                cleared,
            )
        });
        if local != NornAuthz::Allow || cleared.is_empty() {
            return Err(denied());
        }
        let item = target.selected_file(tenant, session)?;
        let acl = target.permissions(tenant, session)?;
        let now = self.current_time()?;
        session.require_current(now)?;
        let source = acl
            .directory
            .decide(&acl.envelope, &actor.user_id, access, now);
        if !effective_access(&source, local, &cleared).is_allow() {
            return Err(denied());
        }
        Ok(Observation { session, item })
    }
}
