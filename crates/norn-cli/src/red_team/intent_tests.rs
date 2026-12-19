use serde_json::{Value, json};

use super::{check_with_red_team, tests::fixture_envelopes};
use crate::authoring::base_packs::foundation_artifacts_json;

const SOURCE: &str = include_str!("../../../../tools/norn-ts/examples/journal-intent.ts");
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

fn context() -> String {
    format!(r#"{{"base":{}}}"#, foundation_artifacts_json())
}

fn check(source: &str, expected: bool) -> Result<Value> {
    let artifacts = fixture_envelopes("book.ts", source)?;
    let (report, admitted) = check_with_red_team(&artifacts, &context())?;
    let value: Value = serde_json::from_str(&report)?;
    assert_eq!(admitted, expected, "{}", value["diagnostics"]);
    Ok(value)
}

#[test]
fn intent_resolves_to_existing_goal_types_and_actual_writers() -> Result<()> {
    let source = format!(
        r#"{SOURCE}
export const inspect = Norn.action(book, {{ id: "inspect", pins: {{ voucher: Voucher }}, refusal: [alreadyPosted], decide: ctx => ({{ refuse: [Norn.refuseIf(ctx.voucher.posted, alreadyPosted)], write: {{}} }}) }})
"#
    );
    let value = check(&source, true)?;
    let summary = &value["obligations"];
    assert_eq!(summary["totalGoals"], 6);
    let graph = &summary["intent"];
    assert_eq!(
        graph["artifactSetSha256"],
        value["receipt"]["artifactSet"]["sha256"]
    );
    let object = &graph["objects"][0];
    assert_eq!(
        object["laws"],
        json!(["book.balanced", "book.matching_draft"])
    );
    assert_eq!(object["writers"], json!(["book.create", "book.post"]));
    assert_eq!(object["readPins"], json!(["book.inspect"]));
    assert_eq!(object["analysis"]["cases"], 12);
    assert_eq!(object["analysis"]["reachable"], 8);
    let records = graph["records"].as_array().ok_or("missing records")?;
    let find = |name: &str| records.iter().find(|row| row["objectType"] == name);
    let goal = find("goals.Goal").ok_or("missing goal")?;
    let constraint = find("goals.Constraint").ok_or("missing constraint")?;
    let objective = find("goals.Objective").ok_or("missing objective")?;
    assert_eq!(constraint["links"]["goal"], goal["values"]["id"]);
    assert_eq!(constraint["law"], "book.balanced");
    assert_eq!(
        constraint["checkedOntologyLaws"],
        json!(["goals.Constraint.safety_non_compensatory"])
    );
    assert_eq!(
        objective["checkedOntologyLaws"],
        json!([
            "goals.Objective.non_negative_weight",
            "goals.Objective.valid_bounds"
        ])
    );
    let registry = graph["standalone"]
        .as_array()
        .ok_or("missing registry inventory")?;
    assert!(
        registry
            .iter()
            .any(|entry| entry["id"] == "goals.Objective.valid_bounds"
                && entry["rowEnforcement"] == "declared-only"
                && entry["preservation"] == "unknown")
    );
    assert_eq!(constraint["on"], "book.Voucher");
    assert_eq!(constraint["status"], "exhaustive-finite");
    assert_eq!(objective["links"]["goal"], constraint["links"]["goal"]);
    assert_eq!(objective["values"]["metric_expr"], "book.pending.rows");
    assert_eq!(objective["status"], "unmeasured");
    let artifacts = fixture_envelopes("book.ts", &source)?;
    let proofs: Vec<Value> = serde_json::from_str(
        &norn_checker_wasm::law_honesty_with_context_json(&artifacts, &context())?,
    )?;
    assert_eq!(proofs.len(), 2);
    assert!(
        proofs
            .iter()
            .all(|law| law["proof"] == "exhaustive-finite" && law["evidenceDigest"].is_string())
    );
    Ok(())
}

#[test]
fn induction_gap_requires_a_lemma_established_by_all_writers() -> Result<()> {
    let (prefix, rest) = SOURCE
        .split_once("export const matchingDraft")
        .ok_or("missing law")?;
    let (_, tail) = rest
        .split_once("export const alreadyPosted")
        .ok_or("missing action")?;
    let source = format!("{prefix}export const alreadyPosted{tail}");
    let value = check(&source, false)?;
    let row = &value["obligations"]["intent"]["objects"][0];
    assert_eq!(row["status"], "induction_gap");
    let advice = &row["analysis"]["suggestion"];
    assert_eq!(advice["kind"], "invariant");
    assert_eq!(advice["left"], "credit");
    assert_eq!(advice["right"], "debit");
    assert!(row["analysis"].get("scenario").is_none());
    let broken = source.replace("credit: ctx.input.amount", "credit: 0");
    let value = check(&broken, false)?;
    let row = &value["obligations"]["intent"]["objects"][0];
    assert_eq!(row["status"], "counterexample");
    assert_eq!(
        row["analysis"]["scenario"]["steps"][0]["action"],
        "book.create"
    );
    assert_eq!(
        row["analysis"]["scenario"]["steps"][1]["action"],
        "book.post"
    );
    assert_ne!(row["analysis"]["suggestion"]["kind"], "invariant");
    Ok(())
}

#[test]
fn guard_and_field_repairs_are_checked_on_all_proposals() -> Result<()> {
    let broken = SOURCE.replace("credit: ctx.input.amount", "credit: 0");
    let value = check(&broken, false)?;
    let fix = &value["obligations"]["intent"]["objects"][0]["analysis"]["suggestion"];
    let graph = &value["obligations"]["intent"];
    assert_eq!(
        graph["objects"][0]["analysis"]["witness"]["violatedLaws"],
        json!(["book.matching_draft"])
    );
    assert!(graph["records"].as_array().is_some_and(|records| {
        records
            .iter()
            .any(|item| item["law"] == "book.balanced" && item["status"] == "blocked_by_joint_laws")
    }));
    assert_eq!(fix["kind"], "assignment");
    assert_eq!(fix["field"], "credit");
    assert_eq!(fix["from"], "input.amount");
    let independent = SOURCE
        .replace(
            "amount: Voucher.properties.debit",
            "amount: Voucher.properties.debit, other: Voucher.properties.credit",
        )
        .replace("credit: ctx.input.amount", "credit: ctx.input.other");
    let value = check(&independent, false)?;
    let fix = &value["obligations"]["intent"]["objects"][0]["analysis"]["suggestion"];
    assert_eq!(fix["kind"], "refusal");
    assert_eq!(fix["action"], "book.create");
    let corrected = independent.replace("input: { amount:", "refusal:[alreadyPosted], input: { amount:")
        .replace("write: { voucher: { debit:", "refuse:[Norn.refuseIf(ctx.input.amount !== ctx.input.other, alreadyPosted)], write: { voucher: { debit:");
    let accepted = check(&corrected, true)?;
    assert_eq!(
        accepted["obligations"]["intent"]["objects"][0]["status"],
        "exhaustive-finite"
    );
    Ok(())
}

#[test]
fn hard_intent_refuses_vacuity_budget_exhaustion_and_wrong_bindings() -> Result<()> {
    for source in [
        SOURCE.replace("hi: 3", "hi: 5000"),
        SOURCE.replace(
            "refuseIf(ctx.voucher.posted",
            "refuseIf(!ctx.voucher.posted",
        ),
    ] {
        let value = check(&source, false)?;
        let row = &value["obligations"]["intent"]["objects"][0];
        assert_eq!(row["status"], "unknown");
        assert!(row["analysis"]["reason"].is_string());
        assert!(row["analysis"].get("suggestion").is_none());
    }
    for source in [
        SOURCE.replace("law: balanced", "law: post"),
        SOURCE.replace("column: \"rows\"", "column: \"posted\""),
        SOURCE.replace("goal: reliableBooks", "goal: Voucher"),
    ] {
        assert!(fixture_envelopes("bad.ts", &source).is_err());
    }
    Ok(())
}

#[test]
fn intent_recomputes_for_changed_writers_and_exact_decimal_rows() -> Result<()> {
    let source = SOURCE.replace(
        "T.int({ lo: 0, hi: 3 })",
        r#"T.decimal({scale:2,lo:"0.00",hi:"0.03"})"#,
    );
    let initial = check(&source, true)?;
    let first = &initial["obligations"];
    assert_eq!(first["intent"]["objects"][0]["analysis"]["states"], 32);
    let next = check(&source.replace("id: \"post\"", "id: \"publish\""), true)?;
    let second = &next["obligations"];
    assert_ne!(first["challengeSha256"], second["challengeSha256"]);
    assert_ne!(
        first["intent"]["artifactSetSha256"],
        second["intent"]["artifactSetSha256"]
    );
    assert_eq!(
        second["intent"]["objects"][0]["writers"],
        json!(["book.create", "book.publish"])
    );
    Ok(())
}

#[test]
fn intent_runs_the_installed_predicate_and_requires_its_presence() -> Result<()> {
    let artifacts = fixture_envelopes("book.ts", SOURCE)?;
    for remove in [false, true] {
        let mut base: Vec<Value> = serde_json::from_str(foundation_artifacts_json())?;
        let id = "goals.Objective.valid_bounds.law";
        if remove {
            base.retain(|artifact| artifact["artifactId"] != id);
        } else {
            let item = base
                .iter_mut()
                .find(|artifact| artifact["artifactId"] == id)
                .ok_or("missing predicate")?;
            item["payload"]["response"]["expression"] = json!({"params":[],"body":{
                "lets":[{"id":0,"op":{"kind":"const","value":{"kind":"bool","value":false}},"ty":{"kind":"bool"}}],
                "result":0
            }});
        }
        let (report, admitted) =
            check_with_red_team(&artifacts, &json!({"base":base}).to_string())?;
        assert!(!admitted);
        let reason = if remove {
            "missing installed ontology law goals.Objective.valid_bounds"
        } else {
            "installed ontology law goals.Objective.valid_bounds refused"
        };
        assert!(report.contains(reason), "{report}");
    }
    Ok(())
}

#[test]
fn intent_requires_the_installed_goals_ontology() -> Result<()> {
    let mut base: Vec<Value> = serde_json::from_str(foundation_artifacts_json())?;
    base.retain(|artifact| artifact["namespace"] != "goals");
    let artifacts = fixture_envelopes("book.ts", SOURCE)?;
    let (report, admitted) = check_with_red_team(&artifacts, &json!({"base":base}).to_string())?;
    assert!(!admitted);
    let report: Value = serde_json::from_str(&report)?;
    assert!(
        report["diagnostics"]["diagnostics"]
            .as_array()
            .is_some_and(|items| items
                .iter()
                .any(|d| d["code"] == "law.model.unknown_binding"))
    );
    Ok(())
}

#[test]
fn metric_aliases_resolve_once_and_parent_links_do_not_supply_evidence() -> Result<()> {
    let source=SOURCE
        .replace("rows: Agg.count()", r#"rows: Agg.max("debit")"#)
        .replace("export const reliableBooks =", r#"
export const root = Norn.goal(book, { id: "root", name: "Books", scopeOwner: "finance", priorityTier: "strategic_mission" })
export const reliableBooks ="#)
        .replace(r#"id: "reliable_books","#,r#"id: "reliable_books", parent: root,"#)
        .replace("export const postingBalance =", r#"
const target = reliableBooks
const metric = pending
const claim = balanced
export const postingBalance ="#)
        .replace("goal: reliableBooks","goal: target")
        .replace("view: pending","view: metric")
        .replace("law: balanced","law: claim");
    let value = check(&source, true)?;
    let records = value["obligations"]["intent"]["records"]
        .as_array()
        .ok_or("missing records")?;
    assert_eq!(records.len(), 4);
    let status = |key: &str| {
        records
            .iter()
            .find(|r| r["values"]["id"] == key)
            .and_then(|r| r["status"].as_str())
    };
    assert_eq!(status("book.root"), Some("missing_constraint_or_objective"));
    assert_eq!(status("book.reliable_books"), Some("linked"));
    Ok(())
}
