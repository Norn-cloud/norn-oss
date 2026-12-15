#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    missing_docs,
    reason = "OSI/Ossie unit test suite"
)]

use norn_ir::osi::{
    Dialect, OsiVersion, parse_osi_json, parse_osi_value, parse_ossie_bundle_values, to_ossie_v020,
};
use serde_json::json;

#[test]
fn parses_osi_011_wrapped_document() {
    let raw = json!({
        "version": "0.1.1",
        "semantic_model": [
            {
                "name": "retail",
                "datasets": [
                    {
                        "name": "orders",
                        "source": "retail.main.orders",
                        "primary_key": ["id"],
                        "fields": [
                            {
                                "name": "id",
                                "expression": {
                                    "dialects": [{ "dialect": "ANSI_SQL", "expression": "id" }]
                                }
                            },
                            {
                                "name": "amount",
                                "expression": {
                                    "dialects": [{ "dialect": "ANSI_SQL", "expression": "amount" }]
                                }
                            }
                        ]
                    }
                ],
                "metrics": [
                    {
                        "name": "total_sales",
                        "expression": {
                            "dialects": [
                                { "dialect": "ANSI_SQL", "expression": "SUM(orders.amount)" }
                            ]
                        }
                    }
                ]
            }
        ]
    });
    let ir = parse_osi_value(&raw).expect("valid OSI 0.1.1");
    assert_eq!(ir.version, OsiVersion::V011);
    assert_eq!(ir.semantic_model.len(), 1);
    assert_eq!(ir.semantic_model[0].name, "retail");
    assert_eq!(ir.semantic_model[0].datasets.len(), 1);
    assert_eq!(ir.semantic_model[0].metrics.len(), 1);
    assert_eq!(
        ir.semantic_model[0].metrics[0].expression.dialects[0].dialect,
        Dialect::AnsiSql
    );
}

#[test]
fn parses_ossie_020_flat_document_and_roundtrips() {
    let raw = json!({
        "version": "0.2.0",
        "name": "retail",
        "description": "Retail semantic model",
        "datasets": [
            {
                "name": "orders",
                "source": "retail.main.orders",
                "primary_key": ["id"],
                "fields": [
                    {
                        "name": "id",
                        "expression": {
                            "dialects": [{ "dialect": "ANSI_SQL", "expression": "id" }]
                        }
                    },
                    {
                        "name": "customer_id",
                        "expression": {
                            "dialects": [{ "dialect": "ANSI_SQL", "expression": "customer_id" }]
                        }
                    },
                    {
                        "name": "order_date",
                        "expression": {
                            "dialects": [{ "dialect": "ANSI_SQL", "expression": "order_date" }]
                        },
                        "dimension": { "is_time": true }
                    }
                ]
            },
            {
                "name": "customers",
                "source": "retail.main.customers",
                "primary_key": ["id"],
                "fields": [
                    {
                        "name": "id",
                        "expression": {
                            "dialects": [{ "dialect": "ANSI_SQL", "expression": "id" }]
                        }
                    }
                ]
            }
        ],
        "relationships": [
            {
                "name": "orders_to_customers",
                "from": "orders",
                "to": "customers",
                "from_columns": ["customer_id"],
                "to_columns": ["id"]
            }
        ],
        "metrics": [
            {
                "name": "order_count",
                "expression": {
                    "dialects": [
                        { "dialect": "SNOWFLAKE", "expression": "COUNT(orders.id)" },
                        { "dialect": "ANSI_SQL", "expression": "COUNT(\"orders\".\"id\")" }
                    ]
                }
            }
        ]
    });
    let ir = parse_osi_json(&raw.to_string()).expect("valid Ossie 0.2.0");
    assert_eq!(ir.version, OsiVersion::V020);
    assert_eq!(ir.semantic_model.len(), 1);
    assert_eq!(ir.semantic_model[0].name, "retail");
    assert_eq!(ir.semantic_model[0].datasets.len(), 2);
    assert_eq!(ir.semantic_model[0].relationships.len(), 1);

    let flat = to_ossie_v020(&ir).expect("flat export");
    assert_eq!(flat.version, OsiVersion::V020);
    assert_eq!(flat.name, "retail");
    assert_eq!(flat.datasets.len(), 2);
    assert_eq!(flat.relationships.len(), 1);

    let reencoded = serde_json::to_value(&flat).expect("serialize flat");
    let reparsed = parse_osi_value(&reencoded).expect("reparse flat");
    assert_eq!(reparsed, ir);
}

#[test]
fn rejects_ambiguous_version_mismatched_and_unknown_field_documents() {
    let ambiguous = json!({
        "version": "0.2.0",
        "name": "retail",
        "datasets": [],
        "semantic_model": []
    });
    let err = parse_osi_value(&ambiguous).expect_err("ambiguous layout must fail");
    assert!(err.message.contains("ambiguous"));

    let wrong_v_wrapped = json!({
        "version": "0.2.0",
        "semantic_model": []
    });
    let err = parse_osi_value(&wrong_v_wrapped).expect_err("0.2.0 wrapped must fail");
    assert_eq!(err.pointer, "/version");

    let wrong_v_flat = json!({
        "version": "0.1.1",
        "name": "retail",
        "datasets": []
    });
    let err = parse_osi_value(&wrong_v_flat).expect_err("0.1.1 flat must fail");
    assert_eq!(err.pointer, "/version");

    let unknown_field = json!({
        "version": "0.2.0",
        "name": "retail",
        "datasets": [],
        "unexpected_extra": true
    });
    assert!(parse_osi_value(&unknown_field).is_err());

    let blank_name = json!({
        "version": "0.2.0",
        "name": "   ",
        "datasets": []
    });
    let err = parse_osi_value(&blank_name).expect_err("blank name must fail");
    assert_eq!(err.pointer, "/name");
}

#[test]
fn validates_three_file_ossie_bundle_and_refuses_dangling_references() {
    let semantic_model = json!({
        "version": "0.2.0",
        "name": "retail",
        "datasets": [
            { "name": "order", "source": "retail.main.orders", "primary_key": ["id"], "fields": [] },
            { "name": "customer", "source": "retail.main.customers", "primary_key": ["id"], "fields": [] }
        ],
        "relationships": [
            {
                "name": "order_customer",
                "from": "order",
                "to": "customer",
                "from_columns": ["customer_id"],
                "to_columns": ["id"]
            }
        ]
    });
    let ontology = json!({
        "version": "0.2.0",
        "ontology": [
            { "concept": "Order", "description": "A customer order" },
            { "concept": "Customer", "description": "A buyer" }
        ]
    });
    let mapping = json!({
        "version": "0.2.0",
        "ontology_ref": { "iri": "./ontology.yaml" },
        "semantic_model_ref": { "iri": "./semantic_model.yaml" },
        "concept_mappings": [
            {
                "concept": "Order",
                "dataset": "order",
                "object_mappings": [{ "dataset": "order", "expression": "order.id" }],
                "link_mappings": [{ "relationship": "order_customer", "role": "customer", "target_concept": "Customer" }]
            }
        ]
    });

    let bundle = parse_ossie_bundle_values(&semantic_model, Some(&ontology), Some(&mapping))
        .expect("valid 3-file bundle");
    assert_eq!(bundle.semantic_model.semantic_model[0].name, "retail");
    assert_eq!(bundle.ontology.as_ref().map(|o| o.ontology.len()), Some(2));
    assert_eq!(
        bundle.mapping.as_ref().map(|m| m.concept_mappings.len()),
        Some(1)
    );

    // Mapping without ontology refuses.
    let err = parse_ossie_bundle_values(&semantic_model, None, Some(&mapping))
        .expect_err("mapping without ontology must fail");
    assert_eq!(err.pointer, "/mapping/ontology_ref");

    // Mapping referencing unknown dataset refuses.
    let bad_ds_mapping = json!({
        "version": "0.2.0",
        "ontology_ref": { "iri": "./ontology.yaml" },
        "semantic_model_ref": { "iri": "./semantic_model.yaml" },
        "concept_mappings": [{ "concept": "Order", "dataset": "ghost_table" }]
    });
    let err = parse_ossie_bundle_values(&semantic_model, Some(&ontology), Some(&bad_ds_mapping))
        .expect_err("unknown dataset must fail");
    assert_eq!(err.pointer, "/mapping/concept_mappings/0/dataset");

    // Mapping referencing unknown relationship refuses.
    let bad_rel_mapping = json!({
        "version": "0.2.0",
        "ontology_ref": { "iri": "./ontology.yaml" },
        "semantic_model_ref": { "iri": "./semantic_model.yaml" },
        "concept_mappings": [
            {
                "concept": "Order",
                "link_mappings": [{ "relationship": "missing_rel" }]
            }
        ]
    });
    let err = parse_ossie_bundle_values(&semantic_model, Some(&ontology), Some(&bad_rel_mapping))
        .expect_err("unknown relationship must fail");
    assert_eq!(
        err.pointer,
        "/mapping/concept_mappings/0/link_mappings/0/relationship"
    );
}
