use std::collections::BTreeSet;

use serde_json::{Value, json};

use super::refuse_report;
use crate::authoring::CommandOutput;

pub(crate) fn rows(report: &Value) -> Result<&[Value], String> {
    let Some(map) = report.as_object() else {
        return Err("structural analysis report must be a JSON object".into());
    };
    match map.get("status").and_then(Value::as_str) {
        Some("complete") => {}
        Some("unavailable") => {
            return Err(map
                .get("error")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("structural analysis unavailable")
                .to_owned());
        }
        Some(status) => return Err(format!("unsupported status `{status}`")),
        None => return Err("missing status".into()),
    }
    let findings = map
        .get("nonTrivialDuplicates")
        .and_then(Value::as_array)
        .ok_or("missing nonTrivialDuplicates array")?;
    let errors = map
        .get("decodeErrors")
        .and_then(Value::as_array)
        .ok_or("missing decodeErrors array")?;
    if let Some(first) = errors.first() {
        return Err(format!("entity decode failed: {first}"));
    }
    Ok(findings)
}

pub(super) fn merge(scopes: &[Value]) -> Option<Value> {
    let mut duplicates = Vec::new();
    let mut reported = BTreeSet::new();
    let mut errors = BTreeSet::new();
    let mut seen = false;
    for scope in scopes {
        let Some(report) = scope.pointer("/checks/structural") else {
            errors
                .insert("structural analysis report is missing for one or more scopes".to_owned());
            continue;
        };
        seen = true;
        match rows(report) {
            Ok(items) => duplicates.extend(
                items
                    .iter()
                    .filter(|item| reported.insert(item.to_string())),
            ),
            Err(error) => {
                errors.insert(error);
            }
        }
    }
    if !seen {
        return None;
    }
    if errors.is_empty() {
        Some(
            json!({"format":"norn-checker/structural@1","status":"complete","nonTrivialDuplicates":duplicates,"decodeErrors":[]}),
        )
    } else {
        Some(
            json!({"status":"unavailable","error":errors.into_iter().collect::<Vec<_>>().join(", ")}),
        )
    }
}

fn unavailable(reason: &str) -> Value {
    json!({"severity":"error","code":"structural.analysis.unavailable","artifactId":Value::Null,
        "message":format!("Could not check the project for structural duplicates. {reason}")})
}

pub(crate) struct Finding<'a> {
    pub(crate) kind: &'a str,
    pub(crate) left: &'a str,
    pub(crate) right: &'a str,
    pub(crate) score: u64,
    waiver: &'static str,
}

pub(crate) fn finding(item: &Value) -> Result<Option<Finding<'_>>, String> {
    let map = item
        .as_object()
        .ok_or("structural finding must be a JSON object")?;
    let field = |key: &str| {
        map.get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .ok_or_else(|| format!("missing or invalid `{key}`"))
    };
    let kind = field("kind")?;
    if !matches!(
        kind,
        "candidate_exact" | "candidate_near" | "base_duplicate"
    ) {
        return Err(format!("unsupported kind `{kind}`"));
    }
    let left = field("leftId")?;
    let right = field("rightId")?;
    if left == right {
        return Err("structural pair has the same object on both sides".into());
    }
    let score = map
        .get("similarityBps")
        .and_then(Value::as_u64)
        .filter(|bps| *bps <= 10_000)
        .ok_or("missing or invalid `similarityBps`")?;
    let waived = map
        .get("waived")
        .and_then(Value::as_bool)
        .ok_or("missing or non-boolean `waived`")?;
    let waiver = match map.get("waiverReason") {
        Some(Value::String(reason)) if waived && !reason.trim().is_empty() => return Ok(None),
        Some(Value::String(_)) if waived => " (invalid waiver: blank waiverReason)",
        Some(Value::Null) | None if waived => " (invalid waiver: missing waiverReason)",
        Some(Value::Null | Value::String(_)) | None => "",
        Some(_) => return Err("non-string `waiverReason`".into()),
    };
    Ok(Some(Finding {
        kind,
        left,
        right,
        score,
        waiver,
    }))
}

fn diagnostic(item: &Value) -> Result<Option<Value>, String> {
    let Some(Finding {
        kind,
        left,
        right,
        score,
        waiver,
    }) = finding(item)?
    else {
        return Ok(None);
    };
    let other = if kind == "base_duplicate" {
        "--base Object "
    } else {
        ""
    };
    let message = format!(
        "non-trivial structural duplicate ({kind}, {score} bps): `{left}` duplicates {other}`{right}`{waiver}"
    );
    let fix = format!(
        "Reuse or extend `{right}`, or document why `{left}` is separate with `distinctFrom: [{{ target: \"{right}\", reason: \"...\" }}]`."
    );
    Ok(Some(
        json!({"severity":"error","code":"NORN-STRUCTURAL-DUPLICATE","artifactId":left,
        "message":message,"fix":fix,"remediation":fix}),
    ))
}

fn parse(stdout: &str) -> Result<Value, String> {
    if stdout.is_empty() {
        return Err("command output is empty".to_owned());
    }
    let report: Value = serde_json::from_str(stdout).map_err(|error| {
        format!(
            "invalid JSON at line {} column {}",
            error.line(),
            error.column()
        )
    })?;
    if !report.is_object() {
        return Err("command report is not a JSON object".to_owned());
    }
    Ok(report)
}

pub(super) fn enforce(mut output: CommandOutput) -> CommandOutput {
    if output.exit_code == 2 {
        return output;
    }
    let mut report = match parse(&output.stdout) {
        Ok(report) => report,
        Err(reason) => {
            if output.exit_code == 0 {
                output.exit_code = 1;
                output.stderr = format!("Could not check for structural duplicates. {reason}");
            }
            return output;
        }
    };
    if report.get("admitted") == Some(&Value::Bool(false)) {
        output.exit_code = 1;
    }
    let mut added = Vec::new();
    match report.get("structural").map(rows) {
        None if output.exit_code != 0 => return output,
        None => added.push(unavailable("Missing structural analysis.")),
        Some(Err(message)) => added.push(unavailable(&message)),
        Some(Ok(findings)) => {
            for row in findings {
                match diagnostic(row) {
                    Ok(Some(reason)) => added.push(reason),
                    Ok(None) => {}
                    Err(message) => added.push(unavailable(&message)),
                }
            }
        }
    }
    if !added.is_empty() {
        refuse_report(&mut report, added);
        output.stdout = report.to_string();
        output.exit_code = 1;
    }
    output
}

#[cfg(test)]
mod tests {
    use super::super::{CheckPolicy, CheckRule, attach_scope_checks, check_with_red_team};
    use super::enforce;
    use crate::authoring::CommandOutput;
    use crate::authoring::base_packs::{AnchoringPolicy, ManifestPolicy};
    use serde_json::json;
    fn assert_structural_unavailable(structural: &serde_json::Value, needle: &str) {
        let checked = enforce(CommandOutput::ok(
            json!({"admitted":true,"receipt":"r1","receiptSha256":"h1","structural":structural})
                .to_string(),
        ));
        assert_eq!(checked.exit_code, 1, "{structural}");
        let report: serde_json::Value = serde_json::from_str(&checked.stdout).unwrap();
        assert_eq!(report["admitted"], false, "{report}");
        assert_eq!(report["receipt"], serde_json::Value::Null, "{report}");
        assert_eq!(report["receiptSha256"], serde_json::Value::Null, "{report}");
        assert_eq!(
            report["diagnostics"][0]["code"], "structural.analysis.unavailable",
            "{report}"
        );
        assert!(
            report["diagnostics"][0]["message"]
                .as_str()
                .is_some_and(|message| message.contains(needle)),
            "{report}"
        );
    }

    #[test]
    fn structural_duplicates_fail_closed_on_absent_malformed_and_incomplete_reports() {
        for (raw, needle) in [
            (String::new(), "empty"),
            ("{invalid".to_owned(), "invalid JSON at line 1 column"),
            ("[]".to_owned(), "not a JSON object"),
        ] {
            let checked = enforce(CommandOutput::ok(raw));
            assert_eq!(checked.exit_code, 1);
            assert!(checked.stderr.contains(needle), "{}", checked.stderr);
        }

        let absent = enforce(CommandOutput::ok(
            json!({"admitted":true,"receipt":"r1","receiptSha256":"h1"}).to_string(),
        ));
        assert_eq!(absent.exit_code, 1);
        let absent_report: serde_json::Value = serde_json::from_str(&absent.stdout).unwrap();
        assert_eq!(absent_report["admitted"], false);
        assert_eq!(absent_report["receipt"], serde_json::Value::Null);
        assert_eq!(absent_report["receiptSha256"], serde_json::Value::Null);
        assert_eq!(
            absent_report["diagnostics"][0]["code"],
            "structural.analysis.unavailable"
        );

        for (structural, needle) in [
            (json!(null), "must be a JSON object"),
            (json!("complete"), "must be a JSON object"),
            (json!({}), "missing status"),
            (
                json!({"status":"skipped","nonTrivialDuplicates":[],"decodeErrors":[]}),
                "unsupported status `skipped`",
            ),
            (
                json!({"status":"unavailable","error":"missing base object"}),
                "missing base object",
            ),
            (
                json!({"status":"unavailable"}),
                "structural analysis unavailable",
            ),
            (
                json!({"status":"complete","nonTrivialDuplicates":[]}),
                "missing decodeErrors array",
            ),
            (
                json!({"status":"complete","decodeErrors":[]}),
                "missing nonTrivialDuplicates array",
            ),
            (
                json!({"status":"complete","nonTrivialDuplicates":"none","decodeErrors":[]}),
                "missing nonTrivialDuplicates array",
            ),
            (
                json!({"status":"complete","nonTrivialDuplicates":[],"decodeErrors":"none"}),
                "missing decodeErrors array",
            ),
            (
                json!({"status":"complete","nonTrivialDuplicates":[],"decodeErrors":["entity decode failed"]}),
                "entity decode failed",
            ),
        ] {
            assert_structural_unavailable(&structural, needle);
        }
    }

    #[test]
    fn structural_duplicates_fail_closed_on_missing_or_invalid_entry_fields() {
        for (entry, needle) in [
            (json!("bad"), "must be a JSON object"),
            (
                json!({"leftId":"a.One","rightId":"a.Two","similarityBps":10000,"waived":false}),
                "missing or invalid `kind`",
            ),
            (
                json!({"kind":"ignored","leftId":"a.One","rightId":"a.Two","similarityBps":10000,"waived":false}),
                "unsupported kind `ignored`",
            ),
            (
                json!({"kind":"candidate_exact","leftId":"   ","rightId":"a.Two","similarityBps":10000,"waived":false}),
                "missing or invalid `leftId`",
            ),
            (
                json!({"kind":"candidate_exact","leftId":"a.One","rightId":"","similarityBps":10000,"waived":false}),
                "missing or invalid `rightId`",
            ),
            (
                json!({"kind":"candidate_exact","leftId":"a.One","rightId":"a.Two","similarityBps":10001,"waived":false}),
                "missing or invalid `similarityBps`",
            ),
            (
                json!({"kind":"candidate_exact","leftId":"a.One","rightId":"a.Two","waived":false}),
                "missing or invalid `similarityBps`",
            ),
            (
                json!({"kind":"candidate_exact","leftId":"a.One","rightId":"a.Two","similarityBps":10000}),
                "missing or non-boolean `waived`",
            ),
            (
                json!({"kind":"candidate_exact","leftId":"a.One","rightId":"a.Two","similarityBps":10000,"waived":"true"}),
                "missing or non-boolean `waived`",
            ),
            (
                json!({"kind":"candidate_exact","leftId":"a.One","rightId":"a.Two","similarityBps":10000,"waived":true,"waiverReason":42}),
                "non-string `waiverReason`",
            ),
        ] {
            assert_structural_unavailable(
                &json!({"status":"complete","nonTrivialDuplicates":[entry],"decodeErrors":[]}),
                needle,
            );
        }
    }

    #[test]
    fn structural_duplicates_merge_preserves_unavailable_dominance_and_rejects_malformed_scopes()
    -> Result<(), String> {
        let complete = json!({"checks":{"structural":{"status":"complete","nonTrivialDuplicates":[],"decodeErrors":[]}}});
        let unavailable =
            json!({"checks":{"structural":{"status":"unavailable","error":"scope B failed"}}});
        let missing_decode =
            json!({"checks":{"structural":{"status":"complete","nonTrivialDuplicates":[]}}});
        let missing_structural = json!({"checks":{}});
        let non_object = json!({"checks":{"structural":"corrupt"}});

        for (other, needle) in [
            (unavailable, "scope B failed"),
            (missing_decode, "missing decodeErrors array"),
            (missing_structural, "missing for one or more scopes"),
            (non_object, "must be a JSON object"),
        ] {
            for scopes in [[complete.clone(), other.clone()], [other, complete.clone()]] {
                let mut merged = serde_json::Map::new();
                attach_scope_checks(&mut merged, &scopes, serde_json::Value::Null)?;
                assert_eq!(merged["structural"]["status"], "unavailable");
                assert!(
                    merged["structural"]["error"]
                        .as_str()
                        .is_some_and(|text| text.contains(needle)),
                    "{merged:?}"
                );
                assert_structural_unavailable(&merged["structural"], needle);
            }
        }

        let dup_a = json!({"checks":{"structural":{"status":"complete","nonTrivialDuplicates":[{"kind":"candidate_exact","leftId":"a.First","rightId":"a.Second","similarityBps":10000,"waived":false}],"decodeErrors":[]}}});
        let dup_b = json!({"checks":{"structural":{"status":"complete","nonTrivialDuplicates":[{"kind":"base_duplicate","leftId":"b.Item","rightId":"core.Item","similarityBps":9200,"waived":false}],"decodeErrors":[]}}});
        let mut merged_dups = serde_json::Map::new();
        attach_scope_checks(
            &mut merged_dups,
            &[dup_a.clone(), dup_b, dup_a],
            serde_json::Value::Null,
        )?;
        let checked_dups = enforce(CommandOutput::ok(
            json!({"admitted":true,"structural":merged_dups["structural"]}).to_string(),
        ));
        assert_eq!(checked_dups.exit_code, 1);
        let dups_report: serde_json::Value =
            serde_json::from_str(&checked_dups.stdout).map_err(|error| error.to_string())?;
        assert_eq!(dups_report["diagnostics"].as_array().map(Vec::len), Some(2));
        assert_eq!(
            dups_report["diagnostics"][0]["code"],
            "NORN-STRUCTURAL-DUPLICATE"
        );
        assert_eq!(
            dups_report["diagnostics"][1]["code"],
            "NORN-STRUCTURAL-DUPLICATE"
        );

        let with_decode_error = json!({"checks":{"structural":{"status":"complete","nonTrivialDuplicates":[],"decodeErrors":["bad scope payload"]}}});
        let mut merged_decode = serde_json::Map::new();
        attach_scope_checks(
            &mut merged_decode,
            &[complete.clone(), with_decode_error],
            serde_json::Value::Null,
        )?;
        assert_structural_unavailable(&merged_decode["structural"], "bad scope payload");

        let mut merged_clean = serde_json::Map::new();
        attach_scope_checks(
            &mut merged_clean,
            &[complete.clone(), complete],
            serde_json::Value::Null,
        )?;
        let checked_clean = enforce(CommandOutput::ok(
            json!({"admitted":true,"structural":merged_clean["structural"]}).to_string(),
        ));
        assert_eq!(checked_clean.exit_code, 0);
        Ok(())
    }

    #[test]
    fn structural_duplicates_refuses_witnessed_pairs_and_invalid_waivers_but_admits_valid_waiver() {
        for (item, needle) in [
            (
                json!({"kind":"candidate_exact","leftId":"acme.OrderA","rightId":"acme.OrderB","similarityBps":10000,"waived":false}),
                "duplicates `acme.OrderB`",
            ),
            (
                json!({"kind":"base_duplicate","leftId":"acme.Order","rightId":"core.Order","similarityBps":10000,"waived":false,"waiverReason":null}),
                "duplicates --base Object `core.Order`",
            ),
            (
                json!({"kind":"candidate_near","leftId":"acme.InvoiceA","rightId":"acme.InvoiceB","similarityBps":8750,"waived":false,"waiverReason":"ignored when unwaived"}),
                "candidate_near, 8750 bps",
            ),
            (
                json!({"kind":"candidate_exact","leftId":"acme.OrderA","rightId":"acme.OrderB","similarityBps":10000,"waived":true}),
                "invalid waiver: missing waiverReason",
            ),
            (
                json!({"kind":"candidate_exact","leftId":"acme.OrderA","rightId":"acme.OrderB","similarityBps":10000,"waived":true,"waiverReason":null}),
                "invalid waiver: missing waiverReason",
            ),
            (
                json!({"kind":"candidate_near","leftId":"acme.OrderA","rightId":"acme.OrderB","similarityBps":9100,"waived":true,"waiverReason":"   "}),
                "invalid waiver: blank waiverReason",
            ),
        ] {
            let checked = enforce(CommandOutput::ok(
                json!({"admitted":true,"structural":{"status":"complete","nonTrivialDuplicates":[item],"decodeErrors":[]}}).to_string(),
            ));
            assert_eq!(checked.exit_code, 1, "{item}");
            let report: serde_json::Value = serde_json::from_str(&checked.stdout).unwrap();
            assert_eq!(report["admitted"], false, "{report}");
            assert_eq!(
                report["diagnostics"][0]["code"],
                "NORN-STRUCTURAL-DUPLICATE"
            );
            assert!(
                report["diagnostics"][0]["message"]
                    .as_str()
                    .is_some_and(|message| message.contains(needle)),
                "{report}"
            );
            assert!(
                report["diagnostics"][0]["fix"].as_str().is_some(),
                "{report}"
            );
        }

        let waived = enforce(CommandOutput::ok(
            json!({
                "admitted": true,
                "structural": {
                    "status": "complete",
                    "nonTrivialDuplicates": [
                        {"kind":"candidate_exact","leftId":"acme.OrderA","rightId":"acme.OrderB","similarityBps":10000,"waived":true,"waiverReason":"separate fulfillment boundary"},
                        {"kind":"base_duplicate","leftId":"acme.Ledger","rightId":"core.Ledger","similarityBps":9500,"waived":true,"waiverReason":"tenant-local settlement view"},
                        {"kind":"candidate_near","leftId":"acme.NoteA","rightId":"acme.NoteB","similarityBps":8600,"waived":true,"waiverReason":"distinct audit retention policy"}
                    ],
                    "decodeErrors": []
                }
            })
            .to_string(),
        ));
        assert_eq!(waived.exit_code, 0, "{}", waived.stdout);
        let waived_report: serde_json::Value = serde_json::from_str(&waived.stdout).unwrap();
        assert_eq!(waived_report["admitted"], true);
    }

    #[test]
    fn structural_duplicates_preserves_prior_refusal_diagnostics() -> Result<(), String> {
        let (real_refusal_json, admitted) = check_with_red_team(r#"[{"invalid":true}]"#, "{}")?;
        assert!(!admitted, "{real_refusal_json}");
        let real_before: serde_json::Value =
            serde_json::from_str(&real_refusal_json).map_err(|e| e.to_string())?;
        let real_after = enforce(CommandOutput::refused(real_refusal_json.clone()));
        assert_eq!(real_after.exit_code, 1);
        assert_eq!(real_after.stdout, real_refusal_json);
        let real_after_json: serde_json::Value =
            serde_json::from_str(&real_after.stdout).map_err(|e| e.to_string())?;
        assert_eq!(real_after_json["diagnostics"], real_before["diagnostics"]);
        assert!(
            !real_after
                .stdout
                .contains("structural.analysis.unavailable")
        );

        let prior_bundle = json!({
            "admitted": false,
            "diagnostics": {
                "diagnostics": [
                    {"severity":"error","code":"red_team.admission.missing_read_policy","message":"missing read policy"}
                ]
            }
        });
        let preserved = enforce(CommandOutput::refused(prior_bundle.to_string()));
        assert_eq!(preserved.exit_code, 1);
        let preserved_json: serde_json::Value =
            serde_json::from_str(&preserved.stdout).map_err(|e| e.to_string())?;
        assert_eq!(
            preserved_json.pointer("/diagnostics/diagnostics/0/code"),
            Some(&json!("red_team.admission.missing_read_policy"))
        );
        assert_eq!(
            preserved_json
                .pointer("/diagnostics/diagnostics")
                .and_then(serde_json::Value::as_array)
                .map(Vec::len),
            Some(1)
        );

        let usage = CommandOutput::usage_or_io_error("invalid argument");
        assert_eq!(enforce(usage.clone()), usage);

        let anchoring_and_dup = enforce(CommandOutput::refused(
            json!({
                "admitted": false,
                "diagnostics": [{"severity":"error","code":"anchoring.domain.unanchored_object","message":"unanchored"}],
                "structural": {
                    "status": "complete",
                    "nonTrivialDuplicates": [{"kind":"candidate_exact","leftId":"acme.A","rightId":"acme.B","similarityBps":10000,"waived":false}],
                    "decodeErrors": []
                }
            })
            .to_string(),
        ));
        assert_eq!(anchoring_and_dup.exit_code, 1);
        let combined: serde_json::Value =
            serde_json::from_str(&anchoring_and_dup.stdout).map_err(|e| e.to_string())?;
        assert_eq!(
            combined["diagnostics"][0]["code"],
            "anchoring.domain.unanchored_object"
        );
        assert_eq!(
            combined["diagnostics"][1]["code"],
            "NORN-STRUCTURAL-DUPLICATE"
        );
        Ok(())
    }

    fn manifest(anchoring: AnchoringPolicy) -> ManifestPolicy {
        ManifestPolicy {
            anchoring,
            renderer: false,
        }
    }

    #[test]
    fn structural_duplicates_keeps_dual_cli_and_manifest_policy_rules() {
        let dup_only_args = crate::CheckArgs {
            artifact_input: crate::CheckArtifactArgs {
                forbid_structural_duplicates: true,
                ..crate::CheckArtifactArgs::default()
            },
            ..crate::CheckArgs::default()
        };
        let dup_only = CheckPolicy::from(&dup_only_args);
        assert!(!dup_only.0.contains(&CheckRule::StrictAnchoring));
        assert!(dup_only.0.contains(&CheckRule::StructuralDuplicates));

        let strict_args = crate::CheckArgs {
            strict_anchoring: true,
            ..crate::CheckArgs::default()
        };
        let strict = CheckPolicy::from(&strict_args);
        assert!(strict.0.contains(&CheckRule::StrictAnchoring));
        assert!(strict.0.contains(&CheckRule::StructuralDuplicates));

        let by_default =
            CheckPolicy::default().with_manifest(manifest(AnchoringPolicy::DefaultStrict));
        assert!(by_default.0.contains(&CheckRule::StrictAnchoring));
        assert!(by_default.0.contains(&CheckRule::StructuralDuplicates));

        let by_manifest = CheckPolicy::default().with_manifest(manifest(AnchoringPolicy::Strict));
        assert!(by_manifest.0.contains(&CheckRule::StrictAnchoring));
        assert!(by_manifest.0.contains(&CheckRule::StructuralDuplicates));

        let opted_out = CheckPolicy::default().with_manifest(manifest(AnchoringPolicy::OptedOut));
        assert!(opted_out.0.contains(&CheckRule::AnchoringOptOut));
        assert!(!opted_out.0.contains(&CheckRule::StrictAnchoring));

        let flag_wins = strict.with_manifest(manifest(AnchoringPolicy::OptedOut));
        assert!(flag_wins.0.contains(&CheckRule::StrictAnchoring));
        assert!(!flag_wins.0.contains(&CheckRule::AnchoringOptOut));

        let no_manifest = CheckPolicy::default().with_manifest(manifest(AnchoringPolicy::Unset));
        assert!(no_manifest.0.is_empty());

        let renderer = CheckPolicy::default().with_manifest(ManifestPolicy {
            renderer: true,
            ..ManifestPolicy::default()
        });
        assert!(renderer.0.contains(&CheckRule::SharedRenderer));
    }
}
