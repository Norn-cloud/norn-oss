#![doc = " Canonical Norn entitlement data."]
#![doc = ""]
#![doc = " Entitlements are serializable permission facts. They do not contain"]
#![doc = " executable predicates: the closed condition variants describe the small"]
#![doc = " relationship checks understood by the authorization kernel."]

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::members::IrVersion01;
use crate::{LinkId, ObjectTypeName};

#[doc = " Canonical entitlement record version 0.1."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Entitlement {
    #[doc = " The entitlement format version."]
    #[serde(rename = "entitlement_version")]
    pub entitlement_version: IrVersion01,
    #[doc = " Stable identity within the source system and scope."]
    pub id: String,
    #[doc = " The principal, role, or group to which this entitlement applies."]
    pub grantee: EntitlementGrantee,
    #[doc = " Norn object type to which the entitlement applies."]
    #[serde(rename = "target_type")]
    pub target_type: ObjectTypeName,
    #[doc = " Exact Norn action ids permitted by this entitlement."]
    pub actions: Vec<String>,
    #[doc = " Exact scalar resource attributes that must match."]
    #[serde(
        rename = "scope_attributes",
        default,
        skip_serializing_if = "std::collections::BTreeMap::is_empty"
    )]
    pub scope_attributes: std::collections::BTreeMap<String, String>,
    #[doc = " The closed relationship condition."]
    pub condition: EntitlementCondition,
    #[doc = " Source provenance for review and explain output."]
    pub source: EntitlementSource,
    #[doc = " Whether this row is explanatory only or can grant access."]
    pub status: EntitlementStatus,
}

#[doc = " A typed entity reference. Keys are canonical object keys, not display names."]
#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ObjectRef {
    #[doc = " Referenced Norn object type."]
    pub object_type: ObjectTypeName,
    #[doc = " Canonical object key."]
    pub key: String,
}

#[doc = " The typed recipient of an entitlement."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum EntitlementGrantee {
    #[doc = " A role entity."]
    Role {
        #[doc = " The referenced Norn object type (`identity.Role`)."]
        object_type: ObjectTypeName,
        #[doc = " Canonical role object key."]
        key: String,
    },
    #[doc = " A group entity."]
    Group {
        #[doc = " The referenced Norn object type (`identity.Group`)."]
        object_type: ObjectTypeName,
        #[doc = " Canonical group object key."]
        key: String,
    },
    #[doc = " A principal entity, normally a `party.Person`."]
    Principal {
        #[doc = " The referenced Norn object type."]
        object_type: ObjectTypeName,
        #[doc = " Canonical principal object key."]
        key: String,
    },
}

impl EntitlementGrantee {
    #[doc = " The referenced Norn object type."]
    #[must_use]
    pub fn object_type(&self) -> &ObjectTypeName {
        match self {
            Self::Role { object_type, .. }
            | Self::Group { object_type, .. }
            | Self::Principal { object_type, .. } => object_type,
        }
    }

    #[doc = " The canonical referenced object key."]
    #[must_use]
    pub fn key(&self) -> &str {
        match self {
            Self::Role { key, .. } | Self::Group { key, .. } | Self::Principal { key, .. } => key,
        }
    }
}

#[doc = " A closed relationship constraint on the target resource."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum EntitlementCondition {
    #[doc = " The target has no additional relationship constraint."]
    None,
    #[doc = " The target's named link must point to the acting principal's represented"]
    #[doc = " identity."]
    OwnerOnly {
        #[doc = " Target-side link to the acting principal's identity."]
        link: LinkId,
    },
    #[doc = " The target's named link must point to this exact object."]
    LinkedRecord {
        #[doc = " Target-side link to inspect."]
        link: LinkId,
        #[doc = " Exact linked object."]
        target: ObjectRef,
    },
}

#[doc = " Provenance identifying the permission row that produced this entitlement."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EntitlementSource {
    #[doc = " Source system identifier."]
    pub system: String,
    #[doc = " Exact source record id."]
    pub record_id: String,
    #[doc = " Source record version or revision token."]
    pub version: String,
}

#[doc = " Whether an entitlement participates in production authorization."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum EntitlementStatus {
    #[doc = " Explain-only import candidate."]
    Shadow,
    #[doc = " May grant access when all entitlement predicates match."]
    Enforced,
}
