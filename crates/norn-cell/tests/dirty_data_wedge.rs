//! Multi-source mapping, disagreement, quarantine, and query parity on SQLite.
#![cfg(feature = "native")]
#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    reason = "multi-source reconciliation fixtures and assertions"
)]

use super::{builders::install_input, governed_create::action_request};
use norn_cell::compute::ivm::IncrementalQuestion;
use norn_cell::compute::{Engine, QueryContext, QueryResult};
use norn_cell::mapping_bundle::MappingInput;
use norn_cell::source_agreement::{
    SourceDisagreement, SourceDisagreementCount, SourceDisagreementCounts,
};
use norn_cell::{
    AdmittedDefinitions, CellError, CellStore, InstalledDefinitionInput, KnowledgeCutoff,
    MAIN_WORLD, MappingOutcome, Model, SqliteCell, StoreOptions,
};
use norn_checker::entity_scopes::ScopedView;
use norn_checker::metric::compute::QuestionPlan;
use norn_ir::{
    ArtifactEnvelope, DataQualityFinding, DataQualityFindingStatus, DataQualityOutcome, LawRoot,
    QuestionIR, RuntimeObject, RuntimeValue,
};
use norn_kernel::{
    ActionAuthorizer, ActionAuthzRequest, ActionDenial, ActionReadAuthzRequest,
    ActionReadTypeAuthzRequest, CellCommit, CellHost, FactEvent, FactKey, FactMutation,
    FactVersion, FactWrite, LinkKey, LinkMutation, LinkWrite, LogicalTime, ObservationEvent,
    ObservationId, Observed,
};
use norn_testkit::expect_test::expect;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

const SCOPE: &str = "org_demo/dev";
const HOLDING: &str = "canon.Holding";
const NORTH: &str = "demo/holding/owner/north/gold";
const SOUTH: &str = "demo/holding/owner/south/gold";
const CLOCK: u64 = 1_793_702_400_000;
const INVALID: &str = "mapping.runtime.invalid_record";
type Cell = SqliteCell<ObservationEvent, RuntimeObject, RuntimeObject>;

fn decode<T: DeserializeOwned>(value: Value) -> T {
    serde_json::from_value(value).expect("fixture JSON")
}
fn read<T: DeserializeOwned>(path: PathBuf) -> T {
    serde_json::from_str(&fs::read_to_string(path).expect("fixture file")).expect("fixture JSON")
}
fn registry() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../registry")
}

fn ordered(mut set: Vec<ArtifactEnvelope>) -> Vec<ArtifactEnvelope> {
    set.sort_by(|a, b| a.artifact_id.cmp(&b.artifact_id));
    set
}

fn artifacts() -> Vec<ArtifactEnvelope> {
    const EXCLUDED: [&str; 9] = [
        "commerce.SalesOrder.entity",
        "core.Order.interface",
        "core.Entitlement.entity",
        "identity.BusinessUnit.entity",
        "identity.Directory.interface",
        "location.Region.entity",
        "location.Space.entity",
        "party.Brand.entity",
        "party.Organization.entity",
    ];
    ordered(
        [
            "core",
            "packs/rea",
            "packs/canon",
            "packs/erpnext",
            "packs/shopify",
            "packs/odoo",
            "packs/sources",
        ]
        .into_iter()
        .flat_map(|dir| fs::read_dir(registry().join(dir).join("artifacts")).expect("artifacts"))
        .map(|entry| read::<ArtifactEnvelope>(entry.expect("entry").path()))
        .filter(|artifact| !EXCLUDED.contains(&artifact.artifact_id.as_str()))
        .collect(),
    )
}

fn model(artifacts: &[ArtifactEnvelope]) -> Model {
    let pack = norn_testkit::pack_mbt::AdmittedPack::from_envelopes("mapping fixture", artifacts)
        .expect("pack definitions");
    Model::from_definitions_with_interfaces(
        &pack.object_types,
        &pack.property_types,
        &pack.interfaces,
    )
    .expect("model")
    .with_governing_laws(&pack.law_envelopes)
    .expect("governing laws")
}

fn install(artifacts: &[ArtifactEnvelope], label: &str, time: u64) -> InstalledDefinitionInput {
    install_input(
        String::from_utf8(
            norn_ir::canonical::canonical_json_of(&artifacts).expect("canonical set"),
        )
        .expect("UTF-8"),
        norn_ir::canonical::domain_hash_hex(b"norn.test.receipt\0", &label)
            .expect("receipt digest"),
        json!({}),
        time,
    )
}

fn cell(path: &Path, artifacts: &[ArtifactEnvelope], label: &str) -> Cell {
    let model = model(artifacts);
    let mut store = CellStore::open(path, model.clone(), StoreOptions::default()).expect("store");
    store.bind("scope", SCOPE).expect("bind");
    store
        .install_definitions(model, install(artifacts, label, CLOCK), None, SCOPE)
        .expect("install");
    Cell::new(store, SCOPE, |_| BTreeMap::new()).expect("cell")
}

fn three_systems(path: &Path, currency_default: bool) -> Cell {
    let mut artifacts = artifacts();
    if currency_default {
        let holding = artifacts
            .iter_mut()
            .find(|a| a.artifact_id.as_str() == "canon.Holding.entity")
            .expect("holding");
        let mut wire = serde_json::to_value(&*holding).expect("holding");
        let props = wire["payload"]["objectType"]["properties"]
            .as_array_mut()
            .expect("properties");
        props
            .iter_mut()
            .find(|p| p["id"] == "cost_currency")
            .expect("currency")["default"] = json!("USD");
        *holding = decode(wire);
    }
    let (base, candidate): (Vec<_>, Vec<_>) = artifacts
        .iter()
        .cloned()
        .partition(|a| a.artifact_id.starts_with("core.") || a.artifact_id.starts_with("std."));
    let diagnostics = norn_checker::check_artifact_set(
        &candidate,
        &norn_checker::EntityArtifactSetContext {
            registry: &BTreeSet::new(),
            base: &base,
            tenant: None,
        },
    );
    assert!(
        diagnostics
            .iter()
            .all(|d| d.severity != norn_ir::DiagnosticSeverity::Error),
        "{diagnostics:#?}"
    );
    cell(path, &artifacts, "dirty-data-wedge")
}

fn raw(
    system: &str,
    id: &str,
    (event, version, offset): (&str, &str, u64),
    row: &Value,
) -> Observed<RuntimeValue> {
    let payload = RuntimeValue::from_json(row.clone()).expect("payload");
    let digest = norn_ir::canonical::HashProfile::Norn1
        .hash_json(serde_json::to_string(&payload).expect("payload JSON"))
        .expect("digest");
    let source = format!("synthetic-{system}");
    let observed = CLOCK.saturating_add(offset);
    Observed {
        id: ObservationId(format!("delivery-{system}-{event}-{offset}")),
        provenance: norn_kernel::Provenance {
            source: source.clone(),
            source_id: id.into(),
            mapping_version: "synthetic/1".into(),
            observed_at: LogicalTime::from_millis(observed),
        },
        input: norn_ir::runtime_object! {
            "contract"=>"norn.raw_observation/v1","source"=>source,"source_id"=>id,"event_id"=>event,
            "source_version"=>version,"pipeline_version"=>"synthetic/1","kind"=>"upsert",
            "extracted_at"=>observed,"payload"=>payload,"payload_digest"=>digest,
        },
    }
}

fn mapping(mapping: &str, dataset: &str, partition: &str, recorded: &str) -> MappingInput {
    MappingInput {
        mapping: mapping.into(),
        dataset: dataset.into(),
        connector_instance: "demo".into(),
        partition: partition.into(),
        recorded_at: norn_ir::provenance::UtcTimestamp(recorded.into()),
    }
}

const DAY3: &str = "2026-11-03T00:00:00Z";
const ERP: Feed = Feed("erpnext", "Warehouse Lot Balance", "custom_norn_ref");
const SHOP: Feed = Feed("shopify", "InventoryLevel", "metafield_norn_ref");
const ODOO: Feed = Feed("odoo", "stock.quant", "x_norn_ref");
const ITEM: Feed = Feed("erpnext", "Item", "custom_norn_ref");
struct Feed(&'static str, &'static str, &'static str);

impl Feed {
    fn input(&self, partition: &str) -> MappingInput {
        mapping(
            &format!("{}.three.mapping", self.0),
            self.1,
            partition,
            DAY3,
        )
    }

    fn row(&self, key: &str, changes: Value) -> Value {
        let mut row = snapshot(self.0)["snapshot"]
            .as_array()
            .expect("snapshot")
            .iter()
            .find(|row| row["dataset"] == self.1 && row["record"][self.2] == key)
            .expect("fixture row")["record"]
            .clone();
        row.as_object_mut()
            .expect("record")
            .extend(decode::<serde_json::Map<String, Value>>(changes));
        row
    }

    fn land(&self, cell: &mut Cell, event: &str, version: &str, row: &Value) -> MappingOutcome {
        self.ingest(cell, event, version, row).2
    }

    fn ingest(
        &self,
        cell: &mut Cell,
        event: &str,
        version: &str,
        row: &Value,
    ) -> (String, bool, MappingOutcome) {
        let raw = raw(self.0, &alias(row), (event, version, commits(cell)), row);
        ingest(cell, &raw, &self.input("snapshot"))
    }
}

fn alias(row: &Value) -> String {
    row.get("name").or_else(|| row.get("id")).map_or_else(
        || "unknown".into(),
        |value| {
            value
                .as_str()
                .map_or_else(|| value.to_string(), str::to_owned)
        },
    )
}

fn snapshot(system: &str) -> Value {
    read(registry().join(format!("packs/{system}/synthetic.json")))
}
fn commits(cell: &Cell) -> u64 {
    cell.store().export_commit_count().expect("commit count")
}
fn advance(cell: &mut Cell) {
    cell.advance_to(LogicalTime::from_millis(CLOCK.saturating_add(
        commits(cell).saturating_mul(1_000).saturating_add(1_000),
    )));
}

fn ingest(
    cell: &mut Cell,
    raw: &Observed<RuntimeValue>,
    input: &MappingInput,
) -> (String, bool, MappingOutcome) {
    advance(cell);
    let (id, fresh) = cell.inject_mapping_bundle(raw, input).expect("capture");
    let outcome = cell.process_mapping_outcome(&id).expect("process");
    (id, fresh, outcome)
}

fn load(cell: &mut Cell, system: &str) {
    for row in snapshot(system)["snapshot"].as_array().expect("snapshot") {
        let dataset = row["dataset"].as_str().expect("dataset");
        let record = &row["record"];
        let raw = raw(
            system,
            &alias(record),
            ("snapshot", "0", commits(cell)),
            record,
        );
        let input = mapping(
            &format!("{system}.three.mapping"),
            dataset,
            "snapshot",
            DAY3,
        );
        let outcome = ingest(cell, &raw, &input).2;
        assert!(
            matches!(
                outcome,
                MappingOutcome::Landed | MappingOutcome::AlreadyLanded
            ),
            "{system}/{dataset}: {outcome:?}"
        );
    }
}

fn write(cell: &mut Cell, kind: &str, key: &str, version: u64, mutation: FactMutation) {
    let links = if matches!(mutation, FactMutation::Delete) {
        let reader = cell.store().read();
        reader
            .links_touching(MAIN_WORLD, kind, key)
            .expect("attached links")
            .into_iter()
            .map(|row| {
                let version = reader
                    .link_version(
                        MAIN_WORLD,
                        &row.source_type,
                        &row.link,
                        &row.source,
                        &row.target_type,
                        &row.target,
                    )
                    .expect("link version");
                let key = LinkKey::new(
                    FactKey::new(row.source_type, row.source),
                    row.link,
                    FactKey::new(row.target_type, row.target),
                );
                LinkWrite {
                    key,
                    expected: FactVersion(version),
                    mutation: LinkMutation::Remove,
                }
            })
            .collect()
    } else {
        Vec::new()
    };
    cell.commit(CellCommit {
        writes: vec![FactWrite {
            key: FactKey::new(kind, key),
            expected: FactVersion(version),
            mutation,
        }],
        links,
        ..CellCommit::empty()
    })
    .expect("fact write");
}

fn disagreement(cell: &Cell, key: &str, property: &str) -> Vec<SourceDisagreement> {
    cell.store()
        .read()
        .source_disagreements(MAIN_WORLD, HOLDING, key, None)
        .expect("disagreements")
        .into_iter()
        .filter(|d| {
            matches!(&d.finding.outcome, DataQualityOutcome::SourceDisagreement { property: p, .. }
            if p.as_str() == property)
        })
        .collect()
}

fn check_disagreement(cell: &Cell, key: &str, property: &str, expected: [(&str, Option<&str>); 2]) {
    let found = disagreement(cell, key, property);
    assert_eq!(found.len(), 1, "{key}/{property}: {found:#?}");
    let DataQualityOutcome::SourceDisagreement { earlier, later, .. } = &found[0].finding.outcome
    else {
        panic!("source disagreement")
    };
    for ((system, value), report) in expected.into_iter().zip([earlier, later]) {
        assert_eq!(report.system, system);
        if value.is_some() {
            assert_eq!(report.value.as_deref(), value);
        }
    }
}

fn quarantine(outcome: MappingOutcome, code: &str, field: Option<&str>) {
    let MappingOutcome::Quarantined(reasons) = outcome else {
        panic!("expected quarantine, got {outcome:?}")
    };
    assert_eq!(reasons[0].code, code, "{reasons:?}");
    if field.is_some() {
        assert_eq!(reasons[0].field.as_deref(), field);
    }
}

#[test]
fn dirty_values_and_mapping_gaps_have_precise_provenance() {
    let dir = tempfile::tempdir().expect("directory");
    let mut cell = three_systems(&dir.path().join("gaps.sqlite"), false);
    for system in ["erpnext", "shopify"] {
        load(&mut cell, system);
    }
    let row = || ERP.row(NORTH, json!({}));
    let stored = cell
        .store()
        .read()
        .object(MAIN_WORLD, HOLDING, NORTH)
        .expect("read")
        .expect("holding");
    assert_eq!(
        stored.values.get("valuation_method"),
        Some(&RuntimeValue::Null)
    );
    assert_eq!(stored.values["cost_currency"].as_str(), Some("USD"));
    let mut null = row();
    null["quantity"] = Value::Null;
    quarantine(
        ERP.land(&mut cell, "dirty-null-qty", "10", &null),
        INVALID,
        Some("quantity"),
    );
    let eur = ERP.row(
        NORTH,
        json!({"cost_currency":"EUR","modified":"2026-11-04T09:00:00Z"}),
    );
    assert_eq!(
        ERP.land(&mut cell, "erp-eur", "11", &eur),
        MappingOutcome::Landed
    );
    assert_eq!(disagreement(&cell, NORTH, "cost_currency"), Vec::new());
    let gbp = ODOO.row(
        NORTH,
        json!({"cost_currency":"GBP","write_date":"2026-11-05T09:00:00Z"}),
    );
    assert_eq!(
        ODOO.land(&mut cell, "odoo-gbp", "12", &gbp),
        MappingOutcome::Landed
    );
    check_disagreement(
        &cell,
        NORTH,
        "cost_currency",
        [
            ("synthetic-erpnext", Some("EUR")),
            ("synthetic-odoo", Some("GBP")),
        ],
    );
}

#[test]
fn mapping_gap_walkback_stops_at_tombstones() {
    let dir = tempfile::tempdir().expect("directory");
    let mut cell = three_systems(&dir.path().join("tombstone.sqlite"), true);
    load(&mut cell, "erpnext");
    write(&mut cell, HOLDING, NORTH, 1, FactMutation::Delete);
    for (key, shop_event, odoo_event) in [
        (NORTH, "recreate-shopify", "odoo-1"),
        (SOUTH, "shopify-south-gap", "odoo-south"),
    ] {
        assert_eq!(
            SHOP.land(&mut cell, shop_event, "10", &SHOP.row(key, json!({}))),
            MappingOutcome::Landed
        );
        if key == NORTH {
            let reader = cell.store().read();
            let row = reader
                .object(MAIN_WORLD, HOLDING, key)
                .expect("read")
                .expect("recreated");
            assert_eq!(row.values["cost_currency"].as_str(), Some("USD"));
            assert_eq!(
                reader
                    .source_disagreements(MAIN_WORLD, HOLDING, key, None)
                    .expect("disagreements"),
                Vec::new()
            );
        }
        assert_eq!(
            ODOO.land(
                &mut cell,
                odoo_event,
                "11",
                &ODOO.row(key, json!({"cost_currency":"EUR"}))
            ),
            MappingOutcome::Landed
        );
    }
    assert_eq!(disagreement(&cell, NORTH, "cost_currency"), Vec::new());
    check_disagreement(
        &cell,
        NORTH,
        "quantity_basis",
        [("synthetic-shopify", None), ("synthetic-odoo", None)],
    );
    check_disagreement(
        &cell,
        SOUTH,
        "cost_currency",
        [
            ("synthetic-erpnext", Some("USD")),
            ("synthetic-odoo", Some("EUR")),
        ],
    );
}

fn stock_plan() -> QuestionPlan {
    let space = norn_checker::metric::derive::derive_metric_space(
        &ScopedView::uniform(&artifacts(), &BTreeSet::new()),
        &LawRoot::Entity(HOLDING.into()),
    )
    .expect("metric space");
    let metric = space
        .candidates()
        .iter()
        .find(|c| {
            c.definition.name.ends_with(".quantity.as_of_observed_at")
                && c.definition
                    .type_params
                    .metric_aggregation_params
                    .as_ref()
                    .is_some_and(|p| p.semantic_model.0 == HOLDING)
        })
        .expect("holding metric");
    let question: QuestionIR = decode(json!({
        "irVersion":"0.1","name":"canon.stock_by_week","objectSet":HOLDING,"aggregate":[{"metric":metric.definition.name}],
        "groupBy":[{"path":{"property":"observed_at"},"grain":"week"}],
        "window":{"start":"2026-10-05T00:00:00Z","end":"2026-11-30T00:00:00Z"},
        "freshness":{"kind":"live","maxAgeMs":60000}
    }));
    space.admit(&question, 1000).expect("question plan")
}

fn context(now_ms: u64) -> QueryContext {
    QueryContext {
        world: MAIN_WORLD.into(),
        scope: SCOPE.into(),
        population_pin: "all-holdings".into(),
        authorization_epoch: 1,
        mapping_pin: "three-systems".into(),
        now_ms,
        source_cursors: BTreeMap::new(),
        watermarks: BTreeMap::new(),
    }
}

struct Stock {
    plan: QuestionPlan,
    view: IncrementalQuestion,
    context: QueryContext,
}
impl Stock {
    fn new(store: &CellStore) -> Self {
        let plan = stock_plan();
        let context = context(CLOCK.saturating_add(86_400_000));
        let view = IncrementalQuestion::rebuild(store, &plan, context.clone(), |_| Ok(true))
            .expect("build");
        Self {
            plan,
            view,
            context,
        }
    }

    fn exact(&self, store: &CellStore) -> QueryResult {
        let mut result = store
            .evaluate_question(&self.plan, self.context.clone(), |_| Ok(true))
            .expect("recompute");
        result.engine = Engine::Ivm;
        result
    }

    fn check(&mut self, cell: &Cell) -> QueryResult {
        let result = self
            .view
            .advance(cell.store(), self.context.clone(), |_| Ok(true))
            .expect("advance")
            .clone();
        assert!(!self.view.was_rebuilt());
        assert_eq!(result, self.exact(cell.store()));
        result
    }
}

#[test]
fn source_flips_and_steward_reviews_stay_incremental_across_reopen() {
    let dir = tempfile::tempdir().expect("directory");
    let path = dir.path().join("reviews.sqlite");
    let mut cell = three_systems(&path, false);
    load(&mut cell, "erpnext");
    let mut stock = Stock::new(cell.store());
    assert_eq!(stock.view.result().source_disagreements, None);
    assert_eq!(
        SHOP.land(&mut cell, "shop-flip", "1", &SHOP.row(NORTH, json!({}))),
        MappingOutcome::Landed
    );
    let disputed = SourceDisagreementCounts {
        groups: vec![SourceDisagreementCount {
            property: "quantity_basis".into(),
            subjects: 1,
        }],
        complete: true,
        bound: 500,
    };
    assert_eq!(
        stock.check(&cell).source_disagreements,
        Some(disputed.clone())
    );
    let id = disagreement(&cell, NORTH, "quantity_basis")[0]
        .finding
        .id
        .clone();
    for (status, version, expected) in [("accepted", 0, None), ("reopened", 1, Some(disputed))] {
        advance(&mut cell);
        let values = decode(
            json!({"id":id,"status":status,"reason":"steward verified availability vs on-hand","reviewed_by":"steward:nadia"}),
        );
        write(
            &mut cell,
            "source.AgreementReview",
            &id,
            version,
            FactMutation::Put { values },
        );
        assert_eq!(stock.check(&cell).source_disagreements, expected);
    }
    let model = cell.store().model().clone();
    drop(cell);
    let reopened = CellStore::open(&path, model, StoreOptions::default()).expect("reopen");
    let view =
        IncrementalQuestion::rebuild(&reopened, &stock.plan, stock.context.clone(), |_| Ok(true))
            .expect("rebuild");
    assert_eq!(view.result(), &stock.exact(&reopened));
}

#[test]
fn duplicates_conflicts_and_non_nfc_identity_do_not_publish() {
    let dir = tempfile::tempdir().expect("directory");
    let mut cell = three_systems(&dir.path().join("inbox.sqlite"), false);
    load(&mut cell, "erpnext");
    let mut stock = Stock::new(cell.store());
    let input = ERP.input("snapshot");
    let mut row = ERP.row(NORTH, json!({"modified":"2026-11-04T09:00:00Z"}));
    let alias = alias(&row);
    let original = raw(ERP.0, &alias, ("ev-redeliver", "1", 50_000), &row);
    for (fresh, expected) in [
        (true, MappingOutcome::Landed),
        (false, MappingOutcome::AlreadyLanded),
    ] {
        let (_, new, outcome) = ingest(&mut cell, &original, &input);
        assert_eq!((new, outcome), (fresh, expected));
    }
    stock.check(&cell);
    let before = commits(&cell);
    row["quantity"] = json!("999");
    let conflict = raw(ERP.0, &alias, ("ev-redeliver", "1", 51_000), &row);
    let (id, fresh, outcome) = ingest(&mut cell, &conflict, &input);
    assert!(fresh && id.starts_with("mapping-conflict:"));
    assert!(matches!(outcome, MappingOutcome::Quarantined(_)));
    assert_eq!(commits(&cell), before);
    assert!(!authoritative(&cell, HOLDING, NORTH));
    let result = stock.check(&cell);
    assert!(result.exclusions.contains_key(NORTH) && !result.complete);
    let before = findings(&cell, HOLDING, NORTH).len();
    assert!(!ingest(&mut cell, &conflict, &input).1);
    assert_eq!(findings(&cell, HOLDING, NORTH).len(), before);

    let west = "demo/holding/owner/west/gold";
    let name = "LOT-CAFE\u{0301}";
    let row = ERP.row(NORTH, json!({"name":name,"custom_norn_ref":west}));
    let (id, fresh) = cell
        .inject_mapping_bundle(&raw(ERP.0, name, ("ev-nfd", "1", 50_000), &row), &input)
        .expect("capture");
    assert!(fresh && id.starts_with("mapping-identity:"));
    assert!(matches!(
        cell.process_mapping_outcome(&id).expect("outcome"),
        MappingOutcome::Quarantined(_)
    ));
    assert!(
        cell.store()
            .read()
            .object(MAIN_WORLD, HOLDING, west)
            .expect("row")
            .is_none()
    );
}

fn weeks(result: &QueryResult, week: &str, on_hand: bool) -> Option<String> {
    result
        .rows
        .iter()
        .find(|(key, _)| key.contains(week) && (!on_hand || key.contains("on_hand")))
        .map(|(_, row)| row.totals[0].canonical())
}

#[test]
fn out_of_order_snapshots_and_late_corrections_obey_both_clocks() {
    let dir = tempfile::tempdir().expect("directory");
    let mut cell = three_systems(&dir.path().join("out-of-order.sqlite"), false);
    load(&mut cell, "erpnext");
    let mut stock = Stock::new(cell.store());
    for (event, version, time, quantity) in [
        ("ooo-new", "20", "2026-11-10T10:00:00Z", "140"),
        ("ooo-old", "10", "2026-10-20T10:00:00Z", "250"),
    ] {
        let row = ERP.row(NORTH, json!({"quantity":quantity,"modified":time}));
        assert_eq!(
            ERP.land(&mut cell, event, version, &row),
            MappingOutcome::Landed
        );
        stock.check(&cell);
    }
    let result = stock.view.result();
    let totals =
        ["2026-10-19", "2026-11-09"].map(|week| weeks(result, week, true).expect("week total"));
    expect![r#"["250", "340"]"#].assert_eq(&format!("{totals:?}"));

    let mut cell = three_systems(&dir.path().join("knowledge.sqlite"), false);
    load(&mut cell, "erpnext");
    let cutoff = |cell: &Cell| KnowledgeCutoff {
        recorded_at: cell.now(),
        frontier: cell.store().verified_head().expect("head").commits,
    };
    let answer = |cell: &Cell, cutoff: KnowledgeCutoff| {
        cell.store().evaluate_question_known_at(
            &stock.plan,
            context(cutoff.recorded_at.as_millis()),
            cutoff,
            |_| Ok(true),
        )
    };
    let k1 = cutoff(&cell);
    let initial = answer(&cell, k1).expect("first cutoff");
    let correction = ERP.row(NORTH, json!({"quantity":"185"}));
    assert_eq!(
        ERP.land(&mut cell, "late-restate", "2", &correction),
        MappingOutcome::Landed
    );
    let k2 = cutoff(&cell);
    assert_eq!(
        answer(&cell, k1).expect("old cutoff replay").result,
        initial.result
    );
    assert_eq!(
        weeks(
            &answer(&cell, k2).expect("later cutoff").result,
            "2026-10-26",
            false
        )
        .as_deref(),
        Some("385")
    );
    let mixed = KnowledgeCutoff {
        recorded_at: k1.recorded_at,
        frontier: k2.frontier,
    };
    assert!(matches!(
        answer(&cell, mixed),
        Err(CellError::TemporalLeakage)
    ));
}

fn authoritative(cell: &Cell, kind: &str, key: &str) -> bool {
    cell.store()
        .read()
        .authoritative_object(MAIN_WORLD, kind, key)
        .expect("authoritative")
        .is_some()
}

fn findings(cell: &Cell, kind: &str, key: &str) -> Vec<DataQualityFinding> {
    cell.store()
        .read()
        .observation_findings(MAIN_WORLD, kind, key)
        .expect("findings")
}

#[test]
fn mixed_pages_quarantine_only_invalid_neighbors() {
    let dir = tempfile::tempdir().expect("directory");
    let mut cell = three_systems(&dir.path().join("pages.sqlite"), false);
    load(&mut cell, "erpnext");
    let rows = [
        ("a", "A", "pg-1", 90_000),
        ("bad", "BAD", "pg-2", 91_000),
        ("b", "B", "pg-3", 92_000),
    ];
    let deliveries = rows.map(|(key, id, event, offset)| {
        let name = format!("ITEM-PAGE-{id}");
        let mut row = ITEM.row(
            "demo/item/gold",
            json!({"name":name,"custom_norn_ref":format!("demo/item/page-{key}")}),
        );
        if key == "bad" {
            row["price"] = json!("not-a-decimal");
        }
        raw(ITEM.0, &name, (event, "1", offset), &row)
    });
    let captured = cell
        .inject_mapping_page(&deliveries, &ITEM.input("page-mix"))
        .expect("capture page");
    assert_eq!(captured.pages.len(), 2);
    for (page, _) in &captured.pages {
        cell.process_mapping_page(page).expect("process page");
    }
    assert!(matches!(
        cell.process_mapping_outcome(&captured.records[1])
            .expect("outcome"),
        MappingOutcome::Quarantined(_)
    ));
    for (key, _, _, _) in rows {
        let row = cell
            .store()
            .read()
            .object(MAIN_WORLD, "canon.Item", &format!("demo/item/page-{key}"))
            .expect("read");
        assert_eq!(row.is_some(), key != "bad", "{key}");
    }
}

#[test]
fn schema_drift_and_typed_source_shapes_control_publication() {
    let dir = tempfile::tempdir().expect("directory");
    let mut cell = three_systems(&dir.path().join("shapes.sqlite"), false);
    load(&mut cell, "erpnext");
    for (event, field, value, code, published) in [
        (
            "drift-extra",
            "erp_v16_warehouse_zone",
            json!("ZONE-9"),
            None,
            true,
        ),
        ("drift-rename", "qty", json!("100"), Some(INVALID), false),
        (
            "bad-comma",
            "quantity",
            json!("1,234.50"),
            Some(INVALID),
            false,
        ),
        ("bad-sci", "quantity", json!("1e3"), Some(INVALID), false),
        (
            "bad-ccy",
            "cost_currency",
            json!("ZZZ"),
            Some(INVALID),
            false,
        ),
        (
            "bad-ts",
            "modified",
            json!("2026-13-45T99:00:00Z"),
            Some("mapping.runtime.evaluation_failed"),
            false,
        ),
        ("overscale", "stock_cost", json!("12.1234567"), None, false),
        ("exact-text", "quantity", json!("125.500"), None, true),
    ] {
        let key = format!("demo/holding/{event}");
        let mut row = ERP.row(
            NORTH,
            json!({"name":format!("LOT-{event}"),"custom_norn_ref":key}),
        );
        let renamed = event == "drift-rename";
        if renamed {
            row.as_object_mut().expect("row").remove("quantity");
        }
        row[field] = value;
        let outcome = ERP.land(&mut cell, event, "1", &row);
        if published {
            assert_eq!(outcome, MappingOutcome::Landed);
        } else if let Some(code) = code {
            quarantine(outcome, code, renamed.then_some("quantity"));
        }
        if !published {
            assert!(!authoritative(&cell, HOLDING, &key), "{event}");
        }
    }
    let corrupt = raw(
        ERP.0,
        "CORRUPT-1",
        ("bad-shape", "1", 99_000),
        &json!([1, 2, 3]),
    );
    let (id, fresh) = cell
        .inject_mapping_bundle(&corrupt, &ERP.input("snapshot"))
        .expect("capture non-object");
    assert!(fresh);
    quarantine(
        cell.process_mapping_outcome(&id).expect("outcome"),
        INVALID,
        None,
    );
}

const ACCOUNT: &str = "crm.Account";
const ENTERPRISE: &str = "billing.EnterpriseAccount";
const INTERFACE: &str = "crm.Accountable";

fn envelope(id: &str, kind: &str, payload: Value, dependencies: Value) -> ArtifactEnvelope {
    let mut wire = json!({"irVersion":"0.1","artifactId":id,"kind":kind,"namespace":id.split('.').next().expect("namespace"),
        "name":id,"version":"0.1.0","lifecycle":"active","scope":{},"provenance":{"source":"system"}});
    wire["payload"] = payload;
    wire["dependencies"] = dependencies;
    decode(wire)
}

fn account_feed(system: &str, name: &str, kind: &str) -> [ArtifactEnvelope; 2] {
    let fields = [
        ("id", "Text", "string"),
        ("name", "Text", "string"),
        ("credit_limit", "Decimal", "decimal"),
    ];
    let length = if system == "billing" { 3 } else { 2 };
    let columns = fields[..length]
        .iter()
        .enumerate()
        .map(|(ordinal, (id, native, ty))| {
            json!({
                "dataset":name,"name":id,"ordinal":ordinal,"nativeType":native,
                "typeCandidate":{"type":ty,"origin":"declared"},"required":true
            })
        })
        .collect::<Vec<_>>();
    let source = envelope(
        &format!("{system}.feed.source"),
        "source_schema",
        json!({
            "format":"norn.source-schema/1","source":{"system":format!("synthetic-{system}"),"instance":"demo","version":format!("{system}/1")},
            "observedAt":"2026-11-02T00:00:00Z","adapter":{"name":"synthetic-record-replay","version":"0.1.0"},
            "rawMetadata":{"uri":format!("synthetic://{system}"),"sha256":"aa".repeat(32)},
            "datasets":[{"id":name,"nativeName":name,"kind":"document"}],"fields":columns,"codeSets":[],
            "constraints":[{"id":"pk","kind":"primary_key","dataset":name,"fields":["id"],"origin":"declared"}]
        }),
        json!([]),
    );
    let pin = norn_checker::ArtifactRef::of(&source).expect("source pin");
    let entity = format!("{kind}.entity");
    let interface = format!("{INTERFACE}.interface");
    let dependency =
        |id: &str, kind| json!({"artifactId":id,"kind":kind,"required":true,"version":"0.1.0"});
    let properties = [
        ("id", "id"),
        ("display_name", "name"),
        ("credit_limit", "credit_limit"),
    ];
    let properties = properties[..length]
        .iter()
        .map(|(property, field)| json!({"property":property,"value":format!("input.{field}")}))
        .collect::<Vec<_>>();
    let mapping = envelope(
        &format!("{system}.feed.mapping"),
        "mapping",
        json!({
            "format":"norn.mapping/1","extensions":{"norn.mapping.generic/1.0.0":{"parity":"unqualified"}},
            "source":{"schemaId":pin.artifact_id,"version":pin.version,"sha256":pin.sha256},"interfaces":[interface],
            "maps":[{"id":if system == "billing" {"enterprise_account"} else {"account"},
                "source":{"dataset":name},"target":{"entity":entity,"interface":interface},
                "subject":"input.id","sourceRecord":format!("'{system}/demo/{name}/' + input.id"),"properties":properties}]
        }),
        json!([
            dependency(pin.artifact_id.as_str(), "source_schema"),
            dependency(&entity, "entity"),
            dependency(&interface, "entity")
        ]),
    );
    [source, mapping]
}

fn accounts(base_feed: bool, billing: bool) -> Vec<ArtifactEnvelope> {
    let mut artifacts = [
        "core.value_types.entity.json",
        "std.value_types.entity.json",
        "core.units.json",
        "core.time.json",
    ]
    .map(|name| read::<ArtifactEnvelope>(registry().join("core/artifacts").join(name)))
    .to_vec();
    let fields =
        json!([{"id":"id","type":{"kind":"text"}},{"id":"display_name","type":{"kind":"text"}}]);
    artifacts.extend([
        envelope("crm.Accountable.interface", "entity", json!({"entityVersion":"2.0","interface":{"name":INTERFACE,"properties":fields}}), json!([])),
        envelope("crm.Account.entity", "entity", json!({"entityVersion":"2.0","objectType":{"name":ACCOUNT,"implements":[INTERFACE],"properties":fields}}), json!([])),
    ]);
    let law = |id, owner, subject, expression, rationale, dependencies| {
        envelope(
            &format!("{id}.law"),
            "law",
            json!({
                "lawVersion":"0.1","id":id,"owner":owner,"subject":subject,"severity":"error","modality":{"kind":"always"},
                "scope":{"root":{"kind":"entity","id":subject},"objectTypes":[subject]},
                "response":{"kind":"predicate","expression":expression},"rationale":rationale,"provenance":{"source":"authoring_sdk"}
            }),
            dependencies,
        )
    };
    if base_feed {
        artifacts.push(law(
            "crm.account_named",
            "crm",
            ACCOUNT,
            "self.display_name != \"INVALID\"",
            "Account display names must be valid.",
            json!([]),
        ));
        artifacts.extend(account_feed("crm", "Account", ACCOUNT));
    }
    if billing {
        artifacts.push(envelope("billing.EnterpriseAccount.entity", "entity", json!({
            "entityVersion":"2.0","objectType":{"name":ENTERPRISE,"extends":ACCOUNT,"properties":[
                {"id":"credit_limit","type":{"kind":"decimal","scale":2,"additivity":{"kind":"semi_additive"}}}]}
        }), json!([])));
        artifacts.push(law("billing.credit_non_negative", "billing", ENTERPRISE, "self.credit_limit >= 0",
            "Enterprise account credit limits must be non-negative.",
            json!([{"artifactId":"billing.EnterpriseAccount.entity","kind":"entity","required":true,"version":"0.1.0"}])));
        artifacts.extend(account_feed("billing", "EnterpriseAccount", ENTERPRISE));
        artifacts.push(envelope("billing.account.upsert.action", "action", json!({
            "actionId":"billing.account.upsert","title":"Upsert enterprise account",
            "scopeRequired":["orgId","environmentId"],"idempotent":true,"ledgered":true,
            "inputSchema":{"type":"object","required":["id","display_name","credit_limit"],"additionalProperties":false,
                "properties":{"id":{"type":"string"},"display_name":{"type":"string"},"credit_limit":{"type":"string"}}},
            "outputSchema":{"type":"object","required":["id"],"properties":{"id":{"type":"string"}},"additionalProperties":false},
            "writes":[{"entityKind":ENTERPRISE,"change":"created"},{"entityKind":ENTERPRISE,"change":"modified"}],
            "effectProgram":{"kind":"upsert_input_object","entityArtifactId":"billing.EnterpriseAccount.entity",
                "entityArtifactVersion":"0.1.0","objectKind":ENTERPRISE,"objectIdField":"id","writeMode":{"kind":"upsert"}}
        }), json!([])));
    }
    ordered(artifacts)
}

struct AllowAll;
impl ActionAuthorizer for AllowAll {
    fn authorize(&self, _: &ActionAuthzRequest<'_>) -> Result<(), ActionDenial> {
        Ok(())
    }
    fn authorize_read(&self, _: &ActionReadAuthzRequest<'_>) -> Result<(), ActionDenial> {
        Ok(())
    }
    fn authorize_read_type(&self, _: &ActionReadTypeAuthzRequest<'_>) -> Result<(), ActionDenial> {
        Ok(())
    }
}

#[test]
fn subtype_observations_are_held_and_governed_writes_refuse_atomically() {
    let artifacts = accounts(false, true);
    let dir = tempfile::tempdir().expect("directory");
    let mut cell = cell(&dir.path().join("observed.sqlite"), &artifacts, "wedge7");
    let raw = raw(
        "billing",
        "ACCT-1",
        ("ev-bad", "1", 1_000),
        &json!({"id":"ACCT-1","name":"Acme Corp","credit_limit":"-100.00"}),
    );
    let input = mapping("billing.feed.mapping", "EnterpriseAccount", "default", DAY3);
    let (id, _) = cell.inject_mapping_bundle(&raw, &input).expect("capture");
    assert_eq!(
        cell.process_mapping_outcome(&id).expect("process"),
        MappingOutcome::Landed
    );
    for kind in [ENTERPRISE, ACCOUNT] {
        assert!(!authoritative(&cell, kind, "ACCT-1"));
    }
    let subtype = findings(&cell, ENTERPRISE, "ACCT-1");
    assert_eq!(subtype.len(), 1);
    assert_eq!(subtype[0].status, DataQualityFindingStatus::Open);
    assert_eq!(findings(&cell, ACCOUNT, "ACCT-1"), subtype);

    let definitions = AdmittedDefinitions::from_envelopes(&artifacts).expect("definitions");
    let mut cell = SqliteCell::<FactEvent, RuntimeObject, RuntimeObject>::open(
        &dir.path().join("governed.sqlite"),
        definitions.model().clone(),
        StoreOptions::default(),
        SCOPE,
        |_| BTreeMap::new(),
    )
    .expect("action cell");
    let before = cell.store().read().dump().expect("before");
    let action = definitions
        .action("billing.account.upsert")
        .expect("action");
    let mut request = action_request(
        &action.root,
        (&action.artifact_id, &action.version),
        ("ops:billing", SCOPE),
        "gov-bad-1",
        LogicalTime::from_millis(CLOCK.saturating_add(2_000)),
        decode(json!({"id":"ACCT-1","display_name":"Acme Corp","credit_limit":"-100.00"})),
    );
    request.turn.world = cell.store().world();
    let err = norn_kernel::commit_action(&mut cell, &definitions.catalog(), &request, &AllowAll)
        .expect_err("governing law");
    assert_eq!(err.code(), "core.laws.violated", "{err}");
    assert_eq!(cell.store().read().dump().expect("after"), before);
}

#[test]
fn ancestor_finding_survives_subtype_install_then_resolves() {
    let dir = tempfile::tempdir().expect("directory");
    let key = "ACCT-MIG";
    let mut cell = cell(
        &dir.path().join("migration.sqlite"),
        &accounts(true, false),
        "wedge7c-v1",
    );
    let input = mapping("crm.feed.mapping", "Account", "default", DAY3);
    let base = raw(
        "crm",
        key,
        ("ev-base-bad", "1", 1_000),
        &json!({"id":key,"name":"INVALID"}),
    );
    assert_eq!(ingest(&mut cell, &base, &input).2, MappingOutcome::Landed);
    let initial = findings(&cell, ACCOUNT, key);
    assert_eq!(initial.len(), 1);
    assert!(!authoritative(&cell, ACCOUNT, key));
    let v2 = accounts(true, true);
    cell.install_definitions(
        model(&v2),
        install(&v2, "wedge7c-v2", CLOCK.saturating_add(10_000)),
        Some(1),
    )
    .expect("install v2");
    write(&mut cell, ACCOUNT, key, 1, FactMutation::Delete);
    let input = mapping(
        "billing.feed.mapping",
        "EnterpriseAccount",
        "default",
        "2026-11-04T00:00:00Z",
    );
    for (name, event, version, offset, expected) in [
        (
            "INVALID",
            "ev-sub-bad",
            "1",
            11_000,
            DataQualityFindingStatus::Open,
        ),
        (
            "Acme Valid",
            "ev-sub-good",
            "2",
            12_000,
            DataQualityFindingStatus::Resolved,
        ),
    ] {
        let row = raw(
            "billing",
            key,
            (event, version, offset),
            &json!({"id":key,"name":name,"credit_limit":"500.00"}),
        );
        assert_eq!(ingest(&mut cell, &row, &input).2, MappingOutcome::Landed);
        let found = findings(&cell, ENTERPRISE, key);
        assert!(
            found
                .iter()
                .any(|f| f.id == initial[0].id && f.status == expected),
            "{found:#?}"
        );
        let record = cell
            .store()
            .read()
            .authoritative_object(MAIN_WORLD, ENTERPRISE, key)
            .expect("authoritative");
        if expected == DataQualityFindingStatus::Resolved {
            assert!(found.iter().all(|f| f.status == expected));
            assert_eq!(record.expect("recovered account").object_type, ENTERPRISE);
        } else {
            assert!(record.is_none());
        }
    }
}
