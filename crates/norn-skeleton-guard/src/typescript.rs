use std::collections::{BTreeMap, BTreeSet};
use std::io::ErrorKind;
use std::path::Path;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

use serde::Deserialize;
use sha2::{Digest, Sha256};

use crate::workspace_files::Entry;
use crate::workspace_policy::read;
use crate::{Violation, violation};

pub(crate) mod backlog;
mod shrink;
pub(crate) mod tsrs_only;

pub(crate) const GUARD: &str = "typescript";
pub(crate) const BUN: &str = "1.4.5";
const BUN_SHA256: &str = "94559b3b528995a49452f9f2404cec74f2efd7d06e0a000a8cd214b02c3666eb";
const TSRS: &str = "7.1.0-rc.3";
pub(crate) const PINS: [(&str, &str); 3] = [
    ("@effect/tsgo", "0.77.1"),
    ("oxlint", "1.97.0"),
    ("tsrs", TSRS),
];
const TOOLS: &str = "tools/lint";
pub(crate) const PROJECTS: [&str; 2] = ["tools/norn-ts", "packages/norn-sdk"];
const INSTALLS: [&str; 3] = [TOOLS, "tools/norn-ts", "packages/norn-sdk"];
const SCOPE: [&str; 4] = ["tools/norn-ts/", "tools/lint/", "packages/", "apps/"];
const LINTED: [&str; 2] = ["tools/norn-ts/src/", "packages/norn-sdk/src/"];
const GENERATED: &str = "packages/norn-sdk/src/generated/";
const OXLINT_CONFIG: &str = "tools/lint/oxlint.json";
pub(crate) const TEST_POLICY: &str = "tools/norn-ts/test-policy.ts";
const BANNED_RULES: [&str; 2] = ["typescript(no-explicit-any)", "typescript(ban-ts-comment)"];
const BAN_CONFIG: &str = r#"{"plugins":["typescript"],"categories":{"correctness":"off"},"rules":{"typescript/no-explicit-any":"error","typescript/ban-ts-comment":["error",{"ts-ignore":true,"ts-nocheck":true,"ts-expect-error":true}]}}"#;
const WORKFLOWS: [&str; 2] = [".github/workflows/ci.yml", ".github/workflows/nightly.yml"];
const WARM_IMAGE: &str = "scripts/ci/bake-warm-image.sh";

pub(crate) fn typescript_file(path: &str) -> bool {
    Path::new(path)
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| matches!(ext, "ts" | "tsx" | "mts" | "cts"))
        && !path.split('/').any(|dir| dir == "node_modules")
}

fn hash(parts: &[&[u8]]) -> String {
    let mut digest = Sha256::new();
    for part in parts {
        digest.update(Sha256::digest(part));
    }
    hex::encode(digest.finalize())
}

fn file_hash(root: &Path, path: &str) -> String {
    std::fs::read(root.join(path)).map_or_else(|_err| "absent".to_owned(), |bytes| hash(&[&bytes]))
}

#[expect(
    clippy::disallowed_methods,
    reason = "runs the pinned Bun toolchain for TypeScript checks"
)]
fn bun(root: &Path, dir: &str, args: &[&str], env: &[(&str, String)]) -> std::io::Result<Output> {
    static SINKS: AtomicUsize = AtomicUsize::new(0);
    let sink = std::env::temp_dir().join(format!(
        "norn-gate-bun-{}-{}",
        std::process::id(),
        SINKS.fetch_add(1, Ordering::Relaxed)
    ));
    let mut command = Command::new("bun");
    command
        .current_dir(root.join(dir))
        .args(args)
        .stdout(std::fs::File::create(&sink)?);
    for (key, value) in env {
        command.env(key, value);
    }
    let output = command.output();
    let stdout = std::fs::read(&sink);
    std::fs::remove_file(&sink)?;
    let mut output = output?;
    output.stdout = stdout?;
    Ok(output)
}

fn text(output: &Output) -> String {
    let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
    text.push_str(&String::from_utf8_lossy(&output.stderr));
    text
}

fn tail(output: &Output) -> String {
    let text = text(output);
    let lines: Vec<&str> = text
        .lines()
        .filter(|line| !line.trim().is_empty())
        .collect();
    lines
        .get(lines.len().saturating_sub(12)..)
        .unwrap_or_default()
        .join("\n    ")
}

struct Run<'a> {
    root: &'a Path,
    base: Option<&'a str>,
    cache: Option<&'a Path>,
    files: BTreeSet<&'a str>,
}

impl Run<'_> {
    fn marker(&self, key: &str) -> Option<std::path::PathBuf> {
        self.cache.map(|dir| dir.join("typescript").join(key))
    }

    fn cached(&self, key: &str) -> bool {
        self.marker(key).is_some_and(|path| path.is_file())
    }

    fn remember(&self, key: &str) {
        if let Some(path) = self.marker(key) {
            crate::ci::cache::write_atomic(&path, key.as_bytes());
        }
    }

    fn tool(&self, name: &str) -> String {
        format!("{}/{TOOLS}/node_modules/.bin/{name}", self.root.display())
    }

    fn install(&self, dir: &str) -> Result<Vec<Violation>, String> {
        let lock = format!("{dir}/bun.lock");
        let key = hash(&[
            BUN.as_bytes(),
            file_hash(self.root, &lock).as_bytes(),
            file_hash(self.root, &format!("{dir}/package.json")).as_bytes(),
        ]);
        let stamp = self.root.join(dir).join("node_modules/.norn-gate");
        if std::fs::read_to_string(&stamp).is_ok_and(|stored| stored == key) {
            return Ok(Vec::new());
        }
        let args = [
            "install",
            "--frozen-lockfile",
            "--ignore-scripts",
            "--backend",
            "copyfile",
        ];
        let output =
            bun(self.root, dir, &args, &[]).map_err(|err| format!("bun install: {err}"))?;
        if !output.status.success() {
            return Ok(vec![violation(
                GUARD,
                format!("{lock}: frozen install failed:\n    {}", tail(&output)),
            )]);
        }
        crate::ci::cache::write_atomic(&stamp, key.as_bytes());
        Ok(Vec::new())
    }

    fn installed(&self) -> Vec<Violation> {
        #[derive(Deserialize)]
        struct Manifest {
            version: String,
        }
        PINS.iter()
            .filter_map(|(name, version)| {
                let path = format!("{TOOLS}/node_modules/{name}/package.json");
                let found = read(&self.root.join(&path))
                    .ok()
                    .and_then(|text| serde_json::from_str::<Manifest>(&text).ok());
                (found.as_ref().map(|manifest| manifest.version.as_str()) != Some(*version)).then(
                    || violation(GUARD, format!("{path}: installed {name} must be {version}")),
                )
            })
            .collect()
    }
}

#[derive(Default)]
struct Project {
    closure: BTreeSet<String>,
    config: String,
    strict: bool,
}

impl Run<'_> {
    fn project(&self, dir: &str) -> Result<(Project, Vec<Violation>), String> {
        let tsrs = self.tool("tsrs");
        let config = format!("{dir}/tsconfig.json");
        let shown = bun(self.root, "", &[&tsrs, "-p", &config, "--showConfig"], &[])
            .map_err(|err| format!("tsrs --showConfig: {err}"))?;
        let listed = bun(
            self.root,
            "",
            &[&tsrs, "-p", &config, "--listFilesOnly"],
            &[],
        )
        .map_err(|err| format!("tsrs --listFilesOnly: {err}"))?;
        if !shown.status.success() || !listed.status.success() {
            let failed = if shown.status.success() {
                &listed
            } else {
                &shown
            };
            return Ok((
                Project::default(),
                vec![violation(
                    GUARD,
                    format!(
                        "{config}: tsrs could not load the project:\n    {}",
                        tail(failed)
                    ),
                )],
            ));
        }
        let config_text = String::from_utf8_lossy(&shown.stdout).into_owned();
        let options: serde_json::Value = serde_json::from_str(&config_text)
            .map_err(|err| format!("{config}: --showConfig: {err}"))?;
        let strict =
            options.pointer("/compilerOptions/strict") == Some(&serde_json::Value::Bool(true));
        let root = self
            .root
            .canonicalize()
            .unwrap_or_else(|_err| self.root.to_path_buf());
        let closure = String::from_utf8_lossy(&listed.stdout)
            .lines()
            .filter_map(|line| {
                let path = Path::new(line.trim());
                let relative = path
                    .strip_prefix(&root)
                    .or_else(|_err| path.strip_prefix(self.root))
                    .ok()?;
                let relative = relative.to_str()?.replace('\\', "/");
                (!relative.split('/').any(|dir| dir == "node_modules")).then_some(relative)
            })
            .collect();
        let mut findings = Vec::new();
        if !strict {
            findings.push(violation(
                GUARD,
                format!("{config}: compilerOptions.strict must be true"),
            ));
        }
        let effect = options
            .pointer("/compilerOptions/plugins")
            .and_then(serde_json::Value::as_array)
            .is_some_and(|plugins| {
                plugins.iter().any(|plugin| {
                    plugin.get("name").and_then(serde_json::Value::as_str)
                        == Some(tsrs_only::EFFECT_PLUGIN)
                })
            });
        if !effect {
            findings.push(violation(
                GUARD,
                format!("{config}: configure Effect diagnostics for effect-tsgo"),
            ));
        }
        Ok((
            Project {
                closure,
                config: config_text,
                strict,
            },
            findings,
        ))
    }

    fn inputs(&self, paths: impl IntoIterator<Item = String>) -> String {
        let mut digest = Sha256::new();
        for path in paths {
            digest.update(path.as_bytes());
            digest.update(file_hash(self.root, &path).as_bytes());
        }
        for dir in INSTALLS {
            digest.update(file_hash(self.root, &format!("{dir}/bun.lock")).as_bytes());
        }
        digest.update(BUN.as_bytes());
        for (name, version) in PINS {
            digest.update(name.as_bytes());
            digest.update(version.as_bytes());
        }
        hex::encode(digest.finalize())
    }
}

fn diagnostics(output: &Output, prefix: &str) -> Vec<Violation> {
    let text = text(output);
    let found: Vec<Violation> = text
        .lines()
        .filter_map(|line| {
            let (location, rest) = line.split_once("): error ")?;
            let (path, position) = location.rsplit_once('(')?;
            let (code, message) = rest.split_once(": ")?;
            let position = position.replace(',', ":");
            Some(violation(
                GUARD,
                format!("{path}:{position}: {code} {message}"),
            ))
        })
        .collect();
    if found.is_empty() && !output.status.success() {
        return vec![violation(
            GUARD,
            format!("{prefix}: type check failed:\n    {}", tail(output)),
        )];
    }
    found
}

impl Run<'_> {
    fn typecheck(&self, dir: &str, project: &Project) -> Result<Vec<Violation>, String> {
        let config = format!("{dir}/tsconfig.json");
        let key = hash(&[
            b"typecheck",
            config.as_bytes(),
            project.config.as_bytes(),
            self.inputs(project.closure.iter().cloned()).as_bytes(),
        ]);
        if self.cached(&key) {
            return Ok(Vec::new());
        }
        let tsrs = format!("tsrs@{TSRS}");
        let args = [
            self.tool("effect-tsgo"),
            tsrs,
            "-p".into(),
            config.clone(),
            "--noEmit".into(),
            "--pretty".into(),
            "false".into(),
        ];
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        let output = bun(self.root, "", &args, &[]).map_err(|err| format!("effect-tsgo: {err}"))?;
        let findings = diagnostics(&output, &config);
        if findings.is_empty() {
            self.remember(&key);
        }
        Ok(findings)
    }
}

#[derive(Deserialize)]
struct Report {
    diagnostics: Vec<Diagnostic>,
}

#[derive(Deserialize)]
struct Diagnostic {
    message: String,
    #[serde(default)]
    code: String,
    filename: String,
    #[serde(default)]
    labels: Vec<Label>,
}

#[derive(Deserialize)]
struct Label {
    span: Span,
}

#[derive(Deserialize)]
struct Span {
    line: usize,
    column: usize,
}

impl Run<'_> {
    fn oxlint(
        &self,
        args: &[&str],
        files: &[&str],
        typed: bool,
    ) -> Result<Result<Vec<Diagnostic>, Violation>, String> {
        if files.is_empty() {
            return Ok(Ok(Vec::new()));
        }
        let oxlint = self.tool("oxlint");
        let mut all = vec![oxlint.as_str()];
        all.extend_from_slice(args);
        all.extend_from_slice(&["--format", "json", "--"]);
        all.extend_from_slice(files);
        let env = if typed {
            vec![("OXLINT_TSGOLINT_PATH", self.tool("tsrs-lint"))]
        } else {
            Vec::new()
        };
        let output = bun(self.root, "", &all, &env).map_err(|err| format!("oxlint: {err}"))?;
        Ok(serde_json::from_slice::<Report>(&output.stdout)
            .map(|report| report.diagnostics)
            .map_err(|err| {
                violation(
                    GUARD,
                    format!(
                        "{OXLINT_CONFIG}: oxlint failed: {err}\n    {}",
                        tail(&output)
                    ),
                )
            }))
    }

    fn lint(&self, closure: &BTreeSet<String>) -> Result<Vec<Violation>, String> {
        let typed: Vec<&str> = self
            .files
            .iter()
            .copied()
            .filter(|path| {
                LINTED.iter().any(|dir| path.starts_with(dir)) && !path.starts_with(GENERATED)
            })
            .collect();
        let rest: Vec<&str> = self
            .files
            .iter()
            .copied()
            .filter(|path| !typed.contains(path))
            .collect();
        let mut paths: BTreeSet<String> = closure.iter().cloned().collect();
        paths.extend(self.files.iter().map(|path| (*path).to_owned()));
        paths.insert(OXLINT_CONFIG.to_owned());
        paths.insert("crates/norn-skeleton-guard/src/typescript/backlog.rs".to_owned());
        let key = hash(&[
            b"lint",
            BAN_CONFIG.as_bytes(),
            self.inputs(paths).as_bytes(),
        ]);
        if self.cached(&key) {
            return Ok(Vec::new());
        }
        let ban = format!(
            "{}/{TOOLS}/node_modules/.norn-gate-ban.json",
            self.root.display()
        );
        crate::ci::cache::write_atomic(Path::new(&ban), BAN_CONFIG.as_bytes());
        let full = [
            "--type-aware",
            "--config",
            OXLINT_CONFIG,
            "--report-unused-disable-directives-severity=error",
        ];
        let mut diagnostics = Vec::new();
        for result in [
            self.oxlint(&full, &typed, true)?,
            self.oxlint(&["--config", &ban], &rest, false)?,
        ] {
            match result {
                Ok(found) => diagnostics.extend(found),
                Err(failure) => return Ok(vec![failure]),
            }
        }
        let findings = banned(diagnostics);
        if findings.is_empty() {
            self.remember(&key);
        }
        Ok(findings)
    }
}

fn banned(diagnostics: Vec<Diagnostic>) -> Vec<Violation> {
    let mut findings = Vec::new();
    let mut counts: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for diagnostic in diagnostics {
        let (line, column) = diagnostic
            .labels
            .first()
            .map_or((0, 0), |label| (label.span.line, label.span.column));
        let at = format!(
            "{}:{line}:{column}: {} {}",
            diagnostic.filename, diagnostic.code, diagnostic.message
        );
        if BANNED_RULES.contains(&diagnostic.code.as_str()) {
            counts.entry(diagnostic.filename).or_default().push(at);
        } else {
            findings.push(violation(GUARD, at));
        }
    }
    let allowed: BTreeMap<&str, usize> = backlog::BANNED.iter().copied().collect();
    for (path, hits) in &counts {
        let limit = allowed.get(path.as_str()).copied().unwrap_or(0);
        if hits.len() > limit && limit == 0 {
            findings.extend(hits.iter().map(|hit| {
                violation(
                    GUARD,
                    format!("{hit}: any and TypeScript suppression comments are banned"),
                )
            }));
        } else if hits.len() > limit {
            findings.push(violation(
                GUARD,
                format!(
                    "{path}: {} uses of any or suppression comments, at most {limit}",
                    hits.len()
                ),
            ));
        }
    }
    for (path, limit) in allowed {
        let found = counts.get(path).map_or(0, Vec::len);
        if found < limit {
            findings.push(violation(
                GUARD,
                format!("{path}: lower its allowance in typescript/backlog.rs to {found}"),
            ));
        }
    }
    findings
}

impl Run<'_> {
    fn policy(&self) -> Result<(Vec<Violation>, Option<&'static str>), String> {
        let Some(base) = self.base else {
            return Ok((Vec::new(), Some("Git comparison base")));
        };
        let sha = crate::baseline_shrink::git(
            self.root,
            &[
                "rev-parse",
                "--verify",
                "--end-of-options",
                &format!("{base}^{{commit}}"),
            ],
        )?;
        let sha = sha.trim();
        let owned = self
            .files
            .iter()
            .filter(|path| {
                path.starts_with("tools/norn-ts/") || path.starts_with("packages/norn-sdk/")
            })
            .map(|path| (*path).to_owned());
        let key = hash(&[b"policy", sha.as_bytes(), self.inputs(owned).as_bytes()]);
        if self.cached(&key) {
            return Ok((Vec::new(), None));
        }
        let output = bun(
            self.root,
            "",
            &[TEST_POLICY, sha],
            &[("NORN_CI_BASE", sha.to_owned())],
        )
        .map_err(|err| format!("{TEST_POLICY}: {err}"))?;
        if output.status.success() {
            self.remember(&key);
            return Ok((Vec::new(), None));
        }
        let text = text(&output);
        let mut findings: Vec<Violation> = text
            .lines()
            .map(str::trim)
            .filter(|line| {
                (line.starts_with("tools/norn-ts/") || line.starts_with("packages/norn-sdk/"))
                    && line.contains(": ")
            })
            .map(|line| violation(GUARD, line.to_owned()))
            .collect();
        if findings.is_empty() {
            findings.push(violation(
                GUARD,
                format!("{TEST_POLICY}: test policy failed:\n    {}", tail(&output)),
            ));
        }
        Ok((findings, None))
    }
}

fn ci() -> bool {
    ["CI", "GITHUB_ACTIONS"]
        .into_iter()
        .any(|name| std::env::var(name).is_ok_and(|value| value == "true" || value == "1"))
}

fn bun_versions(yaml: &yaml_rust2::Yaml, found: &mut Vec<String>) {
    match yaml {
        yaml_rust2::Yaml::Hash(hash) => {
            for (key, value) in hash {
                if key.as_str() == Some("bun-version") {
                    found.push(
                        value
                            .as_str()
                            .map_or_else(|| format!("{value:?}"), str::to_owned),
                    );
                }
                bun_versions(value, found);
            }
        }
        yaml_rust2::Yaml::Array(items) => items.iter().for_each(|item| bun_versions(item, found)),
        yaml_rust2::Yaml::Real(_)
        | yaml_rust2::Yaml::Integer(_)
        | yaml_rust2::Yaml::String(_)
        | yaml_rust2::Yaml::Boolean(_)
        | yaml_rust2::Yaml::Alias(_)
        | yaml_rust2::Yaml::Null
        | yaml_rust2::Yaml::BadValue => {}
    }
}

fn pins(root: &Path) -> Result<Vec<Violation>, String> {
    let mut findings = Vec::new();
    for workflow in WORKFLOWS {
        let docs = yaml_rust2::YamlLoader::load_from_str(&read(&root.join(workflow))?)
            .map_err(|err| format!("{workflow}: {err}"))?;
        let mut found = Vec::new();
        for doc in &docs {
            bun_versions(doc, &mut found);
        }
        for version in found.into_iter().filter(|version| version != BUN) {
            findings.push(violation(
                GUARD,
                format!("{workflow}: bun-version {version} must be {BUN}"),
            ));
        }
    }
    let image = read(&root.join(WARM_IMAGE))?;
    if !image.contains(&format!("bun-v{BUN}/bun-linux-x64.zip")) || !image.contains(BUN_SHA256) {
        findings.push(violation(
            GUARD,
            format!("{WARM_IMAGE}: fetch bun {BUN} with sha256 {BUN_SHA256}"),
        ));
    }
    let manifest: serde_json::Value =
        serde_json::from_str(&read(&root.join(TOOLS).join("package.json"))?)
            .map_err(|err| format!("{TOOLS}/package.json: {err}"))?;
    for (name, version) in PINS {
        if manifest
            .pointer(&format!("/devDependencies/{}", name.replace('/', "~1")))
            .and_then(serde_json::Value::as_str)
            != Some(version)
        {
            findings.push(violation(
                GUARD,
                format!("{TOOLS}/package.json: devDependencies.{name} must be {version}"),
            ));
        }
    }
    Ok(findings)
}

fn scope<'a>(root: &Path, entries: &'a [Entry]) -> BTreeSet<&'a str> {
    entries
        .iter()
        .map(|entry| entry.path.as_str())
        .filter(|path| {
            typescript_file(path)
                && SCOPE.iter().any(|dir| path.starts_with(dir))
                && !backlog::DATA.iter().any(|dir| path.starts_with(dir))
                && root.join(path).is_file()
        })
        .collect()
}

fn coverage(files: &BTreeSet<&str>, covered: &BTreeSet<String>) -> Vec<Violation> {
    let mut findings: Vec<Violation> = files
        .iter()
        .filter(|path| !covered.contains(**path) && !backlog::UNCOVERED.contains(path))
        .map(|path| {
            violation(
                GUARD,
                format!("{path}: not covered by a strict tsconfig in {PROJECTS:?}"),
            )
        })
        .collect();
    for path in backlog::UNCOVERED {
        if covered.contains(*path) || !files.contains(path) {
            findings.push(violation(
                GUARD,
                format!("{path}: remove it from UNCOVERED in typescript/backlog.rs"),
            ));
        }
    }
    findings
}

pub(crate) fn check(
    root: &Path,
    base: Option<&str>,
    cache: Option<&Path>,
    entries: &[Entry],
) -> Result<(Vec<Violation>, Option<&'static str>), String> {
    let mut findings = shrink::check(root, base)?;
    findings.extend(pins(root)?);
    let run = Run {
        root,
        base,
        cache,
        files: scope(root, entries),
    };
    match bun(root, "", &["--version"], &[]) {
        Err(err) if err.kind() == ErrorKind::NotFound && !ci() => {
            return Ok((findings, Some("bun not installed")));
        }
        Err(err) => return Err(format!("bun --version: {err}")),
        Ok(output) if String::from_utf8_lossy(&output.stdout).trim() != BUN => {
            findings.push(violation(
                GUARD,
                format!("{WARM_IMAGE}: bun --version must be {BUN}"),
            ));
            return Ok((findings, None));
        }
        Ok(_) => {}
    }
    let installs: Vec<Violation> = INSTALLS
        .iter()
        .map(|dir| run.install(dir))
        .collect::<Result<Vec<_>, _>>()?
        .into_iter()
        .flatten()
        .collect();
    if !installs.is_empty() {
        findings.extend(installs);
        return Ok((findings, None));
    }
    findings.extend(run.installed());
    let projects = std::thread::scope(|scope| {
        let run = &run;
        PROJECTS
            .map(|dir| scope.spawn(move || run.project(dir)))
            .into_iter()
            .map(|task| {
                task.join()
                    .map_err(|_panic| "tsrs project thread panicked".to_owned())?
            })
            .collect::<Result<Vec<_>, String>>()
    })?;
    let mut covered = BTreeSet::new();
    let mut closure = BTreeSet::new();
    for (project, problems) in &projects {
        findings.extend(problems.iter().cloned());
        if project.strict {
            covered.extend(project.closure.iter().cloned());
        }
        closure.extend(project.closure.iter().cloned());
    }
    findings.extend(coverage(&run.files, &covered));
    let (checked, skipped) = std::thread::scope(|scope| {
        let typed: Vec<_> = PROJECTS
            .iter()
            .zip(&projects)
            .map(|(dir, (project, _))| scope.spawn(|| run.typecheck(dir, project)))
            .collect();
        let lint = scope.spawn(|| run.lint(&closure));
        let policy = scope.spawn(|| run.policy());
        let mut out = Vec::new();
        for task in typed.into_iter().chain([lint]) {
            out.extend(
                task.join()
                    .map_err(|_panic| "typescript thread panicked".to_owned())??,
            );
        }
        let (found, skipped) = policy
            .join()
            .map_err(|_panic| "test policy thread panicked".to_owned())??;
        out.extend(found);
        Ok::<_, String>((out, skipped))
    })?;
    findings.extend(checked);
    Ok((findings, skipped))
}
