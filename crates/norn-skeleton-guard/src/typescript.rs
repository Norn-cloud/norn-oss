use std::collections::BTreeSet;
use std::io::ErrorKind;
use std::path::Path;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

use serde::Deserialize;
use sha2::{Digest, Sha256};

use crate::workspace_files::Entry;
use crate::workspace_policy::read;
use crate::{Violation, violation};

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
pub(crate) const PROJECTS: [&str; 3] = [
    "tools/norn-ts/tsconfig.json",
    "packages/norn-sdk/tsconfig.json",
    "tsconfig.fixtures.json",
];
const LISTING: &str = "tsconfig.json";
const INSTALLS: [&str; 3] = [TOOLS, "tools/norn-ts", "packages/norn-sdk"];
const LINTED: [&str; 2] = ["tools/norn-ts/src/", "packages/norn-sdk/src/"];
const GENERATED: &str = "packages/norn-sdk/src/generated/";
const OXLINT_CONFIG: &str = "tools/lint/oxlint.json";
pub(crate) const TEST_POLICY: &str = "tools/norn-ts/test-policy.ts";
const EFFECT_PLUGIN_JS: &str = "tools/lint/plugins/effect.js";
const EFFECT_LIMITS: &str = "crates/norn-skeleton-guard/effect-exceptions.ts";
const AUTHORED_DATA: [&str; 6] = [
    "fixtures/",
    "tools/norn-ts/fixtures/",
    "tools/norn-ts/corpus/",
    "tools/lint/corpus/",
    "formal/spock/",
    "verification/kernel-v2/",
];
const BAN_RULES: &str = r#""typescript/no-explicit-any":"error","typescript/ban-ts-comment":["error",{"ts-ignore":true,"ts-nocheck":true,"ts-expect-error":true}]"#;
const WORKFLOWS: [&str; 2] = [".github/workflows/ci.yml", ".github/workflows/nightly.yml"];
const WARM_IMAGE: &str = "scripts/ci/bake-warm-image.sh";

fn typescript_file(path: &str) -> bool {
    Path::new(path)
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| matches!(ext, "ts" | "tsx" | "mts" | "cts" | "mjs"))
        && crate::typed_inputs::first_party(path)
        && !path
            .split('/')
            .any(|dir| matches!(dir, "invalid" | "reject"))
}

fn ban_config(effect: Option<&str>) -> String {
    effect.map_or_else(
        || format!(r#"{{"plugins":["typescript"],"categories":{{"correctness":"off"}},"rules":{{{BAN_RULES}}}}}"#),
        |plugin| format!(r#"{{"plugins":["typescript"],"categories":{{"correctness":"off"}},"jsPlugins":[{}],"rules":{{{BAN_RULES},"norn-effect/boundaries":"error"}}}}"#, serde_json::Value::from(plugin)),
    )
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
    fn project(&self, config: &str, effect: bool) -> Result<(Project, Vec<Violation>), String> {
        let tsrs = self.tool("tsrs");
        let shown = bun(self.root, "", &[&tsrs, "-p", config, "--showConfig"], &[])
            .map_err(|err| format!("tsrs --showConfig: {err}"))?;
        let listed = bun(
            self.root,
            "",
            &[&tsrs, "-p", config, "--listFilesOnly"],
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
        let configured = options
            .pointer("/compilerOptions/plugins")
            .and_then(serde_json::Value::as_array)
            .is_some_and(|plugins| {
                plugins.iter().any(|plugin| {
                    plugin.get("name").and_then(serde_json::Value::as_str)
                        == Some(tsrs_only::EFFECT_PLUGIN)
                })
            });
        if effect && !configured {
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
    let mut reported = false;
    let found: Vec<Violation> = text
        .lines()
        .filter_map(|line| {
            let (location, rest) = line.split_once("): ")?;
            let (path, position) = location.rsplit_once('(')?;
            let (severity, rest) = rest.split_once(' ')?;
            let (code, message) = rest.split_once(": ")?;
            if !code.starts_with("TS") {
                return None;
            }
            reported = true;
            let position = position.replace(',', ":");
            (severity == "error")
                .then(|| violation(GUARD, format!("{path}:{position}: {code} {message}")))
        })
        .collect();
    if !reported && !output.status.success() {
        return vec![violation(
            GUARD,
            format!("{prefix}: type check failed:\n    {}", tail(output)),
        )];
    }
    found
}

impl Run<'_> {
    fn typecheck(&self, config: &str, project: &Project) -> Result<Vec<Violation>, String> {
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
            config.to_owned(),
            "--noEmit".into(),
            "--pretty".into(),
            "false".into(),
        ];
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        let output = bun(self.root, "", &args, &[]).map_err(|err| format!("effect-tsgo: {err}"))?;
        let findings = diagnostics(&output, config);
        if findings.is_empty() {
            self.remember(&key);
        }
        Ok(findings)
    }
}

#[derive(Deserialize)]
struct Report {
    diagnostics: Vec<Diagnostic>,
    number_of_files: usize,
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
        all.extend_from_slice(&["--no-ignore", "--format", "json", "--"]);
        all.extend_from_slice(files);
        let env = if typed {
            vec![("OXLINT_TSGOLINT_PATH", self.tool("tsrs-lint"))]
        } else {
            Vec::new()
        };
        let output = bun(self.root, "", &all, &env).map_err(|err| format!("oxlint: {err}"))?;
        let failed = |why: String| {
            violation(
                GUARD,
                format!("{OXLINT_CONFIG}: oxlint {why}\n    {}", tail(&output)),
            )
        };
        Ok(match serde_json::from_slice::<Report>(&output.stdout) {
            Err(err) => Err(failed(format!("failed: {err}"))),
            Ok(report) if report.number_of_files != files.len() => Err(failed(format!(
                "linted {} of {} files",
                report.number_of_files,
                files.len()
            ))),
            Ok(report) => Ok(report.diagnostics),
        })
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
        let (data, authored): (Vec<&str>, Vec<&str>) = self
            .files
            .iter()
            .copied()
            .partition(|path| AUTHORED_DATA.iter().any(|dir| path.starts_with(dir)));
        let mut paths: BTreeSet<String> = closure.iter().cloned().collect();
        paths.extend(self.files.iter().map(|path| (*path).to_owned()));
        paths.extend([OXLINT_CONFIG, EFFECT_PLUGIN_JS, EFFECT_LIMITS].map(str::to_owned));
        let effect = format!("{}/{EFFECT_PLUGIN_JS}", self.root.display());
        let configs = [ban_config(None), ban_config(Some(&effect))];
        let key = hash(&[
            b"lint",
            configs.join("\n").as_bytes(),
            self.inputs(paths).as_bytes(),
        ]);
        if self.cached(&key) {
            return Ok(Vec::new());
        }
        let written = configs
            .iter()
            .zip(["ban", "effect"])
            .map(|(config, name)| {
                let path = format!(
                    "{}/{TOOLS}/node_modules/.norn-gate-{name}.json",
                    self.root.display()
                );
                crate::ci::cache::write_atomic(Path::new(&path), config.as_bytes());
                path
            })
            .collect::<Vec<_>>();
        let [ban, effect] = written.as_slice() else {
            return Err("typescript: lint configs".to_owned());
        };
        let full = [
            "--type-aware",
            "--config",
            OXLINT_CONFIG,
            "--report-unused-disable-directives-severity=error",
        ];
        let plain =
            |config: &str| ["--disable-nested-config", "--config", config].map(str::to_owned);
        let (ban, effect) = (plain(ban.as_str()), plain(effect.as_str()));
        let mut diagnostics = Vec::new();
        for result in [
            self.oxlint(&full, &typed, true)?,
            self.oxlint(&effect.each_ref().map(String::as_str), &authored, false)?,
            self.oxlint(&ban.each_ref().map(String::as_str), &data, false)?,
        ] {
            match result {
                Ok(found) => diagnostics.extend(found),
                Err(failure) => return Ok(vec![failure]),
            }
        }
        let findings: BTreeSet<String> = diagnostics.iter().map(finding).collect();
        if findings.is_empty() {
            self.remember(&key);
        }
        Ok(findings
            .into_iter()
            .map(|found| violation(GUARD, found))
            .collect())
    }
}

fn finding(diagnostic: &Diagnostic) -> String {
    let (line, column) = diagnostic
        .labels
        .first()
        .map_or((0, 0), |label| (label.span.line, label.span.column));
    format!(
        "{}:{line}:{column}: {} {}",
        diagnostic.filename, diagnostic.code, diagnostic.message
    )
}

impl Run<'_> {
    fn policy(&self) -> Result<Vec<Violation>, String> {
        let owned = self
            .files
            .iter()
            .filter(|path| {
                path.starts_with("tools/norn-ts/") || path.starts_with("packages/norn-sdk/")
            })
            .map(|path| (*path).to_owned());
        let key = hash(&[b"policy", self.inputs(owned).as_bytes()]);
        if self.cached(&key) {
            return Ok(Vec::new());
        }
        let output = bun(self.root, "", &[TEST_POLICY], &[])
            .map_err(|err| format!("{TEST_POLICY}: {err}"))?;
        if output.status.success() {
            self.remember(&key);
            return Ok(Vec::new());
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
        Ok(findings)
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
    for dir in INSTALLS {
        let manifest: serde_json::Value =
            serde_json::from_str(&read(&root.join(dir).join("package.json"))?)
                .map_err(|err| format!("{dir}/package.json: {err}"))?;
        let pinned = |name: &str| {
            ["dependencies", "devDependencies"]
                .into_iter()
                .find_map(|kind| {
                    manifest
                        .pointer(&format!("/{kind}/{}", name.replace('/', "~1")))
                        .and_then(serde_json::Value::as_str)
                })
        };
        let wanted: &[(&str, &str)] = if dir == TOOLS {
            &PINS
        } else {
            &[("tsrs", TSRS)]
        };
        for (name, version) in wanted {
            if pinned(name) != Some(version) {
                findings.push(violation(
                    GUARD,
                    format!("{dir}/package.json: {name} must be pinned to {version}"),
                ));
            }
        }
    }
    Ok(findings)
}

fn scope<'a>(root: &Path, entries: &'a [Entry]) -> BTreeSet<&'a str> {
    entries
        .iter()
        .map(|entry| entry.path.as_str())
        .filter(|path| typescript_file(path) && root.join(path).is_file())
        .collect()
}

fn coverage(files: &BTreeSet<&str>, covered: &BTreeSet<String>) -> Vec<Violation> {
    files
        .iter()
        .filter(|path| !covered.contains(**path))
        .map(|path| {
            violation(
                GUARD,
                format!("{path}: not listed by a strict tsconfig in {PROJECTS:?} or {LISTING}"),
            )
        })
        .collect()
}

impl Run<'_> {
    fn projects(&self) -> Result<Vec<(Project, Vec<Violation>)>, String> {
        std::thread::scope(|scope| {
            PROJECTS
                .map(|config| (config, true))
                .into_iter()
                .chain([(LISTING, false)])
                .map(|(config, effect)| scope.spawn(move || self.project(config, effect)))
                .collect::<Vec<_>>()
                .into_iter()
                .map(|task| {
                    task.join()
                        .map_err(|_panic| "tsrs project thread panicked".to_owned())?
                })
                .collect()
        })
    }

    fn checks(
        &self,
        projects: &[(Project, Vec<Violation>)],
        closure: &BTreeSet<String>,
    ) -> Result<Vec<Violation>, String> {
        std::thread::scope(|scope| {
            let mut tasks: Vec<_> = PROJECTS
                .iter()
                .zip(projects)
                .map(|(config, (project, _))| scope.spawn(move || self.typecheck(config, project)))
                .collect();
            tasks.push(scope.spawn(|| self.lint(closure)));
            tasks.push(scope.spawn(|| self.policy()));
            let mut out = Vec::new();
            for task in tasks {
                out.extend(
                    task.join()
                        .map_err(|_panic| "typescript thread panicked".to_owned())??,
                );
            }
            Ok(out)
        })
    }
}

pub(crate) fn check(
    root: &Path,
    cache: Option<&Path>,
    entries: &[Entry],
) -> Result<(Vec<Violation>, Option<&'static str>), String> {
    let mut findings = pins(root)?;
    let run = Run {
        root,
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
    let projects = run.projects()?;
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
    findings.extend(run.checks(&projects, &closure)?);
    Ok((findings, None))
}
