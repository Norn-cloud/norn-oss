#![doc = " Minimal compatibility shim for retired legacy agent admission (`norn-checker-wasm`)."]

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::ResourceLimitProfile;
use norn_ir::function::Digest;

use crate::Diagnostic;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolBinding {
    pub id: String,
    pub connector: String,
    pub manifest_digest: Digest,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentContext {
    bindings: BTreeMap<String, ToolBinding>,
}

impl AgentContext {
    #[doc = " # Errors"]
    #[doc = " Returns an error string on blank binding fields, malformed digest, or duplicate id."]
    pub fn new(
        _models: BTreeSet<String>,
        bindings: Vec<ToolBinding>,
        _laws: BTreeSet<String>,
        _limits: ResourceLimitProfile,
    ) -> Result<Self, String> {
        let mut by_id = BTreeMap::new();
        for binding in bindings {
            if binding.id.trim().is_empty() {
                return Err("a tool binding has a blank id".to_owned());
            }
            if binding.connector.trim().is_empty() {
                return Err(format!(
                    "tool binding {:?} has a blank connector",
                    binding.id
                ));
            }
            if !binding.manifest_digest.is_well_formed() {
                return Err(format!(
                    "tool binding {:?} has malformed manifestDigest",
                    binding.id
                ));
            }
            if by_id.insert(binding.id.clone(), binding).is_some() {
                return Err("a tool binding id is bound twice".to_owned());
            }
        }
        Ok(Self { bindings: by_id })
    }
}

#[doc = " # Errors"]
#[doc = " Returns a syntax error string if `payload` is not valid JSON."]
pub fn agent_payload_syntax(payload: &str) -> Result<(), String> {
    serde_json::from_str::<serde_json::Value>(payload)
        .map(|_| ())
        .map_err(|e| e.to_string())
}

#[must_use]
pub const fn check_agent(_payload: &str, _context: &AgentContext) -> Vec<Diagnostic> {
    Vec::new()
}
