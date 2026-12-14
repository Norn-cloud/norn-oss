mod constitution;
mod solver;

use serde::Deserialize;
use serde_json::{Value, json, value::RawValue};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeSet,
    env, fs,
    io::Write,
    path::Path,
    process::{Command, Stdio},
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
const LABELS: [&str; 3] = ["original", "mutant", "restored"];
const PROFILE: &str = "verification/profiles/constitution-one-create.json";

fn require(ok: bool, reason: &'static str) -> Result<()> {
    if ok { Ok(()) } else { Err(reason.into()) }
}

fn digest(path: &Path) -> Result<String> {
    let mut sha = Sha256::new();
    std::io::copy(&mut fs::File::open(path)?, &mut sha)?;
    Ok(format!("{:x}", sha.finalize()))
}

fn field<'a>(obj: &'a Value, key: &str) -> Result<&'a str> {
    obj[key]
        .as_str()
        .ok_or_else(|| format!("missing string {key}").into())
}

fn hash<'a>(obj: &'a Value, key: &str) -> Result<&'a str> {
    let s = field(obj, key)?;
    require(
        s.len() == 64 && s.bytes().all(|c| matches!(c,b'0'..=b'9'|b'a'..=b'f')),
        "invalid digest",
    )?;
    Ok(s)
}

fn compact(raw: &RawValue) -> String {
    let mut quoted = false;
    let mut escaped = false;
    raw.get()
        .chars()
        .filter(|&ch| {
            if escaped {
                escaped = false
            } else if ch == '"' {
                quoted = !quoted
            } else if quoted && ch == '\\' {
                escaped = true
            }
            quoted || !ch.is_ascii_whitespace()
        })
        .collect()
}

fn inputs() -> Result<[String; 3]> {
    inputs_at(Path::new("."))
}
fn inputs_at(root: &Path) -> Result<[String; 3]> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Corpus<'a> {
        #[serde(borrow)]
        with_loss: &'a RawValue,
        #[serde(borrow)]
        without_loss: &'a RawValue,
    }
    let bytes = fs::read(root.join("crates/norn-cell/tests/fixtures/constitution.json"))?;
    let corpus: Corpus = serde_json::from_slice(&bytes)?;
    let mut base = Vec::new();
    for path in [
        "registry/core/artifacts/core.units.json",
        "registry/packs/rea/artifacts/core.Process.interface.json",
        "registry/packs/rea/artifacts/core.Conversion.interface.json",
    ] {
        base.push(compact(serde_json::from_slice(&fs::read(
            root.join(path),
        )?)?));
    }
    Ok([
        compact(corpus.with_loss),
        compact(corpus.without_loss),
        format!("[{}]", base.join(",")),
    ])
}

fn pins(tools: &Path, trusted: &str) -> Result<Value> {
    let runner = digest(&env::current_exe()?)?;
    require(
        runner == trusted,
        "runner differs from the independently approved executable",
    )?;
    let mut pins = json!({"norn-proof-runner/1":runner});
    for (name, path) in [
        ("quint/0.35.0/quint", "bin/quint"),
        (
            "lean/4.35.0/lean",
            "elan/toolchains/leanprover--lean4---v4.35.0/bin/lean",
        ),
    ] {
        pins[name] = digest(&tools.join(path))?.into();
    }
    for label in ["original", "mutant"] {
        let doc: Value = serde_json::from_slice(&fs::read(format!(
            "fixtures/demo/guarantees/constitution.{label}.guarantees.json"
        ))?)?;
        let bounds: Value = serde_json::from_str(field(&doc, "boundsJson")?)?;
        let recorded = &bounds["toolchain"]["toolchain"];
        for key in ["quint/0.35.0/quint", "lean/4.35.0/lean"] {
            require(recorded[key] == pins[key], "solver pin mismatch")?;
        }
    }
    Ok(pins)
}

enum Process<'a> {
    Driver(&'a Path),
    SolverTimeout(&'a Path),
}

impl Process<'_> {
    fn command(self) -> Command {
        let path = match self {
            Self::Driver(path) | Self::SolverTimeout(path) => path,
        };
        #[expect(
            clippy::disallowed_methods,
            reason = "CLI process boundary for the pinned proof driver and supervised solver"
        )]
        Command::new(path)
    }
}

struct Run<'a> {
    driver: &'a Path,
    tools: &'a Path,
    work: &'a Path,
    implementation: Value,
}

impl Run<'_> {
    fn call(&self, mode: &str, results: &Value) -> Result<Value> {
        require(
            digest(self.driver)? == self.implementation["driver"],
            "driver changed",
        )?;
        let mut child = Process::Driver(self.driver)
            .command()
            .arg(mode)
            .args(
                ["original", "mutant", "base"]
                    .map(|name| self.work.with_file_name(format!("{name}.json"))),
            )
            .arg(PROFILE)
            .arg(self.work)
            .arg(self.tools)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        let control = json!({"toolchain":self.implementation["toolchain"],"results":results});
        child
            .stdin
            .take()
            .ok_or("stdin")?
            .write_all(&serde_json::to_vec(&control)?)?;
        let out = child.wait_with_output()?;
        require(out.status.success(), "proof driver failed")?;
        fs::write(
            self.work.with_file_name(format!("{mode}.json")),
            &out.stdout,
        )?;
        Ok(serde_json::from_slice(&out.stdout)?)
    }

    fn solve(&self, plan: &Value) -> Result<Value> {
        let mut expected = BTreeSet::new();
        for label in LABELS {
            for index in [0, 1, 3] {
                expected.insert(format!("{label}-{index}"));
            }
        }
        let mut results = json!({});
        for job in plan["jobs"].as_array().ok_or("missing jobs")? {
            let key = field(job, "key")?;
            require(expected.remove(key), "unexpected or repeated job")?;
            let model = self.work.join(format!("{key}.qnt"));
            let report = self.work.join(format!("{key}.json"));
            require(
                model == Path::new(field(job, "model")?)
                    && report == Path::new(field(job, "result")?)
                    && !report.try_exists()?,
                "unexpected job paths",
            )?;
            let sha = hash(job, "modelSha")?;
            require(
                fs::symlink_metadata(&model)?.is_file()
                    && fs::metadata(&model)?.len() > 0
                    && digest(&model)? == sha,
                "invalid model",
            )?;
            let result = solver::execute(job, self.tools)?;
            require(
                result == digest(&report)? && digest(&model)? == sha,
                "solver output or model changed",
            )?;
            constitution::check(job, &serde_json::from_slice(&fs::read(&report)?)?)?;
            results[key] =
                json!({"challenge":hash(job,"challenge")?,"modelSha":sha,"resultSha":result});
        }
        require(expected.is_empty(), "missing proof jobs")?;
        for i in [0, 1, 3] {
            require(
                results[format!("original-{i}")]["modelSha"]
                    == results[format!("restored-{i}")]["modelSha"],
                "restored model mismatch",
            )?;
        }
        Ok(results)
    }
}

fn check_report(report: &Value) -> Result<()> {
    require(
        report["acceptancePassed"] == true && report["staleRejected"] == true,
        "acceptance or stale control failed",
    )?;
    let cases = report["cases"].as_array().ok_or("missing cases")?;
    require(cases.len() == 3, "expected three cases")?;
    for (case, label) in cases.iter().zip(LABELS) {
        hash(case, "challenge")?;
        require(
            case["case"] == label
                && case["acceptancePassed"] == true
                && case["total"] == 10
                && case["eligible"] == 3
                && case["discharged"] == if label == "mutant" { 2 } else { 3 },
            "incorrect verdict counts",
        )?;
    }
    require(
        cases[0]["challenge"] == cases[2]["challenge"]
            && cases[0]["challenge"] != cases[1]["challenge"],
        "challenge mismatch",
    )
}

fn candidates(run: &Run, report: &Value) -> Result<()> {
    check_report(report)?;
    let names = fs::read_dir(run.work)?
        .map(|e| e.map(|f| f.file_name().to_string_lossy().into_owned()))
        .collect::<std::io::Result<Vec<_>>>()?;
    for (suffix, count) in [(".qnt", 9), (".guarantees.json", 3)] {
        require(
            names.iter().filter(|n| n.ends_with(suffix)).count() == count,
            "unexpected proof outputs",
        )?;
    }
    let mut docs = Vec::new();
    for (index, label) in LABELS.iter().enumerate() {
        let text = fs::read_to_string(run.work.join(format!("{label}-law-0.guarantees.json")))?;
        require(
            !["/home/", "/usr/bin/", "/tmp/", "agent-scratch"]
                .iter()
                .any(|marker| text.contains(marker)),
            "host path in evidence",
        )?;
        let doc: Value = serde_json::from_str(&text)?;
        let case = &report["cases"][index];
        let bounds: Value = serde_json::from_str(field(&doc, "boundsJson")?)?;
        require(
            bounds["toolchain"] == run.implementation
                && doc["challengeSha256"] == case["challenge"]
                && ["total", "eligible", "discharged"]
                    .iter()
                    .all(|&k| doc[k] == case[k]),
            "document does not match report",
        )?;
        if *label == "mutant" {
            let mut violations = doc["goals"]
                .as_array()
                .ok_or("missing goals")?
                .iter()
                .filter(|g| {
                    g["goalKind"] == "preservation" && g["verdict"] == json!({"kind":"refuted"})
                });
            let states = violations.next().ok_or("missing refutation")?["scenario"]["states"]
                .as_array()
                .ok_or("missing witness")?;
            require(
                violations.next().is_none()
                    && states.len() == 2
                    && states[0]["exists"] == false
                    && states[1]["exists"] == true
                    && states[1]["values"]
                        .as_object()
                        .is_some_and(|v| !v.is_empty()),
                "invalid preservation witness",
            )?;
            println!("{}", states[1]["values"]);
        }
        docs.push(text);
    }
    require(docs[0] == docs[2], "restored evidence differs")?;
    let dest = run.work.with_file_name("candidates");
    fs::create_dir(&dest)?;
    for (label, text) in ["original", "mutant"].into_iter().zip(docs) {
        fs::write(
            dest.join(format!("constitution.{label}.guarantees.json")),
            text,
        )?;
    }
    Ok(())
}

fn main() -> Result<()> {
    let args: Vec<_> = env::args().skip(1).collect();
    let [driver, tools, out, trusted] = args.as_slice() else {
        return Err("expected DRIVER TOOLS NEW_DIRECTORY APPROVED_RUNNER_SHA256".into());
    };
    let tools = fs::canonicalize(tools)?;
    let driver = fs::canonicalize(driver)?;
    let out = Path::new(out);
    let parent = fs::canonicalize(out.parent().ok_or("missing output parent")?)?;
    let repo = fs::canonicalize(".")?;
    require(
        !parent.starts_with(&repo) || parent.starts_with(repo.join("target")),
        "use a fresh directory outside tracked paths",
    )?;
    let out = parent.join(out.file_name().ok_or("missing output name")?);
    let work = out.join("work");
    let implementation = json!({"driver":digest(&driver)?,"toolchain":pins(&tools,trusted)?});
    let run = Run {
        driver: &driver,
        tools: &tools,
        work: &work,
        implementation,
    };
    fs::create_dir(&out)?;
    fs::create_dir(&work)?;
    let snapshot = inputs()?;
    let profile = digest(Path::new(PROFILE))?;
    let paths = ["original", "mutant", "base"].map(|s| out.join(format!("{s}.json")));
    for (path, text) in paths.iter().zip(&snapshot) {
        fs::write(path, text)?;
    }
    let plan = run.call("prepare", &json!({}))?;
    let results = run.solve(&plan)?;
    let report = run.call("bind", &results)?;
    require(
        inputs()? == snapshot
            && digest(Path::new(PROFILE))? == profile
            && pins(&tools, trusted)? == run.implementation["toolchain"]
            && digest(&driver)? == run.implementation["driver"],
        "inputs or toolchain changed",
    )?;
    for (path, text) in paths.iter().zip(&snapshot) {
        require(fs::read_to_string(path)? == *text, "input snapshot changed")?;
    }
    candidates(&run, &report)
}

#[cfg(test)]
fn assert_laws(label: &str, control: bool, mutated: bool) {
    assert!(control, "{label}: valid control rejected");
    assert!(!mutated, "{label}: invalid mutation accepted");
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn preserves_lexemes_and_tracked_inputs() -> Result<()> {
        let text = r#"{ "b": 1.00, "a": "keep  spaces \"q\" \\ \u0020", "c": [ -0, 1e0, 999999999999999999999 ] }"#;
        assert_eq!(
            compact(serde_json::from_str(text)?),
            r#"{"b":1.00,"a":"keep  spaces \"q\" \\ \u0020","c":[-0,1e0,999999999999999999999]}"#
        );
        let files = inputs_at(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../..")
                .as_path(),
        )?;
        fn assert_oracle(files: &[String; 3]) {
            for (text, expected) in files.iter().zip([
                "4b36c913f6a6596f4cf76b046398513acd605f0620e49d77f68ec897b565e8e5",
                "763aacca5ee8864fb038de651d957c9b9309f2cc25b45a12334a1e62c5e58677",
                "f6b4e48e9b4acf3d52fe2bbb4777547595ab1e54006efce5e5975ce32bedd09a",
            ]) {
                assert_eq!(format!("{:x}", Sha256::digest(text.as_bytes())), expected);
            }
        }
        assert_oracle(&files);
        Ok(())
    }

    #[test]
    fn rejects_every_changed_acceptance_field() -> Result<()> {
        let cases=LABELS.map(|label|json!({"case":label,"eligible":3,"total":10,"acceptancePassed":true,
        "discharged":if label=="mutant"{2}else{3},"challenge":(if label=="mutant"{"a"}else{"b"}).repeat(64)}));
        let report = json!({"acceptancePassed":true,"staleRejected":true,"cases":cases});
        check_report(&report)?;
        for flag in ["staleRejected", "acceptancePassed", "cases"] {
            let mut bad = report.clone();
            bad[flag] = Value::Null;
            assert_laws(
                flag,
                check_report(&report).is_ok(),
                check_report(&bad).is_ok(),
            );
        }
        for i in 0..3 {
            for key in [
                "case",
                "eligible",
                "total",
                "acceptancePassed",
                "discharged",
                "challenge",
            ] {
                let mut bad = report.clone();
                bad["cases"][i][key] = Value::Null;
                assert!(check_report(&bad).is_err());
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod evidence_controls {
    use super::*;
    struct Scratch(std::path::PathBuf);
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn only_a_complete_replay_can_emit_candidates() -> Result<()> {
        let dir = env::temp_dir().join(format!("norn-capture-{}", std::process::id()));
        fs::create_dir(&dir)?;
        let scratch = Scratch(dir);
        let work = scratch.0.join("work");
        fs::create_dir(&work)?;
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/demo/guarantees");
        let mut cases = Vec::new();
        let mut implementation = Value::Null;
        for label in LABELS {
            let source = if label == "restored" {
                "original"
            } else {
                label
            };
            let text =
                fs::read_to_string(root.join(format!("constitution.{source}.guarantees.json")))?;
            let doc: Value = serde_json::from_str(&text)?;
            implementation =
                serde_json::from_str::<Value>(field(&doc, "boundsJson")?)?["toolchain"].clone();
            cases.push(json!({"case":label,"total":doc["total"],"eligible":doc["eligible"],"discharged":doc["discharged"],"challenge":doc["challengeSha256"],"acceptancePassed":true}));
            fs::write(work.join(format!("{label}-law-0.guarantees.json")), text)?;
            for i in [0, 1, 3] {
                fs::write(
                    work.join(format!("{label}-{i}.qnt")),
                    format!("module control{i} {{}}"),
                )?;
            }
        }
        let report = json!({"cases":cases,"acceptancePassed":true,"staleRejected":true});
        let run = Run {
            driver: &root,
            tools: &root,
            work: &work,
            implementation,
        };
        let path = work.join("mutant-law-0.guarantees.json");
        let original = fs::read(&path)?;
        for key in [
            "boundsJson",
            "challengeSha256",
            "total",
            "goals",
            "eligible",
            "discharged",
        ] {
            let mut bad: Value = serde_json::from_slice(&original)?;
            bad[key] = Value::Null;
            fs::write(&path, serde_json::to_vec(&bad)?)?;
            assert!(candidates(&run, &report).is_err());
            assert!(!scratch.0.join("candidates").exists());
        }
        fs::write(&path, &original)?;
        let restored = work.join("restored-law-0.guarantees.json");
        let bytes = fs::read(&restored)?;
        fs::write(&restored, [bytes.as_slice(), b" "].concat())?;
        assert!(candidates(&run, &report).is_err());
        fs::write(restored, bytes)?;
        candidates(&run, &report)?;
        fn assert_differential(root: &Path, scratch: &Path) -> Result<()> {
            for label in ["original", "mutant"] {
                let name = format!("constitution.{label}.guarantees.json");
                assert_eq!(
                    fs::read(root.join(&name))?,
                    fs::read(scratch.join("candidates").join(&name))?
                );
            }
            Ok(())
        }
        assert_differential(&root, &scratch.0)?;
        assert_eq!(
            fs::read(
                scratch
                    .0
                    .join("candidates/constitution.mutant.guarantees.json")
            )?,
            original
        );
        assert!(candidates(&run, &report).is_err());
        Ok(())
    }
}
