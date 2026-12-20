use serde_json::{Value, json};

use super::journal::{find, s};
use super::{Result, check};

const BASE: [&str; 2] = ["flow.create", "flow.post"];
const WIDE_LAW: &str = "e => e.debit === e.credit";
const TINY_LAW: &str = r#"e => e.status !== "posted" || e.debit === e.credit"#;
const DRAFT_GUARD: &str = r#"Norn.refuseIf(ctx.entry.status !== "draft", blocked)"#;
const POST_GUARD: &str = r#"Norn.refuseIf(ctx.entry.status !== "draft", blocked), Norn.refuseIf(ctx.entry.debit !== ctx.entry.credit, blocked)"#;
const ADJUST: &str = r#"export const adjust = Norn.action(flow, { id: "adjust", pins: { entry: Entry }, input: { amount: Entry.properties.debit }, refusal: [blocked], decide: ctx => ({ refuse: [Norn.refuseIf(ctx.entry.status !== "draft", blocked)], write: { entry: { debit: ctx.input.amount, credit: ctx.input.amount } } }) })"#;
const SKEW: &str = r#"export const skew = Norn.action(flow, { id: "skew", pins: { entry: Entry }, input: { amount: Entry.properties.debit }, decide: ctx => ({ write: { entry: { debit: ctx.input.amount } } }) })"#;
const DEAD: &str = r#"export const dead = Norn.action(flow, { id: "dead", pins: { entry: Entry }, refusal: [blocked], decide: ctx => ({ refuse: [Norn.refuseIf(ctx.entry.status === "draft", blocked), Norn.refuseIf(ctx.entry.status !== "draft", blocked)], write: { entry: { debit: ctx.entry.debit } } }) })"#;

fn u(v: &Value, p: &str) -> Option<u64> {
    v.pointer(p).and_then(Value::as_u64)
}

fn workflow(hi: u32, law: &str, post_guard: &str, extra: Option<(&str, &str)>) -> String {
    let (decl, grant) = match extra {
        Some((name, body)) => (format!("\n{body}"), format!(", {name}")),
        None => (String::new(), String::new()),
    };
    format!(
        r#"import {{ Norn, T }} from "@norn/authoring/v2"
export const flow = Norn.domain({{ namespace: "flow", version: "1.0.0", timezone: "UTC", scope: ["org", "environment"], access: "flow.access" }})
export const Entry = Norn.object(flow, {{ name: "Entry", implements: ["core.Process"], properties: {{ debit: T.int({{ lo: 0, hi: {hi} }}), credit: T.int({{ lo: 0, hi: {hi} }}) }}, lifecycle: {{ states: ["draft", "posted"], initial: "draft", endings: {{ posted: "completed" }} }} }})
export const rule = Norn.law(flow, {{ id: "rule", on: Entry, invariant: {law} }})
export const blocked = Norn.refusal(flow, {{ code: "blocked", status: "precondition" }})
export const create = Norn.action(flow, {{ id: "create", produces: {{ entry: Entry }}, input: {{ amount: Entry.properties.debit }}, decide: ctx => ({{ write: {{ entry: {{ debit: ctx.input.amount, credit: ctx.input.amount, status: "draft" }} }} }}) }})
export const post = Norn.action(flow, {{ id: "post", pins: {{ entry: Entry }}, refusal: [blocked], decide: ctx => ({{ refuse: [{post_guard}], write: {{ entry: {{ status: "posted" }} }} }}) }}){decl}
export const access = Norn.access(flow, {{ id: "access", roles: ["writer"], grants: {{ writer: [create, post{grant}] }} }})"#
    )
}

fn entry(rep: &Value) -> Result<&Value> {
    assert_eq!(rep.pointer("/obligations/intent/records"), Some(&json!([])));
    find(
        rep,
        "/obligations/intent/objects",
        "/objectType",
        "flow.Entry",
    )
}

fn assert_wide_proved(rep: &Value, writers: &[&str]) -> Result<String> {
    let row = entry(rep)?;
    assert_eq!(s(row, "/status"), Some("checked-proof"));
    assert_eq!(row.get("laws"), Some(&json!(["flow.rule"])));
    assert_eq!(row.get("writers"), Some(&json!(writers)));
    let a = row.get("analysis").ok_or("analysis")?;
    assert_eq!(s(a, "/method"), Some("affine-induction"));
    assert_eq!(a.get("checkedFields"), Some(&json!(["credit", "debit"])));
    assert_eq!(
        u(a, "/witnessedWriters"),
        Some(u64::try_from(writers.len())?)
    );
    let certs = a
        .get("writerCertificates")
        .and_then(Value::as_object)
        .ok_or("certs")?;
    assert_eq!(certs.len(), writers.len());
    for w in writers {
        let c = certs
            .get(*w)
            .and_then(|m| m.get("flow.rule"))
            .ok_or("cert")?;
        let ok = s(c, "/certificate").is_some_and(|v| v.starts_with("sha256:"));
        assert!(ok && u(c, "/branches").is_some_and(|b| b > 0));
    }
    let digest = s(row, "/modelDigests/flow.rule").ok_or("digest")?;
    assert!(digest.starts_with("sha256:"));
    Ok(digest.to_owned())
}

#[test]
fn wide_lifecycle_proves_status_independent_balance_law() -> Result<()> {
    let base = check(&workflow(5000, WIDE_LAW, DRAFT_GUARD, None), true)?;
    let d1 = assert_wide_proved(&base, &BASE)?;
    let custom = check(
        &workflow(5000, WIDE_LAW, DRAFT_GUARD, Some(("adjust", ADJUST))),
        true,
    )?;
    let d2 = assert_wide_proved(&custom, &["flow.adjust", "flow.create", "flow.post"])?;
    assert_ne!(d1, d2);
    Ok(())
}

#[test]
fn wide_lifecycle_needs_a_precondition_to_establish_the_posted_balance() -> Result<()> {
    for (guard, expected) in [(POST_GUARD, "checked-proof"), (DRAFT_GUARD, "unknown")] {
        let rep = check(&workflow(5000, TINY_LAW, guard, None), true)?;
        let row = entry(&rep)?;
        assert_eq!(s(row, "/status"), Some(expected), "{row}");
        let cert = row.pointer("/analysis/writerCertificates/flow.post/flow.rule/certificate");
        assert_eq!(cert.is_some(), expected == "checked-proof");
    }
    Ok(())
}

#[test]
fn tiny_lifecycle_proves_status_dependent_rule_exhaustively() -> Result<()> {
    let rep = check(&workflow(2, TINY_LAW, POST_GUARD, None), true)?;
    let row = entry(&rep)?;
    assert_eq!(s(row, "/status"), Some("exhaustive-finite"));
    assert_eq!(row.get("laws"), Some(&json!(["flow.rule"])));
    assert_eq!(row.get("writers"), Some(&json!(BASE)));
    assert!(s(row, "/modelDigests/flow.rule").is_some_and(|d| d.starts_with("sha256:")));
    assert_eq!(
        row.pointer("/analysis/reachableWriters"),
        Some(&json!(BASE))
    );
    assert_eq!(u(row, "/analysis/states"), Some(18));
    assert_eq!(u(row, "/analysis/reachable"), Some(6));
    Ok(())
}

#[test]
fn invalid_or_unreachable_custom_writers_remove_proof_credit() -> Result<()> {
    let skew_w = ["flow.create", "flow.post", "flow.skew"];
    for (extra, writers) in [
        (("skew", SKEW), skew_w),
        (("dead", DEAD), ["flow.create", "flow.dead", "flow.post"]),
    ] {
        let rep = check(&workflow(5000, WIDE_LAW, DRAFT_GUARD, Some(extra)), true)?;
        let row = entry(&rep)?;
        assert_eq!(s(row, "/status"), Some("unknown"));
        assert_eq!(row.get("writers"), Some(&json!(writers)));
        assert_eq!(row.get("modelDigests"), Some(&json!({})));
        assert!(row.pointer("/analysis/writerCertificates").is_none());
    }
    let broken = check(
        &workflow(2, TINY_LAW, POST_GUARD, Some(("skew", SKEW))),
        true,
    )?;
    let row = entry(&broken)?;
    assert_eq!(s(row, "/status"), Some("counterexample"));
    assert_eq!(row.get("writers"), Some(&json!(skew_w)));
    assert_eq!(row.get("modelDigests"), Some(&json!({})));
    assert_eq!(s(row, "/analysis/witness/action"), Some("flow.skew"));
    Ok(())
}
