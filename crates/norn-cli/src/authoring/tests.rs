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
        ..CompileArgs::default()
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
    assert!(ts_root.join("node_modules/effect/package.json").is_file());
    let crm = ts_root.join("fixtures/definitions/crm.source.ts");
    let parsed = successful_json(&execute_compile(&compile_args(&crm)), "crm compile")?;
    let artifacts = parsed.as_array().ok_or("expected JSON array")?;
    for id in ["crm.Account.entity", "crm.Contact.entity"] {
        assert!(
            artifacts
                .iter()
                .any(|i| i.get("artifactId").and_then(Value::as_str) == Some(id))
        );
    }
    assert_admitted(
        &check_source(&crm, Some("org_demo"), Some("dev"), false, Some(&ts_root)),
        "crm check --source",
    )?;
    let mut args = compile_args(&crm);
    args.scope.forbid_unsafe_zen = true;
    let strict = execute_compile(&args);
    assert_eq!(strict.exit_code, 1);
    assert!(strict.stdout.contains("NORN-AUTHORING-UNSAFE-ZEN"));
    let reports = successful_json(
        &execute_profile(&ProfileArgs {
            path: crm,
            tool_root: Some(ts_root),
        }),
        "crm profile",
    )?;
    let list = reports.as_array().ok_or("expected profile report array")?;
    assert_eq!(list.len(), 1);
    assert_eq!(
        list.first()
            .and_then(|i| i.get("diagnostics"))
            .and_then(Value::as_array),
        Some(&Vec::<Value>::new())
    );
    Ok(())
}

#[test]
fn ts_question_dashboard_and_profile_refusal() -> TestResult {
    type Export = fn(std::path::PathBuf, Option<std::path::PathBuf>) -> CommandOutput;
    let (ts_root, scratch) = (tools_norn_ts_root(), TempWorkspace::new("ts-q-d")?);
    let question: Export = |path, out| {
        execute_question(&QuestionArgs {
            path,
            out,
            tool_root: None,
            allow_empty: false,
        })
    };
    let dashboard: Export = |path, out| {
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
        assert_eq!(
            items
                .first()
                .and_then(|i| i.get(field))
                .and_then(Value::as_str),
            Some(expected)
        );
        let dest = scratch.path().join(output);
        let written = export(path, Some(dest.clone()));
        assert_eq!((written.exit_code, written.stdout.as_str()), (0, ""));
        assert_eq!(std::fs::read_to_string(dest)?, stdout.stdout);
    }
    let bad = execute_profile(&ProfileArgs {
        path: scratch.write("bad.ts", "while (true) {}\n")?,
        tool_root: None,
    });
    assert_eq!(bad.exit_code, 1);
    let diags = serde_json::from_str::<Value>(&bad.stdout)?
        .pointer("/0/diagnostics")
        .and_then(Value::as_array)
        .cloned()
        .ok_or("expected diagnostics array")?;
    assert_ne!(diags, Vec::<Value>::new());
    Ok(())
}

#[test]
fn fmt_check_and_write_for_ts() -> TestResult {
    let scratch = TempWorkspace::new("fmt")?;
    let raw = "export const item={a:1,b:2};\n";
    let ts_file = scratch.write("src/model.ts", raw)?;
    let fmt_tree = |check| {
        execute_fmt(&FmtArgs {
            check,
            path: scratch.path().to_path_buf(),
        })
    };
    let dirty = fmt_tree(true);
    assert_eq!(dirty.exit_code, 1);
    assert!(dirty.stdout.contains("src/model.ts"));
    assert_eq!(std::fs::read_to_string(&ts_file)?, raw);
    assert_eq!(fmt_tree(false).exit_code, 0);
    assert_eq!(
        std::fs::read_to_string(&ts_file)?,
        "export const item = { a: 1, b: 2 }\n"
    );
    let clean = fmt_tree(true);
    assert_eq!((clean.exit_code, clean.stdout.as_str()), (0, ""));
    let dts = scratch.write(
        "src/types.d.ts",
        "export type Foo = { readonly a: string };\n",
    )?;
    assert_eq!(fmt_tree(true).exit_code, 0);
    assert_eq!(
        execute_fmt(&FmtArgs {
            check: false,
            path: dts.clone()
        })
        .exit_code,
        0
    );
    assert_eq!(
        std::fs::read_to_string(&dts)?,
        "export type Foo = { readonly a: string }\n"
    );
    Ok(())
}

#[test]
fn check_source_refuses_norn_app_with_github_workflows() -> TestResult {
    let scratch = TempWorkspace::new("zero-ci")?;
    scratch.write(
        "norn.json",
        &json!({"format":"norn-project/1","name":"zero-ci-app","sources":["src"],"scope":{"orgId":"local","environmentId":"dev"},"dev":{"port":4174,"actor":"local:developer"},"cell":".norn/cell.sqlite"}).to_string(),
    )?;
    let app_ts = scratch.write(
        "src/app.ts",
        "import { Schema } from \"effect\"; import { Norn } from \"@norn/authoring\";\nexport const Note = Norn.type({ name: \"app.Note\", title: \"Note\", version: \"0.1.0\", properties: Schema.Struct({ id: Schema.String, body: Schema.String }), identity: [{ name: \"primary\", properties: [\"id\"] }] });\n",
    )?;
    scratch.write(".github/workflows/ci.yml", "name: ci\non: push\n")?;
    std::fs::create_dir_all(scratch.path().join("crates/norn-checker"))?;
    let ts_root = tools_norn_ts_root();
    for target in [scratch.path(), app_ts.as_path()] {
        let refused = check_source(target, Some("local"), Some("dev"), false, Some(&ts_root));
        assert_eq!(refused.exit_code, 1);
        let parsed: Value = serde_json::from_str(&refused.stdout)?;
        assert_eq!(
            parsed.pointer("/format").and_then(Value::as_str),
            Some(norn_checker_wasm::CHECK_FORMAT)
        );
        assert_eq!(
            parsed.pointer("/admitted").and_then(Value::as_bool),
            Some(false)
        );
        assert!(
            parsed.get("receipt").is_some_and(Value::is_null)
                && parsed.get("receiptSha256").is_some_and(Value::is_null)
        );
        assert_eq!(
            parsed
                .pointer("/diagnostics/format")
                .and_then(Value::as_str),
            Some("norn-checker/diagnostics@1")
        );
        assert!(
            parsed
                .pointer("/diagnostics/diagnostics")
                .and_then(Value::as_array)
                .is_some_and(|items| {
                    items.iter().any(|d| {
                        d.get("code").and_then(Value::as_str) == Some(ZERO_CI_DIAGNOSTIC_CODE)
                    })
                })
        );
    }
    std::fs::remove_dir_all(scratch.path().join(".github"))?;
    assert_admitted(
        &check_source(scratch.path(), None, None, false, Some(&ts_root)),
        "post-zero-ci",
    )
}

#[cfg(unix)]
#[test]
fn compile_and_fmt_refuse_symlink_inputs() -> TestResult {
    let scratch = TempWorkspace::new("symlink")?;
    let link = scratch.path().join("link.ts");
    std::os::unix::fs::symlink(scratch.write("real.ts", "export const x = 1\n")?, &link)?;
    let mut args = compile_args(&link);
    args.scope.tool_root = None;
    for out in [
        execute_compile(&args),
        execute_fmt(&FmtArgs {
            check: true,
            path: link,
        }),
    ] {
        assert_eq!(out.exit_code, 2);
        assert!(out.stderr.contains("symlink"));
    }
    Ok(())
}

#[test]
fn v2_fixtures_compile_check_and_render_their_client() -> TestResult {
    let root = crate::test_support::repo_root().join("fixtures/authoring_v2");
    let scratch = TempWorkspace::new("v2-client")?;
    for name in ["treasury", "stock", "sales"] {
        let source = root.join(format!("{name}/{name}.ts"));
        let mut args = compile_args(&source);
        args.client.client_out = Some(scratch.path().join(name));
        successful_json(&execute_compile(&args), name)?;
        let report = check_source(&source, Some("org_demo"), Some("dev"), false, None);
        assert_admitted(&report, name)?;
        let expected = std::fs::read_to_string(root.join(format!("{name}/generated/norn.ts")))?;
        let rendered = std::fs::read_to_string(scratch.path().join(name))?;
        assert_eq!(rendered, expected);
    }
    let billing = root.join("billing");
    let out = successful_json(&execute_compile(&compile_args(&billing)), "billing")?;
    assert!(out.to_string().contains("invoicing.ts"));
    let report = check_source(&billing, Some("org_demo"), Some("dev"), false, None);
    assert_admitted(&report, "billing")
}
