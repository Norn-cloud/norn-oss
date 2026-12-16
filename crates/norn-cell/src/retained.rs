#![doc = " Minimal retained-definition types and payload SHA-256 helper."]

use serde::{Deserialize, Serialize};
use transparency_sha2::{Digest, Sha256};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RetainedLifecycle {
    Active,
    Retired,
}

macro_rules! retained_dto {
    ($( $(#[derive($($d:path),+)])? $(#[serde($($s:meta),+)])? pub struct $n:ident { $( $(#[$fm:meta])* pub $f:ident : $t:ty ),* $(,)? } )*) => {$(
        $(#[derive($($d),+)])?
        $(#[serde($($s),+)])?
        pub struct $n { $( $(#[$fm])* pub $f: $t ),* }
    )*};
}

retained_dto! {
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    pub struct RetainedSignoff { pub signer: String, pub signed_at: u64, pub restatement_sha256: String }

    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    pub struct RetainedAuthority {
        pub delegation_id: String, pub author: crate::flow_run::RunStarter, pub scope: String,
        pub action_id: String, pub object_type: String, pub action_digest: String,
        pub parent_grant_ids: Vec<String>, pub bound_at: u64, pub definitions_version: u64, pub revocable: bool,
    }

    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    pub struct RetainedDefinition {
        pub kind: String, pub id: String, pub revision: u64, pub lifecycle: RetainedLifecycle,
        pub title: String, pub payload: String, pub payload_sha256: String,
        #[serde(default, skip_serializing_if = "Option::is_none")] pub signoff: Option<RetainedSignoff>,
        #[serde(default, skip_serializing_if = "Option::is_none")] pub authority: Option<RetainedAuthority>,
    }

    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    pub struct RetainedDefinitionChange { pub definition: RetainedDefinition, pub expected_revision: Option<u64> }

    #[derive(Debug, Clone, PartialEq, Eq, Serialize)]
    #[serde(rename_all = "camelCase")]
    pub struct RetainedDefinitionRecord {
        pub definition: RetainedDefinition, pub definitions_version: u64, pub commit_seq: u64, pub recorded_at: u64,
    }
}

#[doc = " Lower-case hex SHA-256 of a canonical payload."]
#[must_use]
pub fn payload_sha256(payload: &str) -> String {
    let mut hex = String::with_capacity(64);
    for byte in Sha256::digest(payload.as_bytes()) {
        for nibble in [byte >> 4, byte & 0x0f] {
            hex.push(char::from_digit(u32::from(nibble), 16).unwrap_or('0'));
        }
    }
    hex
}
