use std::error::Error;

use clap::Parser as _;
use serde_json::{Value, json};

use crate::authoring::CommandOutput;
use crate::test_support::TempWorkspace;
use crate::{Cli, Command, run_check_args_with_boundary};

type TestResult = Result<(), Box<dyn Error>>;
type Variant = (&'static str, &'static str, &'static str, bool);

const BASE_PROPS: &str = "code: T.text({ maxBytes: 48 }), title: T.text({ maxBytes: 120 }), priority: T.int({ lo: 1, hi: 5 }), amount: T.decimal({ scale: 2, lo: \"0\", hi: \"100000\" }), active: T.bool()";
const RENAMED_PROPS: &str = "enabled: T.bool(), total: T.decimal({ scale: 2, lo: \"0\", hi: \"100000\" }), rank: T.int({ lo: 1, hi: 5 }), headline: T.text({ maxBytes: 120 }), slug: T.text({ maxBytes: 48 })";
const MAX_BYTES_PROPS: &str = "code: T.text({ maxBytes: 96 }), title: T.text({ maxBytes: 240 }), priority: T.int({ lo: 1, hi: 5 }), amount: T.decimal({ scale: 2, lo: \"0\", hi: \"100000\" }), active: T.bool()";
const WAIVER_REASON: &str = "Separate operational queue boundary";
const WAIVER: &str = " distinctFrom: [{ target: \"alpha.WorkItem\", reason: \"Separate operational queue boundary\" }],";
const THIN_WAIVER: &str =
    " distinctFrom: [{ target: \"alpha.WorkItem\", reason: \"a separate custom object\" }],";
const BASE_WAIVER: &str = " distinctFrom: [{ target: \"beta.TaskCard\", reason: \"Base-side waiver cannot exempt candidate\" }],";
const DUP_CODE: &str = "NORN-STRUCTURAL-DUPLICATE";
const BASE_CLI: &str =
    "norn check --foundation --org org_probe --env dev --forbid-structural-duplicates --json";
const ARTIFACTS_CLI: &str =
    "norn check --foundation --org org_probe --env dev --strict-anchoring --format compact";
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

fn manifest(strict: Option<bool>) -> String {
    let mut doc = json!({
        "format": "norn-project/1", "name": "strict-structural-duplicates",
        "sources": ["src"], "foundation": true,
        "scope": { "orgId": "org_probe", "environmentId": "dev" }
    });
    if let Some((strict, map)) = strict.zip(doc.as_object_mut()) {
        map.insert("strictAnchoring".to_owned(), Value::Bool(strict));
    }
    doc.to_string()
}

fn exec_check(ws: &TempWorkspace, argv: &[&str]) -> Result<(CommandOutput, Value), Box<dyn Error>> {
    let Command::Check(check) = Cli::try_parse_from(argv)?.command else {
        return Err("expected norn check command".into());
    };
    let out =
        run_check_args_with_boundary(&check, Some(ws.path()), Some(check.output_format())).output;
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

fn assert_pair(label: &str, report: &Value, pair: (&str, &str, &str), present: bool, waived: bool) {
    let (kind, left, right) = pair;
    let mut row = json!({"kind": kind, "leftId": left, "rightId": right, "similarityBps": 10_000, "waived": waived});
    if waived && let Some(map) = row.as_object_mut() {
        map.insert("waiverReason".to_owned(), json!(WAIVER_REASON));
    }
    let dups = if present { json!([row]) } else { json!([]) };
    let expected = json!({"format": "norn-checker/structural@1", "status": "complete", "nonTrivialDuplicates": dups, "decodeErrors": []});
    assert_eq!(
        report.get("structural"),
        Some(&expected),
        "{label}: {report}"
    );
}

fn run_project_cases(tag: &str, cases: &[Variant]) -> TestResult {
    let ws = TempWorkspace::new(tag)?;
    let pair = ("candidate_exact", "alpha.WorkItem", "beta.TaskCard");
    ws.write("src/alpha.ts", &module("alpha", "WorkItem", "", BASE_PROPS))?;
    ws.write("src/beta.ts", &module("beta", "TaskCard", "", BASE_PROPS))?;
    ws.write("norn.json", &manifest(Some(false)))?;
    let (out, report) = exec_check(&ws, &["norn", "check", "--json"])?;
    assert_outcome("non-strict baseline", &out, &report, false);
    assert_pair("non-strict baseline", &report, pair, true, false);
    for &(mode, strict, argv) in STRICT_MODES {
        ws.write("norn.json", &manifest(Some(strict)))?;
        for &(case, extra, props, expect_refusal) in cases {
            ws.write("src/beta.ts", &module("beta", "TaskCard", extra, props))?;
            let (out, report) = exec_check(&ws, argv)?;
            let label = format!("{mode} / {case}");
            assert_outcome(&label, &out, &report, expect_refusal);
            let waived = !extra.is_empty();
            assert_pair(&label, &report, pair, expect_refusal || waived, waived);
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
fn a_manifest_is_strict_until_it_opts_out_with_a_warning() -> TestResult {
    let ws = TempWorkspace::new("strict-default")?;
    ws.write("src/alpha.ts", &module("alpha", "WorkItem", "", BASE_PROPS))?;
    for (strict, extra, refused) in [
        (None, "", true),
        (None, THIN_WAIVER, true),
        (None, WAIVER, false),
        (Some(true), "", true),
        (Some(false), "", false),
        (Some(false), THIN_WAIVER, false),
    ] {
        let label = format!("{strict:?} {extra}");
        ws.write("norn.json", &manifest(strict))?;
        ws.write(
            "src/beta.ts",
            &module("beta", "TaskCard", extra, BASE_PROPS),
        )?;
        let (out, report) = exec_check(&ws, &["norn", "check", "--json"])?;
        assert_outcome(&label, &out, &report, refused);
        let opted_out = out.stdout.contains("anchoring.policy.strict_opt_out");
        assert_eq!(opted_out, strict == Some(false), "{label}: {report}");
        let thin = out.stdout.contains("anchoring.domain.thin_waiver");
        assert_eq!(thin, extra == THIN_WAIVER, "{label}: {report}");
    }
    std::fs::remove_file(ws.path().join("src/beta.ts"))?;
    ws.write(
        "src/alpha.ts",
        &module("alpha", "WorkItem", "", BASE_PROPS).replace("core.Process", "alpha.Work"),
    )?;
    for (strict, refused) in [(None, true), (Some(false), false)] {
        ws.write("norn.json", &manifest(strict))?;
        let (out, report) = exec_check(&ws, &["norn", "check", "--json"])?;
        assert_eq!(out.exit_code, u8::from(refused), "{report}");
        assert_eq!(report["admitted"], !refused, "{report}");
    }
    Ok(())
}

fn alike(count: usize) -> String {
    let first = module("alpha", "Item00", "", BASE_PROPS);
    let rest = (1..count).map(|id| {
        format!(
            "export const Item{id:02} = Norn.object(alpha, {{ name: \"Item{id:02}\", implements: [\"core.Process\"], properties: {{ {BASE_PROPS} }} }});\n"
        )
    });
    std::iter::once(first).chain(rest).collect()
}

#[test]
fn the_strict_check_names_every_similar_pair() -> TestResult {
    norn_testkit::finite::check_oracle([2, 5, 15, 20], |count: usize| {
        let ws = TempWorkspace::new("struct-dup-many")?;
        ws.write("src/alpha.ts", &alike(count))?;
        ws.write("norn.json", &manifest(Some(false)))?;
        let argv = ["norn", "check", "--forbid-structural-duplicates", "--json"];
        let (out, report) = exec_check(&ws, &argv)?;
        assert_eq!(out.exit_code, 1, "{count}: {}", out.stderr);
        let expected: Vec<_> = (0..count)
            .flat_map(|left| (left.saturating_add(1)..count).map(move |right| (left, right)))
            .map(|(left, right)| {
                (
                    format!("alpha.Item{left:02}"),
                    format!("alpha.Item{right:02}"),
                )
            })
            .collect();
        let listed: Vec<_> = expected
            .iter()
            .map(|(left, right)| json!({"kind": "candidate_exact", "leftId": left, "rightId": right, "similarityBps": 10_000, "waived": false}))
            .collect();
        assert_eq!(
            report.get("structural"),
            Some(
                &json!({"format": "norn-checker/structural@1", "status": "complete", "nonTrivialDuplicates": listed, "decodeErrors": []})
            )
        );
        let told: Vec<_> = report
            .pointer("/diagnostics/diagnostics")
            .or_else(|| report.get("diagnostics"))
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter(|row| row["code"] == DUP_CODE)
            .map(|row| row["message"].clone())
            .collect();
        let named: Vec<_> = expected
            .iter()
            .map(|(left, right)| json!(format!("non-trivial structural duplicate (candidate_exact, 10000 bps): `{left}` duplicates `{right}`")))
            .collect();
        assert_eq!(told, named, "{count}");
        Ok(())
    })
}

#[test]
fn a_shared_renderer_is_admitted_only_with_a_warning() -> TestResult {
    let ws = TempWorkspace::new("shared-renderer")?;
    ws.write("src/alpha.ts", &module("alpha", "WorkItem", "", BASE_PROPS))?;
    ws.write("view/card.contract", "view")?;
    ws.write("host/store.ts", "import { Database } from 'bun:sqlite'")?;
    let mut doc: Value = serde_json::from_str(&manifest(None))?;
    for renderer in [false, true] {
        doc["renderer"] = json!(renderer);
        ws.write("norn.json", &doc.to_string())?;
        let (out, report) = exec_check(&ws, &["norn", "check", "--json"])?;
        assert_eq!(out.exit_code, u8::from(!renderer), "{report}");
        let warning = report
            .pointer("/diagnostics/diagnostics")
            .and_then(Value::as_array)
            .and_then(|rows| {
                rows.iter()
                    .find(|row| row["code"] == "project.policy.shared_renderer")
            });
        assert_eq!(warning.is_some(), renderer, "{report}");
        assert!(
            warning.is_none_or(|row| row["severity"] == "warning"),
            "{report}"
        );
    }
    Ok(())
}

#[test]
fn forbid_structural_duplicates_checks_authored_base_original_and_waiver() -> TestResult {
    let ws = TempWorkspace::new("struct-dup-base")?;
    let pair = ("base_duplicate", "beta.TaskCard", "alpha.WorkItem");
    for (label, base_extra, extra, props, expect_refusal) in [
        ("base distinctFrom", "", WAIVER, BASE_PROPS, false),
        ("base maxBytes", "", "", MAX_BYTES_PROPS, false),
        ("base exact", "", "", BASE_PROPS, true),
        ("base renamed", "", "", RENAMED_PROPS, true),
        ("base waiver rejected", BASE_WAIVER, "", BASE_PROPS, true),
    ] {
        let base = ws.write(
            "base/alpha.ts",
            &module("alpha", "WorkItem", base_extra, BASE_PROPS),
        )?;
        let cand = ws.write("cand/beta.ts", &module("beta", "TaskCard", extra, props))?;
        let base_arg = base.to_string_lossy().into_owned();
        let cand_arg = cand.to_string_lossy().into_owned();
        let mut argv: Vec<&str> = BASE_CLI.split_whitespace().collect();
        argv.extend(["--source", &cand_arg, "--base", &base_arg]);
        let (out, report) = exec_check(&ws, &argv)?;
        assert_outcome(label, &out, &report, expect_refusal);
        let waived = !extra.is_empty();
        assert_pair(label, &report, pair, expect_refusal || waived, waived);
    }
    Ok(())
}

#[test]
fn compiled_artifacts_strict_anchoring_reports_compact_diagnostics_and_waivers() -> TestResult {
    let ws = TempWorkspace::new("struct-dup-artifacts")?;
    ws.write("src/alpha.ts", &module("alpha", "WorkItem", "", BASE_PROPS))?;
    let src = ws.path().join("src").to_string_lossy().into_owned();
    for (label, extra, expect_refusal) in [
        ("artifacts compact", "", true),
        ("artifacts waived", WAIVER, false),
    ] {
        ws.write(
            "src/beta.ts",
            &module("beta", "TaskCard", extra, BASE_PROPS),
        )?;
        let mut compile: Vec<&str> = "norn compile --org org_probe --env dev"
            .split_whitespace()
            .collect();
        compile.push(&src);
        let Command::Compile(args) = Cli::try_parse_from(compile)?.command else {
            return Err("expected norn compile command".into());
        };
        let compiled = crate::authoring::execute_compile_confined(&args, ws.path());
        assert_eq!(compiled.exit_code, 0, "{label}: {}", compiled.stderr);
        let art = ws.write("a.json", &compiled.stdout)?;
        let art_arg = art.to_string_lossy().into_owned();
        let mut argv: Vec<&str> = ARTIFACTS_CLI.split_whitespace().collect();
        argv.extend(["--artifacts", &art_arg]);
        let (out, report) = exec_check(&ws, &argv)?;
        assert_outcome(label, &out, &report, expect_refusal);
        let summary = expect_refusal.then(|| json!({"unwaived": 1, "byKind": {"candidate_exact": 1}, "pairs": ["alpha.WorkItem ~ beta.TaskCard (10000 bps)"]}));
        assert_eq!(
            report.get("structuralDuplicatesSummary"),
            summary.as_ref(),
            "{report}"
        );
        if expect_refusal {
            let dup = report
                .pointer("/diagnostics/0")
                .ok_or("missing compact diag")?;
            assert_eq!(report.get("receiptSha256"), Some(&Value::Null), "{report}");
            assert_eq!(dup.get("severity"), Some(&json!("error")), "{report}");
            let loc = dup.get("location");
            assert_eq!(loc, Some(&json!("alpha.WorkItem")), "{report}");
            let fix = dup.get("fix").and_then(Value::as_str);
            assert!(fix.is_some_and(|f| f.contains("distinctFrom")), "{report}");
        }
    }
    Ok(())
}
