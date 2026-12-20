use std::error::Error;

use clap::Parser as _;
use serde_json::{Value, json};

use crate::authoring::CommandOutput;
use crate::test_support::TempWorkspace;
use crate::{Cli, Command, run, run_check_args_confined};

type TestResult = Result<(), Box<dyn Error>>;
type Variant = (&'static str, &'static str, &'static str, bool);

const BASE_PROPS: &str = "code: T.text({ maxBytes: 48 }), title: T.text({ maxBytes: 120 }), priority: T.int({ lo: 1, hi: 5 }), amount: T.decimal({ scale: 2, lo: \"0\", hi: \"100000\" }), active: T.bool()";
const RENAMED_PROPS: &str = "enabled: T.bool(), total: T.decimal({ scale: 2, lo: \"0\", hi: \"100000\" }), rank: T.int({ lo: 1, hi: 5 }), headline: T.text({ maxBytes: 120 }), slug: T.text({ maxBytes: 48 })";
const MAX_BYTES_PROPS: &str = "code: T.text({ maxBytes: 96 }), title: T.text({ maxBytes: 240 }), priority: T.int({ lo: 1, hi: 5 }), amount: T.decimal({ scale: 2, lo: \"0\", hi: \"100000\" }), active: T.bool()";
const WAIVER: &str = " distinctFrom: [{ target: \"alpha.WorkItem\", reason: \"Separate operational queue boundary\" }],";
const DUP_CODE: &str = "NORN-STRUCTURAL-DUPLICATE";
const BASE_CLI: &str =
    "norn check --foundation --org org_probe --env dev --forbid-structural-duplicates --json";
const STRICT_MODES: &[(&str, bool, &[&str])] = &[
    ("manifest strict", true, &["norn", "check", "--json"]),
    (
        "explicit flag",
        false,
        &["norn", "check", "--forbid-structural-duplicates", "--json"],
    ),
];

fn module(ns: &str, name: &str, extra: &str, props: &str) -> String {
    format!(
        "import {{ Norn, T }} from \"@norn/authoring/v2\";\n\
export const {ns} = Norn.domain({{ namespace: \"{ns}\", version: \"1.0.0\", scope: [\"org\", \"environment\"], access: \"{ns}.ops\" }});\n\
export const {name} = Norn.object({ns}, {{ name: \"{name}\", implements: [\"core.Process\"],{extra} properties: {{ {props} }} }});\n\
export const ops = Norn.access({ns}, {{ id: \"ops\", roles: [\"operator\"] }});\n"
    )
}

fn manifest(strict: bool) -> String {
    let mut doc = json!({
        "format": "norn-project/1", "name": "strict-structural-duplicates",
        "sources": ["src"], "foundation": true,
        "scope": { "orgId": "org_probe", "environmentId": "dev" }
    });
    if strict && let Some(map) = doc.as_object_mut() {
        map.insert("strictAnchoring".to_owned(), Value::Bool(true));
    }
    doc.to_string()
}

fn exec_check(
    ws: Option<&TempWorkspace>,
    argv: &[&str],
) -> Result<(CommandOutput, Value), Box<dyn Error>> {
    let cli = Cli::try_parse_from(argv)?;
    let out = if let Some(dir) = ws {
        let Command::Check(check) = cli.command else {
            return Err("expected norn check command".into());
        };
        run_check_args_confined(&check, dir.path())
    } else {
        run(cli.command)
    };
    let report = serde_json::from_str(&out.stdout)
        .map_err(|err| format!("{err}: stdout={} stderr={}", out.stdout, out.stderr))?;
    Ok((out, report))
}

fn assert_outcome(label: &str, out: &CommandOutput, report: &Value, expect_refusal: bool) {
    let diags = report
        .pointer("/diagnostics/diagnostics")
        .or_else(|| report.get("diagnostics"))
        .and_then(Value::as_array)
        .map_or(&[][..], Vec::as_slice);
    assert_eq!(
        out.exit_code,
        u8::from(expect_refusal),
        "{label}: {} {}",
        out.stdout,
        out.stderr
    );
    assert_eq!(
        report.get("admitted").and_then(Value::as_bool),
        Some(!expect_refusal),
        "{label}: {report}"
    );
    let dup_diag = diags.iter().any(|d| {
        d.get("code").and_then(Value::as_str) == Some(DUP_CODE)
            && (!expect_refusal
                || d.get("message")
                    .and_then(Value::as_str)
                    .is_some_and(|m| m.contains("alpha.WorkItem") && m.contains("beta.TaskCard")))
    });
    assert_eq!(dup_diag, expect_refusal, "{label}: {report}");
}

fn run_project_cases(tag: &str, cases: &[Variant]) -> TestResult {
    let ws = TempWorkspace::new(tag)?;
    ws.write("src/alpha.ts", &module("alpha", "WorkItem", "", BASE_PROPS))?;
    ws.write("src/beta.ts", &module("beta", "TaskCard", "", BASE_PROPS))?;
    ws.write("norn.json", &manifest(false))?;
    let (out, report) = exec_check(Some(&ws), &["norn", "check", "--json"])?;
    assert_outcome("non-strict baseline", &out, &report, false);
    for &(mode, strict, argv) in STRICT_MODES {
        ws.write("norn.json", &manifest(strict))?;
        for &(case, extra, props, expect_refusal) in cases {
            ws.write("src/beta.ts", &module("beta", "TaskCard", extra, props))?;
            let (out, report) = exec_check(Some(&ws), argv)?;
            assert_outcome(&format!("{mode} / {case}"), &out, &report, expect_refusal);
        }
    }
    Ok(())
}

#[test]
fn whole_project_strict_modes_refuse_exact_and_renamed_reordered_clones() -> TestResult {
    run_project_cases(
        "struct-dup-refuse",
        &[
            ("exact", "", BASE_PROPS, true),
            ("renamed", "", RENAMED_PROPS, true),
        ],
    )
}

#[test]
fn whole_project_strict_modes_allow_waiver_and_different_max_bytes() -> TestResult {
    run_project_cases(
        "struct-dup-allow",
        &[
            ("distinctFrom", WAIVER, BASE_PROPS, false),
            ("maxBytes", "", MAX_BYTES_PROPS, false),
        ],
    )
}

#[test]
fn forbid_structural_duplicates_checks_authored_base_original_and_waiver() -> TestResult {
    let ws = TempWorkspace::new("struct-dup-base")?;
    let base = ws.write(
        "base/alpha.ts",
        &module("alpha", "WorkItem", "", BASE_PROPS),
    )?;
    let base_arg = base.to_string_lossy().into_owned();
    let cases: [Variant; 4] = [
        ("base distinctFrom", WAIVER, BASE_PROPS, false),
        ("base maxBytes", "", MAX_BYTES_PROPS, false),
        ("base exact", "", BASE_PROPS, true),
        ("base renamed", "", RENAMED_PROPS, true),
    ];
    for (label, extra, props, expect_refusal) in cases {
        let cand = ws.write("cand/beta.ts", &module("beta", "TaskCard", extra, props))?;
        let cand_arg = cand.to_string_lossy().into_owned();
        let mut argv: Vec<&str> = BASE_CLI.split_whitespace().collect();
        argv.extend(["--source", &cand_arg, "--base", &base_arg]);
        let (out, report) = exec_check(None, &argv)?;
        assert_outcome(label, &out, &report, expect_refusal);
    }
    Ok(())
}
