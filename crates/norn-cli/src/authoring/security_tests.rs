//! Security, resource-budget, zero-CI ABI, and manifest source regression tests
//! for native Rust authoring commands in `norn-cli`.

use crate::test_support::{TempWorkspace, tools_norn_ts_root};
use std::error::Error;
use std::path::Path;
use std::sync::Arc;

use serde_json::{Value, json};

use super::atomic_io::write_file_atomic;
use super::fs_io::{BoundedJsonArray, BoundedJsonWriter, InvocationBudget, is_formattable_file};
use super::trusted_dir::TrustedDir;
use super::zero_ci::find_norn_app_root_from_dir_with_limit;
use super::{
    AuthoringFailure, CheckSourceRequest, CompileArgs, compile_path_to_json, execute_check_source,
    execute_compile,
};

type TestResult = Result<(), Box<dyn Error>>;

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

proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(12))]
    #[cfg(unix)]
    #[test]
    fn atomic_writes_cannot_cross_links(values in proptest::collection::vec(".{1,50}",2..6)) {
        use std::os::unix::fs::symlink;
        let scratch = TempWorkspace::new("atomic")?;
        let outside = TempWorkspace::new("outside")?;
        let secret = outside.write("secret.txt","original").map_err(|e|proptest::test_runner::TestCaseError::fail(e.to_string()))?;
        let dir = scratch.path().join("dir");
        let link = scratch.path().join("link");
        symlink(outside.path(),&dir)?;
        symlink(&secret,&link)?;
        let real = scratch.path().join("file");
        for value in values {
            for target in [dir.join("secret.txt"),link.clone()] {
                assert_err_contains(write_file_atomic(&target,&value),"symlink");
                assert_eq!(std::fs::read_to_string(&secret)?,"original");
            }
            write_file_atomic(&real,&value).map_err(proptest::test_runner::TestCaseError::fail)?;
            assert_eq!(std::fs::read_to_string(&real)?,value);
        }
    }

    #[test]
    fn invocation_budget_is_shared(limit in 1_usize..12, bytes in 31_u64..62) {
        let scratch = TempWorkspace::new("budget")?;
        for i in 0..=limit {
            scratch.write(&format!("noise_{i}.txt"),"ignored").map_err(|e|proptest::test_runner::TestCaseError::fail(e.to_string()))?;
        }
        let dir = Arc::new(TrustedDir::open(scratch.path()).map_err(proptest::test_runner::TestCaseError::fail)?);
        let mut scan = InvocationBudget::with_limits(limit,100,1024,4096,4096);
        assert_err_contains(dir.walk_files_pinned(is_formattable_file,&mut scan),"entry invocation limit");
        assert_eq!(scan.scanned_entries(),limit);
        let mut budget = InvocationBudget::with_limits(100,100,64,bytes,4096);
        for subdir in ["first","second"] {
            scratch.write(&format!("{subdir}/a.ts"),&"x".repeat(31)).map_err(|e|proptest::test_runner::TestCaseError::fail(e.to_string()))?;
            let result = dir.open_subdir_rel(Path::new(subdir)).map_err(proptest::test_runner::TestCaseError::fail)?.scan_top_level(&mut budget);
            if subdir=="first" { assert_eq!(result.map_err(proptest::test_runner::TestCaseError::fail)?.files.len(),1); assert_eq!(budget.bytes_read(),31); }
            else { assert_err_contains(result,"byte read limit"); }
        }
    }
}

proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(3))]
    #[cfg(unix)]
    #[test]
    fn zero_ci_fails_closed_on_github_symlinks_and_non_dir_workflows(generated in "src[a-z]{4}") {
        let check = || -> TestResult {
            use std::os::unix::fs::symlink;
            let (scratch, decoy) = (TempWorkspace::new("zero-ci-edge")?, TempWorkspace::new("zero-ci-decoy")?);
            scratch.write("norn.json", &manifest_json("edge-app", &[generated.as_str()], true))?;
            scratch.write(&format!("{generated}/app.ts"), "export const x = 1\n")?;
            let req = CheckSourceRequest {
                source: scratch.path(),
                context: None,
                base: &[],
                scope: crate::authoring::ExplicitScope::default(),
                forbid_unsafe_zen: false,
                tool_root: None,
                boundary_root: None,
            };
            let check = |needle: &str| {
                let out = execute_check_source(&req);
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
        };
        check().expect("boundary law");
    }
    #[test]
    fn zero_ci_ancestor_search_fails_closed_on_depth_limit_and_non_regular_manifest(generated in "a/b/[a-z]{3,8}") {
        let check = || -> TestResult {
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
        };
        check().expect("boundary law");
    }
    #[test]
    fn compile_rejects_bad_manifest_sources_and_symlinks(generated in "src/p[a-z]{4}[.]ts") {
        let check = || -> TestResult {
            let ts_root = tools_norn_ts_root();
            for (tag, file, body, src, need_ts, needle) in [
                ("bad-file", generated.as_str(), "export const x = 1\n", generated.as_str(), true, "not a directory"),
                (
                    "bad-json",
                    "definitions/core/junk.json",
                    r#"{"hello":"world"}"#,
                    "definitions/core",
                    true,
                    "unsupported JSON source",
                ),
                ("hidden-junk", "src/.DS_Store", "junk\n", "src", false, "unsupported file"),
            ] {
                let ws = TempWorkspace::new(tag)?;
                ws.write(file, body)?;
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
                for ws in [&dir_sym, &file_sym] {
                    assert_compile_refusal(ws.path(), None, "symlink");
                }
            }
            Ok(())
        };
        check().expect("boundary law");
    }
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

proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(3))]
    #[test]
    fn ts_directory_compile_charges_single_read_budget_and_resolves_imports(generated in 1_usize..1024) {
        let check = || -> TestResult {
            let (ts_root, scratch) = (tools_norn_ts_root(), TempWorkspace::new("ts-single-read")?);
            let billing = "import { Norn } from \"@norn/authoring\"\nexport const loadInvoice = Norn.fn<{ readonly invoiceId: string }, { readonly id: string }>({ id: \"billing.load_invoice\", version: \"1.0.0\" })\n";
            let charge = "import { Norn } from \"@norn/authoring\"\nexport const chargeCard = Norn.fn<{ readonly invoiceId: string }, { readonly receiptId: string }>({ id: \"billing.charge_card\", version: \"1.0.0\" })\n";
            let seq = "import { Effect } from \"effect\"; import { Norn } from \"@norn/authoring\"; import { loadInvoice } from \"./billing\"; import { chargeCard } from \"./support/charge\";\nexport default Norn.flow({ id: \"billing.sequence\", version: \"1.0.0\" }, Effect.gen(function* () { const invoice = yield* Norn.perform(\"load\", loadInvoice, { invoiceId: \"inv-1\" }); const receipt = yield* Norn.perform(\"charge\", chargeCard, { invoiceId: invoice.id }); return { invoice: invoice.id, receipt: receipt.receiptId }; }))\n";
            let billing = &format!("{billing}{}", " ".repeat(generated));
            scratch.write("billing.ts", billing)?;
            scratch.write("support/charge.ts", charge)?;
            scratch.write("sequence.ts", seq)?;
            let expected = u64::try_from(billing.len().saturating_add(charge.len()).saturating_add(seq.len()))?;
            let mut budget = InvocationBudget::with_limits(4, 3, 65_536, expected, 65_536);
            let compiled = compile_path_to_json(scratch.path(), "local", "dev", false, Some(&ts_root), None, &mut budget)
                .map_err(|e| match e {
                    AuthoringFailure::Diagnostics(d) => format!("unexpected TS diagnostics: {d}"),
                    AuthoringFailure::Io(m) => m,
            })?;
            assert_eq!((budget.scanned_entries(), budget.bytes_read()), (4, expected));
            let parsed: Value = serde_json::from_str(&compiled)?;
            let items = parsed.as_array().ok_or("expected JSON artifact array")?;
            let mut ids: Vec<_> = items.iter().filter_map(|i| i.get("artifactId").and_then(Value::as_str)).collect();
            ids.sort_unstable();
            assert_eq!(ids, vec!["billing.SequenceRun.entity", "billing.sequence.flow.rule"]);
            Ok(())
        };
        check().expect("boundary law");
    }
}

proptest::proptest! {
    #[test]
    fn bounded_json_matches_canonical_bytes(text in ".{0,80}", limit in 1_usize..150) {
        let sample = json!({"payload":text,"2":-0.0,"10":1});
        let expected = format!(r#"{{"2":0,"10":1,"payload":{}}}"#,json!(text));
        let budget = ||InvocationBudget::with_limits(100,100,1024,4096,limit);
        let mut buf = Vec::new();
        let mut b = budget();
        let mut writer = BoundedJsonWriter::new("output",&mut buf,&mut b);
        let result = super::fs_io::write_canonical_json_value(&mut writer,&sample);
        assert_eq!(result.is_ok(),expected.len()<=limit);
        assert!(buf.len()<=limit);
        if result.is_ok() { assert_eq!(buf,expected.as_bytes()); }
        let mut array = BoundedJsonArray::new();
        let mut b = budget();
        let actual = array.push_value("test",&sample,&mut b).and_then(|()|array.finish("test",&mut b));
        let expected = format!("[{expected}]\n");
        assert_eq!(actual.ok(),(expected.len()<=limit).then_some(expected));
        for value in [json!({"__proto__":text}), json!({"big":9_007_199_254_740_993_u64})] {
            assert!(BoundedJsonArray::new().push_value("invalid",&value,&mut InvocationBudget::new()).is_err());
        }
    }
}
