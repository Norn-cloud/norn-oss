#![forbid(unsafe_code)]

mod merge;
mod store;
#[cfg(test)]
mod tests;

use merge::{Labels, Merged, changes, has_markers, needs_explicit_resolution, three_way, unified};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use store::{
    check_layout, checked_pack_name, checked_target, digest, entry_digest, hashes_json,
    parse_hashes, tree_digest,
};

pub use store::{
    Entry, Files, Hashes, LOCK_FILE, Lock, PackKind, Source, check_collisions, checked_relative,
    digests, read_lock, sha256_hex, write_lock,
};

const UPDATE_FORMAT: &str = "norn-pack-update/4";
pub const MAX_FILE_BYTES: usize = 64 * 1024 * 1024;

pub trait Project {
    type Guard;

    fn lock(&self) -> Result<Self::Guard, String>;
    fn read(&self, rel: &str) -> Result<Option<Vec<u8>>, String>;
    fn read_tree(&self, rel: &str) -> Result<Files, String>;
    fn layout(&self, rel: &str) -> Result<Vec<(String, bool)>, String>;
    fn write_file(&self, rel: &str, bytes: &[u8]) -> Result<(), String>;
    fn write_document(&self, rel: &str, document: &Value) -> Result<(), String>;
    fn remove(&self, rel: &str) -> Result<(), String>;
    fn remove_tree(&self, rel: &str) -> Result<(), String>;

    fn write_tree(&self, dir: &str, files: &Files) -> Result<(), String> {
        for (relative, bytes) in files {
            self.write_file(&format!("{dir}/{relative}"), bytes)?;
        }
        Ok(())
    }
}

pub trait Repository {
    fn resolve(&self, reference: &str) -> Result<String, String>;
    fn pack_info(&self, commit: &str, pack: &str) -> Result<(String, Option<PackKind>), String>;
    fn files(&self, commit: &str, path: &str) -> Result<Files, String>;
}

#[derive(Debug, Clone, Copy)]
pub struct AddRequest<'a> {
    pub pack: &'a str,
    pub from: &'a str,
    pub reference: &'a str,
    pub to: Option<&'a str>,
    pub required_kind: Option<PackKind>,
}

pub fn project_sources(bytes: &[u8]) -> Result<Vec<PathBuf>, String> {
    store::CompatibleSourceBundle::verify(bytes, store::LOCK_FORMAT)
        .map(store::CompatibleSourceBundle::into_sources)
}

fn short(commit: &str) -> &str {
    commit.get(..12).unwrap_or(commit)
}

pub fn add<R: Repository>(
    root: &impl Project,
    fetch: impl FnOnce(&Source) -> Result<R, String>,
    project: &Path,
    request: AddRequest<'_>,
) -> Result<String, String> {
    let AddRequest {
        pack,
        from,
        reference,
        to,
        required_kind,
    } = request;
    checked_pack_name(pack)?;
    checked_reference(reference)?;
    let _guard = root.lock()?;
    let mut lock = read_lock(root)?;
    if lock.contains_key(pack) {
        return Err(format!(
            "pack `{pack}` is already in {LOCK_FILE}; use `norn pack update`"
        ));
    }
    let pack_name = pack.to_owned();
    check_collisions(lock.keys().chain([&pack_name]))?;
    let default_target = format!("packs/{pack}");
    let target = to
        .unwrap_or(&default_target)
        .trim_end_matches('/')
        .to_owned();
    checked_target(&target)?;
    let targets: Vec<String> = lock
        .values()
        .map(|entry| entry.target.clone())
        .chain([target.clone()])
        .collect();
    store::check_targets(&targets)?;
    if !root.read_tree(&target)?.is_empty() {
        return Err(format!("{target} already exists and is not empty"));
    }
    let source = Source::parse(from, project)?;
    let upstream = fetch(&source)?;
    let commit = upstream.resolve(reference)?;
    if !is_commit_id(&commit) {
        return Err(format!("upstream returned an invalid commit id `{commit}`"));
    }
    let (path, pack_kind) = upstream.pack_info(&commit, pack)?;
    checked_relative(&path)?;
    if required_kind.is_some() && pack_kind != required_kind {
        return Err("--init requires a source-v2 pack".to_owned());
    }
    let files = upstream.files(&commit, &path)?;
    preflight(root, &target, &files)?;
    root.write_tree(&target, &files)?;
    lock.insert(
        pack_name,
        Entry {
            source,
            pack_kind,
            path,
            reference: reference.to_owned(),
            commit: commit.clone(),
            target: target.clone(),
            files: digests(&files),
        },
    );
    write_lock(root, &lock)?;
    Ok(format!(
        "added {pack} from {from}@{} into {target} ({} files); locked in {LOCK_FILE}",
        short(&commit),
        files.len()
    ))
}

fn locked(root: &impl Project, pack: &str) -> Result<Entry, String> {
    checked_pack_name(pack)?;
    read_lock(root)?
        .get(pack)
        .cloned()
        .ok_or_else(|| format!("pack `{pack}` is not in {LOCK_FILE}; use `norn pack add`"))
}

fn verified_base(
    upstream: &impl Repository,
    pack: &str,
    entry: &Entry,
) -> Result<(Files, Option<PackKind>), String> {
    let commit = upstream.resolve(&entry.commit).map_err(|error| {
        format!(
            "locked commit {} is gone upstream: {error}",
            short(&entry.commit)
        )
    })?;
    if commit != entry.commit {
        return Err(format!(
            "the lock's pack path for `{pack}` does not match the upstream index at {}",
            short(&entry.commit)
        ));
    }
    let (path, pack_kind) = upstream.pack_info(&commit, pack)?;
    if path != entry.path {
        return Err(format!(
            "the lock's pack path for `{pack}` does not match the upstream index at {}",
            short(&entry.commit)
        ));
    }
    if entry.pack_kind.is_some() && pack_kind != entry.pack_kind {
        return Err(format!(
            "the lock's pack kind for `{pack}` does not match the pinned upstream index"
        ));
    }
    let base = upstream.files(&entry.commit, &entry.path)?;
    if digests(&base) != entry.files {
        return Err(format!(
            "upstream {} no longer matches the locked file hashes for `{pack}`",
            short(&entry.commit)
        ));
    }
    Ok((base, pack_kind))
}

struct Sides {
    entry: Entry,
    pack_kind: Option<PackKind>,
    commit: String,
    path: String,
    base: Files,
    local: Files,
    theirs: Files,
}

fn sides<R: Repository>(
    root: &impl Project,
    fetch: impl FnOnce(&Source) -> Result<R, String>,
    pack: &str,
    reference: Option<&str>,
) -> Result<Sides, String> {
    checked_pack_name(pack)?;
    if let Some(reference) = reference {
        checked_reference(reference)?;
    }
    let entry = locked(root, pack)?;
    let target_reference = checked_reference(reference.unwrap_or(&entry.reference))?;
    let upstream = fetch(&entry.source)?;
    let (base, base_kind) = verified_base(&upstream, pack, &entry)?;
    let commit = upstream.resolve(target_reference)?;
    if !is_commit_id(&commit) {
        return Err(format!("upstream returned an invalid commit id `{commit}`"));
    }
    let (path, pack_kind) = upstream.pack_info(&commit, pack)?;
    checked_relative(&path)?;
    if pack_kind != base_kind {
        return Err(format!(
            "upstream pack `{pack}` changed kind; re-add it to record the new kind explicitly"
        ));
    }
    let theirs = upstream.files(&commit, &path)?;
    check_collisions(theirs.keys())?;
    let local = root.read_tree(&entry.target)?;
    check_collisions(local.keys())?;
    Ok(Sides {
        entry,
        pack_kind,
        commit,
        path,
        base,
        local,
        theirs,
    })
}

pub fn diff<R: Repository>(
    root: &impl Project,
    fetch: impl FnOnce(&Source) -> Result<R, String>,
    pack: &str,
    reference: Option<&str>,
) -> Result<String, String> {
    checked_pack_name(pack)?;
    let sides = sides(root, fetch, pack, reference)?;
    let local = changes(&sides.base, &sides.local);
    let upstream = changes(&sides.base, &sides.theirs);
    let mut out = String::new();
    let _header = writeln!(
        out,
        "pack {pack}: locked {} → upstream {}",
        short(&sides.entry.commit),
        short(&sides.commit)
    );
    if sides.pack_kind != sides.entry.pack_kind {
        out.push_str("Lock update available: include this source-v2 pack in project checks.\n");
    }
    section(
        &mut out,
        "Local edits (locked upstream → your copy)",
        &local,
        &sides.base,
        &sides.local,
    );
    section(
        &mut out,
        "Upstream changes (locked → new upstream)",
        &upstream,
        &sides.base,
        &sides.theirs,
    );
    let both: Vec<&String> = local
        .iter()
        .filter(|(path, _)| {
            upstream.iter().any(|(other, _)| other == path)
                && sides.local.get(path) != sides.theirs.get(path)
        })
        .map(|(path, _)| path)
        .collect();
    let _title = writeln!(out, "\nLikely conflicts: {}", both.len());
    for path in both {
        let _line = writeln!(out, "  {path}");
    }
    Ok(out)
}

fn section(
    out: &mut String,
    title: &str,
    list: &[(String, merge::Change)],
    from: &Files,
    to: &Files,
) {
    let _title = writeln!(out, "\n{title}: {}", list.len());
    for (path, change) in list {
        let _line = writeln!(out, "  {} {path}", change.label());
    }
    for (path, _) in list {
        out.push_str(&unified(
            path,
            from.get(path).map(Vec::as_slice),
            to.get(path).map(Vec::as_slice),
        ));
    }
}

fn staging(pack: &str) -> Result<String, String> {
    checked_pack_name(pack)?;
    Ok(format!(".norn/pack-updates/{pack}"))
}

fn merge_sides(entry: &Entry, commit: &str, base: &Files, local: &Files, theirs: &Files) -> Merged {
    let base_label = format!("locked {}", short(&entry.commit));
    let theirs_label = format!("upstream {}", short(commit));
    three_way(
        base,
        local,
        theirs,
        &Labels {
            base: &base_label,
            theirs: &theirs_label,
        },
    )
}

pub fn stage_update<R: Repository>(
    root: &impl Project,
    fetch: impl FnOnce(&Source) -> Result<R, String>,
    pack: &str,
    reference: Option<&str>,
) -> Result<String, String> {
    checked_pack_name(pack)?;
    let _guard = root.lock()?;
    let sides = sides(root, fetch, pack, reference)?;
    let record_kind = sides.pack_kind != sides.entry.pack_kind;
    if !record_kind && sides.commit == sides.entry.commit && sides.path == sides.entry.path {
        return Ok(format!(
            "{pack} is already at upstream {}",
            short(&sides.commit)
        ));
    }
    let merged = merge_sides(
        &sides.entry,
        &sides.commit,
        &sides.base,
        &sides.local,
        &sides.theirs,
    );
    if let Some((path, _)) = merged
        .files
        .iter()
        .find(|(_, bytes)| bytes.len() > MAX_FILE_BYTES)
    {
        return Err(format!(
            "merging `{path}` would produce a file larger than 64 MiB; resolve it by hand"
        ));
    }
    preflight(root, &sides.entry.target, &merged.files)?;
    let directory = staging(pack)?;
    let snapshot = format!("{directory}/{}", sides.commit);
    root.remove_tree(&snapshot)?;
    root.write_tree(&format!("{snapshot}/tree"), &merged.files)?;
    root.write_tree(&format!("{snapshot}/local"), &sides.local)?;
    let mut patch = String::new();
    for (path, _) in changes(&sides.local, &merged.files) {
        patch.push_str(&unified(
            &format!("{}/{path}", sides.entry.target),
            sides.local.get(&path).map(Vec::as_slice),
            merged.files.get(&path).map(Vec::as_slice),
        ));
    }
    root.write_file(&format!("{snapshot}/update.patch"), patch.as_bytes())?;
    let bundle = store::CompatibleSourceBundle::read_required(root, store::LOCK_FORMAT)?;
    let pending = Pending {
        pack: pack.to_owned(),
        entry: bundle.pack_digest(pack)?.to_owned(),
        lock_format: bundle.format().to_owned(),
        commit: sides.commit.clone(),
        path: sides.path.clone(),
        reference: reference.unwrap_or(&sides.entry.reference).to_owned(),
        local: digests(&sides.local),
        theirs: digests(&sides.theirs),
        merged: digests(&merged.files),
        installed: None,
        conflicts: merged
            .conflicts
            .iter()
            .map(|(path, reason)| (path.clone(), (*reason).to_owned()))
            .collect(),
    };
    pending.write(root, &directory)?;
    let mut out = String::new();
    let _header = writeln!(
        out,
        "staged {pack}: locked {} → upstream {} in {snapshot}",
        short(&sides.entry.commit),
        short(&sides.commit)
    );
    if record_kind {
        out.push_str(
            "Continuing this update will include this source-v2 pack in project checks.\n",
        );
    }
    let _count = writeln!(
        out,
        "changed files: {}",
        changes(&sides.local, &merged.files).len()
    );
    let _title = writeln!(out, "conflicts: {}", merged.conflicts.len());
    for (path, reason) in &merged.conflicts {
        let _line = writeln!(out, "  {path}: {reason}");
    }
    let _next = writeln!(
        out,
        "nothing in the copy changed; review update.patch, then run `norn pack update {pack} --write`"
    );
    Ok(out)
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Pending {
    pack: String,
    entry: String,
    lock_format: String,
    commit: String,
    path: String,
    reference: String,
    local: Hashes,
    theirs: Hashes,
    merged: Hashes,
    conflicts: Vec<(String, String)>,
    installed: Option<String>,
}

fn preflight(root: &impl Project, target: &str, output: &Files) -> Result<(), String> {
    let existing = root.layout(target)?;
    let mut entries: std::collections::BTreeMap<&str, bool> = existing
        .iter()
        .map(|(path, is_dir)| (path.as_str(), *is_dir))
        .collect();
    for path in output.keys() {
        if entries.get(path.as_str()) == Some(&true) {
            return Err(format!(
                "`{path}` is a directory in {target}; the update needs a file there"
            ));
        }
        entries.insert(path.as_str(), false);
    }
    check_layout(entries)
}

impl Pending {
    fn binding(&self) -> String {
        let mut text = String::new();
        for field in [
            &self.pack,
            &self.entry,
            &self.lock_format,
            &self.commit,
            &self.path,
            &self.reference,
        ] {
            let _field = write!(text, "{}:{field},", field.len());
        }
        for hashes in [&self.local, &self.theirs, &self.merged] {
            let _tree = write!(text, "{},", tree_digest(hashes));
        }
        for (path, reason) in &self.conflicts {
            let _conflict = write!(text, "{}:{path},{}:{reason},", path.len(), reason.len());
        }
        let installed = self.installed.as_deref().unwrap_or_default();
        let _installed = write!(text, "{}:{installed},", installed.len());
        digest(text.as_bytes())
    }

    fn write(&self, root: &impl Project, directory: &str) -> Result<(), String> {
        let document = json!({
            "format": UPDATE_FORMAT,
            "pack": self.pack,
            "entrySha256": self.entry,
            "lockFormat": self.lock_format,
            "commit": self.commit,
            "path": self.path,
            "ref": self.reference,
            "local": hashes_json(&self.local),
            "theirs": hashes_json(&self.theirs),
            "merged": hashes_json(&self.merged),
            "conflicts": self.conflicts.iter().map(|(path, reason)| json!({"path": path, "reason": reason})).collect::<Vec<_>>(),
            "installedSha256": self.installed,
            "bindingSha256": self.binding(),
        });
        root.write_document(&format!("{directory}/pending.json"), &document)
    }

    fn read(root: &impl Project, pack: &str, entry: &Entry) -> Result<Self, String> {
        let directory = staging(pack)?;
        let where_ = format!("{directory}/pending.json");
        let bytes = root.read(&where_)?.ok_or_else(|| {
            format!("no staged update for `{pack}`; run `norn pack update {pack}` first")
        })?;
        let value: Value =
            serde_json::from_slice(&bytes).map_err(|error| format!("{where_}: {error}"))?;
        let text = |key: &str| {
            value
                .get(key)
                .and_then(Value::as_str)
                .map(str::to_owned)
                .ok_or_else(|| format!("{where_} lacks {key}"))
        };
        if value.get("format").and_then(Value::as_str) != Some(UPDATE_FORMAT) {
            return Err(format!(
                "{where_} is not {UPDATE_FORMAT}; run `norn pack update {pack}` again"
            ));
        }
        let conflicts = value
            .get("conflicts")
            .and_then(Value::as_array)
            .ok_or_else(|| format!("{where_} lacks conflicts"))?
            .iter()
            .map(|item| {
                let path = item
                    .get("path")
                    .and_then(Value::as_str)
                    .ok_or_else(|| format!("{where_}: malformed conflict"))?;
                checked_relative(path)?;
                let reason = item
                    .get("reason")
                    .and_then(Value::as_str)
                    .ok_or_else(|| format!("{where_}: malformed conflict"))?;
                Ok((path.to_owned(), reason.to_owned()))
            })
            .collect::<Result<Vec<_>, String>>()?;
        let pending = Self {
            pack: text("pack")?,
            entry: text("entrySha256")?,
            lock_format: text("lockFormat")?,
            commit: text("commit")?,
            path: text("path")?,
            reference: text("ref")?,
            local: parse_hashes(value.get("local"), &where_)?,
            theirs: parse_hashes(value.get("theirs"), &where_)?,
            merged: parse_hashes(value.get("merged"), &where_)?,
            conflicts,
            installed: value
                .get("installedSha256")
                .and_then(Value::as_str)
                .map(str::to_owned),
        };
        if text("bindingSha256")? != pending.binding() {
            return Err(format!(
                "{where_} does not match its binding hash; run `norn pack update {pack}` again"
            ));
        }
        checked_relative(&pending.path)?;
        checked_reference(&pending.reference)?;
        check_collisions(pending.local.keys())?;
        check_collisions(pending.theirs.keys())?;
        check_collisions(pending.merged.keys())?;
        if pending.pack != pack
            || !is_commit_id(&pending.commit)
            || pending.entry != entry_digest(pack, entry)
        {
            return Err(format!(
                "{where_} was staged against another lock state; run `norn pack update {pack}` again"
            ));
        }
        Ok(pending)
    }

    fn staged_tree(&self, root: &impl Project) -> Result<Files, String> {
        let tree = root.read_tree(&format!("{}/{}/tree", staging(&self.pack)?, self.commit))?;
        if digests(&tree) != self.merged {
            return Err(format!(
                "the staged tree for `{}` does not match pending.json; run `norn pack update` again",
                self.pack
            ));
        }
        Ok(tree)
    }
}

pub fn apply_update(root: &impl Project, pack: &str) -> Result<String, String> {
    checked_pack_name(pack)?;
    let _guard = root.lock()?;
    let entry = locked(root, pack)?;
    let pending = Pending::read(root, pack, &entry)?;
    let current_bundle = store::CompatibleSourceBundle::read_required(root, store::LOCK_FORMAT)?;
    current_bundle.verify_pack_receipt(pack, &pending.lock_format, &pending.entry)?;
    let staged = pending.staged_tree(root)?;
    let local = root.read_tree(&entry.target)?;
    if digests(&local) != pending.local {
        return Err(format!(
            "{} changed since the update was staged; run `norn pack update {pack}` again",
            entry.target
        ));
    }
    preflight(root, &entry.target, &staged)?;
    for path in local.keys().filter(|path| !staged.contains_key(*path)) {
        root.remove(&format!("{}/{path}", entry.target))?;
    }
    for (path, bytes) in &staged {
        if local.get(path) != Some(bytes) {
            root.write_file(&format!("{}/{path}", entry.target), bytes)?;
        }
    }
    let installed = root.read_tree(&entry.target)?;
    let mut pending = pending;
    pending.installed = Some(tree_digest(&digests(&installed)));
    pending.write(root, &staging(pack)?)?;
    let explicit: Vec<&str> = pending
        .conflicts
        .iter()
        .filter(|(_, reason)| needs_explicit_resolution(reason))
        .map(|(path, _)| path.as_str())
        .collect();
    let mut out = format!(
        "applied the staged update of {pack} to {}; review the diff and resolve conflict markers",
        entry.target
    );
    if !explicit.is_empty() {
        let _line = write!(
            out,
            "; then name each of these with --resolved: {}",
            explicit.join(", ")
        );
    }
    let _next = write!(out, "; finish with `norn pack update {pack} --continue`");
    Ok(out)
}

pub fn resume_update<R: Repository>(
    root: &impl Project,
    fetch: impl FnOnce(&Source) -> Result<R, String>,
    pack: &str,
    resolved: &[String],
) -> Result<String, String> {
    checked_pack_name(pack)?;
    let _guard = root.lock()?;
    let mut lock = read_lock(root)?;
    let entry = lock
        .get(pack)
        .cloned()
        .ok_or_else(|| format!("pack `{pack}` is not in {LOCK_FILE}"))?;
    let pending = Pending::read(root, pack, &entry)?;
    let current_bundle = store::CompatibleSourceBundle::read_required(root, store::LOCK_FORMAT)?;
    current_bundle.verify_pack_receipt(pack, &pending.lock_format, &pending.entry)?;
    let staged = pending.staged_tree(root)?;
    if pending.installed.as_deref() != Some(tree_digest(&pending.merged).as_str()) {
        return Err(format!(
            "the staged update of `{pack}` was not installed by `norn pack update {pack} --write`; run it first"
        ));
    }
    let snapshot = root.read_tree(&format!("{}/{}/local", staging(pack)?, pending.commit))?;
    if digests(&snapshot) != pending.local {
        return Err(format!(
            "the staged copy snapshot for `{pack}` does not match pending.json; run `norn pack update {pack}` again"
        ));
    }
    let upstream = fetch(&entry.source)?;
    let (base, base_kind) = verified_base(&upstream, pack, &entry)?;
    let commit = upstream.resolve(&pending.commit)?;
    if commit != pending.commit {
        return Err(format!(
            "upstream {} no longer indexes `{pack}` at {}",
            short(&pending.commit),
            pending.path
        ));
    }
    let (path, pack_kind) = upstream.pack_info(&commit, pack)?;
    if path != pending.path || pack_kind != base_kind {
        return Err(format!(
            "upstream {} no longer indexes `{pack}` at {}",
            short(&pending.commit),
            pending.path
        ));
    }
    let theirs = upstream.files(&commit, &pending.path)?;
    if digests(&theirs) != pending.theirs {
        return Err(format!(
            "upstream {} no longer matches the staged update of `{pack}`",
            short(&commit)
        ));
    }
    let merged = merge_sides(&entry, &commit, &base, &snapshot, &theirs);
    let conflicts: Vec<(String, String)> = merged
        .conflicts
        .iter()
        .map(|(path, reason)| (path.clone(), (*reason).to_owned()))
        .collect();
    if digests(&merged.files) != pending.merged || conflicts != pending.conflicts {
        return Err(format!(
            "the staged update of `{pack}` is not what its sides merge to; run `norn pack update {pack}` again"
        ));
    }
    check_applied(root, pack, &entry, &staged, &conflicts, resolved)?;
    lock.insert(
        pack.to_owned(),
        Entry {
            commit: commit.clone(),
            pack_kind,
            path: pending.path,
            reference: pending.reference,
            files: pending.theirs,
            ..entry
        },
    );
    write_lock(root, &lock)?;
    root.remove(&format!("{}/pending.json", staging(pack)?))?;
    Ok(format!(
        "{pack} is now locked at upstream {}",
        short(&commit)
    ))
}

fn check_applied(
    root: &impl Project,
    pack: &str,
    entry: &Entry,
    staged: &Files,
    conflicts: &[(String, String)],
    resolved: &[String],
) -> Result<(), String> {
    let open: BTreeSet<&String> = conflicts.iter().map(|(path, _)| path).collect();
    let explicit: BTreeSet<&String> = conflicts
        .iter()
        .filter(|(_, reason)| needs_explicit_resolution(reason))
        .map(|(path, _)| path)
        .collect();
    let named: BTreeSet<&String> = resolved.iter().collect();
    if let Some(stray) = named.difference(&explicit).next() {
        return Err(format!(
            "`{stray}` is not a binary or edit/delete conflict of this update"
        ));
    }
    if let Some(missing) = explicit.difference(&named).next() {
        return Err(format!(
            "`{missing}` needs an explicit resolution; name it with --resolved after resolving it"
        ));
    }
    let copy = root.read_tree(&entry.target)?;
    let unapplied = staged
        .iter()
        .find(|(path, bytes)| !open.contains(path) && copy.get(*path) != Some(*bytes))
        .map(|(path, _)| path)
        .or_else(|| {
            copy.keys()
                .find(|path| !staged.contains_key(*path) && !open.contains(path))
        });
    if let Some(path) = unapplied {
        return Err(format!(
            "{}/{path} is not what the staged update wrote; run `norn pack update {pack} --write` first",
            entry.target
        ));
    }
    let marked: Vec<&String> = copy
        .iter()
        .filter(|(_, bytes)| has_markers(bytes))
        .map(|(path, _)| path)
        .collect();
    if let Some(first) = marked.first() {
        return Err(format!(
            "{} file(s) in {} still hold conflict markers, starting with {first}",
            marked.len(),
            entry.target
        ));
    }
    Ok(())
}

pub fn checked_reference(reference: &str) -> Result<&str, String> {
    let usable = !reference.is_empty()
        && !reference.starts_with('-')
        && reference
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '/'));
    if usable {
        Ok(reference)
    } else {
        Err(format!("`{reference}` is not a branch, tag or commit name"))
    }
}

#[must_use]
pub fn is_commit_id(text: &str) -> bool {
    text.len() == 40
        && text
            .chars()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
}
