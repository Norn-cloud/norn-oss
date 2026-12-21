use serde_json::{Value, json};

use super::{
    CLASSIFICATION, Claim, NOTE_BODY, REQUEST, ROOT_ORDERS, Result, WRITERS, assert_not_full_grade,
    assert_sha256, check_entry, check_with_catalog, copy_note_body, object_preservation,
    object_row, relink_body, replace_once, str_at, two_links_dispatch,
};

const JOINT_LAW: &str = "dispatch.codes_match";
const JOINT_LAWS: [&str; 1] = [JOINT_LAW];
const SEPARATE_LAWS: &str = concat!(
    "export const categoryCodeMatches = Norn.law(dispatch, { id: \"category_code_matches\", on: Request, invariant: (row) => row.category_code === row.category.code })\n",
    "export const secondaryCodeMatches = Norn.law(dispatch, { id: \"secondary_code_matches\", on: Request, invariant: (row) => row.secondary_code === row.secondary.code })",
);
const JOINT_DECL: &str = "export const codesMatch = Norn.law(dispatch, { id: \"codes_match\", on: Request, invariant: (row) => row.category_code === row.category.code && row.secondary_code === row.secondary.code })";
const REPLACE_BOTH_BODY: &str = r#"pins: { request: Request, replacement: "catalog.Classification", backup: "catalog.Classification" }, refusal: [InactiveCategory], decide: (ctx) => ({ refuse: [Norn.refuseIf(!ctx.replacement.active, InactiveCategory), Norn.refuseIf(!ctx.backup.active, InactiveCategory)], write: { request: { category_code: ctx.replacement.code, secondary_code: ctx.backup.code, note: ctx.replacement.scheme, category: ctx.replacement, secondary: ctx.backup } } })"#;

fn joint_dispatch(note_body: &str) -> String {
    let source = replace_once(&two_links_dispatch(), SEPARATE_LAWS, JOINT_DECL);
    replace_once(&source, NOTE_BODY, note_body)
}

fn assert_joint(report: &Value, proved: bool) -> Result<Claim> {
    assert_eq!(report.get("admitted"), Some(&json!(true)), "{report}");
    let row = object_row(report, REQUEST)?;
    assert_eq!(row.get("laws"), Some(&json!(JOINT_LAWS)), "{row}");
    assert_eq!(row.get("writers"), Some(&json!(WRITERS)), "{row}");
    let a = row.get("analysis").ok_or("analysis")?;
    assert!(a.get("linkedFields").is_none() && a.get("pinnedRecord").is_none());
    assert!(a.get("writerCertificates").is_none() && a.get("witnessedWriters").is_none());
    assert!(str_at(a, "/reason").is_some_and(|r| !r.trim().is_empty()));
    let preservation = object_preservation(report, REQUEST)?;
    let entries = preservation.as_object().ok_or("preservation map")?;
    assert_eq!(entries.len(), JOINT_LAWS.len(), "{preservation}");
    let entry = preservation.get(JOINT_LAW).ok_or(JOINT_LAW)?;
    let digest = check_entry(entry, &WRITERS, proved)?;
    assert_not_full_grade(report, JOINT_LAW)?;
    if !proved {
        assert!(entry.get("linkedFields").is_none() && entry.get("pinnedRecord").is_none());
        return Ok(None);
    }
    let digest = digest.ok_or("preservation digest")?;
    assert_sha256(&digest);
    for writer in WRITERS {
        assert_sha256(
            str_at(entry, &format!("/writerCertificates/{writer}/certificate")).ok_or(writer)?,
        );
    }
    assert_eq!(
        entry.get("linkedFields"),
        Some(&json!({"category": ["code"], "secondary": ["code"]})),
        "{entry}"
    );
    let pin = entry.get("pinnedRecord").ok_or("pinnedRecord")?;
    let targets = pin
        .get("targets")
        .and_then(Value::as_array)
        .ok_or("pinnedRecord.targets")?;
    let [first, second] = targets.as_slice() else {
        return Err(format!("expected two pinned targets: {entry}").into());
    };
    let cat_binding = str_at(first, "/bindingDigest").ok_or("category bindingDigest")?;
    let sec_binding = str_at(second, "/bindingDigest").ok_or("secondary bindingDigest")?;
    assert_sha256(cat_binding);
    assert_sha256(sec_binding);
    assert_eq!(cat_binding, sec_binding, "{entry}");
    let want_pin = json!({
        "targets": [
            {
                "link": "category",
                "objectType": CLASSIFICATION,
                "bindingDigest": cat_binding,
            },
            {
                "link": "secondary",
                "objectType": CLASSIFICATION,
                "bindingDigest": sec_binding,
            },
        ]
    });
    assert_eq!(pin, &want_pin, "{entry}");
    Ok(Some((digest, cat_binding.to_owned())))
}

#[test]
fn joint_two_link_law_proves_preservation_in_both_orders() -> Result<()> {
    let source = joint_dispatch(&copy_note_body("note"));
    let mut prior = None;
    for roots in ROOT_ORDERS {
        let rep = check_with_catalog(&roots, &source)?;
        let cur = assert_joint(&rep, true)?.ok_or("joint claim")?;
        assert_eq!(prior.get_or_insert_with(|| cur.clone()), &cur);
    }
    Ok(())
}

#[test]
fn swapped_or_collapsed_peer_keys_revoke_joint_claim_in_both_orders() -> Result<()> {
    let base = joint_dispatch(&copy_note_body("note"));
    let cases = [
        (
            "category_code: ctx.first.code",
            "category_code: ctx.second.code",
        ),
        (
            "secondary_code: ctx.second.code",
            "secondary_code: ctx.first.code",
        ),
        (
            "category_code: ctx.first.code, secondary_code: ctx.second.code",
            "category_code: ctx.second.code, secondary_code: ctx.first.code",
        ),
        (
            "category: ctx.first, secondary: ctx.second",
            "category: ctx.first, secondary: ctx.first",
        ),
    ];
    for (from, to) in cases {
        let mutated = replace_once(&base, from, to);
        for roots in ROOT_ORDERS {
            let rep = check_with_catalog(&roots, &mutated)?;
            assert!(assert_joint(&rep, false)?.is_none());
        }
    }
    Ok(())
}

#[test]
fn relinking_one_role_with_stale_local_column_revokes_joint_claim() -> Result<()> {
    let [roots, _] = ROOT_ORDERS;
    for note in [
        relink_body("category"),
        relink_body("secondary"),
        copy_note_body("category_code"),
        copy_note_body("secondary_code"),
    ] {
        let rep = check_with_catalog(&roots, &joint_dispatch(&note))?;
        assert!(assert_joint(&rep, false)?.is_none());
    }
    Ok(())
}

#[test]
fn replacing_both_links_with_matching_codes_proves_joint_claim_only_when_matched() -> Result<()> {
    let [roots, _] = ROOT_ORDERS;
    let base = assert_joint(
        &check_with_catalog(&roots, &joint_dispatch(&copy_note_body("note")))?,
        true,
    )?
    .ok_or("baseline claim")?;
    let replaced = joint_dispatch(REPLACE_BOTH_BODY);
    let mut prior = None;
    for order in ROOT_ORDERS {
        let rep = check_with_catalog(&order, &replaced)?;
        let cur = assert_joint(&rep, true)?.ok_or("replacement claim")?;
        assert_eq!(prior.get_or_insert_with(|| cur.clone()), &cur);
    }
    let (rep_digest, rep_binding) = prior.ok_or("missing replacement claim")?;
    assert_eq!(rep_binding, base.1);
    assert_ne!(rep_digest, base.0);
    for (from, to) in [
        (
            "category_code: ctx.replacement.code, secondary_code: ctx.backup.code",
            "category_code: ctx.backup.code, secondary_code: ctx.replacement.code",
        ),
        ("secondary_code: ctx.backup.code, ", ""),
    ] {
        let rep = check_with_catalog(&roots, &replace_once(&replaced, from, to))?;
        assert!(assert_joint(&rep, false)?.is_none());
    }
    Ok(())
}
