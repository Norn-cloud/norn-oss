use norn_ir::metric::DimensionPath;
use norn_ir::v2::ty::{CoreType, DecimalTy};
use norn_ir::v2::view::{ViewIrV2, average_type};
use norn_ir::{
    DecimalLiteral, LinkId, MarkingId, ObjectTypeName, PropertyAdditivity, PropertyId,
    PropertyTypeName,
};
use serde_json::{Value, json};

use super::super::{EXTENSION_KEY, Options, Outcome, Output, Payload, compile_source, envelopes};
use super::base_objects_from_envelopes;
use crate::EnvelopeOptions;

fn catalog_envelope() -> Value {
    json!({
        "kind": "entity",
        "payload": {
            "entityVersion": "2.0",
            "propertyTypes": [
                {
                    "name": "billing.currency",
                    "type": {
                        "kind": "enum",
                        "values": [{"value": "USD"}, {"value": "EUR"}]
                    }
                },
                {
                    "name": "billing.money",
                    "type": {
                        "kind": "decimal",
                        "scale": 2,
                        "additivity": {"kind": "non_additive"},
                        "currencySource": {"links": [], "property": "currency"}
                    },
                    "constraints": {"min": "0.00", "max": "10000.00"},
                    "markings": ["billing.price"]
                },
                {
                    "name": "billing.unit_price",
                    "type": {"kind": "ref", "name": "billing.money"}
                }
            ]
        }
    })
}

fn plain_base_line() -> Value {
    json!({
        "kind": "entity",
        "payload": {
            "entityVersion": "2.0",
            "objectType": {
                "name": "billing.BaseLine",
                "properties": [
                    {"id": "currency", "type": {"kind": "ref", "name": "billing.currency"}},
                    {"id": "price", "type": {"kind": "ref", "name": "billing.unit_price"}}
                ]
            }
        }
    })
}

fn v2_base_line() -> Value {
    json!({
        "kind": "entity",
        "payload": {
            "entityVersion": "2.0",
            "objectType": {
                "name": "billing.V2Line",
                "properties": [
                    {"id": "currency", "type": {"kind": "ref", "name": "billing.currency"}},
                    {"id": "price", "type": {"kind": "ref", "name": "billing.unit_price"}}
                ]
            },
            "extensions": {
                (EXTENSION_KEY): {
                    "object": {
                        "name": "billing.V2Line",
                        "properties": {
                            "currency": {"type": {"kind": "currency"}},
                            "price": {
                                "named": "billing.unit_price",
                                "markings": ["billing.price"],
                                "type": {
                                    "kind": "decimal",
                                    "scale": 2,
                                    "lo": "0.00",
                                    "hi": "5000.00"
                                }
                            }
                        }
                    }
                }
            }
        }
    })
}

fn v2_child_line() -> Value {
    json!({
        "kind": "entity",
        "payload": {
            "entityVersion": "2.0",
            "objectType": {
                "name": "billing.V2Child",
                "extends": "billing.V2Line",
                "properties": []
            },
            "extensions": {
                (EXTENSION_KEY): {
                    "object": {
                        "name": "billing.V2Child",
                        "extends": "billing.V2Line",
                        "properties": {
                            "currency": {"type": {"kind": "currency"}},
                            "price": {
                                "named": "billing.unit_price",
                                "markings": ["billing.price"],
                                "type": {
                                    "kind": "decimal",
                                    "scale": 2,
                                    "lo": "0.00",
                                    "hi": "2500.00"
                                }
                            }
                        }
                    }
                }
            }
        }
    })
}

fn quote_source(base_name: &str) -> String {
    format!(
        r#"import {{ Agg, Norn, T }} from "@norn/authoring/v2"

export const sales = Norn.domain({{
  namespace: "sales",
  version: "1.0.0",
  scope: ["org", "environment"],
  access: "sales.read",
  timezone: "UTC",
}})

export const read = Norn.access(sales, {{ id: "read", roles: ["analyst"] }})

export const QuoteLine = Norn.object(sales, {{
  name: "QuoteLine",
  extends: "{base_name}",
  properties: {{
    sku: T.text({{ maxBytes: 32 }}),
  }},
}})

export const lineDisplay = Norn.view(sales, {{
  id: "line_display",
  title: "Quote lines",
  titleProperty: "sku",
  summaryColumns: ["sku", "price", "currency"],
  fields: {{
    price: {{ label: "Unit price" }},
  }},
  from: QuoteLine,
  select: {{
    sku: (row) => row.sku,
    price: (row) => row.price,
    currency: (row) => row.currency,
  }},
}})

export const avgByCurrency = Norn.view(sales, {{
  id: "avg_by_currency",
  from: QuoteLine,
  groupBy: ["currency"],
  select: {{
    currency: (row) => row.currency,
    avg_price: Agg.avg("price"),
  }},
}})
"#
    )
}

fn find_view<'a>(output: &'a Output, view_id: &str) -> Result<&'a ViewIrV2, String> {
    output
        .definitions
        .iter()
        .find_map(|def| match &def.payload {
            Payload::View(view) if view.view_id == view_id => Some(view.as_ref()),
            _ => None,
        })
        .ok_or_else(|| format!("missing view {view_id}"))
}

fn bad_pair(prop_type: &Value, v2_prop: &Value) -> [Value; 2] {
    [
        json!({
            "kind": "entity",
            "payload": {
                "entityVersion": "2.0",
                "objectType": {
                    "name": "billing.PlainBad",
                    "properties": [{"id": "price", "type": prop_type}]
                }
            }
        }),
        json!({
            "kind": "entity",
            "payload": {
                "entityVersion": "2.0",
                "objectType": {
                    "name": "billing.V2Bad",
                    "properties": [{"id": "price", "type": prop_type}]
                },
                "extensions": {
                    (EXTENSION_KEY): {
                        "object": {
                            "name": "billing.V2Bad",
                            "properties": {"price": v2_prop}
                        }
                    }
                }
            }
        }),
    ]
}

fn assert_compiled_views(
    parent: &str,
    opts: &Options,
    expected_currency: &DimensionPath,
) -> Result<(), String> {
    let source = quote_source(parent);
    let Outcome::Ok(output) =
        compile_source("/sales.ts", &source, opts).map_err(|err| err.to_string())?
    else {
        return Err(format!("expected {parent} consumer to compile"));
    };
    let display = find_view(&output, "sales.line_display")?;
    let price_col = display
        .select
        .iter()
        .find(|col| col.name == "price")
        .ok_or_else(|| "missing price column".to_owned())?;
    assert_eq!(price_col.currency_source.as_ref(), Some(expected_currency));
    let sku_col = display
        .select
        .iter()
        .find(|col| col.name == "sku")
        .ok_or_else(|| "missing sku column".to_owned())?;
    assert_eq!(sku_col.currency_source, None);

    let avg = find_view(&output, "sales.avg_by_currency")?;
    let avg_col = avg
        .select
        .iter()
        .find(|col| col.name == "avg_price")
        .ok_or_else(|| "missing avg_price column".to_owned())?;
    assert_eq!(avg_col.currency_source.as_ref(), Some(expected_currency));
    assert_eq!(Some(&avg_col.ty), average_type(2, None).as_ref());

    let docs = envelopes(&output, &EnvelopeOptions::default())?;
    let quote_doc = docs
        .iter()
        .find(|doc| doc.get("artifactId").and_then(Value::as_str) == Some("sales.QuoteLine.entity"))
        .ok_or_else(|| "missing QuoteLine envelope".to_owned())?;
    assert_eq!(
        quote_doc.pointer("/payload/extensions/norn.v2~11.0.0/object/properties/price/named"),
        Some(&json!("billing.unit_price"))
    );
    let views = quote_doc
        .pointer("/payload/extensions/norn.v2~11.0.0/views")
        .and_then(Value::as_array)
        .ok_or_else(|| "missing emitted views".to_owned())?;
    let emitted_avg: ViewIrV2 = views
        .iter()
        .find(|view| view.get("viewId").and_then(Value::as_str) == Some("sales.avg_by_currency"))
        .cloned()
        .ok_or_else(|| "missing emitted avg view".to_owned())
        .and_then(|value| serde_json::from_value(value).map_err(|err| err.to_string()))?;
    let emitted_avg_col = emitted_avg
        .select
        .iter()
        .find(|col| col.name == "avg_price")
        .ok_or_else(|| "missing emitted avg_price".to_owned())?;
    assert_eq!(
        emitted_avg_col.currency_source.as_ref(),
        Some(expected_currency)
    );
    Ok(())
}

#[test]
fn inherited_named_decimal_currency_source_survives_entity_and_v2_paths_into_views()
-> Result<(), String> {
    let base_docs = [
        catalog_envelope(),
        plain_base_line(),
        v2_base_line(),
        v2_child_line(),
    ];
    let base_objects = base_objects_from_envelopes(&base_docs);
    let expected_currency = DimensionPath {
        links: Vec::new(),
        property: PropertyId("currency".to_owned()),
    };

    for (object_name, expected_hi) in [
        ("billing.BaseLine", "10000.00"),
        ("billing.V2Line", "5000.00"),
        ("billing.V2Child", "2500.00"),
    ] {
        let price = base_objects
            .get(&ObjectTypeName(object_name.to_owned()))
            .and_then(|object| object.properties.get("price"))
            .ok_or_else(|| format!("missing price on {object_name}"))?;
        assert_eq!(
            price.contract.named,
            Some(PropertyTypeName("billing.unit_price".to_owned()))
        );
        assert_eq!(
            price.contract.currency_source.as_ref(),
            Some(&expected_currency)
        );
        assert_eq!(
            price.contract.additivity,
            PropertyAdditivity::NonAdditive {}
        );
        assert_eq!(price.markings, vec![MarkingId("billing.price".to_owned())]);
        assert_eq!(
            price.ty,
            CoreType::Decimal(Box::new(DecimalTy {
                scale: 2,
                lo: DecimalLiteral("0.00".to_owned()),
                hi: DecimalLiteral(expected_hi.to_owned()),
                rounding: None,
            }))
        );
    }

    let opts = Options {
        base_objects,
        ..Options::default()
    };
    for parent in ["billing.BaseLine", "billing.V2Line", "billing.V2Child"] {
        assert_compiled_views(parent, &opts, &expected_currency)?;
    }
    Ok(())
}

#[test]
fn rejects_subtype_redeclaration_that_drops_named_currency_source() -> Result<(), String> {
    let opts = Options {
        base_objects: base_objects_from_envelopes(&[catalog_envelope(), plain_base_line()]),
        ..Options::default()
    };
    let drop_currency = r#"import { Norn, T, marking } from "@norn/authoring/v2"
export const sales = Norn.domain({
  namespace: "sales",
  version: "1.0.0",
  scope: ["org", "environment"],
  access: "sales.read",
  timezone: "UTC",
})
export const read = Norn.access(sales, { id: "read", roles: ["analyst"] })
export const QuoteLine = Norn.object(sales, {
  name: "QuoteLine",
  extends: "billing.BaseLine",
  properties: {
    price: marking("billing.price", T.named("billing.unit_price", T.decimal({
      scale: 2,
      lo: "0.00",
      hi: "10000.00",
      additivity: { kind: "non_additive" },
    }))),
  },
})"#;
    let Outcome::Err { diagnostics } =
        compile_source("/drop.ts", drop_currency, &opts).map_err(|err| err.to_string())?
    else {
        return Err("expected redeclaration dropping currencySource to fail".to_owned());
    };
    assert!(
        diagnostics
            .iter()
            .any(|diag| diag.code == "NORN-V2-EXTENDS")
    );
    Ok(())
}

fn v2_amount_object(name: &str, extends: Option<&str>, obj_props: &Value, hi: &str) -> Value {
    let mut object_type = json!({ "name": name, "properties": obj_props });
    let mut v2_object = json!({
        "name": name,
        "properties": {
            "amount": {
                "named": "billing.open_money",
                "type": {"kind": "decimal", "scale": 2, "lo": "0.00", "hi": hi}
            }
        }
    });
    if let Some(parent) = extends {
        if let Some(map) = object_type.as_object_mut() {
            map.insert("extends".to_owned(), json!(parent));
        }
        if let Some(map) = v2_object.as_object_mut() {
            map.insert("extends".to_owned(), json!(parent));
        }
    }
    json!({
        "kind": "entity",
        "payload": {
            "entityVersion": "2.0",
            "objectType": object_type,
            "extensions": {(EXTENSION_KEY): {"object": v2_object}}
        }
    })
}

#[test]
fn ref_additivity_refinement_and_standalone_v2_named_property_preserve_contract()
-> Result<(), String> {
    let linked_currency = DimensionPath {
        links: vec![LinkId("invoice".to_owned())],
        property: PropertyId("currency".to_owned()),
    };
    let catalog = json!({
        "kind": "entity",
        "payload": {
            "entityVersion": "2.0",
            "propertyTypes": [{
                "name": "billing.open_money",
                "type": {
                    "kind": "decimal",
                    "scale": 2,
                    "currencySource": {"links": ["invoice"], "property": "currency"}
                },
                "constraints": {"min": "0.00", "max": "5000.00"}
            }]
        }
    });
    let refined_ref = json!({
        "kind": "ref",
        "name": "billing.open_money",
        "additivity": {"kind": "additive"}
    });
    let plain = json!({
        "kind": "entity",
        "payload": {
            "entityVersion": "2.0",
            "objectType": {
                "name": "billing.PlainRefined",
                "properties": [{"id": "amount", "type": &refined_ref}]
            }
        }
    });
    let v2_refined = v2_amount_object(
        "billing.V2Refined",
        None,
        &json!([{"id": "amount", "type": &refined_ref}]),
        "5000.00",
    );
    let standalone_v2_child = v2_amount_object(
        "billing.StandaloneChild",
        Some("billing.ExternalParent"),
        &json!([]),
        "1000.00",
    );
    let base = base_objects_from_envelopes(&[catalog, plain, v2_refined, standalone_v2_child]);
    for (name, expected_additivity) in [
        ("billing.PlainRefined", PropertyAdditivity::Additive {}),
        ("billing.V2Refined", PropertyAdditivity::Additive {}),
        ("billing.StandaloneChild", PropertyAdditivity::Undeclared {}),
    ] {
        let amount = base
            .get(&ObjectTypeName(name.to_owned()))
            .and_then(|object| object.properties.get("amount"))
            .ok_or_else(|| format!("missing amount on {name}"))?;
        assert_eq!(
            amount.contract.named,
            Some(PropertyTypeName("billing.open_money".to_owned()))
        );
        assert_eq!(
            amount.contract.currency_source.as_ref(),
            Some(&linked_currency)
        );
        assert_eq!(amount.contract.additivity, expected_additivity);
    }
    Ok(())
}

#[test]
fn rejects_ambiguous_and_cyclic_named_property_types() -> Result<(), String> {
    let v2_decimal = json!({
        "named": "billing.money",
        "type": {"kind": "decimal", "scale": 2, "lo": "0.00", "hi": "100.00"}
    });
    let cat_a = json!({
        "kind": "entity",
        "payload": {
            "entityVersion": "2.0",
            "propertyTypes": [{
                "name": "billing.money",
                "type": {
                    "kind": "decimal",
                    "scale": 2,
                    "currencySource": {"links": [], "property": "currency_a"}
                }
            }]
        }
    });
    let cat_b = json!({
        "kind": "entity",
        "payload": {
            "entityVersion": "2.0",
            "propertyTypes": [{
                "name": "billing.money",
                "type": {
                    "kind": "decimal",
                    "scale": 2,
                    "currencySource": {"links": [], "property": "currency_b"}
                }
            }]
        }
    });
    let [plain_ambig, v2_ambig] = bad_pair(
        &json!({"kind": "ref", "name": "billing.money"}),
        &v2_decimal,
    );
    let ambig_base = base_objects_from_envelopes(&[cat_a, cat_b, plain_ambig, v2_ambig]);
    assert!(
        !ambig_base.contains_key(&ObjectTypeName("billing.PlainBad".to_owned()))
            && !ambig_base.contains_key(&ObjectTypeName("billing.V2Bad".to_owned()))
    );

    let ambig_opts = Options {
        base_objects: ambig_base,
        ..Options::default()
    };
    let Outcome::Err { diagnostics } =
        compile_source("/ambig.ts", &quote_source("billing.PlainBad"), &ambig_opts)
            .map_err(|err| err.to_string())?
    else {
        return Err("expected ambiguous base extension to fail".to_owned());
    };
    assert!(
        diagnostics
            .iter()
            .any(|diag| diag.code == "NORN-V2-EXTENDS")
    );

    let cyclic_catalog = json!({
        "kind": "entity",
        "payload": {
            "entityVersion": "2.0",
            "propertyTypes": [
                {"name": "billing.a", "type": {"kind": "ref", "name": "billing.b"}},
                {"name": "billing.b", "type": {"kind": "ref", "name": "billing.a"}},
                {"name": "billing.self", "type": {"kind": "ref", "name": "billing.self"}}
            ]
        }
    });
    for name in ["billing.a", "billing.self"] {
        let [plain_cyc, v2_cyc] = bad_pair(
            &json!({"kind": "ref", "name": name}),
            &json!({
                "named": name,
                "type": {"kind": "decimal", "scale": 2, "lo": "0.00", "hi": "100.00"}
            }),
        );
        let cyc_base = base_objects_from_envelopes(&[cyclic_catalog.clone(), plain_cyc, v2_cyc]);
        assert!(
            !cyc_base.contains_key(&ObjectTypeName("billing.PlainBad".to_owned()))
                && !cyc_base.contains_key(&ObjectTypeName("billing.V2Bad".to_owned()))
        );
    }
    Ok(())
}

#[test]
fn rejects_invalid_named_currency_restrictions_and_v2_mismatches() {
    let v2_decimal = json!({
        "named": "billing.money",
        "type": {"kind": "decimal", "scale": 2, "lo": "0.00", "hi": "100.00"}
    });
    let invalid_cases = [
        (
            catalog_envelope(),
            json!({
                "kind": "ref",
                "name": "billing.money",
                "currencySource": {"links": [], "property": "currency"}
            }),
            v2_decimal.clone(),
        ),
        (
            json!({
                "kind": "entity",
                "payload": {
                    "entityVersion": "2.0",
                    "propertyTypes": [{
                        "name": "billing.money",
                        "type": {
                            "kind": "decimal",
                            "scale": 2,
                            "unit": {"system": "ucum", "code": "kg"},
                            "currencySource": {"links": [], "property": "currency"}
                        }
                    }]
                }
            }),
            json!({"kind": "ref", "name": "billing.money"}),
            v2_decimal.clone(),
        ),
        (
            catalog_envelope(),
            json!({"kind": "ref", "name": "billing.money", "unitSource": ["uom"]}),
            v2_decimal.clone(),
        ),
        (
            catalog_envelope(),
            json!({
                "kind": "ref",
                "name": "billing.money",
                "additivity": {"kind": "additive"}
            }),
            v2_decimal,
        ),
        (
            json!({
                "kind": "entity",
                "payload": {
                    "entityVersion": "2.0",
                    "propertyTypes": [{"name": "billing.code", "type": {"kind": "text"}}]
                }
            }),
            json!({
                "kind": "ref",
                "name": "billing.code",
                "additivity": {"kind": "additive"}
            }),
            json!({"named": "billing.code", "type": {"kind": "text", "maxBytes": 16}}),
        ),
    ];
    for (cat, prop_type, v2_prop) in invalid_cases {
        let [plain_bad, v2_bad] = bad_pair(&prop_type, &v2_prop);
        let base = base_objects_from_envelopes(&[cat, plain_bad, v2_bad]);
        assert!(
            !base.contains_key(&ObjectTypeName("billing.PlainBad".to_owned()))
                && !base.contains_key(&ObjectTypeName("billing.V2Bad".to_owned()))
        );
    }
}

#[test]
fn rejects_v2_named_and_quantity_mismatches() {
    let v2_mismatched_named = json!({
        "kind": "entity",
        "payload": {
            "entityVersion": "2.0",
            "objectType": {
                "name": "billing.V2Mismatch",
                "properties": [{"id": "price", "type": {"kind": "ref", "name": "billing.money"}}]
            },
            "extensions": {
                (EXTENSION_KEY): {
                    "object": {
                        "name": "billing.V2Mismatch",
                        "properties": {
                            "price": {
                                "named": "billing.unit_price",
                                "type": {"kind": "decimal", "scale": 2, "lo": "0.00", "hi": "100.00"}
                            }
                        }
                    }
                }
            }
        }
    });
    let v2_mismatched_quantity = json!({
        "kind": "entity",
        "payload": {
            "entityVersion": "2.0",
            "objectType": {
                "name": "billing.V2Quantity",
                "properties": [{"id": "price", "type": {"kind": "ref", "name": "billing.money"}}]
            },
            "extensions": {
                (EXTENSION_KEY): {
                    "object": {
                        "name": "billing.V2Quantity",
                        "properties": {
                            "price": {
                                "named": "billing.money",
                                "type": {
                                    "kind": "quantity",
                                    "unit": {"system": "ucum", "code": "kg"},
                                    "amount": {"scale": 2, "lo": "0.00", "hi": "100.00"}
                                }
                            }
                        }
                    }
                }
            }
        }
    });
    let mismatch_base = base_objects_from_envelopes(&[
        catalog_envelope(),
        v2_mismatched_named,
        v2_mismatched_quantity,
    ]);
    assert!(
        !mismatch_base.contains_key(&ObjectTypeName("billing.V2Mismatch".to_owned()))
            && !mismatch_base.contains_key(&ObjectTypeName("billing.V2Quantity".to_owned()))
    );
}
