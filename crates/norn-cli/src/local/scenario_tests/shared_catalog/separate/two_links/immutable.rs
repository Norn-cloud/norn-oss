use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Value, json};

use super::super::{arr_at, u64_at};
use super::{
    CLASSIFICATION, LAWS, REQUEST, ROOT_ORDERS, Result, WRITERS, assert_sha256, check_with_catalog,
    object_row, replace_once, str_at, two_links_dispatch,
};

fn assert_writer_matrix(row: &Value, analysis: &Value) -> Result<()> {
    let certs = analysis
        .get("writerCertificates")
        .and_then(Value::as_object)
        .ok_or("writerCertificates")?;
    assert!(
        certs.keys().map(String::as_str).eq(WRITERS.iter().copied()),
        "{row}"
    );
    let mut unique = BTreeSet::new();
    for writer in WRITERS {
        let map = certs
            .get(writer)
            .and_then(Value::as_object)
            .ok_or_else(|| format!("missing certificate map for {writer}"))?;
        assert!(
            map.keys().map(String::as_str).eq(LAWS.iter().copied()),
            "{writer}: {map:?}"
        );
        for law in LAWS {
            let cert = map
                .get(law)
                .ok_or_else(|| format!("missing certificate for {writer}/{law}"))?;
            let digest = str_at(cert, "/certificate").ok_or("certificate")?;
            assert_sha256(digest);
            assert!(unique.insert(digest), "duplicate certificate {digest}");
            assert!(u64_at(cert, "/branches").is_some_and(|n| n > 0), "{cert}");
        }
    }
    Ok(())
}

fn assert_law_goals_and_grade(
    all_goals: &[Value],
    all_grades: &[Value],
    law: &str,
    model_digest: &str,
) -> Result<(Value, Value)> {
    let goals: Vec<&Value> = all_goals
        .iter()
        .filter(|g| str_at(g, "/subject") == Some(law))
        .collect();
    assert_eq!(
        goals.len(),
        WRITERS.len().saturating_add(1),
        "{law}: {goals:?}"
    );
    assert!(goals.iter().any(|g| {
        str_at(g, "/kind") == Some("non_vacuity") && str_at(g, "/assessment") == Some("witnessed")
    }));
    for (kind, count) in [
        ("initialization", 1),
        ("preservation", WRITERS.len().saturating_sub(1)),
    ] {
        let proved = goals
            .iter()
            .filter(|g| {
                str_at(g, "/kind") == Some(kind)
                    && str_at(g, "/assessment") == Some("checked-proof")
            })
            .count();
        assert_eq!(proved, count, "{law}: {goals:?}");
    }
    let grade = all_grades
        .iter()
        .find(|g| str_at(g, "/member") == Some(law))
        .ok_or_else(|| format!("missing grade for {law}"))?;
    let ev = str_at(grade, "/evidenceDigest").ok_or("evidenceDigest")?;
    assert_sha256(ev);
    assert_eq!(str_at(grade, "/grade"), Some("local"), "{grade}");
    assert_eq!(
        str_at(grade, "/evidenceKind"),
        Some("checked-proof"),
        "{grade}"
    );
    assert_ne!(ev, model_digest, "{grade}");
    assert_eq!(str_at(grade, "/modelDigest"), Some(model_digest), "{grade}");
    assert_eq!(
        grade.get("meetsProofPolicy"),
        Some(&json!(false)),
        "{grade}"
    );
    Ok((json!(goals), grade.clone()))
}

fn assert_two_links_proved(report: &Value) -> Result<(String, String, Value)> {
    let row = object_row(report, REQUEST)?;
    assert_eq!(str_at(row, "/status"), Some("checked-proof"), "{row}");
    assert!(row.get("preservation").is_none(), "{row}");
    assert_eq!(row.get("laws"), Some(&json!(LAWS)), "{row}");
    assert_eq!(row.get("writers"), Some(&json!(WRITERS)), "{row}");
    assert_eq!(row.get("boundaries"), Some(&json!([])), "{row}");
    assert_eq!(row.get("inheritedLaws"), Some(&json!({})), "{row}");
    let digests = row
        .get("modelDigests")
        .and_then(Value::as_object)
        .ok_or("modelDigests")?;
    assert!(
        digests.keys().map(String::as_str).eq(LAWS.iter().copied()),
        "{row}"
    );
    let mut model_digests = BTreeMap::new();
    let mut unique_models = BTreeSet::new();
    for law in LAWS {
        let digest = digests
            .get(law)
            .and_then(Value::as_str)
            .ok_or_else(|| format!("missing modelDigest for {law}"))?;
        assert_sha256(digest);
        assert!(
            unique_models.insert(digest),
            "duplicate modelDigest {digest}"
        );
        model_digests.insert(law, digest);
    }
    let a = row.get("analysis").ok_or("analysis")?;
    assert_eq!(str_at(a, "/method"), Some("affine-induction"), "{row}");
    assert_eq!(
        u64_at(a, "/witnessedWriters"),
        Some(u64::try_from(WRITERS.len())?),
        "{row}"
    );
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
    assert_writer_matrix(row, a)?;
    let all_goals = arr_at(report, "/obligations/goals")?;
    let all_grades = arr_at(report, "/grades/grades")?;
    let mut law_goals = Vec::with_capacity(LAWS.len());
    let mut law_grades = Vec::with_capacity(LAWS.len());
    for law in LAWS {
        let digest = model_digests
            .get(law)
            .copied()
            .ok_or_else(|| format!("missing modelDigest for {law}"))?;
        let (goals, grade) = assert_law_goals_and_grade(all_goals, all_grades, law, digest)?;
        law_goals.push(goals);
        law_grades.push(grade);
    }
    let receipt = str_at(report, "/receiptSha256").ok_or("receiptSha256")?;
    assert_sha256(receipt);
    Ok((
        receipt.to_owned(),
        binding.to_owned(),
        json!([row, law_goals, law_grades]),
    ))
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
