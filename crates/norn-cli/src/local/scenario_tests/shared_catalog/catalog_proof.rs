use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;

use serde_json::{Value, json};

use super::CATALOG_TS;
use super::classification::{
    arr_at, assert_classification_proved, assert_sha256, object_row, str_at, u64_at,
};
use super::customization::{
    CATALOG_ENTRY, CLASSIFICATION, CLASSIFICATION_WRITERS, CODE_PRESENT, ENTRY_WRITERS,
    INVENTORY_MATCHES_KIND, assert_not_full_grade, check_report, object_preservation, replace_once,
};
use crate::red_team::intent_tests::check_entry;

type Result<T> = std::result::Result<T, Box<dyn Error>>;

pub(super) const ENTRY_LAWS: [&str; 2] = [CODE_PRESENT, INVENTORY_MATCHES_KIND];

pub(super) struct CatalogEntryProof {
    pub(super) model_digests: BTreeMap<String, String>,
    pub(super) binding_digest: String,
}

fn with_inactive_only_category() -> String {
    let created = replace_once(CATALOG_TS, "active: ctx.input.active,", "active: false,");
    replace_once(
        &created,
        "{ active: ctx.input.active }",
        "{ active: false }",
    )
}

pub(super) fn assert_catalog_entry_proved(
    report: &Value,
    writers: &[&str],
    laws: &[&str],
) -> Result<CatalogEntryProof> {
    let row = object_row(report, CATALOG_ENTRY)?;
    assert_eq!(str_at(row, "/status"), Some("checked-proof"), "{row}");
    assert_eq!(row.get("laws"), Some(&json!(laws)), "{row}");
    assert_eq!(row.get("writers"), Some(&json!(writers)), "{row}");
    assert_eq!(row.get("inheritedLaws"), Some(&json!({})), "{row}");
    assert!(row.get("preservation").is_none(), "{row}");
    let digests = row
        .get("modelDigests")
        .and_then(Value::as_object)
        .ok_or("missing modelDigests")?;
    assert_eq!(digests.len(), laws.len(), "{row}");
    let mut model_digests = BTreeMap::new();
    let mut unique = BTreeSet::new();
    for &law in laws {
        let digest = digests
            .get(law)
            .and_then(Value::as_str)
            .ok_or_else(|| format!("missing modelDigest for {law}"))?;
        assert_sha256(digest);
        assert!(
            unique.insert(digest),
            "duplicate modelDigest {digest} in {row}"
        );
        model_digests.insert(law.to_owned(), digest.to_owned());
    }
    assert_eq!(
        str_at(row, "/analysis/method"),
        Some("affine-induction"),
        "{row}"
    );
    assert_eq!(
        u64_at(row, "/analysis/witnessedWriters"),
        Some(u64::try_from(writers.len())?),
        "{row}"
    );
    let pinned = row
        .pointer("/analysis/pinnedRecord")
        .ok_or("missing pinnedRecord")?;
    let binding_digest =
        str_at(pinned, "/bindingDigest").ok_or("missing pinnedRecord.bindingDigest")?;
    assert_sha256(binding_digest);
    assert_eq!(
        pinned,
        &json!({
            "objectType": CLASSIFICATION,
            "link": "category",
            "bindingDigest": binding_digest,
        }),
        "{row}"
    );
    let certs = row
        .pointer("/analysis/writerCertificates")
        .and_then(Value::as_object)
        .ok_or("missing writerCertificates")?;
    assert!(
        certs.keys().map(String::as_str).eq(writers.iter().copied()),
        "{row}"
    );
    for &writer in writers {
        let map = certs
            .get(writer)
            .and_then(Value::as_object)
            .ok_or_else(|| format!("missing certificate map for {writer}"))?;
        assert!(
            map.keys().map(String::as_str).eq(laws.iter().copied()),
            "{writer}: {map:?}"
        );
        for &law in laws {
            let cert = map
                .get(law)
                .ok_or_else(|| format!("missing certificate for {writer}/{law}"))?;
            assert_sha256(str_at(cert, "/certificate").ok_or("missing certificate")?);
            assert!(u64_at(cert, "/branches").is_some_and(|n| n > 0), "{cert}");
            let observations = u64_at(cert, "/textObservations");
            assert!(observations.is_some(), "{cert}");
            if law == CODE_PRESENT {
                assert!(observations.is_some_and(|n| n > 0), "{cert}");
            }
        }
    }
    let goals = arr_at(report, "/obligations/goals")?;
    let grades = arr_at(report, "/grades/grades")?;
    for &law in laws {
        let digest = model_digests
            .get(law)
            .ok_or_else(|| format!("missing modelDigest for {law}"))?;
        let law_goals: Vec<&Value> = goals
            .iter()
            .filter(|g| str_at(g, "/subject") == Some(law))
            .collect();
        assert_eq!(
            law_goals.len(),
            writers.len().saturating_add(1),
            "{law}: {law_goals:?}"
        );
        assert!(law_goals.iter().any(|g| {
            str_at(g, "/kind") == Some("non_vacuity")
                && str_at(g, "/assessment") == Some("witnessed")
        }));
        for (kind, count) in [
            ("initialization", 1),
            ("preservation", writers.len().saturating_sub(1)),
        ] {
            let proved = law_goals
                .iter()
                .filter(|g| {
                    str_at(g, "/kind") == Some(kind)
                        && str_at(g, "/assessment") == Some("checked-proof")
                })
                .count();
            assert_eq!(proved, count, "{law}: {law_goals:?}");
        }
        let grade = grades
            .iter()
            .find(|g| str_at(g, "/member") == Some(law))
            .ok_or_else(|| format!("missing grade for {law}"))?;
        assert_eq!(str_at(grade, "/grade"), Some("local"), "{grade}");
        assert_eq!(
            str_at(grade, "/evidenceKind"),
            Some("checked-proof"),
            "{grade}"
        );
        let evidence = str_at(grade, "/evidenceDigest").ok_or("missing evidenceDigest")?;
        assert_sha256(evidence);
        assert_ne!(evidence, digest.as_str(), "{grade}");
        assert_eq!(
            str_at(grade, "/modelDigest"),
            Some(digest.as_str()),
            "{grade}"
        );
        assert_eq!(
            grade.get("meetsProofPolicy"),
            Some(&json!(false)),
            "{grade}"
        );
    }
    Ok(CatalogEntryProof {
        model_digests,
        binding_digest: binding_digest.to_owned(),
    })
}

pub(super) fn assert_catalog_entry_partial(
    report: &Value,
    writers: &[&str],
    laws: &[(&str, bool)],
) -> Result<()> {
    let row = object_row(report, CATALOG_ENTRY)?;
    let law_ids: Vec<&str> = laws.iter().map(|(law, _)| *law).collect();
    assert_eq!(row.get("laws"), Some(&json!(law_ids)), "{row}");
    assert_eq!(row.get("writers"), Some(&json!(writers)), "{row}");
    assert_eq!(row.get("inheritedLaws"), Some(&json!({})), "{row}");
    assert!(
        str_at(row, "/analysis/reason").is_some_and(|why| !why.is_empty()),
        "{row}"
    );
    assert!(row.pointer("/analysis/witnessedWriters").is_none(), "{row}");
    assert!(
        row.pointer("/analysis/writerCertificates").is_none(),
        "{row}"
    );
    assert!(row.pointer("/analysis/pinnedRecord").is_none(), "{row}");
    let rules = object_preservation(report, CATALOG_ENTRY)?;
    let map = rules
        .as_object()
        .ok_or("missing CatalogEntry preservation map")?;
    assert_eq!(map.len(), laws.len(), "{rules}");
    for &(law, proved) in laws {
        let entry = map
            .get(law)
            .ok_or_else(|| format!("missing {law} in {rules}"))?;
        let digest = check_entry(entry, writers, proved)?;
        assert_eq!(digest.is_some(), proved, "{law}: {entry}");
        assert_not_full_grade(report, law)?;
    }
    Ok(())
}

#[test]
fn inactive_only_category_revokes_catalog_entry_full_proof() -> Result<()> {
    let report = check_report(&with_inactive_only_category())?;
    assert_classification_proved(&report, &CLASSIFICATION_WRITERS)?;
    assert_catalog_entry_partial(
        &report,
        &ENTRY_WRITERS,
        &[(CODE_PRESENT, true), (INVENTORY_MATCHES_KIND, true)],
    )
}
