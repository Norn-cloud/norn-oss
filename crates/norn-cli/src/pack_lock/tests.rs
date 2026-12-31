use super::fsx::Root;
use super::upstream::{git, git_command};
use crate::test_support::TempWorkspace;
use norn_pack_lock::{Project as _, read_lock, write_lock};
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

    fn options(&self) -> super::AddOptions {
        super::AddOptions {
            pack: "hr".to_owned(),
            from: self.from(),
            reference: "main".to_owned(),
            to: None,
            init: None,
            org: None,
            env: None,
        }
    }

    fn add(&self) -> Result<(), String> {
        super::add(&self.root(), &self.cache, &self.project, &self.options()).map(drop)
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

const DAILY_V2_TS: &str = r#"import { Norn, T } from "@norn/authoring/v2"
export const hr = Norn.domain({ namespace: "hr", version: "1.0.0", scope: ["org", "environment"], access: "hr.desk"ZONE })
export const Note = Norn.object(hr, { name: "Note", implements: ["hr.Item"], properties: { day: T.date() } })
export const create = Norn.action(hr, { id: "create", produces: { note: Note }, decide: (ctx) => ({ write: { note: { day: ctx.today } } }) })
export const desk = Norn.access(hr, { id: "desk", grants: { clerk: [create] } })
"#;

#[test]
fn a_project_check_refuses_today_without_the_project_timezone() {
    const ZONES: [Option<&str>; 3] = [None, Some("Africa/Cairo"), Some("UTC")];
    for own in ZONES {
        let world = world();
        let source = DAILY_V2_TS.replace(
            "ZONE",
            &own.map_or_else(String::new, |zone| format!(", timezone: \"{zone}\"")),
        );
        write(
            &world.upstream,
            "norn-packs.json",
            r#"{"format":"norn-packs-index/1","packs":{"hr":{"path":"packs/hr","kind":"source-v2"}}}"#,
        );
        world.remote("hr.ts", &source);
        std::fs::remove_file(world.upstream.join("packs/hr/notes.md")).unwrap();
        commit_all(&world.upstream, "daily notes");
        world.added();
        for project in ZONES {
            for installed in [true, false] {
                let dir = if installed {
                    world.project.clone()
                } else {
                    world.scratch.path().join("own")
                };
                if !installed {
                    write(&dir, "src/hr.ts", &source);
                }
                let manifest = serde_json::json!({
                    "sources": if installed { vec![] } else { vec!["src"] },
                    "scope": {"orgId": "org_demo", "environmentId": "dev"},
                    "timezone": project,
                });
                write(&dir, "norn.json", &manifest.to_string());
                let checked = crate::run_check_args_confined(&crate::CheckArgs::default(), &dir);
                let reason = match (own.or(project), installed) {
                    (None, _) => Some("no time zone is set: hr.create.action"),
                    (zone, true) if zone != project => {
                        Some("in the pack's own time zone: hr.create.action")
                    }
                    _ => None,
                };
                let refused = checked.stderr.contains("use today's date");
                assert_eq!(refused, reason.is_some(), "{own:?} {project:?} {checked:?}");
                match reason {
                    Some(reason) => says(&checked.stderr, reason),
                    None => says(&checked.stdout, "receiptSha256"),
                }
            }
        }
    }
}

#[test]
fn source_v2_kind_is_integrity_bound_and_only_source_v2_is_discovered() {
    let source_world = world();
    write(
        &source_world.upstream,
        "norn-packs.json",
        r#"{"format":"norn-packs-index/1","packs":{"hr":{"path":"packs/hr","kind":"source-v2"}}}"#,
    );
    commit_all(&source_world.upstream, "source-v2 kind");
    source_world.added();
    let lock_path = source_world.project.join("norn-packs.lock.json");
    let lock = std::fs::read(&lock_path).unwrap();
    assert_eq!(
        super::project_sources(&lock).unwrap(),
        [PathBuf::from("packs/hr")]
    );
    let lock_text = String::from_utf8(lock).unwrap();
    refuses(
        super::project_sources(lock_text.replace("source-v2", "template").as_bytes()),
        "unsupported packKind",
    );
    refuses(
        super::project_sources(
            lock_text
                .replace("\"packKind\": \"source-v2\",\n", "")
                .as_bytes(),
        ),
        "integrity hashes",
    );

    let other_world = world();
    write(
        &other_world.upstream,
        "norn-packs.json",
        r#"{"format":"norn-packs-index/1","packs":{"hr":{"path":"packs/hr","kind":"template"}}}"#,
    );
    commit_all(&other_world.upstream, "template kind");
    other_world.added();
    let other_lock = std::fs::read(other_world.project.join("norn-packs.lock.json")).unwrap();
    assert_eq!(
        super::project_sources(&other_lock).unwrap(),
        Vec::<PathBuf>::new()
    );
}

fn editable_app() -> World {
    let app = world();
    write(
        &app.upstream,
        "norn-packs.json",
        r#"{"format":"norn-packs-index/1","packs":{"hr":{"path":"packs/hr","kind":"source-v2"}}}"#,
    );
    app.remote(
        "norn.json",
        r#"{"sources":["authoring"],"scope":{"orgId":"other","environmentId":"other"}}"#,
    );
    app.remote("exact/view.contract", "view");
    app.remote("authoring/catalog.ts", r#"import { Norn, T } from "@norn/authoring/v2"
export const demo = Norn.domain({ namespace:"demo",version:"1.0.0",scope:["org","environment"],access:"demo.read",timezone:"UTC" })
export const Item = Norn.object(demo,{name:"Item",implements:["core.Process"],properties:{code:T.text({maxBytes:48})}})
export const Read = Norn.access(demo,{id:"read",roles:["reader"]})"#);
    app.remote(
        "renderer/helper.ts",
        r#"import { Norn } from "@norn/authoring/v2"
export const helper = Norn.unregisteredHelper()"#,
    );
    commit_all(&app.upstream, "typed source");
    write(
        &app.project,
        "norn.json",
        r#"{"sources":["src","packs"],"scope":{"orgId":"local","environmentId":"dev"},"foundation":true}"#,
    );
    write(
        &app.project,
        "src/child/norn.json",
        r#"{"sources":["owned"]}"#,
    );
    write(
        &app.project,
        "src/child/owned/domain.ts",
        r#"import { Norn } from "@norn/authoring/v2"
export const child = Norn.missingChildSource()"#,
    );
    write(
        &app.project,
        "src/pages/app.ts",
        r#"import { Norn, T } from "@norn/authoring/v2"
import { demo, Item } from "../../packs/hr/authoring/catalog"
export const Sample = Norn.object(demo,{name:"Sample",implements:["core.Process"],properties:{label:T.text({maxBytes:64})},links:{item:T.link(Item,"one")}})"#,
    );
    app
}

#[test]
fn explicit_installed_inputs_obey_the_consuming_scope_and_layout() {
    let app = editable_app();
    app.remote(
        "norn.json",
        r#"{"sources":["authoring"],"renderer":true,"scope":{"orgId":"other","environmentId":"other"}}"#,
    );
    commit_all(&app.upstream, "shared renderer");
    app.added();
    let pack = app.project.join("packs/hr");
    let file = pack.join("authoring/../authoring/catalog.ts");
    let compile = |floor: &Path| {
        crate::authoring::execute_compile_confined(
            &crate::authoring::CompileArgs {
                path: file.clone(),
                ..Default::default()
            },
            floor,
        )
    };
    for (floor, org) in [(&app.project, "local"), (&pack, "other")] {
        let output = compile(floor);
        assert_eq!(output.exit_code, 0, "{output:?}");
        let definitions: serde_json::Value = serde_json::from_str(&output.stdout).unwrap();
        assert_eq!(
            definitions
                .pointer("/0/scope/orgId")
                .and_then(serde_json::Value::as_str),
            Some(org)
        );
    }
    let mut args = crate::CheckArgs::default();
    args.output.json = true;
    for input in [&pack, &file] {
        args.source_input.source = Some(input.clone());
        let selected = crate::run_check_args_confined(&args, &app.project);
        assert_eq!(selected.exit_code, 0, "{selected:?}");
        says(&selected.stdout, "demo.Item.entity");
        assert!(!selected.stdout.contains("demo.Sample.entity"));
    }
    app.local("build/out.json", "[]");
    write(&app.project, "web/ui.ts", "import 'react-dom/client'");
    for source in [Some(pack.clone()), Some(file.clone()), None] {
        args.artifact_input.artifacts = source.is_none().then(|| pack.join("build/out.json"));
        args.source_input.source = source;
        let denied = crate::run_check_args_confined(&args, &app.project);
        assert_eq!(denied.exit_code, 1, "{denied:?}");
        says(&denied.stdout, "NORN-PROJECT-UI");
        says(&denied.stdout, "web/ui.ts");
    }
    assert_eq!(compile(&pack).exit_code, 0);
    assert_eq!(compile(&app.project).exit_code, 1);
}

#[test]
fn first_add_requires_a_name_and_a_paired_local_scope() {
    use clap::Parser as _;
    for path in [vec!["norn", "add", "hr"], vec!["norn", "pack", "add", "hr"]] {
        for args in [
            vec!["--init", "demo"],
            vec!["--init", "demo", "--org", "new"],
            vec!["--init", "demo", "--env", "dev"],
            vec!["--org", "new", "--env", "dev"],
        ] {
            assert!(crate::Cli::try_parse_from(path.iter().copied().chain(args)).is_err());
        }
        assert!(
            crate::Cli::try_parse_from(
                path.into_iter()
                    .chain(["--init", "demo", "--org", "new", "--env", "dev"])
            )
            .is_ok()
        );
    }
}

#[cfg(any(target_os = "linux", target_os = "android", target_vendor = "apple"))]
#[test]
fn first_pack_install_checks_the_project_before_publishing_it() {
    let app = editable_app();
    let new = app.scratch.path().join("fresh");
    std::fs::create_dir(&new).unwrap();
    let mut options = app.options();
    options.init = Some("new".to_owned());
    options.org = Some("org_selected".to_owned());
    options.env = Some("staging".to_owned());
    options.from = "../upstream".to_owned();
    let init =
        |dir: &Path, args: &super::AddOptions| super::initialize(dir, &app.cache, "new", args);
    refuses(super::store::project_root(&new).map(drop), "no norn.json");
    let empty = || assert!(std::fs::read_dir(&new).unwrap().next().is_none());
    options.reference = "missing".to_owned();
    assert!(init(&new, &options).is_err());
    empty();
    options.reference = "main".to_owned();
    let good = run(&app.upstream, &["rev-parse", "HEAD"]);
    app.remote(
        "authoring/catalog.ts",
        "import { Norn } from \"@norn/authoring/v2\"\nexport const problem = Norn.unknown()",
    );
    commit_all(&app.upstream, "invalid source");
    refuses(init(&new, &options), "failed project admission");
    empty();
    options.reference = good.clone();
    write(&new, ".keep", "preserve");
    refuses(init(&new, &options), "empty directory");
    assert_eq!(
        std::fs::read_to_string(new.join(".keep")).unwrap(),
        "preserve"
    );
    std::fs::remove_file(new.join(".keep")).unwrap();
    let nested = app.project.join("nested");
    std::fs::create_dir(&nested).unwrap();
    refuses(init(&nested, &options), "existing Norn project");
    assert!(std::fs::read_dir(&nested).unwrap().next().is_none());
    let alias = app.scratch.path().join("alias");
    std::os::unix::fs::symlink(&new, &alias).unwrap();
    assert!(init(&alias, &options).is_err());
    empty();
    says(&init(&new, &options).unwrap(), "org_selected/staging");
    let root = super::store::project_root(&new).unwrap();
    let manifest = root.read("norn.json").unwrap().unwrap();
    let lock = read_lock(&root).unwrap();
    assert_eq!(lock["hr"].commit, good);
    assert_eq!(lock["hr"].target, "packs/hr");
    assert_eq!(
        lock["hr"].files,
        norn_pack_lock::digests(&root.read_tree("packs/hr").unwrap())
    );
    let file: serde_json::Value = serde_json::from_slice(&manifest).unwrap();
    assert_eq!(file["scope"]["orgId"], "org_selected");
    assert_eq!(file["scope"]["environmentId"], "staging");
    assert_eq!(file["foundation"], true);
    assert_eq!(file["strictAnchoring"], true);
    let check = crate::CheckArgs {
        output: crate::CheckOutputArgs {
            json: true,
            ..Default::default()
        },
        ..Default::default()
    };
    let result = crate::run_check_args_confined(&check, &new);
    assert_eq!(result.exit_code, 0, "{result:?}");
    assert!(result.stdout.contains("demo.Item.entity"), "{result:?}");
    refuses(init(&new, &options), "existing Norn project");
    refuses(
        super::add(&root, &app.cache, &new, &app.options()),
        "already in",
    );
    assert_eq!(root.read("norn.json").unwrap(), Some(manifest));
    assert_eq!(read_lock(&root).unwrap(), lock);
}

#[cfg(any(target_os = "linux", target_os = "android", target_vendor = "apple"))]
#[test]
fn first_install_never_publishes_over_new_files_or_an_incomplete_stage() {
    let app = world();
    let dest = app.scratch.path().join("fresh");
    std::fs::create_dir(&dest).unwrap();
    let result = Root::stage_project(&dest, "packs", |root, path| {
        root.write("packs/hr/source.ts", b"copy")?;
        write(path, "preserve", "unrelated");
        Ok(String::new())
    });
    refuses(result, "empty directory");
    assert_eq!(
        std::fs::read_to_string(dest.join("preserve")).unwrap(),
        "unrelated"
    );
    std::fs::remove_file(dest.join("preserve")).unwrap();
    let result = Root::stage_project(&dest, "packs", |root, _| {
        root.write("packs/hr/source.ts", b"copy")?;
        root.write(super::LOCK_FILE, b"lock")?;
        Ok(String::new())
    });
    assert!(result.is_err());
    assert!(std::fs::read_dir(&dest).unwrap().next().is_none());
}

#[test]
fn installed_app_sources_join_the_project_graph_without_adopting_pack_scope() {
    let app = editable_app();
    let root = app.added();
    let args = crate::CheckArgs {
        output: crate::CheckOutputArgs {
            json: true,
            ..Default::default()
        },
        ..Default::default()
    };
    let owner = |relative: &str, floor: &Path| {
        let start = crate::authoring::TrustedDir::open(&app.project.join(relative)).unwrap();
        crate::authoring::installed_source_owner(
            &start,
            Some(floor),
            &mut crate::authoring::InvocationBudget::new(),
        )
        .unwrap()
        .map(|dir| dir.display_path().to_path_buf())
    };
    assert_eq!(owner("packs/hr", &app.project).as_ref(), Some(&app.project));
    assert_eq!(owner("packs/hr", &app.project.join("packs")), None);
    assert_eq!(owner("src/child", &app.project), None);
    let result = crate::run_check_args_confined(&args, &app.project);
    assert_eq!(result.exit_code, 0, "{result:?}");
    for id in ["demo.Item.entity", "demo.Sample.entity"] {
        assert!(result.stdout.contains(id), "{result:?}");
    }
    app.local("norn.json", r#"{"sources":["../src"]}"#);
    let bad = crate::run_check_args_confined(&args, &app.project);
    assert_eq!(bad.exit_code, 2, "{bad:?}");
    assert!(bad.stderr.contains("inside the project"), "{bad:?}");
    let mut legacy = read_lock(&root).unwrap();
    legacy.get_mut("hr").unwrap().pack_kind = None;
    write_lock(&root, &legacy).unwrap();
    let commit = &legacy["hr"].commit;
    let original = app.copy("authoring/catalog.ts");
    app.local("norn.json", r#"{"sources":["authoring"]}"#);
    says(
        &super::diff(&root, &app.cache, "hr", Some(commit)).unwrap(),
        "source-v2",
    );
    let staged = super::stage_update(&root, &app.cache, "hr", Some(commit)).unwrap();
    says(&staged, "changed files: 0");
    says(&staged, "source-v2");
    super::apply_update(&root, "hr").unwrap();
    assert_eq!(read_lock(&root).unwrap(), legacy);
    super::resume_update(&root, &app.cache, "hr", &[]).unwrap();
    let updated = read_lock(&root).unwrap();
    assert_eq!(updated["hr"].commit, *commit);
    assert_eq!(updated["hr"].pack_kind, Some(super::PackKind::SourceV2));
    assert_eq!(app.copy("authoring/catalog.ts"), original);
    assert_eq!(app.copy("norn.json"), r#"{"sources":["authoring"]}"#);
    assert_eq!(owner("packs/hr", &app.project).as_ref(), Some(&app.project));
    let upgraded = crate::run_check_args_confined(&args, &app.project);
    assert_eq!(upgraded.exit_code, 0, "{upgraded:?}");
    assert!(upgraded.stdout.contains("demo.Item.entity"), "{upgraded:?}");
}

#[test]
fn updates_refuse_upstream_kind_changes() {
    let world = world();
    let root = world.added();
    write(
        &world.upstream,
        "norn-packs.json",
        r#"{"format":"norn-packs-index/1","packs":{"hr":{"path":"packs/hr","kind":"source-v2"}}}"#,
    );
    commit_all(&world.upstream, "source-v2 kind");
    refuses(
        super::stage_update(&root, &world.cache, "hr", None),
        "changed kind",
    );
}

#[cfg(unix)]
#[test]
fn symlinked_state_target_or_ancestor_directories_are_refused() {
    use crate::test_support::rx;
    crate::test_support::assert_hegel(6, |tc| {
        let (victim, linked) = (rx(&tc, "v[a-z]{3,10}"), rx(&tc, "[.]norn|packs"));
        let world = world();
        let outside = world.scratch.path().join("outside");
        std::fs::create_dir_all(&outside)?;
        std::os::unix::fs::symlink(&outside, world.project.join(&linked))?;
        refuses(world.add(), "symlinks are refused");
        assert_eq!(std::fs::read_dir(&outside)?.count(), 0);
        std::fs::remove_file(world.project.join(&linked))?;
        let root = world.added();
        let copy = world.project.join("packs/hr/notes.md");
        std::fs::remove_file(&copy)?;
        std::os::unix::fs::symlink(outside.join(&victim), &copy)?;
        refuses(
            super::diff(&root, &world.cache, "hr", None),
            "symlinks do not belong in a pack copy",
        );
        assert!(!outside.join(victim).exists());
        Ok(())
    });
}

#[test]
fn write_applies_only_the_reviewed_snapshot_and_continue_rechecks_upstream() {
    use crate::test_support::rx;
    crate::test_support::assert_hegel(4, |tc| {
        let (local_note, up_note) = (rx(&tc, "local [a-z]{3,12}"), rx(&tc, "up [a-z]{3,12}"));
        let (new_file, new_body) = (rx(&tc, "n[a-z]{2,6}[.]md"), rx(&tc, "fresh [a-z]{2,10}"));
        let world = world();
        let root = world.added();
        let lock = || read_lock(&root).unwrap().get("hr").unwrap().clone();
        let resume = || super::resume_update(&root, &world.cache, "hr", &[]);
        let apply = || super::apply_update(&root, "hr");
        let stage = || super::stage_update(&root, &world.cache, "hr", None);
        let (locked, reviewed) = (lock().commit, "ONE\ntwo\nthree\nfour\nfive\n");
        world.local("hr.ts", reviewed);
        world.local("notes.md", &format!("{local_note}\n"));
        world.remote("hr.ts", "one\ntwo\nthree\nfour\nFIVE\n");
        world.remote("notes.md", &format!("{up_note}\n"));
        world.remote(&new_file, &format!("{new_body}\n"));
        let next = commit_all(&world.upstream, "v2");
        refuses(apply(), "no staged update");
        says(&stage()?, "conflicts: 1\n  notes.md: changed on both sides");
        assert_eq!(world.copy("hr.ts"), reviewed);
        refuses(resume(), "--write`");
        world.local("hr.ts", "changed after review\n");
        refuses(apply(), "changed since the update was staged");
        world.local("hr.ts", reviewed);
        apply()?;
        assert_eq!(world.copy("hr.ts"), "ONE\ntwo\nthree\nfour\nFIVE\n");
        assert_eq!(world.copy(&new_file), format!("{new_body}\n"));
        let marker = format!("<<<<<<< local\n{local_note}\n=======\n{up_note}\n>>>>>>> upstream ");
        says(&world.copy("notes.md"), &marker);
        assert_eq!(lock().commit, locked);
        refuses(
            resume(),
            "still hold conflict markers, starting with notes.md",
        );
        world.local("notes.md", "merged note\n");
        let pending = world.project.join(".norn/pack-updates/hr/pending.json");
        let applied = std::fs::read_to_string(&pending)?;
        std::fs::write(&pending, applied.replacen("sha256:", "sha256:0", 1))?;
        assert!(resume().is_err());
        std::fs::write(&pending, &applied)?;
        says(&resume()?, "hr is now locked at upstream");
        let entry = lock();
        assert_eq!(entry.commit, next);
        assert!(
            ["hr.ts", "notes.md", new_file.as_str()]
                .iter()
                .all(|f| entry.files.contains_key(*f))
        );
        says(&stage()?, "already at upstream");
        refuses(resume(), "no staged update");
        Ok(())
    });
}

#[test]
fn git_runs_only_in_a_private_cache_with_no_inherited_config() {
    use crate::test_support::rx;
    crate::test_support::assert_hegel(12, |tc| {
        let (home, proto, cmd) = (
            rx(&tc, "/[a-z]{3,8}/[a-z]{3,8}"),
            rx(&tc, "https|ssh"),
            rx(&tc, "fetch|ls-remote|clone"),
        );
        let world = world();
        world.added();
        assert!(!world.project.join(".norn/pack-cache").exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            assert_eq!(
                std::fs::metadata(&world.cache)?.permissions().mode() & 0o777,
                0o700
            );
        }
        let command = git_command(Path::new(&home), &proto, &[cmd.as_str()]);
        let text = |s: &std::ffi::OsStr| s.to_string_lossy().into_owned();
        let envs: Vec<_> = command
            .get_envs()
            .map(|(k, v)| (text(k), v.map(text)))
            .collect();
        let hkv = format!("HOME={home}");
        for kv in "GIT_CONFIG_NOSYSTEM=1 GIT_CONFIG_GLOBAL=/dev/null GIT_TERMINAL_PROMPT=0"
            .split(' ')
            .chain([hkv.as_str()])
        {
            let (k, v) = kv.split_once('=').ok_or(kv)?;
            assert!(envs.contains(&(k.to_owned(), Some(v.to_owned()))), "{k}");
        }
        let args: Vec<_> = command.get_args().map(text).collect();
        let has = |a: &str| args.iter().any(|x| x == a);
        assert!(
            has("protocol.allow=never")
                && has(&format!("protocol.{proto}.allow=always"))
                && has(&cmd)
        );
        assert!(!has("protocol.file.allow=always"));
        Ok(())
    });
}

fn add_pack(world: &World, root: &Root, pack: &str) {
    let options = super::AddOptions {
        pack: pack.to_owned(),
        from: world.from(),
        reference: "main".to_owned(),
        to: None,
        init: None,
        org: None,
        env: None,
    };
    super::add(root, &world.cache, &world.project, &options).unwrap();
}

fn pending_binding(pending: &serde_json::Value) -> String {
    use std::fmt::Write as _;
    let sha = |bytes: &[u8]| format!("sha256:{}", norn_pack_lock::sha256_hex(bytes));
    let mut text = String::new();
    for key in ["pack", "entrySha256", "lockFormat", "commit", "path", "ref"] {
        let field = pending[key].as_str().unwrap();
        write!(text, "{}:{field},", field.len()).unwrap();
    }
    for key in ["local", "theirs", "merged"] {
        let files: std::collections::BTreeMap<_, _> =
            pending[key].as_object().unwrap().iter().collect();
        let mut tree = String::new();
        for (path, hash) in files {
            writeln!(tree, "file\0{path}\0{}", hash.as_str().unwrap()).unwrap();
        }
        write!(text, "{},", sha(tree.as_bytes())).unwrap();
    }
    assert_eq!(pending["conflicts"], serde_json::json!([]));
    let installed = pending["installedSha256"].as_str().unwrap_or_default();
    write!(text, "{}:{installed},", installed.len()).unwrap();
    sha(text.as_bytes())
}

fn rebind_pending(world: &World, key: &str, value: &str) {
    let path = world.project.join(".norn/pack-updates/hr/pending.json");
    let mut pending: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(pending["bindingSha256"], pending_binding(&pending));
    pending[key] = serde_json::json!(value);
    pending["bindingSha256"] = serde_json::json!(pending_binding(&pending));
    std::fs::write(&path, pending.to_string()).unwrap();
}

#[test]
fn compatible_source_bundle_enforces_format_and_pack_receipt() {
    let world = world();
    write(
        &world.upstream,
        "norn-packs.json",
        r#"{"format":"norn-packs-index/1","packs":{"hr":{"path":"packs/hr","kind":"source-v2"}}}"#,
    );
    commit_all(&world.upstream, "source-v2 v1");
    world.added();
    let lock_path = world.project.join("norn-packs.lock.json");
    let lock_v1 = std::fs::read_to_string(&lock_path).unwrap();
    assert_eq!(
        super::project_sources(lock_v1.as_bytes()).unwrap(),
        [PathBuf::from("packs/hr")]
    );
    let document: serde_json::Value = serde_json::from_str(&lock_v1).unwrap();
    let hr_v1 = document["packs"]["hr"]["entrySha256"].as_str().unwrap();

    world.remote("hr.ts", "one\ntwo\nthree\nfour\nfive\nsix\n");
    commit_all(&world.upstream, "source-v2 v2");
    let root = world.root();
    let stage = || super::stage_update(&root, &world.cache, "hr", None);
    let apply = || super::apply_update(&root, "hr");
    let resume = || super::resume_update(&root, &world.cache, "hr", &[]);
    stage().unwrap();
    let other_format = lock_v1.replacen("norn-pack-lock/2", "norn-pack-lock/3", 1);
    std::fs::write(&lock_path, &other_format).unwrap();
    refuses(
        super::project_sources(other_format.as_bytes()),
        "is not norn-pack-lock/2",
    );
    refuses(apply(), "is not norn-pack-lock/2");
    assert_eq!(world.copy("hr.ts"), "one\ntwo\nthree\nfour\nfive\n");
    std::fs::write(&lock_path, &lock_v1).unwrap();
    apply().unwrap();
    resume().unwrap();
    let lock_v2 = std::fs::read_to_string(&lock_path).unwrap();

    world.remote("hr.ts", "one\ntwo\nthree\nfour\nfive\nsix\nseven\n");
    commit_all(&world.upstream, "source-v2 v3");
    for (key, value, reason) in [
        ("entrySha256", hr_v1, "staged against another lock state"),
        (
            "lockFormat",
            "norn-pack-lock/3",
            "does not match receipt format",
        ),
    ] {
        stage().unwrap();
        rebind_pending(&world, key, value);
        refuses(apply(), reason);
        assert_eq!(world.copy("hr.ts"), "one\ntwo\nthree\nfour\nfive\nsix\n");
    }
    stage().unwrap();
    apply().unwrap();
    rebind_pending(&world, "lockFormat", "norn-pack-lock/3");
    refuses(resume(), "does not match receipt format");
    assert_eq!(std::fs::read_to_string(&lock_path).unwrap(), lock_v2);
}

#[test]
fn multi_pack_staged_updates_and_conflict_continue_stay_independent() {
    let world = world();
    write(
        &world.upstream,
        "norn-packs.json",
        r#"{"format":"norn-packs-index/1","packs":{"hr":{"path":"packs/hr","kind":"source-v2"},"ops":{"path":"packs/ops","kind":"source-v2"}}}"#,
    );
    write(&world.upstream, "packs/ops/ops.ts", "ops-v1\n");
    commit_all(&world.upstream, "v1 hr and ops");
    world.added();
    let root = world.root();
    add_pack(&world, &root, "ops");

    world.remote("hr.ts", "one\ntwo\nthree\nfour\nfive\nsix\n");
    write(&world.upstream, "packs/ops/ops.ts", "ops-v2\n");
    commit_all(&world.upstream, "v2 hr and ops");

    super::stage_update(&root, &world.cache, "hr", None).unwrap();
    super::stage_update(&root, &world.cache, "ops", None).unwrap();
    super::apply_update(&root, "hr").unwrap();
    super::resume_update(&root, &world.cache, "hr", &[]).unwrap();
    super::apply_update(&root, "ops").unwrap();
    super::resume_update(&root, &world.cache, "ops", &[]).unwrap();
    assert_eq!(world.copy("hr.ts"), "one\ntwo\nthree\nfour\nfive\nsix\n");
    assert_eq!(
        std::fs::read_to_string(world.project.join("packs/ops/ops.ts")).unwrap(),
        "ops-v2\n"
    );

    world.remote("hr.ts", "one\ntwo\nthree\nfour\nfive\nsix\nseven\n");
    write(&world.upstream, "packs/ops/ops.ts", "ops-upstream\n");
    commit_all(&world.upstream, "v3 conflict in ops and clean update in hr");
    write(&world.project, "packs/ops/ops.ts", "ops-local\n");

    super::stage_update(&root, &world.cache, "ops", None).unwrap();
    super::apply_update(&root, "ops").unwrap();
    write(&world.project, "packs/ops/ops.ts", "ops-resolved\n");

    super::stage_update(&root, &world.cache, "hr", None).unwrap();
    super::apply_update(&root, "hr").unwrap();
    super::resume_update(&root, &world.cache, "hr", &[]).unwrap();

    super::resume_update(&root, &world.cache, "ops", &[]).unwrap();
    assert_eq!(
        std::fs::read_to_string(world.project.join("packs/ops/ops.ts")).unwrap(),
        "ops-resolved\n"
    );

    write(&world.upstream, "packs/ops/ops.ts", "ops-v4\n");
    commit_all(&world.upstream, "v4 ops");
    super::stage_update(&root, &world.cache, "ops", None).unwrap();
    let mut lock = read_lock(&root).unwrap();
    lock.get_mut("ops").unwrap().commit = "0".repeat(40);
    write_lock(&root, &lock).unwrap();
    let tampered_ops = super::apply_update(&root, "ops");
    assert!(
        tampered_ops.is_err(),
        "tampering with staged pack entry must block apply"
    );
    refuses(tampered_ops, "was staged against another lock state");
}

#[test]
fn legacy_pending_update_format_is_refused_with_guidance() {
    let world = world();
    world.added();
    world.remote("hr.ts", "one\ntwo\nthree\nfour\nfive\nsix\n");
    commit_all(&world.upstream, "source-v2 v2");
    let root = world.root();
    super::stage_update(&root, &world.cache, "hr", None).unwrap();

    let pending_path = world.project.join(".norn/pack-updates/hr/pending.json");
    let pending_text = std::fs::read_to_string(&pending_path).unwrap();
    std::fs::write(
        &pending_path,
        pending_text.replace("norn-pack-update/4", "norn-pack-update/3"),
    )
    .unwrap();
    let legacy_pending = super::apply_update(&root, "hr");
    assert!(
        legacy_pending.is_err(),
        "older pending update format must be refused with recovery guidance"
    );
    refuses(
        legacy_pending,
        "is not norn-pack-update/4; run `norn pack update hr` again",
    );
}
