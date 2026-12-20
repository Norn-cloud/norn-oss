use serde_json::{Value, json};

use super::Result;

pub(super) const LAWS: [&str; 2] = ["book.balanced", "book.matching_draft"];

pub(super) fn s<'a>(v: &'a Value, p: &str) -> Option<&'a str> {
    v.pointer(p).and_then(Value::as_str)
}

pub(super) fn find<'a>(v: &'a Value, p: &str, k: &str, want: &str) -> Result<&'a Value> {
    let list = v.pointer(p).and_then(Value::as_array).ok_or(p)?;
    let hit = |r: &&Value| s(r, k) == Some(want);
    list.iter().find(hit).ok_or_else(|| want.into())
}

pub(super) fn check_row(rep: &Value, writers: &[&str], proved: bool) -> Result<[String; 3]> {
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
        return Ok(Default::default());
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
    Ok([d1.to_owned(), d2.to_owned(), s(a, p).ok_or("c")?.to_owned()])
}
