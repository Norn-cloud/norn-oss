use serde_json::{Value, json};

use super::assurance::assert_checked_object;
use super::{
    CLASSIFICATION, LAWS, REQUEST, ROOT_ORDERS, Result, WRITERS, assert_sha256, check_with_catalog,
    replace_once, str_at, two_links_dispatch,
};

fn assert_two_links_proved(report: &Value) -> Result<(String, String, Value)> {
    let (row, a, summary) = assert_checked_object(report, REQUEST, &LAWS, &WRITERS)?;
    assert_eq!(
        a.get("linkedFields"),
        Some(&json!({"category": ["code"], "secondary": ["code"]})),
        "{row}"
    );
    let pin = a.get("pinnedRecord").ok_or("pinnedRecord")?;
    let binding = str_at(pin, "/bindingDigest").ok_or("bindingDigest")?;
    assert_sha256(binding);
    let want_pin = json!({
        "objectType": CLASSIFICATION,
        "links": ["category", "secondary"],
        "bindingDigest": binding,
    });
    assert_eq!(pin, &want_pin, "{row}");
    let receipt = super::super::receipt_hash(report)?;
    Ok((receipt.to_owned(), binding.to_owned(), summary))
}

fn check_proved_both_orders(source: &str) -> Result<(String, String, Value)> {
    let mut prior = None;
    for roots in ROOT_ORDERS {
        let rep = check_with_catalog(&roots, source)?;
        let cur = assert_two_links_proved(&rep)?;
        assert_eq!(prior.get_or_insert_with(|| cur.clone()), &cur);
    }
    prior.ok_or_else(|| "missing root order".into())
}

#[test]
fn two_immutable_required_links_prove_both_laws_in_both_orders() -> Result<()> {
    check_proved_both_orders(&two_links_dispatch())?;
    Ok(())
}

#[test]
fn reordered_target_pin_aliases_prove_both_laws_in_both_orders() -> Result<()> {
    let base = two_links_dispatch();
    let (_, base_binding, _) =
        assert_two_links_proved(&check_with_catalog(&ROOT_ORDERS[0], &base)?)?;
    let cases = [
        replace_once(
            &base,
            super::NOTE_BODY,
            r#"pins: { request: Request, secondary: "catalog.Classification", category: "catalog.Classification" }, decide: (ctx) => ({ write: { request: { category_code: ctx.category.code, secondary_code: ctx.secondary.code } } })"#,
        ),
        replace_once(
            &base,
            r#"pins: { first: "catalog.Classification", second: "catalog.Classification" }"#,
            r#"pins: { second: "catalog.Classification", first: "catalog.Classification" }"#,
        ),
        replace_once(
            &base,
            "category_code: ctx.first.code, secondary_code: ctx.second.code, note: ctx.first.scheme, category: ctx.first, secondary: ctx.second",
            "category_code: ctx.second.code, secondary_code: ctx.first.code, note: ctx.second.scheme, category: ctx.second, secondary: ctx.first",
        ),
    ];
    for source in cases {
        let (_, binding, _) = check_proved_both_orders(&source)?;
        assert_eq!(binding, base_binding);
    }
    Ok(())
}
