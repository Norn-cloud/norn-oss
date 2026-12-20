use norn_checker_wasm::{
    analyze_obligations_json, check_artifact_set_json,
    check_artifact_set_with_obligations_json as check_with_obligations,
};
use serde_json::{Value, json};

use super::{Result, SOURCE, context, fixture_envelopes};

fn parse(raw: &str) -> Result<Value> {
    serde_json::from_str(raw).map_err(Into::into)
}

fn take_obligations(report: &mut Value) -> Result<Value> {
    report
        .as_object_mut()
        .ok_or("expected object")?
        .remove("obligations")
        .ok_or_else(|| "missing obligations".into())
}

#[test]
fn admitted_summary_matches_portable_and_retains_evidence_over_8mib() -> Result<()> {
    let artifacts = fixture_envelopes("book.ts", SOURCE)?;
    let ctx = context();
    let plain = parse(&check_artifact_set_json(&artifacts, &ctx)?)?;
    let mut native = parse(&check_with_obligations(&artifacts, &ctx)?)?;
    assert_eq!(native["admitted"], true);
    let obligations = take_obligations(&mut native)?;
    assert_eq!(native, plain);
    let portable = parse(&analyze_obligations_json(&artifacts, &ctx)?)?;
    assert_eq!(obligations, portable);
    assert_eq!(obligations["status"], "analyzed");
    let sha = plain["receipt"]["artifactSet"]["sha256"]
        .as_str()
        .ok_or("missing artifactSet sha256")?;
    assert_eq!(obligations["intent"]["artifactSetSha256"], sha);
    assert!(obligations["challengeSha256"].is_string());
    assert_eq!(
        obligations["intent"]["objects"][0]["writers"],
        json!(["book.create", "book.post"])
    );
    let (prefix, rest) = ctx.split_once('[').ok_or("missing base array")?;
    let padded = format!("{prefix}[{}{rest}", " ".repeat(8_400_000));
    assert!(artifacts.len().saturating_add(padded.len()) > 8_388_608);
    let portable_padded = parse(&analyze_obligations_json(&artifacts, &padded)?)?;
    assert_eq!(portable_padded["status"], "unavailable");
    assert!(
        portable_padded["reason"]
            .as_str()
            .is_some_and(|reason| reason.contains("8388608"))
    );
    let mut over = parse(&check_with_obligations(&artifacts, &padded)?)?;
    assert_eq!(over["admitted"], true);
    assert_eq!(over["receipt"], plain["receipt"]);
    assert_eq!(over["receiptSha256"], plain["receiptSha256"]);
    assert_eq!(take_obligations(&mut over)?, obligations);
    for (bad_artifacts, bad_ctx) in [("{", "{}"), ("[]", "{")] {
        let err = check_with_obligations(bad_artifacts, bad_ctx);
        assert!(err.is_err());
        assert_eq!(err, check_artifact_set_json(bad_artifacts, bad_ctx));
    }
    for refused in [r#"[{"unknown":true}]"#, artifacts.as_str()] {
        let expected = parse(&check_artifact_set_json(refused, "{}")?)?;
        let actual = parse(&check_with_obligations(refused, "{}")?)?;
        assert_eq!(actual["admitted"], false);
        assert!(actual.get("obligations").is_none());
        assert_eq!(actual, expected);
    }
    Ok(())
}
