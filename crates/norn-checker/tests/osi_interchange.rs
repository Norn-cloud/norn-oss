#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    missing_docs,
    reason = "OSI/Ossie checker interchange tests"
)]

use std::collections::{BTreeMap, BTreeSet};

use norn_checker::entity_scopes::ScopedView;
use norn_checker::metric_interchange::codes;
use norn_checker::{
    EffectiveCatalog, OntologyBinding, export_osi, export_ossie_v020, generate_metric_ir,
    import_osi,
};
use norn_ir::metric::{DimensionPath, MeasureAggregate, MetricAdditivity, MetricNorn};
use norn_ir::osi::{OsiVersion, parse_osi_value};
use norn_ir::{
    ArtifactEnvelope, IrVersion01, LinkId, MetricDefinition, ObjectTypeName, PropertyId,
    PropertyTypeName,
};
use serde_json::{Value, json};

const ONTOLOGY: &str = include_str!("../../../fixtures/ir/metrics/ontology.json");
const SALES: &str = include_str!("../../../fixtures/ir/metrics/net-sales.definition.json");

fn catalog() -> EffectiveCatalog {
    let artifacts: Vec<ArtifactEnvelope> = serde_json::from_str(ONTOLOGY).expect("ontology");
    ScopedView::uniform(
        &artifacts,
        &BTreeSet::from([PropertyTypeName("iso4217.currency_code".into())]),
    )
    .into_catalog()
}

fn time_path() -> DimensionPath {
    DimensionPath {
        links: vec![LinkId("parent_sales_invoice".into())],
        property: PropertyId("posting_date".into()),
    }
}

fn policy(additivity: MetricAdditivity) -> MetricNorn {
    MetricNorn {
        ir_version: IrVersion01::V0_1,
        additivity,
        time_dimension: Some(time_path()),
        default_filters: vec![],
        currency: None,
        safe_aggregation: None,
        owner: "analytics".into(),
        certified: true,
        authz: None,
        freshness: None,
        derived: None,
        incremental: None,
    }
}

fn base_binding(metric_name: &str, additivity: MetricAdditivity) -> OntologyBinding {
    OntologyBinding {
        datasets: BTreeMap::from([
            (
                "line".into(),
                ObjectTypeName("erpnext.SalesInvoiceItem".into()),
            ),
            (
                "invoice".into(),
                ObjectTypeName("erpnext.SalesInvoice".into()),
            ),
        ]),
        fields: BTreeMap::from([
            (
                "line.weight".into(),
                DimensionPath {
                    links: vec![],
                    property: PropertyId("weight".into()),
                },
            ),
            (
                "line.name".into(),
                DimensionPath {
                    links: vec![],
                    property: PropertyId("name".into()),
                },
            ),
        ]),
        links: BTreeMap::from([(
            "line_to_invoice".into(),
            LinkId("parent_sales_invoice".into()),
        )]),
        policies: BTreeMap::from([(metric_name.into(), policy(additivity))]),
    }
}

fn ossie_v020_model(metric_name: &str, dialects: &Value, relationships: &Value) -> Value {
    json!({
        "version": "0.2.0",
        "name": "retail_sales",
        "datasets": [
            {
                "name": "line",
                "source": "warehouse.sales_invoice_item",
                "primary_key": ["name"],
                "fields": [
                    {
                        "name": "name",
                        "expression": { "dialects": [{ "dialect": "ANSI_SQL", "expression": "name" }] }
                    },
                    {
                        "name": "invoice_id",
                        "expression": { "dialects": [{ "dialect": "ANSI_SQL", "expression": "invoice_id" }] }
                    },
                    {
                        "name": "weight",
                        "expression": { "dialects": [{ "dialect": "ANSI_SQL", "expression": "weight" }] }
                    }
                ]
            },
            {
                "name": "invoice",
                "source": "warehouse.sales_invoice",
                "primary_key": ["name"],
                "fields": [
                    {
                        "name": "name",
                        "expression": { "dialects": [{ "dialect": "ANSI_SQL", "expression": "name" }] }
                    }
                ]
            }
        ],
        "relationships": relationships,
        "metrics": [
            {
                "name": metric_name,
                "expression": { "dialects": dialects }
            }
        ]
    })
}

#[test]
fn imports_ossie_020_with_bound_relationship_quoted_idents_and_multidialect() {
    let raw = ossie_v020_model(
        "erpnext.total_weight",
        &json!([
            { "dialect": "SNOWFLAKE", "expression": "SUM(line.weight)" },
            { "dialect": "ANSI_SQL", "expression": "SUM(\"line\".\"weight\")" }
        ]),
        &json!([
            {
                "name": "line_to_invoice",
                "from": "line",
                "to": "invoice",
                "from_columns": ["invoice_id"],
                "to_columns": ["name"]
            }
        ]),
    );
    let doc = parse_osi_value(&raw).expect("valid Ossie 0.2.0");
    assert_eq!(doc.version, OsiVersion::V020);

    let binding = base_binding("erpnext.total_weight", MetricAdditivity::Additive);
    let binding_json = serde_json::to_string(&binding).expect("binding serializes");
    let binding_rt: OntologyBinding =
        serde_json::from_str(&binding_json).expect("binding deserializes");
    assert_eq!(binding_rt, binding);

    let imported = import_osi(&doc, &binding_rt, &catalog()).expect("bound import succeeds");
    assert_eq!(imported.semantic_model.len(), 1);
    assert_eq!(imported.semantic_model[0].name, "retail_sales");
    assert_eq!(imported.semantic_model[0].metrics.len(), 1);
    assert_eq!(
        imported.semantic_model[0].metrics[0].name,
        "erpnext.total_weight"
    );
    assert!(
        imported.semantic_model[0]
            .datasets
            .iter()
            .all(|d| d.source.starts_with("norn://"))
    );
}

#[test]
fn imports_count_distinct_and_refuses_opaque_sql() {
    let valid_raw = ossie_v020_model(
        "erpnext.unique_lines",
        &json!([{ "dialect": "ANSI_SQL", "expression": "COUNT(DISTINCT \"line\".\"name\")" }]),
        &json!([]),
    );
    let doc = parse_osi_value(&valid_raw).expect("valid Ossie 0.2.0");
    let binding = base_binding("erpnext.unique_lines", MetricAdditivity::NonAdditive);
    let imported = import_osi(&doc, &binding, &catalog()).expect("count distinct imports");
    let dbt_json = &imported.semantic_model[0].metrics[0].custom_extensions[0].data;
    let flow: norn_ir::metric::MetricFlowMetric =
        serde_json::from_str(dbt_json).expect("dbt payload");
    assert_eq!(
        flow.type_params.metric_aggregation_params.expect("agg").agg,
        MeasureAggregate::CountDistinct
    );

    for opaque in [
        "SUM(\"line\".\"weight\") FILTER (WHERE \"line\".\"name\" IS NOT NULL)",
        "SUM(DISTINCT \"line\".\"weight\")",
        "SUM(\"line\".\"weight\" + 1)",
        "COUNT(*)",
    ] {
        let bad_raw = ossie_v020_model(
            "erpnext.bad_metric",
            &json!([{ "dialect": "ANSI_SQL", "expression": opaque }]),
            &json!([]),
        );
        let bad_doc = parse_osi_value(&bad_raw).expect("parses structurally");
        let bad_binding = base_binding("erpnext.bad_metric", MetricAdditivity::Additive);
        let err = import_osi(&bad_doc, &bad_binding, &catalog())
            .expect_err("opaque SQL must fail closed");
        assert_eq!(err[0].code, codes::IMPORT_GAP, "{opaque}");
        assert_eq!(
            err[0].span.as_ref().map(|s| s.pointer.as_str()),
            Some("/semantic_model/0/metrics/0/expression/dialects/0/expression"),
            "{opaque}"
        );
    }

    // Duplicate ANSI_SQL dialects refuse as ambiguous.
    let dup_raw = ossie_v020_model(
        "erpnext.dup_ansi",
        &json!([
            { "dialect": "ANSI_SQL", "expression": "SUM(line.weight)" },
            { "dialect": "ANSI_SQL", "expression": "SUM(\"line\".\"weight\")" }
        ]),
        &json!([]),
    );
    let dup_doc = parse_osi_value(&dup_raw).expect("parses");
    let dup_binding = base_binding("erpnext.dup_ansi", MetricAdditivity::Additive);
    let err = import_osi(&dup_doc, &dup_binding, &catalog()).expect_err("duplicate ANSI_SQL");
    assert_eq!(err[0].code, codes::IMPORT_GAP);
    assert_eq!(
        err[0].span.as_ref().map(|s| s.pointer.as_str()),
        Some("/semantic_model/0/metrics/0/expression/dialects")
    );
}

#[test]
fn refuses_unbound_and_conflicting_relationships_with_exact_pointers() {
    let rels = json!([
        {
            "name": "line_to_invoice",
            "from": "line",
            "to": "invoice",
            "from_columns": ["invoice_id"],
            "to_columns": ["name"]
        }
    ]);
    let raw = ossie_v020_model(
        "erpnext.total_weight",
        &json!([{ "dialect": "ANSI_SQL", "expression": "SUM(line.weight)" }]),
        &rels,
    );
    let doc = parse_osi_value(&raw).expect("parses");

    // 1. Unbound relationship -> gap at /semantic_model/0/relationships/0/name
    let mut unbound = base_binding("erpnext.total_weight", MetricAdditivity::Additive);
    unbound.links.clear();
    let err = import_osi(&doc, &unbound, &catalog()).expect_err("unbound rel must fail");
    assert_eq!(err[0].code, codes::IMPORT_GAP);
    assert_eq!(
        err[0].span.as_ref().map(|s| s.pointer.as_str()),
        Some("/semantic_model/0/relationships/0/name")
    );

    // 2. Conflicting cardinality (to: many via invoice.items -> line) -> gap at /semantic_model/0/relationships/0
    let bad_card_raw = ossie_v020_model(
        "erpnext.total_weight",
        &json!([{ "dialect": "ANSI_SQL", "expression": "SUM(line.weight)" }]),
        &json!([
            {
                "name": "invoice_items",
                "from": "invoice",
                "to": "line",
                "from_columns": ["name"],
                "to_columns": ["name"]
            }
        ]),
    );
    let bad_card_doc = parse_osi_value(&bad_card_raw).expect("parses");
    let mut bad_card_binding = base_binding("erpnext.total_weight", MetricAdditivity::Additive);
    bad_card_binding
        .links
        .insert("invoice_items".into(), LinkId("items".into()));
    let err = import_osi(&bad_card_doc, &bad_card_binding, &catalog())
        .expect_err("to-many link must fail");
    assert_eq!(err[0].code, codes::IMPORT_GAP);
    assert_eq!(
        err[0].span.as_ref().map(|s| s.pointer.as_str()),
        Some("/semantic_model/0/relationships/0")
    );

    // 3. Target join column not matching target primary_key -> gap at /semantic_model/0/relationships/0/to_columns
    let bad_key_raw = ossie_v020_model(
        "erpnext.total_weight",
        &json!([{ "dialect": "ANSI_SQL", "expression": "SUM(line.weight)" }]),
        &json!([
            {
                "name": "line_to_invoice",
                "from": "line",
                "to": "invoice",
                "from_columns": ["invoice_id"],
                "to_columns": ["non_key_col"]
            }
        ]),
    );
    let bad_key_doc = parse_osi_value(&bad_key_raw).expect("parses");
    let binding = base_binding("erpnext.total_weight", MetricAdditivity::Additive);
    let err = import_osi(&bad_key_doc, &binding, &catalog())
        .expect_err("non-unique target column must fail");
    assert_eq!(err[0].code, codes::IMPORT_GAP);
    assert_eq!(
        err[0].span.as_ref().map(|s| s.pointer.as_str()),
        Some("/semantic_model/0/relationships/0/to_columns")
    );
}

#[test]
fn exports_ossie_020_stripping_x_norn_and_roundtrips_native_model() {
    let def: MetricDefinition = serde_json::from_str(SALES).expect("sales metric");
    let cat = catalog();
    let ir = generate_metric_ir("sales_model", std::slice::from_ref(&def), &cat)
        .expect("generate metric ir");

    let osi_011 = export_osi(&ir).expect("export OSI 0.1.1");
    assert_eq!(osi_011["version"], "0.1.1");
    assert!(!osi_011.to_string().contains("x-norn"));

    let ossie_020 = export_ossie_v020(&ir).expect("export Ossie 0.2.0");
    assert_eq!(ossie_020["version"], "0.2.0");
    assert_eq!(ossie_020["name"], "sales_model");
    assert!(ossie_020.get("semantic_model").is_none());
    assert!(!ossie_020.to_string().contains("x-norn"));

    let parsed = parse_osi_value(&ossie_020).expect("reparse exported Ossie 0.2.0");
    let mut binding = OntologyBinding::default();
    binding.policies.insert(def.name.clone(), def.norn);
    let reimported = import_osi(&parsed, &binding, &cat).expect("reimport native Ossie 0.2.0");
    assert_eq!(reimported, ir);
}
