use norn_checker_wasm::{law_honesty_with_context_json as honesty, rule_grades_with_context_json};
use serde_json::{Value, json};

use super::{Result, SOURCE, check_with_red_team, context, fixture_envelopes};

use super::journal::{LAWS, check_row, s};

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
        assert!(!ok || got.iter().zip(&base).all(|(a, b)| a != b));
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
            for (law, model) in LAWS.iter().zip(&got) {
                let item = items
                    .iter()
                    .find(|e| s(e, "/member") == Some(*law))
                    .ok_or("missing grade")?;
                assert_eq!(s(item, "/modelDigest"), ok.then_some(model.as_str()));
            }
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

#[test]
fn plain_candidate_and_installed_record_touched_by_custom_writer_stay_in_scope() -> Result<()> {
    let artifacts: Vec<Value> = serde_json::from_str(&fixture_envelopes("book.ts", SOURCE)?)?;
    let mut voucher = artifacts
        .iter()
        .find(|a| s(a, "/payload/objectType/name") == Some("book.Voucher"))
        .ok_or("missing voucher")?
        .clone();
    voucher["payload"] = json!({
        "entityVersion":"2.0", "objectType":{"name":"book.Voucher",
        "properties":[{"id":"posted","type":{"kind":"boolean"}}]}
    });
    let writer = artifacts
        .iter()
        .find(|a| s(a, "/payload/actionId") == Some("book.post"))
        .ok_or("missing custom writer")?;
    let summary = |local: &[&Value], base: &[&Value]| -> Result<Value> {
        Ok(super::super::obligation_summary(
            &serde_json::to_string(local)?,
            &json!({"base":base}).to_string(),
        ))
    };
    let standalone = summary(&[&voucher], &[])?;
    let installed = summary(&[writer], &[&voucher])?;
    for report in [&standalone, &installed] {
        assert_eq!(
            report.pointer("/intent/coverage/records"),
            Some(&json!({"total":1,"complete":0,"withoutLaws":1})),
            "{report}"
        );
        assert_eq!(
            s(report, "/intent/objects/0/objectType"),
            Some("book.Voucher")
        );
        assert_eq!(s(report, "/intent/objects/0/status"), Some("no_row_law"));
    }
    assert_eq!(
        installed.pointer("/intent/objects/0/writers"),
        Some(&json!(["book.post"]))
    );
    assert_eq!(
        summary(&[], &[&voucher])?.pointer("/intent/objects"),
        Some(&json!([]))
    );
    Ok(())
}
