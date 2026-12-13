use super::fsx::Root;
use super::store::read_lock;
use super::upstream::{git, git_command};
use crate::test_support::TempWorkspace;
use norn_testkit::hegel::generators as gs;
use std::path::{Path, PathBuf};
fn run(dir: &Path, args: &[&str]) -> String {
    let out = git(dir, "file", args, None).unwrap();
    String::from_utf8(out).unwrap().trim().to_owned()
}

fn commit_all(dir: &Path, message: &str) -> String {
    run(dir, &["add", "-A"]);
    run(dir, &["commit", "--no-gpg-sign", "-q", "-m", message]);
    run(dir, &["rev-parse", "HEAD"])
}

fn write(dir: &Path, path: &str, text: &str) {
    let target = dir.join(path);
    std::fs::create_dir_all(target.parent().unwrap()).unwrap();
    std::fs::write(target, text).unwrap();
}

const INDEX: &str = r#"{"format":"norn-packs-index/1","packs":{"hr":{"path":"packs/hr"}}}"#;

struct World {
    scratch: TempWorkspace,
    upstream: PathBuf,
    project: PathBuf,
    cache: PathBuf,
}

fn world() -> World {
    let scratch = TempWorkspace::new("pack-lock").unwrap();
    let upstream = scratch.path().join("upstream");
    let project = scratch.path().join("project");
    std::fs::create_dir_all(&upstream).unwrap();
    std::fs::create_dir_all(&project).unwrap();
    run(&upstream, &["init", "-q", "-b", "main"]);
    run(&upstream, &["config", "user.name", "t"]);
    run(&upstream, &["config", "user.email", "t@example.invalid"]);
    write(&upstream, "norn-packs.json", INDEX);
    write(&upstream, "packs/hr/hr.ts", "one\ntwo\nthree\nfour\nfive\n");
    write(&upstream, "packs/hr/notes.md", "keep\n");
    commit_all(&upstream, "v1");
    write(&project, "norn.json", "{}\n");
    let cache = scratch.path().join("cache/norn/pack-cache");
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

    fn local(&self, path: &str, text: &str) {
        write(&self.project, &format!("packs/hr/{path}"), text);
    }

    fn remote(&self, path: &str, text: &str) {
        write(&self.upstream, &format!("packs/hr/{path}"), text);
    }

    fn add(&self) -> Result<(), String> {
        super::add(&self.root(), &self.cache, "hr", &self.from(), "main", None).map(drop)
    }

    fn added(&self) -> Root {
        self.add().unwrap();
        self.root()
    }
}

fn refuses<T: std::fmt::Debug>(result: Result<T, String>, needle: &str) {
    let error = result.unwrap_err();
    assert!(error.contains(needle), "{needle}: {error}");
}

fn says(text: &str, needle: &str) {
    assert!(text.contains(needle), "{needle}: {text}");
}

#[cfg(unix)]
#[test]
fn symlinked_state_target_or_ancestor_directories_are_refused() {
    crate::test_support::assert_hegel(3, |tc| {
        let generated = tc.draw(gs::from_regex("v[a-z]{4,10}"));
        let world = world();
        let outside = world.scratch.path().join("outside");
        std::fs::create_dir_all(&outside)?;
        for linked in [".norn", "packs"] {
            std::os::unix::fs::symlink(&outside, world.project.join(linked))?;
            refuses(world.add(), "symlinks are refused");
            assert_eq!(std::fs::read_dir(&outside)?.count(), 0);
            std::fs::remove_file(world.project.join(linked))?;
        }
        let root = world.added();
        let copy = world.project.join("packs/hr/notes.md");
        std::fs::remove_file(&copy)?;
        std::os::unix::fs::symlink(outside.join(&generated), &copy)?;
        let diff = super::diff(&root, &world.cache, "hr", None);
        refuses(diff, "symlinks do not belong in a pack copy");
        assert!(!outside.join(generated).exists());
        Ok(())
    });
}

#[test]
fn write_applies_only_the_reviewed_snapshot_and_continue_rechecks_upstream() {
    crate::test_support::assert_hegel(3, |tc| {
        let generated = tc.draw(gs::from_regex("note [a-z]{4,16}"));
        let world = world();
        let root = world.added();
        let lock = || read_lock(&root).unwrap().get("hr").unwrap().clone();
        let resume = || super::resume_update(&root, &world.cache, "hr", &[]);
        let (apply, stage) = (
            || super::apply_update(&root, "hr"),
            || super::stage_update(&root, &world.cache, "hr", None),
        );
        let locked = lock().commit;
        let reviewed = "ONE\ntwo\nthree\nfour\nfive\n";
        world.local("hr.ts", reviewed);
        world.local("notes.md", &format!("{generated}\n"));
        world.remote("hr.ts", "one\ntwo\nthree\nfour\nFIVE\n");
        world.remote("notes.md", "upstream note\n");
        world.remote("new.md", "fresh\n");
        let next = commit_all(&world.upstream, "v2");
        refuses(apply(), "no staged update");
        let staged = stage()?;
        says(&staged, "conflicts: 1\n  notes.md: changed on both sides");
        assert_eq!(world.copy("hr.ts"), reviewed);
        refuses(resume(), "--write`");
        world.local("hr.ts", "changed after review\n");
        refuses(apply(), "changed since the update was staged");
        world.local("hr.ts", reviewed);
        apply()?;
        assert_eq!(world.copy("hr.ts"), "ONE\ntwo\nthree\nfour\nFIVE\n");
        assert_eq!(world.copy("new.md"), "fresh\n");
        let marked =
            format!("<<<<<<< local\n{generated}\n=======\nupstream note\n>>>>>>> upstream ");
        says(&world.copy("notes.md"), &marked);
        assert_eq!(lock().commit, locked);
        let held = "still hold conflict markers, starting with notes.md";
        refuses(resume(), held);
        world.local("notes.md", "merged note\n");
        let pending = world.project.join(".norn/pack-updates/hr/pending.json");
        let applied = std::fs::read_to_string(&pending)?;
        std::fs::write(&pending, applied.replacen("sha256:", "sha256:0", 1))?;
        assert!(resume().is_err());
        std::fs::write(&pending, &applied)?;
        says(&resume()?, "hr is now locked at upstream");
        let entry = lock();
        let files = entry.files.keys().collect::<Vec<_>>();
        assert_eq!(entry.commit, next);
        assert_eq!(files, ["hr.ts", "new.md", "notes.md"]);
        says(&stage()?, "already at upstream");
        refuses(resume(), "no staged update");
        Ok(())
    });
}

#[test]
fn git_runs_only_in_a_private_cache_with_no_inherited_config() {
    crate::test_support::assert_hegel(3, |tc| {
        let generated = tc.draw(gs::from_regex("/private/[a-z]{5}"));
        let world = world();
        world.added();
        assert!(!world.project.join(".norn/pack-cache").exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(&world.cache)?.permissions().mode();
            assert_eq!(mode & 0o777, 0o700);
        }
        let command = git_command(Path::new(generated.as_str()), "https", &["fetch"]);
        let text = |s: &std::ffi::OsStr| s.to_string_lossy().into_owned();
        let envs = command.get_envs();
        let envs: Vec<_> = envs.map(|(k, v)| (text(k), v.map(text))).collect();
        let home = format!("HOME={generated}");
        let want = "GIT_CONFIG_NOSYSTEM=1 GIT_CONFIG_GLOBAL=/dev/null GIT_TERMINAL_PROMPT=0";
        for kv in want.split(' ').chain([home.as_str()]) {
            let (k, v) = kv.split_once('=').ok_or(kv)?;
            assert!(envs.contains(&(k.to_owned(), Some(v.to_owned()))), "{k}");
        }
        let args: Vec<String> = command.get_args().map(text).collect();
        let has = |arg: &str| args.iter().any(|a| a == arg);
        assert!(has("protocol.allow=never") && has("protocol.https.allow=always"));
        assert!(!has("protocol.file.allow=always"));
        Ok(())
    });
}
