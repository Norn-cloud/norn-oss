use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use clap::Args;
use serde_json::Value;
use serde_json::value::RawValue;

use crate::authoring::{
    CommandOutput, InvocationBudget, PinnedSourceTarget, open_source_target_pinned,
};

const MAX_RIPPLE_INPUT_BYTES: u64 = 16 * 1024 * 1024;

#[derive(Debug, Args)]
#[command(about = "Compute semantic blast radius between two artifact sets.")]
pub(crate) struct RippleArgs {
    #[arg(
        long,
        help = "Before artifact JSON file, bundle, or directory of JSON artifacts."
    )]
    pub(crate) before: PathBuf,
    #[arg(
        long,
        help = "After artifact JSON file, bundle, or directory of JSON artifacts."
    )]
    pub(crate) after: PathBuf,
    #[arg(
        long,
        help = "Explicitly changed artifact ID to trace (repeatable; auto-diffs when omitted)."
    )]
    pub(crate) changed: Vec<String>,
    #[arg(long, help = "Print the structured norn-checker/ripple@1 JSON report.")]
    pub(crate) json: bool,
    #[arg(
        long,
        help = "Exit non-zero if any surviving artifact has a broken removed dependency."
    )]
    pub(crate) fail_on_broken: bool,
}

#[derive(serde::Deserialize)]
struct PackArtifactBundle {
    artifacts: Vec<Box<RawValue>>,
}

pub(crate) fn execute_ripple(args: &RippleArgs) -> CommandOutput {
    let before_json = match load_artifact_array(&args.before) {
        Ok(json) => json,
        Err(err) => return CommandOutput::usage_or_io_error(&err),
    };
    let after_json = match load_artifact_array(&args.after) {
        Ok(json) => json,
        Err(err) => return CommandOutput::usage_or_io_error(&err),
    };
    let report_json = if args.changed.is_empty() {
        norn_checker_wasm::pack_ripple_json(&before_json, &after_json)
    } else {
        let changed_json =
            Value::Array(args.changed.iter().cloned().map(Value::String).collect()).to_string();
        norn_checker_wasm::ripple_effects_json(&before_json, &after_json, &changed_json)
    };
    let report_json = match report_json {
        Ok(json) => json,
        Err(err) => return CommandOutput::usage_or_io_error(&err.to_string()),
    };
    let parsed: Value = match serde_json::from_str(&report_json) {
        Ok(value) => value,
        Err(err) => return CommandOutput::usage_or_io_error(&err.to_string()),
    };
    let is_exact = parsed.get("status").and_then(Value::as_str) == Some("exact");
    let has_broken = parsed
        .get("ripples")
        .and_then(Value::as_array)
        .is_some_and(|entries| {
            entries.iter().any(|entry| {
                entry.get("impactKind").and_then(Value::as_str) == Some("removed_dependency_broken")
            })
        });
    let output = if args.json {
        report_json
    } else {
        render_text(&parsed)
    };
    if !is_exact || (args.fail_on_broken && has_broken) {
        CommandOutput::refused(output)
    } else {
        CommandOutput::ok(output)
    }
}

fn load_artifact_array(path: &Path) -> Result<String, String> {
    let mut budget = InvocationBudget::new();
    match open_source_target_pinned(path)? {
        PinnedSourceTarget::File {
            display_path,
            opened,
            ..
        } => {
            let text = crate::cell::read_file_bounded(
                &display_path,
                opened,
                MAX_RIPPLE_INPUT_BYTES,
                "16 MiB ripple input limit",
            )?;
            let mut items = Vec::new();
            collect_json_items(&text, &display_path, &mut items)?;
            Ok(join_raw_array(&items))
        }
        PinnedSourceTarget::Directory(dir) => {
            let dir = Arc::new(dir);
            let files = dir.walk_files(is_artifact_json_file, &mut budget)?;
            let mut items = Vec::new();
            for file in &files {
                collect_json_items(&file.content, &file.display_path, &mut items)?;
            }
            if items.is_empty() {
                return Err(format!(
                    "{}: directory contains no *.json artifacts",
                    path.display()
                ));
            }
            Ok(join_raw_array(&items))
        }
    }
}

fn is_artifact_json_file(name: &str, path: &Path) -> bool {
    name != "norn.json"
        && path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
}

fn collect_json_items(text: &str, path: &Path, out: &mut Vec<Box<RawValue>>) -> Result<(), String> {
    let trimmed = text.trim();
    let shown = path.display();
    if trimmed.starts_with('[') {
        let array: Vec<Box<RawValue>> = serde_json::from_str(trimmed)
            .map_err(|err| format!("{shown}: invalid JSON artifact array: {err}"))?;
        out.extend(array);
        return Ok(());
    }
    if trimmed.starts_with('{') {
        if let Ok(bundle) = serde_json::from_str::<PackArtifactBundle>(trimmed) {
            out.extend(bundle.artifacts);
            return Ok(());
        }
        let item: Box<RawValue> = serde_json::from_str(trimmed)
            .map_err(|err| format!("{shown}: invalid JSON artifact: {err}"))?;
        out.push(item);
        return Ok(());
    }
    Err(format!(
        "{shown}: expected a JSON artifact envelope object or array"
    ))
}

fn join_raw_array(items: &[Box<RawValue>]) -> String {
    let parts: Vec<&str> = items.iter().map(|item| item.get()).collect();
    format!("[{}]", parts.join(","))
}

fn render_text(report: &Value) -> String {
    let status = report
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or("unknown");
    let roots: Vec<&str> = report
        .get("roots")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    let ripples = report
        .get("ripples")
        .and_then(Value::as_array)
        .map_or(&[][..], Vec::as_slice);

    let mut out = String::new();
    if let Some(reason) = report.get("reason").and_then(Value::as_str) {
        let _written = writeln!(&mut out, "Ripple status: {status} ({reason})");
    } else {
        let _written = writeln!(&mut out, "Ripple status: {status}");
    }
    if roots.is_empty() {
        let _written = writeln!(&mut out, "Roots (0): none");
    } else {
        let _written = writeln!(&mut out, "Roots ({}): {}", roots.len(), roots.join(", "));
    }

    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    for entry in ripples {
        let impact = entry
            .get("impactKind")
            .and_then(Value::as_str)
            .unwrap_or("unknown");
        let slot = counts.entry(impact).or_default();
        *slot = slot.saturating_add(1);
    }
    if counts.is_empty() {
        let _written = write!(&mut out, "Affected (0): none");
        return out;
    }
    let summary: Vec<String> = counts
        .iter()
        .map(|(impact, count)| format!("{impact}={count}"))
        .collect();
    let _written = writeln!(
        &mut out,
        "Affected ({}): {}",
        ripples.len(),
        summary.join(", ")
    );
    for (idx, entry) in ripples.iter().enumerate() {
        let impact = entry
            .get("impactKind")
            .and_then(Value::as_str)
            .unwrap_or("unknown");
        let id = entry
            .get("artifactId")
            .and_then(Value::as_str)
            .unwrap_or("<unknown>");
        let kind = entry
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or("unknown");
        let triggered_by: Vec<&str> = entry
            .get("triggeredBy")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        let via: Vec<&str> = entry
            .get("via")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        let _written = write!(
            &mut out,
            "  [{impact}] {id} ({kind}) <- {} via {}",
            triggered_by.join(", "),
            via.join(" -> ")
        );
        if idx.saturating_add(1) < ripples.len() {
            out.push('\n');
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use clap::Parser as _;
    use serde_json::{Value, json};

    use crate::test_support::{TempWorkspace, assert_hegel, flag};
    use crate::{Cli, run};

    fn parse_and_run(args: &[&str]) -> Result<crate::authoring::CommandOutput, String> {
        let cli = Cli::try_parse_from(args).map_err(|err| err.to_string())?;
        Ok(run(cli.command))
    }

    fn entity_artifact(id: &str, name: &str, with_pause_state: bool) -> Value {
        let states = if with_pause_state {
            json!([
                { "value": "draft" },
                { "value": "open" },
                { "value": "paused" },
                { "value": "closed" }
            ])
        } else {
            json!([
                { "value": "draft" },
                { "value": "open" },
                { "value": "closed" }
            ])
        };
        json!({
            "irVersion": "0.1",
            "artifactId": id,
            "kind": "entity",
            "namespace": "sample",
            "name": name,
            "version": "1.0.0",
            "lifecycle": "draft",
            "scope": { "orgId": "org_demo", "environmentId": "dev" },
            "dependencies": [],
            "provenance": { "source": "system" },
            "payload": {
                "entityVersion": "2.0",
                "objectType": {
                    "name": format!("sample.{name}"),
                    "properties": [
                        { "id": "status", "type": { "kind": "enum", "values": states } }
                    ],
                    "lifecycles": [{
                        "property": "status",
                        "initial": ["draft"],
                        "terminal": ["closed"],
                        "transitions": [
                            { "id": "open_up", "from": ["draft"], "to": "open" },
                            { "id": "close", "from": ["open"], "to": "closed" }
                        ]
                    }]
                }
            }
        })
    }

    fn action_artifact(id: &str, version: &str, target_type: Option<&str>) -> Value {
        let writes = match target_type {
            Some(ty) => json!([{ "entityKind": ty, "change": "modified" }]),
            None => json!([]),
        };
        json!({
            "irVersion": "0.1",
            "artifactId": id,
            "kind": "action",
            "namespace": "sample",
            "name": "advance",
            "version": version,
            "lifecycle": "draft",
            "scope": { "orgId": "org_demo", "environmentId": "dev" },
            "dependencies": [],
            "provenance": { "source": "system" },
            "payload": {
                "actionId": "sample.advance",
                "scopeRequired": ["orgId", "environmentId"],
                "idempotent": false,
                "ledgered": true,
                "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false },
                "outputSchema": { "type": "object", "properties": {}, "additionalProperties": false },
                "writes": writes
            }
        })
    }

    fn verify_ripple_output(
        out: &crate::authoring::CommandOutput,
        as_json: bool,
        remove_entity: bool,
        expect_broken: bool,
    ) -> Result<(), Box<dyn std::error::Error>> {
        if as_json {
            let report: Value = serde_json::from_str(&out.stdout)?;
            assert_eq!(
                report.get("format").and_then(Value::as_str),
                Some("norn-checker/ripple@1")
            );
            assert_eq!(report.get("status").and_then(Value::as_str), Some("exact"));
            let ripples = report
                .get("ripples")
                .and_then(Value::as_array)
                .ok_or("ripples array")?;
            let action_impact = ripples
                .iter()
                .find(|item| {
                    item.get("artifactId").and_then(Value::as_str) == Some("sample.advance.action")
                })
                .and_then(|item| item.get("impactKind"))
                .and_then(Value::as_str);
            let want = if expect_broken {
                "removed_dependency_broken"
            } else if remove_entity {
                "direct_change"
            } else {
                "lifecycle_affected"
            };
            assert_eq!(action_impact, Some(want), "report={report}");
            return Ok(());
        }
        assert!(
            out.stdout.contains("Ripple status: exact"),
            "{}",
            out.stdout
        );
        assert!(out.stdout.contains("sample.Task.entity"), "{}", out.stdout);
        if expect_broken {
            assert!(
                out.stdout
                    .contains("[removed_dependency_broken] sample.advance.action"),
                "{}",
                out.stdout
            );
        } else if !remove_entity {
            assert!(
                out.stdout
                    .contains("[lifecycle_affected] sample.advance.action"),
                "{}",
                out.stdout
            );
        }
        Ok(())
    }

    fn verify_error_and_explicit_paths(
        ws: &TempWorkspace,
        before_str: &str,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let explicit = parse_and_run(&[
            "norn",
            "ripple",
            "--before",
            before_str,
            "--after",
            before_str,
            "--changed",
            "sample.Task.entity",
            "--json",
        ])?;
        assert_eq!(explicit.exit_code, 0, "{}", explicit.stderr);
        let explicit_report: Value = serde_json::from_str(&explicit.stdout)?;
        assert_eq!(
            explicit_report.get("roots"),
            Some(&json!(["sample.Task.entity"]))
        );

        let unknown_root = parse_and_run(&[
            "norn",
            "ripple",
            "--before",
            before_str,
            "--after",
            before_str,
            "--changed",
            "sample.Missing.entity",
            "--json",
        ])?;
        assert_eq!(unknown_root.exit_code, 1);
        let unknown_report: Value = serde_json::from_str(&unknown_root.stdout)?;
        assert_eq!(
            unknown_report.get("status").and_then(Value::as_str),
            Some("unknown")
        );

        let missing_path = ws.path().join("does-not-exist.json");
        let missing_str = missing_path.to_str().ok_or("missing utf8")?;
        let missing_err = parse_and_run(&[
            "norn",
            "ripple",
            "--before",
            missing_str,
            "--after",
            before_str,
            "--json",
        ])?;
        assert_eq!(missing_err.exit_code, 2);
        let err_doc: Value = serde_json::from_str(&missing_err.stdout)?;
        assert_eq!(
            err_doc.get("format").and_then(Value::as_str),
            Some("norn.cli.error/1")
        );

        let invalid_json = ws.write("broken.json", "not json")?;
        let invalid_str = invalid_json.to_str().ok_or("invalid utf8")?;
        let parse_err = parse_and_run(&[
            "norn",
            "ripple",
            "--before",
            invalid_str,
            "--after",
            before_str,
        ])?;
        assert_eq!(parse_err.exit_code, 2);
        assert_ne!(parse_err.stderr, "");
        Ok(())
    }

    #[test]
    fn cli_ripple_covers_text_json_formats_fail_on_broken_and_error_paths() {
        assert_hegel(16, |tc| {
            let ws = TempWorkspace::new("cli-ripple")?;
            let as_json = flag(&tc);
            let fail_on_broken = flag(&tc);
            let remove_entity = flag(&tc);
            let migrate_action = flag(&tc);
            let edit_broken_action = flag(&tc);
            let use_dir_input = flag(&tc);

            let before_entity = entity_artifact("sample.Task.entity", "Task", false);
            let before_action =
                action_artifact("sample.advance.action", "1.0.0", Some("sample.Task"));
            let after_entity = entity_artifact("sample.Task.entity", "Task", true);
            let after_version = if remove_entity && !migrate_action && edit_broken_action {
                "1.1.0"
            } else {
                "1.0.0"
            };
            let after_action = action_artifact(
                "sample.advance.action",
                after_version,
                if remove_entity && migrate_action {
                    None
                } else {
                    Some("sample.Task")
                },
            );

            let before_path = if use_dir_input {
                ws.write("before/entity.json", &before_entity.to_string())?;
                ws.write("before/action.json", &before_action.to_string())?;
                ws.path().join("before")
            } else {
                ws.write(
                    "before.json",
                    &json!([before_entity, before_action]).to_string(),
                )?
            };
            let after_path = if remove_entity {
                ws.write("after_single.json", &after_action.to_string())?
            } else {
                ws.write(
                    "after_bundle.json",
                    &json!({ "artifacts": [after_entity, after_action] }).to_string(),
                )?
            };

            let before_str = before_path.to_str().ok_or("before utf8")?;
            let after_str = after_path.to_str().ok_or("after utf8")?;
            let mut argv = vec![
                "norn", "ripple", "--before", before_str, "--after", after_str,
            ];
            if as_json {
                argv.push("--json");
            }
            if fail_on_broken {
                argv.push("--fail-on-broken");
            }

            let out = parse_and_run(&argv)?;
            let expect_broken = remove_entity && !migrate_action;
            let expected_exit = u8::from(fail_on_broken && expect_broken);
            assert_eq!(
                out.exit_code, expected_exit,
                "stdout={} stderr={}",
                out.stdout, out.stderr
            );
            verify_ripple_output(&out, as_json, remove_entity, expect_broken)?;
            verify_error_and_explicit_paths(&ws, before_str)?;
            Ok(())
        });
    }
}
