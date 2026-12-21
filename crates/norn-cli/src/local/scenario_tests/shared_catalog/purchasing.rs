mod extensions;

use std::error::Error;

use serde_json::{Value, json};

use super::catalog_proof::assert_linked_proof;
use super::classification::{arr_at, assert_sha256, object_row, str_at};
use super::customization::{
    assert_not_full_grade, check_report, object_preservation, replace_once,
};
use super::text_guards::assert_proved;
use crate::red_team::intent_tests::check_entry;

type Result<T> = std::result::Result<T, Box<dyn Error>>;

const PURCHASING_TS: &str =
    include_str!("../../../../../../fixtures/examples/purchase-requests/src/purchasing.ts");
const SUPPLIER: &str = "purchasing.Supplier";
const PURCHASE_REQUEST: &str = "purchasing.PurchaseRequest";
const SUPPLIER_CODE: &str = "purchasing.supplier.code_present";
const AMOUNT_POSITIVE: &str = "purchasing.purchase_request.amount_is_positive";
const CURRENCY_BOUND: &str = "purchasing.supplier_currency_bound";
const REQUEST_LAWS: [&str; 2] = [AMOUNT_POSITIVE, CURRENCY_BOUND];
const SUPPLIER_WRITERS: [&str; 1] = ["purchasing.supplier_create"];
const REQUEST_WRITERS: [&str; 4] = [
    "purchasing.request_approve",
    "purchasing.request_create",
    "purchasing.request_reject",
    "purchasing.request_submit",
];
const REQUEST_WRITERS_WITH_SET_CURRENCY: [&str; 5] = [
    "purchasing.request_approve",
    "purchasing.request_create",
    "purchasing.request_reject",
    "purchasing.request_set_currency",
    "purchasing.request_submit",
];

fn assert_supplier_proved(report: &Value) -> Result<(String, Value)> {
    assert_proved(report, SUPPLIER, SUPPLIER_CODE, &SUPPLIER_WRITERS)?;
    let row = object_row(report, SUPPLIER)?;
    let analysis = row.get("analysis").ok_or("missing Supplier analysis")?;
    assert!(analysis.get("linkedFields").is_none(), "{row}");
    assert!(analysis.get("pinnedRecord").is_none(), "{row}");
    let digest = str_at(row, &format!("/modelDigests/{SUPPLIER_CODE}"))
        .ok_or("missing Supplier modelDigest")?;
    let certs = analysis
        .get("writerCertificates")
        .cloned()
        .ok_or("missing Supplier writerCertificates")?;
    Ok((digest.to_owned(), certs))
}

fn assert_purchasing_proved(report: &Value) -> Result<(Value, Value)> {
    assert_eq!(report.get("admitted"), Some(&json!(true)), "{report}");
    assert_eq!(
        report.pointer("/obligations/intent/records"),
        Some(&json!([]))
    );
    let (supplier_digest, supplier_certs) = assert_supplier_proved(report)?;
    let proof = assert_linked_proof(
        report,
        PURCHASE_REQUEST,
        &REQUEST_WRITERS,
        &REQUEST_LAWS,
        ("supplier", SUPPLIER),
        None,
    )?;
    assert!(proof.model_digests.values().all(|d| d != &supplier_digest));
    let row = object_row(report, PURCHASE_REQUEST)?;
    assert_eq!(
        row.pointer("/analysis/linkedFields"),
        Some(&json!(["currency"])),
        "{row}"
    );
    let goals = arr_at(report, "/obligations/goals")?;
    let grades = arr_at(report, "/grades/grades")?;
    assert_eq!(grades.len(), 3);
    Ok((
        json!([object_row(report, SUPPLIER)?, row, goals, grades]),
        supplier_certs,
    ))
}

fn without_currency_refusal() -> String {
    let without_declared = replace_once(
        PURCHASING_TS,
        "  refusal: [SupplierCurrencyMismatch],\n",
        "",
    );
    replace_once(
        &without_declared,
        "    refuse: [Norn.refuseIf(ctx.input.currency !== ctx.supplier.currency, SupplierCurrencyMismatch)],\n",
        "",
    )
}

fn with_unguarded_currency_setter() -> String {
    let action = r#"export const SetRequestCurrency = Norn.action(purchasing, {
  id: "request_set_currency",
  pins: { request: PurchaseRequest },
  input: { currency: PurchaseRequest.properties.currency },
  decide: (ctx) => ({
    write: { request: { currency: ctx.input.currency } },
  }),
})

export const RequestsPolicy = "#;
    let added = replace_once(PURCHASING_TS, "export const RequestsPolicy = ", action);
    replace_once(
        &added,
        "member: [CreateSupplier, CreateRequest, Submit],",
        "member: [CreateSupplier, CreateRequest, Submit, SetRequestCurrency],",
    )
}

fn assert_currency_unproved(
    report: &Value,
    writers: &[&str],
    supplier_certs: &Value,
) -> Result<()> {
    assert_eq!(report.get("admitted"), Some(&json!(true)), "{report}");
    assert_eq!(
        report.pointer("/obligations/intent/records"),
        Some(&json!([]))
    );
    let (_, certs) = assert_supplier_proved(report)?;
    assert_eq!(&certs, supplier_certs);
    assert_eq!(arr_at(report, "/grades/grades")?.len(), 3);
    let row = object_row(report, PURCHASE_REQUEST)?;
    assert_eq!(row.get("laws"), Some(&json!(REQUEST_LAWS)), "{row}");
    assert_eq!(row.get("writers"), Some(&json!(writers)), "{row}");
    assert_eq!(row.get("boundaries"), Some(&json!([])), "{row}");
    assert_eq!(row.get("inheritedLaws"), Some(&json!({})), "{row}");
    let analysis = row
        .get("analysis")
        .ok_or("missing PurchaseRequest analysis")?;
    assert!(analysis.get("linkedFields").is_none(), "{row}");
    assert!(analysis.get("pinnedRecord").is_none(), "{row}");
    assert!(analysis.get("witnessedWriters").is_none(), "{row}");
    assert!(analysis.get("writerCertificates").is_none(), "{row}");
    let reason = str_at(analysis, "/reason").ok_or("missing writer diagnostic")?;
    assert!(reason.contains(CURRENCY_BOUND), "{reason}");
    assert!(writers.iter().any(|id| reason.starts_with(*id)), "{reason}");
    let preservation = object_preservation(report, PURCHASE_REQUEST)?
        .as_object()
        .ok_or("missing PurchaseRequest preservation map")?;
    assert!(
        preservation.keys().map(String::as_str).eq(REQUEST_LAWS),
        "{preservation:?}"
    );
    let currency = preservation.get(CURRENCY_BOUND).ok_or(CURRENCY_BOUND)?;
    assert!(
        check_entry(currency, writers, false)?.is_none(),
        "{currency}"
    );
    assert!(currency.get("linkedFields").is_none(), "{currency}");
    assert!(currency.get("pinnedRecord").is_none(), "{currency}");
    assert_not_full_grade(report, CURRENCY_BOUND)?;
    let amount = preservation.get(AMOUNT_POSITIVE).ok_or(AMOUNT_POSITIVE)?;
    let amount_digest =
        check_entry(amount, writers, true)?.ok_or("missing amount preservation digest")?;
    assert_sha256(&amount_digest);
    assert!(amount.get("linkedFields").is_none(), "{amount}");
    assert!(amount.get("pinnedRecord").is_none(), "{amount}");
    assert_not_full_grade(report, AMOUNT_POSITIVE)?;
    Ok(())
}

#[test]
fn purchasing_example_proves_supplier_and_linked_request_laws() -> Result<()> {
    let (first, _) = assert_purchasing_proved(&check_report(PURCHASING_TS)?)?;
    let (second, _) = assert_purchasing_proved(&check_report(PURCHASING_TS)?)?;
    assert_eq!(first, second);
    Ok(())
}

#[test]
fn unguarded_currency_mutations_lose_currency_proof_and_keep_amount_and_supplier() -> Result<()> {
    let (_, supplier_certs) = assert_purchasing_proved(&check_report(PURCHASING_TS)?)?;
    for (source, writers) in [
        (without_currency_refusal(), REQUEST_WRITERS.as_slice()),
        (
            with_unguarded_currency_setter(),
            REQUEST_WRITERS_WITH_SET_CURRENCY.as_slice(),
        ),
    ] {
        assert_currency_unproved(&check_report(&source)?, writers, &supplier_certs)?;
    }
    Ok(())
}
