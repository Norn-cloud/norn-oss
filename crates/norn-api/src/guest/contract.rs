use std::collections::BTreeMap;

use norn_ir::RuntimeValue;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, ToSchema)]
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
        version: u64,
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

fn evidence_values() -> utoipa::openapi::schema::Object {
    crate::objects::free_form(
        "Approved scalar fields after disclosure policy and masking.",
        false,
    )
}

#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct GuestEvidence {
    pub object_type: String,
    pub object_id: String,
    pub version: u64,
    #[schema(schema_with = evidence_values)]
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
    #[serde(skip_serializing_if = "Option::is_none")]
    pub proposal: Option<GuestSelection>,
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GuestDraft {
    pub proposal_id: String,
    pub artifact_json: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GuestSelection {
    pub grant: GuestBinding,
    pub proposal_id: String,
    pub digest: String,
}

#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct GuestPreflight {
    pub selection: GuestSelection,
    pub preflight: String,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GuestSubmission {
    pub draft: GuestDraft,
    pub preflight: String,
}

#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct GuestReceipt {
    pub selection: GuestSelection,
    pub commit_seq: u64,
    pub replayed: bool,
}

#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct GuestViewOrder {
    pub column: String,
    pub descending: bool,
}

#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct GuestViewSettings {
    pub default_limit: u32,
    pub order_by: Vec<GuestViewOrder>,
}

#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct GuestReview {
    pub selection: GuestSelection,
    pub draft: GuestDraft,
    pub scope: GuestScope,
    pub before: GuestViewSettings,
    pub after: GuestViewSettings,
    pub plan: crate::cell_definitions::DefinitionsPlan,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GuestPublish {
    pub selection: GuestSelection,
    pub expected_snapshot: String,
}
