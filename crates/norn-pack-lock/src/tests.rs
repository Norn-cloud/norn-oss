use super::merge::{Labels, has_markers, three_way};
use super::{
    AddRequest, Entry, Files, Hashes, LOCK_FILE, PackKind, Pending, Project, Repository, Source,
    add, apply_update, diff, digests, locked, project_sources, read_lock, resume_update,
    stage_update, store,
};
use serde_json::{Map, Value, json};
use std::cell::RefCell;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

const PENDING: &str = ".norn/pack-updates/hr";

#[derive(Default)]
struct MemoryProject(RefCell<Files>);

impl Project for MemoryProject {
    type Guard = ();

    fn lock(&self) -> Result<(), String> {
        Ok(())
    }

    fn read(&self, rel: &str) -> Result<Option<Vec<u8>>, String> {
        Ok(self.0.borrow().get(rel).cloned())
    }

    fn read_tree(&self, rel: &str) -> Result<Files, String> {
        let prefix = format!("{rel}/");
        Ok(self
            .0
            .borrow()
            .iter()
            .filter_map(|(path, bytes)| {
                Some((path.strip_prefix(&prefix)?.to_owned(), bytes.clone()))
            })
            .collect())
    }

    fn layout(&self, rel: &str) -> Result<Vec<(String, bool)>, String> {
        Ok(self
            .read_tree(rel)?
            .into_keys()
            .map(|path| (path, false))
            .collect())
    }

    fn write_file(&self, rel: &str, bytes: &[u8]) -> Result<(), String> {
        self.0.borrow_mut().insert(rel.to_owned(), bytes.to_vec());
        Ok(())
    }

    fn write_document(&self, rel: &str, document: &Value) -> Result<(), String> {
        self.write_file(rel, document.to_string().as_bytes())
    }

    fn remove(&self, rel: &str) -> Result<(), String> {
        self.0.borrow_mut().remove(rel);
        Ok(())
    }

    fn remove_tree(&self, rel: &str) -> Result<(), String> {
        let prefix = format!("{rel}/");
        self.0
            .borrow_mut()
            .retain(|path, _| !path.starts_with(&prefix));
        Ok(())
    }
}

static HISTORY: [&str; 3] = ["one\n", "one\ntwo\n", "one\ntwo\nthree\n"];

struct Commits(&'static [&'static str]);

fn commit_id(index: usize) -> String {
    format!("{index:040x}")
}

impl Repository for Commits {
    fn resolve(&self, reference: &str) -> Result<String, String> {
        if reference == "main" {
            return Ok(commit_id(self.0.len().saturating_sub(1)));
        }
        Ok(reference.to_owned())
    }

    fn pack_info(&self, _commit: &str, pack: &str) -> Result<(String, Option<PackKind>), String> {
        Ok((format!("packs/{pack}"), Some(PackKind::SourceV2)))
    }

    fn files(&self, commit: &str, _path: &str) -> Result<Files, String> {
        let index = (0..self.0.len())
            .find(|index| commit_id(*index) == commit)
            .ok_or("unknown commit")?;
        Ok(Files::from([(
            "hr.ts".to_owned(),
            self.0[index].as_bytes().to_vec(),
        )]))
    }
}

fn refuses<T: std::fmt::Debug>(result: Result<T, String>, needle: &str) {
    let error = result.unwrap_err();
    assert!(error.contains(needle), "{needle}: {error}");
}

fn rebind_lock_format(root: &MemoryProject) {
    let mut pending = Pending::read(root, "hr", &locked(root, "hr").unwrap()).unwrap();
    pending.lock_format = "norn-pack-lock/3".to_owned();
    pending.write(root, PENDING).unwrap();
}

#[test]
fn compatible_source_bundle_enforces_format_and_pack_receipt() {
    let at = |count: usize| move |_: &Source| Ok(Commits(&HISTORY[..count]));
    let root = MemoryProject::default();
    let request = AddRequest {
        pack: "hr",
        from: "https://example.invalid/packs.git",
        reference: "main",
        to: None,
        required_kind: None,
    };
    add(&root, at(1), Path::new("/project"), request).unwrap();
    let lock_v1 = root.read(LOCK_FILE).unwrap().unwrap();
    let bundle_v1 = store::CompatibleSourceBundle::verify(&lock_v1, store::LOCK_FORMAT).unwrap();
    assert_eq!(bundle_v1.format(), store::LOCK_FORMAT);
    assert_eq!(
        bundle_v1.clone().into_sources(),
        [PathBuf::from("packs/hr")]
    );
    let hr_v1 = bundle_v1.pack_digest("hr").unwrap().to_owned();
    bundle_v1
        .verify_pack_receipt("hr", store::LOCK_FORMAT, &hr_v1)
        .unwrap();

    let other_format = String::from_utf8(lock_v1.clone()).unwrap().replacen(
        store::LOCK_FORMAT,
        "norn-pack-lock/3",
        1,
    );
    let incoming = project_sources(other_format.as_bytes());
    assert!(
        incoming.is_err(),
        "an incoming pack lock with another format must be refused"
    );
    refuses(incoming, "is not norn-pack-lock/2");

    let bad_format = store::CompatibleSourceBundle::verify(&lock_v1, "norn-pack-lock/3");
    assert!(
        bad_format.is_err(),
        "upgraded pack lock format must be refused"
    );
    refuses(bad_format, "expected format");
    let bad_receipt_format = bundle_v1.verify_pack_receipt("hr", "norn-pack-lock/3", &hr_v1);
    assert!(
        bad_receipt_format.is_err(),
        "mismatched receipt format must be refused"
    );
    refuses(bad_receipt_format, "does not match receipt format");

    stage_update(&root, at(2), "hr", None).unwrap();
    apply_update(&root, "hr").unwrap();
    resume_update(&root, at(2), "hr", &[]).unwrap();
    let lock_v2 = root.read(LOCK_FILE).unwrap().unwrap();
    let bundle_v2 = store::CompatibleSourceBundle::verify(&lock_v2, store::LOCK_FORMAT).unwrap();
    let drifted = bundle_v2.verify_pack_receipt("hr", store::LOCK_FORMAT, &hr_v1);
    assert!(
        drifted.is_err(),
        "drifted pack entry digest must be refused"
    );
    refuses(drifted, "does not match receipt digest");

    stage_update(&root, at(3), "hr", None).unwrap();
    rebind_lock_format(&root);
    let bad_apply_format = apply_update(&root, "hr");
    assert!(
        bad_apply_format.is_err(),
        "apply must verify staged pack receipt format before writing files"
    );
    refuses(bad_apply_format, "does not match receipt format");
    assert_eq!(
        root.read("packs/hr/hr.ts").unwrap().unwrap(),
        HISTORY[1].as_bytes()
    );

    stage_update(&root, at(3), "hr", None).unwrap();
    apply_update(&root, "hr").unwrap();
    rebind_lock_format(&root);
    let bad_resume_format = resume_update(&root, at(3), "hr", &[]);
    assert!(
        bad_resume_format.is_err(),
        "resume must verify staged pack receipt format before updating lock"
    );
    refuses(bad_resume_format, "does not match receipt format");
    assert_eq!(root.read(LOCK_FILE).unwrap().unwrap(), lock_v2);
}

fn check_property<T>(domain: impl IntoIterator<Item = T>, law: impl FnMut(T)) {
    let mut cases = domain.into_iter().peekable();
    assert!(cases.peek().is_some(), "empty property domain");
    cases.for_each(law);
}

fn abs_path(suffix: &str) -> String {
    if cfg!(windows) {
        format!("C:/norn-test/{suffix}")
    } else {
        format!("/norn-test/{suffix}")
    }
}

struct RawEntry<'a> {
    pack: &'a str,
    kind: &'a str,
    location: &'a str,
    path: &'a str,
    reference: &'a str,
    commit: &'a str,
    target: &'a str,
    pack_kind: Option<&'a str>,
    files: Hashes,
}

fn raw_entry_value(spec: &RawEntry<'_>) -> Value {
    let mut tree_bytes = Vec::new();
    for (path, hash) in &spec.files {
        tree_bytes.extend_from_slice(b"file\0");
        tree_bytes.extend_from_slice(path.as_bytes());
        tree_bytes.push(0);
        tree_bytes.extend_from_slice(hash.as_bytes());
        tree_bytes.push(b'\n');
    }
    let tree_sha = format!("sha256:{}", store::sha256_hex(&tree_bytes));
    let mut entry_bytes = Vec::new();
    for (key, value) in [
        ("pack", spec.pack),
        ("source.kind", spec.kind),
        ("source.location", spec.location),
        ("source.path", spec.path),
        ("source.ref", spec.reference),
        ("source.commit", spec.commit),
        ("target", spec.target),
    ] {
        entry_bytes.extend_from_slice(key.as_bytes());
        entry_bytes.push(0);
        entry_bytes.extend_from_slice(value.as_bytes());
        entry_bytes.push(b'\n');
    }
    if let Some(kind) = spec.pack_kind {
        entry_bytes.extend_from_slice(b"pack.kind\0");
        entry_bytes.extend_from_slice(kind.as_bytes());
        entry_bytes.push(b'\n');
    }
    entry_bytes.extend_from_slice(&tree_bytes);
    let entry_sha = format!("sha256:{}", store::sha256_hex(&entry_bytes));
    let mut files_map = Map::new();
    for (path, hash) in &spec.files {
        files_map.insert(path.clone(), json!(hash));
    }
    let mut entry = json!({
        "entrySha256": entry_sha,
        "files": Value::Object(files_map),
        "source": {
            "commit": spec.commit,
            "kind": spec.kind,
            "location": spec.location,
            "path": spec.path,
            "ref": spec.reference,
        },
        "target": spec.target,
        "treeSha256": tree_sha,
    });
    if let Some(kind) = spec.pack_kind {
        entry["packKind"] = json!(kind);
    }
    entry
}

fn lock_bytes(entries: &[RawEntry<'_>]) -> Vec<u8> {
    let mut packs = Map::new();
    for spec in entries {
        packs.insert(spec.pack.to_owned(), raw_entry_value(spec));
    }
    json!({
        "format": store::LOCK_FORMAT,
        "packs": Value::Object(packs),
    })
    .to_string()
    .into_bytes()
}

fn sample_files() -> Hashes {
    digests(&Files::from([("hr.ts".to_owned(), b"one\n".to_vec())]))
}

fn base_raw(commit: &str, files: Hashes) -> RawEntry<'_> {
    RawEntry {
        pack: "hr",
        kind: "git",
        location: "https://example.invalid/packs.git",
        path: "packs/hr",
        reference: "main",
        commit,
        target: "packs/hr",
        pack_kind: Some("source-v2"),
        files,
    }
}

struct MockRepo {
    resolved: String,
    info_path: String,
    base_commit: Option<String>,
    base_files: Files,
    next_files: Files,
}

impl Repository for MockRepo {
    fn resolve(&self, reference: &str) -> Result<String, String> {
        if self.base_commit.as_deref() == Some(reference) {
            return Ok(reference.to_owned());
        }
        Ok(self.resolved.clone())
    }

    fn pack_info(&self, commit: &str, pack: &str) -> Result<(String, Option<PackKind>), String> {
        if self.base_commit.as_deref() == Some(commit) {
            return Ok((format!("packs/{pack}"), Some(PackKind::SourceV2)));
        }
        Ok((self.info_path.clone(), Some(PackKind::SourceV2)))
    }

    fn files(&self, commit: &str, _path: &str) -> Result<Files, String> {
        if self.base_commit.as_deref() == Some(commit) {
            return Ok(self.base_files.clone());
        }
        Ok(self.next_files.clone())
    }
}

struct DynamicRepo {
    base_commit: String,
    next_commit: String,
    base_files: Files,
    next_files: Files,
}

impl Repository for DynamicRepo {
    fn resolve(&self, reference: &str) -> Result<String, String> {
        if reference == self.base_commit {
            Ok(self.base_commit.clone())
        } else {
            Ok(self.next_commit.clone())
        }
    }

    fn pack_info(&self, _commit: &str, pack: &str) -> Result<(String, Option<PackKind>), String> {
        Ok((format!("packs/{pack}"), Some(PackKind::SourceV2)))
    }

    fn files(&self, commit: &str, _path: &str) -> Result<Files, String> {
        if commit == self.base_commit {
            Ok(self.base_files.clone())
        } else {
            Ok(self.next_files.clone())
        }
    }
}

#[test]
fn lock_parsing_rejects_malformed_sources_refs_commits_and_hashes() {
    let commit = commit_id(1);
    let valid_files = sample_files();
    let bad_git_urls = [
        "https://",
        "https:///packs.git",
        "https://?query",
        "https://#frag",
        "https://example.invalid/a b",
        "https://example.invalid/a\tb",
        "https://example.invalid/a\nb",
        "https://example.invalid/a\rb",
        "https://example.invalid/a\x00b",
        "https://example.invalid/a\x7fb",
        "https://example.invalid/p\nsource.path\x00evil",
    ];
    check_property(bad_git_urls, |location| {
        let mut spec = base_raw(&commit, valid_files.clone());
        spec.location = location;
        assert!(store::parse_lock(&lock_bytes(&[spec])).is_err());
        assert!(Source::parse(location, Path::new("/project")).is_err());
    });

    let existing_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    assert!(existing_dir.join("src").is_dir());
    let abs_dir = abs_path("packs");
    let bad_paths = [
        String::new(),
        "src".to_owned(),
        "./src".to_owned(),
        "../norn-pack-lock".to_owned(),
        "relative/packs".to_owned(),
        format!("{abs_dir}\n"),
        format!("{abs_dir}\r"),
        format!("{abs_dir}\x00"),
        format!("{abs_dir}\x1b"),
        format!("{abs_dir}\nsource.path\x00evil"),
    ];
    check_property(bad_paths, |location| {
        let mut spec = base_raw(&commit, valid_files.clone());
        spec.kind = "path";
        spec.location = &location;
        assert!(store::parse_lock(&lock_bytes(&[spec])).is_err());
        refuses(
            Source::parse(&format!("file://{location}"), existing_dir),
            "not a usable file:// URL",
        );
    });
    assert!(Source::parse("./src", existing_dir).is_ok());
    assert!(Source::parse(&format!("file://{}", existing_dir.display()), existing_dir).is_ok());

    let valid_spaced_path = abs_path("my packs/repo");
    let mut path_spec = base_raw(&commit, valid_files);
    path_spec.kind = "path";
    path_spec.location = &valid_spaced_path;
    let parsed_path = store::parse_lock(&lock_bytes(&[path_spec])).unwrap();
    assert_eq!(
        parsed_path["hr"].source,
        Source::Local(PathBuf::from(&valid_spaced_path))
    );
}

#[test]
fn lock_parsing_enforces_refs_commits_hashes_and_entry_digest_injectivity() {
    let commit = commit_id(1);
    let valid_files = sample_files();
    let bad_refs = [
        "",
        "-main",
        "main branch",
        "main\n",
        "main\r",
        "main\x00",
        "main\nsource.commit\x0000000000000000000000000000000000000001",
    ];
    check_property(bad_refs, |reference| {
        let mut spec = base_raw(&commit, valid_files.clone());
        spec.reference = reference;
        assert!(store::parse_lock(&lock_bytes(&[spec])).is_err());
    });

    let bad_commits = [
        String::new(),
        "1234".to_owned(),
        "0".repeat(39),
        "0".repeat(41),
        "A".repeat(40),
        "g".repeat(40),
        "..".to_owned(),
        "../other".to_owned(),
        format!("{}\n", "0".repeat(39)),
        format!("{}\x00", "0".repeat(39)),
    ];
    check_property(bad_commits, |bad_commit| {
        let mut spec = base_raw(&bad_commit, valid_files.clone());
        spec.commit = &bad_commit;
        assert!(store::parse_lock(&lock_bytes(&[spec])).is_err());
    });

    let bad_hashes = [
        format!("sha256:{}", "A".repeat(64)),
        format!("sha256:{}", "g".repeat(64)),
        format!("sha256:{}", "é".repeat(32)),
        format!("sha256:{}\n", "0".repeat(63)),
        format!("sha256:{}\x00", "0".repeat(63)),
        format!("sha256:{}", "0".repeat(63)),
        format!("sha256:{}", "0".repeat(65)),
    ];
    check_property(bad_hashes, |bad_hash| {
        let files = Hashes::from([("hr.ts".to_owned(), bad_hash.clone())]);
        let spec = base_raw(&commit, files);
        assert!(store::parse_lock(&lock_bytes(&[spec])).is_err());
        let pending_value = json!({ "hr.ts": bad_hash });
        assert!(store::parse_hashes(Some(&pending_value), "pending.json").is_err());
    });

    let mut seen = BTreeSet::new();
    let kinds = [None, Some(PackKind::SourceV2)];
    let sources = [
        Source::Git("https://example.invalid/a.git".to_owned()),
        Source::Git("https://example.invalid/b.git".to_owned()),
        Source::Local(PathBuf::from(abs_path("my packs/repo"))),
    ];
    let refs = ["main", "v1.0"];
    check_property(0_usize..12, |idx| {
        let entry = Entry {
            source: sources[(idx / 2) % 3].clone(),
            pack_kind: kinds[idx % 2],
            path: "packs/hr".to_owned(),
            reference: refs[(idx / 6) % 2].to_owned(),
            commit: commit_id(idx),
            target: "packs/hr".to_owned(),
            files: valid_files.clone(),
        };
        assert!(seen.insert(store::entry_digest("hr", &entry)));
    });
}

fn hr_add_request<'a>(reference: &'a str, to: Option<&'a str>) -> AddRequest<'a> {
    AddRequest {
        pack: "hr",
        from: "https://example.invalid/packs.git",
        reference,
        to,
        required_kind: None,
    }
}

fn seed_hr(root: &MemoryProject) {
    add(
        root,
        |_| Ok(Commits(&HISTORY[..1])),
        Path::new("/project"),
        hr_add_request("main", None),
    )
    .unwrap();
}

#[test]
fn add_and_sides_reject_invalid_references_and_commits() {
    let valid_files = Files::from([("hr.ts".to_owned(), b"one\n".to_vec())]);
    let bad_refs = ["", "-bad", "main\nnext", "main\x00next", "main next"];
    check_property(bad_refs, |bad_ref| {
        let root = MemoryProject::default();
        let added = add(
            &root,
            |_| {
                Ok(MockRepo {
                    resolved: commit_id(1),
                    info_path: "packs/hr".to_owned(),
                    base_commit: None,
                    base_files: valid_files.clone(),
                    next_files: valid_files.clone(),
                })
            },
            Path::new("/project"),
            hr_add_request(bad_ref, None),
        );
        assert!(added.is_err());
        assert!(root.read(LOCK_FILE).unwrap().is_none());
        seed_hr(&root);
        assert!(diff(&root, |_| Ok(Commits(&HISTORY[..2])), "hr", Some(bad_ref)).is_err());
        assert!(stage_update(&root, |_| Ok(Commits(&HISTORY[..2])), "hr", Some(bad_ref)).is_err());
    });

    let bad_commits = [
        "..".to_owned(),
        "../other".to_owned(),
        "a/b".to_owned(),
        "A".repeat(40),
        "0".repeat(39),
        format!("{}\n", "0".repeat(39)),
    ];
    check_property(bad_commits, |bad_commit| {
        let root = MemoryProject::default();
        let mock = |base_commit| {
            Ok(MockRepo {
                resolved: bad_commit.clone(),
                info_path: "packs/hr".to_owned(),
                base_commit,
                base_files: valid_files.clone(),
                next_files: valid_files.clone(),
            })
        };
        assert!(
            add(
                &root,
                |_| mock(None),
                Path::new("/project"),
                hr_add_request("main", None)
            )
            .is_err()
        );
        assert!(root.read(LOCK_FILE).unwrap().is_none());
        seed_hr(&root);
        root.write_file(".norn/pack-updates/other/sentinel", b"keep")
            .unwrap();
        assert!(stage_update(&root, |_| mock(Some(commit_id(0))), "hr", None).is_err());
        assert_eq!(
            root.read(".norn/pack-updates/other/sentinel").unwrap(),
            Some(b"keep".to_vec())
        );
        assert!(diff(&root, |_| mock(Some(commit_id(0))), "hr", None).is_err());
    });
}

#[test]
fn add_and_sides_reject_invalid_repository_paths_and_files() {
    let valid_files = Files::from([("hr.ts".to_owned(), b"one\n".to_vec())]);
    let bad_paths = [
        "",
        "../escape",
        "/abs",
        "packs/a\nb",
        "packs/a\x00b",
        "packs/a\\b",
    ];
    check_property(bad_paths, |bad_path| {
        let root = MemoryProject::default();
        let mock = |base_commit| {
            Ok(MockRepo {
                resolved: commit_id(1),
                info_path: bad_path.to_owned(),
                base_commit,
                base_files: valid_files.clone(),
                next_files: valid_files.clone(),
            })
        };
        assert!(
            add(
                &root,
                |_| mock(None),
                Path::new("/project"),
                hr_add_request("main", None)
            )
            .is_err()
        );
        seed_hr(&root);
        assert!(stage_update(&root, |_| mock(Some(commit_id(0))), "hr", None).is_err());
        assert!(diff(&root, |_| mock(Some(commit_id(0))), "hr", None).is_err());
    });

    let bad_file_sets = [
        Files::from([("../evil.ts".to_owned(), b"x".to_vec())]),
        Files::from([
            ("a.ts".to_owned(), b"1".to_vec()),
            ("A.ts".to_owned(), b"2".to_vec()),
        ]),
    ];
    check_property(bad_file_sets, |bad_files| {
        let root = MemoryProject::default();
        let mock = |base_commit| {
            Ok(MockRepo {
                resolved: commit_id(1),
                info_path: "packs/hr".to_owned(),
                base_commit,
                base_files: valid_files.clone(),
                next_files: bad_files.clone(),
            })
        };
        assert!(
            add(
                &root,
                |_| mock(None),
                Path::new("/project"),
                hr_add_request("main", None)
            )
            .is_err()
        );
        seed_hr(&root);
        assert!(stage_update(&root, |_| mock(Some(commit_id(0))), "hr", None).is_err());
        assert!(diff(&root, |_| mock(Some(commit_id(0))), "hr", None).is_err());
    });
}

#[test]
fn pack_names_require_single_segment_and_case_insensitive_uniqueness() {
    let commit = commit_id(1);
    let valid_files = sample_files();
    let bad_packs = [
        "a/b",
        "hr/sub",
        "hr/0000000000000000000000000000000000000001",
        "..",
        ".",
        "",
        "a\\b",
        "hr\n",
        "hr\x00",
    ];
    check_property(bad_packs, |bad_pack| {
        let root = MemoryProject::default();
        let req = AddRequest {
            pack: bad_pack,
            from: "https://example.invalid/packs.git",
            reference: "main",
            to: Some("packs/safe"),
            required_kind: None,
        };
        assert!(
            add(
                &root,
                |_| Ok(Commits(&HISTORY[..1])),
                Path::new("/project"),
                req
            )
            .is_err()
        );
        assert!(diff(&root, |_| Ok(Commits(&HISTORY[..1])), bad_pack, None).is_err());
        assert!(stage_update(&root, |_| Ok(Commits(&HISTORY[..1])), bad_pack, None).is_err());
        assert!(apply_update(&root, bad_pack).is_err());
        assert!(resume_update(&root, |_| Ok(Commits(&HISTORY[..1])), bad_pack, &[]).is_err());
        let mut spec = base_raw(&commit, valid_files.clone());
        spec.pack = bad_pack;
        assert!(store::parse_lock(&lock_bytes(&[spec])).is_err());
    });

    let collisions = [("hr", "HR"), ("Hr", "hR"), ("ops", "OPS")];
    check_property(collisions, |(first, second)| {
        let root = MemoryProject::default();
        let req = |pack, to| AddRequest {
            pack,
            from: "https://example.invalid/packs.git",
            reference: "main",
            to: Some(to),
            required_kind: None,
        };
        add(
            &root,
            |_| Ok(Commits(&HISTORY[..1])),
            Path::new("/project"),
            req(first, "packs/first"),
        )
        .unwrap();
        let collide = add(
            &root,
            |_| Ok(Commits(&HISTORY[..1])),
            Path::new("/project"),
            req(second, "packs/second"),
        );
        refuses(collide, "differ only by case");

        let mut a = base_raw(&commit, valid_files.clone());
        a.pack = first;
        a.target = "packs/first";
        let mut b = base_raw(&commit, valid_files.clone());
        b.pack = second;
        b.target = "packs/second";
        let raw = lock_bytes(&[a, b]);
        refuses(store::parse_lock(&raw), "differ only by case");
        refuses(project_sources(&raw), "differ only by case");
    });
}

#[test]
fn reserved_targets_are_rejected_in_add_and_lock_parsing() {
    let commit = commit_id(1);
    let valid_files = sample_files();
    let reserved_targets = [
        ".norn",
        ".norn/",
        ".norn/pack-updates/hr",
        ".git/hooks",
        ".hidden",
        "norn.json",
        "norn.json/",
        "NORN.JSON",
        "norn.json/sub",
        LOCK_FILE,
        "NORN-PACKS.LOCK.JSON",
        "norn-packs.lock.json/sub",
    ];
    check_property(reserved_targets, |target| {
        let root = MemoryProject::default();
        let added = add(
            &root,
            |_| Ok(Commits(&HISTORY[..1])),
            Path::new("/project"),
            hr_add_request("main", Some(target)),
        );
        refuses(added, "reserved project path");

        let mut spec = base_raw(&commit, valid_files.clone());
        spec.target = target;
        let raw = lock_bytes(&[spec]);
        assert!(store::parse_lock(&raw).is_err());
        assert!(project_sources(&raw).is_err());
    });

    let allowed_targets = ["packs/hr", "vendor/hr"];
    check_property(allowed_targets, |target| {
        let root = MemoryProject::default();
        add(
            &root,
            |_| Ok(Commits(&HISTORY[..1])),
            Path::new("/project"),
            hr_add_request("main", Some(target)),
        )
        .unwrap();
        assert_eq!(read_lock(&root).unwrap()["hr"].target, target);
    });
}

#[test]
fn three_way_merge_flags_add_add_conflict_when_one_side_is_empty() {
    let labels = Labels {
        base: "locked 000000000000",
        theirs: "upstream 000000000001",
    };
    let asymmetric_cases = [
        ("", "hello\n"),
        ("hello\n", ""),
        ("", "hello"),
        ("hello", ""),
        ("", "\n"),
        ("\n", ""),
        ("", "line1\nline2\n"),
        ("line1\nline2\n", ""),
        ("a\n", "a\nb\n"),
    ];
    check_property(asymmetric_cases, |(local, upstream)| {
        let base = Files::new();
        let ours = Files::from([("new.ts".to_owned(), local.as_bytes().to_vec())]);
        let theirs = Files::from([("new.ts".to_owned(), upstream.as_bytes().to_vec())]);
        let merged = three_way(&base, &ours, &theirs, &labels);
        assert_eq!(
            merged.conflicts,
            vec![("new.ts".to_owned(), "added on both sides")]
        );
        let bytes = &merged.files["new.ts"];
        assert!(has_markers(bytes));
        let text = std::str::from_utf8(bytes).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert!(lines.contains(&"<<<<<<< local"));
        assert!(lines.contains(&"======="));
        assert!(lines.contains(&">>>>>>> upstream 000000000001"));
    });

    let clean_cases = [
        (None, "", "", ""),
        (None, "same\n", "same\n", "same\n"),
        (Some(""), "", "hello\n", "hello\n"),
        (Some(""), "hello\n", "", "hello\n"),
    ];
    check_property(clean_cases, |(base_content, local, upstream, expected)| {
        let mut base = Files::new();
        if let Some(content) = base_content {
            base.insert("f.ts".to_owned(), content.as_bytes().to_vec());
        }
        let ours = Files::from([("f.ts".to_owned(), local.as_bytes().to_vec())]);
        let theirs = Files::from([("f.ts".to_owned(), upstream.as_bytes().to_vec())]);
        let merged = three_way(&base, &ours, &theirs, &labels);
        assert_eq!(merged.conflicts, Vec::<(String, &str)>::new());
        assert_eq!(merged.files["f.ts"], expected.as_bytes());
    });
}

#[test]
fn three_way_merge_handles_empty_vs_binary_and_stages_add_add_conflict() {
    let labels = Labels {
        base: "locked 000000000000",
        theirs: "upstream 000000000001",
    };
    let binary_cases = [
        (b"".as_slice(), b"\xff\xfe".as_slice()),
        (b"\xff\xfe".as_slice(), b"".as_slice()),
    ];
    check_property(binary_cases, |(local, upstream)| {
        let base = Files::new();
        let ours = Files::from([("bin.dat".to_owned(), local.to_vec())]);
        let theirs = Files::from([("bin.dat".to_owned(), upstream.to_vec())]);
        let merged = three_way(&base, &ours, &theirs, &labels);
        assert_eq!(
            merged.conflicts,
            vec![(
                "bin.dat".to_owned(),
                "binary file changed on both sides; kept the local copy"
            )]
        );
        assert_eq!(merged.files["bin.dat"], local);
    });

    let directions = [
        (b"".as_slice(), b"upstream\n".as_slice()),
        (b"local\n", b""),
    ];
    check_property(directions, |(local_added, upstream_added)| {
        let root = MemoryProject::default();
        let v1_files = Files::from([("hr.ts".to_owned(), b"one\n".to_vec())]);
        let v2_files = Files::from([
            ("hr.ts".to_owned(), b"one\n".to_vec()),
            ("added.ts".to_owned(), upstream_added.to_vec()),
        ]);
        let v1 = commit_id(0);
        let v2 = commit_id(1);
        seed_hr(&root);
        root.write_file("packs/hr/added.ts", local_added).unwrap();
        let repo = || {
            Ok(DynamicRepo {
                base_commit: v1.clone(),
                next_commit: v2.clone(),
                base_files: v1_files.clone(),
                next_files: v2_files.clone(),
            })
        };
        let staged = stage_update(&root, |_| repo(), "hr", None).unwrap();
        assert!(staged.contains("conflicts: 1\n  added.ts: added on both sides"));
        apply_update(&root, "hr").unwrap();
        refuses(
            resume_update(&root, |_| repo(), "hr", &[]),
            "still hold conflict markers, starting with added.ts",
        );
        root.write_file("packs/hr/added.ts", b"resolved\n").unwrap();
        resume_update(&root, |_| repo(), "hr", &[]).unwrap();
        assert_eq!(read_lock(&root).unwrap()["hr"].commit, v2);
    });
}

#[test]
fn pending_read_and_resume_reject_case_colliding_hash_maps() {
    let colliding = digests(&Files::from([
        ("a.ts".to_owned(), b"one\n".to_vec()),
        ("A.ts".to_owned(), b"two\n".to_vec()),
    ]));
    check_property(0_u8..3, |field| {
        let root = MemoryProject::default();
        seed_hr(&root);
        let lock_before = root.read(LOCK_FILE).unwrap().unwrap();
        let entry = locked(&root, "hr").unwrap();
        let clean = entry.files.clone();
        let pending = Pending {
            pack: "hr".to_owned(),
            entry: store::entry_digest("hr", &entry),
            lock_format: store::LOCK_FORMAT.to_owned(),
            commit: commit_id(1),
            path: "packs/hr".to_owned(),
            reference: "main".to_owned(),
            local: if field == 0 {
                colliding.clone()
            } else {
                clean.clone()
            },
            theirs: if field == 1 {
                colliding.clone()
            } else {
                clean.clone()
            },
            merged: if field == 2 {
                colliding.clone()
            } else {
                clean.clone()
            },
            conflicts: Vec::new(),
            installed: Some(store::tree_digest(if field == 2 {
                &colliding
            } else {
                &clean
            })),
        };
        pending.write(&root, PENDING).unwrap();
        refuses(Pending::read(&root, "hr", &entry), "differ only by case");
        refuses(
            resume_update(&root, |_| Ok(Commits(&HISTORY[..2])), "hr", &[]),
            "differ only by case",
        );
        assert_eq!(root.read(LOCK_FILE).unwrap().unwrap(), lock_before);
    });
}
