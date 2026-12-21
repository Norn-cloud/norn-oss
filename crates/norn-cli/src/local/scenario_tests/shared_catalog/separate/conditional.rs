use serde_json::{Value, json};

use super::{
    CATALOG_TS, CLASSIFICATION, CheckArgs, DISPATCH_TS, ENTRY_LAWS, ENTRY_WRITERS, LAW, REQUEST,
    Result, TempWorkspace, assert_catalog_entry_proved, assert_classification_proved,
    assert_not_full_grade, assert_sha256, check_entry, check_with_catalog, object_preservation,
    object_row, replace_once, run_check_args_with_boundary, str_at,
};

const WRITERS: [&str; 2] = ["dispatch.note_request", "dispatch.open_request"];
const NOTE_BODY: &str = "pins: { request: Request }, input: { note: Request.properties.note }, decide: (ctx) => ({ write: { request: { note: ctx.input.note } } })";
const RELINK_BODY: &str = r#"pins: { request: Request, other: "catalog.Classification" }, input: { note: Request.properties.note }, decide: (ctx) => ({ write: { request: { note: ctx.input.note, category: ctx.other } } })"#;
pub(super) const RELABEL_ACTION: &str = r#"export const relabelCategory = Norn.action(catalog, { id: "relabel_category", pins: { category: Classification }, input: { label: Classification.properties.label }, decide: (ctx) => ({ write: { category: { label: ctx.input.label } } }) })"#;
pub(super) const REKEY_ACTION: &str = r#"export const rekeyCategory = Norn.action(catalog, { id: "rekey_category", pins: { category: Classification }, refusal: [BlankCode], input: { code: Classification.properties.code }, decide: (ctx) => ({ refuse: [Norn.refuseIf(E.len(E.trim(ctx.input.code)) === 0, BlankCode)], write: { category: { code: ctx.input.code } } }) })"#;

fn conditional_dispatch() -> String {
    let note_decl = format!(
        "export const noteRequest = Norn.action(dispatch, {{ id: \"note_request\", {NOTE_BODY} }})\nexport const ops = "
    );
    let mut s = replace_once(
        DISPATCH_TS,
        "category_code: T.text({ maxBytes: 64 })",
        "category_code: T.text({ maxBytes: 64 }), note: T.text({ maxBytes: 64 })",
    );
    s = replace_once(
        &s,
        r#"category: "catalog.Classification""#,
        r#"category: "catalog.Classification", other: "catalog.Classification""#,
    );
    s = replace_once(
        &s,
        "category_code: ctx.category.code, category: ctx.category",
        "category_code: ctx.category.code, note: ctx.other.scheme, category: ctx.category",
    );
    s = replace_once(&s, "export const ops = ", &note_decl);
    replace_once(&s, "[openRequest]", "[openRequest, noteRequest]")
}

pub(super) fn check_catalog(action: &str, name: &str, id: &str, dispatch: &str) -> Result<Value> {
    let added = replace_once(
        CATALOG_TS,
        "export const editor = ",
        &format!("{action}\nexport const editor = "),
    );
    let cat = replace_once(
        &added,
        ", activateEntry]",
        &format!(", activateEntry, {name}]"),
    );
    let ws = TempWorkspace::new("shared-catalog-conditional")?;
    let manifest = json!({"format":"norn-project/1","name":"separate-catalog","sources":["catalog","dispatch"],"scope":{"orgId":"org_demo","environmentId":"dev"}});
    ws.write("norn.json", &manifest.to_string())?;
    ws.write("catalog/catalog.ts", &cat)?;
    ws.write("dispatch/request.ts", dispatch)?;
    let mut args = CheckArgs::default();
    args.artifact_input.foundation.foundation = true;
    args.output.format = crate::check_render::CheckFormat::Json;
    let out =
        run_check_args_with_boundary(&args, Some(ws.path()), Some(args.output_format())).output;
    assert_eq!(out.exit_code, 0, "{out:?}");
    let report: Value = serde_json::from_str(&out.stdout)?;
    assert_classification_proved(
        &report,
        &["catalog.create_category", id, "catalog.set_category_active"],
    )?;
    assert_catalog_entry_proved(&report, &ENTRY_WRITERS, &ENTRY_LAWS)?;
    Ok(report)
}

fn assert_conditional(report: &Value, proved: bool) -> Result<Option<(String, String)>> {
    let row = object_row(report, REQUEST)?;
    assert_eq!(row.get("laws"), Some(&json!([LAW])), "{row}");
    assert_eq!(row.get("writers"), Some(&json!(WRITERS)), "{row}");
    let a = row.get("analysis").ok_or("analysis")?;
    assert!(a.get("linkedFields").is_none() && a.get("pinnedRecord").is_none());
    assert!(str_at(a, "/reason").is_some_and(|r| !r.trim().is_empty()));
    let entry = object_preservation(report, REQUEST)?.get(LAW).ok_or(LAW)?;
    let digest = check_entry(entry, &WRITERS, proved)?;
    assert_not_full_grade(report, LAW)?;
    if !proved {
        assert!(entry.get("linkedFields").is_none() && entry.get("pinnedRecord").is_none());
        return Ok(None);
    }
    let digest = digest.ok_or("preservation digest")?;
    assert_sha256(&digest);
    assert_eq!(entry.get("linkedFields"), Some(&json!(["code"])), "{entry}");
    let pin = entry.get("pinnedRecord").ok_or("pinnedRecord")?;
    let binding = str_at(pin, "/bindingDigest").ok_or("bindingDigest")?;
    assert_sha256(binding);
    let want = json!({"objectType": CLASSIFICATION, "link": "category", "bindingDigest": binding});
    assert_eq!(pin, &want, "{entry}");
    Ok(Some((digest, binding.to_owned())))
}

#[test]
fn conditional_linked_law_proves_preservation_without_full_proof_in_both_orders() -> Result<()> {
    let source = conditional_dispatch();
    let mut prior = None;
    for roots in [["catalog", "dispatch"], ["dispatch", "catalog"]] {
        let rep = check_with_catalog(&roots, &source)?;
        let cur = assert_conditional(&rep, true)?.ok_or("proved")?;
        assert_eq!(prior.get_or_insert_with(|| cur.clone()), &cur);
    }
    Ok(())
}

#[test]
fn wrong_peer_changed_copy_or_relink_revokes_conditional_linked_preservation() -> Result<()> {
    let base = conditional_dispatch();
    let cases = [
        ("ctx.category.code", "ctx.other.code"),
        ("ctx.category.code", "ctx.category.scheme"),
        ("note: ctx.input.note", "category_code: ctx.input.note"),
        (NOTE_BODY, RELINK_BODY),
    ];
    for (from, to) in cases {
        let rep = check_with_catalog(&["catalog", "dispatch"], &replace_once(&base, from, to))?;
        assert!(assert_conditional(&rep, false)?.is_none());
    }
    Ok(())
}

#[test]
fn parent_unrelated_edit_updates_binding_while_linked_key_edit_revokes_preservation() -> Result<()>
{
    let src = conditional_dispatch();
    let rep = check_with_catalog(&["catalog", "dispatch"], &src)?;
    let base = assert_conditional(&rep, true)?.ok_or("baseline")?;
    let relabel = check_catalog(
        RELABEL_ACTION,
        "relabelCategory",
        "catalog.relabel_category",
        &src,
    )?;
    let kept = assert_conditional(&relabel, true)?.ok_or("relabel")?;
    assert!(kept.0 != base.0 && kept.1 != base.1);
    let rekey = check_catalog(
        REKEY_ACTION,
        "rekeyCategory",
        "catalog.rekey_category",
        &src,
    )?;
    assert!(assert_conditional(&rekey, false)?.is_none());
    Ok(())
}
