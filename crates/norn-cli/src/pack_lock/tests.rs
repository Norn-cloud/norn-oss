use super::fsx::Root;
use super::merge::{Change, Labels, changes, has_markers, needs_explicit_resolution, three_way};
use super::store::{
    Files, Source, check_collisions, checked_relative, read_lock, render_lock, tree_digest,
};
use super::upstream::{checked_reference, git, git_command, is_commit_id};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        let id = NEXT.fetch_add(1, Ordering::SeqCst);
        let path = std::env::temp_dir().join(format!("norn-pack-lock-{}-{id}", std::process::id()));
        let _removed = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _removed = std::fs::remove_dir_all(&self.0);
    }
}

fn files(entries: &[(&str, &str)]) -> Files {
    entries
        .iter()
        .map(|(path, text)| ((*path).to_owned(), text.as_bytes().to_vec()))
        .collect()
}

const LABELS: Labels<'static> = Labels {
    base: "locked base",
    theirs: "upstream new",
};

type Side = Option<&'static str>;
type Row = (&'static str, Side, Side, Side, Side, Side);

const THREE_WAY: &[Row] = &[
    (
        "unchanged",
        Some("a\n"),
        Some("a\n"),
        Some("a\n"),
        Some("a\n"),
        None,
    ),
    (
        "upstream edit",
        Some("a\n"),
        Some("a\n"),
        Some("b\n"),
        Some("b\n"),
        None,
    ),
    (
        "local edit",
        Some("a\n"),
        Some("b\n"),
        Some("a\n"),
        Some("b\n"),
        None,
    ),
    (
        "same edit",
        Some("a\n"),
        Some("b\n"),
        Some("b\n"),
        Some("b\n"),
        None,
    ),
    ("added upstream", None, None, Some("n\n"), Some("n\n"), None),
    ("added locally", None, Some("n\n"), None, Some("n\n"), None),
    (
        "removed upstream",
        Some("a\n"),
        Some("a\n"),
        None,
        None,
        None,
    ),
    (
        "removed locally",
        Some("a\n"),
        None,
        Some("a\n"),
        None,
        None,
    ),
    ("removed on both", Some("a\n"), None, None, None, None),
    (
        "edits apart",
        Some("1\n2\n3\n4\n5\n"),
        Some("x\n2\n3\n4\n5\n"),
        Some("1\n2\n3\n4\ny\n"),
        Some("x\n2\n3\n4\ny\n"),
        None,
    ),
    (
        "edits collide",
        Some("1\n2\n3\n"),
        Some("1\nlocal\n3\n"),
        Some("1\nupstream\n3\n"),
        Some("1\n<<<<<<< local\nlocal\n=======\nupstream\n>>>>>>> upstream new\n3\n"),
        Some("changed on both sides"),
    ),
    (
        "added on both",
        None,
        Some("mine\n"),
        Some("theirs\n"),
        Some("<<<<<<< local\nmine\n=======\ntheirs\n>>>>>>> upstream new\n"),
        Some("added on both sides"),
    ),
    (
        "edited locally, removed upstream",
        Some("a\n"),
        Some("b\n"),
        None,
        Some("b\n"),
        Some("changed locally, removed upstream"),
    ),
    (
        "removed locally, edited upstream",
        Some("a\n"),
        None,
        Some("b\n"),
        Some("b\n"),
        Some("deleted locally, changed upstream"),
    ),
];

#[test]
fn three_way_merges_each_file_by_its_three_sides() {
    for (name, base, ours, theirs, expected, conflict) in THREE_WAY {
        let side = |text: Option<&str>| text.map_or_else(Files::new, |text| files(&[("f", text)]));
        let merged = three_way(&side(*base), &side(*ours), &side(*theirs), &LABELS);
        assert_eq!(
            merged
                .files
                .get("f")
                .map(|bytes| String::from_utf8_lossy(bytes).into_owned())
                .as_deref(),
            *expected,
            "{name}"
        );
        assert_eq!(
            merged.conflicts.first().map(|(_, reason)| *reason),
            *conflict,
            "{name}"
        );
    }
}

#[test]
fn a_one_sided_change_always_merges_cleanly_to_that_side() {
    let universe: [Option<&str>; 4] = [None, Some("a\n"), Some("b\nc\n"), Some("a\nb\n")];
    for base in &universe {
        for other in &universe {
            let side =
                |text: Option<&str>| text.map_or_else(Files::new, |text| files(&[("f", text)]));
            let upstream_only = three_way(&side(*base), &side(*base), &side(*other), &LABELS);
            assert_eq!(upstream_only.files, side(*other));
            assert_eq!(upstream_only.conflicts, Vec::new());
            let local_only = three_way(&side(*base), &side(*other), &side(*base), &LABELS);
            assert_eq!(local_only.files, side(*other));
            assert_eq!(local_only.conflicts, Vec::new());
        }
    }
}

#[test]
fn binary_files_changed_on_both_sides_keep_the_local_copy() {
    let base: Files = [("logo.png".to_owned(), vec![0x89, 0x50, 0xff])].into();
    let ours: Files = [("logo.png".to_owned(), vec![0x89, 0x51, 0xff])].into();
    let theirs: Files = [("logo.png".to_owned(), vec![0x89, 0x52, 0xfe])].into();
    let merged = three_way(&base, &ours, &theirs, &LABELS);
    assert_eq!(merged.files, ours);
    assert_eq!(merged.conflicts.len(), 1);
}

#[test]
fn changes_label_every_differing_path() {
    let from = files(&[("a", "1"), ("b", "2"), ("c", "3")]);
    let to = files(&[("b", "2"), ("c", "4"), ("d", "5")]);
    assert_eq!(
        changes(&from, &to),
        vec![
            ("a".to_owned(), Change::Removed),
            ("c".to_owned(), Change::Modified),
            ("d".to_owned(), Change::Added),
        ]
    );
}

#[test]
fn conflict_markers_are_found_on_every_line_the_renderer_splits() {
    for (text, marked) in [
        ("plain\n", false),
        ("=======\nheading underline\n", false),
        ("<<<<<<< local\nx\n", true),
        ("x\n>>>>>>> upstream 0123456789ab\n", true),
        ("x\r<<<<<<< local\rmine\r", true),
        ("x\r\n>>>>>>> upstream 0123456789ab\r\n", true),
        ("<<<<<<< HEAD\n", false),
    ] {
        assert_eq!(has_markers(text.as_bytes()), marked, "{text:?}");
    }
    for reason in ["changed on both sides", "added on both sides"] {
        assert!(!needs_explicit_resolution(reason), "{reason}");
    }
    for reason in [
        "deleted locally, changed upstream",
        "changed locally, removed upstream",
        "binary file changed on both sides; kept the local copy",
    ] {
        assert!(needs_explicit_resolution(reason), "{reason}");
    }
}

#[test]
fn relative_paths_refuse_escapes_and_ambiguous_names() {
    for (path, ok) in [
        ("packs/hr", true),
        ("a/b/c.json", true),
        (".gitignore", true),
        ("", false),
        ("../x", false),
        ("a/../b", false),
        ("/etc/passwd", false),
        ("./a", false),
        ("a\\b", false),
        ("a//b", false),
        ("trailing.", false),
        ("space /x", false),
        ("caf\u{e9}.md", false),
        ("a:b", false),
    ] {
        assert_eq!(checked_relative(path).is_ok(), ok, "{path}");
    }
}

#[test]
fn colliding_output_paths_are_refused_before_any_write() {
    let set = |paths: &[&str]| {
        paths
            .iter()
            .map(|path| (*path).to_owned())
            .collect::<Vec<String>>()
    };
    for (paths, ok) in [
        (set(&["a.md", "b.md", "dir/c.md"]), true),
        (set(&["README.md", "readme.md"]), false),
        (set(&["docs", "docs/a.md"]), false),
        (set(&["Docs", "docs/a.md"]), false),
        (set(&["x/Y/z", "x/y"]), false),
    ] {
        assert_eq!(check_collisions(&paths).is_ok(), ok, "{paths:?}");
    }
}

#[test]
fn sources_are_explicit_and_never_shadowed_by_local_directories() {
    let scratch = Scratch::new();
    std::fs::create_dir_all(scratch.0.join("Norn-cloud/norn-packs")).unwrap();
    std::fs::create_dir_all(scratch.0.join("local")).unwrap();
    let canonical = scratch.0.canonicalize().unwrap();
    for (from, expected) in [
        (
            "Norn-cloud/norn-packs",
            Some(Source::Git(
                "https://github.com/Norn-cloud/norn-packs.git".to_owned(),
            )),
        ),
        (
            "https://example.com/packs.git",
            Some(Source::Git("https://example.com/packs.git".to_owned())),
        ),
        ("./local", Some(Source::Local(canonical.join("local")))),
        ("ssh://example.com/packs.git", None),
        ("git@github.com:Norn-cloud/norn-packs.git", None),
        ("ext::sh -c touch% /tmp/x", None),
        ("-uhelp", None),
        ("a/b/c", None),
        ("./missing", None),
    ] {
        assert_eq!(Source::parse(from, &scratch.0).ok(), expected, "{from}");
    }
    for (reference, ok) in [
        ("main", true),
        ("v1.2", true),
        ("feature/x", true),
        ("-c", false),
        ("--upload-pack=x", false),
        ("a b", false),
    ] {
        assert_eq!(checked_reference(reference).is_ok(), ok, "{reference}");
    }
}

#[test]
fn commit_ids_are_forty_lowercase_hex_digits() {
    for (text, ok) in [
        ("0123456789abcdef0123456789abcdef01234567", true),
        ("0123456789ABCDEF0123456789abcdef01234567", false),
        ("0123456789abcdef", false),
        ("main", false),
    ] {
        assert_eq!(is_commit_id(text), ok, "{text}");
    }
}

#[test]
fn tree_digest_covers_every_path_and_hash() {
    let one = [("a".to_owned(), "sha256:1".to_owned())].into();
    let two = [("a".to_owned(), "sha256:2".to_owned())].into();
    let three = [("b".to_owned(), "sha256:1".to_owned())].into();
    assert_ne!(tree_digest(&one), tree_digest(&two));
    assert_ne!(tree_digest(&one), tree_digest(&three));
}

fn run(dir: &Path, args: &[&str]) -> String {
    let out = git(dir, "file", args, None).unwrap();
    String::from_utf8(out).unwrap().trim().to_owned()
}

fn commit_all(dir: &Path, message: &str) -> String {
    run(dir, &["add", "-A"]);
    run(
        dir,
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-q",
            "-m",
            message,
        ],
    );
    run(dir, &["rev-parse", "HEAD"])
}

fn write(dir: &Path, path: &str, text: &str) {
    let target = dir.join(path);
    std::fs::create_dir_all(target.parent().unwrap()).unwrap();
    std::fs::write(target, text).unwrap();
}

const INDEX: &str = r#"{"format":"norn-packs-index/1","packs":{"hr":{"path":"packs/hr"}}}"#;

struct World {
    scratch: Scratch,
    upstream: PathBuf,
    project: PathBuf,
    cache: PathBuf,
}

fn world() -> World {
    let scratch = Scratch::new();
    let upstream = scratch.0.join("upstream");
    let project = scratch.0.join("project");
    std::fs::create_dir_all(&upstream).unwrap();
    std::fs::create_dir_all(&project).unwrap();
    run(&upstream, &["init", "-q", "-b", "main"]);
    write(&upstream, "norn-packs.json", INDEX);
    write(&upstream, "packs/hr/hr.ts", "one\ntwo\nthree\nfour\nfive\n");
    write(&upstream, "packs/hr/notes.md", "keep\n");
    commit_all(&upstream, "v1");
    write(&project, "norn.json", "{}\n");
    let cache = scratch.0.join("cache/norn/pack-cache");
    World {
        scratch,
        upstream,
        project,
        cache,
    }
}

impl World {
    fn from(&self) -> String {
        format!("file://{}", self.upstream.display())
    }

    fn root(&self) -> Root {
        super::store::project_root(&self.project).unwrap()
    }

    fn copy(&self, path: &str) -> String {
        std::fs::read_to_string(self.project.join("packs/hr").join(path)).unwrap()
    }

    fn added(&self) -> Root {
        let root = self.root();
        super::add(&root, &self.cache, "hr", &self.from(), "main", None).unwrap();
        root
    }
}

#[test]
fn add_copies_the_pack_and_locks_source_target_and_hashes() {
    let world = world();
    let root = world.root();
    let message = super::add(&root, &world.cache, "hr", &world.from(), "main", None).unwrap();
    assert!(message.starts_with("added hr from "), "{message}");
    assert_eq!(world.copy("hr.ts"), "one\ntwo\nthree\nfour\nfive\n");
    let lock = read_lock(&root).unwrap();
    let entry = lock.get("hr").unwrap();
    assert_eq!(
        entry.source,
        Source::Local(world.upstream.canonicalize().unwrap())
    );
    assert_eq!(
        (entry.path.as_str(), entry.target.as_str()),
        ("packs/hr", "packs/hr")
    );
    assert!(is_commit_id(&entry.commit));
    assert_eq!(
        entry.files.keys().collect::<Vec<_>>(),
        ["hr.ts", "notes.md"]
    );
    assert_eq!(
        std::fs::read_to_string(world.project.join("norn-packs.lock.json")).unwrap(),
        render_lock(&lock)
    );
    let again = super::add(&root, &world.cache, "hr", &world.from(), "main", None).unwrap_err();
    assert!(again.contains("already in"), "{again}");
    let missing = super::add(
        &root,
        &world.cache,
        "nope",
        &world.from(),
        "main",
        Some("packs/nope"),
    )
    .unwrap_err();
    assert!(missing.contains("has no pack `nope`"), "{missing}");
}

#[cfg(unix)]
#[test]
fn symlinked_state_target_or_ancestor_directories_are_refused() {
    let world = world();
    let outside = world.scratch.0.join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    std::os::unix::fs::symlink(&outside, world.project.join(".norn")).unwrap();
    let error = super::add(
        &world.root(),
        &world.cache,
        "hr",
        &world.from(),
        "main",
        None,
    )
    .unwrap_err();
    assert!(error.contains("symlinks are refused"), "{error}");
    std::fs::remove_file(world.project.join(".norn")).unwrap();
    std::os::unix::fs::symlink(&outside, world.project.join("packs")).unwrap();
    let error = super::add(
        &world.root(),
        &world.cache,
        "hr",
        &world.from(),
        "main",
        None,
    )
    .unwrap_err();
    assert!(error.contains("symlinks are refused"), "{error}");
    assert_eq!(std::fs::read_dir(&outside).unwrap().count(), 0);
    std::fs::remove_file(world.project.join("packs")).unwrap();
    let root = world.added();
    let copy = world.project.join("packs/hr/notes.md");
    std::fs::remove_file(&copy).unwrap();
    std::os::unix::fs::symlink(outside.join("victim"), &copy).unwrap();
    let error = super::diff(&root, &world.cache, "hr", None).unwrap_err();
    assert!(
        error.contains("symlinks do not belong in a pack copy"),
        "{error}"
    );
    assert!(!outside.join("victim").exists());
}

#[test]
fn an_edited_lock_target_or_source_is_refused() {
    let world = world();
    let root = world.added();
    let path = world.project.join("norn-packs.lock.json");
    let text = std::fs::read_to_string(&path).unwrap();
    for (from, to) in [
        ("\"target\": \"packs/hr\"", "\"target\": \"elsewhere\""),
        ("\"kind\": \"path\"", "\"kind\": \"git\""),
        ("\"ref\": \"main\"", "\"ref\": \"other\""),
        ("sha256:", "sha256:0"),
    ] {
        std::fs::write(&path, text.replacen(from, to, 1)).unwrap();
        let error = read_lock(&root).unwrap_err();
        assert!(
            error.contains("pack `hr`") || error.contains("unknown source"),
            "{from}: {error}"
        );
    }
    std::fs::write(&path, text).unwrap();
    let mut lock = read_lock(&root).unwrap();
    lock.get_mut("hr").unwrap().path = "packs".to_owned();
    std::fs::write(&path, render_lock(&lock)).unwrap();
    let error = super::diff(&root, &world.cache, "hr", None).unwrap_err();
    assert!(
        error.contains("does not match the upstream index"),
        "{error}"
    );
}

#[test]
fn an_index_path_that_is_not_a_directory_is_refused_not_deleted() {
    let world = world();
    let root = world.added();
    write(
        &world.upstream,
        "norn-packs.json",
        r#"{"format":"norn-packs-index/1","packs":{"hr":{"path":"packs/missing"}}}"#,
    );
    commit_all(&world.upstream, "moved away");
    let error = super::stage_update(&root, &world.cache, "hr", None).unwrap_err();
    assert!(error.contains("which is not a directory there"), "{error}");
    write(
        &world.upstream,
        "norn-packs.json",
        r#"{"format":"norn-packs-index/1","packs":{"hr":{"path":"norn-packs.json"}}}"#,
    );
    commit_all(&world.upstream, "points at a file");
    let error = super::stage_update(&root, &world.cache, "hr", None).unwrap_err();
    assert!(error.contains("which is not a directory there"), "{error}");
    assert_eq!(world.copy("hr.ts"), "one\ntwo\nthree\nfour\nfive\n");
    assert!(world.project.join("packs/hr/notes.md").exists());
}

#[test]
fn diff_shows_local_edits_next_to_upstream_changes() {
    let world = world();
    let root = world.added();
    write(
        &world.project,
        "packs/hr/hr.ts",
        "ONE\ntwo\nthree\nfour\nfive\n",
    );
    write(
        &world.upstream,
        "packs/hr/hr.ts",
        "one\ntwo\nthree\nfour\nFIVE\n",
    );
    write(&world.upstream, "packs/hr/new.md", "fresh\n");
    commit_all(&world.upstream, "v2");
    let before = std::fs::read(world.project.join("norn-packs.lock.json")).unwrap();
    let report = super::diff(&root, &world.cache, "hr", None).unwrap();
    assert!(
        report.contains("Local edits (locked upstream → your copy): 1\n  modified hr.ts"),
        "{report}"
    );
    assert!(
        report.contains(
            "Upstream changes (locked → new upstream): 2\n  modified hr.ts\n  added new.md"
        ),
        "{report}"
    );
    assert!(
        report.contains("+ONE") && report.contains("+FIVE"),
        "{report}"
    );
    assert!(report.contains("Likely conflicts: 1\n  hr.ts"), "{report}");
    assert_eq!(
        std::fs::read(world.project.join("norn-packs.lock.json")).unwrap(),
        before
    );
}

#[test]
fn write_applies_only_the_reviewed_snapshot_and_continue_rechecks_upstream() {
    let world = world();
    let root = world.added();
    let locked = read_lock(&root).unwrap().get("hr").unwrap().commit.clone();
    write(
        &world.project,
        "packs/hr/hr.ts",
        "ONE\ntwo\nthree\nfour\nfive\n",
    );
    write(&world.project, "packs/hr/notes.md", "local note\n");
    write(
        &world.upstream,
        "packs/hr/hr.ts",
        "one\ntwo\nthree\nfour\nFIVE\n",
    );
    write(&world.upstream, "packs/hr/notes.md", "upstream note\n");
    write(&world.upstream, "packs/hr/new.md", "fresh\n");
    let next = commit_all(&world.upstream, "v2");

    let early = super::apply_update(&root, "hr").unwrap_err();
    assert!(early.contains("no staged update"), "{early}");
    let staged = super::stage_update(&root, &world.cache, "hr", None).unwrap();
    assert!(
        staged.contains("conflicts: 1\n  notes.md: changed on both sides"),
        "{staged}"
    );
    assert_eq!(world.copy("hr.ts"), "ONE\ntwo\nthree\nfour\nfive\n");
    let unapplied = super::resume_update(&root, &world.cache, "hr", &[]).unwrap_err();
    assert!(unapplied.contains("--write`"), "{unapplied}");

    write(&world.project, "packs/hr/hr.ts", "changed after review\n");
    let drifted = super::apply_update(&root, "hr").unwrap_err();
    assert!(
        drifted.contains("changed since the update was staged"),
        "{drifted}"
    );
    write(
        &world.project,
        "packs/hr/hr.ts",
        "ONE\ntwo\nthree\nfour\nfive\n",
    );

    let pending_path = world.project.join(".norn/pack-updates/hr/pending.json");
    super::apply_update(&root, "hr").unwrap();
    assert_eq!(world.copy("hr.ts"), "ONE\ntwo\nthree\nfour\nFIVE\n");
    assert_eq!(world.copy("new.md"), "fresh\n");
    assert!(
        world
            .copy("notes.md")
            .contains("<<<<<<< local\nlocal note\n=======\nupstream note\n>>>>>>> upstream ")
    );
    assert_eq!(read_lock(&root).unwrap().get("hr").unwrap().commit, locked);

    let refused = super::resume_update(&root, &world.cache, "hr", &[]).unwrap_err();
    assert!(
        refused.contains("still hold conflict markers, starting with notes.md"),
        "{refused}"
    );
    write(&world.project, "packs/hr/notes.md", "merged note\n");

    let applied = std::fs::read_to_string(&pending_path).unwrap();
    std::fs::write(&pending_path, applied.replacen("sha256:", "sha256:0", 1)).unwrap();
    assert!(super::resume_update(&root, &world.cache, "hr", &[]).is_err());
    std::fs::write(&pending_path, &applied).unwrap();

    let done = super::resume_update(&root, &world.cache, "hr", &[]).unwrap();
    assert!(done.starts_with("hr is now locked at upstream"), "{done}");
    let entry = read_lock(&root).unwrap().get("hr").unwrap().clone();
    assert_eq!(entry.commit, next);
    assert_eq!(
        entry.files.keys().collect::<Vec<_>>(),
        ["hr.ts", "new.md", "notes.md"]
    );
    let quiet = super::stage_update(&root, &world.cache, "hr", None).unwrap();
    assert!(quiet.contains("already at upstream"), "{quiet}");
    let twice = super::resume_update(&root, &world.cache, "hr", &[]).unwrap_err();
    assert!(twice.contains("no staged update"), "{twice}");
}

#[test]
fn binary_and_edit_delete_conflicts_need_an_explicit_resolution() {
    let world = world();
    let root = world.added();
    write(&world.project, "packs/hr/notes.md", "edited locally\n");
    std::fs::remove_file(world.upstream.join("packs/hr/notes.md")).unwrap();
    commit_all(&world.upstream, "removed notes");
    super::stage_update(&root, &world.cache, "hr", None).unwrap();
    super::apply_update(&root, "hr").unwrap();
    let open = super::resume_update(&root, &world.cache, "hr", &[]).unwrap_err();
    assert!(
        open.contains("`notes.md` needs an explicit resolution"),
        "{open}"
    );
    let stray = super::resume_update(&root, &world.cache, "hr", &["hr.ts".to_owned()]).unwrap_err();
    assert!(
        stray.contains("is not a binary or edit/delete conflict"),
        "{stray}"
    );
    let done = super::resume_update(&root, &world.cache, "hr", &["notes.md".to_owned()]).unwrap();
    assert!(done.starts_with("hr is now locked"), "{done}");
}

#[test]
fn git_runs_only_in_a_private_cache_with_no_inherited_config() {
    let world = world();
    world.added();
    assert!(!world.project.join(".norn/pack-cache").exists());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(&world.cache)
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o700);
    }
    let command = git_command(Path::new("/private/cache"), "https", &["fetch"]);
    let envs: Vec<(String, String)> = command
        .get_envs()
        .map(|(key, value)| {
            (
                key.to_string_lossy().into_owned(),
                value.map_or_else(String::new, |value| value.to_string_lossy().into_owned()),
            )
        })
        .collect();
    for (key, value) in [
        ("GIT_CONFIG_NOSYSTEM", "1"),
        ("GIT_CONFIG_GLOBAL", "/dev/null"),
        ("HOME", "/private/cache"),
        ("GIT_TERMINAL_PROMPT", "0"),
    ] {
        assert!(envs.contains(&(key.to_owned(), value.to_owned())), "{key}");
    }
    let args: Vec<String> = command
        .get_args()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    assert!(args.contains(&"protocol.allow=never".to_owned()));
    assert!(args.contains(&"protocol.https.allow=always".to_owned()));
    assert!(!args.iter().any(|arg| arg == "protocol.file.allow=always"));
}

#[test]
fn a_rebound_pending_update_is_checked_against_a_fresh_merge() {
    let world = world();
    let root = world.added();
    write(&world.project, "packs/hr/notes.md", "local note\n");
    write(&world.upstream, "packs/hr/notes.md", "upstream note\n");
    commit_all(&world.upstream, "v2");
    super::stage_update(&root, &world.cache, "hr", None).unwrap();
    super::apply_update(&root, "hr").unwrap();
    write(&world.project, "packs/hr/notes.md", "merged note\n");
    let entry = read_lock(&root).unwrap().get("hr").unwrap().clone();
    let mut pending = super::Pending::read(&root, "hr", &entry).unwrap();
    pending.conflicts.clear();
    pending.write(&root, ".norn/pack-updates/hr").unwrap();
    let error = super::resume_update(&root, &world.cache, "hr", &[]).unwrap_err();
    assert!(error.contains("is not what its sides merge to"), "{error}");
}

#[test]
fn case_aliases_and_file_directory_changes_are_refused_before_any_write() {
    let set = |paths: &[&str]| {
        paths
            .iter()
            .map(|path| (*path).to_owned())
            .collect::<Vec<String>>()
    };
    for paths in [
        set(&["Dir/a", "dir/b"]),
        set(&["a/B/c", "a/b/d"]),
        set(&["x", "x/y"]),
    ] {
        assert!(check_collisions(&paths).is_err(), "{paths:?}");
    }
    let world = world();
    let root = world.added();
    write(&world.project, "packs/hr/docs", "a local file\n");
    write(&world.upstream, "packs/hr/docs/guide.md", "guide\n");
    commit_all(&world.upstream, "docs directory");
    let error = super::stage_update(&root, &world.cache, "hr", None).unwrap_err();
    assert!(error.contains("both a file and a directory"), "{error}");
    assert_eq!(world.copy("docs"), "a local file\n");
    assert!(
        !world
            .project
            .join(".norn/pack-updates/hr/pending.json")
            .exists()
    );
}

#[test]
fn pack_mutations_take_the_project_lock() {
    let world = world();
    let root = world.root();
    let guard = root.lock().unwrap();
    let error = super::add(&root, &world.cache, "hr", &world.from(), "main", None).unwrap_err();
    assert!(error.contains("another norn pack command holds"), "{error}");
    drop(guard);
    super::add(&root, &world.cache, "hr", &world.from(), "main", None).unwrap();
}

#[test]
fn oversized_files_are_refused_not_truncated() {
    let world = world();
    let root = world.added();
    std::fs::File::create(world.project.join("packs/hr/huge.bin"))
        .unwrap()
        .set_len(67_108_865)
        .unwrap();
    let error = super::diff(&root, &world.cache, "hr", None).unwrap_err();
    assert!(error.contains("larger than"), "{error}");
}

#[test]
fn local_sources_and_caches_inside_the_project_are_refused() {
    let world = world();
    let root = world.root();
    let error = super::add(&root, &world.cache, "hr", "./", "main", None).unwrap_err();
    assert!(
        error.contains("may not be the project or inside it"),
        "{error}"
    );
    let inside = world.project.join(".cache/norn");
    let error = super::add(&root, &inside, "hr", &world.from(), "main", None).unwrap_err();
    assert!(error.contains("may not live inside the project"), "{error}");
    let root = world.added();
    std::fs::create_dir_all(world.project.join("vendor/packs")).unwrap();
    let mut lock = read_lock(&root).unwrap();
    lock.get_mut("hr").unwrap().source = Source::Local(world.project.join("vendor/packs"));
    std::fs::write(
        world.project.join("norn-packs.lock.json"),
        render_lock(&lock),
    )
    .unwrap();
    let error = super::diff(&root, &world.cache, "hr", None).unwrap_err();
    assert!(
        error.contains("may not be the project or inside it"),
        "{error}"
    );
}

#[test]
fn continue_requires_the_tree_installed_by_write() {
    let world = world();
    let root = world.added();
    write(
        &world.upstream,
        "packs/hr/hr.ts",
        "one\ntwo\nthree\nfour\nFIVE\n",
    );
    let next = commit_all(&world.upstream, "v2");
    super::stage_update(&root, &world.cache, "hr", None).unwrap();
    let staged = world
        .project
        .join(".norn/pack-updates/hr")
        .join(&next)
        .join("tree/hr.ts");
    std::fs::copy(staged, world.project.join("packs/hr/hr.ts")).unwrap();
    let error = super::resume_update(&root, &world.cache, "hr", &[]).unwrap_err();
    assert!(error.contains("was not installed by"), "{error}");
    super::apply_update(&root, "hr").unwrap_err();
    write(
        &world.project,
        "packs/hr/hr.ts",
        "one\ntwo\nthree\nfour\nfive\n",
    );
    super::apply_update(&root, "hr").unwrap();
    super::resume_update(&root, &world.cache, "hr", &[]).unwrap();
}

#[test]
fn preflight_reads_real_entries_including_empty_directories() {
    let world = world();
    let root = world.added();
    std::fs::create_dir_all(world.project.join("packs/hr/Docs")).unwrap();
    write(&world.upstream, "packs/hr/docs/guide.md", "guide\n");
    commit_all(&world.upstream, "docs");
    let error = super::stage_update(&root, &world.cache, "hr", None).unwrap_err();
    assert!(error.contains("differ only by case"), "{error}");
    std::fs::remove_dir(world.project.join("packs/hr/Docs")).unwrap();
    std::fs::create_dir_all(world.project.join("packs/hr/docs/guide.md")).unwrap();
    let error = super::stage_update(&root, &world.cache, "hr", None).unwrap_err();
    assert!(error.contains("is a directory"), "{error}");
    assert!(
        !world
            .project
            .join(".norn/pack-updates/hr/pending.json")
            .exists()
    );
}

#[test]
fn duplicate_or_nested_targets_are_refused() {
    let world = world();
    let root = world.added();
    let error = super::add(
        &root,
        &world.cache,
        "other",
        &world.from(),
        "main",
        Some("packs/hr"),
    )
    .unwrap_err();
    assert!(error.contains("appears twice"), "{error}");
    let error = super::add(
        &root,
        &world.cache,
        "other",
        &world.from(),
        "main",
        Some("packs/hr/inner"),
    )
    .unwrap_err();
    assert!(error.contains("sits inside"), "{error}");
    let mut lock = read_lock(&root).unwrap();
    let copy = lock.get("hr").unwrap().clone();
    lock.insert("hr2".to_owned(), copy);
    std::fs::write(
        world.project.join("norn-packs.lock.json"),
        render_lock(&lock),
    )
    .unwrap();
    let error = read_lock(&root).unwrap_err();
    assert!(error.contains("appears twice"), "{error}");
}

#[test]
fn an_oversized_merge_is_refused_before_staging() {
    let world = world();
    let root = world.added();
    write(&world.project, "packs/hr/notes.md", &"a".repeat(34_603_008));
    write(
        &world.upstream,
        "packs/hr/notes.md",
        &"b".repeat(34_603_008),
    );
    commit_all(&world.upstream, "big");
    let error = super::stage_update(&root, &world.cache, "hr", None).unwrap_err();
    assert!(error.contains("larger than 64 MiB"), "{error}");
    assert!(!world.project.join(".norn/pack-updates").exists());
}

#[cfg(not(unix))]
#[test]
fn non_unix_builds_refuse_the_project_lock() {
    let world = world();
    assert!(Root::open(&world.project).is_err());
}
