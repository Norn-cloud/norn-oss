//! Integration tests for native Rust authoring subcommands in `norn-cli`.

use std::error::Error;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::{Value, json};

use super::zero_ci::ZERO_CI_DIAGNOSTIC_CODE;
use super::{
    CheckSourceRequest, CommandOutput, CompileArgs, DashboardArgs, FmtArgs, ProfileArgs,
    QuestionArgs, execute_check_source, execute_compile, execute_dashboard, execute_fmt,
    execute_profile, execute_question,
};

type TestResult = Result<(), Box<dyn Error>>;

static SCRATCH_SEQ: AtomicU64 = AtomicU64::new(0);

struct TempWorkspace(PathBuf);

impl TempWorkspace {
    fn new(label: &str) -> Result<Self, Box<dyn Error>> {
        let seq = SCRATCH_SEQ.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "norn-cli-authoring-{label}-{}-{seq}",
            std::process::id()
        ));
        if root.exists() {
            std::fs::remove_dir_all(&root)?;
        }
        std::fs::create_dir_all(&root)?;
        let canonical = std::fs::canonicalize(&root)?;
        Ok(Self(canonical))
    }

    fn write(&self, rel: &str, text: &str) -> Result<PathBuf, Box<dyn Error>> {
        let dest = self.0.join(rel);
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&dest, text)?;
        Ok(dest)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempWorkspace {
    fn drop(&mut self) {
        if let Err(_cleanup) = std::fs::remove_dir_all(&self.0) {}
    }
}

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

pub(super) fn tools_norn_ts_root() -> PathBuf {
    repo_root().join("tools/norn-ts")
}

fn compile_args(path: &Path) -> CompileArgs {
    CompileArgs {
        path: path.to_path_buf(),
        org: Some("org_demo".to_owned()),
        env: Some("dev".to_owned()),
        forbid_unsafe_zen: false,
        out: None,
        tool_root: Some(tools_norn_ts_root()),
        pack_json: false,
        registry: None,
        root: None,
        source_path: None,
        modules: None,
        allow_empty: false,
        include_questions: false,
        max_expansion_work: None,
    }
}

fn check_source(
    source: &Path,
    org: Option<&str>,
    env: Option<&str>,
    forbid_unsafe_zen: bool,
    tool_root: Option<&Path>,
) -> CommandOutput {
    execute_check_source(&CheckSourceRequest {
        source,
        context: None,
        base: &[],
        org,
        env,
        forbid_unsafe_zen,
        tool_root,
        boundary_root: None,
    })
}

fn assert_admitted(out: &CommandOutput, label: &str) -> TestResult {
    assert_eq!(
        out.exit_code, 0,
        "{label} failed: stdout={} stderr={}",
        out.stdout, out.stderr
    );
    let report: Value = serde_json::from_str(&out.stdout)?;
    assert_eq!(report.get("admitted").and_then(Value::as_bool), Some(true));
    Ok(())
}

#[test]
fn ts_compile_check_profile_on_crm_fixture() -> TestResult {
    let ts_root = tools_norn_ts_root();
    assert!(
        ts_root.join("node_modules/effect/package.json").is_file(),
        "pinned effect package must be installed at {}",
        ts_root.display()
    );
    let crm = ts_root.join("fixtures/definitions/crm.source.ts");

    let compiled = execute_compile(&compile_args(&crm));
    assert_eq!(
        compiled.exit_code, 0,
        "crm compile failed: stdout={} stderr={}",
        compiled.stdout, compiled.stderr
    );
    let parsed: Value = serde_json::from_str(&compiled.stdout)?;
    let artifacts = parsed.as_array().ok_or("expected JSON array")?;
    for expected_id in ["crm.Account.entity", "crm.Contact.entity"] {
        assert!(
            artifacts
                .iter()
                .any(|item| item.get("artifactId").and_then(Value::as_str) == Some(expected_id))
        );
    }

    let checked = check_source(&crm, Some("org_demo"), Some("dev"), false, Some(&ts_root));
    assert_admitted(&checked, "crm check --source")?;

    let strict = execute_compile(&CompileArgs {
        forbid_unsafe_zen: true,
        ..compile_args(&crm)
    });
    assert_eq!(strict.exit_code, 1);
    assert!(
        strict.stdout.contains("NORN-AUTHORING-UNSAFE-ZEN"),
        "expected NORN-AUTHORING-UNSAFE-ZEN, got: {}",
        strict.stdout
    );

    let profiled = execute_profile(&ProfileArgs {
        path: crm,
        tool_root: Some(ts_root),
    });
    assert_eq!(
        profiled.exit_code, 0,
        "crm profile failed: stdout={} stderr={}",
        profiled.stdout, profiled.stderr
    );
    let reports: Value = serde_json::from_str(&profiled.stdout)?;
    let report_list = reports.as_array().ok_or("expected profile report array")?;
    assert_eq!(report_list.len(), 1);
    let diags = report_list
        .first()
        .and_then(|item| item.get("diagnostics"))
        .and_then(Value::as_array)
        .ok_or("missing diagnostics array")?;
    assert_eq!(diags, &Vec::<Value>::new());
    Ok(())
}

#[test]
fn ts_question_dashboard_and_profile_refusal() -> TestResult {
    let ts_root = tools_norn_ts_root();
    let scratch = TempWorkspace::new("ts-q-d")?;

    let question_file = ts_root.join("fixtures/questions/scrap-yield.ts");
    let question_out_path = scratch.path().join("question.json");
    let question_stdout = execute_question(&QuestionArgs {
        path: question_file.clone(),
        out: None,
        tool_root: None,
        allow_empty: false,
    });
    assert_eq!(
        question_stdout.exit_code, 0,
        "question stdout failed: stdout={} stderr={}",
        question_stdout.stdout, question_stdout.stderr
    );
    let question_parsed: Value = serde_json::from_str(&question_stdout.stdout)?;
    let question_list = question_parsed
        .as_array()
        .ok_or("expected question array")?;
    assert_eq!(question_list.len(), 1);
    assert_eq!(
        question_list
            .first()
            .and_then(|item| item.get("name"))
            .and_then(Value::as_str),
        Some("demo.yield_week")
    );

    let question_written = execute_question(&QuestionArgs {
        path: question_file,
        out: Some(question_out_path.clone()),
        tool_root: None,
        allow_empty: false,
    });
    assert_eq!(question_written.exit_code, 0);
    assert_eq!(question_written.stdout, "");
    assert_eq!(
        std::fs::read_to_string(&question_out_path)?,
        question_stdout.stdout
    );

    let dashboard_file = ts_root.join("fixtures/dashboards/refinery.ts");
    let dashboard_out_path = scratch.path().join("dashboard.json");
    let dashboard_stdout = execute_dashboard(&DashboardArgs {
        path: dashboard_file.clone(),
        out: None,
        tool_root: None,
    });
    assert_eq!(
        dashboard_stdout.exit_code, 0,
        "dashboard stdout failed: stdout={} stderr={}",
        dashboard_stdout.stdout, dashboard_stdout.stderr
    );
    let dashboard_parsed: Value = serde_json::from_str(&dashboard_stdout.stdout)?;
    let dashboard_list = dashboard_parsed
        .as_array()
        .ok_or("expected dashboard array")?;
    assert_eq!(dashboard_list.len(), 1);
    assert_eq!(
        dashboard_list
            .first()
            .and_then(|item| item.get("title"))
            .and_then(Value::as_str),
        Some("Refinery weekly")
    );

    let dashboard_written = execute_dashboard(&DashboardArgs {
        path: dashboard_file,
        out: Some(dashboard_out_path.clone()),
        tool_root: None,
    });
    assert_eq!(dashboard_written.exit_code, 0);
    assert_eq!(dashboard_written.stdout, "");
    assert_eq!(
        std::fs::read_to_string(&dashboard_out_path)?,
        dashboard_stdout.stdout
    );

    let bad_ts = scratch.write("bad.ts", "while (true) {}\n")?;
    let bad_profile = execute_profile(&ProfileArgs {
        path: bad_ts,
        tool_root: None,
    });
    assert_eq!(bad_profile.exit_code, 1);
    let bad_reports: Value = serde_json::from_str(&bad_profile.stdout)?;
    let bad_diags = bad_reports
        .as_array()
        .and_then(|arr| arr.first())
        .and_then(|item| item.get("diagnostics"))
        .and_then(Value::as_array)
        .ok_or("expected diagnostics array on profile refusal")?;
    assert_ne!(bad_diags, &Vec::<Value>::new());
    Ok(())
}

#[test]
fn fmt_check_and_write_for_ts() -> TestResult {
    let scratch = TempWorkspace::new("fmt")?;
    let unformatted_typescript = "export const item={a:1,b:2};\n";
    let typescript_file = scratch.write("src/model.ts", unformatted_typescript)?;

    let check_dirty = execute_fmt(&FmtArgs {
        check: true,
        path: scratch.path().to_path_buf(),
    });
    assert_eq!(check_dirty.exit_code, 1);
    assert!(check_dirty.stdout.contains("src/model.ts"));
    assert_eq!(
        std::fs::read_to_string(&typescript_file)?,
        unformatted_typescript
    );

    let formatted = execute_fmt(&FmtArgs {
        check: false,
        path: scratch.path().to_path_buf(),
    });
    assert_eq!(formatted.exit_code, 0, "fmt failed: {}", formatted.stderr);
    assert_eq!(
        std::fs::read_to_string(&typescript_file)?,
        "export const item = { a: 1, b: 2 }\n"
    );

    let check_clean = execute_fmt(&FmtArgs {
        check: true,
        path: scratch.path().to_path_buf(),
    });
    assert_eq!(check_clean.exit_code, 0);
    assert_eq!(check_clean.stdout, "");

    let dts_file = scratch.write(
        "src/types.d.ts",
        "export type Foo = { readonly a: string };\n",
    )?;
    let dir_check = execute_fmt(&FmtArgs {
        check: true,
        path: scratch.path().to_path_buf(),
    });
    assert_eq!(dir_check.exit_code, 0);
    let dts_fmt = execute_fmt(&FmtArgs {
        check: false,
        path: dts_file.clone(),
    });
    assert_eq!(dts_fmt.exit_code, 0, "dts fmt failed: {}", dts_fmt.stderr);
    assert_eq!(
        std::fs::read_to_string(&dts_file)?,
        "export type Foo = { readonly a: string }\n"
    );
    Ok(())
}

#[test]
fn check_source_refuses_norn_app_with_github_workflows() -> TestResult {
    let scratch = TempWorkspace::new("zero-ci")?;
    scratch.write(
        "norn.json",
        &json!({"format": "norn-project/1", "name": "zero-ci-app", "sources": ["src"], "scope": {"orgId": "local", "environmentId": "dev"}, "dev": {"port": 4174, "actor": "local:developer"}, "cell": ".norn/cell.sqlite"}).to_string(),
    )?;
    let app_ts = scratch.write(
        "src/app.ts",
        r#"import { Schema } from "effect"
import { Norn } from "@norn/authoring"

export const Note = Norn.type({
  name: "app.Note",
  title: "Note",
  version: "0.1.0",
  properties: Schema.Struct({
    id: Schema.String,
    body: Schema.String,
  }),
  identity: [{ name: "primary", properties: ["id"] }],
})
"#,
    )?;
    scratch.write(".github/workflows/ci.yml", "name: ci\non: push\n")?;

    std::fs::create_dir_all(scratch.path().join("crates/norn-checker"))?;
    let ts_root = tools_norn_ts_root();
    for target in [scratch.path(), app_ts.as_path()] {
        let refused = check_source(target, Some("local"), Some("dev"), false, Some(&ts_root));
        assert_eq!(refused.exit_code, 1);
        let parsed: Value = serde_json::from_str(&refused.stdout)?;
        assert_eq!(
            parsed.get("format").and_then(Value::as_str),
            Some(norn_checker_wasm::CHECK_FORMAT)
        );
        assert_eq!(parsed.get("admitted").and_then(Value::as_bool), Some(false));
        assert!(parsed.get("receipt").is_some_and(Value::is_null));
        assert!(parsed.get("receiptSha256").is_some_and(Value::is_null));
        let diag_doc = parsed
            .get("diagnostics")
            .and_then(Value::as_object)
            .ok_or("expected versioned diagnostics object")?;
        assert_eq!(
            diag_doc.get("format").and_then(Value::as_str),
            Some("norn-checker/diagnostics@1")
        );
        let has_zero_ci = diag_doc
            .get("diagnostics")
            .and_then(Value::as_array)
            .is_some_and(|items| {
                items.iter().any(|diag| {
                    diag.get("code").and_then(Value::as_str) == Some(ZERO_CI_DIAGNOSTIC_CODE)
                })
            });
        assert!(has_zero_ci, "expected {ZERO_CI_DIAGNOSTIC_CODE}: {parsed}");
    }

    std::fs::remove_dir_all(scratch.path().join(".github"))?;
    let admitted = check_source(scratch.path(), None, None, false, Some(&ts_root));
    assert_admitted(&admitted, "admission after removing .github/workflows")?;
    Ok(())
}

#[cfg(unix)]
#[test]
fn compile_and_fmt_refuse_symlink_inputs() -> TestResult {
    use std::os::unix::fs::symlink;

    let scratch = TempWorkspace::new("symlink")?;
    let target_ts = scratch.write("real.ts", "export const x = 1\n")?;
    let symlink_ts = scratch.path().join("link.ts");
    symlink(&target_ts, &symlink_ts)?;

    let compile_out = execute_compile(&CompileArgs {
        tool_root: None,
        ..compile_args(&symlink_ts)
    });
    assert_eq!(compile_out.exit_code, 2);
    assert!(compile_out.stderr.contains("symlink"));

    let fmt_out = execute_fmt(&FmtArgs {
        check: true,
        path: symlink_ts,
    });
    assert_eq!(fmt_out.exit_code, 2);
    assert!(fmt_out.stderr.contains("symlink"));
    Ok(())
}
