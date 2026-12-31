pub(crate) mod structural;

use std::collections::BTreeSet;

use norn_api::kernel_set::AccessFinding;
use serde_json::Value;

use crate::authoring::base_packs::{AnchoringPolicy, ManifestPolicy};
use crate::authoring::{CommandOutput, ExplicitScope};
use crate::cache;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, serde::Serialize)]
enum CheckRule {
    StrictAnchoring,
    StructuralDuplicates,
    AnchoringOptOut,
    SharedRenderer,
}

#[derive(Default, serde::Serialize)]
pub(crate) struct CheckPolicy(BTreeSet<CheckRule>);

impl From<&crate::CheckArgs> for CheckPolicy {
    fn from(args: &crate::CheckArgs) -> Self {
        let _ = args.scope.forbid_unscoped_reads;
        let rules = [
            (CheckRule::StrictAnchoring, args.strict_anchoring),
            (
                CheckRule::StructuralDuplicates,
                args.artifact_input.forbid_structural_duplicates || args.strict_anchoring,
            ),
        ];
        Self(
            rules
                .into_iter()
                .filter_map(|(rule, enabled)| enabled.then_some(rule))
                .collect(),
        )
    }
}

impl CheckPolicy {
    #[allow(
        clippy::unused_self,
        reason = "CheckPolicy compatibility shim for authoring"
    )]
    pub(crate) const fn prove(&self) -> bool {
        false
    }

    #[allow(
        clippy::unused_self,
        reason = "CheckPolicy compatibility shim for authoring"
    )]
    pub(crate) const fn gates_data_paths(&self) -> bool {
        false
    }

    pub(crate) fn with_manifest(mut self, manifest: ManifestPolicy) -> Self {
        if matches!(
            manifest.anchoring,
            AnchoringPolicy::DefaultStrict | AnchoringPolicy::Strict
        ) {
            self.0.insert(CheckRule::StrictAnchoring);
        } else if manifest.anchoring == AnchoringPolicy::OptedOut
            && !self.0.contains(&CheckRule::StrictAnchoring)
        {
            self.0.insert(CheckRule::AnchoringOptOut);
        }
        if manifest.renderer {
            self.0.insert(CheckRule::SharedRenderer);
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
                    match crate::authoring::base_packs::foundation_index(context) {
                        Some(index) => index.context_hash.clone(),
                        None => cache::json_key(context)?,
                    },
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
                        CheckRule::StructuralDuplicates => structural::enforce(output),
                        CheckRule::AnchoringOptOut => warn_anchoring_opt_out(output),
                        CheckRule::SharedRenderer => warn_shared_renderer(output),
                    };
                }
                Ok::<_, String>((output.stdout, output.exit_code == 0))
            },
        )?;
        Ok(if admitted {
            CommandOutput::ok(report)
        } else {
            CommandOutput::refused(report)
        })
    }
}

#[derive(Default, serde::Deserialize)]
pub(crate) struct AdvisoryContext {
    #[serde(default)]
    base: Vec<norn_ir::ArtifactEnvelope>,
    #[serde(default)]
    registry: BTreeSet<norn_ir::PropertyTypeName>,
}

impl From<Vec<norn_ir::ArtifactEnvelope>> for AdvisoryContext {
    fn from(base: Vec<norn_ir::ArtifactEnvelope>) -> Self {
        Self {
            base,
            registry: BTreeSet::new(),
        }
    }
}

fn advisory_context(json: &str) -> Result<std::sync::Arc<AdvisoryContext>, serde_json::Error> {
    if let Some(index) = crate::authoring::base_packs::foundation_index(json) {
        return Ok(std::sync::Arc::clone(&index.advisory));
    }
    serde_json::from_str(json).map(std::sync::Arc::new)
}

fn check_with_red_team(artifacts_json: &str, context_json: &str) -> Result<(String, bool), String> {
    let report = {
        let _stage = crate::cache::stage("checker_admit");
        norn_checker_wasm::check_artifact_set_json(artifacts_json, context_json)
            .map_err(|error| error.to_string())?
    };
    let mut value: Value = serde_json::from_str(&report).map_err(|error| error.to_string())?;
    let admitted = value.get("admitted").and_then(Value::as_bool) == Some(true);
    let parsed = serde_json::from_str::<Vec<norn_ir::ArtifactEnvelope>>(artifacts_json)
        .and_then(|artifacts| advisory_context(context_json).map(|context| (artifacts, context)));
    let (artifacts, context) = match parsed {
        Ok(parsed) => parsed,
        Err(_) if !admitted => return Ok((report, false)),
        Err(error) => return Err(error.to_string()),
    };
    let conflicts = access_conflicts(&artifacts, &context.base);
    if !conflicts.is_empty() {
        refuse_report(&mut value, conflicts);
    } else if admitted {
        let _advisory = crate::cache::stage("checker_advisory");
        let (verification, obligations, red_team, cardinality) =
            run_advisory_analyses((artifacts_json, &artifacts), (context_json, &context))?;
        if let Some(object) = value.as_object_mut() {
            attach_scope_checks(object, &verification, cardinality)?;
            object.insert("redTeam".into(), red_team);
            object.insert("obligations".into(), obligations);
            object.insert("verification".into(), Value::Array(verification));
        }
        report_diagnostics(&mut value, access_warnings(&artifacts, &context.base));
    } else {
        return Ok((report, false));
    }
    let checked = serde_json::to_string(&value).map_err(|error| error.to_string())?;
    Ok((
        checked,
        value.get("admitted").and_then(Value::as_bool) == Some(true),
    ))
}

fn access_conflicts(
    artifacts: &[norn_ir::ArtifactEnvelope],
    base: &[norn_ir::ArtifactEnvelope],
) -> Vec<Value> {
    use norn_api::kernel_set::{project_scope_conflicts, project_unapplied_reads};
    let named = |code: &'static str, fix: &'static str| {
        move |message: String| {
            serde_json::json!({
                "severity": "error",
                "code": code,
                "artifactId": Value::Null,
                "message": message,
                "fix": fix,
            })
        }
    };
    let overlaps = project_scope_conflicts(artifacts, base)
        .into_iter()
        .map(named(
            "access.scope_conflict",
            "Change one of the two rules so that they do not overlap, then check again.",
        ));
    let (skipped, unchecked) = project_unapplied_reads(artifacts, base);
    let skipped = skipped.into_iter().map(named(
        "access.unapplied_read",
        "Move the read rule to the type the action takes, then check again.",
    ));
    let unchecked = unchecked
        .into_iter()
        .map(|error| {
            format!("the read rules were not compared with the actions, because the types do not load: {error}")
        })
        .map(named(
            "access.not_checked",
            "Correct the types, then check again. The next check can report more access errors.",
        ));
    overlaps.chain(skipped).chain(unchecked).collect()
}

fn access_warnings(
    artifacts: &[norn_ir::ArtifactEnvelope],
    base: &[norn_ir::ArtifactEnvelope],
) -> Vec<Value> {
    let warning = |code: &str, message: String, fix: &str| {
        serde_json::json!({
            "severity": "warning",
            "code": code,
            "artifactId": Value::Null,
            "message": message,
            "fix": fix,
        })
    };
    let subject = norn_api::kernel_set::project_subject_rules(artifacts, base);
    let unverified = (!subject.is_empty()).then(|| {
        warning(
            "access.needs_verified_callers",
            format!(
                "{} compare a record with the caller's own id, which only a verified sign-in gives. They permit nobody who uses norn dev or a shared token",
                subject.into_iter().collect::<Vec<_>>().join(", ")
            ),
            "Serve people through --oidc-issuer or --jwks-url. In scenarios, set verified on the actor.",
        )
    });
    let inherited: Vec<Value> =
        match norn_api::kernel_set::project_inherited_markings(artifacts, base) {
            Ok(found) => found
                .into_iter()
                .map(|message| {
                    warning(
                        "access.inherited_marking",
                        message,
                        "If that is right, state the marking on the type itself as well, in objectType and in its norn.v2 form. Otherwise give the role the right to reveal it.",
                    )
                })
                .collect(),
            Err(error) => vec![warning(
                "access.not_checked",
                format!("inherited markings were not checked: {error}"),
                "Correct the definitions, then check again.",
            )],
        };
    let linked: Vec<Value> = match norn_api::kernel_set::project_marked_links(artifacts, base) {
        Ok(found) => found
            .into_iter()
            .map(|message| {
                warning(
                    "access.marked_links",
                    message,
                    "Keep it if nobody needs new links of these records. Otherwise mark only the fields that need it.",
                )
            })
            .collect(),
        Err(error) => vec![warning(
            "access.not_checked",
            format!("links of marked types were not checked: {error}"),
            "Correct the definitions, then check again.",
        )],
    };
    let unverified = unverified.into_iter().chain(inherited).chain(linked);
    let found = match norn_api::kernel_set::project_access_report(artifacts, base) {
        Ok(found) => found,
        Err(error) => {
            return unverified
                .chain([warning(
                    "access.not_checked",
                    format!("grants, wide reads and linked reads were not checked: {error}"),
                    "Correct the access rules, then check again.",
                )])
                .collect();
        }
    };
    let found = found
        .into_iter()
        .map(|(finding, message)| match finding {
            AccessFinding::UnusableGrant => warning(
                "access.unusable_grant",
                message,
                "Give the role a read rule for these records, or remove the grant.",
            ),
            AccessFinding::ReadsEveryRecord => warning(
                "access.reads_every_record",
                message,
                "Keep it if the role should see everything, or give the role a read rule with a condition.",
            ),
            AccessFinding::UncheckedLink => warning(
                "access.unchecked_link",
                message,
                "Copy the value onto the record itself, or keep the rule if its result may be known.",
            ),
        });
    unverified.chain(found).collect()
}

fn run_advisory_analyses(
    (artifacts_json, artifacts): (&str, &[norn_ir::ArtifactEnvelope]),
    (context_json, context): (&str, &AdvisoryContext),
) -> Result<(Vec<Value>, Value, Value, Value), String> {
    let (verification, obligations, cardinality_res) = std::thread::scope(|scope| {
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
        let cardinality_task = scope.spawn(|| {
            norn_checker_wasm::analyze_cardinality_json(artifacts_json, context_json)
                .map_err(|e| e.to_string())
                .and_then(|json| serde_json::from_str::<Value>(&json).map_err(|e| e.to_string()))
        });
        let verification =
            norn_api::kernel_set::scope_reports(artifacts, &context.base, &context.registry, None);
        let obligations = obligations_task.join().unwrap_or(Value::Null);
        let cardinality = cardinality_task
            .join()
            .unwrap_or_else(|_| Err("cardinality worker panicked".to_owned()));
        (verification, obligations, cardinality)
    });
    let cardinality = cardinality_res?;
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
    Ok((verification, obligations, red_team, cardinality))
}

fn attach_scope_checks(
    object: &mut serde_json::Map<String, Value>,
    verification: &[Value],
    cardinality: Value,
) -> Result<(), String> {
    if let Value::Object(mut map) = cardinality
        && let Some(report) = map.remove("cardinality")
    {
        object.insert("cardinality".into(), report);
    }
    for scope in verification {
        for name in ["anchoring", "ontologyLint", "settingDates"] {
            if let Some(report) = scope.get("checks").and_then(|checks| checks.get(name)) {
                let total = object.entry(name).or_insert(Value::Null);
                if name == "anchoring"
                    && report.get("status").and_then(Value::as_str) == Some("unavailable")
                {
                    total.clone_from(report);
                } else if name != "anchoring"
                    || total.get("status").and_then(Value::as_str) != Some("unavailable")
                {
                    merge_scope_report(total, report)?;
                }
            }
        }
    }
    if let Some(report) = structural::merge(verification) {
        object.insert("structural".into(), report);
    }
    Ok(())
}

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

pub(crate) fn refuse_report(report: &mut Value, added: Vec<Value>) {
    if let Some(object) = report.as_object_mut() {
        object.insert("admitted".to_owned(), Value::Bool(false));
        object.insert("receipt".to_owned(), Value::Null);
        object.insert("receiptSha256".to_owned(), Value::Null);
    }
    report_diagnostics(report, added);
}

fn report_diagnostics(report: &mut Value, added: Vec<Value>) {
    if let Some(object) = report.as_object_mut()
        && !added.is_empty()
    {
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
        } else if diagnostics.is_null() {
            *diagnostics = Value::Array(added);
        }
    }
}

fn enforce_strict_anchoring(mut output: CommandOutput) -> CommandOutput {
    if output.stdout.is_empty() {
        if output.exit_code == 0 {
            output.exit_code = 1;
            "strict anchoring analysis failed closed: command output is empty"
                .clone_into(&mut output.stderr);
        }
        return output;
    }
    let Ok(mut report) = serde_json::from_str::<Value>(&output.stdout) else {
        if output.exit_code == 0 {
            output.exit_code = 1;
            "strict anchoring analysis failed closed: command report is invalid JSON"
                .clone_into(&mut output.stderr);
        }
        return output;
    };
    let anchoring = report.get("anchoring");
    let complete =
        anchoring.filter(|a| a.get("status").and_then(Value::as_str) == Some("complete"));
    let items = complete
        .and_then(|a| a.get("findings"))
        .and_then(Value::as_array);
    let added: Vec<Value> = match (anchoring, items) {
        (None, _) => {
            let reason = if report.get("admitted").and_then(Value::as_bool) == Some(false) {
                "the checker refused the artifact set before anchoring ran. Resolve the admission diagnostics and recheck the complete project"
            } else {
                "anchoring analysis report is missing"
            };
            vec![anchoring_unavailable(reason)]
        }
        (Some(anchoring), _)
            if anchoring.get("status").and_then(Value::as_str) == Some("unavailable") =>
        {
            let reason = anchoring
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("anchoring analysis unavailable");
            vec![anchoring_unavailable(reason)]
        }
        (_, Some(items)) => items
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
            .collect(),
        (Some(_), None) => vec![anchoring_unavailable(
            "anchoring analysis report is incomplete",
        )],
    };
    if !added.is_empty() {
        refuse_report(&mut report, added);
        if let Ok(encoded) = serde_json::to_string(&report) {
            output.stdout = encoded;
        }
        output.exit_code = 1;
    }
    output
}

fn warn_policy(mut output: CommandOutput, code: &str, message: &str, fix: &str) -> CommandOutput {
    let Ok(mut report) = serde_json::from_str::<Value>(&output.stdout) else {
        return output;
    };
    report_diagnostics(
        &mut report,
        vec![serde_json::json!({
            "severity": "warning",
            "code": code,
            "artifactId": Value::Null,
            "message": message,
            "fix": fix,
        })],
    );
    output.stdout = report.to_string();
    output
}

fn warn_anchoring_opt_out(output: CommandOutput) -> CommandOutput {
    warn_policy(
        output,
        "anchoring.policy.strict_opt_out",
        "norn.json sets strictAnchoring to false, so unanchored objects do not refuse the project and structural duplicates do so only with --forbid-structural-duplicates",
        "Remove strictAnchoring from norn.json, set foundation to true or name a base pack, and anchor every object.",
    )
}

fn warn_shared_renderer(output: CommandOutput) -> CommandOutput {
    warn_policy(
        output,
        "project.policy.shared_renderer",
        "norn.json sets renderer to true, so renderer source and host runtime modules do not refuse the project",
        "Remove renderer from norn.json unless this project is the shared renderer.",
    )
}

fn anchoring_unavailable(reason: &str) -> Value {
    serde_json::json!({
        "severity": "error",
        "code": "anchoring.analysis.unavailable",
        "artifactId": Value::Null,
        "message": format!("strict anchoring analysis failed closed: {reason}"),
    })
}

#[cfg(test)]
mod tests {
    use super::{check_with_red_team, enforce_strict_anchoring};
    use crate::authoring::CommandOutput;
    use crate::test_support::{flag, rx};
    use norn_authoring::{EnvelopeOptions, v2};
    use serde_json::json;
    use std::collections::BTreeSet;

    #[test]
    fn unavailable_ancestry_survives_scope_order_and_only_refuses_strict_checks()
    -> Result<(), String> {
        let complete = json!({"checks":{"anchoring":{"status":"complete","findings":[]}}});
        let missing = json!({"checks":{"anchoring":{"status":"unavailable","error":"missing sample.Entity"}}});
        for scopes in [[complete.clone(), missing.clone()], [missing, complete]] {
            let mut report = serde_json::Map::new();
            super::attach_scope_checks(&mut report, &scopes, serde_json::Value::Null)?;
            assert_eq!(report["anchoring"]["error"], "missing sample.Entity");
            let checked = enforce_strict_anchoring(CommandOutput::ok(
                json!({
                    "admitted":true, "anchoring":report["anchoring"]
                })
                .to_string(),
            ));
            assert_eq!(checked.exit_code, 1);
            assert!(checked.stdout.contains("missing sample.Entity"));
        }
        Ok(())
    }

    fn fixture_envelopes(path: &str, src: &str) -> Result<String, Box<dyn std::error::Error>> {
        let out = match v2::compile_source(path, src, &v2::Options::default())? {
            v2::Outcome::Ok(out) => out,
            v2::Outcome::Err { diagnostics } => {
                return Err(format!("{path} failed to compile: {diagnostics:?}").into());
            }
        };
        let opts = EnvelopeOptions {
            scope: [
                ("orgId".into(), "org_demo".into()),
                ("environmentId".into(), "dev".into()),
            ]
            .into(),
            source_path: path.into(),
            ..EnvelopeOptions::default()
        };
        Ok(serde_json::to_string(&v2::envelopes(&out, &opts)?)?)
    }

    #[test]
    fn decision_basis_requires_pins_and_limits_recording_effects()
    -> Result<(), Box<dyn std::error::Error>> {
        let direct = include_str!("../tests/fixtures/decision_basis.ts.txt");
        let routine = direct
            .replace("branchMandate", "recordObservation")
            .replace(", mandate: Mandate", "");
        let company = direct
            .lines()
            .find(|line| line.starts_with("export const finish ="))
            .ok_or("missing decision action")?
            .replace("finish", "finish_company")
            .replace("branchMandate", "companyMandate");
        let shared = direct.replace(
            "branch_id: T.text({ maxBytes: 64 }), principal_id:",
            "branch_id: T.option(T.text({ maxBytes: 48 })), principal_id:",
        );
        assert_ne!(shared, direct);
        for (src, want) in [
            (direct.to_owned(), true),
            (format!("{shared}\n{company}"), true),
            (
                shared.replace(
                    "T.option(T.text({ maxBytes: 48 }))",
                    "T.option(T.int({ lo: 0, hi: 100 }))",
                ),
                false,
            ),
            (
                shared.replace(
                    "properties: { company_id: T.text({ maxBytes: 64 })",
                    "properties: { company_id: T.option(T.text({ maxBytes: 64 }))",
                ),
                false,
            ),
            (routine.clone(), true),
            (direct.replace(", mandate: Mandate", ""), false),
            (
                direct.replace(r#"decisionBasis: "branchMandate", "#, ""),
                false,
            ),
            (routine.replace("recorded", "approved"), false),
            (
                routine
                    .replace(
                        r#"id: "finish","#,
                        r#"id: "finish", input: { code: Entry.properties.company_id },"#,
                    )
                    .replace(
                        r#"ctx.entry.status !== "pending""#,
                        r#"ctx.entry.status !== "pending" || ctx.input.code === "yes""#,
                    ),
                false,
            ),
            (
                routine.replace(
                    r#"status: "recorded""#,
                    r#"status: "recorded", company_id: "other""#,
                ),
                false,
            ),
        ] {
            let envs = fixture_envelopes("basis.ts", &src)?;
            let (report, ok) = check_with_red_team(&envs, "{}")?;
            assert_eq!(ok, want, "{report}");
            if want {
                let stripped =
                    envs.replace(norn_ir::v2::decision::DECISION_CAPABILITY, "__norn_unused");
                assert_ne!(envs, stripped);
                let (report, admitted) = check_with_red_team(&stripped, "{}")?;
                assert!(!admitted && report.contains("decisionBasis"), "{report}");
            }
            if !ok {
                assert!(
                    report.contains("decisionBasis")
                        || report.contains("self_ratifiable_transition"),
                    "{report}"
                );
            }
        }
        Ok(())
    }

    fn foundation_check(artifacts: &str) -> Result<(String, bool), String> {
        let base: Vec<norn_ir::ArtifactEnvelope> =
            serde_json::from_str(crate::authoring::base_packs::foundation_artifacts_json())
                .map_err(|error| error.to_string())?;
        let context = serde_json::json!({"base": base}).to_string();
        let artifacts =
            crate::authoring::base_packs::strip_shadowed_v2_interface_stubs(artifacts, &context)?;
        check_with_red_team(&artifacts, &context)
    }

    #[test]
    fn access_warnings_are_reported_and_admitted() -> Result<(), String> {
        let source = format!(
            "{}{}",
            include_str!("../tests/fixtures/v2/scoped.ts"),
            r#"
export const Slip = Norn.object(floor, { name: "Slip", implements: ["core.Process"], properties: { settled: T.bool() }, links: { expense: T.link(Expense, "one") } })
export const settle = Norn.action(floor, { id: "settle", pins: { slip: Slip }, decide: ctx => ({ write: { slip: { settled: ctx.slip.expense.approved } } }) })
"#
        );
        let artifacts =
            fixture_envelopes("scoped.ts", &source).map_err(|error| error.to_string())?;
        let (report, admitted) = foundation_check(&artifacts)?;
        assert!(admitted, "{report}");
        let report: serde_json::Value =
            serde_json::from_str(&report).map_err(|error| error.to_string())?;
        let messages = |code: &str| -> Vec<&str> {
            report
                .pointer("/diagnostics/diagnostics")
                .and_then(serde_json::Value::as_array)
                .into_iter()
                .flatten()
                .filter(|diagnostic| diagnostic["code"] == code)
                .filter_map(|diagnostic| diagnostic["message"].as_str())
                .collect()
        };
        let unusable = messages("access.unusable_grant");
        assert!(
            matches!(unusable[..], [only] if only.contains("role \"approver\"") && only.contains("floor.approve")),
            "{unusable:?}"
        );
        let verified = messages("access.needs_verified_callers");
        assert!(
            matches!(verified[..], [only] if only.contains("of floor.desk")),
            "{verified:?}"
        );
        let linked = messages("access.unchecked_link");
        assert!(
            matches!(linked[..], [only] if only.contains("floor.settle") && only.contains("into floor.Expense")),
            "{linked:?}"
        );
        let wide: BTreeSet<String> = messages("access.reads_every_record")
            .into_iter()
            .filter_map(|message| message.split_once(':'))
            .map(|(claim, _)| claim.to_owned())
            .collect();
        let expected: BTreeSet<String> = ["auditor", "owner"]
            .into_iter()
            .flat_map(|role| {
                [
                    format!("{role} can see every branch and company of floor.Expense"),
                    format!("{role} can see every holder of floor.Mandate"),
                ]
            })
            .collect();
        assert_eq!(wide, expected);
        Ok(())
    }

    #[test]
    fn a_read_rule_that_a_parent_binding_skips_is_refused() -> Result<(), String> {
        let source = format!(
            "{}{}",
            include_str!("../tests/fixtures/v2/scoped.ts"),
            "\nexport const Revision = Norn.object(floor, { name: \"Revision\", extends: Expense, properties: { reason: name } })\n"
        );
        let artifacts =
            fixture_envelopes("scoped.ts", &source).map_err(|error| error.to_string())?;
        for (object, refused) in [("Expense", false), ("Revision", true)] {
            let mut set: Vec<serde_json::Value> =
                serde_json::from_str(&artifacts).map_err(|error| error.to_string())?;
            set.push(serde_json::json!({
                "irVersion": "0.1", "artifactId": "floor.review.policy", "kind": "policy",
                "namespace": "floor", "name": "review", "version": "1.0.0", "lifecycle": "active",
                "scope": {"orgId": "org_demo", "environmentId": "dev"}, "provenance": {"source": "system"},
                "dependencies": [{"artifactId": format!("floor.{object}.entity"), "kind": "entity", "version": "1.0.0", "required": true}],
                "payload": {"accessVersion": "0.1", "policyId": "floor.review", "rules": [{
                    "ruleId": "own", "actions": ["norn.read"], "resourceType": format!("floor.{object}"),
                    "scope": {"dimensions": ["org", "environment"]},
                    "allOf": [
                        {"role": {"anyOf": ["inspector"]}},
                        {"resource": {"name": "company", "op": "eq", "value": {"principalAttribute": "company"}}}
                    ]
                }]}
            }));
            let (report, admitted) =
                foundation_check(&serde_json::Value::from(set.clone()).to_string())?;
            assert_eq!(admitted, !refused, "{report}");
            assert_eq!(
                report.contains("access.unapplied_read"),
                refused,
                "{report}"
            );
            assert!(!report.contains("access.not_checked"), "{report}");
            let mut twice = set
                .iter()
                .find(|item| item["artifactId"] == format!("floor.{object}.entity"))
                .ok_or("no entity")?
                .clone();
            twice["artifactId"] = serde_json::json!("floor.Twice.entity");
            twice["name"] = serde_json::json!("Twice");
            set.push(twice);
            let (report, admitted) = foundation_check(&serde_json::Value::from(set).to_string())?;
            assert!(!admitted, "{report}");
            assert!(report.contains("access.not_checked"), "{report}");
        }
        Ok(())
    }

    fn count_fixture_admission(src: &str) -> Result<(String, bool), String> {
        let artifacts = match fixture_envelopes("count_recording.ts", src) {
            Ok(artifacts) => artifacts,
            Err(error) => return Ok((error.to_string(), false)),
        };
        let (report, admitted) = foundation_check(&artifacts)?;
        if !admitted {
            let details: serde_json::Value =
                serde_json::from_str(&report).map_err(|e| e.to_string())?;
            return Ok((details["diagnostics"].to_string(), false));
        }
        let output = enforce_strict_anchoring(CommandOutput::ok(report));
        Ok((output.stdout, output.exit_code == 0))
    }

    #[test]
    fn count_recording_requires_typed_authority_and_immutable_observation()
    -> Result<(), Box<dyn std::error::Error>> {
        let source = include_str!("../tests/fixtures/v2/count_recording.ts");
        let (report, admitted) = count_fixture_admission(source)?;
        assert!(admitted, "{report}");

        let inherited_key = source
            .replace("export const Site =", "export const Location =")
            .replace("name: \"Site\",", "name: \"Location\",")
            .replace("    expected: marking(\"survey.private\", amount),",
                "  },\n})\nexport const Site = Norn.object(survey, {\n  name: \"Site\",\n  extends: Location,\n  properties: {\n    expected: marking(\"survey.private\", amount),");
        let (report, admitted) = count_fixture_admission(&inherited_key)?;
        assert!(admitted, "{report}");

        let core_observation = source
            .replace("implements: [\"data.Observation\"]", "implements: [\"core.Observation\"]")
            .replace("export const Reading =", "const when = T.record({ instant: T.instant() })\nexport const Reading =")
            .replace(
                "    occurred_at: T.named(\"core.time.instant\", T.instant()),\n    observed_at: T.named(\"core.time.instant\", T.instant()),",
                "    phenomenon_time: T.option(when),\n    result_time: T.option(T.int({ lo: 0, hi: 253402300799999 })),\n    knowledge_frontier: T.option(T.int({ lo: 0, hi: 9007199254740991 })),\n    counted_on: T.date(),",
            )
            .replace("occurred_at: ctx.now, observed_at: ctx.now,", "phenomenon_time: E.record(when, { instant: ctx.now }), counted_on: ctx.today,")
            .replace("    observable_property: text96,\n    payload_digest: T.text({ maxBytes: 64 }),\n", "")
            .replace(", payload_digest: Reading.properties.payload_digest", "")
            .replace(" || E.len(ctx.input.payload_digest) !== 64", "")
            .replace(" observable_property: \"item.count\", payload_digest: ctx.input.payload_digest,", "");
        assert!(!core_observation.contains("payload_digest"));
        let (report, admitted) = count_fixture_admission(&core_observation)?;
        assert!(admitted, "{report}");

        let mut no_basis = source.to_owned();
        for _ in 0..2 {
            let (before, tail) = no_basis
                .split_once("  decisionBasis: {")
                .ok_or("count binding")?;
            let (_, after) = tail.split_once("\n  },\n").ok_or("end of count binding")?;
            no_basis = format!("{before}{after}");
        }
        assert_ne!(no_basis, source);
        for (unsafe_source, label) in [
            (no_basis, "combined refusal guard without a count declaration"),
            (
                source.replace("issued_by: ctx.actor.id", "issued_by: ctx.input.principal"),
                "caller-provided issuer",
            ),
            (
                source.replace("issuerField: \"issued_by\"", "issuerField: \"principal\""),
                "principal serving as issuer",
            ),
            (
                source.replace("auth: { status: \"revoked\" }", "auth: { status: \"revoked\", principal: ctx.actor.id }"),
                "rebind a grant principal",
            ),
            (
                source.replace("auth: { status: \"revoked\" }", "auth: { status: \"revoked\", site: \"new-site\" }"),
                "rebind a grant scope",
            ),
            (
                source.replace("export const desk = Norn.access(survey, {", "export const renew = Norn.action(survey, { id: \"renew\", pins: { auth: Authorization }, decide: ctx => ({ write: { auth: { status: \"active\" } } }) })\nexport const desk = Norn.access(survey, {")
                    .replace("registrar: [registerSite,", "registrar: [renew, registerSite,"),
                "reactivate a revoked grant",
            ),
            (
                source.replace("export const Reading =", "export const ExtraGrant = Norn.object(survey, { name: \"ExtraGrant\", extends: Authorization, properties: { note: text96 } })\nexport const Reading ="),
                "alternate grant subtype",
            ),
            (
                source.replace("name: \"Reading\",", "name: \"Reading\", markings: [\"survey.private\"],"),
                "whole evidence row with a classified link",
            ),
            (
                source.replace("    observed: amount,", "    observed: marking(\"survey.private\", amount),"),
                "marked measurement",
            ),
            (
                source.replace("E.abs(difference) <=", "ctx.input.observed <="),
                "release based on the input instead of the recorded difference",
            ),
            (
                source.replace("export const desk = Norn.access(survey, {", "export const changeCode = Norn.action(survey, { id: \"change_code\", pins: { site: Site }, input: { code: Site.properties.code }, decide: ctx => ({ write: { site: { code: ctx.input.code } } }) })\nexport const desk = Norn.access(survey, {")
                    .replace("registrar: [registerSite,", "registrar: [changeCode, registerSite,"),
                "mutable source identity",
            ),
            (
                source.replace("observed: ctx.input.observed,", "observed: E.dec(\"100.00\"),"),
                "constant measurement",
            ),
            (
                source
                    .replace("    observed: amount,", "    observed: amount, accepted: T.bool(),")
                    .replace("observed: ctx.input.observed,", "observed: ctx.input.observed, accepted: true,"),
                "approval signal hidden in the observation",
            ),
            (
                source.replacen(
                    "scopeField: \"site\",", "scopeField: \"company\",", 1,
                ),
                "counting on a different scope",
            ),
            (
                source.replace(
                    "    write: { visit: { status: \"counting\", counted_by: ctx.actor.id } },",
                    "    write: { visit: { status: \"counting\", counted_by: ctx.input.counted_by } },",
                ).replace(
                    "  pins: { visit: Visit, auth: Authorization },\n  decisionBasis:",
                    "  pins: { visit: Visit, auth: Authorization },\n  input: { counted_by: Visit.properties.counted_by },\n  decisionBasis:",
                ),
                "caller-forged actor stamp",
            ),
            (
                source.replace(
                    "  links: { visit: T.link(Visit, \"one\") },\n",
                    "",
                ),
                "missing observation-to-subject link",
            ),
            (
                source
                    .replace(
                        "    expected: marking(\"survey.private\", amount),",
                        "    expected: marking(\"survey.private\", amount),\n    balance: T.decimal({ scale: 2, lo: \"0.00\", hi: \"10000.00\" }),",
                    )
                    .replace(
                        "      reading: { visit: ctx.visit,",
                        "      site: { balance: ctx.site.balance - ctx.input.observed },\n      reading: { visit: ctx.visit,",
                    ),
                "additional balance adjustment",
            ),
            (
                source.replace(
                    "visit: { status: \"closed\" },",
                    "visit: { status: \"closed\", counted_by: ctx.actor.id },",
                ),
                "additional subject write",
            ),
            (
                source.replace(
                    "key: { code: \"site\" }",
                    "key: { label: \"site\" }",
                ),
                "source key does not identify the catalog item",
            ),
            (
                source.replace(
                    "export const desk = Norn.access(survey, {",
                    "export const reviseReading = Norn.action(survey, { id: \"revise_reading\", pins: { reading: Reading }, input: { observed: Reading.properties.observed }, decide: ctx => ({ write: { reading: { observed: ctx.input.observed } } }) })\n\nexport const desk = Norn.access(survey, {",
                ),
                "post-create observation mutation",
            ),
        ] {
            assert_ne!(unsafe_source, source, "unchanged negative control {label}");
            let (report, admitted) = count_fixture_admission(&unsafe_source)?;
            assert!(!admitted, "{label} was admitted: {report}");
        }
        Ok(())
    }

    #[test]
    fn a_declared_authority_needs_a_check_that_the_action_cannot_change()
    -> Result<(), Box<dyn std::error::Error>> {
        let source = crate::test_support::authorized_visit()?;
        let (report, admitted) = count_fixture_admission(&source)?;
        assert!(admitted, "{report}");
        for (from, to, reason) in [
            (
                "authority: \"auth\"",
                "authority: \"site\"",
                "no refusal checks authority",
            ),
            (
                "authority: \"auth\"",
                "authority: \"visit\"",
                "is not a valid name here",
            ),
            (
                "  id: \"suspend_authority\",\n",
                "  id: \"suspend_authority\",\n  authority: \"auth\",\n",
                "which the action can change",
            ),
        ] {
            let changed = source.replacen(from, to, 1);
            assert_ne!(changed, source);
            let (report, admitted) = count_fixture_admission(&changed)?;
            assert!(!admitted && report.contains(reason), "{reason}: {report}");
        }
        Ok(())
    }

    #[test]
    fn reopening_requires_a_fresh_revision_and_independent_approval()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut parts =
            include_str!("../tests/fixtures/sod_typed_cases.ts.txt").split("===CASE===");
        let template = parts.next().ok_or("template")?;
        let policy = parts
            .next()
            .and_then(|s| s.split_once("||"))
            .ok_or("policy")?
            .1;
        let base = template.replace("__SOD__", policy.trim())
            .replace("properties: { created_by:", "properties: { revision: T.int({ lo: 0, hi: 1000000 }), created_by:")
            .replace("created_by: ctx.actor.id", "revision: 0, created_by: ctx.actor.id")
            .replace("immutableTerms:", r#"cycleField: "revision", immutableTerms:"#)
            .replace("export const desk", r#"export const reopen = Norn.action(d, { id: "reopen", pins: { r: Req }, refusal: [badState], decide: (ctx) => ({ refuse: [Norn.refuseIf(ctx.r.status !== "approved", badState)], write: { r: { status: "pending", revision: ctx.r.revision + 1 } } }) })
export const desk"#);
        let editing = base
            .replace(
                r#""pending", "approved""#,
                r#""pending", "editing", "approved""#,
            )
            .replace(
                r#"status: "pending", revision:"#,
                r#"status: "editing", revision:"#,
            )
            .replacen(
                r#"ctx.r.status !== "pending""#,
                r#"ctx.r.status !== "pending" && ctx.r.status !== "editing""#,
                1,
            );
        for (src, allowed) in [
            (base.clone(), true),
            (editing.clone(), true),
            (
                editing.replace("ctx.r.revision + 1", "ctx.r.revision"),
                false,
            ),
            (base.replace("ctx.r.revision + 1", "ctx.r.revision"), false),
            (base.replace(r#"cycleField: "revision", "#, ""), false),
            (
                base.replace(
                    r#"status: "pending", revision:"#,
                    r#"status: "pending", amount: 12, revision:"#,
                ),
                false,
            ),
        ] {
            let envs = fixture_envelopes("revision.ts", &src)?;
            let (report, admitted) = check_with_red_team(&envs, "{}")?;
            assert_eq!(admitted, allowed, "{report}");
            if !allowed {
                assert!(report.contains("self_ratifiable_transition"), "{report}");
            }
        }
        Ok(())
    }

    #[test]
    fn each_action_has_one_unambiguous_transition_per_object_type()
    -> Result<(), Box<dyn std::error::Error>> {
        let source = r#"import { Norn, T } from "@norn/authoring/v2"

export const d = Norn.domain({ namespace:"sample",version:"1.0.0",scope:["org","environment"],access:"sample.desk" })
export const Entry = Norn.object(d,{name:"Entry",implements:["core.Process"],properties:{code:T.text({maxBytes:48})},lifecycle:{states:["open","posted","reversed"],initial:"open"}})
export const post = Norn.action(d,{id:"post",pins:{first:Entry,second:Entry},decide:(ctx)=>({write:{first:{status:"posted"},second:{status:"posted"}}})})
export const desk=Norn.access(d,{id:"desk",roles:["staff"]})
"#;
        let change = |expr: &str| {
            source.replace(
                r#"second:{status:"posted"}"#,
                &format!("second:{{status:{expr}}}"),
            )
        };
        for expression in [
            r#""reversed""#,
            r#"ctx.second.code === "a" ? "posted" : "reversed""#,
            "ctx.first.status",
            r#"ctx.second.status === "open" ? "posted" : ctx.second.status"#,
        ] {
            let v2::Outcome::Err { diagnostics } =
                v2::compile_source("post.ts", &change(expression), &v2::Options::default())?
            else {
                return Err(format!("accepted unsupported status write {expression}").into());
            };
            assert!(
                diagnostics
                    .iter()
                    .any(|d| d.code == "NORN-V2-LIFECYCLE" && d.message.contains("second")),
                "{diagnostics:?}"
            );
        }
        for expression in [
            r#""posted""#,
            r#"ctx.second.code === "a" ? "posted" : "posted""#,
            r#"ctx.second.code === "a" ? "posted" : ctx.second.status"#,
        ] {
            let envs = fixture_envelopes("post.ts", &change(expression))?;
            let artifacts: serde_json::Value = serde_json::from_str(&envs)?;
            let transitions = artifacts
                .as_array()
                .ok_or("artifacts")?
                .iter()
                .find(|a| a["artifactId"] == "sample.Entry.entity")
                .and_then(|a| a.pointer("/payload/objectType/lifecycles/0/transitions"))
                .ok_or("missing entry lifecycle")?;
            assert_eq!(
                transitions,
                &json!([{"id":"post","from":["open","reversed"],"to":"posted"}])
            );
        }
        let conditional = source.replace(
            r#"first:{status:"posted"},second:{status:"posted"}"#,
            r#"first:{status:ctx.first.status === "open" ? "posted" : ctx.first.status},second:{status:ctx.second.status !== "open" ? ctx.second.status : "posted"}"#,
        );
        let artifacts: serde_json::Value =
            serde_json::from_str(&fixture_envelopes("post.ts", &conditional)?)?;
        let transitions = artifacts
            .as_array()
            .ok_or("artifacts")?
            .iter()
            .find(|a| a["artifactId"] == "sample.Entry.entity")
            .and_then(|a| a.pointer("/payload/objectType/lifecycles/0/transitions"))
            .ok_or("missing conditional lifecycle")?;
        assert_eq!(
            transitions,
            &json!([{"id":"post","from":["open"],"to":"posted"}])
        );
        Ok(())
    }

    #[test]
    fn disjunctive_refusals_preserve_the_same_lifecycle_and_duty_findings()
    -> Result<(), Box<dyn std::error::Error>> {
        let combined = r#"import { Norn, T } from "@norn/authoring/v2"
export const d = Norn.domain({ namespace:"sample",version:"1.0.0",scope:["org","environment"],access:"sample.desk" })
export const Job = Norn.object(d, {name:"Job",implements:["core.Process"],properties:{created_by:T.text({maxBytes:64}),label:T.text({maxBytes:64})},lifecycle:{states:["open","working","closed"],initial:"open"}})
export const bad = Norn.refusal(d, {code:"bad_state",status:"precondition"})
export const create=Norn.action(d,{id:"create",produces:{job:Job},decide:(ctx)=>({write:{job:{created_by:ctx.actor.id,label:"test",status:"open"}}})})
export const begin=Norn.action(d,{id:"begin",pins:{job:Job},refusal:[bad],decide:(ctx)=>({refuse:[Norn.refuseIf(ctx.job.status !== "open" || ctx.job.label === "", bad)],write:{job:{status:"working"}}})})
export const finish=Norn.action(d,{id:"finish",pins:{job:Job},refusal:[bad],decide:(ctx)=>({refuse:[Norn.refuseIf(ctx.job.label === "" || ctx.job.status !== "working", bad)],write:{job:{status:"closed"}}})})
export const desk=Norn.access(d,{id:"desk",roles:["staff"]})
"#;
        let process: serde_json::Value = serde_json::from_str(include_str!(
            "../../../registry/packs/rea/artifacts/core.Process.interface.json"
        ))?;
        let context = json!({"base":[process]}).to_string();
        for (separator, terminal) in [
            (" || ", true),
            (", bad), Norn.refuseIf(", true),
            (" && ", false),
        ] {
            let envs = fixture_envelopes("job.ts", &combined.replace(" || ", separator))?;
            let parsed: serde_json::Value = serde_json::from_str(&envs)?;
            let life = parsed
                .as_array()
                .ok_or("artifacts")?
                .iter()
                .find(|a| a["artifactId"] == "sample.Job.entity")
                .and_then(|a| a.pointer("/payload/objectType/lifecycles/0"))
                .ok_or("missing job lifecycle")?;
            if !terminal {
                assert!(life.get("terminal").is_none(), "{life}");
                continue;
            }
            assert_eq!(life["terminal"], json!(["closed"]));
            assert_eq!(life["transitions"][0]["from"], json!(["open"]));
            assert_eq!(life["transitions"][1]["from"], json!(["working"]));
            let (report, admitted) = check_with_red_team(&envs, &context)?;
            assert!(!admitted, "{report}");
            let refusal = enforce_strict_anchoring(CommandOutput::refused(report));
            assert_eq!(
                refusal
                    .stdout
                    .matches("red_team.admission.self_ratifiable_transition")
                    .count(),
                2
            );
            assert!(refusal.stdout.contains("before anchoring ran"));
        }
        Ok(())
    }

    #[test]
    fn strict_anchoring_requires_a_complete_analysis_and_accepts_empty_findings() {
        let complete = CommandOutput::ok(
            json!({"admitted":true,"anchoring":{"status":"complete","findings":[]}}).to_string(),
        );
        let checked = enforce_strict_anchoring(complete);
        let report: serde_json::Value = serde_json::from_str(&checked.stdout).unwrap();
        assert_eq!(checked.exit_code, 0);
        assert_eq!(report["admitted"], true);

        let missing = CommandOutput::ok(json!({"admitted":true}).to_string());
        let checked = enforce_strict_anchoring(missing);
        let report: serde_json::Value = serde_json::from_str(&checked.stdout).unwrap();
        assert_eq!(checked.exit_code, 1);
        assert_eq!(report["admitted"], false);
        assert_eq!(
            report["diagnostics"][0]["code"],
            "anchoring.analysis.unavailable"
        );
    }

    #[test]
    fn check_with_red_team_omits_refused_sets_and_enforces_read_policy_over_base_pool()
    -> Result<(), Box<dyn std::error::Error>> {
        crate::test_support::assert_hegel(8, |tc| {
            let unk = rx(&tc, "unknown[a-z]{4,10}");
            let (raw, ok0) = check_with_red_team(&format!(r#"[{{"{unk}":true}}]"#), "{}")?;
            let gone = !raw.contains("redTeam") && !raw.contains("obligations");
            assert!(!ok0 && raw.contains(r#""admitted":false"#) && gone, "{raw}");
            let (prop, ty) = (rx(&tc, "owner_[a-z]{3,8}"), rx(&tc, "[A-Z][a-z]{3,8}"));
            let wp = flag(&tc);
            let full = format!("acme.{ty}");
            let ent = json!({"irVersion":"0.1","artifactId":format!("{full}.entity"),"kind":"entity","namespace":"acme","name":ty,"version":"1.0.0","lifecycle":"draft","scope":{"orgId":"org_demo","environmentId":"dev"},"dependencies":[],"provenance":{"source":"authoring_sdk"},"payload":{"entityVersion":"2.0","objectType":{"name":full,"properties":[{"id":"id","type":{"kind":"text"}},{"id":prop,"type":{"kind":"text"},"protected":true}],"identity":[{"name":"primary","properties":["id"]}]}}});
            let br = json!({"irVersion":"0.1","artifactId":"acme.secret.read.policy","kind":"policy","namespace":"acme","name":"Read","version":"1.0.0","lifecycle":"draft","scope":{"orgId":"org_demo","environmentId":"dev"},"dependencies":[],"provenance":{"source":"authoring_sdk"},"payload":{"accessVersion":"0.1","policyId":"acme.secret.read","rules":[{"ruleId":"read_secret","actions":["norn.read"],"resourceType":full,"scope":{"dimensions":["org","environment"]},"allOf":[{"role":{"anyOf":["member"]}}]}]}});
            let ctx = wp.then(|| format!(r#"{{"base":[{br}]}}"#));
            let (out, ok) =
                check_with_red_team(&format!("[{ent}]"), ctx.as_deref().unwrap_or("{}"))?;
            let msg = wp.then_some(r#""missingReadPolicies":[]"#);
            assert!(ok == wp && out.contains(msg.unwrap_or("missing_read_policy")));
            let mut own = br.clone();
            own["artifactId"] = json!("acme.own.read.policy");
            own["payload"]["policyId"] = json!("acme.own.read");
            own["payload"]["rules"][0]["allOf"] = json!([{"role":{"anyOf":["member"]}},{"resource":{"name":"id","op":"eq","value":{"principalAttribute":"company"}}}]);
            let (set, base) = if wp {
                (json!([ent, own]), json!({"base":[br]}))
            } else {
                (json!([ent, own, br]), json!({}))
            };
            let (out, ok) = check_with_red_team(&set.to_string(), &base.to_string())?;
            assert!(!ok && out.contains("access.scope_conflict"), "{out}");
            Ok(())
        });
        let mut it = include_str!("../tests/fixtures/sod_typed_cases.ts.txt").split("===CASE===");
        let tmpl = it.next().ok_or("tmpl")?;
        for i in [1usize, 2, 3] {
            let mut seg = it.next().ok_or("case")?.trim().splitn(3, '|');
            let (want, msg) = (seg.next() == Some("1"), seg.next().ok_or("m")?);
            let src = tmpl.replace("__SOD__", seg.next().ok_or("s")?);
            let envs = fixture_envelopes("sod.ts", &src)?;
            let (rep, ok) = check_with_red_team(&envs, "{}")?;
            assert!(ok == want && rep.contains(msg), "{i}: {rep}");
            assert!(!want || envs.contains(r#""requesterField":"created_by""#));
        }
        Ok(())
    }
}
