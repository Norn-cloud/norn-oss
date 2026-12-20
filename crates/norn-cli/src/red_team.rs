pub(crate) mod structural;

use std::collections::BTreeSet;

use serde_json::Value;

use crate::authoring::{CommandOutput, ExplicitScope};
use crate::cache;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, serde::Serialize)]
enum CheckRule {
    StrictAnchoring,
    StructuralDuplicates,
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
                        CheckRule::StructuralDuplicates => structural::enforce(output),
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
struct AdvisoryContext {
    #[serde(default)]
    base: Vec<norn_ir::ArtifactEnvelope>,
    #[serde(default)]
    registry: BTreeSet<norn_ir::PropertyTypeName>,
}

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
    let (verification, obligations, red_team, cardinality) =
        run_advisory_analyses(artifacts_json, context_json)?;
    if let Some(object) = value.as_object_mut() {
        attach_scope_checks(object, &verification, cardinality)?;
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
) -> Result<(Vec<Value>, Value, Value, Value), String> {
    let artifacts: Vec<norn_ir::ArtifactEnvelope> =
        serde_json::from_str(artifacts_json).map_err(|e| e.to_string())?;
    let context: AdvisoryContext = serde_json::from_str(context_json).map_err(|e| e.to_string())?;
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
            norn_api::kernel_set::scope_reports(&artifacts, &context.base, &context.registry);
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
        for name in ["anchoring", "ontologyLint"] {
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
        let v2::Outcome::Ok(out) = v2::compile_source(path, src, &v2::Options::default())? else {
            return Err(format!("{path} failed to compile").into());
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

    fn count_fixture_context() -> String {
        format!(
            r#"{{"base":{}}}"#,
            crate::authoring::base_packs::foundation_artifacts_json()
        )
    }

    fn count_fixture_admission(src: &str) -> Result<(String, bool), String> {
        let artifacts = match fixture_envelopes("count_recording.ts", src) {
            Ok(artifacts) => artifacts,
            Err(error) => return Ok((error.to_string(), false)),
        };
        let context = count_fixture_context();
        let artifacts =
            crate::authoring::base_packs::strip_shadowed_v2_interface_stubs(&artifacts, &context)?;
        let (report, admitted) = check_with_red_team(&artifacts, &context)?;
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

    fn assert_count_eligibility_ir(source: &str) -> Result<(), Box<dyn std::error::Error>> {
        let artifacts: serde_json::Value =
            serde_json::from_str(&fixture_envelopes("count_eligibility.ts", source)?)?;
        let list = artifacts.as_array().ok_or("artifacts")?;
        let client = v2::render_client(list, "count_eligibility.ts")?;
        assert_eq!(
            client
                .matches(r#"readonly mandate: ObjectId<"authority.Authorization">"#)
                .count(),
            2
        );
        assert_eq!(
            client
                .matches(r#""mandate":"authority.Authorization""#)
                .count(),
            2
        );
        for id in ["survey.begin_count.action", "survey.record_count.action"] {
            let action = list.iter().find(|a| a["artifactId"] == id).ok_or(id)?;
            for ptr in [
                "/payload/extensions/norn.v2~11.0.0/action/contract/bindings",
                "/payload/extensions/norn.v2~11.0.0/action/slice",
            ] {
                let rows = action
                    .pointer(ptr)
                    .and_then(serde_json::Value::as_array)
                    .ok_or(ptr)?;
                assert!(
                    rows.iter().all(|row| {
                        row["name"] != "mandate" && row["objectType"] != "authority.Authorization"
                    }),
                    "{id} {ptr}: {rows:?}"
                );
            }
            let ids = action
                .pointer("/payload/inputSchema/properties/ids/properties")
                .and_then(serde_json::Value::as_object)
                .ok_or("action input ids")?;
            assert_eq!(ids.get("mandate"), Some(&json!({"type":"string"})), "{id}");
            assert!(
                action
                    .pointer("/payload/inputSchema/properties/ids/required")
                    .and_then(serde_json::Value::as_array)
                    .is_some_and(|required| required.iter().any(|name| name == "mandate")),
                "{id}"
            );
            assert_eq!(
                action
                    .pointer("/payload/extensions/norn.v2~11.0.0/action/countBinding/eligibility"),
                Some(&json!("authority.Authorization")),
                "{id}"
            );
        }
        let mut readers = Vec::new();
        for policy in list.iter().filter(|a| a["kind"] == "policy") {
            let rules = policy
                .pointer("/payload/rules")
                .and_then(serde_json::Value::as_array)
                .ok_or("policy rules")?;
            for rule in rules
                .iter()
                .filter(|rule| rule["resourceType"] == "authority.Authorization")
            {
                assert_eq!(
                    policy["artifactId"], "authority.governance.policy",
                    "{rule}"
                );
                let actions = rule["actions"].as_array().ok_or("policy actions")?;
                if actions.iter().any(|a| a == norn_ir::access::READ_ACTION) {
                    readers.push(&rule["allOf"]);
                }
            }
        }
        assert_eq!(
            readers,
            [&json!([{"role":{"anyOf":["owner","registrar"]}}])]
        );
        Ok(())
    }

    fn assert_count_eligibility_compile_rejections(
        source: &str,
    ) -> Result<(), Box<dyn std::error::Error>> {
        for (mutated, code, expected, label) in [
            (
                source.replace(r#"roleField: "role""#, r#"roleField: "Role""#),
                "NORN-V2-LITERAL",
                "invalid count binding name Role",
                "field names must still be identifiers",
            ),
            (
                source.replace(
                    r#"beginAction: "survey.begin_count","#,
                    r#"beginAction: "survey.open_visit","#,
                ),
                "NORN-V2-COUNT",
                "countEligibility",
                "wrong beginAction",
            ),
            (
                source.replace(
                    r#"subjectType: "survey.Visit","#,
                    r#"subjectType: "survey.Drawer","#,
                ),
                "NORN-V2-COUNT",
                "countEligibility",
                "unauthorized subject type",
            ),
            (
                source.replacen(
                    "    eligibility: Authorization,\n",
                    "    eligibility: Drawer,\n",
                    1,
                ),
                "NORN-V2-COUNT",
                "countEligibility",
                "unauthorized eligibility target",
            ),
            (
                source.replace(
                    "  pins: { visit: Visit },\n  decisionBasis: {",
                    "  pins: { visit: Visit, auth: Authorization },\n  decisionBasis: {",
                ),
                "NORN-V2-COUNT",
                "countEligibility",
                "authority row bound on eligibility action",
            ),
            (
                source.replacen(
                    "    eligibility: Authorization,\n",
                    "    eligibility: Authorization,\n    actorField: \"counted_by\",\n",
                    1,
                ),
                "NORN-V2-LITERAL",
                "actorField",
                "mixed explicit and eligibility fields",
            ),
            (
                source.replace(
                    r#"Norn.refuseIf(ctx.visit.status !== "open", invalid),"#,
                    r#"Norn.refuseIf(ctx.visit.status !== "open" || ctx.mandate.governance_note === "blocked", invalid),"#,
                ),
                "NORN-V2-NAME",
                "\"mandate\" is not a readable binding",
                "raw governance alias in refusal",
            ),
            (
                source.replace(
                    "          source_record: ctx.visit.visit_ref,\n",
                    "          source_record: ctx.mandate.governance_note,\n",
                ),
                "NORN-V2-NAME",
                "\"mandate\" is not a readable binding",
                "raw governance alias in observation",
            ),
        ] {
            assert_ne!(mutated, source, "unchanged compile control {label}");
            let v2::Outcome::Err { diagnostics } =
                v2::compile_source("count_eligibility.ts", &mutated, &v2::Options::default())?
            else {
                return Err(format!("{label} compiled unexpectedly").into());
            };
            assert!(
                diagnostics
                    .iter()
                    .any(|d| d.code == code && d.message.contains(expected)),
                "{label}: {diagnostics:?}"
            );
        }
        Ok(())
    }

    fn assert_count_eligibility_admission_rejections(
        source: &str,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let mixed_pair = source
            .replace(
                "  consumes: { visit: Visit },\n  pins: { drawer: Drawer },",
                "  consumes: { visit: Visit },\n  pins: { drawer: Drawer, mandate: Authorization },",
            )
            .replace(
                "  decisionBasis: {\n    kind: \"recordCount\",\n    subject: \"visit\",\n    authority: \"mandate\",\n    eligibility: Authorization,\n    source:",
                "  decisionBasis: {\n    kind: \"recordCount\",\n    subject: \"visit\",\n    actorField: \"counted_by\",\n    authority: \"mandate\",\n    principalField: \"principal\",\n    issuerField: \"issued_by\",\n    activeField: \"status\",\n    scopeField: \"branch\",\n    authorityScopeField: \"branch\",\n    source:",
            );
        assert!(mixed_pair.contains("pins: { drawer: Drawer, mandate: Authorization }"));
        assert!(mixed_pair.contains("authorityScopeField: \"branch\""));

        for (mutated, label, codes, topics) in [
            (
                source.replace(r#"branchRoles: ["cashier"]"#, r#"branchRoles: ["Cashier"]"#),
                "role case must match its enumeration",
                &["v2.core.admit"][..],
                &["count branch roles must be distinct members"][..],
            ),
            (
                source.replace(r#"branchRoles: ["cashier"]"#, r#"branchRoles: ["cashier", "cashier"]"#),
                "duplicate branch role",
                &["v2.core.admit"][..],
                &["count branch roles must be distinct members"][..],
            ),
            (
                source.replace(
                    r#"id: "open_visit","#,
                    r#"id: "open_visit", timers: [{ id: "count", after: "PT1H", action: "survey.begin_count" }],"#,
                ),
                "timer cannot act in place of a counter",
                &["v2.core.admit"][..],
                &["cannot target action-only count action survey.begin_count"][..],
            ),
            (
                source.replace(r#"actorField: "counted_by","#, r#"actorField: "branch","#),
                "actor field overlaps subject branch",
                &["v2.core.admit"][..],
                &["decisionBasis", "countBinding", "countEligibility"][..],
            ),
            (
                source.replace(r#"actorField: "counted_by","#, r#"actorField: "company","#),
                "actor field overlaps subject company",
                &["v2.core.admit"][..],
                &["decisionBasis", "countBinding", "countEligibility"][..],
            ),
            (
                mixed_pair,
                "mixed owner-controlled beginCount and explicit-pin recordCount",
                &["v2.core.admit"][..],
                &["countBinding", "decisionBasis"][..],
            ),
            (
                source.replace(
                    r#"write: { auth: { status: "revoked" } },"#,
                    r#"write: { auth: { status: "revoked", company: "other" } },"#,
                ),
                "revocation mutates company",
                &["v2.core.admit", "self_ratifiable_transition"][..],
                &["company", "countBinding"][..],
            ),
            (
                source.replace(
                    r#"write: { auth: { status: "revoked" } },"#,
                    r#"write: { auth: { status: "revoked", role: "company" } },"#,
                ),
                "revocation mutates role",
                &["v2.core.admit", "self_ratifiable_transition"][..],
                &["role", "countBinding"][..],
            ),
        ] {
            assert_ne!(mutated, source, "unchanged admission control {label}");
            fixture_envelopes("count_eligibility.ts", &mutated)?;
            let (report, admitted) = count_fixture_admission(&mutated)?;
            assert!(!admitted, "{label} was admitted: {report}");
            assert!(
                codes.iter().any(|code| report.contains(code))
                    && topics.iter().any(|topic| report.contains(topic)),
                "{label} failed with unexpected diagnostic: {report}"
            );
        }
        Ok(())
    }

    fn mark_entity_member(
        docs: &mut [serde_json::Value],
        ty: &str,
        field: Option<&str>,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let entity = docs
            .iter_mut()
            .find(|doc| {
                doc.pointer("/payload/objectType/name")
                    .and_then(serde_json::Value::as_str)
                    == Some(ty)
            })
            .and_then(|doc| doc.pointer_mut("/payload/objectType"))
            .ok_or("missing entity")?;
        let marked = match field {
            Some(name) => entity
                .get_mut("properties")
                .and_then(serde_json::Value::as_array_mut)
                .and_then(|props| {
                    props.iter_mut().find(|prop| {
                        prop.get("id").and_then(serde_json::Value::as_str) == Some(name)
                    })
                })
                .ok_or("missing entity field")?,
            None => entity,
        };
        marked
            .as_object_mut()
            .ok_or("marking target")?
            .insert("markings".into(), json!(["survey.private"]));
        Ok(())
    }

    fn check_eligibility_documents(
        context: &str,
        docs: &[serde_json::Value],
        reason: Option<&str>,
    ) -> Result<(), Box<dyn std::error::Error>> {
        use serde_json::Value;

        let mut candidates: Vec<_> = docs.iter().collect();
        for _ in 0..2 {
            let input = serde_json::to_string(&candidates)?;
            let report: Value = serde_json::from_str(&norn_checker_wasm::check_artifact_set_json(
                &input, context,
            )?)?;
            let findings = report
                .pointer("/diagnostics/diagnostics")
                .and_then(Value::as_array)
                .ok_or("missing admission diagnostics")?;
            assert_eq!(
                report.get("admitted").and_then(Value::as_bool),
                Some(reason.is_none()),
                "expected {reason:?}: {findings:?}"
            );
            if let Some(expected) = reason {
                assert!(
                    findings
                        .iter()
                        .any(|finding| finding.get("code").and_then(Value::as_str)
                            == Some("v2.core.admit")
                            && finding
                                .get("message")
                                .and_then(Value::as_str)
                                .is_some_and(|message| message.contains(expected))),
                    "missing {expected}: {findings:?}"
                );
            } else {
                assert!(findings.is_empty(), "{findings:?}");
            }
            candidates.reverse();
        }
        Ok(())
    }

    #[test]
    fn count_eligibility_checks_the_effective_entity_and_its_identity_in_both_orders()
    -> Result<(), Box<dyn std::error::Error>> {
        const OWNER: &str = "authority.Authorization";
        const SUBJECT: &str = "survey.Visit";
        let source = include_str!("../tests/fixtures/v2/count_eligibility.ts")
            .replace(", note: row => row.governance_note", "");
        let context = count_fixture_context();
        let encoded = fixture_envelopes("count_eligibility.ts", &source)?;
        let stripped =
            crate::authoring::base_packs::strip_shadowed_v2_interface_stubs(&encoded, &context)?;
        let docs: Vec<serde_json::Value> = serde_json::from_str(&stripped)?;
        let check = |set: &[serde_json::Value], reason: Option<&str>| {
            check_eligibility_documents(&context, set, reason)
        };
        check(&docs, None)?;
        for (ty, fields) in [
            (
                OWNER,
                &[
                    "principal",
                    "issued_by",
                    "company",
                    "branch",
                    "status",
                    "grant_scope",
                    "role",
                    "valid_from",
                    "valid_to",
                ][..],
            ),
            (
                SUBJECT,
                &[
                    "company",
                    "branch",
                    "counted_by",
                    "status",
                    "visit_ref",
                    "drawer_code",
                ][..],
            ),
        ] {
            let mut marked = docs.clone();
            mark_entity_member(&mut marked, ty, None)?;
            check(&marked, Some(ty))?;
            for &name in fields {
                let mut changed = docs.clone();
                mark_entity_member(&mut changed, ty, Some(name))?;
                check(&changed, Some(name))?;
            }
        }
        let mut metadata = docs;
        mark_entity_member(&mut metadata, OWNER, Some("governance_note"))?;
        check(&metadata, None)?;
        metadata
            .iter_mut()
            .find(|doc| {
                doc.pointer("/payload/objectType/name")
                    .and_then(serde_json::Value::as_str)
                    == Some(OWNER)
            })
            .and_then(|doc| doc.pointer_mut("/payload/objectType/identity"))
            .and_then(serde_json::Value::as_array_mut)
            .ok_or("identity")?
            .push(json!({"name":"note_key","properties":["governance_note"]}));
        check(
            &metadata,
            Some("unmarked identity property governance_note"),
        )
    }

    #[test]
    fn a_count_depends_on_its_authority_even_without_a_row_binding()
    -> Result<(), Box<dyn std::error::Error>> {
        use norn_authoring::{AuthoringProgram, BoundedVfs, Profile};
        let source = include_str!("../tests/fixtures/v2/count_eligibility.ts");
        let (survey, rest) = source
            .split_once("export const authority =")
            .ok_or("authority namespace")?;
        let (scope, rest) = rest.split_once("const drawerCode =").ok_or("drawer type")?;
        let (forms, rest) = rest
            .split_once("export const Authorization =")
            .ok_or("authorization")?;
        let (grant, commands) = rest.split_once("export const Reading =").ok_or("reading")?;
        let owner = format!(
            "import {{ Norn, T }} from \"@norn/authoring/v2\"\nexport const authority ={}export const Authorization ={grant}",
            scope.replace("\nconst ", "\nexport const ")
        );
        let consumer = format!(
            "import {{ authority, Authorization, code, text96, text256 }} from \"./owner.ts\"\n{survey}const drawerCode ={forms}export const Reading ={commands}"
        );
        let mut files = BoundedVfs::default();
        let issuer = files.add_file("owner.ts", owner)?;
        let visits = files.add_file("visits.ts", consumer)?;
        let roots = [visits.as_str(), issuer.as_str()];
        let program = AuthoringProgram::new(files, &roots, Profile::load()?)?;
        let v2::Outcome::Ok(output) =
            v2::compile_project(&program, &roots, &v2::Options::default())?
        else {
            return Err("the separate authority and survey must compile together".into());
        };
        let artifacts = v2::envelopes(
            &output,
            &EnvelopeOptions {
                source_path: "visits.ts".to_owned(),
                scope: [
                    ("orgId".into(), "org_demo".into()),
                    ("environmentId".into(), "dev".into()),
                ]
                .into(),
                ..EnvelopeOptions::default()
            },
        )?;
        for id in ["survey.begin_count.action", "survey.record_count.action"] {
            let action = artifacts
                .iter()
                .find(|action| action["artifactId"] == id)
                .ok_or(id)?;
            assert_eq!(
                action["dependencies"],
                json!([{
                    "artifactId": "authority.Authorization.entity", "kind": "entity", "version":"1.0.0", "required": true
                }])
            );
        }
        Ok(())
    }

    #[test]
    fn an_initial_active_state_still_requires_the_authenticated_issuer()
    -> Result<(), Box<dyn std::error::Error>> {
        let source = include_str!("../tests/fixtures/v2/count_eligibility.ts");
        let initial = source.replace("          status: \"active\",\n", "");
        assert_ne!(initial, source);
        let (report, admitted) = count_fixture_admission(&initial)?;
        assert!(admitted, "{report}");
        let supplied = initial
            .replace(
                "    principal: Authorization.properties.principal,",
                "    principal: Authorization.properties.principal,\n    issued_by: Authorization.properties.issued_by,",
            )
            .replace("issued_by: ctx.actor.id,", "issued_by: ctx.input.issued_by,");
        assert!(supplied.contains("issued_by: ctx.input.issued_by,"));
        fixture_envelopes("count_eligibility.ts", &supplied)?;
        let (report, admitted) = count_fixture_admission(&supplied)?;
        assert!(
            !admitted && report.contains("immutable authenticated issuer"),
            "{report}"
        );
        Ok(())
    }

    #[test]
    fn count_eligibility_excludes_marked_metadata_from_the_authority_identity()
    -> Result<(), Box<dyn std::error::Error>> {
        let source = include_str!("../tests/fixtures/v2/count_eligibility.ts");
        let disclosed = source.replace(
            "governance_note: text256,",
            r#"governance_note: marking("survey.private", text256),"#,
        );
        assert_ne!(disclosed, source);
        let (report, admitted) = count_fixture_admission(&disclosed)?;
        assert!(
            !admitted && report.contains("v2.ifc.flow") && report.contains("governance_note"),
            "{report}"
        );
        let private = disclosed.replace(", note: row => row.governance_note", "");
        assert_ne!(private, disclosed);
        let (report, admitted) = count_fixture_admission(&private)?;
        assert!(admitted, "{report}");
        let identity = private.replace(
            r#"unique: [["principal", "company"]]"#,
            r#"unique: [["principal", "company"], ["governance_note"]]"#,
        );
        assert_ne!(identity, private);
        let (report, admitted) = count_fixture_admission(&identity)?;
        assert!(!admitted, "{report}");
        assert!(
            report.contains("unmarked identity property governance_note"),
            "{report}"
        );
        Ok(())
    }

    #[test]
    fn client_generation_keeps_a_single_explicit_pin_on_each_count_call()
    -> Result<(), Box<dyn std::error::Error>> {
        let source = include_str!("../tests/fixtures/v2/count_recording.ts");
        let documents: Vec<serde_json::Value> =
            serde_json::from_str(&fixture_envelopes("count_recording.ts", source)?)?;
        let client = v2::render_client(&documents, "count_recording.ts")?;
        for call in ["BeginCountCall", "RecordCountCall"] {
            let header = format!("export interface {call} {{");
            let (_, rest) = client.split_once(header.as_str()).ok_or(call)?;
            let (body, _) = rest.split_once("\n}").ok_or("unfinished call")?;
            assert_eq!(
                body.matches(r#"readonly auth: ObjectId<"survey.Authorization">"#)
                    .count(),
                1,
                "{body}"
            );
        }
        Ok(())
    }

    #[test]
    fn client_generation_refuses_missing_malformed_or_readable_authority_ids()
    -> Result<(), Box<dyn std::error::Error>> {
        let source = include_str!("../tests/fixtures/v2/count_eligibility.ts");
        let documents: Vec<serde_json::Value> =
            serde_json::from_str(&fixture_envelopes("count_eligibility.ts", source)?)?;
        for (replacement, expected) in [
            (None, "invalid count binding"),
            (Some(json!(17)), "invalid count binding"),
            (
                Some(json!("visit")),
                "an eligibility id cannot be a readable binding",
            ),
        ] {
            let mut mutated = documents.clone();
            let binding = mutated
                .iter_mut()
                .find(|row| {
                    row.get("artifactId").and_then(serde_json::Value::as_str)
                        == Some("survey.begin_count.action")
                })
                .and_then(|row| {
                    row.pointer_mut("/payload/extensions/norn.v2~11.0.0/action/countBinding")
                })
                .and_then(serde_json::Value::as_object_mut)
                .ok_or("missing count binding")?;
            assert_eq!(binding.remove("authority"), Some(json!("mandate")));
            if let Some(value) = replacement {
                binding.insert("authority".to_owned(), value);
            }
            let error = v2::render_client(&mutated, "count_eligibility.ts")
                .err()
                .ok_or("invalid count client was generated")?;
            assert!(error.contains(expected), "{error}");
        }
        Ok(())
    }

    #[test]
    fn count_eligibility_keeps_authority_out_of_counter_bindings_and_reads()
    -> Result<(), Box<dyn std::error::Error>> {
        let source = include_str!("../tests/fixtures/v2/count_eligibility.ts");
        let (report, admitted) = count_fixture_admission(source)?;
        assert!(admitted, "{report}");
        assert_count_eligibility_ir(source)?;
        assert_count_eligibility_compile_rejections(source)?;
        assert_count_eligibility_admission_rejections(source)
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
