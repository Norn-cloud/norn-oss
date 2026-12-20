use std::collections::BTreeMap;

use norn_ir::RuntimeValue;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GuestBinding {
    pub grant_id: String,
    pub generation: u64,
    pub revision: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum GuestScope {
    #[serde(rename_all = "camelCase")]
    Evidence {
        object_type: String,
        object_id: String,
        version: u64,
        fields: Vec<String>,
    },
    #[serde(rename_all = "camelCase")]
    Proposal {
        artifact_id: String,
        view_id: String,
    },
}

#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct GuestAccess {
    pub org_id: String,
    pub environment_id: String,
    pub grant_id: String,
    pub generation: u64,
    pub revision: u64,
    pub expires_at: u64,
    pub scope: GuestScope,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GuestApproval {
    pub grant_id: String,
    pub subject: String,
    pub person_id: String,
    pub firm_id: String,
    pub engagement_id: String,
    pub purpose: String,
    pub expires_at: u64,
    pub scope: GuestScope,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
#[serde(tag = "operation", rename_all = "camelCase", deny_unknown_fields)]
pub enum GuestChange {
    Approve {
        approval: Box<GuestApproval>,
    },
    #[serde(rename_all = "camelCase")]
    Renew {
        grant: GuestBinding,
        expires_at: u64,
    },
    #[serde(rename_all = "camelCase")]
    Reissue {
        grant: GuestBinding,
        expires_at: u64,
    },
    Revoke {
        grant: GuestBinding,
    },
    #[serde(rename_all = "camelCase")]
    RevokeEngagement {
        firm_id: String,
        engagement_id: String,
    },
}

#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct GuestConfirmation {
    pub org_id: String,
    pub environment_id: String,
    pub commit_seq: u64,
    pub grants: Vec<GuestBinding>,
}

#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct GuestEvidence {
    pub object_type: String,
    pub object_id: String,
    pub version: u64,
    #[schema(schema_with = crate::objects::values_schema)]
    pub values: BTreeMap<String, RuntimeValue>,
    pub masked: Vec<String>,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct GuestActivity {
    pub commit_seq: u64,
    pub at_ms: u64,
    pub person_id: String,
    pub operation: String,
    pub grant: GuestBinding,
}

#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct GuestAudit {
    pub org_id: String,
    pub environment_id: String,
    pub issuer: String,
    pub sponsor_id: String,
    pub approval: GuestApproval,
    pub grant: GuestBinding,
    pub revoked: bool,
    pub activities: Vec<GuestActivity>,
    pub truncated: bool,
}
