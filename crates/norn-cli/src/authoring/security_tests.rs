use crate::test_support::{TempWorkspace, tools_norn_ts_root};
use norn_testkit::hegel::generators as gs;
use std::collections::BTreeSet;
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

fn unanchored_manifest(name: &str, sources: &[&str]) -> String {
    manifest_json(name, sources, false).replacen('{', r#"{"strictAnchoring":false,"#, 1)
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
        ws.write("lib/copy.ts", "const copy = <T>(v: T): T => structuredClone(v)\nconst rows: Record<string, unknown> = {}")?;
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
        ws.write(
            "web/view.tsx",
            "const app = <label>Allowed</label>; // explanation",
        )?;
        for mode in 0..3 {
            args.source_input.source = (mode == 1).then(|| entry.clone());
            args.artifact_input.artifacts = (mode == 2).then(|| artifacts.clone());
            let result = run(&args);
            assert_eq!(result.exit_code, 1, "{result:?}");
            for expected in pipelines.into_iter().chain([
                ".hidden/ui.ts",
                "web/package.json",
                "tools/target/ui.ts",
                "web/view.tsx",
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

#[test]
fn build_tools_are_found_as_commands_not_as_text() {
    for (script, expected) in [
        ("cargo build", true),
        ("cd engine && cargo", true),
        ("RUST_LOG=info /usr/bin/cargo test", true),
        ("docker compose up", true),
        ("docker-compose up", true),
        ("sudo podman run app", true),
        ("sh -c 'make all'", true),
        ("norn check; make", true),
        ("norn check --source packs/air-cargo --json", false),
        ("norn test scenarios/docker now", false),
        ("echo \"make it\"", false),
        ("cargo-free run", false),
        ("", false),
    ] {
        let found = super::project::runs_build_tool(script);
        assert_eq!(found, expected, "{script}");
    }
}

#[test]
fn project_layout_names_every_separate_stack_file() {
    crate::test_support::assert_hegel(1, |_tc| {
        let ws = TempWorkspace::new("separate-stack")?;
        ws.write("norn.json", &manifest_json("demo", &["src"], false))?;
        for (file, content) in [
            ("docs/Dockerfile.md", "FROM scratch"),
            ("config/compose.json", "{}"),
            ("lib/express.ts", "export { route } from './pg'"),
            ("app/package.json", r#"{"scripts":{"check":"norn check"}}"#),
        ] {
            ws.write(file, content)?;
        }
        let separate = [
            ("infra/Dockerfile", "", "NORN-PROJECT-CI"),
            ("infra/Dockerfile.release", "", "NORN-PROJECT-CI"),
            ("infra/Containerfile", "", "NORN-PROJECT-CI"),
            ("infra/docker-compose.yml", "", "NORN-PROJECT-CI"),
            ("compose.yaml", "", "NORN-PROJECT-CI"),
            ("engine/Cargo.toml", "", "NORN-PROJECT-CI"),
            ("engine/src/main.rs", "", "NORN-PROJECT-CI"),
            ("Makefile", "", "NORN-PROJECT-CI"),
            ("justfile", "", "NORN-PROJECT-CI"),
            ("Taskfile.yml", "", "NORN-PROJECT-CI"),
            ("engine/go.mod", "", "NORN-PROJECT-CI"),
            (
                "engine/package.json",
                r#"{"scripts":{"build":"cargo build"},"devDependencies":{"prisma":"6"}}"#,
                "NORN-PROJECT-CI",
            ),
            ("engine/package.json", "", "NORN-PROJECT-STACK"),
            ("jobs/load.py", "", "NORN-PROJECT-STACK"),
            ("jobs/study.ipynb", "", "NORN-PROJECT-STACK"),
            ("jobs/pyproject.toml", "", "NORN-PROJECT-STACK"),
            ("jobs/requirements.txt", "", "NORN-PROJECT-STACK"),
            (
                "host/store.ts",
                "import { Database } from 'bun:sqlite'",
                "NORN-PROJECT-STACK",
            ),
            (
                "server/store.ts",
                "import Database from 'better-sqlite3'",
                "NORN-PROJECT-STACK",
            ),
            (
                "server/main.mjs",
                "import express from 'express'",
                "NORN-PROJECT-STACK",
            ),
            ("web/plain.tsx", "export const a = 1", "NORN-PROJECT-UI"),
            ("web/about.html", "", "NORN-PROJECT-UI"),
            ("view/app.forma", "", "NORN-PROJECT-UI"),
            ("view/card.contract", "", "NORN-PROJECT-UI"),
        ];
        let mut written = BTreeSet::new();
        for (file, content, _) in separate {
            if written.insert(file) {
                ws.write(file, content)?;
            }
        }
        let mut manifest: serde_json::Value =
            serde_json::from_str(&manifest_json("demo", &["src"], false))?;
        for (renderer, exempt) in [
            (json!(null), false),
            (json!(false), false),
            (json!(true), true),
        ] {
            manifest["renderer"] = renderer;
            ws.write("norn.json", &manifest.to_string())?;
            let result = crate::run_check_args_confined(&crate::CheckArgs::default(), ws.path());
            assert_eq!(result.exit_code, 1, "{result:?}");
            let report: serde_json::Value = serde_json::from_str(&result.stdout)?;
            let found: BTreeSet<_> = report["diagnostics"]
                .as_array()
                .ok_or("missing layout findings")?
                .iter()
                .filter_map(|row| Some((row["file"].as_str()?, row["code"].as_str()?)))
                .collect();
            let expected: BTreeSet<_> = separate
                .iter()
                .filter(|(file, ..)| {
                    !(exempt && (file.starts_with("view/") || file.starts_with("host/")))
                })
                .map(|&(file, _, code)| (file, code))
                .collect();
            assert_eq!(found, expected);
        }
        manifest["renderer"] = json!("yes");
        ws.write("norn.json", &manifest.to_string())?;
        let invalid = crate::run_check_args_confined(&crate::CheckArgs::default(), ws.path());
        assert_eq!(invalid.exit_code, 2, "{invalid:?}");
        assert!(invalid.stderr.contains("`renderer` must be a boolean"));
        Ok(())
    });
}

fn assert_source_finding(
    output: &super::CommandOutput,
    code: &str,
    suffix: &str,
) -> serde_json::Result<()> {
    assert_eq!(output.exit_code, 1, "{output:?}");
    let doc: serde_json::Value = serde_json::from_str(&output.stdout)?;
    let found = doc["failures"].as_array().is_some_and(|failures| {
        failures.iter().any(|failure| {
            failure["file"]
                .as_str()
                .is_some_and(|path| path.ends_with(suffix))
                && failure["diagnostics"]
                    .as_array()
                    .is_some_and(|items| items.iter().any(|item| item["code"] == code))
        })
    });
    assert!(found, "expected {code} at {suffix}: {doc}");
    Ok(())
}

#[test]
fn project_receipt_survives_relocation_and_matches_cell_compilation() {
    crate::test_support::assert_hegel(1, |_tc| {
        let mut prior = None;
        for dir in ["first", "relocated"] {
            let ws = TempWorkspace::new(dir)?;
            ws.write("norn.json", &manifest_json("demo", &["src"], false))?;
            ws.write(
                "src/domain.ts",
                include_str!("../../../../fixtures/examples/purchase-requests/src/purchasing.ts"),
            )?;
            let compiled = execute_compile(&CompileArgs {
                path: ws.path().to_path_buf(),
                ..Default::default()
            });
            assert_eq!(compiled.exit_code, 0, "{compiled:?}");
            let cell = super::compile_source_to_json(ws.path(), "local", "dev", false, None)
                .map_err(|failure| format!("{:?}", failure.into_output()))?;
            assert_eq!(cell, compiled.stdout);
            let out = ws.write("build/out.json", &cell)?;
            let mut args = crate::CheckArgs::default();
            args.artifact_input.foundation.foundation = true;
            for mode in 0..3 {
                args.source_input.source = (mode == 1).then(|| ws.path().to_path_buf());
                args.artifact_input.artifacts = (mode == 2).then(|| out.clone());
                let result = crate::run_check_args_confined(&args, ws.path());
                assert_eq!(result.exit_code, 0, "{result:?}");
                let report: serde_json::Value = serde_json::from_str(&result.stdout)?;
                let receipt = report["receiptSha256"].as_str().ok_or("missing receipt")?;
                assert_eq!(prior.get_or_insert_with(|| receipt.to_owned()), receipt);
            }
        }
        Ok(())
    });
}

#[cfg(unix)]
#[test]
fn distinct_paths_with_one_display_name_never_silently_discard_a_source() {
    crate::test_support::assert_hegel(1, |_tc| {
        let ws = TempWorkspace::new("source-path-collision")?;
        ws.write("src/x/y.json", "[]")?;
        let root = TrustedDir::open(ws.path())?;
        let scan = |paths: [&str; 2]| {
            super::project::scan_sources(
                &root,
                &paths.map(std::path::PathBuf::from),
                &mut InvocationBudget::new(),
            )
        };
        assert_eq!(scan(["src", "src/x"])?.files.len(), 1);
        ws.write(r"src/x\y.json", "[]")?;
        for roots in [["src", "src/x"], ["src/x", "src"]] {
            assert_err_contains(scan(roots), "ambiguous project source path");
        }
        Ok(())
    });
}

#[test]
fn resting_paths_preserve_deadlocks_and_linear_discharges() {
    crate::test_support::assert_hegel(1, |_tc| {
        let source = include_str!("../../tests/fixtures/v2/resting.ts");
        let guarded = source
            .replace("owner: T.text({ maxBytes: 256 })", "disabled: T.bool()")
            .replace("ctx.actor.id === ctx.item.owner", "ctx.item.disabled");
        let idle = guarded.replace("active: ", "locked: ");
        let linear =
            |text: &str| text.replace("implements:", r#"consumption: "linear", implements:"#);
        for (text, deadlock, stranded) in [
            (source.to_owned(), false, false),
            (
                source.replace(r#", endings: { active: "resting" }"#, ""),
                true,
                false,
            ),
            (linear(source), false, true),
            (linear(&idle), false, true),
            (guarded, true, false),
            (idle, false, false),
        ] {
            let ws = TempWorkspace::new("resting-paths")?;
            ws.write("src/switch.ts", &text)?;
            ws.write("norn.json", &manifest_json("switch", &["src"], false))?;
            let mut args = crate::CheckArgs::default();
            args.artifact_input.foundation.foundation = true;
            let checked = crate::run_check_args_confined(&args, ws.path());
            assert_eq!(checked.exit_code, u8::from(stranded), "{checked:?}");
            let report: serde_json::Value = serde_json::from_str(&checked.stdout)?;
            let findings = report["diagnostics"]["diagnostics"]
                .as_array()
                .ok_or("missing diagnostics")?;
            let reported = |code: &str| {
                findings.iter().any(|entry| {
                    entry["code"] == code && entry["artifactId"] == "device.Switch.entity"
                })
            };
            assert_eq!(reported("v2.mc.deadlock"), deadlock, "{findings:?}");
            assert_eq!(reported("v2.mc.stranded_linear"), stranded, "{findings:?}");
        }
        Ok(())
    });
}

#[test]
fn reversed_project_sources_preserve_receipt_and_shared_provenance() {
    crate::test_support::assert_hegel(1, |_tc| {
        let ws = TempWorkspace::new("source-order-provenance")?;
        let alpha = r#"import { Norn, T } from "@norn/authoring/v2"
export const app = Norn.domain({ namespace:"alpha", version:"1.0.0", scope:["org","environment"], access:"alpha.read", timezone:"UTC" })
export const Item = Norn.object(app, { name:"Item", implements:["ext.Auditable"], markings:["shared.secret"], properties:{ code:T.text({maxBytes:32}) } })
export const access = Norn.access(app, { id:"read", roles:["viewer"] })"#;
        let beta = r#"import { Norn, T } from "@norn/authoring/v2"
export const app = Norn.domain({ namespace:"beta", version:"1.0.0", scope:["org","environment"], access:"beta.read", timezone:"UTC" })
export const Record = Norn.object(app, { name:"Record", implements:["ext.Auditable","onlybeta.Marker"], markings:["shared.secret"], properties:{ code:T.text({maxBytes:32}) } })
export const access = Norn.access(app, { id:"read", roles:["viewer"] })"#;
        ws.write("alpha/a.ts", alpha)?;
        ws.write("beta/b.ts", beta)?;
        let mut prior_compiled = None;
        let mut prior_receipt = None;
        for roots in [["alpha", "beta"], ["beta", "alpha"]] {
            ws.write("norn.json", &unanchored_manifest("demo", &roots))?;
            let compiled = execute_compile(&CompileArgs {
                path: ws.path().to_path_buf(),
                ..Default::default()
            });
            assert_eq!(compiled.exit_code, 0, "{compiled:?}");
            assert_eq!(
                prior_compiled.get_or_insert_with(|| compiled.stdout.clone()),
                compiled.stdout.as_str()
            );
            let artifacts: Vec<serde_json::Value> = serde_json::from_str(&compiled.stdout)?;
            let source_of = |id: &str| {
                artifacts
                    .iter()
                    .find(|row| row["artifactId"] == id)
                    .and_then(|row| row["provenance"]["sourcePath"].as_str())
                    .map(str::to_owned)
                    .ok_or_else(|| format!("missing artifact {id}"))
            };
            for (id, expected) in [
                ("alpha.markings.entity", "alpha/a.ts"),
                ("alpha.Item.entity", "alpha/a.ts"),
                ("beta.Record.entity", "beta/b.ts"),
                ("ext.Auditable.entity", "alpha/a.ts"),
                ("onlybeta.Marker.entity", "beta/b.ts"),
            ] {
                assert_eq!(source_of(id)?, expected, "{id} for {roots:?}");
            }
            let mut args = crate::CheckArgs::default();
            args.artifact_input.foundation.foundation = true;
            let checked = crate::run_check_args_confined(&args, ws.path());
            assert_eq!(checked.exit_code, 0, "{checked:?}");
            let report: serde_json::Value = serde_json::from_str(&checked.stdout)?;
            let receipt = report["receiptSha256"].as_str().ok_or("missing receipt")?;
            assert_eq!(
                prior_receipt.get_or_insert_with(|| receipt.to_owned()),
                receipt
            );
        }
        Ok(())
    });
}

#[test]
fn typed_base_packs_preserve_receipt_across_relocation_and_source_order() {
    crate::test_support::assert_hegel(1, |_tc| {
        let alpha = r#"import { Norn, T } from "@norn/authoring/v2"
export const app = Norn.domain({ namespace:"alpha", version:"1.0.0", scope:["org","environment"], access:"alpha.read", timezone:"UTC" })
export const Item = Norn.object(app, { name:"Item", implements:["ext.Auditable"], markings:["shared.secret"], properties:{ code:T.text({maxBytes:32}) } })
export const access = Norn.access(app, { id:"read", roles:["viewer"] })"#;
        let beta = r#"import { Norn, T } from "@norn/authoring/v2"
export const app = Norn.domain({ namespace:"beta", version:"1.0.0", scope:["org","environment"], access:"beta.read", timezone:"UTC" })
export const Record = Norn.object(app, { name:"Record", implements:["ext.Auditable","onlybeta.Marker"], markings:["shared.secret"], properties:{ code:T.text({maxBytes:32}) } })
export const access = Norn.access(app, { id:"read", roles:["viewer"] })"#;
        let child = r#"import { Norn, T } from "@norn/authoring/v2"
export const app = Norn.domain({ namespace:"child", version:"1.0.0", scope:["org","environment"], access:"child.read", timezone:"UTC" })
export const Entry = Norn.object(app, { name:"Entry", extends:"alpha.Item", properties:{ note:T.text({maxBytes:32}) } })
export const access = Norn.access(app, { id:"read", roles:["viewer"] })"#;
        let mut prior_receipt = None;
        for (label, prefix) in [("first", "co"), ("relocated", "nested/deep/co")] {
            let ws = TempWorkspace::new(label)?;
            let app_rel = format!("{prefix}/app");
            let ext_rel = format!("{prefix}/extbase");
            for base_rel in [format!("{app_rel}/base"), ext_rel.clone()] {
                ws.write(&format!("{base_rel}/alpha/a.ts"), alpha)?;
                ws.write(&format!("{base_rel}/beta/b.ts"), beta)?;
            }
            let child_file = ws.write(&format!("{app_rel}/src/child.ts"), child)?;
            let app_dir = ws.path().join(&app_rel);
            let ext_dir = ws.path().join(&ext_rel);
            for roots in [["alpha", "beta"], ["beta", "alpha"]] {
                let base_manifest = unanchored_manifest("base", &roots);
                ws.write(&format!("{app_rel}/base/norn.json"), &base_manifest)?;
                ws.write(&format!("{ext_rel}/norn.json"), &base_manifest)?;
                let with_base_packs = json!({
                    "format": "norn-project/1",
                    "strictAnchoring": false,
                    "name": "app",
                    "sources": ["src"],
                    "basePacks": ["base"],
                    "scope": {"orgId": "local", "environmentId": "dev"},
                })
                .to_string();
                ws.write(&format!("{app_rel}/norn.json"), &with_base_packs)?;
                let mut manifest_args = crate::CheckArgs::default();
                manifest_args.artifact_input.foundation.foundation = true;
                manifest_args.source_input.source = Some(app_dir.clone());
                let manifest_run = crate::run_check_args_confined(&manifest_args, ws.path());
                assert_eq!(manifest_run.exit_code, 0, "{manifest_run:?}");
                let manifest_report: serde_json::Value =
                    serde_json::from_str(&manifest_run.stdout)?;
                let receipt = manifest_report["receiptSha256"]
                    .as_str()
                    .ok_or("missing receipt")?;
                assert_eq!(
                    prior_receipt.get_or_insert_with(|| receipt.to_owned()),
                    receipt
                );
                ws.write(
                    &format!("{app_rel}/norn.json"),
                    &unanchored_manifest("app", &["src"]),
                )?;
                for source in [app_dir.clone(), child_file.clone()] {
                    let mut cli_base_args = crate::CheckArgs::default();
                    cli_base_args.artifact_input.foundation.foundation = true;
                    cli_base_args.artifact_input.base = vec![ext_dir.clone()];
                    cli_base_args.source_input.source = Some(source);
                    let cli_base_run = crate::run_check_args_confined(&cli_base_args, ws.path());
                    assert_eq!(cli_base_run.exit_code, 0, "{cli_base_run:?}");
                    let cli_base_report: serde_json::Value =
                        serde_json::from_str(&cli_base_run.stdout)?;
                    let receipt = cli_base_report["receiptSha256"]
                        .as_str()
                        .ok_or("missing receipt")?;
                    assert_eq!(
                        prior_receipt.get_or_insert_with(|| receipt.to_owned()),
                        receipt
                    );
                }
            }
        }
        Ok(())
    });
}

#[test]
fn shared_imports_resolve_qualified_pins_before_lowering_actions() {
    crate::test_support::assert_hegel(1, |_tc| {
        let ws = TempWorkspace::new("connected-pins")?;
        ws.write("norn.json", &manifest_json("demo", &["src"], false))?;
        ws.write("src/domain.ts", r#"import { Norn } from "@norn/authoring/v2"
export const app = Norn.domain({ namespace:"roster", version:"1.0.0", scope:["org","environment"], access:"roster.read", timezone:"UTC" })"#)?;
        let action = r#"import { Norn, E } from "@norn/authoring/v2"
import { app } from "./domain.ts"
export const future = Norn.refusal(app,{code:"future"})
export const check = Norn.action(app, {
  id:"check", pins:{ shift:"roster.Shift" }, refusal:[future],
  decide:(ctx)=>({ refuse:[Norn.refuseIf(E.orElse(ctx.shift.start,ctx.today)>ctx.today,future)], write:{} }),
})
export const access = Norn.access(app,{id:"read",grants:{worker:[check]}})"#;
        ws.write("src/a-action.ts", action)?;
        ws.write("src/z-object.ts", r#"import { Norn, T } from "@norn/authoring/v2"
import { app } from "./domain.ts"
export const Shift = Norn.object(app, { name:"Shift", implements:["core.Process"], properties:{ start:T.option(T.date()) } })"#)?;
        let mut args = crate::CheckArgs::default();
        args.artifact_input.foundation.foundation = true;
        let run = || crate::run_check_args_confined(&args, ws.path());
        let accepted = run();
        assert_eq!(accepted.exit_code, 0, "{accepted:?}");
        ws.write(
            "src/a-action.ts",
            &action.replace("ctx.shift.start", "ctx.shift.missing"),
        )?;
        assert_source_finding(&run(), "NORN-V2-NAME", "src/a-action.ts")?;
        Ok(())
    });
}

#[test]
fn project_qualified_pins_use_declared_fields_without_importing_locals() {
    crate::test_support::assert_hegel(1, |_tc| {
        let ws = TempWorkspace::new("qualified-pins")?;
        let mut args = crate::CheckArgs::default();
        args.artifact_input.foundation.foundation = true;
        let run = || crate::run_check_args_confined(&args, ws.path());
        let orders = r#"import { Norn, E } from "@norn/authoring/v2"
export const app = Norn.domain({ namespace:"orders", version:"1.0.0", scope:["org","environment"], access:"orders.read", timezone:"UTC" })
export const future = Norn.refusal(app, {code:"future"})
export const check = Norn.action(app, {
  id:"check", pins:{ shift:"roster.Shift" }, refusal:[future],
  decide:(ctx)=>({ refuse:[Norn.refuseIf(E.orElse(ctx.shift.start,ctx.today)>ctx.today,future)], write:{} }),
})
export const access = Norn.access(app, {id:"read",grants:{worker:[check]}})"#;
        let roster = r#"import { Norn, T } from "@norn/authoring/v2"
export const app = Norn.domain({ namespace:"roster", version:"1.0.0", scope:["org","environment"], access:"roster.read", timezone:"UTC" })
export const Shift = Norn.object(app, { name:"Shift", implements:["core.Process"], properties:{ start:T.option(T.date()) } })
export const access = Norn.access(app,{id:"read",roles:["viewer"]})"#;
        ws.write("orders/check.ts", orders)?;
        ws.write("roster/shift.ts", roster)?;
        for roots in [["orders", "roster"], ["roster", "orders"]] {
            ws.write("norn.json", &manifest_json("demo", &roots, false))?;
            let accepted = run();
            assert_eq!(accepted.exit_code, 0, "{accepted:?}");
            assert!(
                accepted.stdout.contains("orders.check.action"),
                "{accepted:?}"
            );
            assert!(
                accepted.stdout.contains("roster.Shift.entity"),
                "{accepted:?}"
            );
        }
        let compiled = execute_compile(&CompileArgs {
            path: ws.path().to_path_buf(),
            ..Default::default()
        });
        assert_eq!(compiled.exit_code, 0, "{compiled:?}");
        let artifacts: Vec<serde_json::Value> = serde_json::from_str(&compiled.stdout)?;
        let find = |id: &str| {
            artifacts
                .iter()
                .find(|row| row["artifactId"] == id)
                .ok_or("missing project artifact")
        };
        let action = find("orders.check.action")?;
        assert_eq!(
            action["dependencies"][0]["artifactId"],
            "roster.Shift.entity"
        );
        for (entry, suffix) in [
            (action, "orders/check.ts"),
            (find("roster.Shift.entity")?, "roster/shift.ts"),
        ] {
            assert_eq!(entry["provenance"]["sourcePath"], suffix, "{entry}");
        }
        let rules = &find("roster.read.policy")?["payload"]["rules"];
        assert_eq!(rules[0]["allOf"][0]["role"]["anyOf"], json!(["viewer"]));
        assert_eq!(rules.as_array().map(Vec::len), Some(1));
        for (source, code) in [
            (
                orders.replace(r#"id:"check""#, r#"id:"check",access:"roster.read""#),
                "NORN-V2-ACCESS",
            ),
            (
                orders.replace("ctx.shift.start", "ctx.shift.missing"),
                "NORN-V2-NAME",
            ),
            (orders.replace(r#""roster.Shift""#, "Shift"), "NORN-V2-NAME"),
        ] {
            ws.write("orders/check.ts", &source)?;
            assert_source_finding(&run(), code, "orders/check.ts")?;
        }
        ws.write("orders/check.ts", orders)?;
        for (source, code) in [
            (
                roster.replace("T.option(T.date())", "T.date()"),
                "NORN-V2-TYPE",
            ),
            (
                roster.replace(r#"roles:["viewer"]"#, r#"grants:{viewer:["orders.check"]}"#),
                "NORN-V2-ACCESS",
            ),
        ] {
            ws.write("roster/shift.ts", &source)?;
            let expected = if code == "NORN-V2-TYPE" {
                "orders/check.ts"
            } else {
                "roster/shift.ts"
            };
            assert_source_finding(&run(), code, expected)?;
        }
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
