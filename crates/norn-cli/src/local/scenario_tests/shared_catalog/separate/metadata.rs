use std::collections::BTreeSet;
use std::fmt::Debug;

use serde_json::{Value, json};

use super::conditional::{REKEY_ACTION, RELABEL_ACTION, check_catalog};
use super::{
    CLASSIFICATION, DISPATCH_TS, LAW, REQUEST, Result, arr_at, assert_not_full_grade,
    assert_sha256, check_entry, check_with_catalog, object_preservation, object_row, replace_once,
    str_at, u64_at,
};

const PRIORITY_LAW: &str = "dispatch.priority_within_limit";
const LAWS: [&str; 2] = [LAW, PRIORITY_LAW];
const WRITERS: [&str; 2] = ["dispatch.open_request", "dispatch.set_priority"];
const ROOT_ORDERS: [[&str; 2]; 2] = [["catalog", "dispatch"], ["dispatch", "catalog"]];

const SAFE_PRIORITY: &str = "pins: { request: Request }, input: { priority: Request.properties.priority }, refusal: [PriorityExceeded], decide: (ctx) => ({ refuse: [Norn.refuseIf(ctx.input.priority > ctx.request.limit, PriorityExceeded)], write: { request: { priority: ctx.input.priority } } })";
const UNSAFE_PRIORITY: &str = "pins: { request: Request }, input: { priority: Request.properties.priority }, decide: (ctx) => ({ write: { request: { priority: ctx.input.priority } } })";
const CORRUPT_RELINK: &str = r#"pins: { request: Request, other: "catalog.Classification" }, input: { priority: Request.properties.priority }, refusal: [PriorityExceeded], decide: (ctx) => ({ refuse: [Norn.refuseIf(ctx.input.priority > ctx.request.limit, PriorityExceeded)], write: { request: { priority: ctx.input.priority, category: ctx.other } } })"#;
const CORRUPT_CODE: &str = r#"pins: { request: Request, other: "catalog.Classification" }, input: { priority: Request.properties.priority }, refusal: [PriorityExceeded], decide: (ctx) => ({ refuse: [Norn.refuseIf(ctx.input.priority > ctx.request.limit, PriorityExceeded)], write: { request: { priority: ctx.input.priority, category_code: ctx.other.scheme } } })"#;

fn metadata_dispatch(priority_body: &str) -> String {
    let refusal = if priority_body.contains("PriorityExceeded") {
        "export const PriorityExceeded = Norn.refusal(dispatch, { code: \"priority_exceeded\" })\n"
    } else {
        ""
    };
    let law = format!(
        "export const priorityWithinLimit = Norn.law(dispatch, {{ id: \"priority_within_limit\", on: Request, invariant: (row) => row.priority <= row.limit }})\n{refusal}export const InactiveCategory = "
    );
    let action = format!(
        "export const setPriority = Norn.action(dispatch, {{ id: \"set_priority\", {priority_body} }})\nexport const ops = "
    );
    let mut s = DISPATCH_TS.to_owned();
    for (from, to) in [
        (
            "category_code: T.text({ maxBytes: 64 })",
            "category_code: T.text({ maxBytes: 64 }), priority: T.int({ lo: 0, hi: 100 }), limit: T.int({ lo: 0, hi: 100 })",
        ),
        ("export const InactiveCategory = ", law.as_str()),
        (
            "refusal: [InactiveCategory], decide:",
            "refusal: [InactiveCategory], input: { limit: Request.properties.limit }, decide:",
        ),
        (
            "category_code: ctx.category.code, category: ctx.category",
            "category_code: ctx.category.code, priority: 0, limit: ctx.input.limit, category: ctx.category",
        ),
        ("export const ops = ", action.as_str()),
        ("[openRequest]", "[openRequest, setPriority]"),
    ] {
        s = replace_once(&s, from, to);
    }
    s
}

fn assert_row_shape(row: &Value) {
    assert_eq!(row.get("laws"), Some(&json!(LAWS)), "{row}");
    assert_eq!(row.get("writers"), Some(&json!(WRITERS)), "{row}");
    assert_eq!(row.get("boundaries"), Some(&json!([])), "{row}");
    assert_eq!(row.get("inheritedLaws"), Some(&json!({})), "{row}");
}

fn assert_pinned_category(node: &Value, ctx: &Value) -> Result<String> {
    assert_eq!(node.get("linkedFields"), Some(&json!(["code"])), "{ctx}");
    let pin = node.get("pinnedRecord").ok_or("pinnedRecord")?;
    let binding = str_at(pin, "/bindingDigest").ok_or("bindingDigest")?;
    assert_sha256(binding);
    let want = json!({"objectType": CLASSIFICATION, "link": "category", "bindingDigest": binding});
    assert_eq!(pin, &want, "{ctx}");
    Ok(binding.to_owned())
}

fn assert_law_proved(
    all_goals: &[Value],
    all_grades: &[Value],
    law: &str,
    model_digest: &str,
) -> Result<(Value, Value)> {
    let goals: Vec<&Value> = all_goals
        .iter()
        .filter(|g| str_at(g, "/subject") == Some(law))
        .collect();
    let pairs: Vec<_> = goals
        .iter()
        .map(|g| (str_at(g, "/kind"), str_at(g, "/assessment")))
        .collect();
    assert_eq!(pairs.len(), 3, "{law}: {pairs:?}");
    assert!(pairs.contains(&(Some("non_vacuity"), Some("witnessed"))));
    assert!(pairs.contains(&(Some("initialization"), Some("checked-proof"))));
    assert!(pairs.contains(&(Some("preservation"), Some("checked-proof"))));
    let grade = all_grades
        .iter()
        .find(|g| str_at(g, "/member") == Some(law))
        .ok_or(law)?;
    let ev = str_at(grade, "/evidenceDigest").ok_or("evidenceDigest")?;
    assert_sha256(ev);
    assert!(str_at(grade, "/grade") == Some("local") && ev != model_digest);
    assert_eq!(str_at(grade, "/evidenceKind"), Some("checked-proof"));
    assert_eq!(str_at(grade, "/modelDigest"), Some(model_digest), "{grade}");
    assert_eq!(grade.get("meetsProofPolicy"), Some(&json!(false)));
    Ok((json!(goals), grade.clone()))
}

fn assert_metadata_proved(report: &Value) -> Result<(String, String, Value)> {
    let row = object_row(report, REQUEST)?;
    assert!(str_at(row, "/status") == Some("checked-proof") && row.get("preservation").is_none());
    assert_row_shape(row);
    let digests = row
        .get("modelDigests")
        .and_then(Value::as_object)
        .ok_or("modelDigests")?;
    assert!(digests.keys().map(String::as_str).eq(LAWS), "{row}");
    let mut unique_models = BTreeSet::new();
    let a = row.get("analysis").ok_or("analysis")?;
    assert_eq!(str_at(a, "/method"), Some("affine-induction"), "{row}");
    let n = u64::try_from(WRITERS.len())?;
    assert_eq!(u64_at(a, "/witnessedWriters"), Some(n));
    let binding = assert_pinned_category(a, row)?;
    let certs = a.get("writerCertificates").and_then(Value::as_object);
    let certs = certs.ok_or("certs")?;
    assert!(certs.keys().map(String::as_str).eq(WRITERS), "{row}");
    let mut unique_certs = BTreeSet::new();
    for writer in WRITERS {
        let map = certs.get(writer).and_then(Value::as_object).ok_or(writer)?;
        assert!(map.keys().map(String::as_str).eq(LAWS), "{writer}: {map:?}");
        for law in LAWS {
            let cert = map.get(law).ok_or(law)?;
            let digest = str_at(cert, "/certificate").ok_or("certificate")?;
            assert_sha256(digest);
            assert!(unique_certs.insert(digest), "{digest}");
            assert!(u64_at(cert, "/branches").is_some_and(|n| n > 0), "{cert}");
        }
    }
    let all_goals = arr_at(report, "/obligations/goals")?;
    let all_grades = arr_at(report, "/grades/grades")?;
    let mut proved = Vec::with_capacity(LAWS.len());
    for law in LAWS {
        let digest = digests.get(law).and_then(Value::as_str).ok_or(law)?;
        assert_sha256(digest);
        assert!(unique_models.insert(digest), "{digest}");
        proved.push(assert_law_proved(all_goals, all_grades, law, digest)?);
    }
    let receipt = super::receipt_hash(report)?;
    Ok((receipt.to_owned(), binding, json!([row, proved])))
}

fn assert_metadata_partial(
    report: &Value,
    category_proved: bool,
    priority_proved: bool,
) -> Result<Value> {
    let row = object_row(report, REQUEST)?;
    assert_row_shape(row);
    let a = row.get("analysis").ok_or("analysis")?;
    assert!(a.get("linkedFields").is_none() && a.get("pinnedRecord").is_none());
    assert!(a.get("writerCertificates").is_none() && a.get("witnessedWriters").is_none());
    assert!(str_at(a, "/reason").is_some_and(|r| !r.trim().is_empty()));
    let preservation = object_preservation(report, REQUEST)?;
    let entries = preservation.as_object().ok_or("preservation map")?;
    assert!(entries.keys().map(String::as_str).eq(LAWS));
    let cat_entry = entries.get(LAW).ok_or(LAW)?;
    let cat_digest = check_entry(cat_entry, &WRITERS, category_proved)?;
    assert_not_full_grade(report, LAW)?;
    let cat_claim = if category_proved {
        let digest = cat_digest.ok_or("category preservation digest")?;
        assert_sha256(&digest);
        Some((digest, assert_pinned_category(cat_entry, cat_entry)?))
    } else {
        assert!(cat_digest.is_none());
        assert!(cat_entry.get("linkedFields").is_none() && cat_entry.get("pinnedRecord").is_none());
        None
    };
    let pri_entry = entries.get(PRIORITY_LAW).ok_or(PRIORITY_LAW)?;
    let pri_digest = check_entry(pri_entry, &WRITERS, priority_proved)?;
    assert_not_full_grade(report, PRIORITY_LAW)?;
    assert!(pri_entry.get("linkedFields").is_none() && pri_entry.get("pinnedRecord").is_none());
    if let Some(digest) = pri_digest.as_deref() {
        assert_sha256(digest);
    }
    Ok(json!([cat_claim, pri_digest]))
}

fn check_both_orders<T: PartialEq + Debug>(
    source: &str,
    check: impl Fn(&Value) -> Result<T>,
) -> Result<T> {
    let mut prior = None;
    for roots in ROOT_ORDERS {
        let cur = check(&check_with_catalog(&roots, source)?)?;
        if let Some(first) = &prior {
            assert_eq!(first, &cur);
        } else {
            prior = Some(cur);
        }
    }
    prior.ok_or_else(|| "missing root order".into())
}

#[test]
fn custom_priority_fields_and_linked_law_prove_in_both_orders() -> Result<()> {
    check_both_orders(&metadata_dispatch(SAFE_PRIORITY), assert_metadata_proved)?;
    Ok(())
}

#[test]
fn unguarded_priority_writer_revokes_new_law_grade_and_stale_evidence() -> Result<()> {
    check_both_orders(&metadata_dispatch(UNSAFE_PRIORITY), |rep| {
        assert_metadata_partial(rep, true, false)
    })?;
    Ok(())
}

#[test]
fn corrupting_catalog_reference_in_priority_writer_fails_closed() -> Result<()> {
    for body in [CORRUPT_RELINK, CORRUPT_CODE] {
        check_both_orders(&metadata_dispatch(body), |rep| {
            assert_metadata_partial(rep, false, true)
        })?;
    }
    Ok(())
}

#[test]
fn shared_identity_and_extension_follow_parent_edits_independently() -> Result<()> {
    let source = metadata_dispatch(SAFE_PRIORITY);
    let initial = check_with_catalog(&["catalog", "dispatch"], &source)?;
    let (_, original, _) = assert_metadata_proved(&initial)?;
    let relabel = check_catalog(
        RELABEL_ACTION,
        "relabelCategory",
        "catalog.relabel_category",
        &source,
    )?;
    let (_, updated, _) = assert_metadata_proved(&relabel)?;
    assert_ne!(original, updated);
    let earlier = object_row(&initial, REQUEST)?
        .get("modelDigests")
        .ok_or("initial models")?;
    let later = object_row(&relabel, REQUEST)?
        .get("modelDigests")
        .ok_or("relabelled models")?;
    for law in LAWS {
        assert_ne!(earlier.get(law), later.get(law));
    }
    let rekey = check_catalog(
        REKEY_ACTION,
        "rekeyCategory",
        "catalog.rekey_category",
        &source,
    )?;
    assert_metadata_partial(&rekey, false, true)?;
    Ok(())
}
