//! Data-path lockfile and monotone-widening semantic delta gate (`#409`).
//!
//! [`derive_data_path_lockfile`] maps every path data can take through an
//! admitted artifact pool (`Source -> Transform -> Guards -> Sink`) from the
//! same extracted IR the `RED-TEAM-1` Datalog analyses read: action inputs and
//! slice reads through protected writes, entity reads, view columns and
//! outbound connector commands. Each [`DataPathEntry`] records guard-normalized
//! path semantics: source and sink identity, control dependencies, effective
//! guards, access grants, IFC markings, governing laws, declassifications,
//! lifecycle transitions, a transform content hash and every opaque edge.
//!
//! [`diff_data_path_lockfiles`] compares a candidate lockfile against an
//! independently approved baseline. Renames, identical semantics, strict
//! narrowings and strengthened laws pass; any widening, weakened or removed
//! law, new declassification, changed opaque edge or undecided comparison
//! requires review and fails closed.

mod delta;
mod extract;

use std::collections::BTreeSet;

use norn_ir::{ArtifactEnvelope, LawIR};
use serde_json::{Map, Value, json};

pub use delta::{DataPathDelta, DeltaVerdict, PathDelta, diff_data_path_lockfiles};

/// Format tag of a serialized [`DataPathLockfile`].
pub const DATA_PATH_LOCK_FORMAT: &str = "norn.data_path_lock/1";

/// Diagnostic code of every data-path delta that requires review.
pub const DATA_PATH_LOCK_REVIEW_REQUIRED: &str = "data_path.lock.review_required";

/// Roles the runtime admits to an action no access policy governs, and to a
/// read of a type no read rule governs.
pub const UNGOVERNED_ROLES: [&str; 3] = ["admin", "member", "owner"];

const DIGEST_DOMAIN: &[u8] = b"norn.data_path_lock/1\0";
const ENTRY_DOMAIN: &[u8] = b"norn.data_path_entry/1\0";
const TERMINAL_MARK: &str = "!terminal";

/// What carries data out of a path.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum PathKind {
    /// An action writes a stored property.
    Write,
    /// An action enqueues an outbound connector command.
    Command,
    /// A view returns a column to its readers.
    View,
    /// A direct read or an action slice consumes stored properties.
    Read,
}

impl PathKind {
    /// The stable wire label.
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

/// One satisfiable way to drive a path: a conjunction of role clauses and
/// non-role conditions. The default grant admits any caller.
#[derive(Debug, Clone, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Grant {
    /// Role clauses that must all hold; a clause holds for any one of its
    /// roles. Empty when no role condition constrains the grant.
    pub roles: BTreeSet<BTreeSet<String>>,
    /// Canonical non-role conditions that must all hold.
    pub conditions: BTreeSet<String>,
}

impl Grant {
    /// The runtime default for an ungoverned action or read: one of
    /// [`UNGOVERNED_ROLES`], with no further condition.
    #[must_use]
    pub fn ungoverned() -> Self {
        Self {
            roles: BTreeSet::from([BTreeSet::from(UNGOVERNED_ROLES.map(str::to_owned))]),
            conditions: BTreeSet::new(),
        }
    }

    /// Whether every principal `other` admits is also admitted by `self`:
    /// each role clause of `self` is implied by a clause of `other` naming
    /// no other role, and `other` requires every condition `self` requires.
    #[must_use]
    pub fn covers(&self, other: &Self) -> bool {
        self.roles
            .iter()
            .all(|clause| other.roles.iter().any(|narrow| narrow.is_subset(clause)))
            && self.conditions.is_subset(&other.conditions)
    }

    /// Both grants at once: every role clause and condition of each.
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
    /// Stable identity: `<kind>:<origin>-><sink>`.
    pub id: String,
    /// What carries data out of the path.
    pub kind: PathKind,
    /// Action, view or entity the path starts from.
    pub origin: String,
    /// Where the data lands.
    pub sink: String,
    /// Fields, inputs and settings whose values flow into the sink.
    pub sources: BTreeSet<String>,
    /// Fields read by guards or filters that decide whether the path fires.
    pub control: BTreeSet<String>,
    /// Normalized guard expressions protecting the path.
    pub guards: BTreeSet<String>,
    /// Effective access grants allowed to drive the path.
    pub grants: BTreeSet<Grant>,
    /// Law identities governing the sink.
    pub laws: BTreeSet<String>,
    /// `<field>:<marking>` labels on the sources and sink (`protected` included).
    pub markings: BTreeSet<String>,
    /// Declared declassifications along the path.
    pub declassifications: BTreeSet<String>,
    /// Lifecycle transitions the path fires (`<id>:<from>-><to>`).
    pub transitions: BTreeSet<String>,
    /// Content hash of the transform, independent of rule identities.
    pub transform: String,
    /// Edges the extractor could not see through.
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

    /// Whether the path carries marked, protected, law-governed, declassified
    /// or outbound data, so a transform change on it needs review.
    #[must_use]
    pub fn is_sensitive(&self) -> bool {
        self.kind == PathKind::Command
            || !self.markings.is_empty()
            || !self.laws.is_empty()
            || !self.declassifications.is_empty()
    }

    /// Whether `field` carries a marking on this path.
    #[must_use]
    pub fn is_marked(&self, field: &str) -> bool {
        let prefix = format!("{field}:");
        self.markings
            .range(prefix.clone()..)
            .next()
            .is_some_and(|label| label.starts_with(&prefix))
    }

    /// Hash of the path semantics without its identity or origin, so a pure
    /// rename keeps it.
    #[must_use]
    pub fn semantics(&self) -> String {
        let mut value = self.to_json_value();
        if let Some(object) = value.as_object_mut() {
            object.remove("id");
            object.remove("origin");
        }
        norn_canonical::domain_hash_hex(ENTRY_DOMAIN, &value)
            .unwrap_or_else(|error| format!("unhashable:{error}"))
    }

    /// Canonical JSON form.
    #[must_use]
    pub fn to_json_value(&self) -> Value {
        let grants: Vec<Value> = self
            .grants
            .iter()
            .map(|grant| json!({ "roles": grant.roles, "conditions": grant.conditions }))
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
        let text = |key: &str| {
            value
                .get(key)
                .and_then(Value::as_str)
                .ok_or_else(|| format!("data path is missing string `{key}`"))
        };
        let kind = PathKind::parse(text("kind")?)
            .ok_or_else(|| format!("unknown data path kind `{}`", text("kind").unwrap_or("")))?;
        let mut entry = Self::new(kind, text("origin")?, text("sink")?);
        if entry.id != text("id")? {
            return Err(format!(
                "data path id `{}` does not match its kind, origin and sink",
                text("id")?
            ));
        }
        entry.sources = string_set(value, "sources")?;
        entry.control = string_set(value, "control")?;
        entry.guards = string_set(value, "guards")?;
        entry.laws = string_set(value, "laws")?;
        entry.markings = string_set(value, "markings")?;
        entry.declassifications = string_set(value, "declassifications")?;
        entry.transitions = string_set(value, "transitions")?;
        entry.opaque = string_set(value, "opaque")?;
        text("transform")?.clone_into(&mut entry.transform);
        for grant in array(value, "grants")? {
            let roles = array(grant, "roles")?
                .iter()
                .map(|clause| match clause.as_array() {
                    Some(roles) if !roles.is_empty() => strings(roles, "roles"),
                    _ => Err("a grant role clause must be a non-empty array".to_owned()),
                })
                .collect::<Result<_, _>>()?;
            entry.grants.insert(Grant {
                roles,
                conditions: string_set(grant, "conditions")?,
            });
        }
        Ok(entry)
    }
}

/// The canonical data-path manifest of one admitted artifact pool.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DataPathLockfile {
    /// Every data path, sorted by id with unique ids.
    pub paths: Vec<DataPathEntry>,
    /// Every law in the pool, sorted by id, compared through the law lock.
    pub laws: Vec<LawIR>,
    /// Witness-backed `RED-TEAM-1` findings over the same pool.
    pub advisories: Vec<String>,
    /// Extraction refusals; any one makes every comparison fail closed.
    pub incomplete: Vec<String>,
}

/// Derive the canonical [`DataPathLockfile`] of `artifacts` (the effective
/// pool: installed base plus candidates).
#[must_use]
pub fn derive_data_path_lockfile(artifacts: &[ArtifactEnvelope]) -> DataPathLockfile {
    extract::derive(artifacts)
}

impl DataPathLockfile {
    fn body(&self) -> Result<Map<String, Value>, String> {
        let laws = serde_json::to_value(&self.laws).map_err(|error| error.to_string())?;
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
        body.insert("laws".to_owned(), laws);
        body.insert("advisories".to_owned(), json!(self.advisories));
        body.insert("incomplete".to_owned(), json!(self.incomplete));
        Ok(body)
    }

    /// `sha256:`-prefixed digest of the canonical lockfile body.
    ///
    /// # Errors
    /// The body has no canonical JSON form.
    pub fn digest(&self) -> Result<String, String> {
        let body = Value::Object(self.body()?);
        norn_canonical::domain_hash_hex(DIGEST_DOMAIN, &body)
            .map(|hex| format!("sha256:{hex}"))
            .map_err(|error| error.to_string())
    }

    /// Canonical JSON form carrying its own digest.
    ///
    /// # Errors
    /// The body has no canonical JSON form.
    pub fn to_json_value(&self) -> Result<Value, String> {
        let digest = self.digest()?;
        let mut body = self.body()?;
        body.insert("digest".to_owned(), Value::String(digest));
        Ok(Value::Object(body))
    }

    /// Parse a lockfile, refusing an unknown format, duplicate or unsorted
    /// paths, or a digest that does not match its content.
    ///
    /// # Errors
    /// The value is not a well-formed, untampered lockfile.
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
            .any(|pair| matches!(pair, [left, right] if left.id >= right.id))
        {
            return Err("lockfile paths must be sorted by id with unique ids".to_owned());
        }
        let laws =
            serde_json::from_value::<Vec<LawIR>>(value.get("laws").cloned().unwrap_or(Value::Null))
                .map_err(|error| format!("lockfile laws: {error}"))?;
        let lockfile = Self {
            paths,
            laws,
            advisories: string_set(value, "advisories")?.into_iter().collect(),
            incomplete: string_set(value, "incomplete")?.into_iter().collect(),
        };
        let recorded = value.get("digest").and_then(Value::as_str);
        if recorded != Some(lockfile.digest()?.as_str()) {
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

#[cfg(test)]
mod tests;
