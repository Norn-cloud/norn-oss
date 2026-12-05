use super::fsx::Root;
use super::store::read_lock;
use super::upstream::{git, git_command};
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
