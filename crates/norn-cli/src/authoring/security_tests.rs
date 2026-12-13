//! Security, resource-budget, zero-CI ABI, and manifest source regression tests
//! for native Rust authoring commands in `norn-cli`.

use crate::test_support::{TempWorkspace, tools_norn_ts_root};
use norn_testkit::hegel::generators as gs;
use std::path::Path;
use std::sync::Arc;

use serde_json::{Value, json};

use super::atomic_io::write_file_atomic;
use super::fs_io::{BoundedJsonArray, BoundedJsonWriter, InvocationBudget, is_formattable_file};
use super::tests::check_source;
use super::trusted_dir::TrustedDir;
use super::zero_ci::find_norn_app_root_from_dir_with_limit;
use super::{AuthoringFailure as F, CompileArgs, compile_path_to_json, execute_compile};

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

#[cfg(unix)]
#[test]
fn atomic_writes_cannot_cross_links() {
    crate::test_support::assert_hegel(12, |tc| {
        let values = tc.draw(gs::vecs(gs::from_regex(".{1,50}")).min_size(2).max_size(5));
        use std::os::unix::fs::symlink;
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

#[cfg(unix)]
#[test]
fn zero_ci_fails_closed_on_github_symlinks_and_non_dir_workflows() {
    crate::test_support::assert_hegel(3, |tc| {
        let generated = tc.draw(gs::from_regex("src[a-z]{4}"));
        use std::os::unix::fs::symlink;
        let scratch = TempWorkspace::new("zero-ci-edge")?;
        let decoy = TempWorkspace::new("zero-ci-decoy")?;
        let manifest = manifest_json("edge-app", &[generated.as_str()], true);
        scratch.write("norn.json", &manifest)?;
        scratch.write(&format!("{generated}/app.ts"), "export const x = 1\n")?;
        let check = |needle: &str| {
            let out = check_source(scratch.path(), None, None, false, None);
            assert_eq!((out.exit_code, out.stdout.as_str()), (2, ""));
            assert!(out.stderr.contains(needle), "{needle}: {}", out.stderr);
        };
        symlink(decoy.path(), scratch.path().join(".github"))?;
        check("symlink");
        std::fs::remove_file(scratch.path().join(".github"))?;
        scratch.write(".github/workflows", "not a directory\n")?;
        check("not a directory");
        std::fs::remove_file(scratch.path().join(".github/workflows"))?;
        symlink(decoy.path(), scratch.path().join(".github/workflows"))?;
        check("symlink");
        std::fs::remove_dir_all(scratch.path().join(".github"))?;
        scratch.write(".github", "regular file masquerading as .github\n")?;
        check("not a directory");
        Ok(())
    });
}

#[test]
fn zero_ci_ancestor_search_fails_closed_on_depth_limit_and_non_regular_manifest() {
    crate::test_support::assert_hegel(3, |tc| {
        let generated = tc.draw(gs::from_regex("a/b/[a-z]{3,8}"));
        let scratch = TempWorkspace::new("zero-ci-depth")?;
        let nested = scratch.path().join(generated.as_str());
        std::fs::create_dir_all(&nested)?;
        let nested_dir = TrustedDir::open(&nested)?;
        let depth = find_norn_app_root_from_dir_with_limit(&nested_dir, 1, None);
        assert_err_contains(depth, "exceeded 1 levels");
        std::fs::create_dir_all(scratch.path().join("a/b/norn.json"))?;
        let non_reg = find_norn_app_root_from_dir_with_limit(&nested_dir, 4, None);
        assert_err_contains(non_reg, "not a regular file");
        Ok(())
    });
}

#[test]
fn compile_rejects_bad_manifest_sources_and_symlinks() {
    crate::test_support::assert_hegel(3, |tc| {
        let generated = tc.draw(gs::from_regex("src/p[a-z]{4}[.]ts"));
        let (ts_root, g) = (tools_norn_ts_root(), generated.as_str());
        for (tag, file, src, need_ts, needle) in [
            ("bad-file", g, g, true, "not a directory"),
            (
                "bad-json",
                "definitions/core/junk.json",
                "definitions/core",
                true,
                "unsupported JSON source",
            ),
            ("junk", "src/.DS_Store", "src", false, "unsupported file"),
        ] {
            let ws = TempWorkspace::new(tag)?;
            ws.write(file, r#"{"hello":"world"}"#)?;
            ws.write("norn.json", &manifest_json(tag, &[src], false))?;
            assert_compile_refusal(ws.path(), need_ts.then_some(ts_root.as_path()), needle);
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            let outside = TempWorkspace::new("manifest-outside")?;
            let target = outside.write("evil.ts", "export const x = 1\n")?;
            let dir_sym = TempWorkspace::new("manifest-symlink")?;
            symlink(outside.path(), dir_sym.path().join("src"))?;
            dir_sym.write("norn.json", &manifest_json("es", &["src"], false))?;
            let file_sym = TempWorkspace::new("hidden-symlink")?;
            file_sym.write("src/ok.ts", "export const x = 1\n")?;
            symlink(&target, file_sym.path().join("src/.hidden.ts"))?;
            file_sym.write("norn.json", &manifest_json("hs", &["src"], false))?;
            let link = outside.path().join(generated.replace('/', "_"));
            symlink(&target, &link)?;
            for path in [dir_sym.path(), file_sym.path(), link.as_path()] {
                assert_compile_refusal(path, None, "symlink");
            }
            let formatted = super::tests::fmt(true, &link);
            assert!(formatted.exit_code == 2 && formatted.stderr.contains("symlink"));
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
fn ts_directory_compile_charges_single_read_budget_and_resolves_imports() {
    crate::test_support::assert_hegel(3, |tc| {
        let generated = tc.draw(gs::integers::<usize>().min_value(1).max_value(1023));
        let (ts_root, scratch) = (tools_norn_ts_root(), TempWorkspace::new("ts-single-read")?);
        let billing = "import { Norn } from \"@norn/authoring\"\nexport const loadInvoice = Norn.fn<{ readonly invoiceId: string }, { readonly id: string }>({ id: \"billing.load_invoice\", version: \"1.0.0\" })\n";
        let charge = "import { Norn } from \"@norn/authoring\"\nexport const chargeCard = Norn.fn<{ readonly invoiceId: string }, { readonly receiptId: string }>({ id: \"billing.charge_card\", version: \"1.0.0\" })\n";
        let seq = "import { Effect } from \"effect\"; import { Norn } from \"@norn/authoring\"; import { loadInvoice } from \"./billing\"; import { chargeCard } from \"./support/charge\";\nexport default Norn.flow({ id: \"billing.sequence\", version: \"1.0.0\" }, Effect.gen(function* () { const invoice = yield* Norn.perform(\"load\", loadInvoice, { invoiceId: \"inv-1\" }); const receipt = yield* Norn.perform(\"charge\", chargeCard, { invoiceId: invoice.id }); return { invoice: invoice.id, receipt: receipt.receiptId }; }))\n";
        let billing = &format!("{billing}{}", " ".repeat(generated));
        scratch.write("billing.ts", billing)?;
        scratch.write("support/charge.ts", charge)?;
        scratch.write("sequence.ts", seq)?;
        let lens = [billing.as_str(), charge, seq].map(str::len);
        let expected = u64::try_from(lens.iter().sum::<usize>())?;
        let mut budget = InvocationBudget::with_limits(4, 3, 65_536, expected, 65_536);
        let (dir, root) = (scratch.path(), Some(ts_root.as_path()));
        let compiled = compile_path_to_json(dir, "local", "dev", false, root, None, &mut budget);
        let compiled = compiled.map_err(|(F::Diagnostics(e) | F::Io(e))| e)?;
        let used = (budget.scanned_entries(), budget.bytes_read());
        assert_eq!(used, (4, expected));
        let parsed: Value = serde_json::from_str(&compiled)?;
        let items = parsed.as_array().ok_or("expected JSON artifact array")?;
        let mut ids: Vec<_> = items.iter().map(|i| i["artifactId"].as_str()).collect();
        ids.sort_unstable();
        let (run, rule) = ("billing.SequenceRun.entity", "billing.sequence.flow.rule");
        assert_eq!(ids, [Some(run), Some(rule)]);
        Ok(())
    });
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
