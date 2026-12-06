//! Integration tests for native Rust authoring subcommands in `norn-cli`.

use crate::test_support::{TempWorkspace, tools_norn_ts_root};
use std::error::Error;
use std::path::Path;

use serde_json::{Value, json};

use super::zero_ci::ZERO_CI_DIAGNOSTIC_CODE;
use super::{
    CheckSourceRequest, CommandOutput, CompileArgs, DashboardArgs, FmtArgs, ProfileArgs,
    QuestionArgs, execute_check_source, execute_compile, execute_dashboard, execute_fmt,
    execute_profile, execute_question,
};

type TestResult = Result<(), Box<dyn Error>>;

fn compile_args(path: &Path) -> CompileArgs {
    CompileArgs {
        path: path.to_path_buf(),
        scope: crate::authoring::CompileScope {
            org: Some("org_demo".to_owned()),
            env: Some("dev".to_owned()),
            forbid_unsafe_zen: false,
            tool_root: Some(tools_norn_ts_root()),
        },
        out: None,
        metadata: crate::authoring::PackMetadataArgs::default(),
        modules: None,
        allow_empty: false,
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
        scope: crate::authoring::ExplicitScope { org, env },
        forbid_unsafe_zen,
        tool_root,
        boundary_root: None,
    })
}

fn successful_json(out: &CommandOutput, label: &str) -> Result<Value, Box<dyn Error>> {
    assert_eq!(
        out.exit_code, 0,
        "{label} failed: stdout={} stderr={}",
        out.stdout, out.stderr
    );
    Ok(serde_json::from_str(&out.stdout)?)
}

fn assert_admitted(out: &CommandOutput, label: &str) -> TestResult {
    let report = successful_json(out, label)?;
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
    let parsed = successful_json(&compiled, "crm compile")?;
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

    let mut args = compile_args(&crm);
    args.scope.forbid_unsafe_zen = true;
    let strict = execute_compile(&args);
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
    let reports = successful_json(&profiled, "crm profile")?;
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
    type Export = fn(std::path::PathBuf, Option<std::path::PathBuf>) -> CommandOutput;

    let ts_root = tools_norn_ts_root();
    let scratch = TempWorkspace::new("ts-q-d")?;

    let question: Export = |path, out| {
        execute_question(&QuestionArgs {
            path,
            out,
            tool_root: None,
            allow_empty: false,
        })
    };
    let dashboard = |path, out| {
        execute_dashboard(&DashboardArgs {
            path,
            out,
            tool_root: None,
        })
    };
    for (export, source, output, field, expected) in [
        (
            question,
            "fixtures/questions/scrap-yield.ts",
            "question.json",
            "name",
            "demo.yield_week",
        ),
        (
            dashboard,
            "fixtures/dashboards/refinery.ts",
            "dashboard.json",
            "title",
            "Refinery weekly",
        ),
    ] {
        let path = ts_root.join(source);
        let stdout = export(path.clone(), None);
        let parsed = successful_json(&stdout, source)?;
        let items = parsed.as_array().ok_or("expected export array")?;
        assert_eq!(items.len(), 1, "{source}");
        let actual = items
            .first()
            .and_then(|item| item.get(field))
            .and_then(Value::as_str);
        assert_eq!(actual, Some(expected), "{source}");

        let destination = scratch.path().join(output);
        let written = export(path, Some(destination.clone()));
        assert_eq!(written.exit_code, 0, "{source}: {}", written.stderr);
        assert!(written.stdout.is_empty(), "{source}");
        assert_eq!(
            std::fs::read_to_string(destination)?,
            stdout.stdout,
            "{source}"
        );
    }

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

    let fmt_tree = |check| {
        execute_fmt(&FmtArgs {
            check,
            path: scratch.path().to_path_buf(),
        })
    };
    let check_dirty = fmt_tree(true);
    assert_eq!(check_dirty.exit_code, 1);
    assert!(check_dirty.stdout.contains("src/model.ts"));
    assert_eq!(
        std::fs::read_to_string(&typescript_file)?,
        unformatted_typescript
    );

    let formatted = fmt_tree(false);
    assert_eq!(formatted.exit_code, 0, "fmt failed: {}", formatted.stderr);
    assert_eq!(
        std::fs::read_to_string(&typescript_file)?,
        "export const item = { a: 1, b: 2 }\n"
    );

    let check_clean = fmt_tree(true);
    assert_eq!(check_clean.exit_code, 0);
    assert_eq!(check_clean.stdout, "");

    let dts_file = scratch.write(
        "src/types.d.ts",
        "export type Foo = { readonly a: string };\n",
    )?;
    let dir_check = fmt_tree(true);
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

    let mut args = compile_args(&symlink_ts);
    args.scope.tool_root = None;
    let compile_out = execute_compile(&args);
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
