use norn_ir::metric::DimensionPath;
use norn_ir::v2::ty::CoreType;
use norn_ir::v2::view::{AggFn, ViewColumn, ViewIrV2, ViewPath, ViewValue};
use norn_ir::{LinkId, PropertyId};

use super::super::dx::Registry;
use super::super::{
    Options, Outcome, Output, Payload, base_objects_from_envelopes, compile_module_graph,
    compile_source, envelopes,
};
use super::attach_currencies;
use crate::compiler::types::EnvelopeOptions;

const BILLING_MODULE: &str = r#"import { Agg, E, Norn, T } from "@norn/authoring/v2"

export const billing = Norn.domain({
  namespace: "billing",
  version: "1.0.0",
  scope: ["org", "environment"],
  access: "billing.read",
  timezone: "UTC",
})

export const billingRead = Norn.access(billing, { id: "read", roles: ["analyst"] })

export const Ledger = Norn.object(billing, {
  name: "Ledger",
  implements: ["core.Process"],
  properties: {
    code: T.currency(),
  },
})

export const Account = Norn.object(billing, {
  name: "Account",
  implements: ["core.Process"],
  properties: {
    currency: T.currency(),
  },
  links: {
    ledger: T.link(Ledger, "one"),
  },
})

export const Line = Norn.object(billing, {
  name: "Line",
  implements: ["core.Process"],
  properties: {
    currency: T.currency(),
    qty: T.int({ lo: 1, hi: 100 }),
    fee: T.decimal({
      scale: 2,
      lo: "0.00",
      hi: "10000.00",
      currencySource: { links: [], property: "currency" },
      additivity: { kind: "non_additive" },
    }),
    account_fee: T.decimal({
      scale: 2,
      lo: "0.00",
      hi: "10000.00",
      currencySource: { links: ["account"], property: "currency" },
      additivity: { kind: "non_additive" },
    }),
    ledger_fee: T.decimal({
      scale: 2,
      lo: "0.00",
      hi: "10000.00",
      currencySource: { links: ["account", "ledger"], property: "code" },
      additivity: { kind: "non_additive" },
    }),
  },
  links: {
    account: T.link(Account, "one"),
  },
})

export const Order = Norn.object(billing, {
  name: "Order",
  implements: ["core.Process"],
  properties: {
    currency: T.currency(),
    total: T.decimal({
      scale: 2,
      lo: "0.00",
      hi: "10000.00",
      currencySource: { links: [], property: "currency" },
      additivity: { kind: "additive" },
    }),
    account_total: T.decimal({
      scale: 2,
      lo: "0.00",
      hi: "10000.00",
      currencySource: { links: ["account"], property: "currency" },
      additivity: { kind: "non_additive" },
    }),
  },
  links: {
    account: T.link(Account, "one"),
    line: T.link(Line, "one"),
  },
})

export const Batch = Norn.object(billing, {
  name: "Batch",
  implements: ["core.Process"],
  properties: {
    tag: T.text({ maxBytes: 32 }),
  },
  links: {
    order: T.link(Order, "one"),
  },
})
"#;

const ORDERS_CROSS_MODULE: &str = r#"import { Norn, T } from "@norn/authoring/v2"

export const orders = Norn.domain({
  namespace: "orders",
  version: "1.0.0",
  scope: ["org", "environment"],
  access: "orders.read",
  timezone: "UTC",
})

export const ordersRead = Norn.access(orders, { id: "read", roles: ["analyst"] })

export const Invoice = Norn.object(orders, {
  name: "Invoice",
  implements: ["core.Process"],
  properties: {
    ref_code: T.text({ maxBytes: 32 }),
  },
  links: {
    line: T.link("billing.Line", "one"),
  },
})

export const invoicePrices = Norn.view(orders, {
  id: "invoice_prices",
  from: Invoice,
  title: "Invoice prices",
  select: {
    fee: (r) => r.line.fee,
    ledger_fee: (r) => r.line.ledger_fee,
  },
})
"#;

fn currency_path(links: &[&str], property: &str) -> DimensionPath {
    DimensionPath {
        links: links
            .iter()
            .map(|link| LinkId((*link).to_owned()))
            .collect(),
        property: PropertyId(property.to_owned()),
    }
}

fn compile_ok(file: &str, source: &str, options: &Options) -> Output {
    match compile_source(file, source, options).unwrap() {
        Outcome::Ok(output) => *output,
        Outcome::Err { diagnostics } => {
            panic!("expected {file} to compile: {diagnostics:#?}");
        }
    }
}

fn find_view<'a>(output: &'a Output, view_id: &str) -> &'a ViewIrV2 {
    output
        .definitions
        .iter()
        .find_map(|def| {
            if let Payload::View(view) = &def.payload
                && view.view_id == view_id
            {
                Some(view.as_ref())
            } else {
                None
            }
        })
        .unwrap_or_else(|| panic!("missing view {view_id}"))
}

fn column_currency<'a>(view: &'a ViewIrV2, name: &str) -> Option<&'a DimensionPath> {
    view.select
        .iter()
        .find(|col| col.name == name)
        .unwrap_or_else(|| panic!("missing column {name} in {}", view.view_id))
        .currency_source
        .as_ref()
}

fn dummy_column(name: &str, value: ViewValue) -> ViewColumn {
    ViewColumn {
        name: name.to_owned(),
        ty: CoreType::Bool,
        value,
        currency_source: Some(currency_path(&[], "currency")),
    }
}

#[test]
fn linked_monetary_projections_compose_currency_sources() {
    let source = format!(
        r#"{BILLING_MODULE}
export const orderLines = Norn.view(billing, {{
  id: "order_lines",
  from: Order,
  title: "Order lines",
  select: {{
    total: (r) => r.total,
    account_total: (r) => r.account_total,
    price: (r) => r.line.fee,
    account_price: (r) => r.line.account_fee,
    adjusted: (r) => r.line.fee + E.dec("1.00"),
    qty: (r) => r.line.qty,
    line_currency: (r) => r.line.currency,
  }},
}})

export const batchLines = Norn.view(billing, {{
  id: "batch_lines",
  from: Batch,
  title: "Batch lines",
  select: {{
    deep_price: (r) => r.order.line.ledger_fee,
    deep_local: (r) => r.order.line.fee,
  }},
}})
"#
    );
    let output = compile_ok("/billing.ts", &source, &Options::default());

    let order_lines = find_view(&output, "billing.order_lines");
    assert_eq!(
        column_currency(order_lines, "total"),
        Some(&currency_path(&[], "currency"))
    );
    assert_eq!(
        column_currency(order_lines, "account_total"),
        Some(&currency_path(&["account"], "currency"))
    );
    assert_eq!(
        column_currency(order_lines, "price"),
        Some(&currency_path(&["line"], "currency"))
    );
    assert_eq!(
        column_currency(order_lines, "account_price"),
        Some(&currency_path(&["line", "account"], "currency"))
    );
    assert_eq!(column_currency(order_lines, "adjusted"), None);
    assert_eq!(column_currency(order_lines, "qty"), None);
    assert_eq!(column_currency(order_lines, "line_currency"), None);

    let batch_lines = find_view(&output, "billing.batch_lines");
    assert_eq!(
        column_currency(batch_lines, "deep_price"),
        Some(&currency_path(
            &["order", "line", "account", "ledger"],
            "code"
        ))
    );
    assert_eq!(
        column_currency(batch_lines, "deep_local"),
        Some(&currency_path(&["order", "line"], "currency"))
    );
}

#[test]
fn root_monetary_aggregates_and_plain_views_respect_measure_sources() {
    let source = format!(
        r#"{BILLING_MODULE}
export const orderAverages = Norn.view(billing, {{
  id: "order_averages",
  from: Order,
  groupBy: ["currency"],
  select: {{
    currency: (r) => r.currency,
    avg_total: Agg.avg("total"),
    sum_total: Agg.sum("total"),
    min_total: Agg.min("total"),
    max_total: Agg.max("total"),
    avg_account_total: Agg.avg("account_total"),
    count: Agg.count(),
  }},
}})

export const plainOrderLines = Norn.view(billing, {{
  id: "plain_order_lines",
  from: Order,
  select: {{
    total: (r) => r.total,
    price: (r) => r.line.fee,
    deep: (r) => r.line.ledger_fee,
  }},
}})
"#
    );
    let output = compile_ok("/billing.ts", &source, &Options::default());

    let order_averages = find_view(&output, "billing.order_averages");
    assert_eq!(column_currency(order_averages, "currency"), None);
    assert_eq!(
        column_currency(order_averages, "avg_total"),
        Some(&currency_path(&[], "currency"))
    );
    assert_eq!(
        column_currency(order_averages, "sum_total"),
        Some(&currency_path(&[], "currency"))
    );
    assert_eq!(
        column_currency(order_averages, "min_total"),
        Some(&currency_path(&[], "currency"))
    );
    assert_eq!(
        column_currency(order_averages, "max_total"),
        Some(&currency_path(&[], "currency"))
    );
    assert_eq!(
        column_currency(order_averages, "avg_account_total"),
        Some(&currency_path(&["account"], "currency"))
    );
    assert_eq!(column_currency(order_averages, "count"), None);

    let plain = find_view(&output, "billing.plain_order_lines");
    assert_eq!(column_currency(plain, "total"), None);
    assert_eq!(column_currency(plain, "price"), None);
    assert_eq!(column_currency(plain, "deep"), None);
}

#[test]
fn cross_module_and_base_object_linked_projections_compose_currency_sources() {
    let options = Options::default();
    for files in [
        [
            ("/billing.ts", BILLING_MODULE),
            ("/orders.ts", ORDERS_CROSS_MODULE),
        ],
        [
            ("/orders.ts", ORDERS_CROSS_MODULE),
            ("/billing.ts", BILLING_MODULE),
        ],
    ] {
        let output = match compile_module_graph(&files, &options).unwrap() {
            Outcome::Ok(output) => *output,
            Outcome::Err { diagnostics } => {
                panic!("expected module graph to compile: {diagnostics:#?}");
            }
        };
        let view = find_view(&output, "orders.invoice_prices");
        assert_eq!(
            column_currency(view, "fee"),
            Some(&currency_path(&["line"], "currency"))
        );
        assert_eq!(
            column_currency(view, "ledger_fee"),
            Some(&currency_path(&["line", "account", "ledger"], "code"))
        );
    }

    let billing_output = compile_ok("/billing.ts", BILLING_MODULE, &options);
    let billing_docs = envelopes(&billing_output, &EnvelopeOptions::default()).unwrap();
    let base_options = Options {
        base_objects: base_objects_from_envelopes(&billing_docs),
        ..Options::default()
    };
    let orders_output = compile_ok("/orders.ts", ORDERS_CROSS_MODULE, &base_options);
    let view = find_view(&orders_output, "orders.invoice_prices");
    assert_eq!(
        column_currency(view, "fee"),
        Some(&currency_path(&["line"], "currency"))
    );
    assert_eq!(
        column_currency(view, "ledger_fee"),
        Some(&currency_path(&["line", "account", "ledger"], "code"))
    );
}

#[test]
fn linked_aggregates_remain_restricted_to_local_stored_fields() {
    for expr in [
        r#"Agg.avg("line.fee")"#,
        r#"Agg.sum("line.fee")"#,
        r#"Agg.min("line.fee")"#,
        r#"Agg.max("line.fee")"#,
        r#"Agg.avg("line")"#,
    ] {
        let source = format!(
            r#"{BILLING_MODULE}
export const invalidAgg = Norn.view(billing, {{
  id: "invalid_agg",
  from: Order,
  title: "Invalid",
  select: {{
    metric: {expr},
  }},
}})
"#
        );
        assert!(
            matches!(
                compile_source("/billing.ts", &source, &Options::default()).unwrap(),
                Outcome::Err { diagnostics }
                    if diagnostics.iter().any(|diag| diag.code == "NORN-V2-VIEW")
            ),
            "{expr}"
        );
    }
}

#[test]
fn unresolved_paths_and_linked_aggregate_columns_clear_currency_source() {
    let output = compile_ok("/billing.ts", BILLING_MODULE, &Options::default());
    let mut registry = Registry::default();
    for def in output.definitions {
        if let Payload::Object(obj) = def.payload {
            registry.objects.insert(obj.name.0.clone(), *obj);
        }
    }
    let order = registry.objects["billing.Order"].clone();
    let mut columns = vec![
        dummy_column(
            "valid_linked",
            ViewValue::Field {
                path: ViewPath {
                    hops: vec![LinkId("line".to_owned())],
                    property: PropertyId("account_fee".to_owned()),
                },
            },
        ),
        dummy_column(
            "unknown_link",
            ViewValue::Field {
                path: ViewPath {
                    hops: vec![LinkId("missing".to_owned())],
                    property: PropertyId("fee".to_owned()),
                },
            },
        ),
        dummy_column(
            "unknown_property",
            ViewValue::Field {
                path: ViewPath {
                    hops: vec![LinkId("line".to_owned())],
                    property: PropertyId("missing".to_owned()),
                },
            },
        ),
        dummy_column(
            "linked_aggregate",
            ViewValue::Aggregate {
                fun: AggFn::Avg,
                path: Some(ViewPath {
                    hops: vec![LinkId("line".to_owned())],
                    property: PropertyId("fee".to_owned()),
                }),
            },
        ),
    ];

    attach_currencies(&mut columns, &registry, &order);
    assert_eq!(
        columns[0].currency_source,
        Some(currency_path(&["line", "account"], "currency"))
    );
    assert_eq!(columns[1].currency_source, None);
    assert_eq!(columns[2].currency_source, None);
    assert_eq!(columns[3].currency_source, None);

    registry.objects.remove("billing.Line");
    let mut missing_target = vec![dummy_column(
        "missing_target",
        ViewValue::Field {
            path: ViewPath {
                hops: vec![LinkId("line".to_owned())],
                property: PropertyId("fee".to_owned()),
            },
        },
    )];
    attach_currencies(&mut missing_target, &registry, &order);
    assert_eq!(missing_target[0].currency_source, None);
}
