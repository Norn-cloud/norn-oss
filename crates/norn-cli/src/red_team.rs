//! Auto-wired `RED-TEAM-1` advisory analysis and read-only obligation summary
//! for `norn check`.
//!
//! Enrich admitted sets with the scoped analyses used by hosted definition
//! planning. The top-level reports preserve the CLI output contract and the
//! verification array retains each candidate scope. Obligation inventories
//! come from the checker ABI.

use std::collections::BTreeSet;

use serde_json::Value;

use crate::authoring::{CommandOutput, ExplicitScope};
use crate::cache;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, serde::Serialize)]
enum CheckRule {
    StrictAnchoring,
    StructuralDuplicates,
    Prove,
}

#[derive(Default, serde::Serialize)]
pub(crate) struct CheckPolicy(
    BTreeSet<CheckRule>,
    #[serde(skip)] crate::data_path_lock::DataPathGate,
);

impl From<&crate::CheckArgs> for CheckPolicy {
    fn from(args: &crate::CheckArgs) -> Self {
        let _ = args.scope.forbid_unscoped_reads;
        let rules = [
            (CheckRule::StrictAnchoring, args.strict_anchoring),
            (
                CheckRule::StructuralDuplicates,
                args.artifact_input.forbid_structural_duplicates,
            ),
            (CheckRule::Prove, args.proof.prove),
        ];
        Self(
            rules
                .into_iter()
                .filter_map(|(rule, enabled)| enabled.then_some(rule))
                .collect(),
            crate::data_path_lock::DataPathGate::from(&args.proof),
        )
    }
}

impl CheckPolicy {
    pub(crate) fn prove(&self) -> bool {
        self.0.contains(&CheckRule::Prove)
    }

    pub(crate) const fn gates_data_paths(&self) -> bool {
        self.1.is_active()
    }

    pub(crate) fn with_manifest(mut self, strict_anchoring: bool) -> Self {
        if strict_anchoring {
            self.0.insert(CheckRule::StrictAnchoring);
        }
        if self.0.contains(&CheckRule::StrictAnchoring) {
            self.0.insert(CheckRule::StructuralDuplicates);
        }
        self
    }

    pub(crate) fn check(
        &self,
        artifacts: &str,
        context: &str,
        scope: &ExplicitScope<'_>,
    ) -> Result<CommandOutput, String> {
        let (report, admitted) = cache::report(
            "checker_admission",
            || {
                Some((
                    self,
                    scope.org,
                    scope.env,
                    cache::json_key(artifacts)?,
                    cache::json_key(context)?,
                ))
            },
            || {
                let (report, admitted) = check_with_red_team(artifacts, context)?;
                let mut output = if admitted {
                    CommandOutput::ok(report)
                } else {
                    CommandOutput::refused(report)
                };
                for rule in &self.0 {
                    output = match rule {
                        CheckRule::StrictAnchoring => enforce_strict_anchoring(output),
                        CheckRule::StructuralDuplicates => enforce_structural_duplicates(output),
                        CheckRule::Prove => output,
                    };
                }
                Ok::<_, String>((output.stdout, output.exit_code == 0))
            },
        )?;
        let output = if admitted {
            CommandOutput::ok(report)
        } else {
            CommandOutput::refused(report)
        };
        Ok(self.1.apply(output, artifacts, context))
    }
}

/// Check `artifacts_json` against `context_json` through the shared checker
/// ABI and, when admitted, attach the `RED-TEAM-1` advisory report under
/// `"redTeam"` and the read-only obligation summary under `"obligations"`.
///
/// Refused artifact sets are returned verbatim without running red-team or
/// obligation analysis so invalid envelopes and zero-CI refusals keep their
/// exact shape.
fn check_with_red_team(artifacts_json: &str, context_json: &str) -> Result<(String, bool), String> {
    let report = {
        let _stage = crate::cache::stage("checker_admit");
        norn_checker_wasm::check_artifact_set_json(artifacts_json, context_json)
            .map_err(|error| error.to_string())?
    };
    let mut value: Value = serde_json::from_str(&report).map_err(|error| error.to_string())?;
    let admitted = value.get("admitted").and_then(Value::as_bool) == Some(true);
    if !admitted {
        return Ok((report, false));
    }
    let _advisory = crate::cache::stage("checker_advisory");
    let (verification, obligations, red_team) =
        run_advisory_analyses(artifacts_json, context_json)?;
    if let Some(object) = value.as_object_mut() {
        attach_scope_checks(object, &verification, artifacts_json, context_json)?;
        object.insert("redTeam".into(), red_team);
        object.insert("obligations".into(), obligations);
        object.insert("verification".into(), Value::Array(verification));
    }
    let enriched = serde_json::to_string(&value).map_err(|error| error.to_string())?;
    Ok((enriched, true))
}

fn run_advisory_analyses(
    artifacts_json: &str,
    context_json: &str,
) -> Result<(Vec<Value>, Value, Value), String> {
    let artifacts: Vec<norn_ir::ArtifactEnvelope> =
        serde_json::from_str(artifacts_json).map_err(|e| e.to_string())?;
    let context: Value = serde_json::from_str(context_json).map_err(|e| e.to_string())?;
    let base = context
        .get("base")
        .cloned()
        .map(serde_json::from_value::<Vec<norn_ir::ArtifactEnvelope>>)
        .transpose()
        .map_err(|e| e.to_string())?
        .unwrap_or_default();
    let registry = context
        .get("registry")
        .cloned()
        .map(serde_json::from_value)
        .transpose()
        .map_err(|e| e.to_string())?
        .unwrap_or_default();
    let (verification, obligations) = std::thread::scope(|scope| {
        let obligations_task = scope.spawn(|| {
            match norn_checker_wasm::analyze_obligations_json(artifacts_json, context_json)
                .and_then(|json| {
                    serde_json::from_str::<Value>(&json).map_err(|error| error.to_string())
                }) {
                Ok(summary) => summary,
                Err(error) => serde_json::json!({
                    "format": norn_checker_wasm::OBLIGATIONS_SUMMARY_FORMAT,
                    "status": "unavailable",
                    "reason": error,
                    "totalGoals": 0,
                    "byKind": {},
                    "goals": [],
                    "truncated": false,
                }),
            }
        });
        let verification = norn_api::kernel_set::scope_reports(&artifacts, &base, &registry);
        let obligations = obligations_task.join().unwrap_or(Value::Null);
        (verification, obligations)
    });
    let red_team = match verification.as_slice() {
        [only] => only.pointer("/checks/redTeam").cloned(),
        _ => None,
    };
    let red_team = if let Some(report) = red_team {
        report
    } else {
        norn_checker_wasm::analyze_red_team_with_context_json(artifacts_json, context_json)
            .map_err(|error| error.to_string())
            .and_then(|json| {
                serde_json::from_str::<Value>(&json).map_err(|error| error.to_string())
            })?
    };
    Ok((verification, obligations, red_team))
}

fn attach_scope_checks(
    object: &mut serde_json::Map<String, Value>,
    verification: &[Value],
    artifacts_json: &str,
    context_json: &str,
) -> Result<(), String> {
    let cardinality = norn_checker_wasm::analyze_cardinality_json(artifacts_json, context_json)
        .map_err(|e| e.to_string())?;
    let cardinality: Value = serde_json::from_str(&cardinality).map_err(|e| e.to_string())?;
    if let Some(report) = cardinality.get("cardinality") {
        object.insert("cardinality".into(), report.clone());
    }
    for scope in verification {
        for name in ["structural", "anchoring", "ontologyLint"] {
            let report = scope
                .get("checks")
                .and_then(|checks| checks.get(name))
                .ok_or_else(|| format!("missing scoped {name} analysis"))?;
            merge_scope_report(object.entry(name).or_insert(Value::Null), report)?;
        }
    }
    Ok(())
}

/// Scope reports contain result arrays, additive counts, truncation flags and
/// fixed format tags. Never compare objects from disjoint scopes to each other.
fn merge_scope_report(total: &mut Value, next: &Value) -> Result<(), String> {
    match (total, next) {
        (slot @ Value::Null, value) => slot.clone_from(value),
        (Value::Array(all), Value::Array(rows)) => all.extend_from_slice(rows),
        (Value::Object(all), Value::Object(fields)) => {
            for (key, value) in fields {
                merge_scope_report(all.entry(key).or_insert(Value::Null), value)?;
            }
        }
        (Value::Bool(flag), Value::Bool(other)) => *flag |= other,
        (Value::Number(count), Value::Number(other)) => {
            let sum = count
                .as_u64()
                .zip(other.as_u64())
                .and_then(|(a, b)| a.checked_add(b))
                .ok_or("invalid scoped check count")?;
            *count = sum.into();
        }
        (Value::String(tag), Value::String(other)) if tag == other => {}
        _ => return Err("incompatible scoped check reports".to_owned()),
    }
    Ok(())
}

/// Mark `report` refused, drop its receipt and append `added` diagnostics.
pub(crate) fn refuse_report(report: &mut Value, added: Vec<Value>) {
    if let Some(object) = report.as_object_mut() {
        object.insert("admitted".to_owned(), Value::Bool(false));
        object.insert("receipt".to_owned(), Value::Null);
        object.insert("receiptSha256".to_owned(), Value::Null);
        let diagnostics = object
            .entry("diagnostics".to_owned())
            .or_insert_with(|| Value::Array(Vec::new()));
        if let Some(list) = diagnostics.as_array_mut() {
            list.extend(added);
        } else if let Some(list) = diagnostics
            .as_object_mut()
            .and_then(|map| map.get_mut("diagnostics"))
            .and_then(Value::as_array_mut)
        {
            list.extend(added);
        }
    }
}

/// Promote `anchoring` capability and domain-anchoring findings to hard check
/// refusals when `--strict-anchoring` (or `norn.json` `strictAnchoring: true`)
/// is active.
fn enforce_strict_anchoring(mut output: CommandOutput) -> CommandOutput {
    if output.stdout.is_empty() {
        return output;
    }
    let Ok(mut report) = serde_json::from_str::<Value>(&output.stdout) else {
        return output;
    };
    let Some(anchoring) = report.get("anchoring").cloned() else {
        return output;
    };
    let added: Vec<Value> =
        if anchoring.get("status").and_then(Value::as_str) == Some("unavailable") {
            let reason = anchoring
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("anchoring analysis unavailable");
            vec![serde_json::json!({
                "severity": "error",
                "code": "anchoring.domain.unanchored_object",
                "artifactId": Value::Null,
                "message": format!("strict anchoring analysis failed closed: {reason}"),
            })]
        } else if let Some(diags) = anchoring.get("diagnostics").and_then(Value::as_array)
            && !diags.is_empty()
        {
            diags.clone()
        } else if let Some(items) = anchoring.get("findings").and_then(Value::as_array)
            && !items.is_empty()
        {
            items
                .iter()
                .map(|item| {
                    let code = item
                        .get("code")
                        .and_then(Value::as_str)
                        .unwrap_or("anchoring.domain.unanchored_object");
                    let message = item
                        .get("message")
                        .and_then(Value::as_str)
                        .unwrap_or("capability or domain anchoring violation");
                    let pointer = item
                        .get("pointer")
                        .and_then(Value::as_str)
                        .unwrap_or("/payload");
                    serde_json::json!({
                        "severity": "error",
                        "code": code,
                        "artifactId": item.get("artifactId").cloned().unwrap_or(Value::Null),
                        "span": { "pointer": pointer, "source": Value::Null },
                        "message": message,
                        "fix": item.get("remediation").cloned().unwrap_or(Value::Null),
                    })
                })
                .collect()
        } else {
            return output;
        };
    refuse_report(&mut report, added);
    if let Ok(encoded) = serde_json::to_string(&report) {
        output.stdout = encoded;
        output.exit_code = 1;
    }
    output
}

fn structural_duplicate_diagnostic(item: &Value) -> Value {
    let kind = item
        .get("kind")
        .and_then(Value::as_str)
        .unwrap_or("candidate_exact");
    let left_id = item
        .get("leftId")
        .and_then(Value::as_str)
        .unwrap_or("<unknown>");
    let right_id = item
        .get("rightId")
        .and_then(Value::as_str)
        .unwrap_or("<unknown>");
    let similarity_bps = item
        .get("similarityBps")
        .and_then(Value::as_u64)
        .unwrap_or(10_000);
    let message = if kind == "base_duplicate" {
        format!(
            "non-trivial structural duplicate ({kind}, {similarity_bps} bps): `{left_id}` duplicates --base Object `{right_id}`"
        )
    } else {
        format!(
            "non-trivial structural duplicate ({kind}, {similarity_bps} bps): `{left_id}` duplicates `{right_id}`"
        )
    };
    let remediation = format!(
        "Consolidate `{left_id}` and `{right_id}` (or reuse/extend `{right_id}`), or add an auditable waiver `distinctFrom: [{{ target: \"{right_id}\", reason: \"<why intentionally separate>\" }}]` on `{left_id}`"
    );
    serde_json::json!({
        "severity": "error",
        "code": "NORN-STRUCTURAL-DUPLICATE",
        "artifactId": left_id,
        "message": message,
        "fix": remediation,
        "remediation": remediation,
    })
}

/// Promote unwaived `structural.nonTrivialDuplicates` entries to hard check
/// refusals when `--forbid-structural-duplicates` or `--strict-anchoring`
/// (including `norn.json` `strictAnchoring: true`) is active.
fn enforce_structural_duplicates(mut output: CommandOutput) -> CommandOutput {
    if output.stdout.is_empty() {
        return output;
    }
    let Ok(mut report) = serde_json::from_str::<Value>(&output.stdout) else {
        return output;
    };
    let Some(structural) = report.get("structural").cloned() else {
        return output;
    };
    let added: Vec<Value> =
        if structural.get("status").and_then(Value::as_str) == Some("unavailable") {
            let reason = structural
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("structural analysis unavailable");
            vec![serde_json::json!({
                "severity": "error",
                "code": "NORN-STRUCTURAL-DUPLICATE",
                "artifactId": Value::Null,
                "message": format!("strict structural duplicate check failed closed: {reason}"),
            })]
        } else {
            structural
                .get("nonTrivialDuplicates")
                .and_then(Value::as_array)
                .map_or(&[][..], Vec::as_slice)
                .iter()
                .filter(|item| item.get("waived").and_then(Value::as_bool) != Some(true))
                .map(structural_duplicate_diagnostic)
                .collect()
        };
    if added.is_empty() {
        return output;
    }
    refuse_report(&mut report, added);
    if let Ok(encoded) = serde_json::to_string(&report) {
        output.stdout = encoded;
        output.exit_code = 1;
    }
    output
}

#[cfg(test)]
mod tests {
    use crate::test_support::{TempWorkspace, tools_norn_ts_root};
    use norn_testkit::hegel::generators as gs;
    use std::error::Error;

    use serde_json::{Value, json};

    use super::check_with_red_team;

    type TestResult = Result<(), Box<dyn Error>>;

    #[rustfmt::skip]
    #[test]
    fn check_refused_artifact_set_omits_red_team() {
        crate::test_support::assert_hegel(3, |tc| {
            let generated = tc.draw(gs::from_regex("unknown[a-z]{4,10}"));
            let check = || -> TestResult {
                let (report_json, admitted) =
                check_with_red_team(&r#"[{"invalid":true}]"#.replace("invalid", &generated), "{}")?;
                assert!(!admitted);
                let report: Value = serde_json::from_str(&report_json)?;
                assert_eq!(report.get("admitted").and_then(Value::as_bool), Some(false));
                for key in ["redTeam", "obligations"] {
                    assert!(report.get(key).is_none(), "{key}: {report}");
                }
                Ok(())
            };
            check().expect("boundary law");
            Ok(())
        });
    }

    #[rustfmt::skip]
    #[test]
    fn check_with_red_team_enforces_read_policy_over_effective_base_pool() {
        crate::test_support::assert_hegel(3, |tc| {
            let generated = tc.draw(gs::from_regex("owner_[a-z]{4}"));
            let check = || -> TestResult {
                let entity = json!({"irVersion":"0.1","artifactId":"acme.Secret.entity","kind":"entity","namespace":"acme","name":"Secret","version":"1.0.0","lifecycle":"draft","scope":{"orgId":"org_demo","environmentId":"dev"},"dependencies":[],"provenance":{"source":"authoring_sdk"},"payload":{"entityVersion":"2.0","objectType":{"name":"acme.Secret","properties":[{"id":"id","type":{"kind":"text"}},{"id":generated.as_str(),"type":{"kind":"text"},"protected":true}],"identity":[{"name":"primary","properties":["id"]}]}}});
                let base_read = json!({"irVersion":"0.1","artifactId":"acme.secret.read.policy","kind":"policy","namespace":"acme","name":"Read","version":"1.0.0","lifecycle":"draft","scope":{"orgId":"org_demo","environmentId":"dev"},"dependencies":[],"provenance":{"source":"authoring_sdk"},"payload":{"accessVersion":"0.1","policyId":"acme.secret.read","rules":[{"ruleId":"read_secret","actions":["norn.read"],"resourceType":"acme.Secret","scope":{"dimensions":["org","environment"]},"allOf":[{"role":{"anyOf":["member"]}}]}]}});
                let cands = json!([entity]).to_string();
                for (ctx_json, expect_ok) in [("{}".to_owned(), false), (json!({"base":[base_read]}).to_string(), true)] {
                    let (out, ok) = check_with_red_team(&cands, &ctx_json)?;
                    assert_eq!(ok, expect_ok, "{out}");
                    if expect_ok { assert_eq!(serde_json::from_str::<Value>(&out)?.pointer("/redTeam/missingReadPolicies").and_then(Value::as_array).map(Vec::len), Some(0), "{out}"); }
                        else { assert!(out.contains("red_team.admission.missing_read_policy"), "{out}"); }
                }
                Ok(())
            };
            check().expect("boundary law");
            Ok(())
        });
    }

    #[rustfmt::skip]
    #[test]
    fn strict_composition_refuses_legacy_and_renamed_objects() {
        crate::test_support::assert_hegel(3, |tc| {
            let generated = tc.draw(gs::from_regex("ws_[a-z]{4}"));
            let check = || -> TestResult {
                type Table<T> = std::collections::BTreeMap<String, T>;
                let scratch = TempWorkspace::new("strict-composition")?;
                let mut args = crate::CheckArgs::default();
                args.output.json = true;
                args.strict_anchoring = true;
                args.scope.org = Some("org_demo".into());
                args.scope.env = Some("dev".into());
                args.artifact_input.foundation.foundation = true;
                let env = |id: &str, kind: &str, dep: &str, payload: Value| {
                    json!({"irVersion":"0.1","artifactId":id,"kind":kind,"namespace":"acme","name":id,
                                "version":"0.1.0","lifecycle":"draft","scope":{"orgId":"org_demo","environmentId":"dev","workspaceId":generated.as_str()},
                                "dependencies":[{"artifactId":dep,"kind":"entity","version":"0.1.0","required":true}],
                                "provenance":{"source":"authoring_sdk"},"payload":payload})
                };
                let raw = include_str!("../../../verification/ontology/fixtures/anchoring.json");
                let data: Value = serde_json::from_str(raw)?;
                let mut pool = json!({});
                let entities: Table<[String; 3]> = serde_json::from_value(data["cliObjects"].clone())?;
                for (alias, [name, shape, workspace]) in entities {
                    let mut def = data["cli"][shape].clone();
                    def["name"] = json!(name);
                    let payload = json!({"entityVersion":"2.0","objectType":def});
                    let mut item = env(&name, "entity", "source.Synced.interface", payload);
                    item["scope"]["workspaceId"] = json!(if workspace == "left" { generated.as_str() } else { workspace.as_str() });
                    pool[alias] = item;
                }
                let gates: Table<[String; 2]> = serde_json::from_value(data["cliGates"].clone())?;
                for (alias, [name, slot]) in gates {
                    let mut widget = data["cli"]["gate"].clone();
                    let anchors = &mut widget["ux"]["semanticAnchors"];
                    anchors[0]["objectType"] = json!(name);
                    anchors[1]["objectType"] = json!(name);
                    anchors[1]["slot"] = json!(slot);
                    pool[alias] = env("acme.panel", "widget", &name, widget);
                }
                let cases: Table<(Vec<String>, Vec<String>)> = serde_json::from_value(data["cliCases"].clone())?;
                assert_eq!(cases.len(), 10);
                for (label, (ids, expected)) in cases {
                    let items = Value::Array(ids.into_iter().map(|id| pool[id].clone()).collect());
                    args.artifact_input.artifacts = Some(scratch.write("set.json", &items.to_string())?);
                    let result = crate::run_check_args(&args);
                    let output: Value = serde_json::from_str(&result.stdout)?;
                    let rows = &output["diagnostics"]["diagnostics"];
                    let rows = rows.as_array().ok_or("no diagnostics")?;
                    let codes: Vec<_> = rows.iter().map(|d| &d["code"]).collect();
                    assert_eq!(json!(codes), json!(expected), "{label}");
                    assert_eq!(output["admitted"], expected.is_empty());
                    assert_eq!(result.exit_code, u8::from(!expected.is_empty()));
                }
                Ok(())
            };
            check().expect("boundary law");
            Ok(())
        });
    }

    #[rustfmt::skip]
    #[test]
    fn strict_anchoring_flag_and_manifest_refuse_unanchored_domain_objects() {
        crate::test_support::assert_hegel(3, |tc| {
            let generated = tc.draw(gs::from_regex("src/i[a-z]{4}[.]ts"));
            let check = || -> TestResult {
                let scratch = TempWorkspace::new("strict-anchoring")?;
                let bare = scratch.write(generated.as_str(), include_str!("../tests/fixtures/unanchored.ts"))?;
                let render_txt = |s: &str| crate::check_render::render(s, crate::check_render::CheckFormat::Text, None);
                let mut args = crate::CheckArgs::default();
                args.source_input.source = Some(bare);
                args.source_input.tool_root = Some(tools_norn_ts_root());
                args.scope.org = Some("org_demo".into());
                args.scope.env = Some("dev".into());
                args.output.format = crate::check_render::CheckFormat::Json;
                let advisory = crate::run_check_args(&args);
                assert_eq!(advisory.exit_code, 0, "{}", advisory.stderr);
                let adv_json: Value = serde_json::from_str(&advisory.stdout)?;
                assert_eq!(adv_json.pointer("/anchoring/count"), Some(&json!(1)));
                assert!(render_txt(&advisory.stdout).contains("anchoring: 1 finding (anchoring.domain.unanchored_object 1)"));
                args.strict_anchoring = true;
                let strict = crate::run_check_args(&args);
                assert_eq!(strict.exit_code, 1, "{}", strict.stdout);
                let sj: Value = serde_json::from_str(&strict.stdout)?;
                assert_eq!(sj.get("admitted"), Some(&json!(false)));
                for key in ["receipt", "receiptSha256"] {
                    assert_eq!(sj.get(key), Some(&Value::Null));
                }
                let code = "anchoring.domain.unanchored_object";
                assert_eq!(sj["diagnostics"]["diagnostics"][0]["code"], code);
                let rendered = render_txt(&strict.stdout);
                assert!(rendered.starts_with("REFUSED: "));
                for needle in ["1 error", code, "  fix: "] {
                    assert!(rendered.contains(needle), "{rendered}");
                }
                scratch.write(
                    "norn.json",
                    r#"{"sources":["src"],"scope":{"orgId":"org_demo","environmentId":"dev"},"strictAnchoring":true}"#,
                )?;
                args.strict_anchoring = false;
                args.scope = crate::CheckScopeArgs::default();
                args.source_input.source = Some(scratch.path().to_path_buf());
                let from_manifest = crate::run_check_args(&args);
                assert_eq!(from_manifest.exit_code, 1, "{}", from_manifest.stdout);
                Ok(())
            };
            check().expect("boundary law");
            Ok(())
        });
    }
}
