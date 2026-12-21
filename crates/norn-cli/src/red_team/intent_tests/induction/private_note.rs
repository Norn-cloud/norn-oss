use serde_json::{Value, json};

use super::{
    BASE_GUARD, FORCE_WRITER, Result, assert_checked_proof, assert_unproved, check, counter_object,
    counter_source,
};

const WRITERS: [&str; 3] = ["cap.annotate", "cap.record", "cap.seed"];
const NOTE_TY: &str = "T.text({ maxBytes: 48 })";
const DECIMAL_TY: &str = r#"T.decimal({ scale: 2, lo: "0.00", hi: "100.00" })"#;
const INVERTED_GUARD: &str = "Norn.refuseIf(ctx.input.amount < ctx.row.limit, overLimit)";

fn replace_once(source: &str, from: &str, to: &str) -> String {
    assert_eq!(source.matches(from).count(), 1, "expected unique {from}");
    source.replacen(from, to, 1)
}

fn marked_counter_source(
    field: &str,
    marking_id: &str,
    field_ty: &str,
    guard: Option<&str>,
    with_force: bool,
) -> String {
    let annotate = format!(
        r#"export const annotate = Norn.action(cap, {{
  id: "annotate",
  pins: {{ row: Counter }},
  input: {{ {field}: {field_ty} }},
  decide: ctx => ({{
    write: {{ row: {{ {field}: ctx.input.{field} }} }},
  }}),
}})"#
    );
    let mut source = counter_source(guard, Some(("annotate", &annotate)), false);
    source = replace_once(&source, "import { Norn, T }", "import { Norn, T, marking }");
    source = replace_once(
        &source,
        "limit: T.int({ lo: 0, hi: 1000000 }),",
        &format!(
            "limit: T.int({{ lo: 0, hi: 1000000 }}),\n    {field}: marking(\"{marking_id}\", {field_ty}),"
        ),
    );
    source = replace_once(
        &source,
        "input: { amount: Counter.properties.limit },",
        &format!("input: {{ amount: Counter.properties.limit, {field}: {field_ty} }},"),
    );
    source = replace_once(
        &source,
        "write: { row: { used: ctx.input.amount, limit: ctx.input.amount } },",
        &format!(
            "write: {{ row: {{ used: ctx.input.amount, limit: ctx.input.amount, {field}: ctx.input.{field} }} }},"
        ),
    );
    let (extra_decl, granted) = if with_force {
        (
            format!("{FORCE_WRITER}\n\nexport const access ="),
            "seed, record, annotate, force",
        )
    } else {
        ("export const access =".to_owned(), "seed, record, annotate")
    };
    source = replace_once(&source, "export const access =", &extra_decl);
    replace_once(
        &source,
        "grants: { writer: [seed, record, annotate] },",
        &format!(
            "grants: {{ writer: [{granted}] }},\n  reveal: {{ auditor: [\"{marking_id}\"] }},"
        ),
    )
}

fn assert_proved(
    source: &str,
    field: &str,
    marking_id: &str,
    extra_hidden: &[&str],
) -> Result<String> {
    assert!(!source.contains(&format!("Counter.properties.{field}")));
    let digest = assert_checked_proof(source, false, &WRITERS)?;
    let report = check(source, true)?;
    let object = counter_object(&report)?;
    assert_eq!(object["laws"], json!(["cap.bounded"]));
    assert_eq!(
        object.pointer("/analysis/writeOnlyFieldCount"),
        Some(&json!(1))
    );
    assert!(object.pointer("/analysis/fuelWitness").is_none());
    assert_eq!(
        report.pointer("/obligations/intent/records"),
        Some(&json!([]))
    );
    assert_eq!(
        object.pointer("/analysis/checkedFields"),
        Some(&json!(["limit", "used"]))
    );
    assert_eq!(
        object.pointer("/analysis/omittedRefusals"),
        Some(&json!({}))
    );
    assert!(object.pointer("/analysis/storageCertificates").is_none());
    for writer in WRITERS {
        let cert = object
            .pointer(&format!(
                "/analysis/writerCertificates/{writer}/cap.bounded"
            ))
            .and_then(Value::as_object)
            .ok_or("missing writer certificate")?;
        assert_eq!(cert.len(), 3);
        assert_eq!(cert.get("textObservations"), Some(&json!(0)));
    }
    let analysis = object["analysis"].to_string();
    for hidden in [field, marking_id]
        .into_iter()
        .chain(extra_hidden.iter().copied())
    {
        assert!(
            !analysis.contains(hidden),
            "{hidden} leaked into {analysis}"
        );
    }
    Ok(digest)
}

#[test]
fn marked_text_metadata_proves_public_law_and_tracks_metadata_grant_and_input() -> Result<()> {
    let base = marked_counter_source("note", "cap.audit_note", NOTE_TY, Some(BASE_GUARD), false);
    let base_digest = assert_proved(&base, "note", "cap.audit_note", &[])?;

    assert_eq!(base.matches("maxBytes: 48").count(), 3);
    let narrower = base.replace("maxBytes: 48", "maxBytes: 40");
    assert_ne!(narrower, base);
    assert_ne!(
        assert_proved(&narrower, "note", "cap.audit_note", &[])?,
        base_digest
    );

    assert_eq!(base.matches("cap.audit_note").count(), 2);
    let remarked = base.replace("cap.audit_note", "cap.review_note");
    assert_ne!(remarked, base);
    assert_ne!(
        assert_proved(&remarked, "note", "cap.review_note", &["cap.audit_note"])?,
        base_digest
    );

    let labelled = replace_once(
        &base,
        r#"name: "Counter","#,
        r#"name: "Counter", fields: { note: { label: "Audit note" } },"#,
    );
    assert_ne!(
        assert_proved(&labelled, "note", "cap.audit_note", &["Audit note"])?,
        base_digest
    );

    let regranted = replace_once(&base, "auditor:", "reviewer:");
    assert_ne!(
        assert_proved(&regranted, "note", "cap.audit_note", &["reviewer"])?,
        base_digest
    );

    let renamed_input = replace_once(
        &base,
        "input: { note: T.text({ maxBytes: 48 }) },\n  decide: ctx => ({\n    write: { row: { note: ctx.input.note } },",
        "input: { draft: T.text({ maxBytes: 48 }) },\n  decide: ctx => ({\n    write: { row: { note: ctx.input.draft } },",
    );
    assert_ne!(
        assert_proved(&renamed_input, "note", "cap.audit_note", &["draft"])?,
        base_digest
    );

    for broken in [
        replace_once(&base, BASE_GUARD, INVERTED_GUARD),
        marked_counter_source("note", "cap.audit_note", NOTE_TY, None, false),
        marked_counter_source("note", "cap.audit_note", NOTE_TY, Some(BASE_GUARD), true),
    ] {
        assert_ne!(broken, base);
        assert_unproved(&broken, false)?;
    }
    Ok(())
}

#[test]
fn direct_marked_inputs_cannot_also_determine_a_public_update() -> Result<()> {
    let source = marked_counter_source("note", "cap.audit_note", NOTE_TY, Some(BASE_GUARD), false);
    for (assignment, reason) in [
        (
            r#"note: ctx.input.note, used: ctx.input.note === "" ? 0 : ctx.row.used"#,
            "public operations cannot use a marked assignment input",
        ),
        (
            r#"note: "example""#,
            "marked assignments require a direct input",
        ),
    ] {
        let variant = replace_once(
            &source,
            "row: { note: ctx.input.note }",
            &format!("row: {{ {assignment} }}"),
        );
        assert_unproved(&variant, false)?;
        let report = check(&variant, true)?;
        let object = counter_object(&report)?;
        let analysis = &object["analysis"];
        assert!(
            analysis
                .get("reason")
                .and_then(Value::as_str)
                .is_some_and(|why| why.contains(reason)),
            "{analysis}"
        );
        assert!(analysis.get("writeOnlyFieldCount").is_none());
        assert!(analysis.get("fuelWitness").is_none());
        assert!(!analysis.to_string().contains("example"));
    }
    Ok(())
}

#[test]
fn dedicated_money_input_keeps_the_local_currency_source() -> Result<()> {
    let source = marked_counter_source(
        "margin",
        "cap.audit_margin",
        DECIMAL_TY,
        Some(BASE_GUARD),
        false,
    );
    let source = replace_once(
        &source,
        &format!("margin: marking(\"cap.audit_margin\", {DECIMAL_TY}),"),
        r#"currency: T.currency(),
    margin: marking("cap.audit_margin", T.decimal({ scale: 2, lo: "0.00", hi: "100.00", currencySource: { property: "currency" }, additivity: { kind: "non_additive" } })),"#,
    );
    let source = replace_once(
        &source,
        "input: { amount: Counter.properties.limit,",
        "input: { amount: Counter.properties.limit, currency: T.currency(),",
    );
    let source = replace_once(
        &source,
        "used: ctx.input.amount, limit: ctx.input.amount,",
        "used: ctx.input.amount, limit: ctx.input.amount, currency: ctx.input.currency,",
    );
    assert_proved(&source, "margin", "cap.audit_margin", &[])?;
    Ok(())
}

#[test]
fn marked_plain_decimal_metadata_proves_public_law_and_rejects_unsafe_capacity_edit() -> Result<()>
{
    let base = marked_counter_source(
        "margin",
        "cap.audit_margin",
        DECIMAL_TY,
        Some(BASE_GUARD),
        false,
    );
    let base_digest = assert_proved(&base, "margin", "cap.audit_margin", &[])?;

    assert_eq!(base.matches(r#"hi: "100.00""#).count(), 3);
    let widened = base.replace(r#"hi: "100.00""#, r#"hi: "200.00""#);
    assert_ne!(widened, base);
    assert_ne!(
        assert_proved(&widened, "margin", "cap.audit_margin", &[])?,
        base_digest
    );

    let regranted = replace_once(&base, "auditor:", "reviewer:");
    assert_ne!(
        assert_proved(&regranted, "margin", "cap.audit_margin", &["reviewer"])?,
        base_digest
    );

    assert_unproved(&replace_once(&base, BASE_GUARD, INVERTED_GUARD), false)
}
