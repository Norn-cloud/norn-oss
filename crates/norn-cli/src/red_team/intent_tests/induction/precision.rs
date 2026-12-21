use norn_checker_wasm::{
    law_honesty_with_context_json as honesty, rule_grades_with_context_json as grades,
};
use serde_json::{Value, json};

use super::{Result, check, context, fixture_envelopes};

const OBJECT: &str = "prec.Bucket";
const LAW: &str = "prec.bucket.balanced";
const BASE_WRITERS: [&str; 2] = ["prec.adjust", "prec.create"];
const EXTENDED_WRITERS: [&str; 3] = ["prec.adjust", "prec.create", "prec.raise"];
const FORCE_WRITERS: [&str; 3] = ["prec.adjust", "prec.create", "prec.force"];

const CREATE_GUARD: &str = "Norn.refuseIf(ctx.input.used > ctx.input.total, invalid)";
const ADJUST_GUARD: &str = "Norn.refuseIf(ctx.row.used + ctx.input.delta > ctx.row.total, invalid)";
const CREATE_AVAILABLE: &str = r#"(ctx.input.total - ctx.input.used) * E.dec("1.0000")"#;
const ADJUST_AVAILABLE: &str =
    r#"(ctx.row.total - (ctx.row.used + ctx.input.delta)) * E.dec("1.0000")"#;

const RAISE_WRITER: &str = r#"export const raise = Norn.action(prec, {
  id: "raise",
  pins: { row: Bucket },
  refusal: [invalid],
  input: { amount: T.decimal({ scale: 2, lo: "0.01", hi: "50.00" }) },
  decide: (ctx) => ({
    refuse: [Norn.refuseIf(ctx.row.total + ctx.input.amount > E.dec("100.00"), invalid)],
    write: {
      row: {
        total: ctx.row.total + ctx.input.amount,
        available: ctx.row.available + ctx.input.amount,
      },
    },
  }),
})"#;

const FORCE_WRITER: &str = r#"export const force = Norn.action(prec, {
  id: "force",
  pins: { row: Bucket },
  input: { used: Bucket.properties.used },
  decide: (ctx) => ({
    write: { row: { used: ctx.input.used } },
  }),
})"#;

fn replace_once(source: &str, from: &str, to: &str) -> String {
    assert_eq!(source.matches(from).count(), 1, "expected unique {from}");
    source.replacen(from, to, 1)
}

fn guard_clauses(guard: Option<&str>) -> (&'static str, String) {
    guard.map_or_else(
        || ("", String::new()),
        |expr| {
            (
                "\n  refusal: [invalid],",
                format!("\n    refuse: [{expr}],"),
            )
        },
    )
}

fn bucket_source(
    create_guard: Option<&str>,
    adjust_guard: Option<&str>,
    extra: Option<(&str, &str)>,
) -> String {
    let (create_refusal, create_refuse) = guard_clauses(create_guard);
    let (adjust_refusal, adjust_refuse) = guard_clauses(adjust_guard);
    let (extra_decl, grants) = match extra {
        Some((name, body)) => (format!("\n{body}\n"), format!("create, adjust, {name}")),
        None => (String::new(), "create, adjust".to_owned()),
    };
    format!(
        r#"import {{ E, Norn, T }} from "@norn/authoring/v2"

export const prec = Norn.domain({{
  namespace: "prec",
  version: "1.0.0",
  timezone: "UTC",
  scope: ["org", "environment"],
  access: "prec.access",
}})

export const Bucket = Norn.object(prec, {{
  name: "Bucket",
  implements: ["core.Process"],
  properties: {{
    total: T.decimal({{ scale: 2, lo: "0.00", hi: "100.00" }}),
    used: T.decimal({{ scale: 2, lo: "0.00", hi: "100.00" }}),
    available: T.decimal({{ scale: 6, lo: "0.000000", hi: "100.000000" }}),
  }},
  invariants: {{
    balanced: (r) => r.used <= r.total && r.available === r.total - r.used,
  }},
}})

export const invalid = Norn.refusal(prec, {{ code: "invalid", status: "precondition" }})

export const create = Norn.action(prec, {{
  id: "create",
  produces: {{ row: Bucket }},{create_refusal}
  input: {{ total: Bucket.properties.total, used: Bucket.properties.used }},
  decide: (ctx) => ({{{create_refuse}
    write: {{
      row: {{
        total: ctx.input.total,
        used: ctx.input.used,
        available: {CREATE_AVAILABLE},
      }},
    }},
  }}),
}})

export const adjust = Norn.action(prec, {{
  id: "adjust",
  pins: {{ row: Bucket }},{adjust_refusal}
  input: {{ delta: T.decimal({{ scale: 2, lo: "0.01", hi: "50.00" }}) }},
  decide: (ctx) => ({{{adjust_refuse}
    write: {{
      row: {{
        used: ctx.row.used + ctx.input.delta,
        available: {ADJUST_AVAILABLE},
      }},
    }},
  }}),
}})
{extra_decl}
export const access = Norn.access(prec, {{
  id: "access",
  roles: ["editor"],
  grants: {{ editor: [{grants}] }},
}})"#
    )
}

fn bucket_object(report: &Value) -> Result<&Value> {
    report["obligations"]["intent"]["objects"]
        .as_array()
        .ok_or("missing intent objects")?
        .iter()
        .find(|entry| entry["objectType"] == OBJECT)
        .ok_or_else(|| "missing prec.Bucket entry".into())
}

fn assert_grading(source: &str, digest: Option<&str>) -> Result<()> {
    let ctx = context();
    let raw = fixture_envelopes("book.ts", source)?;
    let candidates = crate::authoring::base_packs::strip_shadowed_v2_interface_stubs(&raw, &ctx)?;
    let proofs: Vec<Value> = serde_json::from_str(&honesty(&candidates, &ctx)?)?;
    let [proof] = proofs.as_slice() else {
        return Err("expected exactly one law".into());
    };
    assert_eq!(proof["lawId"], LAW);
    assert_eq!(proof["proof"], "structural");
    let grading: Value = serde_json::from_str(&grades(&candidates, &ctx)?)?;
    let items = grading["grades"].as_array().ok_or("missing local grades")?;
    let [grade] = items.as_slice() else {
        return Err("expected exactly one grade".into());
    };
    assert_eq!(grade["member"], LAW);
    assert_eq!(grade["meetsProofPolicy"], false);
    if let Some(model) = digest {
        let evidence = proof["evidenceDigest"]
            .as_str()
            .ok_or("missing evidence digest")?;
        let hex = evidence.strip_prefix("sha256:").unwrap_or(evidence);
        assert_eq!(hex.len(), 64);
        assert!(hex.bytes().all(|byte| byte.is_ascii_hexdigit()));
        assert_ne!(evidence, model);
        assert_eq!(grade["grade"], "local");
        assert_eq!(grade["evidenceKind"], "checked-proof");
        assert_eq!(grade["evidenceDigest"], evidence);
        assert_eq!(
            grade.get("modelDigest").and_then(Value::as_str),
            Some(model)
        );
    } else {
        assert!(proof.get("evidenceDigest").is_none());
        assert_eq!(grade["grade"], "unknown");
        assert_eq!(grade["evidenceKind"], "unknown");
        assert!(grade["evidenceDigest"].is_null());
        assert!(grade.get("modelDigest").is_none());
    }
    Ok(())
}

fn assert_proved(source: &str, expected_writers: &[&str]) -> Result<String> {
    let report = check(source, true)?;
    assert_eq!(
        report.pointer("/obligations/intent/records"),
        Some(&json!([]))
    );
    let row = bucket_object(&report)?;
    assert_eq!(row["status"], "checked-proof", "{row}");
    assert_eq!(row["laws"], json!([LAW]));
    assert_eq!(row["writers"], json!(expected_writers));
    assert!(row.get("preservation").is_none(), "{row}");
    let digests = row["modelDigests"]
        .as_object()
        .ok_or("missing model digests")?;
    assert_eq!(digests.len(), 1);
    let digest = digests
        .get(LAW)
        .and_then(Value::as_str)
        .ok_or("missing balanced digest")?;
    assert!(digest.starts_with("sha256:"));
    let analysis = &row["analysis"];
    assert_eq!(analysis["method"], "affine-induction");
    assert_eq!(
        analysis["witnessedWriters"].as_u64(),
        Some(u64::try_from(expected_writers.len())?)
    );
    assert_eq!(
        analysis["checkedFields"],
        json!(["available", "total", "used"])
    );
    assert_eq!(analysis["omittedRefusals"], json!({}));
    let certs = analysis["writerCertificates"]
        .as_object()
        .ok_or("missing writer certificates")?;
    assert!(
        certs
            .keys()
            .map(String::as_str)
            .eq(expected_writers.iter().copied())
    );
    for writer in expected_writers {
        let cert = &certs[*writer][LAW];
        assert!(
            cert["certificate"]
                .as_str()
                .is_some_and(|id| id.starts_with("sha256:"))
        );
        assert!(cert["branches"].as_u64().is_some_and(|n| n > 0));
        assert_eq!(cert["textObservations"], json!(0));
    }
    assert_grading(source, Some(digest))?;
    Ok(digest.to_owned())
}

fn assert_unproved(source: &str, expected_writers: &[&str], deny_preservation: bool) -> Result<()> {
    let report = check(source, true)?;
    assert_eq!(
        report.pointer("/obligations/intent/records"),
        Some(&json!([]))
    );
    let row = bucket_object(&report)?;
    assert_eq!(row["status"], "unknown", "{row}");
    assert_eq!(row["laws"], json!([LAW]));
    assert_eq!(row["writers"], json!(expected_writers));
    assert_eq!(row["modelDigests"], json!({}));
    assert!(
        row.pointer("/analysis/writerCertificates").is_none(),
        "{row}"
    );
    if deny_preservation {
        assert_eq!(row["preservation"][LAW]["status"], "unknown", "{row}");
        assert!(row["preservation"][LAW].get("digest").is_none(), "{row}");
    } else {
        assert!(
            row["analysis"]["reason"]
                .as_str()
                .is_some_and(|why| why.contains("could not witness reachable execution")),
            "{row}"
        );
        assert_eq!(
            row["preservation"][LAW]["status"], "checked-implication",
            "{row}"
        );
    }
    assert_grading(source, None)
}

#[test]
fn mixed_precision_record_proves_all_writers_and_updates_digest_on_safe_workflow() -> Result<()> {
    let base = bucket_source(Some(CREATE_GUARD), Some(ADJUST_GUARD), None);
    let base_digest = assert_proved(&base, &BASE_WRITERS)?;
    let extended = bucket_source(
        Some(CREATE_GUARD),
        Some(ADJUST_GUARD),
        Some(("raise", RAISE_WRITER)),
    );
    let extended_digest = assert_proved(&extended, &EXTENDED_WRITERS)?;
    assert_ne!(extended_digest, base_digest);
    let above_limit = replace_once(
        &extended,
        r#"ctx.row.total + ctx.input.amount > E.dec("100.00")"#,
        r#"ctx.row.total + ctx.input.amount > E.dec("100.01")"#,
    );
    assert_unproved(&above_limit, &EXTENDED_WRITERS, true)
}

#[test]
fn missing_or_vacuous_guard_unbounded_input_and_input_product_fail_closed() -> Result<()> {
    let base = bucket_source(Some(CREATE_GUARD), Some(ADJUST_GUARD), None);
    for missing in [
        bucket_source(None, Some(ADJUST_GUARD), None),
        bucket_source(Some(CREATE_GUARD), None, None),
    ] {
        assert_unproved(&missing, &BASE_WRITERS, true)?;
    }
    let vacuous_create =
        format!("{CREATE_GUARD}, Norn.refuseIf(ctx.input.used <= ctx.input.total, invalid)");
    let vacuous_adjust = format!(
        "{ADJUST_GUARD}, Norn.refuseIf(ctx.row.used + ctx.input.delta <= ctx.row.total, invalid)"
    );
    for vacuous in [
        bucket_source(Some(&vacuous_create), Some(ADJUST_GUARD), None),
        bucket_source(Some(CREATE_GUARD), Some(&vacuous_adjust), None),
    ] {
        assert_unproved(&vacuous, &BASE_WRITERS, false)?;
    }
    let wide_input = replace_once(
        &base,
        "total: Bucket.properties.total,",
        r#"total: T.decimal({ scale: 2, lo: "0.00", hi: "150.00" }),"#,
    );
    assert_unproved(&wide_input, &BASE_WRITERS, true)?;
    let input_product = replace_once(
        &replace_once(
            &replace_once(
                &base,
                "input: { total: Bucket.properties.total, used: Bucket.properties.used },",
                r#"input: { total: Bucket.properties.total, used: Bucket.properties.used, factor: T.decimal({ scale: 4, lo: "0.5000", hi: "1.0000" }) },"#,
            ),
            CREATE_GUARD,
            &format!(
                r#"{CREATE_GUARD}, Norn.refuseIf(ctx.input.factor !== E.dec("1.0000"), invalid)"#
            ),
        ),
        CREATE_AVAILABLE,
        "(ctx.input.total - ctx.input.used) * ctx.input.factor",
    );
    assert_unproved(&input_product, &BASE_WRITERS, true)
}

#[test]
fn unsafe_extra_edit_wrong_coefficient_and_swapped_inputs_fail_closed() -> Result<()> {
    let base = bucket_source(Some(CREATE_GUARD), Some(ADJUST_GUARD), None);
    let forced = bucket_source(
        Some(CREATE_GUARD),
        Some(ADJUST_GUARD),
        Some(("force", FORCE_WRITER)),
    );
    assert_unproved(&forced, &FORCE_WRITERS, true)?;
    for broken in [
        replace_once(
            &base,
            CREATE_AVAILABLE,
            r#"(ctx.input.total - ctx.input.used) * E.dec("0.5000")"#,
        ),
        replace_once(
            &base,
            CREATE_AVAILABLE,
            r#"(ctx.input.total - ctx.input.used) * E.dec("1.0001")"#,
        ),
        replace_once(
            &base,
            ADJUST_AVAILABLE,
            r#"(ctx.row.total - (ctx.row.used + ctx.input.delta)) * E.dec("0.5000")"#,
        ),
        replace_once(
            &base,
            CREATE_AVAILABLE,
            r#"(ctx.input.used - ctx.input.total) * E.dec("1.0000")"#,
        ),
        replace_once(
            &base,
            "total: ctx.input.total,\n        used: ctx.input.used,",
            "total: ctx.input.used,\n        used: ctx.input.total,",
        ),
    ] {
        assert_ne!(broken, base);
        assert_unproved(&broken, &BASE_WRITERS, true)?;
    }
    Ok(())
}
