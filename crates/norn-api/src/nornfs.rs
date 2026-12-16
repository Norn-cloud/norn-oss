#![doc = " Compatibility shim for CLI `norn mount` after NornFS removal."]

use std::collections::BTreeMap;

use crate::mcp::Session;
use crate::refusal::Refusal;

#[doc = " Manifest file name within a materialized tree."]
pub const MANIFEST: &str = "manifest.json";

#[doc = " One projected skill document."]
#[derive(Debug, Clone)]
pub struct Skill {
    #[doc = " Skill identifier."]
    pub name: String,
    #[doc = " Markdown body."]
    pub body: String,
}

#[doc = " Caller-scoped grants snapshot."]
#[derive(Debug, Clone, Default)]
pub struct Grants {
    #[doc = " Active model hash."]
    pub model_hash: String,
    #[doc = " Active definitions version."]
    pub definitions_version: u64,
}

#[doc = " One projected callable entry."]
#[derive(Debug, Clone)]
pub struct Callable;

#[doc = " Projected caller catalog."]
#[derive(Debug, Clone, Default)]
pub struct Catalog {
    #[doc = " Model hash."]
    pub model_hash: String,
    #[doc = " Definitions version."]
    pub definitions_version: u64,
    #[doc = " Projected callables."]
    pub callables: Vec<Callable>,
    #[doc = " External MCP catalog digest."]
    pub mcp_catalog_digest: String,
    #[doc = " Projected skills."]
    pub skills: Vec<Skill>,
}

impl Catalog {
    #[doc = " Construct a catalog from caller grants."]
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

#[doc = " Materialized file tree."]
#[derive(Debug, Clone, Default)]
pub struct Tree {
    #[doc = " Relative path to file contents."]
    pub files: BTreeMap<String, String>,
    #[doc = " Deterministic tree cache key."]
    pub cache_key: String,
}

#[doc = " Project a catalog into a file tree (removed in host collapse)."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = " Always refuses because `NornFS` projection was removed."]
pub fn project(_catalog: &Catalog) -> Result<Tree, Refusal> {
    Err(Refusal::invalid("nornfs projection has been removed"))
}

#[doc = " Collect external MCP tools into callables."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = " Never fails in compatibility mode."]
pub fn mcp_catalog(
    _sessions: &BTreeMap<String, Session>,
) -> Result<(Vec<Callable>, String), Refusal> {
    Ok((Vec::new(), String::new()))
}

#[doc = " Validate a single path segment."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = " Refuses empty or unsafe segments."]
pub fn segment(raw: &str) -> Result<(), Refusal> {
    if raw.is_empty() || raw.contains('/') || raw.contains("..") {
        return Err(Refusal::invalid("invalid path segment"));
    }
    Ok(())
}

#[doc = " Validate a relative path within a materialized tree."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = " Refuses absolute or escaping paths."]
pub fn relative_path(raw: &str) -> Result<(), Refusal> {
    if raw.is_empty() || raw.starts_with('/') || raw.split('/').any(|part| part == "..") {
        return Err(Refusal::invalid("unsafe relative path"));
    }
    Ok(())
}

#[doc = " Extract the file list recorded in a manifest JSON document."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = " Refuses invalid manifest JSON."]
pub fn manifest_files(raw: &str) -> Result<Vec<String>, Refusal> {
    let doc: serde_json::Value =
        serde_json::from_str(raw).map_err(|error| Refusal::invalid(error.to_string()))?;
    let files = doc
        .get("files")
        .and_then(serde_json::Value::as_object)
        .ok_or_else(|| Refusal::invalid("manifest missing files map"))?;
    Ok(files.keys().cloned().collect())
}
