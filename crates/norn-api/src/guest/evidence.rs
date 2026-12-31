use std::collections::BTreeMap;

use norn_cell::{ObjectRecord, engine::SqlEngine};
use norn_ir::{
    IrVersion01, ObjectTypeName, RuntimeValue,
    entitlement::{
        Entitlement, EntitlementCondition, EntitlementGrantee, EntitlementSource, EntitlementStatus,
    },
};
use norn_kernel::authz::{
    AccessRequest, ActorKind, AttrValue, Binding, CapabilityGrant, EntitlementInput, ResourceInput,
    UnboundProfile, VerifiedPrincipal,
};

use super::{GuestEvidence, GuestScope, denied, journal::Grant};
use crate::{
    CellRuntime, LocalActor,
    authz::ReadCapability,
    declared_reads::{READ_ACTION, read_capability_name, row_attributes},
    object_routes::{ObjectAccess, get_queried_object},
    policy::with_actor,
    refusal::Refusal,
    scope::{CellScope, ScopeQuery},
};

struct EvidenceAccess<'a> {
    principal: VerifiedPrincipal,
    direct: CapabilityGrant,
    entitlement: EntitlementInput,
    object_type: &'a str,
    id: &'a str,
    version: u64,
}

impl ObjectAccess for EvidenceAccess<'_> {
    fn access(
        &self,
        scope: &CellScope,
        actor: &str,
        capability: ReadCapability,
        object_type: &str,
        row: Option<&ObjectRecord>,
    ) -> Result<AccessRequest, Refusal> {
        if self.principal.subject() != actor
            || self.object_type != object_type
            || row.is_some_and(|row| {
                row.object_type != self.object_type
                    || row.id != self.id
                    || row.version != self.version
            })
        {
            return Err(denied());
        }
        let request = AccessRequest::new(
            &self.principal,
            Some(scope.authz_key()),
            read_capability_name(capability),
            READ_ACTION,
            ResourceInput {
                object_type: object_type.to_owned(),
                id: row.map_or(object_type, |r| &r.id).to_owned(),
                scope: scope.authz_key(),
                attributes: row.map_or_else(BTreeMap::new, |r| row_attributes(&r.values)),
            },
            BTreeMap::new(),
            Binding::Unbound(UnboundProfile::HostedRead),
        );
        request
            .matches_direct_entitlement(&self.direct, &self.entitlement)
            .then_some(request)
            .ok_or_else(denied)
    }
}

fn person_entitlement(grant: &Grant, object_type: &str, scope: &CellScope) -> EntitlementInput {
    EntitlementInput {
        scope: scope.authz_key(),
        entitlement: Entitlement {
            entitlement_version: IrVersion01::V0_1,
            id: grant.binding.grant_id.clone(),
            grantee: EntitlementGrantee::Principal {
                object_type: ObjectTypeName("party.Person".into()),
                key: grant.approval.person_id.clone(),
            },
            target_type: ObjectTypeName(object_type.to_owned()),
            actions: vec![READ_ACTION.into()],
            scope_attributes: BTreeMap::new(),
            condition: EntitlementCondition::None,
            source: EntitlementSource {
                system: "norn.guest".into(),
                record_id: grant.binding.grant_id.clone(),
                version: format!("{}:{}", grant.binding.generation, grant.binding.revision),
            },
            status: EntitlementStatus::Enforced,
        },
    }
}

#[derive(serde::Serialize)]
#[serde(transparent)]
pub(super) struct Projection(GuestEvidence);

pub(super) fn reader(grant: &Grant) -> LocalActor {
    LocalActor::new(
        format!("guest:{}", grant.approval.person_id),
        vec!["guest_evidence".to_owned()],
    )
}

pub(super) fn project<E: SqlEngine>(
    runtime: &CellRuntime<E>,
    query: &ScopeQuery,
    grant: &Grant,
) -> Result<Projection, Refusal> {
    let GuestScope::Evidence {
        object_type,
        object_id,
        version,
        fields,
    } = &grant.approval.scope
    else {
        return Err(denied());
    };
    let actor = reader(grant);
    let person = AttrValue::Record(
        [
            ("type".into(), AttrValue::String("party.Person".into())),
            (
                "key".into(),
                AttrValue::String(grant.approval.person_id.clone()),
            ),
        ]
        .into(),
    );
    let access = EvidenceAccess {
        principal: VerifiedPrincipal::verify(norn_kernel::authz::PrincipalInput {
            subject_id: actor.user_id.clone(),
            actor_kind: ActorKind::User,
            agent_session_id: None,
            roles: actor.roles.clone(),
            attributes: [("represents".into(), person)].into(),
        })
        .ok_or_else(denied)?,
        entitlement: person_entitlement(grant, object_type, runtime.scope()),
        direct: CapabilityGrant {
            subject_id: actor.user_id.clone(),
            actor_kind: ActorKind::User,
            agent_session_id: None,
            scope: Some(runtime.scope().authz_key()),
            capabilities: [ReadCapability::Population, ReadCapability::Values]
                .map(|cap| read_capability_name(cap).to_owned())
                .into(),
            binding: None,
        },
        object_type,
        id: object_id,
        version: *version,
    };
    let row = with_actor(Some(&actor), || {
        get_queried_object(
            &runtime.host().reads_with_writes(),
            query,
            Some(&actor.user_id),
            object_type,
            object_id,
            &access,
        )
    })
    .map_err(|_refusal| denied())?;
    if row.withheld
        || row.version != Some(*version)
        || row.object_type != *object_type
        || row.id != *object_id
        || row.scope != runtime.scope().key()
    {
        return Err(denied());
    }
    let projected = row.values.as_ref().ok_or_else(denied)?;
    let mut values = BTreeMap::new();
    let mut masked = Vec::new();
    for field in fields {
        let value = projected.get(field).ok_or_else(denied)?;
        if row.withheld_properties.contains(field)
            || matches!(value, RuntimeValue::Array(_) | RuntimeValue::Object(_))
        {
            return Err(denied());
        }
        if row.masked.contains_key(field) {
            masked.push(field.clone());
        }
        values.insert(field.clone(), value.clone());
    }
    Ok(Projection(GuestEvidence {
        object_type: object_type.clone(),
        object_id: object_id.clone(),
        version: *version,
        values,
        masked,
    }))
}
