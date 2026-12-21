use serde_json::{Value, json};

use super::{
    CLASSIFICATION, DISPATCH_TS, LAW, REQUEST, Result, WRITERS, assert_not_full_grade,
    assert_sha256, check_entry, check_with_catalog, object_preservation, object_row, replace_once,
    str_at,
};

const AMOUNT_LAW: &str = "dispatch.min_amount";
const LAWS: [&str; 2] = [LAW, AMOUNT_LAW];
const ROOTS: [&str; 2] = ["catalog", "dispatch"];
const ORDERS: [[&str; 2]; 2] = [ROOTS, ["dispatch", "catalog"]];

fn settings_dispatch(val: i64, bound: Option<i64>) -> String {
    let rf = "\nexport const AmountTooLow = Norn.refusal(dispatch, { code: \"amount_too_low\" })";
    let opt = if bound.is_some() { rf } else { "" };
    let decls = format!(
        "export const requestAmount = Norn.setting(dispatch, {{ key: \"request_amount\", type: T.int({{ lo: 0, hi: 20 }}), value: {val}, effectiveFrom: \"2026-12-01\" }})\nexport const minAmount = Norn.law(dispatch, {{ id: \"min_amount\", on: Request, invariant: (row) => row.amount >= 10 }}){opt}\nexport const InactiveCategory = "
    );
    let source = replace_once(DISPATCH_TS, "Norn, T", "E, Norn, T");
    let mut s = replace_once(&source, "export const InactiveCategory = ", &decls);
    let t = "T.text({ maxBytes: 64 })";
    s = replace_once(&s, t, &format!("{t}, amount: T.int({{ lo: 0, hi: 20 }})"));
    let w = "ctx.category.code, category:";
    s = replace_once(
        &s,
        w,
        "ctx.category.code, amount: E.readSetting(requestAmount), category:",
    );
    if let Some(b) = bound {
        let base = "Norn.refuseIf(!ctx.category.active, InactiveCategory)";
        let both =
            format!("{base}, Norn.refuseIf(E.readSetting(requestAmount) < {b}, AmountTooLow)");
        s = replace_once(&s, "[InactiveCategory]", "[InactiveCategory, AmountTooLow]");
        s = replace_once(&s, base, &both);
    }
    s
}

fn assert_state(rep: &Value, amount_ok: bool) -> Result<(String, String, Option<String>)> {
    let row = object_row(rep, REQUEST)?;
    assert_eq!(row.get("laws"), Some(&json!(LAWS)));
    assert_eq!(row.get("writers"), Some(&json!(WRITERS)));
    assert_eq!(row.get("boundaries"), Some(&json!([])));
    assert_eq!(row.get("inheritedLaws"), Some(&json!({})));
    let a = row.get("analysis").ok_or("analysis")?;
    assert!(a.get("linkedFields").is_none() && a.get("pinnedRecord").is_none());
    assert!(a.get("writerCertificates").is_none() && a.get("witnessedWriters").is_none());
    assert!(str_at(a, "/reason").is_some_and(|r| !r.trim().is_empty()));
    let pres = object_preservation(rep, REQUEST)?;
    let map = pres.as_object().ok_or("map")?;
    assert!(map.keys().map(String::as_str).eq(LAWS));
    let cat = map.get(LAW).ok_or(LAW)?;
    let cat_d = check_entry(cat, &WRITERS, true)?.ok_or("cat digest")?;
    let pin = cat.get("pinnedRecord").ok_or("pinnedRecord")?;
    let bind = str_at(pin, "/bindingDigest").ok_or("bindingDigest")?;
    assert_sha256(&cat_d);
    assert_sha256(bind);
    let want = json!({"objectType": CLASSIFICATION, "link": "category", "bindingDigest": bind});
    assert!(cat.get("linkedFields") == Some(&json!(["code"])) && pin == &want);
    assert_not_full_grade(rep, LAW)?;
    let amt = map.get(AMOUNT_LAW).ok_or(AMOUNT_LAW)?;
    let amt_d = check_entry(amt, &WRITERS, amount_ok)?;
    assert!(amt.get("linkedFields").is_none() && amt.get("pinnedRecord").is_none());
    assert_not_full_grade(rep, AMOUNT_LAW)?;
    if let Some(digest) = amt_d.as_deref() {
        assert_sha256(digest);
    }
    Ok((cat_d, bind.to_owned(), amt_d))
}

#[test]
fn guarded_effective_setting_write_proves_conditional_preservation_only() -> Result<()> {
    let mut prior = None;
    for roots in ORDERS {
        let cur = assert_state(
            &check_with_catalog(&roots, &settings_dispatch(10, Some(10)))?,
            true,
        )?;
        assert_eq!(prior.get_or_insert_with(|| cur.clone()), &cur);
    }
    let base = prior.and_then(|c| c.2).ok_or("base")?;
    for amended in [
        settings_dispatch(12, Some(10)),
        replace_once(&settings_dispatch(10, Some(10)), "2026-12-01", "2026-12-02"),
    ] {
        let rev = assert_state(&check_with_catalog(&ROOTS, &amended)?, true)?;
        assert_ne!(rev.2.ok_or("rev")?, base);
    }
    Ok(())
}

#[test]
fn weakened_or_unguarded_setting_write_revokes_implication_without_stale_grade() -> Result<()> {
    for roots in ORDERS {
        let cur = assert_state(
            &check_with_catalog(&roots, &settings_dispatch(10, Some(9)))?,
            false,
        )?;
        assert!(cur.2.is_none());
    }
    for val in [10, 12] {
        let cur = assert_state(
            &check_with_catalog(&ROOTS, &settings_dispatch(val, None))?,
            false,
        )?;
        assert!(cur.2.is_none());
    }
    Ok(())
}
