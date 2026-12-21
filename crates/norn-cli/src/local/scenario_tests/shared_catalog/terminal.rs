use std::error::Error;

use serde_json::{Value, json};

use super::classification::{arr_at, assert_sha256, object_row, str_at, u64_at};
use super::customization::{
    assert_not_full_grade, check_outcome, check_report, object_preservation, replace_once,
};
use crate::red_team::intent_tests::check_entry;

type Result<T> = std::result::Result<T, Box<dyn Error>>;

const CLAIM: (&str, &str) = ("claims.Claim", "claims.claim.redeemed_approved");
const VOUCHER: (&str, &str) = ("vouchers.Voucher", "vouchers.voucher.within_ceiling");
const FINITE: &str = "exhaustive-finite";
const CHECKED: &str = "checked-proof";

const CLAIM_SRC: &str = r#"import { Norn, T } from "@norn/authoring/v2"
export const claims = Norn.domain({ namespace: "claims", version: "1.0.0", timezone: "UTC", scope: ["org", "environment"], access: "claims.editor" })
export const Claim = Norn.object(claims, { name: "Claim", implements: ["core.Process"], consumption: "affine", properties: { redeemed: T.bool(), approved: T.bool() }, invariants: { redeemed_approved: (c) => !c.redeemed || c.approved } })
export const Blocked = Norn.refusal(claims, { code: "blocked", status: "precondition" })
export const issue = Norn.action(claims, { id: "issue", produces: { claim: Claim }, input: { approved: Claim.properties.approved }, decide: (ctx) => ({ write: { claim: { redeemed: false, approved: ctx.input.approved } } }) })
export const redeem = Norn.action(claims, { id: "redeem", consumes: { claim: Claim }, refusal: [Blocked], decide: (ctx) => ({ refuse: [Norn.refuseIf(ctx.claim.redeemed || !ctx.claim.approved, Blocked)], write: { claim: { redeemed: true } } }) })
export const editor = Norn.access(claims, { id: "editor", roles: ["editor"], grants: { editor: [issue, redeem] } })"#;

const AUDIT: &str = r#"export const audit = Norn.action(claims, { id: "audit", pins: { claim: Claim }, refusal: [Blocked], decide: (ctx) => ({ refuse: [Norn.refuseIf(!ctx.claim.redeemed, Blocked)], write: { claim: { approved: true } } }) })
export const editor = "#;

const CANCEL: &str = r#"export const cancel = Norn.action(vouchers, { id: "cancel", consumes: { voucher: Voucher }, decide: (ctx) => ({ write: { voucher: { ceiling: ctx.voucher.used } } }) })
export const editor = "#;

fn with_action(src: &str, decl: &str, grant: &str) -> String {
    let added = replace_once(src, "export const editor = ", decl);
    let list = format!("[issue, redeem, {grant}]");
    replace_once(&added, "[issue, redeem]", &list)
}

fn assert_cov(r: &Value, complete: usize, checked: usize, finite: usize, cond: usize) {
    let unproved = 1usize.saturating_sub(checked).saturating_sub(finite);
    assert_eq!(r.pointer("/obligations/intent/records"), Some(&json!([])));
    let cov = json!({ "records": { "total": 1, "complete": complete, "withoutLaws": 0 }, "applications": { "total": 1, "checkedProof": checked, "exhaustiveFinite": finite, "unproved": unproved, "conditionalPreservation": cond } });
    assert_eq!(r.pointer("/obligations/intent/coverage"), Some(&cov));
}

type Goal<'a> = (Option<&'a str>, Option<&'a str>);

fn goals_for<'a>(r: &'a Value, law: &str) -> Result<Vec<Goal<'a>>> {
    let items = arr_at(r, "/obligations/goals")?.iter();
    Ok(items
        .filter(|g| str_at(g, "/subject") == Some(law))
        .map(|g| (str_at(g, "/kind"), str_at(g, "/assessment")))
        .collect())
}

fn grade_for<'a>(r: &'a Value, law: &str) -> Result<&'a Value> {
    let grades = arr_at(r, "/grades/grades")?;
    Ok(grades
        .iter()
        .find(|g| str_at(g, "/member") == Some(law))
        .ok_or("grade")?)
}

fn assert_full(
    r: &Value,
    (obj, law): (&str, &str),
    st: &str,
    ws: &[&str],
    term: &[&str],
) -> Result<String> {
    let checked = st == CHECKED;
    assert_eq!(r.get("admitted"), Some(&json!(true)), "{r}");
    assert_cov(r, 1, usize::from(checked), usize::from(!checked), 0);
    let row = object_row(r, obj)?;
    assert_eq!(str_at(row, "/status"), Some(st), "{row}");
    assert!(row.get("laws") == Some(&json!([law])) && row.get("writers") == Some(&json!(ws)));
    assert_eq!(row.get("boundaries"), Some(&json!([])));
    assert_eq!(row.get("inheritedLaws"), Some(&json!({})));
    assert!(row.get("preservation").is_none(), "{row}");
    let digest = str_at(row, &format!("/modelDigests/{law}")).ok_or("modelDigest")?;
    assert_sha256(digest);
    assert_eq!(row.get("modelDigests"), Some(&json!({ (law): digest })));
    let a = row.get("analysis").ok_or("analysis")?;
    assert_eq!(a.get("terminalWriters"), Some(&json!(term)), "{a}");
    if checked {
        assert_eq!(str_at(a, "/method"), Some("affine-induction"), "{a}");
        let n = u64::try_from(ws.len())?;
        assert_eq!(u64_at(a, "/witnessedWriters"), Some(n), "{a}");
        let cs = a
            .get("writerCertificates")
            .and_then(Value::as_object)
            .ok_or("certs")?;
        assert!(cs.keys().map(String::as_str).eq(ws.iter().copied()), "{a}");
        for &w in ws {
            let c = cs.get(w).and_then(|m| m.get(law)).ok_or(w)?;
            assert_sha256(str_at(c, "/certificate").ok_or("certificate")?);
            assert!(u64_at(c, "/branches").is_some_and(|n| n > 0), "{c}");
        }
    } else {
        assert_eq!(str_at(a, "/method"), Some("simultaneous_row_induction"));
        assert_eq!(a.get("reachableWriters"), Some(&json!(ws)), "{a}");
    }
    let gs = goals_for(r, law)?;
    assert_eq!(gs.len(), ws.len().saturating_add(1), "{gs:?}");
    let nv = if checked { "witnessed" } else { st };
    for (k, want, n) in [
        ("non_vacuity", nv, 1),
        ("initialization", st, 1),
        ("preservation", st, ws.len().saturating_sub(1)),
    ] {
        let got = gs.iter().filter(|&&g| g == (Some(k), Some(want))).count();
        assert_eq!(got, n, "{gs:?}");
    }
    let g = grade_for(r, law)?;
    let ev = str_at(g, "/evidenceDigest").ok_or("evidenceDigest")?;
    assert_sha256(ev);
    assert!(str_at(g, "/grade") == Some("local") && ev != digest, "{g}");
    assert!(str_at(g, "/evidenceKind") == Some(st) && str_at(g, "/modelDigest") == Some(digest));
    assert_eq!(g.get("meetsProofPolicy"), Some(&json!(false)), "{g}");
    Ok(digest.to_owned())
}

fn assert_reuse(r: &Value, (obj, law): (&str, &str), ws: &[&str], missing: &str) -> Result<()> {
    assert_eq!(r.get("admitted"), Some(&json!(true)), "{r}");
    assert_cov(r, 0, 0, 0, 1);
    let row = object_row(r, obj)?;
    assert!(row.get("laws") == Some(&json!([law])) && row.get("writers") == Some(&json!(ws)));
    let a = row.get("analysis").ok_or("analysis")?;
    for k in ["terminalWriters", "witnessedWriters", "writerCertificates"] {
        assert!(a.get(k).is_none(), "{k} in {a}");
    }
    let why = str_at(a, "/reason").ok_or("reason")?;
    assert!(why.contains(missing), "{why}");
    let entry = object_preservation(r, obj)?.get(law).ok_or(law)?;
    assert_sha256(&check_entry(entry, ws, true)?.ok_or("digest")?);
    assert_not_full_grade(r, law)
}

#[test]
fn boolean_affine_consume_proves_exhaustively_and_rejects_reuse_or_violation() -> Result<()> {
    let ws = ["claims.issue", "claims.redeem"];
    let base = check_report(CLAIM_SRC)?;
    assert_full(&base, CLAIM, FINITE, &ws, &["claims.redeem"])?;
    assert_eq!(
        u64_at(object_row(&base, CLAIM.0)?, "/analysis/reachable"),
        Some(2)
    );
    let reuse = check_report(&with_action(CLAIM_SRC, AUDIT, "audit"))?;
    let audit_ws = ["claims.audit", "claims.issue", "claims.redeem"];
    assert_reuse(&reuse, CLAIM, &audit_ws, "claims.audit")?;
    let invalid = replace_once(
        CLAIM_SRC,
        "write: { claim: { redeemed: true } }",
        "write: { claim: { redeemed: true, approved: false } }",
    );
    let broken = check_outcome(&[("claims.ts", &invalid)], 1)?;
    assert_eq!(broken.get("admitted"), Some(&json!(false)));
    let [diagnostic] = arr_at(&broken, "/diagnostics/diagnostics")? else {
        return Err("expected one refused transition".into());
    };
    assert_eq!(str_at(diagnostic, "/code"), Some("v2.mc.law_violation"));
    assert_eq!(
        str_at(diagnostic, "/artifactId"),
        Some("claims.Claim.entity")
    );
    assert!(
        str_at(diagnostic, "/message")
            .is_some_and(|text| text.contains(CLAIM.1) && text.contains("claims.redeem"))
    );
    assert_cov(&broken, 0, 0, 0, 0);
    let row = object_row(&broken, CLAIM.0)?;
    assert_eq!(str_at(row, "/status"), Some("counterexample"), "{row}");
    assert!(row.get("writers") == Some(&json!(ws)) && row.get("modelDigests") == Some(&json!({})));
    assert!(row.get("preservation").is_none());
    assert!(row.pointer("/analysis/terminalWriters").is_none(), "{row}");
    let trace = arr_at(row, "/analysis/scenario/steps")?;
    assert!(
        trace
            .iter()
            .filter_map(|step| str_at(step, "/action"))
            .eq(ws),
        "{row}"
    );
    let w = row.pointer("/analysis/witness").ok_or("witness")?;
    assert_eq!(str_at(w, "/action"), Some("claims.redeem"), "{w}");
    assert_eq!(w.get("violatedLaws"), Some(&json!([CLAIM.1])), "{w}");
    let gs = goals_for(&broken, CLAIM.1)?;
    assert_eq!(gs.len(), 3, "{gs:?}");
    for g in [
        (Some("non_vacuity"), Some("unknown")),
        (Some("initialization"), Some("unknown")),
        (Some("preservation"), Some("counterexample")),
    ] {
        assert!(gs.contains(&g), "{gs:?}");
    }
    let g = grade_for(&broken, CLAIM.1)?;
    let (grade, kind) = (str_at(g, "/grade"), str_at(g, "/evidenceKind"));
    assert!(grade == Some("unknown") && kind == Some("unknown"), "{g}");
    assert!(g.get("evidenceDigest").is_some_and(Value::is_null) && g.get("modelDigest").is_none());
    assert_eq!(g.get("meetsProofPolicy"), Some(&json!(false)));
    Ok(())
}

#[test]
fn guarded_int_affine_consume_proves_checked_proof_and_rejects_consumed_reuse() -> Result<()> {
    let ws = ["vouchers.issue", "vouchers.redeem"];
    let source = [super::consume::COMMON, super::consume::REDEEM_ACTION].concat();
    let base = check_report(&source)?;
    let d1 = assert_full(&base, VOUCHER, CHECKED, &ws, &["vouchers.redeem"])?;
    let two = check_report(&with_action(&source, CANCEL, "cancel"))?;
    let cws = ["vouchers.cancel", "vouchers.issue", "vouchers.redeem"];
    let terms = ["vouchers.cancel", "vouchers.redeem"];
    let d2 = assert_full(&two, VOUCHER, CHECKED, &cws, &terms)?;
    assert_ne!(d1, d2);
    let unused = replace_once(
        &source,
        "used: ctx.input.used, ceiling:",
        "used: 0, ceiling:",
    );
    for (id, mode) in [("adjust", "pins"), ("settle", "consumes")] {
        let missing = format!("vouchers.{id}");
        let mut list = ["vouchers.issue", "vouchers.redeem", missing.as_str()];
        list.sort_unstable();
        let decl = format!(
            "export const {id} = Norn.action(vouchers, {{ id: \"{id}\", {mode}: {{ voucher: Voucher }}, refusal: [OverCeiling], decide: (ctx) => ({{ refuse: [Norn.refuseIf(ctx.voucher.used === 0, OverCeiling)], write: {{ voucher: {{ ceiling: ctx.voucher.used }} }} }}) }})\nexport const editor = "
        );
        let reuse = check_report(&with_action(&unused, &decl, id))?;
        assert_reuse(&reuse, VOUCHER, &list, &missing)?;
    }
    Ok(())
}
