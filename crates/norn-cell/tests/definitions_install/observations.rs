use super::super::common::{SeededStore, open_unsynced_store};
use super::{
    storage::{CountedEngine, WriteCounter},
    *,
};

type QualityCell = norn_cell::SqliteCell<
    norn_kernel::ObservationEvent,
    norn_ir::RuntimeObject,
    norn_ir::RuntimeObject,
>;

fn purity_quality_host(path: &Path) -> QualityCell {
    static ERROR: OnceLock<SeededStore> = OnceLock::new();
    quality_cell(
        ERROR
            .get_or_init(|| SeededStore::capture(|path| install_purity_store(path, "error")))
            .open(path),
    )
}

fn warning_quality_host(path: &Path) -> QualityCell {
    static WARNING: OnceLock<SeededStore> = OnceLock::new();
    quality_cell(
        WARNING
            .get_or_init(|| SeededStore::capture(|path| install_purity_store(path, "warning")))
            .open(path),
    )
}

fn quality_cell(store: CellStore) -> QualityCell {
    QualityCell::new(store, SCOPE, |_| BTreeMap::new()).expect("host")
}

fn install_purity_store(path: &Path, severity: &str) -> CellStore {
    let object = json!({"name":"quality.Measurement", "properties":[{"id":"purity", "type":{"kind":"decimal", "scale":6}}]});
    let artifacts: Vec<norn_ir::ArtifactEnvelope> = serde_json::from_value(json!([{"irVersion":"0.1", "artifactId":"quality.Measurement.entity", "kind":"entity", "namespace":"quality", "name":"Measurement", "version":"0.1.0", "lifecycle":"draft", "scope":{"orgId":"org_demo", "environmentId":"dev"}, "dependencies":[], "provenance":{"source":"authoring_sdk"}, "payload":{"entityVersion":"2.0", "objectType":object}}, {"irVersion":"0.1", "artifactId":"quality.purity.law", "kind":"law", "namespace":"quality", "name":"purity", "version":"0.1.0", "lifecycle":"draft", "scope":{"orgId":"org_demo", "environmentId":"dev"}, "dependencies":[{"artifactId":"quality.Measurement.entity", "kind":"entity", "version":"0.1.0", "required":true}], "provenance":{"source":"authoring_sdk"}, "payload":{ "lawVersion":"0.1", "id":"purity_in_range", "owner":"quality.controls", "severity":severity, "rationale":"Purity must be within zero and one", "provenance":{"source":"authoring_sdk"}, "subject":"quality.Measurement", "scope":{"root":{"kind":"entity", "id":"quality.Measurement"}, "objectTypes":["quality.Measurement"]}, "modality":{"kind":"always"}, "response":{"kind":"predicate", "expression":"self.purity >= 0 and self.purity <= 1"} }}])).expect("typed synthetic declarations");
    assert_eq!(
        norn_checker::check_artifact_set(
            &artifacts,
            &norn_checker::EntityArtifactSetContext {
                registry: &std::collections::BTreeSet::new(),
                base: &[],
                tenant: None
            }
        ),
        []
    );
    let model =
        Model::from_definitions(&[serde_json::from_value(object).expect("measurement")], &[])
            .expect("model")
            .with_governing_laws(&artifacts)
            .expect("laws");
    let mut input = install_input("quality", 1_793_527_260_000, &model);
    input.canonical_set = String::from_utf8(
        norn_ir::canonical::canonical_json_of(&artifacts).expect("canonical set"),
    )
    .expect("UTF8");
    let mut store = CellStore::open(path, model.clone(), StoreOptions::default()).expect("store");
    store
        .install_definitions(model, input, Some(0), "org_demo/dev")
        .expect("admitted definitions");
    store
}

fn capture_purity(cell: &mut QualityCell, delivery: &str, purity: &str) {
    capture_purity_with_retry(cell, delivery, purity, true);
}

fn capture_purity_with_retry(
    cell: &mut norn_cell::SqliteCell<
        norn_kernel::ObservationEvent,
        norn_kernel::cell_host::JsonObject,
        norn_kernel::cell_host::JsonObject,
    >,
    delivery: &str,
    purity: &str,
    check_retry: bool,
) {
    use norn_kernel::snapshot_observe::{ObservedSnapshot, commit_observed_snapshot};
    use norn_kernel::{
        CellHost, DecisionTurn, FactKey, ObservationId, Observed, Provenance, TypeCatalog, World,
        load_slice,
    };
    let values = BTreeMap::from([(
        "purity".to_owned(),
        Value::from_json_text(purity).expect("exact decimal"),
    )]);
    let provenance: norn_ir::InstanceProvenance = serde_json::from_value(json!({"source":{"system":"synthetic-erpnext", "record":"Stock Entry Measurement/MEAS-1"}, "mappingVersion":"synthetic.measurements@1", "recordedAt":"2026-11-01T10:01:00Z", "sourceFields":["purity"]})).expect("source provenance");
    let observed = Observed {
        id: ObservationId(delivery.to_owned()),
        provenance: Provenance {
            source: "synthetic-erpnext".into(),
            source_id: "Stock Entry Measurement/MEAS-1".into(),
            observed_at: cell.now(),
            mapping_version: "synthetic.measurements@1".into(),
        },
        input: BTreeMap::from([
            ("values".into(), Value::Object(values.clone())),
            (
                "provenance".into(),
                norn_ir::runtime::encode(&provenance).expect("provenance"),
            ),
        ]),
    };
    assert!(cell.inject(&observed).expect("capture"));
    assert!(!cell.inject(&observed).expect("same source delivery"));
    let pending = cell.observe().expect("observe").expect("pending");
    let model = cell.store().model().clone();
    let catalog = TypeCatalog::new(model.object_types()).with_governing_laws(model.law_artifacts());
    let key = FactKey::new("quality.Measurement", "MEAS-1");
    let slice = load_slice(cell, [key.clone()]).expect("slice");
    let turn = DecisionTurn {
        id: delivery.into(),
        now: cell.now(),
        world: World::Main,
        consumes: Some(pending.consumed()),
    };
    let snapshot = ObservedSnapshot {
        key: &key,
        values: &values,
        lifecycles: &[],
        provenance: &provenance,
    };
    commit_observed_snapshot(cell, &catalog, &slice, &turn, snapshot)
        .expect("source violation remains captured");
    if !check_retry {
        return;
    }
    let retry = commit_observed_snapshot(cell, &catalog, &slice, &turn, snapshot)
        .expect_err("consumed delivery");
    assert!(matches!(
        retry,
        norn_kernel::snapshot_observe::ObservationCommitRefusal::Commit(
            norn_kernel::CommitError::NotPending { .. }
        )
    ));
}

fn install_quality_upgrade(path: &Path) -> (CellStore, String) {
    let mut cell = purity_quality_host(path);
    capture_purity(&mut cell, "original", "1.20");
    let original = quality_review(&cell)[0].id.clone();

    let previous = cell.store().defs(None).expect("installed");
    let mut artifacts: Vec<norn_ir::ArtifactEnvelope> =
        serde_json::from_str(&previous.canonical_set).expect("artifacts");
    let mut snapshot = cell.store().model().definitions_snapshot();
    let mut law = serde_json::to_value(&artifacts[1]).expect("law");
    law["version"] = json!("0.2.0");
    law["payload"]["response"]["expression"] = json!("self.purity >= 0 and self.purity <= 0.5");
    artifacts[1] = serde_json::from_value(law).expect("tightened law");
    snapshot.law_artifacts = vec![artifacts[1].clone()];
    let model = Model::from_snapshot(&snapshot).expect("retained candidate");
    let mut input = install_input(
        "tightened",
        previous.installed_at.checked_add(1).expect("next epoch"),
        &model,
    );
    input.canonical_set = String::from_utf8(
        norn_ir::canonical::canonical_json_of(&artifacts).expect("canonical set"),
    )
    .expect("UTF8");
    let old_model = cell.store().model().clone();
    drop(cell);
    let mut store = CellStore::open(path, old_model, StoreOptions::default()).expect("store");
    store
        .install_definitions(model, input, Some(previous.version), "org_demo/dev")
        .expect("upgrade");
    let mut cell = quality_cell(store);
    assert_eq!(
        quality_review(&cell)[0].status,
        norn_ir::DataQualityFindingStatus::Open
    );
    capture_purity(&mut cell, "still-invalid", "1.30");
    assert!(
        quality_review(&cell)
            .iter()
            .all(|f| f.status == norn_ir::DataQualityFindingStatus::Open)
    );
    (cell.into_store(), original)
}

fn quality_review(cell: &QualityCell) -> Vec<norn_ir::DataQualityFinding> {
    cell.store()
        .read()
        .observation_findings(MAIN_WORLD, "quality.Measurement", "MEAS-1")
        .expect("version-bound review")
}

#[test]
fn obs_recovery_upgrade_uses_each_findings_retained_model() {
    let (seed, original) = SeededStore::capture_with(install_quality_upgrade);
    hegel::hegel(|tc| {
        let fraction = tc.draw(
            hegel::generators::integers::<u16>()
                .min_value(501)
                .max_value(999),
        );
        let directory = tempfile::tempdir().expect("directory");
        let path = directory.path().join("upgrade.sqlite");
        let mut cell = quality_cell(seed.open(&path));
        capture_purity(&mut cell, "passes-old-law", &format!("0.{fraction:03}"));
        let findings = quality_review(&cell);
        assert_eq!(
            findings
                .iter()
                .find(|f| f.id == original)
                .expect("original retained")
                .status,
            norn_ir::DataQualityFindingStatus::Resolved
        );
        assert!(
            findings
                .iter()
                .any(|f| f.status == norn_ir::DataQualityFindingStatus::Open)
        );
        assert!(
            cell.store()
                .read()
                .authoritative_object(MAIN_WORLD, "quality.Measurement", "MEAS-1")
                .expect("still quarantined")
                .is_none()
        );
        capture_purity(&mut cell, "passes-both-laws", "0.40");
        assert!(
            quality_review(&cell)
                .iter()
                .all(|f| f.status == norn_ir::DataQualityFindingStatus::Resolved)
        );
        assert!(
            cell.store()
                .read()
                .authoritative_object(MAIN_WORLD, "quality.Measurement", "MEAS-1")
                .expect("recovered")
                .is_some()
        );
        assert_recovered_finding_is_anchored(&cell, &path, &original);
    });
}

fn assert_recovered_finding_is_anchored(cell: &QualityCell, path: &Path, finding_id: &str) {
    let original_event = cell
        .store()
        .read()
        .ledger_page(0, 100)
        .expect("history")
        .into_iter()
        .find(|e| {
            e.event
                .get("fact")
                .and_then(|f| f.get("id"))
                .and_then(Value::as_str)
                == Some(finding_id)
        })
        .expect("original event");
    assert_eq!(
        original_event
            .event
            .get("fact")
            .and_then(|f| f.get("status"))
            .and_then(Value::as_str),
        Some("open")
    );
    let engine = NativeEngine::open(path, StoreOptions::default()).expect("cache connection");
    engine
        .execute(
            &format!(
                "UPDATE {} SET {} = {} + 1",
                quote_identifier("o:quality.Measurement"),
                quote_identifier(VERSION_COLUMN),
                quote_identifier(VERSION_COLUMN)
            ),
            &[],
        )
        .expect("unproven mutable version");
    assert!(
        cell.store()
            .read()
            .observation_findings(MAIN_WORLD, "quality.Measurement", "MEAS-1")
            .is_err(),
        "unproven correction refuses"
    );
}

#[test]
fn obs_evidence_idempotent_capture_reuses_the_original_finding_cutoff() {
    let directory = tempfile::tempdir().expect("directory");
    let path = directory.path().join("cutoff.sqlite");
    let mut cell = purity_quality_host(&path);
    capture_purity(&mut cell, "initial", "1.20");
    let model = cell.store().model().clone();
    let original = cell
        .store()
        .read()
        .ledger_page(0, 20)
        .expect("ledger")
        .into_iter()
        .find(|event| event.event.get("op").and_then(Value::as_str) == Some("data_quality_finding"))
        .expect("finding");
    let original: norn_ir::DataQualityFinding =
        norn_ir::runtime::decode(original.event.get("fact").expect("fact")).expect("decode");
    let finding = norn_ir::DataQualityFinding::v2(
        norn_ir::DataQualityRuleRef::Builtin {
            id: "test.capture.retry".into(),
            version: "1".into(),
        },
        original.subjects,
        original.severity,
        original.message,
        original.outcome,
        original.provenance,
        original.first_seen,
        original.last_seen,
        original.status,
    )
    .expect("source finding")
    .with_evidence_digest(original.evidence_digest.expect("digest"))
    .expect("identity");
    drop(cell);
    let mut store = CellStore::open(&path, model, StoreOptions::default()).expect("store");
    let fact = norn_ir::runtime::encode(&finding).expect("encoded finding");
    store
        .inject("retry-producer", &fact)
        .expect("committed producer preimage");
    let batch = norn_cell::CommitBatch {
        world: MAIN_WORLD.into(),
        scope: "org_demo/dev".into(),
        logical_time: store.read().clock_floor().expect("clock"),
        idempotency_key: Some("finding-request".into()),
        consumes: Some(norn_cell::Consumption::Observation {
            observation_id: "retry-producer".into(),
        }),
        events: vec![norn_ir::runtime_object! {"op"=>"data_quality_finding", "fact"=>fact}],
        ..norn_cell::CommitBatch::default()
    };
    assert!(matches!(
        store.commit(&batch).expect("first"),
        norn_cell::CommitOutcome::Committed(_)
    ));
    assert!(matches!(
        store.commit(&batch).expect("normalized retry"),
        norn_cell::CommitOutcome::Replayed(_)
    ));
    let retained = store
        .read()
        .ledger_page(0, 100)
        .expect("ledger")
        .into_iter()
        .filter(|entry| {
            entry
                .event
                .get("fact")
                .and_then(|fact| fact.get("id"))
                .and_then(Value::as_str)
                == Some(finding.id.as_str())
        })
        .count();
    assert_eq!(retained, 1);
}

#[test]
fn obs_evidence_legacy_candidates_do_not_block_a_verified_producer() {
    let directory = tempfile::tempdir().expect("directory");
    let mut source = purity_quality_host(&directory.path().join("source.sqlite"));
    capture_purity(&mut source, "source", "1.20");
    let event = source
        .store()
        .read()
        .ledger_page(0, 20)
        .expect("history")
        .into_iter()
        .find(|entry| entry.event.get("op").and_then(Value::as_str) == Some("data_quality_finding"))
        .expect("finding")
        .event;
    let path = directory.path().join("legacy.sqlite");
    let cell = purity_quality_host(&path);
    let model = cell.store().model().clone();
    drop(cell);
    let mut store = CellStore::open(&path, model, StoreOptions::default()).expect("store");
    for index in 0..65 {
        store
            .commit(&norn_cell::CommitBatch {
                world: MAIN_WORLD.into(),
                scope: "org_demo/dev".into(),
                logical_time: store.read().clock_floor().expect("clock"),
                idempotency_key: Some(format!("legacy-{index}")),
                events: vec![event.clone()],
                ..norn_cell::CommitBatch::default()
            })
            .expect("unproven legacy metadata");
    }
    let mut cell =
        norn_cell::SqliteCell::new(store, "org_demo/dev", |_| BTreeMap::new()).expect("host");
    capture_purity(&mut cell, "first-proven", "1.20");
    capture_purity(&mut cell, "redelivery", "1.20");
    let reader = cell.store().read();
    let entries = reader.ledger_page(0, 200).expect("history");
    let mut verified = 0;
    for entry in entries.iter().filter(|entry| {
        entry.event.get("op").and_then(Value::as_str) == Some("data_quality_finding")
    }) {
        if reader
            .verified_history_event(entry)
            .expect("proof")
            .is_some()
        {
            verified += 1;
        }
    }
    assert_eq!(verified, 1, "proof search passes the first candidate page");
    assert_eq!(
        reader
            .observation_findings(MAIN_WORLD, "quality.Measurement", "MEAS-1")
            .expect("paged review")
            .len(),
        1
    );
    assert!(
        reader
            .object(MAIN_WORLD, "quality.Measurement", "MEAS-1")
            .expect("raw")
            .is_some()
    );
}

fn mapping_bundle_store(path: &Path) -> CellStore {
    static SEED: OnceLock<SeededStore> = OnceLock::new();
    SEED.get_or_init(|| SeededStore::capture(install_mapping_bundle_store))
        .open(path)
}

fn install_mapping_bundle_store(path: &Path) -> CellStore {
    let cell = purity_quality_host(path);
    let previous = cell.store().defs(None).expect("installed");
    let mut artifacts: Vec<norn_ir::ArtifactEnvelope> =
        serde_json::from_str(&previous.canonical_set).expect("retained");
    let mut entity = serde_json::to_value(&artifacts[0]).expect("entity");
    entity["payload"]["objectType"]["implements"] = json!(["quality.Measured"]);
    entity["dependencies"] = json!([{ "artifactId":"quality.Measured.interface", "kind":"entity", "version":"0.1.0", "required":true }]);
    artifacts[0] = serde_json::from_value(entity.clone()).expect("entity");
    entity["dependencies"] = json!([]);
    let interface = json!({"name":"quality.Measured", "properties":[{"id":"purity", "type":{"kind":"decimal", "scale":6}}]});
    entity["artifactId"] = json!("quality.Measured.interface");
    entity["payload"] = json!({"entityVersion":"2.0", "interface":interface});
    artifacts.push(serde_json::from_value(entity).expect("interface"));
    let mut source: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../fixtures/ir/synthetic-contact.source_schema.json"
    ))
    .expect("source fixture");
    source["artifactId"] = json!("quality.source");
    source["payload"]["source"] = json!({"system":"synthetic-erpnext", "instance":"demo"});
    source["payload"]["fields"] = json!([{"dataset":"Rows", "name":"name", "ordinal":0, "nativeType":"text", "typeCandidate":{"type":"string", "origin":"declared"}, "required":true}, {"dataset":"Rows", "name":"purity", "ordinal":1, "nativeType":"decimal", "typeCandidate":{"type":"decimal", "origin":"declared"}, "required":true}]);
    let source: norn_ir::ArtifactEnvelope = serde_json::from_value(source).expect("source");
    let pin = norn_checker::ArtifactRef::of(&source).expect("source pin");
    let mut mapping: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../fixtures/ir/synthetic-rows.mapping.json"
    ))
    .expect("mapping fixture");
    mapping["artifactId"] = json!("quality.mapping");
    mapping["dependencies"] = json!([{"artifactId":"quality.source", "kind":"source_schema", "version":"1.0.0", "required":true}, {"artifactId":"quality.Measurement.entity", "kind":"entity", "version":"0.1.0", "required":true}, {"artifactId":"quality.Measured.interface", "kind":"entity", "version":"0.1.0", "required":true}]);
    mapping["payload"]["source"] =
        json!({"schemaId":"quality.source", "version":"1.0.0", "sha256":pin.sha256});
    mapping["payload"]["interfaces"] = json!(["quality.Measured.interface"]);
    mapping["payload"]["maps"] = json!([{"id":"measurement", "source":{"dataset":"Rows"}, "target":{"entity":"quality.Measurement.entity", "interface":"quality.Measured.interface"}, "subject":"input.name", "sourceRecord":"input.name", "properties":[{"property":"purity", "value":"input.purity"}]}]);
    artifacts.push(source);
    let mut alternate = mapping.clone();
    alternate["artifactId"] = json!("quality.alternate");
    alternate["payload"]["maps"][0]["subject"] = json!("input.name + '-ALT'");
    artifacts.push(serde_json::from_value(alternate).expect("alternate role"));
    artifacts.push(serde_json::from_value(mapping).expect("mapping"));
    let object =
        serde_json::to_value(&artifacts[0]).expect("object")["payload"]["objectType"].clone();
    let model = Model::from_definitions_with_interfaces(
        &[
            serde_json::from_value(object).expect("object"),
            norn_cell::observed_tombstone_record_type(),
        ],
        &[],
        &[serde_json::from_value(interface).expect("interface")],
    )
    .expect("model")
    .with_governing_laws(&artifacts)
    .expect("laws");
    let findings = norn_checker::check_artifact_set(
        &artifacts,
        &norn_checker::EntityArtifactSetContext {
            registry: &std::collections::BTreeSet::new(),
            base: &[],
            tenant: None,
        },
    );
    assert_eq!(findings, [], "{findings:?}");
    let old_model = cell.store().model().clone();
    drop(cell);
    let mut store = CellStore::open(path, old_model, StoreOptions::default()).expect("store");
    let mut installation = install_input(
        "bundle",
        previous.installed_at.checked_add(1).expect("next epoch"),
        &model,
    );
    installation.canonical_set =
        String::from_utf8(norn_ir::canonical::canonical_json_of(&artifacts).expect("canonical"))
            .expect("UTF8");
    store
        .install_definitions(model, installation, Some(previous.version), "org_demo/dev")
        .expect("admission");
    store
}

fn bundle_input() -> norn_cell::mapping_bundle::MappingInput {
    norn_cell::mapping_bundle::MappingInput {
        mapping: "quality.mapping".into(),
        dataset: "Rows".into(),
        connector_instance: "demo".into(),
        partition: "measurements".into(),
        recorded_at: norn_ir::provenance::UtcTimestamp("2026-11-01T10:01:00Z".into()),
    }
}
fn bundle_raw(name: &str, purity: &str) -> norn_kernel::Observed<Value> {
    let payload = Value::from_json_text(format!(r#"{{"name":"{name}","purity":{purity}}}"#))
        .expect("payload");
    let hash = norn_ir::canonical::HashProfile::Norn1
        .hash_json(serde_json::to_string(&payload).expect("JSON"))
        .expect("digest");
    norn_kernel::Observed {
        id: norn_kernel::ObservationId("delivery".into()),
        provenance: norn_kernel::Provenance {
            source: "synthetic-erpnext".into(),
            source_id: name.into(),
            mapping_version: "pipeline/1".into(),
            observed_at: norn_kernel::LogicalTime::from_millis(1_793_527_260_000),
        },
        input: norn_ir::runtime_object! {"contract"=>"norn.raw_observation/v1", "source"=>"synthetic-erpnext", "source_id"=>name, "event_id"=>"1", "source_version"=>"1", "pipeline_version"=>"pipeline/1", "kind"=>"upsert", "extracted_at"=>1_793_527_260_000u64, "payload"=>payload, "payload_digest"=>hash},
    }
}

norn_testkit::proptest::proptest! {
    #[test]
    fn mapping_bundle_identity_pins_evidence_and_redelivery(name in "[A-Z]{1,12}", fraction in 1u16..1000, deliveries in 2usize..5) {
        let dir = tempfile::tempdir().expect("directory");
        let mut store = mapping_bundle_store(&dir.path().join("bundle.sqlite"));
        let raw = bundle_raw(&name, &format!("1.{fraction:03}"));
        let input = bundle_input();
        let (id, inserted) = store.inject_mapping_bundle(&raw, &input).expect("capture");
        norn_testkit::proptest::prop_assert!(inserted);
        for delivery in 1..deliveries {
            let mut redelivery = raw.clone();
            redelivery.id.0 = format!("local-delivery-{delivery}");
            redelivery.provenance.observed_at = norn_kernel::LogicalTime::from_millis(u64::try_from(delivery).expect("metadata"));
            let (replayed, inserted) = store.inject_mapping_bundle(&redelivery, &input).expect("replay");
            norn_testkit::proptest::prop_assert_eq!(&replayed, &id);
            norn_testkit::proptest::prop_assert!(!inserted);
        }
        let pending = store.read().pending_observations().expect("inbox");
        norn_testkit::proptest::prop_assert_eq!(pending.len(), 1);
        let observed: norn_kernel::Observed<Value> = norn_ir::runtime::decode(&pending[0].observed).expect("envelope");
        let bundle: norn_cell::mapping_bundle::MappingBundle = norn_ir::runtime::decode(&observed.input).expect("bundle");
        norn_testkit::proptest::prop_assert_eq!(&bundle.raw, &raw.input);
        norn_testkit::proptest::prop_assert_eq!(bundle.records.len(), 1);
        store.read().recheck_mapping_bundle(&bundle).expect("cell recomputation");
        let mut unknown_pin = bundle.clone(); unknown_pin.definitions_version = u64::MAX;
        norn_testkit::proptest::prop_assert!(matches!(store.read().recheck_mapping_bundle(&unknown_pin), Err(CellError::MappingBundleMismatch)), "unretained definition pin refuses stably");
        let mut altered = bundle; altered.records.clear();
        norn_testkit::proptest::prop_assert!(matches!(store.read().recheck_mapping_bundle(&altered), Err(CellError::MappingBundleMismatch)), "derived output refuses");
        let mut changed = input; changed.partition.push('x');
        let (different, _) = store.inject_mapping_bundle(&raw, &changed).expect("other pins");
        norn_testkit::proptest::prop_assert_ne!(different, id);
    }
}

#[test]
fn mapping_bundle_processing_replay_has_one_bundle_and_finding() {
    let directory = tempfile::tempdir().expect("directory");
    let path = directory.path().join("mapped.sqlite");
    let mut store = mapping_bundle_store(&path);
    let raw = bundle_raw("MEAS-1", "1.20");
    let input = bundle_input();
    let model = store.model().clone();
    // The two- and three-delivery histories are prefixes of the four-delivery
    // history. Check the same state and restart after every delivery.
    for index in 0..4 {
        let (id, inserted) = store.inject_mapping_bundle(&raw, &input).expect("capture");
        assert_eq!(inserted, index == 0);
        let mut cell =
            norn_cell::SqliteCell::new(store, "org_demo/dev", |_| BTreeMap::new()).expect("driver");
        assert_eq!(
            cell.process_mapping_bundle(&id).expect("processing"),
            index == 0
        );
        let reader = cell.store().read();
        let findings = reader
            .observation_findings(MAIN_WORLD, "quality.Measurement", "MEAS-1")
            .expect("review");
        assert_eq!(findings.len(), 1);
        assert!(
            reader
                .authoritative_object(MAIN_WORLD, "quality.Measurement", "MEAS-1")
                .expect("projection")
                .is_none()
        );
        assert!(
            reader
                .object(MAIN_WORLD, "quality.Measurement", "MEAS-1")
                .expect("raw")
                .is_some()
        );
        let persisted = reader
            .ledger_page(0, 100)
            .expect("history")
            .into_iter()
            .filter(|e| e.event.get("op").and_then(Value::as_str) == Some("data_quality_finding"))
            .count();
        assert_eq!(persisted, 1);
        drop(cell);
        store = CellStore::open(&path, model.clone(), StoreOptions::default()).expect("restart");
    }
}

type MappingBundle = norn_cell::mapping_bundle::MappingBundle;
type MappingDelivery = norn_kernel::Observed<Value>;

fn pending_bundle(store: &CellStore) -> (MappingDelivery, MappingBundle) {
    let queue = store.read().pending_observations().expect("inbox");
    assert_eq!(queue.len(), 1);
    let observed: MappingDelivery = norn_ir::runtime::decode(&queue[0].observed).expect("delivery");
    let bundle = norn_ir::runtime::decode(&observed.input).expect("sealed bundle");
    (observed, bundle)
}

#[test]
fn bundle_processing_respects_submission_mode_and_diagnostic_evidence() {
    for delete in [false, true] {
        let dir = tempfile::tempdir().expect("directory");
        let mut store = mapping_bundle_store(&dir.path().join("mode.sqlite"));
        let mut raw = bundle_raw(
            MEASUREMENT_ID,
            if delete {
                "1.20"
            } else {
                "\"invalid decimal\""
            },
        );
        if delete {
            raw.input
                .as_object_mut()
                .expect("record")
                .insert("kind".into(), Value::from("delete"));
        }
        let (id, _) = store
            .inject_mapping_bundle(&raw, &bundle_input())
            .expect("retained evidence");
        if !delete {
            let (_, bundle) = pending_bundle(&store);
            assert_eq!(bundle.raw, raw.input);
            assert_eq!(bundle.records, []);
            assert_ne!(bundle.diagnostics, []);
            for diagnostic in &bundle.diagnostics {
                for field in ["code", "span", "severity"] {
                    assert!(diagnostic.get(field).is_some());
                }
            }
            store
                .read()
                .recheck_mapping_bundle(&bundle)
                .expect("same diagnostic evidence");
        }
        let before = store.read().dump().expect("before processing");
        let mut cell =
            norn_cell::SqliteCell::new(store, SCOPE, |_| BTreeMap::new()).expect("driver");
        let result = cell.process_mapping_bundle(&id);
        if delete {
            assert!(result.expect("retained delete is supported"));
        } else {
            assert!(matches!(result, Err(CellError::UnsupportedMappingProfile)));
            assert_eq!(cell.store().read().dump().expect("retained state"), before);
        }
        assert_eq!(
            cell.store()
                .read()
                .pending_observations()
                .expect("inbox")
                .len(),
            usize::from(!delete)
        );
    }
}

#[test]
fn altered_bundle_output_and_delivery_identity_refuse_without_consumption() {
    for altered_output in [false, true] {
        let dir = tempfile::tempdir().expect("directory");
        let mut store = mapping_bundle_store(&dir.path().join("source.sqlite"));
        let (id, _) = store
            .inject_mapping_bundle(&bundle_raw(MEASUREMENT_ID, "1.20"), &bundle_input())
            .expect("sealed evidence");
        let (mut observed, mut bundle) = pending_bundle(&store);
        let rewritten = "other-delivery";
        observed.id.0 = rewritten.into();
        let request = if altered_output {
            bundle.records[0].invocations[0].input.insert(
                "purity".into(),
                Value::from_json_text("0.80").expect("decimal"),
            );
            observed.input = norn_ir::runtime::encode(&bundle).expect("altered bundle");
            rewritten
        } else {
            store = mapping_bundle_store(&dir.path().join("target.sqlite"));
            store
                .inject(
                    &id,
                    &norn_ir::runtime::encode(&observed).expect("mismatched delivery"),
                )
                .expect("seed mismatched key");
            &id
        };
        store
            .inject(
                rewritten,
                &norn_ir::runtime::encode(&observed).expect("delivery"),
            )
            .expect("seed second delivery");
        let before = store.read().dump().expect("before");
        let mut cell =
            norn_cell::SqliteCell::new(store, SCOPE, |_| BTreeMap::new()).expect("driver");
        assert!(matches!(
            cell.process_mapping_bundle(request),
            Err(CellError::MappingBundleMismatch)
        ));
        assert_eq!(cell.store().read().dump().expect("after"), before);
        assert_eq!(
            cell.store()
                .read()
                .pending_observations()
                .expect("inbox")
                .len(),
            2
        );
        assert!(
            cell.store()
                .obj(MAIN_WORLD, MEASUREMENT, MEASUREMENT_ID)
                .is_none()
        );
        if altered_output {
            assert!(
                cell.process_mapping_bundle(&id)
                    .expect("original sealed evidence")
            );
        }
    }
}

/// MAPPING-PLAN-1: a warm plan equals a cold derivation, and a changed row misses.
#[test]
fn mapping_plan_reuse_matches_a_cold_store_and_a_changed_row_refuses() {
    let dir = tempfile::tempdir().expect("directory");
    let path = dir.path().join("plan.sqlite");
    let mut store = mapping_bundle_store(&path);
    let input = bundle_input();
    store
        .inject_mapping_bundle(&bundle_raw("WARM", "1.250"), &input)
        .expect("first capture builds the plan");
    store
        .inject_mapping_bundle(&bundle_raw("REUSED", "1.500"), &input)
        .expect("second capture reuses the plan");
    let pending = store.read().pending_observations().expect("inbox");
    assert_eq!(pending.len(), 2);
    let bundles: Vec<norn_cell::mapping_bundle::MappingBundle> = pending
        .iter()
        .map(|row| {
            let observed: norn_kernel::Observed<Value> =
                norn_ir::runtime::decode(&row.observed).expect("observed");
            norn_ir::runtime::decode(&observed.input).expect("bundle")
        })
        .collect();
    let cold = CellStore::open(&path, store.model().clone(), StoreOptions::default())
        .expect("cold connection");
    for bundle in &bundles {
        store
            .read()
            .recheck_mapping_bundle(bundle)
            .expect("warm plan");
        cold.read()
            .recheck_mapping_bundle(bundle)
            .expect("cold plan");
    }
    drop(cold);
    let tamper = NativeEngine::open(&path, StoreOptions::default()).expect("tamper engine");
    tamper
        .definition_writes(|| {
            tamper.execute(
                "UPDATE \"_norn_definition_version\" SET \"canonical_set\" = ?1",
                &[SqlValue::from("[]")],
            )
        })
        .expect("tamper retained artifact bytes");
    drop(tamper);
    assert!(
        store.read().recheck_mapping_bundle(&bundles[0]).is_err(),
        "a changed retained row must not reuse the plan"
    );
}

/// Warm a store's mapping plan, apply `tamper` to the database file, and return
/// the refusal from the warm store and from a cold store (opened before the
/// tamper, never evaluated a bundle) on the same file. A store opened after the
/// tamper must also refuse, at open or at recheck.
fn warm_and_fresh_refusals(
    tamper: impl FnOnce(&CellStore, &NativeEngine, u64),
) -> (String, String) {
    let dir = tempfile::tempdir().expect("directory");
    let path = dir.path().join("plan.sqlite");
    let mut store = mapping_bundle_store(&path);
    store
        .inject_mapping_bundle(&bundle_raw("WARM", "1.250"), &bundle_input())
        .expect("capture builds the plan");
    let (_, bundle) = pending_bundle(&store);
    store
        .read()
        .recheck_mapping_bundle(&bundle)
        .expect("warm plan before tamper");
    let cold = CellStore::open(&path, store.model().clone(), StoreOptions::default())
        .expect("cold connection");
    let engine = NativeEngine::open(&path, StoreOptions::default()).expect("tamper engine");
    tamper(&store, &engine, bundle.definitions_version);
    drop(engine);
    let warm = store
        .read()
        .recheck_mapping_bundle(&bundle)
        .expect_err("warm store must refuse the tampered evidence");
    let cold = cold
        .read()
        .recheck_mapping_bundle(&bundle)
        .expect_err("cold store must refuse the tampered evidence");
    if let Ok(reopened) = CellStore::open(&path, store.model().clone(), StoreOptions::default()) {
        assert!(
            reopened.read().recheck_mapping_bundle(&bundle).is_err(),
            "a store opened after the tamper must refuse"
        );
    }
    (format!("{warm:?}"), format!("{cold:?}"))
}

/// MAPPING-PLAN-REUSE: every check the full retained proof performs refuses a
/// warm plan exactly as it refuses a fresh store, for keyed columns, columns
/// outside the old key, and the journal and receipt rows outside the table.
#[test]
fn mapping_plan_hit_refuses_like_a_fresh_store() {
    const COMMIT: &str =
        "(SELECT \"commit_seq\" FROM \"_norn_definition_version\" WHERE \"version\" = ?V)";
    let cases = [
        (
            "model_hash",
            "UPDATE \"_norn_definition_version\" SET \"model_hash\" = 'f' || \"model_hash\" WHERE \"version\" = ?V".to_owned(),
        ),
        (
            "receipt_sha256",
            "UPDATE \"_norn_definition_version\" SET \"receipt_sha256\" = 'f' || \"receipt_sha256\" WHERE \"version\" = ?V".to_owned(),
        ),
        (
            "ddl_hash",
            "UPDATE \"_norn_definition_version\" SET \"ddl_hash\" = 'f' || \"ddl_hash\" WHERE \"version\" = ?V".to_owned(),
        ),
        (
            "receipt tamper",
            format!("UPDATE \"_norn_receipt\" SET \"receipt_hash\" = 'f' || \"receipt_hash\" WHERE \"commit_seq\" = {COMMIT}"),
        ),
        (
            "receipt delete",
            format!("DELETE FROM \"_norn_receipt\" WHERE \"commit_seq\" = {COMMIT}"),
        ),
        (
            "journal delete",
            format!("DELETE FROM \"_norn_export_journal\" WHERE \"commit_seq\" = {COMMIT}"),
        ),
    ];
    for (name, tamper) in cases {
        let (warm, cold) = warm_and_fresh_refusals(|_, engine, version| {
            engine
                .definition_writes(|| {
                    engine.execute(&tamper.replace("?V", &version.to_string()), &[])
                })
                .expect("tamper");
        });
        assert_eq!(warm, cold, "{name}: warm and cold refusals differ");
    }
    // The only hit-specific guard: the installed row, journal record hash and
    // receipt all still verify, but the journal's model snapshot differs from
    // the one the plan was proven on.
    let (warm, cold) = warm_and_fresh_refusals(|store, engine, version| {
        let commit = store
            .read()
            .installed_definitions(Some(version))
            .expect("definitions")
            .expect("installed")
            .commit_seq;
        let record = store
            .export_record(commit)
            .expect("journal")
            .expect("install record");
        let mut value = serde_json::to_value(&record).expect("record JSON");
        let properties = value["definitionInstall"]["model"]["objectTypes"][0]["properties"]
            .as_array_mut()
            .expect("snapshot properties");
        assert!(
            properties.pop().is_some(),
            "snapshot has a property to drop"
        );
        let tampered: norn_cell::export::ExportRecord =
            serde_json::from_value(value).expect("tampered record");
        assert_ne!(
            tampered.definition_install.as_ref().map(|i| &i.model),
            record.definition_install.as_ref().map(|i| &i.model)
        );
        engine
            .execute(
                "UPDATE \"_norn_export_journal\" SET \"record\" = ?1, \"hash\" = ?2 WHERE \"commit_seq\" = ?3",
                &[
                    SqlValue::from(serde_json::to_string(&tampered).expect("record text")),
                    SqlValue::from(tampered.hash().expect("record hash")),
                    SqlValue::from(i64::try_from(commit).expect("commit")),
                ],
            )
            .expect("rewrite the journal model snapshot");
        assert_eq!(
            store
                .export_record(commit)
                .expect("the rewritten journal record still verifies")
                .expect("install record"),
            tampered,
            "only the model snapshot may differ, so the hit-specific guard is what refuses"
        );
    });
    assert_eq!(warm, cold, "model snapshot: warm and cold refusals differ");
}

#[test]
fn instance_source_provenance_rechecks_bundle_and_disclosure_for_exact_version() {
    let directory = tempfile::tempdir().expect("directory");
    let mut store = mapping_bundle_store(&directory.path().join("lineage.sqlite"));
    let raw = bundle_raw("MEAS-1", "1.20");
    let (id, _) = store
        .inject_mapping_bundle(&raw, &bundle_input())
        .expect("capture");
    let mut cell =
        norn_cell::SqliteCell::new(store, "org_demo/dev", |_| BTreeMap::new()).expect("driver");
    assert!(cell.process_mapping_bundle(&id).expect("processing"));
    let reader = cell.store().read();
    let instance = reader
        .object(MAIN_WORLD, "quality.Measurement", "MEAS-1")
        .expect("instance")
        .expect("captured");
    let fact = norn_ir::FactRef::new("quality.Measurement", "MEAS-1", instance.version);
    let budget = || {
        DecodeBudget::new(&ReactiveLimits {
            max_scan: 100,
            max_candidate_bytes_per_commit: 10_000_000,
            ..ReactiveLimits::from_profile(&norn_ir::ResourceLimitProfile::norn_limits_v1())
        })
    };
    assert!(
        reader
            .instance_source_provenance(MAIN_WORLD, &fact, &mut budget(), |_| Ok(false))
            .expect("withheld")
            .is_none()
    );
    let evidence = reader
        .instance_source_provenance(MAIN_WORLD, &fact, &mut budget(), |_| Ok(true))
        .expect("checked source lineage")
        .expect("bundle");
    assert_eq!(
        id,
        format!(
            "mapping-bundle:{}",
            evidence.bundle_digest.as_deref().expect("digest")
        )
    );
    assert_eq!(evidence.source_record_ref.record, "Rows/MEAS-1");
    assert_eq!(evidence.source_record_ref.system, "synthetic-erpnext");
    assert_eq!(evidence.document_ref.system, "synthetic-erpnext");
    assert_eq!(evidence.document_ref.record, "MEAS-1");
    assert_eq!(
        evidence.document_digest.as_deref().expect("digest"),
        raw.input
            .get("payload_digest")
            .and_then(Value::as_str)
            .expect("source digest")
    );
    assert_eq!(evidence.mapping_pin.artifact_id, "quality.mapping");
    assert_eq!(evidence.mapping_pin.version, "1.0.0");
    let retained = reader
        .installed_definitions(None)
        .expect("definitions")
        .expect("installed");
    let artifacts: Vec<norn_ir::ArtifactEnvelope> =
        serde_json::from_str(&retained.canonical_set).expect("artifacts");
    let mapping = artifacts
        .iter()
        .find(|a| a.artifact_id == "quality.mapping")
        .expect("mapping");
    assert_eq!(
        evidence.mapping_pin.sha256,
        norn_checker::ArtifactRef::of(mapping)
            .expect("mapping digest")
            .sha256
    );
    assert!(
        evidence
            .field_provenance
            .keys()
            .any(|p| p.as_str() == "purity")
    );
    assert!(
        reader
            .instance_source_provenance("other-world", &fact, &mut budget(), |_| panic!(
                "no disclosure of an unproven world"
            ))
            .is_err()
    );
    let unknown = norn_ir::FactRef {
        version: fact.version.checked_add(1).expect("next version"),
        ..fact
    };
    assert!(
        reader
            .instance_source_provenance(MAIN_WORLD, &unknown, &mut budget(), |_| panic!(
                "no disclosure of an unproven version"
            ))
            .is_err()
    );
}

#[test]
fn instance_source_provenance_charges_external_payloads_and_omits_non_bundle_facts() {
    let directory = tempfile::tempdir().expect("directory");
    let mut store = mapping_bundle_store(&directory.path().join("budget.sqlite"));
    let mut raw = bundle_raw("MEAS-1", "1.20");
    let payload = raw
        .input
        .as_object_mut()
        .expect("raw")
        .get_mut("payload")
        .expect("payload");
    payload
        .as_object_mut()
        .expect("source record")
        .insert("ddlSql".into(), Value::from("x".repeat(500_000)));
    let hash = norn_ir::canonical::HashProfile::Norn1
        .hash_json(serde_json::to_string(payload).expect("payload JSON"))
        .expect("sealed digest");
    raw.input
        .as_object_mut()
        .expect("raw")
        .insert("payload_digest".into(), Value::from(hash));
    let (id, _) = store
        .inject_mapping_bundle(&raw, &bundle_input())
        .expect("capture");
    let mut cell =
        norn_cell::SqliteCell::new(store, "org_demo/dev", |_| BTreeMap::new()).expect("driver");
    assert!(cell.process_mapping_bundle(&id).expect("processing"));
    let reader = cell.store().read();
    let instance = reader
        .object(MAIN_WORLD, "quality.Measurement", "MEAS-1")
        .expect("read")
        .expect("instance");
    let fact = norn_ir::FactRef::new("quality.Measurement", "MEAS-1", instance.version);
    let limits = |bytes| ReactiveLimits {
        max_scan: 100,
        max_candidate_bytes_per_commit: bytes,
        ..ReactiveLimits::from_profile(&norn_ir::ResourceLimitProfile::norn_limits_v1())
    };
    assert!(matches!(
        reader.instance_source_provenance(
            MAIN_WORLD,
            &fact,
            &mut DecodeBudget::new(&limits(100_000)),
            |_| Ok(true)
        ),
        Err(CellError::ComputeRefused("core.compute.bound_exceeded"))
    ));
    assert!(
        reader
            .instance_source_provenance(
                MAIN_WORLD,
                &fact,
                &mut DecodeBudget::new(&limits(10_000_000)),
                |_| Ok(true)
            )
            .expect("full byte budget")
            .is_some()
    );
    drop(cell);
    let mut cell = purity_quality_host(&directory.path().join("ordinary.sqlite"));
    capture_purity(&mut cell, "ordinary-observation", "0.80");
    let reader = cell.store().read();
    let instance = reader
        .object(MAIN_WORLD, "quality.Measurement", "MEAS-1")
        .expect("read")
        .expect("instance");
    let fact = norn_ir::FactRef::new("quality.Measurement", "MEAS-1", instance.version);
    assert!(
        reader
            .instance_source_provenance(
                MAIN_WORLD,
                &fact,
                &mut DecodeBudget::new(&limits(10_000_000)),
                |_| Ok(true)
            )
            .expect("non-bundle observation")
            .is_none()
    );
}

#[test]
fn legacy_law_snapshot_refuses_without_effects() {
    let (retained, input) = governing_law_input("self.name != 'bad'", 1);
    let mut legacy = serde_json::to_value(retained.definitions_snapshot()).expect("snapshot");
    legacy
        .as_object_mut()
        .expect("snapshot object")
        .remove("lawArtifacts");
    let snapshot = serde_json::from_value(legacy).expect("legacy snapshot decodes");
    let legacy = Model::from_snapshot(&snapshot).expect("legacy entity projection");
    assert_eq!(legacy.model_hash(), model(false).model_hash());
    let mut store = CellStore::open_in_memory(legacy.clone()).expect("store");
    let before = store.read().ledger_page(0, 100).expect("ledger");
    let refusal = store
        .install_definitions(legacy, input, Some(0), "org_demo/dev")
        .expect_err("unretained laws refuse");
    assert!(matches!(refusal, CellError::LegacyLawSnapshot));
    expect!["core.boundary.legacy_law_snapshot: legacy stores must be recreated; migration is out of scope"]
        .assert_eq(&refusal.to_string());
    assert_eq!(store.read().ledger_page(0, 100).expect("ledger"), before);
    assert!(store.defs(None).is_none());
    assert!(store.obj(MAIN_WORLD, "defs.Item", "existing").is_none());
}

#[test]
fn legacy_version_zero_finding_refuses_without_effects() {
    let directory = tempfile::tempdir().expect("directory");
    let admitted = purity_quality_host(&directory.path().join("admitted.sqlite"));
    let model = admitted.store().model().clone();
    let store = CellStore::open_in_memory(model).expect("unseeded store");
    let mut cell =
        norn_cell::SqliteCell::new(store, "org_demo/dev", |_| BTreeMap::new()).expect("driver");
    capture_purity_with_retry(&mut cell, "unseeded", "1.20", false);
    let reader = cell.store().read();
    let before = reader.ledger_page(0, 100).expect("ledger");
    let raw = reader
        .object(MAIN_WORLD, "quality.Measurement", "MEAS-1")
        .expect("raw")
        .expect("record");
    let finding = before
        .iter()
        .find(|entry| entry.event.get("op").and_then(Value::as_str) == Some("data_quality_finding"))
        .expect("finding");
    assert_eq!(
        reader
            .receipt_at(finding.commit_seq)
            .expect("receipt")
            .expect("recorded")
            .body
            .definitions_version,
        0
    );
    for refusal in [
        reader
            .observation_findings(MAIN_WORLD, "quality.Measurement", "MEAS-1")
            .expect_err("unseeded finding"),
        reader
            .observation_is_quarantined(MAIN_WORLD, &raw)
            .expect_err("unseeded quarantine"),
        reader
            .authoritative_object(MAIN_WORLD, "quality.Measurement", "MEAS-1")
            .expect_err("unseeded object"),
        reader
            .authoritative_page(MAIN_WORLD, "quality.Measurement", None, 10)
            .expect_err("unseeded page"),
        reader
            .verified_history_event(finding)
            .expect_err("no current catalog substitution"),
    ] {
        assert!(matches!(refusal, CellError::UnpinnedFinding));
        expect!["core.boundary.unpinned_finding: legacy stores must be recreated; migration is out of scope"]
            .assert_eq(&refusal.to_string());
    }
    assert_eq!(
        reader.ledger_page(0, 100).expect("unchanged ledger"),
        before
    );
    assert_eq!(
        reader
            .object(MAIN_WORLD, "quality.Measurement", "MEAS-1")
            .expect("unchanged fact"),
        Some(raw)
    );
    assert!(
        reader
            .installed_definitions(None)
            .expect("definitions")
            .is_none()
    );
}

#[test]
fn feed_conflict_uses_ingress_content_and_partition_semantics() {
    let dir = tempfile::tempdir().expect("directory");
    let mut store = mapping_bundle_store(&dir.path().join("scopes.sqlite"));
    let raw = bundle_raw("MEAS-1", "0.90");
    let input = bundle_input();
    store.inject_mapping_bundle(&raw, &input).expect("original");
    let mut metadata = raw.clone();
    metadata
        .input
        .as_object_mut()
        .expect("raw object")
        .insert("cursor".into(), Value::from("new cursor"));
    metadata
        .input
        .as_object_mut()
        .expect("raw object")
        .insert("pipeline_version".into(), Value::from("pipeline/2"));
    let (id, _) = store
        .inject_mapping_bundle(&metadata, &input)
        .expect("metadata");
    assert!(id.starts_with("mapping-bundle:"));
    for (field, value) in [
        ("source_version", Value::from("2")),
        ("kind", Value::from("delete")),
        (
            "redaction",
            norn_ir::runtime_object! {"policy_id"=>"synthetic", "policy_version"=>"1", "redacted"=>Value::Array(Vec::new())},
        ),
    ] {
        let mut changed = raw.clone();
        changed
            .input
            .as_object_mut()
            .expect("raw object")
            .insert(field.into(), value);
        let (id, _) = store
            .inject_mapping_bundle(&changed, &input)
            .expect("conflict");
        assert!(id.starts_with("mapping-conflict:"));
    }
    let mut partition = input;
    partition.partition.push('x');
    let (id, _) = store
        .inject_mapping_bundle(&bundle_raw("MEAS-1", "1.20"), &partition)
        .expect("independent partition");
    assert!(id.starts_with("mapping-bundle:"));
}

#[test]
fn source_event_lookup_matches_canonical_inbox_text_without_rewriting_rows() {
    let dir = tempfile::tempdir().expect("directory");
    let mut store = mapping_bundle_store(&dir.path().join("unicode-lookup.sqlite"));
    let mut raw = bundle_raw("MEAS-1", "0.90");
    raw.input
        .as_object_mut()
        .expect("raw")
        .insert("source_id".into(), Value::from("é"));
    raw.input
        .as_object_mut()
        .expect("raw")
        .insert("event_id".into(), Value::from("é"));
    let mut input = bundle_input();
    input.partition = "é".into();
    store.inject_mapping_bundle(&raw, &input).expect("capture");
    let found = store
        .read()
        .source_event_mapping_bundles(
            "demo",
            "e\u{301}",
            "synthetic-erpnext",
            "e\u{301}",
            "e\u{301}",
        )
        .expect("canonical lookup");
    assert_eq!(found.len(), 1);
    assert_eq!(
        store
            .read()
            .retained_mapping_root(found[0].definitions_version, "quality.Measurement")
            .expect("retained root"),
        "quality.Measurement"
    );
}

norn_testkit::proptest::proptest! {
    #[test]
    fn identity_normalized_redelivery_is_one_durable_finding(prefix in "[a-z]{0,5}", first_nfc in norn_testkit::proptest::bool::ANY, deliveries in 2i64..4) {
        let dir = tempfile::tempdir().expect("directory");
        let path = dir.path().join("identity.sqlite");
        let mut store = mapping_bundle_store(&path);
        let input = bundle_input();
        let mut canonical = bundle_raw("MEAS-1", "0.90");
        canonical.input.as_object_mut().expect("raw").insert("source_id".into(), Value::from(format!("{prefix}é")));
        let mut decomposed = canonical.clone();
        decomposed.input.as_object_mut().expect("raw").insert("source_id".into(), Value::from(format!("{prefix}e\u{301}")));
        let model = store.model().clone();
        if first_nfc {
            let (id, _) = store.inject_mapping_bundle(&canonical, &input).expect("first accepted");
            let mut cell = norn_cell::SqliteCell::new(store, "org_demo/dev", |_| BTreeMap::new()).expect("cell");
            cell.process_mapping_bundle(&id).expect("apply first");
            drop(cell);
            store = CellStore::open(&path, model.clone(), StoreOptions::default()).expect("restart");
        }
        let expected = norn_kernel::FactVersion(store.read().version(MAIN_WORLD, "quality.Measurement", "MEAS-1").expect("read before dispute"));
        let (guard_id, inserted) = store.inject_mapping_bundle(&decomposed, &input).expect("capture spelling");
        norn_testkit::proptest::prop_assert!(inserted && guard_id.starts_with("mapping-identity:"));
        let (canonical_id, _) = store.inject_mapping_bundle(&canonical, &input).expect("candidate retained");
        let mut cell = norn_cell::SqliteCell::new(store, "org_demo/dev", |_| BTreeMap::new()).expect("cell");
        norn_testkit::proptest::prop_assert!(matches!(cell.process_mapping_bundle(&guard_id), Err(CellError::UnsupportedMappingProfile)));
        if !first_nfc {
            norn_testkit::proptest::prop_assert!(matches!(cell.process_mapping_bundle(&canonical_id), Err(CellError::UnsupportedMappingProfile)));
        }
        let key = norn_kernel::FactKey::new("quality.Measurement", "MEAS-1");
        norn_testkit::proptest::prop_assert!(norn_kernel::CellHost::load(&cell, &key).is_err());
        norn_testkit::proptest::prop_assert!(norn_kernel::CellHost::load_bounded(&cell, &key, 4096).is_err());
        norn_testkit::proptest::prop_assert!(norn_kernel::CellHost::load_reference(&cell, &key, 4096).is_err());
        let link = norn_kernel::LinkKey::new(norn_kernel::FactKey::new("quality.Measurement", "MEAS-2"), "unused", key.clone());
        norn_testkit::proptest::prop_assert!(matches!(norn_kernel::CellHost::load_link(&cell, &link), Err(CellError::SourceIdentityDisputed)));
        norn_testkit::proptest::prop_assert!(matches!(norn_kernel::CellHost::read_link_targets(&cell, &key, "unused", 1, 64), Err(CellError::SourceIdentityDisputed)));
        let mut stale = norn_kernel::CellCommit::empty();
        stale.reads.push(norn_kernel::FactExpectation { key: key.clone(), expected });
        norn_testkit::proptest::prop_assert!(matches!(norn_kernel::CellHost::commit(&mut cell, stale), Err(norn_kernel::CommitError::Host(CellError::SourceIdentityDisputed))));
        let mut written = norn_kernel::CellCommit::empty();
        let predicate: norn_kernel::PredicateQuery = serde_json::from_value(serde_json::json!({"objectType": "quality.Measurement"})).expect("predicate");
        // A disputed stored object refuses the governed read; without one there is nothing to match.
        if first_nfc {
            norn_testkit::proptest::prop_assert!(matches!(norn_kernel::CellHost::read_predicate(&cell, &predicate, 4, u64::MAX), Err(CellError::SourceIdentityDisputed)));
        } else {
            norn_testkit::proptest::prop_assert!(matches!(norn_kernel::CellHost::read_predicate(&cell, &predicate, 4, u64::MAX), Ok(Some(ref objects)) if objects.is_empty()));
        }
        let mut pinned = norn_kernel::CellCommit::empty();
        pinned.predicate_reads.push(norn_kernel::PredicateReadExpectation { predicate, members: vec![norn_kernel::PredicateReadMember { key: key.clone(), version: expected }] });
        norn_testkit::proptest::prop_assert!(matches!(norn_kernel::CellHost::commit(&mut cell, pinned), Err(norn_kernel::CommitError::Host(CellError::SourceIdentityDisputed))));
        if first_nfc {
            let mut unpinned = norn_kernel::CellCommit::empty();
            unpinned.predicate_reads.push(norn_kernel::PredicateReadExpectation { predicate: serde_json::from_value(serde_json::json!({"objectType": "quality.Measurement"})).expect("predicate"), members: Vec::new() });
            norn_testkit::proptest::prop_assert!(matches!(norn_kernel::CellHost::commit(&mut cell, unpinned), Err(norn_kernel::CommitError::Host(CellError::SourceIdentityDisputed))));
        }
        written.writes.push(norn_kernel::FactWrite { key, expected, mutation: norn_kernel::FactMutation::Put { values:BTreeMap::from([("purity".into(), Value::from_json_text("0.90").expect("value"))]) } });
        norn_testkit::proptest::prop_assert!(matches!(norn_kernel::CellHost::commit(&mut cell, written), Err(norn_kernel::CommitError::Host(CellError::SourceIdentityDisputed))));
        drop(cell);
        for delivery in 1..deliveries {
            store = CellStore::open(&path, model.clone(), StoreOptions::default()).expect("restart");
            let mut replay = decomposed.clone();
            replay.id.0 = format!("delivery-{delivery}");
            replay.input.as_object_mut().expect("raw").insert("extracted_at".into(), Value::from(1_793_527_260_000i64.checked_add(delivery).expect("bounded time")));
            let (id, inserted) = store.inject_mapping_bundle(&replay, &input).expect("redelivery");
            norn_testkit::proptest::prop_assert_eq!(&id, &guard_id);
            norn_testkit::proptest::prop_assert!(!inserted);
            let findings = store.read().observation_findings(MAIN_WORLD, "quality.Measurement", "MEAS-1").expect("durable finding");
            norn_testkit::proptest::prop_assert_eq!(findings.len(), 1);
            norn_testkit::proptest::prop_assert_eq!(&findings[0].message, "identity normalized; possible collision");
            norn_testkit::proptest::prop_assert!(store.read().authoritative_object(MAIN_WORLD, "quality.Measurement", "MEAS-1").expect("projection").is_none());
            if first_nfc {
                let page = store.read().authoritative_page(MAIN_WORLD, "quality.Measurement", None, 10).expect("aggregate population");
                norn_testkit::proptest::prop_assert_eq!(page.quarantine_count, 1);
                norn_testkit::proptest::prop_assert_eq!(page.records, []);
                norn_testkit::proptest::prop_assert!(store.obj(MAIN_WORLD, "quality.Measurement", "MEAS-1").is_some());
            }
        }
    }
}

#[test]
fn identity_guard_keeps_spelling_bytes_and_refuses_an_altered_finding() {
    let dir = tempfile::tempdir().expect("directory");
    let path = dir.path().join("guard.sqlite");
    let mut store = mapping_bundle_store(&path);
    let mut input = bundle_input();
    input.partition = "e\u{301}".into();
    let (id, _) = store
        .inject_mapping_bundle(&bundle_raw("MEAS-1", "0.90"), &input)
        .expect("guard");
    let pending = store.read().pending_observations().expect("inbox");
    assert_eq!(pending.len(), 1);
    let captured: norn_kernel::Observed<Value> =
        norn_ir::runtime::decode(&pending[0].observed).expect("guard envelope");
    let proof = serde_json::to_value(&captured.input).expect("JSON proof");
    assert_eq!(proof["identity"][1], json!([101, 204, 129]));
    assert_eq!(proof["bundle"]["input"]["partition"], "é");
    let mut altered = captured;
    altered.id.0.push_str("-forged");
    altered
        .input
        .as_object_mut()
        .expect("input")
        .get_mut("finding")
        .expect("finding")
        .as_object_mut()
        .expect("object")
        .insert("status".into(), Value::from("resolved"));
    store
        .inject(
            &altered.id.0,
            &norn_ir::runtime::encode(&altered).expect("encode"),
        )
        .expect("untrusted inbox evidence");
    assert!(matches!(
        store
            .read()
            .observation_findings(MAIN_WORLD, "quality.Measurement", "MEAS-1"),
        Err(CellError::MappingBundleMismatch)
    ));
    assert!(id.starts_with("mapping-identity:"));
}

#[test]
fn retained_mapping_root_survives_removal_of_an_unapplied_type() {
    let dir = tempfile::tempdir().expect("directory");
    let mut store = mapping_bundle_store(&dir.path().join("retained-root.sqlite"));
    let previous = store.defs(None).expect("installed");
    let model = model_from_json(vec![item_type(vec![
        json!({"id":"name", "type":{"kind":"text"}}),
    ])]);
    let installation = install_input(
        "without-quality",
        previous.installed_at.checked_add(1).expect("epoch"),
        &model,
    );
    store
        .install_definitions(model, installation, Some(previous.version), "org_demo/dev")
        .expect("remove empty type");
    assert!(
        store
            .read()
            .object(MAIN_WORLD, "quality.Measurement", "MEAS-1")
            .is_err()
    );
    assert_eq!(
        store
            .read()
            .retained_mapping_root(previous.version, "quality.Measurement")
            .expect("retained subject"),
        "quality.Measurement"
    );
}

fn source_dispute_world_fixture(
    normalized: bool,
) -> (
    tempfile::TempDir,
    CellStore,
    norn_cell::ObjectRecord,
    norn_cell::ObjectRecord,
) {
    let dir = tempfile::tempdir().expect("directory");
    let path = dir.path().join("world-dispute.sqlite");
    let mut store = mapping_bundle_store(&path);
    let input = bundle_input();
    let mut original = bundle_raw("MEAS-1", "0.90");
    original
        .input
        .as_object_mut()
        .expect("raw")
        .insert("source_id".into(), Value::from("é"));
    let (id, _) = store
        .inject_mapping_bundle(&original, &input)
        .expect("capture");
    let mut cell =
        norn_cell::SqliteCell::new(store, "org_demo/dev", |_| BTreeMap::new()).expect("cell");
    cell.process_mapping_bundle(&id).expect("apply first");
    let before = cell
        .store()
        .read()
        .authoritative_object(MAIN_WORLD, "quality.Measurement", "MEAS-1")
        .expect("eligible")
        .expect("record");
    let model = cell.store().model().clone();
    drop(cell);
    store = CellStore::open(&path, model, StoreOptions::default()).expect("reopen");
    store
        .commit(&CommitBatch {
            world: "fork/test".into(),
            scope: "org_demo/dev".into(),
            logical_time: store.read().clock_floor().expect("clock"),
            writes: vec![put_row(
                "quality.Measurement",
                "MEAS-1",
                before.values.clone(),
            )],
            ..CommitBatch::default()
        })
        .expect("synthetic non-main fixture");
    let fork = store
        .obj("fork/test", "quality.Measurement", "MEAS-1")
        .expect("record");
    let mut candidate = if normalized {
        original.clone()
    } else {
        bundle_raw("MEAS-1", "1.20")
    };
    candidate.input.as_object_mut().expect("raw").insert(
        "source_id".into(),
        Value::from(if normalized { "e\u{301}" } else { "é" }),
    );
    store
        .inject_mapping_bundle(&candidate, &input)
        .expect("durable dispute");
    (dir, store, before, fork)
}

#[test]
fn source_dispute_non_main_reads_refuse_until_core08_retains_the_frontier() {
    for normalized in [false, true] {
        let (_directory, store, before, fork) = source_dispute_world_fixture(normalized);
        let reader = store.read();
        for error in [
            reader
                .authoritative_object("fork/test", MEASUREMENT, MEASUREMENT_ID)
                .expect_err("object refused"),
            reader
                .authoritative_page("fork/test", MEASUREMENT, None, 10)
                .expect_err("page refused"),
            reader
                .observation_findings("fork/test", MEASUREMENT, MEASUREMENT_ID)
                .expect_err("findings refused"),
            reader
                .observation_is_quarantined("fork/test", &fork)
                .expect_err("governed predicate refused"),
        ] {
            assert!(matches!(error, CellError::SourceDisputeWorldUnqualified));
            expect!["core.world.source_dispute_unqualified"].assert_eq(&error.to_string());
        }
        assert!(
            reader
                .authoritative_object(MAIN_WORLD, "quality.Measurement", "MEAS-1")
                .expect("live quarantine")
                .is_none()
        );
        assert_eq!(
            reader
                .object(MAIN_WORLD, "quality.Measurement", "MEAS-1")
                .expect("raw preserved"),
            Some(before.clone())
        );
        assert_eq!(
            reader
                .object("fork/test", "quality.Measurement", "MEAS-1")
                .expect("raw world preserved"),
            Some(fork)
        );
        assert!(
            reader
                .authoritative_object("fork/test", "quality.Measurement", "OTHER")
                .expect("unaffected absence")
                .is_none()
        );
        let mut cell: norn_cell::SqliteCell<
            norn_kernel::ObservationEvent,
            norn_ir::RuntimeObject,
            norn_ir::RuntimeObject,
        > = norn_cell::SqliteCell::new(store, "org_demo/dev", |_| BTreeMap::new())
            .expect("native cell");
        let mut written = norn_kernel::CellCommit::empty();
        written.writes.push(norn_kernel::FactWrite {
            key: norn_kernel::FactKey::new("quality.Measurement", "MEAS-1"),
            expected: norn_kernel::FactVersion(before.version),
            mutation: norn_kernel::FactMutation::Put {
                values: before.values,
            },
        });
        assert!(matches!(
            norn_kernel::CellHost::commit(&mut cell, written),
            Err(norn_kernel::CommitError::Host(
                CellError::SourceIdentityDisputed
            ))
        ));
    }
}

#[test]
fn source_dispute_index_reuses_verified_snapshot_and_refuses_external_tampering() {
    let dir = tempfile::tempdir().expect("directory");
    let path = dir.path().join("indexed-disputes.sqlite");
    let mut store = mapping_bundle_store(&path);
    let input = bundle_input();
    let (id, _) = store
        .inject_mapping_bundle(&bundle_raw("MEAS-1", "0.90"), &input)
        .expect("capture");
    let mut cell =
        norn_cell::SqliteCell::new(store, "org_demo/dev", |_| BTreeMap::new()).expect("cell");
    cell.process_mapping_bundle(&id).expect("canonical fact");
    let model = cell.store().model().clone();
    drop(cell);
    store = CellStore::open(&path, model.clone(), StoreOptions::default()).expect("reopen");
    for number in 0..16 {
        let name = format!("MEAS-{number}");
        store
            .inject_mapping_bundle(&bundle_raw(&name, "0.90"), &input)
            .expect("first");
        store
            .inject_mapping_bundle(&bundle_raw(&name, "1.20"), &input)
            .expect("conflict");
    }
    drop(store);
    let counter = WriteCounter::default();
    let engine = CountedEngine {
        inner: NativeEngine::open(&path, StoreOptions::default()).expect("engine"),
        counter: counter.clone(),
    };
    let store = CellStore::from_engine(engine, model).expect("counted store");
    let cell: norn_cell::SqliteCell<Value, Value, norn_ir::RuntimeObject, CountedEngine> =
        norn_cell::SqliteCell::new(store, "org_demo/dev", |_| BTreeMap::new()).expect("host");
    let clean = norn_kernel::FactKey::new("quality.Measurement", "unrelated");
    let disputed = norn_kernel::FactKey::new("quality.Measurement", "MEAS-1");
    counter.evidence_reads.set(0);
    assert!(
        norn_kernel::CellHost::load_reference(&cell, &disputed, 0)
            .expect("budget first")
            .is_none()
    );
    assert_eq!(counter.evidence_reads.get(), 0);
    norn_kernel::CellHost::load(&cell, &clean).expect("warm complete index");
    assert_eq!(
        counter.evidence_reads.get(),
        2,
        "one conflict and one identity scan"
    );
    for _ in 0..32 {
        norn_kernel::CellHost::load(&cell, &clean).expect("negative indexed lookup");
        assert!(matches!(
            norn_kernel::CellHost::load(&cell, &disputed),
            Err(CellError::SourceIdentityDisputed)
        ));
    }
    assert_eq!(
        counter.evidence_reads.get(),
        2,
        "no unrelated evidence is decoded per operand"
    );
    assert_interface_dispute_fences(&cell, &clean);
    let external = NativeEngine::open(&path, StoreOptions::default()).expect("external connection");
    external.execute("UPDATE _norn_inbox SET observed = json_set(observed, '$.input.finding.message', 'forged') WHERE observation_id LIKE 'mapping-conflict:%'", &[]).expect("synthetic corruption");
    assert!(
        norn_kernel::CellHost::load_bounded(&cell, &disputed, 0)
            .expect("budget still first")
            .is_none()
    );
    assert_eq!(counter.evidence_reads.get(), 2);
    assert!(matches!(
        norn_kernel::CellHost::load(&cell, &clean),
        Err(CellError::MappingBundleMismatch)
    ));
    assert!(
        counter.evidence_reads.get() > 2,
        "external edit invalidates negative membership too"
    );
}

norn_testkit::proptest::proptest! {
    #![proptest_config(norn_testkit::proptest::test_runner::Config::with_cases(32))]
    #[test]
    fn source_dispute_index_refreshes_later_contexts_and_redelivery(prefix in "[A-Z]{1,5}", deliveries in 1usize..4) {
        let dir = tempfile::tempdir().expect("directory");
        let mut store = mapping_bundle_store(&dir.path().join("late-context.sqlite"));
        let input = bundle_input();
        let original = bundle_raw(&prefix, "0.90");
        store.inject_mapping_bundle(&original, &input).expect("accepted");
        store.inject_mapping_bundle(&bundle_raw(&prefix, "1.20"), &input).expect("conflict");
        let alternate_key = format!("{prefix}-ALT");
        norn_testkit::proptest::prop_assert!(store.read().observation_findings(MAIN_WORLD, "quality.Measurement", &alternate_key).expect("warm negative").is_empty());
        let mut alternate = input.clone(); alternate.mapping = "quality.alternate".into();
        for _ in 0..deliveries {
            store.inject_mapping_bundle(&original, &alternate).expect("later context or replay");
            let findings = store.read().observation_findings(MAIN_WORLD, "quality.Measurement", &alternate_key).expect("refreshed membership");
            norn_testkit::proptest::prop_assert_eq!(findings.len(), 1);
        }
    }
}

#[test]
fn source_dispute_index_revision_is_unavailable_for_rolled_back_state() {
    let engine = NativeEngine::open_in_memory().expect("engine");
    engine
        .execute("CREATE TABLE cache_test (value INTEGER)", &[])
        .expect("table");
    let before = engine
        .read_cache_revision()
        .expect("committed revision")
        .expect("cacheable");
    let rolled_back: Result<(), CellError> = engine.transaction(|| {
        engine.execute("INSERT INTO cache_test VALUES (1)", &[])?;
        assert_eq!(
            engine.read_cache_revision()?,
            None,
            "uncommitted state cannot seed a persistent cache"
        );
        Err(CellError::Engine("intentional rollback".into()))
    });
    assert!(rolled_back.is_err());
    let after = engine
        .read_cache_revision()
        .expect("committed revision")
        .expect("cacheable again");
    assert_ne!(before, after);
    let count: i64 = engine
        .query_row("SELECT COUNT(*) FROM cache_test", &[], |row| row.get(0))
        .expect("rollback contents");
    assert_eq!(count, 0);
}

#[test]
fn source_dispute_index_retries_churn_and_returns_a_distinct_retryable_refusal() {
    let dir = tempfile::tempdir().expect("directory");
    let path = dir.path().join("revision-churn.sqlite");
    let store = mapping_bundle_store(&path);
    let model = store.model().clone();
    drop(store);
    let counter = WriteCounter::default();
    let engine = CountedEngine {
        inner: NativeEngine::open(&path, StoreOptions::default()).expect("engine"),
        counter: counter.clone(),
    };
    let store = CellStore::from_engine(engine, model).expect("store");
    for churn in 1..=8 {
        counter.revision_bumps.set(churn);
        counter.evidence_reads.set(0);
        let result = store
            .read()
            .observation_findings(MAIN_WORLD, "quality.Measurement", "clean");
        if churn < 7 {
            assert_eq!(result.expect("bounded retry stabilizes"), []);
        } else {
            assert!(matches!(result, Err(CellError::SourceEvidenceChanged)));
        }
        assert!(
            counter.evidence_reads.get() <= 6,
            "at most three complete rebuild attempts"
        );
    }
}

fn assert_interface_dispute_fences(
    cell: &norn_cell::SqliteCell<Value, Value, norn_ir::RuntimeObject, CountedEngine>,
    clean: &norn_kernel::FactKey,
) {
    for target in ["MEAS-1", "MEAS-0"] {
        let link = norn_kernel::LinkKey::new(
            clean.clone(),
            "unused",
            norn_kernel::FactKey::new("quality.Measured", target),
        );
        assert!(
            matches!(
                norn_kernel::CellHost::load_link(cell, &link),
                Err(CellError::SourceIdentityDisputed)
            ),
            "both live and missing interface roots retain quarantine"
        );
    }
    let link = norn_kernel::LinkKey::new(
        clean.clone(),
        "unused",
        norn_kernel::FactKey::new("quality.Measured", "clean-interface"),
    );
    assert!(
        matches!(
            norn_kernel::CellHost::load_link(cell, &link),
            Err(CellError::UnknownLink { .. })
        ),
        "clean interfaces reach ordinary link validation"
    );
}

#[test]
fn mapping_dispute_arriving_before_commit_refuses_without_consumption() {
    for identity in [false, true] {
        let dir = tempfile::tempdir().expect("directory");
        let path = dir.path().join("arrival.sqlite");
        let mut store = mapping_bundle_store(&path);
        let input = bundle_input();
        let mut original = bundle_raw("MEAS-1", "0.90");
        if identity {
            original
                .input
                .as_object_mut()
                .expect("raw")
                .insert("source_id".into(), Value::from("é"));
        }
        let (id, _) = store
            .inject_mapping_bundle(&original, &input)
            .expect("accepted");
        let model = store.model().clone();
        drop(store);
        let mut external =
            CellStore::open(&path, model.clone(), StoreOptions::default()).expect("external");
        let counter = WriteCounter::default();
        let engine = CountedEngine {
            inner: NativeEngine::open(&path, StoreOptions::default()).expect("engine"),
            counter: counter.clone(),
        };
        let store = CellStore::from_engine(engine, model).expect("store");
        let mut cell =
            norn_cell::SqliteCell::new(store, "org_demo/dev", |_| BTreeMap::new()).expect("cell");
        let mut conflicting = if identity {
            original
        } else {
            bundle_raw("MEAS-1", "1.20")
        };
        if identity {
            conflicting
                .input
                .as_object_mut()
                .expect("raw")
                .insert("source_id".into(), Value::from("e\u{301}"));
        }
        let fired = std::rc::Rc::new(std::cell::Cell::new(false));
        let signal = std::rc::Rc::clone(&fired);
        *counter.before_transaction.borrow_mut() = Some(Box::new(move || {
            external.inject_mapping_bundle(&conflicting, &input)?;
            signal.set(true);
            Ok(())
        }));
        let result = cell.process_mapping_bundle(&id);
        assert!(
            fired.get(),
            "the dispute arrives after preparation, before BEGIN"
        );
        assert!(
            matches!(&result, Err(CellError::ObservationCommit(error)) if matches!(error.as_ref(), norn_kernel::CommitError::Host(CellError::UnsupportedMappingProfile))),
            "identity={identity}; result={result:?}"
        );
        assert!(
            cell.store()
                .obj(MAIN_WORLD, "quality.Measurement", "MEAS-1")
                .is_none()
        );
        assert!(
            cell.store()
                .read()
                .pending_observations()
                .expect("inbox")
                .iter()
                .any(|row| row.observation_id == id)
        );
        let mut correction = bundle_raw("MEAS-1", "0.95");
        let raw = correction.input.as_object_mut().expect("raw");
        raw.insert("event_id".into(), Value::from("next-event"));
        if identity {
            raw.insert("source_id".into(), Value::from("é"));
        }
        let mut capture =
            CellStore::open(&path, cell.store().model().clone(), StoreOptions::default())
                .expect("correction connection");
        let (correction_id, _) = capture
            .inject_mapping_bundle(&correction, &bundle_input())
            .expect("new source event");
        assert!(
            cell.process_mapping_bundle(&correction_id)
                .expect("capture a correction under a different event")
        );
    }
}
/// An unauthorized disputed row matching `SliceKey::Predicate`
/// must refuse as `ActionRefusal::TargetNotFound` BEFORE surfacing
/// `CellError::SourceIdentityDisputed`, while an authorized actor still gets
/// `SourceIdentityDisputed` (fail closed).
struct R2DisputeAuthorizer {
    allow_read: bool,
}

impl norn_kernel::ActionAuthorizer for R2DisputeAuthorizer {
    fn authorize(
        &self,
        _: &norn_kernel::ActionAuthzRequest<'_>,
    ) -> Result<(), norn_kernel::ActionDenial> {
        Ok(())
    }
    fn authorize_read(
        &self,
        request: &norn_kernel::ActionReadAuthzRequest<'_>,
    ) -> Result<(), norn_kernel::ActionDenial> {
        if !self.allow_read && request.target.key == "MEAS-1" {
            return Err(norn_kernel::ActionDenial::Invisible);
        }
        Ok(())
    }
    fn authorize_read_type(
        &self,
        _: &norn_kernel::ActionReadTypeAuthzRequest<'_>,
    ) -> Result<(), norn_kernel::ActionDenial> {
        Ok(())
    }
}

fn r2_disputed_measurement_cell(
    path: &std::path::Path,
) -> (
    Model,
    norn_cell::SqliteCell<
        norn_kernel::FactEvent,
        norn_kernel::cell_host::JsonObject,
        norn_kernel::cell_host::JsonObject,
    >,
) {
    let mut store = mapping_bundle_store(path);
    let input = bundle_input();
    let mut canonical = bundle_raw("MEAS-1", "0.90");
    canonical
        .input
        .as_object_mut()
        .expect("raw")
        .insert("source_id".into(), Value::from("é"));
    let mut decomposed = canonical.clone();
    decomposed
        .input
        .as_object_mut()
        .expect("raw")
        .insert("source_id".into(), Value::from("e\u{301}"));

    let model = store.model().clone();
    let (id, _) = store
        .inject_mapping_bundle(&canonical, &input)
        .expect("accept canonical");
    let mut map_cell = norn_cell::SqliteCell::new(store, "org_demo/dev", |_| BTreeMap::new())
        .expect("mapping cell");
    map_cell
        .process_mapping_bundle(&id)
        .expect("apply canonical");
    let (guard_id, _) = map_cell
        .store_mut()
        .inject_mapping_bundle(&decomposed, &input)
        .expect("capture decomposed spelling");
    assert!(matches!(
        map_cell.process_mapping_bundle(&guard_id),
        Err(CellError::UnsupportedMappingProfile)
    ));
    drop(map_cell);

    let store = CellStore::open(path, model.clone(), StoreOptions::default()).expect("reopen");
    let mut cell: norn_cell::SqliteCell<
        norn_kernel::FactEvent,
        norn_kernel::cell_host::JsonObject,
        norn_kernel::cell_host::JsonObject,
    > = norn_cell::SqliteCell::new(
        store,
        "org_demo/dev",
        |cmd: &norn_kernel::Command<norn_kernel::cell_host::JsonObject>| cmd.payload.clone(),
    )
    .expect("cell");
    let mut seed = norn_kernel::CellCommit::empty();
    seed.writes.push(norn_kernel::FactWrite {
        key: norn_kernel::FactKey::new("quality.Measurement", "MEAS-2"),
        expected: norn_kernel::FactVersion(0),
        mutation: norn_kernel::FactMutation::Put {
            values: serde_json::from_value(json!({"purity": "0.95"})).expect("values"),
        },
    });
    norn_kernel::CellHost::commit(&mut cell, seed).expect("seed target");
    (model, cell)
}

struct R2ActionHost {
    cell: norn_cell::SqliteCell<
        norn_kernel::FactEvent,
        norn_kernel::cell_host::JsonObject,
        norn_kernel::cell_host::JsonObject,
    >,
}

impl norn_kernel::CellHost for R2ActionHost {
    type Event = norn_kernel::FactEvent;
    type Command = norn_kernel::cell_host::JsonObject;
    type Input = norn_kernel::cell_host::JsonObject;
    type Error = CellError;

    fn load(&self, key: &norn_kernel::FactKey) -> Result<norn_kernel::FactState, Self::Error> {
        if key.object_type.as_str() == norn_kernel::ACTION_CALL_TYPE {
            return Ok(norn_kernel::FactState {
                version: norn_kernel::FactVersion(0),
                values: None,
            });
        }
        self.cell.load(key)
    }
    fn load_bounded(
        &self,
        key: &norn_kernel::FactKey,
        max_bytes: u64,
    ) -> Result<Option<norn_kernel::BoundedFact>, Self::Error> {
        if key.object_type.as_str() == norn_kernel::ACTION_CALL_TYPE {
            return Ok(Some(norn_kernel::BoundedFact {
                state: norn_kernel::FactState {
                    version: norn_kernel::FactVersion(0),
                    values: None,
                },
                concrete_type: None,
            }));
        }
        self.cell.load_bounded(key, max_bytes)
    }
    fn load_link(&self, key: &norn_kernel::LinkKey) -> Result<norn_kernel::LinkState, Self::Error> {
        self.cell.load_link(key)
    }
    fn read_predicate(
        &self,
        predicate: &norn_kernel::PredicateQuery,
        max_members: usize,
        max_bytes: u64,
    ) -> Result<Option<Vec<norn_kernel::PredicateObject>>, Self::Error> {
        self.cell.read_predicate(predicate, max_members, max_bytes)
    }
    fn read_predicate_for_action(
        &self,
        predicate: &norn_kernel::PredicateQuery,
        max_members: usize,
        max_bytes: u64,
        authorize: &mut dyn FnMut(&norn_kernel::PredicateObject) -> bool,
    ) -> Result<norn_kernel::PredicateActionRead, Self::Error> {
        self.cell
            .read_predicate_for_action(predicate, max_members, max_bytes, authorize)
    }
    fn commit(
        &mut self,
        commit: norn_kernel::CellCommit<Self::Event, Self::Command, Self::Input>,
    ) -> Result<norn_kernel::CommitReceipt, norn_kernel::CommitError<Self::Error>> {
        self.cell.commit(commit)
    }
    fn perform(&mut self) -> Result<Option<norn_kernel::Performed<Self::Input>>, Self::Error> {
        self.cell.perform()
    }
    fn observe(&mut self) -> Result<Option<norn_kernel::Observed<Self::Input>>, Self::Error> {
        self.cell.observe()
    }
    fn clock(&mut self) -> Result<Option<norn_kernel::DueTimer<Self::Input>>, Self::Error> {
        self.cell.clock()
    }
    fn publish(&mut self, receipt: &norn_kernel::CommitReceipt) -> Result<(), Self::Error> {
        self.cell.publish(receipt)
    }
}

#[test]
fn r2_blocker3a_hidden_disputed_row_in_predicate_slice_refuses_as_target_not_found() {
    let dir = tempfile::tempdir().expect("directory");
    let path = dir.path().join("dispute-predicate-authz.sqlite");
    let (model, inner_cell) = r2_disputed_measurement_cell(&path);
    let mut cell = R2ActionHost { cell: inner_cell };

    let action: norn_ir::ActionRoot = serde_json::from_value(json!({ "actionId": "quality.measurement.check", "scopeRequired": ["orgId", "environmentId"], "idempotent": true, "ledgered": true, "inputSchema": { "type": "object", "additionalProperties": false, "properties": {"target_id": {"type": "string"}, "purity": {"type": "string"}}, "required": ["target_id", "purity"] }, "outputSchema": {"type": "object", "additionalProperties": false, "properties": {}}, "slice": [{"name": "all_measurements", "objectType": "quality.Measurement", "key": {"predicate": {"maxItems": 10}}}], "preconditions": ["len(slice.all_measurements) >= 0"], "writes": [{"entityKind": "quality.Measurement", "change": "modified"}], "effectProgram": { "kind": "upsert_input_object", "objectIdField": "target_id", "objectKind": "quality.Measurement", "entityArtifactId": "quality.Measurement.entity", "entityArtifactVersion": "1.0.0" } }))
    .expect("action");
    let catalog = model.type_catalog();
    let request = norn_kernel::ActionCall {
        action: &action,
        action_artifact_id: "quality.measurement.check.action",
        action_version: "1.0.0",
        scope: BTreeMap::from([
            ("orgId".to_owned(), "org_demo".to_owned()),
            ("environmentId".to_owned(), "dev".to_owned()),
        ]),
        actor: "auditor".to_owned(),
        approved_intent: None,
        input: serde_json::from_value(json!({"target_id": "MEAS-2", "purity": "0.96"}))
            .expect("input"),
        idempotency_key: "dispute-pred-1".to_owned(),
        object_type: None,
        turn: norn_kernel::DecisionTurn {
            id: "turn-dispute-pred".to_owned(),
            now: norn_kernel::LogicalTime::from_millis(2_000),
            world: norn_kernel::World::Main,
            consumes: None,
        },
        trace: None,
    };

    // 1. Unauthorized actor CANNOT learn MEAS-1 is disputed -> TargetNotFound.
    let hidden_refusal = norn_kernel::commit_action(
        &mut cell,
        &catalog,
        &request,
        &R2DisputeAuthorizer { allow_read: false },
    )
    .expect_err("hidden disputed row must conceal as TargetNotFound");
    assert!(
        matches!(hidden_refusal, norn_kernel::ActionRefusal::TargetNotFound),
        "expected TargetNotFound for hidden disputed row, got {hidden_refusal:?}"
    );

    // 2. Authorized actor gets SourceIdentityDisputed (fail closed).
    let authorized_refusal = norn_kernel::commit_action(
        &mut cell,
        &catalog,
        &request,
        &R2DisputeAuthorizer { allow_read: true },
    )
    .expect_err("authorized disputed row must refuse as SourceIdentityDisputed");
    assert!(
        matches!(
            authorized_refusal,
            norn_kernel::ActionRefusal::Decision(norn_kernel::DecisionRefusal::Host(
                CellError::SourceIdentityDisputed
            ))
        ),
        "expected SourceIdentityDisputed for authorized actor, got {authorized_refusal:?}"
    );
}

const MEASUREMENT: &str = "quality.Measurement";
const MEASUREMENT_ID: &str = "MEAS-1";

fn assert_native_law_refusal(cell: &mut QualityCell, purity: &str) {
    use norn_kernel::{CellCommit, CellHost, FactKey, FactMutation, FactVersion, FactWrite};
    let native = CellCommit {
        writes: vec![FactWrite {
            key: FactKey::new(MEASUREMENT, MEASUREMENT_ID),
            expected: FactVersion::ABSENT,
            mutation: FactMutation::Put {
                values: [(
                    "purity".into(),
                    Value::from_json_text(purity).expect("exact decimal"),
                )]
                .into(),
            },
        }],
        ..CellCommit::empty()
    };
    let refusal = cell.commit(native).expect_err("native invalid purity");
    expect!["core.laws.violated"].assert_eq(refusal.code());
    assert!(
        cell.store()
            .obj(MAIN_WORLD, MEASUREMENT, MEASUREMENT_ID)
            .is_none()
    );
}

fn purity_finding_events(cell: &QualityCell) -> Vec<norn_cell::read::LedgerEntry> {
    cell.store()
        .read()
        .ledger_page(0, 100)
        .expect("quality ledger")
        .into_iter()
        .filter(|event| {
            event.event.get("op").and_then(Value::as_str) == Some("data_quality_finding")
        })
        .collect()
}

fn assert_quarantined(cell: &QualityCell, severity: norn_ir::DataQualitySeverity) -> String {
    let reader = cell.store().read();
    let raw = reader
        .object(MAIN_WORLD, MEASUREMENT, MEASUREMENT_ID)
        .expect("raw")
        .expect("captured");
    assert!(
        reader
            .observation_is_quarantined(MAIN_WORLD, &raw)
            .expect("quarantine")
    );
    assert!(
        reader
            .authoritative_object(MAIN_WORLD, MEASUREMENT, MEASUREMENT_ID)
            .expect("authority")
            .is_none()
    );
    let page = reader
        .authoritative_page(MAIN_WORLD, MEASUREMENT, None, 10)
        .expect("authority page");
    assert_eq!(page.records, []);
    assert_eq!(page.quarantine_count, 1);
    assert_eq!(page.scanned_through.as_deref(), Some(MEASUREMENT_ID));

    let findings = reader
        .observation_findings(MAIN_WORLD, MEASUREMENT, MEASUREMENT_ID)
        .expect("findings");
    assert_eq!(findings.len(), 1);
    assert_eq!(findings[0].status, norn_ir::DataQualityFindingStatus::Open);
    assert_eq!(findings[0].severity, severity);
    let events = purity_finding_events(cell);
    assert_eq!(events.len(), 1);
    let proof = reader
        .verified_history_event(&events[0])
        .expect("proof")
        .expect("retained producer");
    let finding: norn_ir::DataQualityFinding =
        norn_ir::runtime::decode(proof.get("fact").expect("finding payload")).expect("finding");
    assert!(
        matches!(finding.rule_ref, norn_ir::DataQualityRuleRef::Law {law_id, ..} if law_id == "purity_in_range")
    );
    assert_eq!(finding.id, findings[0].id);
    finding.id
}

#[test]
fn observed_law_failures_remain_quarantined_across_retries_until_correction() {
    use hegel::generators as gs;
    use norn_ir::DataQualitySeverity::{Error, Warning};
    let check = |purity: &str, deliveries| {
        let dir = tempfile::tempdir().expect("directory");
        let path = dir.path().join("error.sqlite");
        assert_law_recovery(
            purity_quality_host(&path),
            &path,
            purity,
            deliveries,
            Error,
            "0.80",
        );
        let path = dir.path().join("warning.sqlite");
        assert_law_recovery(
            warning_quality_host(&path),
            &path,
            purity,
            deliveries,
            Warning,
            "0.50",
        );
    };
    // Exercise every delivery count for the fixed spelling once. The generated
    // cases independently vary the spelling and history length.
    for deliveries in 2..=5 {
        check("1.20", deliveries);
    }
    hegel::hegel(|tc| {
        let fraction = tc.draw(gs::integers::<u16>().min_value(1).max_value(999));
        let deliveries = tc.draw(gs::integers::<usize>().min_value(2).max_value(5));
        check(&format!("1.{fraction:03}"), deliveries);
    });
}

fn assert_law_recovery(
    mut cell: QualityCell,
    path: &Path,
    purity: &str,
    deliveries: usize,
    severity: norn_ir::DataQualitySeverity,
    corrected: &str,
) {
    assert_native_law_refusal(&mut cell, purity);
    let mut previous = None;
    for delivery in 0..deliveries {
        capture_purity(&mut cell, &format!("delivery-{delivery}"), purity);
        let model = cell.store().model().clone();
        drop(cell);
        cell = QualityCell::open(path, model, StoreOptions::default(), SCOPE, |_| {
            BTreeMap::new()
        })
        .expect("restart");
        let id = assert_quarantined(&cell, severity);
        if let Some(prior) = previous.replace(id.clone()) {
            assert_eq!(prior, id);
        }
    }
    capture_purity(&mut cell, "corrected", corrected);
    let reader = cell.store().read();
    assert!(
        reader
            .authoritative_object(MAIN_WORLD, MEASUREMENT, MEASUREMENT_ID)
            .expect("authority")
            .is_some()
    );
    let findings = reader
        .observation_findings(MAIN_WORLD, MEASUREMENT, MEASUREMENT_ID)
        .expect("resolved finding");
    assert_eq!(findings.len(), 1);
    assert_eq!(
        findings[0].status,
        norn_ir::DataQualityFindingStatus::Resolved
    );
    let persisted = purity_finding_events(&cell);
    assert_eq!(persisted.len(), 1);
    assert_eq!(
        persisted[0]
            .event
            .get("fact")
            .and_then(|fact| fact.get("status"))
            .and_then(Value::as_str),
        Some("open")
    );
}

norn_testkit::proptest::proptest! {
    #[test]
    fn feed_conflict_replay_preserves_first_capture_and_one_finding(fraction in 1u16..1000, deliveries in 2i64..5) {
        static SEED: OnceLock<(SeededStore, (String, norn_cell::ObjectRecord))> = OnceLock::new();
        let (seed, (accepted_id, before)) =
            SEED.get_or_init(|| SeededStore::capture_with(prepare_feed_conflict));
        let before = before.clone();
        let dir = tempfile::tempdir().expect("directory");
        let path = dir.path().join("conflict.sqlite");
        let mut store = seed.open_unsynced(&path);
        let input = bundle_input();
        let model = store.model().clone();
        let mut expected_id = None;
        for attempt in 0..deliveries {
            let mut raw = bundle_raw("MEAS-1", &format!("1.{fraction:03}"));
            raw.input.as_object_mut().expect("raw object").insert("extracted_at".into(), Value::from(100i64.checked_add(attempt).expect("receipt metadata")));
            let (id, inserted) = store.inject_mapping_bundle(&raw, &input).expect("conflict capture");
            norn_testkit::proptest::prop_assert_eq!(inserted, attempt == 0);
            if let Some(expected) = &expected_id { norn_testkit::proptest::prop_assert_eq!(&id, expected); }
            expected_id = Some(id.clone());
            let pending = store.read().pending_observations().expect("queue");
            norn_testkit::proptest::prop_assert_eq!(pending.len(), 1);
            let observed: norn_kernel::Observed<Value> = norn_ir::runtime::decode(&pending[0].observed).expect("envelope");
            let conflict: norn_cell::mapping_conflict::MappingConflict = norn_ir::runtime::decode(&observed.input).expect("typed finding");
            store.read().recheck_mapping_conflict(&conflict).expect("recomputed evidence");
            norn_testkit::proptest::prop_assert_eq!(&conflict.accepted_bundle_id, accepted_id);
            norn_testkit::proptest::prop_assert_eq!(conflict.finding.status, norn_ir::DataQualityFindingStatus::Open);
            let mut forged = conflict.clone(); forged.finding.message.push('!');
            norn_testkit::proptest::prop_assert!(matches!(store.read().recheck_mapping_conflict(&forged), Err(CellError::MappingBundleMismatch)));
            let bypass = format!("mapping-bundle:{}", conflict.incoming.digest);
            if attempt.checked_add(1) == Some(deliveries) {
                let forged = norn_kernel::Observed { id: norn_kernel::ObservationId(bypass.clone()), provenance: raw.provenance.clone(), input: norn_ir::runtime::encode(&conflict.incoming).expect("bundle") };
                store.inject(&bypass, &norn_ir::runtime::encode(&forged).expect("envelope")).expect("untrusted claim");
            }
            let mut cell = norn_cell::SqliteCell::new(store, "org_demo/dev", |_| BTreeMap::new()).expect("driver");
            norn_testkit::proptest::prop_assert!(matches!(cell.process_mapping_bundle(&id), Err(CellError::UnsupportedMappingProfile)));
            if attempt.checked_add(1) == Some(deliveries) {
                let delivery = norn_kernel::CellHost::observe(&mut cell).expect("queue").expect("conflict");
                // #1549: generic commits cannot consume a mapping dispute row; only governed `mapping.dispute.resolve` can.
                norn_testkit::proptest::prop_assert!(matches!(
                    norn_kernel::CellHost::commit(&mut cell, norn_kernel::CellCommit::empty().consuming(delivery.consumed())),
                    Err(norn_kernel::CommitError::Host(CellError::UnsupportedMappingProfile))
                ));
                norn_testkit::proptest::prop_assert!(matches!(cell.process_mapping_bundle(&bypass), Err(CellError::UnsupportedMappingProfile)));
            }
            norn_testkit::proptest::prop_assert!(cell.store().read().authoritative_object(MAIN_WORLD, "quality.Measurement", "MEAS-1").expect("projection").is_none());
            norn_testkit::proptest::prop_assert_eq!(cell.store().obj(MAIN_WORLD, "quality.Measurement", "MEAS-1"), Some(before.clone()));
            norn_testkit::proptest::prop_assert!(cell.store().obj(MAIN_WORLD, "quality.Measurement", "MEAS-1-ALT").is_some());
            norn_testkit::proptest::prop_assert!(cell.store().read().authoritative_object(MAIN_WORLD, "quality.Measurement", "MEAS-1-ALT").expect("alternate excluded").is_none());
            let governed = norn_kernel::FactKey::new("quality.Measurement", "MEAS-1");
            norn_testkit::proptest::prop_assert!(norn_kernel::CellHost::load(&cell, &governed).is_err());
            let page = cell.store().read().authoritative_page(MAIN_WORLD, "quality.Measurement", None, 10).expect("aggregate population");
            norn_testkit::proptest::prop_assert_eq!(page.quarantine_count, 2);
            norn_testkit::proptest::prop_assert!(page.records.is_empty());
            norn_testkit::proptest::prop_assert_eq!(cell.store().read().observation_findings(MAIN_WORLD, "quality.Measurement", "MEAS-1").expect("review").len(), 1);
            drop(cell);
            store = open_unsynced_store(&path, model.clone());
        }
        let mut correction = bundle_raw("MEAS-1", "0.80");
        correction.input.as_object_mut().expect("raw").insert("event_id".into(), Value::from("2"));
        let (id, _) = store.inject_mapping_bundle(&correction, &input).expect("new source event");
        let mut cell = norn_cell::SqliteCell::new(store, "org_demo/dev", |_| BTreeMap::new()).expect("driver");
        cell.process_mapping_bundle(&id).expect("capture correction");
        norn_testkit::proptest::prop_assert!(cell.store().read().authoritative_object(MAIN_WORLD, "quality.Measurement", "MEAS-1").expect("projection").is_none());
        norn_testkit::proptest::prop_assert_eq!(cell.store().read().object_at_version(MAIN_WORLD, "quality.Measurement", "MEAS-1", before.version).expect("immutable first version"), Some(before));

    }
}

fn prepare_feed_conflict(path: &Path) -> (CellStore, (String, norn_cell::ObjectRecord)) {
    let mut store = mapping_bundle_store(path);
    let original = bundle_raw("MEAS-1", "0.90");
    let mut input = bundle_input();
    let (accepted_id, _) = store
        .inject_mapping_bundle(&original, &input)
        .expect("original");
    let model = store.model().clone();
    let driver = |store| {
        norn_cell::SqliteCell::new(store, "org_demo/dev", |_| BTreeMap::new()).expect("driver")
    };
    let mut cell = driver(store);
    cell.process_mapping_bundle(&accepted_id)
        .expect("apply first");
    drop(cell);
    store = CellStore::open(path, model, StoreOptions::default()).expect("second mapping context");
    input.mapping = "quality.alternate".into();
    let (second_id, _) = store
        .inject_mapping_bundle(&original, &input)
        .expect("second role");
    let mut cell = driver(store);
    cell.process_mapping_bundle(&second_id)
        .expect("apply second role");
    let before = cell
        .store()
        .obj(MAIN_WORLD, "quality.Measurement", "MEAS-1")
        .expect("object");
    (cell.into_store(), (accepted_id, before))
}
