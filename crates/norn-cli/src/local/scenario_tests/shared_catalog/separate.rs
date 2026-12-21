mod conditional;
mod metadata;
mod settings;
mod two_links;

use std::error::Error;

use serde_json::{Value, json};

use super::catalog_proof::{ENTRY_LAWS, assert_catalog_entry_proved};
use super::classification::{
    arr_at, assert_classification_proved, assert_sha256, object_row, str_at, u64_at,
};
use super::customization::{
    CLASSIFICATION, CLASSIFICATION_WRITERS, ENTRY_WRITERS, assert_not_full_grade,
    object_preservation, replace_once,
};
use super::{CATALOG_TS, TempWorkspace};
use crate::authoring::CommandOutput;
use crate::red_team::intent_tests::check_entry;
use crate::{CheckArgs, run_check_args_with_boundary};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

const CATALOG_BINDINGS: &str =
    include_str!("../../../../../../packs/business-catalog/catalog.d.ts");
const REQUEST: &str = "dispatch.Request";
const LAW: &str = "dispatch.category_code_matches";
const WRITER: &str = "dispatch.open_request";
const WRITERS: [&str; 1] = [WRITER];

const DISPATCH_TS: &str = r#"import { Norn, T } from "@norn/authoring/v2"
export const dispatch = Norn.domain({ namespace: "dispatch", version: "1.0.0", timezone: "UTC", scope: ["org", "environment"], access: "dispatch.ops" })
export const Request = Norn.object(dispatch, { name: "Request", implements: ["core.Process"], properties: { category_code: T.text({ maxBytes: 64 }) }, links: { category: T.link("catalog.Classification", "one") } })
export const categoryCodeMatches = Norn.law(dispatch, { id: "category_code_matches", on: Request, invariant: (row) => row.category_code === row.category.code })
export const InactiveCategory = Norn.refusal(dispatch, { code: "inactive_category" })
export const openRequest = Norn.action(dispatch, { id: "open_request", pins: { category: "catalog.Classification" }, produces: { request: Request }, refusal: [InactiveCategory], decide: (ctx) => ({ refuse: [Norn.refuseIf(!ctx.category.active, InactiveCategory)], write: { request: { category_code: ctx.category.code, category: ctx.category } } }) })
export const ops = Norn.access(dispatch, { id: "ops", roles: ["dispatcher"], grants: { dispatcher: [openRequest] } })"#;

fn receipt_hash(report: &Value) -> Result<&str> {
    let receipt = str_at(report, "/receiptSha256").ok_or("receiptSha256")?;
    assert!(
        receipt.len() == 64 && receipt.bytes().all(|b| matches!(b,b'0'..=b'9'|b'a'..=b'f')),
        "{receipt}"
    );
    Ok(receipt)
}

fn check_project(roots: &[&str], dispatch_source: &str) -> Result<CommandOutput> {
    let ws = TempWorkspace::new("shared-catalog-separate")?;
    let manifest = json!({"format":"norn-project/1","name":"separate-catalog","sources":roots,"scope":{"orgId":"org_demo","environmentId":"dev"}});
    ws.write("norn.json", &manifest.to_string())?;
    if roots.contains(&"catalog") {
        ws.write("catalog/catalog.ts", CATALOG_TS)?;
        ws.write("catalog/catalog.d.ts", CATALOG_BINDINGS)?;
    }
    ws.write("dispatch/request.ts", dispatch_source)?;
    let mut args = CheckArgs::default();
    args.artifact_input.foundation.foundation = true;
    args.output.format = crate::check_render::CheckFormat::Json;
    Ok(run_check_args_with_boundary(&args, Some(ws.path()), Some(args.output_format())).output)
}

fn check_with_catalog(roots: &[&str], dispatch_source: &str) -> Result<Value> {
    let out = check_project(roots, dispatch_source)?;
    assert_eq!(out.exit_code, 0, "{roots:?}: {out:?}");
    let report: Value = serde_json::from_str(&out.stdout)?;
    assert_classification_proved(&report, &CLASSIFICATION_WRITERS)?;
    assert_catalog_entry_proved(&report, &ENTRY_WRITERS, &ENTRY_LAWS)?;
    Ok(report)
}

fn check_rejected(roots: &[&str], dispatch_source: &str) -> Result<Value> {
    let out = check_project(roots, dispatch_source)?;
    assert_eq!(out.exit_code, 1, "{roots:?}: {out:?}");
    assert!(!out.stdout.contains("checked-proof"), "{out:?}");
    Ok(serde_json::from_str(&out.stdout)?)
}

fn assert_request_proved(report: &Value) -> Result<(String, Value)> {
    let row = object_row(report, REQUEST)?;
    assert!(str_at(row, "/status") == Some("checked-proof") && row.get("preservation").is_none());
    assert_eq!(row.get("laws"), Some(&json!([LAW])), "{row}");
    assert_eq!(row.get("writers"), Some(&json!(WRITERS)), "{row}");
    assert_eq!(row.get("boundaries"), Some(&json!([])), "{row}");
    assert_eq!(row.get("inheritedLaws"), Some(&json!({})), "{row}");
    let digest = str_at(row, &format!("/modelDigests/{LAW}")).ok_or("modelDigest")?;
    assert_sha256(digest);
    assert_eq!(row.get("modelDigests"), Some(&json!({ LAW: digest })));
    let a = row.get("analysis").ok_or("analysis")?;
    assert_eq!(str_at(a, "/method"), Some("affine-induction"));
    assert_eq!(u64_at(a, "/witnessedWriters"), Some(1));
    assert_eq!(a.get("linkedFields"), Some(&json!(["code"])), "{row}");
    let pin = a.get("pinnedRecord").ok_or("pinnedRecord")?;
    let binding = str_at(pin, "/bindingDigest").ok_or("bindingDigest")?;
    assert_sha256(binding);
    let want = json!({"objectType":CLASSIFICATION,"link":"category","bindingDigest":binding});
    assert_eq!(pin, &want, "{row}");
    let certs = a.get("writerCertificates").and_then(Value::as_object);
    let certs = certs.ok_or("certs")?;
    assert!(certs.keys().map(String::as_str).eq(WRITERS));
    let cert = certs.get(WRITER).and_then(|m| m.get(LAW)).ok_or("cert")?;
    assert_sha256(str_at(cert, "/certificate").ok_or("certificate")?);
    assert!(u64_at(cert, "/branches").is_some_and(|n| n > 0), "{cert}");
    let is_law = |g: &&Value| str_at(g, "/subject") == Some(LAW);
    let goals: Vec<_> = arr_at(report, "/obligations/goals")?
        .iter()
        .filter(is_law)
        .collect();
    let pairs: Vec<_> = goals
        .iter()
        .map(|g| (str_at(g, "/kind"), str_at(g, "/assessment")))
        .collect();
    assert_eq!(pairs.len(), 2, "{pairs:?}");
    assert!(pairs.contains(&(Some("non_vacuity"), Some("witnessed"))));
    assert!(pairs.contains(&(Some("initialization"), Some("checked-proof"))));
    let is_mem = |g: &&Value| str_at(g, "/member") == Some(LAW);
    let grades = arr_at(report, "/grades/grades")?;
    let grade = grades.iter().find(is_mem).ok_or("grade")?;
    let ev = str_at(grade, "/evidenceDigest").ok_or("evidenceDigest")?;
    assert_sha256(ev);
    assert!(str_at(grade, "/grade") == Some("local") && ev != digest);
    assert_eq!(str_at(grade, "/evidenceKind"), Some("checked-proof"));
    assert_eq!(str_at(grade, "/modelDigest"), Some(digest), "{grade}");
    assert_eq!(grade.get("meetsProofPolicy"), Some(&json!(false)));
    Ok((receipt_hash(report)?.to_owned(), json!([row, goals, grade])))
}

#[test]
fn separate_root_proves_linked_classification_code_in_both_orders() -> Result<()> {
    let mut prior = None;
    for roots in [["catalog", "dispatch"], ["dispatch", "catalog"]] {
        let current = assert_request_proved(&check_with_catalog(&roots, DISPATCH_TS)?)?;
        assert_eq!(prior.get_or_insert_with(|| current.clone()), &current);
    }
    Ok(())
}

#[test]
fn separate_root_withdraws_proof_on_wrong_copy_bad_field_or_missing_catalog() -> Result<()> {
    let wrong = replace_once(DISPATCH_TS, "ctx.category.code", "ctx.category.scheme");
    let report = check_with_catalog(&["dispatch", "catalog"], &wrong)?;
    let row = object_row(&report, REQUEST)?;
    let a = row.get("analysis").ok_or("analysis")?;
    assert!(a.get("linkedFields").is_none() && a.get("pinnedRecord").is_none());
    assert!(a.get("writerCertificates").is_none() && a.get("witnessedWriters").is_none());
    assert!(str_at(a, "/reason").is_some_and(|r| !r.trim().is_empty()));
    let entry = object_preservation(&report, REQUEST)?.get(LAW).ok_or(LAW)?;
    assert!(check_entry(entry, &WRITERS, false)?.is_none(), "{entry}");
    assert_not_full_grade(&report, LAW)?;
    let is_name = |d: &Value| str_at(d, "/code") == Some("NORN-V2-NAME");
    let has_diag = |f: &Value| arr_at(f, "/diagnostics").is_ok_and(|ds| ds.iter().any(is_name));
    let is_req = |f: &Value| str_at(f, "/file").is_some_and(|p| p.ends_with("dispatch/request.ts"));
    for needle in ["ctx.category.code", "row.category.code"] {
        let bad = replace_once(DISPATCH_TS, needle, &needle.replace("code", "missing"));
        let doc = check_rejected(&["catalog", "dispatch"], &bad)?;
        let fails = arr_at(&doc, "/failures")?;
        assert!(fails.iter().any(|f| is_req(f) && has_diag(f)), "{doc}");
    }
    let doc = check_rejected(&["dispatch"], DISPATCH_TS)?;
    let is_miss = |d: &Value| {
        str_at(d, "/code") == Some("object_type.validation.unknown_link_target")
            && str_at(d, "/artifactId") == Some("dispatch.Request.entity")
            && str_at(d, "/span/pointer") == Some("/payload/objectType/links/0/target")
            && str_at(d, "/remediation") == Some("resolve_dependency")
            && str_at(d, "/message")
                == Some("link target 'catalog.Classification' names no object type or interface")
    };
    let diags = arr_at(&doc, "/diagnostics/diagnostics")?;
    assert!(diags.iter().any(is_miss), "{doc}");
    Ok(())
}
