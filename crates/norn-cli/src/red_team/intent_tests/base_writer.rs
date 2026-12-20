use norn_checker_wasm::{law_honesty_with_context_json as honesty, rule_grades_with_context_json};
use serde_json::{Value, json};

use super::{Result, SOURCE, check_with_red_team, context, fixture_envelopes};

const LAWS: [&str; 2] = ["book.balanced", "book.matching_draft"];

fn s<'a>(v: &'a Value, p: &str) -> Option<&'a str> {
    v.pointer(p).and_then(Value::as_str)
}

fn find<'a>(v: &'a Value, p: &str, k: &str, want: &str) -> Result<&'a Value> {
    let list = v.pointer(p).and_then(Value::as_array).ok_or(p)?;
    let hit = |r: &&Value| s(r, k) == Some(want);
    list.iter().find(hit).ok_or_else(|| want.into())
}

fn split_wide(writes: &str, dep: bool) -> Result<(Vec<Value>, Vec<Value>)> {
    let src = format!(
        r#"{}
export const custom = Norn.domain({{ namespace: "custom", version: "1.0.0", timezone: "UTC", scope: ["org", "environment"], access: "custom.access" }})
export const adjust = Norn.action(custom, {{ id: "adjust", pins: {{ voucher: Voucher }}, input: {{ amount: Voucher.properties.debit }}, decide: ctx => ({{ write: {{ voucher: {{ {writes} }} }} }}) }})
export const customAccess = Norn.access(custom, {{ id: "access", roles: ["clerk"], grants: {{ clerk: [adjust] }} }})"#,
        SOURCE.replace("hi: 3", "hi: 5000"),
    );
    let all: Vec<Value> = serde_json::from_str(&fixture_envelopes("book.ts", &src)?)?;
    let is_book = |a: &Value| s(a, "/namespace") == Some("book");
    let (book, mut custom): (Vec<_>, Vec<_>) = all.into_iter().partition(is_book);
    if dep {
        let pin = json!([{"artifactId":"book.Voucher.entity","kind":"entity","version":"1.0.0","required":true}]);
        let hit = |a: &&mut Value| s(a, "/artifactId") == Some("custom.adjust.action");
        let obj = custom.iter_mut().find(hit).and_then(Value::as_object_mut);
        obj.ok_or("act")?.insert("dependencies".into(), pin);
    }
    Ok((book, custom))
}

fn run(arts: &[Value], extra: &[Value], ok: bool) -> Result<(Value, String)> {
    let mut ctx: Value = serde_json::from_str(&context())?;
    let base = ctx.get_mut("base").and_then(Value::as_array_mut);
    base.ok_or("base")?.extend(extra.iter().cloned());
    let ctx = ctx.to_string();
    let (raw, admitted) = check_with_red_team(&serde_json::to_string(arts)?, &ctx)?;
    let report: Value = serde_json::from_str(&raw)?;
    assert_eq!(admitted, ok, "{:?}", report.get("diagnostics"));
    Ok((report, ctx))
}

fn check_row(rep: &Value, writers: &[&str], proved: bool) -> Result<(String, String)> {
    let intent = rep.pointer("/obligations/intent").ok_or("intent")?;
    let row = find(intent, "/objects", "/objectType", "book.Voucher")?;
    let rule = find(intent, "/records", "/law", "book.balanced")?;
    let want = if proved { "checked-proof" } else { "unknown" };
    assert_eq!(s(row, "/status"), Some(want));
    assert_eq!(s(rule, "/status"), Some(want));
    assert_eq!(row.get("writers"), Some(&json!(writers)));
    if !proved {
        let code = "law.model.closure_refused";
        let _ = find(rep, "/diagnostics/diagnostics", "/code", code)?;
        assert_eq!(row.get("modelDigests"), Some(&json!({})));
        assert!(row.pointer("/analysis/writerCertificates").is_none());
        return Ok((String::new(), String::new()));
    }
    let a = row.get("analysis").ok_or("analysis")?;
    let n = |v: &Value, k: &str| v.get(k).and_then(Value::as_u64);
    let count = u64::try_from(writers.len())?;
    assert_eq!(n(a, "witnessedWriters"), Some(count));
    let certs = a.get("writerCertificates").and_then(Value::as_object);
    let certs = certs.ok_or("certs")?;
    assert_eq!(certs.len(), writers.len());
    for w in writers {
        for l in LAWS {
            let e = certs.get(*w).and_then(|m| m.get(l)).ok_or("cert")?;
            let ok = s(e, "/certificate").is_some_and(|v| v.starts_with("sha256:"));
            assert!(ok && n(e, "branches").is_some_and(|b| b > 0));
        }
    }
    let d1 = s(row, "/modelDigests/book.balanced").ok_or("d1")?;
    let d2 = s(row, "/modelDigests/book.matching_draft").ok_or("d2")?;
    assert!(d1.starts_with("sha256:") && d2.starts_with("sha256:") && d1 != d2);
    let p = "/writerCertificates/book.create/book.balanced/certificate";
    Ok((d1.to_owned(), s(a, p).ok_or("c")?.to_owned()))
}

fn verify_closure(separate: bool) -> Result<()> {
    let ok_w = "debit: ctx.input.amount, credit: ctx.input.amount";
    let (book, safe) = split_wide(ok_w, separate)?;
    let (_, bad) = split_wide("debit: ctx.input.amount", separate)?;
    let all = ["book.create", "book.post", "custom.adjust"];
    let base = check_row(&run(&book, &[], true)?.0, all.get(..2).ok_or("base")?, true)?;
    for (custom, ok) in [(&safe, true), (&bad, false)] {
        let a = if separate { custom } else { &book };
        let b = if separate { &book } else { custom };
        let (rep, ctx) = run(a, b, ok)?;
        let got = check_row(&rep, &all, ok)?;
        assert!(!ok || (got.0 != base.0 && got.1 != base.1));
        if !separate {
            let raw = serde_json::to_string(&book)?;
            let proofs: Vec<Value> = serde_json::from_str(&honesty(&raw, &ctx)?)?;
            let grades: Value = serde_json::from_str(&rule_grades_with_context_json(&raw, &ctx)?)?;
            let items = grades.get("grades").and_then(Value::as_array);
            let items = items.ok_or("grades")?;
            let g = if ok { "local" } else { "unknown" };
            let k = if ok { "checked-proof" } else { "unknown" };
            assert_eq!((proofs.len(), items.len()), (LAWS.len(), LAWS.len()));
            let has = |l: &Value| l.get("evidenceDigest").is_some() == ok;
            let hit = |e: &Value| s(e, "/grade") == Some(g) && s(e, "/evidenceKind") == Some(k);
            assert!(proofs.iter().all(has) && items.iter().all(hit));
        }
    }
    Ok(())
}

#[test]
fn base_writer_closure_updates_and_revokes_wide_journal_proof() -> Result<()> {
    verify_closure(false)
}

#[test]
fn separate_candidate_custom_writer_depends_on_base_record_closure() -> Result<()> {
    verify_closure(true)
}
