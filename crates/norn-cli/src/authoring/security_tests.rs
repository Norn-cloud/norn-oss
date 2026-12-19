use crate::test_support::{TempWorkspace, tools_norn_ts_root};
use norn_testkit::hegel::generators as gs;
use std::path::Path;
use std::sync::Arc;

use serde_json::json;

use super::fs_io::{
    BoundedJsonArray, BoundedJsonWriter, InvocationBudget, TrustedDir,
    find_norn_app_root_from_dir_with_limit, is_formattable_file, write_file_atomic,
};
use super::{CompileArgs, execute_compile};

fn manifest_json(name: &str, sources: &[&str], with_dev: bool) -> String {
    let mut doc = json!({"format": "norn-project/1", "name": name, "sources": sources, "scope": {"orgId": "local", "environmentId": "dev"}});
    if with_dev {
        doc["dev"] = json!({"port": 4174, "actor": "local:developer"});
        doc["cell"] = json!(".norn/cell.sqlite");
    }
    doc.to_string()
}

fn assert_err_contains<T>(res: Result<T, String>, needle: &str) {
    match res {
        Err(msg) => assert!(msg.contains(needle), "expected `{needle}`, got: {msg}"),
        Ok(_) => panic!("expected error `{needle}`, got Ok"),
    }
}

#[test]
fn project_layout_is_checked_before_source_and_artifact_admission() {
    crate::test_support::assert_hegel(1, |_tc| {
        let ws = TempWorkspace::new("downstream-layout")?;
        let run = |args: &crate::CheckArgs| crate::run_check_args_confined(args, ws.path());
        let mut args = crate::CheckArgs::default();
        assert_eq!(run(&args).exit_code, 2);
        ws.write("norn.json", &manifest_json("demo", &["src"], false))?;
        let entry = ws.write(
            "src/purchasing/domain.ts",
            include_str!("../../../../fixtures/examples/purchase-requests/src/purchasing.ts"),
        )?;
        let artifacts = ws.write("build/out.json", "[]")?;
        ws.write("node_modules/example/index.jsx", "export const A = <div />")?;
        #[cfg(unix)]
        {
            ws.write("web/package.json", "{}")?;
            std::os::unix::fs::symlink(
                ws.path().join("node_modules"),
                ws.path().join("web/node_modules"),
            )?;
        }
        ws.write(".norn/staging/old/index.html", "old")?;
        ws.write("tools/pipeline.yml", "name: example")?;
        ws.write(
            "target/CACHEDIR.TAG",
            "Signature: 8a477f597d28d172789f06886806bc55\n",
        )?;
        ws.write("target/doc/index.html", "generated")?;
        ws.write("tools/check.ts", "const note = \"import 'react'\"")?;
        args.artifact_input.foundation.foundation = true;
        let accepted = run(&args);
        assert_eq!(accepted.exit_code, 0, "{accepted:?}");
        ws.write(
            ".hidden/ui.ts",
            "export { createRoot } from 'react-dom/client'",
        )?;
        ws.write(
            "web/package.json",
            r#"{"dependencies":{"renderer":"npm:react@18"}}"#,
        )?;
        let pipelines = [
            "app/.github/workflows/test.yml",
            ".drone.yaml",
            ".buildkite/pipeline.yml",
            ".woodpecker/test.yml",
            "bitbucket-pipelines.yml",
        ];
        for file in pipelines {
            ws.write(file, "name: app")?;
        }
        ws.write("tools/target/ui.ts", "import React = require('react')")?;
        for mode in 0..3 {
            args.source_input.source = (mode == 1).then(|| entry.clone());
            args.artifact_input.artifacts = (mode == 2).then(|| artifacts.clone());
            let result = run(&args);
            assert_eq!(result.exit_code, 1, "{result:?}");
            for expected in pipelines.into_iter().chain([
                ".hidden/ui.ts",
                "web/package.json",
                "tools/target/ui.ts",
                "NORN-PROJECT-UI",
                "NORN-PROJECT-CI",
            ]) {
                assert!(result.stdout.contains(expected), "{result:?}");
            }
        }
        let compiled = execute_compile(&CompileArgs {
            path: entry,
            ..Default::default()
        });
        assert_eq!(compiled.exit_code, 1, "{compiled:?}");
        assert!(compiled.stdout.contains("NORN-PROJECT-UI"));
        Ok(())
    });
}

#[cfg(unix)]
#[test]
fn atomic_writes_cannot_cross_links() {
    crate::test_support::assert_hegel(12, |tc| {
        use std::os::unix::fs::symlink;
        let values = tc.draw(gs::vecs(gs::from_regex(".{1,50}")).min_size(2).max_size(5));
        let scratch = TempWorkspace::new("atomic")?;
        let outside = TempWorkspace::new("outside")?;
        let secret = outside.write("secret.txt", "original")?;
        let dir = scratch.path().join("dir");
        let link = scratch.path().join("link");
        symlink(outside.path(), &dir)?;
        symlink(&secret, &link)?;
        let real = scratch.path().join("file");
        for value in values {
            for target in [dir.join("secret.txt"), link.clone()] {
                assert_err_contains(write_file_atomic(&target, &value), "symlink");
                assert_eq!(std::fs::read_to_string(&secret)?, "original");
            }
            write_file_atomic(&real, &value)?;
            assert_eq!(std::fs::read_to_string(&real)?, value);
        }
        Ok(())
    });
}

#[test]
fn invocation_budget_is_shared() {
    crate::test_support::assert_hegel(12, |tc| {
        let limit = tc.draw(gs::integers::<usize>().min_value(1).max_value(11));
        let bytes = tc.draw(gs::integers::<u64>().min_value(31).max_value(61));
        let scratch = TempWorkspace::new("budget")?;
        for i in 0..=limit {
            scratch.write(&format!("noise_{i}.txt"), "ignored")?;
        }
        let dir = Arc::new(TrustedDir::open(scratch.path())?);
        let mut scan = InvocationBudget::with_limits(limit, 100, 1024, 4096, 4096);
        let walked = dir.walk_files_pinned(is_formattable_file, &mut scan);
        assert_err_contains(walked, "entry invocation limit");
        assert_eq!(scan.scanned_entries(), limit);
        let mut budget = InvocationBudget::with_limits(100, 100, 64, bytes, 4096);
        for subdir in ["first", "second"] {
            scratch.write(&format!("{subdir}/a.ts"), &"x".repeat(31))?;
            let result = dir
                .open_subdir_rel(Path::new(subdir))?
                .scan_top_level(&mut budget);
            if subdir == "first" {
                assert_eq!((result?.files.len(), budget.bytes_read()), (1, 31));
            } else {
                assert_err_contains(result, "byte read limit");
            }
        }
        Ok(())
    });
}

#[test]
fn ancestor_search_fails_closed_on_depth_limit_and_non_regular_manifest() {
    use crate::test_support::{range, rx};
    crate::test_support::assert_hegel(8, |tc| {
        let depth = range(&tc, 2, 5);
        let limit = range(&tc, 1, depth.saturating_sub(1));
        let leaf = rx(&tc, "[a-z]{2,8}");
        let scratch = TempWorkspace::new("zero-ci-depth")?;
        let mut nested = scratch.path().to_path_buf();
        for i in 0..depth {
            nested.push(format!("{leaf}{i}"));
        }
        std::fs::create_dir_all(&nested)?;
        let dir = TrustedDir::open(&nested)?;
        let err = find_norn_app_root_from_dir_with_limit(&dir, limit, None);
        assert_err_contains(err, &format!("exceeded {limit} levels"));
        std::fs::create_dir_all(scratch.path().join(format!("{leaf}0/norn.json")))?;
        let non_reg = find_norn_app_root_from_dir_with_limit(&dir, depth.saturating_add(2), None);
        assert_err_contains(non_reg, "not a regular file");
        Ok(())
    });
}

#[test]
fn compile_rejects_bad_manifest_sources_and_symlinks() {
    use crate::test_support::rx;
    crate::test_support::assert_hegel(6, |tc| {
        let (stem, bad_ext) = (rx(&tc, "p[a-z]{3,8}"), rx(&tc, "txt|yml|md"));
        let ts_root = tools_norn_ts_root();
        let (file, junk) = (format!("src/{stem}.ts"), format!("src/{stem}.{bad_ext}"));
        for (tag, path, src, need_ts, needle) in [
            (
                "bad-file",
                file.as_str(),
                file.as_str(),
                true,
                "not a directory",
            ),
            (
                "bad-json",
                "definitions/core/junk.json",
                "definitions/core",
                true,
                "unsupported JSON source",
            ),
            ("junk", junk.as_str(), "src", false, "unsupported file"),
        ] {
            let ws = TempWorkspace::new(tag)?;
            ws.write(path, r#"{"hello":"world"}"#)?;
            ws.write("norn.json", &manifest_json(tag, &[src], false))?;
            assert_compile_refusal(ws.path(), need_ts.then_some(ts_root.as_path()), needle);
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            let outside = TempWorkspace::new("manifest-outside")?;
            let target = outside.write(&format!("{stem}.ts"), "export const x = 1\n")?;
            let dir_sym = TempWorkspace::new("manifest-symlink")?;
            symlink(outside.path(), dir_sym.path().join("src"))?;
            dir_sym.write("norn.json", &manifest_json("es", &["src"], false))?;
            let file_sym = TempWorkspace::new("hidden-symlink")?;
            file_sym.write("src/ok.ts", "export const x = 1\n")?;
            symlink(&target, file_sym.path().join(format!("src/.{stem}.ts")))?;
            file_sym.write("norn.json", &manifest_json("hs", &["src"], false))?;
            let link = outside.path().join(format!("link_{stem}.ts"));
            symlink(&target, &link)?;
            for path in [dir_sym.path(), file_sym.path(), link.as_path()] {
                assert_compile_refusal(path, None, "symlink");
            }
            let fmt = super::tests::fmt(true, &link);
            assert!(fmt.exit_code == 2 && fmt.stderr.contains("symlink"));
        }
        Ok(())
    });
}

fn legacy_compile_args(path: &Path, tool_root: Option<&Path>) -> CompileArgs {
    CompileArgs {
        path: path.to_path_buf(),
        scope: crate::authoring::CompileScope {
            org: Some("local".to_owned()),
            env: Some("dev".to_owned()),
            tool_root: tool_root.map(Path::to_path_buf),
            ..crate::authoring::CompileScope::default()
        },
        ..CompileArgs::default()
    }
}

fn assert_compile_refusal(path: &Path, tool_root: Option<&Path>, needle: &str) {
    let out = execute_compile(&legacy_compile_args(path, tool_root));
    assert_eq!(out.exit_code, 2, "{needle}: {} {}", out.stdout, out.stderr);
    assert!(out.stderr.contains(needle), "{needle}: {}", out.stderr);
}

#[test]
fn bounded_json_matches_canonical_bytes() {
    crate::test_support::assert_hegel(256, |tc| {
        let text = tc.draw(gs::from_regex(".{0,80}"));
        let limit = tc.draw(gs::integers::<usize>().min_value(1).max_value(149));
        let sample = json!({"payload":text,"2":-0.0,"10":1});
        let expected = format!(r#"{{"2":0,"10":1,"payload":{}}}"#, json!(text));
        let budget = || InvocationBudget::with_limits(100, 100, 1024, 4096, limit);
        let mut buf = Vec::new();
        let mut b = budget();
        let mut writer = BoundedJsonWriter::new("output", &mut buf, &mut b);
        let result = super::fs_io::write_canonical_json_value(&mut writer, &sample);
        assert_eq!(result.is_ok(), expected.len() <= limit);
        assert!(buf.len() <= limit);
        if result.is_ok() {
            assert_eq!(buf, expected.as_bytes());
        }
        let mut array = BoundedJsonArray::new();
        let mut b = budget();
        let actual = array
            .push_value("test", &sample, &mut b)
            .and_then(|()| array.finish("test", &mut b));
        let expected = format!("[{expected}]\n");
        assert_eq!(actual.ok(), (expected.len() <= limit).then_some(expected));
        let big = json!({"big":9_007_199_254_740_993_u64});
        for value in [json!({"__proto__":text}), big] {
            let (mut array, mut fresh) = (BoundedJsonArray::new(), InvocationBudget::new());
            assert!(array.push_value("invalid", &value, &mut fresh).is_err());
        }
        Ok(())
    });
}
