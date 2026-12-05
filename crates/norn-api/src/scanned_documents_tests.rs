//! Scanned-document admission, observations, correction laws and historical access.
#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing,
    reason = "end-to-end scenario assertions"
)]

use std::collections::BTreeMap;

use crate::actions::{
    ActionAnswer, ActionQuery, ActionReceipt, call_action, decode_action_request,
};
use crate::authz::{
    AccessRequest, Authorizer, DenyAll, Operation, ReadCapability, ReadRequest,
    RefusalDetailRequest, read_denied,
};
use crate::host::DevHost;
use crate::object_review::{self, ValidTimeQuery};
use crate::privacy::{DisclosedObjectHistory, DisclosedSourceLineage};
use crate::question_routes::QuestionRuntime;
use crate::refusal::Refusal;
use crate::scope::CellScope;
use crate::test_disclosure::Disclosure;
use DataQualityFindingStatus::{Open, Resolved};
use ScanAccess::{CorrectedOnly, Full, NoCallRecords, NoDocuments, NoSources, UncorrectedOnly};
use norn_cell::engine::NativeEngine;
use norn_cell::mapping_bundle::MappingInput;
use norn_cell::reactive::{DecodeBudget, ReactiveLimits};
use norn_cell::{CellStore, MAIN_WORLD, ObjectRecord, SqliteCell};
use norn_checker::entity_scopes::ScopedView;
use norn_ir::RuntimeValue as V;
use norn_ir::{DataQualityFindingStatus, DataQualityRuleRef, FactRef, RuntimeObject, RuntimeValue};
use norn_kernel::{
    ActionAuthzRequest, ActionDenial, ActionReadAuthzRequest, ActionReadTypeAuthzRequest,
    LogicalTime, ObservationEvent, ObservationId, Observed, Provenance,
};
use norn_kernel::{CellCommit, CellHost, FactKey, FactMutation, FactVersion, FactWrite};
use norn_testkit::expect_test::expect;
use serde_json::{Value, json};

#[path = "../../norn-cell/tests/support/governed.rs"]
mod governed;

const DOCUMENT: &str = "docs.ScannedDocument";
const EVIDENCE: &str = "docs.FieldEvidence";
const CORRECT: &str = "docs.scanned_document.correct";
const CORRECT_LINE: &str = "docs.document_line.correct";
const LINE: &str = "docs.DocumentLine";
const LAW: &str = "canon.ItemizedDocument.total_matches_lines.law";
const LAW_ID: &str = "canon.ItemizedDocument.total_matches_lines";
const LAW_B: &str = "docs.ScannedDocument.total_matches_ledger.law";
const STEWARD: &str = "user:steward";
type Store = CellStore<NativeEngine>;
type Host = DevHost<NativeEngine>;
type Cell = SqliteCell<ObservationEvent, RuntimeObject, RuntimeObject, NativeEngine>;
const CLEAN: &str = "SCAN-INV-1041";
const BAD: &str = "SCAN-INV-1042";
const BOOKED: &str = "SCAN-INV-1043";
const REPORT: &str = "SCAN-RPT-1117";
const LEDGER: &str = "docs.LedgerEntry";
const MAPPING: &str = "docs.scans.mapping";
const EXTRACTED_AT_MS: u64 = 1_793_620_800_000;

fn root() -> std::path::PathBuf {
    std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn artifact(path: &str) -> Value {
    serde_json::from_str(&std::fs::read_to_string(root().join(path)).expect(path)).expect(path)
}

fn documents() -> Vec<Value> {
    let mut documents = vec![
        artifact("registry/core/artifacts/norn.SourceEvidence.interface.json"),
        artifact("registry/core/artifacts/norn.SourceDocument.interface.json"),
        artifact("registry/core/artifacts/norn.ObservedLinkClaim.entity.json"),
        artifact("registry/packs/canon/artifacts/canon.ItemizedDocument.interface.json"),
        artifact("registry/packs/canon/artifacts/canon.LineItem.interface.json"),
    ];
    let directory = root().join("fixtures/packs/scans/artifacts");
    let mut paths: Vec<_> = std::fs::read_dir(&directory)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    paths.sort();
    paths.sort_by_key(|path| {
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        if name.ends_with(".interface.json") {
            0
        } else if name.ends_with(".entity.json") {
            1
        } else {
            2
        }
    });
    documents.extend(paths.iter().map(|path| {
        serde_json::from_str::<Value>(&std::fs::read_to_string(path).unwrap()).unwrap()
    }));
    documents.push(artifact(
        "registry/packs/canon/artifacts/canon.ItemizedDocument.total_matches_lines.law.json",
    ));
    documents
}

fn admitted_store(documents: &[Value]) -> CellStore<NativeEngine> {
    let (model, mut input) = crate::action_cell::admitted_install(
        documents,
        crate::action_admission::prepare_action_model,
        1,
    );
    input.canonical_set = serde_json::to_string(documents).unwrap();
    CellStore::provision_definitions(
        NativeEngine::open_in_memory().unwrap(),
        model,
        &input,
        "org_demo/dev",
    )
    .unwrap()
}

fn snapshot_rows() -> Vec<(String, RuntimeValue)> {
    let text =
        std::fs::read_to_string(root().join("fixtures/documents/scans.snapshot.json")).unwrap();
    let document = RuntimeValue::from_json_text(text).unwrap();
    let RuntimeValue::Array(rows) = document.get("snapshot").unwrap().clone() else {
        panic!("snapshot rows are a list");
    };
    rows.into_iter()
        .map(|row| {
            let dataset = row
                .get("dataset")
                .and_then(RuntimeValue::as_str)
                .unwrap()
                .to_owned();
            (dataset, row.get("record").unwrap().clone())
        })
        .collect()
}

fn raw(record: &RuntimeValue) -> Observed<RuntimeValue> {
    let id = record
        .get("name")
        .and_then(RuntimeValue::as_str)
        .unwrap()
        .to_owned();
    let digest = norn_ir::canonical::HashProfile::Norn1
        .hash_json(serde_json::to_string(record).unwrap())
        .unwrap();
    Observed {
        id: ObservationId(format!("synthetic-scans/{id}")),
        provenance: Provenance {
            source: "synthetic-scans".into(),
            source_id: id.clone(),
            mapping_version: "docs.scans.mapping".into(),
            observed_at: LogicalTime::from_millis(EXTRACTED_AT_MS),
        },
        input: norn_ir::runtime_object! {
            "contract" => "norn.raw_observation/v1",
            "source" => "synthetic-scans",
            "source_id" => id,
            "event_id" => "snapshot",
            "source_version" => "1",
            "pipeline_version" => "docs.scans.mapping",
            "kind" => "upsert",
            "extracted_at" => EXTRACTED_AT_MS,
            "payload" => record.clone(),
            "payload_digest" => digest,
        },
    }
}

fn loaded() -> Store {
    load(false)
}

fn mapping(dataset: String, hour: &str) -> MappingInput {
    MappingInput {
        mapping: MAPPING.into(),
        dataset,
        connector_instance: "demo".into(),
        partition: "snapshot".into(),
        recorded_at: norn_ir::provenance::UtcTimestamp(format!("2026-11-12T{hour}:00:00Z")),
    }
}

fn cell(store: Store) -> Cell {
    SqliteCell::new(store, "org_demo/dev", |_| BTreeMap::new()).unwrap()
}

fn load(by_page: bool) -> Store {
    let mut store = admitted_store(&documents());
    let mut jobs = Vec::new();
    let rows = snapshot_rows();
    for group in rows.chunk_by(|a, b| a.0 == b.0) {
        let input = mapping(group[0].0.clone(), "12");
        let rows: Vec<_> = group.iter().map(|(_, record)| raw(record)).collect();
        if by_page {
            jobs.extend(
                store
                    .inject_mapping_page(&rows, &input)
                    .unwrap()
                    .pages
                    .into_iter()
                    .map(|(id, _)| id),
            );
        } else {
            for row in rows {
                let (id, new) = store.inject_mapping_bundle(&row, &input).unwrap();
                assert!(new);
                jobs.push(id);
            }
        }
    }
    let mut cell = cell(store);
    for id in jobs {
        if by_page {
            cell.process_mapping_page(&id).unwrap();
        } else {
            assert!(cell.process_mapping_bundle(&id).unwrap(), "{id}");
        }
    }
    cell.into_store()
}

fn steward(actor: &str) -> Result<(), ActionDenial> {
    (actor == STEWARD)
        .then_some(())
        .ok_or(ActionDenial::Invisible)
}

struct Policy;
impl Authorizer for Policy {
    fn authorize(&self, request: &AccessRequest<'_>) -> Result<(), Refusal> {
        match (&request.operation, request.actor) {
            (Operation::CallAction(_), Some(STEWARD)) => Ok(()),
            _ => DenyAll.authorize(request),
        }
    }
    fn read(&self, request: &ReadRequest<'_>) -> Result<(), Refusal> {
        if request.access.principal().subject_id == STEWARD {
            Ok(())
        } else {
            Err(read_denied())
        }
    }
    fn action(&self, request: &ActionAuthzRequest<'_>) -> Result<(), ActionDenial> {
        steward(request.actor)
    }
    fn action_read(&self, request: &ActionReadAuthzRequest<'_>) -> Result<(), ActionDenial> {
        steward(request.actor)
    }
    fn action_read_type(
        &self,
        request: &ActionReadTypeAuthzRequest<'_>,
    ) -> Result<(), ActionDenial> {
        steward(request.actor)
    }
    fn disclose_refusal_detail(&self, request: &RefusalDetailRequest<'_>) -> bool {
        request.actor == STEWARD
    }
}

enum ScanAccess {
    Full,
    NoCallRecords,
    NoSources,
    CorrectedOnly,
    UncorrectedOnly,
    NoDocuments,
}

impl crate::object_routes::ObjectAccess for ScanAccess {
    fn access(
        &self,
        scope: &CellScope,
        actor: &str,
        capability: ReadCapability,
        object_type: &str,
        row: Option<&ObjectRecord>,
    ) -> Result<norn_kernel::authz::AccessRequest, Refusal> {
        let document = row.filter(|row| row.object_type == DOCUMENT);
        let corrected = |row: &ObjectRecord| {
            matches!(
                row.values.get("corrected_by"),
                Some(RuntimeValue::String(_))
            )
        };
        let denied = match self {
            Self::Full => false,
            Self::NoCallRecords => object_type == norn_kernel::ACTION_CALL_TYPE,
            Self::NoSources => capability == ReadCapability::Sources,
            Self::CorrectedOnly => document.is_some_and(|row| !corrected(row)),
            Self::UncorrectedOnly => document.is_some_and(corrected),
            Self::NoDocuments => document.is_some(),
        };
        if denied {
            return Err(read_denied());
        }
        let mut request = <Disclosure as QuestionRuntime<NativeEngine>>::collection_access(
            &Disclosure,
            scope,
            actor,
            capability,
            object_type,
        )?;
        if let Some(row) = row {
            let resource = request.resource_mut();
            resource.object_type.clone_from(&row.object_type);
            resource.id.clone_from(&row.id);
        }
        Ok(request)
    }
}

fn scope_query() -> crate::scope::ScopeQuery {
    crate::scope::ScopeQuery {
        org_id: Some("org_demo".into()),
        environment_id: Some("dev".into()),
    }
}

#[test]
fn lineage_at_resolves_the_requested_snapshot() {
    use governed::GovernedCommit as _;
    let mut store = loaded();
    let imported = store.read().version(MAIN_WORLD, DOCUMENT, REPORT).unwrap();
    let reader = store.read();
    let touching = reader.links_touching(MAIN_WORLD, DOCUMENT, REPORT).unwrap();
    let mut doomed = vec![(DOCUMENT.to_owned(), REPORT.to_owned())];
    for link in &touching {
        if link.target == REPORT && link.source != REPORT {
            let concrete = reader
                .object(MAIN_WORLD, &link.source_type, &link.source)
                .unwrap()
                .map_or_else(|| link.source_type.clone(), |row| row.object_type);
            doomed.push((concrete, link.source.clone()));
        }
    }
    let mut links = Vec::new();
    for (object_type, id) in &doomed {
        for link in reader.links_touching(MAIN_WORLD, object_type, id).unwrap() {
            let change = norn_cell::LinkChange::Remove {
                object_type: link.source_type,
                link: link.link,
                source: link.source,
                target: link.target,
                target_type: Some(link.target_type),
            };
            if !links.contains(&change) {
                links.push(change);
            }
        }
    }
    let writes = doomed
        .into_iter()
        .map(|(object_type, key)| norn_cell::FactWriteRow::Delete { object_type, key })
        .collect();
    store
        .commit(&norn_cell::CommitBatch {
            links,
            writes,
            world: MAIN_WORLD.into(),
            scope: CellScope {
                org_id: "org_demo".into(),
                environment_id: "dev".into(),
            }
            .key(),
            logical_time: 1_800_000_000_000,
            ..norn_cell::CommitBatch::default()
        })
        .unwrap();
    let host = host(store);
    lineage(&host, (DOCUMENT, REPORT, imported), &Full).unwrap();
    let absent = lineage(&host, (DOCUMENT, "SCAN-NONE", 1), &Full).unwrap_err();
    assert_eq!(absent.status, 404);
    for (ty, version, access) in [
        (DOCUMENT, imported.saturating_add(1), Full),
        (DOCUMENT, 0, Full),
        (DOCUMENT, imported.saturating_add(9), Full),
        (EVIDENCE, imported, Full),
        (DOCUMENT, imported, NoSources),
    ] {
        assert_eq!(
            wire(&lineage(&host, (ty, REPORT, version), &access).unwrap_err()),
            wire(&absent)
        );
    }
}

fn host(store: Store) -> Host {
    let scope = CellScope {
        org_id: "org_demo".into(),
        environment_id: "dev".into(),
    };
    DevHost::from_store(store, scope, |command| command.payload.clone())
        .unwrap()
        .with_authorizer(Policy)
}

fn correct(
    host: &Host,
    key: &str,
    id: &str,
    total: &str,
    reason: &str,
    evidence: &str,
    extra: Option<(&str, &str)>,
) -> Result<ActionReceipt, Refusal> {
    let mut input = json!({"id": id, "currency": "USD", "total": total, "correction_reason": reason, "correction_evidence": evidence});
    if let Some((field, value)) = extra {
        input[field] = json!(value);
    }
    call(host, CORRECT, key, &input)
}

fn call(host: &Host, action: &str, key: &str, input: &Value) -> Result<ActionReceipt, Refusal> {
    let at = scope_query();
    let query = ActionQuery {
        org_id: at.org_id,
        environment_id: at.environment_id,
        version: None,
    };
    let request =
        decode_action_request(&json!({"idempotencyKey": key, "input": input}).to_string())?;
    match call_action(
        host,
        &query,
        Some(STEWARD),
        action,
        &request,
        &Disclosure,
        LogicalTime::from_millis(1_800_000_000_000),
    )? {
        ActionAnswer::Receipt(receipt) => Ok(receipt),
        ActionAnswer::Pending(_) => Err(Refusal::host("no approval gates the correction")),
    }
}

fn wire(value: &impl serde::Serialize) -> Value {
    serde_json::to_value(value).unwrap()
}

fn lineage(
    host: &Host,
    target: (&str, &str, u64),
    access: &ScanAccess,
) -> Result<DisclosedSourceLineage, Refusal> {
    object_review::get_object_lineage_at(host, &scope_query(), Some(STEWARD), target, access)
}

fn history(host: &Host, access: &ScanAccess) -> DisclosedObjectHistory {
    object_review::get_object_history(
        host,
        &scope_query(),
        Some(STEWARD),
        DOCUMENT,
        REPORT,
        access,
    )
    .unwrap()
}

fn versions(history: &DisclosedObjectHistory) -> Vec<u64> {
    history
        .versions
        .iter()
        .map(|version| version.version)
        .collect()
}

fn fields(row: &ObjectRecord, expected: &[(&str, &str)]) {
    for &(property, value) in expected {
        assert_eq!(text(row, property), value, "{property}");
    }
}

fn law_pins(findings: &[norn_ir::DataQualityFinding]) -> Vec<String> {
    let mut pins: Vec<String> = findings
        .iter()
        .filter_map(|finding| match &finding.rule_ref {
            DataQualityRuleRef::Law { artifact_id, .. } => Some(artifact_id.clone()),
            DataQualityRuleRef::Invariant { .. } | DataQualityRuleRef::Builtin { .. } => None,
        })
        .collect();
    pins.sort();
    pins
}

fn text(record: &ObjectRecord, property: &str) -> String {
    match record.values.get(property) {
        Some(RuntimeValue::String(text)) => text.clone(),
        Some(RuntimeValue::Number(number)) => number.to_string(),
        Some(RuntimeValue::Null) | None => "null".into(),
        Some(other) => format!("{other:?}"),
    }
}

fn sums_the_linked_lines(findings: &[norn_ir::DataQualityFinding]) {
    let law = findings.iter().find(|finding| matches!(&finding.rule_ref, DataQualityRuleRef::Law { artifact_id, .. } if artifact_id == LAW)).unwrap();
    let links: BTreeMap<_, _> = (1..=3)
        .map(|n| {
            let key = format!("{BAD}~line-{n}");
            (format!("lines/{key}"), FactRef::new(LINE, key, 1))
        })
        .collect();
    assert_eq!(law.links, links);
    assert_eq!(wire(&law.values["lines.amount"]), json!([30, 40, 2]));
    assert_eq!(law.values["total"], V::Number(720_i64.into()));
}

#[test]
fn scan_ingestion_modes_preserve_quarantine_laws_and_source_evidence() {
    for by_page in [false, true] {
        let store = load(by_page);
        let reader = store.read();
        let row = |ty, id| reader.object(MAIN_WORLD, ty, id).unwrap().unwrap();
        assert_eq!(
            text(
                &reader
                    .authoritative_object(MAIN_WORLD, DOCUMENT, CLEAN)
                    .unwrap()
                    .unwrap(),
                "total"
            ),
            "30.5"
        );
        for (id, laws) in [(BAD, &[LAW, LAW_B][..]), (BOOKED, &[LAW_B][..])] {
            let caught = row(DOCUMENT, id);
            assert!(
                reader
                    .observation_is_quarantined(MAIN_WORLD, &caught)
                    .unwrap()
            );
            assert!(
                reader
                    .authoritative_object(MAIN_WORLD, DOCUMENT, id)
                    .unwrap()
                    .is_none()
            );
            let findings = reader
                .observation_findings(MAIN_WORLD, DOCUMENT, id)
                .unwrap();
            assert_eq!(law_pins(&findings), laws);
            assert!(findings.iter().all(|finding| finding.status == Open));
            if id == BAD {
                assert_eq!(text(&caught, "total"), "720");
                assert!(!caught.values.contains_key("lines_total"));
                sums_the_linked_lines(&findings);
            } else {
                assert_eq!(
                    findings[0].links.get("ledger_entry"),
                    Some(&FactRef::new(LEDGER, "demo/ledger/JE-1043", 1))
                );
                assert_eq!(
                    findings[0].outcome,
                    norn_ir::DataQualityOutcome::NotSatisfied
                );
            }
        }
        let total = row(EVIDENCE, "SCAN-INV-1042~total");
        fields(
            &total,
            &[
                ("subject_property", "total"),
                ("subject_type", "null"),
                ("extractor", "legacy-ocr"),
            ],
        );
        assert!(text(&total, "document_uri").starts_with("s3://"));
        fields(
            &row(EVIDENCE, "SCAN-INV-1042~lines.1.amount"),
            &[
                ("subject_type", LINE),
                ("subject_key", "SCAN-INV-1042~line-1"),
                ("subject_property", "amount"),
            ],
        );
        for (line, amount) in [(1, "30"), (2, "40"), (3, "2")] {
            assert_eq!(
                text(
                    &reader
                        .object(MAIN_WORLD, LINE, &format!("{BAD}~line-{line}"))
                        .unwrap()
                        .unwrap(),
                    "amount"
                ),
                amount
            );
        }
    }
}

#[test]
fn a_slipped_value_is_admitted_with_field_lineage_and_corrected_by_a_governed_action() {
    let host = host(loaded());
    let slipped = {
        let cell = host.cell().unwrap();
        let reader = cell.store().read();
        let record = reader
            .authoritative_object(MAIN_WORLD, DOCUMENT, REPORT)
            .unwrap()
            .unwrap();
        assert_eq!(text(&record, "total"), "720");
        let mut budget = DecodeBudget::new(&ReactiveLimits::from_profile(
            &norn_ir::ResourceLimitProfile::norn_limits_v1(),
        ));
        let target = FactRef::new(DOCUMENT, REPORT, record.version);
        let lineage = reader
            .instance_source_provenance(MAIN_WORLD, &target, &mut budget, |_| Ok(true))
            .unwrap()
            .unwrap();
        assert!(
            lineage
                .field_provenance
                .iter()
                .any(|(property, evidence)| property.as_str() == "total"
                    && evidence.source_fields.iter().any(|field| field == "total"))
        );
        assert_eq!(lineage.mapping_pin.artifact_id, MAPPING);
        record.version
    };
    for (key, reason, evidence, extra) in [
        (
            "forged",
            "r",
            "SCAN-RPT-1117~total",
            Some(("actor", "user:someone-else")),
        ),
        (
            "offered",
            "r",
            "SCAN-RPT-1117~total",
            Some(("corrected_by", "user:someone-else")),
        ),
        ("uncited", "r", "SCAN-RPT-1117~nowhere", None),
        ("no-reason", "", "SCAN-RPT-1117~total", None),
    ] {
        let refusal = correct(&host, key, REPORT, "72.00", reason, evidence, extra).unwrap_err();
        if key == "offered" {
            assert!((400..500).contains(&refusal.status));
        }
    }
    let at = scope_query();
    let query = crate::action_catalog::ActionCatalogQuery {
        org_id: at.org_id,
        environment_id: at.environment_id,
        object_kind: None,
        object_id: None,
    };
    let catalog = crate::action_catalog::list_actions(&host, &query, Some(STEWARD)).unwrap();
    let form = catalog
        .items
        .iter()
        .find(|item| item.action_id == CORRECT)
        .unwrap();
    let fields = form.input_schema["properties"].as_object().unwrap();
    assert!(!fields.contains_key("corrected_by") && fields.contains_key("correction_evidence"));
    correct(
        &host,
        "rpt-0117",
        REPORT,
        "72.00",
        "The import dropped the decimal point.",
        "SCAN-RPT-1117~total",
        None,
    )
    .unwrap();
    corrected_with_history(&host, slipped);
}

fn corrected_with_history(host: &Host, slipped: u64) {
    {
        let cell = host.cell().unwrap();
        let reader = cell.store().read();
        let corrected = reader
            .authoritative_object(MAIN_WORLD, DOCUMENT, REPORT)
            .unwrap()
            .unwrap();
        fields(
            &corrected,
            &[
                ("total", "72"),
                ("corrected_by", STEWARD),
                ("correction_evidence", "SCAN-RPT-1117~total"),
                ("extractor", "legacy-ocr"),
            ],
        );
        assert!(corrected.version > slipped);
        let imported = reader
            .object_at_version(MAIN_WORLD, DOCUMENT, REPORT, slipped)
            .unwrap()
            .unwrap();
        assert_eq!(text(&imported, "total"), "720");
    }
    let full = history(host, &Full);
    assert_eq!(full.versions.len(), 2);
    let [new, old] = [&full.versions[0], &full.versions[1]];
    assert_eq!(old.version, slipped);
    let named = json!({"kind":"action","actionId":CORRECT,"actor":STEWARD,"input":{}});
    assert_eq!(wire(&new.writer), named);
    let hidden = json!({"kind":"other"});
    assert_eq!(
        wire(&history(host, &NoCallRecords).versions[0].writer),
        hidden
    );
    let object_review::NornVersionWriter::Mapping { lineage: source } = &old.writer else {
        panic!("import writer")
    };
    assert_eq!(source.mapping_pin.artifact_id, MAPPING);
    let projected = history(host, &NoSources);
    let writers: Vec<_> = projected
        .versions
        .iter()
        .map(|version| wire(&version.writer))
        .collect();
    assert_eq!(writers, [named, hidden]);
    let values = |history: &DisclosedObjectHistory| {
        history
            .versions
            .iter()
            .map(|version| version.values.clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(values(&projected), values(&full));
    let later = history(host, &CorrectedOnly);
    assert_eq!(versions(&later), [new.version]);
    let document = serde_json::to_string(&later).unwrap();
    for withheld in [
        MAPPING.into(),
        format!("\"commit\":{},", old.commit),
        format!("\"logicalTime\":{},", old.logical_time),
    ] {
        assert!(!document.contains(&withheld));
    }
    let total = |version: &object_review::NornObjectVersion| {
        version.values.as_ref().unwrap()["total"].clone()
    };
    assert_eq!(total(new), V::Number(72_i64.into()));
    assert_eq!(total(old), V::Number(720_i64.into()));
    assert_ne!(total(&later.versions[0]), V::Number(720_i64.into()));
    let target = (DOCUMENT, REPORT, slipped);
    for access in [Full, UncorrectedOnly] {
        lineage(host, target, &access).unwrap();
    }
    assert!(lineage(host, target, &NoSources).is_err());
    assert_eq!(
        lineage(host, target, &CorrectedOnly).unwrap_err().status,
        404
    );
    valid_time_reads(host, new.version);
}

fn valid_time_reads(host: &Host, newest: u64) {
    let issued = {
        let cell = host.cell().unwrap();
        text(
            &cell
                .store()
                .read()
                .object(MAIN_WORLD, DOCUMENT, REPORT)
                .unwrap()
                .unwrap(),
            "issued_on",
        )
    };
    let before = issued
        .parse::<jiff::civil::Date>()
        .unwrap()
        .yesterday()
        .unwrap()
        .to_string();
    let read = |id, date: &str, property: Option<&str>, access: ScanAccess| {
        let query = ValidTimeQuery {
            valid_at: Some(date.into()),
            valid_time: property.map(str::to_owned),
        };
        object_review::get_object_valid_at(
            host,
            &scope_query(),
            Some(STEWARD),
            (DOCUMENT, id),
            &query,
            &access,
        )
    };
    let valid = Some("issued_on");
    assert_eq!(
        versions(&read(REPORT, &issued, valid, Full).unwrap()),
        [newest]
    );
    assert_eq!(
        read(REPORT, &issued, valid, CorrectedOnly)
            .unwrap()
            .versions
            .len(),
        1
    );
    let absent = wire(&read("SCAN-RPT-9999", &issued, valid, Full).unwrap_err());
    for (date, access) in [(before.as_str(), Full), (issued.as_str(), NoDocuments)] {
        assert_eq!(
            wire(&read(REPORT, date, valid, access).unwrap_err()),
            absent
        );
    }
    for (date, property) in [
        (issued.as_str(), Some("total")),
        ("yesterday", valid),
        (&issued, None),
    ] {
        assert_eq!(read(REPORT, date, property, Full).unwrap_err().status, 400);
    }
}

#[test]
fn a_correction_must_satisfy_the_law_and_then_releases_the_quarantine() {
    let host = host(loaded());
    let findings = |actor| {
        object_review::get_object_findings(&host, &scope_query(), Some(actor), DOCUMENT, BAD, &Full)
    };
    let held = findings(STEWARD).unwrap();
    assert!(held.quarantined);
    assert_eq!(held.findings.len(), 2);
    assert!(
        held.evidence.iter().any(
            |evidence| evidence.object_type == EVIDENCE && evidence.id == "SCAN-INV-1042~total"
        )
    );
    assert!(findings("user:stranger").is_err());
    let list = object_review::get_quarantined_objects(
        &host,
        &scope_query(),
        Some(STEWARD),
        DOCUMENT,
        &Full,
    )
    .unwrap();
    assert_eq!(
        list.items
            .iter()
            .map(|item| (item.id.as_str(), item.open_findings))
            .collect::<Vec<_>>(),
        [(BAD, 2), (BOOKED, 1)]
    );
    let dump = || host.cell().unwrap().store().read().dump().unwrap();
    let before = dump();
    let fix =
        |key, amount, reason| correct(&host, key, BAD, amount, reason, "SCAN-INV-1042~total", None);
    assert_eq!(
        fix("inv-0042-wrong", "70.00", "typo").unwrap_err().status,
        422
    );
    assert_eq!(dump(), before);
    fix(
        "inv-0042",
        "72.00",
        "The scan reads 72.00; the import dropped the decimal point.",
    )
    .unwrap();
    assert_released(&host, BAD, &[LAW, LAW_B]);
    corrections_under_the_ledger_law(&host);
}

fn assert_released(host: &Host, id: &str, laws: &[&str]) {
    let cell = host.cell().unwrap();
    let reader = cell.store().read();
    let row = reader
        .authoritative_object(MAIN_WORLD, DOCUMENT, id)
        .unwrap()
        .unwrap();
    assert_eq!(text(&row, "total"), "72");
    let findings = reader
        .observation_findings(MAIN_WORLD, DOCUMENT, id)
        .unwrap();
    assert_eq!(law_pins(&findings), laws);
    assert!(findings.iter().all(|finding| finding.status == Resolved));
}

fn corrections_under_the_ledger_law(host: &Host) {
    let total = correct(
        host,
        "only-total",
        BOOKED,
        "72.00",
        "r",
        "SCAN-INV-1043~total",
        None,
    )
    .unwrap_err();
    assert_eq!(total.status, 422);
    let reason = total.reason.unwrap();
    assert_eq!(reason.law, LAW_ID);
    assert_eq!(wire(&reason.values["lines.amount"]), json!([720]));
    assert!(reason.values.contains_key("total"));
    let evidence = "SCAN-INV-1043~lines.1.amount";
    for (key, amount, total, cited, status) in [
        ("only-line", "72.00", None, evidence, Some(422)),
        (
            "other-evidence",
            "72.00",
            Some("72.00"),
            "SCAN-INV-1043~total",
            None,
        ),
        ("off-ledger", "70.00", Some("70.00"), evidence, Some(422)),
    ] {
        let refusal = correct_line(host, key, amount, total, cited).unwrap_err();
        if let Some(status) = status {
            assert_eq!(refusal.status, status);
        }
        if key == "off-ledger" {
            let reason = refusal.reason.unwrap();
            expect!["docs.ScannedDocument.total_matches_ledger"].assert_eq(&reason.law);
            assert!(reason.values.contains_key("ledger_entry.amount"));
        }
    }
    correct_line(host, "inv-0043", "72.00", Some("72.00"), evidence).unwrap();
    assert_released(host, BOOKED, &[LAW_B]);
    let cell = host.cell().unwrap();
    let row = cell
        .store()
        .read()
        .object(MAIN_WORLD, LINE, "SCAN-INV-1043~line-1")
        .unwrap()
        .unwrap();
    fields(
        &row,
        &[
            ("amount", "72"),
            ("review", "corrected"),
            ("corrected_by", STEWARD),
            ("correction_evidence", evidence),
        ],
    );
}

fn correct_line(
    host: &Host,
    key: &str,
    amount: &str,
    total: Option<&str>,
    evidence: &str,
) -> Result<ActionReceipt, Refusal> {
    let mut input = json!({"id":"SCAN-INV-1043~line-1", "currency":"USD", "amount":amount,
        "correction_reason":"The scan and journal entry JE-1043 say 72.00.", "correction_evidence":evidence});
    if let Some(total) = total {
        input["document_total"] = json!(total);
    }
    call(host, CORRECT_LINE, key, &input)
}

fn patch(
    record: &ObjectRecord,
    field: &str,
    value: V,
) -> CellCommit<ObservationEvent, RuntimeObject, RuntimeObject> {
    let mut values = record.values.clone();
    values.insert(field.into(), value);
    let mut commit = CellCommit::empty();
    commit.writes.push(FactWrite {
        key: FactKey::new(record.object_type.as_str(), record.id.clone()),
        expected: FactVersion(record.version),
        mutation: FactMutation::Put { values },
    });
    commit
}

fn assert_native_law(
    cell: &mut Cell,
    row: &ObjectRecord,
    amount: &str,
    law: Option<&str>,
    control: (&str, &str),
) {
    let value = V::from_json_text(amount).unwrap();
    let refusal = cell.commit(patch(row, "amount", value)).unwrap_err();
    assert_eq!(refusal.code(), "core.laws.violated");
    if let Some(law) = law {
        assert!(format!("{refusal:?}").contains(law));
    }
    let unchanged = cell
        .store()
        .read()
        .object(MAIN_WORLD, &row.object_type, &row.id)
        .unwrap()
        .unwrap();
    assert_eq!(unchanged.version, row.version);
    cell.commit(patch(row, control.0, control.1.into()))
        .unwrap();
}

#[test]
fn a_native_ledger_change_that_contradicts_a_booked_document_refuses() {
    let mut cell = cell(loaded());
    for id in [CLEAN, BOOKED] {
        let reader = cell.store().read();
        let entry = reader
            .links_touching(MAIN_WORLD, DOCUMENT, id)
            .unwrap()
            .into_iter()
            .find(|edge| edge.link == "ledger_entry")
            .unwrap();
        let row = reader
            .object(MAIN_WORLD, &entry.target_type, &entry.target)
            .unwrap()
            .unwrap();
        if id == CLEAN {
            assert_native_law(&mut cell, &row, "31.00", None, ("account_code", "6100"));
        } else {
            cell.commit(patch(&row, "account_code", "6100".into()))
                .unwrap();
        }
    }
}

#[test]
fn a_scanned_document_takes_its_issue_date_as_its_valid_time() {
    let artifacts: Vec<norn_ir::ArtifactEnvelope> = documents()
        .into_iter()
        .map(|value| serde_json::from_value(value).unwrap())
        .collect();
    let space = norn_checker::metric::derive::derive_metric_space(
        &ScopedView::uniform(&artifacts, &std::collections::BTreeSet::new()),
        &norn_ir::LawRoot::Cell("org_demo/dev".to_owned()),
    )
    .unwrap();
    let times: std::collections::BTreeSet<String> = space
        .candidates()
        .iter()
        .filter_map(|candidate| {
            let params = candidate
                .definition
                .type_params
                .metric_aggregation_params
                .as_ref()?;
            (params.semantic_model.as_str() == DOCUMENT)
                .then(|| crate::question_routes::metric_summary(&candidate.definition, Vec::new()))
                .and_then(|summary| summary.time_property)
        })
        .collect();
    assert_eq!(
        times,
        std::collections::BTreeSet::from(["issued_on".to_owned()])
    );
}

#[test]
fn a_line_change_rechecks_its_document() {
    let mut cell = cell(loaded());
    let row = cell
        .store()
        .read()
        .object(MAIN_WORLD, LINE, "SCAN-INV-1041~line-1")
        .unwrap()
        .unwrap();
    assert_native_law(
        &mut cell,
        &row,
        "99.00",
        Some(LAW_ID),
        ("description", "Re-read line"),
    );
}

fn reobserved(record: &RuntimeValue, version: u64) -> Observed<RuntimeValue> {
    let mut observed = raw(record);
    let at = EXTRACTED_AT_MS.saturating_add(version.saturating_mul(60_000));
    observed.id = ObservationId(format!("{}@{version}", observed.id.0));
    observed.provenance.observed_at = LogicalTime::from_millis(at);
    let RuntimeValue::Object(input) = &mut observed.input else {
        panic!("raw input is an object");
    };
    for (field, value) in [
        ("source_version", format!("\"{version}\"")),
        ("event_id", format!("\"export-{version}\"")),
        ("extracted_at", at.to_string()),
    ] {
        input.insert(field.into(), RuntimeValue::from_json_text(value).unwrap());
    }
    observed
}

fn observe(
    store: CellStore<NativeEngine>,
    dataset: &str,
    record: &RuntimeValue,
    version: u64,
) -> CellStore<NativeEngine> {
    let mut store = store;
    let input = mapping(dataset.into(), "13");
    let (id, new) = store
        .inject_mapping_bundle(&reobserved(record, version), &input)
        .unwrap();
    assert!(new, "a re-export is a new observation");
    let mut cell = cell(store);
    assert!(cell.process_mapping_bundle(&id).unwrap(), "{id}");
    cell.into_store()
}

#[test]
fn a_changed_ledger_entry_rechecks_the_document_booked_to_it() {
    let (_, mut record) = snapshot_rows()
        .into_iter()
        .find(|(dataset, row)| {
            dataset == "Journal Entry"
                && row.get("entry_number").and_then(V::as_str) == Some("JE-1041")
        })
        .unwrap();
    let mut store = loaded();
    for (amount, version, status) in [("31.00", 2, Open), ("30.50", 3, Resolved)] {
        let V::Object(fields) = &mut record else {
            panic!("journal row")
        };
        fields.insert("amount".into(), V::from_json_text(amount).unwrap());
        store = observe(store, "Journal Entry", &record, version);
        let reader = store.read();
        let findings = reader
            .observation_findings(MAIN_WORLD, DOCUMENT, CLEAN)
            .unwrap();
        assert_eq!(law_pins(&findings), [LAW_B]);
        assert_eq!(findings[0].status, status);
        if status == Open {
            let row = reader.object(MAIN_WORLD, DOCUMENT, CLEAN).unwrap().unwrap();
            assert!(reader.observation_is_quarantined(MAIN_WORLD, &row).unwrap());
        } else {
            assert!(
                reader
                    .authoritative_object(MAIN_WORLD, DOCUMENT, CLEAN)
                    .unwrap()
                    .is_some()
            );
        }
    }
}
