//! Data-path lockfile and monotone-widening semantic delta gate (`#409`).

mod delta;
mod extract;

use std::collections::BTreeSet;

use norn_ir::{ArtifactEnvelope, LawIR};
use serde_json::{Map, Value, json};

pub use delta::{DataPathDelta, DeltaVerdict, PathDelta, diff_data_path_lockfiles};

pub const DATA_PATH_LOCK_FORMAT: &str = "norn.data_path_lock/1";
pub const DATA_PATH_LOCK_REVIEW_REQUIRED: &str = "data_path.lock.review_required";
pub const UNGOVERNED_ROLES: [&str; 3] = ["admin", "member", "owner"];

const DIGEST_DOMAIN: &[u8] = b"norn.data_path_lock/1\0";
const ENTRY_DOMAIN: &[u8] = b"norn.data_path_entry/1\0";
const TERMINAL_MARK: &str = "!terminal";

/// What carries data out of a path.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum PathKind {
    Write,
    Command,
    View,
    Read,
}

impl PathKind {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Write => "write",
            Self::Command => "command",
            Self::View => "view",
            Self::Read => "read",
        }
    }

    fn parse(text: &str) -> Option<Self> {
        match text {
            "write" => Some(Self::Write),
            "command" => Some(Self::Command),
            "view" => Some(Self::View),
            "read" => Some(Self::Read),
            _ => None,
        }
    }
}

/// One satisfiable way to drive a path: conjunction of role clauses and non-role conditions.
#[derive(Debug, Clone, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Grant {
    pub roles: BTreeSet<BTreeSet<String>>,
    pub conditions: BTreeSet<String>,
}

impl Grant {
    #[must_use]
    pub fn ungoverned() -> Self {
        Self {
            roles: BTreeSet::from([BTreeSet::from(UNGOVERNED_ROLES.map(str::to_owned))]),
            conditions: BTreeSet::new(),
        }
    }

    #[must_use]
    pub fn covers(&self, other: &Self) -> bool {
        self.roles
            .iter()
            .all(|clause| other.roles.iter().any(|narrow| narrow.is_subset(clause)))
            && self.conditions.is_subset(&other.conditions)
    }

    #[must_use]
    pub fn and(&self, other: &Self) -> Self {
        Self {
            roles: self.roles.union(&other.roles).cloned().collect(),
            conditions: self.conditions.union(&other.conditions).cloned().collect(),
        }
    }
}

/// One guard-normalized data path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DataPathEntry {
    pub id: String,
    pub kind: PathKind,
    pub origin: String,
    pub sink: String,
    pub sources: BTreeSet<String>,
    pub control: BTreeSet<String>,
    pub guards: BTreeSet<String>,
    pub grants: BTreeSet<Grant>,
    pub laws: BTreeSet<String>,
    pub markings: BTreeSet<String>,
    pub declassifications: BTreeSet<String>,
    pub transitions: BTreeSet<String>,
    pub transform: String,
    pub opaque: BTreeSet<String>,
}

impl DataPathEntry {
    fn new(kind: PathKind, origin: &str, sink: &str) -> Self {
        Self {
            id: format!("{}:{origin}->{sink}", kind.as_str()),
            kind,
            origin: origin.to_owned(),
            sink: sink.to_owned(),
            sources: BTreeSet::new(),
            control: BTreeSet::new(),
            guards: BTreeSet::new(),
            grants: BTreeSet::new(),
            laws: BTreeSet::new(),
            markings: BTreeSet::new(),
            declassifications: BTreeSet::new(),
            transitions: BTreeSet::new(),
            transform: String::new(),
            opaque: BTreeSet::new(),
        }
    }

    #[must_use]
    pub fn is_sensitive(&self) -> bool {
        self.kind == PathKind::Command
            || !self.markings.is_empty()
            || !self.laws.is_empty()
            || !self.declassifications.is_empty()
    }

    #[must_use]
    pub fn is_marked(&self, field: &str) -> bool {
        let prefix = format!("{field}:");
        self.markings
            .range(prefix.clone()..)
            .next()
            .is_some_and(|label| label.starts_with(&prefix))
    }

    #[must_use]
    pub fn semantics(&self) -> String {
        let mut value = self.to_json_value();
        if let Some(obj) = value.as_object_mut() {
            obj.remove("id");
            obj.remove("origin");
        }
        norn_canonical::domain_hash_hex(ENTRY_DOMAIN, &value)
            .unwrap_or_else(|e| format!("unhashable:{e}"))
    }

    #[must_use]
    pub fn to_json_value(&self) -> Value {
        let grants: Vec<Value> = self
            .grants
            .iter()
            .map(|g| json!({ "roles": g.roles, "conditions": g.conditions }))
            .collect();
        json!({
            "id": self.id,
            "kind": self.kind.as_str(),
            "origin": self.origin,
            "sink": self.sink,
            "sources": self.sources,
            "control": self.control,
            "guards": self.guards,
            "grants": grants,
            "laws": self.laws,
            "markings": self.markings,
            "declassifications": self.declassifications,
            "transitions": self.transitions,
            "transform": self.transform,
            "opaque": self.opaque,
        })
    }

    fn from_json_value(value: &Value) -> Result<Self, String> {
        let text = |k: &str| {
            value
                .get(k)
                .and_then(Value::as_str)
                .ok_or_else(|| format!("data path is missing string `{k}`"))
        };
        let kind_str = text("kind")?;
        let kind = PathKind::parse(kind_str)
            .ok_or_else(|| format!("unknown data path kind `{kind_str}`"))?;
        let mut e = Self::new(kind, text("origin")?, text("sink")?);
        let id = text("id")?;
        if e.id != id {
            return Err(format!(
                "data path id `{id}` does not match its kind, origin and sink"
            ));
        }
        for (slot, key) in [
            (&mut e.sources, "sources"),
            (&mut e.control, "control"),
            (&mut e.guards, "guards"),
            (&mut e.laws, "laws"),
            (&mut e.markings, "markings"),
            (&mut e.declassifications, "declassifications"),
            (&mut e.transitions, "transitions"),
            (&mut e.opaque, "opaque"),
        ] {
            *slot = string_set(value, key)?;
        }
        text("transform")?.clone_into(&mut e.transform);
        for g in array(value, "grants")? {
            let roles = array(g, "roles")?
                .iter()
                .map(|c| match c.as_array() {
                    Some(rs) if !rs.is_empty() => strings(rs, "roles"),
                    _ => Err("a grant role clause must be a non-empty array".to_owned()),
                })
                .collect::<Result<_, _>>()?;
            e.grants.insert(Grant {
                roles,
                conditions: string_set(g, "conditions")?,
            });
        }
        Ok(e)
    }
}

/// Canonical data-path manifest of one admitted artifact pool.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DataPathLockfile {
    pub paths: Vec<DataPathEntry>,
    pub laws: Vec<LawIR>,
    pub advisories: Vec<String>,
    pub incomplete: Vec<String>,
}

/// Derive the canonical [`DataPathLockfile`] of `artifacts`.
#[must_use]
pub fn derive_data_path_lockfile(artifacts: &[ArtifactEnvelope]) -> DataPathLockfile {
    extract::derive(artifacts)
}

impl DataPathLockfile {
    fn body(&self) -> Result<Map<String, Value>, String> {
        let mut body = Map::new();
        body.insert("format".to_owned(), json!(DATA_PATH_LOCK_FORMAT));
        body.insert(
            "paths".to_owned(),
            Value::Array(
                self.paths
                    .iter()
                    .map(DataPathEntry::to_json_value)
                    .collect(),
            ),
        );
        body.insert(
            "laws".to_owned(),
            serde_json::to_value(&self.laws).map_err(|e| e.to_string())?,
        );
        body.insert("advisories".to_owned(), json!(self.advisories));
        body.insert("incomplete".to_owned(), json!(self.incomplete));
        Ok(body)
    }

    fn digest_of(body: &Map<String, Value>) -> Result<String, String> {
        norn_canonical::domain_hash_hex(DIGEST_DOMAIN, body)
            .map(|hex| format!("sha256:{hex}"))
            .map_err(|e| e.to_string())
    }

    /// `sha256:`-prefixed digest of the canonical lockfile body.
    pub fn digest(&self) -> Result<String, String> {
        Self::digest_of(&self.body()?)
    }

    /// Canonical JSON form carrying its own digest.
    pub fn to_json_value(&self) -> Result<Value, String> {
        let mut body = self.body()?;
        let digest = Self::digest_of(&body)?;
        body.insert("digest".to_owned(), Value::String(digest));
        Ok(Value::Object(body))
    }

    /// Parse a lockfile, refusing unknown format, duplicate/unsorted paths, or bad digest.
    pub fn from_json_value(value: &Value) -> Result<Self, String> {
        if value.get("format").and_then(Value::as_str) != Some(DATA_PATH_LOCK_FORMAT) {
            return Err(format!("lockfile format must be `{DATA_PATH_LOCK_FORMAT}`"));
        }
        let paths = array(value, "paths")?
            .iter()
            .map(DataPathEntry::from_json_value)
            .collect::<Result<Vec<_>, _>>()?;
        if paths
            .windows(2)
            .any(|p| matches!(p, [l, r] if l.id >= r.id))
        {
            return Err("lockfile paths must be sorted by id with unique ids".to_owned());
        }
        let laws = serde_json::from_value(value.get("laws").cloned().unwrap_or(Value::Null))
            .map_err(|e| format!("lockfile laws: {e}"))?;
        let lockfile = Self {
            paths,
            laws,
            advisories: string_set(value, "advisories")?.into_iter().collect(),
            incomplete: string_set(value, "incomplete")?.into_iter().collect(),
        };
        if value.get("digest").and_then(Value::as_str) != Some(lockfile.digest()?.as_str()) {
            return Err("lockfile digest does not match its content".to_owned());
        }
        Ok(lockfile)
    }
}

fn array<'a>(value: &'a Value, key: &str) -> Result<&'a Vec<Value>, String> {
    value
        .get(key)
        .and_then(Value::as_array)
        .ok_or_else(|| format!("missing array `{key}`"))
}

fn string_set(value: &Value, key: &str) -> Result<BTreeSet<String>, String> {
    strings(array(value, key)?, key)
}

fn strings(items: &[Value], key: &str) -> Result<BTreeSet<String>, String> {
    items
        .iter()
        .map(|item| {
            item.as_str()
                .map(str::to_owned)
                .ok_or_else(|| format!("`{key}` must hold only strings"))
        })
        .collect()
}
