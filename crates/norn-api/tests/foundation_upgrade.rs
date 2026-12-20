use crate::cell_fixture::{demo_query, demo_scope};
use crate::v2_actions::refused;
use norn_api::kernel_set::{self, Serving};
use norn_api::local_cell::{DEFAULT_LOCAL_CLOCK_MS, LocalActor, LocalCell, LocalCellPacks};
use norn_api::routes::DefinitionsQuery;
use norn_cell::{HostStore, StoreOptions, engine::NativeEngine};
use serde_json::{Value, json, value::RawValue};
use std::path::Path;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn foundation(previous: bool) -> TestResult<Vec<Box<RawValue>>> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let catalog: Value = serde_json::from_str(include_str!("../../../registry/catalog.json"))?;
    let mut files = Vec::new();
    for pack in catalog
        .get("packs")
        .and_then(Value::as_array)
        .ok_or("missing catalog")?
    {
        if pack.get("kind").and_then(Value::as_str) != Some("foundation") {
            continue;
        }
        let dir = root.join(
            pack.get("path")
                .and_then(Value::as_str)
                .ok_or("missing pack path")?,
        );
        let mut entries = Vec::new();
        for folder in ["artifacts", "proposals"] {
            let path = dir.join(folder);
            if folder == "proposals" && (!previous || !path.exists()) {
                continue;
            }
            for entry in std::fs::read_dir(path)? {
                let file = entry?.path();
                if file.extension().is_some_and(|ext| ext == "json") {
                    entries.push(file);
                }
            }
        }
        entries.sort_by(|a, b| a.file_name().cmp(&b.file_name()));
        files.extend(entries);
    }
    files.push(root.join("registry/privacy/artifacts/privacy.markings.entity.json"));
    files
        .into_iter()
        .map(|file| Ok(RawValue::from_string(std::fs::read_to_string(file)?)?))
        .collect()
}

fn restore_previous_base(path: &Path, old: &[Box<RawValue>]) -> TestResult {
    let base = kernel_set::retained_artifacts(&serde_json::to_string(old)?)?;
    let ids = base.iter().map(|a| a.artifact_id.clone()).collect();
    let admitted =
        kernel_set::admit_kernel_set_with_base(&base, &ids).map_err(|why| format!("{why:?}"))?;
    let model =
        norn_api::host::reopen_model(&admitted.canonical_set, Serving::ACTIONS).map_err(refused)?;
    let input = norn_api::provision::install_input(&admitted, DEFAULT_LOCAL_CLOCK_MS);
    let engine = NativeEngine::open(path, StoreOptions::default())?;
    drop(HostStore::provision_definitions(
        engine,
        model,
        &input,
        &demo_scope().key(),
    )?);
    Ok(())
}

fn write_and_read(cell: &LocalCell) -> TestResult<(String, Value)> {
    let actor = LocalActor::new("user:alice", vec!["ops".into()]);
    let (status, body) = cell
        .serve_v2_action(
            Some(&actor),
            "POST",
            "/v2/actions/pay.create",
            r#"{"ids":{"p":"p1"},"input":{"pay_id":"p1","amount":500},"idempotencyKey":"k1"}"#,
        )
        .ok_or("missing action route")?;
    assert!(status.is_success(), "{body}");
    let handle = body
        .get("receiptHash")
        .and_then(Value::as_str)
        .ok_or("missing receipt")?;
    assert_ne!(handle, "");
    let row = cell
        .get_object(&demo_query(), Some(&actor), "pay.Payment", "p1")
        .map_err(refused)?;
    let record: Value = serde_json::from_str(
        &norn_api::privacy::disclosure::serialize_disclosed(&row).map_err(refused)?,
    )?;
    assert_eq!(
        record.pointer("/values/pay_id").and_then(Value::as_str),
        Some("p1")
    );
    assert_eq!(
        record.pointer("/values/amount").and_then(Value::as_i64),
        Some(500)
    );
    Ok((handle.to_owned(), record))
}

#[test]
fn proposals_cannot_be_freshly_provisioned_as_reviewed_terms() -> TestResult {
    let old = foundation(true)?;
    assert_eq!(old.len(), 189);
    let refusal = LocalCell::open_in_memory(
        demo_scope(),
        DEFAULT_LOCAL_CLOCK_MS,
        &LocalCellPacks {
            base_artifacts: &old,
            app_artifacts: &[],
        },
    )
    .err()
    .ok_or("unreviewed proposals installed")?;
    assert_eq!(refusal.status, 422);
    assert_eq!(refusal.code, "defs.refused");
    assert!(
        refusal
            .diagnostics
            .iter()
            .any(|d| d.code == "ontology_pack.validation.invalid_payload")
    );
    Ok(())
}

#[test]
fn fresh_and_previously_installed_bases_survive_startup_plan_and_replay() -> TestResult {
    let current = foundation(false)?;
    assert_eq!(current.len(), 187);
    let payments: Vec<Box<RawValue>> = serde_json::from_str(include_str!(
        "../../norn-checker/tests/fixtures/sod/payment_base.json"
    ))?;
    let planner = LocalActor::owner("planner");
    let query = DefinitionsQuery {
        org_id: Some("org_demo".into()),
        environment_id: Some("dev".into()),
        version: None,
    };
    let request = json!({"artifacts": payments}).to_string();
    for previous in [false, true] {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("cell.db");
        if previous {
            restore_previous_base(&path, &foundation(true)?)?;
        }
        let open = |app_artifacts: &[Box<RawValue>]| {
            LocalCell::open_wal_file(
                &path,
                demo_scope(),
                DEFAULT_LOCAL_CLOCK_MS,
                &LocalCellPacks {
                    base_artifacts: &current,
                    app_artifacts,
                },
            )
            .map_err(refused)
        };
        let cell = open(&payments)?;
        let original = write_and_read(&cell)?;
        let installed = cell.get_defs(&query, Some(&planner)).map_err(refused)?;
        assert_eq!(
            installed.base_artifact_ids.len(),
            if previous { 189 } else { 187 }
        );
        drop(cell);
        for app in [&[][..], payments.as_slice()] {
            let reopened = open(app)?;
            let plan = reopened
                .plan_definitions(&demo_query(), Some(&planner), &request)
                .map_err(refused)?;
            assert!(plan.unchanged);
            assert_eq!(plan.base_version, installed.version);
            assert_eq!(plan.next_version, installed.version);
            let active = reopened.get_defs(&query, Some(&planner)).map_err(refused)?;
            assert_eq!(active.base_artifact_ids, installed.base_artifact_ids);
            assert_eq!(active.receipt_sha256, installed.receipt_sha256);
            assert_eq!(active.receipt.get(), installed.receipt.get());
            assert_eq!(write_and_read(&reopened)?, original);
        }
    }
    Ok(())
}
