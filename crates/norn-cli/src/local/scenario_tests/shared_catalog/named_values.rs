use std::error::Error;

use serde_json::{Value, json};

use super::customization::{assert_not_full_grade, check_report, object_preservation};
use crate::red_team::intent_tests::check_entry;

type Result<T> = std::result::Result<T, Box<dyn Error>>;

const READING: &str = "measure.Reading";
const RULE: &str = "measure.reading.label_present";
const WRITERS: [&str; 2] = ["measure.create_reading", "measure.set_unit"];
const PROP: &str = "unit_code: Reading.properties.unit_code";

fn s<'a>(v: &'a Value, p: &str) -> Option<&'a str> {
    v.pointer(p).and_then(Value::as_str)
}

fn sha256(d: &str) -> bool {
    let hex = d.strip_prefix("sha256:").unwrap_or("");
    hex.len() == 64 && hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn list<'a>(v: &'a Value, p: &str) -> Result<&'a [Value]> {
    Ok(v.pointer(p).and_then(Value::as_array).ok_or(p)?.as_slice())
}

fn reading(r: &Value) -> Result<&Value> {
    let rows = list(r, "/obligations/intent/objects")?;
    let row = rows.iter().find(|r| s(r, "/objectType") == Some(READING));
    let row = row.ok_or(READING)?;
    assert_eq!(row.get("laws"), Some(&json!([RULE])), "{row}");
    assert_eq!(row.get("writers"), Some(&json!(WRITERS)), "{row}");
    Ok(row)
}

fn reading_source(cu: Option<&str>, uu: Option<&str>) -> String {
    let ci = cu.map_or_else(|| format!("{PROP}, "), |_| String::new());
    let ui = uu.map_or_else(|| format!(" input: {{ {PROP} }},"), |_| String::new());
    let ce = cu.map_or_else(|| "ctx.input.unit_code".to_owned(), |l| format!("{l:?}"));
    let ue = uu.map_or_else(|| "ctx.input.unit_code".to_owned(), |l| format!("{l:?}"));
    format!(
        r#"import {{ E, Norn, T }} from "@norn/authoring/v2"
export const measure = Norn.domain({{ namespace: "measure", version: "1.0.0", timezone: "UTC", scope: ["org", "environment"], access: "measure.editor" }})
export const Reading = Norn.object(measure, {{ name: "Reading", implements: ["core.Process"], properties: {{ unit_code: T.named("ucum.unit_code", T.text({{ maxBytes: 32 }})), label: T.text({{ maxBytes: 32 }}) }}, invariants: {{ label_present: (r) => E.len(E.trim(r.label)) > 0 }} }})
export const BlankLabel = Norn.refusal(measure, {{ code: "blank_label", status: "precondition" }})
export const createReading = Norn.action(measure, {{ id: "create_reading", produces: {{ reading: Reading }}, refusal: [BlankLabel], input: {{ {ci}label: Reading.properties.label }}, decide: (ctx) => ({{ refuse: [Norn.refuseIf(E.len(E.trim(ctx.input.label)) === 0, BlankLabel)], write: {{ reading: {{ unit_code: {ce}, label: ctx.input.label }} }} }}) }})
export const setUnit = Norn.action(measure, {{ id: "set_unit", pins: {{ reading: Reading }},{ui} decide: (ctx) => ({{ write: {{ reading: {{ unit_code: {ue} }} }} }}) }})
export const editor = Norn.access(measure, {{ id: "editor", roles: ["editor"], grants: {{ editor: [createReading, setUnit] }} }})"#
    )
}

fn assert_proved(report: &Value) -> Result<String> {
    let row = reading(report)?;
    assert_eq!(s(row, "/status"), Some("checked-proof"), "{row}");
    assert_eq!(row.get("inheritedLaws"), Some(&json!({})), "{row}");
    assert!(row.get("preservation").is_none(), "{row}");
    let digest = s(row, &format!("/modelDigests/{RULE}")).ok_or("modelDigest")?;
    assert!(sha256(digest), "{digest}");
    let a = row.get("analysis").ok_or("analysis")?;
    assert_eq!(s(a, "/method"), Some("affine-induction"));
    assert_eq!(a.get("witnessedWriters"), Some(&json!(2)));
    let certs = a.get("writerCertificates").and_then(Value::as_object);
    let certs = certs.ok_or("certs")?;
    assert!(certs.keys().map(String::as_str).eq(WRITERS));
    for w in WRITERS {
        let c = certs.get(w).and_then(|m| m.get(RULE)).ok_or(w)?;
        let b = c.get("branches").and_then(Value::as_u64);
        assert!(s(c, "/certificate").is_some_and(sha256), "{c}");
        assert!(b.is_some_and(|n| n > 0), "{c}");
    }
    let own: Vec<_> = list(report, "/obligations/goals")?
        .iter()
        .filter(|g| s(g, "/subject") == Some(RULE))
        .map(|g| (s(g, "/kind"), s(g, "/assessment")))
        .collect();
    assert_eq!(own.len(), 3, "{own:?}");
    assert!(own.contains(&(Some("non_vacuity"), Some("witnessed"))));
    assert!(own.contains(&(Some("initialization"), Some("checked-proof"))));
    assert!(own.contains(&(Some("preservation"), Some("checked-proof"))));
    let grades = list(report, "/grades/grades")?;
    let g = grades.iter().find(|g| s(g, "/member") == Some(RULE));
    let g = g.ok_or("grade")?;
    assert_eq!(s(g, "/grade"), Some("local"), "{g}");
    assert_eq!(s(g, "/evidenceKind"), Some("checked-proof"), "{g}");
    let ev = s(g, "/evidenceDigest").ok_or("evidenceDigest")?;
    assert!(sha256(ev) && ev != digest, "{g}");
    assert_eq!(s(g, "/modelDigest"), Some(digest), "{g}");
    assert_eq!(g.get("meetsProofPolicy"), Some(&json!(false)));
    Ok(digest.to_owned())
}

#[test]
fn valid_ucum_unit_writers_prove_reading_invariant_with_local_grade() -> Result<()> {
    let param = assert_proved(&check_report(&reading_source(None, None))?)?;
    let literal = assert_proved(&check_report(&reading_source(None, Some("kg")))?)?;
    assert_ne!(param, literal);
    Ok(())
}

#[test]
fn invalid_ucum_unit_writer_keeps_preservation_without_full_proof() -> Result<()> {
    for (cu, uu) in [
        (None, Some("a b")),
        (None, Some("")),
        (Some("a b"), Some("kg")),
    ] {
        let report = check_report(&reading_source(cu, uu))?;
        let a = reading(&report)?.get("analysis").ok_or("analysis")?;
        assert!(a.get("witnessedWriters").is_none(), "{a}");
        assert!(a.get("writerCertificates").is_none(), "{a}");
        assert!(s(a, "/reason").is_some_and(|w| !w.is_empty()), "{a}");
        let rules = object_preservation(&report, READING)?;
        let entry = rules.get(RULE).ok_or(RULE)?;
        assert!(check_entry(entry, &WRITERS, true)?.is_some());
        assert_not_full_grade(&report, RULE)?;
    }
    Ok(())
}
