use norn_checker_wasm::{
    law_honesty_with_context_json as honesty, rule_grades_with_context_json as grades,
};
use serde_json::{Value, json};

use super::journal::{find, s};
use super::{Result, check, context, fixture_envelopes};

const DIRECT: &str = "inv.bin.non_negative";
const LAWS: [&str; 2] = ["inv.active_depot", DIRECT];
const WRITERS: [&str; 2] = ["inv.create", "inv.update"];

fn arr<'a>(v: &'a Value, p: &str) -> Result<&'a [Value]> {
    v.pointer(p)
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .ok_or_else(|| p.into())
}

fn bin_source(guarded_update: bool) -> String {
    let guard = "Norn.refuseIf(ctx.input.stock < 0, negative)";
    let (refusal, refuse) = if guarded_update {
        (" refusal: [negative],", format!(" refuse: [{guard}],"))
    } else {
        ("", String::new())
    };
    format!(
        r#"import {{ Norn, T }} from "@norn/authoring/v2"
export const inv = Norn.domain({{ namespace: "inv", version: "1.0.0", timezone: "UTC", scope: ["org", "environment"], access: "inv.access" }})
export const Depot = Norn.object(inv, {{ name: "Depot", implements: ["core.Process"], properties: {{ active: T.bool() }} }})
export const Bin = Norn.object(inv, {{
  name: "Bin", implements: ["core.Process"],
  properties: {{ stock: T.int({{ lo: -50, hi: 50 }}), note: T.text({{ maxBytes: 48 }}) }},
  links: {{ depot: T.link(Depot, "one") }},
  invariants: {{ non_negative: (b) => b.stock >= 0 }},
}})
export const activeDepot = Norn.law(inv, {{ id: "active_depot", on: Bin, invariant: (b) => b.depot.active }})
export const negative = Norn.refusal(inv, {{ code: "negative_stock", status: "precondition" }})
export const create = Norn.action(inv, {{
  id: "create", pins: {{ depot: Depot }}, produces: {{ bin: Bin }}, refusal: [negative],
  input: {{ stock: Bin.properties.stock, note: Bin.properties.note }},
  decide: (ctx) => ({{ refuse: [{guard}], write: {{ bin: {{ stock: ctx.input.stock, note: ctx.input.note, depot: ctx.depot }} }} }}),
}})
export const update = Norn.action(inv, {{
  id: "update", pins: {{ bin: Bin }},{refusal}
  input: {{ stock: Bin.properties.stock }},
  decide: (ctx) => ({{{refuse} write: {{ bin: {{ stock: ctx.input.stock }} }} }}),
}})
export const access = Norn.access(inv, {{ id: "access", roles: ["editor"], grants: {{ editor: [create, update] }} }})"#
    )
}

pub(crate) fn check_entry(entry: &Value, writers: &[&str], proved: bool) -> Result<Option<String>> {
    assert_eq!(
        s(entry, "/status"),
        Some(if proved {
            "checked-implication"
        } else {
            "unknown"
        }),
        "{entry}"
    );
    assert_eq!(s(entry, "/scope"), Some("typed_row_proposals"));
    assert_eq!(s(entry, "/reachability"), Some("unknown"));
    assert_eq!(entry.get("writers"), Some(&json!(writers)));
    if !proved {
        assert!(entry.get("digest").is_none() && entry.get("writerCertificates").is_none());
        assert!(s(entry, "/reason").is_some_and(|why| !why.is_empty()));
        return Ok(None);
    }
    let digest = s(entry, "/digest").ok_or("missing digest")?;
    assert!(digest.starts_with("sha256:"));
    let proofs = entry
        .get("writerCertificates")
        .and_then(Value::as_object)
        .ok_or("writer certificates")?;
    assert!(
        proofs
            .keys()
            .map(String::as_str)
            .eq(writers.iter().copied())
    );
    for proof in proofs.values() {
        let cases = match proof.get("aliasCases") {
            Some(many) => many.as_array().ok_or("expected alias cases")?.as_slice(),
            None => std::slice::from_ref(proof),
        };
        let mut total = 0_u64;
        for case in cases {
            assert!(s(case, "/certificate").is_some_and(|id| id.starts_with("sha256:")));
            assert!(case.get("omittedRefusals").is_some_and(Value::is_u64));
            assert!(case.get("weakenedRefusals").is_some_and(Value::is_u64));
            assert!(arr(case, "/peerReads")?.len() <= 16);
            assert!(
                case.get("textObservations")
                    .and_then(Value::as_u64)
                    .is_some_and(|n| n <= 16)
            );
            for field in ["/bindings", "/checkedFields"] {
                let names = arr(case, field)?;
                assert!(matches!(names, [_, ..]) && names.iter().all(Value::is_string));
            }
            total = total
                .checked_add(
                    case.get("branches")
                        .and_then(Value::as_u64)
                        .ok_or("branches")?,
                )
                .ok_or("branch count overflow")?;
        }
        assert_eq!(proof.get("branches").and_then(Value::as_u64), Some(total));
        assert!(s(proof, "/certificate").is_some_and(|id| id.starts_with("sha256:")));
        assert!(
            proof
                .get("branches")
                .and_then(Value::as_u64)
                .is_some_and(|n| n > 0)
        );
    }
    Ok(Some(digest.to_owned()))
}

pub(super) fn check_row(
    source: &str,
    name: &str,
    laws: &[&str],
    writers: &[&str],
    direct: &str,
    proved: bool,
) -> Result<Option<String>> {
    let report = check(source, true)?;
    assert_eq!(
        report.pointer("/obligations/intent/records"),
        Some(&json!([]))
    );
    let row = find(&report, "/obligations/intent/objects", "/objectType", name)?;
    assert_eq!(s(row, "/status"), Some("unknown"));
    assert_eq!(row.get("laws"), Some(&json!(laws)));
    assert_eq!(row.get("writers"), Some(&json!(writers)));
    assert_eq!(row.get("modelDigests"), Some(&json!({})));
    let map = row
        .pointer("/preservation")
        .and_then(Value::as_object)
        .ok_or("preservation")?;
    assert_eq!(map.len(), laws.len());
    let digest = check_entry(map.get(direct).ok_or("direct")?, writers, proved)?;
    for &law in laws {
        if law != direct {
            assert!(check_entry(map.get(law).ok_or("additional law")?, writers, false)?.is_none());
        }
        let goals: Vec<_> = arr(&report, "/obligations/goals")?
            .iter()
            .filter(|g| s(g, "/subject") == Some(law))
            .collect();
        assert!(!goals.is_empty() && goals.iter().all(|g| s(g, "/assessment") == Some("unknown")));
    }
    Ok(digest)
}

fn check_bin(source: &str, proved: bool) -> Result<Option<String>> {
    check_row(source, "inv.Bin", &LAWS, &WRITERS, DIRECT, proved)
}

pub(super) fn assert_no_proof_policy_grant(source: &str) -> Result<()> {
    check_grades(source, LAWS.len())
}

fn check_local_grade(source: &str, law: &str, model_digest: &str) -> Result<()> {
    let ctx = context();
    let raw = fixture_envelopes("book.ts", source)?;
    let candidates = crate::authoring::base_packs::strip_shadowed_v2_interface_stubs(&raw, &ctx)?;
    let proofs: Vec<Value> = serde_json::from_str(&honesty(&candidates, &ctx)?)?;
    let [proof] = proofs.as_slice() else {
        return Err("expected one law honesty entry".into());
    };
    assert_eq!(s(proof, "/lawId"), Some(law));
    assert_eq!(s(proof, "/proof"), Some("structural"));
    let evidence = s(proof, "/evidenceDigest").ok_or("missing evidence digest")?;
    let digest = evidence.strip_prefix("sha256:").unwrap_or(evidence);
    assert_eq!(digest.len(), 64);
    assert!(digest.bytes().all(|byte| byte.is_ascii_hexdigit()));
    assert_ne!(evidence, model_digest);
    let report: Value = serde_json::from_str(&grades(&candidates, &ctx)?)?;
    let items = report
        .pointer("/grades")
        .and_then(Value::as_array)
        .ok_or("missing grades")?;
    let [grade] = items.as_slice() else {
        return Err("expected one grade entry".into());
    };
    assert_eq!(s(grade, "/member"), Some(law));
    assert_eq!(s(grade, "/grade"), Some("local"));
    assert_eq!(s(grade, "/evidenceKind"), Some("checked-proof"));
    assert_eq!(s(grade, "/evidenceDigest"), Some(evidence));
    assert_eq!(s(grade, "/modelDigest"), Some(model_digest));
    assert_eq!(grade.get("meetsProofPolicy"), Some(&json!(false)));
    Ok(())
}

pub(super) fn check_proved_row(
    source: &str,
    subject: &str,
    law: &str,
    writers: &[&str],
    with_text: bool,
) -> Result<String> {
    let report = check(source, true)?;
    assert_eq!(
        report.pointer("/obligations/intent/records"),
        Some(&json!([]))
    );
    let row = find(
        &report,
        "/obligations/intent/objects",
        "/objectType",
        subject,
    )?;
    assert_eq!(s(row, "/status"), Some("checked-proof"), "{row}");
    assert_eq!(row.get("laws"), Some(&json!([law])));
    assert_eq!(row.get("writers"), Some(&json!(writers)));
    assert!(row.get("preservation").is_none(), "{row}");
    let digests = row
        .get("modelDigests")
        .and_then(Value::as_object)
        .ok_or("missing model digests")?;
    assert_eq!(digests.len(), 1);
    let digest = digests
        .get(law)
        .and_then(Value::as_str)
        .ok_or("missing law digest")?;
    assert!(digest.starts_with("sha256:"));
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
    for &writer in writers {
        let cert = certs
            .get(writer)
            .and_then(|map| map.get(law))
            .ok_or("missing law certificate")?;
        assert!(s(cert, "/certificate").is_some_and(|id| id.starts_with("sha256:")));
        assert!(
            cert.get("branches")
                .and_then(Value::as_u64)
                .is_some_and(|n| n > 0)
        );
        let observations = cert
            .get("textObservations")
            .and_then(Value::as_u64)
            .ok_or("missing text observation count")?;
        assert_eq!(observations > 0, with_text, "{writer}: {cert}");
    }
    check_local_grade(source, law, digest)?;
    Ok(digest.to_owned())
}

pub(super) fn check_grades(source: &str, count: usize) -> Result<()> {
    let ctx = context();
    let raw = fixture_envelopes("inv.ts", source)?;
    let candidates = crate::authoring::base_packs::strip_shadowed_v2_interface_stubs(&raw, &ctx)?;
    let proofs: Vec<Value> = serde_json::from_str(&honesty(&candidates, &ctx)?)?;
    let report: Value = serde_json::from_str(&grades(&candidates, &ctx)?)?;
    let items = arr(&report, "/grades")?;
    assert_eq!((proofs.len(), items.len()), (count, count));
    assert!(proofs.iter().all(|law| {
        s(law, "/proof") == Some("structural") && law.get("evidenceDigest").is_none()
    }));
    assert!(items.iter().all(|item| {
        s(item, "/grade") == Some("unknown")
            && s(item, "/evidenceKind") == Some("unknown")
            && item.get("evidenceDigest").is_some_and(Value::is_null)
            && item.get("modelDigest").is_none()
            && item.get("meetsProofPolicy") == Some(&json!(false))
    }));
    Ok(())
}

#[test]
fn direct_invariant_reports_preservation_without_granting_row_proof() -> Result<()> {
    let source = bin_source(true);
    assert!(check_bin(&source, true)?.is_some());
    assert_no_proof_policy_grant(&source)
}

#[test]
fn metadata_change_updates_preservation_digest() -> Result<()> {
    let base = bin_source(true);
    let altered = base.replace("maxBytes: 48", "maxBytes: 45");
    assert_ne!(base, altered);
    let first = check_bin(&base, true)?.ok_or("first digest")?;
    let second = check_bin(&altered, true)?.ok_or("second digest")?;
    assert_ne!(first, second);
    Ok(())
}

#[test]
fn removing_update_guard_revokes_preservation_despite_guarded_create() -> Result<()> {
    let source = bin_source(false);
    assert!(check_bin(&source, false)?.is_none());
    assert_no_proof_policy_grant(&source)
}
