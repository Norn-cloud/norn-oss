use std::error::Error;

use norn_ir::v2::core::CoreProgram;
use norn_ir::v2::ty::CoreType;
use serde_json::{Value, json};

use super::catalog_proof::{ENTRY_LAWS, assert_catalog_entry_partial, assert_catalog_entry_proved};
use super::customization::{
    CLASSIFICATION, CLASSIFICATION_WRITERS, CODE_PRESENT, ENTRY_WRITERS, IDENTITY_PRESENT,
    INVENTORY_MATCHES_KIND, assert_not_full_grade, check_report, object_preservation, replace_once,
};
use super::{CATALOG_TS, TempWorkspace};
use crate::authoring::base_packs::foundation_artifacts_json;
use crate::red_team::intent_tests::check_entry;
use crate::{CheckArgs, run_check_args_with_boundary};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

const REKEY_WRITERS: [&str; 3] = [
    "catalog.create_category",
    "catalog.rekey_category",
    "catalog.set_category_active",
];

pub(super) fn str_at<'a>(value: &'a Value, path: &str) -> Option<&'a str> {
    value.pointer(path).and_then(Value::as_str)
}

pub(super) fn u64_at(value: &Value, path: &str) -> Option<u64> {
    value.pointer(path).and_then(Value::as_u64)
}

pub(super) fn arr_at<'a>(value: &'a Value, path: &str) -> Result<&'a [Value]> {
    value
        .pointer(path)
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .ok_or_else(|| format!("missing {path}").into())
}

fn with_rekey(guarded: bool) -> String {
    let (refusal, refuse) = if guarded {
        (
            " refusal: [BlankCode],",
            " refuse: [Norn.refuseIf(E.len(E.trim(ctx.input.code)) === 0, BlankCode)],",
        )
    } else {
        ("", "")
    };
    let action = format!(
        "\nexport const rekeyCategory = Norn.action(catalog, {{ id: \"rekey_category\", pins: {{ category: Classification }},{refusal} input: {{ code: Classification.properties.code, label: Classification.properties.label }}, decide: (ctx) => ({{{refuse} write: {{ category: {{ code: ctx.input.code, label: ctx.input.label }} }} }}) }})\nexport const editor = "
    );
    let added = replace_once(CATALOG_TS, "export const editor = ", &action);
    replace_once(
        &added,
        ", activateEntry]",
        ", activateEntry, rekeyCategory]",
    )
}

fn check_report_with_parent(
    source: &str,
    mutate: impl FnOnce(&mut Value) -> Result<()>,
) -> Result<Value> {
    let mut base: Vec<Value> = serde_json::from_str(foundation_artifacts_json())?;
    let parent = base
        .iter_mut()
        .find(|item| item.get("artifactId") == Some(&json!("core.TaxonomyTerm.entity")))
        .ok_or("missing core.TaxonomyTerm.entity")?;
    mutate(parent)?;
    let ws = TempWorkspace::new("catalog-classification-parent")?;
    let mut args = CheckArgs::default();
    args.output.format = crate::check_render::CheckFormat::Json;
    args.source_input.source = Some(ws.write("catalog.ts", source)?);
    args.artifact_input.context =
        Some(ws.write("context.json", &json!({ "base": base }).to_string())?);
    args.scope.org = Some("org_demo".into());
    args.scope.env = Some("dev".into());
    let out = run_check_args_with_boundary(&args, None, Some(args.output_format())).output;
    assert_eq!(out.exit_code, 0, "{} {}", out.stdout, out.stderr);
    Ok(serde_json::from_str(&out.stdout)?)
}

pub(super) fn object_row<'a>(report: &'a Value, object_type: &str) -> Result<&'a Value> {
    arr_at(report, "/obligations/intent/objects")?
        .iter()
        .find(|row| str_at(row, "/objectType") == Some(object_type))
        .ok_or_else(|| format!("missing {object_type} row").into())
}

pub(super) fn assert_sha256(digest: &str) {
    let hex = digest.strip_prefix("sha256:").unwrap_or("");
    assert!(
        hex.len() == 64 && hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')),
        "{digest}"
    );
}

fn assert_catalog_entry_partial_default(report: &Value) -> Result<()> {
    assert_catalog_entry_partial(
        report,
        &ENTRY_WRITERS,
        &[(CODE_PRESENT, true), (INVENTORY_MATCHES_KIND, true)],
    )
}

pub(super) fn assert_classification_proved(report: &Value, writers: &[&str]) -> Result<String> {
    let row = object_row(report, CLASSIFICATION)?;
    assert_eq!(str_at(row, "/status"), Some("checked-proof"), "{row}");
    assert_eq!(row.get("laws"), Some(&json!([IDENTITY_PRESENT])), "{row}");
    assert_eq!(row.get("writers"), Some(&json!(writers)), "{row}");
    assert_eq!(row.get("inheritedLaws"), Some(&json!({})), "{row}");
    assert!(row.get("preservation").is_none(), "{row}");
    let digests = row
        .get("modelDigests")
        .and_then(Value::as_object)
        .ok_or("missing modelDigests")?;
    assert_eq!(digests.len(), 1, "{row}");
    let digest = digests
        .get(IDENTITY_PRESENT)
        .and_then(Value::as_str)
        .ok_or("missing modelDigest")?;
    assert_sha256(digest);
    assert_eq!(str_at(row, "/analysis/method"), Some("affine-induction"));
    assert_eq!(
        u64_at(row, "/analysis/witnessedWriters"),
        Some(u64::try_from(writers.len())?)
    );
    let certs = row
        .pointer("/analysis/writerCertificates")
        .and_then(Value::as_object)
        .ok_or("missing writerCertificates")?;
    assert!(certs.keys().map(String::as_str).eq(writers.iter().copied()));
    for &writer in writers {
        let cert = certs
            .get(writer)
            .and_then(|map| map.get(IDENTITY_PRESENT))
            .ok_or_else(|| format!("missing certificate for {writer}"))?;
        assert_sha256(str_at(cert, "/certificate").ok_or("missing certificate")?);
        assert!(u64_at(cert, "/branches").is_some_and(|n| n > 0), "{cert}");
        assert!(
            u64_at(cert, "/textObservations").is_some_and(|n| n > 0),
            "{cert}"
        );
    }
    let law_goals: Vec<&Value> = arr_at(report, "/obligations/goals")?
        .iter()
        .filter(|g| str_at(g, "/subject") == Some(IDENTITY_PRESENT))
        .collect();
    assert_eq!(law_goals.len(), writers.len().saturating_add(1));
    assert!(law_goals.iter().any(|g| {
        str_at(g, "/kind") == Some("non_vacuity") && str_at(g, "/assessment") == Some("witnessed")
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
        assert_eq!(proved, count, "{law_goals:?}");
    }
    let grade = arr_at(report, "/grades/grades")?
        .iter()
        .find(|g| str_at(g, "/member") == Some(IDENTITY_PRESENT))
        .ok_or("missing grade for identity_present")?;
    assert_eq!(str_at(grade, "/grade"), Some("local"), "{grade}");
    assert_eq!(str_at(grade, "/evidenceKind"), Some("checked-proof"));
    let evidence = str_at(grade, "/evidenceDigest").ok_or("missing evidenceDigest")?;
    assert_sha256(evidence);
    assert_ne!(evidence, digest, "{grade}");
    assert_eq!(str_at(grade, "/modelDigest"), Some(digest), "{grade}");
    assert_eq!(grade.get("meetsProofPolicy"), Some(&json!(false)));
    Ok(digest.to_owned())
}

#[test]
fn classification_and_catalog_entry_prove_with_checked_proof() -> Result<()> {
    let report = check_report(CATALOG_TS)?;
    assert_classification_proved(&report, &CLASSIFICATION_WRITERS)?;
    assert_catalog_entry_proved(&report, &ENTRY_WRITERS, &ENTRY_LAWS)?;
    Ok(())
}

#[test]
fn editable_rekey_writer_preserves_or_revokes_classification_full_proof() -> Result<()> {
    let base = check_report(CATALOG_TS)?;
    let base_digest = assert_classification_proved(&base, &CLASSIFICATION_WRITERS)?;
    let base_entry = assert_catalog_entry_proved(&base, &ENTRY_WRITERS, &ENTRY_LAWS)?;
    let guarded = check_report(&with_rekey(true))?;
    let rekey_digest = assert_classification_proved(&guarded, &REKEY_WRITERS)?;
    assert_ne!(rekey_digest, base_digest);
    let rekey_entry = assert_catalog_entry_proved(&guarded, &ENTRY_WRITERS, &ENTRY_LAWS)?;
    assert_ne!(rekey_entry.binding_digest, base_entry.binding_digest);
    for law in ENTRY_LAWS {
        assert_ne!(
            rekey_entry.model_digests.get(law),
            base_entry.model_digests.get(law),
            "{law}"
        );
    }

    let unguarded = check_report(&with_rekey(false))?;
    assert_eq!(
        object_row(&unguarded, CLASSIFICATION)?.get("writers"),
        Some(&json!(REKEY_WRITERS))
    );
    let rules = object_preservation(&unguarded, CLASSIFICATION)?;
    let entry = rules.get(IDENTITY_PRESENT).ok_or(IDENTITY_PRESENT)?;
    assert!(check_entry(entry, &REKEY_WRITERS, false)?.is_none());
    assert_not_full_grade(&unguarded, IDENTITY_PRESENT)?;
    assert_catalog_entry_partial_default(&unguarded)
}

#[test]
fn invalid_parent_metadata_prevents_classification_full_proof() -> Result<()> {
    let required_link = check_report_with_parent(CATALOG_TS, |parent| {
        let link = parent
            .pointer_mut("/payload/objectType/links")
            .and_then(Value::as_array_mut)
            .ok_or("missing parent links")?
            .iter_mut()
            .find(|item| str_at(item, "/id") == Some("parent"))
            .ok_or("missing parent link")?;
        link.get_mut("cardinality")
            .and_then(Value::as_object_mut)
            .ok_or("missing parent link cardinality")?
            .insert("required".to_owned(), json!(true));
        Ok(())
    })?;
    let computed_field = check_report_with_parent(CATALOG_TS, |parent| {
        let computed = CoreProgram::direct_read("self", "code", CoreType::Text { max_bytes: 64 });
        parent
            .pointer_mut("/payload/objectType/properties")
            .and_then(Value::as_array_mut)
            .ok_or("missing parent properties")?
            .push(json!({"id": "display_key", "type": {"kind": "text"}, "computed": computed}));
        Ok(())
    })?;
    for (report, reason) in [
        (
            required_link,
            "row proofs require untouched optional inherited links, found core.TaxonomyTerm.parent",
        ),
        (
            computed_field,
            "unsupported computed parent field display_key",
        ),
    ] {
        let row = object_row(&report, CLASSIFICATION)?;
        assert_eq!(str_at(row, "/status"), Some("unknown"), "{row}");
        assert!(
            str_at(row, "/analysis/reason").is_some_and(|why| why.contains(reason)),
            "{row}"
        );
        assert_eq!(row.get("modelDigests"), Some(&json!({})), "{row}");
        assert_eq!(
            row.get("writers"),
            Some(&json!(CLASSIFICATION_WRITERS)),
            "{row}"
        );
        assert_not_full_grade(&report, IDENTITY_PRESENT)?;
        assert_catalog_entry_partial_default(&report)?;
    }
    Ok(())
}
