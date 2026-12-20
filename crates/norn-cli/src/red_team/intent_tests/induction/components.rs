use std::collections::{BTreeMap, BTreeSet};

use norn_checker_wasm::{
    law_honesty_with_context_json as honesty, rule_grades_with_context_json as grades,
};
use serde_json::{Value, json};

use super::super::journal::{find, s};
use super::super::preservation::{check_grades, check_row};
use super::{Result, check, context, fixture_envelopes};

const CREDIT_LAW: &str = "acct.credit_bounded";
const LIMIT_LAW: &str = "acct.limit_bounded";
const LAWS: [&str; 2] = [CREDIT_LAW, LIMIT_LAW];
const BASE_WRITERS: [&str; 2] = ["acct.adjust", "acct.open"];
const EXTRA_WRITERS: [&str; 3] = ["acct.adjust", "acct.bump", "acct.open"];

const OPEN_CREDIT: &str = "ctx.input.credit > ctx.input.funded";
const ADJUST_CREDIT: &str = "ctx.input.credit > ctx.account.funded";
const SIDE_OK: &str = "E.add(ctx.account.side, ctx.input.delta) > 20";
const SIDE_WIDE: &str = "E.add(ctx.account.side, ctx.input.delta) > 21";
const SIDE_OTHER: &str = "E.add(ctx.account.side, ctx.input.other) > 20";

struct ScaleSpec {
    field: &'static str,
    cap: &'static str,
    ty: &'static str,
    open_guard: &'static str,
    adjust_guard: &'static str,
}

const DAYS: ScaleSpec = ScaleSpec {
    field: "days",
    cap: "max_days",
    ty: "T.int({ lo: 0, hi: 365 })",
    open_guard: "ctx.input.days > ctx.input.max_days",
    adjust_guard: "ctx.input.days > ctx.account.max_days",
};

const RATIO: ScaleSpec = ScaleSpec {
    field: "ratio",
    cap: "max_ratio",
    ty: r#"T.decimal({ scale: 4, lo: "0.0000", hi: "1.0000" })"#,
    open_guard: "ctx.input.ratio > ctx.input.max_ratio",
    adjust_guard: "ctx.input.ratio > ctx.account.max_ratio",
};

fn refuse_block(conds: &[&str]) -> (&'static str, String) {
    if conds.is_empty() {
        return ("", String::new());
    }
    let list = conds
        .iter()
        .map(|cond| format!("Norn.refuseIf({cond}, overLimit)"))
        .collect::<Vec<_>>()
        .join(", ");
    (" refusal: [overLimit],", format!(" refuse: [{list}],"))
}

fn account_source(
    spec: &ScaleSpec,
    open_guards: &[&str],
    adjust_guards: &[&str],
    extra_side: Option<Option<&str>>,
) -> String {
    let ScaleSpec { field, cap, ty, .. } = spec;
    let (or, of) = refuse_block(open_guards);
    let (ar, af) = refuse_block(adjust_guards);
    let (side_prop, open_in, open_wr, bump_decl, grants) = match extra_side {
        Some(side_guard) => {
            let (br, bf) = match side_guard {
                Some(guard) => refuse_block(&[guard]),
                None => refuse_block(&[]),
            };
            (
                "\n    side: T.int({ lo: 0, hi: 20 }),",
                ", side: Account.properties.side",
                ", side: ctx.input.side",
                format!(
                    r#"
export const bump = Norn.action(acct, {{
  id: "bump", pins: {{ account: Account }},{br}
  input: {{ delta: T.int({{ lo: 1, hi: 10 }}), other: T.int({{ lo: 1, hi: 10 }}) }},
  decide: (ctx) => ({{{bf} write: {{ account: {{ side: E.add(ctx.account.side, ctx.input.delta) }} }} }}),
}})"#
                ),
                "open, adjust, bump",
            )
        }
        None => ("", "", "", String::new(), "open, adjust"),
    };
    format!(
        r#"import {{ E, Norn, T }} from "@norn/authoring/v2"
export const acct = Norn.domain({{ namespace: "acct", version: "1.0.0", timezone: "UTC", scope: ["org", "environment"], access: "acct.access" }})
export const Account = Norn.object(acct, {{
  name: "Account", implements: ["core.Process"],
  properties: {{
    credit: T.decimal({{ scale: 2, lo: "0.00", hi: "100.00" }}),
    funded: T.decimal({{ scale: 2, lo: "0.00", hi: "100.00" }}),
    {field}: {ty},
    {cap}: {ty},{side_prop}
  }},
}})
export const creditBounded = Norn.law(acct, {{
  id: "credit_bounded", on: Account,
  invariant: (r) => r.credit <= r.funded,
}})
export const limitBounded = Norn.law(acct, {{
  id: "limit_bounded", on: Account,
  invariant: (r) => r.{field} <= r.{cap},
}})
export const overLimit = Norn.refusal(acct, {{ code: "over_limit", status: "precondition" }})
export const open = Norn.action(acct, {{
  id: "open", produces: {{ account: Account }},{or}
  input: {{ credit: Account.properties.credit, funded: Account.properties.funded, {field}: Account.properties.{field}, {cap}: Account.properties.{cap}{open_in} }},
  decide: (ctx) => ({{{of} write: {{ account: {{ credit: ctx.input.credit, funded: ctx.input.funded, {field}: ctx.input.{field}, {cap}: ctx.input.{cap}{open_wr} }} }} }}),
}})
export const adjust = Norn.action(acct, {{
  id: "adjust", pins: {{ account: Account }},{ar}
  input: {{ credit: Account.properties.credit, {field}: Account.properties.{field} }},
  decide: (ctx) => ({{{af} write: {{ account: {{ credit: ctx.input.credit, {field}: ctx.input.{field} }} }} }}),
}}){bump_decl}
export const access = Norn.access(acct, {{ id: "access", roles: ["editor"], grants: {{ editor: [{grants}] }} }})"#
    )
}

pub(super) fn assert_local_grades(
    source: &str,
    models: &BTreeMap<&'static str, String>,
) -> Result<()> {
    let ctx = context();
    let raw = fixture_envelopes("book.ts", source)?;
    let candidates = crate::authoring::base_packs::strip_shadowed_v2_interface_stubs(&raw, &ctx)?;
    let proofs: Vec<Value> = serde_json::from_str(&honesty(&candidates, &ctx)?)?;
    let report: Value = serde_json::from_str(&grades(&candidates, &ctx)?)?;
    let items = report
        .pointer("/grades")
        .and_then(Value::as_array)
        .ok_or("missing grades")?;
    assert_eq!((proofs.len(), items.len()), (models.len(), models.len()));
    for (&law, model) in models {
        let proof = proofs
            .iter()
            .find(|entry| s(entry, "/lawId") == Some(law))
            .ok_or("missing law honesty entry")?;
        assert_eq!(s(proof, "/proof"), Some("structural"));
        let evidence = s(proof, "/evidenceDigest").ok_or("missing evidence digest")?;
        let hex = evidence.strip_prefix("sha256:").unwrap_or(evidence);
        assert_eq!(hex.len(), 64);
        assert!(hex.bytes().all(|byte| byte.is_ascii_hexdigit()));
        assert_ne!(evidence, model.as_str());
        let grade = items
            .iter()
            .find(|entry| s(entry, "/member") == Some(law))
            .ok_or("missing grade entry")?;
        assert_eq!(s(grade, "/grade"), Some("local"));
        assert_eq!(s(grade, "/evidenceKind"), Some("checked-proof"));
        assert_eq!(s(grade, "/evidenceDigest"), Some(evidence));
        assert_eq!(s(grade, "/modelDigest"), Some(model.as_str()));
        assert_eq!(grade.get("meetsProofPolicy"), Some(&json!(false)));
    }
    Ok(())
}

fn assert_proved(source: &str, writers: &[&str]) -> Result<()> {
    let report = check(source, true)?;
    assert_eq!(
        report.pointer("/obligations/intent/records"),
        Some(&json!([]))
    );
    let row = find(
        &report,
        "/obligations/intent/objects",
        "/objectType",
        "acct.Account",
    )?;
    assert_eq!(s(row, "/status"), Some("checked-proof"), "{row}");
    assert_eq!(row.get("laws"), Some(&json!(LAWS)));
    assert_eq!(row.get("writers"), Some(&json!(writers)));
    assert!(row.get("preservation").is_none(), "{row}");
    let digests = row
        .get("modelDigests")
        .and_then(Value::as_object)
        .ok_or("missing model digests")?;
    assert_eq!(digests.len(), LAWS.len());
    let mut models = BTreeMap::new();
    let mut distinct_models = BTreeSet::new();
    for law in LAWS {
        let digest = digests
            .get(law)
            .and_then(Value::as_str)
            .ok_or("missing law model digest")?;
        assert!(digest.starts_with("sha256:"));
        assert!(distinct_models.insert(digest));
        models.insert(law, digest.to_owned());
    }
    let analysis = row.get("analysis").ok_or("missing analysis")?;
    assert_eq!(s(analysis, "/method"), Some("affine-induction"));
    assert_eq!(
        analysis.get("witnessedWriters").and_then(Value::as_u64),
        Some(u64::try_from(writers.len())?)
    );
    let certs = analysis
        .get("writerCertificates")
        .and_then(Value::as_object)
        .ok_or("missing writer certificates")?;
    assert!(certs.keys().map(String::as_str).eq(writers.iter().copied()));
    let mut seen = BTreeSet::new();
    for &writer in writers {
        let by_law = certs
            .get(writer)
            .and_then(Value::as_object)
            .ok_or("missing writer certificates map")?;
        assert!(by_law.keys().map(String::as_str).eq(LAWS.iter().copied()));
        for law in LAWS {
            let cert = by_law.get(law).ok_or("missing law certificate")?;
            let id = s(cert, "/certificate").ok_or("missing certificate digest")?;
            assert!(id.starts_with("sha256:"));
            assert!(
                cert.get("branches")
                    .and_then(Value::as_u64)
                    .is_some_and(|n| n > 0)
            );
            assert!(seen.insert(id), "duplicate certificate for {writer}/{law}");
        }
    }
    assert_eq!(Some(seen.len()), writers.len().checked_mul(LAWS.len()));
    if writers.contains(&"acct.bump") {
        let cases = analysis
            .get("storageCertificates")
            .and_then(Value::as_object)
            .ok_or("missing storage proofs")?;
        assert!(cases.keys().map(String::as_str).eq(["acct.bump"]));
        let proofs = cases
            .get("acct.bump")
            .and_then(Value::as_array)
            .ok_or("missing bump range checks")?;
        let [proof] = proofs.as_slice() else {
            return Err("expected one independent storage check".into());
        };
        let id = s(proof, "/certificate").ok_or("missing storage certificate digest")?;
        assert!(id.starts_with("sha256:") && !seen.contains(id));
        assert_eq!(proof.get("checkedFields"), Some(&json!(["side"])));
        assert!(
            proof
                .get("branches")
                .and_then(Value::as_u64)
                .is_some_and(|n| n > 0)
        );
    } else {
        assert!(analysis.get("storageCertificates").is_none());
    }
    assert_local_grades(source, &models)
}

fn assert_unknown_row(source: &str, writers: &[&str]) -> Result<()> {
    let report = check(source, true)?;
    assert_eq!(
        report.pointer("/obligations/intent/records"),
        Some(&json!([]))
    );
    let row = find(
        &report,
        "/obligations/intent/objects",
        "/objectType",
        "acct.Account",
    )?;
    assert_eq!(s(row, "/status"), Some("unknown"), "{row}");
    assert_eq!(row.get("laws"), Some(&json!(LAWS)));
    assert_eq!(row.get("writers"), Some(&json!(writers)));
    assert_eq!(row.get("modelDigests"), Some(&json!({})));
    let goals = report
        .pointer("/obligations/goals")
        .and_then(Value::as_array)
        .ok_or("missing goals")?;
    for law in LAWS {
        let matched: Vec<_> = goals
            .iter()
            .filter(|goal| s(goal, "/subject") == Some(law))
            .collect();
        assert!(
            !matched.is_empty()
                && matched
                    .iter()
                    .all(|goal| s(goal, "/assessment") == Some("unknown"))
        );
    }
    check_grades(source, LAWS.len())
}

#[test]
fn disconnected_mixed_scale_laws_achieve_checked_proof_with_distinct_certificates() -> Result<()> {
    for spec in [&DAYS, &RATIO] {
        let open_guards = [OPEN_CREDIT, spec.open_guard];
        let adjust_guards = [ADJUST_CREDIT, spec.adjust_guard];
        let source = account_source(spec, &open_guards, &adjust_guards, None);
        assert_proved(&source, &BASE_WRITERS)?;
    }
    Ok(())
}

#[test]
fn removing_necessary_guard_on_either_scale_blocks_full_grade_while_other_law_preserves()
-> Result<()> {
    for spec in [&DAYS, &RATIO] {
        let both_open = [OPEN_CREDIT, spec.open_guard];
        let both_adjust = [ADJUST_CREDIT, spec.adjust_guard];
        let open_credit = [OPEN_CREDIT];
        let open_limit = [spec.open_guard];
        let adjust_credit = [ADJUST_CREDIT];
        let adjust_limit = [spec.adjust_guard];
        let cases: [(&[&str], &[&str], &str); 4] = [
            (&open_limit, &both_adjust, LIMIT_LAW),
            (&both_open, &adjust_limit, LIMIT_LAW),
            (&open_credit, &both_adjust, CREDIT_LAW),
            (&both_open, &adjust_credit, CREDIT_LAW),
        ];
        for (open_guards, adjust_guards, preserved) in cases {
            let source = account_source(spec, open_guards, adjust_guards, None);
            assert!(
                check_row(
                    &source,
                    "acct.Account",
                    &LAWS,
                    &BASE_WRITERS,
                    preserved,
                    true,
                )?
                .is_some()
            );
            check_grades(&source, LAWS.len())?;
        }
    }
    Ok(())
}

#[test]
fn extra_unrelated_computed_write_requires_storage_bound_guard() -> Result<()> {
    for spec in [&DAYS, &RATIO] {
        let open_guards = [OPEN_CREDIT, spec.open_guard];
        let adjust_guards = [ADJUST_CREDIT, spec.adjust_guard];
        let guarded = account_source(spec, &open_guards, &adjust_guards, Some(Some(SIDE_OK)));
        assert_proved(&guarded, &EXTRA_WRITERS)?;
        for guard in [None, Some(SIDE_WIDE), Some(SIDE_OTHER)] {
            let source = account_source(spec, &open_guards, &adjust_guards, Some(guard));
            assert_unknown_row(&source, &EXTRA_WRITERS)?;
        }
    }
    Ok(())
}
