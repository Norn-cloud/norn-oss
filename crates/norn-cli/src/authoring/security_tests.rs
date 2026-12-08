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

#[cfg(unix)]
#[test]
fn write_file_atomic_refuses_symlink_parent_and_symlink_final_component() -> TestResult {
    use std::os::unix::fs::symlink;
    let (scratch, outside) = (
        TempWorkspace::new("atomic-symlink")?,
        TempWorkspace::new("atomic-outside")?,
    );
    let secret = outside.write("secret.txt", "original")?;
    let (link_dir, link_file) = (
        scratch.path().join("linked-dir"),
        scratch.path().join("linked-file.txt"),
    );
    symlink(outside.path(), &link_dir)?;
    symlink(&secret, &link_file)?;
    for target in [link_dir.join("secret.txt"), link_file] {
        assert_err_contains(write_file_atomic(&target, "pwned"), "symlink");
        assert_eq!(std::fs::read_to_string(&secret)?, "original");
    }
    let real_file = scratch.path().join("sub/real.txt");
    std::fs::create_dir_all(scratch.path().join("sub"))?;
    for v in ["v1", "v2"] {
        write_file_atomic(&real_file, v)?;
        assert_eq!(std::fs::read_to_string(&real_file)?, v);
    }
    Ok(())
}

#[test]
fn invocation_budget_enforces_scanned_entry_cap_and_shared_byte_cap() -> TestResult {
    let scratch = TempWorkspace::new("budget")?;
    for idx in 0..6_usize {
        scratch.write(&format!("noise_{idx}.txt"), "ignored-by-filter")?;
    }
    let dir = Arc::new(TrustedDir::open(scratch.path())?);
    let mut scan = InvocationBudget::with_limits(4, 100, 1024, 4096, 4096);
    assert_err_contains(
        dir.walk_files_pinned(is_formattable_file, &mut scan),
        "entry invocation limit",
    );
    assert_eq!(scan.scanned_entries(), 4);
    let multi = TempWorkspace::new("budget-bytes")?;
    multi.write("first_batch/a.ts", "export const a = '1234567890';\n")?;
    multi.write("second_batch/b.ts", "export const b = '1234567890';\n")?;
    let root = TrustedDir::open(multi.path())?;
    let first = root.open_subdir_rel(Path::new("first_batch"))?;
    let second = root.open_subdir_rel(Path::new("second_batch"))?;
    let mut bytes = InvocationBudget::with_limits(100, 100, 64, 45, 4096);
    assert_eq!(first.scan_top_level(&mut bytes)?.files.len(), 1);
    assert_eq!(bytes.bytes_read(), 31);
    assert_err_contains(second.scan_top_level(&mut bytes), "byte read limit");
    Ok(())
}

#[cfg(unix)]
#[test]
fn zero_ci_fails_closed_on_github_symlinks_and_non_dir_workflows() -> TestResult {
    use std::os::unix::fs::symlink;
    let (scratch, decoy) = (
        TempWorkspace::new("zero-ci-edge")?,
        TempWorkspace::new("zero-ci-decoy")?,
    );
    scratch.write("norn.json", &manifest_json("edge-app", &["src"], true))?;
    scratch.write("src/app.ts", "export const x = 1\n")?;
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
}

#[test]
fn zero_ci_ancestor_search_fails_closed_on_depth_limit_and_non_regular_manifest() -> TestResult {
    let scratch = TempWorkspace::new("zero-ci-depth")?;
    let nested = scratch.path().join("a/b/c");
    std::fs::create_dir_all(&nested)?;
    let nested_dir = TrustedDir::open(&nested)?;
    let depth = find_norn_app_root_from_dir_with_limit(&nested_dir, 1, None);
    assert_err_contains(depth, "exceeded 1 levels");
    std::fs::create_dir_all(scratch.path().join("a/b/norn.json"))?;
    let non_reg = find_norn_app_root_from_dir_with_limit(&nested_dir, 4, None);
    assert_err_contains(non_reg, "not a regular file");
    Ok(())
}

#[test]
fn bounded_json_writer_aborts_mid_serialization_before_exceeding_limit() {
    let mut budget = InvocationBudget::with_limits(100, 100, 1024, 4096, 32);
    let mut buf = Vec::new();
    let big = json!({"artifactId":"demo.Large.entity","payload":"abcdefghijklmnopqrstuvwxyz0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ"});
    let res = {
        let mut w = BoundedJsonWriter::new("test output", &mut buf, &mut budget);
        super::fs_io::write_canonical_json_value(&mut w, &big)
    };
    assert_err_contains(res, "output limit");
    assert!(buf.len() <= 32, "buffer exceeded 32 bytes: {}", buf.len());
    let mut ab = InvocationBudget::with_limits(100, 100, 1024, 4096, 24);
    let push = BoundedJsonArray::new().push_value("test array", &big, &mut ab);
    assert_err_contains(push, "output limit");
}

#[test]
fn compile_rejects_bad_manifest_sources_and_symlinks() -> TestResult {
    let ts_root = tools_norn_ts_root();
    for (tag, file, body, src, need_ts, needle) in [
        (
            "bad-file",
            "src/product.ts",
            "export const x = 1\n",
            "src/product.ts",
            true,
            "not a directory",
        ),
        (
            "bad-json",
            "definitions/core/junk.json",
            r#"{"hello":"world"}"#,
            "definitions/core",
            true,
            "unsupported JSON source",
        ),
        (
            "hidden-junk",
            "src/.DS_Store",
            "junk\n",
            "src",
            false,
            "unsupported file",
        ),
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
}

fn legacy_compile_args(path: &Path, tool_root: Option<&Path>) -> CompileArgs {
    CompileArgs {
        path: path.to_path_buf(),
        scope: crate::authoring::CompileScope {
            org: Some("local".to_owned()),
            env: Some("dev".to_owned()),
            forbid_unsafe_zen: false,
            tool_root: tool_root.map(Path::to_path_buf),
        },
        out: None,
        metadata: crate::authoring::PackMetadataArgs::default(),
        modules: None,
        allow_empty: false,
        max_expansion_work: None,
    }
}

fn assert_compile_refusal(path: &Path, tool_root: Option<&Path>, needle: &str) {
    let out = execute_compile(&legacy_compile_args(path, tool_root));
    assert_eq!(out.exit_code, 2, "{needle}: {} {}", out.stdout, out.stderr);
    assert!(out.stderr.contains(needle), "{needle}: {}", out.stderr);
}

#[test]
fn ts_directory_compile_charges_single_read_budget_and_resolves_imports() -> TestResult {
    let (ts_root, scratch) = (tools_norn_ts_root(), TempWorkspace::new("ts-single-read")?);
    let billing = "import { Norn } from \"@norn/authoring\"\nexport const loadInvoice = Norn.fn<{ readonly invoiceId: string }, { readonly id: string }>({ id: \"billing.load_invoice\", version: \"1.0.0\" })\n";
    let charge = "import { Norn } from \"@norn/authoring\"\nexport const chargeCard = Norn.fn<{ readonly invoiceId: string }, { readonly receiptId: string }>({ id: \"billing.charge_card\", version: \"1.0.0\" })\n";
    let seq = "import { Effect } from \"effect\"; import { Norn } from \"@norn/authoring\"; import { loadInvoice } from \"./billing\"; import { chargeCard } from \"./support/charge\";\nexport default Norn.flow({ id: \"billing.sequence\", version: \"1.0.0\" }, Effect.gen(function* () { const invoice = yield* Norn.perform(\"load\", loadInvoice, { invoiceId: \"inv-1\" }); const receipt = yield* Norn.perform(\"charge\", chargeCard, { invoiceId: invoice.id }); return { invoice: invoice.id, receipt: receipt.receiptId }; }))\n";
    scratch.write("billing.ts", billing)?;
    scratch.write("support/charge.ts", charge)?;
    scratch.write("sequence.ts", seq)?;
    let expected = u64::try_from(billing.len() + charge.len() + seq.len())?;
    let mut budget = InvocationBudget::with_limits(4, 3, 65_536, expected, 65_536);
    let compiled = compile_path_to_json(
        scratch.path(),
        "local",
        "dev",
        false,
        Some(&ts_root),
        None,
        &mut budget,
    )
    .map_err(|e| match e {
        AuthoringFailure::Diagnostics(d) => format!("unexpected TS diagnostics: {d}"),
        AuthoringFailure::Io(m) => m,
    })?;
    assert_eq!(
        (budget.scanned_entries(), budget.bytes_read()),
        (4, expected)
    );
    let parsed: Value = serde_json::from_str(&compiled)?;
    let items = parsed.as_array().ok_or("expected JSON artifact array")?;
    let mut ids: Vec<_> = items
        .iter()
        .filter_map(|i| i.get("artifactId").and_then(Value::as_str))
        .collect();
    ids.sort_unstable();
    assert_eq!(
        ids,
        vec!["billing.SequenceRun.entity", "billing.sequence.flow.rule"]
    );
    Ok(())
}

#[test]
fn bounded_json_array_emits_canonical_json_with_sorted_keys_and_zero_norm() -> TestResult {
    let (mut budget, mut array) = (InvocationBudget::new(), BoundedJsonArray::new());
    let sample = json!({"b":{"z":-0.0,"a":1.0},"a":1e21,"10":1.0,"2":1,"01":-0.0,"0":-0.0});
    array.push_value("canonical test", &sample, &mut budget)?;
    assert_eq!(
        array.finish("canonical test", &mut budget)?,
        "[{\"0\":0,\"2\":1,\"10\":1,\"01\":0,\"a\":1e+21,\"b\":{\"a\":1,\"z\":0}}]\n"
    );
    for (label, value, needle) in [
        ("proto test", json!({ "__proto__": 1 }), "__proto__"),
        (
            "int test",
            json!({ "big": 9_007_199_254_740_993_u64 }),
            "safe integer",
        ),
    ] {
        let mut b = InvocationBudget::new();
        assert_err_contains(
            BoundedJsonArray::new().push_value(label, &value, &mut b),
            needle,
        );
    }
    Ok(())
}
