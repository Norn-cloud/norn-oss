use std::collections::BTreeMap;

use crate::mcp::Session;
use crate::refusal::Refusal;

pub const MANIFEST: &str = "manifest.json";

#[derive(Debug, Clone)]
pub struct Skill {
    pub name: String,
    pub body: String,
}

#[derive(Debug, Clone, Default)]
pub struct Grants {
    pub model_hash: String,
    pub definitions_version: u64,
}

#[derive(Debug, Clone)]
pub struct Callable;

#[derive(Debug, Clone, Default)]
pub struct Catalog {
    pub model_hash: String,
    pub definitions_version: u64,
    pub callables: Vec<Callable>,
    pub mcp_catalog_digest: String,
    pub skills: Vec<Skill>,
}

impl Catalog {
    #[must_use]
    pub fn of(_org: String, _roles: Vec<String>, grants: Grants) -> Self {
        Self {
            model_hash: grants.model_hash,
            definitions_version: grants.definitions_version,
            callables: Vec::new(),
            mcp_catalog_digest: String::new(),
            skills: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct Tree {
    pub files: BTreeMap<String, String>,
    pub cache_key: String,
}

pub fn project(_catalog: &Catalog) -> Result<Tree, Refusal> {
    Err(Refusal::invalid("nornfs projection has been removed"))
}

pub fn mcp_catalog(
    _sessions: &BTreeMap<String, Session>,
) -> Result<(Vec<Callable>, String), Refusal> {
    Ok((Vec::new(), String::new()))
}

pub fn segment(raw: &str) -> Result<(), Refusal> {
    if raw.is_empty() || raw.contains('/') || raw.contains("..") {
        return Err(Refusal::invalid("invalid path segment"));
    }
    Ok(())
}

pub fn relative_path(raw: &str) -> Result<(), Refusal> {
    if raw.is_empty() || raw.starts_with('/') || raw.split('/').any(|part| part == "..") {
        return Err(Refusal::invalid("unsafe relative path"));
    }
    Ok(())
}

pub fn manifest_files(raw: &str) -> Result<Vec<String>, Refusal> {
    let doc: serde_json::Value =
        serde_json::from_str(raw).map_err(|error| Refusal::invalid(error.to_string()))?;
    let files = doc
        .get("files")
        .and_then(serde_json::Value::as_object)
        .ok_or_else(|| Refusal::invalid("manifest missing files map"))?;
    Ok(files.keys().cloned().collect())
}
