//! PATH-EQ-1 identity and atomicity regressions over the actual SQLite commit seam.
#![cfg(feature = "native")]
use norn_cell::{CellError, CellStore, InstalledDefinitionInput, Model, SqliteCell, StoreOptions};
use norn_ir::{ArtifactEnvelope, ObjectTypeDef};
use norn_kernel::cell_host::JsonObject;
use norn_kernel::{
    CellCommit, CellHost, FactEvent, FactKey, FactMutation, FactVersion, FactWrite, LinkKey,
    LinkMutation, LinkWrite, LogicalTime,
};
use serde_json::json;

#[path = "../../../registry/privacy/src/markings.rs"]
mod privacy;

#[test]
#[allow(
    clippy::expect_used,
    reason = "a failed test step reports its fixture or commit context"
)]
fn privacy_catalog_matches_typed_source() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../registry/privacy/artifacts/privacy.markings.entity.json");
    let generated =
        serde_json::to_value(privacy::artifact().expect("typed catalog")).expect("JSON");
    if std::env::var_os("NORN_PRIVACY_UPDATE").is_some() {
        std::fs::write(
            &path,
            format!(
                "{}\n",
                serde_json::to_string_pretty(&generated).expect("pretty JSON")
            ),
        )
        .expect("regenerate");
    }
    let committed: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(path).expect("catalog")).expect("JSON");
    assert_eq!(generated, committed);
}

#[allow(
    clippy::expect_used,
    reason = "a failed test step reports its fixture or commit context"
)]
fn put(ty: &str, key: &str) -> FactWrite {
    FactWrite {
        key: FactKey::new(ty, key),
        expected: FactVersion::ABSENT,
        mutation: FactMutation::Put {
            values: serde_json::from_value(json!({"display_name":"Identical Party"}))
                .expect("values"),
        },
    }
}
fn edge(source: (&str, &str), role: &str, target: (&str, &str), remove: bool) -> LinkWrite {
    LinkWrite {
        key: LinkKey::new(
            FactKey::new(source.0, source.1),
            role,
            FactKey::new(target.0, target.1),
        ),
        expected: if remove {
            FactVersion(1)
        } else {
            FactVersion::ABSENT
        },
        mutation: if remove {
            LinkMutation::Remove
        } else {
            LinkMutation::Add {
                values: JsonObject::new(),
            }
        },
    }
}
#[allow(
    clippy::expect_used,
    reason = "a failed test step reports its fixture or commit context"
)]
fn types() -> Vec<ObjectTypeDef> {
    vec![
        json!({"name":"test.Party","properties":[{"id":"display_name","type":{"kind":"text"}}]}),
        json!({"name":"test.Settlement","properties":[{"id":"display_name","type":{"kind":"text"}}],"links":[{"id":"payer","target":"test.Party","cardinality":{"to":"one","from":"many"}}]}),
        json!({"name":"test.Invoice","properties":[{"id":"display_name","type":{"kind":"text"}}],"links":[{"id":"buyer","target":"test.Party","cardinality":{"to":"one","from":"many"}},{"id":"settlement","target":"test.Settlement","cardinality":{"to":"one","from":"many"}}]}),
        json!({"name":"test.SpecialInvoice","extends":"test.Invoice","properties":[]}),
    ].into_iter().map(|t| serde_json::from_value(t).expect("type")).collect()
}

#[allow(
    clippy::expect_used,
    reason = "a failed test step reports its fixture or commit context"
)]
fn model() -> Model {
    let types = types();
    let artifact: ArtifactEnvelope = serde_json::from_value(json!({
        "irVersion":"0.1","artifactId":"test.Invoice.entity","namespace":"test","name":"Invoice","version":"1.0.0","kind":"entity","lifecycle":"active","scope":{},"dependencies":[],"provenance":{"source":"system"},
        "payload":{"entityVersion":"2.0","objectType": types.get(2).expect("invoice type"),"extensions":{"norn.path-equations/1.0.0":[{"id":"payer_is_buyer","left":["buyer"],"right":["settlement","payer"]}]}}
    })).expect("equation declaration");
    Model::from_definitions(&types, &[])
        .expect("model")
        .with_governing_laws(&[artifact])
        .expect("retain equations")
}

#[test]
#[allow(
    clippy::expect_used,
    reason = "a failed test step reports its fixture or commit context"
)]
fn same_display_name_different_identity_refuses_without_partial_commit() {
    type Cell = SqliteCell<FactEvent, JsonObject, JsonObject>;
    let initial = model();
    // Export/reopen cannot discard declarations or change their hash.
    let restored = Model::from_snapshot(&initial.definitions_snapshot()).expect("restore");
    assert_eq!(initial.model_hash(), restored.model_hash());
    let mut cell = Cell::new(
        CellStore::open_in_memory(restored).expect("store"),
        "org_demo/dev",
        |c| c.payload.clone(),
    )
    .expect("cell");
    let mut seed = CellCommit::empty();
    seed.writes = vec![
        put("test.Party", "a"),
        put("test.Party", "b"),
        put("test.Settlement", "s"),
        put("test.SpecialInvoice", "i"),
    ];
    seed.links = vec![
        edge(("test.Invoice", "i"), "buyer", ("test.Party", "a"), false),
        edge(
            ("test.Invoice", "i"),
            "settlement",
            ("test.Settlement", "s"),
            false,
        ),
        edge(
            ("test.Settlement", "s"),
            "payer",
            ("test.Party", "a"),
            false,
        ),
    ];
    cell.commit(seed)
        .expect("valid same-transaction graph and inherited equation");
    let before = cell.store().read().receipts().expect("receipts").len();
    let mut bad = CellCommit::empty();
    bad.writes = vec![put("test.Party", "partial")];
    bad.links = vec![
        edge(("test.Settlement", "s"), "payer", ("test.Party", "a"), true),
        edge(
            ("test.Settlement", "s"),
            "payer",
            ("test.Party", "b"),
            false,
        ),
    ];
    let error = cell
        .commit(bad)
        .expect_err("indirect target mutation must refuse");
    assert_eq!(error.code(), "core.graph.invalid_link");
    assert_eq!(
        cell.store().read().receipts().expect("receipts").len(),
        before
    );
    assert!(
        cell.store()
            .read()
            .object(norn_cell::MAIN_WORLD, "test.Party", "partial")
            .expect("read")
            .is_none()
    );
    // Updating both sides atomically is valid; a refused removal did not consume CAS.
    let mut valid = CellCommit::empty();
    valid.links = vec![
        edge(("test.Settlement", "s"), "payer", ("test.Party", "a"), true),
        edge(
            ("test.Settlement", "s"),
            "payer",
            ("test.Party", "b"),
            false,
        ),
        edge(("test.Invoice", "i"), "buyer", ("test.Party", "a"), true),
        edge(("test.Invoice", "i"), "buyer", ("test.Party", "b"), false),
    ];
    cell.commit(valid)
        .expect("atomic replacement satisfies the post-state equation");
}

#[test]
#[allow(
    clippy::expect_used,
    reason = "a failed test step reports its fixture or commit context"
)]
fn new_mismatched_graph_refuses_and_optional_missing_path_is_valid() {
    type Cell = SqliteCell<FactEvent, JsonObject, JsonObject>;
    let mut cell = Cell::new(
        CellStore::open_in_memory(model()).expect("store"),
        "org_demo/dev",
        |c| c.payload.clone(),
    )
    .expect("cell");
    let mut seed = CellCommit::empty();
    seed.writes = vec![
        put("test.Party", "a"),
        put("test.Party", "b"),
        put("test.Settlement", "s"),
    ];
    seed.links = vec![edge(
        ("test.Settlement", "s"),
        "payer",
        ("test.Party", "b"),
        false,
    )];
    cell.commit(seed).expect("settlement");
    let mut bad = CellCommit::empty();
    bad.writes = vec![put("test.Invoice", "i")];
    bad.links = vec![
        edge(("test.Invoice", "i"), "buyer", ("test.Party", "a"), false),
        edge(
            ("test.Invoice", "i"),
            "settlement",
            ("test.Settlement", "s"),
            false,
        ),
    ];
    assert_eq!(
        cell.commit(bad).expect_err("new mismatched paths").code(),
        "core.graph.invalid_link"
    );
    let mut optional = CellCommit::empty();
    optional.writes = vec![put("test.Invoice", "i")];
    optional.links = vec![edge(
        ("test.Invoice", "i"),
        "buyer",
        ("test.Party", "a"),
        false,
    )];
    cell.commit(optional)
        .expect("optional path does not assert existence");
    let mut attach = CellCommit::empty();
    attach.links = vec![edge(
        ("test.Invoice", "i"),
        "settlement",
        ("test.Settlement", "s"),
        false,
    )];
    assert_eq!(
        cell.commit(attach)
            .expect_err("existing subject with link-only write")
            .code(),
        "core.graph.invalid_link"
    );
}

type Cell = SqliteCell<FactEvent, JsonObject, JsonObject>;
const SCOPE: &str = "org_demo/dev";

/// The definitions of `plain` as one install, with the invoice's PATH-EQ-1
/// declaration when `equation` is set, and the model that retains it.
#[allow(
    clippy::expect_used,
    reason = "a failed test step reports its fixture or commit context"
)]
fn install(plain: &Model, equation: bool, at: u64) -> (Model, InstalledDefinitionInput) {
    // Installed sets hold admitted tenant artifacts only, never the host-owned
    // manifest type the projected model adds.
    let mut artifacts: Vec<serde_json::Value> = plain
        .object_types()
        .filter(|object_type| object_type.name.as_str() != norn_kernel::OWNED_ROWS_TYPE)
        .map(|object_type| {
            let name = object_type.name.as_str();
            json!({
                "irVersion": "0.1", "artifactId": format!("{name}.entity"), "kind": "entity",
                "namespace": "test", "name": name.trim_start_matches("test."), "version": "0.1.0",
                "lifecycle": "draft", "scope": {"orgId": "org_demo", "environmentId": "dev"},
                "dependencies": [], "provenance": {"source": "authoring_sdk"},
                "payload": {"entityVersion": "2.0", "objectType": object_type}
            })
        })
        .collect();
    if equation {
        let payload = artifacts
            .iter_mut()
            .filter_map(|artifact| artifact.get_mut("payload"))
            .find(|payload| payload.pointer("/objectType/name") == Some(&json!("test.Invoice")))
            .and_then(serde_json::Value::as_object_mut)
            .expect("invoice payload");
        payload.insert(
            "extensions".to_owned(),
            json!({"norn.path-equations/1.0.0":[
                {"id":"payer_is_buyer","left":["buyer"],"right":["settlement","payer"]}
            ]}),
        );
    }
    let envelopes: Vec<ArtifactEnvelope> =
        serde_json::from_value(serde_json::Value::Array(artifacts)).expect("envelopes");
    let canonical_set = String::from_utf8(
        norn_ir::canonical::canonical_json_of(&envelopes).expect("canonical set"),
    )
    .expect("UTF-8");
    let model = plain
        .clone()
        .with_governing_laws(&envelopes)
        .expect("retained equations");
    (
        model,
        InstalledDefinitionInput {
            canonical_set,
            registry: Vec::new(),
            receipt_sha256: format!("receipt-path-equations-{at}"),
            admission_receipt: None,
            readmission: None,
            diff: json!({"added":{"count":1,"ids":[format!("path-equations-{at}")]}}),
            installed_at: at,
            layout: None,
        },
    )
}

/// An invoice whose buyer is `buyer` and whose settlement's payer is `payer`.
fn invoice_graph(buyer: &str, payer: &str) -> CellCommit<FactEvent, JsonObject, JsonObject> {
    let mut seed = CellCommit::empty();
    seed.writes = vec![
        put("test.Party", "a"),
        put("test.Party", "b"),
        put("test.Settlement", "s"),
        put("test.SpecialInvoice", "i"),
    ];
    seed.links = vec![
        edge(("test.Invoice", "i"), "buyer", ("test.Party", buyer), false),
        edge(
            ("test.Invoice", "i"),
            "settlement",
            ("test.Settlement", "s"),
            false,
        ),
        edge(
            ("test.Settlement", "s"),
            "payer",
            ("test.Party", payer),
            false,
        ),
    ];
    seed
}

/// Moves the settlement's payer from `from` to `to`.
fn repay(from: &str, to: &str) -> CellCommit<FactEvent, JsonObject, JsonObject> {
    let mut commit = CellCommit::empty();
    commit.links = vec![
        edge(
            ("test.Settlement", "s"),
            "payer",
            ("test.Party", from),
            true,
        ),
        edge(("test.Settlement", "s"), "payer", ("test.Party", to), false),
    ];
    commit
}

#[test]
#[allow(
    clippy::expect_used,
    clippy::panic,
    reason = "a failed test step reports its fixture or commit context"
)]
fn install_refuses_an_equation_the_live_graph_already_violates() {
    let plain = Model::from_definitions(&types(), &[]).expect("model");
    let (v1, input) = install(&plain, false, 1);
    let mut cell = Cell::new(
        CellStore::open_in_memory(v1.clone()).expect("store"),
        SCOPE,
        |c| c.payload.clone(),
    )
    .expect("cell");
    cell.install_definitions(v1, input, Some(0)).expect("v1");
    // Buyer A, settlement payer B: admitted while no equation is installed.
    cell.commit(invoice_graph("a", "b"))
        .expect("no equation governs v1");
    let (v2, input) = install(&plain, true, 2);
    let error = cell
        .install_definitions(v2.clone(), input.clone(), Some(1))
        .expect_err("buyer = settlement.payer is already violated");
    let CellError::DefinitionLawRefused { findings, .. } = error else {
        panic!("expected a path-equation install refusal, got {error:?}");
    };
    let finding = findings.first().expect("one finding");
    assert_eq!(findings.len(), 1, "{findings:?}");
    assert_eq!(finding.object_type, "test.SpecialInvoice");
    assert_eq!(finding.id, "i");
    assert_eq!(finding.law.as_deref(), Some("test.Invoice.payer_is_buyer"));
    assert!(!finding.unchecked, "{finding:?}");
    assert!(finding.message.contains("core.graph.invalid_link"));
    assert_eq!(
        cell.store()
            .read()
            .active_definitions_version()
            .expect("version"),
        Some(1),
        "a refused install leaves v1 active"
    );
    // Once the live graph satisfies the equation, the same install admits it.
    cell.commit(repay("b", "a")).expect("repair under v1");
    cell.install_definitions(v2, input, Some(1))
        .expect("a satisfied equation installs");
    // A payer link never held before, so the refusal is the equation's own.
    let mut breaking = repay("a", "c");
    breaking.writes = vec![put("test.Party", "c")];
    assert_eq!(
        cell.commit(breaking)
            .expect_err("v2 enforces the equation")
            .code(),
        "core.graph.invalid_link"
    );
}

#[test]
#[allow(
    clippy::expect_used,
    reason = "a failed test step reports its fixture or commit context"
)]
fn sibling_handle_with_a_stale_model_cannot_commit_under_new_definitions() {
    let dir = tempfile::tempdir().expect("temporary cell");
    let path = dir.path().join("cell.sqlite");
    let plain = Model::from_definitions(&types(), &[]).expect("model");
    let (v1, input) = install(&plain, false, 1);
    let mut first = Cell::open(&path, v1.clone(), StoreOptions::default(), SCOPE, |c| {
        c.payload.clone()
    })
    .expect("first handle");
    first
        .install_definitions(v1.clone(), input, Some(0))
        .expect("v1");
    first
        .commit(invoice_graph("a", "a"))
        .expect("consistent graph");
    // The second handle caches the v1 model, which declares no equation.
    let mut stale = Cell::open(&path, v1, StoreOptions::default(), SCOPE, |c| {
        c.payload.clone()
    })
    .expect("second handle");
    let (v2, input) = install(&plain, true, 2);
    first
        .install_definitions(v2, input, Some(1))
        .expect("the first handle installs the equation");
    let receipts = first.store().read().receipts().expect("receipts").len();
    stale.advance_to(LogicalTime::from_millis(10));
    let error = stale
        .commit(repay("a", "b"))
        .expect_err("v1 guards cannot admit a commit the v2 receipt would name");
    assert!(
        format!("{error:?}").contains("DefinitionVersionConflict"),
        "{error:?}"
    );
    assert!(
        format!("{error:?}").contains("expected: Some(1), actual: Some(2)"),
        "{error:?}"
    );
    assert_eq!(
        stale.store().read().receipts().expect("receipts").len(),
        receipts,
        "the stale handle committed nothing"
    );
    // The handle holding the active model refuses the same write on its merits.
    first.advance_to(LogicalTime::from_millis(10));
    assert_eq!(
        first
            .commit(repay("a", "b"))
            .expect_err("v2 enforces the equation")
            .code(),
        "core.graph.invalid_link"
    );
}
/// These backfills carry no calls, so nothing is ever authorized.
struct NoCalls;

impl norn_kernel::ActionAuthorizer for NoCalls {
    fn authorize(
        &self,
        _: &norn_kernel::ActionAuthzRequest<'_>,
    ) -> Result<(), norn_kernel::ActionDenial> {
        Ok(())
    }
}

#[test]
#[allow(
    clippy::expect_used,
    clippy::panic,
    reason = "a failed test step reports its fixture or commit context"
)]
fn backfill_install_refuses_an_equation_a_remaining_row_violates() {
    let plain = Model::from_definitions(&types(), &[]).expect("model");
    let (v1, input) = install(&plain, false, 1);
    let mut cell = Cell::new(
        CellStore::open_in_memory(v1.clone()).expect("store"),
        SCOPE,
        |c| c.payload.clone(),
    )
    .expect("cell");
    cell.install_definitions(v1, input, Some(0)).expect("v1");
    cell.commit(invoice_graph("a", "b"))
        .expect("no equation governs v1");
    let (v2, input) = install(&plain, true, 2);
    let error = cell
        .install_definitions_with_backfill(v2, &input, Some(1), &[], &NoCalls)
        .expect_err("the backfill leaves buyer != settlement.payer");
    let CellError::DefinitionLawRefused { findings, .. } = error else {
        panic!("expected a path-equation install refusal, got {error:?}");
    };
    assert_eq!(findings.len(), 1, "{findings:?}");
    let finding = findings.first().expect("one finding");
    assert_eq!(
        (finding.object_type.as_str(), finding.id.as_str()),
        ("test.SpecialInvoice", "i")
    );
    assert_eq!(finding.law.as_deref(), Some("test.Invoice.payer_is_buyer"));
    assert_eq!(
        cell.store()
            .read()
            .active_definitions_version()
            .expect("version"),
        Some(1),
        "the refused backfill install rolled back"
    );
}

#[test]
#[allow(
    clippy::expect_used,
    reason = "a failed test step reports its fixture or commit context"
)]
fn stale_handle_backfill_install_is_refused_inside_its_transaction() {
    let dir = tempfile::tempdir().expect("temporary cell");
    let path = dir.path().join("cell.sqlite");
    let plain = Model::from_definitions(&types(), &[]).expect("model");
    let (v1, input) = install(&plain, false, 1);
    let mut first = Cell::open(&path, v1.clone(), StoreOptions::default(), SCOPE, |c| {
        c.payload.clone()
    })
    .expect("first handle");
    first
        .install_definitions(v1.clone(), input, Some(0))
        .expect("v1");
    first
        .commit(invoice_graph("a", "a"))
        .expect("consistent graph");
    let mut stale = Cell::open(&path, v1, StoreOptions::default(), SCOPE, |c| {
        c.payload.clone()
    })
    .expect("second handle");
    let (v2, input) = install(&plain, true, 2);
    first
        .install_definitions(v2, input, Some(1))
        .expect("the first handle installs v2");
    // No expected version: only the stale-model fence can refuse it.
    let (v3, input) = install(&plain, true, 3);
    let error = stale
        .install_definitions_with_backfill(v3, &input, None, &[], &NoCalls)
        .expect_err("a v1 handle cannot migrate from v2");
    assert!(
        matches!(
            error,
            CellError::DefinitionVersionConflict {
                expected: Some(1),
                actual: Some(2)
            }
        ),
        "{error:?}"
    );
    assert_eq!(
        first
            .store()
            .read()
            .active_definitions_version()
            .expect("version"),
        Some(2)
    );
}
