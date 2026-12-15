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
    use crate::test_support::{flag, rx};
    use serde_json::{Value, json};

    use super::check_with_red_team;

    #[test]
    fn check_with_red_team_omits_refused_sets_and_enforces_read_policy_over_base_pool() {
        crate::test_support::assert_hegel(8, |tc| {
            let unknown = rx(&tc, "unknown[a-z]{4,10}");
            let (report_json, admitted) =
                check_with_red_team(&format!(r#"[{{"{unknown}":true}}]"#), "{}")?;
            let report: Value = serde_json::from_str(&report_json)?;
            let omitted = ["redTeam", "obligations"]
                .iter()
                .all(|k| report.get(k).is_none());
            assert!(
                !admitted && report["admitted"] == false && omitted,
                "{report}"
            );
            let prop = rx(&tc, "owner_[a-z]{3,8}");
            let type_name = rx(&tc, "[A-Z][a-z]{3,8}");
            let with_policy = flag(&tc);
            let full = format!("acme.{type_name}");
            let entity = json!({"irVersion":"0.1","artifactId":format!("{full}.entity"),"kind":"entity","namespace":"acme","name":type_name,"version":"1.0.0","lifecycle":"draft","scope":{"orgId":"org_demo","environmentId":"dev"},"dependencies":[],"provenance":{"source":"authoring_sdk"},"payload":{"entityVersion":"2.0","objectType":{"name":full,"properties":[{"id":"id","type":{"kind":"text"}},{"id":prop,"type":{"kind":"text"},"protected":true}],"identity":[{"name":"primary","properties":["id"]}]}}});
            let base_read = json!({"irVersion":"0.1","artifactId":"acme.secret.read.policy","kind":"policy","namespace":"acme","name":"Read","version":"1.0.0","lifecycle":"draft","scope":{"orgId":"org_demo","environmentId":"dev"},"dependencies":[],"provenance":{"source":"authoring_sdk"},"payload":{"accessVersion":"0.1","policyId":"acme.secret.read","rules":[{"ruleId":"read_secret","actions":["norn.read"],"resourceType":full,"scope":{"dimensions":["org","environment"]},"allOf":[{"role":{"anyOf":["member"]}}]}]}});
            let ctx = if with_policy {
                json!({"base": [base_read]}).to_string()
            } else {
                "{}".to_owned()
            };
            let (out, ok) = check_with_red_team(&json!([entity]).to_string(), &ctx)?;
            let report: Value = serde_json::from_str(&out).unwrap_or_default();
            let missing = report
                .pointer("/redTeam/missingReadPolicies")
                .and_then(Value::as_array);
            assert_eq!(ok, with_policy, "{out}");
            let held = if with_policy {
                missing.map(Vec::len) == Some(0)
            } else {
                out.contains("red_team.admission.missing_read_policy")
            };
            assert!(held, "{out}");
            Ok(())
        });
    }

    #[test]
    fn compiled_v2_typed_sod_policies_enforce_independence_prior_approval_and_stops()
    -> Result<(), Box<dyn std::error::Error>> {
        let compile_and_check = |sod_block: &str| -> Result<(Value, bool, Vec<Value>), String> {
            let source = format!(
                r#"import {{ Norn, T }} from "@norn/authoring/v2"
export const d = Norn.domain({{ namespace: "ops", version: "1.0.0", scope: ["org", "environment"], access: "ops.desk" }})
export const Req = Norn.object(d, {{
  name: "Req", implements: ["finance.CashContainer"],
  properties: {{ created_by: T.text({{ maxBytes: 64 }}), amount: T.int({{ lo: 1, hi: 1000 }}) }},
  lifecycle: {{ states: ["pending", "approved", "executed", "paused", "revoked"], initial: "pending", endings: {{ executed: "completed", revoked: "cancelled" }} }},
}})
export const badState = Norn.refusal(d, {{ code: "bad_state", status: "precondition" }})
export const create = Norn.action(d, {{ id: "create", produces: {{ r: Req }}, decide: (ctx) => ({{ refuse: [], write: {{ r: {{ created_by: ctx.actor.id, amount: ctx.input.amount, status: "pending" }} }} }}) }})
export const approve = Norn.action(d, {{ id: "approve", pins: {{ r: Req }}, refusal: [badState], decide: (ctx) => ({{ refuse: [Norn.refuseIf(ctx.r.status !== "pending", badState)], write: {{ r: {{ status: "approved" }} }} }}) }})
export const execute = Norn.action(d, {{ id: "execute", pins: {{ r: Req }}, refusal: [badState], decide: (ctx) => ({{ refuse: [Norn.refuseIf(ctx.r.status !== "approved", badState)], write: {{ r: {{ status: "executed" }} }} }}) }})
export const pause = Norn.action(d, {{ id: "pause", pins: {{ r: Req }}, refusal: [badState], decide: (ctx) => ({{ refuse: [Norn.refuseIf(ctx.r.status !== "pending", badState)], write: {{ r: {{ status: "paused" }} }} }}) }})
export const resume = Norn.action(d, {{ id: "resume", pins: {{ r: Req }}, refusal: [badState], decide: (ctx) => ({{ refuse: [Norn.refuseIf(ctx.r.status !== "paused", badState)], write: {{ r: {{ status: "pending" }} }} }}) }})
export const revoke = Norn.action(d, {{ id: "revoke", pins: {{ r: Req }}, refusal: [badState], decide: (ctx) => ({{ refuse: [Norn.refuseIf(ctx.r.status !== "pending" && ctx.r.status !== "paused", badState)], write: {{ r: {{ status: "revoked" }} }} }}) }})
export const desk = Norn.access(d, {{ id: "desk", roles: ["staff"], separationOfDuties: [{sod_block}] }})"#
            );
            let outcome = norn_authoring::v2::compile_source(
                "sod.ts",
                &source,
                &norn_authoring::v2::Options::default(),
            )
            .map_err(|e| e.to_string())?;
            let norn_authoring::v2::Outcome::Ok(output) = outcome else {
                return Err(format!("v2 compile failed: {outcome:?}"));
            };
            let env_opts = norn_authoring::EnvelopeOptions {
                scope: std::collections::BTreeMap::from([
                    ("orgId".to_owned(), "org_demo".to_owned()),
                    ("environmentId".to_owned(), "dev".to_owned()),
                ]),
                ..norn_authoring::EnvelopeOptions::default()
            };
            let envelopes = norn_authoring::v2::envelopes(&output, &env_opts)?;
            let raw = serde_json::to_string(&envelopes).map_err(|e| e.to_string())?;
            let (out, ok) = check_with_red_team(&raw, "{}")?;
            let rep: Value = serde_json::from_str(&out).map_err(|e| e.to_string())?;
            Ok((rep, ok, envelopes))
        };
        let full = r#"{ kind: "independentActor", action: approve, actorFields: ["created_by"] },
            { kind: "independentActor", action: resume, actorFields: ["created_by"] },
            { kind: "priorApproval", action: execute, approvalActions: [approve], immutableTerms: ["amount"] },
            { kind: "emergencyStop", action: pause }, { kind: "emergencyStop", action: revoke }"#;
        let (rep, ok, envs) = compile_and_check(full)?;
        assert!(ok, "compiled typed SoD domain must admit: {rep}");
        assert!(envs.iter().any(|e| {
            e.pointer("/payload/extensions/norn.v2~11.0.0/makerChecker/0/requesterField")
                .and_then(Value::as_str)
                == Some("created_by")
        }));

        let unguarded_restore = r#"{ kind: "independentActor", action: approve, actorFields: ["created_by"] },
            { kind: "priorApproval", action: execute, approvalActions: [approve], immutableTerms: ["amount"] },
            { kind: "emergencyStop", action: pause }, { kind: "emergencyStop", action: revoke }"#;
        let (rep, ok, _) = compile_and_check(unguarded_restore)?;
        assert!(
            !ok && rep.to_string().contains("demonstrated_violation"),
            "{rep}"
        );

        let missing_prior = r#"{ kind: "independentActor", action: approve, actorFields: ["created_by"] },
            { kind: "independentActor", action: resume, actorFields: ["created_by"] },
            { kind: "emergencyStop", action: pause }, { kind: "emergencyStop", action: revoke }"#;
        let (rep, ok, _) = compile_and_check(missing_prior)?;
        assert!(
            !ok && rep.to_string().contains("unspecified_policy"),
            "{rep}"
        );
        Ok(())
    }
}
