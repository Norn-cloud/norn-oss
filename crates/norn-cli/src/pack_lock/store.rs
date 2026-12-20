use super::fsx::Root;
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};

pub(super) type Files = BTreeMap<String, Vec<u8>>;
pub(super) type Hashes = BTreeMap<String, String>;

pub(super) const LOCK_FILE: &str = "norn-packs.lock.json";
const LOCK_FORMAT: &str = "norn-pack-lock/2";
const FORBIDDEN: &[char] = &['\\', ':', '*', '?', '"', '<', '>', '|'];

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Source {
    Git(String),
    Local(PathBuf),
}

impl Source {
    pub(super) fn parse(from: &str, base: &Path) -> Result<Self, String> {
        if let Some(rest) = from.strip_prefix("https://") {
            if rest.is_empty() || from.chars().any(|c| c.is_whitespace() || c.is_control()) {
                return Err(format!("`{from}` is not a usable https URL"));
            }
            return Ok(Self::Git(from.to_owned()));
        }
        let local = from.strip_prefix("file://").or_else(|| {
            (from.starts_with('/') || from.starts_with("./") || from.starts_with("../"))
                .then_some(from)
        });
        if let Some(path) = local {
            let path = base.join(path);
            let canonical = path
                .canonicalize()
                .map_err(|error| format!("{}: {error}", path.display()))?;
            return Ok(Self::Local(canonical));
        }
        let mut parts = from.split('/');
        if let (Some(owner), Some(name), None) = (parts.next(), parts.next(), parts.next())
            && slug_part(owner)
            && slug_part(name)
        {
            return Ok(Self::Git(format!("https://github.com/{owner}/{name}.git")));
        }
        Err(format!(
            "`{from}` is not owner/name, an https:// URL, a file:// URL or a path starting with /, ./ or ../"
        ))
    }

    pub(super) fn fetch_target(&self) -> String {
        match self {
            Self::Git(url) => url.clone(),
            Self::Local(path) => path.to_string_lossy().into_owned(),
        }
    }

    fn fields(&self) -> (&'static str, String) {
        match self {
            Self::Git(url) => ("git", url.clone()),
            Self::Local(path) => ("path", path.to_string_lossy().into_owned()),
        }
    }

    fn from_fields(kind: &str, location: &str) -> Result<Self, String> {
        match kind {
            "git" if location.starts_with("https://") => Ok(Self::Git(location.to_owned())),
            "path" if Path::new(location).is_absolute() => Ok(Self::Local(PathBuf::from(location))),
            _ => Err(format!("{LOCK_FILE}: unknown source `{kind}` `{location}`")),
        }
    }
}

fn slug_part(part: &str) -> bool {
    !part.is_empty()
        && !part.starts_with('.')
        && part
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PackKind {
    SourceV2,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Entry {
    pub(super) source: Source,
    pub(super) pack_kind: Option<PackKind>,
    pub(super) path: String,
    pub(super) reference: String,
    pub(super) commit: String,
    pub(super) target: String,
    pub(super) files: Hashes,
}

pub(super) type Lock = BTreeMap<String, Entry>;

pub(super) fn digest(bytes: &[u8]) -> String {
    format!("sha256:{}", norn_api::uploads::sha256_hex(bytes))
}

pub(super) fn digests(files: &Files) -> Hashes {
    files
        .iter()
        .map(|(path, bytes)| (path.clone(), digest(bytes)))
        .collect()
}

fn lines(fields: &[(&str, &str)], files: &Hashes) -> Vec<u8> {
    let mut out = Vec::new();
    for (key, value) in fields {
        out.extend_from_slice(key.as_bytes());
        out.push(0);
        out.extend_from_slice(value.as_bytes());
        out.push(b'\n');
    }
    for (path, hash) in files {
        out.extend_from_slice(b"file\0");
        out.extend_from_slice(path.as_bytes());
        out.push(0);
        out.extend_from_slice(hash.as_bytes());
        out.push(b'\n');
    }
    out
}

pub(super) fn tree_digest(files: &Hashes) -> String {
    digest(&lines(&[], files))
}

pub(super) fn entry_digest(pack: &str, entry: &Entry) -> String {
    let (kind, location) = entry.source.fields();
    let mut fields = vec![
        ("pack", pack),
        ("source.kind", kind),
        ("source.location", &location),
        ("source.path", &entry.path),
        ("source.ref", &entry.reference),
        ("source.commit", &entry.commit),
        ("target", &entry.target),
    ];
    if entry.pack_kind == Some(PackKind::SourceV2) {
        fields.push(("pack.kind", "source-v2"));
    }
    digest(&lines(&fields, &entry.files))
}

pub(super) fn checked_relative(path: &str) -> Result<PathBuf, String> {
    let candidate = Path::new(path);
    let normal = !path.is_empty()
        && path.is_ascii()
        && !path
            .chars()
            .any(|c| c.is_ascii_control() || FORBIDDEN.contains(&c))
        && !path
            .split('/')
            .any(|part| part.is_empty() || part.ends_with(['.', ' ']) || part.starts_with(' '))
        && candidate
            .components()
            .all(|component| matches!(component, Component::Normal(_)));
    if normal {
        Ok(candidate.to_path_buf())
    } else {
        Err(format!(
            "`{path}` must be a relative path of printable ASCII without `..`, empty or dot-ended parts, or {FORBIDDEN:?}"
        ))
    }
}

pub(super) fn check_layout<'a>(
    entries: impl IntoIterator<Item = (&'a str, bool)>,
) -> Result<(), String> {
    let mut spelling: BTreeMap<String, (String, bool)> = BTreeMap::new();
    for (path, leaf_is_dir) in entries {
        checked_relative(path)?;
        let parts: Vec<&str> = path.split('/').collect();
        let mut prefix = String::new();
        for (index, part) in parts.iter().enumerate() {
            if !prefix.is_empty() {
                prefix.push('/');
            }
            prefix.push_str(part);
            let is_dir = leaf_is_dir || index.saturating_add(1) < parts.len();
            let folded = prefix.to_ascii_lowercase();
            match spelling.get(&folded) {
                Some((other, _)) if *other != prefix => {
                    return Err(format!(
                        "`{other}` and `{prefix}` differ only by case; they collide on a case-insensitive filesystem"
                    ));
                }
                Some((_, was_dir)) if *was_dir != is_dir => {
                    return Err(format!("`{prefix}` is both a file and a directory"));
                }
                Some(_) | None => {
                    spelling.insert(folded, (prefix.clone(), is_dir));
                }
            }
        }
    }
    Ok(())
}

pub(super) fn check_collisions<'a>(
    paths: impl IntoIterator<Item = &'a String>,
) -> Result<(), String> {
    let mut seen: BTreeSet<&String> = BTreeSet::new();
    let mut entries = Vec::new();
    for path in paths {
        if !seen.insert(path) {
            return Err(format!("`{path}` appears twice"));
        }
        entries.push((path.as_str(), false));
    }
    check_layout(entries)
}

pub(super) fn check_targets<'a>(
    targets: impl IntoIterator<Item = &'a String>,
) -> Result<(), String> {
    let targets: Vec<&String> = targets.into_iter().collect();
    for target in &targets {
        let nested = format!("{}/", target.to_ascii_lowercase());
        if let Some(other) = targets
            .iter()
            .find(|other| other.to_ascii_lowercase().starts_with(&nested))
        {
            return Err(format!(
                "pack copy `{other}` sits inside pack copy `{target}`"
            ));
        }
    }
    check_collisions(targets.iter().copied())
}

pub(super) fn project_root(project: &Path) -> Result<Root, String> {
    let root = Root::open(project)?;
    if root.read("norn.json")?.is_none() {
        return Err(format!(
            "{} holds no norn.json; run pack commands from a Norn project or use norn add <pack> --init <name> --org <org> --env <env> in an empty directory",
            root.path().display()
        ));
    }
    Ok(root)
}

pub(super) fn read_lock(root: &Root) -> Result<Lock, String> {
    let Some(bytes) = root.read(LOCK_FILE)? else {
        return Ok(Lock::new());
    };
    parse_lock(&bytes)
}

pub(super) fn parse_lock(bytes: &[u8]) -> Result<Lock, String> {
    let document: Value =
        serde_json::from_slice(bytes).map_err(|error| format!("{LOCK_FILE}: {error}"))?;
    if document.get("format").and_then(Value::as_str) != Some(LOCK_FORMAT) {
        return Err(format!("{LOCK_FILE} is not {LOCK_FORMAT}"));
    }
    let packs = document
        .get("packs")
        .and_then(Value::as_object)
        .ok_or_else(|| format!("{LOCK_FILE} has no packs object"))?;
    let lock: Lock = packs
        .iter()
        .map(|(name, entry)| Ok((name.clone(), parse_entry(name, entry)?)))
        .collect::<Result<_, String>>()?;
    check_targets(lock.values().map(|entry| &entry.target))?;
    Ok(lock)
}

fn text_at<'v>(value: &'v Value, pointer: &str, pack: &str) -> Result<&'v str, String> {
    value
        .pointer(pointer)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("{LOCK_FILE}: pack `{pack}` lacks {pointer}"))
}

pub(super) fn parse_hashes(value: Option<&Value>, what: &str) -> Result<Hashes, String> {
    value
        .and_then(Value::as_object)
        .ok_or_else(|| format!("{what} lacks files"))?
        .iter()
        .map(|(path, hash)| {
            checked_relative(path)?;
            let hash = hash
                .as_str()
                .filter(|hash| {
                    hash.strip_prefix("sha256:")
                        .is_some_and(|hex| hex.len() == 64)
                })
                .ok_or_else(|| format!("{what}: {path} has no sha256"))?;
            Ok((path.clone(), hash.to_owned()))
        })
        .collect()
}

fn parse_entry(pack: &str, value: &Value) -> Result<Entry, String> {
    checked_relative(pack)?;
    let files = parse_hashes(value.get("files"), &format!("{LOCK_FILE}: pack `{pack}`"))?;
    check_collisions(files.keys())?;
    let target = text_at(value, "/target", pack)?.to_owned();
    checked_relative(&target)?;
    let path = text_at(value, "/source/path", pack)?.to_owned();
    checked_relative(&path)?;
    let entry = Entry {
        source: Source::from_fields(
            text_at(value, "/source/kind", pack)?,
            text_at(value, "/source/location", pack)?,
        )?,
        pack_kind: match value.get("packKind") {
            None => None,
            Some(Value::String(kind)) if kind == "source-v2" => Some(PackKind::SourceV2),
            Some(_) => {
                return Err(format!(
                    "{LOCK_FILE}: pack `{pack}` has an unsupported packKind"
                ));
            }
        },
        path,
        reference: text_at(value, "/source/ref", pack)?.to_owned(),
        commit: text_at(value, "/source/commit", pack)?.to_owned(),
        target,
        files,
    };
    if text_at(value, "/treeSha256", pack)? != tree_digest(&entry.files)
        || text_at(value, "/entrySha256", pack)? != entry_digest(pack, &entry)
    {
        return Err(format!(
            "{LOCK_FILE}: pack `{pack}` does not match its integrity hashes; the lock was edited by hand"
        ));
    }
    Ok(entry)
}

pub(super) fn hashes_json(files: &Hashes) -> Value {
    let mut map = Map::new();
    for (path, hash) in files {
        map.insert(path.clone(), json!(hash));
    }
    Value::Object(map)
}

pub(super) fn render_lock(lock: &Lock) -> String {
    let mut packs = Map::new();
    for (name, entry) in lock {
        let (kind, location) = entry.source.fields();
        let mut source = Map::new();
        source.insert("commit".to_owned(), json!(entry.commit));
        source.insert("kind".to_owned(), json!(kind));
        source.insert("location".to_owned(), json!(location));
        source.insert("path".to_owned(), json!(entry.path));
        source.insert("ref".to_owned(), json!(entry.reference));
        let mut fields = Map::new();
        fields.insert("entrySha256".to_owned(), json!(entry_digest(name, entry)));
        fields.insert("files".to_owned(), hashes_json(&entry.files));
        fields.insert("source".to_owned(), Value::Object(source));
        if entry.pack_kind == Some(PackKind::SourceV2) {
            fields.insert("packKind".to_owned(), json!("source-v2"));
        }
        fields.insert("target".to_owned(), json!(entry.target));
        fields.insert("treeSha256".to_owned(), json!(tree_digest(&entry.files)));
        packs.insert(name.clone(), Value::Object(fields));
    }
    let mut document = Map::new();
    document.insert("format".to_owned(), json!(LOCK_FORMAT));
    document.insert("packs".to_owned(), Value::Object(packs));
    let mut text = serde_json::to_string_pretty(&Value::Object(document)).unwrap_or_default();
    text.push('\n');
    text
}

pub(super) fn write_lock(root: &Root, lock: &Lock) -> Result<(), String> {
    root.write(LOCK_FILE, render_lock(lock).as_bytes())
}
