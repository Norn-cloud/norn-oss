//! Integration tests for native Rust authoring subcommands in `norn-cli`.

use crate::test_support::{TempWorkspace, tools_norn_ts_root};
use norn_testkit::hegel::generators as gs;
use std::error::Error;
use std::path::Path;

use serde_json::{Value, json};

use super::zero_ci::ZERO_CI_DIAGNOSTIC_CODE;
use super::{
    CheckSourceRequest, CommandOutput, CompileArgs, FmtArgs, ProfileArgs, execute_check_source,
    execute_compile, execute_fmt, execute_profile,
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

#[rustfmt::skip]
#[test]
fn ts_compile_check_profile_on_crm_fixture() {
    crate::test_support::assert_hegel(3, |tc| {
        let generated = tc.draw(gs::from_regex("org_[a-z]{5}"));
        let check = || -> TestResult {
            let ts_root = tools_norn_ts_root();
            assert!(ts_root.join("node_modules/effect/package.json").is_file());
            let crm = ts_root.join("fixtures/definitions/crm.source.ts");
            let parsed = successful_json(&execute_compile(&compile_args(&crm)), "crm compile")?;
            let artifacts = parsed.as_array().ok_or("expected JSON array")?;
            for id in ["crm.Account.entity", "crm.Contact.entity"] {
                assert!(artifacts.iter().any(|i| i["artifactId"] == id), "{id}");
            }
            let checked = check_source(&crm, Some(generated.as_str()), Some("dev"), false, Some(&ts_root));
            assert_admitted(&checked, "crm check --source")?;
            let mut args = compile_args(&crm);
            args.scope.forbid_unsafe_zen = true;
            let strict = execute_compile(&args);
            assert_eq!(strict.exit_code, 1);
            assert!(strict.stdout.contains("NORN-AUTHORING-UNSAFE-ZEN"));
            let profile = ProfileArgs { path: crm, tool_root: Some(ts_root) };
            let reports = successful_json(&execute_profile(&profile), "crm profile")?;
            let list = reports.as_array().ok_or("expected profile report array")?;
            assert_eq!(list.len(), 1);
            assert_eq!(list.first().map(|i| &i["diagnostics"]), Some(&json!([])));
            Ok(())
        };
        check().expect("boundary law");
        Ok(())
    });
}

#[rustfmt::skip]
#[test]
fn fmt_check_and_write_for_ts() {
    crate::test_support::assert_hegel(3, |tc| {
        let generated = tc.draw(gs::from_regex("src/m[a-z]{5}[.]ts"));
        let check = || -> TestResult {
            let scratch = TempWorkspace::new("fmt")?;
            let raw = "export const item={a:1,b:2};\n";
            let ts_file = scratch.write(generated.as_str(), raw)?;
            let fmt_tree = |check| execute_fmt(&FmtArgs { check, path: scratch.path().to_path_buf() });
            let dirty = fmt_tree(true);
            assert_eq!(dirty.exit_code, 1);
            assert!(dirty.stdout.contains(generated.as_str()));
            assert_eq!(std::fs::read_to_string(&ts_file)?, raw);
            assert_eq!(fmt_tree(false).exit_code, 0);
            assert_eq!(std::fs::read_to_string(&ts_file)?, "export const item = { a: 1, b: 2 }\n");
            let clean = fmt_tree(true);
            assert_eq!((clean.exit_code, clean.stdout.as_str()), (0, ""));
            let dts = scratch.write("src/types.d.ts", "export type Foo = { readonly a: string };\n")?;
            assert_eq!(fmt_tree(true).exit_code, 0);
            assert_eq!(execute_fmt(&FmtArgs { check: false, path: dts.clone() }).exit_code, 0);
            assert_eq!(std::fs::read_to_string(&dts)?, "export type Foo = { readonly a: string }\n");
            Ok(())
        };
        check().expect("boundary law");
        Ok(())
    });
}

#[rustfmt::skip]
#[test]
fn check_source_refuses_norn_app_with_github_workflows() {
    crate::test_support::assert_hegel(3, |tc| {
        let generated = tc.draw(gs::from_regex("src/a[a-z]{4}[.]ts"));
        let check = || -> TestResult {
            let scratch = TempWorkspace::new("zero-ci")?;
            scratch.write(
                    "norn.json",
                &json!({"format":"norn-project/1","name":"zero-ci-app","sources":["src"],"scope":{"orgId":"local","environmentId":"dev"},"dev":{"port":4174,"actor":"local:developer"},"cell":".norn/cell.sqlite"}).to_string(),
            )?;
            let app_ts = scratch.write(
                generated.as_str(),
                    "import { Schema } from \"effect\"; import { Norn } from \"@norn/authoring\";\nexport const Note = Norn.type({ name: \"app.Note\", title: \"Note\", version: \"0.1.0\", properties: Schema.Struct({ id: Schema.String, body: Schema.String }), identity: [{ name: \"primary\", properties: [\"id\"] }] });\n",
            )?;
            scratch.write(".github/workflows/ci.yml", "name: ci\non: push\n")?;
            std::fs::create_dir_all(scratch.path().join("crates/norn-checker"))?;
            let ts_root = tools_norn_ts_root();
            for target in [scratch.path(), app_ts.as_path()] {
                let refused = check_source(target, Some("local"), Some("dev"), false, Some(&ts_root));
                assert_eq!(refused.exit_code, 1);
                let parsed: Value = serde_json::from_str(&refused.stdout)?;
                assert_eq!(parsed["format"], norn_checker_wasm::CHECK_FORMAT);
                assert_eq!(parsed["admitted"], false);
                for key in ["receipt", "receiptSha256"] {
                    assert_eq!(parsed.get(key), Some(&Value::Null), "{key}");
                }
                let diagnostics = &parsed["diagnostics"];
                assert_eq!(diagnostics["format"], "norn-checker/diagnostics@1");
                let mut found = diagnostics["diagnostics"].as_array().into_iter().flatten();
                assert!(found.any(|d| d["code"] == ZERO_CI_DIAGNOSTIC_CODE));
            }
            std::fs::remove_dir_all(scratch.path().join(".github"))?;
            assert_admitted(&check_source(scratch.path(), None, None, false, Some(&ts_root)), "post-zero-ci")
        };
        check().expect("boundary law");
        Ok(())
    });
}

#[rustfmt::skip]
#[cfg(unix)]
#[test]
fn compile_and_fmt_refuse_symlink_inputs() {
    crate::test_support::assert_hegel(3, |tc| {
        let generated = tc.draw(gs::from_regex("link[a-z]{5}[.]ts"));
        let check = || -> TestResult {
            let scratch = TempWorkspace::new("symlink")?;
            let link = scratch.path().join(generated.as_str());
            std::os::unix::fs::symlink(scratch.write("real.ts", "export const x = 1\n")?, &link)?;
            let mut args = compile_args(&link);
            args.scope.tool_root = None;
            for out in [execute_compile(&args), execute_fmt(&FmtArgs { check: true, path: link })] {
                assert_eq!(out.exit_code, 2);
                assert!(out.stderr.contains("symlink"));
            }
            Ok(())
        };
        check().expect("boundary law");
        Ok(())
    });
}

#[rustfmt::skip]
#[test]
fn oracle_v2_fixtures_compile_check_and_render_their_client() {
    crate::test_support::assert_hegel(12, |tc| {
        let root = crate::test_support::repo_root().join("fixtures/authoring_v2");
        let scratch = TempWorkspace::new("v2-client")?;
        let name = tc.draw(gs::sampled_from(["treasury", "stock", "sales", "billing"].as_slice()));
        if name == "billing" {
            let billing = root.join(name);
            let out = successful_json(&execute_compile(&compile_args(&billing)), name)?;
            assert!(out.to_string().contains("invoicing.ts"));
            return assert_admitted(&check_source(&billing, Some("org_demo"), Some("dev"), false, None), name);
        }
        let source = root.join(format!("{name}/{name}.ts"));
        let mut args = compile_args(&source);
        args.client.client_out = Some(scratch.path().join(name));
        successful_json(&execute_compile(&args), name)?;
        assert_admitted(&check_source(&source, Some("org_demo"), Some("dev"), false, None), name)?;
        let expected = std::fs::read_to_string(root.join(format!("{name}/generated/norn.ts")))?;
        assert_eq!(std::fs::read_to_string(scratch.path().join(name))?, expected);
        Ok(())
    });
}
