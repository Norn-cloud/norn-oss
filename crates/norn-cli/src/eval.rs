//! Files-only decision evaluation for differential port verification: a
//! rule and its whole sub-decision closure, on the cell's evaluator.
//! This seam never opens a cell, authorizes a write, or dispatches effects.

use std::collections::BTreeMap;

use norn_expr::EvaluationBudget;
use norn_expr::decision::{AdmittedDecision, DecisionBinding, evaluate, value_from_runtime};
use norn_ir::{ArtifactPayload, RuleRoot, RuntimeValue};

use norn_ir::ArtifactEnvelope;
use serde_json::Value;

/// A checker-admitted decision, with its sub-decision closure, prepared for
/// repeated offline evaluations.
pub(crate) struct OfflineDecision {
    decision: AdmittedDecision,
    closure_digest: String,
}

/// The `RuleRoot` of a rule artifact, as the cell decodes it.
fn rule_root(artifact: &ArtifactEnvelope) -> Result<RuleRoot, String> {
    let error = |reason: String| format!("{}: {reason}", artifact.artifact_id);
    let ArtifactPayload::Rule(payload) = &artifact.payload else {
        return Err(error("artifact is not a rule".to_owned()));
    };
    serde_json::from_value(
        serde_json::to_value(payload.to_json_value())
            .map_err(|failure| error(failure.to_string()))?,
    )
    .map_err(|failure| error(failure.to_string()))
}

/// Index rule artifacts by `artifact_id`, refusing duplicate `(artifact_id, version)` pairs.
fn index_rules<'a>(
    artifacts: &'a [ArtifactEnvelope],
    artifact_id: &str,
) -> Result<BTreeMap<&'a str, Vec<&'a ArtifactEnvelope>>, String> {
    let mut rules_by_id: BTreeMap<&'a str, Vec<&'a ArtifactEnvelope>> = BTreeMap::new();
    for artifact in artifacts {
        if !matches!(artifact.payload, ArtifactPayload::Rule(_)) {
            continue;
        }
        let versions = rules_by_id
            .entry(artifact.artifact_id.as_str())
            .or_default();
        if versions
            .iter()
            .any(|existing| existing.version == artifact.version)
        {
            return Err(format!(
                "{artifact_id}: duplicate rule artifact {}@{}",
                artifact.artifact_id, artifact.version
            ));
        }
        versions.push(artifact);
    }
    Ok(rules_by_id)
}

impl OfflineDecision {
    /// Prepare an untriggered `decide` rule, and every sub-decision it
    /// reaches, from an admitted definition set.
    ///
    /// # Errors
    /// The rule is absent, its closure does not resolve, or a graph cannot
    /// load into the evaluator.
    pub(crate) fn prepare(
        artifacts: &[ArtifactEnvelope],
        artifacts_json: &str,
        exact_payloads: &BTreeMap<String, RuntimeValue>,
        receipt: &Value,
        receipt_sha256: &str,
        artifact_id: &str,
    ) -> Result<Self, String> {
        let error = |reason: String| format!("{artifact_id}: {reason}");
        let closure: Value = serde_json::from_str(
            &norn_checker_wasm::rule_closure_json(artifacts_json, artifact_id)
                .map_err(|failure| error(failure.to_string()))?,
        )
        .map_err(|failure| error(failure.to_string()))?;
        if closure.get("resolved").and_then(Value::as_bool) != Some(true) {
            return Err(error(
                closure
                    .get("refusal")
                    .and_then(Value::as_str)
                    .unwrap_or("the closure does not resolve")
                    .to_owned(),
            ));
        }
        let rules_by_id = index_rules(artifacts, artifact_id)?;
        let find = |id: &str, version: Option<&str>| -> Result<&ArtifactEnvelope, String> {
            let candidates = rules_by_id
                .get(id)
                .ok_or_else(|| error(format!("{id} is absent from the admitted set")))?;
            if let Some(version) = version {
                candidates
                    .iter()
                    .copied()
                    .find(|artifact| artifact.version == version)
                    .ok_or_else(|| error(format!("{id}@{version} is absent from the admitted set")))
            } else if let [single] = candidates.as_slice() {
                Ok(*single)
            } else {
                Err(error(format!(
                    "{id} has multiple rule versions in the admitted set"
                )))
            }
        };
        let root = rule_root(find(artifact_id, None)?)?;
        let sub_decisions = closure
            .get("subDecisions")
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
            .map(|(key, member)| {
                let id = member
                    .get("artifactId")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let version = member.get("version").and_then(Value::as_str);
                find(id, version)
                    .and_then(rule_root)
                    .map(|root| (key.clone(), root))
            })
            .collect::<Result<BTreeMap<_, _>, _>>()?;
        let closure_digest = closure
            .get("closureDigest")
            .and_then(Value::as_str)
            .ok_or_else(|| error("the closure has no digest".to_owned()))?
            .to_owned();
        let binding = DecisionBinding {
            profile_id: receipt
                .get("exprProfile")
                .and_then(serde_json::Value::as_str)
                .unwrap_or(norn_expr::check::CHECKER_PROFILE)
                .to_owned(),
            environment_hash: receipt_sha256.to_owned(),
        };
        let defaults = exact_payloads
            .get(artifact_id)
            .and_then(|payload| payload.get("defaults"))
            .and_then(RuntimeValue::as_object);
        let decision =
            AdmittedDecision::admit_with_defaults(&root, &sub_decisions, binding, defaults)
                .map_err(|failure| error(failure.to_string()))?;
        Ok(Self {
            decision,
            closure_digest,
        })
    }

    /// The Norn1 identity of exactly the rule set this decision evaluates.
    pub(crate) fn closure_digest(&self) -> &str {
        &self.closure_digest
    }

    /// Evaluate one exact JSON input `{slice, event}` and return canonical
    /// candidate effects. These effects are data and are never executed.
    ///
    /// # Errors
    /// Malformed input, schema refusal, evaluation refusal, or encoding failure.
    pub(crate) fn run(&self, input: &str, units: u64) -> Result<String, String> {
        let input = RuntimeValue::from_json_text(input).map_err(|error| error.to_string())?;
        let object = input
            .as_object()
            .ok_or_else(|| "input must be a record of slice and event".to_owned())?;
        if object.len() != 2 {
            return Err("input must contain exactly slice and event".to_owned());
        }
        let member = |name: &str| {
            object
                .get(name)
                .ok_or_else(|| format!("input is missing {name}"))
                .and_then(|value| value_from_runtime(value).map_err(|error| error.to_string()))
        };
        let slice = self
            .decision
            .validate_slice(member("slice")?)
            .map_err(|error| error.to_string())?;
        let event = self
            .decision
            .type_event(member("event")?)
            .map_err(|error| error.to_string())?;
        let evaluated = evaluate(&self.decision, &slice, &event, EvaluationBudget::new(units))
            .map_err(|error| error.to_string())?;
        let output = norn_ir::runtime::encode(&evaluated.output)?;
        String::from_utf8(output.canonical_json().map_err(|error| error.to_string())?)
            .map_err(|error| error.to_string())
    }
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::expect_used,
        clippy::indexing_slicing,
        reason = "fixed fixtures"
    )]

    use super::*;
    use norn_testkit::hegel::generators as gs;

    const DECIDE: &str =
        include_str!("../../../fixtures/rule-ir-v2/valid/reorder-decision.rule.json");
    const HELPER: &str =
        include_str!("../../../fixtures/rule-ir-v2/valid/reorder-priority.rule.json");

    fn envelope(text: &str) -> ArtifactEnvelope {
        serde_json::from_str(text).expect("fixture should decode")
    }

    fn prepare(artifacts: &[ArtifactEnvelope], json: &str) -> Result<OfflineDecision, String> {
        OfflineDecision::prepare(
            artifacts,
            json,
            &BTreeMap::new(),
            &serde_json::json!({}),
            "sha256:test",
            &artifacts.first().expect("a root").artifact_id,
        )
    }

    /// G-EVAL-CLOSURE: a decision that calls a sub-decision evaluates
    /// offline, exactly as the cell's evaluator admits the same closure.
    #[test]
    fn oracle_a_decision_evaluates_with_its_sub_decision_closure() {
        crate::test_support::assert_hegel(24, |tc| {
            let value = || tc.draw(gs::integers::<u32>().max_value(10_000));
            let input = serde_json::json!({
                "slice": {"sku": {"skuId": "sku-1", "onHand": value(), "reorderPoint": value(), "status": "active"}},
                "event": {"quantity": value(), "unitCost": value()}
            })
            .to_string();
            let set = [envelope(DECIDE), envelope(HELPER)];
            let json = format!("[{DECIDE},{HELPER}]");
            let offline = prepare(&set, &json)?;
            let output = offline.run(&input, 1_000_000);
            assert_eq!(offline.run(&input, 1_000_000), output);
            let subs = BTreeMap::from([(set[1].artifact_id.clone(), rule_root(&set[1])?)]);
            let cell = AdmittedDecision::admit(
                &rule_root(&set[0])?,
                &subs,
                DecisionBinding {
                    profile_id: norn_expr::check::CHECKER_PROFILE.to_owned(),
                    environment_hash: "sha256:test".to_owned(),
                },
            )
            .expect("admits");
            let cell = OfflineDecision {
                decision: cell,
                closure_digest: String::new(),
            };
            assert_eq!(cell.run(&input, 1_000_000), output);
            let abi: Value = serde_json::from_str(
                &norn_checker_wasm::rule_closure_json(&json, &set[0].artifact_id).expect("abi"),
            )?;
            let sub_version = &abi["subDecisions"][&set[1].artifact_id]["version"];
            assert_eq!(sub_version, set[1].version.as_str());
            assert_eq!(
                abi["closureDigest"].as_str(),
                Some(offline.closure_digest())
            );
            let refused = prepare(&[envelope(DECIDE)], &format!("[{DECIDE}]"));
            let refused = refused.err().ok_or("refused")?;
            assert!(
                refused.contains("retail.reorder_priority.rule"),
                "{refused}"
            );
            Ok(())
        });
    }
}
