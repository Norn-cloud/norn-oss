use serde_json::json;

use super::{Result, SOURCE, check};

use super::journal::{check_row, find};
const BASE: [&str; 3] = ["book.annotate", "book.create", "book.post"];
const ACCESS: &str = r#"export const access = Norn.access(book, { id: "access", roles: ["writer"], grants: { writer: [create, post] } })"#;
const ANNOTATE: &str = r#"export const annotate = Norn.action(book, { id: "annotate", pins: { voucher: Voucher }, input: { memo: Voucher.properties.memo, channel: Voucher.properties.channel, fee: Voucher.properties.fee }, decide: ctx => ({ write: { voucher: { memo: ctx.input.memo, channel: ctx.input.channel, fee: ctx.input.fee } } }) })"#;
const SKEW: &str = r#"export const skew = Norn.action(book, { id: "skew", pins: { voucher: Voucher }, input: { amount: Voucher.properties.debit }, decide: ctx => ({ write: { voucher: { debit: ctx.input.amount } } }) })"#;
const BLOCKED: &str = r#"export const blocked = Norn.action(book, { id: "blocked", pins: { voucher: Voucher }, refusal: [alreadyPosted], input: { memo: Voucher.properties.memo }, decide: ctx => ({ refuse: [Norn.refuseIf(ctx.voucher.memo === "hold", alreadyPosted), Norn.refuseIf(ctx.voucher.memo !== "hold", alreadyPosted)], write: { voucher: { memo: ctx.input.memo } } }) })"#;
const REBIND: &str = r#"export const rebind = Norn.action(book, { id: "rebind", pins: { voucher: Voucher }, decide: ctx => ({ write: { voucher: { debit: ctx.voucher.batch } } }) })"#;

fn journal(hi: u32, batch: bool, extra: Option<(&str, &str)>) -> String {
    let bp = if batch {
        "\n    batch: T.int({ lo: 0, hi: 5000 }),"
    } else {
        ""
    };
    let bi = if batch {
        ", batch: Voucher.properties.batch"
    } else {
        ""
    };
    let bw = if batch {
        ", batch: ctx.input.batch"
    } else {
        ""
    };
    let (decl, add) = match extra {
        Some((name, body)) => (format!("\n{body}"), format!(", {name}")),
        None => (String::new(), String::new()),
    };
    let props = format!(
        "posted: T.bool(),\n    memo: T.text({{ maxBytes: 48 }}),\n    channel: T.enum([\"import\", \"manual\"]),\n    fee: T.decimal({{ scale: 2, lo: \"0.00\", hi: \"10.00\" }}),{bp}"
    );
    let inputs = format!(
        "input: {{ amount: Voucher.properties.debit, memo: Voucher.properties.memo, channel: Voucher.properties.channel, fee: Voucher.properties.fee{bi} }},"
    );
    let writes = format!(
        "posted: false, memo: ctx.input.memo, channel: ctx.input.channel, fee: ctx.input.fee{bw}"
    );
    let access = format!(
        "{ANNOTATE}{decl}\nexport const access = Norn.access(book, {{ id: \"access\", roles: [\"writer\"], grants: {{ writer: [create, post, annotate{add}] }} }})"
    );
    SOURCE
        .replace("hi: 3", &format!("hi: {hi}"))
        .replace("posted: T.bool(),", &props)
        .replace("input: { amount: Voucher.properties.debit },", &inputs)
        .replace("posted: false", &writes)
        .replace(ACCESS, &access)
}

#[test]
fn wide_journal_metadata_proves_all_writers_and_tracks_projected_field_digest() -> Result<()> {
    let first = check(&journal(5000, false, None), true)?;
    let second = check(&journal(6000, false, None), true)?;
    let base = check_row(&first, &BASE, true)?;
    let next = check_row(&second, &BASE, true)?;
    let metadata = journal(5000, false, None).replace("maxBytes: 48", "maxBytes: 45");
    let changed = check_row(&check(&metadata, true)?, &BASE, true)?;
    for alternate in [next, changed] {
        assert!(base.iter().zip(&alternate).all(|(a, b)| a != b));
    }
    let row = find(
        &first,
        "/obligations/intent/objects",
        "/objectType",
        "book.Voucher",
    )?;
    assert_eq!(
        row.pointer("/analysis/checkedFields"),
        Some(&json!(["credit", "debit", "posted"]))
    );
    Ok(())
}

#[test]
fn full_record_witness_retains_optional_date_and_text_guard() -> Result<()> {
    let allowed = BLOCKED.replace(
        r#", Norn.refuseIf(ctx.voucher.memo !== "hold", alreadyPosted)"#,
        "",
    );
    let source = journal(5000, false, Some(("blocked", &allowed)))
        .replace(
            "channel: T.enum",
            "review: T.option(T.date()), channel: T.enum",
        )
        .replace(
            "amount: Voucher.properties.debit, memo:",
            "amount: Voucher.properties.debit, review: Voucher.properties.review, memo:",
        )
        .replace(
            "posted: false, memo:",
            "posted: false, review: ctx.input.review, memo:",
        );
    let report = check(&source, true)?;
    let writers = ["book.annotate", "book.blocked", "book.create", "book.post"];
    let _ = check_row(&report, &writers, true)?;
    let row = find(
        &report,
        "/obligations/intent/objects",
        "/objectType",
        "book.Voucher",
    )?;
    assert_eq!(
        row.pointer("/analysis/omittedRefusals"),
        Some(&json!({"book.blocked":1}))
    );
    Ok(())
}

#[test]
fn a_new_writer_can_need_a_specific_value_on_the_existing_row() -> Result<()> {
    let allowed = BLOCKED.replace(
        r#"Norn.refuseIf(ctx.voucher.memo === "hold", alreadyPosted), "#,
        "",
    );
    let rep = check(&journal(5000, false, Some(("blocked", &allowed))), true)?;
    let writers = ["book.annotate", "book.blocked", "book.create", "book.post"];
    let _ = check_row(&rep, &writers, true)?;
    Ok(())
}

#[test]
fn invalid_debit_edit_and_unsatisfiable_text_guard_reject_proof_credit() -> Result<()> {
    let skew = ["book.annotate", "book.create", "book.post", "book.skew"];
    let blocked = ["book.annotate", "book.blocked", "book.create", "book.post"];
    for (extra, writers) in [(("skew", SKEW), skew), (("blocked", BLOCKED), blocked)] {
        let rep = check(&journal(5000, false, Some(extra)), false)?;
        let _ = check_row(&rep, &writers, false)?;
    }
    Ok(())
}

#[test]
fn copying_prior_metadata_field_into_debit_rejects_proof_credit() -> Result<()> {
    let ok = check(&journal(5000, true, None), true)?;
    let _ = check_row(&ok, &BASE, true)?;
    let rep = check(&journal(5000, true, Some(("rebind", REBIND))), false)?;
    let writers = ["book.annotate", "book.create", "book.post", "book.rebind"];
    let _ = check_row(&rep, &writers, false)?;
    Ok(())
}
