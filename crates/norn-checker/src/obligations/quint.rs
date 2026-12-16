#![doc = " Minimal compatibility shim for retired Quint obligation lowering (`norn-api`)."]

use std::collections::BTreeMap;

use serde_json::Value;

use super::Challenge;

#[derive(Debug, Clone)]
pub struct Bounds {
    pub action: String,
    pub inputs: BTreeMap<String, (String, String)>,
    pub identity: String,
    pub seed: u64,
}

#[derive(Debug)]
pub struct Batch {
    pub challenge: Challenge,
    pub bounds: Value,
    pub goals: Vec<Result<String, String>>,
}
