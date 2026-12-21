use std::error::Error;

use serde_json::{Value, json};

use super::classification::{arr_at, assert_sha256, object_row, str_at};
use super::customization::{
    assert_not_full_grade, check_report, object_preservation, replace_once,
};
use crate::red_team::intent_tests::check_entry;

type Result<T> = std::result::Result<T, Box<dyn Error>>;

const VOUCHER: &str = "vouchers.Voucher";
const WITHIN_CEILING: &str = "vouchers.voucher.within_ceiling";
const ISSUE: &str = "vouchers.issue";
const REDEEM: &str = "vouchers.redeem";
const TRANSFER: &str = "vouchers.transfer";
const REDEEM_WRITERS: [&str; 2] = [ISSUE, REDEEM];
const TRANSFER_WRITERS: [&str; 2] = [ISSUE, TRANSFER];
const FIELDS: [&str; 2] = ["ceiling", "used"];

pub(super) const COMMON: &str = r#"import { E, Norn, T } from "@norn/authoring/v2"
export const vouchers = Norn.domain({ namespace: "vouchers", version: "1.0.0", timezone: "UTC", scope: ["org", "environment"], access: "vouchers.editor" })
export const Voucher = Norn.object(vouchers, {
  name: "Voucher",
  implements: ["core.Process"],
  consumption: "affine",
  properties: {
    used: T.int({ lo: 0, hi: 100 }),
    ceiling: T.int({ lo: 0, hi: 100 }),
  },
  invariants: {
    within_ceiling: (v) => v.used <= v.ceiling,
  },
})
export const OverCeiling = Norn.refusal(vouchers, { code: "over_ceiling", status: "precondition" })
export const issue = Norn.action(vouchers, {
  id: "issue",
  produces: { voucher: Voucher },
  refusal: [OverCeiling],
  input: { used: Voucher.properties.used, ceiling: Voucher.properties.ceiling },
  decide: (ctx) => ({
    refuse: [Norn.refuseIf(ctx.input.used > ctx.input.ceiling, OverCeiling)],
    write: { voucher: { used: ctx.input.used, ceiling: ctx.input.ceiling } },
  }),
})
"#;
pub(super) const REDEEM_ACTION: &str = r#"export const redeem = Norn.action(vouchers, {
  id: "redeem",
  consumes: { voucher: Voucher },
  refusal: [OverCeiling],
  input: { draw: T.int({ lo: 1, hi: 50 }) },
  decide: (ctx) => ({
    refuse: [Norn.refuseIf(E.add(ctx.voucher.used, ctx.input.draw) > ctx.voucher.ceiling, OverCeiling)],
    write: { voucher: { used: E.add(ctx.voucher.used, ctx.input.draw) } },
  }),
})
export const editor = Norn.access(vouchers, { id: "editor", roles: ["editor"], grants: { editor: [issue, redeem] } })"#;

const TRANSFER_ACTION: &str = r#"export const transfer = Norn.action(vouchers, {
  id: "transfer",
  consumes: { spent: Voucher },
  pins: { active: Voucher },
  refusal: [OverCeiling],
  input: { draw: T.int({ lo: 1, hi: 50 }), cut: T.int({ lo: 1, hi: 50 }) },
  decide: (ctx) => ({
    refuse: [
      Norn.refuseIf(E.add(ctx.spent.used, ctx.input.draw) > ctx.spent.ceiling, OverCeiling),
      Norn.refuseIf(E.sub(ctx.active.ceiling, ctx.input.cut) < ctx.active.used, OverCeiling),
    ],
    write: {
      spent: { used: E.add(ctx.spent.used, ctx.input.draw) },
      active: { ceiling: E.sub(ctx.active.ceiling, ctx.input.cut) },
    },
  }),
})
export const editor = Norn.access(vouchers, { id: "editor", roles: ["editor"], grants: { editor: [issue, transfer] } })"#;

fn check_voucher_entry<'a>(report: &'a Value, writers: &[&str], proved: bool) -> Result<&'a Value> {
    assert_eq!(report.get("admitted"), Some(&json!(true)), "{report}");
    assert_eq!(
        report.pointer("/obligations/intent/records"),
        Some(&json!([]))
    );
    assert_eq!(
        report.pointer("/obligations/intent/coverage"),
        Some(&json!({
            "records": {
                "total": 1,
                "complete": 0,
                "withoutLaws": 0
            },
            "applications": {
                "total": 1,
                "checkedProof": 0,
                "exhaustiveFinite": 0,
                "unproved": 1,
                "conditionalPreservation": usize::from(proved)
            }
        })),
        "{report}"
    );
    let row = object_row(report, VOUCHER)?;
    assert_eq!(row.get("laws"), Some(&json!([WITHIN_CEILING])), "{row}");
    assert_eq!(row.get("writers"), Some(&json!(writers)), "{row}");
    assert_eq!(row.get("boundaries"), Some(&json!([])), "{row}");
    assert_eq!(row.get("inheritedLaws"), Some(&json!({})), "{row}");
    let preservation = object_preservation(report, VOUCHER)?
        .as_object()
        .ok_or("missing Voucher preservation map")?;
    assert_eq!(preservation.len(), 1, "{preservation:?}");
    let entry = preservation.get(WITHIN_CEILING).ok_or(WITHIN_CEILING)?;
    let digest = check_entry(entry, writers, proved)?;
    if proved {
        assert_sha256(&digest.ok_or("missing preservation digest")?);
    } else {
        assert!(digest.is_none(), "{entry}");
    }
    assert_not_full_grade(report, WITHIN_CEILING)?;
    Ok(entry)
}

fn assert_single_writer_cert(
    entry: &Value,
    writer: &str,
    binding: &str,
    omitted_refusals: u64,
) -> Result<()> {
    let cert = entry
        .pointer(&format!("/writerCertificates/{writer}"))
        .ok_or_else(|| format!("missing {writer} certificate"))?;
    assert_sha256(str_at(cert, "/certificate").ok_or("missing writer certificate")?);
    assert!(cert.get("aliasCases").is_none(), "{cert}");
    assert_eq!(cert.get("bindings"), Some(&json!([binding])), "{cert}");
    assert_eq!(cert.get("checkedFields"), Some(&json!(FIELDS)), "{cert}");
    assert_eq!(cert.get("peerReads"), Some(&json!([])), "{cert}");
    assert_eq!(
        cert.get("omittedRefusals"),
        Some(&json!(omitted_refusals)),
        "{cert}"
    );
    assert_eq!(cert.get("weakenedRefusals"), Some(&json!(0)), "{cert}");
    Ok(())
}

fn assert_refuted_reason(entry: &Value, writer: &str) -> Result<()> {
    let reason = str_at(entry, "/reason").ok_or("missing preservation failure reason")?;
    assert!(
        reason.starts_with(writer)
            && reason.contains(WITHIN_CEILING)
            && reason.contains("does not hold on every input and prior row"),
        "{reason}"
    );
    Ok(())
}

#[test]
fn consumed_record_self_update_proves_conditional_preservation_without_full_grade() -> Result<()> {
    let input = "input: { used: Voucher.properties.used, ceiling: Voucher.properties.ceiling }";
    let recorded = replace_once(
        COMMON,
        input,
        "input: { used: Voucher.properties.used, ceiling: Voucher.properties.ceiling, recorded: T.instant() }",
    );
    let report = check_report(&[recorded.as_str(), REDEEM_ACTION].concat())?;
    let entry = check_voucher_entry(&report, &REDEEM_WRITERS, true)?;
    assert_single_writer_cert(entry, ISSUE, "voucher", 0)?;
    assert_single_writer_cert(entry, REDEEM, "voucher", 0)
}

#[test]
fn consumed_record_wrong_update_loses_conditional_preservation_with_reason() -> Result<()> {
    let mutated = replace_once(
        &[COMMON, REDEEM_ACTION].concat(),
        "write: { voucher: { used: E.add(ctx.voucher.used, ctx.input.draw) } }",
        "write: { voucher: { used: E.add(ctx.voucher.ceiling, ctx.input.draw) } }",
    );
    let report = check_report(&mutated)?;
    let entry = check_voucher_entry(&report, &REDEEM_WRITERS, false)?;
    assert_refuted_reason(entry, REDEEM)
}

#[test]
fn consumed_and_pinned_siblings_of_same_type_never_alias_in_preservation() -> Result<()> {
    let source = [COMMON, TRANSFER_ACTION].concat();
    let report = check_report(&source)?;
    let entry = check_voucher_entry(&report, &TRANSFER_WRITERS, true)?;
    assert_single_writer_cert(entry, ISSUE, "voucher", 0)?;
    let cert = entry
        .pointer(&format!("/writerCertificates/{TRANSFER}"))
        .ok_or("missing transfer certificate")?;
    assert_sha256(str_at(cert, "/certificate").ok_or("missing transfer certificate")?);
    let cases = arr_at(cert, "/aliasCases")?;
    assert_eq!(cases.len(), 2, "{cert}");
    for expected_binding in ["active", "spent"] {
        let case = cases
            .iter()
            .find(|case| case.get("bindings") == Some(&json!([expected_binding])))
            .ok_or_else(|| format!("missing {expected_binding} alias case in {cert}"))?;
        assert_sha256(str_at(case, "/certificate").ok_or("missing alias case certificate")?);
        assert_eq!(case.get("checkedFields"), Some(&json!(FIELDS)), "{case}");
        assert_eq!(case.get("peerReads"), Some(&json!([])), "{case}");
        assert_eq!(case.get("omittedRefusals"), Some(&json!(1)), "{case}");
        assert_eq!(case.get("weakenedRefusals"), Some(&json!(0)), "{case}");
    }

    for (from, to) in [
        (
            "spent: { used: E.add(ctx.spent.used, ctx.input.draw) }",
            "spent: { used: E.add(ctx.spent.ceiling, ctx.input.draw) }",
        ),
        (
            "active: { ceiling: E.sub(ctx.active.ceiling, ctx.input.cut) }",
            "active: { ceiling: E.sub(ctx.active.used, ctx.input.cut) }",
        ),
    ] {
        let mutated = replace_once(&source, from, to);
        let broken = check_report(&mutated)?;
        let broken_entry = check_voucher_entry(&broken, &TRANSFER_WRITERS, false)?;
        assert_refuted_reason(broken_entry, TRANSFER)?;
    }
    Ok(())
}
