//! Compatibility shim for CLI `norn mount` after NornFS removal.

use std::collections::BTreeMap;

use crate::mcp::Session;
use crate::refusal::Refusal;

/// Manifest file name within a materialized tree.
pub const MANIFEST: &str = "manifest.json";

/// One projected skill document.
#[derive(Debug, Clone)]
pub struct Skill {
    /// Skill identifier.
    pub name: String,
    /// Markdown body.
    pub body: String,
}

/// Caller-scoped grants snapshot.
#[derive(Debug, Clone, Default)]
pub struct Grants {
    /// Active model hash.
    pub model_hash: String,
    /// Active definitions version.
    pub definitions_version: u64,
}

/// One projected callable entry.
#[derive(Debug, Clone)]
pub struct Callable;

/// Projected caller catalog.
#[derive(Debug, Clone, Default)]
pub struct Catalog {
    /// Model hash.
    pub model_hash: String,
    /// Definitions version.
    pub definitions_version: u64,
    /// Projected callables.
    pub callables: Vec<Callable>,
    /// External MCP catalog digest.
    pub mcp_catalog_digest: String,
    /// Projected skills.
    pub skills: Vec<Skill>,
}

impl Catalog {
    /// Construct a catalog from caller grants.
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

/// Materialized file tree.
#[derive(Debug, Clone, Default)]
pub struct Tree {
    /// Relative path to file contents.
    pub files: BTreeMap<String, String>,
    /// Deterministic tree cache key.
    pub cache_key: String,
}

/// Project a catalog into a file tree (removed in host collapse).
///
/// # Errors
/// Always refuses because `NornFS` projection was removed.
pub fn project(_catalog: &Catalog) -> Result<Tree, Refusal> {
    Err(Refusal::invalid("nornfs projection has been removed"))
}

/// Collect external MCP tools into callables.
///
/// # Errors
/// Never fails in compatibility mode.
pub fn mcp_catalog(
    _sessions: &BTreeMap<String, Session>,
) -> Result<(Vec<Callable>, String), Refusal> {
    Ok((Vec::new(), String::new()))
}

/// Validate a single path segment.
///
/// # Errors
/// Refuses empty or unsafe segments.
pub fn segment(raw: &str) -> Result<(), Refusal> {
    if raw.is_empty() || raw.contains('/') || raw.contains("..") {
        return Err(Refusal::invalid("invalid path segment"));
    }
    Ok(())
}

/// Validate a relative path within a materialized tree.
///
/// # Errors
/// Refuses absolute or escaping paths.
pub fn relative_path(raw: &str) -> Result<(), Refusal> {
    if raw.is_empty() || raw.starts_with('/') || raw.split('/').any(|part| part == "..") {
        return Err(Refusal::invalid("unsafe relative path"));
    }
    Ok(())
}

/// Extract the file list recorded in a manifest JSON document.
///
/// # Errors
/// Refuses invalid manifest JSON.
pub fn manifest_files(raw: &str) -> Result<Vec<String>, Refusal> {
    let doc: serde_json::Value =
        serde_json::from_str(raw).map_err(|error| Refusal::invalid(error.to_string()))?;
    let files = doc
        .get("files")
        .and_then(serde_json::Value::as_object)
        .ok_or_else(|| Refusal::invalid("manifest missing files map"))?;
    Ok(files.keys().cloned().collect())
}
