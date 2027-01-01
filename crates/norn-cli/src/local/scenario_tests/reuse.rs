use std::error::Error;
use std::num::NonZeroUsize;
use std::path::PathBuf;

use clap::Parser as _;
use norn_api::actions::{ActionAnswer, ActionCallOutcome, ActionQuery};
use norn_api::local_cell::{LocalActor, LocalCellPacks, ScenarioBase, ScenarioBatch, ScenarioCell};
use serde_json::json;

use super::{TempWorkspace, V2_TICKET_TS, args_for, confined, ticket_steps};
use crate::local::pack::PackInput;
use crate::local::scenario_run::{Progress, run_files};
use crate::local::{load_boot_packs, local_scope};

type TestResult = Result<(), Box<dyn Error>>;

fn run(files: &[PathBuf], jobs: usize) -> Result<(String, String), Box<dyn Error>> {
    let mut args = args_for(files.to_vec());
    args.jobs = NonZeroUsize::new(jobs).ok_or("zero jobs")?;
    let progress = Progress::new(files.len(), args.jobs);
    let output = run_files(&args, files, &progress);
    assert_eq!(output.exit_code, 0, "{output:?}");
    Ok((output.stdout, progress.summary()))
}

#[test]
fn shared_scopes_and_overlays_admit_once_across_different_clocks() -> TestResult {
    let ws = TempWorkspace::new("batch-catalog")?;
    ws.write(
        "base.ts",
        &V2_TICKET_TS
            .replace("ops", "stock")
            .replace("subject", "description"),
    )?;
    let mut files = Vec::new();
    for index in 0..5 {
        let role = format!("worker{index}");
        ws.write(
            &format!("app{index}.ts"),
            &V2_TICKET_TS.replace("member", &role),
        )?;
        let member = json!({"userId":"reader","roles":[role]});
        let guest = json!({"userId":"guest","roles":["guest"]});
        let cases = if index == 0 { 47_u64 } else { 1 };
        for copy in 0..cases {
            let mut steps = ticket_steps(29, &member, &guest, &format!("value-{copy}"));
            steps.insert(0, json!({"op":"list_objects","type":"ops.Ticket","actor":member,"limit":1,"expect":{"count":0}}));
            let mut doc = json!({
                "name":format!("case {index} {copy}"),
                "org":if index == 0 {"org_west"} else {"org_east"},
                "env":"dev", "basePacks":["base.ts"], "pack":{"source":format!("app{index}.ts")},
                "steps":steps
            });
            if copy % 7 != 0 {
                doc.as_object_mut().ok_or("invalid case")?.insert(
                    "clockMs".to_owned(),
                    json!(1_800_000_000_000_u64.saturating_add(copy % 9)),
                );
            }
            files.push(ws.write(&format!("case{index}-{copy}.json"), &doc.to_string())?);
        }
    }
    files.rotate_right(2);
    let (serial, counts) = run(&files, 1)?;
    assert_eq!(
        counts,
        "norn test  scenarios 51/51  cached 0  steps 357/357  active 0  peak 1  base admissions 2  app admissions 5"
    );
    let (parallel, counted) = run(&files, 3)?;
    assert_eq!(serial, parallel);
    assert!(
        counted.starts_with("norn test  scenarios 51/51  cached 0  steps 357/357  active 0  peak ")
    );
    assert!(matches!(
        counted
            .split_once("peak ")
            .and_then(|(_, tail)| tail.split_whitespace().next()),
        Some("1" | "2" | "3")
    ));
    assert!(
        counted.ends_with("base admissions 2  app admissions 5"),
        "{counted}"
    );
    let cold = confined(ws.path(), files.into_iter().take(6).collect());
    assert_eq!(cold.exit_code, 0, "{cold:?}");
    let first = serde_json::from_str::<serde_json::Value>(&serial)?;
    let isolated = serde_json::from_str::<serde_json::Value>(&cold.stdout)?;
    assert!(
        first
            .get("scenarios")
            .and_then(serde_json::Value::as_array)
            .is_some_and(|rows| rows.len() == 51)
    );
    for position in 0..6 {
        let path = format!("/scenarios/{position}");
        assert_eq!(
            first.pointer(&path),
            Some(isolated.pointer(&path).ok_or("missing scenario")?)
        );
    }
    Ok(())
}

#[test]
fn warm_runs_recheck_source_permissions_and_project_rules() -> TestResult {
    let ws = TempWorkspace::new("cached-project")?;
    let cache_dir = TempWorkspace::new("scenario-cache")?;
    let cli = crate::Cli::try_parse_from([
        "norn",
        "test",
        "--cache-dir",
        cache_dir.path().to_str().ok_or("cache path")?,
        "case.json",
    ])?;
    ws.write(
        "norn.json",
        r#"{"format":"norn-project/1","name":"runner","sources":["src"]}"#,
    )?;
    ws.write("src/ticket.TS", V2_TICKET_TS)?;
    let member = json!({"userId":"reader","roles":["member"]});
    let guest = json!({"userId":"visitor","roles":["guest"]});
    let doc = json!({"name":"cached","org":"org_demo","env":"dev","pack":{"source":"src"},
        "steps":ticket_steps(29,&member,&guest,"hello")});
    let files = [ws.write("case.json", &doc.to_string())?];
    crate::cache::Context::current().run(|| {
        crate::cache::begin(cli.cache, false);
        let (first, _) = run(&files, 1)?;
        let (warm, counts) = run(&files, 1)?;
        assert_eq!(first, warm);
        assert!(counts.contains("cached 1  steps 0/6"), "{counts}");
        let check = || crate::local::execute_test(&args_for(files.to_vec()));
        ws.write("src/ticket.TS", &V2_TICKET_TS.replace("member", "other"))?;
        let denied = check();
        assert_eq!(denied.exit_code, 1, "{denied:?}");
        let result: serde_json::Value = serde_json::from_str(&denied.stdout)?;
        assert!(
            result
                .pointer("/scenarios/0/steps/1/error")
                .and_then(serde_json::Value::as_str)
                .is_some_and(|error| error.contains("action.permission_denied"))
        );
        ws.write("src/ticket.TS", V2_TICKET_TS)?;
        let (restored, counts) = run(&files, 1)?;
        assert_eq!(restored, first);
        assert!(counts.contains("cached 1  steps 0/6"), "{counts}");
        ws.write(".github/workflows/ci.yml", "name: local")?;
        let rejected = check();
        assert_eq!(rejected.exit_code, 1, "{rejected:?}");
        let result: serde_json::Value = serde_json::from_str(&rejected.stdout)?;
        assert!(
            result
                .pointer("/scenarios/0/startupError")
                .and_then(serde_json::Value::as_str)
                .is_some_and(|error| error.contains("NORN-PROJECT-CI")),
            "{rejected:?}"
        );
        Ok(())
    })
}

#[test]
fn json_bases_cannot_hide_mixed_case_typescript() -> TestResult {
    let ws = TempWorkspace::new("mixed-case-base")?;
    let app = PackInput::Source(ws.write("model.ts", V2_TICKET_TS)?);
    let loaded = load_boot_packs("org_demo", "dev", &[], Some(&app), None)
        .map_err(|why| format!("{:?}", why.into_output()))?;
    let member = json!({"userId":"reader","roles":["member"]});
    let guest = json!({"userId":"visitor","roles":["guest"]});
    for (number, extension) in ["ts", "TS", "TsX"].iter().enumerate() {
        let dir = format!("base-{number}");
        for (index, artifact) in loaded.app_artifacts.iter().enumerate() {
            ws.write(&format!("{dir}/{index}.json"), artifact.get())?;
        }
        let case = json!({"name":"mixed", "org":"org_demo","env":"dev","basePacks":[dir],
            "steps":ticket_steps(29,&member,&guest,"hello")});
        let files = vec![ws.write(&format!("{dir}.json"), &case.to_string())?];
        run(&files, 1)?;
        ws.write(
            &format!("{dir}/bad.{extension}"),
            r#"import { Norn } from "@norn/authoring/v2"
export const invalid = Norn.object(null, { name: "NotLinked" })
"#,
        )?;
        let batch = crate::local::execute_test(&args_for(files.clone()));
        let independent = confined(ws.path(), files);
        for refusal in [batch, independent] {
            assert_eq!(refusal.exit_code, 1, "{refusal:?}");
            let result: serde_json::Value = serde_json::from_str(&refusal.stdout)?;
            assert!(
                result
                    .pointer("/scenarios/0/startupError")
                    .and_then(serde_json::Value::as_str)
                    .is_some_and(|error| error.contains("NORN-V2-DOMAIN")),
                "{refusal:?}"
            );
        }
    }
    Ok(())
}

#[test]
fn sibling_manifests_resolve_their_own_base_and_reject_repeat_definitions() -> TestResult {
    let ws = TempWorkspace::new("base-scopes")?;
    let app = V2_TICKET_TS
        .replace("ops", "stock")
        .replace("subject", "description");
    let manifest = |bases: &[&str]| {
        json!({"format":"norn-project/1","name":"runner","sources":["src"],"basePacks":bases})
            .to_string()
    };
    let mut files = Vec::new();
    for (role, denied) in [("alpha", "beta"), ("beta", "alpha")] {
        ws.write(&format!("{role}/norn.json"), &manifest(&["base.ts"]))?;
        ws.write(
            &format!("{role}/base.ts"),
            &V2_TICKET_TS.replace("member", role),
        )?;
        ws.write(&format!("{role}/src/app.ts"), &app)?;
        let member = json!({"userId":"reader","roles":[role]});
        let guest = json!({"userId":"guest","roles":[denied]});
        let doc = json!({"name":role,"org":"org_demo","env":"dev",
            "pack":{"source":format!("{role}/src/app.ts")},"steps":ticket_steps(29,&member,&guest,"hello")});
        files.push(ws.write(&format!("{role}.json"), &doc.to_string())?);
    }
    let (report, counts) = run(&files, 2)?;
    assert!(
        counts.ends_with("base admissions 2  app admissions 2"),
        "{counts}"
    );
    let independent = confined(ws.path(), files.clone());
    assert_eq!(independent.exit_code, 0, "{independent:?}");
    assert_eq!(independent.stdout, report);
    let mut overlap = args_for(vec![ws.path().join("alpha.json")]);
    overlap
        .pack
        .base
        .push(ws.path().join("alpha/src/../base.ts"));
    let same_path = crate::local::execute_test(&overlap);
    assert_eq!(same_path.exit_code, 0, "{same_path:?}");
    ws.write("alpha/norn.json", &manifest(&["base.ts", "base.ts"]))?;
    let still_duplicate = crate::local::execute_test(&overlap);
    let batch = crate::local::execute_test(&args_for(files.clone()));
    let independent = confined(ws.path(), files);
    for failure in [batch, independent, still_duplicate] {
        assert_eq!(failure.exit_code, 2, "{failure:?}");
        assert!(
            failure.stderr.contains("duplicate base artifactId"),
            "{failure:?}"
        );
    }
    Ok(())
}

#[test]
fn builtin_aliases_share_the_same_admission() -> TestResult {
    let ws = TempWorkspace::new("batch-builtins")?;
    let mut files = Vec::new();
    for bases in [
        json!(["std"]),
        json!(["foundation"]),
        json!(["std", "foundation"]),
    ] {
        let case = json!({"name":"alias","org":"org_demo","env":"dev","basePacks":bases,
            "steps":[{"op":"advance_clock","ms":1}]});
        files.push(ws.write(&format!("case-{}.json", files.len()), &case.to_string())?);
    }
    let (_, counts) = run(&files, 1)?;
    assert!(
        counts.ends_with("base admissions 1  app admissions 0"),
        "{counts}"
    );
    Ok(())
}

#[cfg(unix)]
#[test]
fn a_file_cannot_satisfy_another_cases_directory_input() -> TestResult {
    let ws = TempWorkspace::new("batch-file-paths")?;
    ws.write("app.ts", V2_TICKET_TS)?;
    ws.write(
        "base.ts",
        &V2_TICKET_TS
            .replace("ops", "stock")
            .replace("subject", "description"),
    )?;
    let write = |name: &str, app: &str, base: &str| {
        let case = json!({"name":"paths","org":"org_demo","env":"dev","basePacks":[base],
            "pack":{"source":app},"steps":[{"op":"advance_clock","ms":1}]});
        ws.write(name, &case.to_string())
    };
    let valid = write("valid.json", "app.ts", "base.ts")?;
    run(std::slice::from_ref(&valid), 1)?;
    for (invalid, diagnostic) in [
        (
            write("bad-app.json", "app.ts/", "base.ts")?,
            "app.ts/: not a directory",
        ),
        (
            write("bad-base.json", "app.ts", "base.ts/")?,
            "base.ts/: not a directory",
        ),
    ] {
        let alone = crate::local::execute_test(&args_for(vec![invalid.clone()]));
        assert_eq!(alone.exit_code, 2, "{alone:?}");
        assert!(
            alone.stderr.to_ascii_lowercase().contains(diagnostic),
            "{alone:?}"
        );
        for pair in [
            vec![valid.clone(), invalid.clone()],
            vec![invalid, valid.clone()],
        ] {
            let grouped = crate::local::execute_test(&args_for(pair));
            assert_eq!(grouped.exit_code, alone.exit_code, "{grouped:?}");
            assert_eq!(grouped.stderr, alone.stderr);
        }
    }
    Ok(())
}

fn upgrade_steps() -> [Vec<serde_json::Value>; 6] {
    let clerk = json!({"userId":"c1","roles":["clerk"]});
    let editor = json!({"userId":"e1","roles":["editor"]});
    let apply = |source: &str| {
        json!({
            "op":"apply", "actor":{"userId":"owner","roles":["owner"]},
            "source":source, "expectedVersion":2, "expect":{"definitionsVersion":3}
        })
    };
    let open = |actor: &serde_json::Value| {
        json!({
            "op":"action", "actionId":"batch.open", "idempotencyKey":"create", "actor":actor,
            "input":{"ids":{"note":"n1"},"input":{"title":"first"}}, "expect":{"replayed":false}
        })
    };
    let denied_open = |actor: &serde_json::Value| {
        json!({
            "op":"action", "actionId":"batch.open", "idempotencyKey":"rejected", "actor":actor,
            "input":{"ids":{"note":"private"},"input":{"title":"first"}},
            "expect":{"refusalCode":"action.permission_denied"}
        })
    };
    let denied_read = |actor: &serde_json::Value| {
        json!({
            "op":"get_object", "type":"batch.Note", "id":"n1", "actor":actor,
            "expect":{"refusalCode":"authz.denied"}
        })
    };
    let update = |actor: &serde_json::Value, key: &str, expect: &serde_json::Value| {
        json!({
            "op":"action", "actionId":"batch.retitle", "idempotencyKey":key, "actor":actor,
            "input":{"ids":{"note":"n1"},"input":{"title":"next"}}, "expect":expect
        })
    };
    let read = |actor: &serde_json::Value, title: &str| {
        json!({
            "op":"get_object", "type":"batch.Note", "id":"n1", "actor":actor,
            "expect":{"fields":{"title":title}}
        })
    };
    let untouched = || {
        vec![
            open(&clerk),
            denied_open(&editor),
            denied_read(&editor),
            update(&clerk, "update", &json!({"refusalCode":"action.unknown"})),
            read(&clerk, "first"),
        ]
    };
    [
        vec![
            apply("restricted.ts"),
            denied_open(&clerk),
            open(&editor),
            denied_read(&clerk),
            update(&editor, "update", &json!({"ok":true})),
            read(&editor, "next"),
        ],
        untouched(),
        vec![
            apply("after.ts"),
            open(&clerk),
            update(&clerk, "update", &json!({"ok":true})),
            read(&clerk, "next"),
        ],
        untouched(),
        vec![
            open(&clerk),
            apply("restricted.ts"),
            denied_read(&clerk),
            update(
                &clerk,
                "denied",
                &json!({"refusalCode":"action.permission_denied"}),
            ),
            update(&editor, "update", &json!({"ok":true})),
            read(&editor, "next"),
        ],
        untouched(),
    ]
}

#[test]
fn upgrades_before_or_after_first_action_keep_actions_and_grants_local() -> TestResult {
    let ws = TempWorkspace::new("batch-upgrade")?;
    ws.write(
        "before.ts",
        include_str!("../../../tests/fixtures/v2/batch/upgrade_v1.ts"),
    )?;
    let updated = include_str!("../../../tests/fixtures/v2/batch/upgrade_v2.ts");
    ws.write("after.ts", updated)?;
    ws.write("restricted.ts", &updated.replace("clerk", "editor"))?;
    let mut files = Vec::new();
    for steps in upgrade_steps() {
        let doc = json!({"name":"upgrade","org":"org_demo","env":"dev","pack":{"source":"before.ts"},"steps":steps});
        files.push(ws.write(&format!("run-{}.json", files.len()), &doc.to_string())?);
    }
    let cold = confined(ws.path(), files.clone());
    assert_eq!(cold.exit_code, 0, "{cold:?}");
    for jobs in [1, 2] {
        let (report, counts) = run(&files, jobs)?;
        assert_eq!(cold.stdout, report);
        assert!(counts.ends_with("base admissions 1  app admissions 1"));
    }
    Ok(())
}

#[test]
fn fresh_stores_retain_private_receipts_and_their_own_installation_times() -> TestResult {
    let ws = TempWorkspace::new("scenario-receipts")?;
    let app = PackInput::Source(ws.write("model.ts", V2_TICKET_TS)?);
    let scope = local_scope("org_demo", "dev");
    let loaded = load_boot_packs("org_demo", "dev", &[], Some(&app), None)
        .map_err(|why| format!("{:?}", why.into_output()))?;
    let base = ScenarioBase::admit(scope.clone(), &loaded.base.artifacts).map_err(|e| e.message)?;
    let batch = ScenarioBatch::new(&base, &loaded.app_artifacts);
    let query = ActionQuery {
        org_id: Some(scope.org_id.clone()),
        environment_id: Some(scope.environment_id.clone()),
        version: Some(2),
    };
    let member = LocalActor::new("caller", vec!["member".to_owned()]);
    let mut handles = std::collections::BTreeSet::new();
    for now in [1_800_000_000_000, 1_700_000_000_000, 1_800_000_000_000] {
        let cell = batch.open(now).map_err(|e| e.explanation)?;
        let installed = cell
            .host()
            .active_definitions()
            .map_err(|e| e.message)?
            .ok_or("no definitions")?;
        assert_eq!(installed.installed_at, now.saturating_add(1));
        assert_eq!(cell.clock_ms(), installed.installed_at);
        let create =
            || {
                cell.call_action(&query, Some(&member), "ops.open",
            r#"{"ids":{"ticket":"t1"},"input":{"subject":"hello"},"idempotencyKey":"same"}"#)
            };
        let ActionAnswer::Receipt(committed) = create().map_err(|e| e.message)? else {
            return Err("no commit".into());
        };
        let ActionAnswer::Receipt(repeated) = create().map_err(|e| e.message)? else {
            return Err("no replay".into());
        };
        assert_eq!(committed.outcome, ActionCallOutcome::Committed);
        assert_eq!(repeated.outcome, ActionCallOutcome::Replayed);
        assert_eq!(committed.receipt, repeated.receipt);
        assert!(handles.insert(committed.receipt.receipt_hash));
        let later = installed.installed_at.saturating_add(5000);
        assert_eq!(cell.advance_clock(5000), later);
    }
    assert_eq!(batch.admissions(), 1);
    let bad: Vec<_> = loaded
        .app_artifacts
        .iter()
        .chain(&loaded.app_artifacts)
        .cloned()
        .collect();
    let rejected = ScenarioBatch::new(&base, &bad);
    let direct = ScenarioCell::open_in_memory(
        scope,
        100,
        &LocalCellPacks {
            base_artifacts: &loaded.base.artifacts,
            app_artifacts: &bad,
        },
    )
    .err()
    .ok_or("duplicate accepted")?;
    assert_eq!(direct.code, "request.invalid");
    for now in [100, 200] {
        assert_eq!(rejected.open(now).err().as_ref(), Some(&direct));
    }
    assert_eq!(rejected.admissions(), 1);
    Ok(())
}
