use super::*;

proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(5))]
    #[test]
    fn readmission_is_atomic_preserves_the_definition_set_and_ledgers_receipt_evidence(at in 2u64..100_000) {
        let original = model(false);
        let mut store = HostStore::open_in_memory(original.clone()).expect("store opens");
        let (old_receipt, old_hash) = admission_receipt("0.1.0", "norn-zen/4");
        let mut first_input = install_input("v1", 1, &original);
        first_input.receipt_sha256 = old_hash.clone();
        first_input.admission_receipt = Some(old_receipt.clone());
        let first = store
            .install_definitions(original.clone(), first_input, Some(0), "org_demo/dev")
            .expect("initial definitions install");

        let (new_receipt, new_hash) = admission_receipt("0.1.0", "norn-zen/6");
        let readmission = DefinitionReadmission {
            previous_receipt_sha256: old_hash.clone(),
            previous_checker_version: "0.1.0".to_owned(),
            previous_expr_profile: "norn-zen/4".to_owned(),
            checker_version: "0.1.0".to_owned(),
            expr_profile: "norn-zen/6".to_owned(),
            layout_migration: false,
        };
        let mut input = install_input("readmit", at, &original);
        input.receipt_sha256 = new_hash.clone();
        input.admission_receipt = Some(new_receipt.clone());
        input.readmission = Some(readmission.clone());
        let before = store.ledger_ok();
        let mut diagnostics = Vec::new();
        for wrong_previous in [false, true] {
            let mut invalid = input.clone();
            if wrong_previous {
                invalid
                    .readmission
                    .as_mut()
                    .expect("readmission")
                    .previous_receipt_sha256 = "f".repeat(64);
            } else {
                invalid.admission_receipt = Some(new_receipt.replace("norn-zen/6", "norn-zen/4"));
            }
            let error = store
                .install_definitions(original.clone(), invalid, Some(first.version), SCOPE)
                .expect_err("invalid readmission");
            assert!(matches!(error, CellError::DefinitionReceiptInvalid(_)));
            assert_eq!(store.ledger_ok(), before);
            assert_eq!(store.defs(None).as_ref(), Some(&first));
            diagnostics.push(error.to_string());
        }
        insta::allow_duplicates! { insta::assert_snapshot!(diagnostics.join("\n"), @r"
            definition admission receipt refused: stored receipt digest bd7cf3e41ad3c8de68e5eb6edf462e2ad0da614a8e6a5de3774d7453e860dce6 does not match recorded digest f369fcd16815a3719c7f93677fbb05e9cd52a962ba12a1492128ce69742683d8
            definition admission receipt refused: readmission must preserve the active definition set and model and name its prior and current checker profiles"); }

        let upgraded = store
            .install_definitions(original, input, Some(first.version), SCOPE)
            .expect("readmission commits");
        assert_eq!(
            upgraded.version,
            first.version.checked_add(1).expect("next")
        );
        assert_eq!(
            (
                &upgraded.canonical_set,
                &upgraded.registry,
                &upgraded.model_hash,
                &upgraded.ddl_hash,
                upgraded.admission_receipt.as_deref(),
            ),
            (
                &first.canonical_set,
                &first.registry,
                &first.model_hash,
                &first.ddl_hash,
                Some(new_receipt.as_str()),
            )
        );
        let prior = store
            .read()
            .installed_definitions(Some(first.version))
            .expect("prior")
            .expect("prior set");
        assert_eq!(
            prior.admission_receipt.as_deref(),
            Some(old_receipt.as_str())
        );
        let events = store.read().ledger(0).expect("ledger events");
        let event = events.last().expect("readmission event");
        for (field, want) in [
            ("type", "definitions.readmitted"),
            ("previousReceiptSha256", old_hash.as_str()),
            ("receiptSha256", new_hash.as_str()),
        ] {
            assert_eq!(event.event.get(field).and_then(Value::as_str), Some(want));
        }
        let journal = store
            .export_record(upgraded.commit_seq)
            .expect("journal")
            .expect("record");
        let install = journal.definition_install.expect("typed readmission");
        assert_eq!(install.readmission, Some(readmission));
        assert_eq!(install.installed, upgraded);
    }
}

use crate::suites::quantity_support as quantity_v2_support;

#[test]
fn retry_binds_the_original_quantity_across_definition_changes() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    norn_testkit::check_property(
        &norn_testkit::Settings::new(file!()).cases(4),
        &(10i128..80),
        |funding| {
            runtime.block_on(
                quantity_retry_binds_first_definition_and_submitted_values_before_new_defaults(
                    funding,
                ),
            );
            Ok(())
        },
    );
}

async fn quantity_retry_binds_first_definition_and_submitted_values_before_new_defaults(
    funding: i128,
) {
    use norn_kernel::{CellCommit, FactKey, FactMutation, FactVersion, FactWrite, LogicalTime};
    let original = quantity_retry_model("first-default");
    let mut cell = RetryCell::new(
        HostStore::open_in_memory(original.clone()).expect("store"),
        SCOPE,
        |_| "ok".into(),
    )
    .expect("host");
    install_quantity_retry_definition(&mut cell, original, 1, 'a', 0);
    cell.advance_to(LogicalTime::from_millis(2));
    cell.commit_quantity(&quantity_v2_support::define(), "define")
        .expect("define quantity");
    let mut quantity = quantity_v2_support::post(0, "fund", "fund", funding);
    quantity.balance_versions = cell
        .owner()
        .read()
        .quantity_balance_versions("main", &quantity)
        .expect("fences");
    let mut commit = CellCommit::empty();
    commit.writes.push(FactWrite {
        key: FactKey::new("defs.Item", "quantity-item"),
        expected: FactVersion::ABSENT,
        mutation: FactMutation::Put {
            values: BTreeMap::from([("name".into(), Value::String("original".into()))]),
        },
    });
    let first = cell
        .commit_with_partition_postings(commit.clone(), std::slice::from_ref(&quantity), "first")
        .expect("combined first commit");
    let pinned = cell
        .owner()
        .read()
        .receipt_by_idempotency_key("main", "first")
        .expect("receipt")
        .expect("first");
    assert_eq!(pinned.body.definitions_version, 1);
    let mut held = quantity_v2_support::reserve(0, "later-hold", 5, 100);
    held.balance_versions = cell
        .owner()
        .read()
        .quantity_balance_versions("main", &held)
        .expect("hold fences");
    cell.commit_quantity(&held, "later-hold")
        .expect("quantity state progresses before retry");

    let candidate = quantity_retry_model("later-default");
    install_quantity_retry_definition(&mut cell, candidate.clone(), 3, 'b', 1);
    cell.advance_to(LogicalTime::from_millis(4));
    let before = cell.owner().read().dump().expect("dump");
    let qref = std::slice::from_ref(&quantity);
    assert_eq!(
        cell.commit_with_partition_postings(commit.clone(), qref, "first")
            .expect("old input replays before defaults"),
        first
    );
    assert_eq!(before, cell.owner().read().dump().expect("no mutation"));
    for changed_version in [false, true] {
        let mut changed = commit.clone();
        let write = &mut changed.writes[0];
        if changed_version {
            write.expected = FactVersion(1);
        } else if let FactMutation::Put { values } = &mut write.mutation {
            values.insert("tag".into(), Value::from("later-default"));
        }
        assert!(matches!(
            cell.commit_with_partition_postings(changed, qref, "first"),
            Err(norn_kernel::CommitError::Host(
                CellError::IdempotencyConflict(_)
            ))
        ));
    }
    let (_directory, mut restored) = restore_quantity_cell(cell.owner(), candidate).await;
    assert_eq!(
        restored
            .commit_with_partition_postings(commit, qref, "first")
            .expect("restored retry"),
        first
    );
    for selected in [&cell, &restored] {
        assert_eq!(
            selected
                .owner()
                .read()
                .receipt_by_idempotency_key("main", "first")
                .expect("receipt"),
            Some(pinned.clone()),
        );
    }
}

type RetryCell = norn_cell::SqliteCell<String, String, String>;

fn quantity_retry_model(tag: &str) -> Model {
    model_from_json(vec![item_type(vec![
        json!({"id":"name","type":{"kind":"text"}}),
        json!({"id":"tag","type":{"kind":"text"},"default":tag}),
    ])])
}

fn install_quantity_retry_definition(
    cell: &mut RetryCell,
    model: Model,
    at: u64,
    digit: char,
    expected: u64,
) {
    let mut input = install_input("quantity", at, &model);
    input.receipt_sha256 = digit.to_string().repeat(64);
    cell.install_definitions(model, input, Some(expected))
        .expect("quantity fixture definitions");
}

async fn restore_quantity_cell(
    store: &HostStore,
    candidate: Model,
) -> (tempfile::TempDir, RetryCell) {
    let dir = tempfile::tempdir().expect("directory");
    let mut exporter =
        norn_cell::export::Exporter::local(&dir.path().join("export")).expect("exporter");
    let ledger_tip = store.ledger_ok();
    for seq in 1..=ledger_tip.commits {
        let record = store.export_record(seq).expect("journal").expect("record");
        exporter.append(&record).await.expect("export");
    }
    let restored_path = dir.path().join("restored.sqlite");
    crate::suites::common::restore_with_source_identity(
        &mut exporter,
        &restored_path,
        candidate.clone(),
        "org_demo/dev",
    )
    .await
    .expect("restore recomputes original fingerprint");
    let restored = norn_cell::SqliteCell::new(
        HostStore::open(&restored_path, candidate, StoreOptions::default())
            .expect("restored store"),
        "org_demo/dev",
        |_| "ok".into(),
    )
    .expect("restored host");
    (dir, restored)
}
