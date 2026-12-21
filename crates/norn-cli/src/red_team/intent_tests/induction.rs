use serde_json::{Value, json};

use super::{Result, check, context, fixture_envelopes};

mod aligned;
mod components;
mod context;
mod coupled;
mod custom_fields;
mod funding;
mod guard_inputs;
mod inherited;
mod linked_identity;
mod many;
mod mixed_guards;
mod optional;
mod paired_reads;
mod precision;
mod private_note;
mod shared_target;
mod transfer;

const BASE_GUARD: &str = "Norn.refuseIf(ctx.input.amount > ctx.row.limit, overLimit)";

const RAISE_WRITER: &str = r#"export const raise = Norn.action(cap, {
  id: "raise",
  pins: { target: Counter },
  input: { next: Counter.properties.limit },
  refusal: [overLimit],
  decide: ctx => ({
    refuse: [Norn.refuseIf(ctx.target.used > ctx.input.next, overLimit)],
    write: { target: { limit: ctx.input.next } },
  }),
})"#;

const FORCE_WRITER: &str = r#"export const force = Norn.action(cap, {
  id: "force",
  pins: { row: Counter },
  input: { amount: Counter.properties.used },
  decide: ctx => ({
    write: { row: { used: ctx.input.amount } },
  }),
})"#;

fn counter_source(guard: Option<&str>, extra: Option<(&str, &str)>, with_goal: bool) -> String {
    let uses_refusal = guard.is_some() || extra.is_some_and(|(_, body)| body.contains("overLimit"));
    let refusal = if uses_refusal {
        "\nexport const overLimit = Norn.refusal(cap, { code: \"over_limit\", status: \"precondition\" })\n"
    } else {
        ""
    };
    let record = match guard {
        Some(items) => format!(
            r#"export const record = Norn.action(cap, {{
  id: "record",
  pins: {{ row: Counter }},
  input: {{ amount: Counter.properties.used }},
  refusal: [overLimit],
  decide: ctx => ({{
    refuse: [{items}],
    write: {{ row: {{ used: ctx.input.amount }} }},
  }}),
}})"#
        ),
        None => r#"export const record = Norn.action(cap, {
  id: "record",
  pins: { row: Counter },
  input: { amount: Counter.properties.used },
  decide: ctx => ({
    write: { row: { used: ctx.input.amount } },
  }),
})"#
        .to_owned(),
    };
    let (extra_decl, grants) = match extra {
        Some((name, body)) => (format!("\n{body}\n"), format!("seed, record, {name}")),
        None => (String::new(), "seed, record".to_owned()),
    };
    let goal = if with_goal {
        r#"
export const keepBounded = Norn.goal(cap, {
  id: "keep_bounded",
  name: "Keep counter within limit",
  priorityTier: "strategic_mission",
  scopeOwner: "ops",
})

export const boundLimit = Norn.constraint(cap, {
  id: "bound_limit",
  name: "Used stays within limit",
  goal: keepBounded,
  priorityTier: "legal_normative",
  law: bounded,
  rationale: "Every row keeps used at or below limit.",
})
"#
    } else {
        ""
    };
    format!(
        r#"import {{ Norn, T }} from "@norn/authoring/v2"

export const cap = Norn.domain({{
  namespace: "cap",
  version: "1.0.0",
  timezone: "UTC",
  scope: ["org", "environment"],
  access: "cap.access",
}})

export const Counter = Norn.object(cap, {{
  name: "Counter",
  implements: ["core.Process"],
  properties: {{
    used: T.int({{ lo: 0, hi: 1000000 }}),
    limit: T.int({{ lo: 0, hi: 1000000 }}),
  }},
}})

export const bounded = Norn.law(cap, {{
  id: "bounded",
  on: Counter,
  invariant: r => r.used <= r.limit,
}})
{refusal}
export const seed = Norn.action(cap, {{
  id: "seed",
  produces: {{ row: Counter }},
  input: {{ amount: Counter.properties.limit }},
  decide: ctx => ({{
    write: {{ row: {{ used: ctx.input.amount, limit: ctx.input.amount }} }},
  }}),
}})

{record}
{extra_decl}
export const access = Norn.access(cap, {{
  id: "access",
  roles: ["writer"],
  grants: {{ writer: [{grants}] }},
}})
{goal}"#
    )
}

fn counter_object(report: &Value) -> Result<&Value> {
    report["obligations"]["intent"]["objects"]
        .as_array()
        .ok_or("missing intent objects")?
        .iter()
        .find(|entry| entry["objectType"] == "cap.Counter")
        .ok_or_else(|| "missing cap.Counter entry".into())
}

fn assert_checked_proof(
    source: &str,
    with_goal: bool,
    expected_writers: &[&str],
) -> Result<String> {
    let report = check(source, true)?;
    let object = counter_object(&report)?;
    assert_eq!(object["status"], "checked-proof");
    assert_eq!(object["laws"], json!(["cap.bounded"]));
    assert_eq!(object["writers"], json!(expected_writers));
    let digests = object["modelDigests"]
        .as_object()
        .ok_or("missing model digests")?;
    assert_eq!(digests.len(), 1);
    let digest = digests
        .get("cap.bounded")
        .and_then(Value::as_str)
        .ok_or("missing bounded digest")?;
    assert!(digest.starts_with("sha256:"));
    let records = report["obligations"]["intent"]["records"]
        .as_array()
        .ok_or("missing intent records")?;
    if with_goal {
        let goal = records
            .iter()
            .find(|row| row["objectType"] == "goals.Goal")
            .ok_or("missing goal record")?;
        assert_eq!(goal["values"]["id"], "cap.keep_bounded");
        assert_eq!(goal["status"], "linked");
        let constraint = records
            .iter()
            .find(|row| row["objectType"] == "goals.Constraint")
            .ok_or("missing constraint record")?;
        assert_eq!(constraint["values"]["id"], "cap.bound_limit");
        assert_eq!(constraint["law"], "cap.bounded");
        assert_eq!(constraint["on"], "cap.Counter");
        assert_eq!(constraint["status"], "checked-proof");
    } else {
        assert_eq!(
            report.pointer("/obligations/intent/records"),
            Some(&json!([]))
        );
    }
    let analysis = &object["analysis"];
    assert_eq!(analysis["method"], "affine-induction");
    assert_eq!(analysis["witnessedWriters"], expected_writers.len());
    for writer in expected_writers {
        let cert = &analysis["writerCertificates"][*writer]["cap.bounded"];
        assert!(
            cert["certificate"]
                .as_str()
                .is_some_and(|s| s.starts_with("sha256:"))
        );
        assert!(cert["branches"].as_u64().is_some_and(|n| n > 0));
    }
    assert_grading(source, Some(digest))?;
    Ok(digest.to_owned())
}

fn assert_unproved(source: &str, with_goal: bool) -> Result<()> {
    let report = check(source, !with_goal)?;
    let object = counter_object(&report)?;
    assert_eq!(object["status"], "unknown");
    assert_eq!(object["modelDigests"], json!({}));
    if with_goal {
        let constraint = report["obligations"]["intent"]["records"]
            .as_array()
            .ok_or("missing intent records")?
            .iter()
            .find(|row| row["objectType"] == "goals.Constraint")
            .ok_or("missing constraint record")?;
        assert_eq!(constraint["law"], "cap.bounded");
        assert_eq!(constraint["status"], "unknown");
    }
    assert_grading(source, None)
}

fn assert_grading(source: &str, digest: Option<&str>) -> Result<()> {
    let artifacts = fixture_envelopes("book.ts", source)?;
    let proofs: Vec<Value> = serde_json::from_str(
        &norn_checker_wasm::law_honesty_with_context_json(&artifacts, &context())?,
    )?;
    let [proof] = proofs.as_slice() else {
        return Err("expected exactly one law".into());
    };
    assert_eq!(proof["lawId"], "cap.bounded");
    assert_eq!(proof["proof"], "structural");
    let grading: Value = serde_json::from_str(&norn_checker_wasm::rule_grades_with_context_json(
        &artifacts,
        &context(),
    )?)?;
    let grades = grading["grades"].as_array().ok_or("missing local grades")?;
    let [grade] = grades.as_slice() else {
        return Err("expected exactly one grade".into());
    };
    assert_eq!(grade["member"], "cap.bounded");
    assert_eq!(grade["meetsProofPolicy"], false);
    if let Some(model) = digest {
        assert!(proof["evidenceDigest"].is_string());
        assert_ne!(proof["evidenceDigest"], model);
        assert_eq!(grade["grade"], "local");
        assert_eq!(grade["evidenceKind"], "checked-proof");
        assert_eq!(grade["evidenceDigest"], proof["evidenceDigest"]);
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

#[test]
fn wide_journals_check_every_guarded_writer_and_joint_invariant() -> Result<()> {
    for source in [
        super::SOURCE.replace("hi: 3", "hi: 5000"),
        super::quantity_journal().replace("0.03", "5000.00"),
    ] {
        let report = check(&source, true)?;
        let model = &report["obligations"]["intent"]["objects"][0];
        assert_eq!(model["status"], "checked-proof", "{model}");
        assert_eq!(model["analysis"]["witnessedWriters"], 2);
        for law in ["book.balanced", "book.matching_draft"] {
            assert!(model["modelDigests"][law].is_string());
            for writer in ["book.create", "book.post"] {
                assert!(
                    model["analysis"]["writerCertificates"][writer][law]["certificate"].is_string()
                );
            }
        }
        let never = source.replace(
            "refuseIf(ctx.voucher.posted",
            "refuseIf(!ctx.voucher.posted",
        );
        let refused = check(&never, false)?;
        let row = &refused["obligations"]["intent"]["objects"][0];
        assert_eq!(row["status"], "unknown");
        assert_eq!(row["modelDigests"], json!({}));
    }
    Ok(())
}

#[test]
fn linear_row_induction_proves_bounded_row_with_and_without_goals() -> Result<()> {
    for with_goal in [false, true] {
        let base = counter_source(Some(BASE_GUARD), None, with_goal);
        let base_digest = assert_checked_proof(&base, with_goal, &["cap.record", "cap.seed"])?;
        let extended = counter_source(Some(BASE_GUARD), Some(("raise", RAISE_WRITER)), with_goal);
        let extended_digest = assert_checked_proof(
            &extended,
            with_goal,
            &["cap.raise", "cap.record", "cap.seed"],
        )?;
        assert_ne!(extended_digest, base_digest);
    }
    Ok(())
}

#[test]
fn display_metadata_keeps_the_proof_bound_to_the_actual_declarations() -> Result<()> {
    let source = counter_source(Some(BASE_GUARD), None, true);
    let writers = ["cap.record", "cap.seed"];
    let plain = assert_checked_proof(&source, true, &writers)?;
    let labelled = source.replace(
        r#"name: "Counter","#,
        r#"name: "Counter", title: "Capacity", summaryColumns: ["used", "limit"], fields: { used: { label: "In use" } },"#,
    );
    let display = assert_checked_proof(&labelled, true, &writers)?;
    assert_ne!(display, plain);
    let explained = labelled.replace(
        r#"code: "over_limit","#,
        r#"code: "over_limit", message: "The amount exceeds the limit.","#,
    );
    assert_ne!(display, assert_checked_proof(&explained, true, &writers)?);
    assert_unproved(
        &explained.replace(
            BASE_GUARD,
            "Norn.refuseIf(ctx.input.amount < ctx.row.limit, overLimit)",
        ),
        true,
    )
}

#[test]
fn optional_guard_outside_the_row_cannot_disable_a_proof_or_justify_an_unsafe_writer() -> Result<()>
{
    let extra = "Norn.refuseIf(E.isSome(ctx.input.review), overLimit)";
    let with_review = counter_source(Some(BASE_GUARD), None, false)
        .replace("import { Norn, T }", "import { E, Norn, T }")
        .replace(
            "amount: Counter.properties.used",
            "amount: Counter.properties.used, review: T.option(T.date())",
        )
        .replace(BASE_GUARD, &format!("{BASE_GUARD}, {extra}"));
    let writers = ["cap.record", "cap.seed"];
    assert_checked_proof(&with_review, false, &writers)?;
    let report = check(&with_review, true)?;
    assert_eq!(
        counter_object(&report)?["analysis"]["omittedRefusals"]["cap.record"],
        1
    );
    assert_unproved(&with_review.replace(&format!("{BASE_GUARD}, "), ""), false)
}

#[test]
fn unguarded_or_missing_guard_writer_invalidates_row_induction() -> Result<()> {
    for (guard, extra) in [
        (None, None),
        (Some(BASE_GUARD), Some(("force", FORCE_WRITER))),
    ] {
        for with_goal in [false, true] {
            let source = counter_source(guard, extra, with_goal);
            assert_unproved(&source, with_goal)?;
        }
    }
    Ok(())
}

#[test]
fn vacuous_guard_blocking_all_inputs_refuses_induction_credit() -> Result<()> {
    for guard in [
        "Norn.refuseIf(ctx.input.amount >= 0, overLimit)",
        "Norn.refuseIf(ctx.input.amount > ctx.row.limit, overLimit), Norn.refuseIf(ctx.input.amount <= ctx.row.limit, overLimit)",
    ] {
        for with_goal in [false, true] {
            let source = counter_source(Some(guard), None, with_goal);
            assert_unproved(&source, with_goal)?;
        }
    }
    Ok(())
}
