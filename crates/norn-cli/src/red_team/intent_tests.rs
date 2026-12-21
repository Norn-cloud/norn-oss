use serde_json::{Value, json};

use super::{check_with_red_team, tests::fixture_envelopes};
use crate::authoring::base_packs::foundation_artifacts_json;

use crate::test_support::{JOURNAL_INTENT as SOURCE, quantity_journal};
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

fn context() -> String {
    format!(r#"{{"base":{}}}"#, foundation_artifacts_json())
}

pub(crate) fn compiled_input(source: &str) -> Result<(String, String)> {
    let artifacts = fixture_envelopes("book.ts", source)?;
    let ctx = context();
    let candidates =
        crate::authoring::base_packs::strip_shadowed_v2_interface_stubs(&artifacts, &ctx)?;
    Ok((candidates, ctx))
}

fn check(source: &str, expected: bool) -> Result<Value> {
    let (candidates, ctx) = compiled_input(source)?;
    let (report, admitted) = check_with_red_team(&candidates, &ctx)?;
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
    let digests = object["modelDigests"]
        .as_object()
        .ok_or("missing model evidence")?;
    assert_eq!(digests.len(), 2);
    assert_ne!(
        digests.get("book.balanced"),
        digests.get("book.matching_draft")
    );
    let other = check(SOURCE, true)?;
    let other_object = &other["obligations"]["intent"]["objects"][0];
    assert_eq!(other_object["status"], "exhaustive-finite");
    for id in ["book.balanced", "book.matching_draft"] {
        let digest = digests
            .get(id)
            .and_then(Value::as_str)
            .ok_or("missing law model digest")?;
        assert!(digest.starts_with("sha256:"));
        let other_digest = other_object["modelDigests"][id]
            .as_str()
            .ok_or("missing other model digest")?;
        assert_ne!(other_digest, digest);
    }
    assert_eq!(proofs.len(), 2);
    for law in &proofs {
        assert_eq!(law["proof"], "structural");
        assert!(law["evidenceDigest"].is_string());
        assert!(digests.values().all(|d| d != &law["evidenceDigest"]));
    }
    let report: Value = serde_json::from_str(&norn_checker_wasm::rule_grades_with_context_json(
        &artifacts,
        &context(),
    )?)?;
    let grades = report["grades"].as_array().ok_or("missing local grades")?;
    assert_eq!(grades.len(), 2);
    for entry in grades {
        assert_eq!(entry["grade"], "local");
        assert_eq!(entry["evidenceKind"], "exhaustive-finite");
        let member = entry
            .get("member")
            .and_then(Value::as_str)
            .ok_or("grade member")?;
        assert_eq!(
            entry.get("modelDigest"),
            Some(digests.get(member).ok_or("grade law")?)
        );
        assert_eq!(entry["meetsProofPolicy"], false);
        assert!(
            proofs
                .iter()
                .all(|law| law["evidenceDigest"] == entry["evidenceDigest"])
        );
    }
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
    let mut wide = SOURCE.replace("hi: 3", "hi: 5000");
    for i in 0..30 {
        wide = wide
            .replace(
                "posted: T.bool(),",
                &format!("extra_{i}: T.bool(), posted: T.bool(),"),
            )
            .replace("posted: false", &format!("extra_{i}: false, posted: false"));
        if matches!(i, 15 | 28) {
            let value = check(&wide, true)?;
            let row = &value["obligations"]["intent"]["objects"][0];
            assert_eq!(row["status"], "checked-proof");
            assert_eq!(
                row["analysis"]["checkedFields"],
                json!(["credit", "debit", "posted"])
            );
        }
    }
    let vacuous = SOURCE.replace(
        "refuseIf(ctx.voucher.posted",
        "refuseIf(!ctx.voucher.posted",
    );
    for (source, over_limit) in [(wide, true), (vacuous, false)] {
        let value = check(&source, false)?;
        let row = &value["obligations"]["intent"]["objects"][0];
        assert_eq!(row["status"], "unknown");
        let reason = row["analysis"]["reason"].as_str().ok_or("missing reason")?;
        assert_eq!(
            reason.contains("more than 32 fields in a record declaration"),
            over_limit,
            "{reason}"
        );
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
    for lo in ["0", "0.0"] {
        let unpadded = source.replace("0.00\"", &format!("{lo}\""));
        let normalized = check(&unpadded, true)?;
        assert_eq!(
            normalized["obligations"]["intent"]["objects"][0]["analysis"]["states"],
            32
        );
    }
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

mod admission_summary;
mod alias_groups;
mod base_writer;
mod catalog;
mod consumed_input;
mod currency;
mod currency_binding;
mod currency_preservation;
mod guarded_range;
mod identity_text;
mod induction;
mod journal;
mod lifecycle;
mod linked_pin;
mod metadata;
mod optional_metadata;
mod peer_pins;
mod preservation;
mod refusal_parts;

pub(crate) use preservation::check_entry;

fn aggregate(artifacts: &mut [Value]) -> Result<&mut Value> {
    artifacts
        .iter_mut()
        .find_map(|a| a.pointer_mut("/payload/extensions/norn.v2~11.0.0/views/0/select"))
        .and_then(Value::as_array_mut)
        .and_then(|items| items.iter_mut().find(|d| d["name"] == "rows"))
        .ok_or_else(|| "aggregate".into())
}

fn refuses(artifacts: &[Value], code: &str) -> Result<()> {
    let raw = serde_json::to_string(artifacts)?;
    let (report, admitted) = check_with_red_team(&raw, &context())?;
    let report: Value = serde_json::from_str(&report)?;
    let findings = &report["diagnostics"]["diagnostics"];
    assert!(
        !admitted
            && findings
                .as_array()
                .is_some_and(|items| items.iter().any(|d| d["code"] == code)),
        "{code}: {findings}"
    );
    Ok(())
}

#[test]
fn the_row_proof_requires_consistent_quantity_reads_inputs_and_writes() -> Result<()> {
    fn relabel(node: &mut Value) -> Result<()> {
        let before = serde_json::to_string(node)?;
        let after = before.replace(r#""code":"kg""#, r#""code":"g""#);
        assert_ne!(before, after);
        *node = serde_json::from_str(&after)?;
        Ok(())
    }

    let base: Vec<Value> =
        serde_json::from_str(&fixture_envelopes("mass.ts", &quantity_journal())?)?;
    for case in ["input", "read", "write", "output"] {
        let mut artifacts = base.clone();
        if case == "read" {
            let laws = artifacts
                .iter_mut()
                .find_map(|a| a.pointer_mut("/payload/extensions/norn.v2~11.0.0/laws"))
                .ok_or("row laws")?;
            relabel(laws)?;
        } else {
            let action = artifacts
                .iter_mut()
                .find(|a| a["payload"]["actionId"] == "book.create")
                .and_then(|a| a.pointer_mut("/payload/extensions/norn.v2~11.0.0/action"))
                .ok_or("create action")?;
            match case {
                "input" => {
                    let mut unused = action["inputSchema"]["amount"].clone();
                    assert_eq!(unused["amount"]["scale"], 2);
                    unused["amount"]["lo"] = json!("0.000");
                    action["inputSchema"]["unused"] = unused;
                }
                "write" => relabel(action)?,
                _ => {
                    let write = action["writes"]
                        .as_array_mut()
                        .and_then(|items| items.iter_mut().find(|w| w["property"] == "debit"))
                        .ok_or("debit write")?;
                    relabel(&mut write["rule"]["output"])?;
                }
            }
        }
        let raw = serde_json::to_string(&artifacts)?;
        let summary = super::obligation_summary(&raw, &context());
        let row = &summary["intent"]["objects"][0];
        assert_eq!(row["status"], "unknown", "{case}: {row}");
        assert_eq!(row["modelDigests"], json!({}), "{case}");
        assert!(row["analysis"].get("witness").is_none());
        let (_, admitted) = check_with_red_team(&raw, &context())?;
        assert!(!admitted, "{case} must leave the required law open");
    }
    Ok(())
}

#[test]
fn quantity_objectives_and_row_proofs_preserve_the_fixed_unit() -> Result<()> {
    let source = quantity_journal();
    for function in ["sum", "min", "max"] {
        let typed = source.replace("Agg.sum", &format!("Agg.{function}"));
        let report = check(&typed, true)?;
        let row = &report["obligations"]["intent"]["objects"][0];
        assert_eq!(row["status"], "exhaustive-finite");
        assert_eq!(row["analysis"]["states"], 32);
        let wrong = typed.replace(r#"unitCode: "kg""#, r#"unitCode: "g""#);
        assert!(fixture_envelopes("wrong.ts", &wrong).is_err());
    }
    let raw = fixture_envelopes("mass.ts", &source)?;
    let mut artifacts: Vec<Value> = serde_json::from_str(&raw)?;
    let entity = artifacts
        .iter_mut()
        .find(|a| a["artifactId"] == "book.Voucher.entity")
        .ok_or("voucher")?;
    assert_eq!(
        entity["dependencies"],
        json!([{
            "artifactId": "core.units", "kind":"entity", "version":"1.0.0", "required":true
        }])
    );
    entity["dependencies"] = json!([]);
    refuses(&artifacts, "core.values.unit_mismatch")?;
    let mut forged: Vec<Value> = serde_json::from_str(&raw)?;
    let metric = forged
        .iter_mut()
        .find_map(|a| a.pointer_mut("/payload/extensions/norn.v2~11.0.0/intents"))
        .and_then(Value::as_array_mut)
        .and_then(|items| items.iter_mut().find(|d| d["kind"] == "goals.Objective"))
        .ok_or("objective")?;
    metric["unitCode"] = json!("g");
    refuses(&forged, "law.model.unknown_binding")?;
    aggregate(&mut forged)?["ty"]["unit"]["code"] = json!("g");
    refuses(&forged, "metric.validation.unit_mismatch")?;
    Ok(())
}

#[test]
fn forged_raw_aggregate_types_cannot_change_kind_unit_scale_or_optionality() -> Result<()> {
    fn debit(artifacts: &mut [Value]) -> Result<&mut Value> {
        artifacts
            .iter_mut()
            .find(|a| a["artifactId"] == "book.Voucher.entity")
            .and_then(|a| a.pointer_mut("/payload/objectType/properties"))
            .and_then(Value::as_array_mut)
            .and_then(|items| items.iter_mut().find(|d| d["id"] == "debit"))
            .ok_or_else(|| "debit".into())
    }
    let base: Vec<Value> = serde_json::from_str(&fixture_envelopes("book.ts", SOURCE)?)?;
    for (fun, field, ty) in [
        (
            "max",
            "posted",
            json!({"kind": "option", "inner": {"kind": "int", "lo": 0, "hi": 3}}),
        ),
        ("sum", "posted", json!({"kind": "bool"})),
        (
            "sum",
            "debit",
            json!({"kind": "decimal", "scale": 0, "lo": "0", "hi": "3"}),
        ),
    ] {
        let mut forged = base.clone();
        let column = aggregate(&mut forged)?;
        column["value"] = json!({"kind": "aggregate", "fun": fun, "path": {"property": field}});
        column["ty"] = ty;
        refuses(&forged, "v2.core.admit")?;
    }
    let mass_source = quantity_journal();
    let mass_sum: Vec<Value> = serde_json::from_str(&fixture_envelopes("mass.ts", &mass_source)?)?;
    let mut dropped_unit = mass_sum.clone();
    aggregate(&mut dropped_unit)?["ty"] =
        json!({"kind": "decimal", "scale": 2, "lo": "0.00", "hi": "0.03"});
    refuses(&dropped_unit, "metric.validation.unit_mismatch")?;
    let mut wrong_scale = mass_sum.clone();
    aggregate(&mut wrong_scale)?["ty"]["amount"]["scale"] = json!(3);
    refuses(&wrong_scale, "v2.core.admit")?;
    let mut to_int = mass_sum.clone();
    aggregate(&mut to_int)?["ty"] = json!({"kind": "int", "lo": 0, "hi": 3});
    refuses(&to_int, "metric.validation.unit_mismatch")?;
    refuses(&to_int, "v2.core.admit")?;
    let mut optional_sum = mass_sum.clone();
    let inner = aggregate(&mut optional_sum)?["ty"].clone();
    aggregate(&mut optional_sum)?["ty"] = json!({"kind": "option", "inner": inner});
    refuses(&optional_sum, "v2.core.admit")?;
    let mut nullable_sum = mass_sum.clone();
    debit(&mut nullable_sum)?["constraints"]["nullable"] = json!(true);
    refuses(&nullable_sum, "v2.core.admit")?;
    let mut rate_as_qty = mass_sum;
    let rate_ty = debit(&mut rate_as_qty)?["type"]
        .as_object_mut()
        .ok_or("decimal type")?;
    let unit = rate_ty.remove("unit").ok_or("unit")?;
    rate_ty.insert("perUnit".to_owned(), unit);
    refuses(&rate_as_qty, "metric.validation.unsupported_semantics")?;
    aggregate(&mut rate_as_qty)?["ty"] =
        json!({"kind": "decimal", "scale": 2, "lo": "0.00", "hi": "0.03"});
    refuses(&rate_as_qty, "metric.validation.unsupported_semantics")?;
    let mut non_optional_min: Vec<Value> = serde_json::from_str(&fixture_envelopes(
        "mass_min.ts",
        &mass_source.replace("Agg.sum", "Agg.min"),
    )?)?;
    let inner = aggregate(&mut non_optional_min)?["ty"]["inner"].clone();
    aggregate(&mut non_optional_min)?["ty"] = inner;
    refuses(&non_optional_min, "v2.core.admit")?;
    Ok(())
}

#[test]
fn legitimate_non_numeric_optional_and_grouped_currency_aggregates_remain_admitted() -> Result<()> {
    let source = format!(
        r#"{}
export const Parcel = Norn.object(book, {{
  name: "Parcel",
  implements: ["core.Process"],
  properties: {{
    mass: T.decimal({{scale:2,lo:"0.00",hi:"1.00",unit:{{system:"ucum",code:"kg"}}}}),
    tare: T.option(T.decimal({{scale:2,lo:"0.00",hi:"1.00",unit:{{system:"ucum",code:"kg"}}}})),
    currency: T.currency(),
    fee: T.decimal({{scale:2,lo:"0.00",hi:"10.00",currencySource:{{property:"currency"}},additivity:{{kind:"additive"}}}}),
    role: T.named("core.code", T.enum(["clerk"])),
  }},
}})
export const weights = Norn.view(book, {{
  id: "weights",
  from: Parcel,
  groupBy: ["currency"],
  select: {{
    code: p => p.currency,
    total: Agg.sum("mass"),
    lowest: Agg.min("tare"),
    fees: Agg.sum("fee"),
    first_ccy: Agg.min("currency"),
    first_role: Agg.min("role"),
    rows: Agg.count(),
  }},
}})
"#,
        SOURCE.replace(
            "rows: Agg.count()",
            r#"flag: Agg.max("posted"), rows: Agg.count()"#,
        )
    );
    check(&source, true)?;
    Ok(())
}

#[test]
fn goal_links_require_a_resolved_direct_metric_or_constraint() -> Result<()> {
    for keep_constraint in [true, false] {
        let mut definitions: Vec<Value> =
            serde_json::from_str(&fixture_envelopes("book.ts", SOURCE)?)?;
        let declarations = definitions
            .iter_mut()
            .find_map(|artifact| artifact.pointer_mut("/payload/extensions/norn.v2~11.0.0/intents"))
            .and_then(Value::as_array_mut)
            .ok_or("intent declarations")?;
        if !keep_constraint {
            declarations.retain(|d| d["kind"] != "goals.Constraint");
        }
        let metric = declarations
            .iter_mut()
            .find(|d| d["kind"] == "goals.Objective")
            .ok_or("objective")?;
        metric["column"] = json!("posted");
        let raw = serde_json::to_string(&definitions)?;
        let summary: Value = serde_json::from_str(&norn_checker_wasm::analyze_obligations_json(
            &raw,
            &context(),
        )?)?;
        let records = summary["intent"]["records"]
            .as_array()
            .ok_or("missing records")?;
        let goal = records
            .iter()
            .find(|r| r["objectType"] == "goals.Goal")
            .ok_or("missing goal")?;
        assert_eq!(
            goal["status"],
            if keep_constraint {
                "linked"
            } else {
                "missing_constraint_or_objective"
            }
        );
        assert!(
            records
                .iter()
                .any(|r| r["status"] == "unresolved"
                    && r["declaration"]["kind"] == "goals.Objective")
        );
    }
    Ok(())
}

#[test]
fn one_action_can_both_initialize_and_preserve_the_same_row_type() -> Result<()> {
    let source = SOURCE
        .replace("  pins: { voucher: Voucher },", "  pins: { voucher: Voucher }, produces: { next: Voucher },")
        .replace("write: { voucher: { posted: true } }", "write: { voucher: { posted: true }, next: { debit: ctx.voucher.debit, credit: ctx.voucher.credit, posted: false } }");
    let value = check(&source, false)?;
    let summary = &value["obligations"];
    assert_eq!(summary["totalGoals"], 8);
    assert_eq!(summary["byKind"]["initialization"], 4);
    assert_eq!(summary["byKind"]["preservation"], 2);
    assert_eq!(summary["intent"]["objects"][0]["status"], "unknown");
    Ok(())
}

#[test]
fn legacy_effects_cannot_hide_behind_an_omitted_write_set() -> Result<()> {
    for case in ["object", "transaction", "collection", "unrelated"] {
        let mut definitions: Vec<Value> =
            serde_json::from_str(&fixture_envelopes("book.ts", SOURCE)?)?;
        let mut external = definitions
            .iter()
            .find(|a| a["payload"]["actionId"] == "book.post")
            .ok_or("missing post action")?
            .clone();
        external["artifactId"] = json!("book.external.action");
        external["name"] = json!("external");
        let root = external["payload"]
            .as_object_mut()
            .ok_or("missing action root")?;
        root.remove("writes");
        root.remove("extensions");
        root.insert("actionId".to_owned(), json!("book.external"));
        root.insert(
            "inputSchema".to_owned(),
            json!({
                "type":"object","properties":{"id":{"type":"string"}},"required":["id"],
                "additionalProperties":false
            }),
        );
        if case == "transaction" {
            root.insert(
                "synchronousRule".to_owned(),
                json!({"artifactId":"book.adjust.rule","version":"1.0.0"}),
            );
        } else {
            let target = if case == "object" {
                "book.Voucher"
            } else {
                "book.Other"
            };
            let mut effect = json!({
                "kind":"upsert_input_object", "objectIdField":"id", "objectKind":target,
                "entityArtifactId":format!("{target}.entity"),"entityArtifactVersion":"1.0.0"
            });
            if case == "collection" {
                effect["kind"] = json!("mutate_parent_with_rows");
                effect["parentValuesField"] = json!("values");
                effect["rowOpsField"] = json!("changes");
                effect["parentVersionField"] = json!("version");
                effect["collections"] = json!([{"id":"vouchers"}]);
            }
            root.insert("effectProgram".to_owned(), effect);
        }
        let decoded: norn_ir::ActionRoot = serde_json::from_value(external["payload"].clone())?;
        assert!(decoded.decode_spec().is_ok(), "{case}");
        definitions.push(external);
        let raw = serde_json::to_string(&definitions)?;
        let summary = super::obligation_summary(&raw, &context());
        let row = &summary["intent"]["objects"][0];
        assert_eq!(row["objectType"], "book.Voucher", "{case}: {summary}");
        if case == "unrelated" {
            assert_eq!(row["status"], "exhaustive-finite");
            assert_eq!(row["boundaries"], json!([]));
            continue;
        }
        assert_eq!(row["status"], "unknown", "{case}");
        assert_eq!(row["modelDigests"], json!({}), "{case}");
        assert!(
            row["boundaries"].as_array().is_some_and(|reasons| reasons
                .iter()
                .any(|reason| reason.as_str().is_some_and(|s| s.contains("book.external")))),
            "{case}: {row}"
        );
        let (report, admitted) = check_with_red_team(&raw, &context())?;
        assert!(
            !admitted && report.contains("law.model.closure_refused"),
            "{case}: {report}"
        );
        let proofs: Vec<Value> = serde_json::from_str(
            &norn_checker_wasm::law_honesty_with_context_json(&raw, &context())?,
        )?;
        assert!(
            proofs.iter().all(|law| law["proof"] != "exhaustive-finite"),
            "{case}"
        );
    }
    Ok(())
}

#[test]
fn the_row_model_requires_all_executable_action_clauses() -> Result<()> {
    let source: Vec<Value> = serde_json::from_str(&fixture_envelopes("book.ts", SOURCE)?)?;
    for case in ["makerChecker", "noOverlap", "payload", "__norn_injected"] {
        let mut definitions = source.clone();
        let id = if case == "payload" {
            "book.post"
        } else {
            "book.create"
        };
        let writer = definitions
            .iter_mut()
            .find(|a| a["payload"]["actionId"] == id)
            .ok_or("missing writer")?;
        let ext = &mut writer["payload"]["extensions"]["norn.v2/1.0.0"];
        match case {
            "makerChecker" => ext[case] = json!([{"binding":"voucher","requesterField":"debit"}]),
            "noOverlap" => {
                ext[case] =
                    json!([{"binding":"voucher","partition":[],"start":"debit","end":"credit"}]);
            }
            "payload" => {
                let guard = &mut ext["action"]["preconditions"][0];
                guard[case] = json!({"previous":guard["rule"]});
            }
            _ => {
                let inputs = &mut ext["action"]["inputSchema"];
                inputs[case] = inputs["amount"].clone();
            }
        }
        let raw = serde_json::to_string(&definitions)?;
        let summary = super::obligation_summary(&raw, &context());
        let row = &summary["intent"]["objects"][0];
        assert_eq!(row["status"], "unknown", "{case}: {row}");
        assert_eq!(row["modelDigests"], json!({}), "{case}");
        assert!(row["analysis"].get("witness").is_none());
        let reason = row["analysis"]["reason"]
            .as_str()
            .ok_or("missing analysis gap")?;
        assert!(reason.contains(case) && reason.contains(id), "{reason}");
        let (_, admitted) = check_with_red_team(&raw, &context())?;
        assert!(!admitted, "{case} must leave the required law open");
    }
    Ok(())
}

#[test]
fn the_contract_binding_owns_receipt_and_property_writes() -> Result<()> {
    for case in [
        "receipt",
        "other_target",
        "missing_target",
        "alternate_effect",
        "synchronous_rule",
        "overlap",
        "duplicate_law",
        "derived",
    ] {
        let mut definitions: Vec<Value> =
            serde_json::from_str(&fixture_envelopes("book.ts", SOURCE)?)?;
        let entity = definitions
            .iter_mut()
            .find(|a| a["payload"]["objectType"]["name"] == "book.Voucher")
            .ok_or("missing voucher")?;
        if case == "overlap" {
            entity["payload"]["extensions"]["norn.v2/1.0.0"]["noOverlap"] =
                json!([{"id":"window","start":"debit","end":"credit"}]);
        } else if case == "duplicate_law" {
            let laws = entity["payload"]["extensions"]["norn.v2/1.0.0"]["laws"]
                .as_array_mut()
                .ok_or("missing laws")?;
            laws.push(laws.first().ok_or("no law")?.clone());
        } else if case == "derived" {
            let mut child = entity.clone();
            child["artifactId"] = json!("book.Adjusted.entity");
            child["name"] = json!("Adjusted");
            child["payload"]["objectType"]["name"] = json!("book.Adjusted");
            let ext = &mut child["payload"]["extensions"]["norn.v2/1.0.0"];
            ext["object"]["name"] = json!("book.Adjusted");
            ext["object"]["extends"] = json!("book.Voucher");
            ext["laws"] = json!([]);
            ext["views"] = json!([]);
            definitions.push(child);
        } else {
            let post = definitions
                .iter_mut()
                .find(|a| a["payload"]["actionId"] == "book.post")
                .ok_or("missing update")?;
            let action = &mut post["payload"]["extensions"]["norn.v2/1.0.0"]["action"];
            if case == "alternate_effect" {
                post["payload"]["effectProgram"] = json!({
                    "kind":"upsert_input_object", "objectIdField":"id", "objectKind":"book.Voucher",
                    "entityArtifactId":"book.Voucher.entity","entityArtifactVersion":"1.0.0"
                });
            } else if case == "synchronous_rule" {
                post["payload"]["synchronousRule"] =
                    json!({"artifactId":"book.other.rule","version":"1.0.0"});
            } else if case == "receipt" {
                action["writes"] = json!([]);
                action["acceptReceipt"] = json!({
                    "binding":"voucher","manifestDigest":"0".repeat(64),"referenceField":"request",
                    "digestProperty":"posted","resultBindings":{"debit":"amount"}
                });
                post["payload"]["writes"] = json!([]);
            } else if case == "other_target" {
                action["writes"][0]["objectType"] = json!("book.Other");
            } else {
                action["writes"][0]
                    .as_object_mut()
                    .ok_or("missing write")?
                    .remove("objectType");
            }
        }
        let raw = serde_json::to_string(&definitions)?;
        let (report, admitted) = check_with_red_team(&raw, &context())?;
        assert!(!admitted, "{case} must leave an open proof obligation");
        let proofs: Vec<Value> = serde_json::from_str(
            &norn_checker_wasm::law_honesty_with_context_json(&raw, &context())?,
        )?;
        assert!(
            proofs.iter().all(|law| law["proof"] != "exhaustive-finite"),
            "{case}"
        );
        if case == "receipt" {
            let value: Value = serde_json::from_str(&report)?;
            let row = &value["obligations"]["intent"]["objects"][0];
            assert_eq!(row["writers"], json!(["book.create", "book.post"]));
            assert_eq!(row["readPins"], json!([]));
            assert_eq!(row["modelDigests"], json!({}));
        }
    }
    Ok(())
}

#[test]
fn installed_ontology_cannot_hide_a_law_behind_a_different_subject() -> Result<()> {
    let artifacts = fixture_envelopes("book.ts", SOURCE)?;
    let mut base: Vec<Value> = serde_json::from_str(foundation_artifacts_json())?;
    let mut other = base
        .iter()
        .find(|a| a["artifactId"] == "goals.Objective.valid_bounds.law")
        .ok_or("missing bounds")?
        .clone();
    other["artifactId"] = json!("goals.Misplaced.law");
    other["payload"]["id"] = json!("goals.Misplaced");
    other["payload"]["subject"] = json!("goals.Softgoal");
    base.push(other);
    let (report, admitted) = check_with_red_team(&artifacts, &json!({"base":base}).to_string())?;
    assert!(!admitted);
    assert!(report.contains("unsupported installed ontology law goals.Misplaced"));
    Ok(())
}

#[test]
fn bound_objective_reads_both_present_and_absent_optional_inputs() -> Result<()> {
    let source = SOURCE.replace(
        r#"direction: "minimize""#,
        r#"direction: "satisfy_band", lowerBound: 0, upperBound: 4"#,
    );
    let value = check(&source, true)?;
    let records = value["obligations"]["intent"]["records"]
        .as_array()
        .ok_or("missing records")?;
    let objective = records
        .iter()
        .find(|row| row["objectType"] == "goals.Objective")
        .ok_or("missing objective")?;
    assert_eq!(objective["values"]["lower_bound"], 0);
    assert_eq!(objective["values"]["upper_bound"], 4);
    assert_eq!(objective["values"]["weight"], Value::Null);
    assert_eq!(
        objective["checkedOntologyLaws"],
        json!([
            "goals.Objective.non_negative_weight",
            "goals.Objective.valid_bounds"
        ])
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
        let value: Value = serde_json::from_str(&report)?;
        let diagnostics = &value["diagnostics"];
        assert!(diagnostics.to_string().contains(reason), "{diagnostics}");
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
        .replace("export const postingBalance =", "
const target = reliableBooks
const metric = pending
const claim = balanced
export const postingBalance =")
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

#[test]
fn intent_references_stay_local_across_independent_components() -> Result<()> {
    use norn_authoring::{AuthoringProgram, BoundedVfs, EnvelopeOptions, Profile, v2};
    let project = |files: &[(&str, &str)]| -> Result<v2::Outcome> {
        let mut vfs = BoundedVfs::default();
        let mut paths = Vec::new();
        for (file, source) in files {
            paths.push(vfs.add_file(file, *source)?);
        }
        let roots: Vec<_> = paths.iter().map(String::as_str).collect();
        let program = AuthoringProgram::new(vfs, &roots, Profile::load()?)?;
        Ok(v2::compile_project(
            &program,
            &roots,
            &v2::Options::default(),
        )?)
    };
    let local = format!(
        "{SOURCE}\nconst parent = reliableBooks\nconst hard = postingBalance\nconst target = backlog\n"
    );
    let other = SOURCE
        .replace("namespace: \"book\"", "namespace: \"store\"")
        .replace("book.access", "store.access")
        .replace("writer", "clerk");
    let options = v2::Options::default();
    let alone: Vec<Value> = serde_json::from_str(&fixture_envelopes("journal.ts", &local)?)?;
    let policy = |items: &[Value]| {
        items
            .iter()
            .find(|item| item["payload"]["policyId"] == "book.access")
            .map(|item| item["payload"].clone())
            .ok_or("missing book access policy")
    };
    let expected = policy(&alone)?;
    let left = ("journal.ts", local.as_str());
    let right = ("inventory.ts", other.as_str());
    for roots in [[left, right], [right, left]] {
        let v2::Outcome::Err { diagnostics } = v2::compile_module_graph(&roots, &options)? else {
            return Err("flat graphs must reject duplicate binding names".into());
        };
        assert!(diagnostics.iter().any(|d| d.code == "NORN-V2-NAME"));
        let output = match project(&roots)? {
            v2::Outcome::Ok(output) => output,
            v2::Outcome::Err { diagnostics } => {
                return Err(format!("project diagnostics: {diagnostics:?}").into());
            }
        };
        let envelopes = v2::envelopes(
            &output,
            &EnvelopeOptions {
                scope: [
                    ("orgId".into(), "org_demo".into()),
                    ("environmentId".into(), "dev".into()),
                ]
                .into(),
                source_path: "journal.ts".into(),
                ..EnvelopeOptions::default()
            },
        )?;
        assert_eq!(policy(&envelopes)?, expected);
        let (report, admitted) =
            check_with_red_team(&serde_json::to_string(&envelopes)?, &context())?;
        let result: Value = serde_json::from_str(&report)?;
        assert!(admitted, "{}", result["diagnostics"]);
        let graph = &result["obligations"]["intent"];
        let records = graph["records"].as_array().ok_or("missing records")?;
        assert_eq!(records.len(), 6);
        for owner in ["book", "store"] {
            let rule = records
                .iter()
                .find(|r| r["values"]["id"] == format!("{owner}.posting_balance"))
                .ok_or("missing constraint")?;
            assert_eq!(rule["on"], format!("{owner}.Voucher"));
            assert_eq!(rule["links"]["goal"], format!("{owner}.reliable_books"));
            assert_eq!(rule["law"], format!("{owner}.balanced"));
            assert_eq!(rule["status"], "exhaustive-finite");
            let metric = records
                .iter()
                .find(|r| r["values"]["id"] == format!("{owner}.backlog"))
                .ok_or("missing objective")?;
            assert_eq!(
                metric["values"]["metric_expr"],
                format!("{owner}.pending.rows")
            );
        }
    }
    let (begin, rest) = other
        .split_once("export const reliableBooks")
        .ok_or("missing goal")?;
    let (_, end) = rest
        .split_once("export const postingBalance")
        .ok_or("missing constraint")?;
    let missing = format!("{begin}export const postingBalance{end}");
    let v2::Outcome::Err { diagnostics } = project(&[left, ("inventory.ts", &missing)])? else {
        return Err("an unrelated component supplied the missing goal".into());
    };
    assert!(diagnostics.iter().any(|d| d.code == "NORN-V2-INTENT"));
    Ok(())
}
