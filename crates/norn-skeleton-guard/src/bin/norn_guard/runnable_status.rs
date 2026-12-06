//! Verifies the exact release tests named by the runnable status matrix.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use regex::Regex;
use serde_json::Value;
use wait_timeout::ChildExt;

const STATUS: &str = "docs/authoring/runnable/status.md";
const EXACT_COMMAND: &str =
    r"^cargo test --locked -p ([a-z0-9-]+) (?:--lib|--test ([a-z0-9_]+)) ([a-z_:]+) -- --exact$";
const TIMEOUT: Duration = Duration::from_secs(600);

#[derive(Default)]
pub(super) struct Args {
    pub(super) root: Option<PathBuf>,
    pub(super) junit: Option<PathBuf>,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Row<'a> {
    package: &'a str,
    target: Option<&'a str>,
    test: &'a str,
}

impl Row<'_> {
    fn binary(self) -> String {
        self.target.map_or_else(
            || self.package.to_owned(),
            |target| format!("{}::{target}", self.package),
        )
    }
}

fn rows<'a>(status: &Path, text: &'a str) -> Result<Vec<Row<'a>>, String> {
    let candidate = Regex::new(r"`(cargo\s+test\b[^`]+)`").map_err(|err| err.to_string())?;
    let exact = Regex::new(EXACT_COMMAND).map_err(|err| err.to_string())?;
    let mut rows = Vec::new();
    for command in candidate
        .captures_iter(text)
        .filter_map(|capture| capture.get(1))
    {
        let text = command.as_str();
        let fields = exact
            .captures(text)
            .ok_or_else(|| format!("{}: unsupported command {text:?}", status.display()))?;
        if let (Some(package), Some(test)) = (fields.get(1), fields.get(3)) {
            rows.push(Row {
                package: package.as_str(),
                target: fields.get(2).map(|target| target.as_str()),
                test: test.as_str(),
            });
        }
    }
    let distinct = rows.iter().collect::<BTreeSet<_>>().len();
    if rows.len() != 8 || distinct != rows.len() {
        return Err(format!(
            "{}: expected eight distinct release tests, found {distinct}",
            status.display()
        ));
    }
    Ok(rows)
}

fn tag(node: roxmltree::Node<'_, '_>, name: &str) -> bool {
    node.has_tag_name(name) && node.tag_name().namespace().is_none()
}

fn verify_junit(path: &Path, rows: &[Row<'_>]) -> Result<(), String> {
    let xml = std::fs::read_to_string(path).map_err(|err| format!("{}: {err}", path.display()))?;
    let report =
        roxmltree::Document::parse(&xml).map_err(|err| format!("{}: {err}", path.display()))?;
    let root = report.root_element();
    if !tag(root, "testsuites") {
        return Err(format!(
            "{}: expected a nextest testsuites report",
            path.display()
        ));
    }
    for &row in rows {
        let binary = row.binary();
        let test = row.test;
        let cases: Vec<_> = root
            .children()
            .filter(|suite| tag(*suite, "testsuite") && suite.attribute("name") == Some(&binary))
            .flat_map(|suite| suite.children())
            .filter(|case| tag(*case, "testcase") && case.attribute("name") == Some(test))
            .collect();
        let [case] = cases.as_slice() else {
            return Err(format!(
                "{}: {binary} {test}: expected one test case, found {}",
                path.display(),
                cases.len()
            ));
        };
        for outcome in ["failure", "error", "skipped"] {
            if case.children().any(|node| tag(node, outcome)) {
                return Err(format!("{}: {binary} {test}: {outcome}", path.display()));
            }
        }
    }
    Ok(())
}

fn output(command: &mut Command, merge_stderr: bool) -> Result<(bool, String), String> {
    let (mut reader, writer) = io::pipe().map_err(|err| err.to_string())?;
    if merge_stderr {
        command.stderr(Stdio::from(
            writer.try_clone().map_err(|err| err.to_string())?,
        ));
    }
    let mut child = command
        .stdout(Stdio::from(writer))
        .spawn()
        .map_err(|err| err.to_string())?;
    command.stdout(Stdio::null()).stderr(Stdio::inherit());
    std::thread::scope(|scope| {
        let drain = scope.spawn(|| {
            let mut text = String::new();
            reader.read_to_string(&mut text).map(|_| text)
        });
        let result = child.wait_timeout(TIMEOUT);
        let status = match result {
            Ok(Some(status)) => Ok(status),
            Ok(None) => {
                drop(child.kill());
                drop(child.wait());
                Err(format!(
                    "{command:?}: timed out after {} seconds",
                    TIMEOUT.as_secs()
                ))
            }
            Err(err) => {
                drop(child.kill());
                drop(child.wait());
                Err(err.to_string())
            }
        };
        let text = drain
            .join()
            .map_err(|_panic| "output reader panicked")?
            .map_err(|err| err.to_string())?;
        Ok((status?.success(), text))
    })
}

#[expect(
    clippy::disallowed_methods,
    reason = "compiles the documented workspace test targets"
)]
fn build(
    root: &Path,
    package: &str,
    tests: &[Row<'_>],
) -> Result<BTreeMap<Option<String>, Vec<String>>, String> {
    let manifest = root.join("crates").join(package).join("Cargo.toml");
    let mut cargo = Command::new("cargo");
    cargo.current_dir(root).args([
        "test",
        "--locked",
        "--no-run",
        "--message-format=json",
        "-p",
        package,
    ]);
    let mut targets = BTreeSet::new();
    for row in tests.iter().filter(|row| targets.insert(row.target)) {
        if let Some(target) = row.target {
            cargo.args(["--test", target]);
        } else {
            cargo.arg("--lib");
        }
    }
    let (ok, text) = output(&mut cargo, false)?;
    if !ok {
        return Err(text);
    }
    let mut binaries = BTreeMap::<Option<String>, Vec<String>>::new();
    for line in text.lines() {
        let event: Value = serde_json::from_str(line).map_err(|err| err.to_string())?;
        if event.get("reason").and_then(Value::as_str) != Some("compiler-artifact")
            || event
                .get("profile")
                .and_then(|profile| profile.get("test"))
                .and_then(Value::as_bool)
                != Some(true)
        {
            continue;
        }
        let Some(executable) = event.get("executable").and_then(Value::as_str) else {
            continue;
        };
        let Some(path) = event.get("manifest_path").and_then(Value::as_str) else {
            continue;
        };
        if !Path::new(path)
            .canonicalize()
            .is_ok_and(|path| path == manifest)
        {
            continue;
        }
        let Some(target) = event.get("target") else {
            continue;
        };
        let Some(kinds) = target.get("kind").and_then(Value::as_array) else {
            continue;
        };
        if kinds.iter().any(|kind| kind == "test") {
            if let Some(name) = target.get("name").and_then(Value::as_str) {
                binaries
                    .entry(Some(name.to_owned()))
                    .or_default()
                    .push(executable.to_owned());
            }
        } else if kinds.iter().any(|kind| kind == "lib") {
            binaries
                .entry(None)
                .or_default()
                .push(executable.to_owned());
        }
    }
    Ok(binaries)
}

#[expect(clippy::disallowed_methods, reason = "runs a documented test binary")]
fn run_test(root: &Path, row: Row<'_>, executable: &str) -> Result<(), String> {
    let mut test = Command::new(executable);
    test.current_dir(root.join("crates").join(row.package))
        .args([row.test, "--exact"]);
    let (ok, output) = output(&mut test, true)?;
    if !ok
        || !output
            .lines()
            .any(|line| line.starts_with("test result: ok. 1 passed; 0 failed; 0 ignored;"))
    {
        return Err(format!(
            "{} {}: expected one passing test\n{output}",
            row.package, row.test
        ));
    }
    Ok(())
}

fn build_and_run(root: &Path, rows: &[Row<'_>]) -> Result<(), String> {
    let mut seen = BTreeSet::new();
    for package in rows
        .iter()
        .map(|row| row.package)
        .filter(|pkg| seen.insert(*pkg))
    {
        let tests: Vec<_> = rows
            .iter()
            .copied()
            .filter(|row| row.package == package)
            .collect();
        let binaries = build(root, package, &tests)?;
        for row in tests {
            let cases = binaries
                .get(&row.target.map(str::to_owned))
                .map_or(&[][..], Vec::as_slice);
            let [binary] = cases else {
                return Err(format!(
                    "{package} {}: expected one test executable, found {}",
                    row.target.unwrap_or("--lib"),
                    cases.len()
                ));
            };
            run_test(root, row, binary)?;
        }
    }
    Ok(())
}

fn verify(root: &Path, junit: Option<&Path>) -> Result<(), String> {
    let status = root.join(STATUS);
    let text =
        std::fs::read_to_string(&status).map_err(|err| format!("{}: {err}", status.display()))?;
    let rows = rows(&status, &text)?;
    if let Some(path) = junit {
        verify_junit(path, &rows)
    } else {
        build_and_run(root, &rows)
    }
}

pub(super) fn run(args: &Args) -> Result<bool, String> {
    let cwd = std::env::current_dir().map_err(|err| err.to_string())?;
    let (root, _) = super::workspace_paths(args.root.as_deref(), &cwd)?;
    let junit = args
        .junit
        .clone()
        .or_else(|| std::env::var_os("NORN_NEXTEST_JUNIT").map(PathBuf::from));
    if let Err(err) = verify(&root, junit.as_deref()) {
        writeln!(io::stderr().lock(), "{err}").map_err(|err| err.to_string())?;
        return Ok(false);
    }
    Ok(true)
}
